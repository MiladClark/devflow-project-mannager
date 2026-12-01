//! Port of electron/lib/docker.ts + electron/ipc/docker.ts — Docker status,
//! database containers (MySQL/MariaDB/Postgres), databases inside them,
//! container actions, `docker run` for new DB containers, launching Docker Desktop.

use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::types::ActivityLevel;
use devflow_core::{activity, emit, handle, Args, Value};
use devflow_sys::{LogLine, LogStream};
use regex::Regex;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;

use crate::exec::{exec_tool, ExecResult};
use crate::jsutil::{first_line, js_trim, or_str, split_lines};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(30_000);

/// `dockerExec(args, timeoutMs = 30000)`
pub async fn docker_exec(args: &[String], timeout: Duration) -> ExecResult {
    exec_tool("docker", args, timeout, None, &[]).await
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

/// `DockerStatus`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockerStatus {
    pub installed: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// `getDockerStatus()`
pub async fn get_docker_status() -> DockerStatus {
    let res = docker_exec(&strings(&["version", "--format", "{{.Server.Version}}"]), Duration::from_millis(10_000)).await;
    status_from(&res)
}

fn status_from(res: &ExecResult) -> DockerStatus {
    if res.not_found {
        return DockerStatus { installed: false, running: false, version: None };
    }
    let v = js_trim(&res.stdout);
    if res.code == 0 && !v.is_empty() {
        return DockerStatus { installed: true, running: true, version: Some(v.to_string()) };
    }
    // CLI exists but the daemon (Docker Desktop) is not reachable
    DockerStatus { installed: true, running: false, version: None }
}

/// `DbContainer` — also deserialized from the renderer (lenient).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DbContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    /// 'mysql' | 'postgres'
    pub kind: String,
    /// 'running' | 'exited' | 'paused' | 'restarting' | 'created' | 'dead'
    pub state: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_port: Option<u16>,
    pub container_port: u16,
    pub user: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

impl DbContainer {
    fn is_postgres(&self) -> bool {
        self.kind == "postgres"
    }
}

/// `/mysql|mariadb|postgres/i`
fn is_db_image(image: &str) -> bool {
    let l = image.to_lowercase();
    l.contains("mysql") || l.contains("mariadb") || l.contains("postgres")
}

/// `kindOf(image)`
fn kind_of(image: &str) -> &'static str {
    if image.to_lowercase().contains("postgres") {
        "postgres"
    } else {
        "mysql"
    }
}

fn env_value(env: &[String], key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    env.iter().find(|e| e.starts_with(&prefix)).map(|e| e[prefix.len()..].to_string())
}

/// IDs of DB containers from `docker ps -a --no-trunc --format "{{.ID}}\t{{.Image}}"`.
pub fn parse_ps_db_ids(stdout: &str) -> Vec<String> {
    split_lines(stdout)
        .into_iter()
        .filter(|l| !js_trim(l).is_empty())
        .filter_map(|l| {
            let mut parts = l.split('\t');
            let id = parts.next().unwrap_or("");
            let image = parts.next().unwrap_or("");
            is_db_image(image).then(|| id.to_string())
        })
        .collect()
}

fn get<'a>(v: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(v, |cur, k| cur.get(*k)).filter(|v| !v.is_null())
}

fn first_host_port(v: &Value, section: &[&str], port_key: &str) -> Option<Value> {
    let mut p: Vec<&str> = section.to_vec();
    p.push(port_key);
    get(v, &p).and_then(|arr| arr.get(0)).and_then(|b| b.get("HostPort")).filter(|h| !h.is_null()).cloned()
}

/// Map one `docker inspect` entry to a [`DbContainer`].
pub fn container_from_inspect(d: &Value) -> DbContainer {
    let image = get(d, &["Config", "Image"]).and_then(Value::as_str).unwrap_or("").to_string();
    let kind = kind_of(&image);
    let container_port: u16 = if kind == "postgres" { 5432 } else { 3306 };
    let env: Vec<String> = get(d, &["Config", "Env"])
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|e| e.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let port_key = format!("{container_port}/tcp");
    // `a ?? b`: only falls back when the first is missing
    let bound = first_host_port(d, &["NetworkSettings", "Ports"], &port_key)
        .or_else(|| first_host_port(d, &["HostConfig", "PortBindings"], &port_key));
    let host_port = match bound {
        Some(Value::String(s)) if !s.is_empty() => s.trim().parse::<u16>().ok(),
        Some(Value::Number(n)) => n.as_u64().filter(|n| *n > 0).and_then(|n| u16::try_from(n).ok()),
        _ => None,
    };
    let state = get(d, &["State", "Status"]).and_then(Value::as_str).unwrap_or("exited").to_string();
    let running = get(d, &["State", "Running"]).is_some_and(devflow_sys::framework::js_truthy);
    let status = if running {
        let started = get(d, &["State", "StartedAt"]).and_then(Value::as_str).unwrap_or("undefined");
        let head: String = started.chars().take(19).collect();
        format!("Running since {}", head.replacen('T', " ", 1))
    } else {
        state.clone()
    };
    let name = get(d, &["Name"]).and_then(Value::as_str).unwrap_or("");
    let (user, password) = if kind == "postgres" {
        (env_value(&env, "POSTGRES_USER").unwrap_or_else(|| "postgres".into()), env_value(&env, "POSTGRES_PASSWORD"))
    } else {
        ("root".to_string(), env_value(&env, "MYSQL_ROOT_PASSWORD").or_else(|| env_value(&env, "MARIADB_ROOT_PASSWORD")))
    };
    DbContainer {
        id: get(d, &["Id"]).and_then(Value::as_str).unwrap_or("").to_string(),
        name: name.strip_prefix('/').unwrap_or(name).to_string(),
        image,
        kind: kind.to_string(),
        state,
        status,
        host_port,
        container_port,
        user,
        password,
    }
}

/// `listDbContainers()`
pub async fn list_db_containers() -> Vec<DbContainer> {
    let ps = docker_exec(&strings(&["ps", "-a", "--no-trunc", "--format", "{{.ID}}\t{{.Image}}"]), DEFAULT_TIMEOUT).await;
    if !ps.ok() {
        return vec![];
    }
    let ids = parse_ps_db_ids(&ps.stdout);
    if ids.is_empty() {
        return vec![];
    }
    let mut args = vec!["inspect".to_string()];
    args.extend(ids);
    let inspect = docker_exec(&args, DEFAULT_TIMEOUT).await;
    if !inspect.ok() {
        return vec![];
    }
    match serde_json::from_str::<Value>(&inspect.stdout) {
        Ok(Value::Array(details)) => details.iter().map(container_from_inspect).collect(),
        _ => vec![],
    }
}

const SYSTEM_DBS: [&str; 4] = ["information_schema", "mysql", "performance_schema", "sys"];

/// `/^[A-Za-z0-9_][A-Za-z0-9_-]{0,62}$/`
fn db_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_-]{0,62}$").expect("static regex"))
}

/// `/^[A-Za-z0-9][A-Za-z0-9_.-]{0,62}$/`
fn container_name_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,62}$").expect("static regex"))
}

fn mentions_missing_client(stderr: &str) -> bool {
    // /executable file not found|OCI runtime/i
    let l = stderr.to_lowercase();
    l.contains("executable file not found") || l.contains("oci runtime")
}

async fn mysql_query(c: &DbContainer, sql: &str) -> ExecResult {
    let base = vec![
        "exec".to_string(),
        "-e".to_string(),
        format!("MYSQL_PWD={}", c.password.as_deref().unwrap_or("")),
        c.id.clone(),
    ];
    let with_client = |client: &str| {
        let mut a = base.clone();
        a.extend([client.to_string(), format!("-u{}", c.user), "-N".into(), "-e".into(), sql.to_string()]);
        a
    };
    // mariadb images are deprecating the `mysql` client name; try both
    let mut res = docker_exec(&with_client("mysql"), DEFAULT_TIMEOUT).await;
    if !res.ok() && mentions_missing_client(&res.stderr) {
        res = docker_exec(&with_client("mariadb"), DEFAULT_TIMEOUT).await;
    }
    res
}

async fn pg_query(c: &DbContainer, sql: &str) -> ExecResult {
    let args = strings(&["exec", c.id.as_str(), "psql", "-U", c.user.as_str(), "-t", "-A", "-c", sql]);
    docker_exec(&args, DEFAULT_TIMEOUT).await
}

/// `{ ok, databases?, error? }`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DbListResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub databases: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `{ ok, error? }`
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OkResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl OkResult {
    pub fn success() -> Self {
        Self { ok: true, error: None }
    }
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()) }
    }
}

/// `(res.stderr || res.stdout).trim().split(/\r?\n/)[0] || fallback`
pub fn error_line(res: &ExecResult, fallback: &str) -> String {
    let l = first_line(or_str(&res.stderr, &res.stdout));
    if l.is_empty() {
        fallback.to_string()
    } else {
        l
    }
}

/// Database names from `SHOW DATABASES` / `SELECT datname …` output (system DBs removed).
pub fn parse_database_list(stdout: &str) -> Vec<String> {
    split_lines(stdout)
        .into_iter()
        .map(js_trim)
        .filter(|l| !l.is_empty() && !SYSTEM_DBS.contains(l))
        .map(str::to_string)
        .collect()
}

/// `listDatabases(container)`
pub async fn list_databases(c: &DbContainer) -> DbListResult {
    let res = if c.is_postgres() {
        pg_query(c, "SELECT datname FROM pg_database WHERE datistemplate = false ORDER BY datname").await
    } else {
        mysql_query(c, "SHOW DATABASES").await
    };
    if !res.ok() {
        return DbListResult { ok: false, databases: None, error: Some(error_line(&res, "Query failed")) };
    }
    DbListResult { ok: true, databases: Some(parse_database_list(&res.stdout)), error: None }
}

/// `createDatabase(container, name)`
pub async fn create_database(c: &DbContainer, name: &str) -> OkResult {
    if !db_name_re().is_match(name) {
        return OkResult::fail("Invalid database name. Use letters, numbers, dashes and underscores.");
    }
    let res = if c.is_postgres() {
        pg_query(c, &format!("CREATE DATABASE \"{name}\"")).await
    } else {
        mysql_query(c, &format!("CREATE DATABASE `{name}`")).await
    };
    if !res.ok() {
        return OkResult::fail(error_line(&res, "Create failed"));
    }
    OkResult::success()
}

/// `containerAction(id, action)`
pub async fn container_action(id: &str, action: &str) -> OkResult {
    let res = docker_exec(&strings(&[action, id]), Duration::from_millis(60_000)).await;
    if res.ok() {
        OkResult::success()
    } else {
        let e = js_trim(&res.stderr);
        OkResult::fail(if e.is_empty() { format!("docker {action} failed") } else { e.to_string() })
    }
}

fn log(text: &str, stream: LogStream) {
    emit!("docker:log", LogLine::now(stream, text));
}

/// `CreateDbContainerOptions`
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateDbContainerOptions {
    pub kind: String,
    pub name: String,
    pub host_port: u16,
    pub password: String,
}

/// `docker run …` arguments + image for a new DB container.
pub fn run_args(opts: &CreateDbContainerOptions) -> (Vec<String>, &'static str, u16) {
    let pg = opts.kind == "postgres";
    let image = if pg { "postgres:16" } else { "mysql:8.4" };
    let port = if pg { 5432 } else { 3306 };
    let env = if pg { format!("POSTGRES_PASSWORD={}", opts.password) } else { format!("MYSQL_ROOT_PASSWORD={}", opts.password) };
    let args = vec![
        "run".into(),
        "-d".into(),
        "--name".into(),
        opts.name.clone(),
        "-e".into(),
        env,
        "-p".into(),
        format!("{}:{port}", opts.host_port),
        image.into(),
    ];
    (args, image, port)
}

/// Read a child pipe in chunks, emitting each (trimmed) chunk as a log line.
async fn pump<R: tokio::io::AsyncRead + Unpin>(mut r: R, stream: LogStream, keep: bool) -> String {
    let mut buf = vec![0u8; 8192];
    let mut all = String::new();
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let chunk = String::from_utf8_lossy(&buf[..n]).into_owned();
                log(js_trim(&chunk), stream);
                if keep {
                    all.push_str(&chunk);
                }
            }
        }
    }
    all
}

/// `createContainer(opts)` — streams `docker run` output as `docker:log`.
pub async fn create_container(opts: &CreateDbContainerOptions) -> OkResult {
    if !container_name_re().is_match(&opts.name) {
        return OkResult::fail("Invalid container name.");
    }
    if opts.password.is_empty() {
        return OkResult::fail("A root password is required.");
    }
    let (args, image, port) = run_args(opts);
    log(&format!("$ docker run -d --name {} -p {}:{port} {image}", opts.name, opts.host_port), LogStream::Sys);
    log("Pulling the image on first use can take a few minutes...", LogStream::Sys);

    let (exe, path) = crate::exec::resolve("docker").await;
    let Some(exe) = exe else { return OkResult::fail("spawn docker ENOENT") };
    let mut cmd = devflow_core::proc::command(&exe);
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    if !path.is_empty() {
        cmd.env("PATH", path);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return OkResult::fail(e.to_string()),
    };
    let out = child.stdout.take();
    let err = child.stderr.take();
    let (_, stderr) = tokio::join!(
        async {
            if let Some(o) = out {
                pump(o, LogStream::Out, false).await;
            }
        },
        async {
            match err {
                Some(e) => pump(e, LogStream::Err, true).await,
                None => String::new(),
            }
        }
    );
    let code = child.wait().await.ok().and_then(|s| s.code());
    if code == Some(0) {
        log("Container created.", LogStream::Sys);
        activity(
            ActivityLevel::Ok,
            "Database Container Created",
            &format!("{} ({image}) on port {}", opts.name, opts.host_port),
        );
        return OkResult::success();
    }
    let last = split_lines(js_trim(&stderr)).last().copied().unwrap_or("").to_string();
    let code_s = code.map(|c| c.to_string()).unwrap_or_else(|| "null".into());
    OkResult::fail(if last.is_empty() { format!("docker run exited with code {code_s}") } else { last })
}

const DOCKER_DESKTOP_PATHS: [&str; 2] = [
    r"C:\Program Files\Docker\Docker\Docker Desktop.exe",
    r"C:\Program Files (x86)\Docker\Docker\Docker Desktop.exe",
];

/// `launchDockerDesktop()` — start Docker Desktop detached from us.
pub fn launch_docker_desktop() -> OkResult {
    let Some(exe) = DOCKER_DESKTOP_PATHS.iter().find(|p| Path::new(p).exists()) else {
        return OkResult::fail("Docker Desktop was not found in its usual install location.");
    };
    let mut c = devflow_core::proc::std_command(exe);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        c.creation_flags(devflow_core::proc::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    // Child is dropped without waiting: Docker Desktop keeps running independently
    match c.spawn() {
        Ok(_) => OkResult::success(),
        Err(e) => OkResult::fail(e.to_string()),
    }
}

fn action_title(action: &str) -> &'static str {
    match action {
        "start" => "Container Started",
        "stop" => "Container Stopped",
        _ => "Container Restarted",
    }
}

pub fn register() {
    handle("docker:status", |_a: Args| async move { Ok(get_docker_status().await) });
    handle("docker:containers", |_a: Args| async move { Ok(list_db_containers().await) });

    handle("docker:listDatabases", |a: Args| async move {
        let c: DbContainer = a.get(0)?;
        Ok(list_databases(&c).await)
    });

    handle("docker:createDatabase", |a: Args| async move {
        let c: DbContainer = a.get(0)?;
        let name = a.opt_str(1).unwrap_or_default();
        let res = create_database(&c, &name).await;
        if res.ok {
            activity(ActivityLevel::Ok, "Database Created", &format!("{name} in {}", c.name));
        }
        Ok(res)
    });

    handle("docker:containerAction", |a: Args| async move {
        let id = a.str(0)?;
        let action = a.str(1)?;
        // the renderer only sends these; never pass arbitrary docker subcommands through
        if !matches!(action.as_str(), "start" | "stop" | "restart") {
            return Ok(OkResult::fail(format!("docker {action} failed")));
        }
        let res = container_action(&id, &action).await;
        let c = list_db_containers().await.into_iter().find(|x| x.id == id);
        if res.ok {
            let label = c.map(|c| c.name).unwrap_or_else(|| id.chars().take(12).collect());
            activity(ActivityLevel::Info, action_title(&action), &label);
        }
        Ok(res)
    });

    handle("docker:createContainer", |a: Args| async move {
        let opts: CreateDbContainerOptions = a.get(0)?;
        Ok(create_container(&opts).await)
    });

    handle("docker:launch", |_a: Args| async move { Ok(launch_docker_desktop()) });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn status_mapping() {
        let nf = ExecResult { code: -1, not_found: true, ..Default::default() };
        assert_eq!(status_from(&nf), DockerStatus { installed: false, running: false, version: None });
        let up = ExecResult { code: 0, stdout: "27.3.1\r\n".into(), ..Default::default() };
        assert_eq!(
            serde_json::to_value(status_from(&up)).unwrap(),
            json!({ "installed": true, "running": true, "version": "27.3.1" })
        );
        let down = ExecResult { code: 1, stderr: "error during connect".into(), ..Default::default() };
        assert_eq!(serde_json::to_value(status_from(&down)).unwrap(), json!({ "installed": true, "running": false }));
    }

    #[test]
    fn ps_output_filters_db_images() {
        let out = "abc123\tpostgres:16\r\ndef456\tnginx:latest\n\nghi789\tMariaDB:11\njkl\tbitnami/mysql\nmno\n";
        assert_eq!(parse_ps_db_ids(out), vec!["abc123", "ghi789", "jkl"]);
    }

    #[test]
    fn inspect_running_postgres() {
        let d = json!({
            "Id": "abc123",
            "Name": "/pg-dev",
            "Config": { "Image": "postgres:16", "Env": ["POSTGRES_USER=app", "POSTGRES_PASSWORD=s3cr=t", "PATH=/usr/bin"] },
            "State": { "Status": "running", "Running": true, "StartedAt": "2024-05-01T10:20:30.123456789Z" },
            "NetworkSettings": { "Ports": { "5432/tcp": [{ "HostIp": "0.0.0.0", "HostPort": "5433" }] } },
            "HostConfig": { "PortBindings": { "5432/tcp": [{ "HostPort": "9999" }] } }
        });
        let c = container_from_inspect(&d);
        assert_eq!(c.id, "abc123");
        assert_eq!(c.name, "pg-dev");
        assert_eq!(c.kind, "postgres");
        assert_eq!(c.state, "running");
        assert_eq!(c.status, "Running since 2024-05-01 10:20:30");
        assert_eq!(c.host_port, Some(5433));
        assert_eq!(c.container_port, 5432);
        assert_eq!(c.user, "app");
        assert_eq!(c.password.as_deref(), Some("s3cr=t"));
    }

    #[test]
    fn inspect_stopped_mariadb_uses_port_bindings() {
        let d = json!({
            "Id": "x1",
            "Name": "/maria",
            "Config": { "Image": "mariadb:11", "Env": ["MARIADB_ROOT_PASSWORD=pw"] },
            "State": { "Status": "exited", "Running": false },
            "NetworkSettings": { "Ports": {} },
            "HostConfig": { "PortBindings": { "3306/tcp": [{ "HostIp": "", "HostPort": "3307" }] } }
        });
        let c = container_from_inspect(&d);
        assert_eq!(c.kind, "mysql");
        assert_eq!(c.status, "exited");
        assert_eq!(c.host_port, Some(3307));
        assert_eq!(c.user, "root");
        assert_eq!(c.password.as_deref(), Some("pw"));

        // empty HostPort in NetworkSettings does NOT fall back (`??` semantics)
        let d2 = json!({
            "Config": { "Image": "mysql:8" },
            "NetworkSettings": { "Ports": { "3306/tcp": [{ "HostPort": "" }] } },
            "HostConfig": { "PortBindings": { "3306/tcp": [{ "HostPort": "3308" }] } }
        });
        let c2 = container_from_inspect(&d2);
        assert_eq!(c2.host_port, None);
        assert_eq!(c2.state, "exited");
        let v = serde_json::to_value(&c2).unwrap();
        assert!(v.get("hostPort").is_none());
        assert!(v.get("password").is_none());
    }

    #[test]
    fn database_list_and_errors() {
        let out = "information_schema\r\napp\r\nmysql\r\n performance_schema\r\nshop\r\nsys\r\n\r\n";
        assert_eq!(parse_database_list(out), vec!["app", "shop"]);
        let res = ExecResult { code: 1, stderr: "\nERROR 1045 (28000): Access denied\nmore".into(), ..Default::default() };
        assert_eq!(error_line(&res, "Query failed"), "ERROR 1045 (28000): Access denied");
        let empty = ExecResult { code: 1, ..Default::default() };
        assert_eq!(error_line(&empty, "Query failed"), "Query failed");
        let out_only = ExecResult { code: 1, stdout: "psql: oops".into(), ..Default::default() };
        assert_eq!(error_line(&out_only, "x"), "psql: oops");
    }

    #[test]
    fn name_validation_and_run_args() {
        assert!(db_name_re().is_match("my_db-1"));
        assert!(!db_name_re().is_match("-x"));
        assert!(!db_name_re().is_match("a;drop"));
        assert!(container_name_re().is_match("pg.dev_1"));
        assert!(!container_name_re().is_match("_pg"));
        let opts = CreateDbContainerOptions { kind: "postgres".into(), name: "pg".into(), host_port: 5433, password: "pw".into() };
        let (args, image, port) = run_args(&opts);
        assert_eq!(image, "postgres:16");
        assert_eq!(port, 5432);
        assert_eq!(args, strings(&["run", "-d", "--name", "pg", "-e", "POSTGRES_PASSWORD=pw", "-p", "5433:5432", "postgres:16"]));
        let my = CreateDbContainerOptions { kind: "mysql".into(), ..opts };
        assert_eq!(run_args(&my).0[5], "MYSQL_ROOT_PASSWORD=pw");
        assert!(mentions_missing_client("OCI runtime exec failed: exec: \"mysql\": executable file not found in $PATH"));
    }
}
