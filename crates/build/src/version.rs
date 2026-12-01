//! Version resolution / validation and export naming (port of `electron/lib/buildVersion.ts`).
//! Includes the subset of npm `semver` it relies on: strict `valid` and `inc`.

use std::sync::OnceLock;

use regex::Regex;

use crate::types::{BuildConfig, IncrementType, VersionSource};

pub const DEFAULT_NAMING_TEMPLATE: &str = "{appName}-{version}-{platform}-{arch}";

/// `Number.MAX_SAFE_INTEGER` — npm semver rejects larger numeric parts.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const MAX_LENGTH: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ident {
    Num(u64),
    Str(String),
}

impl std::fmt::Display for Ident {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ident::Num(n) => write!(f, "{n}"),
            Ident::Str(s) => f.write_str(s),
        }
    }
}

/// A parsed npm-semver version (build metadata dropped, as `format()` does).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pre: Vec<Ident>,
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.pre.is_empty() {
            let parts: Vec<String> = self.pre.iter().map(|i| i.to_string()).collect();
            write!(f, "-{}", parts.join("."))?;
        }
        Ok(())
    }
}

fn full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // ASCII digits only, like JS `\d`
        let num = r"0|[1-9][0-9]*";
        let pre_id = r"(?:0|[1-9][0-9]*|[0-9]*[a-zA-Z-][a-zA-Z0-9-]*)";
        Regex::new(&format!(
            r"^v?({num})\.({num})\.({num})(?:-({pre_id}(?:\.{pre_id})*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$"
        ))
        .expect("valid regex")
    })
}

/// `new SemVer(v)` (strict): trimmed, optional leading `v`, ≤ 256 chars.
pub fn parse(v: &str) -> Option<SemVer> {
    if v.len() > MAX_LENGTH {
        return None;
    }
    let caps = full_re().captures(v.trim())?;
    let num = |i: usize| caps[i].parse::<u64>().ok().filter(|n| *n <= MAX_SAFE_INTEGER);
    let pre = match caps.get(4) {
        None => vec![],
        Some(m) => m
            .as_str()
            .split('.')
            .map(|id| {
                if !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) {
                    match id.parse::<u64>() {
                        Ok(n) if n < MAX_SAFE_INTEGER => Ident::Num(n),
                        _ => Ident::Str(id.to_string()),
                    }
                } else {
                    Ident::Str(id.to_string())
                }
            })
            .collect(),
    };
    Some(SemVer { major: num(1)?, minor: num(2)?, patch: num(3)?, pre })
}

/// `semver.valid(v)`.
pub fn valid(v: &str) -> Option<String> {
    parse(v).map(|s| s.to_string())
}

impl SemVer {
    fn inc_patch(&mut self) {
        if self.pre.is_empty() {
            self.patch += 1;
        }
        self.pre.clear();
    }

    /// The `'pre'` step of npm semver's `inc` (identifierBase undefined → base 0).
    fn inc_pre(&mut self, identifier: &str) {
        if self.pre.is_empty() {
            self.pre = vec![Ident::Num(0)];
        } else {
            let mut bumped = false;
            for id in self.pre.iter_mut().rev() {
                if let Ident::Num(n) = id {
                    *n += 1;
                    bumped = true;
                    break;
                }
            }
            if !bumped {
                self.pre.push(Ident::Num(0));
            }
        }
        if !identifier.is_empty() {
            let wanted = vec![Ident::Str(identifier.to_string()), Ident::Num(0)];
            if self.pre.first() == Some(&Ident::Str(identifier.to_string())) {
                // 1.2.0-beta.1 → 1.2.0-beta.2; 1.2.0-beta.foo → 1.2.0-beta.0
                if !matches!(self.pre.get(1), Some(Ident::Num(_))) {
                    self.pre = wanted;
                }
            } else {
                self.pre = wanted;
            }
        }
    }

    /// `semver.inc(v, type, identifier)` on a parsed version.
    pub fn inc(&mut self, kind: IncrementType, identifier: &str) {
        match kind {
            IncrementType::Major => {
                if self.minor != 0 || self.patch != 0 || self.pre.is_empty() {
                    self.major += 1;
                }
                self.minor = 0;
                self.patch = 0;
                self.pre.clear();
            }
            IncrementType::Minor => {
                if self.patch != 0 || self.pre.is_empty() {
                    self.minor += 1;
                }
                self.patch = 0;
                self.pre.clear();
            }
            IncrementType::Patch => self.inc_patch(),
            IncrementType::Prerelease => {
                if self.pre.is_empty() {
                    self.inc_patch();
                }
                self.inc_pre(identifier);
            }
        }
    }
}

/// `semver.inc(version, type[, identifier])` → `None` for an invalid version.
pub fn inc(version: &str, kind: IncrementType, identifier: &str) -> Option<String> {
    let mut v = parse(version)?;
    v.inc(kind, identifier);
    Some(v.to_string())
}

/// `resolveVersion(config, packageJsonVersion)` — the effective build version
/// for the config's `versionSource`.
pub fn resolve_version(config: &BuildConfig, package_json_version: &str) -> String {
    match config.version_source {
        VersionSource::Manual => config.version.clone(),
        VersionSource::Package => package_json_version.to_string(),
        VersionSource::Increment => {
            let base = if package_json_version.is_empty() { "0.1.0" } else { package_json_version };
            let kind = config.increment_type.unwrap_or(IncrementType::Patch);
            let identifier = if kind == IncrementType::Prerelease { "beta" } else { "" };
            inc(base, kind, identifier).unwrap_or_else(|| base.to_string())
        }
    }
}

/// `isValidVersion(v)`.
pub fn is_valid_version(v: &str) -> bool {
    static LOOSE: OnceLock<Regex> = OnceLock::new();
    let re = LOOSE.get_or_init(|| Regex::new(r"^\d+\.\d+\.\d+(-[\w.]+)?$").expect("valid regex"));
    // JS `\d`/`\w` are ASCII-only
    valid(v).is_some() || (v.trim().is_ascii() && re.is_match(v.trim()))
}

/// Values substituted into an export naming template.
pub struct NamingVars<'a> {
    pub app_name: &'a str,
    pub version: &'a str,
    pub platform: &'a str,
    pub arch: &'a str,
}

/// `applyNamingTemplate(template, vars)` — replaces every `{appName}`,
/// `{version}`, `{platform}`, `{arch}`.
pub fn apply_naming_template(template: &str, vars: &NamingVars) -> String {
    template
        .replace("{appName}", vars.app_name)
        .replace("{version}", vars.version)
        .replace("{platform}", vars.platform)
        .replace("{arch}", vars.arch)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(source: VersionSource, kind: Option<IncrementType>, version: &str) -> BuildConfig {
        BuildConfig { version_source: source, increment_type: kind, version: version.into(), ..Default::default() }
    }

    #[test]
    fn semver_valid() {
        assert_eq!(valid("1.2.3").as_deref(), Some("1.2.3"));
        assert_eq!(valid(" v1.2.3-beta.1+build.5 ").as_deref(), Some("1.2.3-beta.1"));
        assert_eq!(valid("01.2.3"), None);
        assert_eq!(valid("1.2"), None);
        assert_eq!(valid("1.2.3-01"), None);
        assert_eq!(valid("=1.2.3"), None);
        assert_eq!(valid("9007199254740992.0.0"), None);
    }

    #[test]
    fn semver_inc_basic() {
        use IncrementType::*;
        assert_eq!(inc("1.2.3", Patch, "").as_deref(), Some("1.2.4"));
        assert_eq!(inc("1.2.3", Minor, "").as_deref(), Some("1.3.0"));
        assert_eq!(inc("1.2.3", Major, "").as_deref(), Some("2.0.0"));
        assert_eq!(inc("1.2.3-beta.2", Patch, "").as_deref(), Some("1.2.3"));
        assert_eq!(inc("1.2.0-beta.2", Minor, "").as_deref(), Some("1.2.0"));
        assert_eq!(inc("1.2.1-beta.2", Minor, "").as_deref(), Some("1.3.0"));
        assert_eq!(inc("2.0.0-rc.1", Major, "").as_deref(), Some("2.0.0"));
        assert_eq!(inc("2.1.0-rc.1", Major, "").as_deref(), Some("3.0.0"));
        assert_eq!(inc("v1.2.3+meta", Patch, "").as_deref(), Some("1.2.4"));
        assert_eq!(inc("not-a-version", Patch, ""), None);
    }

    #[test]
    fn semver_inc_prerelease_beta() {
        use IncrementType::Prerelease;
        assert_eq!(inc("1.2.3", Prerelease, "beta").as_deref(), Some("1.2.4-beta.0"));
        assert_eq!(inc("1.2.4-beta.0", Prerelease, "beta").as_deref(), Some("1.2.4-beta.1"));
        assert_eq!(inc("1.2.4-beta", Prerelease, "beta").as_deref(), Some("1.2.4-beta.0"));
        assert_eq!(inc("1.2.4-alpha.3", Prerelease, "beta").as_deref(), Some("1.2.4-beta.0"));
        assert_eq!(inc("1.2.4-beta.x", Prerelease, "beta").as_deref(), Some("1.2.4-beta.0"));
        assert_eq!(inc("1.2.4-1", Prerelease, "beta").as_deref(), Some("1.2.4-beta.0"));
        assert_eq!(inc("1.2.4-beta.1.rc", Prerelease, "beta").as_deref(), Some("1.2.4-beta.2.rc"));
        assert_eq!(inc("1.2.4-1", Prerelease, "").as_deref(), Some("1.2.4-2"));
    }

    #[test]
    fn resolve_version_sources() {
        assert_eq!(resolve_version(&cfg(VersionSource::Manual, None, "9.9.9"), "1.0.0"), "9.9.9");
        assert_eq!(resolve_version(&cfg(VersionSource::Package, None, "9.9.9"), "1.0.0"), "1.0.0");
        assert_eq!(resolve_version(&cfg(VersionSource::Increment, None, ""), "1.0.0"), "1.0.1");
        assert_eq!(resolve_version(&cfg(VersionSource::Increment, Some(IncrementType::Minor), ""), "1.0.5"), "1.1.0");
        assert_eq!(resolve_version(&cfg(VersionSource::Increment, Some(IncrementType::Major), ""), "1.0.5"), "2.0.0");
        assert_eq!(resolve_version(&cfg(VersionSource::Increment, Some(IncrementType::Prerelease), ""), "1.0.5"), "1.0.6-beta.0");
        assert_eq!(resolve_version(&cfg(VersionSource::Increment, None, ""), ""), "0.1.1");
        assert_eq!(resolve_version(&cfg(VersionSource::Increment, None, ""), "latest"), "latest");
    }

    #[test]
    fn version_validation() {
        assert!(is_valid_version("1.0.0"));
        assert!(is_valid_version("v1.0.0"));
        assert!(is_valid_version(" 1.0.0-beta.1 "));
        assert!(is_valid_version("01.0.0"));
        assert!(is_valid_version("1.0.0-beta_2"));
        assert!(!is_valid_version("1.0"));
        assert!(!is_valid_version(""));
        assert!(!is_valid_version("1.0.0 beta"));
        assert!(!is_valid_version("１.0.0"));
    }

    #[test]
    fn naming_template() {
        let vars = NamingVars { app_name: "My App", version: "1.2.3", platform: "win", arch: "x64" };
        assert_eq!(apply_naming_template(DEFAULT_NAMING_TEMPLATE, &vars), "My App-1.2.3-win-x64");
        assert_eq!(apply_naming_template("{appName}_{appName}/{arch}-{other}", &vars), "My App_My App/x64-{other}");
    }
}
