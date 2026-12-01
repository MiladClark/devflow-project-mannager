//! Apps & Tools install/uninstall — the install half of `electron/lib/tools.ts`
//! (+ its channels in `electron/ipc/tools.ts`).
//!
//! Channels: `tools:install`, `tools:uninstall`, `tools:cancelInstall`,
//! `tools:installStates` (`tools:detect` is owned by devflow-sys).
//! Events: `tools:installLog` (toolId, LogLine), `tools:installState` (InstallState).
//!
//! Install state lives here (not in the renderer) so it survives page
//! navigation; the renderer reattaches with `tools:installStates`.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use devflow_core::{emit, handle, now_ms, proc, Args, Value};
use devflow_sys::env::{install_env, invalidate_path};
use devflow_sys::tooldefs::{
    find_tool, install_command_for, normalize_tool_install_options, uninstall_command_for, ToolDef,
};
use devflow_sys::tools::{detect_env_async, detect_tool, run_with, shell_line};
use devflow_sys::{InstallMode, InstallPhase, InstallScope, InstallState, LogLine, LogStream, OkResult, ToolInstallOptions};
use parking_lot::Mutex;
use regex::Regex;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::text::{js_trim, Utf8Stream};

/// `MAX_INSTALL_LINES`.
pub const MAX_INSTALL_LINES: usize = 500;
/// Idle watchdog period / threshold (20 s).
const IDLE_TICK: Duration = Duration::from_secs(20);
/// After the installer exits, how long to wait for its output pipes to close
/// (a process it launched may inherit them and keep them open).
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(5);

const UAC_HINT: &str = "If nothing happens, check for a Windows Administrator (UAC) prompt behind this window.";
const INVALID_OPTIONS: &str =
    "Invalid install options. Version may only contain letters, numbers, dots, dashes, and underscores.";

// ---------------------------------------------------------------- launches

/// `InstallLaunch` — what to run (a `cmd.exe /d /s /c` line, like Node's
/// `spawn(…, { shell: true })`) and how to show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLaunch {
    pub label: String,
    pub hint: Option<&'static str>,
    pub line: String,
}

fn launch_of(program: &str, args: &[String]) -> (String, String) {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    (format!("{program} {}", args.join(" ")), shell_line(program, &refs))
}

/// `buildInstallLaunch(tool, cmd, options)`.
pub fn build_install_launch(tool: &ToolDef, cmd: &str, options: &ToolInstallOptions) -> InstallLaunch {
    if let Some(id) = tool.winget {
        let mut args: Vec<String> = [
            "install",
            "--id",
            id,
            "-e",
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--disable-interactivity",
            "--verbose-logs",
        ]
        .map(String::from)
        .to_vec();
        if let Some(v) = &options.version {
            args.extend(["--version".into(), v.clone()]);
        }
        if let Some(scope) = options.scope.filter(|s| *s != InstallScope::Auto) {
            args.extend(["--scope".into(), scope.as_str().into()]);
        }
        if options.force == Some(true) {
            args.push("--force".into());
        }
        let (label, line) = launch_of("winget", &args);
        return InstallLaunch { label, hint: Some(UAC_HINT), line };
    }

    if let Some(install_cmd) = tool.install_cmd.filter(|c| c.starts_with("npm ")) {
        let mut args: Vec<String> = install_cmd.split_whitespace().skip(1).map(String::from).collect();
        if let Some(v) = &options.version {
            // pin the package (the last non-flag argument that isn't "install")
            if let Some(i) = args.iter().rposition(|a| !a.starts_with('-') && a != "install") {
                args[i] = format!("{}@{v}", args[i]);
            }
        }
        if options.force == Some(true) {
            args.push("--force".into());
        }
        args.extend(["--loglevel".into(), "info".into()]);
        let (label, line) = launch_of("npm", &args);
        return InstallLaunch { label, hint: None, line };
    }

    InstallLaunch { label: cmd.to_string(), hint: None, line: cmd.to_string() }
}

/// `buildUninstallLaunch(tool, cmd)`.
pub fn build_uninstall_launch(tool: &ToolDef, cmd: &str) -> InstallLaunch {
    if let Some(id) = tool.winget {
        let args: Vec<String> = [
            "uninstall",
            "--id",
            id,
            "-e",
            "--accept-source-agreements",
            "--disable-interactivity",
            "--verbose-logs",
        ]
        .map(String::from)
        .to_vec();
        let (label, line) = launch_of("winget", &args);
        return InstallLaunch { label, hint: Some(UAC_HINT), line };
    }

    if tool.install_cmd.is_some_and(|c| c.starts_with("npm ")) {
        let mut args: Vec<String> = cmd.split_whitespace().skip(1).map(String::from).collect();
        args.extend(["--loglevel".into(), "info".into()]);
        let (_, line) = launch_of("npm", &args);
        return InstallLaunch { label: cmd.to_string(), hint: None, line };
    }

    InstallLaunch { label: cmd.to_string(), hint: None, line: cmd.to_string() }
}

/// `streamInstallOutput` splitting: `text.split(/\r|\n/).map(trim).filter(Boolean)`.
pub fn split_install_output(text: &str) -> Vec<String> {
    let parts: Vec<String> =
        text.split(['\r', '\n']).map(js_trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    if parts.is_empty() && !js_trim(text).is_empty() {
        return vec![js_trim(text).to_string()];
    }
    parts
}

/// winget errors are cryptic exit codes — translate the common ones so the
/// user knows what to do instead of seeing "exited with code 2316632107".
/// `code` is the exit code as Node reports it (unsigned on Windows); `tail`
/// is the last output line.
pub fn explain_winget_exit(code: i64, tail: &str) -> String {
    static ADMIN: OnceLock<Regex> = OnceLock::new();
    static NO_INSTALLER: OnceLock<Regex> = OnceLock::new();
    // winget returns unsigned; also match on message text as a fallback
    let admin = ADMIN.get_or_init(|| Regex::new(r"(?i)requires? admin|elevat|access is denied|denied").expect("static regex"));
    if admin.is_match(tail) {
        return "The installer needs Administrator rights. Run DevFlow as Administrator and try again.".into();
    }
    let none = NO_INSTALLER.get_or_init(|| {
        Regex::new(r"(?i)no applicable installer|no available upgrade|no installed package").expect("static regex")
    });
    if none.is_match(tail) {
        return "No applicable installer was found for this package on your machine.".into();
    }
    // `code >>> 0`
    match code as u32 {
        0x8A15_002B => "No applicable installer found for this package on your system.".into(), // -1978335189
        0x8A15_0011 => "Package not found in the winget catalog.".into(),                         // -1978335215
        0x8A15_0109 => {
            "The installer requires Administrator rights. Run DevFlow as Administrator and try again.".into() // -1978334967
        }
        _ if tail.is_empty() => format!("Installer exited with code {code}."),
        _ => format!("Installer exited with code {code}. {tail}"),
    }
}

// ---------------------------------------------------------------- state

type SharedState = Arc<Mutex<InstallState>>;

struct RunHandle {
    id: u64,
    pid: Mutex<Option<u32>>,
    watchdog: Mutex<Option<JoinHandle<()>>>,
}

impl RunHandle {
    fn stop_watchdog(&self) {
        if let Some(h) = self.watchdog.lock().take() {
            h.abort();
        }
    }
}

#[derive(Default)]
struct Registry {
    /// toolId → state, in first-insertion order (like a JS `Map`).
    installs: Vec<(String, SharedState)>,
    /// toolId → the running process.
    active: HashMap<String, Arc<RunHandle>>,
}

impl Registry {
    fn state_of(&self, tool_id: &str) -> Option<SharedState> {
        self.installs.iter().find(|(id, _)| id == tool_id).map(|(_, s)| s.clone())
    }
    fn set_state(&mut self, tool_id: &str, state: SharedState) {
        match self.installs.iter_mut().find(|(id, _)| id == tool_id) {
            Some(slot) => slot.1 = state,
            None => self.installs.push((tool_id.to_string(), state)),
        }
    }
    /// Remove the active entry only if it still belongs to run `id`.
    fn remove_active(&mut self, tool_id: &str, id: u64) {
        if self.active.get(tool_id).is_some_and(|r| r.id == id) {
            self.active.remove(tool_id);
        }
    }
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn next_run_id() -> u64 {
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(1, Ordering::Relaxed)
}

/// `getInstallStates()`.
pub fn install_states() -> Vec<InstallState> {
    let states: Vec<SharedState> = registry().lock().installs.iter().map(|(_, s)| s.clone()).collect();
    states.iter().map(|s| s.lock().clone()).collect()
}

/// Append a line (keeping the last [`MAX_INSTALL_LINES`]); returns the stored line.
pub fn append_line(state: &mut InstallState, stream: LogStream, text: &str) -> LogLine {
    let line = LogLine::now(stream, text);
    state.lines.push(line.clone());
    if state.lines.len() > MAX_INSTALL_LINES {
        let excess = state.lines.len() - MAX_INSTALL_LINES;
        state.lines.drain(..excess);
    }
    line
}

/// `pushInstallLine` — store + `tools:installLog`.
fn push_line(state: &SharedState, stream: LogStream, text: &str) {
    let (tool_id, line) = {
        let mut s = state.lock();
        let line = append_line(&mut s, stream, text);
        (s.tool_id.clone(), line)
    };
    emit!("tools:installLog", tool_id, line);
}

/// `finishInstall` — set the outcome + `tools:installState`.
fn finish(state: &SharedState, phase: InstallPhase, error: Option<String>) {
    let snapshot = {
        let mut s = state.lock();
        s.phase = phase;
        s.error = error;
        s.finished_at = Some(now_ms());
        s.clone()
    };
    emit!("tools:installState", snapshot);
}

fn phase_of(state: &SharedState) -> InstallPhase {
    state.lock().phase
}

fn verb(mode: Option<InstallMode>) -> &'static str {
    if mode == Some(InstallMode::Uninstall) {
        "Uninstall"
    } else {
        "Install"
    }
}

/// `startIdleWatchdog` — every 20 s without output, say we are still working.
fn start_idle_watchdog(state: SharedState, last_activity: Arc<AtomicU64>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval_at(Instant::now() + IDLE_TICK, IDLE_TICK);
        loop {
            tick.tick().await;
            if phase_of(&state) != InstallPhase::Installing {
                return;
            }
            let silent_ms = now_ms().saturating_sub(last_activity.load(Ordering::Relaxed));
            let silent_sec = (silent_ms as f64 / 1000.0).round() as u64;
            if silent_sec >= IDLE_TICK.as_secs() {
                push_line(
                    &state,
                    LogStream::Sys,
                    &format!(
                        "Still working… ({silent_sec}s with no new log lines — downloads can be slow or waiting for UAC approval)"
                    ),
                );
            }
        }
    })
}

// ---------------------------------------------------------------- running

/// `preflightInstall` — make sure winget/npm exist before launching.
async fn preflight(tool: &ToolDef, state: &SharedState) -> Result<(), String> {
    let env = detect_env_async().await;
    if tool.winget.is_some() {
        let res = run_with("winget", &["--version"], Duration::from_millis(12_000), Some(&env), None).await;
        if !res.ok() {
            let msg = "winget was not found. Install \"App Installer\" from the Microsoft Store, then try again.";
            push_line(state, LogStream::Sys, msg);
            return Err(msg.into());
        }
        push_line(state, LogStream::Sys, &format!("Using winget {}", js_trim(res.output())));
        return Ok(());
    }
    if tool.install_cmd.is_some_and(|c| c.starts_with("npm ")) {
        let res = run_with("npm", &["--version"], Duration::from_millis(8000), Some(&env), None).await;
        if !res.ok() {
            let msg = "npm was not found in PATH. Install Node.js first, then try again.";
            push_line(state, LogStream::Sys, msg);
            return Err(msg.into());
        }
        push_line(state, LogStream::Sys, &format!("Using npm v{}", js_trim(res.output())));
    }
    Ok(())
}

/// Re-detect after a successful run (`verify` callbacks of installTool/uninstallTool).
async fn verify(tool: &ToolDef, state: &SharedState, mode: InstallMode) -> Result<(), String> {
    let status = detect_tool(tool).await;
    let installed = status.installed;
    let version = status.version.clone();
    state.lock().status = Some(status);
    match mode {
        InstallMode::Install if installed => {
            let msg = match version {
                Some(v) => format!("Verified installed (v{v})."),
                None => "Verified installed.".into(),
            };
            push_line(state, LogStream::Sys, &msg);
            Ok(())
        }
        InstallMode::Install => Err(
            "Installer finished but the tool was not detected. Try Re-scan, or restart DevFlow so PATH refreshes.".into(),
        ),
        InstallMode::Uninstall if !installed => {
            push_line(state, LogStream::Sys, "Verified removed.");
            Ok(())
        }
        InstallMode::Uninstall => {
            Err("Uninstaller finished but the tool is still detected. Try Re-scan, or remove it manually.".into())
        }
    }
}

fn spawn_pipe_reader<R>(pipe: Option<R>, stream: LogStream, tx: mpsc::UnboundedSender<(LogStream, Vec<u8>)>)
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    let Some(mut pipe) = pipe else { return };
    tokio::spawn(async move {
        let mut buf = vec![0u8; 8192];
        loop {
            match pipe.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.send((stream, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
}

/// `runToolCommand(toolId, mode, …)`.
pub async fn run_tool_command(tool: ToolDef, mode: InstallMode, options: Option<ToolInstallOptions>) -> OkResult {
    // check + claim under one lock so two clicks can't start two installers
    let (state, launch) = {
        let mut reg = registry().lock();
        if let Some(existing) = reg.state_of(tool.id) {
            let s = existing.lock();
            if s.phase == InstallPhase::Installing {
                return OkResult::fail(format!("{} already in progress", verb(s.mode)));
            }
        }
        let cmd = match mode {
            InstallMode::Install => install_command_for(&tool),
            InstallMode::Uninstall => uninstall_command_for(&tool),
        };
        let Some(cmd) = cmd else {
            return OkResult::fail(match mode {
                InstallMode::Uninstall => "No uninstall command available — remove it manually.",
                InstallMode::Install => "No install command available — use the download page.",
            });
        };
        let launch = match mode {
            InstallMode::Install => build_install_launch(&tool, &cmd, options.as_ref().unwrap_or(&ToolInstallOptions::default())),
            InstallMode::Uninstall => build_uninstall_launch(&tool, &cmd),
        };
        let state = Arc::new(Mutex::new(InstallState {
            tool_id: tool.id.to_string(),
            phase: InstallPhase::Installing,
            mode: Some(mode),
            options,
            lines: Vec::new(),
            error: None,
            started_at: now_ms(),
            finished_at: None,
            status: None,
        }));
        reg.set_state(tool.id, state.clone());
        (state, launch)
    };
    emit!("tools:installState", state.lock().clone());
    push_line(&state, LogStream::Sys, &format!("$ {}", launch.label));
    if let Some(hint) = launch.hint {
        push_line(&state, LogStream::Sys, hint);
    }

    if let Err(e) = preflight(&tool, &state).await {
        finish(&state, InstallPhase::Error, Some(e.clone()));
        return OkResult::fail(e);
    }
    // Cancelled while the preflight ran (the TS version went on to launch the
    // installer anyway, detached from the UI).
    if phase_of(&state) != InstallPhase::Installing {
        return OkResult { ok: false, error: state.lock().error.clone() };
    }

    let env = tokio::task::spawn_blocking(install_env).await.unwrap_or_else(|_| std::env::vars().collect());
    let mut cmd = proc::shell_command(&launch.line);
    cmd.env_clear().envs(env).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let msg = if e.kind() == std::io::ErrorKind::NotFound {
                if tool.winget.is_some() {
                    "winget was not found. It ships with Windows 11 (App Installer) — install it from the Microsoft Store."
                        .to_string()
                } else {
                    format!("Command not found: {}", launch.label)
                }
            } else {
                e.to_string()
            };
            push_line(&state, LogStream::Sys, &msg);
            finish(&state, InstallPhase::Error, Some(msg.clone()));
            return OkResult::fail(msg);
        }
    };

    let pid = child.id();
    let last_activity = Arc::new(AtomicU64::new(now_ms()));
    let run = Arc::new(RunHandle {
        id: next_run_id(),
        pid: Mutex::new(pid),
        watchdog: Mutex::new(Some(start_idle_watchdog(state.clone(), last_activity.clone()))),
    });
    registry().lock().active.insert(tool.id.to_string(), run.clone());
    if let Some(pid) = pid {
        push_line(&state, LogStream::Sys, &format!("Process started (PID {pid})"));
    }

    // stream output until the process exited and its pipes closed ('close')
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_pipe_reader(child.stdout.take(), LogStream::Out, tx.clone());
    spawn_pipe_reader(child.stderr.take(), LogStream::Err, tx);
    let mut decoders = (Utf8Stream::default(), Utf8Stream::default());
    let mut tail = String::new();
    let mut exit: Option<i64> = None;
    let mut drain_until: Option<Instant> = None;
    let mut pipes_open = true;
    while exit.is_none() || pipes_open {
        tokio::select! {
            msg = rx.recv(), if pipes_open => match msg {
                Some((stream, bytes)) => {
                    last_activity.store(now_ms(), Ordering::Relaxed);
                    let dec = if stream == LogStream::Err { &mut decoders.1 } else { &mut decoders.0 };
                    for part in split_install_output(&dec.push(&bytes)) {
                        push_line(&state, stream, &part);
                        tail = part;
                    }
                }
                None => pipes_open = false,
            },
            status = child.wait(), if exit.is_none() => {
                exit = Some(status.map(crate::scaffold::exec::exit_code_of).unwrap_or(1));
                drain_until = Some(Instant::now() + PIPE_DRAIN_GRACE);
            },
            _ = tokio::time::sleep_until(drain_until.unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400))), if drain_until.is_some() && pipes_open => {
                pipes_open = false;
            },
        }
    }
    let code = exit.unwrap_or(1);

    run.stop_watchdog();
    registry().lock().remove_active(tool.id, run.id);
    if phase_of(&state) != InstallPhase::Installing {
        return OkResult { ok: false, error: state.lock().error.clone() };
    }
    if code == 0 {
        push_line(&state, LogStream::Sys, &format!("{} finished. Verifying...", verb(Some(mode))));
        invalidate_path();
        match verify(&tool, &state, mode).await {
            Ok(()) => {
                finish(&state, InstallPhase::Done, None);
                OkResult::success()
            }
            Err(e) => {
                push_line(&state, LogStream::Sys, &e);
                finish(&state, InstallPhase::Error, Some(e.clone()));
                OkResult::fail(e)
            }
        }
    } else {
        let msg = explain_winget_exit(code, &tail);
        finish(&state, InstallPhase::Error, Some(msg.clone()));
        OkResult::fail(msg)
    }
}

/// `installTool(toolId, rawOptions)`.
pub async fn install_tool(tool_id: &Value, raw_options: &Value) -> OkResult {
    let Some(options) = normalize_tool_install_options(raw_options) else {
        return OkResult::fail(INVALID_OPTIONS);
    };
    let Some(tool) = tool_id.as_str().and_then(find_tool) else {
        return OkResult::fail("Unknown tool");
    };
    run_tool_command(*tool, InstallMode::Install, Some(options)).await
}

/// `uninstallTool(toolId)`.
pub async fn uninstall_tool(tool_id: &Value) -> OkResult {
    let Some(tool) = tool_id.as_str().and_then(find_tool) else {
        return OkResult::fail("Unknown tool");
    };
    run_tool_command(*tool, InstallMode::Uninstall, None).await
}

/// `cancelInstall(toolId)` — kill the installer's whole process tree.
pub async fn cancel_install(tool_id: &str) -> OkResult {
    let state = registry().lock().state_of(tool_id);
    let Some(state) = state.filter(|s| phase_of(s) == InstallPhase::Installing) else {
        return OkResult::fail("No install in progress");
    };
    let run = registry().lock().active.remove(tool_id);
    if let Some(run) = run {
        run.stop_watchdog();
        let pid = *run.pid.lock();
        if let Some(pid) = pid {
            let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
        }
    }
    let label = verb(state.lock().mode);
    push_line(&state, LogStream::Sys, &format!("{label} cancelled."));
    finish(&state, InstallPhase::Error, Some(format!("{label} cancelled")));
    OkResult::success()
}

pub fn register() {
    handle("tools:install", |a: Args| async move { Ok(install_tool(a.raw(0), a.raw(1)).await) });
    handle("tools:uninstall", |a: Args| async move { Ok(uninstall_tool(a.raw(0)).await) });
    handle("tools:cancelInstall", |a: Args| async move {
        Ok(cancel_install(a.raw(0).as_str().unwrap_or_default()).await)
    });
    handle("tools:installStates", |_a: Args| async move { Ok(install_states()) });
}

/// Kill every running installer (app quit).
pub async fn shutdown() {
    let runs: Vec<Arc<RunHandle>> = registry().lock().active.drain().map(|(_, r)| r).collect();
    let pids: Vec<u32> = runs
        .iter()
        .filter_map(|r| {
            r.stop_watchdog();
            *r.pid.lock()
        })
        .collect();
    if pids.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        for pid in pids {
            proc::kill_tree(pid);
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use devflow_sys::tooldefs::ToolCategory;
    use serde_json::json;

    const EMPTY: ToolDef = ToolDef {
        id: "",
        name: "",
        description: "",
        category: ToolCategory::Utility,
        winget: None,
        install_cmd: None,
        url: "",
        cmd: None,
        version_args: None,
        paths: None,
        dir_prefix: None,
    };

    fn opts(v: Value) -> ToolInstallOptions {
        normalize_tool_install_options(&v).unwrap()
    }

    #[test]
    fn winget_launches() {
        let node = find_tool("node").unwrap();
        let cmd = install_command_for(node).unwrap();
        let l = build_install_launch(node, &cmd, &ToolInstallOptions::default());
        assert_eq!(
            l.label,
            "winget install --id OpenJS.NodeJS.LTS -e --accept-package-agreements --accept-source-agreements --disable-interactivity --verbose-logs"
        );
        assert_eq!(l.line, l.label);
        assert_eq!(l.hint, Some(UAC_HINT));
        let l = build_install_launch(node, &cmd, &opts(json!({ "version": "20.11.1", "scope": "machine", "force": true })));
        assert!(l.label.ends_with("--verbose-logs --version 20.11.1 --scope machine --force"), "{}", l.label);
        let l = build_install_launch(node, &cmd, &opts(json!({ "scope": "auto", "force": false })));
        assert!(l.label.ends_with("--verbose-logs"));
        let u = build_uninstall_launch(node, &uninstall_command_for(node).unwrap());
        assert_eq!(
            u.label,
            "winget uninstall --id OpenJS.NodeJS.LTS -e --accept-source-agreements --disable-interactivity --verbose-logs"
        );
    }

    #[test]
    fn npm_launches() {
        let pnpm = find_tool("pnpm").unwrap();
        let cmd = install_command_for(pnpm).unwrap();
        let l = build_install_launch(pnpm, &cmd, &ToolInstallOptions::default());
        assert_eq!(l.label, "npm install -g pnpm --loglevel info");
        assert_eq!(l.line, "npm install -g pnpm --loglevel info");
        assert_eq!(l.hint, None);
        let l = build_install_launch(pnpm, &cmd, &opts(json!({ "version": "9.12.0", "force": true, "scope": "user" })));
        assert_eq!(l.label, "npm install -g pnpm@9.12.0 --force --loglevel info");
        let u = build_uninstall_launch(pnpm, &uninstall_command_for(pnpm).unwrap());
        assert_eq!(u.label, "npm uninstall -g pnpm");
        assert_eq!(u.line, "npm uninstall -g pnpm --loglevel info");
        // other commands run as written
        let custom = ToolDef { id: "x", install_cmd: Some("choco install x"), ..EMPTY };
        let l = build_install_launch(&custom, "choco install x", &ToolInstallOptions::default());
        assert_eq!((l.label.as_str(), l.line.as_str()), ("choco install x", "choco install x"));
    }

    #[test]
    fn output_splitting() {
        assert_eq!(split_install_output("  Downloading x\r\n  ██ 1 MB\r  ██ 2 MB\n"), vec!["Downloading x", "██ 1 MB", "██ 2 MB"]);
        assert_eq!(split_install_output("-\r\\\r|\r/"), vec!["-", "\\", "|", "/"]);
        assert!(split_install_output("\r\n  \r").is_empty());
    }

    #[test]
    fn winget_exit_codes() {
        assert_eq!(explain_winget_exit(2316632107, ""), "No applicable installer found for this package on your system.");
        assert_eq!(explain_winget_exit(-1978335189, ""), "No applicable installer found for this package on your system.");
        assert_eq!(explain_winget_exit(-1978335215, "x"), "Package not found in the winget catalog.");
        assert_eq!(
            explain_winget_exit(2316632329, "x"),
            "The installer requires Administrator rights. Run DevFlow as Administrator and try again."
        );
        assert_eq!(
            explain_winget_exit(1, "Access is denied."),
            "The installer needs Administrator rights. Run DevFlow as Administrator and try again."
        );
        assert_eq!(
            explain_winget_exit(-1978335189, "Requires elevation"),
            "The installer needs Administrator rights. Run DevFlow as Administrator and try again."
        );
        assert_eq!(
            explain_winget_exit(5, "No applicable installer found"),
            "No applicable installer was found for this package on your machine."
        );
        assert_eq!(explain_winget_exit(5, ""), "Installer exited with code 5.");
        assert_eq!(explain_winget_exit(1, "npm ERR! code E404"), "Installer exited with code 1. npm ERR! code E404");
    }

    #[test]
    fn line_cap() {
        let mut s = InstallState {
            tool_id: "x".into(),
            phase: InstallPhase::Installing,
            mode: None,
            options: None,
            lines: Vec::new(),
            error: None,
            started_at: 0,
            finished_at: None,
            status: None,
        };
        for i in 0..(MAX_INSTALL_LINES + 7) {
            append_line(&mut s, LogStream::Out, &i.to_string());
        }
        assert_eq!(s.lines.len(), MAX_INSTALL_LINES);
        assert_eq!(s.lines[0].text, "7");
    }

    #[test]
    fn state_json_shape() {
        let s = InstallState {
            tool_id: "pnpm".into(),
            phase: InstallPhase::Installing,
            mode: Some(InstallMode::Install),
            options: Some(ToolInstallOptions::default()),
            lines: Vec::new(),
            error: None,
            started_at: 1,
            finished_at: None,
            status: None,
        };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({ "toolId": "pnpm", "phase": "installing", "mode": "install", "options": {}, "lines": [], "startedAt": 1 })
        );
    }

    /// Full install pipeline with a harmless command: runs, streams output,
    /// verifies (fake tool is never detected) and reports the TS error.
    #[cfg(windows)]
    #[tokio::test]
    async fn pipeline_with_fake_tool() {
        let tool = ToolDef { id: "devflow-test-echo", install_cmd: Some("echo hello-from-installer"), ..EMPTY };
        let res = run_tool_command(tool, InstallMode::Install, Some(ToolInstallOptions::default())).await;
        assert_eq!(
            res,
            OkResult::fail("Installer finished but the tool was not detected. Try Re-scan, or restart DevFlow so PATH refreshes.")
        );
        let states = install_states();
        let st = states.iter().find(|s| s.tool_id == "devflow-test-echo").unwrap();
        assert_eq!(st.phase, InstallPhase::Error);
        let texts: Vec<&str> = st.lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts[0], "$ echo hello-from-installer");
        assert!(texts.contains(&"hello-from-installer"), "{texts:?}");
        assert!(texts.contains(&"Install finished. Verifying..."), "{texts:?}");
        assert!(st.status.as_ref().is_some_and(|s| !s.installed));

        let fail = ToolDef { id: "devflow-test-fail", install_cmd: Some("exit /b 3"), ..EMPTY };
        let res = run_tool_command(fail, InstallMode::Install, None).await;
        assert_eq!(res, OkResult::fail("Installer exited with code 3."));
        assert_eq!(cancel_install("devflow-test-fail").await, OkResult::fail("No install in progress"));
    }
}
