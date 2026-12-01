//! Wire types — the exact JSON shapes of `src/shared/remote.ts` (camelCase,
//! `| null` fields serialize as `null`, optional `?` fields are omitted).

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RemoteAuth {
    #[default]
    Key,
    Password,
    Agent,
}

impl RemoteAuth {
    pub fn as_str(self) -> &'static str {
        match self {
            RemoteAuth::Key => "key",
            RemoteAuth::Password => "password",
            RemoteAuth::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum HostEnvironment {
    Production,
    Staging,
    #[default]
    Development,
}

/// `RemoteHost` — a saved host as the renderer sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteHost {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub auth: RemoteAuth,
    pub key_path: Option<String>,
    pub has_secret: bool,
    pub environment: HostEnvironment,
    pub read_only: bool,
    pub tags: Vec<String>,
    pub host_key_fingerprint: Option<String>,
    pub host_key_algorithm: Option<String>,
    pub created_at: u64,
    pub last_connected_at: Option<u64>,
    pub os: Option<String>,
    pub docker_available: Option<bool>,
}

/// `RemoteHostInput` — what the UI sends to create/update (and test) a host.
/// Parsed leniently (missing fields → defaults) and validated afterwards.
/// `Debug` never prints the secret.
#[derive(Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RemoteHostInput {
    pub id: Option<String>,
    pub name: String,
    pub host: String,
    /// number (or numeric string) — validated to 1..=65535
    pub port: Value,
    pub user: String,
    pub auth: Option<RemoteAuth>,
    pub key_path: Option<String>,
    /// undefined/null = keep the stored secret; "" = clear it
    #[serde(deserialize_with = "secret_field")]
    pub secret: Option<String>,
    pub environment: Option<HostEnvironment>,
    /// missing → `environment == production`
    pub read_only: Option<bool>,
    pub tags: Vec<String>,
}

/// `secret`: a string or null. A wrong type is refused WITHOUT echoing the
/// value (serde's own message would quote it into the error text).
fn secret_field<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s)),
        _ => Err(serde::de::Error::custom("the password / passphrase must be a string")),
    }
}

impl std::fmt::Debug for RemoteHostInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteHostInput")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("auth", &self.auth)
            .field("key_path", &self.key_path)
            .field("secret", &self.secret.as_ref().map(|s| if s.is_empty() { "" } else { "***" }))
            .field("environment", &self.environment)
            .field("read_only", &self.read_only)
            .field("tags", &self.tags)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum HostConnState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelInfo {
    pub local_port: u16,
    pub remote_target: String,
    pub purpose: String,
    pub opened_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStatus {
    pub id: String,
    pub state: HostConnState,
    pub latency_ms: Option<u64>,
    pub error: Option<String>,
    pub tunnels: Vec<TunnelInfo>,
    pub connected_at: Option<u64>,
}

impl HostStatus {
    pub fn disconnected(id: &str) -> Self {
        Self { id: id.to_string(), state: HostConnState::Disconnected, latency_ms: None, error: None, tunnels: vec![], connected_at: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostKeyInfo {
    pub algorithm: String,
    pub fingerprint: String,
    pub known: bool,
    pub changed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTestResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_key: Option<HostKeyInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_host_key_trust: Option<bool>,
    /// `Some(None)` serializes as `null` (probed, nothing found)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker_available: Option<Option<bool>>,
}

impl RemoteTestResult {
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()), ..Default::default() }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct ActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ActionResult {
    pub fn success() -> Self {
        Self { ok: true, error: None }
    }
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()) }
    }
}

/// `ActionResult & { host?: RemoteHost }`
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
pub struct SaveHostResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<RemoteHost>,
}

/// `{ ok, sessionId?, error? }` of `remote:terminal`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TerminalResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------- phase 3

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiskUsage {
    pub mount: String,
    pub fs: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HostMetrics {
    pub ts: u64,
    pub cpu_percent: f64,
    pub cpu_cores: u32,
    pub load: [f64; 3],
    pub mem_total_bytes: u64,
    pub mem_used_bytes: u64,
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub disks: Vec<DiskUsage>,
    pub uptime_secs: u64,
    pub net_rx_rate: f64,
    pub net_tx_rate: f64,
    pub process_count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteServiceState {
    Running,
    Stopped,
    Failed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteService {
    pub name: String,
    pub description: String,
    pub state: RemoteServiceState,
    pub sub_state: String,
    pub enabled: Option<bool>,
    /// 'postgres' | 'mysql' | 'mariadb' | 'mongodb' | 'redis' | null
    pub engine: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteProcess {
    pub pid: u32,
    pub user: String,
    pub cpu_percent: f64,
    pub mem_percent: f64,
    pub rss_bytes: u64,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ServiceActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_sudo: Option<bool>,
}

impl ServiceActionResult {
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()), needs_sudo: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteLogLine {
    pub ts: u64,
    pub unit: Option<String>,
    pub priority: Option<u8>,
    pub text: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn host_serializes_with_nulls_and_camel_case() {
        let h = RemoteHost { id: "a".into(), port: 22, ..Default::default() };
        let v = serde_json::to_value(&h).unwrap();
        assert_eq!(v["keyPath"], Value::Null);
        assert_eq!(v["hostKeyFingerprint"], Value::Null);
        assert_eq!(v["dockerAvailable"], Value::Null);
        assert_eq!(v["auth"], "key");
        assert_eq!(v["environment"], "development");
        assert_eq!(v["readOnly"], false);
    }

    #[test]
    fn test_result_optional_fields() {
        let r = RemoteTestResult { ok: true, os: Some(None), docker_available: Some(Some(true)), ..Default::default() };
        assert_eq!(serde_json::to_value(&r).unwrap(), json!({ "ok": true, "os": null, "dockerAvailable": true }));
        let s = ServiceActionResult { ok: false, error: Some("x".into()), needs_sudo: Some(true) };
        assert_eq!(serde_json::to_value(&s).unwrap(), json!({ "ok": false, "error": "x", "needsSudo": true }));
    }

    #[test]
    fn input_parses_leniently() {
        let i: RemoteHostInput = serde_json::from_value(json!({
            "name": "x", "host": "h", "port": 22, "user": "u", "auth": "password", "environment": "production", "tags": []
        }))
        .unwrap();
        assert_eq!(i.auth, Some(RemoteAuth::Password));
        assert_eq!(i.read_only, None);
        assert_eq!(i.secret, None);
        let i: RemoteHostInput = serde_json::from_value(json!({ "secret": "" })).unwrap();
        assert_eq!(i.secret.as_deref(), Some(""));
        let i: RemoteHostInput = serde_json::from_value(json!({ "secret": null })).unwrap();
        assert_eq!(i.secret, None);
    }

    /// Regression: the secret could reach logs / error text — `Debug` printed
    /// it, and serde quoted a wrongly-typed value into "Invalid host: …".
    #[test]
    fn input_never_shows_the_secret() {
        let i: RemoteHostInput = serde_json::from_value(json!({ "host": "h", "secret": "Sup3r-Secret" })).unwrap();
        let d = format!("{i:?}");
        assert!(!d.contains("Sup3r-Secret") && d.contains("***") && d.contains("\"h\""), "{d}");
        let e = serde_json::from_value::<RemoteHostInput>(json!({ "secret": 987654321 })).unwrap_err().to_string();
        assert!(!e.contains("987654321") && e.contains("must be a string"), "{e}");
        let e = serde_json::from_value::<RemoteHostInput>(json!({ "secret": ["Sup3r-Secret"] })).unwrap_err().to_string();
        assert!(!e.contains("Sup3r-Secret"), "{e}");
    }
}
