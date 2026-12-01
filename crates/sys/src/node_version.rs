//! Per-project Node version selection (port of `electron/lib/nodeVersion.ts`):
//! `engines.node` parsing, Node version-manager detection (fnm/nvm/volta) and
//! the env/prefix used to spawn project commands with the right Node.
//!
//! Includes [`semver`], a small implementation of npm's `semver.coerce` and
//! `semver.satisfies` (npm range syntax: `||`, hyphen ranges, x-ranges, `~`,
//! `^`, comparators) since Rust's `semver` crate uses Cargo semantics.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use devflow_core::types::Project;
use devflow_core::{proc, store};
use serde::Serialize;

use crate::framework::read_package_json;
use crate::types::NodeManager;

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

/// `Record<NodeManager, boolean>` — which Node version managers are on PATH.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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

/// `which(cmd)` on Windows: `where <cmd>` succeeds (process environment, as in TS).
async fn where_exists(cmd: &str) -> bool {
    let prog = if cfg!(windows) { "where" } else { "which" };
    proc::run(prog, &[cmd], None, Duration::from_secs(15)).await.ok()
}

/// `detectNodeManagers()` — probes `fnm`, `nvm` and `volta` concurrently.
pub async fn detect_node_managers() -> DetectedNodeManagers {
    let (fnm, nvm, volta) = tokio::join!(where_exists("fnm"), where_exists("nvm"), where_exists("volta"));
    DetectedNodeManagers { system: true, fnm, nvm, volta }
}

/// `pickManager` — the project's own manager when set (not `system`) and
/// detected; else `preferred` (settings `preferredNodeManager`: `auto` |
/// `fnm` | `nvm` | `volta` | `system`) when detected; else the first detected
/// of fnm → nvm → volta; else `System`.
pub fn pick_manager(project_manager: Option<&str>, preferred: &str, detected: &DetectedNodeManagers) -> NodeManager {
    if let Some(m) = project_manager.and_then(NodeManager::parse) {
        if m != NodeManager::System && detected.has(m) {
            return m;
        }
    }
    if let Some(m) = NodeManager::parse(preferred) {
        if m != NodeManager::System && detected.has(m) {
            return m;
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
/// (`fnm exec --using 18 -- `, `nvm use 18 && `) for project commands.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEnv {
    pub env: BTreeMap<String, String>,
    pub prefix: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// `node --version` through the shell with the process environment, 15 s
/// timeout (the TS nodeVersion `run`). Returns trimmed stdout (empty on error).
async fn system_node_version() -> String {
    let out = proc::output(proc::shell_command("node --version"), Duration::from_secs(15)).await;
    out.stdout.trim().to_string()
}

/// Pure part of [`resolve_node_env`] once the manager is known.
/// `installed_system_node` is `node --version` output (only used for `System`).
pub fn node_env_for(manager: NodeManager, version: &str, installed_system_node: &str) -> NodeEnv {
    let one = |k: &str| BTreeMap::from([(k.to_string(), version.to_string())]);
    match manager {
        NodeManager::System => {
            let installed = installed_system_node.strip_prefix('v').unwrap_or(installed_system_node);
            let satisfied =
                semver::satisfies(installed, version) || semver::satisfies(installed, &format!("^{version}"));
            NodeEnv {
                env: BTreeMap::new(),
                prefix: String::new(),
                warning: (!satisfied).then(|| {
                    format!(
                        "System Node v{installed} may not satisfy engines.node ({version}). Install fnm or set a version manager."
                    )
                }),
            }
        }
        NodeManager::Fnm => {
            NodeEnv { env: one("FNM_VERSION"), prefix: format!("fnm exec --using {version} -- "), warning: None }
        }
        NodeManager::Nvm => NodeEnv { env: one("NVM_VERSION"), prefix: format!("nvm use {version} && "), warning: None },
        NodeManager::Volta => NodeEnv { env: one("VOLTA_NODE"), prefix: String::new(), warning: None },
    }
}

/// `resolveNodeEnv(project)` — env overrides + command prefix for spawning
/// project commands with the right Node version (`project.nodeVersion`, else
/// `engines.node`). Empty when no version is requested.
pub async fn resolve_node_env(project: &Project) -> NodeEnv {
    let version = project
        .node_version
        .clone()
        .or_else(|| parse_engines_node(Path::new(&project.path)));
    let Some(version) = version else { return NodeEnv::default() };

    let detected = detect_node_managers().await;
    let preferred = store::settings().preferred_node_manager;
    let manager = pick_manager(project.node_manager.as_deref(), &preferred, &detected);
    let installed = if manager == NodeManager::System { system_node_version().await } else { String::new() };
    node_env_for(manager, &version, &installed)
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
        assert_eq!(pick_manager(Some("volta"), "auto", &all), NodeManager::Volta);
        assert_eq!(pick_manager(Some("volta"), "auto", &nvm_only), NodeManager::Nvm);
        assert_eq!(pick_manager(None, "nvm", &all), NodeManager::Nvm);
        assert_eq!(pick_manager(None, "system", &all), NodeManager::Fnm);
        assert_eq!(pick_manager(Some("system"), "auto", &none), NodeManager::System);
    }

    #[test]
    fn env_for_managers() {
        let fnm = node_env_for(NodeManager::Fnm, "18", "");
        assert_eq!(fnm.prefix, "fnm exec --using 18 -- ");
        assert_eq!(fnm.env.get("FNM_VERSION").map(String::as_str), Some("18"));
        assert_eq!(node_env_for(NodeManager::Nvm, "20", "").prefix, "nvm use 20 && ");
        let volta = node_env_for(NodeManager::Volta, "20", "");
        assert_eq!((volta.prefix.as_str(), volta.env.get("VOLTA_NODE").map(String::as_str)), ("", Some("20")));
        assert_eq!(node_env_for(NodeManager::System, "18", "v18.20.1").warning, None);
        assert_eq!(
            node_env_for(NodeManager::System, "18", "v22.1.0").warning.as_deref(),
            Some("System Node v22.1.0 may not satisfy engines.node (18). Install fnm or set a version manager.")
        );
        assert!(node_env_for(NodeManager::System, "18", "").warning.unwrap().starts_with("System Node v may"));
        assert_eq!(wrap_command("", "npm run dev"), "npm run dev");
        assert_eq!(wrap_command("nvm use 18 && ", "npm run dev"), "nvm use 18 && npm run dev");
    }
}
