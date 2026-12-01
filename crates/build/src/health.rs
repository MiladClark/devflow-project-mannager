//! Ready/Warning/Needs Attention/Blocked health report (port of `electron/lib/buildHealth.ts`).

use std::path::Path;

use devflow_sys::pkgmanager::command_exists;
use devflow_sys::PackageManager;

use crate::nodepath;
use crate::types::{BuildHealthIssue, BuildHealthStatus, RawBuildDetection};

fn issue(id: &str, status: BuildHealthStatus, title: String, detail: String, fix_hint: Option<String>) -> BuildHealthIssue {
    BuildHealthIssue { id: id.into(), status, title, detail, fix_hint }
}

/// Facts gathered outside the pure rules (tool probes + file checks).
#[derive(Debug, Clone, Copy)]
pub struct HealthProbe {
    pub node_ok: bool,
    /// `None` when the project uses npm (not probed).
    pub pm_ok: Option<bool>,
    pub deps_installed: bool,
    pub output_exists: bool,
}

/// `computeHealth(detection)` — probes `node --version` / `<pm> --version`
/// (8 s timeout each, like `execFile(..., { shell: true, timeout: 8000 })`).
pub async fn compute_health(detection: &RawBuildDetection) -> Vec<BuildHealthIssue> {
    let node_ok = command_exists("node").await;
    let pm_ok = if detection.package_manager != PackageManager::Npm {
        Some(command_exists(detection.package_manager.as_str()).await)
    } else {
        None
    };
    let dir = detection.project_path.clone();
    let output_dir = detection.output_dir.clone();
    let (deps_installed, output_exists) = tokio::task::spawn_blocking(move || {
        (
            Path::new(&nodepath::join(&dir, "node_modules")).exists(),
            Path::new(&nodepath::join(&dir, &output_dir)).exists(),
        )
    })
    .await
    .unwrap_or((false, false));
    health_issues(detection, HealthProbe { node_ok, pm_ok, deps_installed, output_exists })
}

/// The rules of `computeHealth`, given the probe results.
pub fn health_issues(detection: &RawBuildDetection, probe: HealthProbe) -> Vec<BuildHealthIssue> {
    use BuildHealthStatus::*;
    let mut issues = Vec::new();

    if detection.build_command.is_empty() {
        issues.push(issue(
            "no-build-script",
            Blocked,
            "No build script detected".into(),
            "This project has no \"build\" script in package.json.".into(),
            Some("Add a build script to package.json, e.g. \"build\": \"vite build\".".into()),
        ));
    }

    if !probe.node_ok {
        issues.push(issue(
            "node-missing",
            Blocked,
            "Node.js is not installed".into(),
            "Node.js is required to install dependencies and run the build command.".into(),
            Some("Install Node.js from App and Tools, then retry.".into()),
        ));
    }

    if detection.package_manager != PackageManager::Npm && probe.pm_ok == Some(false) {
        let pm = detection.package_manager.as_str();
        issues.push(issue(
            "pm-missing",
            Blocked,
            format!("{pm} is not installed"),
            format!("This project uses {pm}, but it isn't installed."),
            Some(format!("Install {pm} from App and Tools, then retry.")),
        ));
    }

    if !probe.deps_installed {
        issues.push(issue(
            "deps-missing",
            Warning,
            "Dependencies are not installed".into(),
            "node_modules was not found. Build & Setup can install them automatically before building.".into(),
            Some("Enable \"Install dependencies before build\" in Build Configuration.".into()),
        ));
    }

    if !detection.has_icon_asset {
        issues.push(issue(
            "no-icon",
            Warning,
            "No custom app icon was found".into(),
            "A default icon will be used for the packaged application and installer.".into(),
            Some("Add an icon under build/icon.ico, public/icon.png, or assets/icon.png.".into()),
        ));
    }

    if !probe.output_exists {
        issues.push(issue(
            "output-missing",
            Warning,
            "Build output directory is missing".into(),
            format!("\"{}\" does not exist yet — it will be created by the build.", detection.output_dir),
            None,
        ));
    }

    if detection.is_electron && detection.electron_version.as_deref().is_none_or(str::is_empty) {
        issues.push(issue(
            "electron-version-unknown",
            NeedsAttention,
            "Could not determine the Electron version".into(),
            "Electron was detected but no version could be read from package.json dependencies.".into(),
            Some("Ensure \"electron\" is listed in dependencies or devDependencies with a version.".into()),
        ));
    }

    if issues.is_empty() {
        issues.push(issue(
            "ready",
            Ready,
            "Build scripts and dependencies are correctly configured".into(),
            "This project looks ready to build.".into(),
            None,
        ));
    }

    issues
}

/// `worstHealthStatus(issues)` — for the summary badge.
pub fn worst_health_status(issues: &[BuildHealthIssue]) -> BuildHealthStatus {
    use BuildHealthStatus::*;
    for s in [Blocked, NeedsAttention, Warning, Ready] {
        if issues.iter().any(|i| i.status == s) {
            return s;
        }
    }
    Ready
}

#[cfg(test)]
mod tests {
    use super::*;
    use devflow_sys::Framework;

    fn detection() -> RawBuildDetection {
        RawBuildDetection {
            project_path: "D:\\p".into(),
            app_name: "p".into(),
            package_name: "p".into(),
            version: "1.0.0".into(),
            framework: Framework::Vite,
            frameworks: vec!["Vite".into()],
            package_manager: PackageManager::Npm,
            node_version: None,
            build_command: "npm run build".into(),
            dev_command: "npm run dev".into(),
            output_dir: "dist".into(),
            is_electron: false,
            electron_version: None,
            has_icon_asset: true,
            icon_path: Some("D:\\p\\build\\icon.ico".into()),
            existing_builder_config: None,
        }
    }

    const ALL_OK: HealthProbe = HealthProbe { node_ok: true, pm_ok: None, deps_installed: true, output_exists: true };

    #[test]
    fn ready_when_nothing_is_wrong() {
        let issues = health_issues(&detection(), ALL_OK);
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].id, "ready");
        assert_eq!(issues[0].fix_hint, None);
        assert_eq!(worst_health_status(&issues), BuildHealthStatus::Ready);
        let v = serde_json::to_value(&issues[0]).unwrap();
        assert!(v.get("fixHint").is_none());
        assert_eq!(v["status"], "ready");
    }

    #[test]
    fn every_issue_in_order() {
        let mut d = detection();
        d.build_command.clear();
        d.package_manager = PackageManager::Pnpm;
        d.has_icon_asset = false;
        d.is_electron = true;
        let issues = health_issues(&d, HealthProbe { node_ok: false, pm_ok: Some(false), deps_installed: false, output_exists: false });
        let ids: Vec<&str> = issues.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(
            ids,
            ["no-build-script", "node-missing", "pm-missing", "deps-missing", "no-icon", "output-missing", "electron-version-unknown"]
        );
        assert_eq!(issues[2].title, "pnpm is not installed");
        assert_eq!(issues[2].detail, "This project uses pnpm, but it isn't installed.");
        assert_eq!(issues[5].detail, "\"dist\" does not exist yet — it will be created by the build.");
        assert_eq!(worst_health_status(&issues), BuildHealthStatus::Blocked);
        let v = serde_json::to_value(&issues[6]).unwrap();
        assert_eq!(v["status"], "needs-attention");
    }

    #[test]
    fn worst_status_ordering() {
        let mut d = detection();
        d.is_electron = true;
        let issues = health_issues(&d, HealthProbe { deps_installed: false, ..ALL_OK });
        assert_eq!(worst_health_status(&issues), BuildHealthStatus::NeedsAttention);
        let issues = health_issues(&detection(), HealthProbe { output_exists: false, ..ALL_OK });
        assert_eq!(worst_health_status(&issues), BuildHealthStatus::Warning);
        assert_eq!(worst_health_status(&[]), BuildHealthStatus::Ready);
    }
}
