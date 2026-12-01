//! Interactive database shells (psql / mysql / mariadb / mongosh / redis-cli /
//! sqlite3) opened in the app's terminal (`term:create`, shell "custom").
//!
//! Secrets never appear on a command line: they travel in the terminal
//! process environment and reach containers through a bare `docker exec -e NAME`
//! (docker copies the value from its own environment).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::discover::SourceEntry;
use crate::model::*;
use crate::secret::Creds;

/// Env var carrying a full MongoDB URI into mongosh (read via `process.env`).
pub const MONGO_URI_ENV: &str = "DEVFLOW_MONGO_URI";
const MONGO_EVAL: &str = "db = connect(process.env.DEVFLOW_MONGO_URI)";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSpec {
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub title: String,
}

fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `mongodb://user:pw@host:port/db?authSource=admin`
pub fn mongo_uri(host: &str, port: u16, user: Option<&str>, password: Option<&str>, db: Option<&str>) -> String {
    let auth = match (user.filter(|u| !u.is_empty()), password) {
        (Some(u), Some(p)) => format!("{}:{}@", enc(u), enc(p)),
        (Some(u), None) => format!("{}@", enc(u)),
        _ => String::new(),
    };
    let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_string() };
    let db = db.filter(|d| !d.is_empty()).map(enc).unwrap_or_default();
    let q = if auth.is_empty() { String::new() } else { "?authSource=admin".to_string() };
    format!("mongodb://{auth}{host}:{port}/{db}{q}")
}

fn s(v: &str) -> String {
    v.to_string()
}

/// psql's `-d` value. A name containing `=` (or a `postgres://` URI) would be
/// read by libpq as a whole connection string — a database named
/// `host=evil.example dbname=x` would send the password elsewhere — so such
/// names travel as an explicit, escaped `dbname='…'` conninfo.
pub fn pg_dbname_arg(db: &str) -> String {
    let lower = db.to_ascii_lowercase();
    if db.contains('=') || lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        format!("dbname='{}'", db.replace('\\', "\\\\").replace('\'', "\\'"))
    } else {
        db.to_string()
    }
}

/// mysql / mariadb client: the database as an option, never a bare positional
/// argument (a database named `--execute=…` would otherwise be an option).
pub fn my_database_arg(db: &str) -> String {
    format!("--database={db}")
}

/// Shell inside a database container.
pub fn docker_shell(engine: DbEngine, container: &str, creds: &Creds, db: Option<&str>, container_port: Option<u16>) -> ShellSpec {
    let mut env = BTreeMap::new();
    let mut cmd = vec![s("docker"), s("exec"), s("-it")];
    let user = creds.user.clone().filter(|u| !u.is_empty());
    let pw = creds.password.clone();
    let db = db.filter(|d| !d.is_empty());
    let title;
    match engine {
        DbEngine::Postgres => {
            if let Some(p) = pw {
                env.insert(s("PGPASSWORD"), p);
                cmd.extend([s("-e"), s("PGPASSWORD")]);
            }
            cmd.extend([s(container), s("psql"), s("-U"), user.unwrap_or_else(|| s("postgres"))]);
            if let Some(d) = db {
                cmd.extend([s("-d"), pg_dbname_arg(d)]);
            }
            title = format!("psql · {container}");
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            if let Some(p) = pw.filter(|p| !p.is_empty()) {
                env.insert(s("MYSQL_PWD"), p);
                cmd.extend([s("-e"), s("MYSQL_PWD")]);
            }
            // MariaDB 11 images ship only `mariadb`, MySQL images only `mysql`
            let prefer = if engine == DbEngine::Mariadb { "mariadb || command -v mysql" } else { "mysql || command -v mariadb" };
            cmd.extend([s(container), s("sh"), s("-c"), format!("c=$(command -v {prefer}) && exec \"$c\" \"$@\""), s("sh")]);
            cmd.push(format!("--user={}", user.unwrap_or_else(|| s("root"))));
            if let Some(d) = db {
                cmd.push(my_database_arg(d));
            }
            title = format!("{} · {container}", if engine == DbEngine::Mariadb { "mariadb" } else { "mysql" });
        }
        DbEngine::Mongodb => {
            let port = container_port.unwrap_or(27017);
            let launcher = s("c=$(command -v mongosh || command -v mongo) && exec \"$c\" \"$@\"");
            cmd_mongo(&mut cmd, &mut env, container, launcher, "127.0.0.1", port, user.as_deref(), pw.as_deref(), db);
            title = format!("mongosh · {container}");
        }
        DbEngine::Redis => {
            if let Some(p) = pw.filter(|p| !p.is_empty()) {
                env.insert(s("REDISCLI_AUTH"), p);
                cmd.extend([s("-e"), s("REDISCLI_AUTH")]);
            }
            cmd.extend([s(container), s("redis-cli")]);
            if let Some(u) = user.filter(|u| u != "default") {
                cmd.extend([s("--user"), u]);
            }
            if let Some(n) = db.and_then(redis_db_index) {
                cmd.extend([s("-n"), n.to_string()]);
            }
            title = format!("redis-cli · {container}");
        }
        DbEngine::Sqlite => {
            cmd.extend([s(container), s("sh")]);
            title = format!("shell · {container}");
        }
    }
    ShellSpec { command: cmd, env, title }
}

#[allow(clippy::too_many_arguments)]
fn cmd_mongo(cmd: &mut Vec<String>, env: &mut BTreeMap<String, String>, container: &str, launcher: String, host: &str, port: u16, user: Option<&str>, pw: Option<&str>, db: Option<&str>) {
    if user.is_some() && pw.is_some() {
        env.insert(s(MONGO_URI_ENV), mongo_uri(host, port, user, pw, db));
        cmd.extend([s("-e"), s(MONGO_URI_ENV), s(container), s("sh"), s("-c"), launcher, s("sh"), s("--nodb"), s("--shell"), s("--quiet"), s("--eval"), s(MONGO_EVAL)]);
    } else {
        cmd.extend([s(container), s("sh"), s("-c"), launcher, s("sh"), mongo_uri(host, port, None, None, db)]);
    }
}

pub fn redis_db_index(db: &str) -> Option<i64> {
    db.trim().trim_start_matches("db").parse::<i64>().ok().filter(|n| *n >= 0)
}

/// Shell with a client installed on this machine.
pub fn local_shell(engine: DbEngine, client: &Path, host: &str, port: u16, creds: &Creds, db: Option<&str>, file: Option<&str>) -> ShellSpec {
    let exe = client.to_string_lossy().into_owned();
    let mut env = BTreeMap::new();
    let mut cmd = vec![exe];
    let user = creds.user.clone().filter(|u| !u.is_empty());
    let pw = creds.password.clone();
    let db = db.filter(|d| !d.is_empty());
    let name = client.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match engine {
        DbEngine::Postgres => {
            if let Some(p) = pw {
                env.insert(s("PGPASSWORD"), p);
            }
            cmd.extend([s("-h"), s(host), s("-p"), port.to_string(), s("-U"), user.unwrap_or_else(|| s("postgres"))]);
            if let Some(d) = db {
                cmd.extend([s("-d"), pg_dbname_arg(d)]);
            }
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            if let Some(p) = pw.filter(|p| !p.is_empty()) {
                env.insert(s("MYSQL_PWD"), p);
            }
            cmd.extend([s("--protocol=TCP"), format!("--host={host}"), format!("--port={port}"), format!("--user={}", user.unwrap_or_else(|| s("root")))]);
            if let Some(d) = db {
                cmd.push(my_database_arg(d));
            }
        }
        DbEngine::Mongodb => {
            if user.is_some() && pw.is_some() {
                env.insert(s(MONGO_URI_ENV), mongo_uri(host, port, user.as_deref(), pw.as_deref(), db));
                cmd.extend([s("--nodb"), s("--shell"), s("--quiet"), s("--eval"), s(MONGO_EVAL)]);
            } else {
                cmd.push(mongo_uri(host, port, None, None, db));
            }
        }
        DbEngine::Redis => {
            if let Some(p) = pw.filter(|p| !p.is_empty()) {
                env.insert(s("REDISCLI_AUTH"), p);
            }
            cmd.extend([s("-h"), s(host), s("-p"), port.to_string()]);
            if let Some(u) = user.filter(|u| u != "default") {
                cmd.extend([s("--user"), u]);
            }
            if let Some(n) = db.and_then(redis_db_index) {
                cmd.extend([s("-n"), n.to_string()]);
            }
        }
        DbEngine::Sqlite => {
            if let Some(f) = file {
                cmd.push(s(f));
            }
        }
    }
    ShellSpec { command: cmd, env, title: format!("{name} · {host}") }
}

/// Client executable names to look for.
pub fn client_names(engine: DbEngine) -> &'static [&'static str] {
    match engine {
        DbEngine::Postgres => &["psql"],
        DbEngine::Mysql => &["mysql", "mariadb"],
        DbEngine::Mariadb => &["mariadb", "mysql"],
        DbEngine::Mongodb => &["mongosh"],
        DbEngine::Redis => &["redis-cli", "memurai-cli"],
        DbEngine::Sqlite => &["sqlite3"],
    }
}

fn glob_dirs(base: &Path, pattern_prefix: &str, tail: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(base) {
        let mut dirs: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().to_lowercase().starts_with(&pattern_prefix.to_lowercase()))
            .map(|e| e.path().join(tail))
            .collect();
        dirs.sort();
        dirs.reverse(); // newest version first
        out.extend(dirs);
    }
    out
}

/// Find a client: PATH, the service's own bin folder, then usual install folders.
pub fn find_client(engine: DbEngine, bin_dir: Option<&Path>) -> Option<PathBuf> {
    for n in client_names(engine) {
        if let Some(p) = devflow_sys::env::which(n) {
            return Some(PathBuf::from(p));
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(b) = bin_dir {
        for n in client_names(engine) {
            candidates.push(b.join(format!("{n}.exe")));
        }
    }
    let pf: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"].iter().filter_map(|k| std::env::var_os(k)).map(PathBuf::from).collect();
    for root in &pf {
        match engine {
            DbEngine::Postgres => candidates.extend(glob_dirs(&root.join("PostgreSQL"), "", "bin\\psql.exe")),
            DbEngine::Mysql | DbEngine::Mariadb => {
                candidates.extend(glob_dirs(&root.join("MySQL"), "MySQL Server", "bin\\mysql.exe"));
                for dir in glob_dirs(root, "MariaDB", "bin") {
                    candidates.push(dir.join("mariadb.exe"));
                    candidates.push(dir.join("mysql.exe"));
                }
            }
            DbEngine::Mongodb => {
                candidates.push(root.join("mongosh\\mongosh.exe"));
                candidates.extend(glob_dirs(&root.join("MongoDB\\Server"), "", "bin\\mongosh.exe"));
            }
            DbEngine::Redis => {
                candidates.push(root.join("Redis\\redis-cli.exe"));
                candidates.push(root.join("Memurai\\memurai-cli.exe"));
            }
            DbEngine::Sqlite => {}
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        if engine == DbEngine::Mongodb {
            candidates.push(local.join("Programs\\mongosh\\mongosh.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Build the shell for a source.
pub fn spec_for(entry: &SourceEntry, creds: &Creds, db: Option<&str>) -> Result<ShellSpec, String> {
    if entry.remote.is_some() {
        return crate::remote::shell_spec(entry, creds, db);
    }
    let ds = entry.ds();
    if ds.origin == SourceOrigin::Docker {
        if ds.status != SourceStatus::Running {
            return Err(format!("Container \"{}\" is not running — start it first.", ds.name));
        }
        let container = ds.container_name.clone().unwrap_or_else(|| ds.name.clone());
        return Ok(docker_shell(ds.engine, &container, creds, db, entry.container_port));
    }
    let client = find_client(ds.engine, entry.bin_dir.as_deref()).ok_or_else(|| {
        let names = client_names(ds.engine).join(" / ");
        format!("No {names} client was found on this computer. Install it (and add it to PATH) to open a shell for {}.", ds.engine.label())
    })?;
    let host = ds.host.clone().unwrap_or_else(|| "127.0.0.1".into());
    let port = ds.port.or(ds.engine.default_port()).unwrap_or(0);
    let mut spec = local_shell(ds.engine, &client, &host, port, creds, db, ds.file_path.as_deref());
    if ds.engine == DbEngine::Sqlite {
        spec.title = format!("sqlite3 · {}", ds.name);
    }
    Ok(spec)
}

/// `term:create` options for a spec.
pub fn term_options(spec: &ShellSpec) -> serde_json::Value {
    let home = dirs::home_dir().map(|h| h.to_string_lossy().into_owned()).unwrap_or_default();
    json!({
        "cwd": home,
        "shell": "custom",
        "command": spec.command,
        "env": spec.env,
        "title": spec.title,
        "cols": 120,
        "rows": 32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn creds(u: Option<&str>, p: Option<&str>) -> Creds {
        Creds { user: u.map(String::from), password: p.map(String::from), database: None }
    }

    fn no_secret_on_argv(spec: &ShellSpec, secret: &str) {
        assert!(!spec.command.iter().any(|a| a.contains(secret)), "{:?}", spec.command);
    }

    #[test]
    fn docker_shells_keep_passwords_in_env() {
        let pg = docker_shell(DbEngine::Postgres, "shop-db", &creds(Some("app"), Some("s3cr3t")), Some("shop"), None);
        assert_eq!(pg.command, vec!["docker", "exec", "-it", "-e", "PGPASSWORD", "shop-db", "psql", "-U", "app", "-d", "shop"]);
        assert_eq!(pg.env.get("PGPASSWORD").map(String::as_str), Some("s3cr3t"));
        no_secret_on_argv(&pg, "s3cr3t");

        let my = docker_shell(DbEngine::Mariadb, "m", &creds(Some("root"), Some("pw!")), Some("db1"), None);
        assert_eq!(&my.command[..5], &["docker", "exec", "-it", "-e", "MYSQL_PWD"]);
        assert!(my.command.contains(&"--user=root".to_string()));
        assert_eq!(my.command.last().map(String::as_str), Some("--database=db1"));
        no_secret_on_argv(&my, "pw!");

        let mg = docker_shell(DbEngine::Mongodb, "mg", &creds(Some("admin"), Some("p@ss/word")), Some("app"), Some(27017));
        assert!(mg.command.contains(&MONGO_URI_ENV.to_string()));
        assert_eq!(mg.env.get(MONGO_URI_ENV).map(String::as_str), Some("mongodb://admin:p%40ss%2Fword@127.0.0.1:27017/app?authSource=admin"));
        no_secret_on_argv(&mg, "p@ss");
        let mg_open = docker_shell(DbEngine::Mongodb, "mg", &creds(None, None), None, None);
        assert_eq!(mg_open.command.last().map(String::as_str), Some("mongodb://127.0.0.1:27017/"));
        assert!(mg_open.env.is_empty());

        let rd = docker_shell(DbEngine::Redis, "r", &creds(None, Some("rpw")), Some("db2"), None);
        assert_eq!(rd.command, vec!["docker", "exec", "-it", "-e", "REDISCLI_AUTH", "r", "redis-cli", "-n", "2"]);
        no_secret_on_argv(&rd, "rpw");
    }

    #[test]
    fn local_shells() {
        let p = local_shell(DbEngine::Postgres, Path::new("C:\\pg\\psql.exe"), "127.0.0.1", 5433, &creds(Some("postgres"), Some("x1")), None, None);
        assert_eq!(p.command, vec!["C:\\pg\\psql.exe", "-h", "127.0.0.1", "-p", "5433", "-U", "postgres"]);
        assert_eq!(p.env.get("PGPASSWORD").map(String::as_str), Some("x1"));
        let m = local_shell(DbEngine::Mysql, Path::new("mysql.exe"), "h", 3307, &creds(None, Some("y2")), Some("d"), None);
        assert!(m.command.contains(&"--port=3307".to_string()));
        no_secret_on_argv(&m, "y2");
        let l = local_shell(DbEngine::Sqlite, Path::new("sqlite3.exe"), "", 0, &creds(None, None), None, Some("C:\\a b\\x.db"));
        assert_eq!(l.command, vec!["sqlite3.exe", "C:\\a b\\x.db"]);
        assert_eq!(redis_db_index("db7"), Some(7));
        assert_eq!(redis_db_index("3"), Some(3));
        assert_eq!(redis_db_index("x"), None);
        assert_eq!(mongo_uri("::1", 1, None, None, None), "mongodb://[::1]:1/");
    }

    #[test]
    fn database_names_cannot_become_options_or_conninfo() {
        // a database named like an option stays the database (no `--execute` injection)
        let evil = "--execute=DROP DATABASE prod";
        let my = docker_shell(DbEngine::Mysql, "m", &creds(Some("root"), None), Some(evil), None);
        assert_eq!(my.command.last().map(String::as_str), Some("--database=--execute=DROP DATABASE prod"));
        assert!(!my.command.iter().any(|a| a == evil));
        let m = local_shell(DbEngine::Mariadb, Path::new("mariadb.exe"), "h", 3306, &creds(None, None), Some("-e select 1"), None);
        assert_eq!(m.command.last().map(String::as_str), Some("--database=-e select 1"));
        // psql would read a name with `=` as a connection string (another host gets PGPASSWORD)
        let pg = docker_shell(DbEngine::Postgres, "p", &creds(Some("u"), Some("pw")), Some("host=evil.example dbname=x"), None);
        assert_eq!(pg.command.last().map(String::as_str), Some("dbname='host=evil.example dbname=x'"));
        assert_eq!(pg_dbname_arg("postgresql://evil/x"), "dbname='postgresql://evil/x'");
        assert_eq!(pg_dbname_arg("it's=\\"), "dbname='it\\'s=\\\\'");
        assert_eq!(pg_dbname_arg("shop"), "shop");
        let lp = local_shell(DbEngine::Postgres, Path::new("psql.exe"), "h", 5432, &creds(None, None), Some("a=b"), None);
        assert_eq!(lp.command.last().map(String::as_str), Some("dbname='a=b'"));
    }

    #[test]
    fn term_options_shape() {
        let spec = docker_shell(DbEngine::Redis, "r", &creds(None, None), None, None);
        let o = term_options(&spec);
        assert_eq!(o["shell"], "custom");
        assert_eq!(o["command"][0], "docker");
        assert_eq!(o["cols"], 120);
        assert!(o["env"].as_object().unwrap().is_empty());
    }
}
