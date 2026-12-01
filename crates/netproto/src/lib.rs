//! Network-control contract shared by the app (`devflow-net`), the privileged
//! service (`devflow-netd`) and — mirrored by hand — the renderer
//! (`src/shared/network.ts`). Wire format: camelCase JSON.
//!
//! # Service protocol
//! Named pipe [`PIPE_NAME`], one JSON object per line (UTF-8, `\n`-terminated).
//! * client → service: [`Request`] `{"id":1,"method":"getStatus","params":{…}}`
//! * service → client: [`Response`] `{"id":1,"ok":true,"result":…}` or
//!   `{"id":1,"ok":false,"error":"…"}`
//! * service → client (after `subscribe`): [`EventMsg`]
//!   `{"event":"stats","data":ServiceSnapshot}` every `intervalMs`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PIPE_NAME: &str = r"\\.\pipe\devflow-netd";
pub const SERVICE_NAME: &str = "DevFlowNet";
pub const SERVICE_DISPLAY_NAME: &str = "DevFlow Network Control";
pub const PROTOCOL_VERSION: u32 = 1;
/// Prefix of every Windows Firewall rule this app creates.
pub const FIREWALL_RULE_PREFIX: &str = "DevFlow Net Block";

// ------------------------------------------------------------------ adapters

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum AdapterKind {
    Ethernet,
    Wifi,
    Cellular,
    Vpn,
    Virtual,
    Loopback,
    Other,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum AdapterStatus {
    Up,
    Down,
    Disabled,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum InternetState {
    Ok,
    None,
    Unknown,
}

/// One network interface as shown in the Adapters view.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetAdapter {
    /// Interface GUID `{xxxxxxxx-…}` — stable across reboots; used in policies/rules.
    pub id: String,
    /// IPv4 interface index (0 when unknown, e.g. a disabled adapter).
    pub index: u32,
    /// Friendly name ("Wi-Fi", "Ethernet 2").
    pub alias: String,
    /// Hardware/driver description.
    pub description: String,
    pub kind: AdapterKind,
    pub status: AdapterStatus,
    /// Administrative state (false = disabled by the user/admin).
    pub enabled: bool,
    pub mac: Option<String>,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub gateways: Vec<String>,
    pub dns: Vec<String>,
    pub link_speed_bps: Option<u64>,
    pub mtu: Option<u32>,
    /// IPv4 interface metric (lower = preferred by Windows).
    pub metric: Option<u32>,
    /// True when Windows' automatic metric is in effect.
    pub auto_metric: bool,
    /// Currently carries the system's preferred default route.
    pub is_default_route: bool,
    pub has_gateway: bool,
    pub ssid: Option<String>,
    /// Wi-Fi signal quality 0–100.
    pub signal: Option<u32>,
    /// Byte counters since boot.
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    /// Bytes per second, last sample.
    pub rx_rate: f64,
    pub tx_rate: f64,
    pub internet: InternetState,
    pub latency_ms: Option<f64>,
}

/// Lightweight per-adapter traffic sample (pushed every second).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterTraffic {
    pub id: String,
    pub rx_rate: f64,
    pub tx_rate: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub status: AdapterStatus,
}

// ------------------------------------------------------------------ apps

/// What is actually being enforced for an app right now (base policy + rules).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EffectivePolicy {
    pub blocked: bool,
    /// bytes/s; `None` = unlimited
    pub limit_down: Option<u64>,
    pub limit_up: Option<u64>,
    /// Adapter GUID new connections are pinned to; `None` = Windows decides.
    pub adapter_id: Option<String>,
    /// Where each piece came from: `"policy"`, `"rule:<id>"`, `"fallback"`.
    pub source: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetAppUsage {
    /// Normalized executable path (lowercase, backslashes) — or `"system"`.
    pub id: String,
    pub name: String,
    pub path: String,
    pub exe: String,
    pub pids: Vec<u32>,
    pub connections: u32,
    pub remote_hosts: u32,
    /// bytes/s
    pub rate_down: f64,
    pub rate_up: f64,
    /// since the engine started
    pub total_down: u64,
    pub total_up: u64,
    /// since local midnight
    pub today_down: u64,
    pub today_up: u64,
    /// Adapter GUIDs currently carrying this app's traffic.
    pub adapters: Vec<String>,
    pub last_seen: u64,
    pub running: bool,
    pub effective: Option<EffectivePolicy>,
}

// ------------------------------------------------------------------ policies & rules

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
}

/// The user's standing settings for one app.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppPolicy {
    pub app_id: String,
    #[serde(default)]
    pub name: Option<String>,
    pub path: String,
    #[serde(default)]
    pub blocked: bool,
    /// bytes/s; `None` = unlimited
    #[serde(default)]
    pub limit_down: Option<u64>,
    #[serde(default)]
    pub limit_up: Option<u64>,
    /// Pin new connections to this adapter GUID; `None` = system default.
    #[serde(default)]
    pub adapter_id: Option<String>,
    /// If the pinned adapter is down / has no internet, use the system default.
    #[serde(default = "yes")]
    pub fallback: bool,
    #[serde(default)]
    pub priority: Priority,
    #[serde(default)]
    pub updated_at: u64,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RateMetric {
    Down,
    Up,
    Total,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Compare {
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AdapterCondition {
    Down,
    Up,
    NoInternet,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UsageScope {
    App,
    Adapter,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UsagePeriod {
    Day,
    Month,
}

/// When a rule applies.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RuleTrigger {
    Always,
    /// Local time window; `days` 0 = Sunday … 6 = Saturday. `from > to` wraps midnight.
    Schedule { days: Vec<u8>, from: String, to: String },
    /// The rule's app(s) sustain a transfer rate above/below `rate` (bytes/s)
    /// for `for_secs` seconds. E.g. "Steam downloads > 2 MB/s for 5 s".
    AppActivity { metric: RateMetric, op: Compare, rate: u64, for_secs: u32 },
    /// A process with this exe name (e.g. `cs2.exe`) is running.
    ProcessRunning { exe: String },
    /// An adapter goes down / comes up / loses internet.
    AdapterState { adapter_id: String, state: AdapterCondition },
    /// Data used in the current day/month exceeds `over_bytes`.
    DataUsage { scope: UsageScope, adapter_id: Option<String>, period: UsagePeriod, over_bytes: u64 },
}

/// What a rule does while active.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum RuleAction {
    /// Pin new connections to this adapter.
    Route { adapter_id: String },
    /// bytes/s; `None` leaves that direction unchanged.
    Limit { down: Option<u64>, up: Option<u64> },
    Block,
    /// Force-unblock (overrides a policy block).
    Allow,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode {
    #[default]
    All,
    Any,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetRule {
    pub id: String,
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Normalized exe paths; empty = every app.
    #[serde(default)]
    pub app_ids: Vec<String>,
    #[serde(default)]
    pub triggers: Vec<RuleTrigger>,
    #[serde(default)]
    pub r#match: MatchMode,
    #[serde(default)]
    pub actions: Vec<RuleAction>,
    /// Stay active this long after the triggers stop matching (hysteresis).
    #[serde(default)]
    pub release_after_secs: u32,
    /// Evaluation order: lower first; later rules override earlier ones.
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub created_at: u64,
    /// Runtime only (filled by the service, ignored on input).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_apps: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_triggered_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetSettings {
    /// Collect per-app stats even while the Network page is closed.
    #[serde(default = "yes")]
    pub monitor_always: bool,
    /// Reset an app's open connections when its adapter pin changes, so the
    /// switch takes effect immediately (otherwise only new connections move).
    #[serde(default = "yes")]
    pub reset_on_switch: bool,
    /// Probe internet reachability through each adapter every N seconds (0 = off).
    #[serde(default = "default_probe")]
    pub probe_interval_secs: u32,
}

fn default_probe() -> u32 {
    30
}

/// Same values as the serde field defaults (a derived `Default` would give
/// false/false/0, which disagrees with what a `{}` JSON object parses to).
impl Default for NetSettings {
    fn default() -> Self {
        Self { monitor_always: true, reset_on_switch: true, probe_interval_secs: default_probe() }
    }
}

/// Everything the service enforces. The app owns it (stored in the app store
/// under the `"network"` key) and pushes it with `setConfig`; the service
/// persists its last copy so rules keep working before the UI starts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct NetConfig {
    #[serde(default)]
    pub policies: Vec<AppPolicy>,
    #[serde(default)]
    pub rules: Vec<NetRule>,
    #[serde(default)]
    pub settings: NetSettings,
    /// Monotonic revision, bumped by the app on every change.
    #[serde(default)]
    pub rev: u64,
}

// ------------------------------------------------------------------ status & snapshots

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceState {
    NotInstalled,
    Stopped,
    Starting,
    Running,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum DriverState {
    Ok,
    Missing,
    Error,
    Unknown,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum EngineMode {
    /// Packets are intercepted (limits/routing active).
    Intercept,
    /// Packets are only observed (stats only).
    Sniff,
    Off,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub monitor: bool,
    pub block: bool,
    /// Some bandwidth limiting is available (upload at least).
    pub limit: bool,
    pub route: bool,
    pub adapters: bool,
    /// Download (inbound) limiting is available — needs the WinDivert backend.
    #[serde(default)]
    pub limit_download: bool,
    /// Active engine backend: `"windivert"` (full control) or `"native"`
    /// (ETW stats + Windows QoS upload limits + firewall; no routing or
    /// download limits). `None` when the engine is off.
    #[serde(default)]
    pub backend: Option<String>,
}

/// `getStatus` result from the service.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServiceStatus {
    pub version: String,
    pub protocol: u32,
    pub driver: DriverState,
    pub driver_error: Option<String>,
    pub engine_mode: EngineMode,
    pub uptime_secs: u64,
    pub config_rev: u64,
    pub capabilities: Capabilities,
}

/// What the renderer gets from `net:status` (assembled by the app).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetEngineStatus {
    pub platform_supported: bool,
    pub service: ServiceState,
    pub service_version: Option<String>,
    /// Bundled helper version differs from the installed service.
    pub service_outdated: bool,
    pub driver: DriverState,
    pub driver_error: Option<String>,
    pub engine_mode: EngineMode,
    pub helper_found: bool,
    pub helper_path: Option<String>,
    /// The UI process itself runs elevated.
    pub elevated: bool,
    pub capabilities: Capabilities,
    pub message: Option<String>,
}

/// Pushed by the service on subscription.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ServiceSnapshot {
    pub ts: u64,
    pub apps: Vec<NetAppUsage>,
    pub adapters: Vec<AdapterTraffic>,
    /// Rules currently active, with the apps they apply to.
    pub active_rules: Vec<ActiveRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ActiveRule {
    pub id: String,
    pub apps: Vec<String>,
    pub since: u64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StatsSource {
    /// Full per-app rates from the service.
    Service,
    /// Connection counts only (service not running).
    Local,
}

/// `net:stats` event payload for the renderer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetSnapshot {
    pub ts: u64,
    pub adapters: Vec<AdapterTraffic>,
    pub apps: Vec<NetAppUsage>,
    pub total_down: f64,
    pub total_up: f64,
    pub active_rules: Vec<ActiveRule>,
    pub source: StatsSource,
}

/// Generic action result for the renderer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NetActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The action needs the network service (or admin rights).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_service: Option<bool>,
}

impl NetActionResult {
    pub fn ok() -> Self {
        Self { ok: true, ..Default::default() }
    }
    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, error: Some(msg.into()), needs_service: None }
    }
    pub fn needs_service(msg: impl Into<String>) -> Self {
        Self { ok: false, error: Some(msg.into()), needs_service: Some(true) }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterTestResult {
    pub ok: bool,
    pub latency_ms: Option<f64>,
    /// Measured download throughput, bytes/s.
    pub down_bps: Option<f64>,
    pub error: Option<String>,
}

// ------------------------------------------------------------------ pipe protocol

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "method", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Call {
    Hello { client_version: String },
    GetStatus,
    GetConfig,
    SetConfig { config: NetConfig },
    SetAdapterEnabled { adapter_id: String, enabled: bool },
    /// `None` = restore automatic metric.
    SetAdapterMetric { adapter_id: String, metric: Option<u32> },
    /// Make this adapter Windows' preferred route (lowest metric); `None` = all automatic.
    SetPrimaryAdapter { adapter_id: Option<String> },
    Snapshot,
    ResetConnections { app_id: String },
    Subscribe { interval_ms: u32 },
    Unsubscribe,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub call: Call,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Response {
    pub id: u64,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Response {
    pub fn ok(id: u64, result: impl Serialize) -> Self {
        Self { id, ok: true, result: serde_json::to_value(result).ok(), error: None }
    }
    pub fn err(id: u64, error: impl Into<String>) -> Self {
        Self { id, ok: false, result: None, error: Some(error.into()) }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EventMsg {
    pub event: String,
    pub data: Value,
}

/// Anything the service writes to the pipe.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum ServerMsg {
    Response(Response),
    Event(EventMsg),
}

/// Normalize an executable path into an app id: lowercase, backslashes,
/// no `\\?\` prefix. `"system"` for the kernel/unknown.
pub fn normalize_app_id(path: &str) -> String {
    let p = path.trim().trim_start_matches(r"\\?\").replace('/', "\\");
    if p.is_empty() {
        return "system".into();
    }
    p.to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_roundtrip() {
        let r = NetRule {
            id: "r1".into(),
            name: "Steam download mode".into(),
            enabled: true,
            app_ids: vec![r"c:\program files (x86)\steam\steam.exe".into()],
            triggers: vec![RuleTrigger::AppActivity { metric: RateMetric::Down, op: Compare::Above, rate: 2_000_000, for_secs: 5 }],
            r#match: MatchMode::All,
            actions: vec![RuleAction::Route { adapter_id: "{abc}".into() }],
            release_after_secs: 30,
            priority: 0,
            created_at: 0,
            active: None,
            active_apps: None,
            last_triggered_at: None,
        };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains(r#""type":"appActivity""#));
        assert!(s.contains(r#""forSecs":5"#));
        assert!(s.contains(r#""adapterId":"{abc}""#));
        assert!(s.contains(r#""match":"all""#));
        let back: NetRule = serde_json::from_str(&s).unwrap();
        assert_eq!(back, r);
    }

    #[test]
    fn settings_defaults_agree() {
        let from_json: NetSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(from_json, NetSettings::default());
        let cfg: NetConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.settings, NetSettings::default());
        assert!(cfg.settings.reset_on_switch && cfg.settings.monitor_always);
        assert_eq!(cfg.settings.probe_interval_secs, 30);
    }

    #[test]
    fn request_shape() {
        let req = Request { id: 7, call: Call::SetAdapterEnabled { adapter_id: "{x}".into(), enabled: false } };
        let s = serde_json::to_string(&req).unwrap();
        assert_eq!(s, r#"{"id":7,"method":"setAdapterEnabled","params":{"adapterId":"{x}","enabled":false}}"#);
        let unit = serde_json::to_string(&Request { id: 1, call: Call::GetStatus }).unwrap();
        assert_eq!(unit, r#"{"id":1,"method":"getStatus"}"#);
        let back: Request = serde_json::from_str(r#"{"id":1,"method":"getStatus"}"#).unwrap();
        assert_eq!(back.call, Call::GetStatus);
    }

    #[test]
    fn server_msg_untagged() {
        let ev: ServerMsg = serde_json::from_str(r#"{"event":"stats","data":{}}"#).unwrap();
        assert!(matches!(ev, ServerMsg::Event(_)));
        let r: ServerMsg = serde_json::from_str(r#"{"id":3,"ok":true,"result":1}"#).unwrap();
        assert!(matches!(r, ServerMsg::Response(_)));
    }
}
