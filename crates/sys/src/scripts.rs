//! package.json scripts (port of `electron/lib/scripts.ts`).

use std::cmp::Ordering;
use std::path::Path;

use crate::framework::{js_truthy, read_package_json};
use crate::pkgmanager::{pm_run, resolve_package_manager};
use crate::types::ProjectScript;

/// Scripts hidden from the Scripts tab (they have dedicated buttons).
pub const HIDDEN_SCRIPTS: [&str; 4] = ["dev", "start", "build", "develop"];

fn is_hidden(name: &str) -> bool {
    HIDDEN_SCRIPTS.contains(&name)
}

/// `listProjectScripts(projectPath, includeHidden)` — every package.json
/// script with the command that runs it (`npm run lint`, `yarn lint`, …),
/// sorted by name like `String.prototype.localeCompare`. Hidden scripts
/// (dev/start/build/develop) are left out unless `include_hidden`. Empty when
/// package.json is missing or invalid.
pub fn list_project_scripts(project_path: &Path, include_hidden: bool) -> Vec<ProjectScript> {
    let Some(pkg) = read_package_json(project_path) else { return Vec::new() };
    let Some(scripts) = pkg.get("scripts").and_then(|s| s.as_object()) else { return Vec::new() };
    let pm = resolve_package_manager(project_path);
    let mut out: Vec<ProjectScript> = scripts
        .iter()
        .filter(|(name, _)| include_hidden || !is_hidden(name))
        .map(|(name, val)| ProjectScript {
            name: name.clone(),
            command: pm_run(pm, name),
            body: val.as_str().map(str::to_string),
            hidden: Some(is_hidden(name)),
        })
        .collect();
    out.sort_by(|a, b| locale_compare(&a.name, &b.name));
    out
}

/// `scriptCommand(projectPath, scriptName)` — the command that runs a script,
/// `None` when package.json or the (truthy) script is missing.
pub fn script_command(project_path: &Path, script_name: &str) -> Option<String> {
    let pkg = read_package_json(project_path)?;
    let script = pkg.get("scripts")?.get(script_name)?;
    if !js_truthy(script) {
        return None;
    }
    Some(pm_run(resolve_package_manager(project_path), script_name))
}

/// CLDR root collation order of ASCII punctuation/symbols (what ICU's
/// default `localeCompare` uses): all of these sort before digits, digits
/// before letters.
const SYMBOL_ORDER: &str = "_-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

fn primary_weight(c: char) -> u32 {
    if c.is_whitespace() {
        return 1;
    }
    if let Some(i) = SYMBOL_ORDER.find(c) {
        return 10 + i as u32;
    }
    if c.is_ascii_digit() {
        return 100 + (c as u32 - '0' as u32);
    }
    if c.is_ascii_alphabetic() {
        return 200 + (c.to_ascii_lowercase() as u32 - 'a' as u32);
    }
    // anything else: after ASCII letters, by lowercase code point
    1000 + c.to_lowercase().next().unwrap_or(c) as u32
}

/// Approximation of ICU root-locale `a.localeCompare(b)` for identifiers:
/// primary level (symbols < digits < letters, case-insensitive), then case
/// (lowercase first), then code points. Control characters are ignored.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    let keep = |c: &char| !c.is_control();
    let primary = |s: &str| s.chars().filter(keep).map(primary_weight).collect::<Vec<_>>();
    let tertiary = |s: &str| s.chars().filter(keep).map(|c| u8::from(c.is_uppercase())).collect::<Vec<_>>();
    primary(a).cmp(&primary(b)).then_with(|| tertiary(a).cmp(&tertiary(b))).then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn collation() {
        let mut v = vec!["test-e2e", "Build", "lint", "test_unit", "build:prod", "build", "test10", "test2", "a"];
        v.sort_by(|a, b| locale_compare(a, b));
        assert_eq!(v, ["a", "build", "Build", "build:prod", "lint", "test_unit", "test-e2e", "test10", "test2"]);
    }

    #[test]
    fn lists_and_resolves_scripts() {
        let d = std::env::temp_dir().join(format!("devflow-sys-scripts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        assert!(list_project_scripts(&d, true).is_empty());
        fs::write(
            d.join("package.json"),
            r#"{ "scripts": { "dev": "vite", "lint": "eslint .", "build": "vite build", "test": "", "Typecheck": "tsc" } }"#,
        )
        .unwrap();
        fs::write(d.join("pnpm-lock.yaml"), "").unwrap();
        let visible = list_project_scripts(&d, false);
        let names: Vec<_> = visible.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["lint", "test", "Typecheck"]);
        assert_eq!(visible[0].command, "pnpm run lint");
        assert_eq!(visible[0].hidden, Some(false));
        let all = list_project_scripts(&d, true);
        assert_eq!(all.len(), 5);
        assert_eq!(all.iter().find(|s| s.name == "dev").unwrap().hidden, Some(true));
        assert_eq!(script_command(&d, "build").as_deref(), Some("pnpm run build"));
        assert_eq!(script_command(&d, "test"), None);
        assert_eq!(script_command(&d, "missing"), None);
        let _ = fs::remove_dir_all(&d);
    }
}
