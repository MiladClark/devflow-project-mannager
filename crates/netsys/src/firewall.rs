//! Firewall rules named `"{FIREWALL_RULE_PREFIX} - <exe path>"` (in + out).

use std::time::Duration;

use devflow_netproto::FIREWALL_RULE_PREFIX;

use crate::cmd;
use crate::parse;

const RULES_KEY: &str = r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";

pub fn rule_name(app_path: &str) -> String {
    format!("{FIREWALL_RULE_PREFIX} - {}", app_path.trim())
}

/// Names of every DevFlow rule (deduplicated, in + out share a name).
fn our_rule_names() -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    // the local rule store is readable by normal users and far faster than netsh
    if let Some(values) = crate::registry::string_values(crate::registry::HKEY_LOCAL_MACHINE, RULES_KEY) {
        for (_, v) in values {
            if let (Some(name), _) = parse::parse_fw_rule_value(&v) {
                if name.starts_with(FIREWALL_RULE_PREFIX) && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
                    names.push(name);
                }
            }
        }
        return names;
    }
    let out = cmd::run("netsh", &["advfirewall", "firewall", "show", "rule", "name=all"], Duration::from_secs(30));
    for name in parse::parse_netsh_rule_names(&out.stdout) {
        if name.starts_with(FIREWALL_RULE_PREFIX) && !names.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            names.push(name);
        }
    }
    names
}

fn delete_rule(name: &str) -> cmd::CmdOutput {
    let args = vec![
        "advfirewall".to_string(),
        "firewall".to_string(),
        "delete".to_string(),
        "rule".to_string(),
        format!("name={}", cmd::netsh_quote(name)),
    ];
    cmd::run_raw("netsh", &args, Duration::from_secs(20))
}

fn add_rule(name: &str, dir: &str, program: &str) -> cmd::CmdOutput {
    let args = vec![
        "advfirewall".to_string(),
        "firewall".to_string(),
        "add".to_string(),
        "rule".to_string(),
        format!("name={}", cmd::netsh_quote(name)),
        format!("dir={dir}"),
        "action=block".to_string(),
        format!("program={}", cmd::netsh_quote(program)),
        "enable=yes".to_string(),
        "profile=any".to_string(),
    ];
    cmd::run_raw("netsh", &args, Duration::from_secs(20))
}

fn has_rule(name: &str) -> bool {
    our_rule_names().iter().any(|n| n.eq_ignore_ascii_case(name))
}

/// (admin) Block or unblock all traffic for an executable.
pub fn set_app_blocked(app_path: &str, blocked: bool) -> Result<(), String> {
    let path = app_path.trim();
    if path.is_empty() || path.eq_ignore_ascii_case("system") {
        return Err("Only applications with an executable path can be blocked.".into());
    }
    let name = rule_name(path);
    // idempotent: always start from no rule
    let del = delete_rule(&name);
    if !blocked {
        if del.ok() || !has_rule(&name) {
            return Ok(());
        }
        return Err(format!("Could not remove the firewall rule: {}", del.combined()));
    }
    for dir in ["out", "in"] {
        let out = add_rule(&name, dir, path);
        if !out.ok() {
            let msg = out.combined();
            let _ = delete_rule(&name);
            return Err(if msg.is_empty() { "netsh could not add the firewall rule.".into() } else { msg });
        }
    }
    Ok(())
}

/// Executable paths that currently have a DevFlow block rule.
pub fn blocked_apps() -> Vec<String> {
    let mut apps: Vec<String> = Vec::new();
    for name in our_rule_names() {
        if let Some(p) = parse::app_from_rule_name(&name, FIREWALL_RULE_PREFIX) {
            if !apps.iter().any(|a| a.eq_ignore_ascii_case(&p)) {
                apps.push(p);
            }
        }
    }
    apps
}

/// (admin) Remove every DevFlow block rule.
pub fn clear_all() -> Result<(), String> {
    let mut errors = Vec::new();
    for name in our_rule_names() {
        let out = delete_rule(&name);
        if !out.ok() {
            errors.push(format!("{name}: {}", out.combined()));
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}
