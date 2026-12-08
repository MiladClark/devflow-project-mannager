//! Wire types shared with the renderer — Rust mirrors of the interfaces in
//! `src/shared/types.ts`. JSON field names are camelCase and optional TS
//! fields are skipped when `None`, so the serialized shape is exactly what the
//! React code expects.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- enums

/// `PackageManager = 'npm' | 'pnpm' | 'yarn' | 'bun'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PackageManager {
    #[default]
    Npm,
    Pnpm,
    Yarn,
    Bun,
}

impl PackageManager {
    /// All managers in UI order (npm, pnpm, yarn, bun).
    pub const ALL: [PackageManager; 4] = [Self::Npm, Self::Pnpm, Self::Yarn, Self::Bun];

    /// `"npm"`, `"pnpm"`, `"yarn"` or `"bun"` (also the executable name).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Pnpm => "pnpm",
            Self::Yarn => "yarn",
            Self::Bun => "bun",
        }
    }

    /// Exact (case-sensitive) parse, like the TS `isPackageManager` guard.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "npm" => Some(Self::Npm),
            "pnpm" => Some(Self::Pnpm),
            "yarn" => Some(Self::Yarn),
            "bun" => Some(Self::Bun),
            _ => None,
        }
    }
}

impl fmt::Display for PackageManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PackageManager {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| format!("unknown package manager '{s}'"))
    }
}

/// `Framework = 'next' | 'vite' | 'react' | 'vue' | 'tailwind' | 'node' | 'electron' | 'unknown'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Framework {
    Next,
    Vite,
    React,
    Vue,
    Tailwind,
    Node,
    Electron,
    #[default]
    Unknown,
}

impl Framework {
    /// Wire string (`"next"`, `"vite"`, …) — what `Project.framework` stores.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Next => "next",
            Self::Vite => "vite",
            Self::React => "react",
            Self::Vue => "vue",
            Self::Tailwind => "tailwind",
            Self::Node => "node",
            Self::Electron => "electron",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "next" => Self::Next,
            "vite" => Self::Vite,
            "react" => Self::React,
            "vue" => Self::Vue,
            "tailwind" => Self::Tailwind,
            "node" => Self::Node,
            "electron" => Self::Electron,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

impl fmt::Display for Framework {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `NodeManager = 'system' | 'fnm' | 'nvm' | 'volta'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeManager {
    #[default]
    System,
    Fnm,
    Nvm,
    Volta,
}

impl NodeManager {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Fnm => "fnm",
            Self::Nvm => "nvm",
            Self::Volta => "volta",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "system" => Self::System,
            "fnm" => Self::Fnm,
            "nvm" => Self::Nvm,
            "volta" => Self::Volta,
            _ => return None,
        })
    }
}

impl fmt::Display for NodeManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

// ---------------------------------------------------------------- generic results

/// `{ ok: boolean; error?: string }` — the most common handler result shape.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OkResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OkResult {
    /// `{ ok: true }`
    pub fn success() -> Self {
        Self { ok: true, error: None }
    }
    /// `{ ok: false, error }`
    pub fn fail(error: impl Into<String>) -> Self {
        Self { ok: false, error: Some(error.into()) }
    }
}

// ---------------------------------------------------------------- tools

/// `ToolStatus` — result of detecting one Apps & Tools entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub id: String,
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// `ToolInstallOptions.scope = 'auto' | 'user' | 'machine'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallScope {
    Auto,
    User,
    Machine,
}

impl InstallScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::User => "user",
            Self::Machine => "machine",
        }
    }
}

/// `ToolInstallOptions` — validated with
/// [`crate::tooldefs::normalize_tool_install_options`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInstallOptions {
    /// Exact version or provider release tag. Empty/None means provider default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Supported by winget-backed tools; `auto` leaves the provider default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<InstallScope>,
    /// Re-run the installer even when the tool is already detected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
}

/// `LogLine.stream = 'out' | 'err' | 'sys'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogStream {
    Out,
    Err,
    Sys,
}

/// `LogLine { ts, stream, text }` (runner logs, install logs, build logs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub ts: u64,
    pub stream: LogStream,
    pub text: String,
}

impl LogLine {
    /// A line stamped with the current time (`Date.now()`).
    pub fn now(stream: LogStream, text: impl Into<String>) -> Self {
        Self { ts: devflow_core::now_ms(), stream, text: text.into() }
    }
}

/// `InstallPhase = 'installing' | 'done' | 'error'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallPhase {
    Installing,
    Done,
    Error,
}

/// `InstallState.mode = 'install' | 'uninstall'`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallMode {
    Install,
    Uninstall,
}

/// `InstallState` — per-tool install/uninstall progress (owned by the
/// scaffold crate's install code; defined here so the shape lives next to
/// [`ToolStatus`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallState {
    pub tool_id: String,
    pub phase: InstallPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<InstallMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<ToolInstallOptions>,
    pub lines: Vec<LogLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<u64>,
    /// Re-detected status after a successful install/uninstall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<ToolStatus>,
}

// ---------------------------------------------------------------- build / run preflight

/// `BuildIssue.kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildIssueKind {
    NoBuildScript,
    DepsMissing,
    PmMissing,
    NodeMissing,
    PathMissing,
}

/// `BuildIssue` — a blocker found before running a build/dev command, with a
/// suggested fix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildIssue {
    pub kind: BuildIssueKind,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<PackageManager>,
    /// The deps can be installed in-app by running `<pm> install`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub can_install_deps: Option<bool>,
    /// Apps & Tools id the user should install (e.g. `node`, `pnpm`, `bun`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_id: Option<String>,
}

// ---------------------------------------------------------------- stats

/// `SystemStats` — whole-machine numbers for the status bar.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStats {
    /// CPU usage 0–100 since the previous call.
    pub cpu: f64,
    /// Physical memory in use, bytes.
    pub mem_used: u64,
    /// Total physical memory, bytes.
    pub mem_total: u64,
    /// Seconds since boot (whole seconds, like Node's `os.uptime()` on Windows).
    pub uptime: u64,
}

/// `ProjectStats` — CPU % (of all cores) and memory bytes of a process tree.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStats {
    pub cpu: f64,
    pub mem: u64,
}

// ---------------------------------------------------------------- ports

/// `PortCheck` — result of `ports:check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortCheck {
    pub port: u16,
    pub free: bool,
    pub reserved: bool,
    /// Name of another project configured for this port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used_by_project: Option<String>,
}

/// `OccupiedPortInfo` — one LISTENING TCP port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OccupiedPortInfo {
    pub port: u16,
    pub pid: u32,
    pub process_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_project_name: Option<String>,
}

/// `PortStatusOverview` — result of `ports:status`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortStatusOverview {
    /// Reserved ports from settings, ascending.
    pub reserved: Vec<u16>,
    /// LISTENING ports, ascending by port.
    pub occupied: Vec<OccupiedPortInfo>,
}

/// `PortOwner` — who is listening on a port and whether DevFlow may kill it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortOwner {
    pub port: u16,
    pub pid: u32,
    pub process_name: String,
    /// Set when the listener belongs to a DevFlow-managed project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_project_name: Option<String>,
    pub killable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------- scripts

/// `ProjectScript` — a package.json script with the command that runs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectScript {
    pub name: String,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enums_serialize_like_ts() {
        assert_eq!(serde_json::to_value(PackageManager::Pnpm).unwrap(), json!("pnpm"));
        assert_eq!(serde_json::to_value(Framework::Electron).unwrap(), json!("electron"));
        assert_eq!(serde_json::to_value(BuildIssueKind::NoBuildScript).unwrap(), json!("no-build-script"));
        assert_eq!(serde_json::to_value(InstallScope::Machine).unwrap(), json!("machine"));
        assert_eq!("yarn".parse::<PackageManager>().unwrap(), PackageManager::Yarn);
        assert!(PackageManager::parse("Yarn").is_none());
    }

    #[test]
    fn optional_fields_are_skipped() {
        let s = ToolStatus { id: "git".into(), installed: true, version: None };
        assert_eq!(serde_json::to_value(&s).unwrap(), json!({ "id": "git", "installed": true }));
        let issue = BuildIssue {
            kind: BuildIssueKind::DepsMissing,
            message: "m".into(),
            package_manager: Some(PackageManager::Pnpm),
            can_install_deps: Some(true),
            tool_id: None,
        };
        assert_eq!(
            serde_json::to_value(&issue).unwrap(),
            json!({ "kind": "deps-missing", "message": "m", "packageManager": "pnpm", "canInstallDeps": true })
        );
        let owner = PortOwner {
            port: 3000,
            pid: 42,
            process_name: "node.exe".into(),
            managed_project_id: None,
            managed_project_name: None,
            killable: true,
            reason: None,
        };
        assert_eq!(
            serde_json::to_value(&owner).unwrap(),
            json!({ "port": 3000, "pid": 42, "processName": "node.exe", "killable": true })
        );
        assert_eq!(serde_json::to_value(OkResult::success()).unwrap(), json!({ "ok": true }));
    }
}
