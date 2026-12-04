//! Port of `src/shared/entitlements-map.ts`: server entitlement keys → the
//! limits the client enforces. `Number.POSITIVE_INFINITY` becomes
//! [`UNLIMITED`]. Values are kept as raw JSON so the JS coercion rules
//! (`=== 'true'`, `Number(raw)`, `!raw`) can be reproduced exactly.

use devflow_core::types::{Entitlements, UNLIMITED};
use serde_json::{Map, Value};

use crate::util::{js_number, js_truthy};

pub fn free_limits() -> Entitlements {
    Entitlements::free()
}

/// The old browse-only guest limits (the trial replaced guest mode).
#[allow(dead_code)]
pub fn guest_limits() -> Entitlements {
    Entitlements::guest()
}

/// JS number → enforced u32 count (Infinity/huge → UNLIMITED, negatives → 0).
fn to_count(n: f64) -> u32 {
    if n.is_nan() || n <= 0.0 {
        0
    } else if !n.is_finite() || n >= UNLIMITED as f64 {
        UNLIMITED
    } else {
        // `count >= max` with a fractional max behaves like ceil(max)
        n.ceil() as u32
    }
}

/// `parseCount(raw, fallback)` → (max, unlimited)
fn parse_count(raw: Option<&Value>, fallback: u32) -> (u32, bool) {
    let Some(raw) = raw else { return (fallback, false) };
    if !js_truthy(raw) || raw.as_str() == Some("false") || raw.as_str() == Some("0") {
        return (fallback, false);
    }
    if raw.as_str() == Some("unlimited") {
        return (UNLIMITED, true);
    }
    let n = js_number(raw);
    if n.is_finite() && n > 0.0 {
        return (to_count(n), false);
    }
    (fallback, false)
}

fn is_true(e: &Map<String, Value>, key: &str) -> bool {
    e.get(key).and_then(Value::as_str) == Some("true")
}

/// `mapEntitlements(entitlements, plan)` — all bool entitlements are opt-in
/// (must be exactly the string `'true'`).
pub fn map_entitlements(entitlements: Option<&Value>, plan: &str) -> Entitlements {
    let empty = Map::new();
    let e = entitlements.and_then(Value::as_object).unwrap_or(&empty);
    let free = free_limits();

    // `e.max_projects ?? '3'`
    let raw_projects = e.get("max_projects").filter(|v| !v.is_null());
    let max_projects = match raw_projects {
        None => 3,
        Some(v) if v.as_str() == Some("unlimited") => UNLIMITED,
        Some(v) => {
            // `Number(rawProjects) || FREE_LIMITS.maxProjects`
            let n = js_number(v);
            if n.is_nan() || n == 0.0 {
                free.max_projects
            } else {
                to_count(n)
            }
        }
    };
    let (max_terminal_sessions, unlimited_terminals) = parse_count(e.get("terminal_sessions"), 1);
    let (max_devices, unlimited_devices) = parse_count(e.get("max_devices"), 1);

    Entitlements {
        plan: plan.to_string(),
        max_projects,
        max_devices,
        unlimited_devices,
        premium_templates: is_true(e, "premium_templates"),
        custom_themes: is_true(e, "custom_themes"),
        health_audit: is_true(e, "health_audit"),
        max_terminal_sessions,
        unlimited_terminals,
        auto_start_projects: is_true(e, "auto_start_projects"),
        cloud_backup: is_true(e, "cloud_backup"),
        export_import: is_true(e, "export_import"),
        analytics: is_true(e, "analytics"),
        team_mode: is_true(e, "team_mode"),
        shared_templates: is_true(e, "shared_templates"),
        api_access: is_true(e, "api_access"),
        webhooks: is_true(e, "webhooks"),
        beta_channel: is_true(e, "beta_channel"),
        // NOTE: requires the devtune-website entitlements map to add a `build_setup` key
        build_and_setup: is_true(e, "build_setup"),
        data_explorer: is_true(e, "data_explorer"),
        containers: is_true(e, "containers"),
        remote_servers: is_true(e, "remote_servers"),
        network_control: is_true(e, "network_control"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn empty_entitlements_are_free_like() {
        let e = map_entitlements(None, "pro");
        assert_eq!(e.plan, "pro");
        assert_eq!(e.max_projects, 3);
        assert_eq!(e.max_devices, 1);
        assert!(!e.unlimited_devices);
        assert_eq!(e.max_terminal_sessions, 1);
        assert!(!e.premium_templates && !e.build_and_setup && !e.beta_channel);
    }

    #[test]
    fn unlimited_and_numbers() {
        let raw = json!({
            "max_projects": "unlimited",
            "terminal_sessions": "unlimited",
            "max_devices": "5",
            "premium_templates": "true",
            "custom_themes": "TRUE",
            "beta_channel": true,
            "build_setup": "true",
        });
        let e = map_entitlements(Some(&raw), "team");
        assert_eq!(e.max_projects, UNLIMITED);
        assert_eq!(e.max_terminal_sessions, UNLIMITED);
        assert!(e.unlimited_terminals);
        assert_eq!(e.max_devices, 5);
        assert!(!e.unlimited_devices);
        assert!(e.premium_templates);
        assert!(!e.custom_themes, "only the exact string 'true' unlocks");
        assert!(!e.beta_channel, "boolean true !== 'true'");
        assert!(e.build_and_setup);
    }

    #[test]
    fn count_fallbacks() {
        let raw = json!({
            "max_projects": "abc",
            "terminal_sessions": "0",
            "max_devices": "false",
        });
        let e = map_entitlements(Some(&raw), "pro");
        assert_eq!(e.max_projects, 3, "NaN || 3");
        assert_eq!(e.max_terminal_sessions, 1);
        assert_eq!(e.max_devices, 1);

        let raw = json!({ "max_projects": "0", "terminal_sessions": "-2", "max_devices": "" });
        let e = map_entitlements(Some(&raw), "pro");
        assert_eq!(e.max_projects, 3, "0 || 3");
        assert_eq!(e.max_terminal_sessions, 1);
        assert_eq!(e.max_devices, 1);

        let raw = json!({ "max_projects": 10, "terminal_sessions": " 4 ", "max_devices": "Infinity" });
        let e = map_entitlements(Some(&raw), "pro");
        assert_eq!(e.max_projects, 10);
        assert_eq!(e.max_terminal_sessions, 4);
        // Number('Infinity') is not finite → fallback
        assert_eq!(e.max_devices, 1);

        let raw = json!({ "max_projects": "Infinity", "max_projects_unused": null });
        assert_eq!(map_entitlements(Some(&raw), "pro").max_projects, UNLIMITED);
        let raw = json!({ "max_projects": null });
        assert_eq!(map_entitlements(Some(&raw), "pro").max_projects, 3);
    }

    #[test]
    fn guest_and_free() {
        assert_eq!(guest_limits().plan, "guest");
        assert_eq!(guest_limits().max_projects, 0);
        assert_eq!(free_limits().max_projects, 3);
    }
}
