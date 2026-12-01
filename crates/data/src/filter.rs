//! Grid filters / quick search / ordering → SQL with BOUND parameters.
//!
//! Column names are checked against the table's real columns and quoted;
//! values only ever travel as parameters (text, cast server-side to the
//! column type for Postgres).

use crate::ident::{escape_like, quote_ident, Dialect};
use crate::model::{FilterOp, OrderDir, RowFilter};

#[derive(Debug, Clone, PartialEq)]
pub struct ColMeta {
    pub name: String,
    /// display type (format_type / COLUMN_TYPE / declared type)
    pub data_type: String,
    /// Postgres: SQL type to cast text parameters to (`format_type` output)
    pub cast: Option<String>,
    /// text-like column, included in quick search
    pub searchable: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WhereClause {
    /// `""` or `" WHERE …"`
    pub sql: String,
    pub params: Vec<Option<String>>,
    /// per parameter: the column it is compared with as that column's type
    /// (`None` for LIKE / search patterns, which compare as text)
    pub param_cols: Vec<Option<String>>,
}

fn find<'a>(cols: &'a [ColMeta], name: &str) -> Result<&'a ColMeta, String> {
    cols.iter().find(|c| c.name == name).ok_or_else(|| format!("Unknown column \"{name}\"."))
}

struct Builder<'a> {
    d: Dialect,
    params: &'a mut Vec<Option<String>>,
    param_cols: &'a mut Vec<Option<String>>,
}

impl Builder<'_> {
    /// Push a (text-compared) parameter and return its placeholder.
    fn ph(&mut self, v: Option<String>) -> String {
        self.param_cols.push(None);
        self.push(v)
    }
    fn push(&mut self, v: Option<String>) -> String {
        self.params.push(v);
        match self.d {
            Dialect::Pg => format!("${}", self.params.len()),
            Dialect::My | Dialect::Lite => "?".to_string(),
        }
    }
    /// Placeholder typed like the column (Postgres casts text → column type).
    fn typed(&mut self, col: &ColMeta, v: Option<String>) -> String {
        self.param_cols.push(Some(col.name.clone()));
        let p = self.push(v);
        match (self.d, &col.cast) {
            (Dialect::Pg, Some(t)) => format!("({p}::text)::{t}"),
            (Dialect::Pg, None) => format!("{p}::text"),
            _ => p,
        }
    }
    fn as_text(&self, col: &str) -> String {
        let q = quote_ident(self.d, col);
        match self.d {
            Dialect::Pg => format!("{q}::text"),
            Dialect::My => format!("CAST({q} AS CHAR)"),
            Dialect::Lite => format!("CAST({q} AS TEXT)"),
        }
    }
}

/// Build the WHERE clause for `filters` + quick `search`.
pub fn build_where(d: Dialect, cols: &[ColMeta], filters: &[RowFilter], search: Option<&str>) -> Result<WhereClause, String> {
    let mut params = Vec::new();
    let mut param_cols = Vec::new();
    let mut parts: Vec<String> = Vec::new();
    {
        let mut b = Builder { d, params: &mut params, param_cols: &mut param_cols };
        for f in filters {
            let col = find(cols, &f.column)?;
            let q = quote_ident(d, &col.name);
            let val = f.value.clone();
            let part = match f.op {
                FilterOp::IsNull => format!("{q} IS NULL"),
                FilterOp::NotNull => format!("{q} IS NOT NULL"),
                FilterOp::Eq if val.is_none() => format!("{q} IS NULL"),
                FilterOp::Neq if val.is_none() => format!("{q} IS NOT NULL"),
                FilterOp::Eq | FilterOp::Neq | FilterOp::Lt | FilterOp::Lte | FilterOp::Gt | FilterOp::Gte => {
                    let op = match f.op {
                        FilterOp::Eq => "=",
                        FilterOp::Neq => "<>",
                        FilterOp::Lt => "<",
                        FilterOp::Lte => "<=",
                        FilterOp::Gt => ">",
                        _ => ">=",
                    };
                    let p = b.typed(col, val);
                    if f.op == FilterOp::Neq {
                        // include NULLs like a spreadsheet "not equal" would
                        format!("({q} {op} {p} OR {q} IS NULL)")
                    } else {
                        format!("{q} {op} {p}")
                    }
                }
                FilterOp::Like | FilterOp::Ilike => {
                    let v = val.unwrap_or_default();
                    let text = b.as_text(&col.name);
                    match (d, f.op) {
                        (Dialect::Pg, FilterOp::Like) => format!("{text} LIKE {}", b.ph(Some(v)) + "::text"),
                        (Dialect::Pg, _) => format!("{text} ILIKE {}", b.ph(Some(v)) + "::text"),
                        (_, FilterOp::Like) => format!("{text} LIKE {}", b.ph(Some(v))),
                        (_, _) => format!("LOWER({text}) LIKE LOWER({})", b.ph(Some(v))),
                    }
                }
                FilterOp::In => {
                    let items: Vec<String> =
                        val.unwrap_or_default().split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
                    if items.is_empty() {
                        "1 = 0".to_string()
                    } else {
                        let phs: Vec<String> = items.into_iter().map(|v| b.typed(col, Some(v))).collect();
                        format!("{q} IN ({})", phs.join(", "))
                    }
                }
            };
            parts.push(part);
        }
        if let Some(s) = search.map(str::trim).filter(|s| !s.is_empty()) {
            let mut targets: Vec<&ColMeta> = cols.iter().filter(|c| c.searchable).collect();
            if targets.is_empty() {
                targets = cols.iter().collect();
            }
            if !targets.is_empty() {
                let pattern = format!("%{}%", escape_like(s));
                let ors: Vec<String> = match d {
                    Dialect::Pg => {
                        let p = b.ph(Some(pattern));
                        targets.iter().map(|c| format!("{} ILIKE {p}::text", b.as_text(&c.name))).collect()
                    }
                    Dialect::My => targets
                        .iter()
                        .map(|c| format!("LOWER({}) LIKE LOWER({})", b.as_text(&c.name), b.ph(Some(pattern.clone()))))
                        .collect(),
                    Dialect::Lite => targets
                        .iter()
                        .map(|c| format!("{} LIKE {} ESCAPE '\\'", b.as_text(&c.name), b.ph(Some(pattern.clone()))))
                        .collect(),
                };
                parts.push(format!("({})", ors.join(" OR ")));
            }
        }
    }
    let sql = if parts.is_empty() { String::new() } else { format!(" WHERE {}", parts.join(" AND ")) };
    Ok(WhereClause { sql, params, param_cols })
}

/// ORDER BY clause (validated column), falling back to the primary key so
/// paging is deterministic. `""` when there is nothing to order by.
pub fn build_order(d: Dialect, cols: &[ColMeta], order_by: Option<&str>, dir: OrderDir, pk: &[String]) -> Result<String, String> {
    let dir_s = match dir {
        OrderDir::Asc => "ASC",
        OrderDir::Desc => "DESC",
    };
    if let Some(c) = order_by.filter(|c| !c.is_empty()) {
        let col = find(cols, c)?;
        let mut s = format!(" ORDER BY {} {dir_s}", quote_ident(d, &col.name));
        // tie-breaker on the key for stable pages
        for k in pk.iter().filter(|k| *k != &col.name) {
            s.push_str(&format!(", {}", quote_ident(d, k)));
        }
        return Ok(s);
    }
    if pk.is_empty() {
        return Ok(String::new());
    }
    let keys: Vec<String> = pk.iter().map(|k| format!("{} {dir_s}", quote_ident(d, k))).collect();
    Ok(format!(" ORDER BY {}", keys.join(", ")))
}

/// Text-like type names (quick search targets).
pub fn is_textual(type_name: &str) -> bool {
    let t = type_name.to_ascii_lowercase();
    ["char", "text", "clob", "string", "citext", "uuid", "json", "enum", "set(", "name", "xml"].iter().any(|k| t.contains(k))
        && !t.contains("binary")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols() -> Vec<ColMeta> {
        vec![
            ColMeta { name: "id".into(), data_type: "integer".into(), cast: Some("integer".into()), searchable: false },
            ColMeta { name: "name".into(), data_type: "text".into(), cast: Some("text".into()), searchable: true },
            ColMeta { name: "e\"vil".into(), data_type: "varchar(5)".into(), cast: Some("character varying(5)".into()), searchable: true },
        ]
    }

    fn f(column: &str, op: FilterOp, value: Option<&str>) -> RowFilter {
        RowFilter { column: column.into(), op, value: value.map(String::from) }
    }

    #[test]
    fn pg_filters_use_typed_placeholders() {
        let w = build_where(
            Dialect::Pg,
            &cols(),
            &[f("id", FilterOp::Gte, Some("5")), f("name", FilterOp::Ilike, Some("%bo%")), f("id", FilterOp::In, Some("1, 2,,3"))],
            None,
        )
        .unwrap();
        assert_eq!(
            w.sql,
            " WHERE \"id\" >= ($1::text)::integer AND \"name\"::text ILIKE $2::text AND \"id\" IN (($3::text)::integer, ($4::text)::integer, ($5::text)::integer)"
        );
        assert_eq!(w.params, vec![Some("5".into()), Some("%bo%".into()), Some("1".into()), Some("2".into()), Some("3".into())]);
    }

    #[test]
    fn values_never_reach_the_sql_text() {
        let evil = "1'; DROP TABLE users; --";
        for d in [Dialect::Pg, Dialect::My, Dialect::Lite] {
            let w = build_where(d, &cols(), &[f("name", FilterOp::Eq, Some(evil))], Some(evil)).unwrap();
            assert!(!w.sql.contains("DROP"), "{d:?}: {}", w.sql);
            assert!(w.params.iter().any(|p| p.as_deref() == Some(evil)));
        }
        // a hostile column name is rejected (it is not a real column)
        assert!(build_where(Dialect::Pg, &cols(), &[f("id\" OR 1=1 --", FilterOp::Eq, Some("1"))], None).is_err());
        // a real column with a quote in its name is quoted correctly
        let w = build_where(Dialect::Pg, &cols(), &[f("e\"vil", FilterOp::IsNull, None)], None).unwrap();
        assert_eq!(w.sql, " WHERE \"e\"\"vil\" IS NULL");
    }

    #[test]
    fn mysql_and_sqlite_placeholders() {
        let w = build_where(Dialect::My, &cols(), &[f("id", FilterOp::Neq, Some("3")), f("name", FilterOp::Ilike, Some("a%"))], Some("x_y"))
            .unwrap();
        assert_eq!(
            w.sql,
            " WHERE (`id` <> ? OR `id` IS NULL) AND LOWER(CAST(`name` AS CHAR)) LIKE LOWER(?) AND (LOWER(CAST(`name` AS CHAR)) LIKE LOWER(?) OR LOWER(CAST(`e\"vil` AS CHAR)) LIKE LOWER(?))"
        );
        assert_eq!(w.params.len(), 4);
        assert_eq!(w.params[2].as_deref(), Some("%x\\_y%"));
        let l = build_where(Dialect::Lite, &cols(), &[], Some("q")).unwrap();
        assert_eq!(l.sql, " WHERE (CAST(\"name\" AS TEXT) LIKE ? ESCAPE '\\' OR CAST(\"e\"\"vil\" AS TEXT) LIKE ? ESCAPE '\\')");
        let pg = build_where(Dialect::Pg, &cols(), &[], Some("q")).unwrap();
        assert_eq!(pg.sql, " WHERE (\"name\"::text ILIKE $1::text OR \"e\"\"vil\"::text ILIKE $1::text)");
        assert_eq!(pg.params.len(), 1);
    }

    #[test]
    fn null_comparisons_and_empty_in() {
        let w = build_where(Dialect::Lite, &cols(), &[f("id", FilterOp::Eq, None), f("id", FilterOp::In, Some(" , "))], None).unwrap();
        assert_eq!(w.sql, " WHERE \"id\" IS NULL AND 1 = 0");
        assert!(w.params.is_empty());
        assert_eq!(build_where(Dialect::Pg, &cols(), &[], Some("  ")).unwrap(), WhereClause::default());
    }

    #[test]
    fn ordering() {
        let pk = vec!["id".to_string()];
        assert_eq!(build_order(Dialect::Pg, &cols(), Some("name"), OrderDir::Desc, &pk).unwrap(), " ORDER BY \"name\" DESC, \"id\"");
        assert_eq!(build_order(Dialect::My, &cols(), None, OrderDir::Asc, &pk).unwrap(), " ORDER BY `id` ASC");
        assert_eq!(build_order(Dialect::Lite, &cols(), None, OrderDir::Asc, &[]).unwrap(), "");
        assert!(build_order(Dialect::Pg, &cols(), Some("nope; drop"), OrderDir::Asc, &pk).is_err());
    }

    #[test]
    fn textual_types() {
        assert!(is_textual("character varying(255)"));
        assert!(is_textual("TEXT"));
        assert!(is_textual("enum('a','b')"));
        assert!(!is_textual("integer"));
        assert!(!is_textual("varbinary(16)"));
        assert!(!is_textual("timestamp with time zone"));
    }
}
