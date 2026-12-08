//! Per-project Node version selection (port of `electron/lib/nodeVersion.ts`):
//! `.nvmrc`/`.node-version`/`.tool-versions`/`volta.node`/`engines.node`
//! detection, Node version-manager + installed-version discovery
//! (system/fnm/nvm/volta) and the env/prefix used to spawn project commands
//! with a working, compatible Node.
//!
//! Includes [`semver`], a small implementation of npm's `semver.coerce` and
//! `semver.satisfies` (npm range syntax: `||`, hyphen ranges, x-ranges, `~`,
//! `^`, comparators) since Rust's `semver` crate uses Cargo semantics.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use devflow_core::types::Project;
use devflow_core::{proc, store};
use parking_lot::Mutex;
use serde::Serialize;

use crate::framework::read_package_json;
use crate::types::NodeManager;

/// Node version requirement read from a project's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRequirement {
    /// Concise display / primary version (e.g. `"22"` or `"22.11.0"`).
    pub value: String,
    /// Full raw version or semver range (e.g. `"^22.23.5 || ^24.22.3 || >=26.13.1"`).
    pub raw: String,
    /// Human-readable origin (e.g. `".nvmrc"`, `"package.json engines.node (...)"`).
    pub source: String,
}

fn clean_version_token(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('v')
        .filter(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(t)
        .to_string()
}

/// `parseEnginesNode(projectPath)` — `engines.node` reduced to its major
/// version (`">=18.17.0"` → `"18"`); the trimmed raw string when it cannot be
/// coerced; `None` when absent/empty or package.json is missing/invalid.
pub fn parse_engines_node(project_path: &Path) -> Option<String> {
    let pkg = read_package_json(project_path)?;
    let raw = pkg.get("engines")?.get("node")?.as_str()?;
    if raw.trim().is_empty() {
        return None;
    }
    Some(match semver::coerce(raw) {
        Some(v) => v.major.to_string(),
        None => raw.trim().to_string(),
    })
}

/// Read the project's Node requirement from `.nvmrc`, `.node-version`,
/// `.tool-versions`, `package.json` `volta.node`, or `package.json` `engines.node`.
pub fn detect_project_node_requirement(dir: &Path) -> Option<NodeRequirement> {
    for f in [".nvmrc", ".node-version"] {
        if let Ok(text) = std::fs::read_to_string(dir.join(f)) {
            let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#')).unwrap_or("");
            if !first.is_empty() {
                let clean = clean_version_token(first);
                return Some(NodeRequirement { value: clean.clone(), raw: clean, source: f.to_string() });
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(dir.join(".tool-versions")) {
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            if matches!(parts.next(), Some("nodejs") | Some("node")) {
                if let Some(v) = parts.next() {
                    let clean = clean_version_token(v);
                    return Some(NodeRequirement {
                        value: clean.clone(),
                        raw: clean,
                        source: ".tool-versions".into(),
                    });
                }
            }
        }
    }
    let pkg = read_package_json(dir)?;
    if let Some(v) = pkg
        .get("volta")
        .and_then(|v| v.get("node"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let clean = clean_version_token(v);
        return Some(NodeRequirement {
            value: clean.clone(),
            raw: clean,
            source: "package.json volta.node".into(),
        });
    }
    let raw = pkg.get("engines")?.get("node")?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    let value = match semver::coerce(raw) {
        Some(v) => v.major.to_string(),
        None => raw.to_string(),
    };
    Some(NodeRequirement {
        value,
        raw: raw.to_string(),
        source: format!("package.json engines.node ({raw})"),
    })
}

/// `Record<NodeManager, boolean>` — which Node version managers are on PATH.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedNodeManagers {
    /// Always true.
    pub system: bool,
    pub fnm: bool,
    pub nvm: bool,
    pub volta: bool,
}

impl DetectedNodeManagers {
    /// `detected[m]`.
    pub fn has(&self, m: NodeManager) -> bool {
        match m {
            NodeManager::System => self.system,
            NodeManager::Fnm => self.fnm,
            NodeManager::Nvm => self.nvm,
            NodeManager::Volta => self.volta,
        }
    }
}

/// Complete picture of Node.js runtimes available on this machine.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEnvironment {
    /// Active system `node --version` without leading `v`, e.g. `"22.14.0"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_version: Option<String>,
    pub managers: DetectedNodeManagers,
    /// Installed versions per manager (`"fnm"`, `"nvm"`, `"volta"`), sorted descending.
    pub installed: BTreeMap<String, Vec<String>>,
    /// All distinct installed Node versions (system + managers), sorted descending.
    pub available_versions: Vec<String>,
}

/// Sort versions descending by semver and drop duplicates.
pub fn sort_versions_desc(versions: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut unique: Vec<String> = Vec::new();
    for raw in versions {
        let clean = clean_version_token(&raw);
        if clean.is_empty() || semver::coerce(&clean).is_none() {
            continue;
        }
        if !unique.iter().any(|u| u == &clean) {
            unique.push(clean);
        }
    }
    unique.sort_by(|a, b| {
        let va = semver::parse(a).or_else(|| semver::coerce(a));
        let vb = semver::parse(b).or_else(|| semver::coerce(b));
        match (vb, va) {
            (Some(vb), Some(va)) => vb.compare(&va),
            _ => b.cmp(a),
        }
    });
    unique
}

/// Extract semver version tokens from `fnm list` output.
pub fn parse_fnm_list(stdout: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        for tok in line.split_whitespace() {
            let trimmed = tok.trim_matches(|c: char| c == '*' || c == ',' || c == '(' || c == ')');
            if trimmed.eq_ignore_ascii_case("system") {
                continue;
            }
            let cand = trimmed.strip_prefix('v').unwrap_or(trimmed);
            if semver::parse(cand).is_some() {
                out.push(cand.to_string());
                break;
            }
        }
    }
    sort_versions_desc(out)
}

/// Extract semver version tokens from `nvm list` (Windows nvm-windows & Unix nvm).
pub fn parse_nvm_list(stdout: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let t = line.trim();
        // Skip alias lines like `default -> 22 (-> v22.14.0)` or `lts/* -> ...`
        if t.starts_with("default") || t.starts_with("node ") || t.starts_with("stable") || t.starts_with("iojs") || t.starts_with("lts/") {
            continue;
        }
        for tok in t.split_whitespace() {
            let cleaned = tok.trim_matches(|c: char| matches!(c, '*' | '-' | '>' | '(' | ')' | ','));
            let cand = cleaned.strip_prefix('v').unwrap_or(cleaned);
            if semver::parse(cand).is_some() {
                out.push(cand.to_string());
                break;
            }
        }
    }
    sort_versions_desc(out)
}

/// Extract semver version tokens from `volta list node --format plain`.
pub fn parse_volta_list(stdout: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        for tok in line.split_whitespace() {
            let tok = tok.strip_prefix("node@").unwrap_or(tok);
            let cand = tok.strip_prefix('v').unwrap_or(tok);
            if semver::parse(cand).is_some() {
                out.push(cand.to_string());
            }
        }
    }
    sort_versions_desc(out)
}

/// True when `installed` (e.g. `"22.23.5"` or `"v22.23.5"`) satisfies `requirement`
/// (a major `"22"`, exact `"22.23.5"`, range `"^22.23.5 || ^24.22.3 || >=26.13.1"`, or `"lts/*"`).
pub fn version_satisfies(installed: &str, requirement: &str) -> bool {
    let req = requirement.trim();
    if req.is_empty() || req == "*" || req.eq_ignore_ascii_case("auto") {
        return true;
    }
    let clean = clean_version_token(installed);
    let Some(v) = semver::parse(&clean).or_else(|| semver::coerce(&clean)) else {
        return false;
    };
    let normalized = format!("{}.{}.{}", v.major, v.minor, v.patch);
    if req.to_ascii_lowercase().starts_with("lts") {
        return v.major >= 18 && v.major % 2 == 0;
    }
    let req_clean = req
        .strip_prefix('v')
        .filter(|r| r.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(req);
    semver::satisfies(&normalized, req_clean) || semver::satisfies(&normalized, &format!("^{req_clean}"))
}

/// Highest installed version in `candidates` that satisfies `requirement`.
pub fn pick_best_matching(candidates: &[String], requirement: &str) -> Option<String> {
    sort_versions_desc(candidates.iter().cloned())
        .into_iter()
        .find(|v| version_satisfies(v, requirement))
}

/// Run a short probe command using the refreshed PATH.
async fn run_probe(program: &str, args: &[&str], path: &str) -> devflow_core::proc::Output {
    let mut c = proc::command(program);
    c.args(args);
    if !path.is_empty() {
        c.env("PATH", path);
    }
    proc::output(c, Duration::from_secs(10)).await
}

/// `which(cmd)` using refreshed PATH (`where` on Windows, `which` on Unix).
async fn where_exists_in(cmd: &str, path: &str) -> bool {
    let prog = if cfg!(windows) { "where" } else { "which" };
    run_probe(prog, &[cmd], path).await.ok()
}

/// `detectNodeManagers()` — probes `fnm`, `nvm` and `volta` concurrently using refreshed PATH.
pub async fn detect_node_managers() -> DetectedNodeManagers {
    let path = tokio::task::spawn_blocking(crate::env::detect_path).await.unwrap_or_default();
    let (fnm, nvm, volta) = tokio::join!(
        where_exists_in("fnm", &path),
        where_exists_in("nvm", &path),
        where_exists_in("volta", &path),
    );
    DetectedNodeManagers { system: true, fnm, nvm, volta }
}

struct CachedEnv {
    env: NodeEnvironment,
    at: Instant,
}

const NODE_ENV_TTL: Duration = Duration::from_secs(15);

fn node_env_cache() -> &'static Mutex<Option<CachedEnv>> {
    static C: OnceLock<Mutex<Option<CachedEnv>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// Forget the cached Node environment (call after installing a Node version or tool).
pub fn invalidate_node_env_cache() {
    *node_env_cache().lock() = None;
}

/// Probe system Node + installed versions in fnm/nvm/volta without using cache.
pub async fn detect_node_environment_fresh() -> NodeEnvironment {
    let path = tokio::task::spawn_blocking(crate::env::detect_path).await.unwrap_or_default();
    let (node_out, fnm_ok, nvm_ok, volta_ok) = tokio::join!(
        run_probe("node", &["--version"], &path),
        where_exists_in("fnm", &path),
        where_exists_in("nvm", &path),
        where_exists_in("volta", &path),
    );

    let system_version = if node_out.ok() {
        let v = clean_version_token(&node_out.stdout);
        (!v.is_empty() && semver::coerce(&v).is_some()).then_some(v)
    } else {
        None
    };

    let (fnm_list, nvm_list, volta_list) = tokio::join!(
        async {
            if fnm_ok {
                let o = run_probe("fnm", &["list"], &path).await;
                if o.ok() { parse_fnm_list(&o.stdout) } else { Vec::new() }
            } else {
                Vec::new()
            }
        },
        async {
            if nvm_ok {
                let o = run_probe("nvm", &["list"], &path).await;
                if o.ok() { parse_nvm_list(&o.stdout) } else { Vec::new() }
            } else {
                Vec::new()
            }
        },
        async {
            if volta_ok {
                let o = run_probe("volta", &["list", "node", "--format", "plain"], &path).await;
                if o.ok() { parse_volta_list(&o.stdout) } else { Vec::new() }
            } else {
                Vec::new()
            }
        },
    );

    let mut installed = BTreeMap::new();
    if fnm_ok {
        installed.insert("fnm".to_string(), fnm_list.clone());
    }
    if nvm_ok {
        installed.insert("nvm".to_string(), nvm_list.clone());
    }
    if volta_ok {
        installed.insert("volta".to_string(), volta_list.clone());
    }

    let mut all = Vec::new();
    if let Some(sys) = &system_version {
        all.push(sys.clone());
    }
    all.extend(fnm_list);
    all.extend(nvm_list);
    all.extend(volta_list);

    let env = NodeEnvironment {
        system_version,
        managers: DetectedNodeManagers { system: true, fnm: fnm_ok, nvm: nvm_ok, volta: volta_ok },
        installed,
        available_versions: sort_versions_desc(all),
    };
    *node_env_cache().lock() = Some(CachedEnv { env: env.clone(), at: Instant::now() });
    env
}

/// Detect the system + version-manager Node environment (cached briefly for UI responsiveness).
pub async fn detect_node_environment() -> NodeEnvironment {
    if let Some(hit) = node_env_cache().lock().as_ref().filter(|c| c.at.elapsed() < NODE_ENV_TTL) {
        return hit.env.clone();
    }
    detect_node_environment_fresh().await
}

/// Command to install a Node version using a detected version manager.
pub fn node_install_command(manager: NodeManager, version: &str) -> Option<(String, Vec<String>)> {
    let v = clean_version_token(version);
    if v.is_empty() || !v.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/' | '*')) {
        return None;
    }
    match manager {
        NodeManager::Fnm => Some(("fnm".into(), vec!["install".into(), v])),
        NodeManager::Nvm => Some(("nvm".into(), vec!["install".into(), v])),
        NodeManager::Volta => Some(("volta".into(), vec!["install".into(), format!("node@{v}")])),
        NodeManager::System => None,
    }
}

/// Resolve an installed NVM version's binary directory if present locally, so
/// commands can prepend it to PATH without running `nvm use` (which needs admin on Windows).
fn nvm_node_bin_dir(version: &str) -> Option<String> {
    let v = clean_version_token(version);
    if cfg!(windows) {
        let home = std::env::var("NVM_HOME").ok()?;
        let dir = Path::new(&home).join(format!("v{v}"));
        if dir.join("node.exe").is_file() {
            return Some(dir.to_string_lossy().into_owned());
        }
    } else if let Ok(nvm_dir) = std::env::var("NVM_DIR") {
        let dir = Path::new(&nvm_dir).join("versions").join("node").join(format!("v{v}")).join("bin");
        if dir.join("node").is_file() {
            return Some(dir.to_string_lossy().into_owned());
        }
    }
    None
}

/// `pickManager` — choose the Node manager:
/// - Explicit project override (`system`, `fnm`, `nvm`, `volta`) wins when valid & available
///   (`auto` or `None` means automatic).
/// - Else global `preferred` (`system` stays `System`, `fnm`/`nvm`/`volta` when detected).
/// - Else first detected of `fnm` → `nvm` → `volta` → `System`.
pub fn pick_manager(project_manager: Option<&str>, preferred: &str, detected: &DetectedNodeManagers) -> NodeManager {
    if let Some(pm) = project_manager.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto")) {
        if let Some(m) = NodeManager::parse(pm) {
            if m == NodeManager::System || detected.has(m) {
                return m;
            }
        }
    }
    let pref = preferred.trim();
    if !pref.is_empty() && !pref.eq_ignore_ascii_case("auto") {
        if let Some(m) = NodeManager::parse(pref) {
            if m == NodeManager::System || detected.has(m) {
                return m;
            }
        }
    }
    for m in [NodeManager::Fnm, NodeManager::Nvm, NodeManager::Volta] {
        if detected.has(m) {
            return m;
        }
    }
    NodeManager::System
}

/// Result of [`resolve_node_env`]: env overrides + a command prefix
/// (`fnm exec --using 22.14.0 -- `, `volta run --node 22.14.0 `, …) + diagnostic metadata.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEnv {
    pub env: BTreeMap<String, String>,
    pub prefix: String,
    /// Optional directory to prepend to PATH (e.g. NVM's version bin dir).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_prepend: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub manager_used: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub satisfied: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub missing_version: Option<String>,
}

/// Pure part of [`resolve_node_env`] once the manager and exact version are known.
/// `installed_system_node` is `node --version` output (only used for `System`).
pub fn node_env_for(manager: NodeManager, version: &str, installed_system_node: &str) -> NodeEnv {
    let one = |k: &str| BTreeMap::from([(k.to_string(), version.to_string())]);
    match manager {
        NodeManager::System => {
            let installed = installed_system_node.strip_prefix('v').unwrap_or(installed_system_node);
            let satisfied = version_satisfies(installed, version);
            NodeEnv {
                env: BTreeMap::new(),
                prefix: String::new(),
                path_prepend: None,
                warning: (!satisfied).then(|| {
                    format!(
                        "System Node v{installed} may not satisfy Node {version}. Install a matching Node or switch version manager."
                    )
                }),
                manager_used: Some("system".into()),
                resolved_version: (!installed.is_empty()).then(|| installed.to_string()),
                requested: Some(version.to_string()),
                satisfied: Some(satisfied),
                missing_version: (!satisfied).then(|| coerce_display_version(version)),
            }
        }
        NodeManager::Fnm => NodeEnv {
            env: one("FNM_VERSION"),
            prefix: format!("fnm exec --using {version} -- "),
            path_prepend: None,
            warning: None,
            manager_used: Some("fnm".into()),
            resolved_version: Some(version.to_string()),
            requested: Some(version.to_string()),
            satisfied: Some(true),
            missing_version: None,
        },
        NodeManager::Nvm => {
            let bin_dir = nvm_node_bin_dir(version);
            let prefix = if bin_dir.is_some() { String::new() } else { format!("nvm use {version} && ") };
            NodeEnv {
                env: one("NVM_VERSION"),
                prefix,
                path_prepend: bin_dir,
                warning: None,
                manager_used: Some("nvm".into()),
                resolved_version: Some(version.to_string()),
                requested: Some(version.to_string()),
                satisfied: Some(true),
                missing_version: None,
            }
        }
        NodeManager::Volta => NodeEnv {
            env: one("VOLTA_NODE"),
            prefix: format!("volta run --node {version} "),
            path_prepend: None,
            warning: None,
            manager_used: Some("volta".into()),
            resolved_version: Some(version.to_string()),
            requested: Some(version.to_string()),
            satisfied: Some(true),
            missing_version: None,
        },
    }
}

fn coerce_display_version(req: &str) -> String {
    match semver::coerce(req) {
        Some(v) => v.major.to_string(),
        None => clean_version_token(req),
    }
}

/// Smart pure resolution: given a project, the detected machine Node environment,
/// and global `preferred_node_manager`, pick a guaranteed-installed Node version
/// whenever possible instead of blindly emitting a prefix for a missing version.
pub fn resolve_node_env_with(
    project: &Project,
    proj_req: Option<&NodeRequirement>,
    env_info: &NodeEnvironment,
    preferred: &str,
) -> NodeEnv {
    let configured = project
        .node_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"));

    let target_req = match configured {
        Some(v) => v.to_string(),
        None => match proj_req {
            Some(r) => r.raw.clone(),
            None => {
                return NodeEnv {
                    manager_used: Some("system".into()),
                    resolved_version: env_info.system_version.clone(),
                    satisfied: Some(true),
                    ..Default::default()
                };
            }
        },
    };

    let explicit_mgr = project
        .node_manager
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
        .and_then(NodeManager::parse);
    let manager = pick_manager(project.node_manager.as_deref(), preferred, &env_info.managers);
    let sys_ver = env_info.system_version.as_deref().unwrap_or("");
    let sys_ok = !sys_ver.is_empty() && version_satisfies(sys_ver, &target_req);

    // Helper: try matching `req` in a specific version manager's installed list.
    let match_in = |m: NodeManager, req: &str| -> Option<NodeEnv> {
        let versions = env_info.installed.get(m.as_str())?;
        let matched = pick_best_matching(versions, req)?;
        let mut ne = node_env_for(m, &matched, sys_ver);
        ne.requested = Some(req.to_string());
        Some(ne)
    };

    // 1. Explicit System Node (or no version managers detected at all)
    if manager == NodeManager::System {
        if sys_ok {
            return NodeEnv {
                manager_used: Some("system".into()),
                resolved_version: env_info.system_version.clone(),
                requested: Some(target_req),
                satisfied: Some(true),
                ..Default::default()
            };
        }
        // Check if a stale manual node_version differs from the project's live requirement
        // and System Node actually satisfies the project's live requirement.
        if let (Some(cfg_v), Some(pr)) = (configured, proj_req) {
            if !sys_ver.is_empty() && version_satisfies(sys_ver, &pr.raw) {
                return NodeEnv {
                    manager_used: Some("system".into()),
                    resolved_version: env_info.system_version.clone(),
                    requested: Some(pr.raw.clone()),
                    satisfied: Some(true),
                    warning: Some(format!(
                        "Project setting has Node {cfg_v}, but project files ask for {} — system Node v{sys_ver} satisfies it. Update Node version in Settings.",
                        pr.raw
                    )),
                    ..Default::default()
                };
            }
        }
        return node_env_for(NodeManager::System, &target_req, sys_ver);
    }

    // 2. Automatic manager + active System Node already satisfies target_req:
    //    no need to shell out through fnm/nvm/volta when `node` on PATH already matches!
    if explicit_mgr.is_none() && sys_ok {
        return NodeEnv {
            manager_used: Some("system".into()),
            resolved_version: env_info.system_version.clone(),
            requested: Some(target_req),
            satisfied: Some(true),
            ..Default::default()
        };
    }

    // 3. Try the chosen manager's actually installed versions.
    if let Some(ne) = match_in(manager, &target_req) {
        return ne;
    }

    // 4. In automatic mode, check any other installed manager before giving up.
    if explicit_mgr.is_none() {
        for other in [NodeManager::Fnm, NodeManager::Nvm, NodeManager::Volta] {
            if other != manager && env_info.managers.has(other) {
                if let Some(ne) = match_in(other, &target_req) {
                    return ne;
                }
            }
        }
    }

    // 5. If system Node satisfies target_req (e.g. user picked fnm, fnm lacks it, but system has it):
    if sys_ok {
        return NodeEnv {
            manager_used: Some("system".into()),
            resolved_version: env_info.system_version.clone(),
            requested: Some(target_req.clone()),
            satisfied: Some(true),
            warning: Some(format!(
                "Node {target_req} is not installed in {}; using matching system Node v{sys_ver}.",
                manager.as_str()
            )),
            ..Default::default()
        };
    }

    // 6. Stale or narrower configured nodeVersion auto-recovery!
    //    E.g., project still has saved `nodeVersion: "18"` (or `"22"`), which is NOT installed anywhere,
    //    while package.json allows `^22.23.5 || ^24.22.3 || >=26.13.1` and we HAVE 22 or 24!
    if let (Some(cfg_v), Some(pr)) = (configured, proj_req) {
        if !sys_ver.is_empty() && version_satisfies(sys_ver, &pr.raw) {
            return NodeEnv {
                manager_used: Some("system".into()),
                resolved_version: env_info.system_version.clone(),
                requested: Some(pr.raw.clone()),
                satisfied: Some(true),
                warning: Some(format!(
                    "Configured Node {cfg_v} is not installed; project allows {} — using system Node v{sys_ver} instead. Update Node version in Settings.",
                    pr.raw
                )),
                ..Default::default()
            };
        }
        for mgr in [manager, NodeManager::Fnm, NodeManager::Nvm, NodeManager::Volta] {
            if env_info.managers.has(mgr) {
                if let Some(mut ne) = match_in(mgr, &pr.raw) {
                    let chosen = ne.resolved_version.clone().unwrap_or_default();
                    ne.warning = Some(format!(
                        "Configured Node {cfg_v} is not installed; project allows {} — using {} Node v{chosen} instead. Update Node version in Settings.",
                        pr.raw,
                        mgr.as_str()
                    ));
                    return ne;
                }
            }
        }
    }

    // 7. No installed Node satisfies target_req anywhere.
    //    NEVER emit `fnm exec --using <missing>` which crashes immediately!
    //    Fall back to system Node (or the highest installed manager version if system Node is absent)
    //    with a clear, actionable warning.
    let missing = coerce_display_version(&target_req);
    let installed_summary = if env_info.available_versions.is_empty() {
        "none".to_string()
    } else {
        env_info.available_versions.iter().map(|v| format!("v{v}")).collect::<Vec<_>>().join(", ")
    };

    if !sys_ver.is_empty() {
        return NodeEnv {
            manager_used: Some("system".into()),
            resolved_version: env_info.system_version.clone(),
            requested: Some(target_req.clone()),
            satisfied: Some(false),
            missing_version: Some(missing.clone()),
            warning: Some(format!(
                "Node {target_req} is not installed (available: {installed_summary}). Running with system Node v{sys_ver}. Install Node {missing} in Settings or Health."
            )),
            ..Default::default()
        };
    }

    // No system Node on PATH, but maybe the manager has *some* version installed.
    if let Some(best_any) = env_info.installed.get(manager.as_str()).and_then(|v| v.first()).cloned() {
        let mut ne = node_env_for(manager, &best_any, sys_ver);
        ne.requested = Some(target_req.clone());
        ne.satisfied = Some(false);
        ne.missing_version = Some(missing.clone());
        ne.warning = Some(format!(
            "Node {target_req} is not installed in {} (available: {installed_summary}). Running with v{best_any}.",
            manager.as_str()
        ));
        return ne;
    }

    // Nothing installed at all — return system check warning.
    node_env_for(NodeManager::System, &target_req, sys_ver)
}

/// `resolveNodeEnv(project)` — smart env overrides + command prefix for spawning
/// project commands with an installed, compatible Node version.
pub async fn resolve_node_env(project: &Project) -> NodeEnv {
    let proj_req = detect_project_node_requirement(Path::new(&project.path));
    let env_info = detect_node_environment().await;
    let preferred = store::settings().preferred_node_manager;
    resolve_node_env_with(project, proj_req.as_ref(), &env_info, &preferred)
}

/// `wrapCommand(prefix, cmd)` — `prefix + cmd` (just `cmd` when no prefix).
pub fn wrap_command(prefix: &str, cmd: &str) -> String {
    format!("{prefix}{cmd}")
}

/// Minimal npm-compatible semver (`coerce`, `satisfies`), non-loose mode,
/// `includePrerelease: false` — matching how nodeVersion.ts used `semver`.
pub mod semver {
    use std::cmp::Ordering;
    use std::sync::OnceLock;

    use regex::Regex;

    const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Ident {
        Num(u64),
        Alpha(String),
    }

    impl Ident {
        fn cmp(&self, other: &Self) -> Ordering {
            match (self, other) {
                (Ident::Num(a), Ident::Num(b)) => a.cmp(b),
                (Ident::Num(_), Ident::Alpha(_)) => Ordering::Less,
                (Ident::Alpha(_), Ident::Num(_)) => Ordering::Greater,
                (Ident::Alpha(a), Ident::Alpha(b)) => a.cmp(b),
            }
        }
    }

    /// A parsed `major.minor.patch[-prerelease]` (build metadata dropped).
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Version {
        pub major: u64,
        pub minor: u64,
        pub patch: u64,
        pre: Vec<Ident>,
    }

    impl Version {
        pub fn new(major: u64, minor: u64, patch: u64) -> Self {
            Self { major, minor, patch, pre: Vec::new() }
        }
        fn with_pre_zero(mut self) -> Self {
            self.pre = vec![Ident::Num(0)];
            self
        }
        pub fn has_prerelease(&self) -> bool {
            !self.pre.is_empty()
        }
        fn same_tuple(&self, o: &Self) -> bool {
            (self.major, self.minor, self.patch) == (o.major, o.minor, o.patch)
        }
        /// Semver precedence.
        pub fn compare(&self, o: &Self) -> Ordering {
            (self.major, self.minor, self.patch).cmp(&(o.major, o.minor, o.patch)).then_with(|| {
                match (self.pre.is_empty(), o.pre.is_empty()) {
                    (true, true) => Ordering::Equal,
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => {
                        for (a, b) in self.pre.iter().zip(o.pre.iter()) {
                            let c = a.cmp(b);
                            if c != Ordering::Equal {
                                return c;
                            }
                        }
                        self.pre.len().cmp(&o.pre.len())
                    }
                }
            })
        }
    }

    /// Strict numeric identifier: `0|[1-9]\d*`, ≤ MAX_SAFE_INTEGER.
    fn num(s: &str) -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
            return None;
        }
        s.parse::<u64>().ok().filter(|n| *n <= MAX_SAFE_INTEGER)
    }

    fn parse_pre(s: &str) -> Option<Vec<Ident>> {
        s.split('.')
            .map(|p| {
                if p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    None
                } else if p.bytes().all(|b| b.is_ascii_digit()) {
                    num(p).map(Ident::Num)
                } else {
                    Some(Ident::Alpha(p.to_string()))
                }
            })
            .collect()
    }

    fn valid_build(s: &str) -> bool {
        s.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    }

    /// Split `core[-pre][+build]` → (core, pre). `None` when malformed.
    fn split_pre_build(s: &str) -> Option<(&str, Vec<Ident>)> {
        let (rest, build) = match s.split_once('+') {
            Some((r, b)) => (r, Some(b)),
            None => (s, None),
        };
        if build.is_some_and(|b| !valid_build(b)) {
            return None;
        }
        match rest.split_once('-') {
            Some((core, pre)) => Some((core, parse_pre(pre)?)),
            None => Some((rest, Vec::new())),
        }
    }

    /// Strict parse (`new SemVer(v)`): optional leading `v`, full `M.m.p`.
    pub fn parse(v: &str) -> Option<Version> {
        let v = v.trim();
        let v = v.strip_prefix('v').unwrap_or(v);
        let (core, pre) = split_pre_build(v)?;
        let mut it = core.split('.');
        let (major, minor, patch) = (num(it.next()?)?, num(it.next()?)?, num(it.next()?)?);
        if it.next().is_some() {
            return None;
        }
        Some(Version { major, minor, patch, pre })
    }

    /// `semver.coerce(raw)` — first `M[.m[.p]]` run of digits in the string.
    pub fn coerce(raw: &str) -> Option<Version> {
        static RE: OnceLock<Regex> = OnceLock::new();
        let re = RE.get_or_init(|| {
            Regex::new(r"(^|[^0-9])([0-9]{1,16})(?:\.([0-9]{1,16}))?(?:\.([0-9]{1,16}))?(?:$|[^0-9])").expect("static regex")
        });
        let c = re.captures(raw)?;
        let part = |i: usize| c.get(i).map(|m| m.as_str()).unwrap_or("0");
        Some(Version::new(num(part(2))?, num(part(3))?, num(part(4))?))
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Op {
        Eq,
        Lt,
        Le,
        Gt,
        Ge,
    }

    #[derive(Debug, Clone)]
    struct Comparator {
        op: Op,
        v: Version,
    }

    impl Comparator {
        fn test(&self, v: &Version) -> bool {
            let c = v.compare(&self.v);
            match self.op {
                Op::Eq => c == Ordering::Equal,
                Op::Lt => c == Ordering::Less,
                Op::Le => c != Ordering::Greater,
                Op::Gt => c == Ordering::Greater,
                Op::Ge => c != Ordering::Less,
            }
        }
    }

    /// A partial version: `None` components are x/X/* or missing.
    #[derive(Debug, Clone)]
    struct Partial {
        major: Option<u64>,
        minor: Option<u64>,
        patch: Option<u64>,
        pre: Vec<Ident>,
    }

    fn is_x(s: &str) -> bool {
        matches!(s, "x" | "X" | "*")
    }

    /// `[v=\s]*` + XRANGEPLAIN.
    fn parse_partial(s: &str) -> Option<Partial> {
        let s = s.trim_start_matches(|c: char| c == 'v' || c == '=' || c.is_whitespace());
        if s.is_empty() {
            return None;
        }
        let (core, pre) = split_pre_build(s)?;
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() > 3 || parts.iter().any(|p| p.is_empty()) {
            return None;
        }
        let comp = |i: usize| -> Option<Option<u64>> {
            match parts.get(i) {
                None => Some(None),
                Some(p) if is_x(p) => Some(None),
                Some(p) => num(p).map(Some),
            }
        };
        let (major, minor, patch) = (comp(0)?, comp(1)?, comp(2)?);
        // prerelease/build only allowed after a full M.m.p
        if core.len() != s.len() && parts.len() < 3 {
            return None;
        }
        Some(Partial { major, minor, patch, pre })
    }

    fn ge(v: Version) -> Comparator {
        Comparator { op: Op::Ge, v }
    }
    fn lt0(v: Version) -> Comparator {
        Comparator { op: Op::Lt, v: v.with_pre_zero() }
    }

    /// A comparator set (all must match); empty = matches anything.
    type Set = Vec<Comparator>;

    fn nothing() -> Set {
        vec![lt0(Version::new(0, 0, 0))]
    }

    fn caret(p: &Partial) -> Set {
        let Some(mj) = p.major else { return vec![] };
        let Some(mn) = p.minor else {
            return vec![ge(Version::new(mj, 0, 0)), lt0(Version::new(mj + 1, 0, 0))];
        };
        let Some(pt) = p.patch else {
            return if mj == 0 {
                vec![ge(Version::new(mj, mn, 0)), lt0(Version::new(mj, mn + 1, 0))]
            } else {
                vec![ge(Version::new(mj, mn, 0)), lt0(Version::new(mj + 1, 0, 0))]
            };
        };
        let lo = Version { major: mj, minor: mn, patch: pt, pre: p.pre.clone() };
        let hi = if mj == 0 {
            if mn == 0 {
                Version::new(mj, mn, pt + 1)
            } else {
                Version::new(mj, mn + 1, 0)
            }
        } else {
            Version::new(mj + 1, 0, 0)
        };
        vec![ge(lo), lt0(hi)]
    }

    fn tilde(p: &Partial) -> Set {
        let Some(mj) = p.major else { return vec![] };
        let Some(mn) = p.minor else {
            return vec![ge(Version::new(mj, 0, 0)), lt0(Version::new(mj + 1, 0, 0))];
        };
        let Some(pt) = p.patch else {
            return vec![ge(Version::new(mj, mn, 0)), lt0(Version::new(mj, mn + 1, 0))];
        };
        let lo = Version { major: mj, minor: mn, patch: pt, pre: p.pre.clone() };
        vec![ge(lo), lt0(Version::new(mj, mn + 1, 0))]
    }

    /// Plain comparator or x-range (`replaceXRange`).
    fn xrange(op: &str, p: &Partial) -> Set {
        let x_major = p.major.is_none();
        let x_minor = x_major || p.minor.is_none();
        let any_x = x_minor || p.patch.is_none();
        let op = if op == "=" && any_x { "" } else { op };
        if x_major {
            return if op == ">" || op == "<" { nothing() } else { vec![] };
        }
        let mj = p.major.unwrap_or(0);
        if !any_x {
            let v = Version { major: mj, minor: p.minor.unwrap_or(0), patch: p.patch.unwrap_or(0), pre: p.pre.clone() };
            let op = match op {
                "" | "=" => Op::Eq,
                "<" => Op::Lt,
                "<=" => Op::Le,
                ">" => Op::Gt,
                _ => Op::Ge,
            };
            return vec![Comparator { op, v }];
        }
        if !op.is_empty() {
            let (mut mj, mut mn) = (mj, if x_minor { 0 } else { p.minor.unwrap_or(0) });
            let mut op = op;
            if op == ">" {
                op = ">=";
                if x_minor {
                    mj += 1;
                    mn = 0;
                } else {
                    mn += 1;
                }
            } else if op == "<=" {
                op = "<";
                if x_minor {
                    mj += 1;
                } else {
                    mn += 1;
                }
            }
            // op is now "<" or ">="
            let v = Version::new(mj, mn, 0);
            return if op == "<" { vec![lt0(v)] } else { vec![ge(v)] };
        }
        if x_minor {
            vec![ge(Version::new(mj, 0, 0)), lt0(Version::new(mj + 1, 0, 0))]
        } else {
            let mn = p.minor.unwrap_or(0);
            vec![ge(Version::new(mj, mn, 0)), lt0(Version::new(mj, mn + 1, 0))]
        }
    }

    /// Hyphen range `A - B`.
    fn hyphen(from: &Partial, to: &Partial) -> Set {
        let mut set = Vec::new();
        if let Some(mj) = from.major {
            let v = match (from.minor, from.patch) {
                (None, _) => Version::new(mj, 0, 0),
                (Some(mn), None) => Version::new(mj, mn, 0),
                (Some(mn), Some(pt)) => Version { major: mj, minor: mn, patch: pt, pre: from.pre.clone() },
            };
            set.push(ge(v));
        }
        if let Some(mj) = to.major {
            match (to.minor, to.patch) {
                (None, _) => set.push(lt0(Version::new(mj + 1, 0, 0))),
                (Some(mn), None) => set.push(lt0(Version::new(mj, mn + 1, 0))),
                (Some(mn), Some(pt)) => set.push(Comparator {
                    op: Op::Le,
                    v: Version { major: mj, minor: mn, patch: pt, pre: to.pre.clone() },
                }),
            }
        }
        set
    }

    /// Parse one `||`-separated comparator set; `None` = invalid range.
    fn parse_set(s: &str) -> Option<Set> {
        let s = s.trim();
        if let Some((a, b)) = s.split_once(" - ") {
            if let (Some(from), Some(to)) = (parse_partial(a.trim()), parse_partial(b.trim())) {
                return Some(hyphen(&from, &to));
            }
        }
        // glue operators to their versions: ">= 1.2" → ">=1.2", "~ 1" → "~1"
        static GLUE: OnceLock<Regex> = OnceLock::new();
        let glue = GLUE.get_or_init(|| Regex::new(r"(~>?|\^|<=|>=|<|>|=)\s+").expect("static regex"));
        let s = glue.replace_all(s, "$1");
        let mut set = Vec::new();
        for tok in s.split_whitespace() {
            let (op, rest) = ["~>", "<=", ">=", "~", "^", "<", ">", "="]
                .iter()
                .find_map(|op| tok.strip_prefix(op).map(|r| (*op, r)))
                .unwrap_or(("", tok));
            let p = parse_partial(rest)?;
            set.extend(match op {
                "~" | "~>" => tilde(&p),
                "^" => caret(&p),
                _ => xrange(op, &p),
            });
        }
        Some(set)
    }

    fn test_set(set: &Set, v: &Version) -> bool {
        if !set.iter().all(|c| c.test(v)) {
            return false;
        }
        if v.has_prerelease() {
            // a prerelease only matches when a comparator in the set has a
            // prerelease on the same [major, minor, patch] tuple
            return set.iter().any(|c| c.v.has_prerelease() && c.v.same_tuple(v));
        }
        true
    }

    /// `semver.satisfies(version, range)` — false for an invalid version or range.
    pub fn satisfies(version: &str, range: &str) -> bool {
        let Some(v) = parse(version) else { return false };
        let mut sets = Vec::new();
        for part in range.split("||") {
            match parse_set(part) {
                Some(s) => sets.push(s),
                None => return false,
            }
        }
        sets.iter().any(|s| test_set(s, &v))
    }
}

#[cfg(test)]
mod tests {
    use super::semver::{coerce, parse, satisfies};
    use super::*;

    #[test]
    fn coerce_major() {
        assert_eq!(coerce(">=18.17.0").unwrap().major, 18);
        assert_eq!(coerce("^20").unwrap().major, 20);
        assert_eq!(coerce("v22.1.0").unwrap().major, 22);
        assert_eq!(coerce("18.x || 20.x").unwrap().major, 18);
        assert!(coerce("lts/*").is_none());
        assert!(coerce("node").is_none());
    }

    #[test]
    fn engines_node_from_package_json() {
        let d = std::env::temp_dir().join(format!("devflow-sys-engines-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("package.json"), r#"{ "engines": { "node": ">=18.17.0" } }"#).unwrap();
        assert_eq!(parse_engines_node(&d).as_deref(), Some("18"));
        std::fs::write(d.join("package.json"), r#"{ "engines": { "node": " lts/* " } }"#).unwrap();
        assert_eq!(parse_engines_node(&d).as_deref(), Some("lts/*"));
        std::fs::write(d.join("package.json"), r#"{ "engines": { "node": "  " } }"#).unwrap();
        assert_eq!(parse_engines_node(&d), None);
        std::fs::write(d.join("package.json"), r#"{ "name": "x" }"#).unwrap();
        assert_eq!(parse_engines_node(&d), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn strict_parse() {
        assert!(parse("22.11.0").is_some());
        assert!(parse("v22.11.0").is_some());
        assert!(parse("").is_none());
        assert!(parse("22.11").is_none());
        assert!(parse("01.2.3").is_none());
        assert!(parse("1.2.3-rc.1+build.5").unwrap().has_prerelease());
    }

    #[test]
    fn ranges() {
        assert!(satisfies("18.17.1", "18"));
        assert!(!satisfies("20.0.0", "18"));
        assert!(satisfies("18.0.0", "^18"));
        assert!(satisfies("22.11.0", ">=18"));
        assert!(satisfies("22.11.0", ">= 18.17.0"));
        assert!(!satisfies("16.20.0", ">=18"));
        assert!(satisfies("20.1.0", "^18 || ^20"));
        assert!(satisfies("18.17.1", "18.x"));
        assert!(satisfies("18.17.1", "~18.17.0"));
        assert!(!satisfies("18.18.0", "~18.17.0"));
        assert!(satisfies("18.18.0", "~18"));
        assert!(satisfies("0.2.5", "^0.2.3"));
        assert!(!satisfies("0.3.0", "^0.2.3"));
        assert!(!satisfies("0.0.4", "^0.0.3"));
        assert!(satisfies("1.5.0", "1.2.3 - 2.3.4"));
        assert!(!satisfies("2.3.5", "1.2.3 - 2.3.4"));
        assert!(satisfies("2.9.0", "1 - 2"));
        assert!(!satisfies("3.0.0", "1 - 2"));
        assert!(satisfies("20.0.0", ">=18 <21"));
        assert!(!satisfies("21.0.0", ">=18 <21"));
        assert!(satisfies("1.9.9", "<=1.x"));
        assert!(!satisfies("2.0.0", "<=1.x"));
        assert!(satisfies("2.0.0", ">1"));
        assert!(!satisfies("1.9.0", ">1"));
        assert!(satisfies("5.0.0", "*"));
        assert!(satisfies("5.0.0", ""));
        assert!(satisfies("1.2.3", "=1.2.3"));
        assert!(satisfies("1.2.3", "v1.2.3"));
        assert!(!satisfies("1.2.3", "lts"));
        assert!(!satisfies("1.2.3", "^lts"));
        assert!(!satisfies("", "18"));
        assert!(!satisfies("19.0.0-rc.1", "^18"));
        assert!(satisfies("18.0.0-rc.2", ">=18.0.0-rc.1"));
        assert!(!satisfies("18.1.0-rc.2", ">=18.0.0-rc.1"));
    }

    #[test]
    fn manager_selection() {
        let none = DetectedNodeManagers { system: true, fnm: false, nvm: false, volta: false };
        let all = DetectedNodeManagers { system: true, fnm: true, nvm: true, volta: true };
        let nvm_only = DetectedNodeManagers { nvm: true, ..none };
        assert_eq!(pick_manager(None, "auto", &none), NodeManager::System);
        assert_eq!(pick_manager(None, "auto", &all), NodeManager::Fnm);
        assert_eq!(pick_manager(Some("auto"), "auto", &all), NodeManager::Fnm);
        assert_eq!(pick_manager(Some("volta"), "auto", &all), NodeManager::Volta);
        assert_eq!(pick_manager(Some("volta"), "auto", &nvm_only), NodeManager::Nvm);
        assert_eq!(pick_manager(None, "nvm", &all), NodeManager::Nvm);
        assert_eq!(pick_manager(None, "system", &all), NodeManager::System);
        assert_eq!(pick_manager(Some("system"), "auto", &all), NodeManager::System);
        assert_eq!(pick_manager(Some("system"), "auto", &none), NodeManager::System);
    }

    #[test]
    fn env_for_managers() {
        let fnm = node_env_for(NodeManager::Fnm, "22.14.0", "");
        assert_eq!(fnm.prefix, "fnm exec --using 22.14.0 -- ");
        assert_eq!(fnm.env.get("FNM_VERSION").map(String::as_str), Some("22.14.0"));
        assert_eq!(node_env_for(NodeManager::Nvm, "20", "").prefix, "nvm use 20 && ");
        let volta = node_env_for(NodeManager::Volta, "20", "");
        assert_eq!(
            (volta.prefix.as_str(), volta.env.get("VOLTA_NODE").map(String::as_str)),
            ("volta run --node 20 ", Some("20"))
        );
        assert_eq!(node_env_for(NodeManager::System, "18", "v18.20.1").warning, None);
        assert!(node_env_for(NodeManager::System, "18", "v22.1.0").warning.unwrap().contains("v22.1.0"));
        assert!(node_env_for(NodeManager::System, "18", "").warning.unwrap().starts_with("System Node v may"));
        assert_eq!(wrap_command("", "npm run dev"), "npm run dev");
        assert_eq!(wrap_command("nvm use 18 && ", "npm run dev"), "nvm use 18 && npm run dev");
    }

    #[test]
    fn parses_manager_version_lists() {
        let fnm_out = "* v20.18.0\n* v22.23.5 default\n* v24.22.3\n* system\n";
        assert_eq!(parse_fnm_list(fnm_out), vec!["24.22.3", "22.23.5", "20.18.0"]);

        let nvm_win = "  * 22.14.0 (Currently using 64-bit executable)\n    20.11.1\n    18.20.4\n";
        assert_eq!(parse_nvm_list(nvm_win), vec!["22.14.0", "20.11.1", "18.20.4"]);

        let volta_out = "runtime node@22.12.0 (default)\nruntime node@20.18.0\n";
        assert_eq!(parse_volta_list(volta_out), vec!["22.12.0", "20.18.0"]);
    }

    #[test]
    fn smart_resolution_never_crashes_on_missing_fnm_version() {
        use serde_json::Map;
        let base_project = |node_version: Option<&str>, node_manager: Option<&str>| Project {
            id: "p1".into(),
            name: "parag-payloadcms".into(),
            path: "/nonexistent".into(),
            framework: "next".into(),
            frameworks: vec![],
            run_command: "pnpm run dev".into(),
            build_command: "pnpm run build".into(),
            output_dir: ".next".into(),
            preferred_port: None,
            default_port: 3601,
            env: Map::new(),
            created_at: 0,
            package_manager: Some("pnpm".into()),
            auto_start: None,
            pinned_scripts: None,
            node_version: node_version.map(String::from),
            node_manager: node_manager.map(String::from),
            compose_file: None,
            compose_profile: None,
            compose_auto_start: None,
            local_slug: None,
            extra: Map::new(),
        };

        let proj_req = NodeRequirement {
            value: "22".into(),
            raw: "^22.23.5 || ^24.22.3 || >=26.13.1".into(),
            source: "package.json engines.node (^22.23.5 || ^24.22.3 || >=26.13.1)".into(),
        };

        // Case 1: Stale project node_version="18", fnm is installed with ONLY 24.22.3, system node is 20.10.0.
        // Should auto-recover using project's live engines.node and pick fnm's 24.22.3 instead of crashing on fnm --using 18!
        let env_fnm_24 = NodeEnvironment {
            system_version: Some("20.10.0".into()),
            managers: DetectedNodeManagers { system: true, fnm: true, nvm: false, volta: false },
            installed: BTreeMap::from([("fnm".into(), vec!["24.22.3".into()])]),
            available_versions: vec!["24.22.3".into(), "20.10.0".into()],
        };
        let res = resolve_node_env_with(&base_project(Some("18"), None), Some(&proj_req), &env_fnm_24, "auto");
        assert_eq!(res.prefix, "fnm exec --using 24.22.3 -- ");
        assert_eq!(res.resolved_version.as_deref(), Some("24.22.3"));
        assert_eq!(res.satisfied, Some(true));
        assert!(res.warning.as_deref().unwrap().contains("Configured Node 18 is not installed"));

        // Case 2: Automatic mode (node_version=None), system Node is 22.23.5 which ALREADY satisfies engines.node.
        // Should use system Node directly without any fnm wrapper!
        let env_sys_22 = NodeEnvironment {
            system_version: Some("22.23.5".into()),
            managers: DetectedNodeManagers { system: true, fnm: true, nvm: false, volta: false },
            installed: BTreeMap::from([("fnm".into(), vec![])]),
            available_versions: vec!["22.23.5".into()],
        };
        let res2 = resolve_node_env_with(&base_project(None, None), Some(&proj_req), &env_sys_22, "auto");
        assert_eq!(res2.prefix, "");
        assert_eq!(res2.manager_used.as_deref(), Some("system"));
        assert_eq!(res2.resolved_version.as_deref(), Some("22.23.5"));
        assert_eq!(res2.satisfied, Some(true));
        assert_eq!(res2.warning, None);

        // Case 3: Project asks for Node 22+, only Node 20 is installed on system and fnm has nothing.
        // Must NOT emit `fnm exec --using 22 --`! Falls back to system Node with warning + missing_version="22".
        let env_only_20 = NodeEnvironment {
            system_version: Some("20.18.0".into()),
            managers: DetectedNodeManagers { system: true, fnm: true, nvm: false, volta: false },
            installed: BTreeMap::from([("fnm".into(), vec!["20.18.0".into()])]),
            available_versions: vec!["20.18.0".into()],
        };
        let res3 = resolve_node_env_with(&base_project(None, None), Some(&proj_req), &env_only_20, "auto");
        assert_eq!(res3.prefix, "");
        assert_eq!(res3.satisfied, Some(false));
        assert_eq!(res3.missing_version.as_deref(), Some("22"));
        assert!(res3.warning.as_deref().unwrap().contains("not installed"));
    }
}
