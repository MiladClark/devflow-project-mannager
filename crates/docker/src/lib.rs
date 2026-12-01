//! devflow-docker — full Docker container management for the Containers
//! workspace (`src/shared/data.ts`, section "containers"), talking to Docker
//! Engine through bollard over the Windows named pipe
//! (`npipe:////./pipe/docker_engine`).
//!
//! Channels (args → result):
//!
//! | channel | args | result |
//! |---|---|---|
//! | `docker:overview` | `[]` | `DockerOverview` |
//! | `docker:containersAll` | `[]` | `ContainerSummary[]` (all, incl. stopped) |
//! | `docker:container` | `[id]` | `ContainerDetail` |
//! | `docker:action` | `[id, 'start'\|'stop'\|'restart'\|'pause'\|'unpause'\|'kill'\|'remove']` | `ActionResult` |
//! | `docker:stats` | `[]` | `ContainerStats[]` (running containers; `[]` when the engine is down) |
//! | `docker:logs` | `[id, tail]` | `LogLine[]` |
//! | `docker:followLogs` | `[id, on]` | `null` (ref-counted; lines → `docker:containerLog`) |
//! | `docker:shell` | `[id, shell?]` | `ShellResult` (a `term:*` PTY session) |
//! | `docker:images` | `[]` | `ImageInfo[]` |
//! | `docker:removeImage` | `[id, force]` | `ActionResult` |
//! | `docker:pull` | `[image]` | `ActionResult` (progress → `docker:pullProgress`) |
//! | `docker:volumes` | `[]` | `VolumeInfo[]` |
//! | `docker:removeVolume` | `[name]` | `ActionResult` |
//! | `docker:networks` | `[]` | `NetworkInfo[]` |
//! | `docker:composeProjects` | `[]` | `ComposeProjectInfo[]` |
//! | `docker:composeAction` | `[name, 'up'\|'down'\|'restart'\|'stop']` | `ActionResult` |
//! | `docker:prune` | `['containers'\|'images'\|'volumes'\|'build-cache']` | `ActionResult & { reclaimedBytes? }` |
//!
//! | `docker:context` | `[]` | `hostId \| null` (null = this computer) |
//! | `docker:setContext` | `[hostId \| null]` | `ActionResult` |
//!
//! Events: `docker:changed ()`, `docker:containerLog (containerId, LogLine)`,
//! `docker:pullProgress (PullProgress)`, `docker:contextChanged (hostId | null)`.
//!
//! Every channel targets the current context (`context.rs`): this computer's
//! engine, or a remote host's engine through an SSH-forwarded
//! `/var/run/docker.sock` (crates/remote). On a read-only remote host every
//! write (action, removeImage, pull, removeVolume, composeAction, prune) is
//! refused.
//!
//! Query channels reject (`Err`) with a readable message — "Docker Desktop is
//! not running" when the engine is unreachable; action channels resolve
//! `{ ok: false, error }` with Docker's own error text. The legacy channels
//! `docker:status|containers|listDatabases|createDatabase|containerAction|
//! createContainer|launch` stay in crates/projects and are not touched here.

mod client;
mod compose;
mod containers;
mod context;
mod convert;
mod events;
mod images;
#[cfg(test)]
mod itest;
mod logs;
mod resources;
mod stats;
mod types;
mod validate;

use std::sync::atomic::{AtomicBool, Ordering};

use devflow_core::types::ActivityLevel;
use devflow_core::{activity, handle, license, Args, Value};

pub use types::*;

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

pub(crate) fn shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::SeqCst)
}

/// The engine a write runs on, when writes are allowed there. Guests can't
/// change anything; nor can anyone on a read-only remote host. Resolved ONCE
/// and handed to the operation, so a context switch racing the request can't
/// move the write to a (read-only) engine that was never checked.
fn write_target() -> Result<context::Target, ActionResult> {
    if license::is_guest() {
        return Err(ActionResult::fail(license::GUEST_ACTION_ERROR));
    }
    let target = context::current();
    match context::write_refusal(&target, devflow_remote::is_read_only, context::host_name) {
        Some(e) => Err(ActionResult::fail(e)),
        None => Ok(target),
    }
}

/// Serializes tests that switch the context or count `docker:changed`.
#[cfg(test)]
pub(crate) static TEST_SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn action_title(action: &str) -> &'static str {
    match action {
        "start" => "Container Started",
        "stop" => "Container Stopped",
        "restart" => "Container Restarted",
        "pause" => "Container Paused",
        "unpause" => "Container Resumed",
        "kill" => "Container Killed",
        _ => "Container Removed",
    }
}

fn record(target: &context::Target, title: &str, message: &str) {
    let suffix = context::where_suffix(target);
    activity(ActivityLevel::Info, title, &format!("{message}{suffix}"));
}

fn fmt_bytes(b: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Register IPC handlers. Called once before the window opens.
pub fn register() {
    handle("docker:context", |_a: Args| async move { Ok(context::current().host_id().map(str::to_string)) });
    handle("docker:setContext", |a: Args| async move { Ok(context::set_context(a.opt_str(0)).await) });
    // the current remote host disconnected / errored → back to this computer
    context::subscribe_remote_status();
    handle("docker:overview", |_a: Args| async move { Ok(resources::overview().await) });
    handle("docker:containersAll", |_a: Args| async move { containers::list_all().await });
    handle("docker:container", |a: Args| async move { containers::detail(&a.opt_str(0).unwrap_or_default()).await });
    handle("docker:action", |a: Args| async move {
        let target = match write_target() {
            Ok(t) => t,
            Err(r) => return Ok(r),
        };
        let id = a.opt_str(0).unwrap_or_default();
        let action = a.opt_str(1).unwrap_or_default();
        // resolve the name first: after `remove` it is gone
        let name = if containers::ACTIONS.contains(&action.as_str()) && validate::container_ref(&id).is_ok() {
            Some(containers::display_name(&target, &id).await)
        } else {
            None
        };
        let res = containers::action(&target, &id, &action).await;
        if res.ok {
            if action == "remove" {
                resources::invalidate_df();
            }
            record(&target, action_title(&action), &name.unwrap_or(id));
            events::mark_dirty();
        }
        Ok(res)
    });
    handle("docker:stats", |_a: Args| async move { Ok(stats::all().await) });
    handle("docker:logs", |a: Args| async move { logs::tail(&a.opt_str(0).unwrap_or_default(), a.opt::<f64>(1)).await });
    handle("docker:followLogs", |a: Args| async move {
        let on = a.opt::<bool>(1).unwrap_or(false);
        logs::follow(&a.opt_str(0).unwrap_or_default(), on).await.map(|_| Value::Null)
    });
    handle("docker:shell", |a: Args| async move {
        if license::is_guest() {
            return Ok(ShellResult::fail(license::GUEST_ACTION_ERROR));
        }
        Ok(containers::shell(&a.opt_str(0).unwrap_or_default(), a.opt_str(1)).await)
    });
    handle("docker:images", |_a: Args| async move { images::list().await });
    handle("docker:removeImage", |a: Args| async move {
        let target = match write_target() {
            Ok(t) => t,
            Err(r) => return Ok(r),
        };
        let id = a.opt_str(0).unwrap_or_default();
        let res = images::remove(&target, &id, a.opt::<bool>(1).unwrap_or(false)).await;
        if res.ok {
            resources::invalidate_df();
            record(&target, "Image Removed", &id);
            events::mark_dirty();
        }
        Ok(res)
    });
    handle("docker:pull", |a: Args| async move {
        let target = match write_target() {
            Ok(t) => t,
            Err(r) => return Ok(r),
        };
        let image = a.opt_str(0).unwrap_or_default();
        let res = images::pull(&target, &image).await;
        if res.ok {
            resources::invalidate_df();
            record(&target, "Image Pulled", image.trim());
            events::mark_dirty();
        }
        Ok(res)
    });
    handle("docker:volumes", |_a: Args| async move { resources::volumes().await });
    handle("docker:removeVolume", |a: Args| async move {
        let target = match write_target() {
            Ok(t) => t,
            Err(r) => return Ok(r),
        };
        let name = a.opt_str(0).unwrap_or_default();
        let res = resources::remove_volume(&target, &name).await;
        if res.ok {
            record(&target, "Volume Removed", &name);
            events::mark_dirty();
        }
        Ok(res)
    });
    handle("docker:networks", |_a: Args| async move { resources::networks().await });
    handle("docker:composeProjects", |_a: Args| async move { compose::projects().await });
    handle("docker:composeAction", |a: Args| async move {
        let target = match write_target() {
            Ok(t) => t,
            Err(r) => return Ok(r),
        };
        let name = a.opt_str(0).unwrap_or_default();
        let action = a.opt_str(1).unwrap_or_default();
        let res = compose::action(&target, &name, &action).await;
        if res.ok {
            record(&target, &format!("Compose {action}"), &name);
            events::mark_dirty();
        }
        Ok(res)
    });
    handle("docker:prune", |a: Args| async move {
        let target = match write_target() {
            Ok(t) => t,
            Err(r) => return Ok(r),
        };
        let what = a.opt_str(0).unwrap_or_default();
        let res = resources::prune(&target, &what).await;
        if res.ok {
            let freed = fmt_bytes(res.reclaimed_bytes.unwrap_or(0));
            record(&target, "Docker Cleanup", &format!("Pruned {what} · {freed} reclaimed"));
            events::mark_dirty();
        }
        Ok(res)
    });
}

/// Start the Docker events watcher. Called once after the window exists.
pub async fn start() {
    SHUTTING_DOWN.store(false, Ordering::SeqCst);
    context::remember_runtime();
    context::validate_persisted();
    events::start();
}

/// Stop every stream (events, followed logs, running compose commands).
pub async fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    events::stop();
    logs::stop_all();
    tokio::task::spawn_blocking(compose::kill_all).await.ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_formatting() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(999), "999 B");
        assert_eq!(fmt_bytes(1_500), "1.5 KB");
        assert_eq!(fmt_bytes(17_360_000_000), "17.4 GB");
    }

    /// A write runs on the engine whose permission was checked, even when the
    /// current context is something else by the time it runs.
    #[tokio::test]
    async fn writes_run_on_the_checked_target() {
        let _serial = TEST_SERIAL.lock().await;
        let dir = std::env::temp_dir().join(format!("devflow-docker-unit-{}", std::process::id()));
        devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: dir }));
        context::force(context::Target::Local);
        let gone = context::Target::Remote("devflow-test-gone-host".into());
        let fails_there = |r: ActionResult| {
            assert!(!r.ok && r.error.as_deref().unwrap_or("").contains("no longer exists"), "{r:?}");
        };
        fails_there(containers::action(&gone, "devflow-test-x", "stop").await);
        fails_there(images::remove(&gone, "redis:7-alpine", false).await);
        fails_there(images::pull(&gone, "alpine:3.20").await);
        fails_there(resources::remove_volume(&gone, "devflow-test-v").await);
        fails_there(resources::prune(&gone, "containers").await);
        fails_there(compose::action(&gone, "devflow-test-p", "down").await);
        assert_eq!(context::current(), context::Target::Local);
        // the checked target is what the handler resolves now (this computer: writable)
        assert_eq!(write_target().map_err(|r| r.error), Ok(context::Target::Local));
    }

    /// Every contract channel is registered, none of the legacy ones (owned by crates/projects).
    #[test]
    fn channels_registered() {
        register();
        for ch in [
            "docker:context",
            "docker:setContext",
            "docker:overview",
            "docker:containersAll",
            "docker:container",
            "docker:action",
            "docker:stats",
            "docker:logs",
            "docker:followLogs",
            "docker:shell",
            "docker:images",
            "docker:removeImage",
            "docker:pull",
            "docker:volumes",
            "docker:removeVolume",
            "docker:networks",
            "docker:composeProjects",
            "docker:composeAction",
            "docker:prune",
        ] {
            assert!(devflow_core::registry::has_handler(ch), "{ch} missing");
        }
        for legacy in [
            "docker:status",
            "docker:containers",
            "docker:listDatabases",
            "docker:createDatabase",
            "docker:containerAction",
            "docker:createContainer",
            "docker:launch",
        ] {
            assert!(!devflow_core::registry::has_handler(legacy), "{legacy} must stay with crates/projects");
        }
    }
}
