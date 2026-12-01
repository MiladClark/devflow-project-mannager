//! Fast buildability check for the Projects table (port of `electron/lib/buildEligibility.ts`).
//! No spawned processes and no exclusion walk — cheap enough for every row.

use std::path::Path;

use devflow_sys::Framework;
use serde_json::{Map, Value};

use crate::detect::detect_build_project;
use crate::nodepath;
use crate::targets::resolve_targets;
use crate::types::{BuildEligibility, BuildEligibilityStatus};

/// `checkEligibility(projectPath)` (reads `lastBuildAt` from the store).
pub fn check_eligibility(project_path: &str) -> BuildEligibility {
    eligibility_with(project_path, devflow_core::store::last_build_at)
}

/// `checkEligibilityMany(projectPaths)` → `Record<path, BuildEligibility>`.
pub fn check_eligibility_many(project_paths: &[String]) -> Map<String, Value> {
    let mut out = Map::new();
    for p in project_paths {
        out.insert(p.clone(), serde_json::to_value(check_eligibility(p)).unwrap_or(Value::Null));
    }
    out
}

/// `checkEligibility` with an injectable `lastBuildAt` lookup.
pub fn eligibility_with(project_path: &str, last_build_at: impl Fn(&str) -> Option<u64>) -> BuildEligibility {
    let raw = match detect_build_project(project_path) {
        Ok(raw) => raw,
        Err(error) => {
            return BuildEligibility {
                status: BuildEligibilityStatus::NotBuildable,
                status_label: "Not Buildable".into(),
                framework: Framework::Unknown,
                version: None,
                package_manager: None,
                supported_targets: vec![],
                reason: Some(error),
                detail: None,
                fix: None,
                last_build_at: None,
            }
        }
    };

    let (supported, _) = resolve_targets(&raw);
    let base = BuildEligibility {
        status: BuildEligibilityStatus::Ready,
        status_label: "Ready to Build".into(),
        framework: raw.framework,
        version: Some(raw.version.clone()),
        package_manager: Some(raw.package_manager),
        supported_targets: supported.clone(),
        reason: None,
        detail: None,
        fix: None,
        last_build_at: last_build_at(project_path),
    };

    if raw.build_command.is_empty() {
        return BuildEligibility {
            status: BuildEligibilityStatus::ConfigMissing,
            status_label: "Build Configuration Missing".into(),
            reason: Some("No supported build command was found in package.json.".into()),
            detail: Some("The project contains a package.json file, but it does not include a \"build\" script and no supported framework configuration could be detected.".into()),
            fix: Some("Add a valid build script, such as \"build\": \"vite build\", or select/configure a supported framework in DevFlow.".into()),
            ..base
        };
    }

    if supported.is_empty() {
        return BuildEligibility {
            status: BuildEligibilityStatus::NotBuildable,
            status_label: "Not Buildable".into(),
            reason: Some("No supported build target was detected for this project.".into()),
            detail: Some("This project does not match any framework or packaging configuration Build & Setup currently supports.".into()),
            fix: Some("Open Build & Setup for details on what was detected, or add a recognized framework configuration.".into()),
            ..base
        };
    }

    let deps_installed = Path::new(&nodepath::join(project_path, "node_modules")).exists();
    if !deps_installed {
        return BuildEligibility {
            status: BuildEligibilityStatus::NeedsAttention,
            status_label: "Needs Attention".into(),
            reason: Some("Dependencies are not installed.".into()),
            detail: Some("node_modules was not found. Build & Setup can install them automatically before building.".into()),
            fix: Some("Enable \"Install dependencies before build\" in Build Configuration, or run install first.".into()),
            ..base
        };
    }

    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use crate::types::BuildTargetId;
    use devflow_sys::PackageManager;
    use serde_json::json;

    fn none(_: &str) -> Option<u64> {
        None
    }

    #[test]
    fn missing_project_is_not_buildable() {
        let t = TempDir::new("elig-missing");
        let e = eligibility_with(&t.path_str(), none);
        assert_eq!(e.status, BuildEligibilityStatus::NotBuildable);
        assert_eq!(e.status_label, "Not Buildable");
        assert_eq!(e.framework, Framework::Unknown);
        assert!(e.supported_targets.is_empty());
        assert_eq!(e.reason.as_deref(), Some("No package.json found in the selected folder. Build & Setup needs a Node-based project."));
        let v = serde_json::to_value(&e).unwrap();
        assert_eq!(v["status"], "not-buildable");
        assert!(v.get("version").is_none());
        assert!(v.get("lastBuildAt").is_none());
    }

    #[test]
    fn config_missing_without_build_script() {
        let t = TempDir::new("elig-nobuild");
        t.write("package.json", &json!({ "version": "1.2.3", "dependencies": { "react": "18" } }).to_string());
        let e = eligibility_with(&t.path_str(), |_| Some(42));
        assert_eq!(e.status, BuildEligibilityStatus::ConfigMissing);
        assert_eq!(e.status_label, "Build Configuration Missing");
        assert_eq!(e.version.as_deref(), Some("1.2.3"));
        assert_eq!(e.package_manager, Some(PackageManager::Npm));
        assert_eq!(e.last_build_at, Some(42));
        assert_eq!(e.supported_targets, vec![BuildTargetId::StaticBuild, BuildTargetId::ZipArchive]);
        assert_eq!(serde_json::to_value(&e).unwrap()["status"], "config-missing");
    }

    #[test]
    fn unknown_framework_with_build_script_is_not_buildable() {
        let t = TempDir::new("elig-unknown");
        t.write("package.json", &json!({ "scripts": { "build": "make" } }).to_string());
        let e = eligibility_with(&t.path_str(), none);
        assert_eq!(e.status, BuildEligibilityStatus::NotBuildable);
        assert_eq!(e.reason.as_deref(), Some("No supported build target was detected for this project."));
    }

    #[test]
    fn needs_attention_then_ready() {
        let t = TempDir::new("elig-ready");
        t.write("package.json", &json!({ "scripts": { "build": "vite build" }, "devDependencies": { "vite": "5" } }).to_string());
        let e = eligibility_with(&t.path_str(), none);
        assert_eq!(e.status, BuildEligibilityStatus::NeedsAttention);
        assert_eq!(e.reason.as_deref(), Some("Dependencies are not installed."));
        assert_eq!(serde_json::to_value(&e).unwrap()["status"], "needs-attention");
        t.mkdir("node_modules");
        let e = eligibility_with(&t.path_str(), none);
        assert_eq!(e.status, BuildEligibilityStatus::Ready);
        assert_eq!(e.status_label, "Ready to Build");
        assert_eq!(e.reason, None);
        assert_eq!(e.framework, Framework::Vite);
    }
}
