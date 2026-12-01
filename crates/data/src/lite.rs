//! SQLite driver (rusqlite, bundled). All work runs on the blocking pool; a
//! file is opened read-write (never created) unless the source is read-only.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::types::{Value as LiteValue, ValueRef};
use rusqlite::{Connection, InterruptHandle, OpenFlags};
use serde_json::Value;

use crate::cell;
use crate::conn::*;
use crate::export::ExportWriter;
use crate::filter::{build_order, build_where, is_textual, ColMeta};
use crate::ident::{qualified, quote_ident, Dialect};
use crate::model::*;
use crate::sqltext::{self, Stmt};

const D: Dialect = Dialect::Lite;
const KEY: &str = "main";
/// row counts above this are reported as unknown (bounded scan)
const COUNT_CAP: u64 = 1_000_000;

pub struct LiteLane {
    conn: Arc<std::sync::Mutex<Connection>>,
    interrupt: InterruptHandle,
    state: LaneState,
}

impl HasLaneState for LiteLane {
    fn state(&self) -> &LaneState {
        &self.state
    }
}

pub struct LiteBackend {
    pub path: PathBuf,
    read_only: AtomicBool,
    lanes: Lanes<String, LiteLane>,
}

pub fn lite_err(e: &rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, Some(msg)) if f.code == rusqlite::ErrorCode::OperationInterrupted => {
            format!("Query cancelled ({msg}).")
        }
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted => "Query cancelled.".into(),
        rusqlite::Error::SqliteFailure(_, Some(msg)) => msg.clone(),
        rusqlite::Error::SqlInputError { msg, .. } => msg.clone(),
        other => other.to_string(),
    }
}

fn lite_query_error(e: &rusqlite::Error, st: &Stmt, full_sql: &str) -> QueryError {
    match e {
        rusqlite::Error::SqlInputError { error, msg, offset, .. } => QueryError {
            message: msg.clone(),
            position: if *offset >= 0 { Some(sqltext::error_pos(full_sql, st.start + *offset as usize)) } else { sqltext::statement_pos(st, full_sql) },
            code: Some(format!("{:?} ({})", error.code, error.extended_code)),
        },
        rusqlite::Error::SqliteFailure(f, _) => QueryError {
            message: lite_err(e),
            position: sqltext::statement_pos(st, full_sql),
            code: Some(format!("{:?} ({})", f.code, f.extended_code)),
        },
        other => QueryError { message: lite_err(other), position: sqltext::statement_pos(st, full_sql), code: None },
    }
}

/// SQLite value → CellValue (`decl` = declared column type, if any).
pub fn lite_cell(v: ValueRef<'_>, decl: Option<&str>, full: bool) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => cell::int(i),
        ValueRef::Real(f) => cell::float(f),
        ValueRef::Text(t) => {
            if decl.is_some_and(|d| d.to_ascii_uppercase().contains("JSON")) {
                cell::json_doc(&String::from_utf8_lossy(t), full)
            } else {
                cell::text_bytes(t, full)
            }
        }
        ValueRef::Blob(b) => cell::binary(b, full),
    }
}

/// CellValue → SQLite parameter, keeping numbers numeric (affinity-safe).
pub fn lite_param(v: &Value) -> Result<LiteValue, String> {
    Ok(match v {
        Value::Null => LiteValue::Null,
        Value::Bool(b) => LiteValue::Integer(*b as i64),
        Value::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) => LiteValue::Integer(i),
            (None, Some(f)) => LiteValue::Real(f),
            _ => LiteValue::Text(n.to_string()),
        },
        Value::String(s) => LiteValue::Text(s.clone()),
        Value::Object(o) if o.get("$type").and_then(Value::as_str) == Some("number") => {
            let s = o.get("value").and_then(Value::as_str).unwrap_or("");
            match s.parse::<i64>() {
                Ok(i) => LiteValue::Integer(i),
                Err(_) => LiteValue::Text(s.to_string()),
            }
        }
        other => match cell::to_param(other)? {
            Some(s) => LiteValue::Text(s),
            None => LiteValue::Null,
        },
    })
}

/// Filter values: numeric text binds as a number (works for every affinity).
fn filter_param(p: &Option<String>) -> LiteValue {
    match p {
        None => LiteValue::Null,
        Some(s) => {
            let t = s.trim();
            if !t.is_empty() && t == s && crate::ident::is_numeric_literal(t) {
                if let Ok(i) = t.parse::<i64>() {
                    return LiteValue::Integer(i);
                }
                if let Ok(f) = t.parse::<f64>() {
                    return LiteValue::Real(f);
                }
            }
            LiteValue::Text(s.clone())
        }
    }
}

struct LiteCol {
    meta: ColMeta,
    notnull: bool,
    default: Option<String>,
    pk: i64,
    ordinal: u32,
}

fn table_kind(c: &Connection, db: &str, name: &str) -> Result<(String, Option<String>), String> {
    let sql = format!("SELECT type, sql FROM {}.sqlite_master WHERE name = ?1 AND type IN ('table','view')", quote_ident(D, db));
    c.query_row(&sql, [name], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => format!("Table \"{name}\" was not found."),
            other => lite_err(&other),
        })
}

fn columns(c: &Connection, db: &str, name: &str) -> Result<Vec<LiteCol>, String> {
    let mut st = c
        .prepare("SELECT cid, name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1, ?2) ORDER BY cid")
        .map_err(|e| lite_err(&e))?;
    let rows = st
        .query_map([name, db], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, i64>(3)? != 0,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, i64>(6)?,
            ))
        })
        .map_err(|e| lite_err(&e))?;
    let mut out = Vec::new();
    for r in rows {
        let (cid, n, t, notnull, default, pk, hidden) = r.map_err(|e| lite_err(&e))?;
        if hidden == 1 {
            continue;
        }
        let upper = t.to_ascii_uppercase();
        let searchable = t.is_empty() || is_textual(&t) || !(upper.contains("INT") || upper.contains("REAL") || upper.contains("FLOA") || upper.contains("DOUB") || upper.contains("BLOB") || upper.contains("NUM") || upper.contains("DEC") || upper.contains("BOOL"));
        out.push(LiteCol {
            meta: ColMeta { name: n, data_type: t, cast: None, searchable },
            notnull,
            default,
            pk,
            ordinal: (cid + 1).max(0) as u32,
        });
    }
    Ok(out)
}

fn pk_of(cols: &[LiteCol]) -> Vec<String> {
    let mut pk: Vec<&LiteCol> = cols.iter().filter(|c| c.pk > 0).collect();
    pk.sort_by_key(|c| c.pk);
    pk.into_iter().map(|c| c.meta.name.clone()).collect()
}

fn bounded_count(c: &Connection, table: &str, where_sql: &str, params: &[LiteValue]) -> Option<u64> {
    let sql = format!("SELECT count(*) FROM (SELECT 1 FROM {table}{where_sql} LIMIT {})", COUNT_CAP + 1);
    let n: i64 = c.query_row(&sql, rusqlite::params_from_iter(params.iter()), |r| r.get(0)).ok()?;
    let n = n.max(0) as u64;
    (n <= COUNT_CAP).then_some(n)
}

impl LiteBackend {
    pub fn new(path: PathBuf, read_only: bool) -> Self {
        Self { path, read_only: AtomicBool::new(read_only), lanes: Lanes::default() }
    }

    pub fn read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Ordering::SeqCst);
        self.lanes.clear();
    }

    fn open(&self) -> Result<Connection, ConnectError> {
        if !self.path.is_file() {
            return Err(ConnectError::new(format!("{} does not exist.", self.path.display())));
        }
        let base = OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let flags = if self.read_only() { base | OpenFlags::SQLITE_OPEN_READ_ONLY } else { base | OpenFlags::SQLITE_OPEN_READ_WRITE };
        let c = Connection::open_with_flags(&self.path, flags).map_err(|e| ConnectError::new(lite_err(&e)))?;
        c.busy_timeout(Duration::from_secs(5)).map_err(|e| ConnectError::new(lite_err(&e)))?;
        // a corrupt / non-database file fails here instead of later
        c.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).map_err(|e| ConnectError::new(lite_err(&e)))?;
        Ok(c)
    }

    /// The lane's connection, opened on the blocking pool: opening reads the
    /// schema and may wait up to the busy timeout (5 s) for a locked file —
    /// that must not stall an async worker thread.
    async fn lane(&self, lane: Lane) -> Result<Arc<LiteLane>, ConnectError> {
        if let Some(l) = self.lanes.get(&KEY.to_string(), lane) {
            return Ok(l);
        }
        let (path, ro) = (self.path.clone(), self.read_only());
        let c = tokio::task::spawn_blocking(move || LiteBackend::new(path, ro).open())
            .await
            .map_err(|e| ConnectError::new(format!("SQLite worker failed: {e}")))??;
        let interrupt = c.get_interrupt_handle();
        let l = Arc::new(LiteLane { conn: Arc::new(std::sync::Mutex::new(c)), interrupt, state: LaneState::new() });
        Ok(self.lanes.put(KEY.to_string(), lane, l))
    }

    pub async fn connect(&self) -> Result<String, ConnectError> {
        self.lane(Lane::Meta).await?;
        Ok(rusqlite::version().to_string())
    }

    pub fn reap(&self) -> usize {
        self.lanes.reap(IDLE_CLOSE)
    }

    pub fn close(&self) {
        self.lanes.clear();
    }

    pub fn cancel(&self) -> bool {
        let mut any = false;
        for l in self.lanes.of_lane(Lane::Query) {
            if l.state.is_busy() {
                l.interrupt.interrupt();
                any = true;
            }
        }
        any
    }

    /// Run `f` with the lane's connection on the blocking pool; interrupted on timeout.
    async fn run<T, F>(&self, lane: Lane, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T, String> + Send + 'static,
    {
        let l = self.lane(lane).await?;
        let _busy = l.state.busy();
        let conn = l.conn.clone();
        let task = tokio::task::spawn_blocking(move || {
            let mut g = conn.lock().map_err(|_| "The SQLite connection is unavailable.".to_string())?;
            f(&mut g)
        });
        let limit = match lane {
            Lane::Meta => META_TIMEOUT,
            Lane::Query => QUERY_TIMEOUT,
        };
        match tokio::time::timeout(limit, task).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                // a panic poisoned the connection's mutex (maybe mid-transaction):
                // retire it so the next call opens a fresh one
                l.state.kill();
                Err(format!("SQLite worker failed: {e}"))
            }
            Err(_) => {
                l.interrupt.interrupt();
                l.state.kill();
                Err(format!("Timed out after {} s — the statement was interrupted.", limit.as_secs()))
            }
        }
    }

    pub async fn server_info(&self) -> Result<ServerInfo, String> {
        let size = std::fs::metadata(&self.path).ok().map(|m| m.len());
        let path = self.path.display().to_string();
        self.run(Lane::Meta, move |c| {
            let mut details = vec![Detail::new("File", path)];
            for p in ["page_size", "page_count", "freelist_count", "journal_mode", "encoding", "user_version", "application_id", "auto_vacuum", "foreign_keys"] {
                let v: Result<Value, _> = c.query_row(&format!("PRAGMA {p}"), [], |r| Ok(lite_cell(r.get_ref(0)?, None, true)));
                if let Ok(v) = v {
                    let s = match v {
                        Value::String(s) => s,
                        other => other.to_string(),
                    };
                    details.push(Detail::new(p, s));
                }
            }
            Ok(ServerInfo {
                engine: DbEngine::Sqlite,
                version: rusqlite::version().to_string(),
                uptime_secs: None,
                connections: None,
                max_connections: None,
                data_size_bytes: size,
                details,
            })
        })
        .await
    }

    pub async fn databases(&self) -> Result<Vec<DbInfo>, String> {
        self.run(Lane::Meta, |c| {
            let mut st = c.prepare("SELECT name FROM pragma_database_list ORDER BY seq").map_err(|e| lite_err(&e))?;
            let names: Vec<String> = st.query_map([], |r| r.get(0)).map_err(|e| lite_err(&e))?.filter_map(Result::ok).collect();
            drop(st);
            let mut out = Vec::new();
            for n in names {
                let q = quote_ident(D, &n);
                let pages: Option<i64> = c.query_row(&format!("PRAGMA {q}.page_count"), [], |r| r.get(0)).ok();
                let psize: Option<i64> = c.query_row(&format!("PRAGMA {q}.page_size"), [], |r| r.get(0)).ok();
                let tables: Option<i64> = c
                    .query_row(&format!("SELECT count(*) FROM {q}.sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'"), [], |r| r.get(0))
                    .ok();
                let enc: Option<String> = c.query_row("PRAGMA encoding", [], |r| r.get(0)).ok();
                out.push(DbInfo {
                    is_system: n == "temp",
                    size_bytes: match (pages, psize) {
                        (Some(a), Some(b)) => Some((a.max(0) * b.max(0)) as u64),
                        _ => None,
                    },
                    table_count: tables.map(|t| t.max(0) as u64),
                    owner: None,
                    encoding: enc,
                    name: n,
                });
            }
            Ok(out)
        })
        .await
    }

    pub async fn schema(&self, db: &str) -> Result<Vec<SchemaNode>, String> {
        let db = if db.is_empty() { "main".to_string() } else { db.to_string() };
        self.run(Lane::Meta, move |c| {
            let sql = format!(
                "SELECT name, type FROM {}.sqlite_master WHERE type IN ('table','view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
                quote_ident(D, &db)
            );
            let mut st = c.prepare(&sql).map_err(|e| lite_err(&e))?;
            let list: Vec<(String, String)> =
                st.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| lite_err(&e))?.filter_map(Result::ok).collect();
            drop(st);
            let objects = list
                .into_iter()
                .enumerate()
                .map(|(i, (name, ty))| {
                    let view = ty == "view";
                    let rows = if view || i >= 200 { None } else { bounded_count(c, &qualified(D, Some(&db), &name), "", &[]) };
                    DbObject {
                        schema: Some(db.clone()),
                        name,
                        kind: if view { ObjectKind::View } else { ObjectKind::Table },
                        rows_estimate: rows,
                        size_bytes: None,
                        comment: None,
                    }
                })
                .collect();
            Ok(vec![SchemaNode { name: String::new(), objects }])
        })
        .await
    }

    pub async fn structure(&self, db: &str, name: &str) -> Result<TableStructure, String> {
        let db = if db.is_empty() { "main".to_string() } else { db.to_string() };
        let name = name.to_string();
        self.run(Lane::Meta, move |c| {
            let (ty, sql) = table_kind(c, &db, &name)?;
            let cols = columns(c, &db, &name)?;
            let pk = pk_of(&cols);
            let mut indexes = Vec::new();
            {
                let mut st = c
                    .prepare("SELECT name, \"unique\", origin FROM pragma_index_list(?1, ?2) ORDER BY seq")
                    .map_err(|e| lite_err(&e))?;
                let list: Vec<(String, bool, String)> = st
                    .query_map([name.as_str(), db.as_str()], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0, r.get(2)?)))
                    .map_err(|e| lite_err(&e))?
                    .filter_map(Result::ok)
                    .collect();
                drop(st);
                for (iname, unique, origin) in list {
                    let mut st = c.prepare("SELECT name FROM pragma_index_info(?1, ?2) ORDER BY seqno").map_err(|e| lite_err(&e))?;
                    let cols: Vec<String> = st
                        .query_map([iname.as_str(), db.as_str()], |r| r.get::<_, Option<String>>(0))
                        .map_err(|e| lite_err(&e))?
                        .filter_map(Result::ok)
                        .map(|n| n.unwrap_or_else(|| "(expression)".into()))
                        .collect();
                    indexes.push(IndexInfo { name: iname, columns: cols, unique, primary: origin == "pk", method: None });
                }
            }
            if !pk.is_empty() && !indexes.iter().any(|i| i.primary) {
                // INTEGER PRIMARY KEY (rowid alias) has no index entry
                indexes.insert(0, IndexInfo { name: "PRIMARY KEY".into(), columns: pk.clone(), unique: true, primary: true, method: Some("rowid".into()) });
            }
            let mut fks: Vec<ForeignKeyInfo> = Vec::new();
            {
                let mut st = c
                    .prepare("SELECT id, \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list(?1, ?2) ORDER BY id, seq")
                    .map_err(|e| lite_err(&e))?;
                let rows: Vec<(i64, String, String, Option<String>, String, String)> = st
                    .query_map([name.as_str(), db.as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)))
                    .map_err(|e| lite_err(&e))?
                    .filter_map(Result::ok)
                    .collect();
                for (id, table, from, to, upd, del) in rows {
                    let fname = format!("fk_{id}");
                    match fks.iter_mut().find(|f| f.name == fname) {
                        Some(f) => {
                            f.columns.push(from);
                            f.ref_columns.push(to.unwrap_or_default());
                        }
                        None => fks.push(ForeignKeyInfo {
                            name: fname,
                            columns: vec![from],
                            ref_schema: Some(db.clone()),
                            ref_table: table,
                            ref_columns: vec![to.unwrap_or_default()],
                            on_update: Some(upd),
                            on_delete: Some(del),
                        }),
                    }
                }
            }
            let autoinc_kw = sql.as_deref().is_some_and(|s| s.to_ascii_uppercase().contains("AUTOINCREMENT"));
            let rowid_alias = pk.len() == 1 && cols.iter().any(|c| c.meta.name == pk[0] && c.meta.data_type.eq_ignore_ascii_case("INTEGER"));
            let unique_single: Vec<String> = indexes.iter().filter(|i| i.unique && i.columns.len() == 1).map(|i| i.columns[0].clone()).collect();
            let columns: Vec<ColumnInfo> = cols
                .iter()
                .map(|col| ColumnInfo {
                    is_primary_key: col.pk > 0,
                    is_unique: unique_single.contains(&col.meta.name) || (pk.len() == 1 && col.pk > 0),
                    is_auto_increment: col.pk > 0 && (rowid_alias || autoinc_kw),
                    nullable: !col.notnull && col.pk == 0,
                    default_value: col.default.clone(),
                    comment: None,
                    ordinal: col.ordinal,
                    data_type: col.meta.data_type.clone(),
                    name: col.meta.name.clone(),
                })
                .collect();
            let mut ddl = sql.map(|s| format!("{s};\n"));
            if let Some(d) = ddl.as_mut() {
                let q = format!("SELECT sql FROM {}.sqlite_master WHERE tbl_name = ?1 AND type IN ('index','trigger') AND sql IS NOT NULL ORDER BY type, name", quote_ident(D, &db));
                if let Ok(mut st) = c.prepare(&q) {
                    if let Ok(rows) = st.query_map([name.as_str()], |r| r.get::<_, String>(0)) {
                        for s in rows.flatten() {
                            d.push_str(&format!("{s};\n"));
                        }
                    }
                }
            }
            let view = ty == "view";
            Ok(TableStructure {
                object: DbObject {
                    schema: Some(db.clone()),
                    name: name.clone(),
                    kind: if view { ObjectKind::View } else { ObjectKind::Table },
                    rows_estimate: if view { None } else { bounded_count(c, &qualified(D, Some(&db), &name), "", &[]) },
                    size_bytes: None,
                    comment: None,
                },
                columns,
                indexes,
                foreign_keys: fks,
                primary_key: pk,
                ddl,
            })
        })
        .await
    }

    pub async fn rows(&self, db: &str, name: &str, req: &RowsRequest) -> Result<RowsResult, String> {
        let db = if db.is_empty() { "main".to_string() } else { db.to_string() };
        let name = name.to_string();
        let req = req.clone();
        let read_only = self.read_only();
        self.run(Lane::Meta, move |c| {
            let started = Instant::now();
            let (ty, _) = table_kind(c, &db, &name)?;
            let cols = columns(c, &db, &name)?;
            let pk = pk_of(&cols);
            let metas: Vec<ColMeta> = cols.iter().map(|c| c.meta.clone()).collect();
            let wh = build_where(D, &metas, req.filters.as_deref().unwrap_or(&[]), req.search.as_deref())?;
            let order = build_order(D, &metas, req.order_by.as_deref(), req.order_dir.unwrap_or_default(), &pk)?;
            let table = qualified(D, Some(&db), &name);
            let select: Vec<String> = metas.iter().map(|m| quote_ident(D, &m.name)).collect();
            let limit = req.limit.clamp(1, MAX_PAGE);
            let sql = format!("SELECT {} FROM {table}{}{order} LIMIT {limit} OFFSET {}", select.join(", "), wh.sql, req.offset);
            let params: Vec<LiteValue> = wh.params.iter().map(filter_param).collect();
            let mut st = c.prepare(&sql).map_err(|e| lite_err(&e))?;
            let decls: Vec<String> = metas.iter().map(|m| m.data_type.clone()).collect();
            let mut rows = st.query(rusqlite::params_from_iter(params.iter())).map_err(|e| lite_err(&e))?;
            let mut data = Vec::new();
            while let Some(r) = rows.next().map_err(|e| lite_err(&e))? {
                let mut row = Vec::with_capacity(decls.len());
                for (i, d) in decls.iter().enumerate() {
                    row.push(r.get_ref(i).map(|v| lite_cell(v, Some(d), false)).unwrap_or(Value::Null));
                }
                data.push(row);
            }
            drop(rows);
            drop(st);
            let total = bounded_count(c, &table, &wh.sql, &params);
            let view = ty == "view";
            let (editable, reason) = if read_only {
                (false, Some("The source is read-only.".to_string()))
            } else if view {
                (false, Some("Views are read-only.".to_string()))
            } else if pk.is_empty() {
                (false, Some("This table has no primary key, so rows can't be identified for editing.".to_string()))
            } else {
                (true, None)
            };
            Ok(RowsResult {
                columns: metas.iter().map(|m| ResultColumn::new(m.name.clone(), Some(m.data_type.clone()))).collect(),
                rows: data,
                total,
                took_ms: started.elapsed().as_millis() as u64,
                primary_key: pk,
                editable,
                reason_not_editable: reason,
            })
        })
        .await
    }

    pub async fn edit(&self, db: &str, name: &str, edits: &[RowEdit]) -> EditResult {
        let db = if db.is_empty() { "main".to_string() } else { db.to_string() };
        let name = name.to_string();
        let edits = edits.to_vec();
        let r = self
            .run(Lane::Meta, move |c| {
                let (ty, _) = table_kind(c, &db, &name)?;
                if ty == "view" {
                    return Err("Only tables can be edited.".to_string());
                }
                let cols = columns(c, &db, &name)?;
                let pk = pk_of(&cols);
                if pk.is_empty() {
                    return Err("This table has no primary key, so rows can't be identified for editing.".to_string());
                }
                let metas: Vec<ColMeta> = cols.into_iter().map(|c| c.meta).collect();
                let table = qualified(D, Some(&db), &name);
                let stmts = crate::my::build_edits_qmark(D, &table, &metas, &pk, &edits)?;
                let tx = c.transaction().map_err(|e| lite_err(&e))?;
                let mut affected = 0u64;
                let mut shown = Vec::new();
                for (s, e) in stmts.iter().zip(edits.iter()) {
                    let params = edit_params(e, &pk)?;
                    let n = tx.execute(&s.sql, rusqlite::params_from_iter(params.iter())).map_err(|e| lite_err(&e))? as u64;
                    if s.expect_one && n != 1 {
                        return Err(if n == 0 {
                            format!("No row matched {} — it may have been changed or deleted. Nothing was saved.", s.key_desc)
                        } else {
                            format!("{n} rows matched {} — nothing was saved.", s.key_desc)
                        });
                    }
                    affected += n;
                    shown.push(s.display.clone());
                }
                tx.commit().map_err(|e| lite_err(&e))?;
                Ok((affected, shown))
            })
            .await;
        match r {
            Ok((affected, sql)) => EditResult { ok: true, affected, error: None, sql: Some(sql) },
            Err(e) => EditResult::fail(e),
        }
    }

    pub async fn query(&self, sql: &str, stmts: &[Stmt], max_rows: u64) -> QueryResult {
        let stmts = stmts.to_vec();
        let full = sql.to_string();
        let read_only = self.read_only();
        let r = self
            .run(Lane::Query, move |c| {
                let mut sets = Vec::new();
                for st in &stmts {
                    match run_one(c, st, &full, max_rows, read_only) {
                        Ok(s) => sets.push(s),
                        Err(e) => return Ok(QueryResult { ok: false, sets, error: Some(e), needs_confirmation: None }),
                    }
                }
                Ok(QueryResult { ok: true, sets, error: None, needs_confirmation: None })
            })
            .await;
        r.unwrap_or_else(QueryResult::fail)
    }

    pub async fn export(&self, db: &str, name: &str, mut w: ExportWriter) -> Result<(ExportWriter, u64), String> {
        let db = if db.is_empty() { "main".to_string() } else { db.to_string() };
        let name = name.to_string();
        self.run(Lane::Query, move |c| {
            let cols = columns(c, &db, &name)?;
            let pk = pk_of(&cols);
            let names: Vec<String> = cols.iter().map(|c| c.meta.name.clone()).collect();
            let decls: Vec<String> = cols.iter().map(|c| c.meta.data_type.clone()).collect();
            let order = if pk.is_empty() { String::new() } else { format!(" ORDER BY {}", pk.iter().map(|k| quote_ident(D, k)).collect::<Vec<_>>().join(", ")) };
            let sql = format!(
                "SELECT {} FROM {}{order}",
                names.iter().map(|n| quote_ident(D, n)).collect::<Vec<_>>().join(", "),
                qualified(D, Some(&db), &name)
            );
            w.begin(names)?;
            let mut st = c.prepare(&sql).map_err(|e| lite_err(&e))?;
            let mut rows = st.query([]).map_err(|e| lite_err(&e))?;
            let mut n = 0u64;
            while let Some(r) = rows.next().map_err(|e| lite_err(&e))? {
                let row: Vec<Value> = decls.iter().enumerate().map(|(i, d)| r.get_ref(i).map(|v| lite_cell(v, Some(d), true)).unwrap_or(Value::Null)).collect();
                w.row(&row)?;
                n += 1;
            }
            drop(rows);
            drop(st);
            Ok((w, n))
        })
        .await
    }
}

/// Parameters for one edit, in the placeholder order of `build_edits_qmark`.
fn edit_params(e: &RowEdit, pk: &[String]) -> Result<Vec<LiteValue>, String> {
    let mut out = Vec::new();
    match e.kind {
        EditKind::Update | EditKind::Insert => {
            if let Some(values) = &e.values {
                for v in values.values() {
                    out.push(lite_param(v)?);
                }
            }
        }
        EditKind::Delete => {}
    }
    if matches!(e.kind, EditKind::Update | EditKind::Delete) {
        let key = e.key.as_ref().ok_or("Missing row key.")?;
        for k in pk {
            out.push(lite_param(key.get(k).ok_or_else(|| format!("Missing key column \"{k}\"."))?)?);
        }
    }
    Ok(out)
}

fn run_one(c: &mut Connection, st: &Stmt, full_sql: &str, max_rows: u64, read_only: bool) -> Result<QueryResultSet, QueryError> {
    let started = Instant::now();
    let mut stmt = c.prepare(&st.text).map_err(|e| lite_query_error(&e, st, full_sql))?;
    if read_only && !stmt.readonly() {
        return Err(QueryError::msg("The source is read-only — this statement would modify the database."));
    }
    let mut set = QueryResultSet::empty(&st.text);
    if stmt.column_count() == 0 {
        stmt.raw_execute().map_err(|e| lite_query_error(&e, st, full_sql))?;
        drop(stmt);
        if sqltext::is_dml(&st.text, D) {
            set.rows_affected = Some(c.changes());
        }
    } else {
        let decls: Vec<Option<String>> = stmt.columns().iter().map(|col| col.decl_type().map(str::to_string)).collect();
        set.columns = stmt.column_names().iter().zip(decls.iter()).map(|(n, d)| ResultColumn::new(*n, d.clone())).collect();
        let mut rows = stmt.raw_query();
        let cap = max_rows as usize;
        while let Some(r) = rows.next().map_err(|e| lite_query_error(&e, st, full_sql))? {
            if set.rows.len() >= cap {
                set.truncated = true;
                break;
            }
            let row: Vec<Value> = decls.iter().enumerate().map(|(i, d)| r.get_ref(i).map(|v| lite_cell(v, d.as_deref(), false)).unwrap_or(Value::Null)).collect();
            set.rows.push(row);
        }
        drop(rows);
        drop(stmt);
        if sqltext::is_dml(&st.text, D) {
            set.rows_affected = Some(c.changes());
        }
    }
    set.took_ms = started.elapsed().as_millis() as u64;
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cells_and_params() {
        assert_eq!(lite_cell(ValueRef::Integer(i64::MAX), None, false), json!({"$type":"number","value":"9223372036854775807"}));
        assert_eq!(lite_cell(ValueRef::Text(b"{\"a\":1}"), Some("json"), false), json!({"$type":"json","value":"{\"a\":1}"}));
        assert_eq!(lite_cell(ValueRef::Text("ü".as_bytes()), Some("TEXT"), false), json!("ü"));
        assert_eq!(lite_cell(ValueRef::Blob(&[1, 2]), None, false), json!({"$type":"binary","value":"0x0102"}));
        assert_eq!(lite_cell(ValueRef::Real(0.5), None, false), json!(0.5));
        assert_eq!(lite_param(&json!(5)).unwrap(), LiteValue::Integer(5));
        assert_eq!(lite_param(&json!(true)).unwrap(), LiteValue::Integer(1));
        assert_eq!(lite_param(&json!("x")).unwrap(), LiteValue::Text("x".into()));
        assert_eq!(lite_param(&json!({"$type":"number","value":"12"})).unwrap(), LiteValue::Integer(12));
        assert!(lite_param(&json!({"$type":"binary","value":"0x00"})).is_err());
        assert_eq!(filter_param(&Some("42".into())), LiteValue::Integer(42));
        assert_eq!(filter_param(&Some("4.5".into())), LiteValue::Real(4.5));
        assert_eq!(filter_param(&Some(" 42".into())), LiteValue::Text(" 42".into()));
        assert_eq!(filter_param(&Some("%4%".into())), LiteValue::Text("%4%".into()));
        assert_eq!(filter_param(&None), LiteValue::Null);
    }

    fn temp_db(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("devflow-lite-{}-{name}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        Connection::open(&p).unwrap().execute_batch("CREATE TABLE t (a INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);").unwrap();
        p
    }

    /// A panic inside a SQLite job poisons the connection's mutex: the lane
    /// is retired instead of failing every later call.
    #[tokio::test]
    async fn a_panicking_job_does_not_brick_the_source() {
        let p = temp_db("poison");
        let b = LiteBackend::new(p.clone(), false);
        let r: Result<(), String> = b.run(Lane::Meta, |_| panic!("boom")).await;
        assert!(r.unwrap_err().contains("worker failed"));
        let n: i64 = b.run(Lane::Meta, |c| c.query_row("SELECT count(*) FROM t", [], |r| r.get(0)).map_err(|e| lite_err(&e))).await.unwrap();
        assert_eq!(n, 1);
        b.close();
        let _ = std::fs::remove_file(&p);
    }

    /// Opening waits up to the busy timeout for a locked file — on the blocking
    /// pool, never on the async worker (a current-thread runtime keeps ticking).
    #[tokio::test(flavor = "current_thread")]
    async fn opening_a_locked_file_does_not_stall_the_runtime() {
        let p = temp_db("locked");
        let holder = Connection::open(&p).unwrap();
        holder.execute_batch("BEGIN EXCLUSIVE; INSERT INTO t VALUES (2);").unwrap();
        let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let t = ticks.clone();
        let ticker = tokio::spawn(async move {
            for _ in 0..10 {
                tokio::time::sleep(Duration::from_millis(50)).await;
                t.fetch_add(1, Ordering::SeqCst);
            }
        });
        let b = LiteBackend::new(p.clone(), false);
        let r = b.connect().await; // busy for ~5 s, then SQLITE_BUSY
        assert!(r.is_err());
        assert_eq!(ticks.load(Ordering::SeqCst), 10, "the runtime was blocked while the file was locked");
        ticker.await.unwrap();
        drop(holder);
        let _ = std::fs::remove_file(&p);
    }
}
