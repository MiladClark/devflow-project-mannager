//! SQL text analysis: statement splitting (respecting strings, quoted
//! identifiers, comments, Postgres dollar quotes, MySQL `DELIMITER`, trigger /
//! routine bodies), and statement classification (destructive / write).

use crate::ident::Dialect;

/// One statement of a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    /// statement text, trimmed, without the terminating delimiter
    pub text: String,
    /// byte offset of `text` in the original script
    pub start: usize,
}

/// Lexical token used for classification (strings / comments are skipped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tok {
    /// keyword or bare identifier, upper-cased
    Word(String),
    /// any punctuation character (`(`, `)`, `=`, `,` …)
    Punct(char),
    /// a quoted identifier / string / number (content irrelevant)
    Other,
}

struct Lexer<'a> {
    s: &'a [u8],
    d: Dialect,
}

impl<'a> Lexer<'a> {
    fn starts(&self, i: usize, pat: &str) -> bool {
        self.s.len() >= i + pat.len() && self.s[i..i + pat.len()].eq_ignore_ascii_case(pat.as_bytes())
    }

    /// Length of a comment starting at `i`, if any.
    fn comment_len(&self, i: usize) -> Option<usize> {
        let s = self.s;
        if s[i] == b'-' && s.get(i + 1) == Some(&b'-') {
            // MySQL requires whitespace (or EOL) after `--`
            if self.d == Dialect::My {
                match s.get(i + 2) {
                    None => {}
                    Some(c) if c.is_ascii_whitespace() => {}
                    _ => return None,
                }
            }
            let end = s[i..].iter().position(|&c| c == b'\n').map(|p| i + p).unwrap_or(s.len());
            return Some(end - i);
        }
        if s[i] == b'#' && self.d == Dialect::My {
            let end = s[i..].iter().position(|&c| c == b'\n').map(|p| i + p).unwrap_or(s.len());
            return Some(end - i);
        }
        if s[i] == b'/' && s.get(i + 1) == Some(&b'*') {
            // Postgres block comments nest
            let mut depth = 0usize;
            let mut j = i;
            while j < s.len() {
                if s[j] == b'/' && s.get(j + 1) == Some(&b'*') {
                    depth += 1;
                    j += 2;
                    if self.d != Dialect::Pg {
                        depth = 1;
                    }
                    continue;
                }
                if s[j] == b'*' && s.get(j + 1) == Some(&b'/') {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        return Some(j - i);
                    }
                    continue;
                }
                j += 1;
            }
            return Some(s.len() - i); // unterminated: runs to the end
        }
        None
    }

    /// Length of a quoted token (string / quoted identifier / dollar quote) at `i`.
    fn quoted_len(&self, i: usize) -> Option<usize> {
        let s = self.s;
        let c = s[i];
        let quote_end = |q: u8, backslash: bool| -> usize {
            let mut j = i + 1;
            while j < s.len() {
                if backslash && s[j] == b'\\' {
                    j += 2;
                    continue;
                }
                if s[j] == q {
                    if s.get(j + 1) == Some(&q) {
                        j += 2;
                        continue;
                    }
                    return j + 1 - i;
                }
                j += 1;
            }
            s.len() - i
        };
        match c {
            b'\'' => {
                let backslash = match self.d {
                    Dialect::My => true,
                    // E'…' escape strings
                    Dialect::Pg => {
                        i > 0
                            && (s[i - 1] == b'E' || s[i - 1] == b'e')
                            && (i < 2 || !(s[i - 2].is_ascii_alphanumeric() || s[i - 2] == b'_'))
                    }
                    Dialect::Lite => false,
                };
                Some(quote_end(b'\'', backslash))
            }
            b'"' => Some(quote_end(b'"', self.d == Dialect::My)),
            b'`' if self.d != Dialect::Pg => Some(quote_end(b'`', false)),
            b'[' if self.d == Dialect::Lite => {
                let end = s[i..].iter().position(|&c| c == b']').map(|p| p + 1).unwrap_or(s.len() - i);
                Some(end)
            }
            b'$' if self.d == Dialect::Pg => {
                // $tag$ … $tag$ (tag: identifier chars, not starting with a digit)
                if i > 0 && (s[i - 1].is_ascii_alphanumeric() || s[i - 1] == b'_') {
                    return None;
                }
                let mut j = i + 1;
                while j < s.len() && (s[j].is_ascii_alphanumeric() || s[j] == b'_' || s[j] >= 0x80) {
                    j += 1;
                }
                if j >= s.len() || s[j] != b'$' {
                    return None;
                }
                if j > i + 1 && s[i + 1].is_ascii_digit() {
                    return None; // $1 parameter
                }
                let tag = &s[i..=j];
                let body = j + 1;
                let mut k = body;
                while k + tag.len() <= s.len() {
                    if &s[k..k + tag.len()] == tag {
                        return Some(k + tag.len() - i);
                    }
                    k += 1;
                }
                Some(s.len() - i)
            }
            _ => None,
        }
    }
}

fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

/// MySQL / MariaDB EXECUTE the content of `/*! … */` (also `/*!50100 … */`
/// and MariaDB's `/*M!100100 … */`) — it is code, not a comment. Blank out
/// the markers (same byte length, so every offset stays valid) so the content
/// is split and classified like the code the server will run. Other dialects
/// and texts without such comments are returned unchanged.
pub fn reveal_exec_comments(sql: &str, d: Dialect) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if d != Dialect::My || !sql.contains("/*") {
        return Cow::Borrowed(sql);
    }
    let s = sql.as_bytes();
    let lx = Lexer { s, d };
    let mut out = s.to_vec();
    let mut in_exec = false;
    let mut changed = false;
    let mut i = 0usize;
    while i < s.len() {
        if in_exec && s[i] == b'*' && s.get(i + 1) == Some(&b'/') {
            out[i] = b' ';
            out[i + 1] = b' ';
            in_exec = false;
            i += 2;
            continue;
        }
        if !in_exec && s[i] == b'/' && s.get(i + 1) == Some(&b'*') {
            let mut j = i + 2;
            if matches!(s.get(j), Some(b'M') | Some(b'm')) && s.get(j + 1) == Some(&b'!') {
                j += 1;
            }
            if s.get(j) == Some(&b'!') {
                j += 1;
                while j < s.len() && s[j].is_ascii_digit() {
                    j += 1; // version gate (`/*!50003`)
                }
                out[i..j].fill(b' ');
                in_exec = true;
                changed = true;
                i = j;
                continue;
            }
        }
        if let Some(n) = lx.comment_len(i) {
            i += n;
            continue;
        }
        if let Some(n) = lx.quoted_len(i) {
            i += n;
            continue;
        }
        i += 1;
    }
    if !changed {
        return Cow::Borrowed(sql);
    }
    // only ASCII bytes were replaced by ASCII spaces: still valid UTF-8
    match String::from_utf8(out) {
        Ok(t) => Cow::Owned(t),
        Err(_) => Cow::Borrowed(sql),
    }
}

/// Split a script into statements.
pub fn split_statements(sql: &str, d: Dialect) -> Vec<Stmt> {
    // lex the text the server will actually run (MySQL `/*! … */` is code);
    // statement texts are still cut from the original script
    let shown = reveal_exec_comments(sql, d);
    let s = shown.as_bytes();
    let lx = Lexer { s, d };
    let mut out = Vec::new();
    let mut delim: Vec<u8> = b";".to_vec();
    let mut stmt_start = 0usize;
    let mut has_code = false;
    // BEGIN/CASE … END depth inside CREATE TRIGGER / PROCEDURE / FUNCTION / EVENT
    let mut block_depth: i32 = 0;
    let mut words: Vec<String> = Vec::new(); // first words of the current statement
    let mut i = 0usize;

    let push = |out: &mut Vec<Stmt>, from: usize, to: usize| {
        let raw = &sql[from..to];
        let lead = raw.len() - raw.trim_start().len();
        let text = raw.trim();
        if !text.is_empty() {
            out.push(Stmt { text: text.to_string(), start: from + lead });
        }
    };

    while i < s.len() {
        // MySQL client command: DELIMITER xx (only at the start of a statement)
        if d == Dialect::My && !has_code && lx.starts(i, "DELIMITER") && s.get(i + 9).is_some_and(|c| *c == b' ' || *c == b'\t') {
            let line_end = s[i..].iter().position(|&c| c == b'\n').map(|p| i + p).unwrap_or(s.len());
            let arg = shown[i + 9..line_end].trim();
            if !arg.is_empty() {
                delim = arg.as_bytes().to_vec();
            }
            i = line_end;
            stmt_start = i;
            continue;
        }
        if let Some(n) = lx.comment_len(i) {
            i += n;
            continue;
        }
        if let Some(n) = lx.quoted_len(i) {
            has_code = true;
            i += n;
            continue;
        }
        let c = s[i];
        if is_word_byte(c) && (i == 0 || !is_word_byte(s[i - 1])) {
            let mut j = i;
            while j < s.len() && is_word_byte(s[j]) {
                j += 1;
            }
            let w = shown[i..j].to_ascii_uppercase();
            has_code = true;
            if words.len() < 6 {
                words.push(w.clone());
            }
            let in_routine = is_routine_head(&words);
            if in_routine && delim == b";" {
                match w.as_str() {
                    "BEGIN" | "CASE" => block_depth += 1,
                    "END" => {
                        // END IF / END LOOP / END WHILE / END REPEAT close no BEGIN/CASE
                        let rest = shown[j..].trim_start().as_bytes();
                        let next: String = rest.iter().take_while(|c| c.is_ascii_alphabetic()).map(|c| (*c as char).to_ascii_uppercase()).collect();
                        if !matches!(next.as_str(), "IF" | "LOOP" | "WHILE" | "REPEAT") {
                            block_depth = (block_depth - 1).max(0);
                        }
                    }
                    _ => {}
                }
            }
            i = j;
            continue;
        }
        if s[i..].starts_with(&delim) && block_depth == 0 {
            push(&mut out, stmt_start, i);
            i += delim.len();
            stmt_start = i;
            has_code = false;
            words.clear();
            continue;
        }
        if !c.is_ascii_whitespace() {
            has_code = true;
        }
        i += 1;
    }
    if has_code {
        push(&mut out, stmt_start, s.len());
    }
    // drop statements that are only comments
    out.into_iter().filter(|st| !tokens(&st.text, d).is_empty()).collect()
}

fn is_routine_head(words: &[String]) -> bool {
    if words.first().map(String::as_str) != Some("CREATE") {
        return false;
    }
    words.iter().skip(1).take(5).any(|w| matches!(w.as_str(), "TRIGGER" | "PROCEDURE" | "FUNCTION" | "EVENT"))
        && !words.iter().any(|w| w == "AS") // pg functions use AS $$…$$ (dollar quoted)
}

/// Tokenize a statement for classification (MySQL `/*! … */` content counts
/// as code — the server runs it).
pub fn tokens(sql: &str, d: Dialect) -> Vec<Tok> {
    let shown = reveal_exec_comments(sql, d);
    let sql: &str = &shown;
    let s = sql.as_bytes();
    let lx = Lexer { s, d };
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < s.len() {
        if let Some(n) = lx.comment_len(i) {
            i += n;
            continue;
        }
        if let Some(n) = lx.quoted_len(i) {
            out.push(Tok::Other);
            i += n;
            continue;
        }
        let c = s[i];
        if is_word_byte(c) {
            let mut j = i;
            while j < s.len() && is_word_byte(s[j]) {
                j += 1;
            }
            let w = &sql[i..j];
            if w.as_bytes()[0].is_ascii_digit() {
                out.push(Tok::Other);
            } else {
                out.push(Tok::Word(w.to_ascii_uppercase()));
            }
            i = j;
            continue;
        }
        if !c.is_ascii_whitespace() {
            out.push(Tok::Punct(c as char));
        }
        i += 1;
    }
    out
}

fn word(t: &Tok) -> Option<&str> {
    match t {
        Tok::Word(w) => Some(w.as_str()),
        _ => None,
    }
}

/// The statement's main verb: the first word, or for `WITH …` the first DML
/// verb at paren depth 0 after the CTEs.
pub fn main_verb(toks: &[Tok]) -> String {
    let first = toks.iter().find_map(word).unwrap_or("").to_string();
    if first != "WITH" {
        return first;
    }
    let mut depth = 0i32;
    for t in toks.iter().skip(1) {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            Tok::Word(w) if depth == 0 && matches!(w.as_str(), "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "VALUES" | "TABLE") => {
                return w.clone();
            }
            _ => {}
        }
    }
    "WITH".into()
}

fn has_word_at_depth0_after(toks: &[Tok], after: &str, target: &str) -> bool {
    let mut depth = 0i32;
    let mut seen = false;
    for t in toks {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            Tok::Word(w) if depth == 0 => {
                if !seen && w == after {
                    seen = true;
                } else if seen && w == target {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Statement verbs that can follow a wrapper (`EXPLAIN ANALYZE`, `PREPARE … AS`, …).
const INNER_VERBS: &[&str] =
    &["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "WITH", "VALUES", "TABLE", "REPLACE", "CREATE", "EXECUTE", "DECLARE"];

/// Index of the first token at paren depth 0 (from `from`) that satisfies `pred`.
fn find_depth0(toks: &[Tok], from: usize, pred: impl Fn(&str) -> bool) -> Option<usize> {
    let mut depth = 0i32;
    for (i, t) in toks.iter().enumerate().skip(from) {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            Tok::Word(w) if depth == 0 && pred(w) => return Some(i),
            _ => {}
        }
    }
    None
}

/// The statement a wrapper really runs, for classification:
/// * `EXPLAIN|DESCRIBE [(…)] ANALYZE … <stmt>` executes `<stmt>` (Postgres,
///   MySQL 8); without ANALYZE nothing runs → `Some(&[])`;
/// * MariaDB `ANALYZE [FORMAT=…] <stmt>` executes `<stmt>` (Postgres
///   `ANALYZE <table>` has no inner statement → `None`);
/// * Postgres `PREPARE name [(types)] AS <stmt>` (run later by `EXECUTE`);
/// * MariaDB `SET STATEMENT var = … FOR <stmt>`.
///
/// `None` = not a wrapper (classify the statement itself).
fn wrapped_statement(toks: &[Tok]) -> Option<&[Tok]> {
    let first_idx = toks.iter().position(|t| matches!(t, Tok::Word(_)))?;
    let first = word(&toks[first_idx])?;
    let after = first_idx + 1;
    match first {
        "EXPLAIN" | "DESCRIBE" | "DESC" => {
            let Some(v) = find_depth0(toks, after, |w| INNER_VERBS.contains(&w)) else { return Some(&[]) };
            let analyze = toks[after..v].iter().any(|t| word(t) == Some("ANALYZE"));
            Some(if analyze { &toks[v..] } else { &[] })
        }
        "ANALYZE" => {
            let v = find_depth0(toks, after, |w| INNER_VERBS.contains(&w))?;
            Some(&toks[v..])
        }
        "PREPARE" => {
            let as_idx = find_depth0(toks, after, |w| w == "AS")?;
            Some(&toks[as_idx + 1..])
        }
        "SET" if toks.get(after).and_then(word) == Some("STATEMENT") => {
            let for_idx = find_depth0(toks, after + 1, |w| w == "FOR")?;
            Some(&toks[for_idx + 1..])
        }
        _ => None,
    }
}

/// A `( DELETE … )` / `( UPDATE … )` nested in the statement — a Postgres
/// data-modifying CTE (`WITH d AS (DELETE FROM t RETURNING *) SELECT …`) —
/// without a WHERE of its own.
fn nested_unfiltered_write(toks: &[Tok]) -> Option<&'static str> {
    for (i, t) in toks.iter().enumerate() {
        if *t != Tok::Punct('(') {
            continue;
        }
        let reason = match toks.get(i + 1).and_then(word) {
            Some("DELETE") => "DELETE without WHERE",
            Some("UPDATE") => "UPDATE without WHERE",
            _ => continue,
        };
        let mut depth = 0i32;
        let mut filtered = false;
        for t in &toks[i + 1..] {
            match t {
                Tok::Punct('(') => depth += 1,
                Tok::Punct(')') if depth == 0 => break, // end of this sub-statement
                Tok::Punct(')') => depth -= 1,
                Tok::Word(w) if depth == 0 && w == "WHERE" => {
                    filtered = true;
                    break;
                }
                _ => {}
            }
        }
        if !filtered {
            return Some(reason);
        }
    }
    None
}

/// Why a statement is destructive (DROP, TRUNCATE, ALTER … DROP, DELETE /
/// UPDATE without WHERE — also inside data-modifying CTEs, `EXPLAIN ANALYZE`,
/// MariaDB `ANALYZE` / `SET STATEMENT … FOR`, Postgres `PREPARE … AS`), or
/// `None`. Dynamic SQL (`EXECUTE 'text'`, `DO $$ … $$`, MySQL
/// `PREPARE s FROM @v`) is not visible here.
pub fn destructive_reason(sql: &str, d: Dialect) -> Option<String> {
    destructive_toks(&tokens(sql, d))
}

fn destructive_toks(toks: &[Tok]) -> Option<String> {
    if let Some(inner) = wrapped_statement(toks) {
        return destructive_toks(inner);
    }
    let first = toks.iter().find_map(word)?;
    if let Some(r) = nested_unfiltered_write(toks) {
        if !matches!(first, "DROP" | "TRUNCATE" | "ALTER") {
            return Some(r.to_string());
        }
    }
    match first {
        "DROP" => {
            let what: Vec<&str> = toks.iter().filter_map(word).skip(1).take(2).collect();
            Some(format!("DROP {}", what.first().copied().unwrap_or("")).trim().to_string())
        }
        "TRUNCATE" => Some("TRUNCATE".into()),
        "ALTER" => find_depth0(toks, 0, |w| w == "DROP").map(|_| "ALTER … DROP".into()),
        _ => {
            let verb = main_verb(toks);
            match verb.as_str() {
                "DELETE" if !has_word_at_depth0_after(toks, "DELETE", "WHERE") => Some("DELETE without WHERE".into()),
                "UPDATE" if !has_word_at_depth0_after(toks, "UPDATE", "WHERE") => Some("UPDATE without WHERE".into()),
                _ => None,
            }
        }
    }
}

const READ_VERBS: &[&str] = &[
    "SELECT", "SHOW", "EXPLAIN", "DESCRIBE", "DESC", "VALUES", "TABLE", "USE", "BEGIN", "START", "COMMIT", "ROLLBACK",
    "END", "SAVEPOINT", "RELEASE", "HELP", "PRAGMA", "SET", "WITH",
];

/// `set_config(…)` turns Postgres' session read-only mode off — also when the
/// function name is written as a quoted identifier (`"set_config"(…)`,
/// `pg_catalog."set_config"(…)`), which the tokenizer reports as `Other`.
fn mentions_set_config(sql: &str) -> bool {
    let plain: String = sql.chars().filter(|c| !matches!(c, '"' | '`')).collect::<String>().to_ascii_lowercase();
    plain.contains("set_config")
}

/// `true` when the statement may modify data, schema, users or server state.
/// Used to refuse statements on read-only sources (in addition to the
/// session-level read-only mode each driver turns on).
pub fn is_write(sql: &str, d: Dialect) -> bool {
    let toks = tokens(sql, d);
    if toks.is_empty() {
        return false;
    }
    // escape hatch out of the session read-only mode (even spelled as a quoted name)
    if mentions_set_config(&reveal_exec_comments(sql, d)) {
        return true;
    }
    is_write_toks(&toks)
}

fn is_write_toks(toks: &[Tok]) -> bool {
    let Some(first) = toks.iter().find_map(word) else { return false };
    let words: Vec<&str> = toks.iter().filter_map(word).collect();
    let any = |w: &str| words.contains(&w);
    if !READ_VERBS.contains(&first) {
        return true;
    }
    // escape hatches out of the session read-only mode
    if any("SET_CONFIG") || (any("READ") && any("WRITE")) {
        return true;
    }
    match first {
        "SELECT" => {
            // SELECT … INTO creates a table (pg) or writes a file (MySQL)
            has_word_at_depth0_after(toks, "SELECT", "INTO")
        }
        "WITH" => matches!(main_verb(toks).as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "WITH")
            || any("INSERT") || any("UPDATE") || any("DELETE") || any("MERGE"),
        // EXPLAIN ANALYZE runs the statement; a plain EXPLAIN / DESCRIBE does not
        "EXPLAIN" | "DESCRIBE" | "DESC" => wrapped_statement(toks).is_some_and(|inner| !inner.is_empty() && is_write_toks(inner)),
        "PRAGMA" => toks.contains(&Tok::Punct('=')),
        "SET" => {
            // MariaDB `SET STATEMENT … FOR <stmt>` runs <stmt>
            if wrapped_statement(toks).is_some_and(is_write_toks) {
                return true;
            }
            words.iter().any(|w| {
                w.contains("READ_ONLY")
                    || matches!(*w, "TRANSACTION" | "CHARACTERISTICS" | "GLOBAL" | "PERSIST" | "PERSIST_ONLY" | "PASSWORD")
            }) || (any("DEFAULT") && any("ROLE")) // MySQL `SET DEFAULT ROLE … TO user` changes an account
        }
        _ => false,
    }
}

/// `USE db` — switches the connection's default database (MySQL / MariaDB).
pub fn changes_database(sql: &str, d: Dialect) -> bool {
    tokens(sql, d).iter().find_map(word) == Some("USE")
}

/// Verbs whose result is a row set (rowsAffected is reported as null).
pub fn returns_rows_verb(sql: &str, d: Dialect) -> bool {
    let toks = tokens(sql, d);
    matches!(main_verb(&toks).as_str(), "SELECT" | "SHOW" | "EXPLAIN" | "DESCRIBE" | "DESC" | "VALUES" | "TABLE" | "PRAGMA" | "WITH")
}

/// Data-modifying statements (their affected-row count is reported).
pub fn is_dml(sql: &str, d: Dialect) -> bool {
    let toks = tokens(sql, d);
    matches!(main_verb(&toks).as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "REPLACE" | "UPSERT")
}

/// Character offset (UTF-16 code units, as the renderer's JS strings count)
/// of a byte offset in `s`.
pub fn utf16_offset(s: &str, byte_offset: usize) -> u64 {
    let b = byte_offset.min(s.len());
    let mut b2 = b;
    while b2 > 0 && !s.is_char_boundary(b2) {
        b2 -= 1;
    }
    s[..b2].encode_utf16().count() as u64
}

/// Error position for the renderer: 1-based character (UTF-16) offset into
/// the full script of a byte offset in it.
pub fn error_pos(full_sql: &str, byte_offset: usize) -> u64 {
    utf16_offset(full_sql, byte_offset) + 1
}

/// When the engine gives no position: point at the failing statement if it
/// is not the first one (otherwise there is nothing finer to say).
pub fn statement_pos(st: &Stmt, full_sql: &str) -> Option<u64> {
    (st.start > 0).then(|| error_pos(full_sql, st.start))
}

/// Byte offset of the `n`-th character (0-based) of `s`.
pub fn char_to_byte(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map(|(i, _)| i).unwrap_or(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(sql: &str, d: Dialect) -> Vec<String> {
        split_statements(sql, d).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn splits_simple_and_keeps_offsets() {
        let sql = "SELECT 1;  select 2 ;\n\n";
        let st = split_statements(sql, Dialect::Pg);
        assert_eq!(st.len(), 2);
        assert_eq!(st[0].text, "SELECT 1");
        assert_eq!(st[0].start, 0);
        assert_eq!(st[1].text, "select 2");
        assert_eq!(&sql[st[1].start..st[1].start + 8], "select 2");
        assert_eq!(texts("SELECT 1", Dialect::Lite), vec!["SELECT 1"]);
        assert!(texts("  ;; ", Dialect::Pg).is_empty());
    }

    #[test]
    fn respects_strings_and_identifiers() {
        assert_eq!(texts("SELECT 'a;b'; SELECT \"x;y\" FROM t", Dialect::Pg), vec!["SELECT 'a;b'", "SELECT \"x;y\" FROM t"]);
        assert_eq!(texts("SELECT 'it''s;'; SELECT 2", Dialect::Pg), vec!["SELECT 'it''s;'", "SELECT 2"]);
        // MySQL backslash escapes and backticks
        assert_eq!(texts("SELECT 'a\\';b'; SELECT `c;d`", Dialect::My), vec!["SELECT 'a\\';b'", "SELECT `c;d`"]);
        // pg: standard strings do not escape with backslash, E'' strings do
        assert_eq!(texts("SELECT 'a\\'; SELECT 2", Dialect::Pg), vec!["SELECT 'a\\'", "SELECT 2"]);
        assert_eq!(texts("SELECT E'a\\';b'; SELECT 2", Dialect::Pg), vec!["SELECT E'a\\';b'", "SELECT 2"]);
        // sqlite [brackets]
        assert_eq!(texts("SELECT [a;b] FROM t; SELECT 2", Dialect::Lite), vec!["SELECT [a;b] FROM t", "SELECT 2"]);
    }

    #[test]
    fn respects_comments() {
        assert_eq!(texts("SELECT 1 -- ; not here\n; SELECT 2", Dialect::Pg), vec!["SELECT 1 -- ; not here", "SELECT 2"]);
        assert_eq!(texts("/* a; /* nested; */ b; */ SELECT 1; SELECT 2", Dialect::Pg), vec!["/* a; /* nested; */ b; */ SELECT 1", "SELECT 2"]);
        assert_eq!(texts("SELECT 1 # x; y\n; SELECT 2", Dialect::My), vec!["SELECT 1 # x; y", "SELECT 2"]);
        // comment-only chunks are dropped
        assert_eq!(texts("-- just a comment;\n/* c */;SELECT 1;", Dialect::Pg), vec!["SELECT 1"]);
        // MySQL: `--x` is not a comment
        assert_eq!(texts("SELECT 1--1; SELECT 2", Dialect::My), vec!["SELECT 1--1", "SELECT 2"]);
    }

    #[test]
    fn respects_dollar_quotes() {
        let f = "CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql; SELECT f()";
        assert_eq!(
            texts(f, Dialect::Pg),
            vec!["CREATE FUNCTION f() RETURNS int AS $$ BEGIN RETURN 1; END; $$ LANGUAGE plpgsql", "SELECT f()"]
        );
        let tagged = "DO $body$ BEGIN PERFORM 1; $x$ ; $x$ END $body$; SELECT $1";
        assert_eq!(texts(tagged, Dialect::Pg), vec!["DO $body$ BEGIN PERFORM 1; $x$ ; $x$ END $body$", "SELECT $1"]);
    }

    #[test]
    fn mysql_delimiter_and_routines() {
        let sql = "DELIMITER //\nCREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END//\nDELIMITER ;\nCALL p();";
        assert_eq!(texts(sql, Dialect::My), vec!["CREATE PROCEDURE p() BEGIN SELECT 1; SELECT 2; END", "CALL p()"]);
        let trig = "CREATE TRIGGER t AFTER INSERT ON a FOR EACH ROW BEGIN IF NEW.x THEN SET @a = 1; END IF; UPDATE b SET y = 1 WHERE z = CASE WHEN 1 THEN 2 END; END; SELECT 1";
        assert_eq!(texts(trig, Dialect::My).len(), 2);
        let lite = "CREATE TRIGGER tr AFTER INSERT ON a BEGIN INSERT INTO b VALUES (1); DELETE FROM c WHERE 1; END; SELECT 1;";
        assert_eq!(
            texts(lite, Dialect::Lite),
            vec!["CREATE TRIGGER tr AFTER INSERT ON a BEGIN INSERT INTO b VALUES (1); DELETE FROM c WHERE 1; END", "SELECT 1"]
        );
        // plain BEGIN transactions are still split
        assert_eq!(texts("BEGIN; UPDATE a SET b=1 WHERE c; COMMIT;", Dialect::Pg).len(), 3);
    }

    #[test]
    fn detects_destructive_statements() {
        let d = Dialect::Pg;
        assert_eq!(destructive_reason("DROP TABLE users", d).as_deref(), Some("DROP TABLE"));
        assert!(destructive_reason("drop database x", d).is_some());
        assert!(destructive_reason("TRUNCATE t", d).is_some());
        assert!(destructive_reason("ALTER TABLE t DROP COLUMN c", d).is_some());
        assert!(destructive_reason("ALTER TABLE t ADD COLUMN c int", d).is_none());
        assert!(destructive_reason("DELETE FROM t", d).is_some());
        assert!(destructive_reason("DELETE FROM t WHERE id = 1", d).is_none());
        assert!(destructive_reason("UPDATE t SET a = 1", d).is_some());
        assert!(destructive_reason("update t set a = (select 1 where true)", d).is_some());
        assert!(destructive_reason("UPDATE t SET a = 1 WHERE id IN (SELECT 1)", d).is_none());
        assert!(destructive_reason("WITH x AS (SELECT 1 WHERE true) DELETE FROM t", d).is_some());
        assert!(destructive_reason("WITH x AS (SELECT 1) DELETE FROM t WHERE id = 2", d).is_none());
        assert!(destructive_reason("SELECT 'DROP TABLE x'", d).is_none());
        assert!(destructive_reason("-- DROP TABLE x\nSELECT 1", d).is_none());
        assert!(destructive_reason("SELECT * FROM t WHERE x = 'delete'", d).is_none());
        assert!(destructive_reason("INSERT INTO t VALUES (1)", d).is_none());
        assert!(destructive_reason("DELETE t1 FROM t1 JOIN t2 ON t1.a = t2.a", Dialect::My).is_some());
    }

    #[test]
    fn detects_writes() {
        let d = Dialect::Pg;
        for r in ["SELECT 1", "select * from t where a = 'insert'", "WITH a AS (SELECT 1) SELECT * FROM a", "SHOW search_path", "EXPLAIN SELECT 1", "EXPLAIN ANALYZE SELECT 1", "VALUES (1)", "BEGIN", "COMMIT", "SET search_path = public", "-- c\nSELECT 2"] {
            assert!(!is_write(r, d), "{r}");
        }
        for w in [
            "INSERT INTO t VALUES (1)",
            "UPDATE t SET a = 1 WHERE b",
            "DELETE FROM t WHERE a",
            "CREATE TABLE x (a int)",
            "DROP TABLE x",
            "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d",
            "SELECT * INTO newtab FROM t",
            "EXPLAIN ANALYZE DELETE FROM t",
            "SET default_transaction_read_only = off",
            "SET SESSION CHARACTERISTICS AS TRANSACTION READ WRITE",
            "BEGIN READ WRITE",
            "SELECT set_config('default_transaction_read_only', 'off', false)",
            "VACUUM",
            "COPY t FROM '/tmp/x'",
            "CALL p()",
            "GRANT ALL ON t TO u",
        ] {
            assert!(is_write(w, d), "{w}");
        }
        assert!(is_write("PRAGMA user_version = 3", Dialect::Lite));
        assert!(!is_write("PRAGMA table_info(t)", Dialect::Lite));
        assert!(is_write("SET GLOBAL max_connections = 10", Dialect::My));
        assert!(is_write("REPLACE INTO t VALUES (1)", Dialect::My));
    }

    #[test]
    fn mysql_executable_comments_are_code() {
        let m = Dialect::My;
        // `/*! … */` content runs on the server: it must be split and classified
        let sql = "SELECT 1 /*!; DROP TABLE users */";
        let st = texts(sql, m);
        assert_eq!(st, vec!["SELECT 1 /*!", "DROP TABLE users */"]);
        assert!(st.iter().any(|s| destructive_reason(s, m).is_some()), "{st:?}");
        assert!(st.iter().any(|s| is_write(s, m)));
        for hidden in [
            "/*! DELETE FROM users */",
            "/*!50000 DELETE FROM users */",
            "/*M!100100 DELETE FROM users */",
            "SELECT 1 /*!50000 , (SELECT 1) */; /*!40101 TRUNCATE t */",
        ] {
            let st = texts(hidden, m);
            assert!(st.iter().any(|s| destructive_reason(s, m).is_some()), "{hidden}: {st:?}");
            assert!(st.iter().any(|s| is_write(s, m)), "{hidden}");
        }
        // read-only escape hatch hidden in an executable comment
        assert!(is_write("SET /*!40000 SESSION TRANSACTION READ WRITE */", m));
        assert!(is_write("SELECT 1 /*! INTO OUTFILE '/tmp/x' */", m));
        // mysqldump headers are statements now (they used to be dropped as comments)
        assert_eq!(texts("/*!40101 SET NAMES utf8mb4 */;\nSELECT 1;", m), vec!["/*!40101 SET NAMES utf8mb4 */", "SELECT 1"]);
        assert!(!is_write("/*!40101 SET NAMES utf8mb4 */", m));
        // optimizer hints, plain comments and strings are untouched
        assert!(!is_write("SELECT /*+ MAX_EXECUTION_TIME(1000) */ 1", m));
        assert!(destructive_reason("SELECT '/*! DROP TABLE x */'", m).is_none());
        assert!(destructive_reason("SELECT 1 /* ! DROP TABLE x */", m).is_none());
        // Postgres has no executable comments
        assert!(destructive_reason("/*! DROP TABLE x */ SELECT 1", Dialect::Pg).is_none());
        // offsets of the original text are kept
        let st = split_statements("SELECT 1; /*!40101 SET x = 1 */", m);
        assert_eq!(st[1].start, 10);
    }

    #[test]
    fn destructive_guard_sees_through_wrappers() {
        let d = Dialect::Pg;
        // data-modifying CTEs
        assert_eq!(destructive_reason("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", d).as_deref(), Some("DELETE without WHERE"));
        assert_eq!(destructive_reason("with u as (update t set a = 1 returning id) select count(*) from u", d).as_deref(), Some("UPDATE without WHERE"));
        assert!(destructive_reason("WITH d AS MATERIALIZED (DELETE FROM t RETURNING *) SELECT 1", d).is_some());
        assert!(destructive_reason("WITH d AS (DELETE FROM t WHERE id = 1 RETURNING *) SELECT * FROM d", d).is_none());
        assert!(destructive_reason("WITH u AS (UPDATE t SET a = (SELECT 1 WHERE true) RETURNING 1) SELECT 1", d).is_some());
        assert!(destructive_reason("WITH u AS (UPDATE t SET a = 1 WHERE b RETURNING 1) UPDATE t2 SET c = 2", d).is_some());
        // EXPLAIN ANALYZE executes the statement; plain EXPLAIN does not
        assert!(destructive_reason("EXPLAIN ANALYZE DELETE FROM t", d).is_some());
        assert!(destructive_reason("explain (analyze, buffers) update t set a = 1", d).is_some());
        assert!(destructive_reason("EXPLAIN DELETE FROM t", d).is_none());
        assert!(destructive_reason("EXPLAIN ANALYZE DELETE FROM t WHERE id = 1", d).is_none());
        // a prepared statement runs later through EXECUTE
        assert!(destructive_reason("PREPARE p AS DELETE FROM t", d).is_some());
        assert!(destructive_reason("PREPARE p (int) AS DELETE FROM t WHERE id = $1", d).is_none());
        // MariaDB ANALYZE <stmt> and SET STATEMENT … FOR <stmt> execute it
        let m = Dialect::My;
        assert!(destructive_reason("ANALYZE DELETE FROM t", m).is_some());
        assert!(destructive_reason("ANALYZE FORMAT=JSON UPDATE t SET a = 1", m).is_some());
        assert!(destructive_reason("SET STATEMENT max_statement_time = 5 FOR DELETE FROM t", m).is_some());
        assert!(destructive_reason("SET STATEMENT max_statement_time = 5 FOR SELECT 1", m).is_none());
        assert!(destructive_reason("ANALYZE TABLE t", m).is_none());
        assert!(destructive_reason("ANALYZE t", d).is_none());
        // comments / case / spacing don't hide anything
        assert!(destructive_reason("dRoP/**/TaBlE x", d).is_some());
        assert!(destructive_reason("-- note\n  /* c */ TRUNCATE t", d).is_some());
        assert!(destructive_reason("DELETE\nFROM t -- WHERE id = 1", d).is_some());
        // no false positives on look-alikes
        assert!(destructive_reason("CREATE TABLE c (id int REFERENCES p ON DELETE CASCADE ON UPDATE CASCADE)", d).is_none());
        assert!(destructive_reason("INSERT INTO t VALUES (1) ON DUPLICATE KEY UPDATE a = 1", m).is_none());
        assert!(destructive_reason("SELECT * FROM t FOR UPDATE", d).is_none());
    }

    #[test]
    fn read_only_check_sees_through_wrappers() {
        let d = Dialect::Pg;
        // set_config spelled as a quoted identifier still turns read-only off
        assert!(is_write("SELECT \"set_config\"('default_transaction_read_only', 'off', false)", d));
        assert!(is_write("SELECT pg_catalog.\"set_config\"('default_transaction_read_only', 'off', false)", d));
        assert!(is_write("EXPLAIN ANALYZE WITH x AS (SELECT 1) DELETE FROM t", d));
        assert!(!is_write("EXPLAIN DELETE FROM t", d));
        assert!(!is_write("DESCRIBE t", Dialect::My));
        let m = Dialect::My;
        assert!(is_write("SET STATEMENT max_statement_time = 5 FOR DELETE FROM t WHERE id = 1", m));
        assert!(!is_write("SET STATEMENT max_statement_time = 5 FOR SELECT 1", m));
        assert!(is_write("SET PASSWORD FOR 'root'@'%' = 'x'", m));
        assert!(is_write("SET DEFAULT ROLE ALL TO 'app'@'%'", m));
        assert!(is_write("ANALYZE DELETE FROM t WHERE id = 1", m));
        assert!(!is_write("SET NAMES utf8mb4", m));
        assert!(!is_write("SET @a = 1", m));
    }

    #[test]
    fn verbs_and_offsets() {
        assert!(returns_rows_verb("with a as (select 1) select * from a", Dialect::Pg));
        assert!(!returns_rows_verb("insert into t values (1)", Dialect::Pg));
        assert_eq!(utf16_offset("aé😀b", 0), 0);
        assert_eq!(utf16_offset("aé😀b", 3), 2);
        assert_eq!(utf16_offset("aé😀b", 7), 4);
        assert_eq!(char_to_byte("aé😀b", 2), 3);
        assert_eq!(char_to_byte("ab", 9), 2);
    }
}
