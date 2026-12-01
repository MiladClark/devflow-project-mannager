//! Child-process helpers. Every command built here gets `CREATE_NO_WINDOW` on
//! Windows so console programs (git, npm, taskkill, netsh…) never flash a
//! console window from the GUI app.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `std::process::Command` with no console window.
pub fn std_command(program: impl AsRef<OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// `tokio::process::Command` with no console window.
pub fn command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    #[allow(unused_mut)]
    let mut c = tokio::process::Command::new(program);
    #[cfg(windows)]
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// Run a full command line through `cmd.exe /d /s /c "<line>"`, passed RAW so
/// cmd sees exactly the quoting written in `line` (Rust's normal argument
/// escaping is wrong for cmd.exe). Use this for `npm run dev`-style strings
/// and anything that must resolve `.cmd` shims on PATH.
pub fn shell_command(line: &str) -> tokio::process::Command {
    #[cfg(windows)]
    {
        let mut c = command("cmd.exe");
        c.raw_arg("/d").raw_arg("/s").raw_arg("/c").raw_arg(format!("\"{line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = command("sh");
        c.arg("-c").arg(line);
        c
    }
}

/// Blocking variant of [`shell_command`].
pub fn std_shell_command(line: &str) -> std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = std_command("cmd.exe");
        c.raw_arg("/d").raw_arg("/s").raw_arg("/c").raw_arg(format!("\"{line}\""));
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = std_command("sh");
        c.arg("-c").arg(line);
        c
    }
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    /// Exit code (`None` if killed / timed out).
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
    /// stdout + stderr, trimmed.
    pub fn combined(&self) -> String {
        let mut s = self.stdout.clone();
        if !self.stderr.is_empty() {
            if !s.is_empty() && !s.ends_with('\n') {
                s.push('\n');
            }
            s.push_str(&self.stderr);
        }
        s.trim().to_string()
    }
}

/// Decode console output: UTF-8 when valid, otherwise lossy.
pub fn decode(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Run a prepared command to completion, capturing output, with a timeout.
/// The child is killed when the timeout elapses.
pub async fn output(mut cmd: tokio::process::Command, timeout: Duration) -> Output {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Output { code: None, stdout: String::new(), stderr: e.to_string(), timed_out: false },
    };
    let pid = child.id();
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => Output {
            code: o.status.code(),
            stdout: decode(&o.stdout),
            stderr: decode(&o.stderr),
            timed_out: false,
        },
        Ok(Err(e)) => Output { code: None, stdout: String::new(), stderr: e.to_string(), timed_out: false },
        Err(_) => {
            if let Some(pid) = pid {
                kill_tree(pid);
            }
            Output { code: None, stdout: String::new(), stderr: "timed out".into(), timed_out: true }
        }
    }
}

/// `run("git", &["status"], Some(cwd), 15s)` — direct exec (no shell).
pub async fn run(program: &str, args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Output {
    let mut c = command(program);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    output(c, timeout).await
}

/// Blocking capture with timeout (spawns a watchdog thread).
pub fn run_blocking(program: &str, args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Output {
    let mut c = std_command(program);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    output_blocking(c, timeout)
}

pub fn output_blocking(mut cmd: std::process::Command, timeout: Duration) -> Output {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Output { code: None, stdout: String::new(), stderr: e.to_string(), timed_out: false },
    };
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(timeout) {
        Ok(Ok(o)) => Output {
            code: o.status.code(),
            stdout: decode(&o.stdout),
            stderr: decode(&o.stderr),
            timed_out: false,
        },
        Ok(Err(e)) => Output { code: None, stdout: String::new(), stderr: e.to_string(), timed_out: false },
        Err(_) => {
            kill_tree(pid);
            Output { code: None, stdout: String::new(), stderr: "timed out".into(), timed_out: true }
        }
    }
}

/// Kill a process and all of its descendants (`taskkill /PID n /T /F`).
pub fn kill_tree(pid: u32) -> bool {
    #[cfg(windows)]
    {
        std_command("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std_command("kill").args(["-9", &pid.to_string()]).status().map(|s| s.success()).unwrap_or(false)
    }
}

/// Best-effort liveness check.
pub fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let out = std_command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output();
        match out {
            Ok(o) => decode(&o.stdout).contains(&format!("\"{pid}\"")),
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
}

/// Quote one argument for a cmd.exe command line (wrap in quotes when needed,
/// double any embedded quotes). Use when building strings for [`shell_command`].
pub fn quote_cmd_arg(s: &str) -> String {
    if !s.is_empty() && !s.chars().any(|c| c.is_whitespace() || "\"&|<>^()%!,;=".contains(c)) {
        return s.to_string();
    }
    format!("\"{}\"", s.replace('"', "\"\""))
}
