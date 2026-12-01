//! Live sessions: one per connected source, holding the engine backend and
//! its pooled connections. Sources are connected lazily with the known
//! credentials when a channel needs them; idle connections are reaped.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::conn::{ConnParams, ConnectError, SslPref, DEFAULT_CONNECT_TIMEOUT};
use crate::discover::{self, SourceEntry};
use crate::lite::LiteBackend;
use crate::model::*;
use crate::mongo::MongoBackend;
use crate::my::MyBackend;
use crate::pg::PgBackend;
use crate::rds::RedisBackend;
use crate::secret::{self, Creds};

pub enum Backend {
    Pg(PgBackend),
    My(MyBackend),
    Lite(LiteBackend),
    Mongo(MongoBackend),
    Redis(RedisBackend),
}

pub struct Session {
    pub source_id: String,
    pub engine: DbEngine,
    pub version: String,
    pub backend: Backend,
    pub params: ConnParams,
    /// remote host whose SSH tunnel this session uses
    pub remote_host: Option<String>,
}

impl Session {
    pub fn set_read_only(&self, on: bool) {
        match &self.backend {
            Backend::Pg(b) => b.set_read_only(on),
            Backend::My(b) => b.set_read_only(on),
            Backend::Lite(b) => b.set_read_only(on),
            Backend::Mongo(b) => b.set_read_only(on),
            Backend::Redis(b) => b.set_read_only(on),
        }
    }
    /// The read-only mode the backend currently applies.
    pub fn backend_read_only(&self) -> bool {
        match &self.backend {
            Backend::Pg(b) => b.read_only(),
            Backend::My(b) => b.read_only(),
            Backend::Lite(b) => b.read_only(),
            Backend::Mongo(b) => b.read_only(),
            Backend::Redis(b) => b.read_only(),
        }
    }
    /// Bring the backend in line with the live flag (the user's flag or a
    /// remote host switched to read-only AFTER this session connected — the
    /// MongoDB / Redis guards and the SQL engines' session mode use the
    /// backend's copy). Pools are only reset when the mode really changes.
    pub fn sync_read_only(&self, live: bool) {
        if self.backend_read_only() != live {
            self.set_read_only(live);
        }
    }
    fn reap(&self) -> usize {
        match &self.backend {
            Backend::Pg(b) => b.reap(),
            Backend::My(b) => b.reap(),
            Backend::Lite(b) => b.reap(),
            Backend::Mongo(b) => b.reap(),
            Backend::Redis(b) => b.reap(),
        }
    }
    pub fn close(&self) {
        match &self.backend {
            Backend::Pg(b) => b.close(),
            Backend::My(b) => b.close(),
            Backend::Lite(b) => b.close(),
            Backend::Mongo(b) => b.close(),
            Backend::Redis(b) => b.close(),
        }
    }
}

/// Read-only: the user's flag, or the source lives on a read-only server.
pub fn read_only(source_id: &str) -> bool {
    secret::read_only(source_id) || crate::remote::host_read_only(source_id)
}

/// Credentials typed in the connect dialog (not remembered) — kept in memory
/// so a session closed for idleness can reconnect without asking again.
fn last_creds() -> &'static Mutex<HashMap<String, Creds>> {
    static L: OnceLock<Mutex<HashMap<String, Creds>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn forget_last(source_id: &str) {
    last_creds().lock().remove(source_id);
}

fn sessions() -> &'static Mutex<HashMap<String, Arc<Session>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<Session>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Serialises connects per source so parallel channel calls share one attempt.
fn connect_lock(id: &str) -> Arc<tokio::sync::Mutex<()>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new())).lock().entry(id.to_string()).or_default().clone()
}

/// Credentials to use: explicit ones from the dialog, else remembered, else
/// what the source itself told us (container env, saved connection…).
pub fn resolve_creds(e: &SourceEntry, explicit: Option<&SourceCredentials>, remembered: Option<&Creds>) -> Creds {
    let ds = e.ds();
    let nonempty = |s: &Option<String>| s.clone().filter(|v| !v.is_empty());
    let base_user = nonempty(&ds.user);
    let rem_user = remembered.and_then(|r| nonempty(&r.user));
    match explicit {
        Some(c) => {
            let user = nonempty(&c.user).or(rem_user.clone()).or(base_user.clone());
            let password = match &c.password {
                Some(p) => Some(p.clone()),
                None if user == rem_user && rem_user.is_some() => remembered.and_then(|r| r.password.clone()),
                None if user == base_user => e.secret.clone(),
                None => None,
            };
            Creds {
                user,
                password,
                database: nonempty(&c.database).or_else(|| remembered.and_then(|r| nonempty(&r.database))).or_else(|| nonempty(&ds.database)),
            }
        }
        None => {
            let user = rem_user.clone().or(base_user.clone());
            let password = match remembered.and_then(|r| r.password.clone()) {
                Some(p) => Some(p),
                None if user == base_user => e.secret.clone(),
                None => None,
            };
            Creds { user, password, database: remembered.and_then(|r| nonempty(&r.database)).or_else(|| nonempty(&ds.database)) }
        }
    }
}

pub fn params_for(e: &SourceEntry, creds: &Creds) -> Result<ConnParams, ConnectError> {
    let ds = e.ds();
    let (host, port) = if ds.engine == DbEngine::Sqlite {
        (String::new(), 0)
    } else {
        let port = ds.port.ok_or_else(|| {
            ConnectError::new(match ds.origin {
                SourceOrigin::Docker => format!(
                    "Container \"{}\" does not publish port {} to the host — add a port mapping (e.g. -p {}:{}) to open it here, or use the shell.",
                    ds.name,
                    e.container_port.or(ds.engine.default_port()).unwrap_or(0),
                    e.container_port.or(ds.engine.default_port()).unwrap_or(0),
                    e.container_port.or(ds.engine.default_port()).unwrap_or(0)
                ),
                _ => "No port is known for this source.".to_string(),
            })
        })?;
        (ds.host.clone().filter(|h| !h.is_empty()).unwrap_or_else(|| "127.0.0.1".into()), port)
    };
    let timeout = e.connect_timeout_ms.map(Duration::from_millis).unwrap_or(DEFAULT_CONNECT_TIMEOUT).clamp(Duration::from_secs(2), Duration::from_secs(60));
    Ok(ConnParams {
        source_id: ds.id.clone(),
        engine: ds.engine,
        host,
        port,
        user: creds.user.clone(),
        password: creds.password.clone(),
        database: creds.database.clone(),
        file_path: ds.file_path.as_ref().map(PathBuf::from),
        ssl: SslPref::parse(e.ssl_mode.as_deref()),
        connect_timeout: timeout,
    })
}

async fn open_backend(p: ConnParams, read_only: bool) -> Result<(Backend, String), ConnectError> {
    Ok(match p.engine {
        DbEngine::Postgres => {
            let b = PgBackend::new(p, read_only);
            let v = b.connect().await?;
            (Backend::Pg(b), v)
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            let b = MyBackend::new(p, read_only);
            let v = b.connect().await?;
            (Backend::My(b), v)
        }
        DbEngine::Sqlite => {
            let path = p.file_path.clone().ok_or_else(|| ConnectError::new("No file path for this SQLite source."))?;
            let b = LiteBackend::new(path, read_only);
            let v = b.connect().await?;
            (Backend::Lite(b), v)
        }
        DbEngine::Mongodb => {
            let b = MongoBackend::new(p, read_only);
            let v = b.connect().await?;
            (Backend::Mongo(b), v)
        }
        DbEngine::Redis => {
            let b = RedisBackend::new(p, read_only);
            let v = b.connect().await?;
            (Backend::Redis(b), v)
        }
    })
}

fn not_running_error(ds: &DataSource) -> Option<String> {
    if ds.status != SourceStatus::Stopped {
        return None;
    }
    match ds.origin {
        SourceOrigin::Docker => Some(format!("Container \"{}\" is not running — start it first.", ds.name)),
        SourceOrigin::Service => Some(format!("The service \"{}\" is stopped — start it first.", ds.service_name.as_deref().unwrap_or(&ds.name))),
        SourceOrigin::File => Some(format!("{} was not found.", ds.file_path.as_deref().unwrap_or(&ds.name))),
        SourceOrigin::Remote => Some(match &ds.service_name {
            Some(unit) => format!("\"{unit}\" is stopped on the server — start it first."),
            None => format!("Container \"{}\" is not running on the server — start it first.", ds.name),
        }),
        SourceOrigin::Connection => None,
    }
}

/// `data:connect` (always opens a new session — e.g. with other credentials).
pub async fn connect(source_id: &str, explicit: Option<SourceCredentials>) -> ConnectResult {
    connect_inner(source_id, explicit, false).await
}

/// `reuse`: a session that appeared while we waited for the per-source
/// connect lock (a parallel first use) is taken as is instead of being
/// replaced — replacing it would close the pools (and re-open the SSH
/// tunnel) under the callers already using it.
async fn connect_inner(source_id: &str, explicit: Option<SourceCredentials>, reuse: bool) -> ConnectResult {
    let Some(mut entry) = discover::get(source_id).await else {
        return ConnectResult { ok: false, error: Some("Unknown source — refresh the list.".into()), ..Default::default() };
    };
    if not_running_error(entry.ds()).is_some() {
        // the cached status may be stale (started outside DevFlow): look again once
        discover::rescan().await;
        match discover::get(source_id).await {
            Some(e) => entry = e,
            None => return ConnectResult { ok: false, error: Some("The source is gone — refresh the list.".into()), ..Default::default() },
        }
        if let Some(msg) = not_running_error(entry.ds()) {
            return ConnectResult { ok: false, error: Some(msg), ..Default::default() };
        }
    }
    let lock = connect_lock(source_id);
    let _g = lock.lock().await;
    if reuse {
        if let Some(s) = sessions().lock().get(source_id).cloned() {
            return ConnectResult { ok: true, server_version: Some(s.version.clone()), latency_ms: Some(0), ..Default::default() };
        }
    }
    let remembered = secret::remembered(source_id);
    let creds = resolve_creds(&entry, explicit.as_ref(), remembered.as_ref());
    let started = Instant::now();
    let tunneled = match &entry.remote {
        Some(info) => match crate::remote::open_tunnel(source_id, info).await {
            Ok(local) => Some(local),
            Err(e) => return ConnectResult { ok: false, error: Some(e), ..Default::default() },
        },
        None => None,
    };
    let params = match params_for(&entry, &creds) {
        Ok(mut p) => {
            if let Some((h, port)) = tunneled.clone() {
                // the driver talks to the local end of the SSH forward
                p.host = h;
                p.port = port;
                p.ssl = SslPref::Disable;
            }
            p
        }
        Err(e) => {
            if tunneled.is_some() {
                crate::remote::close_tunnel(source_id);
            }
            return ConnectResult { ok: false, error: Some(e.message), ..Default::default() };
        }
    };
    let read_only = read_only(source_id);
    let remote_host = entry.remote.as_ref().map(|r| r.host_id.clone());
    match open_backend(params.clone(), read_only).await {
        Ok((backend, version)) => {
            let latency = started.elapsed().as_millis() as u64;
            let s = Arc::new(Session {
                source_id: source_id.to_string(),
                engine: entry.ds().engine,
                version: version.clone(),
                backend,
                params,
                remote_host,
            });
            if explicit.is_some() {
                last_creds().lock().insert(source_id.to_string(), creds.clone());
            }
            if let Some(old) = sessions().lock().insert(source_id.to_string(), s) {
                old.close();
            }
            ensure_reaper();
            let mut error = None;
            if explicit.as_ref().and_then(|c| c.remember) == Some(true) {
                if let Err(e) = secret::remember(source_id, &creds) {
                    error = Some(format!("Connected, but the credentials could not be saved: {e}"));
                }
            }
            if creds.password.is_some() || entry.no_auth {
                discover::update_cached(source_id, |e| {
                    if let Some(ds) = e.ds.as_mut() {
                        if creds.password.is_some() {
                            ds.has_password = true;
                        }
                        if ds.version.is_none() && !version.is_empty() {
                            ds.version = Some(version.clone());
                        }
                    }
                });
            }
            log::info!("data: connected to {source_id} ({}) in {latency} ms", entry.ds().engine.as_str());
            ConnectResult { ok: true, error, needs_credentials: None, server_version: Some(version), latency_ms: Some(latency) }
        }
        Err(e) => {
            if remote_host.is_some() && sessions().lock().get(source_id).is_none() {
                crate::remote::close_tunnel(source_id);
            }
            let needs = e.auth || (creds.password.is_none() && !entry.no_auth && e.message.to_lowercase().contains("password"));
            ConnectResult { ok: false, error: Some(e.message), needs_credentials: needs.then_some(true), ..Default::default() }
        }
    }
}

/// The live session, connecting with known credentials when needed.
pub async fn session(source_id: &str) -> Result<Arc<Session>, String> {
    let existing = sessions().lock().get(source_id).cloned();
    let s = match existing {
        Some(s) => s,
        None => {
            let last = last_creds()
                .lock()
                .get(source_id)
                .cloned()
                .map(|c| SourceCredentials { user: c.user, password: c.password, database: c.database, remember: None });
            let r = connect_inner(source_id, last, true).await;
            if !r.ok {
                let msg = r.error.unwrap_or_else(|| "Could not connect.".into());
                return Err(if r.needs_credentials == Some(true) { format!("{msg} — connect with credentials first.") } else { msg });
            }
            sessions().lock().get(source_id).cloned().ok_or_else(|| "Could not connect.".to_string())?
        }
    };
    s.sync_read_only(read_only(source_id));
    Ok(s)
}

pub fn get(source_id: &str) -> Option<Arc<Session>> {
    sessions().lock().get(source_id).cloned()
}

pub fn disconnect(source_id: &str) {
    let removed = sessions().lock().remove(source_id);
    if let Some(s) = removed {
        s.close();
        if s.remote_host.is_some() {
            crate::remote::close_tunnel(source_id);
        }
    }
}

/// Disconnect `s` only if it is still the live session of its source (the
/// reaper must not close a newer session that replaced the one it looked at).
fn disconnect_if_current(s: &Arc<Session>) -> bool {
    let removed = {
        let mut m = sessions().lock();
        match m.get(&s.source_id) {
            Some(cur) if Arc::ptr_eq(cur, s) => m.remove(&s.source_id),
            _ => None,
        }
    };
    match removed {
        Some(s) => {
            s.close();
            if s.remote_host.is_some() {
                crate::remote::close_tunnel(&s.source_id);
            }
            true
        }
        None => false,
    }
}

pub fn disconnect_all() {
    let all: Vec<Arc<Session>> = sessions().lock().drain().map(|(_, s)| s).collect();
    for s in all {
        s.close();
        if s.remote_host.is_some() {
            crate::remote::close_tunnel(&s.source_id);
        }
    }
}

pub fn set_read_only(source_id: &str, on: bool) {
    if let Some(s) = get(source_id) {
        s.set_read_only(on);
    }
}

/// Close idle connections every 30 s (sessions themselves stay, reconnecting on demand).
pub fn ensure_reaper() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.get().is_some() {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    if STARTED.set(()).is_err() {
        return;
    }
    rt.spawn(async {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let all: Vec<Arc<Session>> = sessions().lock().values().cloned().collect();
            for s in all {
                // a remote session with no open connection left is dropped with its
                // SSH tunnel; the next call reconnects (and re-tunnels) on demand
                if s.reap() == 0 && s.remote_host.is_some() {
                    disconnect_if_current(&s);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(user: Option<&str>, secret: Option<&str>, db: Option<&str>) -> SourceEntry {
        let mut e = discover::sqlite_entry(std::path::Path::new("C:\\x.db"), vec![]);
        if let Some(ds) = e.ds.as_mut() {
            ds.user = user.map(String::from);
            ds.database = db.map(String::from);
        }
        e.secret = secret.map(String::from);
        e
    }

    fn params(id: &str, engine: DbEngine) -> ConnParams {
        ConnParams {
            source_id: id.into(),
            engine,
            host: "127.0.0.1".into(),
            port: 1,
            user: None,
            password: None,
            database: None,
            file_path: None,
            ssl: SslPref::Disable,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        }
    }

    /// A session object without a server behind it (nothing connects until used).
    fn fake_session(id: &str, backend: Backend) -> Arc<Session> {
        let engine = match &backend {
            Backend::Mongo(_) => DbEngine::Mongodb,
            _ => DbEngine::Redis,
        };
        Arc::new(Session { source_id: id.into(), engine, version: String::new(), backend, params: params(id, engine), remote_host: None })
    }

    #[test]
    fn reaper_only_closes_the_session_it_looked_at() {
        let id = "test:reaper-race";
        let old = fake_session(id, Backend::Redis(RedisBackend::new(params(id, DbEngine::Redis), false)));
        let new = fake_session(id, Backend::Redis(RedisBackend::new(params(id, DbEngine::Redis), false)));
        // the user reconnected after the reaper picked `old`
        sessions().lock().insert(id.into(), new.clone());
        assert!(!disconnect_if_current(&old), "a newer session must survive");
        assert!(Arc::ptr_eq(&get(id).unwrap(), &new));
        assert!(disconnect_if_current(&new));
        assert!(get(id).is_none());
    }

    #[tokio::test]
    async fn guards_follow_a_read_only_flag_set_after_connecting() {
        // MongoDB / Redis guard their writes with the backend's copy of the
        // flag: a host switched to read-only later must reach it
        let id = "test:ro-sync";
        let m = fake_session(id, Backend::Mongo(MongoBackend::new(params(id, DbEngine::Mongodb), false)));
        m.sync_read_only(true);
        assert!(m.backend_read_only());
        let Backend::Mongo(b) = &m.backend else { unreachable!() };
        let q = b.command("app", "{ insert: 'x', documents: [ { a: 1 } ] }", 10, true).await;
        assert!(q.error.as_ref().is_some_and(|e| e.message.contains("read-only")), "{q:?}");
        let r = fake_session(id, Backend::Redis(RedisBackend::new(params(id, DbEngine::Redis), false)));
        r.sync_read_only(true);
        let Backend::Redis(b) = &r.backend else { unreachable!() };
        let q = b.console(0, "SET a b", 10, true).await;
        assert!(q.error.as_ref().is_some_and(|e| e.message.contains("read-only")), "{q:?}");
        r.sync_read_only(false);
        assert!(!r.backend_read_only());
    }

    #[test]
    fn credential_precedence() {
        let e = entry(Some("postgres"), Some("envpw"), Some("app"));
        // source defaults
        let c = resolve_creds(&e, None, None);
        assert_eq!((c.user.as_deref(), c.password.as_deref(), c.database.as_deref()), (Some("postgres"), Some("envpw"), Some("app")));
        // remembered wins
        let rem = Creds { user: Some("me".into()), password: Some("rpw".into()), database: None };
        let c = resolve_creds(&e, None, Some(&rem));
        assert_eq!((c.user.as_deref(), c.password.as_deref(), c.database.as_deref()), (Some("me"), Some("rpw"), Some("app")));
        // explicit wins over both
        let ex = SourceCredentials { user: Some("x".into()), password: Some("xp".into()), database: Some("d".into()), remember: None };
        let c = resolve_creds(&e, Some(&ex), Some(&rem));
        assert_eq!((c.user.as_deref(), c.password.as_deref(), c.database.as_deref()), (Some("x"), Some("xp"), Some("d")));
        // explicit user without password: the container's password is only reused for the same user
        let ex = SourceCredentials { user: Some("other".into()), password: None, database: None, remember: None };
        assert_eq!(resolve_creds(&e, Some(&ex), None).password, None);
        let ex = SourceCredentials { user: Some("postgres".into()), password: None, database: None, remember: None };
        assert_eq!(resolve_creds(&e, Some(&ex), None).password.as_deref(), Some("envpw"));
        // an explicit empty password is respected
        let ex = SourceCredentials { user: None, password: Some(String::new()), database: None, remember: None };
        assert_eq!(resolve_creds(&e, Some(&ex), None).password.as_deref(), Some(""));
    }
}
