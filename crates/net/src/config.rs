//! `NetConfig` — policies, rules and settings. The app owns it (app store,
//! ext key `"network"`); every change bumps `rev`, is persisted and pushed to
//! the service.

use std::collections::HashMap;

use devflow_netproto::{normalize_app_id, AppPolicy, NetConfig, NetRule, NetSettings, ServiceSnapshot};
use parking_lot::Mutex;
use serde_json::{json, Value};

pub const STORE_KEY: &str = "network";

/// Serializes read-modify-write cycles on the stored config.
static LOCK: Mutex<()> = Mutex::new(());

/// Settings with the serde defaults (`NetSettings::default()` is the derived
/// all-false/zero one, which is NOT what a fresh install should get).
pub fn default_settings() -> NetSettings {
    serde_json::from_value(json!({})).unwrap_or_default()
}

/// Parse a stored value, filling missing settings with the serde defaults.
pub fn from_value(v: Option<Value>) -> NetConfig {
    let mut v = v.unwrap_or_else(|| json!({}));
    if let Some(o) = v.as_object_mut() {
        if !o.get("settings").is_some_and(|s| s.is_object()) {
            o.insert("settings".into(), json!({}));
        }
    } else {
        v = json!({ "settings": {} });
    }
    serde_json::from_value(v).unwrap_or_else(|e| {
        log::warn!("net: stored network config is invalid ({e}) — using defaults");
        NetConfig { settings: default_settings(), ..Default::default() }
    })
}

pub fn load() -> NetConfig {
    from_value(devflow_core::store::ext_get(STORE_KEY))
}

/// Apply `f` to the stored config, bump `rev`, persist. Returns `f`'s result
/// and the new config (to push to the service).
pub fn mutate<R>(f: impl FnOnce(&mut NetConfig) -> R) -> (R, NetConfig) {
    let _g = LOCK.lock();
    let mut cfg = load();
    let r = f(&mut cfg);
    cfg.rev = cfg.rev.saturating_add(1);
    devflow_core::store::ext_set(STORE_KEY, serde_json::to_value(&cfg).unwrap_or(Value::Null));
    (r, cfg)
}

/// Like [`mutate`] but only persists (and bumps `rev`) when `f` succeeds.
pub fn try_mutate<R>(f: impl FnOnce(&mut NetConfig) -> Result<R, String>) -> Result<(R, NetConfig), String> {
    let _g = LOCK.lock();
    let mut cfg = load();
    let r = f(&mut cfg)?;
    cfg.rev = cfg.rev.saturating_add(1);
    devflow_core::store::ext_set(STORE_KEY, serde_json::to_value(&cfg).unwrap_or(Value::Null));
    Ok((r, cfg))
}

// ------------------------------------------------------------------ policies

/// Insert or replace a policy (keyed by normalized app id). Returns the stored copy.
pub fn upsert_policy(cfg: &mut NetConfig, mut p: AppPolicy, now: u64) -> Result<AppPolicy, String> {
    p.path = p.path.trim().to_string();
    let id = if p.app_id.trim().is_empty() { normalize_app_id(&p.path) } else { normalize_app_id(&p.app_id) };
    if id == "system" && p.path.is_empty() && p.app_id.trim().is_empty() {
        return Err("The policy needs an app path.".into());
    }
    p.app_id = id;
    if p.path.is_empty() {
        p.path = p.app_id.clone();
    }
    p.name = p.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty());
    p.adapter_id = p.adapter_id.map(|a| a.trim().to_string()).filter(|a| !a.is_empty());
    p.updated_at = now;
    match cfg.policies.iter_mut().find(|x| x.app_id == p.app_id) {
        Some(existing) => *existing = p.clone(),
        None => cfg.policies.push(p.clone()),
    }
    Ok(p)
}

pub fn remove_policy(cfg: &mut NetConfig, app_id: &str) -> bool {
    let id = normalize_app_id(app_id);
    let before = cfg.policies.len();
    cfg.policies.retain(|p| p.app_id != id && p.app_id != app_id);
    cfg.policies.len() != before
}

// ------------------------------------------------------------------ rules

fn strip_runtime(r: &mut NetRule) {
    r.active = None;
    r.active_apps = None;
    r.last_triggered_at = None;
}

/// Create (empty/unknown id) or update a rule. New rules get an id,
/// `createdAt` and the next priority; edits keep their stored priority and
/// creation time.
pub fn save_rule(cfg: &mut NetConfig, mut rule: NetRule, now: u64, new_id: impl FnOnce() -> String) -> NetRule {
    strip_runtime(&mut rule);
    rule.name = rule.name.trim().to_string();
    if rule.name.is_empty() {
        rule.name = "Untitled rule".into();
    }
    rule.app_ids = rule
        .app_ids
        .iter()
        .map(|a| normalize_app_id(a))
        .fold(Vec::<String>::new(), |mut acc, a| {
            if !acc.contains(&a) {
                acc.push(a);
            }
            acc
        });
    let existing = if rule.id.trim().is_empty() { None } else { cfg.rules.iter_mut().find(|r| r.id == rule.id) };
    match existing {
        Some(old) => {
            rule.priority = old.priority;
            rule.created_at = if old.created_at != 0 { old.created_at } else { now };
            *old = rule.clone();
        }
        None => {
            if rule.id.trim().is_empty() {
                rule.id = new_id();
            }
            rule.created_at = now;
            rule.priority = cfg.rules.iter().map(|r| r.priority).max().map(|m| m + 1).unwrap_or(0);
            cfg.rules.push(rule.clone());
        }
    }
    rule
}

pub fn delete_rule(cfg: &mut NetConfig, id: &str) -> bool {
    let before = cfg.rules.len();
    cfg.rules.retain(|r| r.id != id);
    cfg.rules.len() != before
}

/// `ids` get priorities 0..n in that order; rules not listed keep their
/// relative order after them.
pub fn reorder_rules(cfg: &mut NetConfig, ids: &[String]) {
    let mut rest: Vec<&mut NetRule> = Vec::new();
    let mut listed: Vec<(usize, &mut NetRule)> = Vec::new();
    for r in cfg.rules.iter_mut() {
        match ids.iter().position(|i| *i == r.id) {
            Some(pos) => listed.push((pos, r)),
            None => rest.push(r),
        }
    }
    listed.sort_by_key(|(pos, _)| *pos);
    let n = listed.len() as i32;
    for (i, (_, r)) in listed.into_iter().enumerate() {
        r.priority = i as i32;
    }
    rest.sort_by_key(|r| (r.priority, r.created_at));
    for (i, r) in rest.into_iter().enumerate() {
        r.priority = n + i as i32;
    }
    cfg.rules.sort_by_key(|r| (r.priority, r.created_at));
}

/// Rules in evaluation order with runtime fields from the latest service
/// snapshot (`None` = service not reachable → runtime fields left empty,
/// except the remembered last trigger time).
pub fn rules_with_runtime(cfg: &NetConfig, snap: Option<&ServiceSnapshot>, last: &HashMap<String, u64>) -> Vec<NetRule> {
    let mut rules = cfg.rules.clone();
    rules.sort_by_key(|r| (r.priority, r.created_at));
    for r in rules.iter_mut() {
        strip_runtime(r);
        if let Some(s) = snap {
            let act = s.active_rules.iter().find(|a| a.id == r.id);
            r.active = Some(act.is_some());
            r.active_apps = Some(act.map(|a| a.apps.clone()).unwrap_or_default());
            r.last_triggered_at = act.map(|a| a.since).or_else(|| last.get(&r.id).copied());
        } else {
            r.last_triggered_at = last.get(&r.id).copied();
        }
    }
    rules
}

// ------------------------------------------------------------------ settings

/// Merge a partial settings object into `cur` (unknown keys ignored,
/// probe interval clamped to 0 or 5…3600 s).
pub fn patch_settings(cur: &NetSettings, patch: &Value) -> NetSettings {
    let mut v = serde_json::to_value(cur).unwrap_or_else(|_| json!({}));
    if let (Some(base), Some(p)) = (v.as_object_mut(), patch.as_object()) {
        for (k, val) in p {
            if base.contains_key(k) && !val.is_null() {
                base.insert(k.clone(), val.clone());
            }
        }
    }
    let mut s: NetSettings = serde_json::from_value(v).unwrap_or_else(|_| cur.clone());
    if s.probe_interval_secs > 0 {
        s.probe_interval_secs = s.probe_interval_secs.clamp(5, 3600);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use devflow_netproto::{ActiveRule, Priority, RuleAction};

    fn policy(path: &str) -> AppPolicy {
        AppPolicy {
            app_id: String::new(),
            name: None,
            path: path.into(),
            blocked: false,
            limit_down: None,
            limit_up: None,
            adapter_id: None,
            fallback: true,
            priority: Priority::Normal,
            updated_at: 0,
        }
    }

    fn rule(id: &str, name: &str) -> NetRule {
        serde_json::from_value(json!({ "id": id, "name": name })).unwrap()
    }

    #[test]
    fn defaults_survive_missing_settings() {
        let c = from_value(None);
        assert!(c.settings.monitor_always);
        assert!(c.settings.reset_on_switch);
        assert_eq!(c.settings.probe_interval_secs, 30);
        let c = from_value(Some(json!({ "rev": 4, "policies": [] })));
        assert_eq!(c.rev, 4);
        assert_eq!(c.settings.probe_interval_secs, 30);
        let c = from_value(Some(json!({ "settings": { "probeIntervalSecs": 10 } })));
        assert_eq!(c.settings.probe_interval_secs, 10);
        assert!(c.settings.monitor_always);
        // garbage → defaults
        let c = from_value(Some(json!({ "policies": "nope" })));
        assert_eq!(c.settings.probe_interval_secs, 30);
    }

    #[test]
    fn policy_upsert_normalizes_and_replaces() {
        let mut c = from_value(None);
        let p = upsert_policy(&mut c, policy(r"C:\Program Files\Steam\Steam.exe"), 10).unwrap();
        assert_eq!(p.app_id, r"c:\program files\steam\steam.exe");
        assert_eq!(p.updated_at, 10);
        let mut p2 = policy(r"C:\Program Files\Steam\Steam.exe");
        p2.app_id = r"C:/Program Files/Steam/STEAM.exe".into();
        p2.blocked = true;
        p2.adapter_id = Some("  ".into());
        let p2 = upsert_policy(&mut c, p2, 20).unwrap();
        assert_eq!(c.policies.len(), 1);
        assert!(c.policies[0].blocked);
        assert_eq!(p2.adapter_id, None);
        assert!(upsert_policy(&mut c, policy("  "), 1).is_err());
        assert!(remove_policy(&mut c, r"C:\Program Files\Steam\Steam.exe"));
        assert!(c.policies.is_empty());
        assert!(!remove_policy(&mut c, "x"));
    }

    #[test]
    fn rule_save_assigns_id_priority_and_keeps_order_on_edit() {
        let mut c = from_value(None);
        let mut n = 0;
        let mut next = || {
            n += 1;
            format!("id{n}")
        };
        let a = save_rule(&mut c, rule("", "A"), 100, &mut next);
        let b = save_rule(&mut c, rule("", " B "), 200, &mut next);
        assert_eq!((a.id.as_str(), a.priority, a.created_at), ("id1", 0, 100));
        assert_eq!((b.id.as_str(), b.priority, b.name.as_str()), ("id2", 1, "B"));
        // edit keeps priority/createdAt, drops runtime fields
        let mut edit = b.clone();
        edit.priority = 99;
        edit.created_at = 0;
        edit.active = Some(true);
        edit.actions = vec![RuleAction::Block];
        let e = save_rule(&mut c, edit, 300, || unreachable!());
        assert_eq!((e.priority, e.created_at, e.active), (1, 200, None));
        assert_eq!(c.rules.len(), 2);
        assert_eq!(c.rules[1].actions, vec![RuleAction::Block]);
        // unknown id with a client-made id is a create that keeps the id
        let x = save_rule(&mut c, rule("client-id", ""), 400, || unreachable!());
        assert_eq!((x.id.as_str(), x.priority, x.name.as_str()), ("client-id", 2, "Untitled rule"));
        assert!(delete_rule(&mut c, "id1"));
        assert!(!delete_rule(&mut c, "id1"));
    }

    #[test]
    fn reorder() {
        let mut c = from_value(None);
        for (i, id) in ["a", "b", "c", "d"].iter().enumerate() {
            let mut r = rule(id, id);
            r.priority = i as i32;
            r.created_at = i as u64;
            c.rules.push(r);
        }
        reorder_rules(&mut c, &["c".into(), "a".into()]);
        let order: Vec<(&str, i32)> = c.rules.iter().map(|r| (r.id.as_str(), r.priority)).collect();
        assert_eq!(order, vec![("c", 0), ("a", 1), ("b", 2), ("d", 3)]);
        reorder_rules(&mut c, &["d".into(), "c".into(), "b".into(), "a".into(), "zzz".into()]);
        let ids: Vec<&str> = c.rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["d", "c", "b", "a"]);
    }

    #[test]
    fn runtime_fields() {
        let mut c = from_value(None);
        let mut r1 = rule("r1", "one");
        r1.priority = 1;
        let mut r0 = rule("r0", "zero");
        r0.priority = 0;
        c.rules = vec![r1, r0];
        let snap = ServiceSnapshot {
            active_rules: vec![ActiveRule { id: "r1".into(), apps: vec!["a.exe".into()], since: 77 }],
            ..Default::default()
        };
        let last: HashMap<String, u64> = [("r0".to_string(), 5u64)].into_iter().collect();
        let v = rules_with_runtime(&c, Some(&snap), &last);
        assert_eq!(v[0].id, "r0");
        assert_eq!((v[0].active, v[0].last_triggered_at), (Some(false), Some(5)));
        assert_eq!(v[1].active, Some(true));
        assert_eq!(v[1].active_apps.as_deref(), Some(&["a.exe".to_string()][..]));
        assert_eq!(v[1].last_triggered_at, Some(77));
        let v = rules_with_runtime(&c, None, &last);
        assert_eq!((v[0].active, v[0].last_triggered_at), (None, Some(5)));
        assert_eq!(v[1].active_apps, None);
    }

    #[test]
    fn settings_patch() {
        let cur = default_settings();
        let s = patch_settings(&cur, &json!({ "probeIntervalSecs": 2, "monitorAlways": false, "bogus": 1 }));
        assert_eq!(s.probe_interval_secs, 5);
        assert!(!s.monitor_always);
        assert!(s.reset_on_switch);
        let s = patch_settings(&cur, &json!({ "probeIntervalSecs": 0 }));
        assert_eq!(s.probe_interval_secs, 0);
        let s = patch_settings(&cur, &json!({ "probeIntervalSecs": "bad" }));
        assert_eq!(s, cur);
        let s = patch_settings(&cur, &Value::Null);
        assert_eq!(s, cur);
    }
}
