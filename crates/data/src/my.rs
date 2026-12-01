//! MySQL / MariaDB driver (mysql_async, rustls). Browse queries use the
//! binary protocol with bound parameters; the SQL editor uses the text
//! protocol so every statement type works.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::prelude::*;
use mysql_async::{Column, Conn, OptsBuilder, Params, Row, SslOpts, TxOpts, Value as MyValue};
use regex::Regex;
use serde_json::Value;

use crate::cell;
use crate::conn::*;
use crate::export::ExportWriter;
use crate::filter::{build_order, build_where, is_textual, ColMeta};
use crate::ident::{qualified, quote_ident, quote_str, render_literal, Dialect};
use crate::model::*;
use crate::sqltext::{self, Stmt};

const D: Dialect = Dialect::My;
pub const SYSTEM_DBS: [&str; 4] = ["information_schema", "mysql", "performance_schema", "sys"];

pub struct MyLane {
    pub conn: tokio::sync::Mutex<Conn>,
    conn_id: u32,
    state: LaneState,
}

impl HasLaneState for MyLane {
    fn state(&self) -> &LaneState {
        &self.state
    }
}

pub struct MyBackend {
    pub p: ConnParams,
    read_only: AtomicBool,
    maria: AtomicBool,
    lanes: Lanes<String, MyLane>,
}

pub fn my_err(e: &mysql_async::Error) -> String {
    match e {
        mysql_async::Error::Server(s) => format!("{} (error {})", s.message, s.code),
        mysql_async::Error::Other(e) => e.to_string(),
        other => other.to_string(),
    }
}

fn is_auth_error(e: &mysql_async::Error) -> bool {
    match e {
        mysql_async::Error::Server(s) => matches!(s.code, 1045 | 1698 | 1862 | 2049),
        mysql_async::Error::Driver(d) => d.to_string().to_lowercase().contains("auth"),
        _ => false,
    }
}

fn is_fatal(e: &mysql_async::Error) -> bool {
    !matches!(e, mysql_async::Error::Server(_))
}

/// Text of a metadata value (information_schema columns arrive as bytes).
pub fn txt(v: Option<&MyValue>) -> Option<String> {
    match v? {
        MyValue::NULL => None,
        MyValue::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
        MyValue::Int(i) => Some(i.to_string()),
        MyValue::UInt(u) => Some(u.to_string()),
        MyValue::Float(f) => Some(f.to_string()),
        MyValue::Double(d) => Some(d.to_string()),
        MyValue::Date(y, mo, d, h, mi, s, us) => Some(format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}")),
        MyValue::Time(neg, d, h, m, s, us) => Some(format!("{}{}:{m:02}:{s:02}.{us:06}", if *neg { "-" } else { "" }, *d as u64 * 24 + *h as u64)),
    }
}

fn num(v: Option<&MyValue>) -> Option<u64> {
    txt(v).and_then(|s| s.split('.').next().and_then(|i| i.trim().parse::<u64>().ok()))
}

fn col_type_name(c: &Column) -> String {
    let binary = c.character_set() == 63;
    let t = match c.column_type() {
        ColumnType::MYSQL_TYPE_TINY => "tinyint",
        ColumnType::MYSQL_TYPE_SHORT => "smallint",
        ColumnType::MYSQL_TYPE_INT24 => "mediumint",
        ColumnType::MYSQL_TYPE_LONG => "int",
        ColumnType::MYSQL_TYPE_LONGLONG => "bigint",
        ColumnType::MYSQL_TYPE_FLOAT => "float",
        ColumnType::MYSQL_TYPE_DOUBLE => "double",
        ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => "decimal",
        ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE => "date",
        ColumnType::MYSQL_TYPE_DATETIME | ColumnType::MYSQL_TYPE_DATETIME2 => "datetime",
        ColumnType::MYSQL_TYPE_TIMESTAMP | ColumnType::MYSQL_TYPE_TIMESTAMP2 => "timestamp",
        ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => "time",
        ColumnType::MYSQL_TYPE_YEAR => "year",
        ColumnType::MYSQL_TYPE_JSON => "json",
        ColumnType::MYSQL_TYPE_BIT => "bit",
        ColumnType::MYSQL_TYPE_ENUM => "enum",
        ColumnType::MYSQL_TYPE_SET => "set",
        ColumnType::MYSQL_TYPE_GEOMETRY => "geometry",
        ColumnType::MYSQL_TYPE_TINY_BLOB | ColumnType::MYSQL_TYPE_MEDIUM_BLOB | ColumnType::MYSQL_TYPE_LONG_BLOB | ColumnType::MYSQL_TYPE_BLOB => {
            if binary {
                "blob"
            } else {
                "text"
            }
        }
        ColumnType::MYSQL_TYPE_VARCHAR | ColumnType::MYSQL_TYPE_VAR_STRING => {
            if binary {
                "varbinary"
            } else {
                "varchar"
            }
        }
        ColumnType::MYSQL_TYPE_STRING => {
            if c.flags().contains(ColumnFlags::ENUM_FLAG) {
                "enum"
            } else if c.flags().contains(ColumnFlags::SET_FLAG) {
                "set"
            } else if binary {
                "binary"
            } else {
                "char"
            }
        }
        ColumnType::MYSQL_TYPE_NULL => "null",
        _ => "unknown",
    };
    let unsigned = c.flags().contains(ColumnFlags::UNSIGNED_FLAG)
        && matches!(t, "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "decimal" | "float" | "double");
    if unsigned {
        format!("{t} unsigned")
    } else {
        t.to_string()
    }
}

fn iso_datetime(s: &str) -> String {
    // "2024-01-02 03:04:05.123" → "2024-01-02T03:04:05.123"; zero dates stay as they are
    if s.starts_with("0000-00-00") || s.len() < 19 {
        return s.to_string();
    }
    let mut out = s.replacen(' ', "T", 1);
    if let Some(dot) = out.find('.') {
        let trimmed = out[dot + 1..].trim_end_matches('0').to_string();
        out.truncate(dot);
        if !trimmed.is_empty() {
            out.push('.');
            out.push_str(&trimmed);
        }
    }
    out
}

/// One MySQL value → CellValue, typed by its column.
pub fn my_cell(v: Option<&MyValue>, col: &Column, full: bool) -> Value {
    let Some(v) = v else { return Value::Null };
    let ct = col.column_type();
    let unsigned = col.flags().contains(ColumnFlags::UNSIGNED_FLAG);
    let binary = col.character_set() == 63;
    match v {
        MyValue::NULL => Value::Null,
        MyValue::Int(i) => cell::int(*i),
        MyValue::UInt(u) => cell::uint(*u),
        MyValue::Float(f) => cell::float(*f as f64),
        MyValue::Double(d) => cell::float(*d),
        MyValue::Date(y, mo, d, h, mi, s, us) => {
            if matches!(ct, ColumnType::MYSQL_TYPE_DATE | ColumnType::MYSQL_TYPE_NEWDATE) {
                Value::String(format!("{y:04}-{mo:02}-{d:02}"))
            } else {
                let mut out = format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}");
                if *us > 0 {
                    out.push_str(&format!(".{:06}", us).trim_end_matches('0').to_string());
                }
                Value::String(out)
            }
        }
        MyValue::Time(neg, d, h, m, s, us) => {
            let hours = *d as u64 * 24 + *h as u64;
            let mut out = format!("{}{hours:02}:{m:02}:{s:02}", if *neg { "-" } else { "" });
            if *us > 0 {
                out.push_str(format!(".{us:06}").trim_end_matches('0'));
            }
            Value::String(out)
        }
        MyValue::Bytes(b) => match ct {
            ColumnType::MYSQL_TYPE_TINY
            | ColumnType::MYSQL_TYPE_SHORT
            | ColumnType::MYSQL_TYPE_INT24
            | ColumnType::MYSQL_TYPE_LONG
            | ColumnType::MYSQL_TYPE_LONGLONG
            | ColumnType::MYSQL_TYPE_YEAR => {
                let s = String::from_utf8_lossy(b);
                if unsigned {
                    s.trim().parse::<u64>().map(cell::uint).unwrap_or_else(|_| cell::decimal(s.to_string()))
                } else {
                    s.trim().parse::<i64>().map(cell::int).unwrap_or_else(|_| cell::decimal(s.to_string()))
                }
            }
            ColumnType::MYSQL_TYPE_DECIMAL | ColumnType::MYSQL_TYPE_NEWDECIMAL => cell::decimal(String::from_utf8_lossy(b).into_owned()),
            ColumnType::MYSQL_TYPE_FLOAT | ColumnType::MYSQL_TYPE_DOUBLE => {
                let s = String::from_utf8_lossy(b);
                s.trim().parse::<f64>().map(cell::float).unwrap_or_else(|_| cell::decimal(s.to_string()))
            }
            ColumnType::MYSQL_TYPE_DATE
            | ColumnType::MYSQL_TYPE_NEWDATE
            | ColumnType::MYSQL_TYPE_DATETIME
            | ColumnType::MYSQL_TYPE_DATETIME2
            | ColumnType::MYSQL_TYPE_TIMESTAMP
            | ColumnType::MYSQL_TYPE_TIMESTAMP2 => Value::String(iso_datetime(&String::from_utf8_lossy(b))),
            ColumnType::MYSQL_TYPE_TIME | ColumnType::MYSQL_TYPE_TIME2 => Value::String(String::from_utf8_lossy(b).into_owned()),
            ColumnType::MYSQL_TYPE_JSON => cell::json_doc(&String::from_utf8_lossy(b), full),
            ColumnType::MYSQL_TYPE_BIT => {
                if b.len() <= 8 {
                    let mut n: u64 = 0;
                    for byte in b.iter() {
                        n = (n << 8) | *byte as u64;
                    }
                    cell::uint(n)
                } else {
                    cell::binary(b, full)
                }
            }
            ColumnType::MYSQL_TYPE_GEOMETRY => cell::unsupported(cell::binary_text(b, full)),
            _ if binary => cell::binary(b, full),
            _ => cell::text_bytes(b, full),
        },
    }
}

fn row_values(row: Row, full: bool) -> Vec<Value> {
    let cols: Vec<Column> = row.columns_ref().to_vec();
    let raw = row.unwrap_raw();
    raw.iter().zip(cols.iter()).map(|(v, c)| my_cell(v.as_ref(), c, full)).collect()
}

/// Position of a MySQL syntax error (`… near 'xyz' at line N`) in the script.
pub fn syntax_error_position(message: &str, st: &Stmt, full_sql: &str) -> Option<u64> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?s)near '(.*)' at line (\d+)").expect("static regex"));
    let c = re.captures(message)?;
    let snippet = c.get(1)?.as_str();
    let line: usize = c[2].parse().ok()?;
    let line_start = st.text.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum::<usize>();
    let rel = if snippet.is_empty() {
        st.text.len()
    } else {
        let probe: String = snippet.chars().take(24).collect();
        line_start + st.text.get(line_start..)?.find(&probe)?
    };
    Some(sqltext::error_pos(full_sql, st.start + rel))
}

fn my_query_error(e: &mysql_async::Error, st: &Stmt, full_sql: &str) -> QueryError {
    match e {
        mysql_async::Error::Server(s) => QueryError {
            message: s.message.clone(),
            position: syntax_error_position(&s.message, st, full_sql).or_else(|| sqltext::statement_pos(st, full_sql)),
            code: Some(format!("{} ({})", s.code, s.state)),
        },
        other => QueryError { message: other.to_string(), position: sqltext::statement_pos(st, full_sql), code: None },
    }
}

struct MyCol {
    meta: ColMeta,
    nullable: bool,
    default: Option<String>,
    key: String,
    extra: String,
    comment: Option<String>,
    ordinal: u32,
}

impl MyBackend {
    pub fn new(p: ConnParams, read_only: bool) -> Self {
        Self { p, read_only: AtomicBool::new(read_only), maria: AtomicBool::new(false), lanes: Lanes::default() }
    }

    pub fn read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Ordering::SeqCst);
        self.lanes.clear();
    }

    pub fn is_maria(&self) -> bool {
        self.maria.load(Ordering::SeqCst)
    }

    /// `found_rows`: affected-row counts report MATCHED rows (CLIENT_FOUND_ROWS)
    /// — the grid edits expect exactly one matched row, and an UPDATE that
    /// writes a value equal to the stored one changes 0 rows but matches 1.
    fn opts(&self, db: &str, ssl: bool, found_rows: bool) -> OptsBuilder {
        let mut b = OptsBuilder::default()
            .client_found_rows(found_rows)
            .ip_or_hostname(self.p.host.clone())
            .tcp_port(self.p.port)
            .user(Some(self.p.user.clone().unwrap_or_else(|| "root".into())))
            .pass(self.p.password.clone())
            .db_name(if db.is_empty() { None } else { Some(db.to_string()) })
            .prefer_socket(false)
            .stmt_cache_size(16)
            .tcp_keepalive(Some(Duration::from_secs(30)));
        if ssl {
            b = b.ssl_opts(Some(SslOpts::default().with_danger_accept_invalid_certs(true).with_danger_skip_domain_validation(true)));
        }
        b
    }

    async fn open(&self, db: &str, lane: Option<Lane>) -> Result<Conn, ConnectError> {
        let found_rows = lane == Some(Lane::Meta);
        let attempt = |ssl: bool| async move {
            match tokio::time::timeout(self.p.connect_timeout, Conn::new(self.opts(db, ssl, found_rows))).await {
                Err(_) => Err(ConnectError::new(format!("Connection to {}:{} timed out.", self.p.host, self.p.port))),
                Ok(Err(e)) if is_auth_error(&e) => Err(ConnectError::auth(my_err(&e))),
                Ok(Err(e)) => Err(ConnectError::new(my_err(&e))),
                Ok(Ok(c)) => Ok(c),
            }
        };
        let mut conn = match self.p.ssl {
            SslPref::Disable => attempt(false).await?,
            SslPref::Require => attempt(true).await?,
            SslPref::Prefer => match attempt(true).await {
                Ok(c) => c,
                Err(e) if e.auth => return Err(e),
                Err(_) => attempt(false).await?,
            },
        };
        if let Some(lane) = lane {
            let t = match lane {
                Lane::Meta => META_TIMEOUT,
                Lane::Query => QUERY_TIMEOUT,
            };
            let mut setup = vec![if self.is_maria() {
                format!("SET SESSION max_statement_time = {}", t.as_secs())
            } else {
                format!("SET SESSION max_execution_time = {}", t.as_millis())
            }];
            if self.read_only() {
                setup.push("SET SESSION TRANSACTION READ ONLY".into());
            }
            for s in setup {
                // older servers lack some variables: not fatal
                if let Err(e) = conn.query_drop(&s).await {
                    if s.contains("READ ONLY") {
                        return Err(ConnectError::new(format!("Could not enable read-only mode: {}", my_err(&e))));
                    }
                }
            }
        }
        Ok(conn)
    }

    pub async fn lane(&self, db: &str, lane: Lane) -> Result<Arc<MyLane>, String> {
        if let Some(l) = self.lanes.get(&db.to_string(), lane) {
            return Ok(l);
        }
        let conn = self.open(db, Some(lane)).await?;
        let id = conn.id();
        let l = Arc::new(MyLane { conn: tokio::sync::Mutex::new(conn), conn_id: id, state: LaneState::new() });
        Ok(self.lanes.put(db.to_string(), lane, l))
    }

    pub async fn connect(&self) -> Result<String, ConnectError> {
        let db = self.p.database.clone().unwrap_or_default();
        let mut conn = self.open(&db, None).await?;
        let version: Option<String> = conn.query_first("SELECT VERSION()").await.map_err(|e| ConnectError::new(my_err(&e)))?;
        let version = version.unwrap_or_default();
        self.maria.store(version.to_lowercase().contains("mariadb"), Ordering::SeqCst);
        let _ = conn.disconnect().await;
        // warm the browse connection (with timeouts / read-only applied)
        self.lane(&db, Lane::Meta).await.map_err(ConnectError::new)?;
        Ok(clean_version(&version))
    }

    pub fn reap(&self) -> usize {
        self.lanes.reap(IDLE_CLOSE)
    }

    pub fn close(&self) {
        self.lanes.clear();
    }

    pub async fn cancel(&self) -> Result<bool, String> {
        let busy: Vec<u32> = self.lanes.of_lane(Lane::Query).iter().filter(|l| l.state.is_busy()).map(|l| l.conn_id).collect();
        if busy.is_empty() {
            return Ok(false);
        }
        let mut c = self.open("", None).await?;
        for id in busy {
            c.query_drop(format!("KILL QUERY {id}")).await.map_err(|e| my_err(&e))?;
        }
        let _ = c.disconnect().await;
        Ok(true)
    }

    async fn meta<T, F, Fut>(&self, db: &str, f: F) -> Result<T, String>
    where
        F: FnOnce(Arc<MyLane>) -> Fut,
        Fut: std::future::Future<Output = Result<T, mysql_async::Error>>,
    {
        let l = self.lane(db, Lane::Meta).await?;
        let lane = l.clone();
        let _busy = lane.state.busy();
        match tokio::time::timeout(META_TIMEOUT + CLIENT_GRACE, f(l)).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => {
                if is_fatal(&e) {
                    lane.state.kill();
                }
                Err(my_err(&e))
            }
            Err(_) => {
                lane.state.kill();
                Err("The server did not answer in time — the connection was reset.".into())
            }
        }
    }

    async fn columns(c: &mut Conn, db: &str, table: &str) -> Result<Vec<MyCol>, mysql_async::Error> {
        let rows: Vec<Row> = c
            .exec(
                "SELECT COLUMN_NAME, COLUMN_TYPE, DATA_TYPE, IS_NULLABLE, COLUMN_DEFAULT, COLUMN_KEY, EXTRA, COLUMN_COMMENT, ORDINAL_POSITION \
                 FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
                (db, table),
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| {
                let name = txt(r.as_ref(0)).unwrap_or_default();
                let ty = txt(r.as_ref(1)).unwrap_or_default();
                MyCol {
                    meta: ColMeta { searchable: is_textual(&ty), name, cast: None, data_type: ty },
                    nullable: txt(r.as_ref(3)).as_deref() == Some("YES"),
                    default: txt(r.as_ref(4)),
                    key: txt(r.as_ref(5)).unwrap_or_default(),
                    extra: txt(r.as_ref(6)).unwrap_or_default(),
                    comment: txt(r.as_ref(7)).filter(|s| !s.is_empty()),
                    ordinal: num(r.as_ref(8)).unwrap_or(0) as u32,
                }
            })
            .collect())
    }

    async fn pk(c: &mut Conn, db: &str, table: &str) -> Result<Vec<String>, mysql_async::Error> {
        let rows: Vec<Row> = c
            .exec(
                "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' ORDER BY ORDINAL_POSITION",
                (db, table),
            )
            .await?;
        Ok(rows.iter().filter_map(|r| txt(r.as_ref(0))).collect())
    }

    /// (TABLE_TYPE, TABLE_ROWS, size, comment)
    async fn table_info(c: &mut Conn, db: &str, table: &str) -> Result<Option<(String, Option<u64>, Option<u64>, Option<String>)>, mysql_async::Error> {
        let r: Option<Row> = c
            .exec_first(
                "SELECT TABLE_TYPE, TABLE_ROWS, DATA_LENGTH + INDEX_LENGTH, TABLE_COMMENT FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
                (db, table),
            )
            .await?;
        Ok(r.map(|r| (txt(r.as_ref(0)).unwrap_or_default(), num(r.as_ref(1)), num(r.as_ref(2)), txt(r.as_ref(3)).filter(|s| !s.is_empty()))))
    }

    pub async fn server_info(&self) -> Result<ServerInfo, String> {
        let db = self.p.database.clone().unwrap_or_default();
        let maria = self.is_maria();
        self.meta(&db, |l| async move {
            let mut c = l.conn.lock().await;
            let version: Option<String> = c.query_first("SELECT VERSION()").await?;
            let status: Vec<(String, String)> = c
                .query(
                    "SHOW GLOBAL STATUS WHERE Variable_name IN ('Uptime','Threads_connected','Threads_running','Questions','Slow_queries','Bytes_received','Bytes_sent','Aborted_connects')",
                )
                .await?;
            let vars: Vec<(String, String)> = c
                .query(
                    "SHOW GLOBAL VARIABLES WHERE Variable_name IN ('max_connections','character_set_server','collation_server','datadir','time_zone', \
                     'system_time_zone','innodb_buffer_pool_size','sql_mode','port','version_comment','default_storage_engine','max_allowed_packet','lower_case_table_names')",
                )
                .await?;
            let size: Option<Row> = c.query_first("SELECT SUM(DATA_LENGTH + INDEX_LENGTH) FROM information_schema.TABLES").await?;
            let st = |k: &str| status.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).and_then(|(_, v)| v.parse::<u64>().ok());
            let var = |k: &str| vars.iter().find(|(n, _)| n.eq_ignore_ascii_case(k)).map(|(_, v)| v.clone());
            let mut details = vec![Detail::new("Flavor", if maria { "MariaDB" } else { "MySQL" })];
            for (k, label) in [
                ("version_comment", "Build"),
                ("default_storage_engine", "Default engine"),
                ("character_set_server", "Server charset"),
                ("collation_server", "Server collation"),
                ("time_zone", "Time zone"),
                ("system_time_zone", "System time zone"),
                ("innodb_buffer_pool_size", "InnoDB buffer pool"),
                ("max_allowed_packet", "Max packet"),
                ("lower_case_table_names", "lower_case_table_names"),
                ("sql_mode", "SQL mode"),
                ("datadir", "Data directory"),
                ("port", "Port"),
            ] {
                if let Some(v) = var(k) {
                    let v = if matches!(k, "innodb_buffer_pool_size" | "max_allowed_packet") {
                        v.parse::<u64>().map(human_bytes).unwrap_or(v)
                    } else {
                        v
                    };
                    details.push(Detail::new(label, v));
                }
            }
            for (k, label) in [("Threads_running", "Threads running"), ("Questions", "Queries"), ("Slow_queries", "Slow queries"), ("Aborted_connects", "Aborted connects")] {
                if let Some(v) = st(k) {
                    details.push(Detail::new(label, v.to_string()));
                }
            }
            Ok(ServerInfo {
                engine: if maria { DbEngine::Mariadb } else { DbEngine::Mysql },
                version: clean_version(&version.unwrap_or_default()),
                uptime_secs: st("Uptime"),
                connections: st("Threads_connected"),
                max_connections: var("max_connections").and_then(|v| v.parse().ok()),
                data_size_bytes: size.and_then(|r| num(r.as_ref(0))),
                details,
            })
        })
        .await
    }

    pub async fn databases(&self) -> Result<Vec<DbInfo>, String> {
        let db = self.p.database.clone().unwrap_or_default();
        self.meta(&db, |l| async move {
            let mut c = l.conn.lock().await;
            let rows: Vec<Row> = c
                .query(
                    "SELECT s.SCHEMA_NAME, s.DEFAULT_CHARACTER_SET_NAME, COUNT(t.TABLE_NAME), SUM(t.DATA_LENGTH + t.INDEX_LENGTH) \
                     FROM information_schema.SCHEMATA s LEFT JOIN information_schema.TABLES t \
                     ON t.TABLE_SCHEMA = s.SCHEMA_NAME AND t.TABLE_TYPE = 'BASE TABLE' \
                     GROUP BY s.SCHEMA_NAME, s.DEFAULT_CHARACTER_SET_NAME ORDER BY s.SCHEMA_NAME",
                )
                .await?;
            Ok(rows
                .iter()
                .map(|r| {
                    let name = txt(r.as_ref(0)).unwrap_or_default();
                    DbInfo {
                        is_system: SYSTEM_DBS.contains(&name.to_lowercase().as_str()),
                        encoding: txt(r.as_ref(1)),
                        table_count: num(r.as_ref(2)),
                        size_bytes: num(r.as_ref(3)),
                        owner: None,
                        name,
                    }
                })
                .collect())
        })
        .await
    }

    pub async fn schema(&self, db: &str) -> Result<Vec<SchemaNode>, String> {
        let dbn = db.to_string();
        self.meta(db, |l| async move {
            let mut c = l.conn.lock().await;
            let rows: Vec<Row> = c
                .exec(
                    "SELECT TABLE_NAME, TABLE_TYPE, TABLE_ROWS, DATA_LENGTH + INDEX_LENGTH, TABLE_COMMENT FROM information_schema.TABLES \
                     WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
                    (dbn.as_str(),),
                )
                .await?;
            let objects = rows
                .iter()
                .map(|r| {
                    let ty = txt(r.as_ref(1)).unwrap_or_default();
                    let view = ty.contains("VIEW");
                    DbObject {
                        schema: Some(dbn.clone()),
                        name: txt(r.as_ref(0)).unwrap_or_default(),
                        kind: if view { ObjectKind::View } else { ObjectKind::Table },
                        rows_estimate: if view { None } else { num(r.as_ref(2)) },
                        size_bytes: if view { None } else { num(r.as_ref(3)) },
                        comment: txt(r.as_ref(4)).filter(|s| !s.is_empty() && s != "VIEW"),
                    }
                })
                .collect();
            Ok(vec![SchemaNode { name: String::new(), objects }])
        })
        .await
    }

    pub async fn structure(&self, db: &str, name: &str) -> Result<TableStructure, String> {
        let (dbn, tn) = (db.to_string(), name.to_string());
        self.meta(db, |l| async move {
            let mut c = l.conn.lock().await;
            let info = Self::table_info(&mut c, &dbn, &tn).await?;
            let Some((ttype, trows, tsize, tcomment)) = info else {
                return Err(mysql_async::Error::Other(format!("Table `{dbn}`.`{tn}` was not found.").into()));
            };
            let view = ttype.contains("VIEW");
            let cols = Self::columns(&mut c, &dbn, &tn).await?;
            let pk = Self::pk(&mut c, &dbn, &tn).await?;
            let idx: Vec<Row> = c
                .exec(
                    "SELECT INDEX_NAME, COLUMN_NAME, NON_UNIQUE, INDEX_TYPE, SEQ_IN_INDEX FROM information_schema.STATISTICS \
                     WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY INDEX_NAME = 'PRIMARY' DESC, INDEX_NAME, SEQ_IN_INDEX",
                    (dbn.as_str(), tn.as_str()),
                )
                .await?;
            let mut indexes: Vec<IndexInfo> = Vec::new();
            for r in &idx {
                let iname = txt(r.as_ref(0)).unwrap_or_default();
                let col = txt(r.as_ref(1)).unwrap_or_else(|| "(expression)".into());
                match indexes.iter_mut().find(|i| i.name == iname) {
                    Some(i) => i.columns.push(col),
                    None => indexes.push(IndexInfo {
                        primary: iname == "PRIMARY",
                        unique: num(r.as_ref(2)) == Some(0),
                        method: txt(r.as_ref(3)),
                        columns: vec![col],
                        name: iname,
                    }),
                }
            }
            let fk_rows: Vec<Row> = c
                .exec(
                    "SELECT k.CONSTRAINT_NAME, k.COLUMN_NAME, k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME, k.REFERENCED_COLUMN_NAME, \
                     r.UPDATE_RULE, r.DELETE_RULE FROM information_schema.KEY_COLUMN_USAGE k \
                     JOIN information_schema.REFERENTIAL_CONSTRAINTS r ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA \
                     AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME AND r.TABLE_NAME = k.TABLE_NAME \
                     WHERE k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ? AND k.REFERENCED_TABLE_NAME IS NOT NULL \
                     ORDER BY k.CONSTRAINT_NAME, k.ORDINAL_POSITION",
                    (dbn.as_str(), tn.as_str()),
                )
                .await?;
            let mut fks: Vec<ForeignKeyInfo> = Vec::new();
            for r in &fk_rows {
                let n = txt(r.as_ref(0)).unwrap_or_default();
                let col = txt(r.as_ref(1)).unwrap_or_default();
                let rcol = txt(r.as_ref(4)).unwrap_or_default();
                match fks.iter_mut().find(|f| f.name == n) {
                    Some(f) => {
                        f.columns.push(col);
                        f.ref_columns.push(rcol);
                    }
                    None => fks.push(ForeignKeyInfo {
                        name: n,
                        columns: vec![col],
                        ref_schema: txt(r.as_ref(2)),
                        ref_table: txt(r.as_ref(3)).unwrap_or_default(),
                        ref_columns: vec![rcol],
                        on_update: txt(r.as_ref(5)),
                        on_delete: txt(r.as_ref(6)),
                    }),
                }
            }
            let ddl_row: Option<Row> = c.query_first(format!("SHOW CREATE TABLE {}", qualified(D, Some(&dbn), &tn))).await?;
            let ddl = ddl_row.and_then(|r| txt(r.as_ref(1))).map(|d| format!("{d};\n"));
            let unique_single: Vec<String> =
                indexes.iter().filter(|i| i.unique && i.columns.len() == 1).map(|i| i.columns[0].clone()).collect();
            let columns = cols
                .into_iter()
                .map(|c| ColumnInfo {
                    is_primary_key: pk.contains(&c.meta.name),
                    is_unique: unique_single.contains(&c.meta.name) || c.key == "UNI",
                    is_auto_increment: c.extra.to_lowercase().contains("auto_increment"),
                    default_value: c.default,
                    nullable: c.nullable,
                    comment: c.comment,
                    ordinal: c.ordinal,
                    data_type: c.meta.data_type,
                    name: c.meta.name,
                })
                .collect();
            Ok(TableStructure {
                object: DbObject {
                    schema: Some(dbn.clone()),
                    name: tn.clone(),
                    kind: if view { ObjectKind::View } else { ObjectKind::Table },
                    rows_estimate: if view { None } else { trows },
                    size_bytes: if view { None } else { tsize },
                    comment: tcomment.filter(|s| s != "VIEW"),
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
        let (dbn, tn) = (db.to_string(), name.to_string());
        let req = req.clone();
        let read_only = self.read_only();
        let maria = self.is_maria();
        let res = self
            .meta(db, |l| async move {
                let mut c = l.conn.lock().await;
                let started = Instant::now();
                let Some((ttype, trows, _, _)) = Self::table_info(&mut c, &dbn, &tn).await? else {
                    return Ok(Err(format!("Table `{dbn}`.`{tn}` was not found.")));
                };
                let cols = Self::columns(&mut c, &dbn, &tn).await?;
                let pk = Self::pk(&mut c, &dbn, &tn).await?;
                let metas: Vec<ColMeta> = cols.iter().map(|c| c.meta.clone()).collect();
                let wh = match build_where(D, &metas, req.filters.as_deref().unwrap_or(&[]), req.search.as_deref()) {
                    Ok(w) => w,
                    Err(e) => return Ok(Err(e)),
                };
                let order = match build_order(D, &metas, req.order_by.as_deref(), req.order_dir.unwrap_or_default(), &pk) {
                    Ok(o) => o,
                    Err(e) => return Ok(Err(e)),
                };
                let table = qualified(D, Some(&dbn), &tn);
                let limit = req.limit.clamp(1, MAX_PAGE);
                let sql = format!("SELECT * FROM {table}{}{order} LIMIT {limit} OFFSET {}", wh.sql, req.offset);
                let params: Vec<MyValue> = wh
                    .params
                    .iter()
                    .zip(&wh.param_cols)
                    .map(|(p, c)| my_param(p, c.as_ref().is_some_and(|c| bit_column(&metas, c))))
                    .collect();
                let params = if params.is_empty() { Params::Empty } else { Params::Positional(params) };
                let rows: Vec<Row> = c.exec(sql.as_str(), params.clone()).await?;
                let mut columns: Vec<ResultColumn> = Vec::new();
                if let Some(first) = rows.first() {
                    columns = first.columns_ref().iter().map(|col| ResultColumn::new(col.name_str(), Some(col_type_name(col)))).collect();
                }
                // prefer the declared column types
                if columns.is_empty() || columns.len() == cols.len() {
                    columns = cols.iter().map(|c| ResultColumn::new(c.meta.name.clone(), Some(c.meta.data_type.clone()))).collect();
                }
                let data: Vec<Vec<Value>> = rows.into_iter().map(|r| row_values(r, false)).collect();
                let big = trows.unwrap_or(0) > if wh.sql.is_empty() { 5_000_000 } else { 2_000_000 };
                let total = if big {
                    None
                } else {
                    let count_sql = if maria {
                        format!("SET STATEMENT max_statement_time={} FOR SELECT COUNT(*) FROM {table}{}", COUNT_TIMEOUT.as_secs(), wh.sql)
                    } else {
                        format!("SELECT /*+ MAX_EXECUTION_TIME({}) */ COUNT(*) FROM {table}{}", COUNT_TIMEOUT.as_millis(), wh.sql)
                    };
                    let r: Result<Option<Row>, _> = c.exec_first(count_sql, params).await;
                    r.ok().flatten().and_then(|r| num(r.as_ref(0)))
                };
                let view = ttype.contains("VIEW");
                let (editable, reason) = if read_only {
                    (false, Some("The source is read-only.".to_string()))
                } else if view {
                    (false, Some("Views are read-only.".to_string()))
                } else if pk.is_empty() {
                    (false, Some("This table has no primary key, so rows can't be identified for editing.".to_string()))
                } else {
                    (true, None)
                };
                Ok(Ok(RowsResult {
                    columns,
                    rows: data,
                    total,
                    took_ms: started.elapsed().as_millis() as u64,
                    primary_key: pk,
                    editable,
                    reason_not_editable: reason,
                }))
            })
            .await;
        res.and_then(|r| r)
    }

    pub async fn edit(&self, db: &str, name: &str, edits: &[RowEdit]) -> EditResult {
        let (dbn, tn) = (db.to_string(), name.to_string());
        let edits = edits.to_vec();
        let r = self
            .meta(db, |l| async move {
                let mut c = l.conn.lock().await;
                let Some((ttype, _, _, _)) = Self::table_info(&mut c, &dbn, &tn).await? else {
                    return Ok(Err(format!("Table `{dbn}`.`{tn}` was not found.")));
                };
                if ttype.contains("VIEW") {
                    return Ok(Err("Only tables can be edited.".to_string()));
                }
                let cols = Self::columns(&mut c, &dbn, &tn).await?;
                let pk = Self::pk(&mut c, &dbn, &tn).await?;
                if pk.is_empty() {
                    return Ok(Err("This table has no primary key, so rows can't be identified for editing.".to_string()));
                }
                let metas: Vec<ColMeta> = cols.into_iter().map(|c| c.meta).collect();
                let table = qualified(D, Some(&dbn), &tn);
                let stmts = match build_edits_qmark(D, &table, &metas, &pk, &edits) {
                    Ok(s) => s,
                    Err(e) => return Ok(Err(e)),
                };
                let mut tx = c.start_transaction(TxOpts::default()).await?;
                let mut affected = 0u64;
                let mut shown = Vec::new();
                // one statement per edit, placeholders in `edit_param_cols` order
                for (s, e) in stmts.iter().zip(edits.iter()) {
                    let cols = edit_param_cols(e, &pk);
                    let params: Vec<MyValue> =
                        s.params.iter().enumerate().map(|(i, p)| my_param(p, cols.get(i).is_some_and(|c| bit_column(&metas, c)))).collect();
                    if let Err(e) = tx.exec_drop(&s.sql, Params::Positional(params)).await {
                        let _ = tx.rollback().await;
                        return Ok(Err(my_err(&e)));
                    }
                    // matched rows (CLIENT_FOUND_ROWS on this lane), not changed rows
                    let n = tx.affected_rows();
                    if s.expect_one && n != 1 {
                        let _ = tx.rollback().await;
                        return Ok(Err(if n == 0 {
                            format!("No row matched {} — it may have been changed or deleted. Nothing was saved.", s.key_desc)
                        } else {
                            format!("{n} rows matched {} — nothing was saved.", s.key_desc)
                        }));
                    }
                    affected += n;
                    shown.push(s.display.clone());
                }
                tx.commit().await?;
                Ok(Ok((affected, shown)))
            })
            .await;
        match r {
            Ok(Ok((affected, sql))) => EditResult { ok: true, affected, error: None, sql: Some(sql) },
            Ok(Err(e)) | Err(e) => EditResult::fail(e),
        }
    }

    pub async fn query(&self, db: &str, sql: &str, stmts: &[Stmt], max_rows: u64) -> QueryResult {
        let lane = match self.lane(db, Lane::Query).await {
            Ok(l) => l,
            Err(e) => return QueryResult::fail(e),
        };
        let mut conn = lane.conn.lock().await;
        let _busy = lane.state.busy();
        // `USE other` re-points this connection, but the lane is shared by every
        // query tab on `db`: retire it afterwards so the next query gets a
        // connection that is on `db` again
        if stmts.iter().any(|st| sqltext::changes_database(&st.text, D)) {
            lane.state.kill();
        }
        let mut sets = Vec::new();
        for st in stmts {
            let fut = run_one(&mut conn, st, sql, max_rows);
            match tokio::time::timeout(QUERY_TIMEOUT + CLIENT_GRACE, fut).await {
                Ok(Ok(mut more)) => sets.append(&mut more),
                Ok(Err((e, fatal))) => {
                    if fatal {
                        lane.state.kill();
                    }
                    return QueryResult { ok: false, sets, error: Some(e), needs_confirmation: None };
                }
                Err(_) => {
                    lane.state.kill();
                    return QueryResult {
                        ok: false,
                        sets,
                        error: Some(QueryError::msg("The server did not answer in time — the connection was reset.")),
                        needs_confirmation: None,
                    };
                }
            }
        }
        QueryResult { ok: true, sets, error: None, needs_confirmation: None }
    }

    pub async fn export(&self, db: &str, name: &str, w: &mut ExportWriter) -> Result<u64, String> {
        let mut c = self.open(db, Some(Lane::Query)).await?;
        let res = async {
            let pk = Self::pk(&mut c, db, name).await.map_err(|e| my_err(&e))?;
            let order = if pk.is_empty() { String::new() } else { format!(" ORDER BY {}", pk.iter().map(|k| quote_ident(D, k)).collect::<Vec<_>>().join(", ")) };
            let sql = format!("SELECT * FROM {}{order}", qualified(D, Some(db), name));
            let mut result = c.query_iter(sql).await.map_err(|e| my_err(&e))?;
            let cols: Vec<Column> = result.columns().map(|c| c.to_vec()).unwrap_or_default();
            w.begin(cols.iter().map(|c| c.name_str().into_owned()).collect())?;
            let mut n = 0u64;
            while let Some(row) = result.next().await.map_err(|e| my_err(&e))? {
                w.row(&row_values(row, true))?;
                n += 1;
            }
            Ok::<u64, String>(n)
        }
        .await;
        let _ = c.disconnect().await;
        res
    }

    pub async fn create_database(&self, name: &str) -> Result<(), String> {
        let sql = format!("CREATE DATABASE {}", quote_ident(D, name));
        self.meta("", |l| async move { l.conn.lock().await.query_drop(sql).await }).await
    }

    pub async fn drop_database(&self, name: &str) -> Result<(), String> {
        if SYSTEM_DBS.contains(&name.to_lowercase().as_str()) {
            return Err("System databases can't be dropped.".into());
        }
        self.lanes.remove_key(&name.to_string());
        let sql = format!("DROP DATABASE {}", quote_ident(D, name));
        self.meta("", |l| async move { l.conn.lock().await.query_drop(sql).await }).await
    }

    async fn backslash_escapes(c: &mut Conn) -> bool {
        let mode: Option<String> = c.query_first("SELECT @@SESSION.sql_mode").await.ok().flatten();
        !mode.unwrap_or_default().to_uppercase().contains("NO_BACKSLASH_ESCAPES")
    }

    pub async fn users(&self) -> Result<Vec<DbUser>, String> {
        self.meta("", |l| async move {
            let mut c = l.conn.lock().await;
            let bs = Self::backslash_escapes(&mut c).await;
            let rows: Vec<Row> = c.query("SELECT * FROM mysql.user").await?;
            let mut out = Vec::new();
            for r in rows.iter().take(300) {
                let col = |n: &str| r.columns_ref().iter().position(|c| c.name_str().eq_ignore_ascii_case(n)).and_then(|i| txt(r.as_ref(i)));
                let user = col("User").unwrap_or_default();
                let host = col("Host").unwrap_or_default();
                let is_role = col("is_role").as_deref() == Some("Y");
                let locked = col("account_locked").as_deref() == Some("Y");
                let sql = format!("SHOW GRANTS FOR {}@{}", quote_str(D, &user, bs), quote_str(D, &host, bs));
                let grants: Vec<String> = c.query(sql).await.unwrap_or_default();
                let (roles, privileges) = parse_grants(&grants);
                out.push(DbUser {
                    superuser: col("Super_priv").as_deref() == Some("Y"),
                    can_login: !locked && !is_role,
                    roles,
                    privileges,
                    host: Some(host),
                    name: user,
                });
            }
            out.sort_by(|a, b| a.name.cmp(&b.name).then(a.host.cmp(&b.host)));
            Ok(out)
        })
        .await
    }

    pub async fn create_user(&self, u: &NewDbUser) -> Result<(), String> {
        let u = u.clone();
        self.meta("", |l| async move {
            let mut c = l.conn.lock().await;
            let bs = Self::backslash_escapes(&mut c).await;
            let account = format!("{}@'%'", quote_str(D, &u.name, bs));
            // CREATE USER takes no bind parameters: the password goes in as an escaped literal
            c.query_drop(format!("CREATE USER {account} IDENTIFIED BY {}", quote_str(D, &u.password, bs))).await?;
            if let Some(db) = u.database.as_deref().filter(|d| !d.is_empty()) {
                let privs = match u.access {
                    Access::All => "ALL PRIVILEGES",
                    Access::Readwrite => "SELECT, INSERT, UPDATE, DELETE, EXECUTE, SHOW VIEW, CREATE TEMPORARY TABLES, LOCK TABLES",
                    Access::Readonly => "SELECT, SHOW VIEW, EXECUTE",
                };
                if let Err(e) = c.query_drop(format!("GRANT {privs} ON {}.* TO {account}", quote_ident(D, db))).await {
                    let _ = c.query_drop(format!("DROP USER {account}")).await;
                    return Err(mysql_async::Error::Other(format!("Granting access failed, so the user was not created: {}", my_err(&e)).into()));
                }
            }
            Ok(())
        })
        .await
    }
}

/// `GRANT SELECT ON `db`.* TO `u`@`%`` lines → (roles, privileges).
pub fn parse_grants(lines: &[String]) -> (Vec<String>, Vec<String>) {
    let mut roles = Vec::new();
    let mut privs = Vec::new();
    for l in lines {
        let body = l.strip_prefix("GRANT ").unwrap_or(l);
        let body = match body.rfind(" TO ") {
            Some(i) => &body[..i],
            None => body,
        };
        if body.contains(" ON ") {
            privs.push(body.replace("PRIVILEGES ON", "ON").to_string());
        } else if !body.starts_with("PROXY") {
            roles.extend(body.split(',').map(|r| r.trim().replace('`', "")).filter(|r| !r.is_empty()));
        }
    }
    (roles, privs)
}

fn human_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = b as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{b} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

/// "11.4.4-MariaDB-ubu2404" → "11.4.4-MariaDB"; "8.4.3" stays.
pub fn clean_version(v: &str) -> String {
    let mut parts = v.split('-');
    let head = parts.next().unwrap_or("").to_string();
    if v.to_lowercase().contains("mariadb") {
        format!("{head}-MariaDB")
    } else {
        head
    }
}

async fn run_one(conn: &mut Conn, st: &Stmt, full_sql: &str, max_rows: u64) -> Result<Vec<QueryResultSet>, (QueryError, bool)> {
    let started = Instant::now();
    let err = |e: mysql_async::Error| (my_query_error(&e, st, full_sql), is_fatal(&e));
    let mut result = conn.query_iter(st.text.as_str()).await.map_err(err)?;
    let mut sets = Vec::new();
    let cap = max_rows as usize;
    loop {
        let mut set = QueryResultSet::empty(&st.text);
        let cols: Vec<Column> = result.columns().map(|c| c.to_vec()).unwrap_or_default();
        if cols.is_empty() {
            set.rows_affected = Some(result.affected_rows());
            let info = result.info().to_string();
            let warnings = result.warnings();
            let mut notes = Vec::new();
            if !info.is_empty() {
                notes.push(info);
            }
            if warnings > 0 {
                notes.push(format!("{warnings} warning(s) — run SHOW WARNINGS to see them."));
            }
            set.notice = (!notes.is_empty()).then(|| notes.join("\n"));
            // consume the (empty) set and move on
            let _ = result.next().await.map_err(err)?;
        } else {
            set.columns = cols.iter().map(|c| ResultColumn::new(c.name_str(), Some(col_type_name(c)))).collect();
            while let Some(row) = result.next().await.map_err(err)? {
                if set.rows.len() >= cap {
                    set.truncated = true;
                    continue; // drain the rest of this set (the connection must be clean)
                }
                set.rows.push(row_values(row, false));
            }
        }
        set.took_ms = started.elapsed().as_millis() as u64;
        sets.push(set);
        if result.is_empty() || sets.len() > 64 {
            break;
        }
    }
    if !sqltext::is_dml(&st.text, D) {
        for s in sets.iter_mut() {
            if s.rows_affected == Some(0) {
                s.rows_affected = None;
            }
        }
    }
    Ok(sets)
}

/// UPDATE / INSERT / DELETE with `?` placeholders (MySQL / SQLite).
pub fn build_edits_qmark(d: Dialect, table: &str, cols: &[ColMeta], pk: &[String], edits: &[RowEdit]) -> Result<Vec<crate::pg::EditStmt>, String> {
    use crate::pg::EditStmt;
    let has = |n: &str| -> Result<(), String> {
        if cols.iter().any(|c| c.name == n) {
            Ok(())
        } else {
            Err(format!("Unknown column \"{n}\"."))
        }
    };
    let mut out = Vec::new();
    for e in edits {
        let mut key_sql = Vec::new();
        let mut key_display = Vec::new();
        let mut key_desc = Vec::new();
        let mut key_params = Vec::new();
        if matches!(e.kind, EditKind::Update | EditKind::Delete) {
            let key = e.key.as_ref().ok_or("Missing row key.")?;
            for k in pk {
                let v = key.get(k).ok_or_else(|| format!("Missing key column \"{k}\"."))?;
                has(k)?;
                let p = cell::to_param(v)?;
                if p.is_none() {
                    return Err(format!("Key column \"{k}\" is NULL."));
                }
                key_params.push(p);
                key_sql.push(format!("{} = ?", quote_ident(d, k)));
                key_display.push(format!("{} = {}", quote_ident(d, k), render_literal(d, v)));
                key_desc.push(format!("{k} = {}", render_literal(d, v)));
            }
        }
        let key_desc = key_desc.join(", ");
        match e.kind {
            EditKind::Update => {
                let values = e.values.as_ref().filter(|v| !v.is_empty()).ok_or("Nothing to update.")?;
                let mut sets = Vec::new();
                let mut shown = Vec::new();
                let mut params = Vec::new();
                for (k, v) in values {
                    has(k)?;
                    params.push(bool_param(d, v)?);
                    sets.push(format!("{} = ?", quote_ident(d, k)));
                    shown.push(format!("{} = {}", quote_ident(d, k), render_literal(d, v)));
                }
                params.extend(key_params);
                out.push(EditStmt {
                    sql: format!("UPDATE {table} SET {} WHERE {}", sets.join(", "), key_sql.join(" AND ")),
                    params,
                    display: format!("UPDATE {table} SET {} WHERE {};", shown.join(", "), key_display.join(" AND ")),
                    expect_one: true,
                    key_desc,
                });
            }
            EditKind::Delete => out.push(EditStmt {
                sql: format!("DELETE FROM {table} WHERE {}", key_sql.join(" AND ")),
                params: key_params,
                display: format!("DELETE FROM {table} WHERE {};", key_display.join(" AND ")),
                expect_one: true,
                key_desc,
            }),
            EditKind::Insert => {
                let values = e.values.clone().unwrap_or_default();
                if values.is_empty() {
                    let sql = match d {
                        Dialect::My => format!("INSERT INTO {table} () VALUES ()"),
                        _ => format!("INSERT INTO {table} DEFAULT VALUES"),
                    };
                    out.push(EditStmt { display: format!("{sql};"), sql, params: vec![], expect_one: false, key_desc });
                    continue;
                }
                let mut names = Vec::new();
                let mut lits = Vec::new();
                let mut params = Vec::new();
                for (k, v) in &values {
                    has(k)?;
                    params.push(bool_param(d, v)?);
                    names.push(quote_ident(d, k));
                    lits.push(render_literal(d, v));
                }
                let phs = vec!["?"; names.len()].join(", ");
                out.push(EditStmt {
                    sql: format!("INSERT INTO {table} ({}) VALUES ({phs})", names.join(", ")),
                    params,
                    display: format!("INSERT INTO {table} ({}) VALUES ({});", names.join(", "), lits.join(", ")),
                    expect_one: false,
                    key_desc,
                });
            }
        }
    }
    Ok(out)
}

/// A text parameter → MySQL value. BIT columns get numbers: a string is
/// stored / compared as its BYTES there ('6' would become 0x36 = 54).
fn my_param(p: &Option<String>, bit: bool) -> MyValue {
    match p {
        None => MyValue::NULL,
        Some(s) if bit => s.trim().parse::<u64>().map(MyValue::UInt).unwrap_or_else(|_| MyValue::Bytes(s.clone().into_bytes())),
        Some(s) => MyValue::Bytes(s.clone().into_bytes()),
    }
}

fn bit_column(cols: &[ColMeta], name: &str) -> bool {
    cols.iter().any(|c| c.name == name && c.data_type.trim().to_ascii_lowercase().starts_with("bit"))
}

/// The column of each placeholder of `build_edits_qmark`'s statement for `e`:
/// SET / VALUES columns (in map order), then the key.
fn edit_param_cols(e: &RowEdit, pk: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if matches!(e.kind, EditKind::Update | EditKind::Insert) {
        if let Some(v) = &e.values {
            out.extend(v.keys().cloned());
        }
    }
    if matches!(e.kind, EditKind::Update | EditKind::Delete) {
        out.extend(pk.iter().cloned());
    }
    out
}

/// Booleans become 1/0 for MySQL and SQLite (no boolean type).
fn bool_param(_d: Dialect, v: &Value) -> Result<Option<String>, String> {
    match v {
        Value::Bool(b) => Ok(Some(if *b { "1" } else { "0" }.to_string())),
        other => cell::to_param(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn grants_parsing() {
        let lines = vec![
            "GRANT USAGE ON *.* TO `app`@`%`".to_string(),
            "GRANT SELECT, INSERT ON `shop`.* TO `app`@`%`".to_string(),
            "GRANT ALL PRIVILEGES ON `x`.* TO `app`@`%` WITH GRANT OPTION".to_string(),
            "GRANT `reader`@`%`,`writer`@`%` TO `app`@`%`".to_string(),
        ];
        let (roles, privs) = parse_grants(&lines);
        assert_eq!(roles, vec!["reader@%".to_string(), "writer@%".to_string()]);
        assert_eq!(privs[0], "USAGE ON *.*");
        assert_eq!(privs[1], "SELECT, INSERT ON `shop`.*");
        assert_eq!(privs[2], "ALL ON `x`.*");
    }

    #[test]
    fn versions_and_dates() {
        assert_eq!(clean_version("11.4.4-MariaDB-ubu2404"), "11.4.4-MariaDB");
        assert_eq!(clean_version("8.4.3"), "8.4.3");
        assert_eq!(iso_datetime("2024-01-02 03:04:05.120000"), "2024-01-02T03:04:05.12");
        assert_eq!(iso_datetime("2024-01-02 03:04:05"), "2024-01-02T03:04:05");
        assert_eq!(iso_datetime("0000-00-00 00:00:00"), "0000-00-00 00:00:00");
        assert_eq!(iso_datetime("2024-01-02"), "2024-01-02");
    }

    #[test]
    fn syntax_error_positions() {
        let sql = "SELECT 1;\nSELEC * FROM t";
        let st = Stmt { text: "SELEC * FROM t".into(), start: 10 };
        let msg = "You have an error in your SQL syntax; check the manual that corresponds to your MariaDB server version for the right syntax to use near 'SELEC * FROM t' at line 1";
        assert_eq!(syntax_error_position(msg, &st, sql), Some(11));
        let st2 = Stmt { text: "SELECT *\nFROM t WHERE".into(), start: 0 };
        assert_eq!(syntax_error_position("... near '' at line 2", &st2, "SELECT *\nFROM t WHERE"), Some(22));
        assert_eq!(syntax_error_position("Unknown column 'x'", &st, sql), None);
    }

    #[test]
    fn bit_columns_bind_numbers() {
        let cols = vec![
            ColMeta { name: "id".into(), data_type: "int".into(), cast: None, searchable: false },
            ColMeta { name: "bits".into(), data_type: "bit(8)".into(), cast: None, searchable: false },
        ];
        // a number written to / compared with a BIT column must not travel as text ('6' = 0x36)
        assert_eq!(my_param(&Some("6".into()), bit_column(&cols, "bits")), MyValue::UInt(6));
        assert_eq!(my_param(&Some("6".into()), bit_column(&cols, "id")), MyValue::Bytes(b"6".to_vec()));
        assert_eq!(my_param(&None, true), MyValue::NULL);
        let e = RowEdit {
            kind: EditKind::Update,
            key: Some(json!({"id": 5}).as_object().unwrap().clone()),
            values: Some(json!({"bits": 6, "flag": true}).as_object().unwrap().clone()),
        };
        let pk = vec!["id".to_string()];
        let stmts = build_edits_qmark(Dialect::My, "`t`", &[cols.clone(), vec![ColMeta { name: "flag".into(), data_type: "tinyint(1)".into(), cast: None, searchable: false }]].concat(), &pk, std::slice::from_ref(&e)).unwrap();
        let order = edit_param_cols(&e, &pk);
        assert_eq!(order.len(), stmts[0].params.len());
        assert_eq!(order, vec!["bits", "flag", "id"]);
        assert!(stmts[0].sql.starts_with("UPDATE `t` SET `bits` = ?, `flag` = ?"), "{}", stmts[0].sql);
        // filters: the typed placeholder knows its column
        let w = crate::filter::build_where(Dialect::My, &cols, &[RowFilter { column: "bits".into(), op: FilterOp::Eq, value: Some("6".into()) }], None).unwrap();
        assert_eq!(w.param_cols, vec![Some("bits".to_string())]);
    }

    #[test]
    fn qmark_edits() {
        let cols = vec![
            ColMeta { name: "id".into(), data_type: "int".into(), cast: None, searchable: false },
            ColMeta { name: "flag".into(), data_type: "tinyint(1)".into(), cast: None, searchable: false },
        ];
        let pk = vec!["id".to_string()];
        let e = vec![RowEdit {
            kind: EditKind::Update,
            key: Some(json!({"id": 5}).as_object().unwrap().clone()),
            values: Some(json!({"flag": true}).as_object().unwrap().clone()),
        }];
        let s = build_edits_qmark(Dialect::My, "`db`.`t`", &cols, &pk, &e).unwrap();
        assert_eq!(s[0].sql, "UPDATE `db`.`t` SET `flag` = ? WHERE `id` = ?");
        assert_eq!(s[0].params, vec![Some("1".to_string()), Some("5".to_string())]);
        assert_eq!(s[0].display, "UPDATE `db`.`t` SET `flag` = TRUE WHERE `id` = 5;");
        let ins = build_edits_qmark(Dialect::My, "`t`", &cols, &pk, &[RowEdit { kind: EditKind::Insert, key: None, values: None }]).unwrap();
        assert_eq!(ins[0].sql, "INSERT INTO `t` () VALUES ()");
        let lite = build_edits_qmark(Dialect::Lite, "\"t\"", &cols, &pk, &[RowEdit { kind: EditKind::Insert, key: None, values: None }]).unwrap();
        assert_eq!(lite[0].sql, "INSERT INTO \"t\" DEFAULT VALUES");
    }
}
