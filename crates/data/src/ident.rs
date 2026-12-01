//! Identifier quoting / validation and literal rendering per SQL dialect.
//!
//! Identifiers coming from the renderer (table, column, schema names) are
//! always QUOTED — never validated-and-pasted — so any name the server holds
//! (spaces, quotes, unicode) works and nothing can break out of the quotes.
//! Values are bound as parameters everywhere; [`render_literal`] exists only
//! for display (the "executed SQL" history) and for `.sql` exports.

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    /// PostgreSQL
    Pg,
    /// MySQL / MariaDB
    My,
    /// SQLite
    Lite,
}

/// Quote one identifier: `"a""b"` for Postgres/SQLite, `` `a``b` `` for MySQL.
/// NUL characters cannot be part of an identifier in any engine — they are
/// rejected by [`check_ident`]; here they are dropped defensively.
pub fn quote_ident(d: Dialect, s: &str) -> String {
    let clean: String = s.chars().filter(|c| *c != '\0').collect();
    match d {
        Dialect::Pg | Dialect::Lite => format!("\"{}\"", clean.replace('"', "\"\"")),
        Dialect::My => format!("`{}`", clean.replace('`', "``")),
    }
}

/// `schema.name` (schema omitted when `None`/empty).
pub fn qualified(d: Dialect, schema: Option<&str>, name: &str) -> String {
    match schema.filter(|s| !s.is_empty()) {
        Some(s) => format!("{}.{}", quote_ident(d, s), quote_ident(d, name)),
        None => quote_ident(d, name),
    }
}

/// Basic sanity for identifiers received over IPC (they are quoted anyway).
pub fn check_ident(s: &str, what: &str) -> Result<(), String> {
    if s.is_empty() {
        return Err(format!("{what} name is empty."));
    }
    if s.contains('\0') {
        return Err(format!("{what} name contains a NUL character."));
    }
    if s.chars().count() > 128 {
        return Err(format!("{what} name is too long."));
    }
    Ok(())
}

/// Name rules for CREATE / DROP DATABASE: letters, digits, `_`, `$`, `-`;
/// must not start with `-` or `$`; ≤ 63 chars (Postgres NAMEDATALEN-1, MySQL allows 64).
pub fn validate_db_name(name: &str) -> Result<(), String> {
    let ok_len = !name.is_empty() && name.len() <= 63;
    let first_ok = name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
    let chars_ok = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '-'));
    if ok_len && first_ok && chars_ok {
        Ok(())
    } else {
        Err("Invalid database name — use letters, digits, '_', '$' or '-' (max 63, not starting with '-' or '$').".into())
    }
}

/// User / role names for CREATE USER: letters, digits, `_`, `.`, `-`; ≤ 32 chars
/// (MySQL's limit; Postgres allows 63 but 32 keeps it portable).
pub fn validate_user_name(name: &str) -> Result<(), String> {
    let ok_len = !name.is_empty() && name.len() <= 32;
    let first_ok = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let chars_ok = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'));
    if ok_len && first_ok && chars_ok {
        Ok(())
    } else {
        Err("Invalid user name — start with a letter or '_', then letters, digits, '_', '.' or '-' (max 32).".into())
    }
}

/// Quote a string literal. `backslash_escapes` = MySQL without `NO_BACKSLASH_ESCAPES`
/// (backslash is an escape character there, so it must be doubled).
pub fn quote_str(d: Dialect, s: &str, backslash_escapes: bool) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        match c {
            '\'' => out.push_str("''"),
            '\\' if d == Dialect::My && backslash_escapes => out.push_str("\\\\"),
            '\0' if d == Dialect::My && backslash_escapes => out.push_str("\\0"),
            '\0' => {} // not representable in Postgres/SQLite text
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// `true` when `s` looks like a plain decimal number (safe to emit unquoted).
pub fn is_numeric_literal(s: &str) -> bool {
    let t = s.strip_prefix('-').unwrap_or(s);
    if t.is_empty() {
        return false;
    }
    let mut seen_dot = false;
    let mut seen_e = false;
    let mut prev = ' ';
    for (i, c) in t.chars().enumerate() {
        match c {
            '0'..='9' => {}
            '.' if !seen_dot && !seen_e => seen_dot = true,
            'e' | 'E' if !seen_e && i > 0 => seen_e = true,
            '+' | '-' if prev == 'e' || prev == 'E' => {}
            _ => return false,
        }
        prev = c;
    }
    t.chars().next().is_some_and(|c| c.is_ascii_digit() || c == '.') && t.chars().last().is_some_and(|c| c.is_ascii_digit())
}

/// Render a CellValue as a SQL literal (display / `.sql` export only).
pub fn render_literal(d: Dialect, v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => match d {
            Dialect::Lite => if *b { "1" } else { "0" }.into(),
            _ => if *b { "TRUE" } else { "FALSE" }.into(),
        },
        Value::Number(n) => n.to_string(),
        Value::String(s) => quote_str(d, s, true),
        Value::Object(o) => {
            let t = o.get("$type").and_then(Value::as_str).unwrap_or("");
            let val = o.get("value").and_then(Value::as_str).unwrap_or("");
            match t {
                "number" if is_numeric_literal(val) => val.to_string(),
                "binary" => {
                    let hex: String = val.trim_start_matches("0x").chars().filter(|c| c.is_ascii_hexdigit()).collect();
                    match d {
                        Dialect::Pg => format!("decode('{hex}', 'hex')"),
                        Dialect::My | Dialect::Lite => format!("X'{hex}'"),
                    }
                }
                _ => quote_str(d, val, true),
            }
        }
        Value::Array(_) => quote_str(d, &v.to_string(), true),
    }
}

/// Escape `%`, `_` and the escape char itself for a LIKE pattern (escape = `\`).
pub fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn quotes_identifiers_per_dialect() {
        assert_eq!(quote_ident(Dialect::Pg, "users"), "\"users\"");
        assert_eq!(quote_ident(Dialect::Pg, "we\"ird"), "\"we\"\"ird\"");
        assert_eq!(quote_ident(Dialect::Lite, "a b"), "\"a b\"");
        assert_eq!(quote_ident(Dialect::My, "or`der"), "`or``der`");
        assert_eq!(quote_ident(Dialect::My, "x\0y"), "`xy`");
        assert_eq!(quote_ident(Dialect::Pg, "名前"), "\"名前\"");
        assert_eq!(qualified(Dialect::Pg, Some("public"), "t"), "\"public\".\"t\"");
        assert_eq!(qualified(Dialect::My, Some("app"), "t"), "`app`.`t`");
        assert_eq!(qualified(Dialect::Lite, None, "t"), "\"t\"");
        assert_eq!(qualified(Dialect::Lite, Some(""), "t"), "\"t\"");
        // injection attempt stays inside the identifier
        assert_eq!(quote_ident(Dialect::Pg, "t\"; DROP TABLE x; --"), "\"t\"\"; DROP TABLE x; --\"");
    }

    #[test]
    fn validates_names() {
        assert!(validate_db_name("app_db").is_ok());
        assert!(validate_db_name("app-db2").is_ok());
        assert!(validate_db_name("-x").is_err());
        assert!(validate_db_name("a b").is_err());
        assert!(validate_db_name("x;drop").is_err());
        assert!(validate_db_name("").is_err());
        assert!(validate_db_name(&"a".repeat(64)).is_err());
        assert!(validate_user_name("app_user").is_ok());
        assert!(validate_user_name("1abc").is_err());
        assert!(validate_user_name("a'b").is_err());
        assert!(check_ident("", "Table").is_err());
        assert!(check_ident("a\0", "Table").is_err());
        assert!(check_ident("ok name", "Table").is_ok());
    }

    #[test]
    fn renders_literals() {
        assert_eq!(render_literal(Dialect::Pg, &json!(null)), "NULL");
        assert_eq!(render_literal(Dialect::Pg, &json!("it's")), "'it''s'");
        assert_eq!(render_literal(Dialect::My, &json!("a\\b'c")), "'a\\\\b''c'");
        assert_eq!(render_literal(Dialect::Pg, &json!("a\\b")), "'a\\b'");
        assert_eq!(render_literal(Dialect::Lite, &json!(true)), "1");
        assert_eq!(render_literal(Dialect::Pg, &json!(false)), "FALSE");
        assert_eq!(render_literal(Dialect::Pg, &json!(12.5)), "12.5");
        assert_eq!(render_literal(Dialect::Pg, &json!({"$type":"number","value":"123456789012345678901"})), "123456789012345678901");
        assert_eq!(render_literal(Dialect::Pg, &json!({"$type":"number","value":"1; drop"})), "'1; drop'");
        assert_eq!(render_literal(Dialect::My, &json!({"$type":"binary","value":"0x00ff"})), "X'00ff'");
        assert_eq!(render_literal(Dialect::Pg, &json!({"$type":"binary","value":"0x00ff"})), "decode('00ff', 'hex')");
        assert_eq!(render_literal(Dialect::Pg, &json!({"$type":"json","value":"{\"a\":1}"})), "'{\"a\":1}'");
    }

    #[test]
    fn numeric_literal_detection() {
        for ok in ["1", "-1", "1.5", ".5", "1e10", "1.2E-3", "-0.0"] {
            assert!(is_numeric_literal(ok), "{ok}");
        }
        for bad in ["", "-", "1.", "e5", "1e", "1..2", "0x10", "1 2", "NaN", "1;"] {
            assert!(!is_numeric_literal(bad), "{bad}");
        }
    }

    #[test]
    fn like_escaping() {
        assert_eq!(escape_like("50%_off\\"), "50\\%\\_off\\\\");
    }
}
