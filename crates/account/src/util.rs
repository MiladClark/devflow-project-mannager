//! Small helpers shared by the account modules: JS coercion rules (so ported
//! logic behaves exactly like the TypeScript), date handling and the shared
//! HTTP client.

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;

/// JS truthiness (`!!value`).
pub fn js_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0 && !f.is_nan()).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// JS `Number(str)` for strings.
pub fn js_number_str(s: &str) -> f64 {
    let t = s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if t.is_empty() {
        return 0.0;
    }
    match t {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    let lower = t.to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return u64::from_str_radix(rest, radix).map(|n| n as f64).unwrap_or(f64::NAN);
        }
    }
    if !t.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E')) {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// JS `Number(value)`.
pub fn js_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => js_number_str(s),
        Value::Array(_) | Value::Object(_) => f64::NAN,
    }
}

/// `new Date(s).getTime()` for the ISO-ish formats a server sends.
/// `None` where JS would produce `NaN`.
pub fn parse_js_date_ms(s: &str) -> Option<i64> {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone};
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.timestamp_millis());
    }
    let t = s.replacen(' ', "T", 1);
    if let Ok(d) = DateTime::parse_from_rfc3339(&t) {
        return Some(d.timestamp_millis());
    }
    // date-only forms are UTC in JS
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        return d.and_hms_opt(0, 0, 0).map(|dt| dt.and_utc().timestamp_millis());
    }
    // date-time without offset is local time in JS
    for fmt in ["%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%dT%H:%M"] {
        if let Ok(n) = NaiveDateTime::parse_from_str(&t, fmt) {
            return chrono::Local.from_local_datetime(&n).earliest().map(|d| d.timestamp_millis());
        }
    }
    None
}

/// JS `new Date().toISOString()`.
pub fn iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn now_ms() -> i64 {
    devflow_core::now_ms() as i64
}

/// Shared HTTP client (rustls). Per-request timeouts are set by callers.
pub fn http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .user_agent(concat!("DevFlow-Manager/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// Client for large downloads: no total timeout, but a stalled connection
/// (no bytes for 60 s) fails instead of hanging forever.
pub fn download_http() -> &'static reqwest::Client {
    static C: OnceLock<reqwest::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(60))
            .user_agent(concat!("DevFlow-Manager/", env!("CARGO_PKG_VERSION")))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

/// The app version reported to servers.
pub fn app_version() -> String {
    devflow_core::host::try_host()
        .map(|h| h.app_version())
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

pub fn is_packaged() -> bool {
    devflow_core::host::try_host().map(|h| h.is_packaged()).unwrap_or(false)
}

pub fn data_dir() -> std::path::PathBuf {
    match devflow_core::host::try_host() {
        Some(h) => h.data_dir(),
        None => std::env::temp_dir().join("devflow-test"),
    }
}

/// Insert `v` under `k` when present (JS objects drop `undefined` keys).
pub fn put(map: &mut serde_json::Map<String, Value>, k: &str, v: Option<Value>) {
    if let Some(v) = v {
        map.insert(k.to_string(), v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn truthiness() {
        assert!(!js_truthy(&json!(null)));
        assert!(!js_truthy(&json!("")));
        assert!(!js_truthy(&json!(0)));
        assert!(js_truthy(&json!("0")));
        assert!(js_truthy(&json!({})));
        assert!(js_truthy(&json!(2)));
    }

    #[test]
    fn numbers() {
        assert_eq!(js_number(&json!("5")), 5.0);
        assert_eq!(js_number(&json!(" 7 ")), 7.0);
        assert_eq!(js_number(&json!("")), 0.0);
        assert_eq!(js_number(&json!(true)), 1.0);
        assert!(js_number(&json!("inf")).is_nan());
        assert!(js_number(&json!("12abc")).is_nan());
        assert_eq!(js_number(&json!("0x10")), 16.0);
        assert_eq!(js_number(&json!("1e3")), 1000.0);
        assert!(js_number(&json!("Infinity")).is_infinite());
    }

    #[test]
    fn dates() {
        assert_eq!(parse_js_date_ms("1970-01-01T00:00:01.000Z"), Some(1000));
        assert_eq!(parse_js_date_ms("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_js_date_ms("1970-01-01 00:00:02+00:00"), Some(2000));
        assert_eq!(parse_js_date_ms("not a date"), None);
        assert!(iso_now().ends_with('Z'));
    }
}
