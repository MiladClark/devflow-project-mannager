//! Redis driver (redis-rs, tokio). One multiplexed connection per logical
//! database (db0…dbN). Key browsing uses SCAN (never KEYS); values are cut at
//! 1000 items / 1 MB.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use redis::aio::MultiplexedConnection;
use redis::{AsyncConnectionConfig, Client, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, Value as RValue};
use serde_json::{json, Map, Value};

use crate::conn::*;
use crate::model::*;

const MAX_ITEMS: usize = 1_000;
const MAX_BYTES: usize = 1024 * 1024;

pub struct RedisBackend {
    pub p: ConnParams,
    read_only: AtomicBool,
    conns: Mutex<HashMap<i64, (MultiplexedConnection, Arc<LaneState>)>>,
}

pub fn redis_err(e: &redis::RedisError) -> String {
    let s = e.to_string();
    s.strip_prefix("An error was signalled by the server - ").unwrap_or(&s).to_string()
}

fn is_auth_error(e: &redis::RedisError) -> bool {
    if e.kind() == redis::ErrorKind::AuthenticationFailed {
        return true;
    }
    let s = e.to_string().to_uppercase();
    s.contains("NOAUTH") || s.contains("WRONGPASS") || s.contains("INVALID PASSWORD") || s.contains("AUTH")
}

/// Bytes → display text (UTF-8, else 0x-hex).
fn bytes_text(b: &[u8]) -> String {
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => format!("0x{}", hex::encode(b)),
    }
}

/// Any RESP value → JSON (for the console and generic replies).
pub fn rv_json(v: &RValue) -> Value {
    match v {
        RValue::Nil => Value::Null,
        RValue::Int(i) => crate::cell::int(*i),
        RValue::BulkString(b) => Value::String(bytes_text(b)),
        RValue::SimpleString(s) => Value::String(s.clone()),
        RValue::Okay => Value::String("OK".into()),
        RValue::Double(d) => crate::cell::float(*d),
        RValue::Boolean(b) => Value::Bool(*b),
        RValue::VerbatimString { text, .. } => Value::String(text.clone()),
        RValue::Array(a) | RValue::Set(a) => Value::Array(a.iter().map(rv_json).collect()),
        RValue::Map(m) => {
            let mut o = Map::new();
            for (k, val) in m {
                let key = match rv_json(k) {
                    Value::String(s) => s,
                    other => other.to_string(),
                };
                o.insert(key, rv_json(val));
            }
            Value::Object(o)
        }
        RValue::BigNumber(b) => crate::cell::decimal(String::from_utf8_lossy(b).into_owned()),
        RValue::ServerError(e) => Value::String(format!("(error) {e}")),
        other => Value::String(format!("{other:?}")),
    }
}

fn rv_string(v: &RValue) -> Option<String> {
    match v {
        RValue::BulkString(b) => Some(bytes_text(b)),
        RValue::SimpleString(s) => Some(s.clone()),
        RValue::VerbatimString { text, .. } => Some(text.clone()),
        RValue::Okay => Some("OK".into()),
        RValue::Int(i) => Some(i.to_string()),
        RValue::Double(d) => Some(d.to_string()),
        _ => None,
    }
}

fn rv_int(v: &RValue) -> Option<i64> {
    match v {
        RValue::Int(i) => Some(*i),
        other => rv_string(other).and_then(|s| s.trim().parse().ok()),
    }
}

fn rv_items(v: RValue) -> Vec<RValue> {
    match v {
        RValue::Array(a) | RValue::Set(a) => a,
        RValue::Map(m) => m.into_iter().flat_map(|(k, v)| [k, v]).collect(),
        RValue::Nil => vec![],
        other => vec![other],
    }
}

/// `PTTL` → seconds (None = no expiry).
fn ttl_secs(pttl: i64) -> Option<i64> {
    (pttl >= 0).then(|| (pttl + 999) / 1000)
}

/// `INFO` text → key/value map.
pub fn parse_info(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.trim().split_once(':').map(|(k, v)| (k.to_string(), v.to_string())))
        .collect()
}

/// `db0:keys=12,expires=0,avg_ttl=0` → (0, 12)
pub fn parse_keyspace(info: &HashMap<String, String>) -> HashMap<i64, u64> {
    let mut out = HashMap::new();
    for (k, v) in info {
        if let Some(n) = k.strip_prefix("db").and_then(|n| n.parse::<i64>().ok()) {
            if let Some(keys) = v.split(',').find_map(|p| p.strip_prefix("keys=")).and_then(|x| x.parse::<u64>().ok()) {
                out.insert(n, keys);
            }
        }
    }
    out
}

/// Read-only commands allowed in the console of a read-only source.
const READ_CMDS: &[&str] = &[
    "GET", "MGET", "EXISTS", "TYPE", "TTL", "PTTL", "EXPIRETIME", "PEXPIRETIME", "KEYS", "SCAN", "HGET", "HGETALL", "HKEYS", "HVALS",
    "HLEN", "HSCAN", "HMGET", "HEXISTS", "HSTRLEN", "HRANDFIELD", "LRANGE", "LLEN", "LINDEX", "LPOS", "SMEMBERS", "SISMEMBER",
    "SMISMEMBER", "SCARD", "SSCAN", "SRANDMEMBER", "SINTER", "SUNION", "SDIFF", "ZRANGE", "ZRANGEBYSCORE", "ZRANGEBYLEX",
    "ZREVRANGE", "ZREVRANGEBYSCORE", "ZCARD", "ZSCORE", "ZMSCORE", "ZRANK", "ZREVRANK", "ZSCAN", "ZCOUNT", "ZLEXCOUNT", "XRANGE",
    "XREVRANGE", "XLEN", "XINFO", "XPENDING", "STRLEN", "GETRANGE", "SUBSTR", "DBSIZE", "INFO", "PING", "ECHO", "TIME", "MEMORY",
    "OBJECT", "RANDOMKEY", "DUMP", "PFCOUNT", "BITCOUNT", "BITPOS", "GETBIT", "GEOPOS", "GEODIST", "GEOHASH", "GEOSEARCH",
    "SLOWLOG", "LATENCY", "COMMAND", "ROLE", "LASTSAVE", "LOLWUT", "JSON.GET", "JSON.MGET", "JSON.TYPE", "JSON.STRLEN",
    "JSON.OBJKEYS", "JSON.OBJLEN", "JSON.ARRLEN", "CLIENT", "CONFIG", "ACL", "SORT_RO", "EVAL_RO", "EVALSHA_RO", "FCALL_RO",
];
/// Commands the console refuses (they would hang the shared connection or switch its database).
const BLOCKED_CMDS: &[&str] = &["SELECT", "MONITOR", "SUBSCRIBE", "PSUBSCRIBE", "SSUBSCRIBE", "SYNC", "PSYNC", "QUIT", "RESET", "HELLO", "WAIT", "WAITAOF"];
const DESTRUCTIVE_CMDS: &[&str] = &["FLUSHALL", "FLUSHDB", "SHUTDOWN", "DEBUG", "SWAPDB"];

pub fn console_is_write(args: &[String]) -> bool {
    let Some(c) = args.first().map(|s| s.to_uppercase()) else { return false };
    if !READ_CMDS.contains(&c.as_str()) {
        return true;
    }
    let sub = args.get(1).map(|s| s.to_uppercase()).unwrap_or_default();
    match c.as_str() {
        "CONFIG" => sub != "GET",
        "CLIENT" => !matches!(sub.as_str(), "LIST" | "INFO" | "GETNAME" | "ID"),
        "ACL" => !matches!(sub.as_str(), "LIST" | "USERS" | "WHOAMI" | "GETUSER" | "CAT" | "LOG"),
        "SLOWLOG" | "LATENCY" => matches!(sub.as_str(), "RESET"),
        "MEMORY" => matches!(sub.as_str(), "PURGE"),
        _ => false,
    }
}

pub fn console_destructive(args: &[String]) -> Option<String> {
    let c = args.first()?.to_uppercase();
    let sub = args.get(1).map(|s| s.to_uppercase()).unwrap_or_default();
    if DESTRUCTIVE_CMDS.contains(&c.as_str()) || (matches!(c.as_str(), "SCRIPT" | "FUNCTION") && sub == "FLUSH") {
        return Some(c);
    }
    None
}

impl RedisBackend {
    pub fn new(p: ConnParams, read_only: bool) -> Self {
        Self { p, read_only: AtomicBool::new(read_only), conns: Mutex::new(HashMap::new()) }
    }

    pub fn read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }

    pub fn set_read_only(&self, on: bool) {
        self.read_only.store(on, Ordering::SeqCst);
    }

    async fn open(&self, db: i64) -> Result<MultiplexedConnection, ConnectError> {
        let mut settings = RedisConnectionInfo::default().set_db(db);
        if let Some(u) = self.p.user.as_ref().filter(|u| !u.is_empty() && *u != "default") {
            settings = settings.set_username(u);
        }
        if let Some(pw) = self.p.password.as_ref().filter(|p| !p.is_empty()) {
            settings = settings.set_password(pw);
        }
        let info = ConnectionAddr::Tcp(self.p.host.clone(), self.p.port)
            .into_connection_info()
            .map_err(|e| ConnectError::new(redis_err(&e)))?
            .set_redis_settings(settings);
        let client = Client::open(info).map_err(|e| ConnectError::new(redis_err(&e)))?;
        let cfg = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(self.p.connect_timeout))
            .set_response_timeout(Some(META_TIMEOUT));
        let mut con = match tokio::time::timeout(self.p.connect_timeout + Duration::from_secs(5), client.get_multiplexed_async_connection_with_config(&cfg)).await {
            Err(_) => return Err(ConnectError::new(format!("Connection to {}:{} timed out.", self.p.host, self.p.port))),
            Ok(Err(e)) if is_auth_error(&e) => return Err(ConnectError::auth(redis_err(&e))),
            Ok(Err(e)) => return Err(ConnectError::new(redis_err(&e))),
            Ok(Ok(c)) => c,
        };
        // a server with requirepass accepts the connection but rejects commands
        match redis::cmd("PING").query_async::<RValue>(&mut con).await {
            Ok(_) => Ok(con),
            Err(e) if is_auth_error(&e) => Err(ConnectError::auth(redis_err(&e))),
            Err(e) => Err(ConnectError::new(redis_err(&e))),
        }
    }

    async fn con(&self, db: i64) -> Result<MultiplexedConnection, String> {
        if let Some((c, st)) = self.conns.lock().get(&db) {
            if !st.is_dead() {
                st.touch();
                return Ok(c.clone());
            }
        }
        let c = self.open(db).await?;
        self.conns.lock().insert(db, (c.clone(), Arc::new(LaneState::new())));
        Ok(c)
    }

    pub async fn connect(&self) -> Result<String, ConnectError> {
        let mut c = self.open(0).await?;
        // restricted ACL users may not run INFO: the version is then unknown, not an error
        let info: String = redis::cmd("INFO").arg("server").query_async(&mut c).await.unwrap_or_default();
        let map = parse_info(&info);
        self.conns.lock().insert(0, (c, Arc::new(LaneState::new())));
        Ok(map.get("redis_version").or_else(|| map.get("valkey_version")).cloned().unwrap_or_default())
    }

    pub fn reap(&self) -> usize {
        let mut g = self.conns.lock();
        g.retain(|_, (_, st)| !st.is_dead() && st.idle_for() < IDLE_CLOSE);
        g.len()
    }

    pub fn close(&self) {
        self.conns.lock().clear();
    }

    async fn q<T: redis::FromRedisValue>(&self, con: &mut MultiplexedConnection, cmd: &redis::Cmd) -> Result<T, String> {
        match tokio::time::timeout(META_TIMEOUT + CLIENT_GRACE, cmd.query_async::<T>(con)).await {
            Ok(r) => r.map_err(|e| redis_err(&e)),
            Err(_) => Err("Redis did not answer in time.".into()),
        }
    }

    async fn db_count(&self, con: &mut MultiplexedConnection) -> i64 {
        let r: Result<RValue, String> = self.q(con, redis::cmd("CONFIG").arg("GET").arg("databases")).await;
        r.ok()
            .map(rv_items)
            .and_then(|items| items.get(1).and_then(rv_int))
            .filter(|n| *n > 0 && *n <= 1024)
            .unwrap_or(16)
    }

    async fn keyspace(&self) -> Result<(i64, HashMap<i64, u64>), String> {
        let mut c = self.con(0).await?;
        let n = self.db_count(&mut c).await;
        let info: String = self.q(&mut c, redis::cmd("INFO").arg("keyspace")).await?;
        Ok((n, parse_keyspace(&parse_info(&info))))
    }

    pub async fn server_info(&self) -> Result<ServerInfo, String> {
        let mut c = self.con(0).await?;
        let text: String = self.q(&mut c, &redis::cmd("INFO")).await?;
        let info = parse_info(&text);
        let get = |k: &str| info.get(k).cloned();
        let num = |k: &str| info.get(k).and_then(|v| v.trim().parse::<u64>().ok());
        let maxclients = match num("maxclients") {
            Some(n) => Some(n),
            None => {
                let r: Result<RValue, String> = self.q(&mut c, redis::cmd("CONFIG").arg("GET").arg("maxclients")).await;
                r.ok().map(rv_items).and_then(|i| i.get(1).and_then(rv_int)).map(|n| n.max(0) as u64)
            }
        };
        let mut details = Vec::new();
        for (k, label) in [
            ("redis_mode", "Mode"),
            ("role", "Role"),
            ("os", "OS"),
            ("used_memory_human", "Memory used"),
            ("used_memory_peak_human", "Memory peak"),
            ("maxmemory_human", "Max memory"),
            ("maxmemory_policy", "Eviction policy"),
            ("aof_enabled", "AOF enabled"),
            ("rdb_changes_since_last_save", "Changes since last save"),
            ("total_commands_processed", "Commands processed"),
            ("keyspace_hits", "Keyspace hits"),
            ("keyspace_misses", "Keyspace misses"),
            ("connected_slaves", "Replicas"),
            ("config_file", "Config file"),
            ("executable", "Executable"),
        ] {
            if let Some(v) = get(k).filter(|v| !v.is_empty()) {
                details.push(Detail::new(label, v));
            }
        }
        let keys: u64 = parse_keyspace(&info).values().sum();
        details.push(Detail::new("Keys (all dbs)", keys.to_string()));
        Ok(ServerInfo {
            engine: DbEngine::Redis,
            version: get("redis_version").or_else(|| get("valkey_version")).unwrap_or_default(),
            uptime_secs: num("uptime_in_seconds"),
            connections: num("connected_clients"),
            max_connections: maxclients,
            data_size_bytes: num("used_memory"),
            details,
        })
    }

    /// `db0` plus every non-empty keyspace (names are always `db<N>`).
    pub async fn databases(&self) -> Result<Vec<DbInfo>, String> {
        let (n, counts) = self.keyspace().await?;
        Ok((0..n)
            .filter(|i| *i == 0 || counts.get(i).is_some_and(|k| *k > 0))
            .map(|i| DbInfo {
                name: format!("db{i}"),
                size_bytes: None,
                table_count: Some(counts.get(&i).copied().unwrap_or(0)),
                owner: None,
                encoding: None,
                is_system: false,
            })
            .collect())
    }

    pub async fn schema(&self) -> Result<Vec<SchemaNode>, String> {
        let (n, counts) = self.keyspace().await?;
        let objects = (0..n)
            .map(|i| DbObject {
                schema: None,
                name: format!("db{i}"),
                kind: ObjectKind::Keyspace,
                rows_estimate: Some(counts.get(&i).copied().unwrap_or(0)),
                size_bytes: None,
                comment: None,
            })
            .collect();
        Ok(vec![SchemaNode { name: String::new(), objects }])
    }

    pub async fn scan(&self, db: i64, pattern: &str, cursor: &str, count: u64) -> Result<RedisScan, String> {
        let mut c = self.con(db).await?;
        let pattern = if pattern.trim().is_empty() { "*" } else { pattern };
        let cursor = if cursor.trim().is_empty() { "0" } else { cursor.trim() };
        if !cursor.chars().all(|c| c.is_ascii_digit()) {
            return Err("Invalid cursor.".into());
        }
        let count = count.clamp(10, 10_000);
        let (next, keys): (String, Vec<Vec<u8>>) =
            self.q(&mut c, redis::cmd("SCAN").arg(cursor).arg("MATCH").arg(pattern).arg("COUNT").arg(count)).await?;
        let mut out = Vec::with_capacity(keys.len());
        if !keys.is_empty() {
            let mut pipe = redis::pipe();
            for k in &keys {
                pipe.cmd("TYPE").arg(k).cmd("PTTL").arg(k);
            }
            let replies: Vec<RValue> = match tokio::time::timeout(META_TIMEOUT, pipe.query_async::<Vec<RValue>>(&mut c)).await {
                Ok(r) => r.map_err(|e| redis_err(&e))?,
                Err(_) => return Err("Redis did not answer in time.".into()),
            };
            for (i, k) in keys.iter().enumerate() {
                let ty = replies.get(i * 2).and_then(rv_string).unwrap_or_default();
                let pttl = replies.get(i * 2 + 1).and_then(rv_int).unwrap_or(-1);
                if ty == "none" || pttl == -2 {
                    continue; // expired between SCAN and TYPE
                }
                out.push(RedisKey { key: bytes_text(k), kind: RedisType::parse(&ty), ttl: ttl_secs(pttl) });
            }
        }
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(RedisScan { done: next == "0", cursor: next, keys: out })
    }

    pub async fn get(&self, db: i64, key: &str) -> Result<RedisValue, String> {
        let mut c = self.con(db).await?;
        let ty: String = self.q(&mut c, redis::cmd("TYPE").arg(key)).await?;
        if ty == "none" {
            return Err(format!("Key \"{key}\" does not exist (it may have expired)."));
        }
        let pttl: i64 = self.q(&mut c, redis::cmd("PTTL").arg(key)).await.unwrap_or(-1);
        let kind = RedisType::parse(&ty);
        let mut truncated = false;
        let mut budget = MAX_BYTES;
        let take = |s: String, budget: &mut usize, truncated: &mut bool| -> Option<String> {
            if *budget == 0 {
                *truncated = true;
                return None;
            }
            if s.len() > *budget {
                *truncated = true;
                let mut cut = *budget;
                while !s.is_char_boundary(cut) {
                    cut -= 1;
                }
                *budget = 0;
                return Some(s[..cut].to_string());
            }
            *budget -= s.len();
            Some(s)
        };
        let value = match kind {
            RedisType::String => {
                let len: i64 = self.q(&mut c, redis::cmd("STRLEN").arg(key)).await.unwrap_or(0);
                let bytes: Vec<u8> = self.q(&mut c, redis::cmd("GETRANGE").arg(key).arg(0).arg(MAX_BYTES as i64 - 1)).await?;
                if len as usize > bytes.len() {
                    truncated = true;
                }
                Value::String(bytes_text(&bytes))
            }
            RedisType::Hash => {
                let len: i64 = self.q(&mut c, redis::cmd("HLEN").arg(key)).await.unwrap_or(0);
                let pairs: Vec<(Vec<u8>, Vec<u8>)> = if len as usize <= MAX_ITEMS {
                    self.q(&mut c, redis::cmd("HGETALL").arg(key)).await?
                } else {
                    truncated = true;
                    let mut acc = Vec::new();
                    let mut cur = "0".to_string();
                    loop {
                        let (next, items): (String, Vec<(Vec<u8>, Vec<u8>)>) =
                            self.q(&mut c, redis::cmd("HSCAN").arg(key).arg(&cur).arg("COUNT").arg(500)).await?;
                        acc.extend(items);
                        cur = next;
                        if cur == "0" || acc.len() >= MAX_ITEMS {
                            break;
                        }
                    }
                    acc.truncate(MAX_ITEMS);
                    acc
                };
                let mut o = Map::new();
                for (f, v) in pairs {
                    match take(bytes_text(&v), &mut budget, &mut truncated) {
                        Some(v) => {
                            o.insert(bytes_text(&f), Value::String(v));
                        }
                        None => break,
                    }
                }
                Value::Object(o)
            }
            RedisType::List => {
                let len: i64 = self.q(&mut c, redis::cmd("LLEN").arg(key)).await.unwrap_or(0);
                if len as usize > MAX_ITEMS {
                    truncated = true;
                }
                let items: Vec<Vec<u8>> = self.q(&mut c, redis::cmd("LRANGE").arg(key).arg(0).arg(MAX_ITEMS as i64 - 1)).await?;
                Value::Array(items.into_iter().map_while(|i| take(bytes_text(&i), &mut budget, &mut truncated).map(Value::String)).collect())
            }
            RedisType::Set => {
                let len: i64 = self.q(&mut c, redis::cmd("SCARD").arg(key)).await.unwrap_or(0);
                let mut acc: Vec<Vec<u8>> = Vec::new();
                if len as usize <= MAX_ITEMS {
                    acc = self.q(&mut c, redis::cmd("SMEMBERS").arg(key)).await?;
                } else {
                    truncated = true;
                    let mut cur = "0".to_string();
                    loop {
                        let (next, items): (String, Vec<Vec<u8>>) = self.q(&mut c, redis::cmd("SSCAN").arg(key).arg(&cur).arg("COUNT").arg(500)).await?;
                        acc.extend(items);
                        cur = next;
                        if cur == "0" || acc.len() >= MAX_ITEMS {
                            break;
                        }
                    }
                    acc.truncate(MAX_ITEMS);
                }
                let mut v: Vec<String> = acc.iter().map(|b| bytes_text(b)).collect();
                v.sort();
                Value::Array(v.into_iter().map_while(|s| take(s, &mut budget, &mut truncated).map(Value::String)).collect())
            }
            RedisType::Zset => {
                let len: i64 = self.q(&mut c, redis::cmd("ZCARD").arg(key)).await.unwrap_or(0);
                if len as usize > MAX_ITEMS {
                    truncated = true;
                }
                let items: Vec<(Vec<u8>, f64)> =
                    self.q(&mut c, redis::cmd("ZRANGE").arg(key).arg(0).arg(MAX_ITEMS as i64 - 1).arg("WITHSCORES")).await?;
                Value::Array(
                    items
                        .into_iter()
                        .map_while(|(m, s)| take(bytes_text(&m), &mut budget, &mut truncated).map(|m| json!({ "member": m, "score": crate::cell::float(s) })))
                        .collect(),
                )
            }
            RedisType::Stream => {
                let len: i64 = self.q(&mut c, redis::cmd("XLEN").arg(key)).await.unwrap_or(0);
                if len as usize > MAX_ITEMS {
                    truncated = true;
                }
                let raw: RValue = self.q(&mut c, redis::cmd("XRANGE").arg(key).arg("-").arg("+").arg("COUNT").arg(MAX_ITEMS)).await?;
                let mut entries = Vec::new();
                for e in rv_items(raw) {
                    let parts = rv_items(e);
                    let id = parts.first().and_then(rv_string).unwrap_or_default();
                    let mut fields = Map::new();
                    if let Some(f) = parts.into_iter().nth(1) {
                        let kv = rv_items(f);
                        for pair in kv.chunks(2) {
                            if let [k, v] = pair {
                                fields.insert(rv_string(k).unwrap_or_default(), Value::String(rv_string(v).unwrap_or_default()));
                            }
                        }
                    }
                    let size = fields.values().map(|v| v.as_str().map(str::len).unwrap_or(0)).sum::<usize>();
                    if size > budget {
                        truncated = true;
                        break;
                    }
                    budget -= size;
                    entries.push(json!({ "id": id, "fields": fields }));
                }
                Value::Array(entries)
            }
            RedisType::Other => {
                // RedisJSON documents are common enough to show
                if ty.to_lowercase().contains("json") {
                    let r: Result<Option<String>, String> = self.q(&mut c, redis::cmd("JSON.GET").arg(key)).await;
                    r.ok().flatten().map(Value::String).unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
        };
        Ok(RedisValue { key: key.to_string(), kind, ttl: ttl_secs(pttl), value, truncated })
    }

    pub async fn delete(&self, db: i64, keys: &[String]) -> Result<u64, String> {
        if keys.is_empty() {
            return Ok(0);
        }
        let mut c = self.con(db).await?;
        let mut deleted = 0u64;
        for chunk in keys.chunks(500) {
            let mut cmd = redis::cmd("UNLINK");
            cmd.arg(chunk);
            let n: Result<i64, String> = self.q(&mut c, &cmd).await;
            let n = match n {
                Ok(n) => n,
                Err(_) => {
                    // servers before 4.0 have no UNLINK
                    let mut del = redis::cmd("DEL");
                    del.arg(chunk);
                    self.q::<i64>(&mut c, &del).await?
                }
            };
            deleted += n.max(0) as u64;
        }
        Ok(deleted)
    }

    /// The console: one command per line.
    pub async fn console(&self, db: i64, text: &str, max_rows: u64, confirm: bool) -> QueryResult {
        let lines: Vec<(String, Vec<String>)> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("//"))
            .map(|l| (l.to_string(), crate::discover::shell_split(l)))
            .filter(|(_, a)| !a.is_empty())
            .collect();
        if lines.is_empty() {
            return QueryResult::fail("Enter a Redis command, e.g. GET mykey");
        }
        for (_, a) in &lines {
            let c = a[0].to_uppercase();
            if BLOCKED_CMDS.contains(&c.as_str()) || c.ends_with("SUBSCRIBE") {
                let hint = if c == "SELECT" { " Pick the database (db0…dbN) in the explorer instead." } else { "" };
                return QueryResult::fail(format!("{c} isn't supported in the console.{hint}"));
            }
            if self.read_only() && console_is_write(a) {
                return QueryResult::fail(format!("The source is read-only — {c} could modify data."));
            }
        }
        if !confirm {
            let flagged: Vec<String> = lines.iter().filter(|(_, a)| console_destructive(a).is_some()).map(|(l, _)| l.clone()).collect();
            if !flagged.is_empty() {
                return QueryResult {
                    ok: false,
                    sets: vec![],
                    error: None,
                    needs_confirmation: Some(NeedsConfirmation { reason: "This would delete data or stop the server.".into(), statements: flagged }),
                };
            }
        }
        // a connection of its own, dropped afterwards: blocking commands
        // (BLPOP k 0, XREAD BLOCK 0, WAIT…), MULTI or CLIENT REPLY OFF typed
        // here must not wedge the shared connection the key browser uses
        let mut c = match self.open(db).await {
            Ok(c) => c,
            Err(e) => return QueryResult::fail(e.message),
        };
        let mut sets = Vec::new();
        for (line, args) in lines {
            let started = Instant::now();
            let mut cmd = redis::cmd(&args[0]);
            for a in &args[1..] {
                cmd.arg(a);
            }
            let r: Result<RValue, String> = self.q(&mut c, &cmd).await;
            let v = match r {
                Ok(v) => v,
                Err(e) => return QueryResult { ok: false, sets, error: Some(QueryError::msg(e)), needs_confirmation: None },
            };
            let mut set = QueryResultSet::empty(&line);
            set.columns = vec![ResultColumn::new("result", None)];
            let json = rv_json(&v);
            match json {
                Value::Array(items) => {
                    for (i, it) in items.into_iter().enumerate() {
                        if i as u64 >= max_rows {
                            set.truncated = true;
                            break;
                        }
                        let cell = match it {
                            Value::Array(_) | Value::Object(_) => crate::cell::json_doc(&it.to_string(), false),
                            other => other,
                        };
                        set.rows.push(vec![cell]);
                    }
                }
                Value::Object(_) => set.rows.push(vec![crate::cell::json_doc(&json.to_string(), false)]),
                other => set.rows.push(vec![other]),
            }
            set.took_ms = started.elapsed().as_millis() as u64;
            sets.push(set);
        }
        QueryResult { ok: true, sets, error: None, needs_confirmation: None }
    }

    pub async fn users(&self) -> Result<Vec<DbUser>, String> {
        let mut c = self.con(0).await?;
        let lines: Vec<String> = self
            .q(&mut c, redis::cmd("ACL").arg("LIST"))
            .await
            .map_err(|e| format!("ACL users are not available on this server ({e})."))?;
        Ok(lines.iter().map(|l| parse_acl_line(l)).collect())
    }

    pub async fn create_user(&self, u: &NewDbUser) -> Result<(), String> {
        let mut c = self.con(0).await?;
        // `ACL SETUSER <name> reset …` would silently REPLACE an existing user
        // (password and rights — `default` included); the other engines refuse
        let existing: RValue = self.q(&mut c, redis::cmd("ACL").arg("GETUSER").arg(&u.name)).await?;
        if !matches!(existing, RValue::Nil) {
            return Err(format!("A user named \"{}\" already exists.", u.name));
        }
        let mut cmd = redis::cmd("ACL");
        cmd.arg("SETUSER").arg(&u.name).arg("reset").arg("on").arg(format!(">{}", u.password)).arg("~*").arg("&*");
        match u.access {
            Access::All => cmd.arg("+@all"),
            Access::Readwrite => cmd.arg("+@all").arg("-@dangerous").arg("-@admin"),
            Access::Readonly => cmd.arg("+@read").arg("+@connection"),
        };
        self.q::<RValue>(&mut c, &cmd).await.map(|_| ())
    }
}

/// `user app on #<hash> ~* &* +@all` → DbUser (password hashes dropped).
pub fn parse_acl_line(line: &str) -> DbUser {
    let toks: Vec<&str> = line.split_whitespace().collect();
    let name = toks.get(1).copied().unwrap_or("").to_string();
    let rest: Vec<&str> = toks.iter().skip(2).copied().filter(|t| !t.starts_with('#') && !t.starts_with('>') && !t.starts_with('<')).collect();
    let on = rest.contains(&"on");
    let all_cmds = rest.contains(&"+@all") && !rest.iter().any(|t| t.starts_with("-@"));
    let all_keys = rest.contains(&"~*") || rest.contains(&"allkeys");
    DbUser {
        name,
        host: None,
        superuser: all_cmds && all_keys,
        can_login: on,
        roles: vec![],
        privileges: rest.into_iter().filter(|t| *t != "on" && *t != "off").map(str::to_string).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_and_keyspace() {
        let text = "# Server\r\nredis_version:7.4.1\r\nuptime_in_seconds:42\r\n\r\n# Keyspace\r\ndb0:keys=12,expires=1,avg_ttl=0\r\ndb3:keys=5,expires=0,avg_ttl=0\r\n";
        let info = parse_info(text);
        assert_eq!(info.get("redis_version").map(String::as_str), Some("7.4.1"));
        let ks = parse_keyspace(&info);
        assert_eq!(ks.get(&0), Some(&12));
        assert_eq!(ks.get(&3), Some(&5));
        assert_eq!(ks.get(&1), None);
    }

    #[test]
    fn values_and_ttl() {
        assert_eq!(ttl_secs(-1), None);
        assert_eq!(ttl_secs(1), Some(1));
        assert_eq!(ttl_secs(2000), Some(2));
        assert_eq!(rv_json(&RValue::BulkString(vec![0xff, 0x00])), json!("0xff00"));
        assert_eq!(rv_json(&RValue::Array(vec![RValue::Int(1), RValue::Nil])), json!([1, null]));
        assert_eq!(rv_json(&RValue::Okay), json!("OK"));
    }

    #[test]
    fn console_guards() {
        let a = |s: &str| crate::discover::shell_split(s);
        assert!(!console_is_write(&a("GET k")));
        assert!(!console_is_write(&a("config get maxmemory")));
        assert!(console_is_write(&a("CONFIG SET maxmemory 1")));
        assert!(console_is_write(&a("SET k v")));
        assert!(console_is_write(&a("del k")));
        assert!(console_destructive(&a("flushall")).is_some());
        assert!(console_destructive(&a("SCRIPT FLUSH")).is_some());
        assert!(console_destructive(&a("GET x")).is_none());
    }

    #[test]
    fn acl_lines() {
        let u = parse_acl_line("user default on nopass sanitize-payload ~* &* +@all");
        assert_eq!(u.name, "default");
        assert!(u.superuser && u.can_login);
        let r = parse_acl_line("user ro on #abcdef ~* &* -@all +@read");
        assert!(!r.superuser);
        assert!(!r.privileges.iter().any(|p| p.starts_with('#')));
        assert!(!parse_acl_line("user off_user off ~* +@all").can_login);
    }
}
