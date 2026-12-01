//! SSH remote hosts (contract: src/shared/remote.ts).
//!
//! CONTRACT for other crates (devflow-data, devflow-docker) — keep these
//! public signatures stable; extend freely:
//! * [`tunnel_tcp`] / [`tunnel_unix`] open (or reuse) a local port forward on
//!   127.0.0.1 through the host's SSH session and return the local address.
//! * [`exec`] runs a non-interactive command on the host.
//! * [`host`] / [`hosts`] read the saved host definitions.
//! * [`is_read_only`] tells callers to refuse writes on that host.
//!
//! Channels (args → result), all registered by [`register`]:
//!
//! | channel | args | result |
//! |---|---|---|
//! | `remote:hosts` | `[]` | `RemoteHost[]` |
//! | `remote:saveHost` | `[RemoteHostInput]` | `ActionResult & { host? }` |
//! | `remote:deleteHost` | `[id]` | `ActionResult` |
//! | `remote:pickKey` | `[]` | `string \| null` |
//! | `remote:test` | `[RemoteHostInput]` | `RemoteTestResult` |
//! | `remote:trustHostKey` | `[id, fingerprint]` | `ActionResult` |
//! | `remote:connect` / `remote:disconnect` | `[id]` | `HostStatus` |
//! | `remote:status` | `[]` | `HostStatus[]` |
//! | `remote:terminal` | `[id]` | `{ ok, sessionId?, error? }` |
//! | `remote:metrics` | `[id]` | `HostMetrics` (rejects on error) |
//! | `remote:services` | `[id]` | `RemoteService[]` (rejects on error) |
//! | `remote:serviceAction` | `[id, unit, 'start'\|'stop'\|'restart']` | `ServiceActionResult` |
//! | `remote:processes` | `[id]` | `RemoteProcess[]` (rejects on error) |
//! | `remote:logs` | `[id, unit\|null, lines]` | `RemoteLogLine[]` (rejects on error) |
//!
//! Event: `remote:status (HostStatus)` on every state/tunnel/latency change.
//!
//! Security model: host keys are trust-on-first-use — `remote:test` reports
//! the presented key, `remote:trustHostKey` pins it, every later connection
//! (russh and ssh.exe alike) requires exactly that key; a changed key is a
//! hard error. Secrets are DPAPI-encrypted in the store and never placed on
//! a command line, and a password is never sent to a server whose key is not
//! pinned. Remote scripts are fed to `sh -s` on stdin; user input is
//! validated strictly and single-quoted. Tunnels listen on 127.0.0.1 only and
//! serve only processes of the Windows user running DevFlow.

mod argv;
mod hostkey;
mod peer;
mod secret;
mod server;
mod session;
mod ssh;
mod store;
pub mod types;
mod validate;

#[cfg(test)]
mod inproc_tests;
#[cfg(test)]
mod it;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use devflow_core::host::{host as ui_host, FileFilter};
use devflow_core::types::ActivityLevel;
use devflow_core::{activity, handle, handle_blocking, json, license, Args};
use parking_lot::Mutex;

pub use serde_json::Value;
pub use types::*;
pub use validate::shell_quote;

/// Output of a remote command.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl ExecOutput {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

pub(crate) fn shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------- public Rust API

/// Saved host definitions as JSON (shape of `RemoteHost` in src/shared/remote.ts).
/// Reads the store directly — usable before [`start`] runs.
pub fn hosts() -> Vec<Value> {
    store::records().iter().filter_map(|r| serde_json::to_value(&r.host).ok()).collect()
}

pub fn host(id: &str) -> Option<Value> {
    store::record(id).and_then(|r| serde_json::to_value(&r.host).ok())
}

/// Writes must be refused on this host (environment production / user
/// choice). Unknown hosts are read-only.
pub fn is_read_only(host_id: &str) -> bool {
    store::record(host_id).map(|r| r.host.read_only).unwrap_or(true)
}

/// Forward `127.0.0.1:<ephemeral>` → `remote_host:remote_port` (as seen from the
/// SSH server). Connects the session if needed; reuses an existing forward for
/// the same target and purpose; `purpose` is shown in the UI's tunnel list.
/// The target is probed once, so an unreachable service fails here.
pub async fn tunnel_tcp(host_id: &str, remote_host: &str, remote_port: u16, purpose: &str) -> Result<SocketAddr, String> {
    let h = validate::forward_host(remote_host)?;
    if remote_port == 0 {
        return Err("tunnel: invalid remote port 0".into());
    }
    session::open_tunnel(host_id, session::Target::Tcp { host: h, port: remote_port }, purpose).await
}

/// Forward `127.0.0.1:<ephemeral>` → a unix socket on the server (e.g.
/// `/var/run/docker.sock`) via `direct-streamlocal@openssh.com`.
pub async fn tunnel_unix(host_id: &str, socket_path: &str, purpose: &str) -> Result<SocketAddr, String> {
    let path = validate::socket_path(socket_path)?;
    session::open_tunnel(host_id, session::Target::Unix { path }, purpose).await
}

/// Close forwards opened for `purpose` (e.g. when a data source disconnects).
pub async fn close_tunnels(host_id: &str, purpose: &str) {
    session::close_tunnels(host_id, purpose);
}

/// Run a non-interactive command (`sh -c` semantics on the server — it is fed
/// to `sh -s` on stdin, so the user's login shell does not matter) with a
/// timeout. stdin is empty (/dev/null); stdout/stderr are capped at 8 MB each.
/// The session counts as in use while the command runs (no idle close).
pub async fn exec(host_id: &str, command: &str, timeout: Duration) -> Result<ExecOutput, String> {
    if command.contains('\0') {
        return Err("exec: invalid command".into());
    }
    let _busy = session::busy(host_id);
    let h = session::ensure(host_id, false).await?;
    ssh::exec(&h, "sh -s", Some(ssh::sh_script(command).as_bytes()), timeout, ssh::OUTPUT_CAP).await
}

/// Argv for an interactive `ssh.exe` session to this host (for the app
/// terminal): `[<…\OpenSSH\ssh.exe>, "-t", "-F", "none", "-p", "22",
/// "-o", "IdentityFile=…", "-o", …, "--", "user@host", …command]`. `extra` may
/// start with `-t`/`-tt`/`-T` (hoisted before `--`); the remaining words are
/// the remote command, joined by ssh and run by the remote login shell — quote
/// them with [`shell_quote`]. Writes the host's pinned `known_hosts` file;
/// errors when no key is trusted (and in guest mode).
pub fn ssh_argv(host_id: &str, extra: &[&str]) -> Result<Vec<String>, String> {
    if let Some(e) = guest() {
        return Err(e);
    }
    let rec = store::record(host_id).ok_or_else(|| format!("Unknown remote host \"{host_id}\"."))?;
    let kh = argv::write_known_hosts(&rec)?;
    argv::build(&argv::ssh_exe(), &rec, &kh, extra)
}

/// Current status of one host (never connects).
pub fn status(host_id: &str) -> HostStatus {
    session::status(host_id)
}

/// Connect (if needed) and keep the session; same as `remote:connect`.
pub async fn connect(host_id: &str) -> HostStatus {
    session::connect(host_id).await
}

// ---------------------------------------------------------------- handlers

fn guest() -> Option<String> {
    license::is_guest().then(|| license::GUEST_ACTION_ERROR.to_string())
}

async fn save_host(input: Value) -> SaveHostResult {
    let fail = |e: String| SaveHostResult { ok: false, error: Some(e), host: None };
    if let Some(e) = guest() {
        return fail(e);
    }
    let input: RemoteHostInput = match serde_json::from_value(input) {
        Ok(i) => i,
        Err(e) => return fail(format!("Invalid host: {e}")),
    };
    let existing = input.id.as_deref().filter(|s| !s.is_empty()).and_then(store::record);
    let id = existing.as_ref().map(|r| r.host.id.clone()).unwrap_or_else(devflow_core::new_id);
    let rec = match store::build_record(&input, existing.as_ref(), &id) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    // merged with the CURRENT record under the store lock (a trust / connect
    // that finished meanwhile is kept)
    let (rec, previous) = match store::save_edit(rec, existing.is_some()) {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    if previous.as_ref().is_some_and(|p| !p.same_endpoint(&rec) || p.host_key != rec.host_key) {
        // settings that affect the connection changed: drop the old session
        // before answering, so a connect right after the save is not killed
        argv::remove_known_hosts(&id);
        session::disconnect(&id).await;
    }
    session::forget_failure(&id);
    if existing.is_none() {
        activity(ActivityLevel::Info, "Remote host added", &format!("{} ({})", rec.host.name, rec.label()));
    }
    SaveHostResult { ok: true, error: None, host: Some(rec.host) }
}

async fn delete_host(id: String) -> ActionResult {
    if let Some(e) = guest() {
        return ActionResult::fail(e);
    }
    // the record goes first: a connect racing with the delete then fails
    // ("unknown host") instead of leaving a live session to a deleted host
    let removed = store::remove(&id);
    session::remove(&id).await;
    server::forget_host(&id);
    argv::remove_known_hosts(&id);
    match removed {
        Some(r) => {
            activity(ActivityLevel::Info, "Remote host removed", &format!("{} ({})", r.host.name, r.label()));
            ActionResult::success()
        }
        None => ActionResult::fail(format!("Unknown remote host \"{id}\".")),
    }
}

/// Keys presented during `remote:test` (endpoint → key, when) so
/// `remote:trustHostKey` pins the full key the user actually saw.
static PRESENTED: LazyLock<Mutex<HashMap<String, (String, Instant)>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
const PRESENTED_TTL: Duration = Duration::from_secs(30 * 60);

fn presented_key_slot(host: &str, port: u16) -> String {
    hostkey::known_hosts_pattern(host, port)
}

fn remember_presented(host: &str, port: u16, key: &russh::keys::PublicKey) {
    let mut m = PRESENTED.lock();
    m.retain(|_, (_, at)| at.elapsed() < PRESENTED_TTL);
    m.insert(presented_key_slot(host, port), (hostkey::to_openssh(key), Instant::now()));
}

fn key_info(key: &russh::keys::PublicKey, m: hostkey::KeyMatch) -> HostKeyInfo {
    HostKeyInfo {
        algorithm: hostkey::algorithm(key),
        fingerprint: hostkey::fingerprint(key),
        known: m != hostkey::KeyMatch::Unknown,
        changed: m == hostkey::KeyMatch::Changed,
    }
}

/// The server is reachable but its key is not pinned yet: a password is not
/// sent to it (a man-in-the-middle on first use would receive it in clear).
pub(crate) const UNTRUSTED_NO_PASSWORD: &str = "The server answered, but its host key is not trusted yet — the password is only sent to a \
     server whose key you trusted. Compare the fingerprint below with the server, trust it, then test again.";

/// `remote:test` — connect with any host key (reported), probe, disconnect.
/// Authentication happens only when it cannot leak a secret: never when the
/// key CHANGED (nothing is sent), and with password auth only when the key is
/// already trusted. Key / agent logins (a signature bound to this session,
/// useless to anyone else) also run against a not-yet-trusted key.
async fn test_host(input: Value) -> RemoteTestResult {
    if let Some(e) = guest() {
        return RemoteTestResult::fail(e);
    }
    let input: RemoteHostInput = match serde_json::from_value(input) {
        Ok(i) => i,
        Err(e) => return RemoteTestResult::fail(format!("Invalid host: {e}")),
    };
    let existing = input.id.as_deref().filter(|s| !s.is_empty()).and_then(store::record);
    let id = existing.as_ref().map(|r| r.host.id.clone()).unwrap_or_else(|| "unsaved-test".to_string());
    let rec = match store::build_record(&input, existing.as_ref(), &id) {
        Ok(r) => r,
        Err(e) => return RemoteTestResult::fail(e),
    };
    let secret = match rec.secret() {
        Ok(s) => s,
        Err(e) => return RemoteTestResult::fail(e),
    };
    let t0 = Instant::now();
    let mut hs = match ssh::handshake(&rec.host.host, rec.host.port, true, ssh::Pin::of(&rec)).await {
        Ok(hs) => hs,
        Err(f) => {
            let mut r = RemoteTestResult::fail(f.msg);
            if let Some(k) = &f.key {
                remember_presented(&rec.host.host, rec.host.port, k);
                let m = hostkey::compare(k, rec.host_key.as_deref(), rec.host.host_key_fingerprint.as_deref());
                r.host_key = Some(key_info(k, m));
                r.needs_host_key_trust = Some(m != hostkey::KeyMatch::Trusted);
            }
            return r;
        }
    };
    let key = hs.key.clone();
    remember_presented(&rec.host.host, rec.host.port, &key);
    let m = hostkey::compare(&key, rec.host_key.as_deref(), rec.host.host_key_fingerprint.as_deref());
    let mut result = RemoteTestResult {
        host_key: Some(key_info(&key, m)),
        needs_host_key_trust: Some(m != hostkey::KeyMatch::Trusted),
        ..Default::default()
    };
    if m == hostkey::KeyMatch::Changed {
        ssh::close(&hs.handle).await;
        result.error = Some(hostkey::changed_key_error(
            &rec.host.host,
            rec.host.port,
            &hostkey::fingerprint(&key),
            rec.host.host_key_fingerprint.as_deref().unwrap_or("the pinned key"),
        ));
        return result;
    }
    if m == hostkey::KeyMatch::Unknown && rec.host.auth == RemoteAuth::Password {
        drop(secret);
        ssh::close(&hs.handle).await;
        result.error = Some(UNTRUSTED_NO_PASSWORD.into());
        return result;
    }
    let auth = tokio::time::timeout(ssh::AUTH_TIMEOUT, ssh::authenticate(&mut hs.handle, &rec, secret.as_ref().map(|s| s.expose()))).await;
    drop(secret);
    match auth {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            ssh::close(&hs.handle).await;
            result.error = Some(e.msg);
            return result;
        }
        Err(_) => {
            ssh::close(&hs.handle).await;
            result.error = Some("Timed out while authenticating.".into());
            return result;
        }
    }
    let latency = ssh::ping(&hs.handle).await.unwrap_or_else(|| t0.elapsed().as_millis() as u64);
    let probe = ssh::probe(&hs.handle).await;
    ssh::close(&hs.handle).await;
    result.ok = true;
    result.latency_ms = Some(latency);
    result.os = Some(probe.as_ref().and_then(|p| p.os.clone()));
    result.docker_available = Some(probe.as_ref().map(|p| p.docker));
    if m == hostkey::KeyMatch::Trusted {
        if let (Some(e), Some(p)) = (&existing, &probe) {
            if e.same_endpoint(&rec) {
                store::mutate(&e.host.id, |r| {
                    r.host.os = p.os.clone();
                    r.host.docker_available = Some(p.docker);
                });
            }
        }
    }
    result
}

/// Same server address (host case-insensitive, port).
fn same_host_port(a: &store::HostRecord, b: &store::HostRecord) -> bool {
    a.host.host.eq_ignore_ascii_case(&b.host.host) && a.host.port == b.host.port
}

async fn trust_host_key(id: String, fingerprint: String) -> ActionResult {
    if let Some(e) = guest() {
        return ActionResult::fail(e);
    }
    let Some(rec) = store::record(&id) else { return ActionResult::fail(format!("Unknown remote host \"{id}\".")) };
    let fp = fingerprint.trim().to_string();
    if !fp.starts_with("SHA256:") || fp.len() < 20 {
        return ActionResult::fail("Invalid fingerprint (expected SHA256:…).");
    }
    let slot = presented_key_slot(&rec.host.host, rec.host.port);
    let cached = PRESENTED
        .lock()
        .get(&slot)
        .filter(|(_, at)| at.elapsed() < PRESENTED_TTL)
        .and_then(|(k, _)| hostkey::parse_openssh(k))
        .filter(|k| hostkey::fingerprint(k) == fp);
    let key = match cached {
        Some(k) => k,
        None => {
            // not seen recently: fetch the key now (no authentication) and compare
            match ssh::handshake(&rec.host.host, rec.host.port, true, ssh::Pin::of(&rec)).await {
                Ok(hs) => {
                    ssh::close(&hs.handle).await;
                    let actual = hostkey::fingerprint(&hs.key);
                    if actual != fp {
                        return ActionResult::fail(format!(
                            "The server now presents {actual}, not {fp}. Test the connection again and compare the fingerprints."
                        ));
                    }
                    hs.key
                }
                Err(f) => return ActionResult::fail(f.msg),
            }
        }
    };
    let pinned = hostkey::to_openssh(&key);
    // the key belongs to the endpoint read above: refuse to pin it if the
    // host / port was edited while we were fetching it
    let applied = store::mutate(&id, |r| {
        if !same_host_port(r, &rec) {
            return None;
        }
        let previous = r.host_key.replace(pinned.clone());
        r.host.host_key_fingerprint = Some(fp.clone());
        r.host.host_key_algorithm = Some(hostkey::algorithm(&key));
        Some(previous)
    });
    let previous = match applied {
        None => return ActionResult::fail(format!("Unknown remote host \"{id}\".")),
        Some((_, None)) => {
            return ActionResult::fail("The server's address changed while its key was being checked — test the connection again.")
        }
        Some((_, Some(previous))) => previous,
    };
    if previous.as_deref().is_some_and(|p| p != pinned) {
        session::disconnect(&id).await;
    }
    // "not trusted yet" / "key changed" no longer holds: no back-off
    session::forget_failure(&id);
    argv::remove_known_hosts(&id);
    activity(ActivityLevel::Info, "Host key trusted", &format!("{} — {} {fp}", rec.label(), hostkey::algorithm(&key)));
    ActionResult::success()
}

async fn open_terminal(id: String) -> TerminalResult {
    let fail = |e: String| TerminalResult { ok: false, session_id: None, error: Some(e) };
    if let Some(e) = guest() {
        return fail(e);
    }
    let Some(rec) = store::record(&id) else { return fail(format!("Unknown remote host \"{id}\".")) };
    let argv = match ssh_argv(&id, &[]) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let opts = json!({
        "shell": "custom",
        "command": argv,
        "title": format!("{}@{}", rec.host.user, rec.host.host),
        "cols": 120,
        "rows": 32,
    });
    match devflow_core::call("term:create", vec![opts]).await {
        Ok(v) => serde_json::from_value::<TerminalResult>(v).unwrap_or_else(|e| fail(format!("term:create: {e}"))),
        Err(e) => fail(e),
    }
}

/// Run a dashboard script on a connected host.
async fn script(id: &str, script: &str) -> Result<(ExecOutput, HashMap<String, String>), String> {
    if store::record(id).is_none() {
        return Err(format!("Unknown remote host \"{id}\"."));
    }
    let _busy = session::busy(id);
    let h = session::ensure(id, true).await?;
    let out = ssh::run_script(&h, script, server::SCRIPT_TIMEOUT).await?;
    let secs = server::sections(&out.stdout);
    server::check_platform(&out.stdout, &out.stderr, &secs)?;
    Ok((out, secs))
}

async fn metrics(id: String) -> Result<HostMetrics, String> {
    let prev = server::prev_sample(&id);
    let (_, secs) = script(&id, &server::metrics_script(prev.is_none())).await?;
    let (m, sample) = server::build_metrics(&secs, prev, devflow_core::now_ms())?;
    server::remember_sample(&id, sample);
    Ok(m)
}

async fn services(id: String) -> Result<Vec<RemoteService>, String> {
    let (_, secs) = script(&id, server::SERVICES_SCRIPT).await?;
    if secs.contains_key("nosystemd") {
        return Err(server::NO_SYSTEMD.into());
    }
    Ok(server::parse_services(
        secs.get("units").map(String::as_str).unwrap_or(""),
        secs.get("files").map(String::as_str).unwrap_or(""),
    ))
}

async fn service_action(id: String, unit: String, action: String) -> ServiceActionResult {
    if let Some(e) = guest() {
        return ServiceActionResult::fail(e);
    }
    let Some(rec) = store::record(&id) else { return ServiceActionResult::fail(format!("Unknown remote host \"{id}\".")) };
    if rec.host.read_only {
        return ServiceActionResult::fail(format!("{} is read-only — service control is disabled for this host.", rec.host.name));
    }
    if !matches!(action.as_str(), "start" | "stop" | "restart") {
        return ServiceActionResult::fail(format!("Unknown service action \"{action}\"."));
    }
    let unit = match validate::unit_name(&unit, true) {
        Ok(u) => u,
        Err(e) => return ServiceActionResult::fail(e),
    };
    let busy = session::busy(&id);
    let h = match session::ensure(&id, true).await {
        Ok(h) => h,
        Err(e) => return ServiceActionResult::fail(e),
    };
    let out = ssh::run_script(&h, &server::service_action_script(&unit, &action), Duration::from_secs(90)).await;
    drop(busy);
    let out = match out {
        Ok(o) => o,
        Err(e) => return ServiceActionResult::fail(e),
    };
    match server::classify_action(out.code, &out.stderr) {
        server::ActionOutcome::Ok => {
            let title = match action.as_str() {
                "start" => "Service Started",
                "stop" => "Service Stopped",
                _ => "Service Restarted",
            };
            activity(ActivityLevel::Ok, title, &format!("{unit} on {}", rec.host.name));
            ServiceActionResult { ok: true, error: None, needs_sudo: None }
        }
        server::ActionOutcome::NeedsSudo => ServiceActionResult {
            ok: false,
            error: Some(format!(
                "Controlling services needs root, and passwordless sudo is not set up for \"{}\" on this server. \
                 Open a terminal and run: sudo systemctl {action} {unit}",
                rec.host.user
            )),
            needs_sudo: Some(true),
        },
        server::ActionOutcome::Failed(e) => ServiceActionResult::fail(e),
    }
}

async fn processes(id: String) -> Result<Vec<RemoteProcess>, String> {
    let (_, secs) = script(&id, &server::processes_script()).await?;
    if secs.contains_key("nops") {
        return Err(server::NO_PROCPS.into());
    }
    Ok(server::parse_ps(secs.get("ps").map(String::as_str).unwrap_or("")))
}

async fn logs(id: String, unit: Option<String>, lines: u32) -> Result<Vec<RemoteLogLine>, String> {
    let unit = match unit.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
        Some(u) => Some(validate::unit_name(u, false)?),
        None => None,
    };
    let lines = if lines == 0 { 200 } else { lines.min(server::MAX_LOG_LINES) };
    let (out, secs) = script(&id, &server::logs_script(unit.as_deref(), lines)).await?;
    if secs.contains_key("nojournal") {
        return Err(server::NO_JOURNAL.into());
    }
    let parsed = server::parse_journal(secs.get("log").map(String::as_str).unwrap_or(""));
    if parsed.is_empty() && server::journal_permission_problem(&out.stderr) {
        return Err("The SSH user cannot read the system journal — add it to the `systemd-journal` (or `adm`) group.".into());
    }
    if parsed.is_empty() && !out.ok() {
        let e = out.stderr.trim();
        if !e.is_empty() {
            return Err(format!("journalctl: {e}"));
        }
    }
    Ok(parsed)
}

fn pick_key() -> Option<String> {
    let default_dir = dirs::home_dir().map(|h| h.join(".ssh")).filter(|d| d.is_dir());
    let filters: [FileFilter; 0] = [];
    ui_host().pick_file("Choose a private key", &filters, default_dir.as_deref()).map(|p| p.to_string_lossy().into_owned())
}

pub fn register() {
    handle("remote:hosts", |_a: Args| async move { Ok(store::records().into_iter().map(|r| r.host).collect::<Vec<_>>()) });
    handle("remote:saveHost", |a: Args| async move { Ok(save_host(a.raw(0).clone()).await) });
    handle("remote:deleteHost", |a: Args| async move { Ok(delete_host(a.str(0)?).await) });
    handle_blocking("remote:pickKey", |_a| Ok(pick_key()));
    handle("remote:test", |a: Args| async move { Ok(test_host(a.raw(0).clone()).await) });
    handle("remote:trustHostKey", |a: Args| async move { Ok(trust_host_key(a.str(0)?, a.str(1)?).await) });
    handle("remote:connect", |a: Args| async move { Ok(session::connect(&a.str(0)?).await) });
    handle("remote:disconnect", |a: Args| async move { Ok(session::disconnect(&a.str(0)?).await) });
    handle("remote:status", |_a: Args| async move { Ok(session::statuses()) });
    handle("remote:terminal", |a: Args| async move { Ok(open_terminal(a.str(0)?).await) });
    handle("remote:metrics", |a: Args| async move { metrics(a.str(0)?).await });
    handle("remote:services", |a: Args| async move { services(a.str(0)?).await });
    handle("remote:serviceAction", |a: Args| async move {
        Ok(service_action(a.str(0)?, a.opt_str(1).unwrap_or_default(), a.opt_str(2).unwrap_or_default()).await)
    });
    handle("remote:processes", |a: Args| async move { processes(a.str(0)?).await });
    handle("remote:logs", |a: Args| async move {
        let lines = a.opt::<f64>(2).filter(|n| n.is_finite() && *n > 0.0).map(|n| n.min(u32::MAX as f64) as u32).unwrap_or(200);
        logs(a.str(0)?, a.opt_str(1), lines).await
    });
}

pub async fn start() {
    // idle sweeper: sessions without tunnels, unused for IDLE_AFTER
    tokio::spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if shutting_down() {
                return;
            }
            session::idle_sweep(session::IDLE_AFTER).await;
        }
    });
}

pub async fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
    session::shutdown_all().await;
}
