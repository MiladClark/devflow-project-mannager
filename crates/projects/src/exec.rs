//! `execFile(tool, args)` equivalent for git/docker: the executable is
//! resolved on the refreshed PATH (so tools installed after launch are found)
//! and run directly (no shell, no console window) via `devflow_core::proc`.

use std::path::Path;
use std::time::Duration;

use devflow_core::proc;

/// Outcome of [`exec_tool`] (TS `{ code: number | string, stdout, stderr }`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExecResult {
    /// 0 = success, the exit code otherwise; 1 when killed by the timeout
    /// (Node's `err.code ?? 1`); -1 when the process could not be spawned.
    pub code: i32,
    /// TS `code === 'ENOENT'`: the executable is not installed.
    pub not_found: bool,
    pub stdout: String,
    pub stderr: String,
}

impl ExecResult {
    pub fn ok(&self) -> bool {
        !self.not_found && self.code == 0
    }
}

/// Resolve `name` on the refreshed PATH and return it with that PATH value.
/// Runs on the blocking pool (the first PATH refresh spawns PowerShell).
pub async fn resolve(name: &str) -> (Option<String>, String) {
    let name = name.to_string();
    tokio::task::spawn_blocking(move || (devflow_sys::env::which(&name), devflow_sys::env::detect_path()))
        .await
        .unwrap_or((None, String::new()))
}

/// Run `name args…` with `cwd`, extra env vars and a timeout. The child gets
/// the process environment with PATH replaced by the refreshed PATH.
pub async fn exec_tool(
    name: &str,
    args: &[String],
    timeout: Duration,
    cwd: Option<&Path>,
    extra_env: &[(&str, &str)],
) -> ExecResult {
    let (exe, path) = resolve(name).await;
    let Some(exe) = exe else {
        return ExecResult { code: -1, not_found: true, stdout: String::new(), stderr: format!("spawn {name} ENOENT") };
    };
    let mut c = proc::command(&exe);
    c.args(args);
    if !path.is_empty() {
        c.env("PATH", path);
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    let out = proc::output(c, timeout).await;
    let code = match out.code {
        Some(c) => c,
        None if out.timed_out => 1,
        None => -1,
    };
    ExecResult { code, not_found: false, stdout: out.stdout, stderr: out.stderr }
}
