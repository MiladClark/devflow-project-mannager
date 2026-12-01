//! In-app updater (port of `electron/lib/updater.ts`, `electron/ipc/updates.ts`
//! and the update polling of `electron/lib/notify.ts` / `main.ts`).
//!
//! electron-updater is replaced by: DevTune check → GitHub `latest.yml` →
//! streamed download (HTTP Range pause/resume) into
//! `%TEMP%\devflow-update\` → SHA-512 verification → the Tauri NSIS installer
//! launched with `/S /UPDATE /R /ARGS` (silent, update mode, relaunch the app
//! afterwards — the same switches tauri-plugin-updater passes in "quiet"
//! mode), then `host().exit_now(0)`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use base64::Engine;
use devflow_core::{emit, handle, json, runtime, Args, Value};
use parking_lot::Mutex;
use serde::Serialize;
use sha2::Digest;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;

use crate::updates::{self, normalize_version, Artifact};
use crate::util::{self, js_truthy, put};

const PACKAGED_ONLY: &str = "Updates are only available in the packaged app.";
/// NSIS switches: silent, Tauri update mode (keeps the user's shortcut
/// choices), relaunch the app after install, no extra app args.
pub const NSIS_ARGS: &str = "/S /UPDATE /R /ARGS";

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProgress {
    pub phase: &'static str,
    pub percent: u32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_received: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_total: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes_per_sec: Option<u64>,
}

impl UpdateProgress {
    fn new(phase: &'static str, percent: u32, message: &str, version: Option<String>) -> Self {
        Self {
            phase,
            percent,
            message: message.to_string(),
            version,
            error: None,
            bytes_received: None,
            bytes_total: None,
            bytes_per_sec: None,
        }
    }
    fn failed(message: &str, error: &str, version: Option<String>) -> Self {
        Self { error: Some(error.to_string()), ..Self::new("error", 0, message, version) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Abort {
    Pause,
    Cancel,
}

#[derive(Debug, Clone)]
struct Pending {
    version: String,
    required: bool,
    /// raw `releaseNotes` (string | null | absent)
    release_notes: Option<Value>,
}

impl Pending {
    fn to_json(&self) -> Value {
        let mut m = serde_json::Map::new();
        m.insert("version".into(), json!(self.version));
        m.insert("required".into(), json!(self.required));
        put(&mut m, "releaseNotes", self.release_notes.clone());
        Value::Object(m)
    }
}

#[derive(Default)]
struct State {
    pending: Option<Pending>,
    /// electron-updater's `updaterInfo`: the resolved installer artifact
    artifact: Option<Artifact>,
    abort_tx: Option<watch::Sender<bool>>,
    abort_reason: Option<Abort>,
    update_active: bool,
    active_required: bool,
    ready: bool,
    /// (received, total)
    last_progress: Option<(u64, Option<u64>)>,
    installer: Option<PathBuf>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

/// Mirror `isRequiredUpdateActive()` into the shared runtime flag the shell
/// reads on window close.
fn sync_flags(s: &State) {
    runtime::set_flag("updateRequiredActive", (s.update_active || s.ready) && s.active_required);
}

fn emit_progress(p: &UpdateProgress) {
    emit!("updates:progress", p);
}

fn percent_of(received: u64, total: Option<u64>) -> u32 {
    match total {
        Some(t) if t > 0 => ((received as f64 / t as f64) * 100.0).round().clamp(0.0, 100.0) as u32,
        _ => 0,
    }
}

// ---------------------------------------------------------------- diagnostics

fn updater_log_path() -> PathBuf {
    util::data_dir().join("logs").join("updater.log")
}

/// `appendUpdaterLog(level, message)` — never fails the update.
pub fn append_log(level: &str, message: &str) {
    let path = updater_log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{} [{level}] {message}", util::iso_now());
    }
}

fn install_attempt_path() -> PathBuf {
    util::data_dir().join("pending-update-install.json")
}

fn write_install_attempt(target_version: &str) -> Result<(), String> {
    let attempt = json!({
        "fromVersion": util::app_version(),
        "targetVersion": target_version,
        "attemptedAt": util::iso_now(),
    });
    let text = serde_json::to_string_pretty(&attempt).map_err(|e| e.to_string())?;
    std::fs::write(install_attempt_path(), text).map_err(|e| e.to_string())
}

/// `consumePreviousInstallAttempt()` — the installer cannot report back, so
/// the next launch checks whether the recorded target version is running.
fn consume_previous_install_attempt() -> Option<UpdateProgress> {
    let marker = install_attempt_path();
    if !marker.exists() {
        return None;
    }
    let parsed = std::fs::read_to_string(&marker)
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()));
    let _ = std::fs::remove_file(&marker);
    let attempt = match parsed {
        Ok(v) => v,
        Err(e) => {
            append_log("WARN", &format!("Could not read install attempt marker: {e}"));
            return None;
        }
    };
    let s = |k: &str| attempt.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let (from, target) = (s("fromVersion"), s("targetVersion"));
    let current = util::app_version();
    if normalize_version(&target) == normalize_version(&current) {
        append_log("INFO", &format!("Update completed: {from} -> {target}"));
        return None;
    }
    let error = format!(
        "The previous update to {target} did not finish. DevFlow is still running {current}. Try again or run the latest Setup installer manually."
    );
    append_log("ERROR", &error);
    Some(UpdateProgress::failed("Previous update did not complete", &error, Some(target)))
}

// ---------------------------------------------------------------- fetch

/// `fetchLatestUpdate()`
pub async fn fetch_latest_update() -> Value {
    if !util::is_packaged() {
        // also covers isAutomaticUpdateSupported() (== packaged Setup install)
        return json!({ "ok": false, "error": PACKAGED_ONLY, "result": null });
    }
    if let Some(prev) = consume_previous_install_attempt() {
        emit_progress(&prev);
        return json!({ "ok": false, "error": prev.error, "result": null });
    }

    let result = updates::check_for_updates(Some(crate::licensing::resolved_server_url())).await;
    let latest_version = result
        .get("latest")
        .and_then(|l| l.get("version"))
        .filter(|v| js_truthy(v))
        .map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string()));
    let ok = result.get("ok").and_then(Value::as_bool) == Some(true);
    let available = result.get("updateAvailable").and_then(Value::as_bool) == Some(true);
    let Some(version) = latest_version.filter(|_| ok && available) else {
        let error = result.get("error").cloned().filter(|e| !e.is_null()).unwrap_or_else(|| json!("No update available"));
        return json!({ "ok": false, "error": error, "result": result });
    };

    match updates::resolve_github_artifact(&version, updates::update_channel()).await {
        Ok(artifact) => {
            let pending = Pending {
                version: version.clone(),
                required: result.get("required").map(js_truthy).unwrap_or(false),
                release_notes: result.get("latest").and_then(|l| l.get("releaseNotes")).cloned(),
            };
            let pj = pending.to_json();
            {
                let mut s = state().lock();
                append_log("INFO", &format!("Update metadata available for {}", artifact.version));
                s.artifact = Some(artifact);
                s.pending = Some(pending);
                s.ready = false;
                sync_flags(&s);
            }
            json!({ "ok": true, "result": result, "pending": pj })
        }
        Err(message) => {
            append_log("ERROR", &format!("Update metadata check failed: {message}"));
            json!({ "ok": false, "error": message, "result": result })
        }
    }
}

// ---------------------------------------------------------------- download

fn download_dir() -> PathBuf {
    std::env::temp_dir().join("devflow-update")
}

fn safe_file_name(name: &str) -> String {
    let cleaned: String =
        name.chars().map(|c| if "\\/:*?\"<>|".contains(c) || c.is_control() { '_' } else { c }).collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    if cleaned.is_empty() {
        "DevFlow-Manager-Setup.exe".into()
    } else {
        cleaned
    }
}

fn paths_for(art: &Artifact) -> (PathBuf, PathBuf) {
    let final_path = download_dir().join(safe_file_name(&art.file_name));
    let mut part = final_path.clone().into_os_string();
    part.push(".part");
    (final_path, PathBuf::from(part))
}

/// base64 SHA-512 of a file (electron-builder's checksum format).
pub fn sha512_base64(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut h = sha2::Sha512::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(base64::engine::general_purpose::STANDARD.encode(h.finalize()))
}

/// Compare against the manifest value (tolerates missing padding / hex form).
pub fn checksum_matches(expected: &str, actual_b64: &str) -> bool {
    let e = expected.trim();
    if e == actual_b64 || e.trim_end_matches('=') == actual_b64.trim_end_matches('=') {
        return true;
    }
    if e.len() == 128 && e.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(actual_b64) {
            return hex::encode(raw).eq_ignore_ascii_case(e);
        }
    }
    false
}

async fn verify_file(path: PathBuf, art: &Artifact) -> Result<(), String> {
    let meta = tokio::fs::metadata(&path).await.map_err(|e| e.to_string())?;
    if let Some(size) = art.size {
        if meta.len() != size {
            return Err(format!("Installer size mismatch: expected {size} bytes, got {}.", meta.len()));
        }
    }
    let actual = tokio::task::spawn_blocking(move || sha512_base64(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    if checksum_matches(&art.sha512, &actual) {
        Ok(())
    } else {
        Err(format!("sha512 checksum mismatch, expected {}, got {actual}", art.sha512))
    }
}

enum DlError {
    Aborted,
    Failed(String),
}

impl From<String> for DlError {
    fn from(s: String) -> Self {
        DlError::Failed(s)
    }
}

fn io_err(e: std::io::Error) -> DlError {
    DlError::Failed(e.to_string())
}

/// Parse `Content-Range: bytes a-b/total` → total.
fn content_range_total(v: &str) -> Option<u64> {
    v.rsplit('/').next().and_then(|t| t.trim().parse().ok())
}

/// Stream the installer to `<name>.part` (resuming with `Range`), verify it,
/// then rename to its final name.
async fn download(art: &Artifact, mut abort: watch::Receiver<bool>) -> Result<PathBuf, DlError> {
    let version = Some(art.version.clone());
    let (final_path, part) = paths_for(art);
    tokio::fs::create_dir_all(download_dir()).await.map_err(io_err)?;

    // a previously completed + verified installer is reused
    if final_path.exists() {
        if verify_file(final_path.clone(), art).await.is_ok() {
            return Ok(final_path);
        }
        let _ = tokio::fs::remove_file(&final_path).await;
    }

    let mut offset = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
    if art.size.is_some_and(|s| offset > s) {
        offset = 0;
    }

    let mut attempt = 0;
    let (resp, append, total) = loop {
        attempt += 1;
        let mut req = util::download_http().get(&art.url);
        if offset > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let resp = tokio::select! {
            r = req.send() => r.map_err(|e| DlError::Failed(e.to_string()))?,
            _ = abort.changed() => return Err(DlError::Aborted),
        };
        let status = resp.status();
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && attempt == 1 {
            if art.size == Some(offset) {
                // the part file is already complete
                break (None, true, art.size);
            }
            offset = 0;
            continue;
        }
        if status == reqwest::StatusCode::PARTIAL_CONTENT && offset > 0 {
            let total = resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(content_range_total)
                .or(art.size);
            break (Some(resp), true, total);
        }
        if !status.is_success() {
            return Err(DlError::Failed(format!(
                "Cannot download \"{}\", status {}: {}",
                art.url,
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            )));
        }
        // full body (server ignored the Range, or a fresh download)
        offset = 0;
        let total = resp.content_length().or(art.size);
        break (Some(resp), false, total);
    };

    if let Some(mut resp) = resp {
        let file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(&part)
            .await
            .map_err(io_err)?;
        let mut out = tokio::io::BufWriter::with_capacity(256 * 1024, file);
        let mut received = offset;
        let started = Instant::now();
        let mut session_bytes: u64 = 0;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        loop {
            let chunk = tokio::select! {
                c = resp.chunk() => c,
                _ = abort.changed() => {
                    let _ = out.flush().await;
                    return Err(DlError::Aborted);
                }
            };
            match chunk {
                Ok(Some(bytes)) => {
                    out.write_all(&bytes).await.map_err(io_err)?;
                    received += bytes.len() as u64;
                    session_bytes += bytes.len() as u64;
                    state().lock().last_progress = Some((received, total));
                    if last_emit.elapsed() >= Duration::from_millis(500) {
                        last_emit = Instant::now();
                        let secs = started.elapsed().as_secs_f64().max(0.001);
                        emit_progress(&UpdateProgress {
                            bytes_received: Some(received),
                            bytes_total: total,
                            bytes_per_sec: Some((session_bytes as f64 / secs).round() as u64),
                            ..UpdateProgress::new(
                                "downloading",
                                percent_of(received, total),
                                "Downloading verified installer…",
                                version.clone(),
                            )
                        });
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    let _ = out.flush().await;
                    return Err(DlError::Failed(e.to_string()));
                }
            }
        }
        out.flush().await.map_err(io_err)?;
        out.into_inner().sync_all().await.map_err(io_err)?;
    }

    emit_progress(&UpdateProgress::new("verifying", 100, "Verifying installer…", version));
    if let Err(e) = verify_file(part.clone(), art).await {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(DlError::Failed(e));
    }
    tokio::fs::rename(&part, &final_path).await.map_err(io_err)?;
    Ok(final_path)
}

fn remove_downloads(art: Option<&Artifact>) {
    if let Some(a) = art {
        let (f, p) = paths_for(a);
        let _ = std::fs::remove_file(f);
        let _ = std::fs::remove_file(p);
    }
}

/// `downloadPendingUpdate()`
async fn download_pending_update() -> Value {
    let (version, art, rx, resume) = {
        let mut s = state().lock();
        if s.update_active {
            return json!({ "ok": false, "error": "Update already in progress" });
        }
        let (Some(p), Some(a)) = (s.pending.clone(), s.artifact.clone()) else {
            return json!({ "ok": false, "error": "No update available" });
        };
        let (tx, rx) = watch::channel(false);
        s.update_active = true;
        s.ready = false;
        s.abort_reason = None;
        s.last_progress = None;
        s.installer = None;
        s.abort_tx = Some(tx);
        sync_flags(&s);
        let resume = std::fs::metadata(paths_for(&a).1).map(|m| m.len()).unwrap_or(0);
        (p.version, a, rx, resume)
    };

    let mut start = UpdateProgress::new("downloading", 0, "Starting installer download…", Some(version.clone()));
    if resume > 0 {
        start.percent = percent_of(resume, art.size);
        start.bytes_received = Some(resume);
        start.bytes_total = art.size;
    }
    emit_progress(&start);

    let outcome = download(&art, rx).await;
    let mut s = state().lock();
    s.update_active = false;
    s.abort_tx = None;
    let reason = s.abort_reason.take();
    let (reply, progress) = match outcome {
        Ok(path) => {
            s.ready = true;
            s.installer = Some(path);
            let total = s.last_progress.and_then(|p| p.1).or(art.size);
            let p = UpdateProgress {
                bytes_received: total,
                bytes_total: total,
                ..UpdateProgress::new("ready", 100, "Installer verified and ready", Some(version))
            };
            (json!({ "ok": true }), p)
        }
        Err(err) => match reason {
            Some(Abort::Pause) => {
                let (rcv, total) = s.last_progress.unwrap_or((resume, art.size));
                let p = UpdateProgress {
                    bytes_received: Some(rcv),
                    bytes_total: total,
                    ..UpdateProgress::new("paused", percent_of(rcv, total), "Update paused", Some(version))
                };
                (json!({ "ok": false, "error": "paused" }), p)
            }
            Some(Abort::Cancel) => {
                s.pending = None;
                s.active_required = false;
                s.ready = false;
                remove_downloads(Some(&art));
                let p = UpdateProgress::new("cancelled", 0, "Update cancelled", Some(version));
                (json!({ "ok": false, "error": "Update cancelled" }), p)
            }
            None => {
                s.ready = false;
                let message = match err {
                    DlError::Failed(m) => m,
                    DlError::Aborted => "Update cancelled".into(),
                };
                append_log("ERROR", &message);
                let p = UpdateProgress::failed("Update failed", &message, Some(version));
                (json!({ "ok": false, "error": message }), p)
            }
        },
    };
    sync_flags(&s);
    drop(s);
    // never emit while holding the state lock (subscribers run synchronously)
    emit_progress(&progress);
    reply
}

/// `startUpdate(version?, required?)`
pub async fn start_update(version: Option<String>, required: Option<bool>) -> Value {
    if !util::is_packaged() {
        emit_progress(&UpdateProgress::failed("Update failed", PACKAGED_ONLY, None));
        return json!({ "ok": false, "error": PACKAGED_ONLY });
    }
    let (need_fetch, ready_version) = {
        let s = state().lock();
        if s.update_active {
            return json!({ "ok": false, "error": "Update already in progress" });
        }
        let ready_version = if s.ready { s.pending.as_ref().map(|p| p.version.clone()) } else { None };
        (s.pending.is_none() || s.artifact.is_none(), ready_version)
    };
    if let Some(v) = ready_version {
        emit_progress(&UpdateProgress::new("ready", 100, "Installer verified and ready", Some(v)));
        return json!({ "ok": true });
    }

    if need_fetch {
        let fetched = fetch_latest_update().await;
        if fetched.get("ok").and_then(Value::as_bool) != Some(true) || fetched.get("pending").is_none() {
            let error = fetched
                .get("error")
                .and_then(|e| e.as_str().map(str::to_string))
                .unwrap_or_else(|| "No update available".into());
            emit_progress(&UpdateProgress::failed("Update failed", &error, None));
            return json!({ "ok": false, "error": error });
        }
    }

    let Some(p) = state().lock().pending.clone() else {
        return json!({ "ok": false, "error": "No update available" });
    };
    if let Some(v) = version.filter(|v| !v.is_empty()) {
        if normalize_version(&p.version) != normalize_version(&v) {
            let error = format!("Update version mismatch: expected {v}, got {}.", p.version);
            emit_progress(&UpdateProgress::failed("Update failed", &error, Some(p.version)));
            return json!({ "ok": false, "error": error });
        }
    }
    {
        let mut s = state().lock();
        s.active_required = required.unwrap_or(p.required);
        sync_flags(&s);
    }
    download_pending_update().await
}

/// `pauseUpdate()` — the partial file stays; resume continues with `Range`.
pub fn pause_update() -> Value {
    let mut s = state().lock();
    if !s.update_active || s.abort_tx.is_none() {
        return json!({ "ok": false, "error": "No active download" });
    }
    s.abort_reason = Some(Abort::Pause);
    if let Some(tx) = &s.abort_tx {
        let _ = tx.send(true);
    }
    json!({ "ok": true })
}

/// `resumeUpdate()`
pub async fn resume_update() -> Value {
    if !util::is_packaged() {
        return json!({ "ok": false, "error": PACKAGED_ONLY });
    }
    {
        let s = state().lock();
        if s.update_active {
            return json!({ "ok": false, "error": "Update already in progress" });
        }
        if s.pending.is_none() || s.artifact.is_none() {
            return json!({ "ok": false, "error": "Nothing to resume" });
        }
    }
    download_pending_update().await
}

/// `cancelUpdate()`
pub fn cancel_update() -> Value {
    let mut s = state().lock();
    if s.update_active && s.abort_tx.is_some() {
        s.abort_reason = Some(Abort::Cancel);
        if let Some(tx) = &s.abort_tx {
            let _ = tx.send(true);
        }
        return json!({ "ok": true });
    }
    remove_downloads(s.artifact.as_ref());
    s.pending = None;
    s.artifact = None;
    s.ready = false;
    s.installer = None;
    s.active_required = false;
    s.abort_reason = None;
    sync_flags(&s);
    drop(s);
    emit_progress(&UpdateProgress::new("cancelled", 0, "Update cancelled", None));
    json!({ "ok": true })
}

/// `installPendingUpdate()` — stop managed children, record the attempt,
/// launch the NSIS installer silently and exit so it can replace the app.
pub async fn install_pending_update() -> Value {
    if !util::is_packaged() {
        return json!({ "ok": false, "error": PACKAGED_ONLY });
    }
    let (version, installer) = {
        let s = state().lock();
        match (&s.pending, s.ready, &s.installer) {
            (Some(p), true, Some(path)) => (p.version.clone(), path.clone()),
            _ => return json!({ "ok": false, "error": "No update is ready to install" }),
        }
    };
    emit_progress(&UpdateProgress::new("applying", 100, "Preparing installation…", Some(version.clone())));

    let attempt: Result<(), String> = async {
        // runner may not be registered (tests / partial builds) — ignore
        let _ = devflow_core::call("internal:runner.stopAllForQuit", vec![]).await;
        // exit_now skips the normal shutdown sequence: stop Caddy ourselves
        crate::proxy::stop_proxy().await;
        if !installer.exists() {
            return Err(format!("Installer file is missing: {}", installer.display()));
        }
        write_install_attempt(&version)?;
        runtime::set_flag("quittingForUpdate", true);
        emit_progress(&UpdateProgress::new(
            "restarting",
            100,
            "Installing and restarting DevFlow…",
            Some(version.clone()),
        ));
        append_log("INFO", &format!("Launching NSIS updater for {} -> {version}", util::app_version()));
        let path = installer.clone();
        tokio::task::spawn_blocking(move || crate::platform::shell_open(&path, NSIS_ARGS))
            .await
            .map_err(|e| e.to_string())??;
        Ok(())
    }
    .await;

    match attempt {
        Ok(()) => {
            // give the renderer a moment to receive the reply/progress, then
            // leave without the normal shutdown so the installer can proceed
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                if let Some(h) = devflow_core::host::try_host() {
                    h.exit_now(0);
                }
            });
            json!({ "ok": true })
        }
        Err(message) => {
            runtime::set_flag("quittingForUpdate", false);
            let _ = std::fs::remove_file(install_attempt_path());
            append_log("ERROR", &format!("Could not start installer: {message}"));
            emit_progress(&UpdateProgress::failed("Could not start installer", &message, Some(version)));
            json!({ "ok": false, "error": message })
        }
    }
}

pub fn pending_json() -> Value {
    state().lock().pending.as_ref().map(Pending::to_json).unwrap_or(Value::Null)
}

// ---------------------------------------------------------------- polling

fn available_payload(version: &Value, required: bool, notes: Option<Value>) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("version".into(), version.clone());
    m.insert("required".into(), json!(required));
    put(&mut m, "releaseNotes", notes);
    Value::Object(m)
}

/// `notifyUpdateAvailable(payload)` — the shell turns this into a toast.
fn notify_update_available(payload: Value) {
    emit!("updates:available", payload);
}

fn notified_version() -> &'static Mutex<String> {
    static V: OnceLock<Mutex<String>> = OnceLock::new();
    V.get_or_init(|| Mutex::new(String::new()))
}

/// Startup check + `pollUpdates()`: emit `updates:available` for a new version.
async fn poll_updates(dedupe: bool) {
    if !util::is_packaged() || !devflow_core::store::settings().notify_updates {
        return;
    }
    let res = updates::check_for_updates(Some(crate::licensing::resolved_server_url())).await;
    let ok = res.get("ok").and_then(Value::as_bool) == Some(true);
    let available = res.get("updateAvailable").and_then(Value::as_bool) == Some(true);
    let Some(latest) = res.get("latest").filter(|_| ok && available) else { return };
    let version = latest.get("version").cloned().unwrap_or(Value::Null);
    let vs = version.as_str().unwrap_or_default().to_string();
    {
        let mut n = notified_version().lock();
        if dedupe && *n == vs {
            return;
        }
        *n = vs;
    }
    let required = res.get("required").map(js_truthy).unwrap_or(false);
    notify_update_available(available_payload(&version, required, latest.get("releaseNotes").cloned()));
}

fn poll_task() -> &'static Mutex<Option<tokio::task::JoinHandle<()>>> {
    static T: OnceLock<Mutex<Option<tokio::task::JoinHandle<()>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

pub fn register() {
    handle("updates:check", |_a: Args| async move {
        Ok(updates::check_for_updates(Some(crate::licensing::resolved_server_url())).await)
    });
    handle("updates:fetch", |_a: Args| async move {
        let res = fetch_latest_update().await;
        if res.get("ok").and_then(Value::as_bool) == Some(true) {
            if let Some(p) = res.get("pending") {
                let result = res.get("result").cloned().unwrap_or(Value::Null);
                let required = result.get("required").map(js_truthy).unwrap_or(false);
                let notes = result.get("latest").and_then(|l| l.get("releaseNotes")).cloned();
                notify_update_available(available_payload(
                    p.get("version").unwrap_or(&Value::Null),
                    required,
                    notes,
                ));
            }
        }
        Ok(res)
    });
    handle("updates:pending", |_a: Args| async move { Ok(pending_json()) });
    handle("updates:start", |a: Args| async move { Ok(start_update(a.opt_str(0), a.opt::<bool>(1)).await) });
    handle("updates:pause", |_a: Args| async move { Ok(pause_update()) });
    handle("updates:resume", |_a: Args| async move { Ok(resume_update().await) });
    handle("updates:install", |_a: Args| async move { Ok(install_pending_update().await) });
    handle("updates:cancel", |_a: Args| async move { Ok(cancel_update()) });
}

/// Check 5 s after launch, then every 4 h (only when `notifyUpdates`).
pub fn start() {
    let mut g = poll_task().lock();
    if g.is_some() {
        return;
    }
    *g = Some(tokio::spawn(async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        poll_updates(false).await;
        let period = Duration::from_secs(4 * 60 * 60);
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        loop {
            tick.tick().await;
            poll_updates(true).await;
        }
    }));
}

pub fn shutdown() {
    if let Some(h) = poll_task().lock().take() {
        h.abort();
    }
    // abandon an in-flight download (the .part file is kept for next time)
    let mut s = state().lock();
    if s.update_active {
        s.abort_reason = Some(Abort::Pause);
    }
    if let Some(tx) = &s.abort_tx {
        let _ = tx.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_serializes_like_ts() {
        let p = UpdateProgress::new("downloading", 5, "Downloading verified installer…", Some("1.0.0".into()));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v, json!({ "phase": "downloading", "percent": 5, "message": "Downloading verified installer…", "version": "1.0.0" }));
        let e = serde_json::to_value(UpdateProgress::failed("Update failed", "boom", None)).unwrap();
        assert_eq!(e, json!({ "phase": "error", "percent": 0, "message": "Update failed", "error": "boom" }));
    }

    #[test]
    fn percent_math() {
        assert_eq!(percent_of(50, Some(200)), 25);
        assert_eq!(percent_of(5, None), 0);
        assert_eq!(percent_of(300, Some(200)), 100);
        assert_eq!(content_range_total("bytes 100-199/1234"), Some(1234));
        assert_eq!(content_range_total("bytes */*"), None);
    }

    #[test]
    fn checksums() {
        let dir = std::env::temp_dir().join(format!("devflow-acct-test-{}", devflow_core::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("x.bin");
        std::fs::write(&f, b"hello").unwrap();
        let b64 = sha512_base64(&f).unwrap();
        assert_eq!(
            b64,
            "m3HSJL1i83hdltRq0+o9czGb+8KJDKra4t/3JRlnPKcjI8PZm6XBHXx6zG4UuMXaDEZjR1wuXDre9G9zvN7AQw=="
        );
        assert!(checksum_matches(&b64, &b64));
        assert!(checksum_matches(b64.trim_end_matches('='), &b64));
        let hex_form = hex::encode(base64::engine::general_purpose::STANDARD.decode(&b64).unwrap());
        assert!(checksum_matches(&hex_form.to_uppercase(), &b64));
        assert!(!checksum_matches("nope", &b64));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Minimal HTTP file server; honours `Range: bytes=N-` unless `ignore_range`.
    async fn serve(data: Vec<u8>, ignore_range: bool) -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::AsyncReadExt;
        const CRLF: &str = "\r\n";
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let served = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = served.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let data = data.clone();
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    let from = head
                        .lines()
                        .find_map(|l| l.trim().strip_prefix("range: bytes="))
                        .and_then(|r| r.trim_end_matches('-').parse::<usize>().ok())
                        .filter(|_| !ignore_range);
                    let (status, body, extra) = match from {
                        Some(f) if f >= data.len() => ("416 Range Not Satisfiable", Vec::new(), String::new()),
                        Some(f) => (
                            "206 Partial Content",
                            data[f..].to_vec(),
                            format!("Content-Range: bytes {f}-{}/{}{CRLF}", data.len() - 1, data.len()),
                        ),
                        None => ("200 OK", data.clone(), String::new()),
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}{CRLF}Content-Length: {}{CRLF}{extra}Connection: close{CRLF}{CRLF}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    counter.fetch_add(body.len(), std::sync::atomic::Ordering::SeqCst);
                    let _ = sock.write_all(&body).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        (port, served)
    }

    fn payload() -> Vec<u8> {
        (0..3_000_000u32).map(|i| (i % 251) as u8).collect()
    }

    fn artifact(port: u16, name: &str, data: &[u8]) -> Artifact {
        let sha = base64::engine::general_purpose::STANDARD.encode(sha2::Sha512::digest(data));
        Artifact {
            version: "9.9.9".into(),
            url: format!("http://127.0.0.1:{port}/{name}"),
            file_name: name.into(),
            sha512: sha,
            size: Some(data.len() as u64),
        }
    }

    async fn run_download(art: &Artifact) -> Result<PathBuf, String> {
        let (_tx, rx) = watch::channel(false);
        download(art, rx).await.map_err(|e| match e {
            DlError::Failed(m) => m,
            DlError::Aborted => "aborted".into(),
        })
    }

    #[tokio::test]
    async fn download_resumes_with_range() {
        let data = payload();
        let (port, served) = serve(data.clone(), false).await;
        let art = artifact(port, &format!("t-{}-setup.exe", devflow_core::new_id()), &data);
        let (final_path, part) = paths_for(&art);
        std::fs::create_dir_all(download_dir()).unwrap();
        std::fs::write(&part, &data[..1_234_567]).unwrap();
        let got = run_download(&art).await.unwrap();
        assert_eq!(got, final_path);
        assert_eq!(std::fs::read(&final_path).unwrap(), data);
        assert!(!part.exists());
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), data.len() - 1_234_567, "only the missing tail is fetched");
        // a verified installer is reused without downloading again
        assert_eq!(run_download(&art).await.unwrap(), final_path);
        let _ = std::fs::remove_file(final_path);
    }

    #[tokio::test]
    async fn download_restarts_when_range_ignored_and_checks_sha512() {
        let data = payload();
        let (port, _served) = serve(data.clone(), true).await;
        let art = artifact(port, &format!("t-{}-setup.exe", devflow_core::new_id()), &data);
        let (final_path, part) = paths_for(&art);
        std::fs::create_dir_all(download_dir()).unwrap();
        std::fs::write(&part, b"garbage-prefix").unwrap();
        assert_eq!(std::fs::read(run_download(&art).await.unwrap()).unwrap(), data);
        let _ = std::fs::remove_file(&final_path);

        let mut bad = artifact(port, &format!("t-{}-setup.exe", devflow_core::new_id()), &data);
        bad.sha512 = "AAAA".into();
        let err = run_download(&bad).await.unwrap_err();
        assert!(err.starts_with("sha512 checksum mismatch, expected AAAA, got "), "{err}");
        assert!(!paths_for(&bad).1.exists() && !paths_for(&bad).0.exists());
    }

    #[tokio::test]
    async fn download_complete_part_file_hits_416() {
        let data = payload();
        let (port, served) = serve(data.clone(), false).await;
        let art = artifact(port, &format!("t-{}-setup.exe", devflow_core::new_id()), &data);
        let (final_path, part) = paths_for(&art);
        std::fs::create_dir_all(download_dir()).unwrap();
        std::fs::write(&part, &data).unwrap();
        assert_eq!(std::fs::read(run_download(&art).await.unwrap()).unwrap(), data);
        assert_eq!(served.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing re-downloaded");
        let _ = std::fs::remove_file(final_path);
    }

    #[tokio::test]
    async fn download_aborts() {
        let data = payload();
        let (port, _served) = serve(data.clone(), false).await;
        let art = artifact(port, &format!("t-{}-setup.exe", devflow_core::new_id()), &data);
        let (tx, rx) = watch::channel(false);
        tx.send(true).unwrap();
        assert!(matches!(download(&art, rx).await, Err(DlError::Aborted)));
        remove_downloads(Some(&art));
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(safe_file_name("DevFlow Manager_0.2.0_x64-setup.exe"), "DevFlow Manager_0.2.0_x64-setup.exe");
        assert_eq!(safe_file_name("..\\evil/../x.exe"), "_evil_.._x.exe");
        assert_eq!(safe_file_name(".."), "DevFlow-Manager-Setup.exe");
    }

    #[test]
    fn pending_payload_keeps_null_notes() {
        let p = Pending { version: "1.0.0".into(), required: true, release_notes: Some(Value::Null) };
        assert_eq!(p.to_json(), json!({ "version": "1.0.0", "required": true, "releaseNotes": null }));
        let p = Pending { version: "1.0.0".into(), required: false, release_notes: None };
        assert_eq!(p.to_json(), json!({ "version": "1.0.0", "required": false }));
    }
}
