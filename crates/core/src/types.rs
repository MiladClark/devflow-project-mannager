//! Persisted types shared by several crates. Field names are camelCase on the
//! wire to match `src/shared/types.ts`. Unknown fields are preserved through
//! `extra` so a newer/older store file round-trips without data loss.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    /// 'next' | 'vite' | 'react' | 'vue' | 'tailwind' | 'node' | 'electron' | 'unknown'
    pub framework: String,
    #[serde(default)]
    pub frameworks: Vec<String>,
    #[serde(default)]
    pub run_command: String,
    #[serde(default)]
    pub build_command: String,
    #[serde(default)]
    pub output_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_port: Option<u16>,
    #[serde(default)]
    pub default_port: u16,
    #[serde(default)]
    pub env: Map<String, Value>,
    #[serde(default)]
    pub created_at: u64,
    /// 'npm' | 'pnpm' | 'yarn' | 'bun'
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_manager: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_scripts: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_version: Option<String>,
    /// 'system' | 'fnm' | 'nvm' | 'volta'
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_manager: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose_file: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compose_auto_start: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_slug: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Project {
    /// Port the dev server should use: preferred override, else detected default.
    pub fn port(&self) -> u16 {
        self.preferred_port.unwrap_or(self.default_port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    pub reserved_ports: Vec<u16>,
    pub default_projects_dir: String,
    pub preferred_package_manager: String,
    pub close_to_tray: bool,
    pub notify_crash: bool,
    pub notify_build: bool,
    pub notify_updates: bool,
    pub launch_at_login: bool,
    pub start_minimized: bool,
    pub tray_project_count: u32,
    pub open_output_after_build: bool,
    pub preferred_editor: String,
    #[serde(default)]
    pub custom_editor_cmd: Option<String>,
    pub preferred_node_manager: String,
    pub local_domains_enabled: bool,
    pub local_domain_suffix: String,
    pub proxy_auto_start: bool,
    pub onboarding_complete: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        Self {
            reserved_ports: vec![3000, 3001],
            default_projects_dir: home.join("dev").to_string_lossy().into_owned(),
            preferred_package_manager: "npm".into(),
            close_to_tray: false,
            notify_crash: true,
            notify_build: true,
            notify_updates: true,
            launch_at_login: false,
            start_minimized: false,
            tray_project_count: 5,
            open_output_after_build: false,
            preferred_editor: "vscode".into(),
            custom_editor_cmd: Some(String::new()),
            preferred_node_manager: "auto".into(),
            local_domains_enabled: false,
            local_domain_suffix: "test".into(),
            proxy_auto_start: true,
            onboarding_complete: false,
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ActivityLevel {
    Ok,
    Info,
    Warn,
    Err,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    pub id: String,
    pub ts: u64,
    pub level: ActivityLevel,
    pub title: String,
    pub message: String,
}

/// Mirror of `EnforcedEntitlements` (src/shared/entitlements-map.ts).
/// "Unlimited" counts are represented by [`UNLIMITED`] (JSON has no Infinity).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entitlements {
    pub plan: String,
    pub max_projects: u32,
    pub max_devices: u32,
    pub unlimited_devices: bool,
    pub premium_templates: bool,
    pub custom_themes: bool,
    pub health_audit: bool,
    pub max_terminal_sessions: u32,
    pub unlimited_terminals: bool,
    pub auto_start_projects: bool,
    pub cloud_backup: bool,
    pub export_import: bool,
    pub analytics: bool,
    pub team_mode: bool,
    pub shared_templates: bool,
    pub api_access: bool,
    pub webhooks: bool,
    pub beta_channel: bool,
    pub build_and_setup: bool,
    /// Data Explorer (database browser), DevFlow 0.3.
    #[serde(default)]
    pub data_explorer: bool,
    /// Containers page (Docker) and project compose stacks, DevFlow 0.3.
    #[serde(default)]
    pub containers: bool,
    /// Servers page (SSH hosts, tunnels, remote Docker), DevFlow 0.3.
    #[serde(default)]
    pub remote_servers: bool,
    /// Network page (per-app traffic control), DevFlow 0.2.
    #[serde(default)]
    pub network_control: bool,
}

/// Stand-in for `Number.POSITIVE_INFINITY` in counts.
pub const UNLIMITED: u32 = 1_000_000;

impl Entitlements {
    pub fn free() -> Self {
        Self {
            plan: "free".into(),
            max_projects: 3,
            max_devices: 1,
            unlimited_devices: false,
            premium_templates: false,
            custom_themes: false,
            health_audit: false,
            max_terminal_sessions: 1,
            unlimited_terminals: false,
            auto_start_projects: false,
            cloud_backup: false,
            export_import: false,
            analytics: false,
            team_mode: false,
            shared_templates: false,
            api_access: false,
            webhooks: false,
            beta_channel: false,
            build_and_setup: false,
            data_explorer: false,
            containers: false,
            remote_servers: false,
            network_control: false,
        }
    }
    pub fn guest() -> Self {
        Self { plan: "guest".into(), max_projects: 0, max_devices: 0, max_terminal_sessions: 0, ..Self::free() }
    }
    /// Everything on: the 15-day trial.
    pub fn full(plan: &str) -> Self {
        Self {
            plan: plan.into(),
            max_projects: UNLIMITED,
            max_devices: UNLIMITED,
            unlimited_devices: true,
            premium_templates: true,
            custom_themes: true,
            health_audit: true,
            max_terminal_sessions: UNLIMITED,
            unlimited_terminals: true,
            auto_start_projects: true,
            cloud_backup: true,
            export_import: true,
            analytics: false,
            team_mode: false,
            shared_templates: false,
            api_access: false,
            webhooks: false,
            // the trial stays on stable releases
            beta_channel: false,
            build_and_setup: true,
            data_explorer: true,
            containers: true,
            remote_servers: true,
            network_control: true,
        }
    }
    /// Trial over and no license: nothing works until a license arrives.
    pub fn locked() -> Self {
        Self { plan: "locked".into(), ..Self::guest() }
    }
}
