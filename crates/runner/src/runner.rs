//! Dev servers, builds, scripts and dependency installs (port of
//! `electron/ipc/runner.ts`).
//!
//! Channels: `runner:start|stop|restart|build|installDeps|runScript|listScripts|
//! startMany|stopMany|stopAll|getRuntime|getLogs|clearLogs`.
//! Events: `runner:status (projectId, RuntimeInfo)`, `runner:log (projectId, LogLine)`,
//! `activity:event`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use devflow_core::types::{ActivityLevel, Project};
use devflow_core::{activity, emit, handle, json, license, now_ms, proc, runtime, store, Args, Value};
use devflow_sys::node_version::{resolve_node_env, wrap_command};
use devflow_sys::pkgmanager::{pm_install, pm_run, preflight, resolve_package_manager};
use devflow_sys::{BuildIssue, LogLine, LogStream, PortOwner};
use parking_lot::{Mutex, ReentrantMutex};
use regex::Regex;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::oneshot;

use crate::util::{js_string, node_join, spawn_path, strip_ansi, LineSplitter};

pub const MAX_LOG_LINES: usize = 2000;
const STARTUP_FALLBACK: Duration = Duration::from_millis(25_000);
const STAGGER: Duration = Duration::from_millis(800);
/// A partial (newline-less) output line is logged after this much silence, so
/// prompts like "Port 3000 is in use… (Y/n)" still show up.
const PARTIAL_LINE_FLUSH: Duration = Duration::from_millis(150);
/// After the shell exits, wait at most this long for its pipes to drain.
const EXIT_DRAIN: Duration = Duration::from_millis(1500);

// ---------------------------------------------------------------------------
// wire types

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Stopped,
    Starting,
    Running,
    Building,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Dev,
    Build,
}

/// `RuntimeInfo` (src/shared/types.ts). `exit_code`: `None` = undefined,
/// `Some(None)` = null.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInfo {
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<Kind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<Option<i32>>,
}

/// `StartResult` / `RunActionResult`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_conflict: Option<PortOwner>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<BuildIssue>,
}

impl ActionResult {
    fn success() -> Self {
        Self { ok: true, ..Default::default() }
    }
    fn fail(error: impl Into<String>) -> Self {
        Self { ok: false, error: Some(error.into()), ..Default::default() }
    }
    fn blocked(issue: BuildIssue) -> Self {
        Self { ok: false, error: Some(issue.message.clone()), issue: Some(issue), port_conflict: None }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BulkFailure {
    pub id: String,
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_conflict: Option<PortOwner>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BulkResult {
    pub ok: u32,
    pub failed: Vec<BulkFailure>,
}

// ---------------------------------------------------------------------------
// state

struct RunningProc {
    /// distinguishes successive processes of the same project
    gen: u64,
    pid: u32,
    kind: Kind,
    expecting_exit: AtomicBool,
    /// the running URL was (or is being) applied — TS raced here and could
    /// apply it twice
    url_applied: AtomicBool,
    /// Interactive stdin writer for answering prompts (e.g. "Port in use? (Y/n)").
    stdin_tx: Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>,
}

#[derive(Default)]
struct State {
    procs: HashMap<String, Arc<RunningProc>>,
    /// projects with a start/build/install in its async preflight phase
    reserved: HashSet<String>,
    runtime: BTreeMap<String, RuntimeInfo>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::default()));
static LOGS: LazyLock<Mutex<HashMap<String, VecDeque<LogLine>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
/// Serializes "update + emit" so `runner:status` / `runner:log` events reach
/// the renderer in the order the state changed (reentrant: a synchronous
/// in-process subscriber may call back into the runner).
static STATUS_ORDER: LazyLock<ReentrantMutex<()>> = LazyLock::new(|| ReentrantMutex::new(()));
static LOG_ORDER: LazyLock<ReentrantMutex<()>> = LazyLock::new(|| ReentrantMutex::new(()));
static GEN: AtomicU64 = AtomicU64::new(1);

fn set_runtime(project_id: &str, f: impl FnOnce(&mut RuntimeInfo)) -> RuntimeInfo {
    let _order = STATUS_ORDER.lock();
    let next = {
        let mut st = STATE.lock();
        let r = st.runtime.entry(project_id.to_string()).or_default();
        f(r);
        r.clone()
    };
    emit!("runner:status", project_id, next);
    next
}

fn runtime_status(project_id: &str) -> Option<Status> {
    STATE.lock().runtime.get(project_id).map(|r| r.status)
}

/// `getRuntimeSnapshot()`
pub fn runtime_snapshot() -> BTreeMap<String, RuntimeInfo> {
    STATE.lock().runtime.clone()
}

fn current_proc(project_id: &str) -> Option<Arc<RunningProc>> {
    STATE.lock().procs.get(project_id).cloned()
}

fn is_current(project_id: &str, gen: u64) -> bool {
    STATE.lock().procs.get(project_id).is_some_and(|p| p.gen == gen)
}

fn insert_proc(project_id: &str, pid: u32, kind: Kind) -> Arc<RunningProc> {
    let rp = Arc::new(RunningProc {
        gen: GEN.fetch_add(1, Ordering::Relaxed),
        pid,
        kind,
        expecting_exit: AtomicBool::new(false),
        url_applied: AtomicBool::new(false),
        stdin_tx: Mutex::new(None),
    });
    let mut st = STATE.lock();
    st.procs.insert(project_id.to_string(), rp.clone());
    // `getRunningDevPids()` lists every tracked child (dev, build, script, install)
    runtime::set_running_pid(project_id, (pid != 0).then_some(pid));
    rp
}

fn send_input(project_id: &str, data: &str) -> bool {
    let Some(rp) = current_proc(project_id) else {
        return false;
    };
    let guard = rp.stdin_tx.lock();
    if let Some(tx) = guard.as_ref() {
        tx.send(data.to_string()).is_ok()
    } else {
        false
    }
}

fn remove_proc(project_id: &str, gen: u64) {
    let mut st = STATE.lock();
    if st.procs.get(project_id).is_some_and(|p| p.gen == gen) {
        if let Some(rp) = st.procs.remove(project_id) {
            *rp.stdin_tx.lock() = None;
        }
        runtime::set_running_pid(project_id, None);
    }
}

/// Holds a project's slot while a start/build/install runs its async
/// preflight, so a double click cannot spawn two processes.
struct Reservation(String);

impl Drop for Reservation {
    fn drop(&mut self) {
        STATE.lock().reserved.remove(&self.0);
    }
}

fn try_reserve(project_id: &str) -> Option<Reservation> {
    let mut st = STATE.lock();
    if st.procs.contains_key(project_id) || st.reserved.contains(project_id) {
        return None;
    }
    st.reserved.insert(project_id.to_string());
    Some(Reservation(project_id.to_string()))
}

// ---------------------------------------------------------------------------
// logs

/// `pushLog` line handling: strip ANSI, split on `\r?\n`, drop blank lines.
pub fn log_lines(text: &str) -> Vec<String> {
    strip_ansi(text)
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .filter(|l| !crate::util::js_trim(l).is_empty())
        .map(str::to_string)
        .collect()
}

/// Append to a bounded ring buffer (oldest lines dropped beyond `max`).
pub fn push_bounded<T>(buf: &mut VecDeque<T>, items: impl IntoIterator<Item = T>, max: usize) {
    buf.extend(items);
    while buf.len() > max {
        buf.pop_front();
    }
}

pub fn push_log(project_id: &str, stream: LogStream, text: &str) {
    let entries: Vec<LogLine> = log_lines(text).into_iter().map(|l| LogLine::now(stream, l)).collect();
    if entries.is_empty() {
        return;
    }
    let _order = LOG_ORDER.lock();
    {
        let mut logs = LOGS.lock();
        let buf = logs.entry(project_id.to_string()).or_default();
        push_bounded(buf, entries.iter().cloned(), MAX_LOG_LINES);
    }
    for e in entries {
        emit!("runner:log", project_id, e);
    }
}

pub(crate) fn get_logs(project_id: &str) -> Vec<LogLine> {
    LOGS.lock().get(project_id).map(|b| b.iter().cloned().collect()).unwrap_or_default()
}

fn clear_logs(project_id: &str) {
    LOGS.lock().insert(project_id.to_string(), VecDeque::new());
}

// ---------------------------------------------------------------------------
// port / URL detection

/// `URL_RE` — first `http(s)://localhost|127.0.0.1|0.0.0.0|[::]|[::1]:<port>`,
/// with fallback for `listening on (port )?:<port>`.
pub fn detect_port(text: &str) -> Option<u16> {
    static URL_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"https?://(?:localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1?\]):(\d+)").expect("static regex")
    });
    if let Some(port) = URL_RE.captures(text).and_then(|c| c.get(1)).and_then(|m| m.as_str().parse().ok()) {
        return Some(port);
    }
    static LISTEN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\blistening\s+(?:on|at)\s+(?:port\s+|:)(\d{2,5})\b").expect("static regex")
    });
    LISTEN_RE
        .captures(text)
        .and_then(|c| c.get(1))
        .and_then(|m| m.as_str().parse::<u16>().ok())
        .filter(|&p| p >= 1)
}

/// How a run command reaches the dev script, which decides how extra CLI
/// flags must be appended so they arrive at the framework intact.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Invocation {
    /// `npm` needs ` -- <flags>`; pnpm / yarn / bun forward trailing args as-is
    /// (pnpm and Yarn 2+ would pass a literal `--` through, which Next.js then
    /// reads as a project directory and Vite silently ignores).
    needs_separator: bool,
    /// The command already contains a ` -- ` separator.
    has_separator: bool,
    /// package.json script being run, when the command runs one.
    script: Option<String>,
}

fn parse_invocation(cmd: &str) -> Invocation {
    let tokens: Vec<&str> = cmd.split_whitespace().collect();
    let has_separator = tokens.contains(&"--");
    let first = tokens.first().map(|t| t.to_ascii_lowercase()).unwrap_or_default();
    let tool = first.trim_end_matches(".cmd").trim_end_matches(".exe");
    // `npm run dev`, `pnpm run dev`, `pnpm dev`, `yarn dev`, `bun run dev`
    let script_after = |i: usize| tokens.get(i).filter(|t| !t.starts_with('-')).map(|t| t.to_string());
    let (needs_separator, script) = match tool {
        "npm" => (true, if tokens.get(1) == Some(&"run") || tokens.get(1) == Some(&"run-script") { script_after(2) } else { script_after(1).filter(|s| s == "start" || s == "test") }),
        "pnpm" | "yarn" | "bun" => (false, if tokens.get(1) == Some(&"run") { script_after(2) } else { script_after(1) }),
        _ => (false, None),
    };
    Invocation { needs_separator, has_separator, script }
}

/// The port a dev script hard-codes (`--port 4000`, `-p 4000`, `--port=4000`).
fn pinned_port(script: &str) -> Option<u16> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:^|\s)(?:-p|--port)(?:\s+|=)(\d{2,5})\b").expect("static regex"));
    RE.captures(script)?.get(1)?.as_str().parse().ok()
}

fn read_script(project_path: &str, name: &str) -> Option<String> {
    let raw = std::fs::read_to_string(Path::new(project_path).join("package.json")).ok()?;
    let v: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    v.get("scripts")?.get(name)?.as_str().map(str::to_string)
}

/// `buildRunCommand` — apply the project's preferred port.
///
/// * `PORT` is always set (Next.js, CRA, Nuxt, Remix, Express-style servers read it).
/// * Next gets `-p <port>`, Vite/Vue `--port <port> --strictPort`, appended the
///   way the package manager actually forwards arguments (see [`Invocation`]).
/// * If the dev script already pins a port, no second flag is added (Vite would
///   choke on a duplicated `--port`); a warning is returned when it differs.
///
/// Returns `(command, extra env, warning)`.
pub fn build_run_command(p: &Project) -> (String, Vec<(String, String)>, Option<String>) {
    let mut cmd = if p.run_command.trim().is_empty() {
        pm_run(resolve_package_manager(Path::new(&p.path)), "dev")
    } else {
        p.run_command.trim().to_string()
    };
    let mut extra = Vec::new();
    let mut warning = None;
    let Some(port) = p.preferred_port.filter(|&n| n != 0) else { return (cmd, extra, warning) };
    extra.push(("PORT".to_string(), port.to_string()));

    let flags = match p.framework.as_str() {
        "next" => format!("-p {port}"),
        "vite" | "vue" => format!("--port {port} --strictPort"),
        _ => return (cmd, extra, warning),
    };
    let inv = parse_invocation(&cmd);
    let pinned = inv.script.as_deref().and_then(|s| read_script(&p.path, s)).and_then(|body| pinned_port(&body));
    if let Some(pinned) = pinned {
        if pinned != port {
            warning = Some(format!(
                "The \"{}\" script in package.json pins port {pinned}, so it will start there instead of {port}. \
                 Remove the port flag from the script (or set the project port to {pinned}).",
                inv.script.as_deref().unwrap_or("dev")
            ));
        }
        return (cmd, extra, warning);
    }
    if inv.needs_separator && !inv.has_separator {
        cmd.push_str(" --");
    }
    cmd.push(' ');
    cmd.push_str(&flags);
    (cmd, extra, warning)
}

/// Effective port a project will listen on: preferred port, else script-pinned port, else default port.
fn effective_port(p: &Project, cmd: &str) -> u16 {
    if let Some(port) = p.preferred_port.filter(|&n| n != 0) {
        return port;
    }
    let inv = parse_invocation(cmd);
    if let Some(pinned) = inv.script.as_deref().and_then(|s| read_script(&p.path, s)).and_then(|body| pinned_port(&body)) {
        return pinned;
    }
    p.default_port
}

fn fmt_code(code: Option<i32>) -> String {
    code.map_or_else(|| "null".to_string(), |c| c.to_string())
}

// ---------------------------------------------------------------------------
// spawning

/// `spawnEnv`: process env (PATH refreshed + optional node bin dir) + node-version env +
/// project env + extra + `NO_COLOR=1 FORCE_COLOR=0`; returns the command prefix too.
async fn spawn_env(p: &Project, extra: &[(String, String)]) -> (Vec<(String, String)>, String) {
    let node = resolve_node_env(p).await;
    if let Some(w) = &node.warning {
        push_log(&p.id, LogStream::Sys, w);
    }
    let mut path_val = spawn_path().await;
    if let Some(dir) = &node.path_prepend {
        let sep = if cfg!(windows) { ";" } else { ":" };
        path_val = format!("{dir}{sep}{path_val}");
    }
    let mut env: Vec<(String, String)> = vec![("PATH".into(), path_val)];
    env.extend(node.env);
    for (k, v) in &p.env {
        let v = match v {
            Value::String(s) => s.clone(),
            other => js_string(other),
        };
        env.push((k.clone(), v));
    }
    env.extend(extra.iter().cloned());
    env.push(("NO_COLOR".into(), "1".into()));
    env.push(("FORCE_COLOR".into(), "0".into()));
    // keys Windows cannot represent would make the spawn fail
    env.retain(|(k, v)| !k.is_empty() && !k.contains(['=', '\0']) && !v.contains('\0'));
    (env, node.prefix)
}

/// `spawn(fullCmd, { cwd, shell: true, windowsHide: true, env })` — stdin stays
/// an open pipe (as in Node) so watchers that exit on stdin EOF keep running.
fn spawn_shell(p: &Project, full_cmd: &str, env: &[(String, String)]) -> std::io::Result<tokio::process::Child> {
    let mut c = proc::shell_command(full_cmd);
    c.current_dir(&p.path);
    for (k, v) in env {
        c.env(k, v);
    }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    c.spawn()
}

type Sink = Arc<dyn Fn(LogStream, String) + Send + Sync>;

async fn read_stream<R: AsyncRead + Unpin>(mut r: R, stream: LogStream, sink: Sink) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut lines = LineSplitter::default();
    loop {
        let res = if lines.has_partial() {
            match tokio::time::timeout(PARTIAL_LINE_FLUSH, r.read(&mut buf)).await {
                Ok(res) => res,
                Err(_) => {
                    if let Some(t) = lines.take_partial() {
                        sink(stream, t);
                    }
                    continue;
                }
            }
        } else {
            r.read(&mut buf).await
        };
        match res {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for l in lines.feed(&buf[..n]) {
                    sink(stream, l);
                }
            }
        }
    }
    if let Some(t) = lines.take_partial() {
        sink(stream, t);
    }
}

enum Completion {
    Dev(Project),
    Build(Project),
    Script(Project, String),
    Install { project: Project, cmd: String, done: oneshot::Sender<ActionResult> },
}

/// Stream the child's output into the log, wait for exit, then run the
/// kind-specific exit handling.
fn monitor(project_id: String, mut child: tokio::process::Child, rp: Arc<RunningProc>, completion: Completion) {
    let dev_project = match &completion {
        Completion::Dev(p) => Some(p.clone()),
        _ => None,
    };
    let sink: Sink = {
        let id = project_id.clone();
        let rp = rp.clone();
        Arc::new(move |stream: LogStream, text: String| {
            push_log(&id, stream, &text);
            let Some(p) = &dev_project else { return };
            if rp.url_applied.load(Ordering::SeqCst) || runtime_status(&id) != Some(Status::Starting) {
                return;
            }
            // matched on the ANSI-stripped text (TS matched the raw chunk)
            if let Some(port) = detect_port(&strip_ansi(&text)) {
                if !rp.url_applied.swap(true, Ordering::SeqCst) {
                    tokio::spawn(apply_running_url(id.clone(), port, p.clone(), rp.clone()));
                }
            }
        })
    };
    let stdin = child.stdin.take();
    let stdin_task = stdin.map(|mut s| {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        *rp.stdin_tx.lock() = Some(tx);
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            while let Some(data) = rx.recv().await {
                if s.write_all(data.as_bytes()).await.is_err() || s.flush().await.is_err() {
                    break;
                }
            }
        })
    });
    let readers: Vec<tokio::task::JoinHandle<()>> = [
        child.stdout.take().map(|o| tokio::spawn(read_stream(o, LogStream::Out, sink.clone()))),
        child.stderr.take().map(|e| tokio::spawn(read_stream(e, LogStream::Err, sink.clone()))),
    ]
    .into_iter()
    .flatten()
    .collect();

    tokio::spawn(async move {
        let status = child.wait().await;
        *rp.stdin_tx.lock() = None;
        if let Some(t) = stdin_task {
            t.abort();
        }
        let code = status.ok().and_then(|s| s.code());
        // let the pipes drain (Node's 'exit' can fire before the last 'data';
        // a lingering grandchild may hold the pipe open, so bound the wait)
        let aborts: Vec<_> = readers.iter().map(|h| h.abort_handle()).collect();
        let _ = tokio::time::timeout(EXIT_DRAIN, futures::future::join_all(readers)).await;
        for a in aborts {
            a.abort();
        }
        on_exit(&project_id, &rp, code, completion).await;
    });
}

async fn on_exit(id: &str, rp: &RunningProc, code: Option<i32>, completion: Completion) {
    match completion {
        Completion::Dev(p) => {
            tokio::spawn(unregister_proxy(id.to_string()));
            remove_proc(id, rp.gen);
            let expected = rp.expecting_exit.load(Ordering::SeqCst);
            push_log(id, LogStream::Sys, &format!("Process exited with code {}", fmt_code(code)));
            if expected || code == Some(0) {
                set_runtime(id, |r| {
                    r.status = Status::Stopped;
                    r.pid = None;
                    r.port = None;
                    r.url = None;
                    r.exit_code = Some(code);
                });
                if expected {
                    activity(ActivityLevel::Info, "Server Stopped", &p.name);
                }
            } else {
                set_runtime(id, |r| {
                    r.status = Status::Error;
                    r.pid = None;
                    r.port = None;
                    r.url = None;
                    r.exit_code = Some(code);
                });
                activity(ActivityLevel::Err, "Server Crashed", &format!("{} exited with code {}", p.name, fmt_code(code)));
            }
        }
        Completion::Build(p) => {
            remove_proc(id, rp.gen);
            push_log(id, LogStream::Sys, &format!("Build finished with code {}", fmt_code(code)));
            if code == Some(0) {
                set_runtime(id, |r| {
                    r.status = Status::Stopped;
                    r.pid = None;
                    r.exit_code = Some(code);
                });
                // tell the user where the compiled output landed
                let out_path = node_join(&p.path, &p.output_dir);
                let out_exists = Path::new(&out_path).exists();
                push_log(
                    id,
                    LogStream::Sys,
                    &if out_exists {
                        format!("Build output: {out_path}")
                    } else {
                        format!("Build finished (output folder \"{}\" not found).", p.output_dir)
                    },
                );
                let msg = if out_exists { format!("{} → {}", p.name, p.output_dir) } else { p.name.clone() };
                activity(ActivityLevel::Ok, "Build Successful", &msg);
                if out_exists && store::settings().open_output_after_build {
                    tokio::task::spawn_blocking(move || {
                        if let Some(h) = devflow_core::host::try_host() {
                            let _ = h.open_path(Path::new(&out_path));
                        }
                    });
                }
            } else {
                set_runtime(id, |r| {
                    r.status = Status::Error;
                    r.pid = None;
                    r.exit_code = Some(code);
                });
                activity(ActivityLevel::Err, "Build Failed", &format!("{} exited with code {}", p.name, fmt_code(code)));
            }
        }
        Completion::Script(p, name) => {
            remove_proc(id, rp.gen);
            push_log(id, LogStream::Sys, &format!("Script \"{name}\" finished with code {}", fmt_code(code)));
            set_runtime(id, |r| {
                r.status = if code == Some(0) { Status::Stopped } else { Status::Error };
                r.pid = None;
                r.exit_code = Some(code);
            });
            if code == Some(0) {
                activity(ActivityLevel::Ok, &format!("Script: {name}"), &p.name);
            } else {
                activity(
                    ActivityLevel::Err,
                    &format!("Script failed: {name}"),
                    &format!("{} (exit {})", p.name, fmt_code(code)),
                );
            }
        }
        Completion::Install { project: p, cmd, done } => {
            remove_proc(id, rp.gen);
            set_runtime(id, |r| {
                r.status = Status::Stopped;
                r.pid = None;
                r.exit_code = Some(code);
            });
            let res = if code == Some(0) {
                push_log(id, LogStream::Sys, "Dependencies installed.");
                activity(ActivityLevel::Ok, "Dependencies installed", &p.name);
                ActionResult::success()
            } else {
                activity(ActivityLevel::Err, "Install failed", &format!("{} (exit {})", p.name, fmt_code(code)));
                ActionResult::fail(format!("{cmd} exited with code {}", fmt_code(code)))
            };
            let _ = done.send(res);
        }
    }
}

// ---------------------------------------------------------------------------
// local HTTPS proxy (owned by devflow-account, reached through the registry)

#[derive(Debug, Default)]
struct ProxyResult {
    url: Option<String>,
    error: Option<String>,
}

async fn register_proxy(project_id: &str, port: u16) -> ProxyResult {
    match devflow_core::call("internal:proxy.register", vec![json!(project_id), json!(port)]).await {
        Ok(v) => ProxyResult {
            url: v.get("url").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
            error: v.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string),
        },
        Err(e) if e.starts_with("No handler") => ProxyResult::default(),
        Err(e) => ProxyResult { url: None, error: Some(e) },
    }
}

async fn unregister_proxy(project_id: String) {
    if let Err(e) = devflow_core::call("internal:proxy.unregister", vec![json!(project_id)]).await {
        if !e.starts_with("No handler") {
            log::debug!("proxy unregister {project_id}: {e}");
        }
    }
}

async fn apply_running_url(project_id: String, port: u16, p: Project, rp: Arc<RunningProc>) {
    let proxy = register_proxy(&project_id, port).await;
    if !is_current(&project_id, rp.gen) {
        // exited while the proxy was being set up — don't resurrect "running"
        if proxy.url.is_some() {
            unregister_proxy(project_id).await;
        }
        return;
    }
    let url = proxy.url.clone().unwrap_or_else(|| format!("http://localhost:{port}/"));
    set_runtime(&project_id, |r| {
        r.status = Status::Running;
        r.port = Some(port);
        r.url = Some(url);
    });
    if let Some(u) = &proxy.url {
        activity(ActivityLevel::Ok, "Server Started", &format!("{} → {u}", p.name));
    } else if let Some(err) = proxy.error.as_deref().filter(|_| store::settings().local_domains_enabled) {
        push_log(&project_id, LogStream::Sys, &format!("Local HTTPS: {err}"));
        activity(ActivityLevel::Warn, "Local HTTPS unavailable", err);
        activity(ActivityLevel::Ok, "Server Started", &format!("{} on http://localhost:{port}/", p.name));
    } else {
        activity(ActivityLevel::Ok, "Server Started", &format!("{} on port {port}", p.name));
    }
}

// ---------------------------------------------------------------------------
// actions

pub async fn start_project(project_id: &str) -> ActionResult {
    if license::is_guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(p) = store::project(project_id) else { return ActionResult::fail("Project not found") };
    let Some(_slot) = try_reserve(project_id) else { return ActionResult::fail("Project is already running") };

    // pre-flight: Node / package manager / dependencies must be ready
    if let Some(issue) = preflight(&p, false).await {
        return ActionResult::blocked(issue);
    }

    let (cmd, extra_env, port_warning) = build_run_command(&p);
    if cmd.trim().is_empty() {
        return ActionResult::fail("No run command configured");
    }

    // pre-flight: surface an occupied port with its owning process
    let wanted = effective_port(&p, &cmd);
    if wanted != 0 && !devflow_sys::ports::is_port_free(wanted).await {
        if let Some(owner) = devflow_sys::port_owner::get_port_owner(wanted).await {
            return ActionResult {
                ok: false,
                error: Some(format!("Port {wanted} is in use by {} (PID {}).", owner.process_name, owner.pid)),
                port_conflict: Some(owner),
                issue: None,
            };
        }
        return ActionResult::fail(format!("Port {wanted} is already in use."));
    }

    if let Some(w) = port_warning {
        push_log(project_id, LogStream::Sys, &w);
    }

    // Helpful hint when the run command invokes a different package manager than the project's lockfile/packageManager.
    let detected_pm = resolve_package_manager(Path::new(&p.path));
    if let Some(first_tok) = cmd.split_whitespace().next() {
        let tool = first_tok.to_ascii_lowercase();
        let tool = tool.trim_end_matches(".cmd").trim_end_matches(".exe");
        if matches!(tool, "npm" | "pnpm" | "yarn" | "bun") && tool != detected_pm.as_str() {
            push_log(
                project_id,
                LogStream::Sys,
                &format!(
                    "Note: this project uses {}, but Run command uses \"{}\". You can sync it in the Settings tab.",
                    detected_pm.as_str(),
                    tool
                ),
            );
        }
    }

    if p.compose_auto_start == Some(true) {
        let up = crate::compose::compose_up(project_id).await;
        if !up.ok {
            let err = up.error.unwrap_or_else(|| "failed to start".into());
            push_log(project_id, LogStream::Sys, &format!("Compose stack: {err}"));
        }
    }

    let (env, prefix) = spawn_env(&p, &extra_env).await;
    let full_cmd = wrap_command(&prefix, &cmd);
    push_log(project_id, LogStream::Sys, &format!("$ {full_cmd}"));

    let child = match spawn_shell(&p, &full_cmd, &env) {
        Ok(c) => c,
        Err(e) => {
            // Node reported this asynchronously ('error' event) and still
            // resolved { ok: true }; surface it directly instead.
            push_log(project_id, LogStream::Sys, &format!("Failed to start: {e}"));
            set_runtime(project_id, |r| {
                r.status = Status::Error;
                r.pid = None;
            });
            return ActionResult::fail(format!("Failed to start: {e}"));
        }
    };
    let pid = child.id().unwrap_or(0);
    let rp = insert_proc(project_id, pid, Kind::Dev);
    set_runtime(project_id, |r| {
        r.status = Status::Starting;
        r.kind = Some(Kind::Dev);
        r.pid = (pid != 0).then_some(pid);
        r.port = None;
        r.url = None;
        r.started_at = Some(now_ms());
        r.exit_code = None;
    });
    activity(ActivityLevel::Info, "Server Starting", &p.name);

    monitor(project_id.to_string(), child, rp.clone(), Completion::Dev(p.clone()));

    // Fallback: if no URL was detected but the process is alive, assume it is up.
    let id = project_id.to_string();
    let fallback_port = wanted;
    tokio::spawn(async move {
        tokio::time::sleep(STARTUP_FALLBACK).await;
        if runtime_status(&id) == Some(Status::Starting)
            && is_current(&id, rp.gen)
            && !rp.url_applied.swap(true, Ordering::SeqCst)
        {
            apply_running_url(id, fallback_port, p, rp).await;
        }
    });

    ActionResult::success()
}

pub async fn stop_project(project_id: &str) -> ActionResult {
    let Some(rp) = current_proc(project_id).filter(|rp| rp.pid != 0) else {
        return ActionResult::fail("Project is not running");
    };
    rp.expecting_exit.store(true, Ordering::SeqCst);
    push_log(project_id, LogStream::Sys, "Stopping process tree...");
    let pid = rp.pid;
    let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
    // wait for the exit handler to clean up (max 5s)
    for _ in 0..50 {
        if !is_current(project_id, rp.gen) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ActionResult::success()
}

async fn build_project(project_id: &str) -> ActionResult {
    if license::is_guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(p) = store::project(project_id) else { return ActionResult::fail("Project not found") };
    let Some(_slot) = try_reserve(project_id) else {
        return ActionResult::fail("Stop the dev server before building");
    };

    // pre-flight: Node / package manager / dependencies / build script
    if let Some(issue) = preflight(&p, true).await {
        push_log(project_id, LogStream::Sys, &format!("Build blocked: {}", issue.message));
        return ActionResult::blocked(issue);
    }

    push_log(project_id, LogStream::Sys, &format!("$ {}", p.build_command));
    let (env, prefix) = spawn_env(&p, &[]).await;
    let full_cmd = wrap_command(&prefix, &p.build_command);
    let child = match spawn_shell(&p, &full_cmd, &env) {
        Ok(c) => c,
        Err(e) => {
            push_log(project_id, LogStream::Sys, &format!("Failed to start: {e}"));
            set_runtime(project_id, |r| {
                r.status = Status::Error;
                r.pid = None;
            });
            return ActionResult::fail(format!("Failed to start: {e}"));
        }
    };
    let pid = child.id().unwrap_or(0);
    let rp = insert_proc(project_id, pid, Kind::Build);
    set_runtime(project_id, |r| {
        r.status = Status::Building;
        r.kind = Some(Kind::Build);
        r.pid = (pid != 0).then_some(pid);
        r.started_at = Some(now_ms());
    });
    activity(ActivityLevel::Info, "Build Started", &p.name);
    monitor(project_id.to_string(), child, rp, Completion::Build(p));
    ActionResult::success()
}

/// Run `<pm> install` for a project, streaming output to its log.
async fn install_deps(project_id: &str) -> ActionResult {
    if license::is_guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(p) = store::project(project_id) else { return ActionResult::fail("Project not found") };
    let Some(_slot) = try_reserve(project_id) else { return ActionResult::fail("Stop the running process first") };

    let pm = resolve_package_manager(Path::new(&p.path));
    let cmd = pm_install(pm);
    push_log(project_id, LogStream::Sys, &format!("$ {cmd}"));
    set_runtime(project_id, |r| {
        r.status = Status::Building;
        r.kind = Some(Kind::Build);
        r.started_at = Some(now_ms());
    });
    activity(ActivityLevel::Info, "Installing dependencies", &format!("{} ({})", p.name, pm.as_str()));

    let (env, prefix) = spawn_env(&p, &[]).await;
    let full_cmd = wrap_command(&prefix, &cmd);
    let child = match spawn_shell(&p, &full_cmd, &env) {
        Ok(c) => c,
        Err(e) => {
            set_runtime(project_id, |r| {
                r.status = Status::Error;
                r.pid = None;
            });
            return ActionResult::fail(e.to_string());
        }
    };
    let pid = child.id().unwrap_or(0);
    let rp = insert_proc(project_id, pid, Kind::Build);
    let (tx, rx) = oneshot::channel();
    monitor(project_id.to_string(), child, rp, Completion::Install { project: p, cmd: cmd.clone(), done: tx });
    drop(_slot);
    rx.await.unwrap_or_else(|_| ActionResult::fail(format!("{cmd} was interrupted")))
}

async fn run_script(project_id: &str, script_name: &str) -> ActionResult {
    if license::is_guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(p) = store::project(project_id) else { return ActionResult::fail("Project not found") };
    let Some(cmd) = devflow_sys::scripts::script_command(Path::new(&p.path), script_name) else {
        return ActionResult::fail(format!("Script \"{script_name}\" not found."));
    };

    if current_proc(project_id).is_some_and(|rp| rp.kind == Kind::Dev) {
        return ActionResult::fail("Stop the dev server before running another long script, or use the terminal tab.");
    }
    // TS overwrote a running build/script entry here (orphaning it); refuse instead
    let Some(_slot) = try_reserve(project_id) else { return ActionResult::fail("Stop the running process first") };

    if let Some(issue) = preflight(&p, false).await {
        return ActionResult::blocked(issue);
    }

    let (env, prefix) = spawn_env(&p, &[]).await;
    let full_cmd = wrap_command(&prefix, &cmd);
    push_log(project_id, LogStream::Sys, &format!("$ {full_cmd}"));
    let child = match spawn_shell(&p, &full_cmd, &env) {
        Ok(c) => c,
        Err(e) => {
            push_log(project_id, LogStream::Sys, &format!("Failed to start: {e}"));
            set_runtime(project_id, |r| {
                r.status = Status::Error;
                r.pid = None;
            });
            return ActionResult::fail(format!("Failed to start: {e}"));
        }
    };
    let pid = child.id().unwrap_or(0);
    let rp = insert_proc(project_id, pid, Kind::Build);
    set_runtime(project_id, |r| {
        r.status = Status::Building;
        r.kind = Some(Kind::Build);
        r.pid = (pid != 0).then_some(pid);
        r.started_at = Some(now_ms());
    });
    activity(ActivityLevel::Info, &format!("Script: {script_name}"), &p.name);
    monitor(project_id.to_string(), child, rp, Completion::Script(p, script_name.to_string()));
    ActionResult::success()
}

pub async fn start_many(ids: &[String]) -> BulkResult {
    let mut result = BulkResult::default();
    for id in ids {
        let res = start_project(id).await;
        if res.ok {
            result.ok += 1;
        } else {
            result.failed.push(BulkFailure {
                id: id.clone(),
                error: res.error.unwrap_or_else(|| "Start failed".into()),
                port_conflict: res.port_conflict,
            });
        }
        tokio::time::sleep(STAGGER).await;
    }
    if result.ok > 0 {
        activity(ActivityLevel::Ok, "Bulk Start", &format!("{} project(s) started", result.ok));
    }
    result
}

pub async fn stop_many(ids: &[String]) -> BulkResult {
    let mut result = BulkResult::default();
    for id in ids {
        let res = stop_project(id).await;
        if res.ok {
            result.ok += 1;
        } else {
            result.failed.push(BulkFailure {
                id: id.clone(),
                error: res.error.unwrap_or_else(|| "Stop failed".into()),
                port_conflict: None,
            });
        }
    }
    if result.ok > 0 {
        activity(ActivityLevel::Info, "Bulk Stop", &format!("{} project(s) stopped", result.ok));
    }
    result
}

pub async fn stop_all_running() -> BulkResult {
    let ids: Vec<String> = STATE.lock().procs.keys().cloned().collect();
    stop_many(&ids).await
}

/// `stopAll()` for quitting: kill every tracked tree concurrently and wait
/// (until `deadline`) for the exit handlers to run.
pub async fn stop_all_children(deadline: Instant) {
    let procs: Vec<(String, Arc<RunningProc>)> =
        STATE.lock().procs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let stops = procs.into_iter().map(|(id, rp)| async move {
        rp.expecting_exit.store(true, Ordering::SeqCst);
        push_log(&id, LogStream::Sys, "Stopping process tree...");
        if rp.pid != 0 {
            let pid = rp.pid;
            let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
        }
        while is_current(&id, rp.gen) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    futures::future::join_all(stops).await;
}

// ---------------------------------------------------------------------------
// IPC

fn id_arg(a: &Args) -> String {
    a.opt_str(0).unwrap_or_default()
}

pub fn register() {
    handle("runner:start", |a: Args| async move { Ok(start_project(&id_arg(&a)).await) });
    handle("runner:stop", |a: Args| async move { Ok(stop_project(&id_arg(&a)).await) });
    handle("runner:restart", |a: Args| async move {
        let id = id_arg(&a);
        if current_proc(&id).is_some() {
            stop_project(&id).await;
        }
        Ok(start_project(&id).await)
    });
    handle("runner:build", |a: Args| async move { Ok(build_project(&id_arg(&a)).await) });
    handle("runner:installDeps", |a: Args| async move { Ok(install_deps(&id_arg(&a)).await) });
    handle("runner:runScript", |a: Args| async move {
        let script = a.opt_str(1).unwrap_or_default();
        Ok(run_script(&id_arg(&a), &script).await)
    });
    handle("runner:startMany", |a: Args| async move {
        let ids: Vec<String> = a.opt(0).unwrap_or_default();
        Ok(start_many(&ids).await)
    });
    handle("runner:stopMany", |a: Args| async move {
        let ids: Vec<String> = a.opt(0).unwrap_or_default();
        Ok(stop_many(&ids).await)
    });
    handle("runner:stopAll", |_a: Args| async move { Ok(stop_all_running().await) });
    handle("runner:listScripts", |a: Args| async move {
        let scripts = match store::project(&id_arg(&a)) {
            Some(p) => devflow_sys::scripts::list_project_scripts(Path::new(&p.path), false),
            None => Vec::new(),
        };
        Ok(scripts)
    });
    // [projectId, patch?] — the exact dev command + env Start will use, with the
    // Settings form's unsaved values (patch) applied; null in the patch clears a field
    handle("runner:previewCommand", |a: Args| async move {
        let Some(p) = store::project(&id_arg(&a)) else { return Ok(Value::Null) };
        let p = match a.raw(1) {
            Value::Object(patch) => {
                let mut v = serde_json::to_value(&p).map_err(|e| e.to_string())?;
                if let Some(o) = v.as_object_mut() {
                    for (k, val) in patch {
                        if val.is_null() {
                            o.remove(k);
                        } else {
                            o.insert(k.clone(), val.clone());
                        }
                    }
                }
                serde_json::from_value::<Project>(v).unwrap_or(p)
            }
            _ => p,
        };
        let (command, mut env, port_warning) = build_run_command(&p);
        let node = resolve_node_env(&p).await;
        let full_cmd = wrap_command(&node.prefix, &command);
        for (k, v) in &node.env {
            env.push((k.clone(), v.clone()));
        }
        let warnings: Vec<String> = [port_warning, node.warning.clone()].into_iter().flatten().collect();
        let warning = (!warnings.is_empty()).then(|| warnings.join(" "));
        Ok(json!({
            "command": full_cmd,
            "env": env,
            "warning": warning,
            "nodeResolution": node,
        }))
    });
    handle("runner:sendInput", |a: Args| async move {
        let id = id_arg(&a);
        let data = a.opt_str(1).unwrap_or_default();
        let ok = send_input(&id, &data);
        if ok && !data.trim().is_empty() {
            push_log(&id, LogStream::Sys, &format!("> {}", data.trim()));
        }
        Ok(json!({ "ok": ok }))
    });
    handle("runner:getRuntime", |_a: Args| async move { Ok(runtime_snapshot()) });
    handle("runner:getLogs", |a: Args| async move { Ok(get_logs(&id_arg(&a))) });
    handle("runner:clearLogs", |a: Args| async move {
        clear_logs(&id_arg(&a));
        Ok(true)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn project(framework: &str, preferred: Option<u16>) -> Project {
        Project {
            id: "p1".into(),
            name: "App".into(),
            path: "C:\\nope".into(),
            framework: framework.into(),
            frameworks: vec![],
            run_command: "npm run dev".into(),
            build_command: "npm run build".into(),
            output_dir: "dist".into(),
            preferred_port: preferred,
            default_port: 5173,
            env: Map::new(),
            created_at: 0,
            package_manager: None,
            auto_start: None,
            pinned_scripts: None,
            node_version: None,
            node_manager: None,
            compose_file: None,
            compose_profile: None,
            compose_auto_start: None,
            local_slug: None,
            extra: Map::new(),
        }
    }

    #[test]
    fn detects_ports_from_real_dev_server_lines() {
        // Vite 5
        assert_eq!(detect_port("  ➜  Local:   http://localhost:5173/"), Some(5173));
        // Vite with colors left in (NO_COLOR ignored) — matched after stripping
        assert_eq!(
            detect_port(&strip_ansi("  \x1b[32m➜\x1b[39m  \x1b[1mLocal\x1b[22m:   \x1b[36mhttp://localhost:\x1b[1m5174\x1b[22m/\x1b[39m")),
            Some(5174)
        );
        // Next.js 14 / 15
        assert_eq!(detect_port("   - Local:        http://localhost:3000"), Some(3000));
        assert_eq!(detect_port("   ▲ Next.js 15.0.3\n   - Local:        http://localhost:3001\n"), Some(3001));
        // CRA / webpack-dev-server
        assert_eq!(detect_port("  Local:            http://localhost:3000"), Some(3000));
        assert_eq!(detect_port("<i> [webpack-dev-server] Loopback: http://127.0.0.1:8080/"), Some(8080));
        // Nuxt / Astro / IPv6 / 0.0.0.0
        assert_eq!(detect_port("  ➜ Local:    http://0.0.0.0:3000/"), Some(3000));
        assert_eq!(detect_port("server listening on http://[::1]:4321"), Some(4321));
        assert_eq!(detect_port("server listening on http://[::]:4000/"), Some(4000));
        assert_eq!(detect_port("https://localhost:8443/app"), Some(8443));
        // no match
        assert_eq!(detect_port("  ➜  Network: http://192.168.1.4:5173/"), None);
        assert_eq!(detect_port("ready in 300 ms"), None);
        assert_eq!(detect_port("http://localhost:99999/"), None);
        // first match wins
        assert_eq!(detect_port("http://localhost:1 then http://localhost:2"), Some(1));
    }

    #[test]
    fn log_lines_split_and_filter() {
        assert_eq!(log_lines("a\r\n\r\n  \nb\n"), vec!["a".to_string(), "b".to_string()]);
        assert_eq!(log_lines("\x1b[31merror\x1b[0m: boom"), vec!["error: boom".to_string()]);
        assert_eq!(log_lines("progress\r50%"), vec!["progress\r50%".to_string()]);
        assert!(log_lines("\n\n").is_empty());
    }

    #[test]
    fn ring_buffer_keeps_last_lines() {
        let mut buf: VecDeque<u32> = VecDeque::new();
        push_bounded(&mut buf, 0..1500, MAX_LOG_LINES);
        push_bounded(&mut buf, 1500..2600, MAX_LOG_LINES);
        assert_eq!(buf.len(), MAX_LOG_LINES);
        assert_eq!(buf.front(), Some(&600));
        assert_eq!(buf.back(), Some(&2599));
    }

    fn with_cmd(framework: &str, port: Option<u16>, run: &str) -> Project {
        Project { run_command: run.into(), ..project(framework, port) }
    }

    #[test]
    fn run_command_port_overrides() {
        let port_env = vec![("PORT".to_string(), "3005".to_string())];
        // npm needs `--` to forward flags
        let (cmd, env, warn) = build_run_command(&project("next", Some(3005)));
        assert_eq!((cmd.as_str(), &env, warn), ("npm run dev -- -p 3005", &port_env, None));
        assert_eq!(build_run_command(&project("vite", Some(4000))).0, "npm run dev -- --port 4000 --strictPort");
        assert_eq!(build_run_command(&project("vue", Some(4000))).0, "npm run dev -- --port 4000 --strictPort");
        // other frameworks: PORT only
        let (cmd, env, _) = build_run_command(&project("node", Some(8080)));
        assert_eq!(cmd, "npm run dev");
        assert_eq!(env, vec![("PORT".to_string(), "8080".to_string())]);
        // no preferred port: untouched
        let (cmd, env, warn) = build_run_command(&project("next", None));
        assert_eq!((cmd.as_str(), env.is_empty(), warn), ("npm run dev", true, None));
    }

    /// pnpm / yarn / bun forward trailing args themselves — a `--` would reach
    /// Next.js as a project directory ("Invalid project directory …\-p").
    #[test]
    fn port_flags_follow_package_manager_forwarding() {
        assert_eq!(build_run_command(&with_cmd("next", Some(3005), "pnpm run dev")).0, "pnpm run dev -p 3005");
        assert_eq!(build_run_command(&with_cmd("next", Some(3005), "pnpm dev")).0, "pnpm dev -p 3005");
        assert_eq!(build_run_command(&with_cmd("vite", Some(4000), "yarn dev")).0, "yarn dev --port 4000 --strictPort");
        assert_eq!(build_run_command(&with_cmd("next", Some(3005), "bun run dev")).0, "bun run dev -p 3005");
        // npm command that already has a separator: don't add a second one
        assert_eq!(
            build_run_command(&with_cmd("next", Some(3005), "npm run dev -- --turbopack")).0,
            "npm run dev -- --turbopack -p 3005"
        );
        // a direct binary invocation gets the flags as-is
        assert_eq!(build_run_command(&with_cmd("next", Some(3005), "next dev")).0, "next dev -p 3005");
    }

    #[test]
    fn invocation_parsing() {
        let i = parse_invocation("npm run dev");
        assert_eq!((i.needs_separator, i.has_separator, i.script.as_deref()), (true, false, Some("dev")));
        assert_eq!(parse_invocation("pnpm dev").script.as_deref(), Some("dev"));
        assert_eq!(parse_invocation("yarn run start:dev").script.as_deref(), Some("start:dev"));
        assert_eq!(parse_invocation("npm start").script.as_deref(), Some("start"));
        assert!(!parse_invocation("pnpm.cmd run dev").needs_separator);
        assert_eq!(parse_invocation("node server.js").script, None);
    }

    #[test]
    fn pinned_port_detection() {
        assert_eq!(pinned_port("next dev --hostname 0.0.0.0 --port 4000"), Some(4000));
        assert_eq!(pinned_port("next dev -p 3001 --turbopack"), Some(3001));
        assert_eq!(pinned_port("vite --port=5174"), Some(5174));
        assert_eq!(pinned_port("next dev --turbopack"), None);
        assert_eq!(pinned_port("cross-env NODE_OPTIONS=--max-old-space-size=4096 next dev"), None);
    }

    #[test]
    fn script_pinned_port_is_respected() {
        let dir = std::env::temp_dir().join(format!("devflow-runner-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"scripts":{"dev":"next dev --hostname 0.0.0.0 --port 4000"}}"#).unwrap();
        let mut p = with_cmd("next", Some(4000), "pnpm run dev");
        p.path = dir.to_string_lossy().into_owned();
        // same port as pinned: no duplicate flag, no warning
        let (cmd, env, warn) = build_run_command(&p);
        assert_eq!((cmd.as_str(), warn), ("pnpm run dev", None));
        assert_eq!(env, vec![("PORT".to_string(), "4000".to_string())]);
        // different port: still no duplicate flag, but the user is told why
        p.preferred_port = Some(3400);
        let (cmd, _, warn) = build_run_command(&p);
        assert_eq!(cmd, "pnpm run dev");
        assert!(warn.unwrap().contains("pins port 4000"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn runtime_info_serializes_like_ts() {
        let r = RuntimeInfo { status: Status::Starting, kind: Some(Kind::Dev), pid: Some(42), started_at: Some(1), ..Default::default() };
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            json!({ "status": "starting", "kind": "dev", "pid": 42, "startedAt": 1 })
        );
        let r = RuntimeInfo { status: Status::Error, exit_code: Some(None), ..Default::default() };
        assert_eq!(serde_json::to_value(&r).unwrap(), json!({ "status": "error", "exitCode": null }));
        let r = RuntimeInfo { status: Status::Stopped, exit_code: Some(Some(1)), ..Default::default() };
        assert_eq!(serde_json::to_value(&r).unwrap(), json!({ "status": "stopped", "exitCode": 1 }));
        assert_eq!(serde_json::to_value(ActionResult::fail("x")).unwrap(), json!({ "ok": false, "error": "x" }));
    }

    #[tokio::test]
    async fn streams_partial_and_complete_lines() {
        let (mut w, r) = tokio::io::duplex(64);
        let got: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink: Sink = {
            let got = got.clone();
            Arc::new(move |_s, t| got.lock().push(t))
        };
        let task = tokio::spawn(read_stream(r, LogStream::Out, sink));
        use tokio::io::AsyncWriteExt;
        w.write_all(b"line one\r\nPort 3000 is in use (Y/n)").await.unwrap();
        tokio::time::sleep(PARTIAL_LINE_FLUSH * 3).await;
        assert_eq!(*got.lock(), vec!["line one".to_string(), "Port 3000 is in use (Y/n)".to_string()]);
        w.write_all(b"\nlast").await.unwrap();
        drop(w);
        task.await.unwrap();
        assert_eq!(got.lock().last().map(String::as_str), Some("last"));
    }
}
