//! Update discovery (port of `electron/lib/updates.ts` plus the GitHub half of
//! electron-updater): DevTune says which version is current (policy:
//! required flag, release notes); GitHub's `latest.yml`/`beta.yml` next to the
//! NSIS installer names the artifact and its SHA-512. Both must agree.

use std::time::Duration;

use devflow_core::{json, Value};
use serde_json::Map;

use crate::util::{self, js_truthy, put};

pub const GITHUB_OWNER: &str = "MiladClark";
pub const GITHUB_REPO: &str = "devflow-project-mannager";

/// `getUpdateChannel()`
pub fn update_channel() -> &'static str {
    if crate::licensing::update_entitlements().beta_channel {
        "beta"
    } else {
        "stable"
    }
}

/// `normalizeVersion(v)` — trim and drop a leading `v`/`V`.
pub fn normalize_version(v: &str) -> String {
    let t = v.trim();
    t.strip_prefix('v').or_else(|| t.strip_prefix('V')).unwrap_or(t).to_string()
}

/// `checkForUpdates(serverUrl)` → `UpdateCheckResult` JSON.
pub async fn check_for_updates(server_url: Option<String>) -> Value {
    let current = util::app_version();
    let base = server_url.filter(|s| !s.is_empty()).unwrap_or_else(crate::licensing::default_server_url);
    let channel = update_channel();
    let fail = |error: String| json!({ "ok": false, "currentVersion": current, "error": error });

    let mut url = match reqwest::Url::parse(&base).and_then(|b| b.join("/api/updates/check")) {
        Ok(u) => u,
        Err(_) => return fail("Invalid URL".into()),
    };
    url.query_pairs_mut()
        .append_pair("product", "devflow")
        .append_pair("channel", channel)
        .append_pair("version", &current)
        // distinct per-arch platform ids; Windows builds are always 'windows'
        .append_pair("platform", "windows");

    let res = match util::http().get(url).timeout(Duration::from_secs(15)).send().await {
        Ok(r) => r,
        // Node: /fetch failed|ECONNREFUSED|timeout|abort/i → friendly text; every
        // reqwest transport error corresponds to undici's "fetch failed".
        Err(_) => return fail("Could not reach the DevTune server.".into()),
    };
    let status = res.status();
    if !status.is_success() {
        return json!({ "ok": false, "error": format!("Server error (HTTP {})", status.as_u16()), "currentVersion": current });
    }
    let body = match res.json::<Value>().await {
        Ok(v) => v,
        Err(e) if e.is_timeout() => return fail("Could not reach the DevTune server.".into()),
        Err(e) => return fail(e.to_string()),
    };
    parse_check_response(&current, &body)
}

/// Shape a DevTune `/api/updates/check` body like the TS did.
pub fn parse_check_response(current: &str, body: &Value) -> Value {
    let mut out = Map::new();
    out.insert("ok".into(), json!(true));
    out.insert("currentVersion".into(), json!(current));
    out.insert("updateAvailable".into(), json!(body.get("update_available").map(js_truthy).unwrap_or(false)));
    out.insert("required".into(), json!(body.get("required").map(js_truthy).unwrap_or(false)));
    put(&mut out, "severity", body.get("severity").cloned());
    if let Some(l) = body.get("latest").filter(|l| js_truthy(l)) {
        let mut latest = Map::new();
        for (k, src) in [
            ("version", "version"),
            ("downloadUrl", "download_url"),
            ("checksum", "checksum"),
            ("sizeBytes", "size_bytes"),
            ("releaseNotes", "release_notes"),
            ("releasedAt", "released_at"),
        ] {
            put(&mut latest, k, l.get(src).cloned());
        }
        out.insert("latest".into(), Value::Object(latest));
    }
    Value::Object(out)
}

// ---------------------------------------------------------------- latest.yml

#[derive(Debug, Clone, Default, PartialEq)]
pub struct YmlFile {
    pub url: String,
    pub sha512: Option<String>,
    pub size: Option<u64>,
}

/// The parts of electron-builder's `latest.yml` the updater uses.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LatestYml {
    pub version: Option<String>,
    pub files: Vec<YmlFile>,
    pub path: Option<String>,
    pub sha512: Option<String>,
    pub release_date: Option<String>,
}

fn unquote(raw: &str) -> String {
    let v = raw.trim();
    if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        return v[1..v.len() - 1].replace("''", "'");
    }
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut out = String::new();
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(o) => out.push(o),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    // plain scalar: drop a trailing ` # comment`
    match v.find(" #") {
        Some(i) => v[..i].trim_end().to_string(),
        None => v.to_string(),
    }
}

fn split_kv(s: &str) -> Option<(&str, &str)> {
    let i = s.find(':')?;
    let (k, rest) = s.split_at(i);
    let rest = &rest[1..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None; // `http://…` style values are not keys
    }
    Some((k.trim(), rest.trim()))
}

fn is_block_scalar(v: &str) -> bool {
    v.starts_with('|') || v.starts_with('>')
}

/// Minimal parser for electron-builder update manifests (block mappings,
/// the `files:` sequence, quoted/plain scalars; block scalars are skipped).
pub fn parse_latest_yml(text: &str) -> LatestYml {
    #[derive(PartialEq)]
    enum Mode {
        Top,
        Files,
        Skip,
    }
    let mut out = LatestYml::default();
    let mut mode = Mode::Top;
    let mut item: Option<YmlFile> = None;
    let mut skip_deeper_than: Option<usize> = None;

    let set_file = |f: &mut YmlFile, k: &str, v: &str| match k {
        "url" => f.url = unquote(v),
        "sha512" => f.sha512 = Some(unquote(v)),
        "size" => f.size = unquote(v).parse().ok(),
        _ => {}
    };

    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let content = line.trim_start();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = line.len() - content.len();
        if let Some(d) = skip_deeper_than {
            if indent > d {
                continue;
            }
            skip_deeper_than = None;
        }
        if indent == 0 {
            if let Some(f) = item.take() {
                out.files.push(f);
            }
            if content == "---" {
                continue;
            }
            let Some((k, v)) = split_kv(content) else {
                mode = Mode::Skip;
                continue;
            };
            if is_block_scalar(v) {
                skip_deeper_than = Some(0);
                mode = Mode::Top;
                continue;
            }
            mode = Mode::Top;
            match k {
                "files" if v.is_empty() => mode = Mode::Files,
                "version" => out.version = Some(unquote(v)),
                "path" => out.path = Some(unquote(v)),
                "sha512" => out.sha512 = Some(unquote(v)),
                "releaseDate" => out.release_date = Some(unquote(v)),
                _ if v.is_empty() => mode = Mode::Skip, // nested mapping we don't use
                _ => {}
            }
            continue;
        }
        if mode != Mode::Files {
            continue;
        }
        let mut body = content;
        if let Some(rest) = content.strip_prefix("- ").or_else(|| (content == "-").then_some("")) {
            if let Some(f) = item.take() {
                out.files.push(f);
            }
            item = Some(YmlFile::default());
            body = rest.trim_start();
            if body.is_empty() {
                continue;
            }
        }
        if let (Some(f), Some((k, v))) = (item.as_mut(), split_kv(body)) {
            if is_block_scalar(v) {
                skip_deeper_than = Some(indent);
                continue;
            }
            set_file(f, k, v);
        }
    }
    if let Some(f) = item.take() {
        out.files.push(f);
    }
    out
}

/// The installer to download, resolved from GitHub release metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub version: String,
    pub url: String,
    pub file_name: String,
    /// base64 SHA-512 (electron-builder format)
    pub sha512: String,
    pub size: Option<u64>,
}

fn release_base(tag: &str) -> String {
    format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/download/{tag}/")
}

/// Choose the installer file + build its absolute download URL
/// (NsisUpdater: first `.exe` in `files`, else the first file, else `path`).
pub fn pick_artifact(yml: &LatestYml, tag: &str) -> Result<Artifact, String> {
    let version = yml.version.clone().unwrap_or_default();
    let file = yml
        .files
        .iter()
        .find(|f| f.url.to_ascii_lowercase().ends_with(".exe"))
        .or_else(|| yml.files.first())
        .cloned()
        .or_else(|| {
            yml.path.as_ref().map(|p| YmlFile { url: p.clone(), sha512: yml.sha512.clone(), size: None })
        })
        .filter(|f| !f.url.is_empty())
        .ok_or_else(|| "No files provided in the update info.".to_string())?;
    let sha512 = file
        .sha512
        .clone()
        .or_else(|| if yml.path.as_deref() == Some(file.url.as_str()) { yml.sha512.clone() } else { None })
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Update info is missing the sha512 checksum for {}.", file.url))?;
    let url = if file.url.starts_with("https://") || file.url.starts_with("http://") {
        reqwest::Url::parse(&file.url).map_err(|e| e.to_string())?
    } else {
        reqwest::Url::parse(&release_base(tag)).and_then(|b| b.join(&file.url)).map_err(|e| e.to_string())?
    };
    let file_name = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .map(|s| s.replace("%20", " "))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("DevFlow-Manager-Setup-{version}.exe"));
    Ok(Artifact { version, url: url.to_string(), file_name, sha512, size: file.size })
}

/// electron-updater `isUpdateAvailable` (no downgrades): strictly newer semver.
pub fn is_newer(latest: &str, current: &str) -> Result<bool, String> {
    let l = semver::Version::parse(&normalize_version(latest)).map_err(|_| {
        format!(
            "This file could not be downloaded, or the latest version (from update server) does not have a valid semver version: \"{latest}\""
        )
    })?;
    match semver::Version::parse(&normalize_version(current)) {
        Ok(c) => Ok(l > c),
        Err(_) => Ok(true),
    }
}

async fn fetch_text(url: &str) -> Result<String, String> {
    let res = util::http()
        .get(url)
        .header("Cache-Control", "no-cache")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = res.status();
    if !status.is_success() {
        return Err(format!("HttpError: {} {}", status.as_u16(), status.canonical_reason().unwrap_or("")));
    }
    res.text().await.map_err(|e| e.to_string())
}

/// Resolve the GitHub release metadata for `devtune_version` and enforce the
/// same agreement checks (and messages) as the TS updater.
pub async fn resolve_github_artifact(devtune_version: &str, channel: &str) -> Result<Artifact, String> {
    let tag = format!("v{}", normalize_version(devtune_version));
    let channel_file = if channel == "beta" { "beta.yml" } else { "latest.yml" };
    let mut files = vec![channel_file];
    if channel_file != "latest.yml" {
        files.push("latest.yml");
    }
    let mut candidates: Vec<String> = files.iter().map(|f| format!("{}{f}", release_base(&tag))).collect();
    candidates.extend(
        files.iter().map(|f| format!("https://github.com/{GITHUB_OWNER}/{GITHUB_REPO}/releases/latest/download/{f}")),
    );

    let mut last_err = String::new();
    let mut yml = None;
    for url in &candidates {
        match fetch_text(url).await {
            Ok(t) => {
                let parsed = parse_latest_yml(&t);
                if parsed.version.as_deref().is_some_and(|v| !v.is_empty()) {
                    yml = Some(parsed);
                    break;
                }
                last_err = format!("Cannot parse update info from {url}");
            }
            Err(e) => last_err = format!("Cannot find {channel_file} in the latest release artifacts ({url}): {e}"),
        }
    }
    let yml = yml.ok_or(last_err)?;
    let gh_version = yml.version.clone().unwrap_or_default();

    if !is_newer(&gh_version, &util::app_version())? {
        return Err(format!("GitHub does not advertise an installable update for {devtune_version}."));
    }
    if normalize_version(&gh_version) != normalize_version(devtune_version) {
        return Err(format!(
            "Release metadata mismatch: DevTune reports {devtune_version}, but GitHub advertises {gh_version}."
        ));
    }
    pick_artifact(&yml, &format!("v{}", normalize_version(&gh_version)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const YML: &str = "version: 0.2.0\r\nfiles:\r\n  - url: DevFlow-Manager_0.2.0_x64-setup.exe\r\n    sha512: 'abc+/=='\r\n    size: 12345\r\n  - url: DevFlow-Manager-0.2.0.zip\r\n    sha512: zzz\r\n    size: 9\r\npath: DevFlow-Manager_0.2.0_x64-setup.exe\r\nsha512: abc+/==\r\nreleaseNotes: |-\r\n  line one: with colon\r\n  - url: not-a-file.exe\r\nreleaseDate: '2026-11-30T10:00:00.000Z'\r\n";

    #[test]
    fn parses_latest_yml() {
        let y = parse_latest_yml(YML);
        assert_eq!(y.version.as_deref(), Some("0.2.0"));
        assert_eq!(y.files.len(), 2);
        assert_eq!(y.files[0].url, "DevFlow-Manager_0.2.0_x64-setup.exe");
        assert_eq!(y.files[0].sha512.as_deref(), Some("abc+/=="));
        assert_eq!(y.files[0].size, Some(12345));
        assert_eq!(y.files[1].size, Some(9));
        assert_eq!(y.path.as_deref(), Some("DevFlow-Manager_0.2.0_x64-setup.exe"));
        assert_eq!(y.release_date.as_deref(), Some("2026-11-30T10:00:00.000Z"));
    }

    #[test]
    fn parses_quoted_and_dash_newline_items() {
        let y = parse_latest_yml("version: \"1.0.0-beta.1\"\nfiles:\n  -\n    url: \"My App Setup.exe\"\n    sha512: x\nsha512: x\n");
        assert_eq!(y.version.as_deref(), Some("1.0.0-beta.1"));
        assert_eq!(y.files[0].url, "My App Setup.exe");
        let a = pick_artifact(&y, "v1.0.0-beta.1").unwrap();
        assert_eq!(
            a.url,
            "https://github.com/MiladClark/devflow-project-mannager/releases/download/v1.0.0-beta.1/My%20App%20Setup.exe"
        );
        assert_eq!(a.file_name, "My App Setup.exe");
    }

    #[test]
    fn picks_exe_artifact() {
        let y = LatestYml {
            version: Some("0.2.0".into()),
            files: vec![
                YmlFile { url: "a.zip".into(), sha512: Some("z".into()), size: None },
                YmlFile { url: "b-setup.exe".into(), sha512: Some("e".into()), size: Some(5) },
            ],
            ..Default::default()
        };
        let a = pick_artifact(&y, "v0.2.0").unwrap();
        assert_eq!(a.file_name, "b-setup.exe");
        assert_eq!(a.sha512, "e");
        assert_eq!(a.size, Some(5));
        let none = LatestYml { version: Some("1".into()), ..Default::default() };
        assert!(pick_artifact(&none, "v1").is_err());
        let legacy = LatestYml {
            version: Some("1.0.0".into()),
            path: Some("x.exe".into()),
            sha512: Some("s".into()),
            ..Default::default()
        };
        assert_eq!(pick_artifact(&legacy, "v1.0.0").unwrap().sha512, "s");
    }

    #[test]
    fn version_comparison() {
        assert_eq!(normalize_version(" v1.2.3 "), "1.2.3");
        assert!(is_newer("0.2.0", "0.1.30").unwrap());
        assert!(is_newer("v0.1.31", "0.1.30").unwrap());
        assert!(!is_newer("0.1.30", "0.1.30").unwrap());
        assert!(!is_newer("0.1.29", "0.1.30").unwrap(), "no downgrades");
        assert!(is_newer("1.0.0", "1.0.0-beta.2").unwrap());
        assert!(!is_newer("1.0.0-beta.2", "1.0.0").unwrap());
        assert!(is_newer("garbage", "1.0.0").is_err());
    }

    #[test]
    fn check_response_shape() {
        let body = json!({
            "update_available": 1, "required": null, "severity": "high",
            "latest": { "version": "0.2.0", "download_url": "https://x/y.exe", "release_notes": null, "size_bytes": 10 }
        });
        let r = parse_check_response("0.1.0", &body);
        assert_eq!(r["ok"], true);
        assert_eq!(r["updateAvailable"], true);
        assert_eq!(r["required"], false);
        assert_eq!(r["severity"], "high");
        assert_eq!(r["latest"]["downloadUrl"], "https://x/y.exe");
        assert!(r["latest"]["releaseNotes"].is_null());
        assert!(r["latest"].get("checksum").is_none());
        assert_eq!(r["latest"]["sizeBytes"], 10);
        let r = parse_check_response("0.1.0", &json!({ "update_available": false, "latest": null }));
        assert!(r.get("latest").is_none());
        assert!(r.get("severity").is_none());
    }
}
