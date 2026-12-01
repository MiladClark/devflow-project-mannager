//! Build & Setup wizard backend (port of `electron/ipc/build.ts` and
//! `electron/lib/build*.ts`).
//!
//! IPC channels: `build:detect`, `build:getConfig`, `build:saveConfig`,
//! `build:resetConfig`, `build:computeExclusions`, `build:preflight`,
//! `build:start`, `build:cancel`, `build:retryStage`, `build:getState`,
//! `build:openOutput`, `build:copySummary`, `build:recentPaths`,
//! `build:eligibility`, `build:eligibilityMany`.
//! Events: `build:log` (buildId, LogLine), `build:stage` (buildId,
//! BuildStageState), `build:state` (BuildRunState).

pub mod archive;
pub mod checksum;
pub mod detect;
pub mod electron_builder;
pub mod eligibility;
pub mod exclusions;
pub mod health;
pub mod manifest;
pub mod nodepath;
pub mod runner;
pub mod targets;
pub mod types;
pub mod version;

#[cfg(test)]
mod testutil;
#[cfg(all(test, windows))]
mod e2e_tests;

use std::path::Path;
use std::time::Duration;

use devflow_core::{handle, handle_blocking, json, license, store, Args, Value};

use crate::types::{BuildConfig, BuildDetection};

/// `accessError()` — guests and plans without `buildAndSetup` are blocked.
fn access_error() -> Option<String> {
    if license::is_guest() {
        return Some(license::GUEST_ACTION_ERROR.to_string());
    }
    if !license::entitlements().build_and_setup {
        return Some("Build & Setup requires a Pro license. Upgrade on the DevTune website to unlock it.".to_string());
    }
    None
}

/// `detectFull(dir)` → `BuildDetection | { error }`.
pub async fn detect_full(dir: String) -> Value {
    let raw = {
        let dir = dir.clone();
        tokio::task::spawn_blocking(move || detect::detect_build_project(&dir))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };
    let raw = match raw {
        Ok(raw) => raw,
        Err(error) => return json!({ "error": error }),
    };
    let health = health::compute_health(&raw).await;
    let exclusions = tokio::task::spawn_blocking(move || exclusions::scan_exclusions(&dir)).await.unwrap_or_default();
    let (supported_targets, disabled_targets) = targets::resolve_targets(&raw);
    serde_json::to_value(BuildDetection { raw, health, exclusions, supported_targets, disabled_targets })
        .unwrap_or(Value::Null)
}

/// Typed view of a renderer-sent `BuildConfig` (the raw JSON is kept for the store).
fn parse_config(a: &Args, i: usize) -> Result<(BuildConfig, Value), String> {
    let raw = a.raw(i).clone();
    let config: BuildConfig = a.get(i)?;
    Ok((config, raw))
}

/// Register IPC handlers / event subscriptions. Called once before the window opens.
pub fn register() {
    handle("build:detect", |a: Args| async move {
        if let Some(error) = access_error() {
            return Ok(json!({ "error": error }));
        }
        let dir: String = a.get(0)?;
        Ok(detect_full(dir).await)
    });

    handle_blocking("build:getConfig", |a: Args| {
        let project_path: String = a.get(0)?;
        Ok(store::build_config(&project_path).unwrap_or(Value::Null))
    });

    handle_blocking("build:saveConfig", |a: Args| {
        let config = a.raw(0).clone();
        if let Some(project_path) = config.get("projectPath").and_then(Value::as_str).map(str::to_string) {
            store::save_build_config(&project_path, config);
        }
        Ok(true)
    });

    handle_blocking("build:resetConfig", |a: Args| {
        let project_path: String = a.get(0)?;
        store::reset_build_config(&project_path);
        Ok(true)
    });

    handle_blocking("build:computeExclusions", |a: Args| {
        let dir: String = a.get(0)?;
        Ok(exclusions::scan_exclusions(&dir))
    });

    handle_blocking("build:preflight", |a: Args| {
        let (config, _) = parse_config(&a, 0)?;
        Ok(runner::run_preflight(&config))
    });

    handle("build:start", |a: Args| async move {
        if let Some(error) = access_error() {
            return Ok(json!({ "ok": false, "error": error }));
        }
        let (config, raw) = parse_config(&a, 0)?;
        let (config, preflight) = tokio::task::spawn_blocking(move || {
            let r = runner::run_preflight(&config);
            (config, r)
        })
        .await
        .map_err(|e| e.to_string())?;
        if !preflight.ok {
            let error = preflight
                .errors
                .first()
                .map(|e| e.message.clone())
                .unwrap_or_else(|| "Build cannot start — preflight failed.".to_string());
            return Ok(json!({ "ok": false, "error": error }));
        }
        let build_id = runner::start_build(config, raw);
        Ok(json!({ "ok": true, "buildId": build_id }))
    });

    handle("build:cancel", |a: Args| async move {
        let build_id: String = a.get(0)?;
        Ok(runner::cancel_build(&build_id))
    });

    // (buildId, stageId?) — stageId is accepted but, as in the TS phase 1, the
    // whole build is retried with the same config.
    handle("build:retryStage", |a: Args| async move {
        if let Some(error) = access_error() {
            return Ok(json!({ "ok": false, "error": error }));
        }
        let build_id: String = a.get(0)?;
        Ok(match runner::retry_build(&build_id) {
            Some(new_id) => json!({ "ok": true, "buildId": new_id }),
            None => json!({ "ok": false, "error": "Build not found." }),
        })
    });

    handle("build:getState", |a: Args| async move {
        let build_id: String = a.get(0)?;
        Ok(runner::get_run_state(&build_id))
    });

    // shell.openPath resolves with "" on success, else an error message
    handle_blocking("build:openOutput", |a: Args| {
        let dir: String = a.get(0)?;
        Ok(match devflow_core::host::host().open_path(Path::new(&dir)) {
            Ok(()) => String::new(),
            Err(e) => e,
        })
    });

    handle_blocking("build:copySummary", |a: Args| {
        let text: String = a.opt_str(0).unwrap_or_default();
        if let Err(e) = devflow_core::host::host().clipboard_write(&text) {
            log::warn!("build:copySummary: {e}");
        }
        Ok(true)
    });

    handle_blocking("build:recentPaths", |_a: Args| Ok(store::recent_build_paths()));

    // Eligibility is read-only project info (not gated) — matches health/git
    // status, which are also visible on the Free plan so users can see what
    // Pro would unlock.
    handle_blocking("build:eligibility", |a: Args| {
        let project_path: String = a.get(0)?;
        Ok(eligibility::check_eligibility(&project_path))
    });

    handle_blocking("build:eligibilityMany", |a: Args| {
        let paths: Vec<String> = a.get(0)?;
        Ok(eligibility::check_eligibility_many(&paths))
    });
}

/// Start background work. Nothing to do — builds start on demand.
pub async fn start() {}

/// Stop background work / child processes. Called once on quit: cancels every
/// running build and kills its process tree.
pub async fn shutdown() {
    runner::cancel_all(Duration::from_secs(3)).await;
}
