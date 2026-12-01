//! Source discovery: Docker database containers, local Windows database
//! services, saved connections and SQLite files (inside DevFlow projects or
//! added by the user). Results are cached; `rescan` refreshes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::{proc, store, Value};
use parking_lot::RwLock;
use regex::Regex;
use sha1::{Digest, Sha1};

use crate::model::{DataSource, DbEngine, SourceOrigin, SourceStatus};
use crate::secret;

/// A discovered source plus the private details needed to connect.
#[derive(Clone, Default)]
pub struct SourceEntry {
    pub ds: Option<DataSource>,
    /// password known from the container env / connection / service config
    pub secret: Option<String>,
    /// container env var that holds the password (docker shells reference it)
    pub secret_env: Option<String>,
    /// container env var that holds the user name
    pub user_env: Option<String>,
    /// saved connection: 'disable' | 'prefer' | 'require'
    pub ssl_mode: Option<String>,
    pub connect_timeout_ms: Option<u64>,
    /// local service: folder of the server binary (client lookup)
    pub bin_dir: Option<PathBuf>,
    /// docker: port inside the container
    pub container_port: Option<u16>,
    /// server accepts connections without a password (pg trust, redis/mongo without auth)
    pub no_auth: bool,
    /// lives on a remote host (reached through an SSH tunnel)
    pub remote: Option<crate::remote::RemoteInfo>,
}

impl SourceEntry {
    pub fn ds(&self) -> &DataSource {
        self.ds.as_ref().expect("source entry without data source")
    }
}

// ------------------------------------------------------------------ cache

fn cache() -> &'static RwLock<Option<Vec<SourceEntry>>> {
    static C: OnceLock<RwLock<Option<Vec<SourceEntry>>>> = OnceLock::new();
    C.get_or_init(|| RwLock::new(None))
}

fn scan_lock() -> &'static tokio::sync::Mutex<()> {
    static L: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    L.get_or_init(|| tokio::sync::Mutex::new(()))
}

/// Cached list (scans on first use).
pub async fn list(force: bool) -> Vec<DataSource> {
    if !force {
        if let Some(v) = cache().read().as_ref() {
            return v.iter().map(|e| decorate(e.ds().clone())).collect();
        }
    }
    rescan().await.into_iter().map(|e| e.ds().clone()).collect()
}

/// A finished scan may be handed to a caller only if it STARTED after that
/// caller arrived — a scan already running when the caller arrived began
/// before the caller's own change (e.g. an added SQLite file) and would return
/// a stale list.
fn may_reuse(last_done_scan_started: u64, scans_started_when_arrived: u64) -> bool {
    last_done_scan_started > scans_started_when_arrived
}

/// Full discovery; concurrent callers share one scan.
pub async fn rescan() -> Vec<SourceEntry> {
    use std::sync::atomic::{AtomicU64, Ordering};
    /// number of scans started so far (incremented under the scan lock)
    static STARTED: AtomicU64 = AtomicU64::new(0);
    /// `STARTED` value of the most recent finished scan
    static DONE: AtomicU64 = AtomicU64::new(0);
    let arrived = STARTED.load(Ordering::SeqCst);
    let guard = scan_lock().lock().await;
    // a scan that began after we arrived finished while we waited → reuse it
    if may_reuse(DONE.load(Ordering::SeqCst), arrived) {
        if let Some(v) = cache().read().clone() {
            drop(guard);
            return v
                .into_iter()
                .map(|mut e| {
                    e.ds = Some(decorate(e.ds().clone()));
                    e
                })
                .collect();
        }
    }
    let this_scan = STARTED.fetch_add(1, Ordering::SeqCst) + 1;
    let (docker, services, conns, files, remote) =
        tokio::join!(scan_docker(), scan_services(), scan_connections(), scan_sqlite_files(), crate::remote::scan());
    let mut all: Vec<SourceEntry> = Vec::new();
    all.extend(docker);
    all.extend(services);
    all.extend(conns);
    all.extend(files);
    all.extend(remote);
    for e in all.iter_mut() {
        let ds = decorate(e.ds().clone());
        e.ds = Some(ds);
    }
    *cache().write() = Some(all.clone());
    DONE.store(this_scan, Ordering::SeqCst);
    drop(guard);
    all
}

#[cfg(test)]
mod rescan_reuse_tests {
    use super::may_reuse;

    #[test]
    fn only_scans_started_after_arrival_are_reused() {
        // a scan was running when we arrived (started = 1, we saw 1): it began
        // before our change → must NOT be reused, even once it finishes
        assert!(!may_reuse(1, 1));
        // nothing finished since we arrived
        assert!(!may_reuse(0, 1));
        // another waiter's scan started after we arrived (2 > 1) and finished → reuse
        assert!(may_reuse(2, 1));
    }
}

/// Look a source up (rescans once when unknown).
pub async fn get(id: &str) -> Option<SourceEntry> {
    let hit = cache().read().as_ref().and_then(|v| v.iter().find(|e| e.ds().id == id).cloned());
    if let Some(mut e) = hit {
        e.ds = Some(decorate(e.ds().clone()));
        return Some(e);
    }
    rescan().await.into_iter().find(|e| e.ds().id == id)
}

/// Apply persisted flags (read-only, remembered password) to a source.
pub fn decorate(mut ds: DataSource) -> DataSource {
    // user flag, or a read-only remote host
    ds.read_only = secret::read_only(&ds.id) || crate::remote::host_read_only(&ds.id);
    if ds.host_id.is_some() && ds.read_only {
        ds.can_start = false;
    }
    if secret::has_remembered_password(&ds.id) {
        ds.has_password = true;
    }
    ds
}

/// Patch a cached entry (status after start, has_password after forget…).
pub fn update_cached(id: &str, f: impl FnOnce(&mut SourceEntry)) {
    if let Some(v) = cache().write().as_mut() {
        if let Some(e) = v.iter_mut().find(|e| e.ds().id == id) {
            f(e);
        }
    }
}

/// Insert or replace a cached entry.
pub fn upsert_cached(e: SourceEntry) {
    let mut g = cache().write();
    let v = g.get_or_insert_with(Vec::new);
    if let Some(slot) = v.iter_mut().find(|x| x.ds().id == e.ds().id) {
        *slot = e;
    } else {
        v.push(e);
    }
}

// ------------------------------------------------------------------ helpers

/// Lower-case, backslashes, no trailing separator; WSL `/mnt/c/x` → `c:\x`.
pub fn norm_path(p: &str) -> String {
    let mut s = p.trim().to_string();
    if let Some(rest) = s.strip_prefix("/mnt/") {
        let mut it = rest.splitn(2, '/');
        if let (Some(drive), tail) = (it.next(), it.next()) {
            if drive.len() == 1 && drive.chars().all(|c| c.is_ascii_alphabetic()) {
                s = format!("{drive}:\\{}", tail.unwrap_or(""));
            }
        }
    }
    let s = s.replace('/', "\\").to_lowercase();
    let s = s.strip_prefix("\\\\?\\").map(str::to_string).unwrap_or(s);
    s.trim_end_matches('\\').to_string()
}

pub fn is_under(child: &str, parent: &str) -> bool {
    let c = norm_path(child);
    let p = norm_path(parent);
    !p.is_empty() && (c == p || c.starts_with(&format!("{p}\\")))
}

pub fn file_source_id(path: &str) -> String {
    let mut h = Sha1::new();
    h.update(norm_path(path).as_bytes());
    format!("file:{}", hex::encode(h.finalize()))
}

fn projects_containing(path: &str) -> Vec<String> {
    store::projects().into_iter().filter(|p| is_under(path, &p.path)).map(|p| p.id).collect()
}

fn version_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[0-9]+\.[0-9]+(?:\.[0-9]+)?").expect("static regex"))
}

/// Docker CLI on the refreshed PATH (no console window).
pub async fn docker(args: &[&str], timeout: Duration) -> Option<proc::Output> {
    let (exe, path) = tokio::task::spawn_blocking(|| (devflow_sys::env::which("docker"), devflow_sys::env::detect_path()))
        .await
        .ok()?;
    let exe = exe?;
    let mut c = proc::command(&exe);
    c.args(args);
    if !path.is_empty() {
        c.env("PATH", path);
    }
    Some(proc::output(c, timeout).await)
}

// ------------------------------------------------------------------ docker

/// Recognise a database server image (not admin UIs, exporters, proxies…).
pub fn engine_from_image(image: &str) -> Option<DbEngine> {
    let lower = image.trim().to_lowercase();
    let no_digest = lower.split('@').next().unwrap_or("");
    // strip the tag: a ':' after the last '/'
    let path = match (no_digest.rfind(':'), no_digest.rfind('/')) {
        (Some(c), Some(s)) if c > s => &no_digest[..c],
        (Some(c), None) => &no_digest[..c],
        _ => no_digest,
    };
    let last = path.rsplit('/').next().unwrap_or("");
    const DENY: [&str; 19] = [
        "express", "insight", "commander", "exporter", "admin", "adminer", "proxy", "bouncer", "router", "sentinel",
        "operator", "backup", "tools", "client", "-ui", "web", "gui", "studio", "migrat",
    ];
    if last.is_empty() || DENY.iter().any(|d| last.contains(d)) {
        return None;
    }
    if last.starts_with("postgres") || last == "postgis" || last.starts_with("timescaledb") || last == "pgvector" {
        return Some(DbEngine::Postgres);
    }
    if last.starts_with("mariadb") {
        return Some(DbEngine::Mariadb);
    }
    if last.starts_with("mysql") || last.starts_with("percona") {
        return Some(DbEngine::Mysql);
    }
    if last == "mongo" || last.starts_with("mongodb") {
        return Some(DbEngine::Mongodb);
    }
    if last.starts_with("redis") || last.starts_with("valkey") || last == "keydb" || last.starts_with("dragonfly") {
        return Some(DbEngine::Redis);
    }
    None
}

/// Credentials a container was configured with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnvCreds {
    pub user: Option<String>,
    pub password: Option<String>,
    pub password_env: Option<String>,
    pub user_env: Option<String>,
    pub database: Option<String>,
    pub no_auth: bool,
}

fn env_nonempty<'a>(env: &'a HashMap<String, String>, k: &str) -> Option<&'a String> {
    env.get(k).filter(|v| !v.is_empty())
}

fn truthy(v: Option<&String>) -> bool {
    v.is_some_and(|v| !v.is_empty() && !matches!(v.to_ascii_lowercase().as_str(), "0" | "no" | "false"))
}

/// Shell-like split (whitespace, single/double quotes).
pub fn shell_split(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut quote: Option<char> = None;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' && matches!(chars.peek(), Some('"') | Some('\\') | Some('$')) => {
                cur.push(chars.next().unwrap_or_default());
            }
            Some(_) => cur.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                has = true;
            }
            None if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            None if c == '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            None => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// `$NAME`, `${NAME}`, `${NAME:-default}` → (value, env name).
fn resolve_env_ref(token: &str, env: &HashMap<String, String>) -> (Option<String>, Option<String>) {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"^\$\{?([A-Za-z_][A-Za-z0-9_]*)(?::?-([^}]*))?\}?$").expect("static regex"));
    if let Some(c) = re.captures(token) {
        let name = c[1].to_string();
        let val = env.get(&name).cloned().or_else(|| c.get(2).map(|m| m.as_str().to_string()));
        return (val, Some(name));
    }
    (Some(token.to_string()), None)
}

/// `--requirepass <pw>` in command tokens (each element may itself be a shell line).
pub fn redis_password(cmd: &[String], env: &HashMap<String, String>) -> (Option<String>, Option<String>) {
    // exec-form argv first: elements are already single arguments (spaces included)
    for (i, t) in cmd.iter().enumerate() {
        if let Some(v) = t.strip_prefix("--requirepass=") {
            return resolve_env_ref(v, env);
        }
        if t == "--requirepass" {
            if let Some(v) = cmd.get(i + 1) {
                return resolve_env_ref(v, env);
            }
        }
    }
    // shell-form (`sh -c "redis-server --requirepass …"`) and REDIS_ARGS
    let mut toks: Vec<String> = Vec::new();
    for c in cmd.iter().filter(|c| c.contains(char::is_whitespace)) {
        toks.extend(shell_split(c));
    }
    if let Some(args) = env.get("REDIS_ARGS") {
        toks.extend(shell_split(args));
    }
    for (i, t) in toks.iter().enumerate() {
        if let Some(v) = t.strip_prefix("--requirepass=") {
            return resolve_env_ref(v, env);
        }
        if t == "--requirepass" {
            if let Some(v) = toks.get(i + 1) {
                return resolve_env_ref(v, env);
            }
        }
    }
    if let Some(p) = env_nonempty(env, "REDIS_PASSWORD") {
        return (Some(p.clone()), Some("REDIS_PASSWORD".into()));
    }
    (None, None)
}

pub fn creds_from_env(engine: DbEngine, env: &HashMap<String, String>, cmd: &[String]) -> EnvCreds {
    let pick = |keys: &[&str]| -> Option<(String, String)> {
        keys.iter().find_map(|k| env_nonempty(env, k).map(|v| (k.to_string(), v.clone())))
    };
    match engine {
        DbEngine::Postgres => {
            let (user_env, user) = match pick(&["POSTGRES_USER", "POSTGRESQL_USERNAME"]) {
                Some((k, v)) => (Some(k), v),
                None => (None, "postgres".to_string()),
            };
            let mut keys = vec!["POSTGRES_PASSWORD", "POSTGRESQL_PASSWORD"];
            if user == "postgres" {
                keys.push("POSTGRESQL_POSTGRES_PASSWORD");
            }
            let pw = pick(&keys);
            let database = pick(&["POSTGRES_DB", "POSTGRESQL_DATABASE"]).map(|x| x.1).unwrap_or_else(|| user.clone());
            let trust = env.get("POSTGRES_HOST_AUTH_METHOD").is_some_and(|m| m == "trust") || truthy(env.get("ALLOW_EMPTY_PASSWORD"));
            EnvCreds {
                user: Some(user),
                password_env: pw.as_ref().map(|p| p.0.clone()),
                password: pw.map(|p| p.1),
                user_env,
                database: Some(database),
                no_auth: trust,
            }
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            let database = pick(&["MYSQL_DATABASE", "MARIADB_DATABASE"]).map(|x| x.1);
            if let Some((k, v)) = pick(&["MYSQL_ROOT_PASSWORD", "MARIADB_ROOT_PASSWORD"]) {
                return EnvCreds { user: Some("root".into()), password: Some(v), password_env: Some(k), user_env: None, database, no_auth: false };
            }
            if let (Some((uk, u)), Some((pk, p))) = (pick(&["MYSQL_USER", "MARIADB_USER"]), pick(&["MYSQL_PASSWORD", "MARIADB_PASSWORD"])) {
                return EnvCreds { user: Some(u), password: Some(p), password_env: Some(pk), user_env: Some(uk), database, no_auth: false };
            }
            let empty_ok = ["MYSQL_ALLOW_EMPTY_PASSWORD", "MARIADB_ALLOW_EMPTY_ROOT_PASSWORD", "MARIADB_ALLOW_EMPTY_PASSWORD", "ALLOW_EMPTY_PASSWORD"]
                .iter()
                .any(|k| truthy(env.get(*k)));
            if empty_ok {
                return EnvCreds { user: Some("root".into()), password: Some(String::new()), password_env: None, user_env: None, database, no_auth: true };
            }
            EnvCreds { user: Some("root".into()), database, ..Default::default() }
        }
        DbEngine::Mongodb => {
            let database = pick(&["MONGO_INITDB_DATABASE", "MONGODB_DATABASE"]).map(|x| x.1);
            if let Some((pk, p)) = pick(&["MONGO_INITDB_ROOT_PASSWORD"]) {
                let u = pick(&["MONGO_INITDB_ROOT_USERNAME"]);
                return EnvCreds {
                    user: u.as_ref().map(|x| x.1.clone()),
                    user_env: u.map(|x| x.0),
                    password: Some(p),
                    password_env: Some(pk),
                    database,
                    no_auth: false,
                };
            }
            if let Some((pk, p)) = pick(&["MONGODB_ROOT_PASSWORD"]) {
                let u = pick(&["MONGODB_ROOT_USER"]);
                return EnvCreds {
                    user: Some(u.as_ref().map(|x| x.1.clone()).unwrap_or_else(|| "root".into())),
                    user_env: u.map(|x| x.0),
                    password: Some(p),
                    password_env: Some(pk),
                    database,
                    no_auth: false,
                };
            }
            EnvCreds { database, no_auth: true, ..Default::default() }
        }
        DbEngine::Redis => {
            let (password, password_env) = redis_password(cmd, env);
            let no_auth = password.is_none();
            EnvCreds { user: None, password, password_env, user_env: None, database: None, no_auth }
        }
        DbEngine::Sqlite => EnvCreds::default(),
    }
}

/// `(host, hostPort)` published for `container_port` (or the only published TCP port).
pub fn published_port(inspect: &Value, container_port: u16) -> (Option<String>, Option<u16>, Option<u16>) {
    let sections = [
        inspect.pointer("/NetworkSettings/Ports"),
        inspect.pointer("/HostConfig/PortBindings"),
    ];
    for sec in sections.into_iter().flatten() {
        let Some(map) = sec.as_object() else { continue };
        let key = format!("{container_port}/tcp");
        let chosen = map.get(&key).map(|b| (container_port, b)).or_else(|| {
            let tcp: Vec<(u16, &Value)> = map
                .iter()
                .filter(|(k, b)| k.ends_with("/tcp") && b.as_array().is_some_and(|a| !a.is_empty()))
                .filter_map(|(k, b)| k.trim_end_matches("/tcp").parse::<u16>().ok().map(|p| (p, b)))
                .collect();
            (tcp.len() == 1).then(|| tcp[0])
        });
        let Some((cport, bindings)) = chosen else { continue };
        let Some(arr) = bindings.as_array() else { continue };
        // prefer an IPv4 binding
        let mut best: Option<(String, u16)> = None;
        for b in arr {
            let hp = b.get("HostPort").and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())));
            let Some(port) = hp.and_then(|s| s.trim().parse::<u16>().ok()).filter(|p| *p > 0) else { continue };
            let ip = b.get("HostIp").and_then(Value::as_str).unwrap_or("");
            let host = match ip {
                "" | "0.0.0.0" | "::" | "[::]" => "127.0.0.1".to_string(),
                "::1" => "::1".to_string(),
                other => other.to_string(),
            };
            let v4 = !host.contains(':');
            if best.is_none() || v4 {
                best = Some((host, port));
                if v4 {
                    break;
                }
            }
        }
        if let Some((h, p)) = best {
            return (Some(h), Some(p), Some(cport));
        }
        return (None, None, Some(cport));
    }
    (None, None, Some(container_port))
}

fn env_map(inspect: &Value) -> HashMap<String, String> {
    inspect
        .pointer("/Config/Env")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .filter_map(|e| e.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

fn str_array(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        Some(Value::String(s)) => vec![s.clone()],
        _ => vec![],
    }
}

/// Version from the official images' env (PG_VERSION, MYSQL_VERSION…) or the tag.
pub fn image_version(engine: DbEngine, env: &HashMap<String, String>, image: &str) -> Option<String> {
    let key = match engine {
        DbEngine::Postgres => "PG_VERSION",
        DbEngine::Mysql => "MYSQL_VERSION",
        DbEngine::Mariadb => "MARIADB_VERSION",
        DbEngine::Mongodb => "MONGO_VERSION",
        DbEngine::Redis => "REDIS_VERSION",
        DbEngine::Sqlite => return None,
    };
    if let Some(v) = env.get(key).and_then(|v| version_re().find(v)) {
        return Some(v.as_str().to_string());
    }
    let tag = image.split('@').next()?.rsplit_once(':').map(|x| x.1)?;
    if tag.contains('/') {
        return None;
    }
    if tag.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return Some(tag.split('-').next().unwrap_or(tag).to_string());
    }
    None
}

/// Map one `docker inspect` entry to a source (None when not a DB image).
pub fn entry_from_inspect(d: &Value, project_paths: &[(String, String)]) -> Option<SourceEntry> {
    let image = d.pointer("/Config/Image").and_then(Value::as_str).unwrap_or("").to_string();
    let engine = engine_from_image(&image)?;
    let name = d.get("Name").and_then(Value::as_str).unwrap_or("").trim_start_matches('/').to_string();
    if name.is_empty() {
        return None;
    }
    let env = env_map(d);
    let mut cmd = str_array(d.pointer("/Config/Entrypoint"));
    cmd.extend(str_array(d.pointer("/Config/Cmd")));
    let creds = creds_from_env(engine, &env, &cmd);
    let (host, port, cport) = published_port(d, engine.default_port().unwrap_or(0));
    let running = d.pointer("/State/Running").and_then(Value::as_bool).unwrap_or(false);
    let paused = d.pointer("/State/Paused").and_then(Value::as_bool).unwrap_or(false);
    let state = d.pointer("/State/Status").and_then(Value::as_str).unwrap_or("");
    let status = if running && !paused { SourceStatus::Running } else if state.is_empty() { SourceStatus::Unknown } else { SourceStatus::Stopped };
    let labels = d.pointer("/Config/Labels").and_then(Value::as_object);
    let label = |k: &str| labels.and_then(|l| l.get(k)).and_then(Value::as_str).map(str::to_string);
    let mut project_ids: Vec<String> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    if let Some(wd) = label("com.docker.compose.project.working_dir") {
        dirs.push(wd);
    }
    if let Some(files) = label("com.docker.compose.project.config_files") {
        dirs.extend(files.split(',').map(|f| f.trim().to_string()));
    }
    for (pid, ppath) in project_paths {
        if dirs.iter().any(|dir| is_under(dir, ppath)) && !project_ids.contains(pid) {
            project_ids.push(pid.clone());
        }
    }
    let has_password = creds.password.is_some();
    let ds = DataSource {
        id: format!("docker:{name}"),
        engine,
        origin: SourceOrigin::Docker,
        name: name.clone(),
        host,
        port,
        user: creds.user.clone(),
        has_password,
        database: creds.database.clone(),
        file_path: None,
        status,
        version: image_version(engine, &env, &image),
        container_id: d.get("Id").and_then(Value::as_str).map(str::to_string),
        container_name: Some(name),
        image: Some(image),
        service_name: None,
        connection_id: None,
        project_ids,
        can_start: status != SourceStatus::Running,
        read_only: false,
        host_id: None,
    };
    Some(SourceEntry {
        ds: Some(ds),
        secret: creds.password,
        secret_env: creds.password_env,
        user_env: creds.user_env,
        ssl_mode: None,
        connect_timeout_ms: None,
        bin_dir: None,
        container_port: cport,
        no_auth: creds.no_auth,
        remote: None,
    })
}

async fn scan_docker() -> Vec<SourceEntry> {
    let Some(ps) = docker(&["ps", "-a", "--no-trunc", "--format", "{{json .}}"], Duration::from_secs(15)).await else {
        return vec![];
    };
    if !ps.ok() {
        return vec![];
    }
    let ids: Vec<String> = ps
        .stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|v| v.get("Image").and_then(Value::as_str).and_then(engine_from_image).is_some())
        .filter_map(|v| v.get("ID").and_then(Value::as_str).map(str::to_string))
        .collect();
    if ids.is_empty() {
        return vec![];
    }
    let mut args: Vec<&str> = vec!["inspect"];
    args.extend(ids.iter().map(String::as_str));
    let Some(out) = docker(&args, Duration::from_secs(20)).await else { return vec![] };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&out.stdout) else { return vec![] };
    let projects: Vec<(String, String)> = store::projects().into_iter().map(|p| (p.id, p.path)).collect();
    let mut v: Vec<SourceEntry> = items.iter().filter_map(|d| entry_from_inspect(d, &projects)).collect();
    v.sort_by(|a, b| a.ds().name.to_lowercase().cmp(&b.ds().name.to_lowercase()));
    v
}

// ------------------------------------------------------------------ services

const SERVICE_SCRIPT: &str = "Get-CimInstance Win32_Service | Where-Object { ($_.Name -like 'MySQL*' -or $_.Name -like 'MariaDB*' -or $_.Name -like 'postgresql*' -or $_.Name -like 'MongoDB*' -or $_.Name -like 'Redis*' -or $_.Name -like 'Memurai*') -and $_.Name -notlike '*router*' } | Select-Object Name,DisplayName,State,PathName | ConvertTo-Json -Compress";

/// Windows command line → arguments (double quotes group; no escapes).
pub fn split_cmdline(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut inq = false;
    let mut has = false;
    for c in s.chars() {
        match c {
            '"' => {
                inq = !inq;
                has = true;
            }
            c if c.is_whitespace() && !inq => {
                if has || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => cur.push(c),
        }
    }
    if has || !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn service_engine(name: &str, path_name: &str) -> DbEngine {
    let n = name.to_lowercase();
    let p = path_name.to_lowercase();
    if n.starts_with("postgres") || p.contains("postgres") || p.contains("pg_ctl") {
        DbEngine::Postgres
    } else if n.starts_with("mongo") || p.contains("mongod") {
        DbEngine::Mongodb
    } else if n.starts_with("redis") || n.starts_with("memurai") || p.contains("redis-server") || p.contains("memurai") {
        DbEngine::Redis
    } else if n.starts_with("mariadb") || p.contains("mariadb") {
        DbEngine::Mariadb
    } else {
        DbEngine::Mysql
    }
}

/// Port (and Redis password) from a service's configuration.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceConfig {
    pub port: Option<u16>,
    pub password: Option<String>,
}

pub fn parse_pg_conf(text: &str) -> Option<u16> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?m)^\s*port\s*=\s*'?(\d+)").expect("static regex"));
    re.captures_iter(text).last().and_then(|c| c[1].parse().ok())
}

pub fn parse_my_ini(text: &str) -> Option<u16> {
    let mut section = String::new();
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') && l.ends_with(']') {
            section = l[1..l.len() - 1].trim().to_lowercase();
            continue;
        }
        if matches!(section.as_str(), "mysqld" | "mariadb" | "server" | "mariadbd") {
            if let Some((k, v)) = l.split_once('=') {
                if k.trim().eq_ignore_ascii_case("port") {
                    return v.trim().trim_matches('"').parse().ok();
                }
            }
        }
    }
    None
}

pub fn parse_mongo_cfg(text: &str) -> Option<u16> {
    static R: OnceLock<Regex> = OnceLock::new();
    let re = R.get_or_init(|| Regex::new(r"(?m)^\s*port\s*:\s*(\d+)").expect("static regex"));
    re.captures(text).and_then(|c| c[1].parse().ok())
}

pub fn parse_redis_conf(text: &str) -> ServiceConfig {
    let mut cfg = ServiceConfig::default();
    for line in text.lines() {
        let toks = shell_split(line.trim());
        match toks.first().map(|s| s.to_lowercase()).as_deref() {
            Some("port") => cfg.port = toks.get(1).and_then(|p| p.parse().ok()),
            Some("requirepass") => cfg.password = toks.get(1).cloned().filter(|p| !p.is_empty()),
            _ => {}
        }
    }
    cfg
}

fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    std::fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned())
}

pub fn service_config(engine: DbEngine, args: &[String]) -> ServiceConfig {
    let after = |flag: &str| args.iter().position(|a| a.eq_ignore_ascii_case(flag)).and_then(|i| args.get(i + 1)).cloned();
    let prefixed = |p: &str| args.iter().find_map(|a| a.strip_prefix(p).map(str::to_string));
    let mut cfg = ServiceConfig::default();
    match engine {
        DbEngine::Postgres => {
            if let Some(dir) = after("-D") {
                let dir = PathBuf::from(dir);
                cfg.port = read_small(&dir.join("postgresql.auto.conf"))
                    .and_then(|t| parse_pg_conf(&t))
                    .or_else(|| read_small(&dir.join("postgresql.conf")).and_then(|t| parse_pg_conf(&t)));
            }
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            if let Some(p) = after("--port").or_else(|| prefixed("--port=")) {
                cfg.port = p.parse().ok();
            } else if let Some(f) = prefixed("--defaults-file=") {
                cfg.port = read_small(Path::new(&f)).and_then(|t| parse_my_ini(&t));
            }
        }
        DbEngine::Mongodb => {
            if let Some(p) = after("--port") {
                cfg.port = p.parse().ok();
            } else if let Some(f) = after("--config").or_else(|| after("-f")) {
                cfg.port = read_small(Path::new(&f)).and_then(|t| parse_mongo_cfg(&t));
            }
        }
        DbEngine::Redis => {
            if let Some(f) = args.iter().skip(1).find(|a| a.to_lowercase().ends_with(".conf")) {
                if let Some(t) = read_small(Path::new(f)) {
                    cfg = parse_redis_conf(&t);
                }
            }
            if let Some(p) = after("--port") {
                cfg.port = p.parse().ok();
            }
        }
        DbEngine::Sqlite => {}
    }
    cfg
}

pub fn service_version(name: &str, path_name: &str) -> Option<String> {
    static RES: OnceLock<Vec<Regex>> = OnceLock::new();
    let res = RES.get_or_init(|| {
        [
            r"(?i)MySQL Server ([0-9]+\.[0-9]+)",
            r"(?i)MariaDB ([0-9]+\.[0-9]+)",
            r"(?i)PostgreSQL\\([0-9]+(?:\.[0-9]+)?)",
            r"(?i)MongoDB\\Server\\([0-9]+\.[0-9]+)",
            r"(?i)postgresql(?:-x64)?-([0-9]+)",
        ]
        .iter()
        .map(|p| Regex::new(p).expect("static regex"))
        .collect()
    });
    for re in res {
        if let Some(c) = re.captures(path_name).or_else(|| re.captures(name)) {
            return Some(c[1].to_string());
        }
    }
    static MY: OnceLock<Regex> = OnceLock::new();
    let my = MY.get_or_init(|| Regex::new(r"(?i)^MySQL([0-9])([0-9])$").expect("static regex"));
    my.captures(name).map(|c| format!("{}.{}", &c[1], &c[2]))
}

pub fn entry_from_service(row: &Value) -> Option<SourceEntry> {
    let name = row.get("Name").and_then(Value::as_str)?.to_string();
    let display = row.get("DisplayName").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&name).to_string();
    let path_name = row.get("PathName").and_then(Value::as_str).unwrap_or("").to_string();
    let state = row.get("State").and_then(Value::as_str).unwrap_or("");
    let engine = service_engine(&name, &path_name);
    let args = split_cmdline(&path_name);
    let cfg = service_config(engine, &args);
    let status = match state.to_lowercase().as_str() {
        "running" => SourceStatus::Running,
        "stopped" => SourceStatus::Stopped,
        _ => SourceStatus::Unknown,
    };
    let user = match engine {
        DbEngine::Postgres => Some("postgres".to_string()),
        DbEngine::Mysql | DbEngine::Mariadb => Some("root".to_string()),
        _ => None,
    };
    let bin_dir = args.first().map(PathBuf::from).and_then(|p| p.parent().map(Path::to_path_buf));
    let no_auth = matches!(engine, DbEngine::Mongodb) || (engine == DbEngine::Redis && cfg.password.is_none());
    let ds = DataSource {
        id: format!("service:{name}"),
        engine,
        origin: SourceOrigin::Service,
        name: display,
        host: Some("127.0.0.1".into()),
        port: cfg.port.or(engine.default_port()),
        user,
        has_password: cfg.password.is_some(),
        database: match engine {
            DbEngine::Postgres => Some("postgres".into()),
            _ => None,
        },
        file_path: None,
        status,
        version: service_version(&name, &path_name),
        container_id: None,
        container_name: None,
        image: None,
        service_name: Some(name),
        connection_id: None,
        project_ids: vec![],
        can_start: status == SourceStatus::Stopped,
        read_only: false,
        host_id: None,
    };
    Some(SourceEntry { ds: Some(ds), secret: cfg.password, bin_dir, no_auth, ..Default::default() })
}

async fn scan_services() -> Vec<SourceEntry> {
    if !cfg!(windows) {
        return vec![];
    }
    let out = proc::run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", SERVICE_SCRIPT], None, Duration::from_secs(20)).await;
    if !out.ok() || out.stdout.trim().is_empty() {
        return vec![];
    }
    let rows = match serde_json::from_str::<Value>(out.stdout.trim()) {
        Ok(Value::Array(a)) => a,
        Ok(v @ Value::Object(_)) => vec![v],
        _ => return vec![],
    };
    let mut v: Vec<SourceEntry> = rows.iter().filter_map(entry_from_service).collect();
    v.sort_by(|a, b| a.ds().name.to_lowercase().cmp(&b.ds().name.to_lowercase()));
    v
}

// ------------------------------------------------------------------ saved connections

pub fn entry_from_connection(c: &Value) -> Option<SourceEntry> {
    let id = c.get("id").and_then(Value::as_str).filter(|s| !s.is_empty())?.to_string();
    let engine = DbEngine::parse(c.get("kind").and_then(Value::as_str).unwrap_or(""))?;
    let s = |k: &str| c.get(k).and_then(Value::as_str).map(str::to_string).filter(|v| !v.is_empty());
    let port = c.get("port").and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|s| s.parse().ok()))).and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0);
    let password = c.get("password").and_then(Value::as_str).map(str::to_string).filter(|p| !p.is_empty());
    let (host, file_path) = if engine == DbEngine::Sqlite {
        (None, s("filePath").or_else(|| s("database")))
    } else {
        (Some(s("host").unwrap_or_else(|| "127.0.0.1".into())), None)
    };
    let timeout = c.get("connectTimeout").and_then(Value::as_f64).filter(|t| *t > 0.0).map(|t| {
        // seconds in the UI (≤ 120), tolerate ms
        if t <= 120.0 { (t * 1000.0) as u64 } else { t as u64 }
    });
    let ds = DataSource {
        id: format!("conn:{id}"),
        engine,
        origin: SourceOrigin::Connection,
        name: s("name").unwrap_or_else(|| id.clone()),
        host,
        port: if engine == DbEngine::Sqlite { None } else { port.or(engine.default_port()) },
        user: s("user"),
        has_password: password.is_some(),
        database: if engine == DbEngine::Sqlite { None } else { s("database") },
        file_path,
        status: SourceStatus::Unknown,
        version: None,
        container_id: None,
        container_name: None,
        image: None,
        service_name: None,
        connection_id: Some(id),
        project_ids: s("projectId").into_iter().collect(),
        can_start: false,
        read_only: false,
        host_id: None,
    };
    Some(SourceEntry { ds: Some(ds), secret: password, ssl_mode: s("sslMode"), connect_timeout_ms: timeout, ..Default::default() })
}

async fn tcp_reachable(host: &str, port: u16) -> bool {
    let addr = format!("{host}:{port}");
    matches!(tokio::time::timeout(Duration::from_millis(800), tokio::net::TcpStream::connect(addr)).await, Ok(Ok(_)))
}

async fn scan_connections() -> Vec<SourceEntry> {
    let mut v: Vec<SourceEntry> = store::connections().iter().filter_map(entry_from_connection).collect();
    let probes = v.iter().map(|e| {
        let ds = e.ds().clone();
        async move {
            match (ds.engine, ds.host.as_deref(), ds.port) {
                (DbEngine::Sqlite, _, _) => {
                    if ds.file_path.as_deref().is_some_and(|p| Path::new(p).is_file()) {
                        SourceStatus::Running
                    } else {
                        SourceStatus::Stopped
                    }
                }
                (_, Some(h), Some(p)) if tcp_reachable(h, p).await => SourceStatus::Running,
                _ => SourceStatus::Unknown,
            }
        }
    });
    let statuses = futures::future::join_all(probes).await;
    for (e, st) in v.iter_mut().zip(statuses) {
        if let Some(ds) = e.ds.as_mut() {
            ds.status = st;
        }
    }
    v.sort_by(|a, b| a.ds().name.to_lowercase().cmp(&b.ds().name.to_lowercase()));
    v
}

// ------------------------------------------------------------------ SQLite files

pub const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";
const SKIP_DIRS: [&str; 12] =
    ["node_modules", ".git", ".next", "dist", "target", ".venv", "venv", "__pycache__", ".turbo", ".cache", ".svn", ".hg"];
const MAX_DEPTH: usize = 4;
const MAX_FILES_PER_PROJECT: usize = 50;
const MAX_ENTRIES_PER_PROJECT: usize = 20_000;

/// The 16-byte SQLite header check.
pub fn has_sqlite_header(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut buf = [0u8; 16];
    f.read_exact(&mut buf).is_ok() && &buf == SQLITE_HEADER
}

pub fn has_sqlite_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "db" | "sqlite" | "sqlite3"))
}

/// SQLite files under `root` (depth ≤ 4, skipping dependency/build folders).
pub fn find_sqlite_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            seen += 1;
            if seen > MAX_ENTRIES_PER_PROJECT || out.len() >= MAX_FILES_PER_PROJECT {
                return out;
            }
            let Ok(ft) = ent.file_type() else { continue };
            let p = ent.path();
            if ft.is_dir() {
                let name = ent.file_name().to_string_lossy().to_lowercase();
                if depth < MAX_DEPTH && !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push((p, depth + 1));
                }
            } else if ft.is_file() && has_sqlite_ext(&p) && has_sqlite_header(&p) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

pub fn sqlite_entry(path: &Path, project_ids: Vec<String>) -> SourceEntry {
    let p = path.to_string_lossy().into_owned();
    let exists = path.is_file();
    let ds = DataSource {
        id: file_source_id(&p),
        engine: DbEngine::Sqlite,
        origin: SourceOrigin::File,
        name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone()),
        host: None,
        port: None,
        user: None,
        has_password: false,
        database: Some("main".into()),
        file_path: Some(p),
        status: if exists { SourceStatus::Running } else { SourceStatus::Stopped },
        version: Some(rusqlite::version().to_string()),
        container_id: None,
        container_name: None,
        image: None,
        service_name: None,
        connection_id: None,
        project_ids,
        can_start: false,
        read_only: false,
        host_id: None,
    };
    SourceEntry { ds: Some(ds), no_auth: true, ..Default::default() }
}

async fn scan_sqlite_files() -> Vec<SourceEntry> {
    let projects: Vec<(String, String)> = store::projects().into_iter().map(|p| (p.id, p.path)).collect();
    let added = secret::sqlite_files();
    tokio::task::spawn_blocking(move || {
        let mut by_id: HashMap<String, SourceEntry> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for (pid, ppath) in &projects {
            let root = Path::new(ppath);
            if !root.is_dir() {
                continue;
            }
            for f in find_sqlite_files(root) {
                let e = sqlite_entry(&f, vec![]);
                let id = e.ds().id.clone();
                let entry = by_id.entry(id.clone()).or_insert_with(|| {
                    order.push(id.clone());
                    e
                });
                if let Some(ds) = entry.ds.as_mut() {
                    if !ds.project_ids.contains(pid) {
                        ds.project_ids.push(pid.clone());
                    }
                }
            }
        }
        let mut seen: HashSet<String> = by_id.keys().cloned().collect();
        let mut out: Vec<SourceEntry> = order.into_iter().filter_map(|id| by_id.remove(&id)).collect();
        for p in added {
            let path = Path::new(&p);
            if !path.is_file() {
                continue; // drive not mounted / file moved: keep it stored, hide it
            }
            let ids: Vec<String> = projects.iter().filter(|(_, pp)| is_under(&p, pp)).map(|(id, _)| id.clone()).collect();
            let e = sqlite_entry(path, ids);
            if seen.insert(e.ds().id.clone()) {
                out.push(e);
            }
        }
        out.sort_by(|a, b| a.ds().name.to_lowercase().cmp(&b.ds().name.to_lowercase()));
        out
    })
    .await
    .unwrap_or_default()
}

/// Entry for a file the user picked (`data:addSqlite`).
pub fn add_sqlite(path: &Path) -> Result<SourceEntry, String> {
    if !path.is_file() {
        return Err("The file does not exist.".into());
    }
    if !has_sqlite_header(path) {
        return Err("This file is not a SQLite 3 database.".into());
    }
    let p = path.to_string_lossy().into_owned();
    secret::add_sqlite_file(&p);
    let mut e = sqlite_entry(path, projects_containing(&p));
    e.ds = Some(decorate(e.ds().clone()));
    upsert_cached(e.clone());
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn recognises_database_images() {
        assert_eq!(engine_from_image("postgres:17-alpine"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("docker.io/library/postgres:16"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("bitnami/postgresql:latest"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("postgis/postgis:16-3.4"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("timescale/timescaledb:latest-pg16"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("pgvector/pgvector:pg16"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("mysql:8.4"), Some(DbEngine::Mysql));
        assert_eq!(engine_from_image("mysql/mysql-server"), Some(DbEngine::Mysql));
        assert_eq!(engine_from_image("mariadb:11"), Some(DbEngine::Mariadb));
        assert_eq!(engine_from_image("mongo:7"), Some(DbEngine::Mongodb));
        assert_eq!(engine_from_image("mongodb/mongodb-community-server:7.0-ubi8"), Some(DbEngine::Mongodb));
        assert_eq!(engine_from_image("redis:7-alpine"), Some(DbEngine::Redis));
        assert_eq!(engine_from_image("redis/redis-stack-server"), Some(DbEngine::Redis));
        assert_eq!(engine_from_image("valkey/valkey:8"), Some(DbEngine::Redis));
        assert_eq!(engine_from_image("postgres@sha256:abcdef"), Some(DbEngine::Postgres));
        assert_eq!(engine_from_image("localhost:5000/postgres:16"), Some(DbEngine::Postgres));
        for no in [
            "mongo-express",
            "redis/redisinsight:latest",
            "rediscommander/redis-commander",
            "prometheuscommunity/postgres-exporter",
            "dpage/pgadmin4",
            "phpmyadmin",
            "adminer",
            "mysql/mysql-router",
            "edoburu/pgbouncer",
            "node:24-slim",
            "livekit/livekit-server:latest",
            "",
        ] {
            assert_eq!(engine_from_image(no), None, "{no}");
        }
    }

    #[test]
    fn credentials_from_container_env() {
        let pg = creds_from_env(DbEngine::Postgres, &env(&[("POSTGRES_USER", "app"), ("POSTGRES_PASSWORD", "s3cr"), ("POSTGRES_DB", "appdb")]), &[]);
        assert_eq!(pg.user.as_deref(), Some("app"));
        assert_eq!(pg.password.as_deref(), Some("s3cr"));
        assert_eq!(pg.password_env.as_deref(), Some("POSTGRES_PASSWORD"));
        assert_eq!(pg.database.as_deref(), Some("appdb"));
        let pg2 = creds_from_env(DbEngine::Postgres, &env(&[("POSTGRES_PASSWORD", "x")]), &[]);
        assert_eq!(pg2.user.as_deref(), Some("postgres"));
        assert_eq!(pg2.database.as_deref(), Some("postgres"));
        let trust = creds_from_env(DbEngine::Postgres, &env(&[("POSTGRES_HOST_AUTH_METHOD", "trust")]), &[]);
        assert!(trust.no_auth && trust.password.is_none());

        let my = creds_from_env(DbEngine::Mysql, &env(&[("MYSQL_ROOT_PASSWORD", "r"), ("MYSQL_USER", "u"), ("MYSQL_PASSWORD", "p"), ("MYSQL_DATABASE", "d")]), &[]);
        assert_eq!((my.user.as_deref(), my.password.as_deref(), my.database.as_deref()), (Some("root"), Some("r"), Some("d")));
        let my2 = creds_from_env(DbEngine::Mysql, &env(&[("MYSQL_RANDOM_ROOT_PASSWORD", "yes"), ("MYSQL_USER", "u"), ("MYSQL_PASSWORD", "p")]), &[]);
        assert_eq!((my2.user.as_deref(), my2.password.as_deref(), my2.password_env.as_deref()), (Some("u"), Some("p"), Some("MYSQL_PASSWORD")));
        let maria = creds_from_env(DbEngine::Mariadb, &env(&[("MARIADB_ROOT_PASSWORD", "m"), ("MARIADB_DATABASE", "shop")]), &[]);
        assert_eq!((maria.password.as_deref(), maria.database.as_deref()), (Some("m"), Some("shop")));
        let empty = creds_from_env(DbEngine::Mariadb, &env(&[("MARIADB_ALLOW_EMPTY_ROOT_PASSWORD", "1")]), &[]);
        assert_eq!(empty.password.as_deref(), Some(""));
        let none = creds_from_env(DbEngine::Mysql, &env(&[("MYSQL_ALLOW_EMPTY_PASSWORD", "no")]), &[]);
        assert!(none.password.is_none());

        let mongo = creds_from_env(DbEngine::Mongodb, &env(&[("MONGO_INITDB_ROOT_USERNAME", "admin"), ("MONGO_INITDB_ROOT_PASSWORD", "pw")]), &[]);
        assert_eq!((mongo.user.as_deref(), mongo.password.as_deref(), mongo.user_env.as_deref()), (Some("admin"), Some("pw"), Some("MONGO_INITDB_ROOT_USERNAME")));
        assert!(creds_from_env(DbEngine::Mongodb, &env(&[]), &[]).no_auth);
    }

    #[test]
    fn redis_password_from_command() {
        let e = env(&[("REDIS_PW", "fromenv")]);
        assert_eq!(redis_password(&["redis-server".into(), "--requirepass".into(), "abc".into()], &e).0.as_deref(), Some("abc"));
        // exec-form argv elements are not re-split
        assert_eq!(redis_password(&["redis-server".into(), "--requirepass".into(), "red is'pw".into()], &e).0.as_deref(), Some("red is'pw"));
        assert_eq!(redis_password(&["sh".into(), "-c".into(), "redis-server --appendonly yes --requirepass 'p w'".into()], &e).0.as_deref(), Some("p w"));
        let (pw, var) = redis_password(&["redis-server --requirepass ${REDIS_PW}".into()], &e);
        assert_eq!((pw.as_deref(), var.as_deref()), (Some("fromenv"), Some("REDIS_PW")));
        assert_eq!(redis_password(&["redis-server".into(), "--requirepass=xyz".into()], &e).0.as_deref(), Some("xyz"));
        assert_eq!(redis_password(&[], &env(&[("REDIS_ARGS", "--requirepass stack")])).0.as_deref(), Some("stack"));
        assert_eq!(redis_password(&[], &env(&[("REDIS_PASSWORD", "bit")])).1.as_deref(), Some("REDIS_PASSWORD"));
        assert_eq!(redis_password(&["redis-server".into()], &e), (None, None));
        assert_eq!(shell_split(r#"a "b c" 'd e' f\ g"#), vec!["a", "b c", "d e", "f g"]);
    }

    #[test]
    fn inspect_mapping_and_ports() {
        let d = json!({
            "Id": "abc123", "Name": "/shop-db-1",
            "Config": {
                "Image": "postgres:16-alpine",
                "Env": ["POSTGRES_PASSWORD=pw", "POSTGRES_DB=shop", "PG_VERSION=16.4"],
                "Cmd": ["postgres"],
                "Labels": { "com.docker.compose.project.working_dir": "D:\\dev\\shop" }
            },
            "State": { "Status": "running", "Running": true, "Paused": false },
            "NetworkSettings": { "Ports": { "5432/tcp": [ { "HostIp": "::", "HostPort": "5544" }, { "HostIp": "0.0.0.0", "HostPort": "5544" } ] } }
        });
        let projects = vec![("p1".to_string(), "d:/dev/shop".to_string()), ("p2".to_string(), "D:\\dev\\other".to_string())];
        let e = entry_from_inspect(&d, &projects).unwrap();
        let ds = e.ds();
        assert_eq!(ds.id, "docker:shop-db-1");
        assert_eq!(ds.engine, DbEngine::Postgres);
        assert_eq!((ds.host.as_deref(), ds.port), (Some("127.0.0.1"), Some(5544)));
        assert_eq!(ds.user.as_deref(), Some("postgres"));
        assert_eq!(ds.database.as_deref(), Some("shop"));
        assert!(ds.has_password);
        assert_eq!(ds.version.as_deref(), Some("16.4"));
        assert_eq!(ds.status, SourceStatus::Running);
        assert!(!ds.can_start);
        assert_eq!(ds.project_ids, vec!["p1".to_string()]);
        assert_eq!(e.secret.as_deref(), Some("pw"));
        assert_eq!(e.secret_env.as_deref(), Some("POSTGRES_PASSWORD"));

        // stopped container: ports from HostConfig.PortBindings
        let stopped = json!({
            "Name": "/r", "Config": { "Image": "redis:7", "Env": [], "Cmd": ["redis-server", "--requirepass", "x"] },
            "State": { "Status": "exited", "Running": false },
            "NetworkSettings": { "Ports": {} },
            "HostConfig": { "PortBindings": { "6379/tcp": [ { "HostIp": "127.0.0.1", "HostPort": "6390" } ] } }
        });
        let e = entry_from_inspect(&stopped, &[]).unwrap();
        assert_eq!((e.ds().port, e.ds().status, e.ds().can_start), (Some(6390), SourceStatus::Stopped, true));
        assert_eq!(e.secret.as_deref(), Some("x"));
        assert_eq!(e.ds().version.as_deref(), Some("7"));

        // unpublished port
        let hidden = json!({ "Name": "/m", "Config": { "Image": "mongo:7" }, "State": { "Status": "running", "Running": true } });
        let e = entry_from_inspect(&hidden, &[]).unwrap();
        assert_eq!((e.ds().host.clone(), e.ds().port), (None, None));
        // non-db image
        assert!(entry_from_inspect(&json!({ "Name": "/x", "Config": { "Image": "nginx" } }), &[]).is_none());
        // single non-default published port is used
        let custom = json!({ "Name": "/b", "Config": { "Image": "bitnami/postgresql" },
            "NetworkSettings": { "Ports": { "5433/tcp": [ { "HostIp": "0.0.0.0", "HostPort": "15433" } ] } } });
        assert_eq!(entry_from_inspect(&custom, &[]).unwrap().ds().port, Some(15433));
    }

    #[test]
    fn paths_and_ids() {
        assert_eq!(norm_path("D:/Dev/App/"), "d:\\dev\\app");
        assert_eq!(norm_path("/mnt/d/dev/app"), "d:\\dev\\app");
        assert_eq!(norm_path("\\\\?\\C:\\x"), "c:\\x");
        assert!(is_under("D:\\dev\\app\\db\\x.db", "d:/dev/app"));
        assert!(is_under("D:\\dev\\app", "D:\\dev\\app\\"));
        assert!(!is_under("D:\\dev\\app2\\x.db", "D:\\dev\\app"));
        assert_eq!(file_source_id("C:\\A\\b.db"), file_source_id("c:/a/b.db"));
        assert!(file_source_id("C:\\a.db").starts_with("file:"));
        assert_eq!(file_source_id("x").len(), 5 + 40);
    }

    #[test]
    fn services_parsing() {
        let row = json!({ "Name": "postgresql-x64-16", "DisplayName": "postgresql-x64-16 - PostgreSQL Server 16", "State": "Stopped",
            "PathName": "\"C:\\Program Files\\PostgreSQL\\16\\bin\\pg_ctl.exe\" runservice -N \"postgresql-x64-16\" -D \"C:\\nonexistent\\data\" -w" });
        let e = entry_from_service(&row).unwrap();
        assert_eq!(e.ds().id, "service:postgresql-x64-16");
        assert_eq!(e.ds().engine, DbEngine::Postgres);
        assert_eq!(e.ds().port, Some(5432));
        assert_eq!(e.ds().version.as_deref(), Some("16"));
        assert!(e.ds().can_start);
        assert_eq!(e.bin_dir.as_deref(), Some(Path::new("C:\\Program Files\\PostgreSQL\\16\\bin")));
        assert_eq!(service_engine("MySQL80", "C:\\Program Files\\MariaDB 11.4\\bin\\mysqld.exe"), DbEngine::Mariadb);
        assert_eq!(service_engine("MongoDB", ""), DbEngine::Mongodb);
        assert_eq!(service_engine("Memurai", ""), DbEngine::Redis);
        assert_eq!(service_version("MySQL80", ""), Some("8.0".into()));
        assert_eq!(parse_pg_conf("#port = 1\nport = 5433 # comment\n"), Some(5433));
        assert_eq!(parse_my_ini("[client]\nport=1\n[mysqld]\nport=3307\n"), Some(3307));
        assert_eq!(parse_mongo_cfg("net:\n  port: 27018\n  bindIp: 127.0.0.1\n"), Some(27018));
        assert_eq!(parse_redis_conf("port 6380\n# requirepass no\nrequirepass \"s e\"\n"), ServiceConfig { port: Some(6380), password: Some("s e".into()) });
        assert_eq!(split_cmdline("\"C:\\a b\\x.exe\" --defaults-file=\"C:\\my.ini\" MySQL"), vec!["C:\\a b\\x.exe", "--defaults-file=C:\\my.ini", "MySQL"]);
    }

    #[test]
    fn connections_mapping() {
        let c = json!({ "id": "c1", "name": "Prod", "projectId": "p9", "kind": "postgres", "host": "db.local", "port": 6543,
            "database": "app", "user": "u", "password": "pw", "sslMode": "require", "connectTimeout": 10 });
        let e = entry_from_connection(&c).unwrap();
        assert_eq!(e.ds().id, "conn:c1");
        assert_eq!((e.ds().host.as_deref(), e.ds().port), (Some("db.local"), Some(6543)));
        assert_eq!(e.ds().project_ids, vec!["p9".to_string()]);
        assert_eq!(e.ssl_mode.as_deref(), Some("require"));
        assert_eq!(e.connect_timeout_ms, Some(10_000));
        assert!(e.ds().has_password);
        assert!(entry_from_connection(&json!({ "id": "c2", "kind": "oracle" })).is_none());
        let m = entry_from_connection(&json!({ "id": "c3", "kind": "mysql", "host": "", "port": 0 })).unwrap();
        assert_eq!((m.ds().host.as_deref(), m.ds().port), (Some("127.0.0.1"), Some(3306)));
    }

    #[test]
    fn sqlite_header_and_scan() {
        let dir = std::env::temp_dir().join(format!("devflow-data-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node_modules")).unwrap();
        std::fs::create_dir_all(dir.join("a/b/c/d/e")).unwrap();
        let mut header = SQLITE_HEADER.to_vec();
        header.extend_from_slice(&[0u8; 84]);
        std::fs::write(dir.join("app.db"), &header).unwrap();
        std::fs::write(dir.join("fake.sqlite"), b"not a database at all").unwrap();
        std::fs::write(dir.join("node_modules/dep.db"), &header).unwrap();
        std::fs::write(dir.join("a/b/c/deep.sqlite3"), &header).unwrap();
        std::fs::write(dir.join("a/b/c/d/e/too-deep.db"), &header).unwrap();
        std::fs::write(dir.join("short.db"), b"SQLite").unwrap();
        let mut found: Vec<String> = find_sqlite_files(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        found.sort();
        assert_eq!(found, vec!["app.db".to_string(), "deep.sqlite3".to_string()]);
        assert!(has_sqlite_header(&dir.join("app.db")));
        assert!(!has_sqlite_header(&dir.join("fake.sqlite")));
        assert!(!has_sqlite_header(&dir.join("short.db")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
