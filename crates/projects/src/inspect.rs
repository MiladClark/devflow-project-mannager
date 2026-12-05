//! `projects:inspect` / `projects:redetect` — read a project's settings live
//! from its folder (package.json scripts, the port it pins, the Node version it
//! asks for, package manager, compose and env files), so the Settings tab shows
//! what the project itself uses instead of the snapshot taken at import time.

use std::path::Path;
use std::sync::LazyLock;

use devflow_core::{handle_blocking, store, Args, Value};
use devflow_sys::framework::{read_package_json, sniff_framework, PackageJsonLike};
use devflow_sys::pkgmanager::{pm_run, resolve_package_manager};
use regex::Regex;
use serde::Serialize;
use serde_json::json;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Detected<T> {
    pub value: T,
    /// human-readable origin, e.g. `package.json "dev" script` or `.nvmrc`
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptEntry {
    pub name: String,
    pub command: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectInspection {
    /// the project folder exists
    pub exists: bool,
    pub has_package_json: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package_json_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub scripts: Vec<ScriptEntry>,
    pub package_manager: String,
    pub package_manager_source: String,
    pub framework: String,
    pub frameworks: Vec<String>,
    pub output_dir: String,
    pub default_port: u16,
    /// what auto-detection would pick today
    pub detected_run_command: String,
    pub detected_build_command: String,
    /// the port the project pins itself (script flag, .env PORT, framework config)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<Detected<u16>>,
    /// the Node version the project asks for (.nvmrc, .node-version, volta, engines)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node_version: Option<Detected<String>>,
    pub compose_files: Vec<String>,
    pub env_files: Vec<String>,
    pub lockfiles: Vec<String>,
    pub node_modules: bool,
}

fn port_flag_re() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\s)(?:-p|--port)(?:\s+|=)(\d{2,5})\b").expect("static regex"));
    &RE
}

fn port_env_inline_re() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|[\s&])(?:set\s+)?PORT=(\d{2,5})\b").expect("static regex"));
    &RE
}

fn port_env_file_re() -> &'static Regex {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?m)^[ \t]*(?:export[ \t]+)?PORT[ \t]*=[ \t]*["']?(\d{2,5})\b"#).expect("static regex"));
    &RE
}

/// `server: { … port: 5174 }` (vite / astro) and `devServer: { port }` (nuxt).
fn config_port_re() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)\b(?:server|devServer)\s*:\s*\{.{0,400}?\bport\s*:\s*(\d{2,5})\b").expect("static regex")
    });
    &RE
}

fn valid_port(s: &str) -> Option<u16> {
    s.parse::<u16>().ok().filter(|&p| p >= 1)
}

/// The npm script a run command invokes (`npm run dev`, `pnpm dev`, `yarn start`).
pub fn script_of(cmd: &str) -> Option<String> {
    let t: Vec<&str> = cmd.split_whitespace().collect();
    let tool = t.first()?.to_ascii_lowercase();
    let tool = tool.trim_end_matches(".cmd").trim_end_matches(".exe");
    if !matches!(tool, "npm" | "pnpm" | "yarn" | "bun") {
        return None;
    }
    let s = if t.get(1) == Some(&"run") || t.get(1) == Some(&"run-script") { t.get(2) } else { t.get(1) };
    s.filter(|s| !s.starts_with('-')).map(|s| s.to_string())
}

/// The port a script body pins: `-p 3001`, `--port=3001`, `PORT=3001 next dev`.
pub fn port_in_script(body: &str) -> Option<u16> {
    port_flag_re()
        .captures(body)
        .or_else(|| port_env_inline_re().captures(body))
        .and_then(|m| valid_port(&m[1]))
}

/// Find the port the project pins for `run_command`.
pub fn detect_port(dir: &Path, pkg: Option<&PackageJsonLike>, run_command: &str) -> Option<Detected<u16>> {
    let script = script_of(run_command);
    if let (Some(pkg), Some(name)) = (pkg, script.as_deref()) {
        if let Some(port) = pkg.script(name).and_then(port_in_script) {
            return Some(Detected { value: port, source: format!("package.json \"{name}\" script") });
        }
    } else if let Some(port) = port_in_script(run_command) {
        return Some(Detected { value: port, source: "run command".into() });
    }
    for f in [".env.development.local", ".env.local", ".env.development", ".env"] {
        if let Ok(text) = std::fs::read_to_string(dir.join(f)) {
            if let Some(port) = port_env_file_re().captures(&text).and_then(|m| valid_port(&m[1])) {
                return Some(Detected { value: port, source: format!("PORT in {f}") });
            }
        }
    }
    for f in [
        "vite.config.ts",
        "vite.config.mts",
        "vite.config.js",
        "vite.config.mjs",
        "vite.config.cjs",
        "astro.config.mjs",
        "astro.config.ts",
        "nuxt.config.ts",
        "nuxt.config.js",
    ] {
        if let Ok(text) = std::fs::read_to_string(dir.join(f)) {
            if let Some(port) = config_port_re().captures(&text).and_then(|m| valid_port(&m[1])) {
                return Some(Detected { value: port, source: f.to_string() });
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join("angular.json")) {
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""port"\s*:\s*(\d{2,5})"#).expect("static regex"));
        if let Some(port) = RE.captures(&text).and_then(|m| valid_port(&m[1])) {
            return Some(Detected { value: port, source: "angular.json".into() });
        }
    }
    None
}

fn clean_version(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('v').filter(|r| r.starts_with(|c: char| c.is_ascii_digit())).unwrap_or(t).to_string()
}

/// The Node version a project asks for, most specific source first.
pub fn detect_node_version(dir: &Path, pkg_json: Option<&Value>) -> Option<Detected<String>> {
    for f in [".nvmrc", ".node-version"] {
        if let Ok(text) = std::fs::read_to_string(dir.join(f)) {
            let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
            if !first.is_empty() {
                return Some(Detected { value: clean_version(first), source: f.to_string() });
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join(".tool-versions")) {
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            if matches!(parts.next(), Some("nodejs") | Some("node")) {
                if let Some(v) = parts.next() {
                    return Some(Detected { value: clean_version(v), source: ".tool-versions".into() });
                }
            }
        }
    }
    let pkg = pkg_json?;
    if let Some(v) = pkg.get("volta").and_then(|v| v.get("node")).and_then(Value::as_str).filter(|v| !v.trim().is_empty()) {
        return Some(Detected { value: clean_version(v), source: "package.json volta.node".into() });
    }
    let raw = pkg.get("engines")?.get("node")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let value = devflow_sys::node_version::parse_engines_node(dir).unwrap_or_else(|| raw.to_string());
    Some(Detected { value, source: format!("package.json engines.node ({raw})") })
}

fn package_manager_source(dir: &Path, pkg_json: Option<&Value>, lockfiles: &[String]) -> String {
    if let Some(pm) = pkg_json.and_then(|v| v.get("packageManager")).and_then(Value::as_str) {
        return format!("packageManager: {pm}");
    }
    if let Some(l) = lockfiles.first() {
        return l.clone();
    }
    if dir.join("package.json").exists() {
        "no lockfile — default".into()
    } else {
        "default".into()
    }
}

pub fn inspect(dir: &Path, run_command: &str) -> ProjectInspection {
    let exists = dir.is_dir();
    let has_package_json = dir.join("package.json").is_file();
    let pkg_json = read_package_json(dir);
    let package_json_error = (has_package_json && pkg_json.is_none()).then(|| "package.json could not be parsed.".to_string());
    let pkg = pkg_json.as_ref().map(PackageJsonLike::from_value);
    let sniff = sniff_framework(&pkg.clone().unwrap_or_default());
    let pm = resolve_package_manager(dir);

    let scripts: Vec<ScriptEntry> = pkg
        .as_ref()
        .map(|p| {
            p.scripts
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|c| ScriptEntry { name: k.clone(), command: c.to_string() }))
                .collect()
        })
        .unwrap_or_default();
    let has = |n: &str| pkg.as_ref().is_some_and(|p| p.has_script(n));
    let detected_run_command = if has("dev") {
        pm_run(pm, "dev")
    } else if has("develop") {
        pm_run(pm, "develop")
    } else if has("start") {
        pm_run(pm, "start")
    } else {
        String::new()
    };
    let detected_build_command = if has("build") { pm_run(pm, "build") } else { String::new() };
    let effective_run = if run_command.trim().is_empty() { detected_run_command.clone() } else { run_command.to_string() };
    let port = detect_port(dir, pkg.as_ref(), &effective_run);

    let lockfiles: Vec<String> = ["pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb", "package-lock.json", "npm-shrinkwrap.json"]
        .iter()
        .filter(|f| dir.join(f).is_file())
        .map(|f| f.to_string())
        .collect();
    let compose_files: Vec<String> = ["docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"]
        .iter()
        .filter(|f| dir.join(f).is_file())
        .map(|f| f.to_string())
        .collect();
    let env_files = crate::envfiles::list_env_files(dir).into_iter().map(|f| f.name).collect();

    ProjectInspection {
        exists,
        has_package_json,
        package_json_error,
        name: pkg.as_ref().and_then(|p| p.name.clone()),
        scripts,
        package_manager: pm.as_str().to_string(),
        package_manager_source: package_manager_source(dir, pkg_json.as_ref(), &lockfiles),
        framework: sniff.framework.as_str().to_string(),
        frameworks: sniff.frameworks,
        output_dir: sniff.output_dir,
        default_port: sniff.default_port,
        detected_run_command,
        detected_build_command,
        port,
        node_version: detect_node_version(dir, pkg_json.as_ref()),
        compose_files,
        env_files,
        lockfiles,
        node_modules: dir.join("node_modules").is_dir(),
    }
}

pub fn register() {
    // [projectId, runCommand?] — runCommand = the (possibly unsaved) value in the form
    handle_blocking("projects:inspect", |a: Args| {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else { return Ok(Value::Null) };
        let run = a.opt_str(1).unwrap_or_else(|| p.run_command.clone());
        serde_json::to_value(inspect(Path::new(&p.path), &run)).map_err(|e| e.to_string())
    });

    // refresh the detected metadata (framework, labels, output dir, default port,
    // package manager) from the folder; user-chosen commands/ports are kept
    handle_blocking("projects:redetect", |a: Args| {
        let id = a.str(0)?;
        let Some(p) = store::project(&id) else { return Ok(Value::Null) };
        let dir = Path::new(&p.path);
        if !dir.is_dir() {
            return Ok(Value::Null);
        }
        let i = inspect(dir, &p.run_command);
        let patch = json!({
            "framework": i.framework,
            "frameworks": i.frameworks,
            "outputDir": i.output_dir,
            "defaultPort": i.default_port,
            "packageManager": i.package_manager,
        });
        let updated = store::update_project(&id, patch.as_object().expect("object"));
        crate::projects::notify_changed();
        serde_json::to_value(updated).map_err(|e| e.to_string())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::tests::TempDir;
    use std::fs;

    #[test]
    fn scripts_and_ports() {
        assert_eq!(script_of("npm run dev"), Some("dev".into()));
        assert_eq!(script_of("pnpm dev"), Some("dev".into()));
        assert_eq!(script_of("yarn start --host"), Some("start".into()));
        assert_eq!(script_of("node server.js"), None);
        assert_eq!(port_in_script("next dev -p 3001"), Some(3001));
        assert_eq!(port_in_script("vite --port=5174 --host"), Some(5174));
        assert_eq!(port_in_script("cross-env PORT=4000 node server.js"), Some(4000));
        assert_eq!(port_in_script("set PORT=4100&& react-scripts start"), Some(4100));
        assert_eq!(port_in_script("next dev"), None);
        assert_eq!(port_in_script("vite --port 0"), None);
    }

    #[test]
    fn inspects_a_next_project() {
        let t = TempDir::new("inspect-next");
        fs::write(
            t.path().join("package.json"),
            r#"{"name":"blog","scripts":{"dev":"next dev -p 3001","build":"next build","lint":"next lint"},
                "dependencies":{"next":"15.0.0","react":"19.0.0"},"engines":{"node":">=20.9"}}"#,
        )
        .unwrap();
        fs::write(t.path().join("pnpm-lock.yaml"), "").unwrap();
        fs::write(t.path().join(".nvmrc"), "v22.11.0\n").unwrap();
        fs::write(t.path().join("docker-compose.yml"), "services: {}").unwrap();
        fs::write(t.path().join(".env.local"), "A=1").unwrap();
        let i = inspect(t.path(), "");
        assert!(i.exists && i.has_package_json);
        assert_eq!(i.framework, "next");
        assert_eq!(i.package_manager, "pnpm");
        assert_eq!(i.package_manager_source, "pnpm-lock.yaml");
        assert_eq!(i.detected_run_command, "pnpm run dev");
        assert_eq!(i.detected_build_command, "pnpm run build");
        assert_eq!(i.port, Some(Detected { value: 3001, source: "package.json \"dev\" script".into() }));
        assert_eq!(i.node_version, Some(Detected { value: "22.11.0".into(), source: ".nvmrc".into() }));
        assert_eq!(i.compose_files, vec!["docker-compose.yml"]);
        assert_eq!(i.env_files, vec![".env.local"]);
        assert_eq!(i.scripts.len(), 3);
        assert!(!i.node_modules);
        // the form's unsaved run command decides which script is read
        fs::write(
            t.path().join("package.json"),
            r#"{"scripts":{"dev":"next dev","start":"next start -p 8080"},"dependencies":{"next":"15"},"engines":{"node":">=20.9"}}"#,
        )
        .unwrap();
        assert_eq!(inspect(t.path(), "npm run start").port.map(|p| p.value), Some(8080));
        assert_eq!(inspect(t.path(), "npm run dev").port, None);
        fs::remove_file(t.path().join(".nvmrc")).unwrap();
        assert_eq!(
            inspect(t.path(), "").node_version,
            Some(Detected { value: "20".into(), source: "package.json engines.node (>=20.9)".into() })
        );
    }

    #[test]
    fn port_from_env_and_config() {
        let t = TempDir::new("inspect-port");
        fs::write(t.path().join("package.json"), r#"{"scripts":{"dev":"vite"},"devDependencies":{"vite":"6"}}"#).unwrap();
        fs::write(
            t.path().join("vite.config.ts"),
            "export default defineConfig({\n  plugins: [react()],\n  server: {\n    host: true,\n    port: 5180,\n  },\n})",
        )
        .unwrap();
        assert_eq!(inspect(t.path(), "").port, Some(Detected { value: 5180, source: "vite.config.ts".into() }));
        fs::write(t.path().join(".env"), "# x\nexport PORT = \"4321\"\n").unwrap();
        assert_eq!(inspect(t.path(), "").port, Some(Detected { value: 4321, source: "PORT in .env".into() }));
        fs::write(t.path().join(".tool-versions"), "python 3.12\nnodejs 18.19.0\n").unwrap();
        assert_eq!(inspect(t.path(), "").node_version.map(|d| d.value), Some("18.19.0".into()));
    }

    #[test]
    fn missing_folder_and_bad_json() {
        let t = TempDir::new("inspect-missing");
        let i = inspect(&t.path().join("gone"), "");
        assert!(!i.exists && !i.has_package_json && i.scripts.is_empty());
        fs::write(t.path().join("package.json"), "{ nope").unwrap();
        let i = inspect(t.path(), "");
        assert_eq!(i.package_json_error.as_deref(), Some("package.json could not be parsed."));
    }
}
