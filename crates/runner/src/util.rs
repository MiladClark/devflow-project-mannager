//! Small helpers shared by the runner modules: JS-like value coercions, ANSI
//! stripping, output line splitting / incremental UTF-8 decoding, the spawn
//! PATH and a registry of auxiliary child processes (health scans, compose
//! commands) so quitting can kill them.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use devflow_core::proc;
use parking_lot::Mutex;
use regex::Regex;
use serde_json::Value;

/// Set once the app is quitting (shutdown / `internal:runner.stopAllForQuit`):
/// no new auxiliary children (health scans, compose) are started afterwards.
pub static QUITTING: AtomicBool = AtomicBool::new(false);

pub fn quitting() -> bool {
    QUITTING.load(Ordering::SeqCst)
}

// ---------------------------------------------------------------------------
// text helpers

/// `/\x1b\[[0-9;]*[A-Za-z]/g` (runner.ts `ANSI_RE`).
pub fn strip_ansi(s: &str) -> Cow<'_, str> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").expect("static regex"));
    if !s.contains('\x1b') {
        return Cow::Borrowed(s);
    }
    RE.replace_all(s, "")
}

/// JS `String.prototype.trim` (Unicode whitespace + BOM).
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}')
}

/// JS `String(value)` for JSON values.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => js_number_to_string(n.as_f64().unwrap_or(f64::NAN), n),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|x| if x.is_null() { String::new() } else { js_string(x) })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

fn js_number_to_string(f: f64, n: &serde_json::Number) -> String {
    if n.is_i64() || n.is_u64() {
        return n.to_string();
    }
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e21 {
        return format!("{}", f as i128);
    }
    f.to_string()
}

/// JS `Number(value)` for JSON values.
pub fn js_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => {
            let t = js_trim(s);
            if t.is_empty() {
                0.0
            } else {
                t.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Array(a) if a.is_empty() => 0.0,
        Value::Array(a) if a.len() == 1 => js_number(&Value::String(js_string(&a[0]))),
        _ => f64::NAN,
    }
}

/// `Number.parseInt(s, 10)` → `None` for NaN.
pub fn parse_int_prefix(s: &str) -> Option<i64> {
    let t = js_trim(s);
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let end = digits.bytes().take_while(|b| b.is_ascii_digit()).count();
    if end == 0 {
        return None;
    }
    let n: i64 = digits[..end].parse().ok()?;
    Some(if neg { -n } else { n })
}

/// Node `path.join(base, rel)` for the common Windows case (normalises `/`,
/// drops trailing separators, `''` → `base`).
pub fn node_join(base: &str, rel: &str) -> String {
    let rel = rel.replace('/', "\\");
    let rel = rel.trim_matches('\\');
    let base = base.trim_end_matches(['\\', '/']);
    let joined = if rel.is_empty() || rel == "." { base.to_string() } else { format!("{base}\\{rel}") };
    joined.replace("\\.\\", "\\")
}

// ---------------------------------------------------------------------------
// spawn environment

/// Join two `;`-separated PATH lists, keeping `primary`'s order first and
/// dropping duplicates (case-insensitive, trailing `\` ignored).
pub fn merge_path_lists(primary: &str, extra: &str) -> String {
    let mut seen = HashSet::new();
    let mut out: Vec<&str> = Vec::new();
    for part in primary.split(';').chain(extra.split(';')) {
        let t = part.trim();
        if t.is_empty() {
            continue;
        }
        if seen.insert(t.trim_end_matches('\\').to_ascii_lowercase()) {
            out.push(t);
        }
    }
    out.join(";")
}

/// PATH for spawned dev servers / terminals: the process PATH first (what the
/// Electron build used via `process.env`), then any entries from the fresh
/// user + machine PATH (tools installed after DevFlow started). The preflight
/// in devflow-sys already resolves tools against the fresh PATH, so spawning
/// with it keeps "preflight passed" and "spawn works" consistent.
pub async fn spawn_path() -> String {
    let current = std::env::var("PATH").unwrap_or_default();
    let refreshed = tokio::task::spawn_blocking(devflow_sys::env::refreshed_path).await.unwrap_or_default();
    merge_path_lists(&current, &refreshed)
}

// ---------------------------------------------------------------------------
// output decoding

/// Splits a byte stream into lines (`\n`, optional trailing `\r` removed).
/// Incomplete trailing data stays pending until more bytes arrive or the
/// caller flushes it with [`LineSplitter::take_partial`].
#[derive(Debug, Default)]
pub struct LineSplitter {
    pending: Vec<u8>,
}

/// A pending partial line larger than this is emitted as-is (binary output).
const MAX_PARTIAL: usize = 64 * 1024;

impl LineSplitter {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut start = 0;
        while let Some(i) = self.pending[start..].iter().position(|&b| b == b'\n') {
            let end = start + i;
            let mut line = &self.pending[start..end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            out.push(proc::decode(line));
            start = end + 1;
        }
        self.pending.drain(..start);
        if self.pending.len() > MAX_PARTIAL {
            if let Some(p) = self.take_partial() {
                out.push(p);
            }
        }
        out
    }

    pub fn has_partial(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn take_partial(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let mut bytes = std::mem::take(&mut self.pending);
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        Some(proc::decode(&bytes))
    }
}

/// Incremental UTF-8 decoder (Node's `StringDecoder`): sequences split across
/// chunks are held back; invalid bytes become U+FFFD.
#[derive(Debug, Default)]
pub struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        let buf: Cow<'_, [u8]> = if self.pending.is_empty() {
            Cow::Borrowed(bytes)
        } else {
            let mut b = std::mem::take(&mut self.pending);
            b.extend_from_slice(bytes);
            Cow::Owned(b)
        };
        let mut out = String::with_capacity(buf.len());
        let mut rest: &[u8] = &buf;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{FFFD}');
                            rest = &rest[valid + n..];
                        }
                        None => {
                            self.pending = rest[valid..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    /// Whatever is left (an incomplete sequence) as replacement characters.
    pub fn finish(&mut self) -> String {
        let p = std::mem::take(&mut self.pending);
        if p.is_empty() {
            String::new()
        } else {
            String::from_utf8_lossy(&p).into_owned()
        }
    }
}

// ---------------------------------------------------------------------------
// auxiliary children (health scans, compose commands)

static NEXT_AUX: AtomicU64 = AtomicU64::new(1);

fn aux() -> &'static Mutex<HashMap<u64, u32>> {
    static A: LazyLock<Mutex<HashMap<u64, u32>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    &A
}

/// Keeps `pid` in the auxiliary-children registry while alive.
pub struct AuxGuard(u64);

impl Drop for AuxGuard {
    fn drop(&mut self) {
        aux().lock().remove(&self.0);
    }
}

pub fn track_aux(pid: u32) -> AuxGuard {
    let key = NEXT_AUX.fetch_add(1, Ordering::Relaxed);
    aux().lock().insert(key, pid);
    AuxGuard(key)
}

/// Kill every tracked auxiliary process tree and wait (bounded) until their
/// owners have observed the exit.
pub async fn kill_all_aux(deadline: Instant) {
    let pids: Vec<u32> = aux().lock().values().copied().collect();
    let kills = pids.into_iter().map(|pid| tokio::task::spawn_blocking(move || proc::kill_tree(pid)));
    futures::future::join_all(kills).await;
    while !aux().lock().is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunOutput {
    /// Exit code (`None` when killed / not spawned).
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    /// Spawn / wait error (Node's `err.message` for ENOENT etc.).
    pub error: Option<String>,
}

impl RunOutput {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && self.error.is_none() && !self.timed_out
    }
}

/// Run a command to completion with captured output and a timeout (the whole
/// tree is killed on timeout). The child is registered as an auxiliary child
/// while it runs so quitting can terminate it.
pub async fn run_tracked(mut cmd: tokio::process::Command, timeout: Duration) -> RunOutput {
    if quitting() {
        return RunOutput { error: Some("DevFlow is quitting".into()), ..Default::default() };
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return RunOutput { error: Some(e.to_string()), ..Default::default() },
    };
    let pid = child.id();
    let _guard = pid.map(track_aux);
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(o)) => RunOutput {
            code: o.status.code(),
            stdout: proc::decode(&o.stdout),
            stderr: proc::decode(&o.stderr),
            timed_out: false,
            error: None,
        },
        Ok(Err(e)) => RunOutput { error: Some(e.to_string()), ..Default::default() },
        Err(_) => {
            if let Some(pid) = pid {
                let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
            }
            RunOutput { timed_out: true, ..Default::default() }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ansi_is_stripped() {
        assert_eq!(strip_ansi("\x1b[32mready\x1b[39m in \x1b[1m300\x1b[22m ms"), "ready in 300 ms");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn js_coercions() {
        assert_eq!(js_string(&json!(5)), "5");
        assert_eq!(js_string(&json!(1.5)), "1.5");
        assert_eq!(js_string(&json!(2.0)), "2");
        assert_eq!(js_string(&json!(null)), "null");
        assert_eq!(js_string(&json!({"a": 1})), "[object Object]");
        assert_eq!(js_string(&json!([1, null, "x"])), "1,,x");
        assert_eq!(js_number(&json!("12")), 12.0);
        assert_eq!(js_number(&json!(" ")), 0.0);
        assert!(js_number(&json!("x")).is_nan());
        assert_eq!(parse_int_prefix("1.22.19\n"), Some(1));
        assert_eq!(parse_int_prefix("4.5.0"), Some(4));
        assert_eq!(parse_int_prefix("v4"), None);
        assert_eq!(parse_int_prefix(""), None);
    }

    #[test]
    fn node_join_like() {
        assert_eq!(node_join("C:\\p\\app", "dist"), "C:\\p\\app\\dist");
        assert_eq!(node_join("C:\\p\\app", ""), "C:\\p\\app");
        assert_eq!(node_join("C:\\p\\app\\", ".next/"), "C:\\p\\app\\.next");
        assert_eq!(node_join("C:\\p\\app", "build/client"), "C:\\p\\app\\build\\client");
        assert_eq!(node_join("C:\\p\\app", "./out"), "C:\\p\\app\\out");
    }

    #[test]
    fn path_merge_dedupes() {
        let m = merge_path_lists("C:\\a;C:\\B\\;;", "c:\\b;C:\\c;C:\\a");
        assert_eq!(m, "C:\\a;C:\\B\\;C:\\c");
    }

    #[test]
    fn line_splitter_handles_partial_and_crlf() {
        let mut s = LineSplitter::default();
        assert_eq!(s.feed(b"hello\r\nwor"), vec!["hello".to_string()]);
        assert!(s.has_partial());
        assert_eq!(s.feed(b"ld\n\nnext"), vec!["world".to_string(), String::new()]);
        assert_eq!(s.take_partial().as_deref(), Some("next"));
        assert!(!s.has_partial());
        // multi-byte char split across chunks stays intact
        let bytes = "➜  Local:\n".as_bytes();
        let mut s = LineSplitter::default();
        assert!(s.feed(&bytes[..2]).is_empty());
        assert_eq!(s.feed(&bytes[2..]), vec!["➜  Local:".to_string()]);
    }

    #[test]
    fn utf8_decoder_holds_back_split_sequences() {
        let bytes = "a✓b€".as_bytes();
        let mut d = Utf8Decoder::default();
        let mut out = String::new();
        for b in bytes {
            out.push_str(&d.push(std::slice::from_ref(b)));
        }
        out.push_str(&d.finish());
        assert_eq!(out, "a✓b€");
        let mut d = Utf8Decoder::default();
        assert_eq!(d.push(b"x\xffy"), "x\u{FFFD}y");
        assert_eq!(d.push(b"\xe2\x82"), "");
        assert_eq!(d.finish(), "\u{FFFD}");
    }
}
