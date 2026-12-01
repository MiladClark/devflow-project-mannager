//! Package-manager resolution and run/build preflight (port of
//! `electron/lib/pkgmanager.ts`).

use std::path::Path;

use devflow_core::types::Project;

use crate::framework::read_package_json;
use crate::pm_adapter::{install_dependencies_command, render_command, run_script_command};
use crate::tools::run;
use crate::types::{BuildIssue, BuildIssueKind, PackageManager};

/// `resolvePackageManager(dir)` — the manager a project uses. The corepack
/// `packageManager` field (`"pnpm@9.1.0"`) wins; then lockfiles
/// (`bun.lockb`/`bun.lock` → bun, `pnpm-lock.yaml` → pnpm, `yarn.lock` →
/// yarn); otherwise npm.
pub fn resolve_package_manager(dir: &Path) -> PackageManager {
    if let Some(pm) = read_package_json(dir).as_ref().and_then(|v| v.get("packageManager")).and_then(|v| v.as_str()) {
        for candidate in [PackageManager::Pnpm, PackageManager::Yarn, PackageManager::Bun, PackageManager::Npm] {
            if pm.starts_with(candidate.as_str()) {
                return candidate;
            }
        }
    }
    if dir.join("bun.lockb").exists() || dir.join("bun.lock").exists() {
        return PackageManager::Bun;
    }
    if dir.join("pnpm-lock.yaml").exists() {
        return PackageManager::Pnpm;
    }
    if dir.join("yarn.lock").exists() {
        return PackageManager::Yarn;
    }
    PackageManager::Npm
}

/// `pmRun(pm, script)` — shell string that runs a package.json script
/// (`npm run dev`, `yarn dev`, …).
pub fn pm_run(pm: PackageManager, script: &str) -> String {
    render_command(&run_script_command(pm, script))
}

/// `pmInstall(pm)` — `"<pm> install"`.
pub fn pm_install(pm: PackageManager) -> String {
    render_command(&install_dependencies_command(pm))
}

/// Apps & Tools id for installing a package manager, if it isn't bundled with
/// Node (`None` for npm).
pub fn pm_tool_id(pm: PackageManager) -> Option<&'static str> {
    match pm {
        PackageManager::Npm => None,
        other => Some(other.as_str()),
    }
}

/// `commandExists(cmd)` — `cmd --version` exits 0 (via [`crate::tools::run`]).
pub async fn command_exists(cmd: &str) -> bool {
    run(cmd, &["--version"]).await.ok()
}

/// `preflight(project, needBuildScript)` — check everything needed before
/// running a build/dev command. Returns the first blocking issue with a
/// suggested fix, or `None` when the project is ready.
pub async fn preflight(project: &Project, need_build_script: bool) -> Option<BuildIssue> {
    let dir = Path::new(&project.path);
    if !dir.exists() {
        return Some(BuildIssue {
            kind: BuildIssueKind::PathMissing,
            message: format!(
                "Project folder not found: {}. Re-import the project or choose its new location in DevFlow.",
                project.path
            ),
            package_manager: None,
            can_install_deps: None,
            tool_id: None,
        });
    }

    // 1. Node must be present for any JS project
    if !command_exists("node").await {
        return Some(BuildIssue {
            kind: BuildIssueKind::NodeMissing,
            message: "Node.js is not installed. Install it to run or build JavaScript projects.".into(),
            package_manager: None,
            can_install_deps: None,
            tool_id: Some("node".into()),
        });
    }

    let pm = resolve_package_manager(dir);

    // 2. The required package manager must be available
    if pm != PackageManager::Npm && !command_exists(pm.as_str()).await {
        return Some(BuildIssue {
            kind: BuildIssueKind::PmMissing,
            message: format!("This project uses {pm}, but {pm} is not installed."),
            package_manager: Some(pm),
            can_install_deps: None,
            tool_id: pm_tool_id(pm).map(str::to_string),
        });
    }

    // 3. Dependencies must be installed
    if !dir.join("node_modules").exists() {
        return Some(BuildIssue {
            kind: BuildIssueKind::DepsMissing,
            message: format!("Dependencies are not installed. Run \"{}\" first.", pm_install(pm)),
            package_manager: Some(pm),
            can_install_deps: Some(true),
            tool_id: None,
        });
    }

    // 4. A build script must exist when building
    if need_build_script && project.build_command.is_empty() {
        return Some(BuildIssue {
            kind: BuildIssueKind::NoBuildScript,
            message: "This project has no build script in package.json.".into(),
            package_manager: None,
            can_install_deps: None,
            tool_id: None,
        });
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("devflow-sys-pm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn resolve_from_field_and_lockfiles() {
        let d = tmp("resolve");
        assert_eq!(resolve_package_manager(&d), PackageManager::Npm);
        fs::write(d.join("yarn.lock"), "").unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Yarn);
        fs::write(d.join("pnpm-lock.yaml"), "").unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Pnpm);
        fs::write(d.join("bun.lock"), "").unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Bun);
        fs::write(d.join("package.json"), r#"{ "packageManager": "yarn@4.1.0" }"#).unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Yarn);
        fs::write(d.join("package.json"), r#"{ "packageManager": "npm@10" }"#).unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Npm);
        fs::write(d.join("package.json"), r#"{ "packageManager": "deno" }"#).unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Bun);
        fs::write(d.join("package.json"), "not json").unwrap();
        assert_eq!(resolve_package_manager(&d), PackageManager::Bun);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn commands() {
        assert_eq!(pm_run(PackageManager::Npm, "dev"), "npm run dev");
        assert_eq!(pm_run(PackageManager::Yarn, "build"), "yarn build");
        assert_eq!(pm_run(PackageManager::Pnpm, "lint:fix"), "pnpm run lint:fix");
        assert_eq!(pm_install(PackageManager::Bun), "bun install");
        assert_eq!(pm_tool_id(PackageManager::Npm), None);
        assert_eq!(pm_tool_id(PackageManager::Bun), Some("bun"));
    }
}
