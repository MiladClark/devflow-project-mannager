//! Port of electron/ipc/connections.ts — saved database connections: CRUD,
//! reachability/credential tests and writing the connection string into a
//! project's env file. Connections are stored as raw JSON (the renderer's
//! `DbConnection` objects round-trip untouched).

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use devflow_core::types::ActivityLevel;
use devflow_core::{activity, emit, handle, handle_blocking, now_ms, store, Args, Value};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::docker::{docker_exec, get_docker_status, list_db_containers, DEFAULT_TIMEOUT};
use crate::jsutil::{encode_uri_component, first_line, js_number, or_str, SearchParams, JS_DOT};

/// Typed (lenient) view of a renderer `DbConnection`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DbConnection {
    pub id: String,
    pub name: String,
    pub project_id: Option<String>,
    /// 'mysql' | 'postgres'
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
    /// 'disable' | 'prefer' | 'require'
    pub ssl_mode: String,
    pub connect_timeout: f64,
    pub extra_params: String,
    pub env_var_name: String,
    /// '.env' | '.env.local' | '.env.development'
    pub env_file: String,
}

impl Default for DbConnection {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            project_id: None,
            kind: "postgres".into(),
            host: String::new(),
            port: 0,
            database: String::new(),
            user: String::new(),
            password: String::new(),
            ssl_mode: "prefer".into(),
            connect_timeout: 0.0,
            extra_params: String::new(),
            env_var_name: String::new(),
            env_file: ".env".into(),
        }
    }
}

/// `ConnectionTestResult`
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    /// 'tcp' | 'auth'
    pub method: &'static str,
    pub latency_ms: u64,
    pub message: String,
    pub tested_at: u64,
}

/// `ApplyEnvResult`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplyEnvResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ApplyEnvResult {
    fn fail(e: &str) -> Self {
        Self { ok: false, file: None, previous: None, error: Some(e.to_string()) }
    }
}

/// Node-style socket error text (`connect ECONNREFUSED 127.0.0.1:5432`).
fn node_connect_error(e: &std::io::Error, addr: SocketAddr) -> String {
    let code = match e.kind() {
        std::io::ErrorKind::ConnectionRefused => Some("ECONNREFUSED"),
        std::io::ErrorKind::TimedOut => Some("ETIMEDOUT"),
        std::io::ErrorKind::AddrNotAvailable => Some("EADDRNOTAVAIL"),
        _ => match e.raw_os_error() {
            Some(10065) | Some(113) => Some("EHOSTUNREACH"),
            Some(10051) | Some(101) => Some("ENETUNREACH"),
            _ => None,
        },
    };
    match code {
        Some(c) => format!("connect {c} {}:{}", addr.ip(), addr.port()),
        None => e.to_string(),
    }
}

/// `tcpProbe(host, port, timeoutMs)` — latency in ms, or an error message.
pub async fn tcp_probe(host: &str, port: u16, timeout_ms: u64) -> Result<u64, String> {
    let start = Instant::now();
    let attempt = async {
        let addrs: Vec<SocketAddr> = match tokio::net::lookup_host((host, port)).await {
            Ok(a) => a.collect(),
            Err(_) => vec![],
        };
        if addrs.is_empty() {
            return Err(format!("getaddrinfo ENOTFOUND {host}"));
        }
        let mut last = String::new();
        for a in addrs {
            match tokio::net::TcpStream::connect(a).await {
                Ok(sock) => {
                    let ms = start.elapsed().as_millis() as u64;
                    drop(sock);
                    return Ok(ms);
                }
                Err(e) => last = node_connect_error(&e, a),
            }
        }
        Err(last)
    };
    match tokio::time::timeout(Duration::from_millis(timeout_ms), attempt).await {
        Ok(r) => r,
        Err(_) => Err(format!("Connection timed out after {timeout_ms}ms")),
    }
}

const LOCAL_HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "::1"];

/// `docker exec` arguments for a real credential check (connects back through
/// the published host port so the server actually verifies the password — the
/// official postgres image trusts connections originating inside the container).
pub fn auth_test_args(conn: &DbConnection, container_id: &str) -> Vec<String> {
    if conn.kind == "postgres" {
        let db = if conn.database.is_empty() { "postgres" } else { conn.database.as_str() };
        vec![
            "exec".into(),
            container_id.into(),
            "psql".into(),
            format!(
                "postgresql://{}:{}@host.docker.internal:{}/{db}",
                conn.user,
                encode_uri_component(&conn.password),
                conn.port
            ),
            "-t".into(),
            "-A".into(),
            "-c".into(),
            "SELECT 1".into(),
        ]
    } else {
        let mut a: Vec<String> = vec![
            "exec".into(),
            "-e".into(),
            format!("MYSQL_PWD={}", conn.password),
            container_id.into(),
            "mysql".into(),
            "-hhost.docker.internal".into(),
            "-P".into(),
            conn.port.to_string(),
            format!("-u{}", conn.user),
        ];
        if !conn.database.is_empty() {
            a.push(conn.database.clone());
        }
        a.extend(["-N".into(), "-e".into(), "SELECT 1".into()]);
        a
    }
}

/// `dockerAuthTest(conn)` — `None` when no matching local container exists.
async fn docker_auth_test(conn: &DbConnection) -> Option<ConnectionTestResult> {
    if !LOCAL_HOSTS.contains(&conn.host.as_str()) {
        return None;
    }
    if !get_docker_status().await.running {
        return None;
    }
    let m = list_db_containers()
        .await
        .into_iter()
        .find(|c| c.state == "running" && c.host_port == Some(conn.port) && c.kind == conn.kind)?;
    let start = Instant::now();
    let res = docker_exec(&auth_test_args(conn, &m.id), DEFAULT_TIMEOUT).await;
    let latency_ms = start.elapsed().as_millis() as u64;
    if res.ok() {
        return Some(ConnectionTestResult {
            ok: true,
            method: "auth",
            latency_ms,
            message: format!("Authenticated as {} (via container {})", conn.user, m.name),
            tested_at: now_ms(),
        });
    }
    let line = first_line(or_str(&res.stderr, &res.stdout));
    Some(ConnectionTestResult {
        ok: false,
        method: "auth",
        latency_ms,
        message: if line.is_empty() { "Authentication failed".into() } else { line },
        tested_at: now_ms(),
    })
}

impl DbConnection {
    /// The fields devflow-data's `internal:data.authTest` reads.
    fn as_auth_json(&self) -> Value {
        serde_json::json!({
            "kind": self.kind,
            "host": self.host,
            "port": self.port,
            "user": self.user,
            "password": self.password,
            "database": self.database,
            "sslMode": self.ssl_mode,
            "connectTimeout": self.connect_timeout,
        })
    }
}

/// Map devflow-data's `AuthTestResult` to the Connections page result.
fn auth_result_from(conn: &DbConnection, r: &Value) -> ConnectionTestResult {
    let ok = r.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let latency_ms = r.get("latencyMs").and_then(Value::as_u64).unwrap_or(0);
    let engine = if conn.kind == "postgres" { "PostgreSQL" } else { "MySQL" };
    let message = if ok {
        let version = r.get("version").and_then(Value::as_str).map(first_line).unwrap_or_default();
        let db = if conn.database.is_empty() { String::new() } else { format!(" · database \"{}\"", conn.database) };
        if version.is_empty() {
            format!("Signed in as {}{db}", conn.user)
        } else {
            format!("Signed in as {} — {engine} {version}{db}", conn.user)
        }
    } else {
        let m = r.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let m = if m.is_empty() { "Could not sign in".to_string() } else { m };
        if r.get("authFailed").and_then(Value::as_bool).unwrap_or(false) {
            format!("{m} — check the username and password")
        } else {
            m
        }
    };
    ConnectionTestResult { ok, method: "auth", latency_ms, message, tested_at: now_ms() }
}

/// `max(1000, (connectTimeout || 5) * 1000)`
fn probe_timeout_ms(connect_timeout: f64) -> u64 {
    let secs = if connect_timeout == 0.0 || connect_timeout.is_nan() { 5.0 } else { connect_timeout };
    (secs * 1000.0).max(1000.0) as u64
}

/// `testConnection(conn)`
pub async fn test_connection(conn: &DbConnection) -> ConnectionTestResult {
    let timeout = probe_timeout_ms(conn.connect_timeout);
    let tcp = match tcp_probe(&conn.host, conn.port, timeout).await {
        Ok(ms) => ms,
        Err(e) => {
            return ConnectionTestResult {
                ok: false,
                method: "tcp",
                latency_ms: 0,
                message: format!("TCP {}:{} — {e}", conn.host, conn.port),
                tested_at: now_ms(),
            }
        }
    };
    // port reachable → log in for real, from this machine, the way the project's
    // app will (devflow-data owns the Postgres/MySQL drivers; reached through the
    // registry so this crate does not link them)
    if devflow_core::registry::has_handler("internal:data.authTest") {
        let mut v = conn.as_auth_json();
        if let Some(o) = v.as_object_mut() {
            o.insert("id".into(), Value::String(conn.id.clone()));
        }
        if let Ok(r) = devflow_core::registry::call("internal:data.authTest", vec![v]).await {
            return auth_result_from(conn, &r);
        }
    }
    // fallback: a credential check inside a matching local container
    if let Some(auth) = docker_auth_test(conn).await {
        return auth;
    }
    ConnectionTestResult {
        ok: true,
        method: "tcp",
        latency_ms: tcp,
        message: format!("Port reachable in {tcp}ms (credentials not verified — no matching local Docker container)"),
        tested_at: now_ms(),
    }
}

/// `buildConnectionString(conn, maskPassword = false)`
pub fn build_connection_string(conn: &DbConnection, mask_password: bool) -> String {
    let pw = if mask_password { "****".to_string() } else { encode_uri_component(&conn.password) };
    let user = encode_uri_component(&conn.user);
    let db = if !conn.database.is_empty() {
        conn.database.as_str()
    } else if conn.kind == "postgres" {
        "postgres"
    } else {
        ""
    };
    let mut params = SearchParams::new();
    let has_timeout = conn.connect_timeout != 0.0 && !conn.connect_timeout.is_nan();
    if conn.kind == "postgres" {
        if conn.ssl_mode != "prefer" {
            params.set("sslmode", &conn.ssl_mode);
        }
        if has_timeout {
            params.set("connect_timeout", &js_number(conn.connect_timeout));
        }
    } else {
        if conn.ssl_mode == "require" {
            params.set("ssl", "true");
        }
        if has_timeout {
            params.set("connectTimeout", &js_number(conn.connect_timeout * 1000.0));
        }
    }
    for kv in conn.extra_params.split('&') {
        // `const [k, v] = kv.split('=')` — anything after a second '=' is dropped
        let mut parts = kv.split('=');
        let k = parts.next().unwrap_or("");
        let v = parts.next().unwrap_or("");
        let k = crate::jsutil::js_trim(k);
        if !k.is_empty() {
            params.set(k, v);
        }
    }
    let qs = params.to_query();
    let scheme = if conn.kind == "postgres" { "postgresql" } else { "mysql" };
    let q = if qs.is_empty() { String::new() } else { format!("?{qs}") };
    format!("{scheme}://{user}:{pw}@{}:{}/{db}{q}", conn.host, conn.port)
}

/// `/^[A-Za-z_][A-Za-z0-9_]*$/`
fn is_env_key(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// New env file content with `VAR=…` replaced (first match) or appended, and
/// the previous value when one was replaced. `existing` is `None` when the
/// file does not exist yet.
pub fn upsert_env_line(existing: Option<&str>, var: &str, line: &str) -> (String, Option<String>) {
    let Some(content) = existing else { return (format!("{line}\n"), None) };
    // /^\s*(export\s+)?VAR\s*=(.*)$/m — `^` after \n or \r, `.` stops at any line
    // terminator; a leading `export ` / indentation is kept on the new line
    let re = Regex::new(&format!(r"(?mR)^([ \t]*(?:export[ \t]+)?){}[ \t]*=({JS_DOT}*)", regex::escape(var))).expect("escaped regex");
    if let Some(m) = re.captures(content) {
        let whole = m.get(0).expect("group 0");
        let previous = m[2].to_string();
        // literal replacement (the JS replace() would also expand `$&`-style patterns)
        let next = format!("{}{}{line}{}", &content[..whole.start()], &m[1], &content[whole.end()..]);
        return (next, Some(previous));
    }
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let mut next = content.to_string();
    if !next.is_empty() && !next.ends_with('\n') {
        next.push_str(eol);
    }
    next.push_str(line);
    next.push_str(eol);
    (next, None)
}

/// `applyToProject(conn)` — `Err` on file-system errors (TS threw).
pub fn apply_to_project(conn: &DbConnection) -> Result<ApplyEnvResult, String> {
    let Some(pid) = conn.project_id.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(ApplyEnvResult::fail("Connection is not attached to a project."));
    };
    let Some(project) = store::project(pid) else {
        return Ok(ApplyEnvResult::fail("Attached project no longer exists."));
    };
    if !is_env_key(&conn.env_var_name) {
        return Ok(ApplyEnvResult::fail("Invalid environment variable name."));
    }
    if !Path::new(&project.path).is_dir() {
        return Ok(ApplyEnvResult::fail("The project folder no longer exists."));
    }
    // the file name comes from the renderer: only `.env*` names inside the project root
    let env_file = if conn.env_file.trim().is_empty() { ".env" } else { conn.env_file.trim() };
    let file = match crate::envfiles::env_file_in(&project.path, env_file) {
        Ok(f) => f,
        Err(e) => return Ok(ApplyEnvResult::fail(&format!("{e}: {env_file}"))),
    };
    let line = format!("{}={}", conn.env_var_name, build_connection_string(conn, false));
    let existing = if file.exists() {
        let bytes = std::fs::read(&file).map_err(|e| crate::envfiles::friendly_io_error(&e))?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        None
    };
    let (content, previous) = upsert_env_line(existing.as_deref(), &conn.env_var_name, &line);
    if existing.as_deref() == Some(content.as_str()) {
        // already up to date — nothing to write
        return Ok(ApplyEnvResult { ok: true, file: Some(file.to_string_lossy().into_owned()), previous, error: None });
    }
    crate::envfiles::backup_env_file(&file, pid).map_err(|e| crate::envfiles::friendly_io_error(&e))?;
    std::fs::write(&file, content).map_err(|e| crate::envfiles::friendly_io_error(&e))?;
    activity(
        ActivityLevel::Ok,
        "Connection Applied",
        &format!("{} written to {}/{}", conn.env_var_name, project.name, conn.env_file),
    );
    Ok(ApplyEnvResult { ok: true, file: Some(file.to_string_lossy().into_owned()), previous, error: None })
}

fn broadcast_changed() -> Vec<Value> {
    let all = store::connections();
    emit!("connections:changed", all);
    all
}

pub fn register() {
    handle("connections:list", |_a: Args| async move { Ok(store::connections()) });

    handle("connections:save", |a: Args| async move {
        let conn = a.raw(0).clone();
        if !conn.is_object() {
            return Err("Invalid connection".to_string());
        }
        store::save_connection(conn);
        Ok(broadcast_changed())
    });

    handle("connections:remove", |a: Args| async move {
        let id = a.str(0)?;
        store::remove_connection(&id);
        Ok(broadcast_changed())
    });

    handle("connections:test", |a: Args| async move {
        let conn: DbConnection = a.get(0)?;
        let result = test_connection(&conn).await;
        let saved = store::connections().into_iter().find(|c| c.get("id").and_then(Value::as_str) == Some(conn.id.as_str()));
        if let Some(mut saved) = saved {
            if let Some(o) = saved.as_object_mut() {
                o.insert("lastTest".into(), serde_json::to_value(&result).unwrap_or(Value::Null));
            }
            store::save_connection(saved);
            broadcast_changed();
        }
        Ok(result)
    });

    handle_blocking("connections:apply", |a: Args| {
        let conn: DbConnection = a.get(0)?;
        apply_to_project(&conn)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn conn(v: Value) -> DbConnection {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn postgres_connection_string() {
        let c = conn(json!({
            "id": "1", "kind": "postgres", "host": "localhost", "port": 5432, "database": "",
            "user": "app user", "password": "p@ss/w:rd", "sslMode": "prefer", "connectTimeout": 10,
            "extraParams": "", "envVarName": "DATABASE_URL", "envFile": ".env"
        }));
        assert_eq!(
            build_connection_string(&c, false),
            "postgresql://app%20user:p%40ss%2Fw%3Ard@localhost:5432/postgres?connect_timeout=10"
        );
        assert_eq!(build_connection_string(&c, true), "postgresql://app%20user:****@localhost:5432/postgres?connect_timeout=10");
    }

    #[test]
    fn mysql_connection_string_with_params() {
        let c = conn(json!({
            "kind": "mysql", "host": "db.local", "port": 3307, "database": "shop", "user": "root",
            "password": "pw", "sslMode": "require", "connectTimeout": 5,
            "extraParams": "charset=utf8mb4& timezone =Z&ssl=false&flag&a=b=c&="
        }));
        assert_eq!(
            build_connection_string(&c, false),
            "mysql://root:pw@db.local:3307/shop?ssl=false&connectTimeout=5000&charset=utf8mb4&timezone=Z&flag=&a=b"
        );
        let plain = conn(json!({ "kind": "mysql", "host": "h", "port": 3306, "user": "u", "password": "", "sslMode": "disable" }));
        assert_eq!(build_connection_string(&plain, false), "mysql://u:@h:3306/");
        let pg = conn(json!({ "kind": "postgres", "host": "h", "port": 1, "user": "u", "password": "x", "sslMode": "require" }));
        assert_eq!(build_connection_string(&pg, false), "postgresql://u:x@h:1/postgres?sslmode=require");
    }

    #[test]
    fn env_upsert() {
        // new file
        assert_eq!(upsert_env_line(None, "DATABASE_URL", "DATABASE_URL=x"), ("DATABASE_URL=x\n".into(), None));
        // append, adding the missing newline
        assert_eq!(upsert_env_line(Some("A=1"), "DB", "DB=x"), ("A=1\nDB=x\n".into(), None));
        assert_eq!(upsert_env_line(Some(""), "DB", "DB=x"), ("DB=x\n".into(), None));
        // appending to a CRLF file keeps CRLF
        assert_eq!(upsert_env_line(Some("A=1\r\n"), "DB", "DB=x"), ("A=1\r\nDB=x\r\n".into(), None));
        assert_eq!(upsert_env_line(Some("A=1"), "DB", "DB=x").0, "A=1\nDB=x\n");
        // `export VAR = old` is replaced in place and keeps its `export `
        let (next, prev) = upsert_env_line(Some("# db\nexport DB = old\nB=2\n"), "DB", "DB=new");
        assert_eq!((next.as_str(), prev.as_deref()), ("# db\nexport DB=new\nB=2\n", Some(" old")));
        // replace the first occurrence only, keeping CRLF line endings
        let (next, prev) = upsert_env_line(Some("A=1\r\nDB=old\r\nDB=older\r\n"), "DB", "DB=$&new");
        assert_eq!(next, "A=1\r\nDB=$&new\r\nDB=older\r\n");
        assert_eq!(prev.as_deref(), Some("old"));
        // a prefix match on another key is not a match
        let (next, prev) = upsert_env_line(Some("DB_HOST=x\n"), "DB", "DB=y");
        assert_eq!(next, "DB_HOST=x\nDB=y\n");
        assert_eq!(prev, None);
        // after a lone CR (JS `^` in multiline mode matches there)
        let (next, prev) = upsert_env_line(Some("A=1\rDB=2"), "DB", "DB=3");
        assert_eq!((next.as_str(), prev.as_deref()), ("A=1\rDB=3", Some("2")));
    }

    #[test]
    fn env_key_validation() {
        assert!(is_env_key("DATABASE_URL"));
        assert!(is_env_key("_x1"));
        assert!(!is_env_key("1X"));
        assert!(!is_env_key("A-B"));
        assert!(!is_env_key(""));
    }

    #[test]
    fn auth_args() {
        let pg = conn(json!({ "kind": "postgres", "host": "localhost", "port": 5433, "user": "postgres", "password": "a b" }));
        assert_eq!(
            auth_test_args(&pg, "cid"),
            vec!["exec", "cid", "psql", "postgresql://postgres:a%20b@host.docker.internal:5433/postgres", "-t", "-A", "-c", "SELECT 1"]
        );
        let my = conn(json!({ "kind": "mysql", "host": "127.0.0.1", "port": 3306, "user": "root", "password": "pw", "database": "app" }));
        assert_eq!(
            auth_test_args(&my, "cid"),
            vec!["exec", "-e", "MYSQL_PWD=pw", "cid", "mysql", "-hhost.docker.internal", "-P", "3306", "-uroot", "app", "-N", "-e", "SELECT 1"]
        );
    }

    #[test]
    fn timeouts() {
        assert_eq!(probe_timeout_ms(0.0), 5000);
        assert_eq!(probe_timeout_ms(0.5), 1000);
        assert_eq!(probe_timeout_ms(10.0), 10_000);
    }

    #[tokio::test]
    async fn tcp_probe_reachable_and_refused() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(tcp_probe("127.0.0.1", port, 3000).await.is_ok());
        drop(listener);
        let err = tcp_probe("127.0.0.1", port, 5000).await.unwrap_err();
        assert!(err.starts_with("connect ECONNREFUSED 127.0.0.1:") || err.starts_with("Connection timed out"), "{err}");
    }

    #[test]
    fn test_result_shape() {
        let r = ConnectionTestResult { ok: true, method: "tcp", latency_ms: 3, message: "m".into(), tested_at: 1 };
        assert_eq!(
            serde_json::to_value(r).unwrap(),
            json!({ "ok": true, "method": "tcp", "latencyMs": 3, "message": "m", "testedAt": 1 })
        );
    }
}
