//! The Apps & Tools catalog (port of `src/shared/tools.ts`): the [`TOOLS`]
//! table, install/uninstall command strings and install-option validation.
//!
//! The renderer keeps its own copy of the table (it imports the TS module
//! directly); this one drives detection (`crate::tools`) and the scaffold
//! crate's install/uninstall flow.

use serde::Serialize;
use serde_json::Value;

use crate::types::{InstallScope, ToolInstallOptions};

/// `ToolCategory`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolCategory {
    Runtime,
    Vcs,
    Database,
    Container,
    Editor,
    Terminal,
    Utility,
}

/// `{ dir, prefix }`: `dir` is scanned for an entry whose name starts with
/// `prefix` (case-insensitive), e.g. `C:\Program Files\MySQL` / `MySQL Server`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirPrefix {
    pub dir: &'static str,
    pub prefix: &'static str,
}

/// One Apps & Tools entry (`ToolDef`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDef {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: ToolCategory,
    /// winget package id, used to build the default install command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub winget: Option<&'static str>,
    /// Overrides the winget-based install command (e.g. npm global installs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_cmd: Option<&'static str>,
    pub url: &'static str,
    /// CLI executable checked with `--version` (or `version_args`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_args: Option<&'static [&'static str]>,
    /// Absolute paths (env vars in `%VAR%` form allowed) checked for existence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paths: Option<&'static [&'static str]>,
    /// Directory scanned for entries starting with the given prefix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir_prefix: Option<DirPrefix>,
}

impl ToolDef {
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

    /// `versionArgs ?? ['--version']`.
    pub fn version_args_or_default(&self) -> &'static [&'static str] {
        self.version_args.unwrap_or(&["--version"])
    }
}

/// One entry of [`TOOL_CATEGORIES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCategoryInfo {
    pub key: ToolCategory,
    pub label: &'static str,
    pub blurb: &'static str,
}

/// `TOOL_CATEGORIES` — section headings of the Apps & Tools page, in order.
pub static TOOL_CATEGORIES: &[ToolCategoryInfo] = &[
    ToolCategoryInfo {
        key: ToolCategory::Runtime,
        label: "Runtimes & Package Managers",
        blurb: "The base layer every JavaScript project needs.",
    },
    ToolCategoryInfo { key: ToolCategory::Vcs, label: "Version Control", blurb: "Track changes and collaborate on code." },
    ToolCategoryInfo { key: ToolCategory::Database, label: "Databases", blurb: "Local database servers and GUI clients." },
    ToolCategoryInfo {
        key: ToolCategory::Container,
        label: "Containers",
        blurb: "Run isolated services like MySQL and PostgreSQL.",
    },
    ToolCategoryInfo { key: ToolCategory::Editor, label: "Editors", blurb: "Where the actual work happens." },
    ToolCategoryInfo {
        key: ToolCategory::Terminal,
        label: "Terminals & Shells",
        blurb: "A better command-line experience on Windows.",
    },
    ToolCategoryInfo { key: ToolCategory::Utility, label: "Utilities", blurb: "API testing and other helpers." },
];

/// `TOOLS` — every Apps & Tools entry, in the same order as the TS table.
pub static TOOLS: &[ToolDef] = &[
    // runtimes
    ToolDef {
        id: "node",
        name: "Node.js (LTS)",
        description: "JavaScript runtime — required to run and build every project in this app.",
        category: ToolCategory::Runtime,
        winget: Some("OpenJS.NodeJS.LTS"),
        url: "https://nodejs.org/",
        cmd: Some("node"),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "bun",
        name: "Bun",
        description: "Fast all-in-one JavaScript runtime, bundler and package manager.",
        category: ToolCategory::Runtime,
        winget: Some("Oven-sh.Bun"),
        url: "https://bun.sh/",
        cmd: Some("bun"),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "pnpm",
        name: "pnpm",
        description: "Fast, disk-efficient package manager (drop-in npm replacement).",
        category: ToolCategory::Runtime,
        install_cmd: Some("npm install -g pnpm"),
        url: "https://pnpm.io/",
        cmd: Some("pnpm"),
        paths: Some(&["%APPDATA%\\npm\\pnpm.cmd"]),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "yarn",
        name: "Yarn",
        description: "Alternative package manager used by many existing projects.",
        category: ToolCategory::Runtime,
        install_cmd: Some("npm install -g yarn"),
        url: "https://yarnpkg.com/",
        cmd: Some("yarn"),
        paths: Some(&["%APPDATA%\\npm\\yarn.cmd"]),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "python",
        name: "Python 3",
        description: "Needed by some native npm modules (node-gyp) and general scripting.",
        category: ToolCategory::Runtime,
        winget: Some("Python.Python.3.12"),
        url: "https://www.python.org/downloads/",
        cmd: Some("python"),
        ..ToolDef::EMPTY
    },
    // vcs
    ToolDef {
        id: "git",
        name: "Git",
        description: "Version control — also provides Git Bash as a Unix-style terminal.",
        category: ToolCategory::Vcs,
        winget: Some("Git.Git"),
        url: "https://git-scm.com/download/win",
        cmd: Some("git"),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "gh",
        name: "GitHub CLI",
        description: "Manage pull requests, issues and releases from the terminal.",
        category: ToolCategory::Vcs,
        winget: Some("GitHub.cli"),
        url: "https://cli.github.com/",
        cmd: Some("gh"),
        ..ToolDef::EMPTY
    },
    // databases
    ToolDef {
        id: "mysql-server",
        name: "MySQL Server",
        description: "The MySQL database server installed as a Windows service.",
        category: ToolCategory::Database,
        winget: Some("Oracle.MySQL"),
        url: "https://dev.mysql.com/downloads/mysql/",
        cmd: Some("mysql"),
        dir_prefix: Some(DirPrefix { dir: "C:\\Program Files\\MySQL", prefix: "MySQL Server" }),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "mysql-workbench",
        name: "MySQL Workbench",
        description: "Official GUI for designing, querying and administering MySQL.",
        category: ToolCategory::Database,
        winget: Some("Oracle.MySQLWorkbench"),
        url: "https://dev.mysql.com/downloads/workbench/",
        dir_prefix: Some(DirPrefix { dir: "C:\\Program Files\\MySQL", prefix: "MySQL Workbench" }),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "postgres",
        name: "PostgreSQL",
        description: "Advanced open-source relational database with a Windows installer.",
        category: ToolCategory::Database,
        winget: Some("PostgreSQL.PostgreSQL.17"),
        url: "https://www.postgresql.org/download/windows/",
        cmd: Some("psql"),
        dir_prefix: Some(DirPrefix { dir: "C:\\Program Files\\PostgreSQL", prefix: "" }),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "dbeaver",
        name: "DBeaver Community",
        description: "Free universal database GUI — works with MySQL, PostgreSQL, SQLite and more.",
        category: ToolCategory::Database,
        winget: Some("dbeaver.dbeaver"),
        url: "https://dbeaver.io/download/",
        paths: Some(&["C:\\Program Files\\DBeaver\\dbeaver.exe", "%LOCALAPPDATA%\\DBeaver\\dbeaver.exe"]),
        ..ToolDef::EMPTY
    },
    // containers
    ToolDef {
        id: "docker",
        name: "Docker Desktop",
        description: "Run MySQL, PostgreSQL, Redis and more in containers — used by the Database page.",
        category: ToolCategory::Container,
        winget: Some("Docker.DockerDesktop"),
        url: "https://www.docker.com/products/docker-desktop/",
        cmd: Some("docker"),
        ..ToolDef::EMPTY
    },
    // editors
    ToolDef {
        id: "vscode",
        name: "Visual Studio Code",
        description: "The most popular code editor for web development.",
        category: ToolCategory::Editor,
        winget: Some("Microsoft.VisualStudioCode"),
        url: "https://code.visualstudio.com/",
        cmd: Some("code"),
        paths: Some(&[
            "%LOCALAPPDATA%\\Programs\\Microsoft VS Code\\bin\\code.cmd",
            "%LOCALAPPDATA%\\Programs\\Microsoft VS Code\\bin\\code",
        ]),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "cursor",
        name: "Cursor",
        description: "AI-powered code editor — VS Code fork with built-in AI assistance.",
        category: ToolCategory::Editor,
        winget: Some("Anysphere.Cursor"),
        url: "https://cursor.com/",
        cmd: Some("cursor"),
        paths: Some(&[
            "%LOCALAPPDATA%\\Programs\\cursor\\resources\\app\\bin\\cursor.cmd",
            "%LOCALAPPDATA%\\Programs\\cursor\\resources\\app\\bin\\cursor",
        ]),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "fnm",
        name: "fnm",
        description: "Fast Node version manager — switch Node versions per project.",
        category: ToolCategory::Runtime,
        winget: Some("Schniz.fnm"),
        url: "https://github.com/Schniz/fnm",
        cmd: Some("fnm"),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "mkcert",
        name: "mkcert",
        description: "Create locally-trusted HTTPS certificates for development.",
        category: ToolCategory::Utility,
        winget: Some("FiloSottile.mkcert"),
        url: "https://github.com/FiloSottile/mkcert",
        cmd: Some("mkcert"),
        paths: Some(&["%LOCALAPPDATA%\\Microsoft\\WinGet\\Links\\mkcert.exe", "%ChocolateyInstall%\\bin\\mkcert.exe"]),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "caddy",
        name: "Caddy",
        description: "Reverse proxy for local HTTPS domains (used by DevFlow Local HTTPS).",
        category: ToolCategory::Utility,
        winget: Some("Caddy.Caddy"),
        url: "https://caddyserver.com/",
        cmd: Some("caddy"),
        paths: Some(&["%LOCALAPPDATA%\\Microsoft\\WinGet\\Links\\caddy.exe", "%ChocolateyInstall%\\bin\\caddy.exe"]),
        ..ToolDef::EMPTY
    },
    // terminals
    ToolDef {
        id: "windows-terminal",
        name: "Windows Terminal",
        description: "Modern tabbed terminal for PowerShell, CMD and Git Bash.",
        category: ToolCategory::Terminal,
        winget: Some("Microsoft.WindowsTerminal"),
        url: "https://aka.ms/terminal",
        paths: Some(&["%LOCALAPPDATA%\\Microsoft\\WindowsApps\\wt.exe"]),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "pwsh",
        name: "PowerShell 7",
        description: "Cross-platform PowerShell — faster and more capable than Windows PowerShell 5.1.",
        category: ToolCategory::Terminal,
        winget: Some("Microsoft.PowerShell"),
        url: "https://github.com/PowerShell/PowerShell/releases",
        cmd: Some("pwsh"),
        ..ToolDef::EMPTY
    },
    ToolDef {
        id: "oh-my-posh",
        name: "Oh My Posh",
        description: "Prompt theme engine that makes any shell nicer to work in.",
        category: ToolCategory::Terminal,
        winget: Some("JanDeDobbeleer.OhMyPosh"),
        url: "https://ohmyposh.dev/",
        cmd: Some("oh-my-posh"),
        ..ToolDef::EMPTY
    },
    // utilities
    ToolDef {
        id: "postman",
        name: "Postman",
        description: "Build, test and document HTTP APIs.",
        category: ToolCategory::Utility,
        winget: Some("Postman.Postman"),
        url: "https://www.postman.com/downloads/",
        paths: Some(&["%LOCALAPPDATA%\\Postman\\Postman.exe"]),
        ..ToolDef::EMPTY
    },
];

/// `TOOLS.find(t => t.id === id)`.
pub fn find_tool(id: &str) -> Option<&'static ToolDef> {
    TOOLS.iter().find(|t| t.id == id)
}

/// `installCommandFor` — display/fallback install command: `installCmd`, else
/// `winget install --id <id> -e`, else `None`.
pub fn install_command_for(t: &ToolDef) -> Option<String> {
    if let Some(cmd) = t.install_cmd.filter(|c| !c.is_empty()) {
        return Some(cmd.to_string());
    }
    t.winget.filter(|w| !w.is_empty()).map(|w| format!("winget install --id {w} -e"))
}

/// `uninstallCommandFor` — `npm uninstall -g <pkg>` for npm-global tools, else
/// `winget uninstall --id <id> -e`, else `None`.
pub fn uninstall_command_for(t: &ToolDef) -> Option<String> {
    if let Some(rest) = t.install_cmd.and_then(|c| c.strip_prefix("npm install -g ")) {
        return Some(format!("npm uninstall -g {}", rest.trim()));
    }
    t.winget.filter(|w| !w.is_empty()).map(|w| format!("winget uninstall --id {w} -e"))
}

/// `/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/` — a single version / dist-tag token
/// that is safe to put on a command line (used for tool install versions and
/// scaffold creator versions).
pub fn is_safe_version_token(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_alphanumeric()
        && b[1..].iter().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
}

/// `normalizeToolInstallOptions` — validate renderer-provided install controls
/// before they reach a process command. `null` → `Some(default)`; anything
/// invalid → `None` (the caller then returns the TS error
/// `"Invalid install options. Version may only contain letters, numbers, dots, dashes, and underscores."`).
pub fn normalize_tool_install_options(value: &Value) -> Option<ToolInstallOptions> {
    let input = match value {
        Value::Null => return Some(ToolInstallOptions::default()),
        Value::Object(m) => m,
        _ => return None,
    };
    let mut options = ToolInstallOptions::default();
    match input.get("version") {
        None => {}
        Some(Value::String(s)) if s.is_empty() => {}
        Some(Value::String(s)) => {
            let version = s.trim();
            if !is_safe_version_token(version) {
                return None;
            }
            options.version = Some(version.to_string());
        }
        Some(_) => return None,
    }
    if let Some(scope) = input.get("scope") {
        options.scope = Some(match scope.as_str() {
            Some("auto") => InstallScope::Auto,
            Some("user") => InstallScope::User,
            Some("machine") => InstallScope::Machine,
            _ => return None,
        });
    }
    if let Some(force) = input.get("force") {
        options.force = Some(force.as_bool()?);
    }
    Some(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn table_is_complete_and_unique() {
        assert_eq!(TOOLS.len(), 21);
        let mut ids: Vec<_> = TOOLS.iter().map(|t| t.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), TOOLS.len());
        assert_eq!(TOOL_CATEGORIES.len(), 7);
        assert!(find_tool("vscode").is_some());
        assert!(find_tool("nope").is_none());
    }

    #[test]
    fn install_commands() {
        let node = find_tool("node").unwrap();
        assert_eq!(install_command_for(node).unwrap(), "winget install --id OpenJS.NodeJS.LTS -e");
        assert_eq!(uninstall_command_for(node).unwrap(), "winget uninstall --id OpenJS.NodeJS.LTS -e");
        let pnpm = find_tool("pnpm").unwrap();
        assert_eq!(install_command_for(pnpm).unwrap(), "npm install -g pnpm");
        assert_eq!(uninstall_command_for(pnpm).unwrap(), "npm uninstall -g pnpm");
        let none = ToolDef { id: "x", ..ToolDef::EMPTY };
        assert!(install_command_for(&none).is_none());
        assert!(uninstall_command_for(&none).is_none());
    }

    #[test]
    fn install_options() {
        assert_eq!(normalize_tool_install_options(&Value::Null), Some(ToolInstallOptions::default()));
        assert_eq!(normalize_tool_install_options(&json!([])), None);
        assert_eq!(normalize_tool_install_options(&json!("x")), None);
        let o = normalize_tool_install_options(&json!({ "version": " 20.1.0 ", "scope": "user", "force": true })).unwrap();
        assert_eq!(o.version.as_deref(), Some("20.1.0"));
        assert_eq!(o.scope, Some(InstallScope::User));
        assert_eq!(o.force, Some(true));
        assert_eq!(normalize_tool_install_options(&json!({ "version": "" })), Some(ToolInstallOptions::default()));
        assert_eq!(normalize_tool_install_options(&json!({ "version": "1.0 && calc" })), None);
        assert_eq!(normalize_tool_install_options(&json!({ "version": ".1" })), None);
        assert_eq!(normalize_tool_install_options(&json!({ "version": 1 })), None);
        assert_eq!(normalize_tool_install_options(&json!({ "version": null })), None);
        assert_eq!(normalize_tool_install_options(&json!({ "scope": "global" })), None);
        assert_eq!(normalize_tool_install_options(&json!({ "force": "yes" })), None);
        assert!(is_safe_version_token(&"a".repeat(64)));
        assert!(!is_safe_version_token(&"a".repeat(65)));
    }
}
