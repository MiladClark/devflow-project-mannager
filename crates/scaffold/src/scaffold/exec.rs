//! Running the scaffolding commands: `run` (plain `cmd.exe /d /s /c` with
//! piped output, used for `<pm> install` / add-on installs) and `run_pty`
//! (the `create-*` CLIs inside a ConPTY so they get the TTY they expect and the
//! user can answer prompts from the install log panel via `scaffold:input`).
//!
//! History notes carried over from the TypeScript version:
//! * create-payload-app crashes with "uv_tty_init returned EBADF" when started
//!   with a non-TTY stdin — hence the PTY.
//! * cmd.exe does not understand `\"` escapes, so the command line must reach
//!   `cmd /s /c` verbatim (node-pty needed a single pre-built string). Here the
//!   plain runner passes it raw through `devflow_core::proc::shell_command`,
//!   and the PTY runner (portable-pty always re-quotes argv the MSVCRT way)
//!   hands it to cmd through an environment variable — see [`pty_command`].

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::proc;
use devflow_sys::LogStream;
use parking_lot::Mutex;
use portable_pty::{native_pty_system, Child, ChildKiller, CommandBuilder, MasterPty, PtySize};
use regex::Regex;
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::slog;
use crate::text::{js_trim, split_lines, strip_csi, strip_osc, Utf8Stream};

/// `SCAFFOLD_TIMEOUT_MS` — 20 minutes per command.
pub const SCAFFOLD_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// How long a detected prompt waits for the user to type an answer before giving up.
pub const PROMPT_ANSWER_TIMEOUT: Duration = Duration::from_secs(3 * 60);
/// After the PTY child exits, how long to keep draining the console output.
const PTY_DRAIN_GRACE: Duration = Duration::from_secs(3);
/// After a piped child exits, how long to wait for its pipes to close
/// (a detached grandchild may keep them open).
const PIPE_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Environment variable carrying the raw command line into the PTY's cmd.exe.
pub const PTY_CMDLINE_VAR: &str = "DEVFLOW_SCAFFOLD_CMDLINE";

/// Matches common prompts from create-* CLIs (prompts, inquirer, clack, …).
pub fn interactive_prompt_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\?\s+(?:Select|Add|Enable|Project name|Package name|Overwrite|Which|Choose|Pick)\b|Use arrow-keys|Return to submit|^◆\s+\S",
        )
        .expect("static regex")
    })
}

// ---------------------------------------------------------------- shared state

struct ActivePty {
    token: u64,
    pid: Option<u32>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    /// Re-arms the "no answer" deadline when the user types something.
    input_tx: mpsc::UnboundedSender<()>,
}

struct ExecState {
    cancelled: AtomicBool,
    next_token: AtomicU64,
    /// (token, pid) of the running piped child.
    child: Mutex<Option<(u64, u32)>>,
    pty: Mutex<Option<ActivePty>>,
}

fn state() -> &'static ExecState {
    static S: OnceLock<ExecState> = OnceLock::new();
    S.get_or_init(|| ExecState {
        cancelled: AtomicBool::new(false),
        next_token: AtomicU64::new(1),
        child: Mutex::new(None),
        pty: Mutex::new(None),
    })
}

fn next_token() -> u64 {
    state().next_token.fetch_add(1, Ordering::Relaxed)
}

/// `scaffoldWasCancelled()`.
pub fn cancelled() -> bool {
    state().cancelled.load(Ordering::SeqCst)
}

/// `scaffoldCancelled = false` at the start of a scaffold.
pub fn reset_cancelled() {
    state().cancelled.store(false, Ordering::SeqCst);
}

/// `activeScaffoldChild = null` (the `finally` of `scaffold()`).
pub fn forget_child() {
    *state().child.lock() = None;
}

/// `cancelActiveScaffold()` — mark cancelled and kill the running command's
/// whole process tree (piped child and/or PTY).
pub async fn cancel_active() {
    let st = state();
    st.cancelled.store(true, Ordering::SeqCst);
    let child_pid = st.child.lock().map(|(_, pid)| pid);
    let pty = st.pty.lock().as_ref().map(|p| (p.pid, p.killer.clone_killer()));
    let _ = tokio::task::spawn_blocking(move || {
        if let Some(pid) = child_pid {
            proc::kill_tree(pid);
        }
        if let Some((pid, mut killer)) = pty {
            kill_pty_blocking(pid, &mut killer);
        }
    })
    .await;
}

/// `writeScaffoldInput(data)` — forward what the user typed to the running CLI.
pub fn write_input(data: &str) -> bool {
    let mut g = state().pty.lock();
    let Some(p) = g.as_mut() else { return false };
    if p.writer.write_all(data.as_bytes()).and_then(|_| p.writer.flush()).is_err() {
        return false;
    }
    let _ = p.input_tx.send(());
    true
}

fn kill_pty_blocking(pid: Option<u32>, killer: &mut Box<dyn ChildKiller + Send + Sync>) {
    // the whole tree first (taskkill /T needs the parent alive to find the
    // children), then the shell itself as a fallback
    if let Some(pid) = pid {
        proc::kill_tree(pid);
    }
    let _ = killer.kill();
}

async fn kill_tree_async(pid: u32) {
    let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
}

/// `scaffoldEnv()` — the app's environment plus quiet, non-interactive npm settings.
pub fn scaffold_env() -> HashMap<String, String> {
    const OVERRIDES: [(&str, &str); 8] = [
        ("NO_COLOR", "1"),
        ("FORCE_COLOR", "0"),
        ("CI", "true"),
        ("npm_config_yes", "true"),
        ("npm_config_loglevel", "info"),
        ("npm_config_progress", "false"),
        ("npm_config_fund", "false"),
        ("npm_config_audit", "false"),
    ];
    let mut env: HashMap<String, String> = std::env::vars().collect();
    // Windows env names are case-insensitive: drop any differently-cased copy first
    env.retain(|k, _| !OVERRIDES.iter().any(|(o, _)| k.eq_ignore_ascii_case(o)));
    for (k, v) in OVERRIDES {
        env.insert(k.to_string(), v.to_string());
    }
    env
}

/// Exit code as Node reports it on Windows (the unsigned DWORD).
pub fn exit_code_of(status: std::process::ExitStatus) -> i64 {
    status.code().map(|c| c as u32 as i64).unwrap_or(1)
}

// ---------------------------------------------------------------- piped run

/// Handle one output chunk of a piped command: log each non-empty line
/// (ANSI stripped). Returns true when an interactive prompt was seen.
fn handle_piped_chunk(text: &str, stream: LogStream) -> bool {
    let mut saw_prompt = false;
    for line in split_lines(text) {
        let stripped = strip_csi(line);
        let trimmed = js_trim(&stripped);
        if trimmed.is_empty() {
            continue;
        }
        slog(trimmed, if stream == LogStream::Err { LogStream::Err } else { LogStream::Out });
        if interactive_prompt_re().is_match(trimmed) {
            saw_prompt = true;
            slog(
                "Interactive CLI prompt detected — aborting because DevFlow cannot answer terminal prompts.",
                LogStream::Err,
            );
        }
    }
    saw_prompt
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

fn far_future() -> Instant {
    Instant::now() + Duration::from_secs(365 * 24 * 3600)
}

/// `run(cmd, cwd, timeoutMs)` — `cmd` through `cmd.exe /d /s /c "<cmd>"` with
/// piped output. Resolves to the exit code (130 = cancelled / interactive
/// prompt, 124 = timeout). `Err` when the process could not be started (the TS
/// promise rejected).
pub async fn run(cmd: &str, cwd: &Path, timeout: Duration) -> Result<i64, String> {
    if cancelled() {
        return Ok(130);
    }
    slog(format!("$ {cmd}"), LogStream::Sys);
    let mut c = proc::shell_command(cmd);
    c.current_dir(cwd)
        .env_clear()
        .envs(scaffold_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("spawn {cmd}: {e}"))?;
    let pid = child.id().unwrap_or(0);
    let token = next_token();
    *state().child.lock() = Some((token, pid));
    let result = drive_piped(&mut child, pid, timeout).await;
    {
        let mut g = state().child.lock();
        if g.is_some_and(|(t, _)| t == token) {
            *g = None;
        }
    }
    Ok(result)
}

async fn drive_piped(child: &mut tokio::process::Child, pid: u32, timeout: Duration) -> i64 {
    let (tx, mut rx) = mpsc::unbounded_channel();
    spawn_pipe_reader(child.stdout.take(), LogStream::Out, tx.clone());
    spawn_pipe_reader(child.stderr.take(), LogStream::Err, tx);
    let mut decoders = (Utf8Stream::default(), Utf8Stream::default());
    let deadline = Instant::now() + timeout;
    let mut exit: Option<i64> = None;
    let mut drain_until: Option<Instant> = None;
    let mut pipes_open = true;

    loop {
        tokio::select! {
            msg = rx.recv(), if pipes_open => match msg {
                Some((stream, bytes)) => {
                    let dec = if stream == LogStream::Err { &mut decoders.1 } else { &mut decoders.0 };
                    let text = dec.push(&bytes);
                    if handle_piped_chunk(&text, stream) {
                        kill_tree_async(pid).await;
                        return 130;
                    }
                }
                None => pipes_open = false,
            },
            status = child.wait(), if exit.is_none() => {
                exit = Some(status.map(exit_code_of).unwrap_or(1));
                drain_until = Some(Instant::now() + PIPE_DRAIN_GRACE);
            },
            _ = tokio::time::sleep_until(drain_until.unwrap_or_else(far_future)), if drain_until.is_some() && pipes_open => {
                pipes_open = false;
            },
            _ = tokio::time::sleep_until(deadline), if exit.is_none() => {
                slog(format!("Command timed out after {} minutes", (timeout.as_secs_f64() / 60.0).round()), LogStream::Err);
                kill_tree_async(pid).await;
                return 124;
            },
        }
        if let Some(code) = exit {
            if !pipes_open {
                return if cancelled() { 130 } else { code };
            }
        }
    }
}

// ---------------------------------------------------------------- PTY run

struct PtyProc {
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
}

enum PtyStart {
    /// No ConPTY on this system — fall back to the piped runner.
    Unavailable,
    Failed(String),
    Started(PtyProc),
}

/// Arguments for the PTY shell. portable-pty rebuilds the Windows command line
/// from argv with MSVCRT quoting (`"` → `\"`), which cmd.exe does not
/// understand — the very bug node-pty had. So cmd receives only
/// `%DEVFLOW_SCAFFOLD_CMDLINE%`: percent expansion happens before cmd parses
/// quotes and operators, so the line runs exactly as if typed after
/// `cmd /d /s /c "…"` (and `%` inside the value is not expanded twice).
pub fn pty_shell_args() -> Vec<String> {
    if cfg!(windows) {
        vec!["/d".into(), "/s".into(), "/c".into(), format!("%{PTY_CMDLINE_VAR}%")]
    } else {
        vec!["-c".into(), format!("eval \"${PTY_CMDLINE_VAR}\"")]
    }
}

fn pty_command(cmd: &str, cwd: &Path) -> CommandBuilder {
    let shell = if cfg!(windows) {
        std::env::var("ComSpec").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "cmd.exe".into())
    } else {
        "/bin/sh".into()
    };
    let mut b = CommandBuilder::new(shell);
    b.args(pty_shell_args());
    b.env_clear();
    for (k, v) in scaffold_env() {
        b.env(k, v);
    }
    b.env(PTY_CMDLINE_VAR, cmd);
    b.cwd(cwd);
    b
}

fn start_pty(cmd: &str, cwd: &Path) -> PtyStart {
    let size = PtySize { rows: 30, cols: 120, pixel_width: 0, pixel_height: 0 };
    // portable-pty panics (lazy_static) when kernel32 has no CreatePseudoConsole
    let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| native_pty_system().openpty(size)));
    let pair = match opened {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => return PtyStart::Failed(e.to_string()),
        Err(_) => return PtyStart::Unavailable,
    };
    let mut child = match pair.slave.spawn_command(pty_command(cmd, cwd)) {
        Ok(c) => c,
        Err(e) => return PtyStart::Failed(e.to_string()),
    };
    drop(pair.slave);
    let io = pair.master.try_clone_reader().and_then(|r| pair.master.take_writer().map(|w| (r, w)));
    match io {
        Ok((reader, writer)) => PtyStart::Started(PtyProc { master: pair.master, child, reader, writer }),
        Err(e) => {
            let _ = child.kill();
            PtyStart::Failed(e.to_string())
        }
    }
}

/// Close the pseudo console off the async threads (ClosePseudoConsole may
/// block until the output pipe is drained).
fn close_master(master: Option<Box<dyn MasterPty + Send>>) {
    if let Some(m) = master {
        tokio::task::spawn_blocking(move || drop(m));
    }
}

/// Line assembler for PTY output (`lineBuf` + `handleLine` in TS).
#[derive(Default)]
pub struct PtyLines {
    buf: String,
}

impl PtyLines {
    /// Append decoded output; returns the complete lines (raw).
    pub fn push(&mut self, data: &str) -> Vec<String> {
        self.buf.push_str(data);
        let mut parts: Vec<String> = split_lines(&self.buf).into_iter().map(str::to_string).collect();
        self.buf = parts.pop().unwrap_or_default();
        parts
    }

    /// The unterminated remainder (flushed when the command exits).
    pub fn take_rest(&mut self) -> Option<String> {
        (!self.buf.is_empty()).then(|| std::mem::take(&mut self.buf))
    }
}

/// `handleLine` — strip CSI + OSC, trim, log. Returns true for a prompt.
pub fn clean_pty_line(raw: &str) -> Option<String> {
    let s = strip_osc(&strip_csi(raw));
    let t = js_trim(&s);
    (!t.is_empty()).then(|| t.to_string())
}

fn handle_pty_line(raw: &str) -> bool {
    let Some(line) = clean_pty_line(raw) else { return false };
    slog(&line, LogStream::Out);
    if interactive_prompt_re().is_match(&line) {
        slog("The installer is asking a question — type your answer below and press Enter.", LogStream::Sys);
        return true;
    }
    false
}

/// ConPTY (started with PSEUDOCONSOLE_INHERIT_CURSOR by portable-pty) asks the
/// terminal for the cursor position (`ESC[6n`) and holds output until it gets
/// an answer. There is no terminal emulator on this side, so answer "1;1".
fn answers_cursor_query(tail: &mut Vec<u8>, chunk: &[u8]) -> bool {
    const DSR: &[u8] = b"\x1b[6n";
    tail.extend_from_slice(chunk);
    let hit = tail.windows(DSR.len()).any(|w| w == DSR);
    let keep = tail.len().saturating_sub(DSR.len() - 1);
    tail.drain(..keep);
    hit
}

/// `runPty(cmd, cwd, timeoutMs)` — like [`run`], inside a pseudo terminal.
/// A detected prompt is not fatal: the user can answer it through
/// `scaffold:input`; only if nothing is typed for
/// [`PROMPT_ANSWER_TIMEOUT`] the command is cancelled (130).
pub async fn run_pty(cmd: &str, cwd: &Path, timeout: Duration) -> Result<i64, String> {
    if cancelled() {
        return Ok(130);
    }
    let (c, d) = (cmd.to_string(), cwd.to_path_buf());
    let started = tokio::task::spawn_blocking(move || start_pty(&c, &d))
        .await
        .unwrap_or_else(|e| PtyStart::Failed(e.to_string()));
    let p = match started {
        PtyStart::Unavailable => {
            slog("Pseudo-terminal unavailable — falling back to a non-interactive shell.", LogStream::Sys);
            return run(cmd, cwd, timeout).await;
        }
        PtyStart::Failed(e) => {
            slog(format!("$ {cmd}"), LogStream::Sys);
            slog(format!("Failed to start command: {e}"), LogStream::Err);
            return Ok(1);
        }
        PtyStart::Started(p) => p,
    };
    slog(format!("$ {cmd}"), LogStream::Sys);

    let PtyProc { master, mut child, mut reader, writer } = p;
    let pid = child.process_id();
    let mut killer = child.clone_killer();
    let (input_tx, mut input_rx) = mpsc::unbounded_channel::<()>();
    let token = next_token();
    *state().pty.lock() = Some(ActivePty { token, pid, writer, killer: child.clone_killer(), input_tx });

    // blocking reader: PTY output → channel
    let (data_tx, mut data_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::Builder::new()
        .name("scaffold-pty-read".into())
        .spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if data_tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .ok();
    // blocking waiter: exit code → oneshot
    let (exit_tx, mut exit_rx) = tokio::sync::oneshot::channel::<i64>();
    std::thread::Builder::new()
        .name("scaffold-pty-wait".into())
        .spawn(move || {
            let code = child.wait().map(|s| s.exit_code() as i64).unwrap_or(1);
            let _ = exit_tx.send(code);
        })
        .ok();

    let mut master = Some(master);
    let mut lines = PtyLines::default();
    let mut decoder = Utf8Stream::default();
    let mut dsr_tail = Vec::new();
    let deadline = Instant::now() + timeout;
    let mut prompt_armed = false;
    let mut answer_deadline: Option<Instant> = None;
    let mut exit_code: Option<i64> = None;
    let mut drain_until: Option<Instant> = None;
    let mut data_open = true;

    let code = loop {
        tokio::select! {
            chunk = data_rx.recv(), if data_open => match chunk {
                Some(bytes) => {
                    if answers_cursor_query(&mut dsr_tail, &bytes) {
                        if let Some(p) = state().pty.lock().as_mut().filter(|p| p.token == token) {
                            let _ = p.writer.write_all(b"\x1b[1;1R").and_then(|_| p.writer.flush());
                        }
                    }
                    let text = decoder.push(&bytes);
                    for raw in lines.push(&text) {
                        if handle_pty_line(&raw) && exit_code.is_none() {
                            prompt_armed = true;
                            answer_deadline = Some(Instant::now() + PROMPT_ANSWER_TIMEOUT);
                        }
                    }
                }
                None => data_open = false,
            },
            code = &mut exit_rx, if exit_code.is_none() => {
                exit_code = Some(code.unwrap_or(1));
                // closing the pseudo console flushes the last frame and ends the reader
                close_master(master.take());
                drain_until = Some(Instant::now() + PTY_DRAIN_GRACE);
            },
            Some(()) = input_rx.recv() => {
                if prompt_armed && exit_code.is_none() {
                    answer_deadline = Some(Instant::now() + PROMPT_ANSWER_TIMEOUT);
                }
            },
            _ = tokio::time::sleep_until(answer_deadline.unwrap_or_else(far_future)), if answer_deadline.is_some() && exit_code.is_none() => {
                slog(
                    format!("No answer after {} minutes — cancelling the installer.", PROMPT_ANSWER_TIMEOUT.as_secs() / 60),
                    LogStream::Err,
                );
                let _ = tokio::task::spawn_blocking(move || kill_pty_blocking(pid, &mut killer)).await;
                break 130;
            },
            _ = tokio::time::sleep_until(deadline), if exit_code.is_none() => {
                slog(format!("Command timed out after {} minutes", (timeout.as_secs_f64() / 60.0).round()), LogStream::Err);
                let _ = tokio::task::spawn_blocking(move || kill_pty_blocking(pid, &mut killer)).await;
                break 124;
            },
            _ = tokio::time::sleep_until(drain_until.unwrap_or_else(far_future)), if drain_until.is_some() && data_open => {
                data_open = false;
            },
        }
        if let Some(code) = exit_code {
            if !data_open {
                let rest = decoder.finish();
                let mut tail_lines = lines.push(&rest);
                tail_lines.extend(lines.take_rest());
                for raw in tail_lines {
                    handle_pty_line(&raw);
                }
                break if cancelled() { 130 } else { code };
            }
        }
    };

    {
        let mut g = state().pty.lock();
        if g.as_ref().is_some_and(|p| p.token == token) {
            *g = None;
        }
    }
    close_master(master.take());
    Ok(code)
}

/// `detectPackageManagerVersion(pm)` — `<pm> --version` (10 s); the first
/// whitespace-separated token of the output when it exits 0.
pub async fn detect_package_manager_version(executable: &str) -> Option<String> {
    let mut c = proc::shell_command(&format!("{executable} --version"));
    c.env_clear().envs(scaffold_env());
    let out = proc::output(c, Duration::from_secs(10)).await;
    if !out.ok() {
        return None;
    }
    first_token(&format!("{}{}", out.stdout, out.stderr))
}

/// `output.trim().split(/\s+/)[0] || null`.
pub fn first_token(output: &str) -> Option<String> {
    js_trim(output).split(|c: char| c.is_whitespace()).next().filter(|s| !s.is_empty()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_regex() {
        let re = interactive_prompt_re();
        assert!(re.is_match("? Select a framework: › - Use arrow-keys. Return to submit."));
        assert!(re.is_match("?  project name: my-app"));
        assert!(re.is_match("◆  Which package manager?"));
        assert!(re.is_match("Return to submit"));
        assert!(!re.is_match("Creating a new Next.js app in D:\\x"));
        assert!(!re.is_match("  ◆ not at start"));
        assert!(!re.is_match("? Selected")); // \b after the keyword
    }

    #[test]
    fn pty_line_assembly() {
        let mut l = PtyLines::default();
        assert!(l.push("hel").is_empty());
        assert_eq!(l.push("lo\r\nwor"), vec!["hello"]);
        assert_eq!(l.push("ld\n\n"), vec!["world", ""]);
        assert_eq!(l.take_rest(), None);
        l.push("tail");
        assert_eq!(l.take_rest().as_deref(), Some("tail"));
        assert_eq!(clean_pty_line("\x1b]0;npx\x07\x1b[?25l  \x1b[32mOK\x1b[0m  "), Some("OK".into()));
        assert_eq!(clean_pty_line("\x1b[2K\x1b[1G   "), None);
    }

    #[test]
    fn cursor_query_detection() {
        let mut tail = Vec::new();
        assert!(answers_cursor_query(&mut tail, b"\x1b[?9001h\x1b[6n"));
        assert!(!answers_cursor_query(&mut tail, b"hello"));
        // split across reads
        assert!(!answers_cursor_query(&mut tail, b"abc\x1b["));
        assert!(answers_cursor_query(&mut tail, b"6n"));
        assert!(tail.len() <= 3);
    }

    #[test]
    fn version_token() {
        assert_eq!(first_token("10.9.0\r\n").as_deref(), Some("10.9.0"));
        assert_eq!(first_token("  1.22.22 extra\n").as_deref(), Some("1.22.22"));
        assert_eq!(first_token("   \n"), None);
    }

    #[test]
    fn env_overrides() {
        let env = scaffold_env();
        assert_eq!(env.get("CI").map(String::as_str), Some("true"));
        assert_eq!(env.get("npm_config_yes").map(String::as_str), Some("true"));
        assert_eq!(env.get("FORCE_COLOR").map(String::as_str), Some("0"));
        assert_eq!(env.keys().filter(|k| k.eq_ignore_ascii_case("ci")).count(), 1);
    }

    /// Real processes: serialised (shared scaffold state) and Windows-only.
    #[cfg(windows)]
    mod live {
        use super::super::*;
        use std::sync::{Arc, Mutex as StdMutex};

        static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

        type Captured = Arc<StdMutex<Vec<(String, String)>>>;

        fn capture() -> (Captured, u64) {
            let lines = Arc::new(StdMutex::new(Vec::new()));
            let sink = lines.clone();
            let id = devflow_core::subscribe("scaffold:log", move |args| {
                if let Some(l) = args.first() {
                    let stream = l["stream"].as_str().unwrap_or_default().to_string();
                    let text = l["text"].as_str().unwrap_or_default().to_string();
                    sink.lock().unwrap().push((stream, text));
                }
            });
            (lines, id)
        }

        fn texts(lines: &Captured) -> Vec<String> {
            lines.lock().unwrap().iter().map(|(_, t)| t.clone()).collect()
        }

        #[tokio::test]
        async fn piped_run_streams_and_exits() {
            let _g = SERIAL.lock().await;
            let (lines, sub) = capture();
            let dir = std::env::temp_dir();
            let code = run("echo out-line & echo err-line 1>&2 & exit /b 7", &dir, Duration::from_secs(30)).await.unwrap();
            devflow_core::events::unsubscribe(sub);
            assert_eq!(code, 7);
            let got = lines.lock().unwrap().clone();
            assert!(got.contains(&("sys".into(), "$ echo out-line & echo err-line 1>&2 & exit /b 7".into())), "{got:?}");
            assert!(got.contains(&("out".into(), "out-line".into())), "{got:?}");
            assert!(got.contains(&("err".into(), "err-line".into())), "{got:?}");
        }

        #[tokio::test]
        async fn piped_run_aborts_on_prompt() {
            let _g = SERIAL.lock().await;
            let (lines, sub) = capture();
            let code = run("echo ? Select a framework & ping -n 30 127.0.0.1 >nul", &std::env::temp_dir(), Duration::from_secs(60))
                .await
                .unwrap();
            devflow_core::events::unsubscribe(sub);
            assert_eq!(code, 130);
            assert!(texts(&lines).iter().any(|t| t.starts_with("Interactive CLI prompt detected")));
        }

        #[tokio::test]
        async fn piped_run_times_out() {
            let _g = SERIAL.lock().await;
            let code = run("ping -n 30 127.0.0.1 >nul", &std::env::temp_dir(), Duration::from_millis(1500)).await.unwrap();
            assert_eq!(code, 124);
        }

        #[tokio::test]
        async fn pty_run_keeps_quotes_and_operators_verbatim() {
            let _g = SERIAL.lock().await;
            let (lines, sub) = capture();
            let code = run_pty(r#"echo "a b" & echo 100%% done & exit /b 3"#, &std::env::temp_dir(), Duration::from_secs(60))
                .await
                .unwrap();
            devflow_core::events::unsubscribe(sub);
            let t = texts(&lines);
            assert_eq!(code, 3, "{t:?}");
            assert!(t.iter().any(|l| l == "\"a b\""), "{t:?}");
            assert!(t.iter().any(|l| l == "100%% done"), "{t:?}");
        }

        #[tokio::test]
        async fn pty_run_accepts_typed_answers() {
            let _g = SERIAL.lock().await;
            let (lines, sub) = capture();
            let task = tokio::spawn(async {
                let dir = std::env::temp_dir();
                run_pty("set /p ANSWER=Name: && call echo got-%ANSWER%", &dir, Duration::from_secs(60)).await
            });
            let mut sent = false;
            for _ in 0..100 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if write_input("hello\r") {
                    sent = true;
                    break;
                }
            }
            let code = tokio::time::timeout(Duration::from_secs(30), task).await.expect("pty run hung").unwrap().unwrap();
            devflow_core::events::unsubscribe(sub);
            let t = texts(&lines);
            assert!(sent);
            assert_eq!(code, 0, "{t:?}");
            assert!(t.iter().any(|l| l.contains("got-hello")), "{t:?}");
            assert!(!write_input("late"), "PTY must be released after exit");
        }

        #[tokio::test]
        async fn cancel_kills_the_pty_tree() {
            let _g = SERIAL.lock().await;
            let task = tokio::spawn(async {
                let dir = std::env::temp_dir();
                run_pty("ping -n 60 127.0.0.1", &dir, Duration::from_secs(120)).await
            });
            for _ in 0..100 {
                tokio::time::sleep(Duration::from_millis(100)).await;
                if state().pty.lock().is_some() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel_active().await;
            let code = tokio::time::timeout(Duration::from_secs(20), task).await.expect("cancel hung").unwrap().unwrap();
            reset_cancelled();
            assert_eq!(code, 130);
        }
    }

    #[test]
    fn shell_args_carry_the_line_by_reference() {
        let args = pty_shell_args();
        if cfg!(windows) {
            assert_eq!(args, vec!["/d", "/s", "/c", "%DEVFLOW_SCAFFOLD_CMDLINE%"]);
            // no argument portable-pty would need to quote/escape
            assert!(args.iter().all(|a| !a.contains([' ', '"', '\t'])));
        }
    }
}
