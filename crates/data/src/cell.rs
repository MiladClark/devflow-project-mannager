//! CellValue construction (contract `CellValue`): scalars as JSON scalars,
//! everything JSON cannot carry losslessly as `{ $type, value }`.

use serde_json::{json, Map, Value};

/// 2^53 - 1: the largest integer a JS number holds exactly.
pub const MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
/// Grid text cells are cut here (export uses full values).
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Binary cells show this many bytes as hex in the grid.
pub const BINARY_PREVIEW_BYTES: usize = 64;

pub fn tagged(t: &str, value: impl Into<String>) -> Value {
    json!({ "$type": t, "value": value.into() })
}

pub fn int(v: i64) -> Value {
    if (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&v) {
        Value::from(v)
    } else {
        tagged("number", v.to_string())
    }
}

pub fn uint(v: u64) -> Value {
    if v <= MAX_SAFE_INT as u64 {
        Value::from(v)
    } else {
        tagged("number", v.to_string())
    }
}

pub fn i128v(v: i128) -> Value {
    if (-(MAX_SAFE_INT as i128)..=MAX_SAFE_INT as i128).contains(&v) {
        Value::from(v as i64)
    } else {
        tagged("number", v.to_string())
    }
}

pub fn float(v: f64) -> Value {
    if v.is_finite() {
        serde_json::Number::from_f64(v).map(Value::Number).unwrap_or_else(|| tagged("number", v.to_string()))
    } else if v.is_nan() {
        tagged("number", "NaN")
    } else if v > 0.0 {
        tagged("number", "Infinity")
    } else {
        tagged("number", "-Infinity")
    }
}

/// Exact decimal text (numeric / decimal / money).
pub fn decimal(s: impl Into<String>) -> Value {
    tagged("number", s)
}

/// Text, cut at [`MAX_TEXT_BYTES`] in grid mode (on a char boundary, with "…").
pub fn text(s: &str, full: bool) -> Value {
    Value::String(cut_text(s, full))
}

pub fn cut_text(s: &str, full: bool) -> String {
    if full || s.len() <= MAX_TEXT_BYTES {
        return s.to_string();
    }
    let mut cut = MAX_TEXT_BYTES;
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}

/// Bytes that should be text (lossy UTF-8).
pub fn text_bytes(b: &[u8], full: bool) -> Value {
    match std::str::from_utf8(b) {
        Ok(s) => text(s, full),
        Err(_) => text(&String::from_utf8_lossy(b), full),
    }
}

/// Binary → `{ $type:'binary', value:'0x…' }`; grid mode shows the first
/// [`BINARY_PREVIEW_BYTES`] bytes followed by `… (N bytes)`.
pub fn binary(b: &[u8], full: bool) -> Value {
    tagged("binary", binary_text(b, full))
}

pub fn binary_text(b: &[u8], full: bool) -> String {
    if full || b.len() <= BINARY_PREVIEW_BYTES {
        format!("0x{}", hex::encode(b))
    } else {
        format!("0x{}… ({} bytes)", hex::encode(&b[..BINARY_PREVIEW_BYTES]), b.len())
    }
}

pub fn json_doc(s: &str, full: bool) -> Value {
    tagged("json", cut_text(s, full))
}

pub fn unsupported(s: impl Into<String>) -> Value {
    tagged("unsupported", s)
}

/// Bytes of an unknown type: readable text when valid UTF-8, else hex.
pub fn unsupported_bytes(b: &[u8], full: bool) -> Value {
    match std::str::from_utf8(b) {
        Ok(s) if !s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) => unsupported(cut_text(s, full)),
        _ => unsupported(binary_text(b, full)),
    }
}

/// A CellValue coming back from the renderer (edits) → text parameter.
/// `None` = SQL NULL. Binary previews cannot be written back.
pub fn to_param(v: &Value) -> Result<Option<String>, String> {
    Ok(match v {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { "true" } else { "false" }.to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        Value::Array(_) => Some(v.to_string()),
        Value::Object(o) => match (o.get("$type").and_then(Value::as_str), o.get("value")) {
            (Some("binary"), _) => {
                return Err("Binary values can't be edited in the grid — use a SQL query instead.".into());
            }
            (Some(_), Some(Value::String(s))) => {
                if s.ends_with('…') && s.len() > MAX_TEXT_BYTES {
                    return Err("This value was truncated for display and can't be saved back.".into());
                }
                Some(s.clone())
            }
            (Some(_), Some(Value::Null)) => None,
            _ => Some(Value::Object(o.clone()).to_string()),
        },
    })
}

/// `true` when `v` is a boolean-ish cell (used by SQLite/MySQL bool binding).
pub fn is_bool(v: &Value) -> bool {
    matches!(v, Value::Bool(_))
}

/// Builds a row object `{column: value}` (JSON export).
pub fn row_object(columns: &[String], row: &[Value]) -> Map<String, Value> {
    let mut m = Map::new();
    for (c, v) in columns.iter().zip(row) {
        m.insert(c.clone(), export_scalar(v));
    }
    m
}

/// Tagged values → their text for CSV/JSON export (numbers keep precision as text).
pub fn export_scalar(v: &Value) -> Value {
    match v {
        Value::Object(o) if o.contains_key("$type") => {
            let t = o.get("$type").and_then(Value::as_str).unwrap_or("");
            let val = o.get("value").and_then(Value::as_str).unwrap_or("");
            if t == "json" {
                serde_json::from_str(val).unwrap_or_else(|_| Value::String(val.to_string()))
            } else {
                Value::String(val.to_string())
            }
        }
        other => other.clone(),
    }
}

/// CSV text of one cell (null → empty).
pub fn csv_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Object(o) if o.contains_key("$type") => o.get("value").and_then(Value::as_str).unwrap_or("").to_string(),
        other => other.to_string(),
    }
}

/// RFC 4180 field quoting.
pub fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_beyond_2_53_are_tagged() {
        assert_eq!(int(42), json!(42));
        assert_eq!(int(MAX_SAFE_INT), json!(MAX_SAFE_INT));
        assert_eq!(int(MAX_SAFE_INT + 1), json!({"$type":"number","value":"9007199254740992"}));
        assert_eq!(int(i64::MIN), json!({"$type":"number","value":"-9223372036854775808"}));
        assert_eq!(uint(u64::MAX), json!({"$type":"number","value":"18446744073709551615"}));
        assert_eq!(i128v(-5), json!(-5));
    }

    #[test]
    fn floats_and_specials() {
        assert_eq!(float(1.5), json!(1.5));
        assert_eq!(float(f64::NAN), json!({"$type":"number","value":"NaN"}));
        assert_eq!(float(f64::NEG_INFINITY), json!({"$type":"number","value":"-Infinity"}));
        assert_eq!(decimal("12.3400"), json!({"$type":"number","value":"12.3400"}));
    }

    #[test]
    fn binary_and_text_limits() {
        assert_eq!(binary(&[0, 255], false), json!({"$type":"binary","value":"0x00ff"}));
        let big = vec![7u8; 100];
        let v = binary(&big, false);
        let s = v["value"].as_str().unwrap();
        assert!(s.ends_with("… (100 bytes)"));
        assert_eq!(binary(&big, true)["value"].as_str().unwrap().len(), 2 + 200);
        let huge = "é".repeat(MAX_TEXT_BYTES); // 2 bytes each
        let cut = cut_text(&huge, false);
        assert!(cut.ends_with('…'));
        assert!(cut.len() <= MAX_TEXT_BYTES + 3);
        assert_eq!(cut_text(&huge, true).len(), huge.len());
        assert_eq!(text_bytes(&[0x66, 0xff], false), json!("f\u{fffd}"));
        assert_eq!(unsupported_bytes(b"abc", false), json!({"$type":"unsupported","value":"abc"}));
        assert_eq!(unsupported_bytes(&[1, 2], false), json!({"$type":"unsupported","value":"0x0102"}));
    }

    #[test]
    fn params_from_cells() {
        assert_eq!(to_param(&json!(null)).unwrap(), None);
        assert_eq!(to_param(&json!(true)).unwrap().as_deref(), Some("true"));
        assert_eq!(to_param(&json!(3)).unwrap().as_deref(), Some("3"));
        assert_eq!(to_param(&json!("x")).unwrap().as_deref(), Some("x"));
        assert_eq!(to_param(&json!({"$type":"number","value":"1.50"})).unwrap().as_deref(), Some("1.50"));
        assert_eq!(to_param(&json!({"$type":"json","value":"{\"a\":1}"})).unwrap().as_deref(), Some("{\"a\":1}"));
        assert!(to_param(&json!({"$type":"binary","value":"0x00"})).is_err());
        assert_eq!(to_param(&json!({"a": 1})).unwrap().as_deref(), Some("{\"a\":1}"));
    }

    #[test]
    fn csv_helpers() {
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
        assert_eq!(csv_text(&json!(null)), "");
        assert_eq!(csv_text(&json!({"$type":"number","value":"1.0"})), "1.0");
        assert_eq!(export_scalar(&json!({"$type":"json","value":"[1,2]"})), json!([1, 2]));
        let cols = vec!["a".to_string(), "b".to_string()];
        assert_eq!(Value::Object(row_object(&cols, &[json!(1), json!({"$type":"date","value":"2024-01-01"})])), json!({"a":1,"b":"2024-01-01"}));
    }
}
