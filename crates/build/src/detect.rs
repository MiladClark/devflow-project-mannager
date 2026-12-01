//! Project detection (port of `electron/lib/buildDetect.ts`).

use std::path::Path;
use std::sync::OnceLock;

use devflow_sys::framework::{js_truthy, sniff_framework, PackageJsonLike};
use devflow_sys::node_version::parse_engines_node;
use devflow_sys::pkgmanager::{pm_run, resolve_package_manager};
use devflow_sys::Framework;
use regex::Regex;
use serde_json::Value;

use crate::nodepath;
use crate::types::{ExistingBuilderConfig, RawBuildDetection};

const ICON_CANDIDATES: [&str; 9] = [
    "build/icon.ico",
    "build/icon.png",
    "public/icon.png",
    "public/icon.ico",
    "assets/icon.png",
    "assets/icon.ico",
    "icons/icon.png",
    "resources/icon.ico",
    "resources/icon.png",
];

fn exists(p: &str) -> bool {
    Path::new(p).exists()
}

fn find_icon(dir: &str) -> Option<String> {
    ICON_CANDIDATES.iter().map(|rel| nodepath::join(dir, rel)).find(|abs| exists(abs))
}

fn detect_existing_builder_config(dir: &str, pkg: &Value) -> Option<ExistingBuilderConfig> {
    if exists(&nodepath::join(dir, "electron-builder.yml")) || exists(&nodepath::join(dir, "electron-builder.yaml")) {
        return Some(ExistingBuilderConfig::Yaml);
    }
    if exists(&nodepath::join(dir, "electron-builder.json")) || exists(&nodepath::join(dir, "electron-builder.json5")) {
        return Some(ExistingBuilderConfig::Json);
    }
    if pkg.get("build").is_some_and(js_truthy) {
        return Some(ExistingBuilderConfig::PackageJson);
    }
    None
}

/// `pkg.dependencies?.electron ?? pkg.devDependencies?.electron` → first
/// `\d+(\.\d+)?(\.\d+)?` match, else the raw spec.
pub fn parse_electron_version(pkg: &PackageJsonLike) -> Option<String> {
    let raw = pkg
        .dependencies
        .get("electron")
        .filter(|v| !v.is_null())
        .or_else(|| pkg.dev_dependencies.get("electron"))
        .filter(|v| js_truthy(v))?;
    let raw = raw.as_str()?;
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\d+(\.\d+)?(\.\d+)?").expect("valid regex"));
    Some(re.find(raw).map(|m| m.as_str().to_string()).unwrap_or_else(|| raw.to_string()))
}

fn resolve_output_dir(dir: &str, is_electron: bool, sniffed_output_dir: &str, pkg: &Value) -> String {
    if is_electron {
        if let Some(out) = pkg
            .get("build")
            .and_then(|b| b.get("directories"))
            .and_then(|d| d.get("output"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            return out.to_string();
        }
    }
    // prefer a directory that already exists from a prior build, else the sniffed guess
    let candidates: Vec<&str> = if is_electron {
        vec![sniffed_output_dir, "release", "out", "dist"]
    } else {
        vec![sniffed_output_dir, "dist", "build", ".next", "out"]
    };
    for c in candidates {
        if exists(&nodepath::join(dir, c)) {
            return c.to_string();
        }
    }
    sniffed_output_dir.to_string()
}

/// `path.basename(dir).toLowerCase().replace(/[^a-z0-9._-]/g, '-')` (one dash
/// per UTF-16 code unit, like JS).
pub fn fallback_package_name(dir: &str) -> String {
    let mut out = String::new();
    for c in nodepath::basename(dir).to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-' {
            out.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                out.push('-');
            }
        }
    }
    out
}

/// `detectBuildProject(dir)` → detection or `Err(error message)`.
pub fn detect_build_project(dir: &str) -> Result<RawBuildDetection, String> {
    if !exists(dir) {
        return Err(format!("Folder not found: {dir}"));
    }
    let pkg_path = nodepath::join(dir, "package.json");
    if !exists(&pkg_path) {
        return Err("No package.json found in the selected folder. Build & Setup needs a Node-based project.".into());
    }
    let pkg: Value = std::fs::read_to_string(&pkg_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| "package.json could not be parsed.".to_string())?;
    let like = PackageJsonLike::from_value(&pkg);

    let sniff = sniff_framework(&like);
    let is_electron = sniff.framework == Framework::Electron;
    let pm = resolve_package_manager(Path::new(dir));
    let dev_command = if like.has_script("dev") {
        pm_run(pm, "dev")
    } else if like.has_script("develop") {
        pm_run(pm, "develop")
    } else if like.has_script("start") {
        pm_run(pm, "start")
    } else {
        String::new()
    };
    let build_command = if like.has_script("build") { pm_run(pm, "build") } else { String::new() };
    let output_dir = resolve_output_dir(dir, is_electron, &sniff.output_dir, &pkg);
    let icon_path = find_icon(dir);
    let name = like.name.clone().filter(|n| !n.is_empty());

    Ok(RawBuildDetection {
        project_path: dir.to_string(),
        app_name: name.clone().unwrap_or_else(|| nodepath::basename(dir)),
        package_name: name.unwrap_or_else(|| fallback_package_name(dir)),
        version: pkg
            .get("version")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or("0.1.0")
            .to_string(),
        framework: sniff.framework,
        frameworks: sniff.frameworks,
        package_manager: pm,
        node_version: parse_engines_node(Path::new(dir)),
        build_command,
        dev_command,
        output_dir,
        is_electron,
        electron_version: if is_electron { parse_electron_version(&like) } else { None },
        has_icon_asset: icon_path.is_some(),
        icon_path,
        existing_builder_config: detect_existing_builder_config(dir, &pkg),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;
    use devflow_sys::PackageManager;
    use serde_json::json;

    #[test]
    fn missing_folder_and_package_json() {
        let t = TempDir::new("detect-missing");
        let gone = t.path_str() + "\\nope";
        assert_eq!(detect_build_project(&gone).unwrap_err(), format!("Folder not found: {gone}"));
        assert_eq!(
            detect_build_project(&t.path_str()).unwrap_err(),
            "No package.json found in the selected folder. Build & Setup needs a Node-based project."
        );
        t.write("package.json", "{ not json");
        assert_eq!(detect_build_project(&t.path_str()).unwrap_err(), "package.json could not be parsed.");
        t.write("package.json", "\u{feff}{}");
        assert_eq!(detect_build_project(&t.path_str()).unwrap_err(), "package.json could not be parsed.");
    }

    #[test]
    fn vite_project() {
        let t = TempDir::new("detect-vite");
        t.write(
            "package.json",
            &json!({
                "name": "my-site",
                "version": "2.3.4",
                "scripts": { "dev": "vite", "build": "vite build" },
                "devDependencies": { "vite": "^5.0.0" },
                "engines": { "node": ">=18" }
            })
            .to_string(),
        );
        t.write("pnpm-lock.yaml", "");
        t.write("public/icon.png", "x");
        t.mkdir("build");
        let d = detect_build_project(&t.path_str()).unwrap();
        assert_eq!(d.app_name, "my-site");
        assert_eq!(d.package_name, "my-site");
        assert_eq!(d.version, "2.3.4");
        assert_eq!(d.framework, Framework::Vite);
        assert_eq!(d.package_manager, PackageManager::Pnpm);
        assert_eq!(d.build_command, "pnpm run build");
        assert_eq!(d.dev_command, "pnpm run dev");
        assert_eq!(d.node_version.as_deref(), Some("18"));
        // sniffed "dist" does not exist yet but "build" does
        assert_eq!(d.output_dir, "build");
        assert!(!d.is_electron);
        assert_eq!(d.electron_version, None);
        assert!(d.has_icon_asset);
        assert_eq!(d.icon_path, Some(nodepath::join(&t.path_str(), "public/icon.png")));
        assert_eq!(d.existing_builder_config, None);
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["existingBuilderConfig"], Value::Null);
        assert!(v.get("electronVersion").is_none());
    }

    #[test]
    fn electron_project() {
        let t = TempDir::new("detect-electron");
        t.write(
            "package.json",
            &json!({
                "scripts": { "start": "electron .", "build": "tsc" },
                "devDependencies": { "electron": "^31.2.0", "react": "18" },
                "build": { "directories": { "output": "release-out" } }
            })
            .to_string(),
        );
        t.write("electron-builder.json", "{}");
        let d = detect_build_project(&t.path_str()).unwrap();
        let base = nodepath::basename(&t.path_str());
        assert_eq!(d.app_name, base);
        assert_eq!(d.package_name, fallback_package_name(&t.path_str()));
        assert_eq!(d.version, "0.1.0");
        assert!(d.is_electron);
        assert_eq!(d.framework, Framework::Electron);
        assert_eq!(d.frameworks, vec!["Electron".to_string(), "React".to_string()]);
        assert_eq!(d.electron_version.as_deref(), Some("31.2.0"));
        assert_eq!(d.output_dir, "release-out");
        assert_eq!(d.dev_command, "npm run start");
        assert_eq!(d.build_command, "npm run build");
        assert_eq!(d.existing_builder_config, Some(ExistingBuilderConfig::Json));
        assert!(!d.has_icon_asset);
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["existingBuilderConfig"], "json");
    }

    #[test]
    fn electron_output_dir_fallbacks_and_builder_configs() {
        let t = TempDir::new("detect-electron-out");
        t.write("package.json", &json!({ "dependencies": { "electron": "latest" }, "build": { "appId": "x" } }).to_string());
        // sniffed "out" missing, "release" present
        t.mkdir("release");
        let d = detect_build_project(&t.path_str()).unwrap();
        assert_eq!(d.output_dir, "release");
        assert_eq!(d.electron_version.as_deref(), Some("latest"));
        assert_eq!(d.existing_builder_config, Some(ExistingBuilderConfig::PackageJson));
        assert_eq!(d.build_command, "");
        assert_eq!(d.dev_command, "");
        t.write("electron-builder.yml", "appId: x");
        assert_eq!(detect_build_project(&t.path_str()).unwrap().existing_builder_config, Some(ExistingBuilderConfig::Yaml));
    }

    #[test]
    fn electron_version_parsing() {
        let pkg = |deps: Value, dev: Value| PackageJsonLike::from_value(&json!({ "dependencies": deps, "devDependencies": dev }));
        assert_eq!(parse_electron_version(&pkg(json!({ "electron": "~28" }), json!({}))).as_deref(), Some("28"));
        assert_eq!(parse_electron_version(&pkg(json!({ "electron": "^30.1" }), json!({}))).as_deref(), Some("30.1"));
        assert_eq!(parse_electron_version(&pkg(json!({}), json!({ "electron": "29.0.1-beta" }))).as_deref(), Some("29.0.1"));
        // `??` only falls through on null/undefined, and "" is then falsy
        assert_eq!(parse_electron_version(&pkg(json!({ "electron": "" }), json!({ "electron": "30" }))), None);
        assert_eq!(parse_electron_version(&pkg(json!({ "electron": null }), json!({ "electron": "30" }))).as_deref(), Some("30"));
        assert_eq!(parse_electron_version(&pkg(json!({}), json!({}))), None);
    }

    #[test]
    fn package_name_fallback() {
        assert_eq!(fallback_package_name("D:\\dev\\My Cool App!"), "my-cool-app-");
        assert_eq!(fallback_package_name("D:\\dev\\Ünïcode_1.2"), "-n-code_1.2");
        assert_eq!(fallback_package_name("D:\\dev\\a😀b"), "a--b");
    }
}
