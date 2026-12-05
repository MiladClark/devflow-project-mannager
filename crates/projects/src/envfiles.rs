//! Port of electron/ipc/envfiles.ts — list/read/write `.env*` files in a
//! project, preserving comments, blank lines and untouched lines exactly.

use std::path::{Path, PathBuf, MAIN_SEPARATOR};
use std::sync::OnceLock;

use devflow_core::{handle_blocking, store, Args, Value};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::jsutil::{js_trim, split_lines, JS_DOT, JS_WS_CLASS};

/// `/^\.env(\.[\w.-]+)?$/` (JS `\w` is ASCII-only)
fn env_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\.env(\.[A-Za-z0-9_.-]+)?$").expect("static regex"))
}

/// `/^\s*(export\s+)?([A-Za-z_][A-Za-z0-9_.]*)\s*=(.*)$/` with JS `\s` and `.` semantics.
fn pair_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        let ws = format!("[{JS_WS_CLASS}]");
        Regex::new(&format!(r"^{ws}*(export{ws}+)?([A-Za-z_][A-Za-z0-9_.]*){ws}*=({JS_DOT}*)$")).expect("static regex")
    })
}

/// `EnvLine`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvLine {
    /// 'pair' | 'comment' | 'blank' | 'raw'
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(default)]
    pub raw: String,
}

impl EnvLine {
    fn simple(kind: &str, raw: &str) -> Self {
        Self { kind: kind.into(), key: None, value: None, raw: raw.into() }
    }
}

/// `EnvFileInfo`
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EnvFileInfo {
    pub name: String,
    pub size: u64,
    /// `stat.mtimeMs` (fractional milliseconds)
    pub mtime: f64,
}

/// `parseEnv(content)`
pub fn parse_env(content: &str) -> Vec<EnvLine> {
    split_lines(content)
        .into_iter()
        .map(|raw| {
            let t = js_trim(raw);
            if t.is_empty() {
                return EnvLine::simple("blank", raw);
            }
            if t.starts_with('#') {
                return EnvLine::simple("comment", raw);
            }
            match pair_re().captures(raw) {
                Some(m) => EnvLine {
                    kind: "pair".into(),
                    key: Some(m[2].to_string()),
                    value: Some(m[3].to_string()),
                    raw: raw.to_string(),
                },
                None => EnvLine::simple("raw", raw),
            }
        })
        .collect()
}

/// `serializeEnv(lines)` — untouched pairs keep their exact original text; an
/// edited pair is rewritten as `KEY=value`, keeping a leading `export `.
pub fn serialize_env(lines: &[EnvLine]) -> String {
    serialize_env_with(lines, "\n")
}

/// [`serialize_env`] joined with `eol` (`"\r\n"` keeps a CRLF file CRLF).
pub fn serialize_env_with(lines: &[EnvLine], eol: &str) -> String {
    lines
        .iter()
        .map(|l| {
            if l.kind == "pair" {
                if let Some(key) = &l.key {
                    let mut export = false;
                    if let Some(m) = pair_re().captures(&l.raw) {
                        if &m[2] == key.as_str() && l.value.as_deref() == Some(&m[3]) {
                            return l.raw.clone();
                        }
                        export = m.get(1).is_some();
                    }
                    let prefix = if export { "export " } else { "" };
                    return format!("{prefix}{key}={}", l.value.as_deref().unwrap_or(""));
                }
            }
            l.raw.clone()
        })
        .collect::<Vec<_>>()
        .join(eol)
}

/// True when the text uses Windows line endings (so a rewrite keeps them).
pub fn uses_crlf(content: &str) -> bool {
    content.contains("\r\n")
}

/// Previous versions of env files are kept OUTSIDE the project (they hold
/// secrets and must never end up in git): `<data dir>/backups/env/<project>/`,
/// the newest [`KEEP_BACKUPS`] per file.
const KEEP_BACKUPS: usize = 10;

fn backups_root() -> PathBuf {
    devflow_core::host::try_host().map(|h| h.data_dir()).unwrap_or_else(std::env::temp_dir).join("backups").join("env")
}

fn safe_segment(s: &str) -> String {
    let out: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    if out.is_empty() {
        "project".into()
    } else {
        out
    }
}

/// Copy `file` into the backup folder for `project_key`; returns the copy's path.
pub fn backup_env_file(file: &Path, project_key: &str) -> std::io::Result<Option<PathBuf>> {
    if !file.is_file() {
        return Ok(None);
    }
    let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| ".env".into());
    let dir = backups_root().join(safe_segment(project_key));
    std::fs::create_dir_all(&dir)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%.3f");
    let dest = dir.join(format!("{name}.{stamp}.bak"));
    std::fs::copy(file, &dest)?;
    // prune: keep the newest KEEP_BACKUPS copies of this file
    let prefix = format!("{name}.");
    let mut copies: Vec<PathBuf> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name().map(|n| n.to_string_lossy().into_owned()).is_some_and(|n| {
                // ".env.local.2024…bak" must not count as a copy of ".env"
                n.starts_with(&prefix) && n.ends_with(".bak") && n[prefix.len()..].starts_with(|c: char| c.is_ascii_digit())
            })
        })
        .collect();
    copies.sort();
    while copies.len() > KEEP_BACKUPS {
        let _ = std::fs::remove_file(copies.remove(0));
    }
    Ok(Some(dest))
}

/// `path.resolve(p)` — absolute, normalized, no trailing separator (except a root).
fn resolve_abs(p: &Path) -> PathBuf {
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let s = abs.to_string_lossy().into_owned();
    let trimmed = s.trim_end_matches(['\\', '/']);
    // keep "C:\" / "\" intact
    if trimmed.is_empty() || trimmed.ends_with(':') {
        abs
    } else {
        PathBuf::from(trimmed)
    }
}

/// `resolveEnvPath(projectId, fileName)` → env file inside the project root.
fn resolve_env_path(project_id: &str, file_name: &str) -> Result<PathBuf, &'static str> {
    let project = store::project(project_id).ok_or("Project not found")?;
    resolve_in_root(&project.path, file_name)
}

fn resolve_in_root(project_path: &str, file_name: &str) -> Result<PathBuf, &'static str> {
    if !env_name_re().is_match(file_name) {
        return Err("Invalid env file name");
    }
    let root = resolve_abs(Path::new(project_path));
    let file = resolve_abs(&root.join(file_name));
    let root_prefix = format!("{}{MAIN_SEPARATOR}", root.to_string_lossy());
    if !file.to_string_lossy().starts_with(&root_prefix) {
        return Err("Invalid path");
    }
    Ok(file)
}

/// `env:listFiles`
pub fn list_env_files(project_path: &Path) -> Vec<EnvFileInfo> {
    let list = || -> std::io::Result<Vec<EnvFileInfo>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(project_path)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            // `.env.devflow.bak` = a backup left in the project by older versions
            if !env_name_re().is_match(&name) || name.ends_with(".devflow.bak") || name.ends_with(".bak") {
                continue;
            }
            let st = std::fs::metadata(project_path.join(&name))?;
            let mtime = st
                .modified()?
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64() * 1000.0)
                .unwrap_or(0.0);
            out.push(EnvFileInfo { name, size: st.len(), mtime });
        }
        out.sort_by(|a, b| devflow_sys::scripts::locale_compare(&a.name, &b.name));
        Ok(out)
    };
    list().unwrap_or_default()
}

fn read_env(project_id: &str, file_name: &str) -> Value {
    let file = match resolve_env_path(project_id, file_name) {
        Ok(f) => f,
        Err(e) => return json!({ "ok": false, "error": e }),
    };
    match std::fs::read(&file) {
        // readFileSync(…, 'utf-8') decodes lossily
        Ok(bytes) => json!({ "ok": true, "lines": parse_env(&String::from_utf8_lossy(&bytes)) }),
        Err(e) => json!({ "ok": false, "error": e.to_string() }),
    }
}

/// `env:write` result `{ ok, backupPath?, error? }`. An existing file is
/// backed up first (outside the project) and keeps its line endings.
pub fn write_env_file(file: &Path, lines: &[EnvLine], project_key: &str) -> Value {
    let write = || -> std::io::Result<Option<String>> {
        let existing = if file.is_file() { Some(String::from_utf8_lossy(&std::fs::read(file)?).into_owned()) } else { None };
        let backup = backup_env_file(file, project_key)?.map(|p| p.to_string_lossy().into_owned());
        let eol = if existing.as_deref().is_some_and(uses_crlf) { "\r\n" } else { "\n" };
        std::fs::write(file, serialize_env_with(lines, eol))?;
        Ok(backup)
    };
    match write() {
        Ok(Some(b)) => json!({ "ok": true, "backupPath": b }),
        Ok(None) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "error": friendly_io_error(&e) }),
    }
}

/// Windows reports a file held open by another program as "os error 32".
pub fn friendly_io_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32) | Some(33) => "The file is locked by another program (an editor or a running dev server). Close it and try again.".into(),
        Some(5) => "Access denied — the file is read-only or needs administrator rights.".into(),
        _ => e.to_string(),
    }
}

pub fn register() {
    handle_blocking("env:listFiles", |a: Args| {
        let id = a.str(0)?;
        Ok(match store::project(&id) {
            Some(p) => list_env_files(Path::new(&p.path)),
            None => vec![],
        })
    });

    handle_blocking("env:read", |a: Args| {
        let id = a.str(0)?;
        let name = a.opt_str(1).unwrap_or_default();
        Ok(read_env(&id, &name))
    });

    handle_blocking("env:write", |a: Args| {
        let id = a.str(0)?;
        let name = a.opt_str(1).unwrap_or_default();
        let file = match resolve_env_path(&id, &name) {
            Ok(f) => f,
            Err(e) => return Ok(json!({ "ok": false, "error": e })),
        };
        let lines: Vec<EnvLine> = match a.raw(2) {
            Value::Array(_) => match serde_json::from_value(a.raw(2).clone()) {
                Ok(l) => l,
                Err(_) => return Ok(json!({ "ok": false, "error": "Invalid content" })),
            },
            _ => return Ok(json!({ "ok": false, "error": "Invalid content" })),
        };
        Ok(write_env_file(&file, &lines, &id))
    });
}

/// Validate an env file name and resolve it inside `project_path` (shared
/// with connections:apply, which takes the file name from the renderer).
pub fn env_file_in(project_path: &str, file_name: &str) -> Result<PathBuf, &'static str> {
    resolve_in_root(project_path, file_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::tests::TempDir;

    const SAMPLE: &str = "# Database\r\nDATABASE_URL=postgres://u:p@localhost/db\r\n\r\nexport  API_KEY = abc=def \r\n  # indented comment\r\nnot a pair\r\nEMPTY=\r\nweird.key=1\r\n";

    #[test]
    fn parse_classifies_lines() {
        let lines = parse_env(SAMPLE);
        let kinds: Vec<&str> = lines.iter().map(|l| l.kind.as_str()).collect();
        assert_eq!(kinds, vec!["comment", "pair", "blank", "pair", "comment", "raw", "pair", "pair", "blank"]);
        assert_eq!(lines[1].key.as_deref(), Some("DATABASE_URL"));
        assert_eq!(lines[1].value.as_deref(), Some("postgres://u:p@localhost/db"));
        assert_eq!(lines[3].key.as_deref(), Some("API_KEY"));
        assert_eq!(lines[3].value.as_deref(), Some(" abc=def "));
        assert_eq!(lines[3].raw, "export  API_KEY = abc=def ");
        assert_eq!(lines[6].value.as_deref(), Some(""));
        assert_eq!(lines[7].key.as_deref(), Some("weird.key"));
        // a BOM is JS whitespace: still a pair
        let bom = parse_env("\u{FEFF}A=1");
        assert_eq!(bom[0].kind, "pair");
        assert_eq!(bom[0].key.as_deref(), Some("A"));
        // lone CR inside a line: JS `.` does not match it → raw
        assert_eq!(parse_env("A=b\rc")[0].kind, "raw");
    }

    #[test]
    fn round_trip_preserves_untouched_lines() {
        let lines = parse_env(SAMPLE);
        // CRLF becomes LF (TS joined with "\n"), everything else is byte-identical
        assert_eq!(serialize_env(&lines), SAMPLE.replace("\r\n", "\n"));
    }

    #[test]
    fn edited_and_new_pairs_are_rewritten() {
        let mut lines = parse_env("# c\nexport A = 1\nB=2\n");
        lines[1].value = Some("42".into()); // edited value → normalized "KEY=value", `export ` kept
        lines.insert(3, EnvLine { kind: "pair".into(), key: Some("NEW".into()), value: None, raw: String::new() });
        lines.push(EnvLine { kind: "comment".into(), key: None, value: None, raw: "# tail".into() });
        assert_eq!(serialize_env(&lines), "# c\nexport A=42\nB=2\nNEW=\n\n# tail");
        // a renamed key is a rewrite too
        let mut renamed = parse_env("OLD=1");
        renamed[0].key = Some("NEW".into());
        assert_eq!(serialize_env(&renamed), "NEW=1");
        assert_eq!(serialize_env_with(&parse_env("A=1\nB=2\n"), "\r\n"), "A=1\r\nB=2\r\n");
        // a pair without a key falls back to its raw text
        let keyless = vec![EnvLine { kind: "pair".into(), key: None, value: Some("x".into()), raw: "RAW".into() }];
        assert_eq!(serialize_env(&keyless), "RAW");
    }

    #[test]
    fn deserializes_renderer_lines() {
        let v = json!([{ "type": "pair", "key": "", "value": "", "raw": "" }, { "type": "comment", "raw": "# x" }]);
        let lines: Vec<EnvLine> = serde_json::from_value(v).unwrap();
        assert_eq!(serialize_env(&lines), "=\n# x");
        let out = serde_json::to_value(parse_env("# x")).unwrap();
        assert_eq!(out, json!([{ "type": "comment", "raw": "# x" }]));
    }

    #[test]
    fn env_file_names_and_paths() {
        for ok in [".env", ".env.local", ".env.development.local", ".env.prod-1"] {
            assert!(env_name_re().is_match(ok), "{ok}");
        }
        for bad in ["env", ".envrc", ".env.", "..env", ".env/../x", ".env.a b", "x.env"] {
            assert!(!env_name_re().is_match(bad), "{bad}");
        }
        let t = TempDir::new("envpath");
        let f = resolve_in_root(&t.str(), ".env.local").unwrap();
        assert_eq!(f, resolve_abs(t.path()).join(".env.local"));
        assert_eq!(resolve_in_root(&t.str(), "../.env").unwrap_err(), "Invalid env file name");
    }

    #[test]
    fn list_and_write_files() {
        let t = TempDir::new("envfiles");
        std::fs::write(t.path().join(".env.local"), "A=1").unwrap();
        std::fs::write(t.path().join(".env"), "B=2\n").unwrap();
        std::fs::write(t.path().join("README.md"), "x").unwrap();
        // backups left in the project by older versions are not offered for editing
        std::fs::write(t.path().join(".env.devflow.bak"), "OLD=1").unwrap();
        let files = list_env_files(t.path());
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec![".env", ".env.local"]);
        assert_eq!(files[0].size, 4);
        assert!(files[0].mtime > 0.0);

        let key = format!("test-{}", std::process::id());
        let file = t.path().join(".env");
        let mut lines = parse_env(&std::fs::read_to_string(&file).unwrap());
        lines[0].value = Some("3".into());
        let res = write_env_file(&file, &lines, &key);
        assert_eq!(res["ok"], true);
        let bak = PathBuf::from(res["backupPath"].as_str().unwrap());
        // the backup lives outside the project folder
        assert!(!bak.starts_with(t.path()), "{bak:?}");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "B=2\n");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "B=3\n");
        assert!(!t.path().join(".env.devflow.bak.devflow.bak").exists());

        // a CRLF file stays CRLF after an edit
        let crlf = t.path().join(".env.local");
        std::fs::write(&crlf, "A=1\r\nB=2\r\n").unwrap();
        let mut lines = parse_env(&std::fs::read_to_string(&crlf).unwrap());
        lines[1].value = Some("9".into());
        assert_eq!(write_env_file(&crlf, &lines, &key)["ok"], true);
        assert_eq!(std::fs::read_to_string(&crlf).unwrap(), "A=1\r\nB=9\r\n");

        let fresh = t.path().join(".env.test");
        let res = write_env_file(&fresh, &parse_env("X=1"), &key);
        assert_eq!(res, json!({ "ok": true }));
        assert_eq!(list_env_files(&t.path().join("missing")), vec![]);

        // only the newest KEEP_BACKUPS copies are kept. The backup root follows the
        // global host, which ipc_tests installs while this test runs in parallel: if
        // it moved mid-loop, run the loop again in the new place.
        let _ = std::fs::remove_dir_all(bak.parent().unwrap());
        let mut checked = false;
        for _attempt in 0..3 {
            let mut dirs = Vec::new();
            for i in 0..(KEEP_BACKUPS + 3) {
                std::fs::write(&file, format!("B={i}\n")).unwrap();
                let p = backup_env_file(&file, &key).unwrap().expect("the file exists, so it is backed up");
                dirs.push(p.parent().unwrap().to_path_buf());
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let dir = dirs.last().unwrap().clone();
            let moved = dirs.iter().any(|d| *d != dir);
            if !moved {
                let count = std::fs::read_dir(&dir)
                    .unwrap()
                    .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with(".env.2"))
                    .count();
                assert_eq!(count, KEEP_BACKUPS);
                let _ = std::fs::remove_dir_all(&dir);
                checked = true;
                break;
            }
            for d in dirs {
                let _ = std::fs::remove_dir_all(d);
            }
        }
        assert!(checked, "the backup folder kept moving");
    }
}
