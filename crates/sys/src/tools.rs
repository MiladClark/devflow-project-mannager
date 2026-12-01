//! Tool detection (the detection half of `electron/lib/tools.ts`): the
//! `run` helper used to probe CLIs, [`path_exists`], [`VERSION_PATTERN`],
//! [`detect_tool`] and [`detect_tools`], plus the `tools:detect` IPC handler.
//!
//! Install/uninstall/cancel live in the scaffold crate and build on the public
//! helpers here ([`run`], [`run_with`], [`detect_tool`]) and in
//! [`crate::env`] (`install_env`, `detect_env`, `invalidate_path`).

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::{handle, proc, Args};
use futures::StreamExt;
use regex::Regex;
use serde::Serialize;

use crate::env::{detect_env, expand_env, invalidate_path};
use crate::tooldefs::{ToolDef, TOOLS};
use crate::types::ToolStatus;

/// Default timeout of [`run`] (8 s, as in the TS `run`).
pub const DEFAULT_RUN_TIMEOUT: Duration = Duration::from_millis(8000);

/// `ExecResult` — outcome of [`run`] / [`run_with`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecResult {
    /// Exit code. `0` = success. Like Node's `err.code ?? 1`, a process killed
    /// by the timeout reports `1`; a process that could not be spawned at all
    /// reports `-1`.
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
    /// True when the timeout elapsed and the process tree was killed.
    pub timed_out: bool,
}

impl ExecResult {
    /// `code === 0`.
    pub fn ok(&self) -> bool {
        self.code == 0
    }

    /// `res.stdout || res.stderr` (stdout unless it is empty).
    pub fn output(&self) -> &str {
        if self.stdout.is_empty() {
            &self.stderr
        } else {
            &self.stdout
        }
    }
}

/// Build the `cmd.exe` command line for `cmd args…`. Node's `shell: true`
/// joined the pieces with spaces unquoted; here each piece is passed through
/// [`proc::quote_cmd_arg`] so programs/paths containing spaces work (plain
/// tokens are left untouched, so ordinary commands produce identical lines).
pub fn shell_line(cmd: &str, args: &[&str]) -> String {
    std::iter::once(cmd).chain(args.iter().copied()).map(proc::quote_cmd_arg).collect::<Vec<_>>().join(" ")
}

/// [`detect_env`] computed on the blocking pool (the first call after
/// [`invalidate_path`] spawns PowerShell to re-read PATH from the registry).
pub async fn detect_env_async() -> HashMap<String, String> {
    tokio::task::spawn_blocking(detect_env).await.unwrap_or_else(|_| std::env::vars().collect())
}

/// `run(cmd, args)` — run a CLI through `cmd.exe` (so `.cmd`/`.bat` shims such
/// as `npm`, `pnpm`, `code` resolve) with the detect environment
/// ([`detect_env`]), the user's home folder as cwd and an 8 s timeout. Never
/// fails: errors are reported through [`ExecResult::code`].
pub async fn run(cmd: &str, args: &[&str]) -> ExecResult {
    run_with(cmd, args, DEFAULT_RUN_TIMEOUT, None, None).await
}

/// [`run`] with explicit options. `env: None` → [`detect_env`];
/// `cwd: None` → the user's home folder (TS default `os.homedir()`).
pub async fn run_with(
    cmd: &str,
    args: &[&str],
    timeout: Duration,
    env: Option<&HashMap<String, String>>,
    cwd: Option<&Path>,
) -> ExecResult {
    let env: Cow<'_, HashMap<String, String>> = match env {
        Some(e) => Cow::Borrowed(e),
        None => Cow::Owned(detect_env_async().await),
    };
    let cwd: PathBuf = match cwd {
        Some(c) => c.to_path_buf(),
        None => dirs::home_dir().unwrap_or_else(std::env::temp_dir),
    };
    let mut c = proc::shell_command(&shell_line(cmd, args));
    c.env_clear().envs(env.iter()).current_dir(&cwd);
    let out = proc::output(c, timeout).await;
    let code = match out.code {
        Some(c) => c,
        None if out.timed_out => 1,
        None => -1,
    };
    ExecResult { code, stdout: out.stdout, stderr: out.stderr, timed_out: out.timed_out }
}

/// `pathExists` — like Node's `accessSync(p)`: true when the path has file
/// attributes. Unlike `Path::exists` (which follows reparse points) this is
/// true for Windows app-execution aliases such as `WindowsApps\wt.exe`.
pub fn path_exists(p: impl AsRef<Path>) -> bool {
    let p = p.as_ref();
    if p.as_os_str().is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::core::PCWSTR;
        use windows::Win32::Storage::FileSystem::{GetFileAttributesW, INVALID_FILE_ATTRIBUTES};
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call.
        unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) != INVALID_FILE_ATTRIBUTES }
    }
    #[cfg(not(windows))]
    {
        std::fs::symlink_metadata(p).is_ok()
    }
}

/// `VERSION_RE` (`/\d+\.\d+(?:\.\d+)?/`). Written with `[0-9]` because JS
/// `\d` is ASCII-only while Rust's is Unicode.
pub const VERSION_PATTERN: &str = r"[0-9]+\.[0-9]+(?:\.[0-9]+)?";

/// Compiled [`VERSION_PATTERN`].
pub fn version_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(VERSION_PATTERN).expect("static regex"))
}

/// First [`VERSION_PATTERN`] match in `text` (`text.match(VERSION_RE)?.[0]`).
pub fn extract_version(text: &str) -> Option<String> {
    version_re().find(text).map(|m| m.as_str().to_string())
}

/// `detectTool` — is this tool installed, and which version? Checks, in order:
/// `cmd --version` (exit 0), each existing `paths` entry (running it with
/// `--version` when the tool has a `cmd`), then the `dirPrefix` folder.
pub async fn detect_tool(t: &ToolDef) -> ToolStatus {
    let env = detect_env_async().await;
    detect_tool_with_env(t, &env).await
}

/// [`detect_tool`] with a precomputed detect environment (see [`detect_env`]).
pub async fn detect_tool_with_env(t: &ToolDef, env: &HashMap<String, String>) -> ToolStatus {
    let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    let installed = |version: Option<String>| ToolStatus { id: t.id.to_string(), installed: true, version };

    if let Some(cmd) = t.cmd {
        let res = run_with(cmd, t.version_args_or_default(), DEFAULT_RUN_TIMEOUT, Some(env), Some(&home)).await;
        if res.ok() {
            return installed(extract_version(res.output()));
        }
    }
    if let Some(paths) = t.paths {
        for p in paths {
            let expanded = expand_env(p, env);
            if !path_exists(&expanded) {
                continue;
            }
            if t.cmd.is_some() {
                let res =
                    run_with(&expanded, t.version_args_or_default(), DEFAULT_RUN_TIMEOUT, Some(env), Some(&home)).await;
                if res.ok() {
                    return installed(extract_version(res.output()));
                }
            }
            return installed(None);
        }
    }
    if let Some(dp) = t.dir_prefix {
        if let Ok(entries) = std::fs::read_dir(dp.dir) {
            let prefix = dp.prefix.to_lowercase();
            let hit = entries
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .find(|name| name.to_lowercase().starts_with(&prefix));
            if let Some(hit) = hit {
                return installed(extract_version(&hit));
            }
        }
    }
    ToolStatus { id: t.id.to_string(), installed: false, version: None }
}

/// `detectTools` — detect every entry of [`TOOLS`]. Invalidates the cached
/// PATH first (a re-scan must see tools installed since launch) and probes at
/// most 5 tools at a time. Results are in `TOOLS` order (the TS version
/// returned them in completion order; the renderer matches by `id`).
pub async fn detect_tools() -> Vec<ToolStatus> {
    invalidate_path();
    let env = detect_env_async().await;
    // futures are built up front (not in a stream closure) to keep the
    // handler future `Send` for the IPC registry
    let probes: Vec<_> = TOOLS.iter().map(|t| detect_tool_with_env(t, &env)).collect();
    futures::stream::iter(probes).buffered(5).collect().await
}

pub(crate) fn register() {
    handle("tools:detect", |_a: Args| async move { Ok(detect_tools().await) });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_extraction() {
        assert_eq!(extract_version("v20.11.1\r\n").as_deref(), Some("20.11.1"));
        assert_eq!(extract_version("git version 2.45.1.windows.1").as_deref(), Some("2.45.1"));
        assert_eq!(extract_version("Python 3.12").as_deref(), Some("3.12"));
        assert_eq!(extract_version("MySQL Server 8.0").as_deref(), Some("8.0"));
        assert_eq!(extract_version("17"), None);
    }

    #[test]
    fn exec_result_output() {
        let r = ExecResult { code: 0, stdout: String::new(), stderr: "e 1.2".into(), timed_out: false };
        assert_eq!(r.output(), "e 1.2");
        assert!(r.ok());
        let r = ExecResult { code: 0, stdout: "o".into(), stderr: "e".into(), timed_out: false };
        assert_eq!(r.output(), "o");
    }

    #[test]
    fn shell_lines() {
        assert_eq!(shell_line("node", &["--version"]), "node --version");
        assert_eq!(
            shell_line(r"C:\Program Files\x\code.cmd", &["--version"]),
            r#""C:\Program Files\x\code.cmd" --version"#
        );
    }

    #[test]
    fn path_exists_basic() {
        assert!(path_exists(std::env::temp_dir()));
        assert!(!path_exists(""));
        assert!(!path_exists(std::env::temp_dir().join("devflow-definitely-missing-xyz")));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn run_reports_exit_codes() {
        let env: HashMap<String, String> = std::env::vars().collect();
        let ok = run_with("echo", &["1.2.3"], DEFAULT_RUN_TIMEOUT, Some(&env), None).await;
        assert!(ok.ok());
        assert_eq!(extract_version(ok.output()).as_deref(), Some("1.2.3"));
        let bad = run_with("devflow-no-such-cmd-xyz", &[], DEFAULT_RUN_TIMEOUT, Some(&env), None).await;
        assert!(!bad.ok());
    }
}
