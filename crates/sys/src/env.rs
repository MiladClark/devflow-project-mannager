//! PATH handling for spawning developer tools (port of `installEnv`,
//! `detectEnv`, `expandEnv` from electron/lib/tools.ts).
//!
//! GUI apps often inherit a stale PATH (e.g. tools installed after login), so
//! the user + machine PATH are re-read from the registry once and cached.

use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

use parking_lot::Mutex;

fn cached_path() -> &'static Mutex<Option<String>> {
    static C: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// Read a PATH value from the registry via PowerShell (same as the TS version).
fn registry_path(scope: &str) -> Option<String> {
    let script = format!("[Environment]::GetEnvironmentVariable('Path','{scope}')");
    let out = devflow_core::proc::run_blocking(
        "powershell",
        &["-NoProfile", "-Command", &script],
        None,
        std::time::Duration::from_secs(10),
    );
    let s = out.stdout.trim().to_string();
    (out.ok() && !s.is_empty()).then_some(s)
}

/// Fresh PATH = user PATH + machine PATH + current process PATH (cached).
pub fn refreshed_path() -> String {
    let mut g = cached_path().lock();
    if let Some(p) = g.as_ref() {
        return p.clone();
    }
    let current = std::env::var("PATH").unwrap_or_default();
    let joined = if cfg!(windows) {
        [registry_path("User"), registry_path("Machine"), Some(current)]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(";")
    } else {
        current
    };
    *g = Some(joined.clone());
    joined
}

/// Forget the cached PATH (call after installing a tool).
pub fn invalidate_path() {
    *cached_path().lock() = None;
}

/// Environment for installers/package managers: refreshed PATH plus quiet,
/// non-interactive npm settings (`installEnv()`).
pub fn install_env() -> HashMap<String, String> {
    let mut env: HashMap<String, String> = std::env::vars().collect();
    // Windows env names are case-insensitive; normalise PATH's key
    env.retain(|k, _| !k.eq_ignore_ascii_case("PATH"));
    env.insert("PATH".into(), refreshed_path());
    for (k, v) in [
        ("NO_COLOR", "1"),
        ("FORCE_COLOR", "0"),
        ("CI", "true"),
        ("npm_config_loglevel", "info"),
        ("npm_config_progress", "false"),
        ("npm_config_fund", "false"),
        ("npm_config_audit", "false"),
    ] {
        env.insert(k.into(), v.into());
    }
    env
}

/// Environment for detecting CLI tools: [`install_env`] with `%APPDATA%\npm`
/// (global npm shims) prepended to PATH (`detectEnv()`).
pub fn detect_env() -> HashMap<String, String> {
    let mut env = install_env();
    if cfg!(windows) {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let npm_bin = Path::new(&appdata).join("npm");
            if npm_bin.exists() {
                let path = env.get("PATH").cloned().unwrap_or_default();
                env.insert("PATH".into(), format!("{};{}", npm_bin.display(), path));
            }
        }
    }
    env
}

/// Just the PATH value of [`detect_env`].
pub fn detect_path() -> String {
    detect_env().remove("PATH").unwrap_or_default()
}

/// Expand `%NAME%` references using `env`, falling back to the process env.
pub fn expand_env(p: &str, env: &HashMap<String, String>) -> String {
    let re = regex::Regex::new(r"%([^%]+)%").expect("static regex");
    re.replace_all(p, |c: &regex::Captures| {
        let name = &c[1];
        env.get(name)
            .cloned()
            .or_else(|| env.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone()))
            .or_else(|| std::env::var(name).ok())
            .unwrap_or_default()
    })
    .into_owned()
}

/// Resolve an executable on the detect PATH (like `where <cmd>`), returning
/// the first hit. Honors PATHEXT, so `npm` finds `npm.cmd`.
pub fn which(cmd: &str) -> Option<String> {
    let path = detect_path();
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into())
            .split(';')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    let sep = if cfg!(windows) { ';' } else { ':' };
    let has_ext = Path::new(cmd).extension().is_some();
    for dir in path.split(sep).map(str::trim).filter(|d| !d.is_empty()) {
        let base = Path::new(dir).join(cmd);
        if has_ext && base.is_file() {
            return Some(base.to_string_lossy().into_owned());
        }
        for ext in &exts {
            let cand = Path::new(dir).join(format!("{cmd}{ext}"));
            if cand.is_file() {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}
