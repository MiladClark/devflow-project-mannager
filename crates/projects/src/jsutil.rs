//! Small helpers reproducing JavaScript string semantics the TS code relied on.

/// JS `\s` / `String.prototype.trim` whitespace (WhiteSpace + LineTerminator).
/// Differs from Rust's `char::is_whitespace`: includes U+FEFF (BOM), excludes U+0085.
pub fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n'
            | '\u{0B}'
            | '\u{0C}'
            | '\r'
            | ' '
            | '\u{A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// The JS `\s` class body for use inside a regex character class.
pub const JS_WS_CLASS: &str =
    r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// JS `.` (anything but a line terminator) as a regex character class.
pub const JS_DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// `s.trim()`
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(is_js_ws)
}

/// `s.split(/\r?\n/)`
pub fn split_lines(s: &str) -> Vec<&str> {
    s.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// `s.trim().split(/\r?\n/)[0]` — first line of trimmed output.
pub fn first_line(s: &str) -> String {
    split_lines(js_trim(s)).first().copied().unwrap_or("").to_string()
}

/// `(a || b)` for strings.
pub fn or_str<'a>(a: &'a str, b: &'a str) -> &'a str {
    if a.is_empty() {
        b
    } else {
        a
    }
}

/// `encodeURIComponent(s)`
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// application/x-www-form-urlencoded byte serializer (`URLSearchParams#toString`).
pub fn form_urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"*-._".contains(&b) {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Ordered `URLSearchParams` subset: `set` + `toString`.
#[derive(Debug, Default, Clone)]
pub struct SearchParams(Vec<(String, String)>);

impl SearchParams {
    pub fn new() -> Self {
        Self::default()
    }
    /// `params.set(k, v)` — replace the first entry with this name (dropping
    /// later duplicates) or append.
    pub fn set(&mut self, k: &str, v: &str) {
        if let Some(i) = self.0.iter().position(|(n, _)| n == k) {
            self.0[i].1 = v.to_string();
            let mut idx = 0;
            self.0.retain(|(n, _)| {
                let keep = idx <= i || n != k;
                idx += 1;
                keep
            });
        } else {
            self.0.push((k.to_string(), v.to_string()));
        }
    }
    pub fn to_query(&self) -> String {
        self.0
            .iter()
            .map(|(k, v)| format!("{}={}", form_urlencode(k), form_urlencode(v)))
            .collect::<Vec<_>>()
            .join("&")
    }
}

/// `String(n)` for the numbers we format (integers print without a fraction).
pub fn js_number(n: f64) -> String {
    if n.is_finite() && n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{}", n as i64)
    } else if n.is_nan() {
        "NaN".into()
    } else {
        format!("{n}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_and_lines() {
        assert_eq!(js_trim("\u{FEFF}  a b \r\n"), "a b");
        assert_eq!(split_lines("a\r\nb\nc\r\r\n"), vec!["a", "b", "c\r", ""]);
        assert_eq!(first_line("\n  err one\r\nerr two"), "err one");
        assert_eq!(first_line("   "), "");
    }

    #[test]
    fn uri_encoding() {
        assert_eq!(encode_uri_component("p@ss w/rd!*'()~"), "p%40ss%20w%2Frd!*'()~");
        assert_eq!(encode_uri_component("é"), "%C3%A9");
        assert_eq!(form_urlencode("a b&c=d~!"), "a+b%26c%3Dd%7E%21");
    }

    #[test]
    fn search_params_set_semantics() {
        let mut p = SearchParams::new();
        p.set("sslmode", "require");
        p.set("connect_timeout", "5");
        p.set("sslmode", "disable");
        p.set("x", "");
        assert_eq!(p.to_query(), "sslmode=disable&connect_timeout=5&x=");
    }

    #[test]
    fn numbers() {
        assert_eq!(js_number(5.0), "5");
        assert_eq!(js_number(5000.0), "5000");
        assert_eq!(js_number(1.5), "1.5");
    }
}
