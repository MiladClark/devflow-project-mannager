//! Port of electron/lib/detect.ts — build a [`Project`] from a folder's package.json.

use std::path::Path;

use devflow_core::types::Project;
use devflow_sys::framework::{sniff_framework, PackageJsonLike};
use devflow_sys::node_version::detect_project_node_requirement;
use devflow_sys::pkgmanager::{pm_run, resolve_package_manager};
use devflow_sys::slug::sanitize_slug;
use serde_json::{Map, Value};

pub const ERR_NO_PACKAGE_JSON: &str = "No package.json found in the selected folder.";
pub const ERR_BAD_PACKAGE_JSON: &str = "package.json could not be parsed.";

/// `path.basename(dir)` — handles both Windows (`\`) and POSIX (`/`) separators.
pub fn basename(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_string()
}

/// `detectProject(dir)` — `Err(message)` for the TS `{ error }` result.
pub fn detect_project(dir: &str) -> Result<Project, String> {
    let dir_path = Path::new(dir);
    let pkg_path = dir_path.join("package.json");
    if !pkg_path.exists() {
        return Err(ERR_NO_PACKAGE_JSON.into());
    }
    // readFileSync(…, 'utf-8') decodes lossily; JSON.parse rejects a BOM, as serde_json does
    let parsed: Option<Value> = std::fs::read(&pkg_path)
        .ok()
        .and_then(|bytes| serde_json::from_str(&String::from_utf8_lossy(&bytes)).ok());
    let Some(pkg_value) = parsed else {
        return Err(ERR_BAD_PACKAGE_JSON.into());
    };
    let pkg = PackageJsonLike::from_value(&pkg_value);
    let sniff = sniff_framework(&pkg);

    let pm = resolve_package_manager(dir_path);
    // Strapi uses `develop` as its dev script
    let run_command = if pkg.has_script("dev") {
        pm_run(pm, "dev")
    } else if pkg.has_script("develop") {
        pm_run(pm, "develop")
    } else if pkg.has_script("start") {
        pm_run(pm, "start")
    } else {
        String::new()
    };
    let build_command = if pkg.has_script("build") { pm_run(pm, "build") } else { String::new() };
    let node_version = detect_project_node_requirement(dir_path).map(|r| r.value);
    let default_port = crate::inspect::detect_port(dir_path, Some(&pkg), &run_command)
        .map(|d| d.value)
        .unwrap_or(sniff.default_port);
    let compose_file = ["docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"]
        .iter()
        .find(|f| dir_path.join(f).is_file())
        .map(|f| f.to_string());
    let name = pkg.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| basename(dir));

    Ok(Project {
        id: devflow_core::new_id(),
        local_slug: Some(sanitize_slug(&name)),
        name,
        path: dir.to_string(),
        framework: sniff.framework.as_str().to_string(),
        frameworks: sniff.frameworks,
        run_command,
        build_command,
        output_dir: sniff.output_dir,
        preferred_port: None,
        default_port,
        env: Map::new(),
        created_at: devflow_core::now_ms(),
        package_manager: Some(pm.as_str().to_string()),
        auto_start: None,
        pinned_scripts: None,
        node_version,
        node_manager: None,
        compose_file,
        compose_profile: None,
        compose_auto_start: None,
        extra: Map::new(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    /// Fresh empty temp dir (removed by the caller via [`TempDir`]'s Drop).
    pub struct TempDir(pub PathBuf);
    impl TempDir {
        pub fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("devflow-projects-{tag}-{}", devflow_core::new_id()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
        pub fn str(&self) -> String {
            self.0.to_string_lossy().into_owned()
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn missing_and_invalid_package_json() {
        let t = TempDir::new("detect-missing");
        assert_eq!(detect_project(&t.str()).unwrap_err(), ERR_NO_PACKAGE_JSON);
        fs::write(t.path().join("package.json"), "{ not json").unwrap();
        assert_eq!(detect_project(&t.str()).unwrap_err(), ERR_BAD_PACKAGE_JSON);
        // JSON.parse rejects a UTF-8 BOM
        fs::write(t.path().join("package.json"), "\u{FEFF}{\"name\":\"x\"}").unwrap();
        assert_eq!(detect_project(&t.str()).unwrap_err(), ERR_BAD_PACKAGE_JSON);
    }

    #[test]
    fn next_project_with_pnpm() {
        let t = TempDir::new("detect-next");
        fs::write(
            t.path().join("package.json"),
            r#"{"name":"My Shop","scripts":{"dev":"next dev","build":"next build","start":"next start"},
               "dependencies":{"next":"14.0.0","react":"18.0.0"},"engines":{"node":">=18.17.0"}}"#,
        )
        .unwrap();
        fs::write(t.path().join("pnpm-lock.yaml"), "").unwrap();
        let p = detect_project(&t.str()).unwrap();
        assert_eq!(p.name, "My Shop");
        assert_eq!(p.path, t.str());
        assert_eq!(p.framework, "next");
        assert_eq!(p.package_manager.as_deref(), Some("pnpm"));
        assert_eq!(p.run_command, "pnpm run dev");
        assert_eq!(p.build_command, "pnpm run build");
        assert_eq!(p.node_version.as_deref(), Some("18"));
        assert_eq!(p.local_slug.as_deref(), Some("my-shop"));
        assert!(p.env.is_empty());
        assert!(p.created_at > 0);
        let v = serde_json::to_value(&p).unwrap();
        assert!(v.get("preferredPort").is_none());
        assert_eq!(v["packageManager"], "pnpm");
    }

    #[test]
    fn script_fallbacks_and_name_fallback() {
        let t = TempDir::new("detect-strapi");
        fs::write(t.path().join("package.json"), r#"{"scripts":{"develop":"strapi develop","start":"x"}}"#).unwrap();
        let p = detect_project(&t.str()).unwrap();
        assert_eq!(p.run_command, "npm run develop");
        assert_eq!(p.build_command, "");
        assert_eq!(p.name, basename(&t.str()));
        assert!(p.node_version.is_none());

        fs::write(t.path().join("package.json"), r#"{"name":"","scripts":{"start":"node ."}}"#).unwrap();
        fs::write(t.path().join("yarn.lock"), "").unwrap();
        let p = detect_project(&t.str()).unwrap();
        assert_eq!(p.run_command, "yarn start");
        assert_eq!(p.name, basename(&t.str()));

        fs::write(t.path().join("package.json"), r#"{"name":"lib"}"#).unwrap();
        assert_eq!(detect_project(&t.str()).unwrap().run_command, "");
    }

    #[test]
    fn basename_handles_separators() {
        assert_eq!(basename(r"C:\dev\app"), "app");
        assert_eq!(basename(r"C:\dev\app\"), "app");
        assert_eq!(basename("C:/dev/web"), "web");
    }
}
