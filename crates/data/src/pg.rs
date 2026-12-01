//! PostgreSQL driver (tokio-postgres). Values are decoded from the binary
//! protocol into CellValues by [`PgCell`]; browse queries cast types we do
//! not decode natively (enums, ranges, geometry, arrays, extension types…) to
//! text so they display — and round-trip through edits — exactly.

use std::collections::HashMap;
use std::error::Error as StdError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::{StreamExt, TryStreamExt};
use parking_lot::Mutex;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_postgres::error::ErrorPosition;
use tokio_postgres::types::{FromSql, Kind, ToSql, Type};
use tokio_postgres::{AsyncMessage, CancelToken, Client, Config, NoTls};

use crate::cell;
use crate::conn::*;
use crate::export::ExportWriter;
use crate::filter::{build_order, build_where, is_textual, ColMeta};
use crate::ident::{qualified, quote_ident, render_literal, Dialect};
use crate::model::*;
use crate::sqltext::{self, Stmt};

const D: Dialect = Dialect::Pg;

// ------------------------------------------------------------------ connections

pub struct PgLane {
    pub client: tokio::sync::Mutex<Client>,
    cancel: CancelToken,
    notices: Arc<Mutex<Vec<String>>>,
    state: LaneState,
    task: tokio::task::JoinHandle<()>,
}

impl HasLaneState for PgLane {
    fn state(&self) -> &LaneState {
        &self.state
    }
}

impl Drop for PgLane {
    fn drop(&mut self) {
        // a healthy connection closes gracefully once the client is dropped;
        // a hung one is torn down
        if self.state.is_dead() {
            self.task.abort();
        }
    }
}

pub struct PgBackend {
    pub p: ConnParams,
    read_only: AtomicBool,
    lanes: Lanes<String, PgLane>,
}

fn spawn_conn<S, T>(
    mut conn: tokio_postgres::Connection<S, T>,
    notices: Arc<Mutex<Vec<String>>>,
    dead: Arc<AtomicBool>,
) -> tokio::task::JoinHandle<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut messages = futures::stream::poll_fn(move |cx| conn.poll_message(cx));
        while let Some(m) = messages.next().await {
            match m {
                Ok(AsyncMessage::Notice(n)) => {
                    let mut v = notices.lock();
                    if v.len() < 200 {
                        v.push(format!("{}: {}", n.severity(), n.message()));
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        dead.store(true, Ordering::SeqCst);
    })
}

/// Human message for a driver error (message + detail + hint).
pub fn pg_err(e: &tokio_postgres::Error) -> String {
    if let Some(db) = e.as_db_error() {
        let mut s = db.message().to_string();
        if let Some(d) = db.detail() {
            s.push_str(&format!(" — {d}"));
        }
        if let Some(h) = db.hint() {
            s.push_str(&format!(" (hint: {h})"));
        }
        return s;
    }
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(inner) = src {
        let t = inner.to_string();
        if !s.contains(&t) {
            s.push_str(&format!(": {t}"));
        }
        src = inner.source();
    }
    s
}

fn is_auth_error(e: &tokio_postgres::Error) -> bool {
    if let Some(db) = e.as_db_error() {
        return matches!(db.code().code(), "28P01" | "28000");
    }
    let s = e.to_string().to_lowercase();
    s.contains("password") || s.contains("authentication")
}

impl PgBackend {
    pub fn new(p: ConnParams, read_only: bool) -> Self {
        Self { p, read_only: AtomicBool::new(read_only), lanes: Lanes::default() }
    }

    pub fn default_db(&self) -> String {
        self.p.database.clone().filter(|d| !d.is_empty()).or_else(|| self.p.user.clone()).unwrap_or_else(|| "postgres".into())
    }

    fn db_or_default(&self, db: &str) -> String {
        if db.is_empty() {
            self.default_db()
        } else {
            db.to_string()
        }
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Ordering::SeqCst);
        self.lanes.clear();
    }

    pub fn read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    fn config(&self, db: &str) -> Config {
        let mut cfg = Config::new();
        cfg.host(&self.p.host)
            .port(self.p.port)
            .user(self.p.user.as_deref().unwrap_or("postgres"))
            .dbname(db)
            .application_name("DevFlow Explorer")
            .connect_timeout(self.p.connect_timeout)
            .ssl_mode(match self.p.ssl {
                SslPref::Disable => tokio_postgres::config::SslMode::Disable,
                SslPref::Prefer => tokio_postgres::config::SslMode::Prefer,
                SslPref::Require => tokio_postgres::config::SslMode::Require,
            });
        if let Some(pw) = &self.p.password {
            cfg.password(pw);
        }
        cfg
    }

    /// Open a raw client (caller owns it); `setup` runs once after connecting.
    async fn open(&self, db: &str, setup: &str) -> Result<(Client, Arc<Mutex<Vec<String>>>, Arc<AtomicBool>, tokio::task::JoinHandle<()>), ConnectError> {
        let cfg = self.config(db);
        let notices = Arc::new(Mutex::new(Vec::new()));
        let dead = Arc::new(AtomicBool::new(false));
        let budget = self.p.connect_timeout + Duration::from_secs(5);
        let res = if self.p.ssl == SslPref::Disable {
            tokio::time::timeout(budget, cfg.connect(NoTls)).await.map(|r| r.map(|(c, conn)| (c, spawn_conn(conn, notices.clone(), dead.clone()))))
        } else {
            let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config().map_err(ConnectError::new)?);
            tokio::time::timeout(budget, cfg.connect(tls)).await.map(|r| r.map(|(c, conn)| (c, spawn_conn(conn, notices.clone(), dead.clone()))))
        };
        let (client, task) = match res {
            Err(_) => return Err(ConnectError::new(format!("Connection to {}:{} timed out.", self.p.host, self.p.port))),
            Ok(Err(e)) if is_auth_error(&e) => return Err(ConnectError::auth(pg_err(&e))),
            Ok(Err(e)) => return Err(ConnectError::new(pg_err(&e))),
            Ok(Ok(x)) => x,
        };
        if !setup.is_empty() {
            if let Err(e) = client.batch_execute(setup).await {
                task.abort();
                return Err(ConnectError::new(pg_err(&e)));
            }
        }
        Ok((client, notices, dead, task))
    }

    fn setup_sql(&self, lane: Lane) -> String {
        let t = match lane {
            Lane::Meta => META_TIMEOUT,
            Lane::Query => QUERY_TIMEOUT,
        };
        let mut s = format!("SET statement_timeout = {}; SET lock_timeout = 10000;", t.as_millis());
        if self.read_only() {
            s.push_str(" SET default_transaction_read_only = on;");
        }
        s
    }

    pub async fn lane(&self, db: &str, lane: Lane) -> Result<Arc<PgLane>, String> {
        let db = self.db_or_default(db);
        if let Some(l) = self.lanes.get(&db, lane) {
            return Ok(l);
        }
        let (client, notices, dead, task) = self.open(&db, &self.setup_sql(lane)).await?;
        let cancel = client.cancel_token();
        let state = LaneState { dead, ..LaneState::new() };
        state.touch();
        let l = Arc::new(PgLane { client: tokio::sync::Mutex::new(client), cancel, notices, state, task });
        Ok(self.lanes.put(db, lane, l))
    }

    pub async fn connect(&self) -> Result<String, ConnectError> {
        let db = self.default_db();
        let (client, notices, dead, task) = self.open(&db, &self.setup_sql(Lane::Meta)).await?;
        let version = client
            .query_one("SELECT current_setting('server_version')", &[])
            .await
            .map(|r| r.get::<_, String>(0))
            .map_err(|e| ConnectError::new(pg_err(&e)))?;
        let cancel = client.cancel_token();
        let state = LaneState { dead, ..LaneState::new() };
        state.touch();
        let l = Arc::new(PgLane { client: tokio::sync::Mutex::new(client), cancel, notices, state, task });
        self.lanes.put(db, Lane::Meta, l);
        Ok(version)
    }

    pub fn reap(&self) -> usize {
        self.lanes.reap(IDLE_CLOSE)
    }

    pub fn close(&self) {
        self.lanes.clear();
    }

    async fn send_cancel(&self, token: &CancelToken) -> Result<(), String> {
        let r = if self.p.ssl == SslPref::Disable {
            tokio::time::timeout(Duration::from_secs(5), token.cancel_query(NoTls)).await
        } else {
            let tls = tokio_postgres_rustls::MakeRustlsConnect::new(tls_config()?);
            tokio::time::timeout(Duration::from_secs(5), token.cancel_query(tls)).await
        };
        match r {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(pg_err(&e)),
            Err(_) => Err("Cancel request timed out.".into()),
        }
    }

    pub async fn cancel(&self) -> Result<bool, String> {
        let mut any = false;
        for l in self.lanes.of_lane(Lane::Query) {
            if l.state.is_busy() {
                self.send_cancel(&l.cancel).await?;
                any = true;
            }
        }
        Ok(any)
    }

    /// Run `f` on the meta lane of `db` with the client-side guard; a hung
    /// connection is dropped.
    async fn meta<T, F, Fut>(&self, db: &str, f: F) -> Result<T, String>
    where
        F: FnOnce(Arc<PgLane>) -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        let l = self.lane(db, Lane::Meta).await?;
        let lane = l.clone();
        let _busy = lane.state.busy();
        match tokio::time::timeout(META_TIMEOUT + CLIENT_GRACE, f(l)).await {
            Ok(r) => r,
            Err(_) => {
                lane.state.kill();
                Err("The server did not answer in time — the connection was reset.".into())
            }
        }
    }
}

// ------------------------------------------------------------------ value decoding

/// Any Postgres value → CellValue (`FULL` = export mode, no truncation).
pub struct PgCell<const FULL: bool>(pub Value);

type BoxErr = Box<dyn StdError + Sync + Send>;

impl<'a, const FULL: bool> FromSql<'a> for PgCell<FULL> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, BoxErr> {
        Ok(PgCell(decode(ty, raw, FULL)))
    }
    fn from_sql_null(_: &Type) -> Result<Self, BoxErr> {
        Ok(PgCell(Value::Null))
    }
    fn accepts(_: &Type) -> bool {
        true
    }
}

fn be_i16(b: &[u8], at: usize) -> Option<i16> {
    b.get(at..at + 2).map(|s| i16::from_be_bytes([s[0], s[1]]))
}
fn be_i32(b: &[u8]) -> Option<i32> {
    b.get(0..4).map(|s| i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}
fn be_i64(b: &[u8]) -> Option<i64> {
    b.get(0..8).map(|s| i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

/// NUMERIC binary format → exact decimal text.
pub fn numeric_text(raw: &[u8]) -> Option<String> {
    let ndigits = be_i16(raw, 0)? as i32;
    let weight = be_i16(raw, 2)? as i32;
    let sign = u16::from_be_bytes([*raw.get(4)?, *raw.get(5)?]);
    let dscale = u16::from_be_bytes([*raw.get(6)?, *raw.get(7)?]) as usize;
    match sign {
        0xC000 => return Some("NaN".into()),
        0xD000 => return Some("Infinity".into()),
        0xF000 => return Some("-Infinity".into()),
        _ => {}
    }
    let mut digits = Vec::with_capacity(ndigits.max(0) as usize);
    for i in 0..ndigits.max(0) as usize {
        digits.push(be_i16(raw, 8 + i * 2)? as i32);
    }
    let digit = |idx: i32| -> i32 { if idx < 0 || idx >= digits.len() as i32 { 0 } else { digits[idx as usize] } };
    let mut int = String::new();
    if weight < 0 {
        int.push('0');
    } else {
        for i in 0..=weight {
            let d = digit(i);
            if int.is_empty() {
                if d != 0 || i == weight {
                    int.push_str(&d.to_string());
                }
            } else {
                int.push_str(&format!("{d:04}"));
            }
        }
        if int.is_empty() {
            int.push('0');
        }
    }
    let mut frac = String::new();
    if dscale > 0 {
        let groups = dscale.div_ceil(4) as i32;
        for k in 1..=groups {
            frac.push_str(&format!("{:04}", digit(weight + k)));
        }
        frac.truncate(dscale);
    }
    let neg = sign == 0x4000 && (int != "0" || frac.chars().any(|c| c != '0'));
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    s.push_str(&int);
    if !frac.is_empty() {
        s.push('.');
        s.push_str(&frac);
    }
    Some(s)
}

fn pg_epoch() -> chrono::NaiveDateTime {
    chrono::NaiveDate::from_ymd_opt(2000, 1, 1).and_then(|d| d.and_hms_opt(0, 0, 0)).unwrap_or_default()
}

pub fn date_text(days: i32) -> String {
    match days {
        i32::MAX => "infinity".into(),
        i32::MIN => "-infinity".into(),
        d => pg_epoch()
            .date()
            .checked_add_signed(chrono::TimeDelta::days(d as i64))
            .map(|x| x.format("%Y-%m-%d").to_string())
            .unwrap_or_else(|| format!("{d} days since 2000-01-01")),
    }
}

pub fn timestamp_text(us: i64, utc: bool) -> String {
    match us {
        i64::MAX => "infinity".into(),
        i64::MIN => "-infinity".into(),
        v => pg_epoch()
            .checked_add_signed(chrono::TimeDelta::microseconds(v))
            .map(|x| format!("{}{}", x.format("%Y-%m-%dT%H:%M:%S%.f"), if utc { "Z" } else { "" }))
            .unwrap_or_else(|| v.to_string()),
    }
}

pub fn time_text(us: i64) -> String {
    let total_s = us.div_euclid(1_000_000);
    let frac = us.rem_euclid(1_000_000);
    let (h, m, s) = (total_s / 3600, (total_s / 60) % 60, total_s % 60);
    if frac == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{h:02}:{m:02}:{s:02}.{}", format!("{frac:06}").trim_end_matches('0'))
    }
}

pub fn interval_text(us: i64, days: i32, months: i32) -> String {
    let mut parts: Vec<String> = Vec::new();
    let plural = |n: i64, one: &str, many: &str| format!("{n} {}", if n.abs() == 1 { one } else { many });
    let (y, mo) = (months / 12, months % 12);
    if y != 0 {
        parts.push(plural(y as i64, "year", "years"));
    }
    if mo != 0 {
        parts.push(plural(mo as i64, "mon", "mons"));
    }
    if days != 0 {
        parts.push(plural(days as i64, "day", "days"));
    }
    if us != 0 || parts.is_empty() {
        let sign = if us < 0 { "-" } else { "" };
        parts.push(format!("{sign}{}", time_text(us.unsigned_abs() as i64)));
    }
    parts.join(" ")
}

fn uuid_text(b: &[u8]) -> Option<String> {
    if b.len() != 16 {
        return None;
    }
    let h = hex::encode(b);
    Some(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

/// Element text for an array literal (`{a,"b c",NULL}`).
fn array_elem_literal(v: &Value) -> String {
    let s = match v {
        Value::Null => return "NULL".into(),
        Value::String(s) => s.clone(),
        Value::Object(o) => o.get("value").and_then(Value::as_str).unwrap_or("").to_string(),
        other => other.to_string(),
    };
    let needs = s.is_empty() || s.eq_ignore_ascii_case("null") || s.chars().any(|c| c.is_whitespace() || "{},\"\\".contains(c));
    if needs {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

fn array_text(elem: &Type, raw: &[u8]) -> Option<String> {
    use fallible_iterator::FallibleIterator;
    use postgres_protocol::types::array_from_sql;
    use postgres_protocol::types::ArrayDimension;
    let arr = array_from_sql(raw).ok()?;
    let dims: Vec<ArrayDimension> = arr.dimensions().collect().ok()?;
    let vals: Vec<Option<&[u8]>> = arr.values().collect().ok()?;
    let cells: Vec<String> = vals
        .into_iter()
        .map(|v| match v {
            None => "NULL".to_string(),
            Some(b) => array_elem_literal(&decode(elem, b, true)),
        })
        .collect();
    if dims.is_empty() {
        return Some("{}".into());
    }
    fn build(dims: &[postgres_protocol::types::ArrayDimension], cells: &[String], pos: &mut usize) -> String {
        let n = dims[0].len.max(0) as usize;
        let mut parts = Vec::with_capacity(n);
        for _ in 0..n {
            if dims.len() == 1 {
                parts.push(cells.get(*pos).cloned().unwrap_or_else(|| "NULL".into()));
                *pos += 1;
            } else {
                parts.push(build(&dims[1..], cells, pos));
            }
        }
        format!("{{{}}}", parts.join(","))
    }
    let mut pos = 0;
    Some(build(&dims, &cells, &mut pos))
}

/// Binary → CellValue for type `ty`.
pub fn decode(ty: &Type, raw: &[u8], full: bool) -> Value {
    let v = decode_inner(ty, raw, full);
    v.unwrap_or_else(|| cell::unsupported_bytes(raw, full))
}

fn decode_inner(ty: &Type, raw: &[u8], full: bool) -> Option<Value> {
    match ty.kind() {
        Kind::Array(elem) => return array_text(elem, raw).map(|s| cell::text(&s, full)),
        Kind::Domain(inner) => return Some(decode(inner, raw, full)),
        Kind::Enum(_) => return Some(cell::text_bytes(raw, full)),
        _ => {}
    }
    Some(match *ty {
        Type::BOOL => Value::Bool(*raw.first()? != 0),
        Type::INT2 => Value::from(be_i16(raw, 0)?),
        Type::INT4 => Value::from(be_i32(raw)?),
        Type::INT8 => cell::int(be_i64(raw)?),
        Type::OID | Type::XID | Type::CID | Type::REGPROC | Type::REGCLASS | Type::REGTYPE => {
            Value::from(u32::from_be_bytes(raw.get(0..4)?.try_into().ok()?))
        }
        Type::FLOAT4 => cell::float(f32::from_be_bytes(raw.get(0..4)?.try_into().ok()?) as f64),
        Type::FLOAT8 => cell::float(f64::from_be_bytes(raw.get(0..8)?.try_into().ok()?)),
        Type::NUMERIC => cell::decimal(numeric_text(raw)?),
        Type::MONEY => {
            let c = be_i64(raw)?;
            let sign = if c < 0 { "-" } else { "" };
            let a = c.unsigned_abs();
            cell::decimal(format!("{sign}{}.{:02}", a / 100, a % 100))
        }
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN | Type::XML | Type::REFCURSOR => {
            cell::text_bytes(raw, full)
        }
        Type::CHAR => Value::String((*raw.first()? as char).to_string()),
        Type::JSON => cell::json_doc(&String::from_utf8_lossy(raw), full),
        Type::JSONB => cell::json_doc(&String::from_utf8_lossy(raw.get(1..)?), full),
        Type::JSONPATH => cell::text_bytes(raw.get(1..)?, full),
        Type::BYTEA => cell::binary(raw, full),
        Type::UUID => Value::String(uuid_text(raw)?),
        Type::DATE => Value::String(date_text(be_i32(raw)?)),
        Type::TIMESTAMP => Value::String(timestamp_text(be_i64(raw)?, false)),
        Type::TIMESTAMPTZ => Value::String(timestamp_text(be_i64(raw)?, true)),
        Type::TIME => Value::String(time_text(be_i64(raw)?)),
        Type::TIMETZ => {
            let us = be_i64(raw)?;
            let off = be_i32(raw.get(8..)?)?; // seconds WEST of UTC
            let east = -off;
            let sign = if east < 0 { '-' } else { '+' };
            let a = east.unsigned_abs();
            Value::String(format!("{}{sign}{:02}:{:02}", time_text(us), a / 3600, (a / 60) % 60))
        }
        Type::INTERVAL => {
            let us = be_i64(raw)?;
            let days = be_i32(raw.get(8..)?)?;
            let months = be_i32(raw.get(12..)?)?;
            Value::String(interval_text(us, days, months))
        }
        Type::INET | Type::CIDR => {
            let inet = postgres_protocol::types::inet_from_sql(raw).ok()?;
            let host_bits = if inet.addr().is_ipv4() { 32 } else { 128 };
            if *ty == Type::INET && inet.netmask() == host_bits {
                Value::String(inet.addr().to_string())
            } else {
                Value::String(format!("{}/{}", inet.addr(), inet.netmask()))
            }
        }
        Type::MACADDR | Type::MACADDR8 => {
            Value::String(raw.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":"))
        }
        Type::BIT | Type::VARBIT => {
            let vb = postgres_protocol::types::varbit_from_sql(raw).ok()?;
            let mut s = String::with_capacity(vb.len());
            for i in 0..vb.len() {
                let byte = vb.bytes()[i / 8];
                s.push(if byte & (0x80 >> (i % 8)) != 0 { '1' } else { '0' });
            }
            Value::String(s)
        }
        _ => {
            // extension text types (citext…) send UTF-8
            if ty.name() == "citext" {
                cell::text_bytes(raw, full)
            } else {
                return None;
            }
        }
    })
}

/// Types read natively in the grid; everything else is selected as `::text`.
fn grid_native(oid: u32) -> bool {
    match Type::from_oid(oid) {
        Some(t) => matches!(
            t,
            Type::BOOL
                | Type::INT2
                | Type::INT4
                | Type::INT8
                | Type::OID
                | Type::FLOAT4
                | Type::FLOAT8
                | Type::NUMERIC
                | Type::MONEY
                | Type::TEXT
                | Type::VARCHAR
                | Type::BPCHAR
                | Type::NAME
                | Type::CHAR
                | Type::JSON
                | Type::JSONB
                | Type::BYTEA
                | Type::UUID
                | Type::DATE
                | Type::TIMESTAMP
                | Type::TIMESTAMPTZ
                | Type::TIME
                | Type::TIMETZ
                | Type::INTERVAL
                | Type::INET
                | Type::CIDR
                | Type::MACADDR
                | Type::XML
                | Type::BIT
                | Type::VARBIT
        ),
        None => false,
    }
}

fn row_cells<const FULL: bool>(row: &tokio_postgres::Row) -> Vec<Value> {
    (0..row.len())
        .map(|i| match row.try_get::<_, PgCell<FULL>>(i) {
            Ok(c) => c.0,
            Err(e) => cell::unsupported(e.to_string()),
        })
        .collect()
}

// ------------------------------------------------------------------ catalog helpers

struct TableInfo {
    oid: u32,
    kind: String,
    reltuples: f64,
}

async fn table_info(c: &Client, schema: &str, name: &str) -> Result<TableInfo, String> {
    let rows = c
        .query(
            "SELECT c.oid, c.relkind::text, c.reltuples::float8 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = $1 AND c.relname = $2",
            &[&schema, &name],
        )
        .await
        .map_err(|e| pg_err(&e))?;
    let r = rows.first().ok_or_else(|| format!("Table \"{schema}\".\"{name}\" was not found."))?;
    Ok(TableInfo { oid: r.get(0), kind: r.get(1), reltuples: r.get(2) })
}

struct PgCol {
    meta: ColMeta,
    oid: u32,
}

async fn columns_of(c: &Client, oid: u32) -> Result<Vec<PgCol>, String> {
    let rows = c
        .query(
            "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), a.atttypid, t.typcategory::text \
             FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid \
             WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
            &[&oid],
        )
        .await
        .map_err(|e| pg_err(&e))?;
    Ok(rows
        .iter()
        .map(|r| {
            let name: String = r.get(0);
            let ty: String = r.get(1);
            let cat: String = r.get(3);
            PgCol {
                meta: ColMeta { searchable: cat == "S" || cat == "E" || is_textual(&ty), name, cast: Some(ty.clone()), data_type: ty },
                oid: r.get(2),
            }
        })
        .collect())
}

async fn primary_key(c: &Client, oid: u32) -> Result<Vec<String>, String> {
    let rows = c
        .query(
            "SELECT a.attname::text FROM pg_index i JOIN pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = ANY(i.indkey) \
             WHERE i.indrelid = $1 AND i.indisprimary ORDER BY array_position(i.indkey::int2[], a.attnum)",
            &[&oid],
        )
        .await
        .map_err(|e| pg_err(&e))?;
    Ok(rows.iter().map(|r| r.get(0)).collect())
}

fn schema_or_public(schema: Option<&str>) -> String {
    schema.filter(|s| !s.is_empty()).unwrap_or("public").to_string()
}

fn text_params(params: &[Option<String>]) -> Vec<(&(dyn ToSql + Sync), Type)> {
    params.iter().map(|p| (p as &(dyn ToSql + Sync), Type::TEXT)).collect()
}

fn kind_of(relkind: &str) -> ObjectKind {
    match relkind {
        "v" => ObjectKind::View,
        "m" => ObjectKind::MaterializedView,
        _ => ObjectKind::Table,
    }
}

fn est(reltuples: f64) -> Option<u64> {
    (reltuples >= 0.0).then_some(reltuples as u64)
}

fn fk_action(c: &str) -> Option<String> {
    Some(
        match c {
            "a" => "NO ACTION",
            "r" => "RESTRICT",
            "c" => "CASCADE",
            "n" => "SET NULL",
            "d" => "SET DEFAULT",
            _ => return None,
        }
        .to_string(),
    )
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

fn setting_display(setting: &str, unit: Option<&str>) -> String {
    let n = setting.parse::<u64>().ok();
    match (n, unit) {
        (Some(n), Some("8kB")) => human_bytes(n * 8192),
        (Some(n), Some("kB")) => human_bytes(n * 1024),
        (Some(n), Some("MB")) => human_bytes(n * 1024 * 1024),
        (Some(n), Some("B")) => human_bytes(n),
        (_, Some(u)) => format!("{setting} {u}"),
        _ => setting.to_string(),
    }
}

// ------------------------------------------------------------------ operations

impl PgBackend {
    pub async fn server_info(&self) -> Result<ServerInfo, String> {
        let db = self.default_db();
        self.meta(&db, |l| async move {
            let c = l.client.lock().await;
            let r = c
                .query_one(
                    "SELECT current_setting('server_version'), extract(epoch from (now() - pg_postmaster_start_time()))::float8, \
                     (SELECT count(*) FROM pg_stat_activity)::int8, current_setting('max_connections')::int8, \
                     (SELECT sum(pg_database_size(oid)) FROM pg_database WHERE datallowconn AND has_database_privilege(oid, 'CONNECT'))::int8, \
                     version(), current_database()::text, current_user::text, \
                     (SELECT string_agg(extname || ' ' || extversion, ', ' ORDER BY extname) FROM pg_extension)",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let mut details = vec![
                Detail::new("Build", r.get::<_, String>(5)),
                Detail::new("Current database", r.get::<_, String>(6)),
                Detail::new("Current user", r.get::<_, String>(7)),
            ];
            if let Some(ext) = r.get::<_, Option<String>>(8) {
                details.push(Detail::new("Extensions", ext));
            }
            let settings = c
                .query(
                    "SELECT name::text, setting, unit FROM pg_settings WHERE name IN ('server_encoding','TimeZone','shared_buffers','work_mem', \
                     'effective_cache_size','maintenance_work_mem','max_wal_size','wal_level','listen_addresses','port','ssl','data_directory', \
                     'max_worker_processes','default_transaction_isolation') ORDER BY name",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            for s in settings {
                let name: String = s.get(0);
                let setting: Option<String> = s.get(1);
                let unit: Option<String> = s.get(2);
                if let Some(v) = setting {
                    details.push(Detail::new(name, setting_display(&v, unit.as_deref())));
                }
            }
            Ok(ServerInfo {
                engine: DbEngine::Postgres,
                version: r.get(0),
                uptime_secs: r.get::<_, Option<f64>>(1).map(|v| v.max(0.0) as u64),
                connections: r.get::<_, Option<i64>>(2).map(|v| v.max(0) as u64),
                max_connections: r.get::<_, Option<i64>>(3).map(|v| v.max(0) as u64),
                data_size_bytes: r.get::<_, Option<i64>>(4).map(|v| v.max(0) as u64),
                details,
            })
        })
        .await
    }

    pub async fn databases(&self) -> Result<Vec<DbInfo>, String> {
        let db = self.default_db();
        let mut list = self
            .meta(&db, |l| async move {
                let c = l.client.lock().await;
                let rows = c
                    .query(
                        "SELECT d.datname::text, CASE WHEN has_database_privilege(d.oid, 'CONNECT') THEN pg_database_size(d.oid) END, \
                         pg_get_userbyid(d.datdba)::text, pg_encoding_to_char(d.encoding)::text, d.datistemplate \
                         FROM pg_database d WHERE d.datallowconn ORDER BY d.datname",
                        &[],
                    )
                    .await
                    .map_err(|e| pg_err(&e))?;
                Ok(rows
                    .iter()
                    .map(|r| {
                        let name: String = r.get(0);
                        let template: bool = r.get(4);
                        DbInfo {
                            is_system: template || name == "postgres" || name.starts_with("template"),
                            size_bytes: r.get::<_, Option<i64>>(1).map(|v| v.max(0) as u64),
                            owner: r.get(2),
                            encoding: r.get(3),
                            table_count: None,
                            name,
                        }
                    })
                    .collect::<Vec<_>>())
            })
            .await?;
        // table counts: one short-lived connection per (non-template) database, in parallel
        let targets: Vec<String> = list.iter().filter(|d| !d.name.starts_with("template")).take(16).map(|d| d.name.clone()).collect();
        let counts = futures::future::join_all(targets.iter().map(|name| async move {
            let r = tokio::time::timeout(Duration::from_secs(5), async {
                let (c, _, _, task) = self.open(name, "SET statement_timeout = 4000").await.ok()?;
                let n = c
                    .query_one(
                        "SELECT count(*)::int8 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                         WHERE c.relkind IN ('r','p') AND NOT c.relispartition AND n.nspname NOT IN ('pg_catalog','information_schema') \
                         AND n.nspname NOT LIKE 'pg\\_%'",
                        &[],
                    )
                    .await
                    .ok()
                    .map(|r| r.get::<_, i64>(0).max(0) as u64);
                drop(c);
                task.abort();
                n
            })
            .await;
            (name.clone(), r.ok().flatten())
        }))
        .await;
        let map: HashMap<String, Option<u64>> = counts.into_iter().collect();
        for d in list.iter_mut() {
            d.table_count = map.get(&d.name).copied().flatten();
        }
        Ok(list)
    }

    pub async fn schema(&self, db: &str) -> Result<Vec<SchemaNode>, String> {
        self.meta(db, |l| async move {
            let c = l.client.lock().await;
            let schemas = c
                .query(
                    "SELECT nspname::text FROM pg_namespace WHERE nspname NOT IN ('information_schema') AND nspname NOT LIKE 'pg\\_%' \
                     ORDER BY (nspname <> 'public'), nspname",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let objs = c
                .query(
                    "SELECT n.nspname::text, c.relname::text, c.relkind::text, c.reltuples::float8, \
                     CASE WHEN c.relkind IN ('r','m','p','f') THEN pg_total_relation_size(c.oid) END, obj_description(c.oid, 'pg_class') \
                     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
                     WHERE c.relkind IN ('r','p','v','m','f') AND NOT c.relispartition \
                     AND n.nspname <> 'information_schema' AND n.nspname NOT LIKE 'pg\\_%' ORDER BY 1, 2",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let mut nodes: Vec<SchemaNode> = schemas.iter().map(|r| SchemaNode { name: r.get(0), objects: vec![] }).collect();
            for r in objs {
                let schema: String = r.get(0);
                let kind: String = r.get(2);
                let obj = DbObject {
                    schema: Some(schema.clone()),
                    name: r.get(1),
                    kind: kind_of(&kind),
                    rows_estimate: if kind == "v" { None } else { est(r.get(3)) },
                    size_bytes: r.get::<_, Option<i64>>(4).map(|v| v.max(0) as u64),
                    comment: r.get(5),
                };
                match nodes.iter_mut().find(|n| n.name == schema) {
                    Some(n) => n.objects.push(obj),
                    None => nodes.push(SchemaNode { name: schema, objects: vec![obj] }),
                }
            }
            Ok(nodes)
        })
        .await
    }

    pub async fn structure(&self, db: &str, schema: Option<&str>, name: &str) -> Result<TableStructure, String> {
        let schema = schema_or_public(schema);
        let name = name.to_string();
        self.meta(db, |l| async move {
            let c = l.client.lock().await;
            let info = table_info(&c, &schema, &name).await?;
            let oid = info.oid;
            let head = c
                .query_one(
                    "SELECT CASE WHEN c.relkind IN ('r','m','p','f') THEN pg_total_relation_size(c.oid) END, obj_description(c.oid, 'pg_class') FROM pg_class c WHERE c.oid = $1",
                    &[&oid],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let cols = c
                .query(
                    "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, pg_get_expr(d.adbin, d.adrelid), \
                     a.attidentity::text, a.attgenerated::text, col_description(a.attrelid, a.attnum), a.attnum::int4 \
                     FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum \
                     WHERE a.attrelid = $1 AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum",
                    &[&oid],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let pk = primary_key(&c, oid).await?;
            let idx = c
                .query(
                    "SELECT ic.relname::text, i.indisunique, i.indisprimary, am.amname::text, \
                     ARRAY(SELECT pg_get_indexdef(i.indexrelid, k, true) FROM generate_series(1, i.indnkeyatts) k ORDER BY k), \
                     pg_get_indexdef(i.indexrelid), EXISTS (SELECT 1 FROM pg_constraint co WHERE co.conindid = i.indexrelid AND co.conrelid = i.indrelid) \
                     FROM pg_index i JOIN pg_class ic ON ic.oid = i.indexrelid JOIN pg_am am ON am.oid = ic.relam \
                     WHERE i.indrelid = $1 ORDER BY i.indisprimary DESC, ic.relname",
                    &[&oid],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let fks = c
                .query(
                    "SELECT co.conname::text, \
                     ARRAY(SELECT a.attname::text FROM unnest(co.conkey) WITH ORDINALITY k(n, ord) JOIN pg_attribute a ON a.attrelid = co.conrelid AND a.attnum = k.n ORDER BY k.ord), \
                     rn.nspname::text, rc.relname::text, \
                     ARRAY(SELECT a.attname::text FROM unnest(co.confkey) WITH ORDINALITY k(n, ord) JOIN pg_attribute a ON a.attrelid = co.confrelid AND a.attnum = k.n ORDER BY k.ord), \
                     co.confdeltype::text, co.confupdtype::text \
                     FROM pg_constraint co JOIN pg_class rc ON rc.oid = co.confrelid JOIN pg_namespace rn ON rn.oid = rc.relnamespace \
                     WHERE co.conrelid = $1 AND co.contype = 'f' ORDER BY co.conname",
                    &[&oid],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let indexes: Vec<IndexInfo> = idx
                .iter()
                .map(|r| IndexInfo {
                    name: r.get(0),
                    unique: r.get(1),
                    primary: r.get(2),
                    method: r.get(3),
                    columns: r.get(4),
                })
                .collect();
            let unique_cols: Vec<String> =
                indexes.iter().filter(|i| i.unique && !i.primary && i.columns.len() == 1).map(|i| i.columns[0].clone()).collect();
            let columns: Vec<ColumnInfo> = cols
                .iter()
                .map(|r| {
                    let name: String = r.get(0);
                    let default: Option<String> = r.get(3);
                    let identity: String = r.get(4);
                    let generated: String = r.get(5);
                    let auto = !identity.is_empty() || default.as_deref().is_some_and(|d| d.starts_with("nextval("));
                    ColumnInfo {
                        is_primary_key: pk.contains(&name),
                        is_unique: unique_cols.contains(&name) || (pk.len() == 1 && pk[0] == name),
                        is_auto_increment: auto,
                        data_type: r.get(1),
                        nullable: r.get(2),
                        default_value: if generated == "s" { default.map(|d| format!("GENERATED ALWAYS AS ({d}) STORED")) } else { default },
                        comment: r.get(6),
                        ordinal: r.get::<_, i32>(7).max(0) as u32,
                        name,
                    }
                })
                .collect();
            let foreign_keys: Vec<ForeignKeyInfo> = fks
                .iter()
                .map(|r| ForeignKeyInfo {
                    name: r.get(0),
                    columns: r.get(1),
                    ref_schema: r.get(2),
                    ref_table: r.get(3),
                    ref_columns: r.get(4),
                    on_delete: fk_action(&r.get::<_, String>(5)),
                    on_update: fk_action(&r.get::<_, String>(6)),
                })
                .collect();
            // ---- DDL reconstruction from the catalog
            let qname = qualified(D, Some(&schema), &name);
            let ddl = if info.kind == "v" || info.kind == "m" {
                let def: Option<String> = c.query_one("SELECT pg_get_viewdef($1::oid, true)", &[&oid]).await.ok().and_then(|r| r.get(0));
                def.map(|d| {
                    let what = if info.kind == "m" { "MATERIALIZED VIEW" } else { "VIEW" };
                    format!("CREATE {what} {qname} AS\n{}", d.trim_end().trim_end_matches(';'))
                        + ";\n"
                })
            } else {
                let cons = c
                    .query(
                        "SELECT conname::text, pg_get_constraintdef(oid, true) FROM pg_constraint WHERE conrelid = $1 AND contype IN ('p','u','f','c','x') \
                         ORDER BY CASE contype WHEN 'p' THEN 0 WHEN 'u' THEN 1 WHEN 'c' THEN 2 WHEN 'f' THEN 3 ELSE 4 END, conname",
                        &[&oid],
                    )
                    .await
                    .map_err(|e| pg_err(&e))?;
                let mut lines: Vec<String> = cols
                    .iter()
                    .map(|r| {
                        let n: String = r.get(0);
                        let t: String = r.get(1);
                        let nullable: bool = r.get(2);
                        let def: Option<String> = r.get(3);
                        let identity: String = r.get(4);
                        let generated: String = r.get(5);
                        let mut s = format!("    {} {t}", quote_ident(D, &n));
                        match (identity.as_str(), generated.as_str(), def) {
                            ("a", _, _) => s.push_str(" GENERATED ALWAYS AS IDENTITY"),
                            ("d", _, _) => s.push_str(" GENERATED BY DEFAULT AS IDENTITY"),
                            (_, "s", Some(e)) => s.push_str(&format!(" GENERATED ALWAYS AS ({e}) STORED")),
                            (_, _, Some(d)) => s.push_str(&format!(" DEFAULT {d}")),
                            _ => {}
                        }
                        if !nullable {
                            s.push_str(" NOT NULL");
                        }
                        s
                    })
                    .collect();
                for r in &cons {
                    let n: String = r.get(0);
                    let def: String = r.get(1);
                    lines.push(format!("    CONSTRAINT {} {def}", quote_ident(D, &n)));
                }
                let mut ddl = format!("CREATE TABLE {qname} (\n{}\n)", lines.join(",\n"));
                if info.kind == "p" {
                    if let Ok(r) = c.query_one("SELECT pg_get_partkeydef($1::oid)", &[&oid]).await {
                        if let Some(k) = r.get::<_, Option<String>>(0) {
                            ddl.push_str(&format!(" PARTITION BY {k}"));
                        }
                    }
                }
                ddl.push_str(";\n");
                for r in &idx {
                    let backs_constraint: bool = r.get(6);
                    if !backs_constraint {
                        let def: String = r.get(5);
                        ddl.push_str(&format!("{def};\n"));
                    }
                }
                Some(ddl)
            };
            let ddl = ddl.map(|mut d| {
                let table_comment: Option<String> = head.get(1);
                if let Some(cm) = table_comment {
                    let what = match info.kind.as_str() {
                        "v" => "VIEW",
                        "m" => "MATERIALIZED VIEW",
                        _ => "TABLE",
                    };
                    d.push_str(&format!("COMMENT ON {what} {qname} IS {};\n", render_literal(D, &Value::String(cm))));
                }
                for col in &columns {
                    if let Some(cm) = &col.comment {
                        d.push_str(&format!(
                            "COMMENT ON COLUMN {qname}.{} IS {};\n",
                            quote_ident(D, &col.name),
                            render_literal(D, &Value::String(cm.clone()))
                        ));
                    }
                }
                d
            });
            Ok(TableStructure {
                object: DbObject {
                    schema: Some(schema.clone()),
                    name: name.clone(),
                    kind: kind_of(&info.kind),
                    rows_estimate: if info.kind == "v" { None } else { est(info.reltuples) },
                    size_bytes: head.get::<_, Option<i64>>(0).map(|v| v.max(0) as u64),
                    comment: head.get(1),
                },
                columns,
                indexes,
                foreign_keys,
                primary_key: pk,
                ddl,
            })
        })
        .await
    }

    pub async fn rows(&self, db: &str, schema: Option<&str>, name: &str, req: &RowsRequest) -> Result<RowsResult, String> {
        let schema = schema_or_public(schema);
        let name = name.to_string();
        let read_only = self.read_only();
        let req = req.clone();
        self.meta(db, |l| async move {
            let mut c = l.client.lock().await;
            let started = Instant::now();
            let info = table_info(&c, &schema, &name).await?;
            let cols = columns_of(&c, info.oid).await?;
            let pk = primary_key(&c, info.oid).await?;
            let metas: Vec<ColMeta> = cols.iter().map(|c| c.meta.clone()).collect();
            let wh = build_where(D, &metas, req.filters.as_deref().unwrap_or(&[]), req.search.as_deref())?;
            let order = build_order(D, &metas, req.order_by.as_deref(), req.order_dir.unwrap_or_default(), &pk)?;
            let select: Vec<String> = cols
                .iter()
                .map(|c| {
                    let q = quote_ident(D, &c.meta.name);
                    if grid_native(c.oid) {
                        q
                    } else {
                        format!("{q}::text AS {q}")
                    }
                })
                .collect();
            let limit = req.limit.clamp(1, MAX_PAGE);
            let table = qualified(D, Some(&schema), &name);
            let sql = format!(
                "SELECT {} FROM {table}{}{} LIMIT {limit} OFFSET {}",
                if select.is_empty() { "NULL".to_string() } else { select.join(", ") },
                wh.sql,
                order,
                req.offset
            );
            let rows = c.query_typed(&sql, &text_params(&wh.params)).await.map_err(|e| pg_err(&e))?;
            let data: Vec<Vec<Value>> = rows.iter().map(row_cells::<false>).collect();
            // exact count when cheap: bounded by a server-side timeout inside a transaction
            let total = if info.reltuples > 2_000_000.0 && !wh.sql.is_empty() {
                None
            } else if info.reltuples > 5_000_000.0 {
                None
            } else {
                let count_sql = format!("SELECT count(*)::int8 FROM {table}{}", wh.sql);
                async {
                    let tx = c.transaction().await.ok()?;
                    tx.batch_execute(&format!("SET LOCAL statement_timeout = {}", COUNT_TIMEOUT.as_millis())).await.ok()?;
                    let r = tx.query_typed(&count_sql, &text_params(&wh.params)).await.ok()?;
                    let _ = tx.rollback().await;
                    r.first().map(|r| r.get::<_, i64>(0).max(0) as u64)
                }
                .await
            };
            let (editable, reason) = if read_only {
                (false, Some("The source is read-only.".to_string()))
            } else if info.kind == "v" || info.kind == "m" {
                (false, Some("Views are read-only.".to_string()))
            } else if pk.is_empty() {
                (false, Some("This table has no primary key, so rows can't be identified for editing.".to_string()))
            } else {
                (true, None)
            };
            Ok(RowsResult {
                columns: cols.iter().map(|c| ResultColumn::new(c.meta.name.clone(), Some(c.meta.data_type.clone()))).collect(),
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

    pub async fn edit(&self, db: &str, schema: Option<&str>, name: &str, edits: &[RowEdit]) -> EditResult {
        let schema = schema_or_public(schema);
        let name = name.to_string();
        let edits = edits.to_vec();
        let r = self
            .meta(db, |l| async move {
                let mut c = l.client.lock().await;
                let info = table_info(&c, &schema, &name).await?;
                if info.kind != "r" && info.kind != "p" {
                    return Err("Only tables can be edited.".to_string());
                }
                let cols = columns_of(&c, info.oid).await?;
                let pk = primary_key(&c, info.oid).await?;
                if pk.is_empty() {
                    return Err("This table has no primary key, so rows can't be identified for editing.".to_string());
                }
                let metas: Vec<ColMeta> = cols.into_iter().map(|c| c.meta).collect();
                let table = qualified(D, Some(&schema), &name);
                let stmts = build_edits(&table, &metas, &pk, &edits)?;
                let tx = c.transaction().await.map_err(|e| pg_err(&e))?;
                let mut affected = 0u64;
                let mut shown = Vec::new();
                for s in &stmts {
                    let count = execute_typed(&tx, &s.sql, &s.params).await?;
                    if s.expect_one && count != 1 {
                        let _ = tx.rollback().await;
                        return Err(if count == 0 {
                            format!("No row matched {} — it may have been changed or deleted. Nothing was saved.", s.key_desc)
                        } else {
                            format!("{count} rows matched {} — nothing was saved.", s.key_desc)
                        });
                    }
                    affected += count;
                    shown.push(s.display.clone());
                }
                tx.commit().await.map_err(|e| pg_err(&e))?;
                Ok((affected, shown))
            })
            .await;
        match r {
            Ok((affected, sql)) => EditResult { ok: true, affected, error: None, sql: Some(sql) },
            Err(e) => EditResult::fail(e),
        }
    }

    pub async fn query(&self, db: &str, sql: &str, stmts: &[Stmt], max_rows: u64) -> QueryResult {
        let lane = match self.lane(db, Lane::Query).await {
            Ok(l) => l,
            Err(e) => return QueryResult::fail(e),
        };
        let client = lane.client.lock().await;
        let _busy = lane.state.busy();
        let mut sets = Vec::new();
        for st in stmts {
            lane.notices.lock().clear();
            let fut = self.run_one(&lane, &client, st, sql, max_rows);
            match tokio::time::timeout(QUERY_TIMEOUT + CLIENT_GRACE, fut).await {
                Ok(Ok(set)) => sets.push(set),
                Ok(Err(e)) => return QueryResult { ok: false, sets, error: Some(e), needs_confirmation: None },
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

    async fn run_one(&self, lane: &PgLane, c: &Client, st: &Stmt, full_sql: &str, max_rows: u64) -> Result<QueryResultSet, QueryError> {
        let started = Instant::now();
        let qerr = |e: tokio_postgres::Error| pg_query_error(&e, st, full_sql);
        let prepared = c.prepare(&st.text).await.map_err(qerr)?;
        if !prepared.params().is_empty() {
            return Err(QueryError::msg("This statement uses $n parameters — put the values in the SQL to run it here."));
        }
        let mut set = QueryResultSet::empty(&st.text);
        if prepared.columns().is_empty() {
            let n = c.execute(&prepared, &[]).await.map_err(qerr)?;
            set.rows_affected = sqltext::is_dml(&st.text, D).then_some(n);
        } else {
            set.columns = prepared.columns().iter().map(|col| ResultColumn::new(col.name(), Some(col.type_().name().to_string()))).collect();
            let stream = c.query_raw(&prepared, std::iter::empty::<&(dyn ToSql + Sync)>()).await.map_err(qerr)?;
            futures::pin_mut!(stream);
            let cap = max_rows as usize;
            loop {
                match stream.try_next().await {
                    Ok(Some(row)) => {
                        if set.rows.len() >= cap {
                            set.truncated = true;
                            break;
                        }
                        set.rows.push(row_cells::<false>(&row));
                    }
                    Ok(None) => break,
                    Err(e) => return Err(qerr(e)),
                }
            }
            if set.truncated {
                // stop the server from producing the rest, then drain what is in flight
                let _ = self.send_cancel(&lane.cancel).await;
                let drain = async {
                    while let Ok(Some(_)) = stream.try_next().await {}
                };
                if tokio::time::timeout(Duration::from_secs(10), drain).await.is_err() {
                    lane.state.kill();
                }
            } else if sqltext::is_dml(&st.text, D) {
                set.rows_affected = stream.rows_affected();
            }
        }
        set.took_ms = started.elapsed().as_millis() as u64;
        let notices: Vec<String> = std::mem::take(&mut *lane.notices.lock());
        if !notices.is_empty() {
            set.notice = Some(notices.join("\n"));
        }
        Ok(set)
    }

    pub async fn export(&self, db: &str, schema: Option<&str>, name: &str, w: &mut ExportWriter) -> Result<u64, String> {
        let schema = schema_or_public(schema);
        let db = self.db_or_default(db);
        let ro = if self.read_only() { " SET default_transaction_read_only = on;" } else { "" };
        let (c, _, _, task) = self.open(&db, &format!("SET statement_timeout = {};{ro}", QUERY_TIMEOUT.as_millis())).await?;
        let res = async {
            let info = table_info(&c, &schema, name).await?;
            let cols = columns_of(&c, info.oid).await?;
            let pk = primary_key(&c, info.oid).await?;
            let select: Vec<String> = cols
                .iter()
                .map(|c| {
                    let q = quote_ident(D, &c.meta.name);
                    if grid_native(c.oid) { q } else { format!("{q}::text AS {q}") }
                })
                .collect();
            let order = if pk.is_empty() { String::new() } else { format!(" ORDER BY {}", pk.iter().map(|k| quote_ident(D, k)).collect::<Vec<_>>().join(", ")) };
            let sql = format!("SELECT {} FROM {}{order}", select.join(", "), qualified(D, Some(&schema), name));
            w.begin(cols.iter().map(|c| c.meta.name.clone()).collect())?;
            let stream = c.query_raw(sql.as_str(), std::iter::empty::<&(dyn ToSql + Sync)>()).await.map_err(|e| pg_err(&e))?;
            futures::pin_mut!(stream);
            let mut n = 0u64;
            while let Some(row) = stream.try_next().await.map_err(|e| pg_err(&e))? {
                w.row(&row_cells::<true>(&row))?;
                n += 1;
            }
            Ok::<u64, String>(n)
        }
        .await;
        drop(c);
        task.abort();
        res
    }

    pub async fn create_database(&self, name: &str) -> Result<(), String> {
        let db = self.default_db();
        let sql = format!("CREATE DATABASE {}", quote_ident(D, name));
        self.meta(&db, |l| async move {
            let c = l.client.lock().await;
            c.batch_execute(&sql).await.map_err(|e| pg_err(&e))
        })
        .await
    }

    pub async fn drop_database(&self, name: &str) -> Result<(), String> {
        // our own connections to it must go first
        self.lanes.remove_key(&name.to_string());
        let default = self.default_db();
        let via = if default == name { "postgres".to_string() } else { default };
        let via = if via == name { "template1".to_string() } else { via };
        let sql = format!("DROP DATABASE {}", quote_ident(D, name));
        self.meta(&via, |l| async move {
            let c = l.client.lock().await;
            c.batch_execute(&sql).await.map_err(|e| {
                if e.as_db_error().is_some_and(|d| d.code().code() == "55006") {
                    format!("{} Close the applications using it and try again.", pg_err(&e))
                } else {
                    pg_err(&e)
                }
            })
        })
        .await
    }

    pub async fn users(&self) -> Result<Vec<DbUser>, String> {
        let db = self.default_db();
        self.meta(&db, |l| async move {
            let c = l.client.lock().await;
            let rows = c
                .query(
                    "SELECT r.oid, r.rolname::text, r.rolsuper, r.rolcanlogin, \
                     ARRAY(SELECT b.rolname::text FROM pg_auth_members m JOIN pg_roles b ON m.roleid = b.oid WHERE m.member = r.oid ORDER BY 1), \
                     r.rolcreatedb, r.rolcreaterole \
                     FROM pg_roles r WHERE r.rolname !~ '^pg_' ORDER BY r.rolname",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let db_privs = c
                .query(
                    "SELECT a.grantee, d.datname::text, string_agg(a.privilege_type, ', ' ORDER BY a.privilege_type) \
                     FROM pg_database d, aclexplode(d.datacl) a GROUP BY a.grantee, d.datname",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            let owners = c.query("SELECT datdba, datname::text FROM pg_database ORDER BY datname", &[]).await.map_err(|e| pg_err(&e))?;
            let table_privs = c
                .query(
                    "SELECT a.grantee, n.nspname::text, string_agg(DISTINCT a.privilege_type, ', '), count(DISTINCT c.oid)::int8 \
                     FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace, aclexplode(c.relacl) a \
                     WHERE c.relkind IN ('r','p','v','m') AND n.nspname NOT IN ('pg_catalog','information_schema') \
                     GROUP BY a.grantee, n.nspname",
                    &[],
                )
                .await
                .map_err(|e| pg_err(&e))?;
            Ok(rows
                .iter()
                .map(|r| {
                    let oid: u32 = r.get(0);
                    let superuser: bool = r.get(2);
                    let mut privileges = Vec::new();
                    if superuser {
                        privileges.push("SUPERUSER".to_string());
                    }
                    if r.get::<_, bool>(5) {
                        privileges.push("CREATEDB".to_string());
                    }
                    if r.get::<_, bool>(6) {
                        privileges.push("CREATEROLE".to_string());
                    }
                    for o in owners.iter().filter(|o| o.get::<_, u32>(0) == oid) {
                        privileges.push(format!("OWNER of {}", o.get::<_, String>(1)));
                    }
                    for p in db_privs.iter().filter(|p| p.get::<_, u32>(0) == oid) {
                        privileges.push(format!("{} on database {}", p.get::<_, String>(2), p.get::<_, String>(1)));
                    }
                    for p in table_privs.iter().filter(|p| p.get::<_, u32>(0) == oid) {
                        privileges.push(format!("{} on {}.* ({} objects)", p.get::<_, String>(2), p.get::<_, String>(1), p.get::<_, i64>(3)));
                    }
                    DbUser { name: r.get(1), host: None, superuser, can_login: r.get(3), roles: r.get(4), privileges }
                })
                .collect())
        })
        .await
    }

    pub async fn create_user(&self, u: &NewDbUser) -> Result<(), String> {
        let default = self.default_db();
        let name = u.name.clone();
        let password = u.password.clone();
        // CREATE ROLE cannot take bind parameters: let the server quote via format(%I, %L)
        self.meta(&default, |l| async move {
            let c = l.client.lock().await;
            let r = c
                .query_one("SELECT format('CREATE ROLE %I LOGIN PASSWORD %L', $1::text, $2::text)", &[&name, &password])
                .await
                .map_err(|e| pg_err(&e))?;
            let stmt: String = r.get(0);
            c.batch_execute(&stmt).await.map_err(|e| pg_err(&e))
        })
        .await?;
        let Some(db) = u.database.clone().filter(|d| !d.is_empty()) else { return Ok(()) };
        let role = quote_ident(D, &u.name);
        let dbq = quote_ident(D, &db);
        let access = u.access;
        let grant = self
            .meta(&db, |l| async move {
                let c = l.client.lock().await;
                let schemas: Vec<String> = c
                    .query(
                        "SELECT nspname::text FROM pg_namespace WHERE nspname NOT IN ('information_schema') AND nspname NOT LIKE 'pg\\_%'",
                        &[],
                    )
                    .await
                    .map_err(|e| pg_err(&e))?
                    .iter()
                    .map(|r| r.get(0))
                    .collect();
                let mut sql = match access {
                    Access::All => format!("GRANT ALL PRIVILEGES ON DATABASE {dbq} TO {role};"),
                    _ => format!("GRANT CONNECT, TEMPORARY ON DATABASE {dbq} TO {role};"),
                };
                for s in &schemas {
                    let sq = quote_ident(D, s);
                    let (schema_priv, tables, seqs) = match access {
                        Access::All => ("ALL", "ALL", "ALL"),
                        Access::Readwrite => ("USAGE", "SELECT, INSERT, UPDATE, DELETE", "USAGE, SELECT, UPDATE"),
                        Access::Readonly => ("USAGE", "SELECT", "SELECT"),
                    };
                    sql.push_str(&format!(
                        "GRANT {schema_priv} ON SCHEMA {sq} TO {role}; \
                         GRANT {tables} ON ALL TABLES IN SCHEMA {sq} TO {role}; \
                         GRANT {seqs} ON ALL SEQUENCES IN SCHEMA {sq} TO {role}; \
                         ALTER DEFAULT PRIVILEGES IN SCHEMA {sq} GRANT {tables} ON TABLES TO {role}; \
                         ALTER DEFAULT PRIVILEGES IN SCHEMA {sq} GRANT {seqs} ON SEQUENCES TO {role};"
                    ));
                }
                drop(c);
                let mut c = l.client.lock().await;
                // a failed statement rolls the whole grant back (Transaction drop = ROLLBACK)
                let tx = c.transaction().await.map_err(|e| pg_err(&e))?;
                tx.batch_execute(&sql).await.map_err(|e| pg_err(&e))?;
                tx.commit().await.map_err(|e| pg_err(&e))
            })
            .await;
        if let Err(e) = grant {
            // leave no half-configured role behind
            let name = u.name.clone();
            let dropped = self
                .meta(&default, |l| async move {
                    let c = l.client.lock().await;
                    let r = c.query_one("SELECT format('DROP ROLE %I', $1::text)", &[&name]).await.map_err(|e| pg_err(&e))?;
                    let stmt: String = r.get(0);
                    c.batch_execute(&stmt).await.map_err(|e| pg_err(&e))
                })
                .await
                .is_ok();
            return Err(if dropped {
                format!("Granting access failed, so the user was not created: {e}")
            } else {
                format!("The user was created, but granting access failed: {e}")
            });
        }
        Ok(())
    }
}

/// `client.execute` with text parameters (row count).
async fn execute_typed(tx: &tokio_postgres::Transaction<'_>, sql: &str, params: &[Option<String>]) -> Result<u64, String> {
    let stmt = tx.prepare_typed(sql, &vec![Type::TEXT; params.len()]).await.map_err(|e| pg_err(&e))?;
    let refs: Vec<&(dyn ToSql + Sync)> = params.iter().map(|p| p as &(dyn ToSql + Sync)).collect();
    tx.execute(&stmt, &refs).await.map_err(|e| pg_err(&e))
}

fn pg_query_error(e: &tokio_postgres::Error, st: &Stmt, full_sql: &str) -> QueryError {
    match e.as_db_error() {
        Some(db) => {
            let position = match db.position() {
                Some(ErrorPosition::Original(p)) => {
                    let byte = sqltext::char_to_byte(&st.text, (*p as usize).saturating_sub(1));
                    Some(sqltext::error_pos(full_sql, st.start + byte))
                }
                _ => sqltext::statement_pos(st, full_sql),
            };
            QueryError { message: pg_err(e), position, code: Some(db.code().code().to_string()) }
        }
        None => QueryError { message: pg_err(e), position: sqltext::statement_pos(st, full_sql), code: None },
    }
}

/// One prepared edit statement.
pub struct EditStmt {
    pub sql: String,
    pub params: Vec<Option<String>>,
    pub display: String,
    pub expect_one: bool,
    pub key_desc: String,
}

/// Build UPDATE / INSERT / DELETE statements (Postgres placeholders + casts).
pub fn build_edits(table: &str, cols: &[ColMeta], pk: &[String], edits: &[RowEdit]) -> Result<Vec<EditStmt>, String> {
    let col = |n: &str| cols.iter().find(|c| c.name == n).ok_or_else(|| format!("Unknown column \"{n}\"."));
    let ph = |i: usize, c: &ColMeta| match &c.cast {
        Some(t) => format!("(${i}::text)::{t}"),
        None => format!("${i}::text"),
    };
    let mut out = Vec::new();
    for e in edits {
        let mut params: Vec<Option<String>> = Vec::new();
        let mut key_parts = Vec::new();
        let mut key_display = Vec::new();
        let mut key_desc = Vec::new();
        if matches!(e.kind, EditKind::Update | EditKind::Delete) {
            let key = e.key.as_ref().ok_or("Missing row key.")?;
            for k in pk {
                let v = key.get(k).ok_or_else(|| format!("Missing key column \"{k}\"."))?;
                let c = col(k)?;
                let p = cell::to_param(v)?;
                if p.is_none() {
                    return Err(format!("Key column \"{k}\" is NULL."));
                }
                params.push(p);
                key_parts.push(format!("{} = {}", quote_ident(D, k), ph(params.len(), c)));
                key_display.push(format!("{} = {}", quote_ident(D, k), render_literal(D, v)));
                key_desc.push(format!("{k} = {}", render_literal(D, v)));
            }
        }
        let key_desc = key_desc.join(", ");
        match e.kind {
            EditKind::Update => {
                let values = e.values.as_ref().filter(|v| !v.is_empty()).ok_or("Nothing to update.")?;
                let mut sets = Vec::new();
                let mut sets_display = Vec::new();
                let mut vparams = Vec::new();
                for (k, v) in values {
                    let c = col(k)?;
                    vparams.push(cell::to_param(v)?);
                    sets.push((k.clone(), c.clone()));
                    sets_display.push(format!("{} = {}", quote_ident(D, k), render_literal(D, v)));
                }
                // placeholders: SET values first, then key
                let mut all = vparams;
                let nset = all.len();
                all.extend(params);
                let set_sql: Vec<String> = sets.iter().enumerate().map(|(i, (k, c))| format!("{} = {}", quote_ident(D, k), ph(i + 1, c))).collect();
                let key_sql: Vec<String> = pk
                    .iter()
                    .enumerate()
                    .map(|(i, k)| format!("{} = {}", quote_ident(D, k), ph(nset + i + 1, col(k).expect("checked above"))))
                    .collect();
                out.push(EditStmt {
                    sql: format!("UPDATE {table} SET {} WHERE {}", set_sql.join(", "), key_sql.join(" AND ")),
                    params: all,
                    display: format!("UPDATE {table} SET {} WHERE {};", sets_display.join(", "), key_display.join(" AND ")),
                    expect_one: true,
                    key_desc,
                });
            }
            EditKind::Delete => out.push(EditStmt {
                sql: format!("DELETE FROM {table} WHERE {}", key_parts.join(" AND ")),
                params,
                display: format!("DELETE FROM {table} WHERE {};", key_display.join(" AND ")),
                expect_one: true,
                key_desc,
            }),
            EditKind::Insert => {
                let values = e.values.clone().unwrap_or_default();
                if values.is_empty() {
                    out.push(EditStmt {
                        sql: format!("INSERT INTO {table} DEFAULT VALUES"),
                        params: vec![],
                        display: format!("INSERT INTO {table} DEFAULT VALUES;"),
                        expect_one: false,
                        key_desc,
                    });
                    continue;
                }
                let mut names = Vec::new();
                let mut phs = Vec::new();
                let mut lits = Vec::new();
                let mut ps = Vec::new();
                for (k, v) in &values {
                    let c = col(k)?;
                    ps.push(cell::to_param(v)?);
                    names.push(quote_ident(D, k));
                    phs.push(ph(ps.len(), c));
                    lits.push(render_literal(D, v));
                }
                out.push(EditStmt {
                    sql: format!("INSERT INTO {table} ({}) VALUES ({})", names.join(", "), phs.join(", ")),
                    params: ps,
                    display: format!("INSERT INTO {table} ({}) VALUES ({});", names.join(", "), lits.join(", ")),
                    expect_one: false,
                    key_desc,
                });
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn numeric(ndigits: i16, weight: i16, sign: u16, dscale: u16, digits: &[i16]) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend(ndigits.to_be_bytes());
        v.extend(weight.to_be_bytes());
        v.extend(sign.to_be_bytes());
        v.extend(dscale.to_be_bytes());
        for d in digits {
            v.extend(d.to_be_bytes());
        }
        v
    }

    #[test]
    fn numeric_decoding() {
        assert_eq!(numeric_text(&numeric(0, 0, 0, 0, &[])).unwrap(), "0");
        assert_eq!(numeric_text(&numeric(0, 0, 0, 2, &[])).unwrap(), "0.00");
        // 12345.678 → digits [1, 2345, 6780], weight 1, dscale 3
        assert_eq!(numeric_text(&numeric(3, 1, 0, 3, &[1, 2345, 6780])).unwrap(), "12345.678");
        // -0.0012 → digits [12], weight -1, dscale 4
        assert_eq!(numeric_text(&numeric(1, -1, 0x4000, 4, &[12])).unwrap(), "-0.0012");
        // 0.00000001 → weight -2, digits [1], dscale 8; [100] → 0.00000100
        assert_eq!(numeric_text(&numeric(1, -2, 0, 8, &[1])).unwrap(), "0.00000001");
        assert_eq!(numeric_text(&numeric(1, -2, 0, 8, &[100])).unwrap(), "0.00000100");
        // 10000 → digits [1], weight 1
        assert_eq!(numeric_text(&numeric(1, 1, 0, 0, &[1])).unwrap(), "10000");
        // 123456789012345678901234567890 (way beyond 2^53)
        assert_eq!(
            numeric_text(&numeric(8, 7, 0, 0, &[12, 3456, 7890, 1234, 5678, 9012, 3456, 7890])).unwrap(),
            "123456789012345678901234567890"
        );
        assert_eq!(numeric_text(&numeric(0, 0, 0xC000, 0, &[])).unwrap(), "NaN");
        assert!(numeric_text(&[0, 1]).is_none());
    }

    #[test]
    fn date_time_formatting() {
        assert_eq!(date_text(0), "2000-01-01");
        assert_eq!(date_text(-1), "1999-12-31");
        assert_eq!(date_text(i32::MAX), "infinity");
        assert_eq!(timestamp_text(0, false), "2000-01-01T00:00:00");
        assert_eq!(timestamp_text(1_500_000, true), "2000-01-01T00:00:01.500Z");
        assert_eq!(timestamp_text(i64::MIN, true), "-infinity");
        assert_eq!(time_text(3_723_000_001), "01:02:03.000001");
        assert_eq!(time_text(0), "00:00:00");
        assert_eq!(interval_text(0, 0, 14), "1 year 2 mons");
        assert_eq!(interval_text(3_600_000_000, 3, 0), "3 days 01:00:00");
        assert_eq!(interval_text(-1_000_000, 0, 0), "-00:00:01");
        assert_eq!(interval_text(0, 0, 0), "00:00:00");
    }

    #[test]
    fn binary_decoding() {
        assert_eq!(decode(&Type::INT8, &(1i64 << 60).to_be_bytes(), false), json!({"$type":"number","value":"1152921504606846976"}));
        assert_eq!(decode(&Type::INT4, &(-7i32).to_be_bytes(), false), json!(-7));
        assert_eq!(decode(&Type::BOOL, &[1], false), json!(true));
        assert_eq!(decode(&Type::TEXT, "héllo".as_bytes(), false), json!("héllo"));
        assert_eq!(decode(&Type::JSONB, b"\x01{\"a\": 1}", false), json!({"$type":"json","value":"{\"a\": 1}"}));
        assert_eq!(decode(&Type::BYTEA, &[0xde, 0xad], false), json!({"$type":"binary","value":"0xdead"}));
        assert_eq!(
            decode(&Type::UUID, &hex::decode("a0eebc999c0b4ef8bb6d6bb9bd380a11").unwrap(), false),
            json!("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11")
        );
        assert_eq!(decode(&Type::FLOAT8, &f64::INFINITY.to_be_bytes(), false), json!({"$type":"number","value":"Infinity"}));
        assert_eq!(decode(&Type::MONEY, &(-12345i64).to_be_bytes(), false), json!({"$type":"number","value":"-123.45"}));
        // malformed input never panics
        assert_eq!(decode(&Type::INT8, &[1, 2], false), json!({"$type":"unsupported","value":"0x0102"}));
        assert_eq!(decode(&Type::UUID, &[1], false)["$type"], json!("unsupported"));
        let mut tz = 0i64.to_be_bytes().to_vec();
        tz.extend((-3600 * 3 - 1800i32).to_be_bytes()); // UTC+03:30
        assert_eq!(decode(&Type::TIMETZ, &tz, false), json!("00:00:00+03:30"));
    }

    #[test]
    fn array_literals() {
        assert_eq!(array_elem_literal(&json!("a b")), "\"a b\"");
        assert_eq!(array_elem_literal(&json!("plain")), "plain");
        assert_eq!(array_elem_literal(&json!(null)), "NULL");
        assert_eq!(array_elem_literal(&json!("null")), "\"null\"");
        assert_eq!(array_elem_literal(&json!("q\"x")), "\"q\\\"x\"");
        // int4[] {1,NULL,3}: ndim=1, has_null=1, elem oid 23, dim len 3 lbound 1
        let mut raw = Vec::new();
        raw.extend(1i32.to_be_bytes());
        raw.extend(1i32.to_be_bytes());
        raw.extend(23u32.to_be_bytes());
        raw.extend(3i32.to_be_bytes());
        raw.extend(1i32.to_be_bytes());
        for v in [Some(1i32), None, Some(3)] {
            match v {
                Some(x) => {
                    raw.extend(4i32.to_be_bytes());
                    raw.extend(x.to_be_bytes());
                }
                None => raw.extend((-1i32).to_be_bytes()),
            }
        }
        assert_eq!(decode(&Type::INT4_ARRAY, &raw, false), json!("{1,NULL,3}"));
    }

    #[test]
    fn edit_statements_bind_values() {
        let cols = vec![
            ColMeta { name: "id".into(), data_type: "integer".into(), cast: Some("integer".into()), searchable: false },
            ColMeta { name: "name".into(), data_type: "text".into(), cast: Some("text".into()), searchable: true },
        ];
        let pk = vec!["id".to_string()];
        let edits = vec![
            RowEdit { kind: EditKind::Update, key: Some(json!({"id": 7}).as_object().unwrap().clone()), values: Some(json!({"name": "O'Brien; DROP TABLE t"}).as_object().unwrap().clone()) },
            RowEdit { kind: EditKind::Insert, key: None, values: Some(json!({"name": null}).as_object().unwrap().clone()) },
            RowEdit { kind: EditKind::Delete, key: Some(json!({"id": 9}).as_object().unwrap().clone()), values: None },
        ];
        let s = build_edits("\"public\".\"t\"", &cols, &pk, &edits).unwrap();
        assert_eq!(s[0].sql, "UPDATE \"public\".\"t\" SET \"name\" = ($1::text)::text WHERE \"id\" = ($2::text)::integer");
        assert_eq!(s[0].params, vec![Some("O'Brien; DROP TABLE t".to_string()), Some("7".to_string())]);
        assert_eq!(s[0].display, "UPDATE \"public\".\"t\" SET \"name\" = 'O''Brien; DROP TABLE t' WHERE \"id\" = 7;");
        assert_eq!(s[1].sql, "INSERT INTO \"public\".\"t\" (\"name\") VALUES (($1::text)::text)");
        assert_eq!(s[1].params, vec![None]);
        assert_eq!(s[2].sql, "DELETE FROM \"public\".\"t\" WHERE \"id\" = ($1::text)::integer");
        assert!(build_edits("t", &cols, &pk, &[RowEdit { kind: EditKind::Update, key: Some(json!({"id": 1}).as_object().unwrap().clone()), values: Some(json!({"nope": 1}).as_object().unwrap().clone()) }]).is_err());
        assert!(build_edits("t", &cols, &pk, &[RowEdit { kind: EditKind::Delete, key: Some(json!({}).as_object().unwrap().clone()), values: None }]).is_err());
    }

    #[test]
    fn settings_display() {
        assert_eq!(setting_display("16384", Some("8kB")), "128.0 MB");
        assert_eq!(setting_display("4096", Some("kB")), "4.0 MB");
        assert_eq!(setting_display("30000", Some("ms")), "30000 ms");
        assert_eq!(setting_display("on", None), "on");
    }
}
