//! Integrated terminals on ConPTY via `portable-pty` (port of
//! `electron/lib/terminal.ts` + `electron/ipc/terminal.ts`, which used node-pty).
//!
//! Channels: `term:create|write|resize|dispose|list|getBuffer|shells`
//! (`term:write` arrives fire-and-forget through `ipc_send`).
//! Events: `term:data (sessionId, data)`, `term:exit (sessionId, exitCode)`.
//!
//! Per session: a reader thread (blocking PTY reads) → a tokio "pump" task that
//! decodes UTF-8 and coalesces output (flush every 8 ms or 16 KB) before
//! emitting; a writer thread fed by a channel (so `term:write` never blocks);
//! a waiter thread that, when the shell exits, closes the pseudoconsole so the
//! reader sees EOF and the pump can emit the remaining output + `term:exit`.
//!
//! Besides the interactive shells, `term:create` runs an arbitrary program in
//! the same session machinery (used by `docker:shell` / `data:openShell`):
//!
//! ```text
//! { shell: "custom", command: ["docker", "exec", "-it", "<id>", "sh"],
//!   title?: "redis (sh)", env?: { "NAME": "value" }, cwd?, cols?, rows?, projectId? }
//! ```
//!
//! `command` is an argv (no shell parsing): `command[0]` is resolved on the
//! refreshed PATH (`devflow_sys::env::which`, honouring PATHEXT) unless it is
//! an absolute path to an existing file. `title` (≤ 120 chars) is what
//! `term:list` shows; `env` entries are added to the child's environment
//! (after PATH, so they may override it). `title` and `env` are honoured for
//! the built-in shells too; without them nothing changes.

use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use devflow_core::{emit, handle, license, now_ms, proc, Args, Value};
use parking_lot::Mutex;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};

use crate::util::{spawn_path, Utf8Decoder};

/// Rolling scrollback kept for re-attach (TS: 200 * 1024 chars).
pub const MAX_BUFFER: usize = 200 * 1024;
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(8);
pub const FLUSH_BYTES: usize = 16 * 1024;
const GIT_BASH: &str = r"C:\Program Files\Git\bin\bash.exe";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TermSessionInfo {
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub shell: String,
    pub title: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl CreateResult {
    fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, session_id: None, error: Some(e.into()) }
    }
}

/// `env` carries secrets (PGPASSWORD, MYSQL_PWD, REDISCLI_AUTH… from
/// `data:openShell`): debug output shows the names only.
struct EnvNames<'a>(&'a [(String, String)]);

impl std::fmt::Debug for EnvNames<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.0.iter().map(|(k, _)| (k, "***"))).finish()
    }
}

impl std::fmt::Debug for CreateOpts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let env: Vec<(String, String)> = self.env.iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
        f.debug_struct("CreateOpts")
            .field("project_id", &self.project_id)
            .field("cwd", &self.cwd)
            .field("shell", &self.shell)
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("command", &self.command)
            .field("title", &self.title)
            .field("env", &EnvNames(&env))
            .finish()
    }
}

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("file", &self.file)
            .field("args", &self.args)
            .field("shell", &self.shell)
            .field("title", &self.title)
            .field("env", &EnvNames(&self.env))
            .finish()
    }
}

#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateOpts {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub shell: Option<String>,
    #[serde(default)]
    pub cols: Option<f64>,
    #[serde(default)]
    pub rows: Option<f64>,
    /// `shell: "custom"` only: argv of the program to run (`command[0]` = program).
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// Session title shown by `term:list` (default: the shell / program name).
    #[serde(default)]
    pub title: Option<String>,
    /// Extra environment variables for the child.
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
}

/// Shell id for an arbitrary argv (`CreateOpts::command`).
pub const CUSTOM_SHELL: &str = "custom";
const MAX_TITLE_CHARS: usize = 120;
const MAX_ARGS: usize = 256;
const MAX_ARG_LEN: usize = 8 * 1024;

/// What to spawn for a `term:create` request.
#[derive(Clone, PartialEq)]
pub struct Launch {
    pub file: String,
    pub args: Vec<String>,
    /// `TermSessionInfo::shell`
    pub shell: String,
    pub title: String,
    pub env: Vec<(String, String)>,
}

/// Validate a session title: trimmed, control characters dropped, ≤ 120 chars.
fn clean_title(t: &str) -> Option<String> {
    let s: String = t.chars().filter(|c| !c.is_control()).collect();
    let s = s.trim();
    (!s.is_empty()).then(|| s.chars().take(MAX_TITLE_CHARS).collect())
}

/// `env` entries → `(key, value)`, rejecting what CreateProcess can't carry.
fn clean_env(env: Option<&BTreeMap<String, String>>) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for (k, v) in env.into_iter().flatten() {
        if k.is_empty() || k.contains(['=', '\0']) || v.contains('\0') {
            return Err(format!("Invalid environment variable: {k:?}"));
        }
        out.push((k.clone(), v.clone()));
    }
    Ok(out)
}

/// `"redis-cli"` / `"C:\\x\\docker.exe"` → `"redis-cli"` / `"docker"` (for default titles).
fn program_label(program: &str) -> String {
    let base = program.rsplit(['\\', '/']).next().unwrap_or(program);
    let lower = base.to_ascii_lowercase();
    match lower.rfind('.') {
        Some(i) if matches!(&lower[i..], ".exe" | ".cmd" | ".bat" | ".com") => base[..i].to_string(),
        _ => base.to_string(),
    }
}

/// Resolve what to spawn. `which` maps a program name to an executable path
/// (`devflow_sys::env::which` in the app; injectable for tests).
pub fn resolve_launch(opts: &CreateOpts, which: impl Fn(&str) -> Option<String>) -> Result<Launch, String> {
    let shell = opts.shell.clone().unwrap_or_default();
    let env = clean_env(opts.env.as_ref())?;
    let title = opts.title.as_deref().and_then(clean_title);
    if shell != CUSTOM_SHELL {
        let Some((file, args)) = shell_command(&shell) else {
            return Err(format!("{shell} is not available on this system."));
        };
        let default_title = if shell == "gitbash" { "Git Bash".to_string() } else { shell.clone() };
        return Ok(Launch { file, args, shell, title: title.unwrap_or(default_title), env });
    }
    let argv = opts.command.as_deref().unwrap_or_default();
    let Some(program) = argv.first().map(|p| p.trim()).filter(|p| !p.is_empty()) else {
        return Err("term:create: `command` must be a non-empty argv for shell \"custom\"".to_string());
    };
    if argv.len() > MAX_ARGS || argv.iter().any(|a| a.contains('\0') || a.len() > MAX_ARG_LEN) {
        return Err("term:create: invalid `command`".to_string());
    }
    let is_path = Path::new(program).is_absolute();
    let file = if is_path {
        Path::new(program).is_file().then(|| program.to_string())
    } else if program.contains(['\\', '/']) {
        None // relative paths are ambiguous (cwd vs PATH) — refuse
    } else {
        which(program)
    };
    let Some(file) = file else {
        return Err(format!("{program} was not found on PATH."));
    };
    let args = argv[1..].to_vec();
    let default_title = {
        let mut parts = vec![program_label(program)];
        parts.extend(args.iter().cloned());
        clean_title(&parts.join(" ")).unwrap_or_else(|| program_label(program))
    };
    Ok(Launch { file, args, shell: CUSTOM_SHELL.to_string(), title: title.unwrap_or(default_title), env })
}

// ---------------------------------------------------------------------------
// pure helpers (unit-tested)

/// Bounded scrollback: keeps the last `max` bytes (cut on a char boundary).
#[derive(Debug)]
pub struct ScrollBuffer {
    data: String,
    max: usize,
}

impl ScrollBuffer {
    pub fn new(max: usize) -> Self {
        Self { data: String::new(), max }
    }
    pub fn push(&mut self, s: &str) {
        self.data.push_str(s);
        if self.data.len() > self.max {
            let mut cut = self.data.len() - self.max;
            while !self.data.is_char_boundary(cut) {
                cut += 1;
            }
            self.data.drain(..cut);
        }
    }
    pub fn as_str(&self) -> &str {
        &self.data
    }
}

/// Output coalescing: text is held until `max_bytes` accumulate or
/// `interval` has passed since the first unflushed byte.
#[derive(Debug)]
pub struct Coalescer {
    pending: String,
    first_at: Option<Instant>,
    max_bytes: usize,
    interval: Duration,
}

impl Coalescer {
    pub fn new(max_bytes: usize, interval: Duration) -> Self {
        Self { pending: String::new(), first_at: None, max_bytes, interval }
    }
    /// Add text; returns a batch when the size threshold is reached or the
    /// oldest pending byte is already due.
    pub fn push(&mut self, s: &str, now: Instant) -> Option<String> {
        if !s.is_empty() {
            if self.pending.is_empty() {
                self.first_at = Some(now);
            }
            self.pending.push_str(s);
        }
        if self.pending.len() >= self.max_bytes || self.deadline().is_some_and(|d| now >= d) {
            return self.flush();
        }
        None
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.first_at.map(|t| t + self.interval)
    }
    pub fn flush(&mut self) -> Option<String> {
        self.first_at = None;
        (!self.pending.is_empty()).then(|| std::mem::take(&mut self.pending))
    }
}

/// ConPTY (created with `PSEUDOCONSOLE_INHERIT_CURSOR` by portable-pty) starts
/// by asking the terminal for the cursor position (`ESC[6n`) and waits for the
/// answer. Answer that first request here (a fresh terminal is at 1;1) instead
/// of relying on an attached xterm — otherwise the shell would hang until a
/// view attaches, and every scrollback replay would answer it again into the
/// shell's input.
#[derive(Debug)]
pub struct InitialDsr {
    seen: usize,
    active: bool,
}

impl Default for InitialDsr {
    fn default() -> Self {
        Self { seen: 0, active: true }
    }
}

const DSR: &[u8] = b"\x1b[6n";
pub const DSR_REPLY: &[u8] = b"\x1b[1;1R";

impl InitialDsr {
    pub fn active(&self) -> bool {
        self.active
    }
    /// Removes the first `ESC[6n` from early output; true when it was found.
    pub fn strip(&mut self, bytes: &mut Vec<u8>) -> bool {
        if !self.active {
            return false;
        }
        if let Some(pos) = bytes.windows(DSR.len()).position(|w| w == DSR) {
            bytes.drain(pos..pos + DSR.len());
            self.active = false;
            return true;
        }
        self.seen += bytes.len();
        if self.seen > 4096 {
            self.active = false;
        }
        false
    }
}

/// `shellCommand(shell)` → executable + args, `None` when unavailable.
pub fn shell_command(shell: &str) -> Option<(String, Vec<String>)> {
    let some = |f: &str, a: &[&str]| Some((f.to_string(), a.iter().map(|s| s.to_string()).collect()));
    match shell {
        "pwsh" => some("pwsh.exe", &["-NoLogo"]),
        "powershell" => some("powershell.exe", &["-NoLogo"]),
        "cmd" => some("cmd.exe", &[]),
        "gitbash" => Path::new(GIT_BASH).exists().then(|| some(GIT_BASH, &["--login", "-i"])).flatten(),
        "zsh" => Path::new("/bin/zsh").exists().then(|| some("/bin/zsh", &["-l"])).flatten(),
        "bash" => Path::new("/bin/bash").exists().then(|| some("/bin/bash", &["-l"])).flatten(),
        "sh" => Path::new("/bin/sh").exists().then(|| some("/bin/sh", &["-l"])).flatten(),
        _ => None,
    }
}

/// `availableShells()` — Windows shells on Windows, POSIX shells on Unix.
pub fn available_shells() -> Vec<&'static str> {
    if cfg!(windows) {
        let mut shells = vec!["powershell"];
        if let Ok(pf) = std::env::var("ProgramFiles") {
            if Path::new(&format!("{pf}\\PowerShell\\7\\pwsh.exe")).exists() {
                shells.insert(0, "pwsh");
            }
        }
        if Path::new(GIT_BASH).exists() {
            shells.push("gitbash");
        }
        shells.push("cmd");
        shells
    } else {
        let mut shells = Vec::new();
        if Path::new("/bin/zsh").exists() {
            shells.push("zsh");
        }
        if Path::new("/bin/bash").exists() {
            shells.push("bash");
        }
        if Path::new("/bin/sh").exists() {
            shells.push("sh");
        }
        if shells.is_empty() {
            shells.push("sh");
        }
        shells
    }
}

/// `Math.max(min, value || fallback)` clamped to the PTY's u16 range.
fn dim(v: Option<f64>, fallback: u16, min: u16) -> u16 {
    let v = v.filter(|x| x.is_finite() && *x != 0.0).unwrap_or(fallback as f64);
    v.max(min as f64).min(u16::MAX as f64) as u16
}

// ---------------------------------------------------------------------------
// sessions

struct Session {
    info: TermSessionInfo,
    seq: u64,
    writer: std::sync::mpsc::Sender<Vec<u8>>,
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    buffer: Arc<Mutex<ScrollBuffer>>,
    pid: Option<u32>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static SEQ: AtomicU64 = AtomicU64::new(1);
/// Sessions whose pump has not finished yet (includes disposed-but-dying ones).
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// Creations in flight, counted against the session limit.
static CREATING: AtomicUsize = AtomicUsize::new(0);

struct Spawned {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
}

fn spawn_pty(
    file: &str,
    args: &[String],
    cwd: &str,
    cols: u16,
    rows: u16,
    path: &str,
    env: &[(String, String)],
) -> Result<Spawned, String> {
    let pair = native_pty_system()
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())?;
    let mut cmd = CommandBuilder::new(file);
    cmd.args(args);
    cmd.cwd(cwd);
    cmd.env("PATH", path);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    // only the master may keep the pseudoconsole alive
    drop(pair.slave);
    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    Ok(Spawned { master: pair.master, child, reader, writer })
}

struct CreatingGuard;
impl Drop for CreatingGuard {
    fn drop(&mut self) {
        CREATING.fetch_sub(1, Ordering::SeqCst);
    }
}

pub async fn create_session(opts: CreateOpts) -> CreateResult {
    if license::is_guest() {
        return CreateResult::fail(license::GUEST_ACTION_ERROR);
    }
    let limits = license::entitlements();
    let in_use = SESSIONS.lock().len() + CREATING.fetch_add(1, Ordering::SeqCst);
    let _creating = CreatingGuard;
    if !limits.unlimited_terminals && in_use >= limits.max_terminal_sessions as usize {
        return CreateResult::fail("free_limit");
    }
    if crate::util::quitting() {
        return CreateResult::fail("DevFlow is quitting");
    }

    // `which` may refresh the PATH cache (registry read) — off the async threads
    let launch = if opts.shell.as_deref() == Some(CUSTOM_SHELL) {
        let o = opts.clone();
        tokio::task::spawn_blocking(move || resolve_launch(&o, devflow_sys::env::which))
            .await
            .unwrap_or_else(|_| Err("Failed to start terminal.".to_string()))
    } else {
        resolve_launch(&opts, |_| None)
    };
    let Launch { file, args, shell, title: shell_title, mut env } = match launch {
        Ok(l) => l,
        Err(e) => return CreateResult::fail(e),
    };
    let cols = dim(opts.cols, 80, 20);
    let rows = dim(opts.rows, 24, 5);
    let cwd = opts
        .cwd
        .clone()
        .filter(|c| !c.is_empty())
        .or_else(|| dirs::home_dir().map(|h| h.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let mut path = spawn_path().await;

    // Inherit project env overrides (and NVM bin dir if resolved) for project terminals
    if let Some(pid) = opts.project_id.as_deref().filter(|p| !p.is_empty()) {
        if let Some(proj) = devflow_core::store::project(pid) {
            let mut merged: Vec<(String, String)> = Vec::new();
            for (k, v) in &proj.env {
                if !k.is_empty() && !k.contains(['=', '\0']) && !env.iter().any(|(ek, _)| ek == k) {
                    let s = match v {
                        Value::String(s) => s.clone(),
                        other => crate::util::js_string(other),
                    };
                    if !s.contains('\0') {
                        merged.push((k.clone(), s));
                    }
                }
            }
            let node = devflow_sys::node_version::resolve_node_env(&proj).await;
            if let Some(dir) = &node.path_prepend {
                let sep = if cfg!(windows) { ";" } else { ":" };
                path = format!("{dir}{sep}{path}");
            }
            merged.extend(env);
            env = merged;
        }
    }

    let spawned = match tokio::task::spawn_blocking(move || spawn_pty(&file, &args, &cwd, cols, rows, &path, &env)).await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return CreateResult::fail(e),
        Err(_) => return CreateResult::fail("Failed to start terminal."),
    };
    let Spawned { master, mut child, mut reader, mut writer } = spawned;

    let session_id = devflow_core::new_id();
    let pid = child.process_id();
    let pump_killer = child.clone_killer();
    let killer = child.clone_killer();
    let master = Arc::new(Mutex::new(Some(master)));
    let buffer = Arc::new(Mutex::new(ScrollBuffer::new(MAX_BUFFER)));

    // writer thread: keystrokes are queued, never block the IPC handler
    let (wtx, wrx) = std::sync::mpsc::channel::<Vec<u8>>();
    let _ = std::thread::Builder::new()
        .name("term-writer".into())
        .spawn(move || {
            for data in wrx {
                if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        });

    // reader thread: blocking reads → pump
    let (otx, orx) = mpsc::channel::<Vec<u8>>(256);
    let _ = std::thread::Builder::new()
        .name("term-reader".into())
        .spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            let mut deliver = true;
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        // keep draining after the pump is gone: ConPTY's close
                        // waits for its output pipe to empty
                        if deliver && otx.blocking_send(buf[..n].to_vec()).is_err() {
                            deliver = false;
                        }
                    }
                }
            }
        });

    // waiter thread: shell exit → close the pseudoconsole → reader EOF
    let (exit_tx, exit_rx) = oneshot::channel::<u32>();
    {
        let master = master.clone();
        let _ = std::thread::Builder::new().name("term-waiter".into()).spawn(move || {
            let code = child.wait().map(|s| s.exit_code()).unwrap_or(1);
            // ClosePseudoConsole can block until conhost exits — not under the lock
            let closing = master.lock().take();
            drop(closing);
            let _ = exit_tx.send(code);
        });
    }

    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let session = Arc::new(Session {
        info: TermSessionInfo {
            session_id: session_id.clone(),
            project_id: opts.project_id.clone().filter(|p| !p.is_empty()),
            shell,
            title: shell_title,
            created_at: now_ms(),
        },
        seq,
        writer: wtx.clone(),
        master,
        buffer: buffer.clone(),
        pid,
        killer: Mutex::new(killer),
    });
    SESSIONS.lock().insert(session_id.clone(), session);
    LIVE.fetch_add(1, Ordering::SeqCst);
    tokio::spawn(pump(session_id.clone(), seq, orx, exit_rx, buffer, wtx, pump_killer));

    CreateResult { ok: true, session_id: Some(session_id), error: None }
}

fn emit_data(session_id: &str, buffer: &Mutex<ScrollBuffer>, text: String) {
    buffer.lock().push(&text);
    emit!("term:data", session_id, text);
}

async fn pump(
    session_id: String,
    seq: u64,
    mut rx: mpsc::Receiver<Vec<u8>>,
    mut exit_rx: oneshot::Receiver<u32>,
    buffer: Arc<Mutex<ScrollBuffer>>,
    writer: std::sync::mpsc::Sender<Vec<u8>>,
    mut killer: Box<dyn ChildKiller + Send + Sync>,
) {
    let mut writer = Some(writer);
    let mut dsr = InitialDsr::default();
    let mut dec = Utf8Decoder::default();
    let mut co = Coalescer::new(FLUSH_BYTES, FLUSH_INTERVAL);
    loop {
        let msg = match co.deadline() {
            Some(d) => tokio::select! {
                m = rx.recv() => m,
                _ = tokio::time::sleep_until(tokio::time::Instant::from_std(d)) => {
                    if let Some(out) = co.flush() {
                        emit_data(&session_id, &buffer, out);
                    }
                    continue;
                }
            },
            None => rx.recv().await,
        };
        let Some(mut bytes) = msg else { break };
        if dsr.strip(&mut bytes) {
            if let Some(w) = &writer {
                let _ = w.send(DSR_REPLY.to_vec());
            }
        }
        if !dsr.active() {
            writer = None; // don't keep the writer thread alive past the session
        }
        let text = dec.push(&bytes);
        if let Some(out) = co.push(&text, Instant::now()) {
            emit_data(&session_id, &buffer, out);
        }
    }
    drop(writer);
    let rest = dec.finish();
    co.push(&rest, Instant::now());
    if let Some(out) = co.flush() {
        emit_data(&session_id, &buffer, out);
    }

    // output ended; the waiter normally has the exit code already
    let code = match tokio::time::timeout(Duration::from_secs(2), &mut exit_rx).await {
        Ok(r) => r.unwrap_or(1),
        Err(_) => {
            let _ = killer.kill();
            exit_rx.await.unwrap_or(1)
        }
    };
    {
        let mut sessions = SESSIONS.lock();
        if sessions.get(&session_id).is_some_and(|s| s.seq == seq) {
            sessions.remove(&session_id);
        }
    }
    emit!("term:exit", session_id, code);
    LIVE.fetch_sub(1, Ordering::SeqCst);
}

pub fn write_session(session_id: &str, data: String) {
    if let Some(s) = SESSIONS.lock().get(session_id) {
        let _ = s.writer.send(data.into_bytes());
    }
}

pub fn resize_session(session_id: &str, cols: f64, rows: f64) {
    if !(cols > 0.0 && rows > 0.0) {
        return;
    }
    let master = SESSIONS.lock().get(session_id).map(|s| s.master.clone());
    if let Some(m) = master {
        if let Some(m) = m.lock().as_ref() {
            let size = PtySize {
                cols: cols.min(u16::MAX as f64) as u16,
                rows: rows.min(u16::MAX as f64) as u16,
                pixel_width: 0,
                pixel_height: 0,
            };
            let _ = m.resize(size);
        }
    }
}

/// Kill the shell and everything it started (node-pty killed every process
/// attached to the console); the waiter then closes the pseudoconsole and the
/// pump emits `term:exit`.
fn kill_session(s: Arc<Session>) -> tokio::task::JoinHandle<()> {
    tokio::task::spawn_blocking(move || {
        let killed = s.pid.is_some_and(proc::kill_tree);
        if !killed {
            let _ = s.killer.lock().kill();
        }
    })
}

pub fn dispose_session(session_id: &str) {
    let s = SESSIONS.lock().remove(session_id);
    if let Some(s) = s {
        drop(kill_session(s));
    }
}

pub fn list_sessions(project_id: Option<&str>) -> Vec<TermSessionInfo> {
    let mut all: Vec<(u64, TermSessionInfo)> = SESSIONS.lock().values().map(|s| (s.seq, s.info.clone())).collect();
    all.sort_by_key(|(seq, _)| *seq);
    all.into_iter()
        .map(|(_, i)| i)
        .filter(|i| project_id.is_none_or(|p| i.project_id.as_deref() == Some(p)))
        .collect()
}

pub fn get_buffer(session_id: &str) -> String {
    SESSIONS.lock().get(session_id).map(|s| s.buffer.lock().as_str().to_string()).unwrap_or_default()
}

/// `disposeAll()` + wait (until `deadline`) for every pump to finish.
pub async fn dispose_all(deadline: Instant) {
    let sessions: Vec<Arc<Session>> = SESSIONS.lock().drain().map(|(_, s)| s).collect();
    futures::future::join_all(sessions.into_iter().map(kill_session)).await;
    while LIVE.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub fn register() {
    handle("term:create", |a: Args| async move {
        let opts: CreateOpts = match a.raw(0) {
            Value::Object(_) => a.get(0)?,
            _ => return Err("term:create: invalid options".to_string()),
        };
        Ok(create_session(opts).await)
    });
    // high-frequency fire-and-forget — deliberate exception to the invoke pattern
    handle("term:write", |a: Args| async move {
        if let (Some(id), Some(data)) = (a.opt_str(0), a.opt_str(1)) {
            write_session(&id, data);
        }
        Ok(Value::Null)
    });
    handle("term:resize", |a: Args| async move {
        let id = a.opt_str(0).unwrap_or_default();
        resize_session(&id, a.opt::<f64>(1).unwrap_or(0.0), a.opt::<f64>(2).unwrap_or(0.0));
        Ok(Value::Null)
    });
    handle("term:dispose", |a: Args| async move {
        dispose_session(&a.opt_str(0).unwrap_or_default());
        Ok(Value::Null)
    });
    handle("term:list", |a: Args| async move {
        let project = a.opt_str(0).filter(|p| !p.is_empty());
        Ok(list_sessions(project.as_deref()))
    });
    handle("term:getBuffer", |a: Args| async move { Ok(get_buffer(&a.opt_str(0).unwrap_or_default())) });
    handle("term:shells", |_a: Args| async move { Ok(available_shells()) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_buffer_keeps_tail_on_char_boundary() {
        let mut b = ScrollBuffer::new(10);
        b.push("hello ");
        b.push("world!");
        assert_eq!(b.as_str(), "llo world!");
        let mut b = ScrollBuffer::new(4);
        b.push("ab€"); // € is 3 bytes → total 5, cut 1 byte → "b€"
        assert_eq!(b.as_str(), "b€");
        b.push("€");
        assert_eq!(b.as_str(), "€"); // cut lands inside the first €, moves forward
    }

    #[test]
    fn coalescer_flushes_on_size_and_time() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(16, Duration::from_millis(8));
        assert_eq!(c.push("abc", t0), None);
        assert_eq!(c.deadline(), Some(t0 + Duration::from_millis(8)));
        assert_eq!(c.push("def", t0 + Duration::from_millis(3)), None);
        // due → flushes everything pending
        assert_eq!(c.push("g", t0 + Duration::from_millis(9)).as_deref(), Some("abcdefg"));
        assert_eq!(c.deadline(), None);
        // size threshold
        let t1 = t0 + Duration::from_millis(20);
        assert_eq!(c.push("0123456789", t1), None);
        assert_eq!(c.push("abcdef", t1).as_deref(), Some("0123456789abcdef"));
        // explicit flush (timer)
        assert_eq!(c.push("x", t1), None);
        assert_eq!(c.flush().as_deref(), Some("x"));
        assert_eq!(c.flush(), None);
        // empty pushes don't arm the timer
        assert_eq!(c.push("", t1), None);
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn initial_dsr_is_answered_once() {
        let mut d = InitialDsr::default();
        let mut b = b"\x1b[6n\x1b[?9001h".to_vec();
        assert!(d.strip(&mut b));
        assert_eq!(b, b"\x1b[?9001h");
        let mut b = b"\x1b[6n".to_vec();
        assert!(!d.strip(&mut b));
        assert_eq!(b, b"\x1b[6n");
        // gives up after early output without a request
        let mut d = InitialDsr::default();
        let mut big = vec![b'x'; 5000];
        assert!(!d.strip(&mut big));
        assert!(!d.active());
    }

    #[test]
    fn shells_and_dims() {
        assert_eq!(shell_command("cmd"), Some(("cmd.exe".to_string(), vec![])));
        assert_eq!(shell_command("powershell").map(|c| c.1), Some(vec!["-NoLogo".to_string()]));
        assert_eq!(shell_command("fish"), None);
        let shells = available_shells();
        if cfg!(windows) {
            assert!(shells.contains(&"powershell") && shells.last() == Some(&"cmd"));
        } else {
            assert!(!shells.is_empty());
        }
        assert_eq!(dim(None, 80, 20), 80);
        assert_eq!(dim(Some(0.0), 80, 20), 80);
        assert_eq!(dim(Some(10.0), 80, 20), 20);
        assert_eq!(dim(Some(132.0), 80, 20), 132);
    }

    fn custom(cmd: &[&str]) -> CreateOpts {
        CreateOpts {
            shell: Some(CUSTOM_SHELL.into()),
            command: Some(cmd.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        }
    }

    fn fake_which(p: &str) -> Option<String> {
        (p == "docker").then(|| r"C:\Program Files\Docker\Docker\resources\bin\docker.exe".to_string())
    }

    #[test]
    fn custom_command_argv_resolution() {
        // argv is kept verbatim (no shell parsing); program resolved via `which`
        let l = resolve_launch(&custom(&["docker", "exec", "-it", "abc123", "sh"]), fake_which).unwrap();
        assert_eq!(l.file, r"C:\Program Files\Docker\Docker\resources\bin\docker.exe");
        assert_eq!(l.args, vec!["exec", "-it", "abc123", "sh"]);
        assert_eq!(l.shell, "custom");
        assert_eq!(l.title, "docker exec -it abc123 sh");
        assert!(l.env.is_empty());

        // arguments with spaces / quotes / shell metacharacters stay single args
        let l = resolve_launch(&custom(&["docker", "exec", "x", "psql", "-c", "select 1; & | \"q\""]), fake_which).unwrap();
        assert_eq!(l.args.last().unwrap(), "select 1; & | \"q\"");

        // explicit title + env
        let mut o = custom(&["docker", "exec", "-it", "db", "psql"]);
        o.title = Some("  postgres\n(psql)  ".into());
        o.env = Some(BTreeMap::from([("PGPASSWORD".to_string(), "s3cret".to_string())]));
        let l = resolve_launch(&o, fake_which).unwrap();
        assert_eq!(l.title, "postgres(psql)");
        assert_eq!(l.env, vec![("PGPASSWORD".to_string(), "s3cret".to_string())]);
        o.title = Some("x".repeat(500));
        assert_eq!(resolve_launch(&o, fake_which).unwrap().title.chars().count(), 120);

        // errors
        let err = |o: &CreateOpts| resolve_launch(o, fake_which).unwrap_err();
        assert!(err(&custom(&[])).contains("non-empty argv"));
        assert!(err(&custom(&["  "])).contains("non-empty argv"));
        assert_eq!(err(&custom(&["nope-not-here", "x"])), "nope-not-here was not found on PATH.");
        assert_eq!(err(&custom(&[r"bin\docker", "x"])), r"bin\docker was not found on PATH.");
        assert_eq!(err(&custom(&[r"C:\definitely\missing.exe"])), r"C:\definitely\missing.exe was not found on PATH.");
        assert!(err(&custom(&["docker", "a\0b"])).contains("invalid `command`"));
        let mut bad_env = custom(&["docker"]);
        bad_env.env = Some(BTreeMap::from([("A=B".to_string(), "x".to_string())]));
        assert!(err(&bad_env).contains("Invalid environment variable"));
        let mut no_cmd = custom(&[]);
        no_cmd.command = None;
        assert!(err(&no_cmd).contains("non-empty argv"));

        // absolute path to an existing program is used as-is (no PATH lookup)
        let cmd = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        let l = resolve_launch(&custom(&[&cmd, "/c", "echo"]), |_| None).unwrap();
        assert_eq!(l.file, cmd);
        assert_eq!(l.title, "cmd /c echo");
        assert_eq!(program_label(r"C:\x\Docker.EXE"), "Docker");
        assert_eq!(program_label("redis-cli"), "redis-cli");
    }

    #[test]
    fn debug_output_never_shows_env_values() {
        let mut o = custom(&["docker", "exec", "-it", "db", "psql"]);
        o.env = Some(BTreeMap::from([("PGPASSWORD".to_string(), "s3cret-value".to_string())]));
        let opts = format!("{o:?}");
        assert!(opts.contains("PGPASSWORD") && !opts.contains("s3cret-value"), "{opts}");
        let l = resolve_launch(&o, fake_which).unwrap();
        let launch = format!("{l:?}");
        assert!(launch.contains("PGPASSWORD") && !launch.contains("s3cret-value"), "{launch}");
    }

    #[test]
    fn builtin_shells_unchanged_by_launch_resolution() {
        let opts = |s: &str| CreateOpts { shell: Some(s.into()), ..Default::default() };
        let l = resolve_launch(&opts("cmd"), |_| None).unwrap();
        assert_eq!((l.file.as_str(), l.shell.as_str(), l.title.as_str()), ("cmd.exe", "cmd", "cmd"));
        assert!(l.args.is_empty() && l.env.is_empty());
        let l = resolve_launch(&opts("powershell"), |_| None).unwrap();
        assert_eq!((l.title.as_str(), l.args.clone()), ("powershell", vec!["-NoLogo".to_string()]));
        if Path::new(GIT_BASH).exists() {
            assert_eq!(resolve_launch(&opts("gitbash"), |_| None).unwrap().title, "Git Bash");
        }
        // `command` is ignored for built-in shells; unknown shells keep the old error
        let mut o = opts("cmd");
        o.command = Some(vec!["evil.exe".into()]);
        assert_eq!(resolve_launch(&o, |_| None).unwrap().file, "cmd.exe");
        assert_eq!(resolve_launch(&opts("fish"), |_| None).unwrap_err(), "fish is not available on this system.");
        assert_eq!(
            resolve_launch(&CreateOpts::default(), |_| None).unwrap_err(),
            " is not available on this system."
        );
        // the old wire shape still deserializes; new fields are optional
        let o: CreateOpts = serde_json::from_value(serde_json::json!({ "shell": "cmd", "cols": 80 })).unwrap();
        assert!(o.command.is_none() && o.title.is_none() && o.env.is_none());
        let o: CreateOpts = serde_json::from_value(serde_json::json!({
            "shell": "custom", "command": ["docker", "ps"], "title": "t", "env": { "A": "1" }
        }))
        .unwrap();
        assert_eq!(o.command.as_deref(), Some(&["docker".to_string(), "ps".to_string()][..]));
        assert_eq!(o.env.unwrap()["A"], "1");
    }

    /// Real ConPTY: `term:create` with a custom argv runs it in a session that
    /// `term:list` shows with its title, streams `term:data` and ends with `term:exit`.
    /// `cargo test -p devflow-runner -- --ignored custom_command_session`
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn custom_command_session() {
        // another ignored test may have run the quit path in this process
        crate::util::QUITTING.store(false, Ordering::SeqCst);
        let data: Arc<Mutex<String>> = Arc::default();
        let exit: Arc<Mutex<Option<Value>>> = Arc::default();
        {
            let d = data.clone();
            devflow_core::subscribe("term:data", move |a| d.lock().push_str(a[1].as_str().unwrap_or("")));
            let e = exit.clone();
            devflow_core::subscribe("term:exit", move |a| *e.lock() = Some(a[1].clone()));
        }
        let mut o = custom(&["cmd", "/d", "/c", "echo custom-%MARK%-ok & ping -n 2 127.0.0.1 >nul"]);
        o.title = Some("my session".into());
        o.env = Some(BTreeMap::from([("MARK".to_string(), "xyz".to_string())]));
        let res = create_session(o).await;
        assert!(res.ok, "{res:?}");
        let sid = res.session_id.unwrap();
        let listed = list_sessions(None);
        let me = listed.iter().find(|s| s.session_id == sid).expect("listed");
        assert_eq!((me.shell.as_str(), me.title.as_str()), ("custom", "my session"));
        let end = Instant::now() + Duration::from_secs(15);
        while exit.lock().is_none() && Instant::now() < end {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let text = data.lock().clone();
        assert!(text.contains("custom-xyz-ok"), "output: {text:?}");
        assert_eq!(*exit.lock(), Some(Value::from(0)), "output: {text:?}");
        assert!(list_sessions(None).iter().all(|s| s.session_id != sid));
    }

    /// PTY output with VT sequences (CSI incl. private modes, OSC titles) removed.
    fn vt_text(bytes: &[u8]) -> String {
        let re = regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07]*\x07").unwrap();
        re.replace_all(&String::from_utf8_lossy(bytes), "").into_owned()
    }

    /// The typed command echoed back, then its output: "hi" twice after "echo"
    /// (ConPTY may render spaces as cursor moves, so don't rely on "echo hi").
    fn echoed_hi(text: &str) -> bool {
        text.find("echo").is_some_and(|i| text[i + 4..].matches("hi").count() >= 2)
    }

    /// Real ConPTY round-trip: spawn cmd.exe, type `echo hi`, read it back.
    /// `cargo test -p devflow-runner -- --ignored pty_smoke`
    #[test]
    #[ignore]
    fn pty_smoke_cmd_echo() {
        let path = std::env::var("PATH").unwrap_or_default();
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let Spawned { master, mut child, mut reader, mut writer } =
            spawn_pty("cmd.exe", &[], &cwd, 80, 24, &path, &[]).expect("spawn cmd.exe in a pty");
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut dsr = InitialDsr::default();
        let mut answered_dsr = false;
        let mut out = Vec::new();
        let mut sent = false;
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let Ok(mut chunk) = rx.recv_timeout(Duration::from_millis(300)) else {
                if !sent {
                    writer.write_all(b"echo hi\r").unwrap();
                    writer.flush().unwrap();
                    sent = true;
                }
                continue;
            };
            if dsr.strip(&mut chunk) {
                answered_dsr = true;
                writer.write_all(DSR_REPLY).unwrap();
                writer.flush().unwrap();
            }
            out.extend_from_slice(&chunk);
            if echoed_hi(&vt_text(&out)) {
                break;
            }
        }
        let text = vt_text(&out);
        writer.write_all(b"exit\r").ok();
        writer.flush().ok();
        let _ = child.wait();
        drop(master);
        eprintln!("answered initial DSR: {answered_dsr}\n--- pty output ---\n{text}\n---");
        assert!(sent, "never sent the command");
        assert!(echoed_hi(&text), "`echo hi` + `hi` not found in PTY output: {text:?}");
    }
}
