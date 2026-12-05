//! devflow-data — the database Explorer backend.
//!
//! Discovers database sources (Docker containers, local Windows services,
//! saved connections, SQLite files), connects to them with pooled, timed-out
//! connections (PostgreSQL, MySQL/MariaDB, SQLite, MongoDB, Redis) and
//! serves the `data:*` channels of `src/shared/data.ts` (section "explorer").
//!
//! Safety rules enforced here (never trust the renderer):
//! * identifiers are quoted per engine, values are always bound parameters;
//! * read-only sources refuse every write path (edits, writes in queries,
//!   create/drop database, create user, Redis deletes) and also run their
//!   sessions in the engine's read-only mode;
//! * DROP / TRUNCATE / ALTER … DROP / DELETE or UPDATE without WHERE are not
//!   executed without `confirmDestructive`;
//! * passwords are never logged, never put on a command line, and are stored
//!   only DPAPI-encrypted.

pub mod cell;
pub mod conn;
pub mod discover;
pub mod export;
pub mod filter;
pub mod ident;
pub mod lite;
pub mod model;
pub mod mongo;
pub mod my;
pub mod pg;
pub mod rds;
pub mod remote;
pub mod secret;
pub mod session;
pub mod shell;
pub mod sqltext;

#[cfg(test)]
mod it;

use std::path::PathBuf;
use std::time::Duration;

use devflow_core::host::{host, FileFilter};
use devflow_core::{handle, license, Args, Value};

use conn::{DEFAULT_MAX_ROWS, HARD_MAX_ROWS};
use ident::Dialect;
use model::*;
use session::Backend;

fn guest() -> bool {
    license::is_guest()
}

fn ensure_writable(source_id: &str) -> Result<(), String> {
    if remote::host_read_only(source_id) {
        Err("This server is read-only — changes to its databases are disabled.".into())
    } else if secret::read_only(source_id) {
        Err("This source is read-only — turn read-only off to make changes.".into())
    } else {
        Ok(())
    }
}

fn db_arg(a: &Args, i: usize) -> String {
    a.opt_str(i).unwrap_or_default()
}

fn dialect(engine: DbEngine) -> Option<Dialect> {
    match engine {
        DbEngine::Postgres => Some(Dialect::Pg),
        DbEngine::Mysql | DbEngine::Mariadb => Some(Dialect::My),
        DbEngine::Sqlite => Some(Dialect::Lite),
        _ => None,
    }
}

/// MySQL / MongoDB need a database for object-level calls: the argument, else the source default.
fn need_db(s: &session::Session, db: &str) -> Result<String, String> {
    if !db.is_empty() {
        return Ok(db.to_string());
    }
    s.params.database.clone().filter(|d| !d.is_empty()).ok_or_else(|| "Choose a database first.".to_string())
}

fn redis_db(db: &str) -> i64 {
    shell::redis_db_index(db).unwrap_or(0)
}

/// SQLite: the schema argument (main / attached name) wins over the database argument.
fn lite_db<'a>(db: &'a str, schema: Option<&'a str>) -> &'a str {
    schema.filter(|x| !x.is_empty()).unwrap_or(db)
}

// ------------------------------------------------------------------ operations

async fn server_info(id: &str) -> Result<ServerInfo, String> {
    let s = session::session(id).await?;
    match &s.backend {
        Backend::Pg(b) => b.server_info().await,
        Backend::My(b) => b.server_info().await,
        Backend::Lite(b) => b.server_info().await,
        Backend::Mongo(b) => b.server_info().await,
        Backend::Redis(b) => b.server_info().await,
    }
}

async fn databases(id: &str) -> Result<Vec<DbInfo>, String> {
    let s = session::session(id).await?;
    match &s.backend {
        Backend::Pg(b) => b.databases().await,
        Backend::My(b) => b.databases().await,
        Backend::Lite(b) => b.databases().await,
        Backend::Mongo(b) => b.databases().await,
        Backend::Redis(b) => b.databases().await,
    }
}

async fn schema(id: &str, db: &str) -> Result<Vec<SchemaNode>, String> {
    let s = session::session(id).await?;
    match &s.backend {
        Backend::Pg(b) => b.schema(db).await,
        Backend::My(b) => b.schema(&need_db(&s, db)?).await,
        Backend::Lite(b) => b.schema(db).await,
        Backend::Mongo(b) => b.schema(&need_db(&s, db)?).await,
        Backend::Redis(b) => b.schema().await,
    }
}

async fn structure(id: &str, db: &str, schema: Option<String>, object: &str) -> Result<TableStructure, String> {
    ident::check_ident(object, "Table")?;
    let s = session::session(id).await?;
    match &s.backend {
        Backend::Pg(b) => b.structure(db, schema.as_deref(), object).await,
        Backend::My(b) => b.structure(&need_db(&s, db)?, object).await,
        Backend::Lite(b) => b.structure(lite_db(db, schema.as_deref()), object).await,
        Backend::Mongo(b) => b.structure(&need_db(&s, db)?, object).await,
        Backend::Redis(_) => Err("Redis keyspaces have no table structure — use the key browser.".into()),
    }
}

async fn rows(id: &str, db: &str, schema: Option<String>, object: &str, req: RowsRequest) -> Result<RowsResult, String> {
    ident::check_ident(object, "Table")?;
    let s = session::session(id).await?;
    match &s.backend {
        Backend::Pg(b) => b.rows(db, schema.as_deref(), object, &req).await,
        Backend::My(b) => b.rows(&need_db(&s, db)?, object, &req).await,
        Backend::Lite(b) => b.rows(lite_db(db, schema.as_deref()), object, &req).await,
        Backend::Mongo(b) => b.rows(&need_db(&s, db)?, object, &req).await,
        Backend::Redis(_) => Err("Use the key browser for Redis keyspaces.".into()),
    }
}

async fn edit(id: &str, db: &str, schema: Option<String>, object: &str, edits: Vec<RowEdit>) -> EditResult {
    if guest() {
        return EditResult::fail(license::GUEST_ACTION_ERROR);
    }
    if let Err(e) = ensure_writable(id).and_then(|_| ident::check_ident(object, "Table")) {
        return EditResult::fail(e);
    }
    if edits.is_empty() {
        return EditResult { ok: true, affected: 0, error: None, sql: Some(vec![]) };
    }
    let s = match session::session(id).await {
        Ok(s) => s,
        Err(e) => return EditResult::fail(e),
    };
    match &s.backend {
        Backend::Pg(b) => b.edit(db, schema.as_deref(), object, &edits).await,
        Backend::My(b) => match need_db(&s, db) {
            Ok(d) => b.edit(&d, object, &edits).await,
            Err(e) => EditResult::fail(e),
        },
        Backend::Lite(b) => b.edit(lite_db(db, schema.as_deref()), object, &edits).await,
        Backend::Mongo(b) => match need_db(&s, db) {
            Ok(d) => b.edit(&d, object, &edits).await,
            Err(e) => EditResult::fail(e),
        },
        Backend::Redis(_) => EditResult::fail("Redis values are edited from the key browser."),
    }
}

/// `data:query`: SQL engines split + guard (read-only, destructive) + run;
/// MongoDB takes a command document, Redis a console script.
async fn query(id: &str, db: &str, sql: &str, opts: QueryOptions) -> QueryResult {
    if guest() {
        return QueryResult::fail(license::GUEST_ACTION_ERROR);
    }
    let max_rows = opts.max_rows.unwrap_or(DEFAULT_MAX_ROWS).clamp(1, HARD_MAX_ROWS);
    let confirm = opts.confirm_destructive == Some(true);
    let s = match session::session(id).await {
        Ok(s) => s,
        Err(e) => return QueryResult::fail(e),
    };
    let read_only = session::read_only(id);
    match &s.backend {
        Backend::Mongo(b) => {
            return match need_db(&s, db) {
                Ok(d) => b.command(&d, sql, max_rows, confirm).await,
                Err(e) => QueryResult::fail(e),
            }
        }
        Backend::Redis(b) => return b.console(redis_db(db), sql, max_rows, confirm).await,
        _ => {}
    }
    let Some(d) = dialect(s.engine) else { return QueryResult::fail("Unsupported engine.") };
    let stmts = sqltext::split_statements(sql, d);
    if stmts.is_empty() {
        return QueryResult::fail("Nothing to run.");
    }
    if read_only {
        if let Some(w) = stmts.iter().find(|st| sqltext::is_write(&st.text, d)) {
            let verb = sqltext::main_verb(&sqltext::tokens(&w.text, d));
            return QueryResult::fail(if remote::host_read_only(id) {
                format!("This server is read-only — {verb} statements are blocked.")
            } else {
                format!("This source is read-only — {verb} statements are blocked. Turn read-only off to run them.")
            });
        }
    }
    if !confirm {
        let flagged: Vec<(String, String)> =
            stmts.iter().filter_map(|st| sqltext::destructive_reason(&st.text, d).map(|r| (r, st.text.clone()))).collect();
        if !flagged.is_empty() {
            let mut reasons: Vec<String> = flagged.iter().map(|(r, _)| r.clone()).collect();
            reasons.dedup();
            return QueryResult {
                ok: false,
                sets: vec![],
                error: None,
                needs_confirmation: Some(NeedsConfirmation {
                    reason: format!("Destructive statement{} detected: {}.", if flagged.len() > 1 { "s" } else { "" }, reasons.join(", ")),
                    statements: flagged.into_iter().map(|(_, t)| t).collect(),
                }),
            };
        }
    }
    match &s.backend {
        Backend::Pg(b) => b.query(db, sql, &stmts, max_rows).await,
        Backend::My(b) => b.query(db, sql, &stmts, max_rows).await,
        Backend::Lite(b) => b.query(sql, &stmts, max_rows).await,
        _ => QueryResult::fail("Unsupported engine."),
    }
}

async fn cancel(id: &str) -> ActionResult {
    let Some(s) = session::get(id) else { return ActionResult::fail("Not connected.") };
    let r = match &s.backend {
        Backend::Pg(b) => b.cancel().await,
        Backend::My(b) => b.cancel().await,
        Backend::Lite(b) => Ok(b.cancel()),
        Backend::Mongo(_) => Err("Cancelling isn't supported for MongoDB — operations time out on their own.".into()),
        Backend::Redis(_) => Err("Redis commands can't be cancelled.".into()),
    };
    match r {
        Ok(true) => ActionResult::success(),
        Ok(false) => ActionResult::fail("No query is running."),
        Err(e) => ActionResult::fail(e),
    }
}

async fn export(id: &str, db: &str, schema: Option<String>, object: &str, format: ExportFormat) -> ExportResult {
    if guest() {
        return ExportResult::fail(license::GUEST_ACTION_ERROR);
    }
    if let Err(e) = ident::check_ident(object, "Table") {
        return ExportResult::fail(e);
    }
    let s = match session::session(id).await {
        Ok(s) => s,
        Err(e) => return ExportResult::fail(e),
    };
    if matches!(s.backend, Backend::Redis(_)) {
        return ExportResult::fail("Export isn't available for Redis keyspaces.");
    }
    if matches!(s.backend, Backend::Mongo(_)) && format == ExportFormat::Sql {
        return ExportResult::fail("SQL export isn't available for MongoDB — use JSON or CSV.");
    }
    let name = export::default_file_name(object, format);
    let filter = FileFilter::new(&format.ext().to_uppercase(), &[format.ext()]);
    let picked = tokio::task::spawn_blocking(move || host().save_file("Export", &name, &[filter])).await.ok().flatten();
    let Some(path) = picked else { return ExportResult::fail("Cancelled.") };
    match run_export(&s, db, schema.as_deref(), object, format, &path).await {
        Ok(rows) => ExportResult { ok: true, error: None, path: Some(path.to_string_lossy().into_owned()), rows: Some(rows) },
        Err(e) => {
            let _ = std::fs::remove_file(&path);
            ExportResult::fail(e)
        }
    }
}

async fn run_export(s: &session::Session, db: &str, schema: Option<&str>, object: &str, format: ExportFormat, path: &std::path::Path) -> Result<u64, String> {
    let d = dialect(s.engine).unwrap_or(Dialect::Pg);
    match &s.backend {
        Backend::Pg(b) => {
            let table = ident::qualified(d, Some(schema.filter(|x| !x.is_empty()).unwrap_or("public")), object);
            let mut w = export::ExportWriter::create(path, format, d, table)?;
            b.export(db, schema, object, &mut w).await?;
            w.finish()
        }
        Backend::My(b) => {
            let dbn = need_db(s, db)?;
            let mut w = export::ExportWriter::create(path, format, d, ident::qualified(d, Some(&dbn), object))?;
            b.export(&dbn, object, &mut w).await?;
            w.finish()
        }
        Backend::Lite(b) => {
            let w = export::ExportWriter::create(path, format, d, ident::quote_ident(d, object))?;
            let (w, _) = b.export(lite_db(db, schema), object, w).await?;
            w.finish()
        }
        Backend::Mongo(b) => {
            let dbn = need_db(s, db)?;
            let mut w = export::ExportWriter::create(path, format, Dialect::Pg, object.to_string())?;
            b.export(&dbn, object, &mut w, format == ExportFormat::Json).await?;
            w.finish()
        }
        Backend::Redis(_) => Err("Export isn't available for Redis.".into()),
    }
}

async fn create_database(id: &str, name: &str) -> ActionResult {
    if guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    if let Err(e) = ensure_writable(id).and_then(|_| ident::validate_db_name(name)) {
        return ActionResult::fail(e);
    }
    let s = match session::session(id).await {
        Ok(s) => s,
        Err(e) => return ActionResult::fail(e),
    };
    let r = match &s.backend {
        Backend::Pg(b) => b.create_database(name).await,
        Backend::My(b) => b.create_database(name).await,
        Backend::Lite(_) => Err("A SQLite file is a single database — create a new file instead.".into()),
        Backend::Mongo(_) => Err(
            "MongoDB creates a database when its first collection is written — select the new name and run { \"create\": \"my_collection\" } in the query tab."
                .into(),
        ),
        Backend::Redis(_) => Err("Redis has a fixed set of numbered databases (db0…dbN).".into()),
    };
    if r.is_ok() {
        devflow_core::activity(devflow_core::types::ActivityLevel::Ok, "Database Created", &format!("{name} on {}", s.source_id));
    }
    ActionResult::from_result(r)
}

async fn drop_database(id: &str, name: &str) -> ActionResult {
    if guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    if let Err(e) = ensure_writable(id).and_then(|_| ident::validate_db_name(name)) {
        return ActionResult::fail(e);
    }
    let s = match session::session(id).await {
        Ok(s) => s,
        Err(e) => return ActionResult::fail(e),
    };
    let r = match &s.backend {
        Backend::Pg(b) => {
            if name.starts_with("template") || name == "postgres" {
                Err("System databases can't be dropped.".into())
            } else {
                b.drop_database(name).await
            }
        }
        Backend::My(b) => b.drop_database(name).await,
        Backend::Lite(_) => Err("Delete the SQLite file instead.".into()),
        Backend::Mongo(b) => b.drop_database(name).await,
        Backend::Redis(_) => Err("Redis databases can't be dropped (FLUSHDB in the console empties one).".into()),
    };
    if r.is_ok() {
        devflow_core::activity(devflow_core::types::ActivityLevel::Warn, "Database Dropped", &format!("{name} on {}", s.source_id));
    }
    ActionResult::from_result(r)
}

async fn users(id: &str) -> Result<Vec<DbUser>, String> {
    let s = session::session(id).await?;
    match &s.backend {
        Backend::Pg(b) => b.users().await,
        Backend::My(b) => b.users().await,
        Backend::Lite(_) => Ok(vec![]),
        Backend::Mongo(b) => b.users().await,
        Backend::Redis(b) => b.users().await,
    }
}

async fn create_user(id: &str, u: NewDbUser) -> ActionResult {
    if guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let check = ensure_writable(id)
        .and_then(|_| ident::validate_user_name(&u.name))
        .and_then(|_| if u.password.is_empty() { Err("A password is required.".to_string()) } else { Ok(()) })
        .and_then(|_| if u.password.contains('\0') { Err("The password contains a NUL character.".to_string()) } else { Ok(()) })
        .and_then(|_| match u.database.as_deref().filter(|d| !d.is_empty()) {
            Some(d) => ident::check_ident(d, "Database"),
            None => Ok(()),
        });
    if let Err(e) = check {
        return ActionResult::fail(e);
    }
    let s = match session::session(id).await {
        Ok(s) => s,
        Err(e) => return ActionResult::fail(e),
    };
    let r = match &s.backend {
        Backend::Pg(b) => b.create_user(&u).await,
        Backend::My(b) => b.create_user(&u).await,
        Backend::Lite(_) => Err("SQLite has no users.".into()),
        Backend::Mongo(b) => b.create_user(&u).await,
        Backend::Redis(b) => b.create_user(&u).await,
    };
    if r.is_ok() {
        devflow_core::activity(devflow_core::types::ActivityLevel::Ok, "Database User Created", &format!("{} on {}", u.name, s.source_id));
    }
    ActionResult::from_result(r)
}

async fn open_shell(id: &str, database: Option<String>) -> ShellResult {
    if guest() {
        return ShellResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(entry) = discover::get(id).await else { return ShellResult::fail("Unknown source — refresh the list.") };
    // the live session's credentials if connected, else what we would connect with
    let creds = match session::get(id) {
        Some(s) => secret::Creds { user: s.params.user.clone(), password: s.params.password.clone(), database: s.params.database.clone() },
        None => session::resolve_creds(&entry, None, secret::remembered(id).as_ref()),
    };
    let db = database.filter(|d| !d.is_empty()).or_else(|| creds.database.clone());
    let built = tokio::task::spawn_blocking(move || shell::spec_for(&entry, &creds, db.as_deref())).await;
    let spec = match built {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return ShellResult::fail(e),
        Err(e) => return ShellResult::fail(e.to_string()),
    };
    match devflow_core::call("term:create", vec![shell::term_options(&spec)]).await {
        Ok(v) => serde_json::from_value::<ShellResult>(v).unwrap_or_else(|e| ShellResult::fail(format!("Unexpected terminal reply: {e}"))),
        Err(e) => ShellResult::fail(e),
    }
}

/// `data:startSource`: `docker start` / `Start-Service` (elevated via UAC when needed).
async fn start_source(id: &str) -> ActionResult {
    if guest() {
        return ActionResult::fail(license::GUEST_ACTION_ERROR);
    }
    let Some(entry) = discover::get(id).await else { return ActionResult::fail("Unknown source — refresh the list.") };
    let ds = entry.ds().clone();
    if ds.status == SourceStatus::Running {
        return ActionResult::success();
    }
    let r = match ds.origin {
        SourceOrigin::Docker => start_container(&ds).await,
        SourceOrigin::Service => start_service(ds.service_name.as_deref().unwrap_or("")).await,
        SourceOrigin::Remote => remote::start(&entry).await,
        _ => Err("This source can't be started from DevFlow.".into()),
    };
    if r.is_ok() {
        // container ports may be assigned at start: refresh the list
        discover::rescan().await;
        session::disconnect(id);
        devflow_core::activity(devflow_core::types::ActivityLevel::Info, "Database Started", &ds.name);
    }
    ActionResult::from_result(r)
}

async fn start_container(ds: &DataSource) -> Result<(), String> {
    let name = ds.container_name.clone().unwrap_or_else(|| ds.name.clone());
    let out = discover::docker(&["start", &name], Duration::from_secs(60)).await.ok_or("Docker is not installed (the docker command was not found).")?;
    if !out.ok() {
        let msg = out.combined();
        let lower = msg.to_lowercase();
        return Err(if lower.contains("daemon") || lower.contains("pipe") || lower.contains("cannot connect") {
            "Docker is not running — start Docker Desktop first.".to_string()
        } else if msg.is_empty() {
            "docker start failed.".to_string()
        } else {
            msg.lines().last().unwrap_or(&msg).to_string()
        });
    }
    // wait (bounded) until the published port accepts connections
    if let (Some(h), Some(p)) = (ds.host.clone(), ds.port) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(500), tokio::net::TcpStream::connect(format!("{h}:{p}"))).await {
                tokio::time::sleep(Duration::from_millis(400)).await; // the server may still be initialising
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    Ok(())
}

fn valid_service_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 80 && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

async fn ps(script: &str, timeout: Duration) -> devflow_core::proc::Output {
    devflow_core::proc::run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", script], None, timeout).await
}

async fn start_service(name: &str) -> Result<(), String> {
    if !valid_service_name(name) {
        return Err("Invalid service name.".into());
    }
    let first = ps(&format!("Start-Service -Name '{name}' -ErrorAction Stop"), Duration::from_secs(40)).await;
    if !first.ok() {
        let err = first.stderr.to_lowercase();
        let denied = ["denied", "access", "elevat", "privilege", "permission", "cannot open"].iter().any(|k| err.contains(k));
        if !denied {
            let line = first.stderr.lines().find(|l| !l.trim().is_empty()).unwrap_or("Start-Service failed.").trim().to_string();
            return Err(line);
        }
        // not elevated: ask Windows for administrator rights (UAC prompt) for just this start
        let elevated = ps(
            &format!(
                "try {{ $p = Start-Process -FilePath 'sc.exe' -ArgumentList @('start', '{name}') -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ErrorAction Stop; exit $p.ExitCode }} catch {{ exit 1223 }}"
            ),
            Duration::from_secs(120),
        )
        .await;
        if elevated.code == Some(1223) {
            return Err("Starting the service needs administrator rights and the Windows prompt was declined.".into());
        }
        // sc.exe 1056 = already running
        if !(elevated.ok() || elevated.code == Some(1056)) {
            return Err(format!(
                "The service could not be started (sc.exe exit code {}).",
                elevated.code.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
            ));
        }
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let st = ps(&format!("(Get-Service -Name '{name}' -ErrorAction Stop).Status.ToString()"), Duration::from_secs(10)).await.stdout.trim().to_string();
        if st.eq_ignore_ascii_case("Running") {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            return Err(format!("The service did not reach Running (state: {}).", if st.is_empty() { "unknown" } else { &st }));
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

// ------------------------------------------------------------------ credential check (Connections page)

/// Outcome of [`auth_test`]: a real login with the saved credentials, made
/// from this machine exactly like the project's own app would connect.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthTestResult {
    pub ok: bool,
    /// the server rejected the credentials (vs. a network / TLS / timeout error)
    pub auth_failed: bool,
    pub message: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Log in to a Postgres / MySQL / MariaDB server with a renderer `DbConnection`
/// (`kind`, `host`, `port`, `user`, `password`, `database`, `sslMode`,
/// `connectTimeout` in seconds) and disconnect again.
pub async fn auth_test(v: &Value) -> AuthTestResult {
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let engine = match s("kind").as_str() {
        "mysql" => DbEngine::Mysql,
        "mariadb" => DbEngine::Mariadb,
        _ => DbEngine::Postgres,
    };
    let secs = v.get("connectTimeout").and_then(Value::as_f64).filter(|n| *n > 0.0).unwrap_or(5.0);
    let opt = |k: &str| Some(s(k)).filter(|x| !x.is_empty());
    let p = conn::ConnParams {
        source_id: format!("auth-test:{}", s("id")),
        engine,
        host: opt("host").unwrap_or_else(|| "127.0.0.1".into()),
        port: v.get("port").and_then(Value::as_u64).and_then(|n| u16::try_from(n).ok()).unwrap_or(0),
        user: opt("user"),
        password: Some(s("password")),
        database: opt("database"),
        file_path: None,
        ssl: conn::SslPref::parse(opt("sslMode").as_deref()),
        connect_timeout: Duration::from_secs_f64(secs.clamp(1.0, 60.0)),
    };
    let start = std::time::Instant::now();
    let res = match engine {
        DbEngine::Mysql | DbEngine::Mariadb => {
            let b = my::MyBackend::new(p, true);
            let r = b.connect().await;
            b.close();
            r
        }
        _ => {
            let b = pg::PgBackend::new(p, true);
            let r = b.connect().await;
            b.close();
            r
        }
    };
    let latency_ms = start.elapsed().as_millis() as u64;
    match res {
        Ok(version) => AuthTestResult { ok: true, auth_failed: false, message: String::new(), latency_ms, version: Some(version) },
        Err(e) => AuthTestResult { ok: false, auth_failed: e.auth, message: e.message, latency_ms, version: None },
    }
}

// ------------------------------------------------------------------ registration

fn creds_arg(a: &Args, i: usize) -> Option<SourceCredentials> {
    match a.raw(i) {
        Value::Object(_) => a.opt(i),
        _ => None,
    }
}

fn delete_fail(e: impl Into<String>) -> DeleteResult {
    DeleteResult { ok: false, error: Some(e.into()), deleted: None }
}

pub fn register() {
    // crate-to-crate: devflow-projects' connections:test calls this through the registry
    handle("internal:data.authTest", |a: Args| async move { Ok(auth_test(a.raw(0)).await) });
    handle("data:sources", |_a: Args| async move { Ok(discover::list(false).await) });
    handle("data:rescan", |_a: Args| async move { Ok(discover::list(true).await) });
    handle("data:addSqlite", |_a: Args| async move {
        if guest() {
            return Err(license::GUEST_ACTION_ERROR.to_string());
        }
        let filters = [FileFilter::new("SQLite database", &["db", "sqlite", "sqlite3", "db3"]), FileFilter::new("All files", &["*"])];
        let picked: Option<PathBuf> =
            tokio::task::spawn_blocking(move || host().pick_file("Open SQLite database", &filters, None)).await.map_err(|e| e.to_string())?;
        let Some(path) = picked else { return Ok(Value::Null) };
        let e = discover::add_sqlite(&path)?;
        serde_json::to_value(e.ds()).map_err(|e| e.to_string())
    });
    handle("data:connect", |a: Args| async move {
        let id = a.str(0)?;
        if guest() {
            return Ok(ConnectResult { ok: false, error: Some(license::GUEST_ACTION_ERROR.into()), ..Default::default() });
        }
        Ok(session::connect(&id, creds_arg(&a, 1)).await)
    });
    handle("data:disconnect", |a: Args| async move {
        let id = a.str(0)?;
        session::forget_last(&id);
        session::disconnect(&id);
        Ok(Value::Null)
    });
    handle("data:forgetCredentials", |a: Args| async move {
        let id = a.str(0)?;
        if guest() {
            return Ok(ActionResult::fail(license::GUEST_ACTION_ERROR));
        }
        secret::forget(&id);
        session::forget_last(&id);
        session::disconnect(&id);
        discover::update_cached(&id, |e| {
            let known = e.secret.is_some();
            if let Some(ds) = e.ds.as_mut() {
                ds.has_password = known;
            }
        });
        Ok(ActionResult::success())
    });
    handle("data:setReadOnly", |a: Args| async move {
        let id = a.str(0)?;
        let on: bool = a.opt(1).unwrap_or(false);
        if guest() {
            return Ok(ActionResult::fail(license::GUEST_ACTION_ERROR));
        }
        secret::set_read_only(&id, on);
        // a read-only server keeps its sources read-only whatever the user flag says
        let effective = session::read_only(&id);
        session::set_read_only(&id, effective);
        discover::update_cached(&id, |e| {
            if let Some(ds) = e.ds.as_mut() {
                ds.read_only = effective;
            }
        });
        Ok(ActionResult::success())
    });
    handle("data:startSource", |a: Args| async move { Ok(start_source(&a.str(0)?).await) });
    handle("data:serverInfo", |a: Args| async move { server_info(&a.str(0)?).await });
    handle("data:databases", |a: Args| async move { databases(&a.str(0)?).await });
    handle("data:schema", |a: Args| async move { schema(&a.str(0)?, &db_arg(&a, 1)).await });
    handle("data:structure", |a: Args| async move { structure(&a.str(0)?, &db_arg(&a, 1), a.opt_str(2), &a.str(3)?).await });
    handle("data:rows", |a: Args| async move {
        // a malformed request is an error — falling back to the default would
        // silently drop the filters the user sees as applied
        let req: RowsRequest = match a.raw(4) {
            Value::Null => RowsRequest::default(),
            _ => a.get(4)?,
        };
        rows(&a.str(0)?, &db_arg(&a, 1), a.opt_str(2), &a.str(3)?, req).await
    });
    handle("data:edit", |a: Args| async move {
        let edits: Vec<RowEdit> = a.get(4)?;
        Ok(edit(&a.str(0)?, &db_arg(&a, 1), a.opt_str(2), &a.str(3)?, edits).await)
    });
    handle("data:query", |a: Args| async move {
        let opts: QueryOptions = a.opt(3).unwrap_or_default();
        Ok(query(&a.str(0)?, &db_arg(&a, 1), &a.opt_str(2).unwrap_or_default(), opts).await)
    });
    handle("data:cancel", |a: Args| async move { Ok(cancel(&a.str(0)?).await) });
    handle("data:export", |a: Args| async move {
        let format: ExportFormat = a.get(4)?;
        Ok(export(&a.str(0)?, &db_arg(&a, 1), a.opt_str(2), &a.str(3)?, format).await)
    });
    handle("data:createDatabase", |a: Args| async move { Ok(create_database(&a.str(0)?, &a.opt_str(1).unwrap_or_default()).await) });
    handle("data:dropDatabase", |a: Args| async move { Ok(drop_database(&a.str(0)?, &a.opt_str(1).unwrap_or_default()).await) });
    handle("data:users", |a: Args| async move { users(&a.str(0)?).await });
    handle("data:createUser", |a: Args| async move {
        let u: NewDbUser = a.get(1)?;
        Ok(create_user(&a.str(0)?, u).await)
    });
    handle("data:openShell", |a: Args| async move { Ok(open_shell(&a.str(0)?, a.opt_str(1)).await) });
    handle("data:redisScan", |a: Args| async move {
        let id = a.str(0)?;
        let db: i64 = a.opt(1).unwrap_or(0);
        let s = session::session(&id).await?;
        let Backend::Redis(b) = &s.backend else { return Err("Not a Redis source.".into()) };
        b.scan(db, &a.opt_str(2).unwrap_or_default(), &a.opt_str(3).unwrap_or_default(), a.opt::<u64>(4).unwrap_or(200)).await
    });
    handle("data:redisGet", |a: Args| async move {
        let id = a.str(0)?;
        let db: i64 = a.opt(1).unwrap_or(0);
        let key = a.str(2)?;
        let s = session::session(&id).await?;
        let Backend::Redis(b) = &s.backend else { return Err("Not a Redis source.".into()) };
        b.get(db, &key).await
    });
    handle("data:redisDelete", |a: Args| async move {
        let id = a.str(0)?;
        if guest() {
            return Ok(delete_fail(license::GUEST_ACTION_ERROR));
        }
        if let Err(e) = ensure_writable(&id) {
            return Ok(delete_fail(e));
        }
        let db: i64 = a.opt(1).unwrap_or(0);
        let keys: Vec<String> = a.opt(2).unwrap_or_default();
        let s = match session::session(&id).await {
            Ok(s) => s,
            Err(e) => return Ok(delete_fail(e)),
        };
        let Backend::Redis(b) = &s.backend else { return Ok(delete_fail("Not a Redis source.")) };
        Ok(match b.delete(db, &keys).await {
            Ok(n) => DeleteResult { ok: true, error: None, deleted: Some(n) },
            Err(e) => delete_fail(e),
        })
    });
    handle("data:mongoFind", |a: Args| async move {
        let id = a.str(0)?;
        let db = a.str(1)?;
        let coll = a.str(2)?;
        let req: MongoFindRequest = a.get(3)?;
        let s = session::session(&id).await?;
        let Backend::Mongo(b) = &s.backend else { return Err("Not a MongoDB source.".into()) };
        b.find(&db, &coll, &req).await
    });
}

pub async fn start() {
    session::ensure_reaper();
}

pub async fn shutdown() {
    session::disconnect_all();
}

/// Every channel this crate registers (the `data*` methods of `DataApi`).
pub const CHANNELS: [&str; 26] = [
    "data:sources",
    "data:rescan",
    "data:addSqlite",
    "data:connect",
    "data:disconnect",
    "data:forgetCredentials",
    "data:setReadOnly",
    "data:startSource",
    "data:serverInfo",
    "data:databases",
    "data:schema",
    "data:structure",
    "data:rows",
    "data:edit",
    "data:query",
    "data:cancel",
    "data:export",
    "data:createDatabase",
    "data:dropDatabase",
    "data:users",
    "data:createUser",
    "data:openShell",
    "data:redisScan",
    "data:redisGet",
    "data:redisDelete",
    "data:mongoFind",
];

#[cfg(test)]
mod auth_test_tests {
    use super::*;

    /// Needs a Postgres on 127.0.0.1:5432; run with `--ignored`. A bogus user must
    /// come back as a credential failure (not ok, not a network error).
    #[tokio::test]
    #[ignore]
    async fn bogus_user_is_an_auth_failure() {
        let v = serde_json::json!({ "kind": "postgres", "host": "127.0.0.1", "port": 5432, "user": "devflow_probe_no_such_user", "password": "x", "database": "postgres", "sslMode": "disable", "connectTimeout": 5 });
        let r = auth_test(&v).await;
        println!("{r:?}");
        assert!(!r.ok);
        assert!(r.auth_failed, "{r:?}");
    }

    #[tokio::test]
    async fn closed_port_is_not_an_auth_failure() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let v = serde_json::json!({ "kind": "postgres", "host": "127.0.0.1", "port": port, "user": "u", "password": "p", "sslMode": "disable", "connectTimeout": 2 });
        let r = auth_test(&v).await;
        assert!(!r.ok && !r.auth_failed, "{r:?}");
        let v = serde_json::json!({ "kind": "mysql", "host": "127.0.0.1", "port": port, "user": "u", "password": "p", "connectTimeout": 2 });
        let r = auth_test(&v).await;
        assert!(!r.ok && !r.auth_failed, "{r:?}");
    }
}
