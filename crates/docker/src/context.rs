//! Which Docker engine the Containers workspace talks to: this computer
//! (`null`) or a remote host reached through `devflow-remote` (an SSH-forwarded
//! `/var/run/docker.sock`). Persisted in the store (`dockerContext`).
//!
//! Channels: `docker:context` (`[]` → `hostId | null`), `docker:setContext`
//! (`[hostId | null]` → `ActionResult`). Event: `docker:contextChanged (hostId | null)`,
//! followed by `docker:changed`.

use std::future::Future;
use std::sync::{LazyLock, Once, OnceLock};

use devflow_core::types::ActivityLevel;
use devflow_core::{emit, json, store, Value};
use parking_lot::RwLock;
use regex::Regex;

use crate::types::ActionResult;

pub const STORE_KEY: &str = "dockerContext";
pub const DOCKER_SOCK: &str = "/var/run/docker.sock";
/// `purpose` of the SSH forward (shown in the remote crate's tunnel list).
pub const TUNNEL_PURPOSE: &str = "docker";

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Local,
    Remote(String),
}

impl Target {
    pub fn host_id(&self) -> Option<&str> {
        match self {
            Target::Local => None,
            Target::Remote(id) => Some(id),
        }
    }
    pub fn is_remote(&self) -> bool {
        matches!(self, Target::Remote(_))
    }
}

/// `None` until first read (loaded lazily from the store).
static CURRENT: RwLock<Option<Target>> = RwLock::new(None);
/// One switch at a time.
static SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

static HOST_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.:-]{0,127}$").expect("static regex"));

pub fn valid_host_id(id: &str) -> bool {
    HOST_ID.is_match(id)
}

/// Persisted value → target (anything unexpected means this computer).
pub fn target_from_store(v: Option<&Value>) -> Target {
    match v.and_then(Value::as_str) {
        Some(id) if valid_host_id(id) => Target::Remote(id.to_string()),
        _ => Target::Local,
    }
}

fn load_persisted() -> Target {
    if devflow_core::host::try_host().is_none() {
        return Target::Local;
    }
    target_from_store(store::ext_get(STORE_KEY).as_ref())
}

/// The engine every `docker:*` call targets right now.
pub fn current() -> Target {
    if let Some(t) = CURRENT.read().clone() {
        return t;
    }
    let t = load_persisted();
    let mut w = CURRENT.write();
    w.get_or_insert(t).clone()
}

fn set_current(t: &Target) {
    *CURRENT.write() = Some(t.clone());
    if devflow_core::host::try_host().is_some() {
        store::ext_set(STORE_KEY, t.host_id().map(Value::from).unwrap_or(Value::Null));
    }
}

// ---------------------------------------------------------------------------
// host helpers (devflow-remote)

pub fn host(id: &str) -> Option<Value> {
    devflow_remote::host(id)
}

/// Display name of a remote host (falls back to its id).
pub fn host_name(id: &str) -> String {
    host(id)
        .and_then(|h| h.get("name").and_then(Value::as_str).map(str::to_string))
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| id.to_string())
}

/// `RemoteHost.dockerAvailable` (`None` = not checked yet).
pub fn docker_available(h: &Value) -> Option<bool> {
    h.get("dockerAvailable").and_then(Value::as_bool)
}

/// Explorer source id of a database container on `target`.
pub fn source_id(host_id: Option<&str>, container_name: &str) -> String {
    match host_id {
        None => format!("docker:{container_name}"),
        Some(h) => format!("remote:{h}:docker:{container_name}"),
    }
}

/// `" on <host>"` for activity messages (empty for this computer).
pub fn where_suffix(t: &Target) -> String {
    match t {
        Target::Local => String::new(),
        Target::Remote(id) => format!(" on {}", host_name(id)),
    }
}

/// Writes are refused on read-only hosts (`RemoteHost.readOnly`).
pub fn write_refusal(t: &Target, read_only: impl Fn(&str) -> bool, name: impl Fn(&str) -> String) -> Option<String> {
    match t {
        Target::Remote(id) if read_only(id) => Some(format!(
            "{} is read-only — changes to its containers, images and volumes are disabled (turn off read-only in the host's settings to allow them)",
            name(id)
        )),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// switching

/// Validate a `docker:setContext` request against the saved host (unit-tested).
pub fn check_request(requested: Option<&str>, host: Option<&Value>) -> Result<Target, String> {
    let Some(id) = requested.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(Target::Local) };
    if !valid_host_id(id) {
        return Err("Invalid remote host id".to_string());
    }
    let Some(h) = host else { return Err(format!("Unknown remote host: {id}")) };
    let name = h.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty()).unwrap_or(id);
    if docker_available(h) == Some(false) {
        return Err(format!("Docker is not available on {name} (no docker CLI / socket was found when connecting)"));
    }
    Ok(Target::Remote(id.to_string()))
}

/// Switch to `target` after `probe` confirmed the engine answers. Stops the
/// streams bound to the old engine, restarts them on the new one, then emits
/// `docker:contextChanged` and `docker:changed`.
pub async fn switch_to<P, Fut>(target: Target, probe: P) -> ActionResult
where
    P: FnOnce(Target) -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    let _one = SWITCH.lock().await;
    let old = current();
    if old == target {
        return ActionResult::success();
    }
    if let Err(e) = probe(target.clone()).await {
        return ActionResult::fail(e);
    }
    apply_switch(&old, &target).await;
    ActionResult::success()
}

/// Rebind everything to `target` (caller holds `SWITCH`).
async fn apply_switch(old: &Target, target: &Target) {
    crate::logs::stop_all();
    crate::events::stop();
    crate::client::reset_client();
    crate::resources::invalidate_df();
    crate::stats::reset();
    if let Target::Remote(id) = old {
        devflow_remote::close_tunnels(id, TUNNEL_PURPOSE).await;
    }
    set_current(target);
    if !crate::shutting_down() && crate::events::was_started() {
        crate::events::start();
    }
    emit!("docker:contextChanged", target.host_id());
    emit!("docker:changed");
}

// ---------------------------------------------------------------------------
// host connection state (devflow-remote's `remote:status` / `remote:connect`)

/// `HostStatus` (event `remote:status`) → the host to leave when it is the
/// current context and it disconnected / errored: `(host id, reason)`.
pub fn reset_reason(current: &Target, status: &Value) -> Option<(String, String)> {
    let Target::Remote(cur) = current else { return None };
    let id = status.get("id").and_then(Value::as_str)?;
    if id != cur {
        return None;
    }
    match status.get("state").and_then(Value::as_str)? {
        "disconnected" => Some((id.to_string(), "disconnected".to_string())),
        "error" => {
            let err = status.get("error").and_then(Value::as_str).map(str::trim).filter(|e| !e.is_empty());
            Some((id.to_string(), match err {
                Some(e) => format!("disconnected ({e})"),
                None => "disconnected (connection error)".to_string(),
            }))
        }
        _ => None,
    }
}

/// The current context's host went away: back to this computer, like
/// `docker:setContext(null)`. No-op when the context already changed.
pub async fn fall_back_to_local(host_id: &str, reason: &str) -> bool {
    let _one = SWITCH.lock().await;
    let old = current();
    if old != Target::Remote(host_id.to_string()) {
        return false;
    }
    apply_switch(&old, &Target::Local).await;
    let msg = format!("Docker switched back to this computer — {} {reason}", host_name(host_id));
    log::info!("{msg}");
    if devflow_core::host::try_host().is_some() {
        devflow_core::activity(ActivityLevel::Warn, "Docker", &msg);
    }
    true
}

/// Runtime for work started from event listeners (which run on the emitter's thread).
static RUNTIME: OnceLock<tokio::runtime::Handle> = OnceLock::new();

pub fn remember_runtime() {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        let _ = RUNTIME.set(h);
    }
}

/// Listen for `remote:status` (once per process).
pub fn subscribe_remote_status() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        devflow_core::subscribe("remote:status", |args| {
            let Some((id, reason)) = args.first().and_then(|st| reset_reason(&current(), st)) else { return };
            let rt = tokio::runtime::Handle::try_current().ok().or_else(|| RUNTIME.get().cloned());
            match rt {
                Some(rt) => drop(rt.spawn(async move {
                    fall_back_to_local(&id, &reason).await;
                })),
                None => log::warn!("docker: no runtime to leave remote context {id}"),
            }
        });
    });
}

/// `remote:status` (`HostStatus[]`) says the host still needs connecting.
pub fn needs_connect(statuses: &Value, id: &str) -> bool {
    let st = statuses.as_array().and_then(|a| a.iter().find(|s| s.get("id").and_then(Value::as_str) == Some(id)));
    st.and_then(|s| s.get("state").and_then(Value::as_str)) != Some("connected")
}

/// `remote:connect` result (`HostStatus`) → error text when it failed.
pub fn connect_error(status: &Value) -> Option<String> {
    match status.get("state").and_then(Value::as_str) {
        Some("connected") | Some("connecting") => None,
        Some(_) => Some(
            status
                .get("error")
                .and_then(Value::as_str)
                .filter(|e| !e.trim().is_empty())
                .unwrap_or("the SSH connection failed")
                .to_string(),
        ),
        None => None,
    }
}

/// Connect the host first when it isn't connected (the UI may pick a
/// disconnected one). Missing remote channels are not an error here — the
/// tunnel connects on demand and reports its own failure.
async fn ensure_connected(id: &str) -> Result<(), String> {
    let statuses = devflow_core::call("remote:status", vec![]).await.unwrap_or(Value::Null);
    if statuses.is_array() && !needs_connect(&statuses, id) {
        return Ok(());
    }
    match devflow_core::call("remote:connect", vec![json!(id)]).await {
        Ok(st) => match connect_error(&st) {
            Some(e) => Err(format!("Cannot connect to {}: {e}", host_name(id))),
            None => Ok(()),
        },
        Err(e) => {
            log::debug!("docker: remote:connect unavailable: {e}");
            Ok(())
        }
    }
}

/// `docker:setContext(hostId | null)`
pub async fn set_context(requested: Option<String>) -> ActionResult {
    let host_def = requested.as_deref().filter(|s| valid_host_id(s.trim())).and_then(|id| host(id.trim()));
    let target = match check_request(requested.as_deref(), host_def.as_ref()) {
        Ok(t) => t,
        Err(e) => return ActionResult::fail(e),
    };
    switch_to(target, |t| async move {
        let name = t.host_id().map(host_name).unwrap_or_default();
        if let Some(id) = t.host_id() {
            ensure_connected(id).await?;
        }
        let d = crate::client::docker_for(&t).await?;
        crate::client::timed(std::time::Duration::from_secs(10), d.ping())
            .await
            .map(|_| ())
            .map_err(|e| format!("Docker on {name} did not answer: {e}"))
    })
    .await
}

/// At startup: a persisted remote context whose host was deleted falls back
/// to this computer.
pub fn validate_persisted() {
    if let Target::Remote(id) = current() {
        if host(&id).is_none() {
            log::info!("docker: remote context {id} no longer exists — using this computer");
            set_current(&Target::Local);
        }
    }
}

/// Test helper: force the context without probing / persisting.
#[cfg(test)]
pub fn force(t: Target) {
    *CURRENT.write() = Some(t);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn source_ids() {
        assert_eq!(source_id(None, "hosh-postgres-1"), "docker:hosh-postgres-1");
        assert_eq!(source_id(Some("h-1"), "pg"), "remote:h-1:docker:pg");
    }

    #[test]
    fn persisted_values() {
        assert_eq!(target_from_store(None), Target::Local);
        assert_eq!(target_from_store(Some(&Value::Null)), Target::Local);
        assert_eq!(target_from_store(Some(&json!(42))), Target::Local);
        assert_eq!(target_from_store(Some(&json!("bad id with spaces"))), Target::Local);
        assert_eq!(target_from_store(Some(&json!("6f1c2a"))), Target::Remote("6f1c2a".into()));
    }

    #[test]
    fn request_validation() {
        let host = json!({ "id": "h1", "name": "prod-db", "dockerAvailable": true });
        assert_eq!(check_request(None, None), Ok(Target::Local));
        assert_eq!(check_request(Some("  "), None), Ok(Target::Local));
        assert_eq!(check_request(Some("h1"), Some(&host)), Ok(Target::Remote("h1".into())));
        let unchecked = json!({ "id": "h1", "name": "x", "dockerAvailable": null });
        assert_eq!(check_request(Some("h1"), Some(&unchecked)), Ok(Target::Remote("h1".into())));
        assert_eq!(check_request(Some("h1"), None).unwrap_err(), "Unknown remote host: h1");
        assert_eq!(check_request(Some("../x"), Some(&host)).unwrap_err(), "Invalid remote host id");
        let no_docker = json!({ "id": "h1", "name": "prod-db", "dockerAvailable": false });
        assert!(check_request(Some("h1"), Some(&no_docker)).unwrap_err().starts_with("Docker is not available on prod-db"));
    }

    #[test]
    fn read_only_refusal() {
        let ro = |id: &str| id == "prod";
        let name = |id: &str| format!("Server {id}");
        assert_eq!(write_refusal(&Target::Local, |_| true, name), None);
        assert_eq!(write_refusal(&Target::Remote("dev".into()), ro, name), None);
        let msg = write_refusal(&Target::Remote("prod".into()), ro, name).unwrap();
        assert!(msg.starts_with("Server prod is read-only"), "{msg}");
    }

    #[test]
    fn reset_on_host_status() {
        let remote = Target::Remote("h1".into());
        let st = |id: &str, state: &str| json!({ "id": id, "state": state, "latencyMs": null, "error": null, "tunnels": [], "connectedAt": null });
        assert_eq!(reset_reason(&remote, &st("h1", "disconnected")), Some(("h1".into(), "disconnected".into())));
        assert_eq!(
            reset_reason(&remote, &st("h1", "error")),
            Some(("h1".into(), "disconnected (connection error)".into()))
        );
        let mut e = st("h1", "error");
        e["error"] = json!("Connection reset by peer");
        assert_eq!(reset_reason(&remote, &e).unwrap().1, "disconnected (Connection reset by peer)");
        assert_eq!(reset_reason(&remote, &st("h1", "connected")), None);
        assert_eq!(reset_reason(&remote, &st("h1", "connecting")), None);
        assert_eq!(reset_reason(&remote, &st("h2", "disconnected")), None); // another host
        assert_eq!(reset_reason(&Target::Local, &st("h1", "disconnected")), None);
        assert_eq!(reset_reason(&remote, &json!(null)), None);
        assert_eq!(reset_reason(&remote, &json!({ "id": "h1" })), None);
    }

    #[test]
    fn connect_decisions() {
        let list = json!([{ "id": "a", "state": "connected" }, { "id": "b", "state": "disconnected" }]);
        assert!(!needs_connect(&list, "a"));
        assert!(needs_connect(&list, "b"));
        assert!(needs_connect(&list, "c")); // not in the list yet
        assert_eq!(connect_error(&json!({ "id": "b", "state": "connected" })), None);
        assert_eq!(connect_error(&json!({ "id": "b", "state": "error", "error": "Permission denied (publickey)" })).as_deref(), Some("Permission denied (publickey)"));
        assert_eq!(connect_error(&json!({ "id": "b", "state": "disconnected", "error": null })).as_deref(), Some("the SSH connection failed"));
    }

    /// `remote:status` for the current host (disconnected / error) switches the
    /// context back to this computer and emits contextChanged(null) + changed;
    /// other hosts / states are ignored.
    #[tokio::test]
    async fn host_disconnect_resets_context() {
        let _serial = crate::TEST_SERIAL.lock().await;
        let seen: Arc<parking_lot::Mutex<Vec<(String, Value)>>> = Arc::default();
        let subs: Vec<u64> = ["docker:contextChanged", "docker:changed"]
            .iter()
            .map(|ch| {
                let s = seen.clone();
                let ch = ch.to_string();
                devflow_core::subscribe(&ch.clone(), move |a| s.lock().push((ch.clone(), a.first().cloned().unwrap_or(Value::Null))))
            })
            .collect();
        subscribe_remote_status();
        force(Target::Remote("h1".into()));
        let status = |id: &str, state: &str| json!({ "id": id, "state": state, "error": null, "tunnels": [] });

        // irrelevant updates
        emit!("remote:status", status("h2", "disconnected"));
        emit!("remote:status", status("h1", "connected"));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert_eq!(current(), Target::Remote("h1".into()));
        assert!(seen.lock().is_empty());

        // the current host drops
        emit!("remote:status", status("h1", "error"));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while current() != Target::Local {
            assert!(std::time::Instant::now() < end, "context not reset");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            seen.lock().clone(),
            vec![("docker:contextChanged".to_string(), Value::Null), ("docker:changed".to_string(), Value::Null)]
        );
        // a late duplicate is a no-op
        assert!(!fall_back_to_local("h1", "disconnected").await);
        assert_eq!(seen.lock().len(), 2);
        for s in subs {
            devflow_core::events::unsubscribe(s);
        }
    }

    /// Switching emits contextChanged(hostId) then changed, persists in memory,
    /// refuses when the probe fails, and is a no-op for the current target.
    #[tokio::test]
    async fn switching_state_and_events() {
        let _serial = crate::TEST_SERIAL.lock().await;
        force(Target::Local);
        let seen: Arc<parking_lot::Mutex<Vec<(String, Value)>>> = Arc::default();
        let subs: Vec<u64> = ["docker:contextChanged", "docker:changed"]
            .iter()
            .map(|ch| {
                let s = seen.clone();
                let ch = ch.to_string();
                devflow_core::subscribe(&ch.clone(), move |a| s.lock().push((ch.clone(), a.first().cloned().unwrap_or(Value::Null))))
            })
            .collect();

        // probe failure: nothing changes, nothing emitted
        let r = switch_to(Target::Remote("h1".into()), |_| async { Err("tunnel failed".to_string()) }).await;
        assert_eq!(r, ActionResult::fail("tunnel failed"));
        assert_eq!(current(), Target::Local);
        assert!(seen.lock().is_empty());

        // local → remote
        let probed: Arc<parking_lot::Mutex<Option<Target>>> = Arc::default();
        let p = probed.clone();
        let r = switch_to(Target::Remote("h1".into()), move |t| async move {
            *p.lock() = Some(t);
            Ok(())
        })
        .await;
        assert_eq!(r, ActionResult::success());
        assert_eq!(*probed.lock(), Some(Target::Remote("h1".into())));
        assert_eq!(current(), Target::Remote("h1".into()));
        assert_eq!(
            seen.lock().clone(),
            vec![("docker:contextChanged".to_string(), json!("h1")), ("docker:changed".to_string(), Value::Null)]
        );

        // same target again: no probe, no events
        seen.lock().clear();
        let r = switch_to(Target::Remote("h1".into()), |_| async { panic!("must not probe") }).await;
        assert!(r.ok);
        assert!(seen.lock().is_empty());

        // back to this computer
        let r = switch_to(Target::Local, |_| async { Ok(()) }).await;
        assert!(r.ok);
        assert_eq!(current(), Target::Local);
        assert_eq!(
            seen.lock().clone(),
            vec![("docker:contextChanged".to_string(), Value::Null), ("docker:changed".to_string(), Value::Null)]
        );
        for s in subs {
            devflow_core::events::unsubscribe(s);
        }
    }
}
