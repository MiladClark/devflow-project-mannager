//! `NetConfig` validation/normalization and persistence
//! (`%ProgramData%\DevFlow\netd\config.json`, so rules keep working before the
//! UI starts).

use std::collections::HashSet;
use std::path::Path;

use devflow_netproto::{normalize_app_id, NetConfig, RuleAction, RuleTrigger};

use crate::rules::{guid_key, parse_hhmm};

pub const MAX_POLICIES: usize = 2_000;
pub const MAX_RULES: usize = 500;
/// 10 GB/s — anything above is surely a unit mistake.
pub const MAX_RATE: u64 = 10_000_000_000;
pub const MAX_SECS: u32 = 7 * 24 * 3600;

fn is_guid(s: &str) -> bool {
    let b = s.trim().as_bytes();
    if b.len() != 38 || b[0] != b'{' || b[37] != b'}' {
        return false;
    }
    b[1..37].iter().enumerate().all(|(i, c)| match i {
        8 | 13 | 18 | 23 => *c == b'-',
        _ => c.is_ascii_hexdigit(),
    })
}

fn check_guid(s: &str, what: &str) -> Result<String, String> {
    if is_guid(s) {
        Ok(guid_key(s))
    } else {
        Err(format!("{what}: invalid adapter id {s:?}"))
    }
}

fn check_rate(v: Option<u64>, what: &str) -> Result<Option<u64>, String> {
    match v {
        Some(0) => Err(format!("{what}: limit must be > 0 bytes/s (use block instead)")),
        Some(r) if r > MAX_RATE => Err(format!("{what}: limit {r} bytes/s is too large")),
        other => Ok(other),
    }
}

/// Validate and normalize a config pushed by the app. Runtime-only rule
/// fields are stripped; app ids are normalized; adapter GUIDs uppercased.
pub fn validate(mut c: NetConfig) -> Result<NetConfig, String> {
    if c.policies.len() > MAX_POLICIES {
        return Err(format!("too many app policies ({} > {MAX_POLICIES})", c.policies.len()));
    }
    if c.rules.len() > MAX_RULES {
        return Err(format!("too many rules ({} > {MAX_RULES})", c.rules.len()));
    }
    let mut seen = HashSet::new();
    for p in &mut c.policies {
        let raw = if p.app_id.trim().is_empty() { p.path.clone() } else { p.app_id.clone() };
        p.app_id = normalize_app_id(&raw);
        if p.app_id == "system" && raw.trim().is_empty() {
            return Err("policy without app id/path".into());
        }
        if !seen.insert(p.app_id.clone()) {
            return Err(format!("duplicate policy for {}", p.app_id));
        }
        if p.path.trim().is_empty() {
            p.path = p.app_id.clone();
        }
        let what = format!("policy {}", p.app_id);
        p.limit_down = check_rate(p.limit_down, &what)?;
        p.limit_up = check_rate(p.limit_up, &what)?;
        if let Some(a) = &p.adapter_id {
            p.adapter_id = if a.trim().is_empty() { None } else { Some(check_guid(a, &what)?) };
        }
    }
    let mut ids = HashSet::new();
    for r in &mut c.rules {
        if r.id.trim().is_empty() {
            return Err("rule without id".into());
        }
        if !ids.insert(r.id.clone()) {
            return Err(format!("duplicate rule id {}", r.id));
        }
        let what = format!("rule {:?}", if r.name.is_empty() { &r.id } else { &r.name });
        if r.name.chars().count() > 200 {
            return Err(format!("{what}: name too long"));
        }
        r.active = None;
        r.active_apps = None;
        r.last_triggered_at = None;
        r.app_ids = r.app_ids.iter().filter(|a| !a.trim().is_empty()).map(|a| normalize_app_id(a)).collect();
        r.app_ids.dedup();
        if r.release_after_secs > MAX_SECS {
            return Err(format!("{what}: releaseAfterSecs too large"));
        }
        for t in &mut r.triggers {
            match t {
                RuleTrigger::Always => {}
                RuleTrigger::Schedule { days, from, to } => {
                    if days.iter().any(|d| *d > 6) {
                        return Err(format!("{what}: schedule days must be 0 (Sunday) … 6 (Saturday)"));
                    }
                    days.sort_unstable();
                    days.dedup();
                    if parse_hhmm(from).is_none() || parse_hhmm(to).is_none() {
                        return Err(format!("{what}: schedule times must be HH:MM ({from:?} – {to:?})"));
                    }
                }
                RuleTrigger::AppActivity { for_secs, .. } => {
                    if *for_secs > MAX_SECS {
                        return Err(format!("{what}: forSecs too large"));
                    }
                }
                RuleTrigger::ProcessRunning { exe } => {
                    if exe.trim().is_empty() {
                        return Err(format!("{what}: processRunning needs an exe name"));
                    }
                }
                RuleTrigger::AdapterState { adapter_id, .. } => *adapter_id = check_guid(adapter_id, &what)?,
                RuleTrigger::DataUsage { adapter_id, over_bytes, .. } => {
                    if *over_bytes == 0 {
                        return Err(format!("{what}: dataUsage needs overBytes > 0"));
                    }
                    if let Some(a) = adapter_id {
                        *adapter_id = if a.trim().is_empty() { None } else { Some(check_guid(a, &what)?) };
                    }
                }
            }
        }
        for a in &mut r.actions {
            match a {
                RuleAction::Route { adapter_id } => *adapter_id = check_guid(adapter_id, &what)?,
                RuleAction::Limit { down, up } => {
                    if down.is_none() && up.is_none() {
                        return Err(format!("{what}: limit action needs down and/or up"));
                    }
                    *down = check_rate(*down, &what)?;
                    *up = check_rate(*up, &what)?;
                }
                RuleAction::Block | RuleAction::Allow => {}
            }
        }
    }
    let s = &mut c.settings;
    if s.probe_interval_secs != 0 {
        s.probe_interval_secs = s.probe_interval_secs.clamp(5, 3_600);
    }
    Ok(c)
}

pub fn load(path: &Path) -> NetConfig {
    let Ok(bytes) = std::fs::read(path) else {
        return default_config();
    };
    match serde_json::from_slice::<NetConfig>(&bytes).map_err(|e| e.to_string()).and_then(validate) {
        Ok(c) => c,
        Err(e) => {
            log::error!("config.json rejected ({e}); keeping it as config.json.bad and starting empty");
            let _ = std::fs::rename(path, path.with_extension("json.bad"));
            default_config()
        }
    }
}

pub fn save(path: &Path, c: &NetConfig) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(c).map_err(|e| e.to_string())?;
    crate::paths::write_atomic(path, &data)
}

/// Empty config (netproto's `NetSettings::default()` matches the serde defaults:
/// monitorAlways/resetOnSwitch true, probeIntervalSecs 30).
pub fn default_config() -> NetConfig {
    NetConfig::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn cfg(v: serde_json::Value) -> NetConfig {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn defaults_are_the_serde_defaults() {
        let c = default_config();
        assert!(c.settings.monitor_always);
        assert!(c.settings.reset_on_switch);
        assert_eq!(c.settings.probe_interval_secs, 30);
    }

    #[test]
    fn normalizes_ids_and_guids() {
        let c = validate(cfg(json!({
            "policies": [{ "appId": "", "path": "C:/Program Files (x86)/Steam/steam.exe", "limitDown": 1000,
                           "adapterId": "{0a1b2c3d-1111-2222-3333-444455556666}" }],
            "rules": [{ "id": "r1", "name": "x", "appIds": ["C:/Steam/Steam.exe", ""],
                        "triggers": [{ "type": "schedule", "days": [5, 1, 5], "from": "22:00", "to": "06:00" }],
                        "actions": [{ "type": "route", "adapterId": "{0a1b2c3d-1111-2222-3333-444455556666}" }],
                        "active": true, "activeApps": ["x"] }],
            "settings": { "probeIntervalSecs": 1 }
        })))
        .unwrap();
        let p = &c.policies[0];
        assert_eq!(p.app_id, r"c:\program files (x86)\steam\steam.exe");
        assert_eq!(p.adapter_id.as_deref(), Some("{0A1B2C3D-1111-2222-3333-444455556666}"));
        assert!(p.fallback, "serde default");
        let r = &c.rules[0];
        assert_eq!(r.app_ids, vec![r"c:\steam\steam.exe".to_string()]);
        assert_eq!(r.active, None);
        assert_eq!(r.active_apps, None);
        match &r.triggers[0] {
            RuleTrigger::Schedule { days, .. } => assert_eq!(days, &vec![1, 5]),
            _ => unreachable!(),
        }
        assert_eq!(c.settings.probe_interval_secs, 5);
    }

    #[test]
    fn rejects_bad_input() {
        let bad = [
            json!({ "policies": [{ "appId": "a.exe", "path": "a.exe", "limitUp": 0 }] }),
            json!({ "policies": [{ "appId": "a.exe", "path": "a.exe" }, { "appId": "A.EXE", "path": "a.exe" }] }),
            json!({ "policies": [{ "appId": "a.exe", "path": "a.exe", "adapterId": "eth0" }] }),
            json!({ "rules": [{ "id": "r", "name": "n", "triggers": [{ "type": "schedule", "days": [7], "from": "1:00", "to": "2:00" }] }] }),
            json!({ "rules": [{ "id": "r", "name": "n", "triggers": [{ "type": "schedule", "days": [], "from": "25:00", "to": "2:00" }] }] }),
            json!({ "rules": [{ "id": "r", "name": "n", "actions": [{ "type": "limit", "down": null, "up": null }] }] }),
            json!({ "rules": [{ "id": "r", "name": "n" }, { "id": "r", "name": "m" }] }),
            json!({ "rules": [{ "id": "", "name": "n" }] }),
            json!({ "rules": [{ "id": "r", "name": "n", "triggers": [{ "type": "dataUsage", "scope": "app", "adapterId": null, "period": "day", "overBytes": 0 }] }] }),
            json!({ "rules": [{ "id": "r", "name": "n", "triggers": [{ "type": "processRunning", "exe": " " }] }] }),
        ];
        for b in bad {
            assert!(validate(cfg(b.clone())).is_err(), "should reject {b}");
        }
    }

    #[test]
    fn load_and_save_roundtrip() {
        let dir = std::env::temp_dir().join(format!("netd-config-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.json");
        assert_eq!(load(&p), default_config(), "missing file → defaults");
        let mut c = default_config();
        c.rev = 42;
        save(&p, &c).unwrap();
        assert_eq!(load(&p).rev, 42);
        std::fs::write(&p, b"{ not json").unwrap();
        assert_eq!(load(&p).rev, 0);
        assert!(p.with_extension("json.bad").exists());
        std::fs::remove_dir_all(&dir).ok();
    }
}
