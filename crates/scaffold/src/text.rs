//! Small text/path helpers that reproduce the JavaScript semantics the
//! TypeScript implementation relied on (`String.prototype.trim`, `split(/\r?\n/)`,
//! ANSI stripping, `JSON.stringify(v, null, 2)`, Node's `path.win32`).

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// `String.prototype.trim()` — like `str::trim` but also strips U+FEFF, which
/// JS treats as whitespace and Rust does not.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
}

/// `text.split(/\r?\n/)`.
pub fn split_lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// `/\x1b\[[0-9;?]*[a-zA-Z]/g` → `''` (CSI sequences).
pub fn strip_csi(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?]*[a-zA-Z]").expect("static regex")).replace_all(s, "").into_owned()
}

/// `/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g` → `''` (OSC sequences, e.g. window titles).
pub fn strip_osc(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("static regex"))
        .replace_all(s, "")
        .into_owned()
}

/// Incremental UTF-8 decoder for process output (Node's `StringDecoder`):
/// a multi-byte character split across two reads is kept until the rest
/// arrives instead of turning into two replacement characters.
#[derive(Debug, Default)]
pub struct Utf8Stream {
    pending: Vec<u8>,
}

impl Utf8Stream {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.pending.extend_from_slice(bytes);
        let mut out = String::new();
        let mut start = 0;
        loop {
            match std::str::from_utf8(&self.pending[start..]) {
                Ok(s) => {
                    out.push_str(s);
                    start = self.pending.len();
                    break;
                }
                Err(e) => {
                    let valid = start + e.valid_up_to();
                    // the prefix was just validated
                    out.push_str(std::str::from_utf8(&self.pending[start..valid]).unwrap_or_default());
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{fffd}');
                            start = valid + n;
                        }
                        None => {
                            // incomplete sequence at the end: keep it for the next read
                            start = valid;
                            break;
                        }
                    }
                }
            }
        }
        self.pending.drain(..start);
        out
    }

    /// Whatever is left (an incomplete trailing sequence), decoded lossily.
    pub fn finish(&mut self) -> String {
        let s = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        s
    }
}

/// `JSON.stringify(value, null, 2)` (serde_json's pretty printer uses the same
/// two-space indent, `": "` separator and escaping; key order is preserved).
pub fn json_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "null".into())
}

fn is_sep(c: u8) -> bool {
    c == b'\\' || c == b'/'
}

/// Node `path.win32.isAbsolute`.
pub fn is_absolute_win(p: &str) -> bool {
    let b = p.as_bytes();
    if b.is_empty() {
        return false;
    }
    is_sep(b[0]) || (b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && is_sep(b[2]))
}

/// Node `path.win32.join(parent, child)` (join with `\` then normalize):
/// forward slashes become backslashes, duplicate separators collapse and
/// `.`/`..` segments resolve. Used for the new project folder so the path
/// stored with the project is the same one the Electron build produced.
pub fn win_join(parent: &str, child: &str) -> String {
    let joined = if parent.is_empty() {
        child.to_string()
    } else if child.is_empty() {
        parent.to_string()
    } else {
        format!("{parent}\\{child}")
    };
    win_normalize(&joined)
}

/// Node `path.win32.normalize`.
pub fn win_normalize(path: &str) -> String {
    let b = path.as_bytes();
    let len = b.len();
    if len == 0 {
        return ".".into();
    }
    let mut root_end = 0;
    let mut device = String::new();
    let mut is_absolute = false;
    let code = b[0];

    if len == 1 {
        return if is_sep(code) { "\\".into() } else { path.to_string() };
    }
    if is_sep(code) {
        is_absolute = true;
        if is_sep(b[1]) {
            // possible UNC root
            let mut j = 2;
            let mut last = j;
            while j < len && !is_sep(b[j]) {
                j += 1;
            }
            if j < len && j != last {
                let first_part = &path[last..j];
                last = j;
                while j < len && is_sep(b[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !is_sep(b[j]) {
                        j += 1;
                    }
                    if j == len {
                        // UNC root only
                        return format!("\\\\{first_part}\\{}\\", &path[last..]);
                    }
                    if j != last {
                        device = format!("\\\\{first_part}\\{}", &path[last..j]);
                        root_end = j;
                    }
                }
            }
        } else {
            root_end = 1;
        }
    } else if code.is_ascii_alphabetic() && b[1] == b':' {
        device = path[..2].to_string();
        root_end = 2;
        if len > 2 && is_sep(b[2]) {
            is_absolute = true;
            root_end = 3;
        }
    }

    let mut tail = if root_end < len { normalize_string(&path[root_end..], !is_absolute) } else { String::new() };
    if tail.is_empty() && !is_absolute {
        tail = ".".into();
    }
    if !tail.is_empty() && is_sep(b[len - 1]) {
        tail.push('\\');
    }
    if device.is_empty() {
        return if is_absolute { format!("\\{tail}") } else { tail };
    }
    if is_absolute {
        format!("{device}\\{tail}")
    } else {
        format!("{device}{tail}")
    }
}

/// Resolve `.`/`..` and collapse separators (Node's `normalizeString`).
fn normalize_string(path: &str, allow_above_root: bool) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut ups = 0usize;
    for seg in path.split(['\\', '/']) {
        match seg {
            "" | "." => {}
            ".." => {
                if out.pop().is_none() && allow_above_root {
                    ups += 1;
                }
            }
            s => out.push(s),
        }
    }
    let mut parts: Vec<&str> = std::iter::repeat_n("..", ups).collect();
    parts.extend(out);
    parts.join("\\")
}

/// `path.relative(path.dirname(path.dirname(p)), p)` — the last two path
/// segments joined with `\`.
pub fn last_two_segments(p: &std::path::Path) -> String {
    let comps: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let n = comps.len();
    if n >= 2 {
        format!("{}\\{}", comps[n - 2], comps[n - 1])
    } else {
        p.to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trims_like_js() {
        assert_eq!(js_trim("\u{feff}  hi \t\r"), "hi");
        assert_eq!(js_trim("   "), "");
    }

    #[test]
    fn splits_crlf_and_lf() {
        assert_eq!(split_lines("a\r\nb\nc"), vec!["a", "b", "c"]);
        assert_eq!(split_lines("a\r\r\nb"), vec!["a\r", "b"]);
        assert_eq!(split_lines("tail"), vec!["tail"]);
        assert_eq!(split_lines("x\n"), vec!["x", ""]);
        // a lone CR is not a separator
        assert_eq!(split_lines("50%\r60%"), vec!["50%\r60%"]);
    }

    #[test]
    fn strips_escape_sequences() {
        assert_eq!(strip_csi("\x1b[32m✔\x1b[39m done\x1b[?25l"), "✔ done");
        assert_eq!(strip_csi("\x1b[6n"), "");
        assert_eq!(strip_osc("\x1b]0;C:\\WINDOWS\\system32\\cmd.exe\x07hello"), "hello");
        assert_eq!(strip_osc("\x1b]8;;http://x\x1b\\link"), "link");
    }

    #[test]
    fn utf8_stream_handles_split_characters() {
        let bytes = "◆ Pick".as_bytes();
        let mut d = Utf8Stream::default();
        let a = d.push(&bytes[..1]);
        let b = d.push(&bytes[1..]);
        assert_eq!(a, "");
        assert_eq!(b, "◆ Pick");
        assert_eq!(d.push(&[b'a', 0xff, b'b']), "a\u{fffd}b");
        assert_eq!(d.push(&[0xe2, 0x97]), "");
        assert_eq!(d.finish(), "\u{fffd}");
    }

    #[test]
    fn pretty_json_matches_js() {
        let v = json!({ "semi": false, "singleQuote": true, "trailingComma": "all", "a": [], "b": {} });
        assert_eq!(
            json_pretty(&v),
            "{\n  \"semi\": false,\n  \"singleQuote\": true,\n  \"trailingComma\": \"all\",\n  \"a\": [],\n  \"b\": {}\n}"
        );
        assert_eq!(json_pretty(&json!({ "s": "\u{1b}é/" })), "{\n  \"s\": \"\\u001bé/\"\n}");
    }

    #[test]
    fn absolute_like_node() {
        assert!(is_absolute_win("C:\\dev"));
        assert!(is_absolute_win("c:/dev"));
        assert!(is_absolute_win("\\dev"));
        assert!(is_absolute_win("/dev"));
        assert!(is_absolute_win("\\\\server\\share"));
        assert!(!is_absolute_win("C:"));
        assert!(!is_absolute_win("C:dev"));
        assert!(!is_absolute_win("dev\\x"));
        assert!(!is_absolute_win(""));
    }

    #[test]
    fn join_like_node() {
        assert_eq!(win_join("D:\\dev", "my-app"), "D:\\dev\\my-app");
        assert_eq!(win_join("D:/dev/", "my-app"), "D:\\dev\\my-app");
        assert_eq!(win_join("D:\\dev\\\\sub\\..\\x\\.", "app"), "D:\\dev\\x\\app");
        assert_eq!(win_join("C:\\", "app"), "C:\\app");
        assert_eq!(win_join("C:\\..\\..", "app"), "C:\\app");
        assert_eq!(win_join("/dev", "app"), "\\dev\\app");
        assert_eq!(win_join("\\\\server\\share\\dir", "app"), "\\\\server\\share\\dir\\app");
        assert_eq!(win_join("//server/share", "app"), "\\\\server\\share\\app");
        assert_eq!(win_join("\\\\server", "app"), "\\\\server\\app\\");
        assert_eq!(win_normalize("a\\..\\..\\b"), "..\\b");
        assert_eq!(win_normalize("C:"), "C:.");
    }

    #[test]
    fn relative_two_levels() {
        let p = std::path::Path::new("D:\\x\\app\\src\\index.css");
        assert_eq!(last_two_segments(p), "src\\index.css");
    }
}
