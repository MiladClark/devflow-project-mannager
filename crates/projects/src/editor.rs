//! Port of electron/lib/editor.ts — detect VS Code / Cursor and open a project
//! folder in the preferred (or a custom) editor.

use std::collections::HashMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use devflow_core::{proc, store};
use devflow_sys::env::expand_env;
use devflow_sys::tools::detect_env_async;
use serde::{Deserialize, Serialize};

const RUN_TIMEOUT: Duration = Duration::from_millis(8000);

/// `EditorStatus`
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorStatus {
    pub vscode: bool,
    pub cursor: bool,
}

/// `{ ok, error? }`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpenResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OpenResult {
    fn ok() -> Self {
        Self { ok: true, error: None }
    }
    fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Editor {
    VsCode,
    Cursor,
}

struct EditorDef {
    cmd: &'static str,
    label: &'static str,
    /// Windows install locations (the macOS entries of the TS table are not
    /// needed — Windows is the only target).
    paths: &'static [&'static str],
}

impl Editor {
    fn def(self) -> EditorDef {
        match self {
            Editor::VsCode => EditorDef {
                cmd: "code",
                label: "VS Code",
                paths: &[
                    r"%LOCALAPPDATA%\Programs\Microsoft VS Code\bin\code.cmd",
                    r"%LOCALAPPDATA%\Programs\Microsoft VS Code\bin\code",
                ],
            },
            Editor::Cursor => EditorDef {
                cmd: "cursor",
                label: "Cursor",
                paths: &[
                    r"%LOCALAPPDATA%\Programs\cursor\resources\app\bin\cursor.cmd",
                    r"%LOCALAPPDATA%\Programs\cursor\resources\app\bin\cursor",
                ],
            },
        }
    }
}

fn home() -> std::path::PathBuf {
    dirs::home_dir().unwrap_or_else(std::env::temp_dir)
}

/// `execFile(line, { shell: true, timeout: 8000, env, cwd: homedir })` → success.
/// `line` is a raw cmd.exe command line (already quoted where needed).
async fn run_line(line: &str, env: &HashMap<String, String>) -> bool {
    let mut c = proc::shell_command(line);
    c.env_clear().envs(env.iter()).current_dir(home());
    proc::output(c, RUN_TIMEOUT).await.ok()
}

/// A resolved executable path as a cmd.exe token (TS `quoteForShell`).
fn shell_token(p: &str) -> String {
    proc::quote_cmd_arg(p)
}

/// `where <cmd>` on the detect env → first line matching `pred`.
async fn find_on_path(cmd: &str, env: &HashMap<String, String>, pred: impl Fn(&str) -> bool) -> Option<String> {
    let mut c = proc::command("where.exe");
    c.arg(cmd).env_clear().envs(env.iter()).current_dir(home());
    let out = proc::output(c, RUN_TIMEOUT).await;
    if !out.ok() || out.stdout.is_empty() {
        return None;
    }
    out.stdout.lines().map(str::trim).filter(|s| !s.is_empty()).find(|s| pred(s)).map(str::to_string)
}

fn looks_like_vscode(p: &str) -> bool {
    // /microsoft vs ?code/i
    let l = p.to_lowercase();
    l.contains("microsoft vs code") || l.contains("microsoft vscode")
}

/// `resolveExecutable(editor)` — a cmd.exe-ready token (quoted when needed).
async fn resolve_executable(editor: Editor, env: &HashMap<String, String>) -> Option<String> {
    let def = editor.def();

    // Prefer explicit install paths — Cursor registers its own `code` shim ahead of VS Code on PATH.
    for p in def.paths {
        let expanded = expand_env(p, env);
        if !Path::new(&expanded).exists() {
            continue;
        }
        let token = shell_token(&expanded);
        if run_line(&format!("{token} --version"), env).await {
            return Some(token);
        }
    }

    if editor == Editor::VsCode && cfg!(windows) {
        // Default install dir is "Microsoft VS Code" (with spaces).
        if let Some(hit) = find_on_path("code", env, looks_like_vscode).await {
            let token = shell_token(&hit);
            if run_line(&format!("{token} --version"), env).await {
                return Some(token);
            }
        }
        return None;
    }

    if run_line(&format!("{} --version", def.cmd), env).await {
        return Some(def.cmd.to_string());
    }
    None
}

/// `detectEditors()`
pub async fn detect_editors() -> EditorStatus {
    let env = detect_env_async().await;
    let (vscode, cursor) =
        tokio::join!(resolve_executable(Editor::VsCode, &env), resolve_executable(Editor::Cursor, &env));
    EditorStatus { vscode: vscode.is_some(), cursor: cursor.is_some() }
}

/// Spawn `line` through cmd.exe in `cwd`, detached from us and without a
/// console window. Node used `shell: true` + `windowsHide` + `unref()`.
fn spawn_detached(line: &str, cwd: &Path, env: &HashMap<String, String>) -> std::io::Result<()> {
    let mut c = proc::std_shell_command(line);
    c.current_dir(cwd).env_clear().envs(env.iter()).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // hidden console for cmd.exe; own process group so it never sees our console events
        c.creation_flags(proc::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    // dropping the Child neither waits for nor kills it — the editor outlives us
    c.spawn().map(drop)
}

/// `openInEditor(projectPath, override?)`. `Err` for an unknown editor id
/// (the TS version threw on `EDITOR_BINARIES[choice].label`).
pub async fn open_in_editor(project_path: &str, override_editor: Option<&str>) -> Result<OpenResult, String> {
    let settings = store::settings();
    let choice = override_editor.map(str::to_string).unwrap_or_else(|| settings.preferred_editor.clone());
    let env = detect_env_async().await;

    let executable = match choice.as_str() {
        "custom" => {
            let cmd = settings.custom_editor_cmd.as_deref().map(crate::jsutil::js_trim).unwrap_or("").to_string();
            if cmd.is_empty() {
                return Ok(OpenResult::fail("Set a custom editor command in Settings."));
            }
            if !run_line(&format!("{cmd} --version"), &env).await {
                return Ok(OpenResult::fail(format!("{cmd} is not installed or not on PATH.")));
            }
            cmd
        }
        "vscode" | "cursor" => {
            let editor = if choice == "vscode" { Editor::VsCode } else { Editor::Cursor };
            match resolve_executable(editor, &env).await {
                Some(e) => e,
                None => return Ok(OpenResult::fail(format!("{} is not installed or not on PATH.", editor.def().label))),
            }
        }
        other => return Err(format!("Unknown editor: {other}")),
    };

    let line = format!("{executable} .");
    let cwd = Path::new(project_path).to_path_buf();
    let res = tokio::task::spawn_blocking(move || spawn_detached(&line, &cwd, &env))
        .await
        .map_err(|e| e.to_string())?;
    Ok(match res {
        Ok(()) => OpenResult::ok(),
        Err(e) => OpenResult::fail(e.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vscode_path_matcher() {
        assert!(looks_like_vscode(r"C:\Users\me\AppData\Local\Programs\Microsoft VS Code\bin\code.cmd"));
        assert!(looks_like_vscode(r"C:\tools\microsoft vscode\bin\code"));
        assert!(!looks_like_vscode(r"C:\Users\me\AppData\Local\Programs\cursor\resources\app\bin\code.cmd"));
    }

    #[test]
    fn executable_tokens_are_quoted_for_cmd() {
        assert_eq!(shell_token(r"C:\Program Files\Code\code.cmd"), r#""C:\Program Files\Code\code.cmd""#);
        assert_eq!(shell_token("code"), "code");
    }
}
