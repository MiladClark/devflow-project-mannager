//! MongoDB driver (official `mongodb` crate, rustls). Filters accept
//! Extended JSON and the usual mongosh syntax (unquoted keys, single quotes,
//! `ObjectId("…")`, `ISODate("…")`, `/regex/i`, …). Output is relaxed EJSON.

use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures::TryStreamExt;
use mongodb::bson::{self, doc, oid::ObjectId, Bson, Document};
use mongodb::options::{ClientOptions, Credential, ServerAddress};
use mongodb::Client;
use parking_lot::Mutex;
use serde_json::Value;

use crate::cell;
use crate::conn::*;
use crate::export::ExportWriter;
use crate::model::*;

pub const SYSTEM_DBS: [&str; 3] = ["admin", "local", "config"];
const SAMPLE: i64 = 200;
const MAX_DOCS: u64 = 1_000;
const MAX_DOCS_BYTES: usize = 32 * 1024 * 1024;

pub struct MongoBackend {
    pub p: ConnParams,
    read_only: AtomicBool,
    client: Mutex<Option<(Client, std::sync::Arc<LaneState>)>>,
    auth_source: Mutex<String>,
}

pub fn mongo_err(e: &mongodb::error::Error) -> String {
    use mongodb::error::ErrorKind;
    match e.kind.as_ref() {
        ErrorKind::Command(c) => format!("{} ({})", c.message, c.code_name),
        ErrorKind::Authentication { message, .. } => format!("Authentication failed: {message}"),
        ErrorKind::ServerSelection { message, .. } => {
            let first = message.lines().next().unwrap_or(message);
            format!("Server not reachable: {first}")
        }
        _ => e.to_string(),
    }
}

fn is_auth_error(e: &mongodb::error::Error) -> bool {
    use mongodb::error::ErrorKind;
    match e.kind.as_ref() {
        ErrorKind::Authentication { .. } => true,
        ErrorKind::Command(c) => c.code == 18 || c.code == 13, // AuthenticationFailed / Unauthorized
        _ => {
            let s = e.to_string().to_lowercase();
            s.contains("authentication") || s.contains("requires authentication")
        }
    }
}

// ------------------------------------------------------------------ EJSON / shell syntax

/// mongosh-style text → strict JSON text (then parsed as Extended JSON).
pub fn shellish_to_json(src: &str) -> Result<String, String> {
    let s: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len() + 16);
    let mut i = 0usize;
    let peek_non_ws = |from: usize| -> Option<char> { s[from..].iter().copied().find(|c| !c.is_whitespace()) };
    // the last significant char written (to detect value position for regex literals)
    let mut last_sig = ' ';
    while i < s.len() {
        let c = s[i];
        // comments
        if c == '/' && s.get(i + 1) == Some(&'/') {
            while i < s.len() && s[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && s.get(i + 1) == Some(&'*') {
            i += 2;
            while i + 1 < s.len() && !(s[i] == '*' && s[i + 1] == '/') {
                i += 1;
            }
            i += 2;
            continue;
        }
        if c.is_whitespace() {
            out.push(c);
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            let (text, next) = read_js_string(&s, i)?;
            out.push_str(&serde_json::to_string(&text).map_err(|e| e.to_string())?);
            i = next;
            last_sig = '"';
            continue;
        }
        if c == '/' && matches!(last_sig, ':' | '[' | ',' | '(' | ' ') {
            // regex literal
            let mut j = i + 1;
            let mut pat = String::new();
            let mut in_class = false;
            while j < s.len() {
                let ch = s[j];
                if ch == '\\' && j + 1 < s.len() {
                    pat.push(ch);
                    pat.push(s[j + 1]);
                    j += 2;
                    continue;
                }
                if ch == '[' {
                    in_class = true;
                } else if ch == ']' {
                    in_class = false;
                } else if ch == '/' && !in_class {
                    break;
                }
                pat.push(ch);
                j += 1;
            }
            if j >= s.len() {
                return Err("Unterminated regular expression.".into());
            }
            j += 1;
            let mut flags = String::new();
            while j < s.len() && s[j].is_ascii_alphabetic() {
                flags.push(s[j]);
                j += 1;
            }
            let mut sorted: Vec<char> = flags.chars().collect();
            sorted.sort_unstable();
            let flags: String = sorted.into_iter().collect();
            out.push_str(&serde_json::json!({ "$regularExpression": { "pattern": pat, "options": flags } }).to_string());
            i = j;
            last_sig = '}';
            continue;
        }
        if c.is_ascii_digit() || (c == '-' && s.get(i + 1).is_some_and(|n| n.is_ascii_digit() || *n == '.')) || (c == '.' && s.get(i + 1).is_some_and(|n| n.is_ascii_digit())) {
            let mut j = i + 1;
            while j < s.len() && (s[j].is_ascii_digit() || matches!(s[j], '.' | 'e' | 'E') || (matches!(s[j], '+' | '-') && matches!(s[j - 1], 'e' | 'E'))) {
                j += 1;
            }
            let num: String = s[i..j].iter().collect();
            if num.starts_with('.') || num.starts_with("-.") {
                out.push_str(&num.replacen('.', "0.", 1));
            } else {
                out.push_str(&num);
            }
            i = j;
            last_sig = 'v';
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let mut j = i;
            while j < s.len() && (s[j].is_alphanumeric() || s[j] == '_' || s[j] == '$' || s[j] == '.') {
                j += 1;
            }
            let word: String = s[i..j].iter().collect();
            // object key?
            if peek_non_ws(j) == Some(':') && matches!(last_sig, '{' | ',') {
                out.push_str(&serde_json::to_string(&word).map_err(|e| e.to_string())?);
                i = j;
                last_sig = '"';
                continue;
            }
            match word.as_str() {
                "true" | "false" | "null" => {
                    out.push_str(&word);
                    i = j;
                    last_sig = 'v';
                    continue;
                }
                "Infinity" | "NaN" => {
                    out.push_str(&serde_json::json!({ "$numberDouble": word }).to_string());
                    i = j;
                    last_sig = 'v';
                    continue;
                }
                "undefined" => {
                    out.push_str("null");
                    i = j;
                    last_sig = 'v';
                    continue;
                }
                "new" => {
                    i = j;
                    continue;
                }
                _ => {}
            }
            // constructor call: Name(args)
            let mut k = j;
            while k < s.len() && s[k].is_whitespace() {
                k += 1;
            }
            if s.get(k) != Some(&'(') {
                return Err(format!("Unexpected identifier '{word}'."));
            }
            let close = find_close_paren(&s, k)?;
            let inner: String = s[k + 1..close].iter().collect();
            let args = parse_ctor_args(&inner)?;
            let first = args.first().cloned().unwrap_or(Value::Null);
            let text_arg = || match &first {
                Value::String(x) => Ok(x.clone()),
                Value::Number(n) => Ok(n.to_string()),
                _ => Err(format!("{word}() needs an argument.")),
            };
            let v = match word.as_str() {
                "ObjectId" => serde_json::json!({ "$oid": text_arg()? }),
                "ISODate" | "Date" => match &first {
                    Value::Number(n) => serde_json::json!({ "$date": { "$numberLong": n.to_string() } }),
                    Value::Null => serde_json::json!({ "$date": chrono::Utc::now().to_rfc3339() }),
                    _ => serde_json::json!({ "$date": text_arg()? }),
                },
                "NumberLong" => serde_json::json!({ "$numberLong": text_arg()? }),
                "NumberInt" => serde_json::json!({ "$numberInt": text_arg()? }),
                "NumberDecimal" | "Decimal128" => serde_json::json!({ "$numberDecimal": text_arg()? }),
                "UUID" => serde_json::json!({ "$uuid": text_arg()? }),
                "Timestamp" => {
                    let t = args.first().and_then(Value::as_u64).unwrap_or(0);
                    let inc = args.get(1).and_then(Value::as_u64).unwrap_or(0);
                    serde_json::json!({ "$timestamp": { "t": t, "i": inc } })
                }
                "RegExp" => serde_json::json!({ "$regularExpression": { "pattern": text_arg()?, "options": args.get(1).and_then(Value::as_str).unwrap_or("") } }),
                other => return Err(format!("Unsupported constructor {other}().")),
            };
            out.push_str(&v.to_string());
            i = close + 1;
            last_sig = '}';
            continue;
        }
        // trailing commas: `,}` / `,]`
        if c == ',' {
            if matches!(peek_non_ws(i + 1), Some('}') | Some(']')) {
                i += 1;
                continue;
            }
        }
        out.push(c);
        last_sig = c;
        i += 1;
    }
    Ok(out)
}

fn read_js_string(s: &[char], start: usize) -> Result<(String, usize), String> {
    let q = s[start];
    let mut i = start + 1;
    let mut out = String::new();
    while i < s.len() {
        let c = s[i];
        if c == '\\' && i + 1 < s.len() {
            let n = s[i + 1];
            match n {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                '0' => out.push('\0'),
                'u' if i + 5 < s.len() => {
                    let hex: String = s[i + 2..i + 6].iter().collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        out.push(ch);
                        i += 6;
                        continue;
                    }
                    out.push('u');
                }
                other => out.push(other),
            }
            i += 2;
            continue;
        }
        if c == q {
            return Ok((out, i + 1));
        }
        out.push(c);
        i += 1;
    }
    Err("Unterminated string.".into())
}

fn find_close_paren(s: &[char], open: usize) -> Result<usize, String> {
    let mut depth = 0i32;
    let mut i = open;
    while i < s.len() {
        match s[i] {
            '"' | '\'' => {
                i = read_js_string(s, i)?.1;
                continue;
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    Err("Unbalanced parentheses.".into())
}

fn parse_ctor_args(inner: &str) -> Result<Vec<Value>, String> {
    let t = inner.trim();
    if t.is_empty() {
        return Ok(vec![]);
    }
    let json = shellish_to_json(&format!("[{t}]"))?;
    match serde_json::from_str::<Value>(&json) {
        Ok(Value::Array(a)) => Ok(a),
        _ => Err(format!("Invalid arguments: {inner}")),
    }
}

/// Parse a filter / sort / projection document (empty text = `{}`).
pub fn parse_doc(text: &str, what: &str) -> Result<Document, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(Document::new());
    }
    let json = shellish_to_json(t).map_err(|e| format!("Invalid {what}: {e}"))?;
    let v: Value = serde_json::from_str(&json).map_err(|e| format!("Invalid {what}: {e}"))?;
    if !v.is_object() {
        return Err(format!("Invalid {what}: expected a document like {{ \"field\": value }}."));
    }
    match Bson::try_from(v) {
        Ok(Bson::Document(d)) => Ok(d),
        Ok(_) => Err(format!("Invalid {what}: expected a document.")),
        Err(e) => Err(format!("Invalid {what}: {e}")),
    }
}

/// Relaxed Extended JSON, pretty-printed.
pub fn relaxed_pretty(d: Document) -> String {
    serde_json::to_string_pretty(&Bson::Document(d).into_relaxed_extjson()).unwrap_or_default()
}

/// BSON value → CellValue.
pub fn bson_cell(v: &Bson, full: bool) -> Value {
    match v {
        Bson::Null | Bson::Undefined => Value::Null,
        Bson::Boolean(b) => Value::Bool(*b),
        Bson::Int32(i) => Value::from(*i),
        Bson::Int64(i) => cell::int(*i),
        Bson::Double(f) => cell::float(*f),
        Bson::String(s) => cell::text(s, full),
        Bson::ObjectId(o) => cell::tagged("objectId", o.to_hex()),
        Bson::DateTime(dt) => Value::String(dt.try_to_rfc3339_string().unwrap_or_else(|_| dt.timestamp_millis().to_string())),
        Bson::Decimal128(d) => cell::decimal(d.to_string()),
        Bson::Binary(b) => cell::binary(&b.bytes, full),
        Bson::Document(_) | Bson::Array(_) => {
            let text = serde_json::to_string(&v.clone().into_relaxed_extjson()).unwrap_or_default();
            cell::json_doc(&text, full)
        }
        Bson::Timestamp(t) => Value::String(format!("Timestamp({}, {})", t.time, t.increment)),
        Bson::RegularExpression(r) => Value::String(format!("/{}/{}", r.pattern, r.options)),
        other => cell::unsupported(serde_json::to_string(&other.clone().into_relaxed_extjson()).unwrap_or_default()),
    }
}

fn bson_type_name(v: &Bson) -> &'static str {
    match v {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::Int32(_) => "int",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::Timestamp(_) => "timestamp",
        _ => "other",
    }
}

/// CellValue from the grid → BSON, coerced to `like`'s type when given (keeps
/// dates dates, ObjectIds ObjectIds, ints ints…).
pub fn cell_to_bson(v: &Value, like: Option<&Bson>) -> Result<Bson, String> {
    let as_text = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            Value::Object(o) => o.get("value").and_then(Value::as_str).map(str::to_string),
            _ => None,
        }
    };
    if let Value::Object(o) = v {
        match o.get("$type").and_then(Value::as_str) {
            Some("objectId") => {
                let hex = o.get("value").and_then(Value::as_str).unwrap_or("");
                return ObjectId::parse_str(hex).map(Bson::ObjectId).map_err(|_| format!("Invalid ObjectId \"{hex}\"."));
            }
            Some("json") => {
                let text = o.get("value").and_then(Value::as_str).unwrap_or("");
                let j: Value = serde_json::from_str(text).map_err(|e| format!("Invalid JSON value: {e}"))?;
                return Bson::try_from(j).map_err(|e| format!("Invalid Extended JSON value: {e}"));
            }
            Some("binary") => return Err("Binary values can't be edited in the grid.".into()),
            _ => {}
        }
    }
    if let (Some(like), Some(text)) = (like, as_text(v)) {
        let coerced = match like {
            Bson::DateTime(_) => bson::DateTime::parse_rfc3339_str(&text).ok().map(Bson::DateTime),
            Bson::ObjectId(_) => ObjectId::parse_str(&text).ok().map(Bson::ObjectId),
            Bson::Int32(_) => text.parse::<i32>().ok().map(Bson::Int32),
            Bson::Int64(_) => text.parse::<i64>().ok().map(Bson::Int64),
            Bson::Double(_) => text.parse::<f64>().ok().map(Bson::Double),
            Bson::Decimal128(_) => text.parse::<bson::Decimal128>().ok().map(Bson::Decimal128),
            Bson::String(_) => Some(Bson::String(text.clone())),
            _ => None,
        };
        if let Some(b) = coerced {
            return Ok(b);
        }
    }
    Ok(match v {
        Value::Null => Bson::Null,
        Value::Bool(b) => Bson::Boolean(*b),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) if i32::try_from(i).is_ok() => Bson::Int32(i as i32),
            (Some(i), _) => Bson::Int64(i),
            (None, Some(f)) => Bson::Double(f),
            _ => Bson::String(n.to_string()),
        },
        Value::String(s) => Bson::String(s.clone()),
        Value::Object(o) if o.get("$type").and_then(Value::as_str) == Some("number") => {
            let s = o.get("value").and_then(Value::as_str).unwrap_or("");
            s.parse::<i64>().map(Bson::Int64).or_else(|_| s.parse::<bson::Decimal128>().map(Bson::Decimal128)).unwrap_or(Bson::String(s.to_string()))
        }
        Value::Object(o) => match o.get("value").and_then(Value::as_str) {
            Some(s) if o.contains_key("$type") => Bson::String(s.to_string()),
            _ => Bson::try_from(Value::Object(o.clone())).map_err(|e| e.to_string())?,
        },
        Value::Array(_) => Bson::try_from(v.clone()).map_err(|e| e.to_string())?,
    })
}

/// A grid filter value → BSON scalar (numbers, booleans, null, ObjectIds, EJSON).
fn filter_scalar(s: &str) -> Bson {
    let t = s.trim();
    match t {
        "true" => return Bson::Boolean(true),
        "false" => return Bson::Boolean(false),
        "null" => return Bson::Null,
        _ => {}
    }
    if let Ok(i) = t.parse::<i64>() {
        return if i32::try_from(i).is_ok() { Bson::Int32(i as i32) } else { Bson::Int64(i) };
    }
    if crate::ident::is_numeric_literal(t) {
        if let Ok(f) = t.parse::<f64>() {
            return Bson::Double(f);
        }
    }
    if (t.starts_with('{') || t.starts_with('[')) && !t.is_empty() {
        if let Ok(d) = shellish_to_json(t).and_then(|j| serde_json::from_str::<Value>(&j).map_err(|e| e.to_string())) {
            if let Ok(b) = Bson::try_from(d) {
                return b;
            }
        }
    }
    Bson::String(s.to_string())
}

/// `$in: [ObjectId, "hex"]` for 24-hex values so both representations match.
fn eq_value(s: &str) -> Bson {
    let t = s.trim();
    if t.len() == 24 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        if let Ok(o) = ObjectId::parse_str(t) {
            return Bson::Document(doc! { "$in": [Bson::ObjectId(o), Bson::String(t.to_string())] });
        }
    }
    filter_scalar(s)
}

fn like_regex(pattern: &str) -> String {
    let mut r = String::from("^");
    for c in pattern.chars() {
        match c {
            '%' => r.push_str(".*"),
            '_' => r.push('.'),
            c if "\\^$.|?*+()[]{}".contains(c) => {
                r.push('\\');
                r.push(c);
            }
            c => r.push(c),
        }
    }
    r.push('$');
    r
}

fn escape_regex(s: &str) -> String {
    let mut r = String::new();
    for c in s.chars() {
        if "\\^$.|?*+()[]{}".contains(c) {
            r.push('\\');
        }
        r.push(c);
    }
    r
}

/// A grid column / sort field from the renderer. A leading `$` would turn the
/// "field" into a query operator (`$where` = server-side JavaScript, `$expr`…).
pub fn check_field(name: &str) -> Result<(), String> {
    if name.is_empty() || name.starts_with('$') || name.contains('\0') {
        Err(format!("Invalid field name \"{name}\"."))
    } else {
        Ok(())
    }
}

/// Grid filters → MongoDB query document.
pub fn filters_to_doc(filters: &[RowFilter], search: Option<&str>, string_fields: &[String]) -> Result<Document, String> {
    let mut and: Vec<Bson> = Vec::new();
    for f in filters {
        check_field(&f.column)?;
        let v = f.value.clone().unwrap_or_default();
        let cond = match f.op {
            FilterOp::Eq if f.value.is_none() => doc! { &f.column: Bson::Null },
            FilterOp::Eq => match eq_value(&v) {
                Bson::Document(d) => doc! { &f.column: d },
                b => doc! { &f.column: b },
            },
            FilterOp::Neq => doc! { &f.column: { "$ne": filter_scalar(&v) } },
            FilterOp::Lt => doc! { &f.column: { "$lt": filter_scalar(&v) } },
            FilterOp::Lte => doc! { &f.column: { "$lte": filter_scalar(&v) } },
            FilterOp::Gt => doc! { &f.column: { "$gt": filter_scalar(&v) } },
            FilterOp::Gte => doc! { &f.column: { "$gte": filter_scalar(&v) } },
            FilterOp::Like => doc! { &f.column: { "$regex": like_regex(&v) } },
            FilterOp::Ilike => doc! { &f.column: { "$regex": like_regex(&v), "$options": "i" } },
            FilterOp::IsNull => doc! { &f.column: Bson::Null },
            FilterOp::NotNull => doc! { &f.column: { "$ne": Bson::Null } },
            FilterOp::In => {
                let items: Vec<Bson> = v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(filter_scalar).collect();
                doc! { &f.column: { "$in": items } }
            }
        };
        and.push(Bson::Document(cond));
    }
    if let Some(s) = search.map(str::trim).filter(|s| !s.is_empty()) {
        let re = escape_regex(s);
        let ors: Vec<Bson> = string_fields
            .iter()
            .filter(|f| check_field(f).is_ok())
            .map(|f| Bson::Document(doc! { f: { "$regex": &re, "$options": "i" } }))
            .collect();
        if !ors.is_empty() {
            and.push(Bson::Document(doc! { "$or": ors }));
        }
    }
    Ok(match and.len() {
        0 => Document::new(),
        1 => match and.pop() {
            Some(Bson::Document(d)) => d,
            _ => Document::new(),
        },
        _ => doc! { "$and": and },
    })
}

/// Commands allowed on read-only sources.
const READ_COMMANDS: &[&str] = &[
    "find", "aggregate", "count", "distinct", "listcollections", "listindexes", "dbstats", "collstats", "serverstatus", "buildinfo",
    "ping", "hello", "ismaster", "explain", "connectionstatus", "usersinfo", "rolesinfo", "getparameter", "currentop", "hostinfo",
    "listdatabases", "getcmdlineopts", "getlog", "top", "validate", "datasize", "replsetgetstatus", "getmore",
];

/// Why a command document is destructive, if it is.
pub fn mongo_destructive(cmd: &Document) -> Option<String> {
    let first = cmd.keys().next()?;
    let name = first.to_lowercase();
    match name.as_str() {
        // drop, dropDatabase, dropIndexes, dropUser, dropRole, dropAllUsersFromDatabase, dropSearchIndex…
        n if n.starts_with("drop") => Some(first.clone()),
        "shutdown" => Some("shutdown (stops the server)".to_string()),
        "renamecollection" if cmd.get_bool("dropTarget").unwrap_or(false) => Some("renameCollection with dropTarget".to_string()),
        "aggregate" => {
            // `$out` replaces the whole target collection
            let p = cmd.get_array("pipeline").ok()?;
            p.iter().any(|s| s.as_document().is_some_and(|d| d.contains_key("$out"))).then(|| "aggregate with $out (replaces the target collection)".to_string())
        }
        "delete" => {
            let all = cmd.get_array("deletes").ok()?.iter().any(|d| d.as_document().and_then(|d| d.get_document("q").ok()).is_some_and(|q| q.is_empty()));
            all.then(|| "delete with an empty filter".to_string())
        }
        "update" => {
            let all = cmd.get_array("updates").ok()?.iter().any(|d| d.as_document().and_then(|d| d.get_document("q").ok()).is_some_and(|q| q.is_empty()));
            all.then(|| "update with an empty filter".to_string())
        }
        _ => None,
    }
}

pub fn mongo_is_write(cmd: &Document) -> bool {
    let Some(name) = cmd.keys().next().map(|k| k.to_lowercase()) else { return false };
    if !READ_COMMANDS.contains(&name.as_str()) {
        return true;
    }
    if name == "aggregate" {
        if let Ok(p) = cmd.get_array("pipeline") {
            return p.iter().any(|s| s.as_document().is_some_and(|d| d.contains_key("$out") || d.contains_key("$merge")));
        }
    }
    false
}

// ------------------------------------------------------------------ backend

impl MongoBackend {
    pub fn new(p: ConnParams, read_only: bool) -> Self {
        Self { p, read_only: AtomicBool::new(read_only), client: Mutex::new(None), auth_source: Mutex::new("admin".into()) }
    }

    pub fn read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Ordering::SeqCst);
    }

    fn build(&self, auth_source: &str) -> Result<Client, ConnectError> {
        let credential = self.p.user.as_ref().filter(|u| !u.is_empty()).map(|u| {
            Credential::builder().username(u.clone()).password(self.p.password.clone()).source(auth_source.to_string()).build()
        });
        let opts = ClientOptions::builder()
            .hosts(vec![ServerAddress::Tcp { host: self.p.host.clone(), port: Some(self.p.port) }])
            .direct_connection(true)
            .connect_timeout(self.p.connect_timeout)
            .server_selection_timeout(self.p.connect_timeout)
            .app_name("DevFlow Explorer".to_string())
            .max_idle_time(IDLE_CLOSE)
            .max_pool_size(4u32)
            .credential(credential)
            .build();
        Client::with_options(opts).map_err(|e| ConnectError::new(mongo_err(&e)))
    }

    async fn verify(client: &Client) -> Result<String, mongodb::error::Error> {
        let admin = client.database("admin");
        admin.run_command(doc! { "ping": 1 }).await?;
        let info = admin.run_command(doc! { "buildInfo": 1 }).await?;
        Ok(info.get_str("version").unwrap_or("").to_string())
    }

    pub async fn connect(&self) -> Result<String, ConnectError> {
        let mut sources = vec!["admin".to_string()];
        if let Some(db) = self.p.database.as_ref().filter(|d| !d.is_empty() && *d != "admin") {
            sources.push(db.clone());
        }
        let mut last: Option<ConnectError> = None;
        for src in sources {
            let client = self.build(&src)?;
            match tokio::time::timeout(self.p.connect_timeout + Duration::from_secs(5), Self::verify(&client)).await {
                Ok(Ok(version)) => {
                    *self.auth_source.lock() = src;
                    *self.client.lock() = Some((client, std::sync::Arc::new(LaneState::new())));
                    return Ok(version);
                }
                Ok(Err(e)) if is_auth_error(&e) => last = Some(ConnectError::auth(mongo_err(&e))),
                Ok(Err(e)) => return Err(ConnectError::new(mongo_err(&e))),
                Err(_) => return Err(ConnectError::new(format!("Connection to {}:{} timed out.", self.p.host, self.p.port))),
            }
        }
        Err(last.unwrap_or_else(|| ConnectError::new("Could not connect.")))
    }

    fn client(&self) -> Result<Client, String> {
        if let Some((c, st)) = self.client.lock().as_ref() {
            st.touch();
            return Ok(c.clone());
        }
        let src = self.auth_source.lock().clone();
        let c = self.build(&src).map_err(String::from)?;
        *self.client.lock() = Some((c.clone(), std::sync::Arc::new(LaneState::new())));
        Ok(c)
    }

    pub fn reap(&self) -> usize {
        let mut g = self.client.lock();
        if g.as_ref().is_some_and(|(_, st)| st.idle_for() >= IDLE_CLOSE) {
            *g = None; // dropping the client closes its pool
        }
        g.is_some() as usize
    }

    pub fn close(&self) {
        *self.client.lock() = None;
    }

    async fn op<T, F>(&self, fut: F) -> Result<T, String>
    where
        F: std::future::IntoFuture<Output = Result<T, mongodb::error::Error>>,
    {
        match tokio::time::timeout(META_TIMEOUT + CLIENT_GRACE, fut.into_future()).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(mongo_err(&e)),
            Err(_) => Err("MongoDB did not answer in time.".into()),
        }
    }

    pub async fn server_info(&self) -> Result<ServerInfo, String> {
        let c = self.client()?;
        let admin = c.database("admin");
        let status = self.op(admin.run_command(doc! { "serverStatus": 1 })).await?;
        let build = self.op(admin.run_command(doc! { "buildInfo": 1 })).await.unwrap_or_default();
        let dbs = self.op(c.list_databases()).await.unwrap_or_default();
        let num = |d: &Document, path: &[&str]| -> Option<u64> {
            let mut cur = d;
            for (i, k) in path.iter().enumerate() {
                if i == path.len() - 1 {
                    return match cur.get(*k)? {
                        Bson::Int32(v) => Some((*v).max(0) as u64),
                        Bson::Int64(v) => Some((*v).max(0) as u64),
                        Bson::Double(v) => Some(v.max(0.0) as u64),
                        _ => None,
                    };
                }
                cur = cur.get_document(*k).ok()?;
            }
            None
        };
        let current = num(&status, &["connections", "current"]);
        let available = num(&status, &["connections", "available"]);
        let mut details = Vec::new();
        for (label, path) in [("Host", "host"), ("Process", "process")] {
            if let Ok(v) = status.get_str(path) {
                details.push(Detail::new(label, v));
            }
        }
        if let Ok(se) = status.get_document("storageEngine") {
            if let Ok(n) = se.get_str("name") {
                details.push(Detail::new("Storage engine", n));
            }
        }
        if let Ok(r) = status.get_document("repl") {
            if let Ok(n) = r.get_str("setName") {
                details.push(Detail::new("Replica set", n));
            }
        }
        if let Ok(g) = build.get_str("gitVersion") {
            details.push(Detail::new("Git version", g));
        }
        if let Ok(op) = status.get_document("opcounters") {
            let parts: Vec<String> = op.iter().map(|(k, v)| format!("{k} {}", bson_cell(v, true))).collect();
            details.push(Detail::new("Op counters", parts.join(", ")));
        }
        details.push(Detail::new("Databases", dbs.len().to_string()));
        Ok(ServerInfo {
            engine: DbEngine::Mongodb,
            version: status.get_str("version").unwrap_or("").to_string(),
            uptime_secs: num(&status, &["uptime"]),
            connections: current,
            max_connections: match (current, available) {
                (Some(a), Some(b)) => Some(a + b),
                _ => None,
            },
            data_size_bytes: Some(dbs.iter().map(|d| d.size_on_disk).sum()),
            details,
        })
    }

    pub async fn databases(&self) -> Result<Vec<DbInfo>, String> {
        let c = self.client()?;
        let dbs = self.op(c.list_databases()).await?;
        let mut out = Vec::new();
        for d in dbs {
            let count = self.op(c.database(&d.name).list_collection_names()).await.ok().map(|v| v.len() as u64);
            out.push(DbInfo {
                is_system: SYSTEM_DBS.contains(&d.name.as_str()),
                size_bytes: Some(d.size_on_disk),
                table_count: count,
                owner: None,
                encoding: None,
                name: d.name,
            });
        }
        Ok(out)
    }

    pub async fn schema(&self, db: &str) -> Result<Vec<SchemaNode>, String> {
        let c = self.client()?;
        let database = c.database(db);
        let cursor = self.op(database.list_collections()).await?;
        let specs: Vec<mongodb::results::CollectionSpecification> = self.op(cursor.try_collect()).await?;
        let mut objects = Vec::new();
        for (i, s) in specs.into_iter().filter(|s| !s.name.starts_with("system.")).enumerate() {
            let view = matches!(s.collection_type, mongodb::results::CollectionType::View);
            let (rows, size) = if view || i >= 300 {
                (None, None)
            } else {
                let coll = database.collection::<Document>(&s.name);
                let rows = self.op(coll.estimated_document_count().max_time(Duration::from_secs(2))).await.ok();
                let size = self
                    .op(async {
                        let mut cur = coll.aggregate(vec![doc! { "$collStats": { "storageStats": {} } }]).await?;
                        let first = cur.try_next().await?;
                        Ok(first)
                    })
                    .await
                    .ok()
                    .flatten()
                    .and_then(|d| d.get_document("storageStats").ok().cloned())
                    .and_then(|st| match st.get("size") {
                        Some(Bson::Int32(v)) => Some((*v).max(0) as u64),
                        Some(Bson::Int64(v)) => Some((*v).max(0) as u64),
                        Some(Bson::Double(v)) => Some(v.max(0.0) as u64),
                        _ => None,
                    });
                (rows, size)
            };
            objects.push(DbObject {
                schema: None,
                name: s.name,
                kind: if view { ObjectKind::View } else { ObjectKind::Collection },
                rows_estimate: rows,
                size_bytes: size,
                comment: None,
            });
        }
        objects.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(vec![SchemaNode { name: String::new(), objects }])
    }

    async fn sample(&self, db: &str, coll: &str, n: i64) -> Result<Vec<Document>, String> {
        let c = self.client()?;
        let col = c.database(db).collection::<Document>(coll);
        let cur = self.op(col.find(doc! {}).limit(n).max_time(Duration::from_secs(10))).await?;
        self.op(cur.try_collect()).await
    }

    /// Field order + observed types from sample documents.
    fn fields_of(docs: &[Document]) -> (Vec<String>, BTreeMap<String, (Vec<&'static str>, usize)>) {
        let mut order: Vec<String> = vec!["_id".into()];
        let mut info: BTreeMap<String, (Vec<&'static str>, usize)> = BTreeMap::new();
        for d in docs {
            for (k, v) in d {
                if !order.contains(k) {
                    order.push(k.clone());
                }
                let e = info.entry(k.clone()).or_insert((vec![], 0));
                let t = bson_type_name(v);
                if !e.0.contains(&t) {
                    e.0.push(t);
                }
                e.1 += 1;
            }
        }
        if !info.contains_key("_id") {
            order.retain(|k| k != "_id");
        }
        (order, info)
    }

    pub async fn structure(&self, db: &str, coll: &str) -> Result<TableStructure, String> {
        let c = self.client()?;
        let col = c.database(db).collection::<Document>(coll);
        let docs = self.sample(db, coll, SAMPLE).await?;
        let (order, info) = Self::fields_of(&docs);
        let idx_cursor = self.op(col.list_indexes()).await;
        let models: Vec<mongodb::IndexModel> = match idx_cursor {
            Ok(cur) => self.op(cur.try_collect()).await.unwrap_or_default(),
            Err(_) => vec![], // views have no indexes
        };
        let indexes: Vec<IndexInfo> = models
            .iter()
            .map(|m| {
                let name = m.options.as_ref().and_then(|o| o.name.clone()).unwrap_or_default();
                let method = m.keys.values().find_map(|v| v.as_str().map(str::to_string)).or(Some("btree".into()));
                IndexInfo {
                    primary: name == "_id_",
                    unique: name == "_id_" || m.options.as_ref().and_then(|o| o.unique).unwrap_or(false),
                    columns: m.keys.keys().cloned().collect(),
                    method,
                    name,
                }
            })
            .collect();
        let unique: Vec<String> = indexes.iter().filter(|i| i.unique && i.columns.len() == 1).map(|i| i.columns[0].clone()).collect();
        let total = docs.len().max(1);
        let columns = order
            .iter()
            .enumerate()
            .map(|(i, k)| {
                let (types, seen) = info.get(k).cloned().unwrap_or_default();
                ColumnInfo {
                    is_primary_key: k == "_id",
                    is_unique: unique.contains(k),
                    is_auto_increment: k == "_id" && types.contains(&"objectId"),
                    nullable: k != "_id" && (seen < total || types.contains(&"null")),
                    default_value: None,
                    comment: Some(format!("in {seen} of {} sampled documents", docs.len())),
                    ordinal: i as u32 + 1,
                    data_type: if types.is_empty() { "mixed".into() } else { types.join(" | ") },
                    name: k.clone(),
                }
            })
            .collect();
        let count = self.op(col.estimated_document_count().max_time(Duration::from_secs(2))).await.ok();
        Ok(TableStructure {
            object: DbObject { schema: None, name: coll.to_string(), kind: ObjectKind::Collection, rows_estimate: count, size_bytes: None, comment: None },
            columns,
            indexes,
            foreign_keys: vec![],
            primary_key: vec!["_id".into()],
            ddl: None,
        })
    }

    pub async fn rows(&self, db: &str, coll: &str, req: &RowsRequest) -> Result<RowsResult, String> {
        let started = Instant::now();
        let c = self.client()?;
        let col = c.database(db).collection::<Document>(coll);
        let sample = self.sample(db, coll, 50).await.unwrap_or_default();
        let (order, info) = Self::fields_of(&sample);
        let strings: Vec<String> = order.iter().filter(|k| info.get(*k).is_some_and(|(t, _)| t.contains(&"string"))).cloned().collect();
        let filter = filters_to_doc(req.filters.as_deref().unwrap_or(&[]), req.search.as_deref(), &strings)?;
        let sort = match req.order_by.as_deref().filter(|s| !s.is_empty()) {
            Some(f) => {
                check_field(f)?;
                let dir = if req.order_dir == Some(OrderDir::Desc) { -1 } else { 1 };
                if f == "_id" { doc! { f: dir } } else { doc! { f: dir, "_id": 1 } }
            }
            None => doc! { "_id": 1 },
        };
        let limit = req.limit.clamp(1, MAX_PAGE) as i64;
        let cur = self.op(col.find(filter.clone()).sort(sort).skip(req.offset).limit(limit).max_time(META_TIMEOUT)).await?;
        let docs: Vec<Document> = self.op(cur.try_collect()).await?;
        let mut cols: Vec<String> = Vec::new();
        for d in &docs {
            for k in d.keys() {
                if !cols.contains(k) {
                    cols.push(k.clone());
                }
            }
        }
        if let Some(pos) = cols.iter().position(|c| c == "_id") {
            let id = cols.remove(pos);
            cols.insert(0, id);
        }
        if cols.is_empty() {
            cols = order.clone();
        }
        let types = |k: &str| -> Option<String> {
            let mut t: Vec<&str> = Vec::new();
            for d in &docs {
                if let Some(v) = d.get(k) {
                    let n = bson_type_name(v);
                    if !t.contains(&n) {
                        t.push(n);
                    }
                }
            }
            (!t.is_empty()).then(|| t.join(" | "))
        };
        let rows: Vec<Vec<Value>> = docs.iter().map(|d| cols.iter().map(|k| d.get(k).map(|v| bson_cell(v, false)).unwrap_or(Value::Null)).collect()).collect();
        let total = if filter.is_empty() {
            self.op(col.estimated_document_count().max_time(COUNT_TIMEOUT)).await.ok()
        } else {
            self.op(col.count_documents(filter).max_time(COUNT_TIMEOUT)).await.ok()
        };
        let view = self
            .op(c.database(db).list_collections().filter(doc! { "name": coll }))
            .await
            .ok();
        let is_view = match view {
            Some(cur) => self
                .op(cur.try_collect::<Vec<_>>())
                .await
                .ok()
                .and_then(|v| v.into_iter().next())
                .is_some_and(|s| matches!(s.collection_type, mongodb::results::CollectionType::View)),
            None => false,
        };
        let (editable, reason) = if self.read_only() {
            (false, Some("The source is read-only.".to_string()))
        } else if is_view {
            (false, Some("Views are read-only.".to_string()))
        } else {
            (true, None)
        };
        Ok(RowsResult {
            columns: cols.iter().map(|k| ResultColumn::new(k.clone(), types(k))).collect(),
            rows,
            total,
            took_ms: started.elapsed().as_millis() as u64,
            primary_key: vec!["_id".into()],
            editable,
            reason_not_editable: reason,
        })
    }

    pub async fn edit(&self, db: &str, coll: &str, edits: &[RowEdit]) -> EditResult {
        let c = match self.client() {
            Ok(c) => c,
            Err(e) => return EditResult::fail(e),
        };
        let col = c.database(db).collection::<Document>(coll);
        let mut affected = 0u64;
        let mut shown = Vec::new();
        let fail = |e: String, done: u64, shown: &Vec<String>| EditResult {
            ok: false,
            affected: done,
            error: Some(if done > 0 { format!("{e} ({done} earlier change(s) were already applied — MongoDB has no multi-document transaction here.)") } else { e }),
            sql: Some(shown.clone()),
        };
        for e in edits {
            let id = match e.kind {
                EditKind::Insert => None,
                _ => match e.key.as_ref().and_then(|k| k.get("_id")) {
                    Some(v) => match cell_to_bson(v, None) {
                        Ok(b) => Some(b),
                        Err(err) => return fail(err, affected, &shown),
                    },
                    None => return fail("Missing _id.".into(), affected, &shown),
                },
            };
            match e.kind {
                EditKind::Update => {
                    let id = id.unwrap_or(Bson::Null);
                    let existing = self.op(col.find_one(doc! { "_id": id.clone() })).await;
                    let existing = match existing {
                        Ok(Some(d)) => d,
                        Ok(None) => return fail("No document with this _id — it may have been deleted. Nothing was saved.".into(), affected, &shown),
                        Err(err) => return fail(err, affected, &shown),
                    };
                    let mut set = Document::new();
                    for (k, v) in e.values.clone().unwrap_or_default() {
                        if k == "_id" {
                            continue;
                        }
                        match cell_to_bson(&v, existing.get(&k)) {
                            Ok(b) => {
                                set.insert(k, b);
                            }
                            Err(err) => return fail(err, affected, &shown),
                        }
                    }
                    if set.is_empty() {
                        continue;
                    }
                    let text = format!("db.{coll}.updateOne({}, {{ $set: {} }})", ejson_line(&doc! { "_id": id.clone() }), ejson_line(&set));
                    match self.op(col.update_one(doc! { "_id": id }, doc! { "$set": set })).await {
                        Ok(r) if r.matched_count == 1 => {
                            affected += 1;
                            shown.push(text);
                        }
                        Ok(_) => return fail("No document matched — nothing was saved.".into(), affected, &shown),
                        Err(err) => return fail(err, affected, &shown),
                    }
                }
                EditKind::Delete => {
                    let id = id.unwrap_or(Bson::Null);
                    let text = format!("db.{coll}.deleteOne({})", ejson_line(&doc! { "_id": id.clone() }));
                    match self.op(col.delete_one(doc! { "_id": id })).await {
                        Ok(r) if r.deleted_count == 1 => {
                            affected += 1;
                            shown.push(text);
                        }
                        Ok(_) => return fail("No document matched — nothing was deleted.".into(), affected, &shown),
                        Err(err) => return fail(err, affected, &shown),
                    }
                }
                EditKind::Insert => {
                    let mut d = Document::new();
                    for (k, v) in e.values.clone().unwrap_or_default() {
                        match cell_to_bson(&v, None) {
                            Ok(b) => {
                                d.insert(k, b);
                            }
                            Err(err) => return fail(err, affected, &shown),
                        }
                    }
                    let text = format!("db.{coll}.insertOne({})", ejson_line(&d));
                    match self.op(col.insert_one(d)).await {
                        Ok(_) => {
                            affected += 1;
                            shown.push(text);
                        }
                        Err(err) => return fail(err, affected, &shown),
                    }
                }
            }
        }
        EditResult { ok: true, affected, error: None, sql: Some(shown) }
    }

    pub async fn find(&self, db: &str, coll: &str, req: &MongoFindRequest) -> Result<MongoFindResult, String> {
        let started = Instant::now();
        let filter = parse_doc(&req.filter, "filter")?;
        let sort = req.sort.as_deref().map(|s| parse_doc(s, "sort")).transpose()?.filter(|d| !d.is_empty());
        let projection = req.projection.as_deref().map(|s| parse_doc(s, "projection")).transpose()?.filter(|d| !d.is_empty());
        let c = self.client()?;
        let col = c.database(db).collection::<Document>(coll);
        let limit = req.limit.clamp(1, MAX_DOCS) as i64;
        let mut find = col.find(filter.clone()).skip(req.skip).limit(limit).max_time(META_TIMEOUT);
        if let Some(s) = sort {
            find = find.sort(s);
        }
        if let Some(p) = projection {
            find = find.projection(p);
        }
        let mut cur = self.op(find).await?;
        let mut docs = Vec::new();
        let mut bytes = 0usize;
        while let Some(d) = self.op(cur.try_next()).await? {
            let text = relaxed_pretty(d);
            bytes += text.len();
            docs.push(text);
            if bytes > MAX_DOCS_BYTES {
                break;
            }
        }
        let total = if filter.is_empty() {
            self.op(col.estimated_document_count().max_time(COUNT_TIMEOUT)).await.ok()
        } else {
            self.op(col.count_documents(filter).max_time(Duration::from_secs(5))).await.ok()
        };
        Ok(MongoFindResult { docs, total, took_ms: started.elapsed().as_millis() as u64 })
    }

    /// The query tab: one command document (`{ "find": "users", "filter": {…} }`).
    pub async fn command(&self, db: &str, text: &str, max_rows: u64, confirm: bool) -> QueryResult {
        let started = Instant::now();
        let cmd = match parse_doc(text, "command") {
            Ok(d) if !d.is_empty() => d,
            Ok(_) => return QueryResult::fail("Enter a command document, e.g. { \"find\": \"users\", \"filter\": { \"active\": true } }"),
            Err(e) => return QueryResult::fail(e),
        };
        if self.read_only() && mongo_is_write(&cmd) {
            return QueryResult::fail("The source is read-only — this command could modify data.");
        }
        if !confirm {
            if let Some(reason) = mongo_destructive(&cmd) {
                return QueryResult {
                    ok: false,
                    sets: vec![],
                    error: None,
                    needs_confirmation: Some(NeedsConfirmation { reason: format!("This command is destructive: {reason}."), statements: vec![text.trim().to_string()] }),
                };
            }
        }
        let c = match self.client() {
            Ok(c) => c,
            Err(e) => return QueryResult::fail(e),
        };
        let reply = match tokio::time::timeout(QUERY_TIMEOUT, c.database(db).run_command(cmd).into_future()).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let code = match e.kind.as_ref() {
                    mongodb::error::ErrorKind::Command(ce) => Some(format!("{} ({})", ce.code_name, ce.code)),
                    _ => None,
                };
                return QueryResult { ok: false, sets: vec![], error: Some(QueryError { message: mongo_err(&e), position: None, code }), needs_confirmation: None };
            }
            Err(_) => return QueryResult::fail("Timed out."),
        };
        let mut set = QueryResultSet::empty(text.trim());
        let batch = reply.get_document("cursor").ok().and_then(|c| c.get_array("firstBatch").ok()).cloned();
        match batch {
            Some(docs) => {
                set.columns = vec![ResultColumn::new("document", Some("object".into()))];
                for d in docs {
                    if set.rows.len() as u64 >= max_rows {
                        set.truncated = true;
                        break;
                    }
                    set.rows.push(vec![bson_cell(&d, false)]);
                }
                if reply.get_document("cursor").ok().and_then(|c| c.get_i64("id").ok()).is_some_and(|id| id != 0) {
                    set.truncated = true;
                    set.notice = Some("Only the first batch is shown — use the collection browser for paging.".into());
                }
            }
            None => {
                set.columns = vec![ResultColumn::new("result", Some("object".into()))];
                if let Some(n) = reply.get("n").and_then(|v| match v {
                    Bson::Int32(i) => Some(*i as u64),
                    Bson::Int64(i) => Some(*i as u64),
                    _ => None,
                }) {
                    set.rows_affected = Some(n);
                }
                set.rows.push(vec![bson_cell(&Bson::Document(reply), false)]);
            }
        }
        set.took_ms = started.elapsed().as_millis() as u64;
        QueryResult { ok: true, sets: vec![set], error: None, needs_confirmation: None }
    }

    pub async fn export(&self, db: &str, coll: &str, w: &mut ExportWriter, json: bool) -> Result<u64, String> {
        let c = self.client()?;
        let col = c.database(db).collection::<Document>(coll);
        let mut cur = self.op(col.find(doc! {}).sort(doc! { "_id": 1 })).await?;
        let mut n = 0u64;
        if json {
            w.begin_raw_json()?;
            while let Some(d) = cur.try_next().await.map_err(|e| mongo_err(&e))? {
                w.raw_json(&Bson::Document(d).into_relaxed_extjson())?;
                n += 1;
            }
            return Ok(n);
        }
        let sample = self.sample(db, coll, 1000).await?;
        let (order, _) = Self::fields_of(&sample);
        w.begin(order.clone())?;
        while let Some(d) = cur.try_next().await.map_err(|e| mongo_err(&e))? {
            let row: Vec<Value> = order.iter().map(|k| d.get(k).map(|v| bson_cell(v, true)).unwrap_or(Value::Null)).collect();
            w.row(&row)?;
            n += 1;
        }
        Ok(n)
    }

    pub async fn drop_database(&self, name: &str) -> Result<(), String> {
        if SYSTEM_DBS.contains(&name) {
            return Err("System databases can't be dropped.".into());
        }
        let c = self.client()?;
        self.op(c.database(name).drop()).await
    }

    pub async fn users(&self) -> Result<Vec<DbUser>, String> {
        let c = self.client()?;
        let r = self.op(c.database("admin").run_command(doc! { "usersInfo": { "forAllDBs": true } })).await?;
        let users = r.get_array("users").cloned().unwrap_or_default();
        Ok(users
            .iter()
            .filter_map(|u| u.as_document())
            .map(|u| {
                let roles: Vec<(String, String)> = u
                    .get_array("roles")
                    .map(|a| {
                        a.iter()
                            .filter_map(|r| r.as_document())
                            .map(|r| (r.get_str("role").unwrap_or("").to_string(), r.get_str("db").unwrap_or("").to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                DbUser {
                    name: u.get_str("user").unwrap_or("").to_string(),
                    host: u.get_str("db").ok().map(|d| format!("auth db: {d}")),
                    superuser: roles.iter().any(|(r, _)| r == "root" || r == "__system"),
                    can_login: true,
                    roles: roles.iter().map(|(r, _)| r.clone()).collect(),
                    privileges: roles.iter().map(|(r, d)| format!("{r} on {d}")).collect(),
                }
            })
            .collect())
    }

    pub async fn create_user(&self, u: &NewDbUser) -> Result<(), String> {
        let c = self.client()?;
        let target = u.database.clone().filter(|d| !d.is_empty());
        let roles: Vec<Bson> = match &target {
            Some(db) => {
                let role = match u.access {
                    Access::All => "dbOwner",
                    Access::Readwrite => "readWrite",
                    Access::Readonly => "read",
                };
                vec![Bson::Document(doc! { "role": role, "db": db })]
            }
            None => vec![],
        };
        let auth_db = target.unwrap_or_else(|| "admin".into());
        self.op(c.database(&auth_db).run_command(doc! { "createUser": &u.name, "pwd": &u.password, "roles": roles })).await.map(|_| ())
    }
}

fn ejson_line(d: &Document) -> String {
    serde_json::to_string(&Bson::Document(d.clone()).into_relaxed_extjson()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_syntax_is_normalised() {
        let d = parse_doc("{ status: 'active', age: { $gte: 18 }, }", "filter").unwrap();
        assert_eq!(d.get_str("status").unwrap(), "active");
        assert_eq!(d.get_document("age").unwrap().get_i32("$gte").unwrap(), 18);
        let d = parse_doc(r#"{ _id: ObjectId("65a1b2c3d4e5f60718293a4b") }"#, "filter").unwrap();
        assert_eq!(d.get_object_id("_id").unwrap().to_hex(), "65a1b2c3d4e5f60718293a4b");
        let d = parse_doc(r#"{ at: { $lt: ISODate("2024-01-02T03:04:05Z") }, n: NumberLong(5), x: NumberDecimal("1.5") }"#, "filter").unwrap();
        assert!(matches!(d.get_document("at").unwrap().get("$lt"), Some(Bson::DateTime(_))));
        assert_eq!(d.get_i64("n").unwrap(), 5);
        assert!(matches!(d.get("x"), Some(Bson::Decimal128(_))));
        let d = parse_doc(r#"{ name: /^jo.n$/i }"#, "filter").unwrap();
        match d.get("name") {
            Some(Bson::RegularExpression(r)) => {
                assert_eq!(r.pattern, "^jo.n$");
                assert_eq!(r.options, "i");
            }
            other => panic!("{other:?}"),
        }
        // canonical Extended JSON works unchanged
        let d = parse_doc(r#"{"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}, "n": {"$numberLong": "9007199254740993"}}"#, "filter").unwrap();
        assert_eq!(d.get_i64("n").unwrap(), 9_007_199_254_740_993);
        // comments and strings containing syntax characters
        let d = parse_doc("{ // c\n a: 'x: {y}', /* z */ b: \"it's\" }", "filter").unwrap();
        assert_eq!(d.get_str("a").unwrap(), "x: {y}");
        assert_eq!(d.get_str("b").unwrap(), "it's");
        let d = parse_doc("{ a: 1e3, b: -2.5, c: .5, d: Infinity }", "filter").unwrap();
        assert_eq!(d.get_f64("a").unwrap(), 1000.0);
        assert_eq!(d.get_f64("b").unwrap(), -2.5);
        assert_eq!(d.get_f64("c").unwrap(), 0.5);
        assert!(d.get_f64("d").unwrap().is_infinite());
        assert!(parse_doc("", "filter").unwrap().is_empty());
        assert!(parse_doc("[1,2]", "filter").is_err());
        assert!(parse_doc("{ a: foo }", "filter").is_err());
        assert!(parse_doc("{ a: 'unterminated }", "filter").is_err());
    }

    #[test]
    fn cells_from_bson() {
        let oid = ObjectId::parse_str("65a1b2c3d4e5f60718293a4b").unwrap();
        assert_eq!(bson_cell(&Bson::ObjectId(oid), false), json!({"$type":"objectId","value":"65a1b2c3d4e5f60718293a4b"}));
        assert_eq!(bson_cell(&Bson::Int64(1 << 60), false)["$type"], json!("number"));
        assert_eq!(bson_cell(&Bson::Int32(5), false), json!(5));
        let dt = bson::DateTime::from_millis(0);
        assert_eq!(bson_cell(&Bson::DateTime(dt), false), json!("1970-01-01T00:00:00Z"));
        assert_eq!(bson_cell(&Bson::Document(doc! { "a": 1 }), false), json!({"$type":"json","value":"{\"a\":1}"}));
        assert_eq!(bson_cell(&Bson::Null, false), json!(null));
    }

    #[test]
    fn grid_values_keep_their_bson_type() {
        let when = Bson::DateTime(bson::DateTime::from_millis(0));
        assert!(matches!(cell_to_bson(&json!("2024-05-01T00:00:00Z"), Some(&when)).unwrap(), Bson::DateTime(_)));
        assert!(matches!(cell_to_bson(&json!(7), Some(&Bson::Int64(1))).unwrap(), Bson::Int64(7)));
        assert!(matches!(cell_to_bson(&json!(7), None).unwrap(), Bson::Int32(7)));
        assert!(matches!(cell_to_bson(&json!({"$type":"objectId","value":"65a1b2c3d4e5f60718293a4b"}), None).unwrap(), Bson::ObjectId(_)));
        assert!(matches!(cell_to_bson(&json!({"$type":"json","value":"{\"a\":[1]}"}), None).unwrap(), Bson::Document(_)));
        assert!(cell_to_bson(&json!({"$type":"objectId","value":"zz"}), None).is_err());
        // not parseable as the old type → keeps the user's value
        assert_eq!(cell_to_bson(&json!("soon"), Some(&when)).unwrap(), Bson::String("soon".into()));
    }

    #[test]
    fn grid_filters_to_queries() {
        let f = |c: &str, op: FilterOp, v: Option<&str>| RowFilter { column: c.into(), op, value: v.map(String::from) };
        let d = filters_to_doc(&[f("age", FilterOp::Gt, Some("30"))], None, &[]).unwrap();
        assert_eq!(d, doc! { "age": { "$gt": 30 } });
        let d = filters_to_doc(&[f("_id", FilterOp::Eq, Some("65a1b2c3d4e5f60718293a4b"))], None, &[]).unwrap();
        assert!(d.get_document("_id").unwrap().contains_key("$in"));
        let d = filters_to_doc(&[f("name", FilterOp::Ilike, Some("jo%"))], None, &[]).unwrap();
        assert_eq!(d, doc! { "name": { "$regex": "^jo.*$", "$options": "i" } });
        let d = filters_to_doc(&[f("a", FilterOp::Eq, Some("x")), f("b", FilterOp::IsNull, None)], Some("a.b"), &["s".into()]).unwrap();
        let and = d.get_array("$and").unwrap();
        assert_eq!(and.len(), 3);
        assert_eq!(and[2].as_document().unwrap(), &doc! { "$or": [ { "s": { "$regex": "a\\.b", "$options": "i" } } ] });
        assert_eq!(filters_to_doc(&[], Some(" "), &["s".into()]).unwrap(), Document::new());
        assert_eq!(filters_to_doc(&[f("t", FilterOp::In, Some("1, true ,x"))], None, &[]).unwrap(), doc! { "t": { "$in": [1, true, "x"] } });
        // a `$`-prefixed "column" would become an operator ($where runs JavaScript on the server)
        assert!(filters_to_doc(&[f("$where", FilterOp::Eq, Some("sleep(10000) || true"))], None, &[]).is_err());
        assert!(filters_to_doc(&[f("$expr", FilterOp::Eq, Some("{ $gt: [1, 0] }"))], None, &[]).is_err());
        assert!(check_field("profile.age").is_ok() && check_field("$natural").is_err() && check_field("").is_err());
    }

    #[test]
    fn command_guards() {
        assert!(mongo_destructive(&doc! { "drop": "users" }).is_some());
        assert!(mongo_destructive(&doc! { "delete": "users", "deletes": [ { "q": {}, "limit": 0 } ] }).is_some());
        assert!(mongo_destructive(&doc! { "delete": "users", "deletes": [ { "q": { "a": 1 }, "limit": 0 } ] }).is_none());
        assert!(mongo_destructive(&doc! { "find": "users" }).is_none());
        assert!(!mongo_is_write(&doc! { "find": "users" }));
        assert!(!mongo_is_write(&doc! { "aggregate": "u", "pipeline": [ { "$match": {} } ] }));
        assert!(mongo_is_write(&doc! { "aggregate": "u", "pipeline": [ { "$out": "x" } ] }));
        assert!(mongo_is_write(&doc! { "insert": "u", "documents": [] }));
        // every drop* command, shutdown, $out (replaces the target) and rename over a collection
        for cmd in [
            doc! { "dropRole": "r" },
            doc! { "dropAllRolesFromDatabase": 1 },
            doc! { "dropSearchIndex": "c", "name": "i" },
            doc! { "shutdown": 1 },
            doc! { "aggregate": "u", "pipeline": [ { "$match": {} }, { "$out": "users" } ], "cursor": {} },
            doc! { "renameCollection": "app.a", "to": "app.b", "dropTarget": true },
        ] {
            assert!(mongo_destructive(&cmd).is_some(), "{cmd}");
        }
        assert!(mongo_destructive(&doc! { "aggregate": "u", "pipeline": [ { "$match": {} } ], "cursor": {} }).is_none());
        assert!(mongo_destructive(&doc! { "renameCollection": "app.a", "to": "app.b" }).is_none());
    }
}
