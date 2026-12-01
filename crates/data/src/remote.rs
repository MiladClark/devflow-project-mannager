//! Database sources on remote servers (SSH, through `devflow-remote`).
//!
//! * Discovery only looks at hosts whose SSH session is already CONNECTED
//!   (`remote:status`); listing never opens a session.
//! * Docker containers come from `docker ps` + `docker inspect` run over
//!   `exec` (parsed exactly like local ones); systemd units from
//!   `systemctl show` with ports read from the usual config files.
//! * Connecting opens a local port forward (`tunnel_tcp`, purpose
//!   `data:<sourceId>`) to the published port on the server's 127.0.0.1, or to
//!   the container's bridge IP, and the normal drivers connect to it.
//! * Shells run `ssh -t … docker exec -it …` / the server's client; clients
//!   prompt for passwords themselves (secrets never go on a command line).

use std::collections::HashMap;
use std::time::Duration;

use devflow_core::Value;

use crate::discover::{self, entry_from_inspect, published_port, SourceEntry};
use crate::model::*;
use crate::secret::Creds;
use crate::shell::ShellSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteKind {
    Docker,
    Service,
}

/// Where a remote source lives and how to reach it from the SSH server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteInfo {
    pub host_id: String,
    pub kind: RemoteKind,
    /// `(host, port)` as seen from the SSH server; None = not reachable (stopped, no network)
    pub target: Option<(String, u16)>,
    /// the docker CLI on the server needed `sudo -n`
    pub sudo: bool,
}

const EXEC_TIMEOUT: Duration = Duration::from_secs(25);

/// Tunnel purpose for a source (shown in the UI's tunnel list).
pub fn purpose(source_id: &str) -> String {
    format!("data:{source_id}")
}

/// `remote:<hostId>:…` → hostId
pub fn host_of(source_id: &str) -> Option<&str> {
    let rest = source_id.strip_prefix("remote:")?;
    let (host, kind) = rest.split_once(':')?;
    (!host.is_empty() && !kind.is_empty()).then_some(host)
}

/// Writes are refused for sources on a read-only host.
pub fn host_read_only(source_id: &str) -> bool {
    host_of(source_id).is_some_and(devflow_remote::is_read_only)
}

/// POSIX shell single-quoting for commands run on the server.
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Container names / unit names that may be put in a remote command.
pub fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 200 && s.chars().all(|c| c.is_ascii_alphanumeric() || "@_.:-".contains(c))
}

// ------------------------------------------------------------------ docker parsing

/// Address of a container as seen from its server: a published port on the
/// server (0.0.0.0 → 127.0.0.1), else the container's bridge IP + port,
/// else (host networking) 127.0.0.1 + the container port.
pub fn remote_target(inspect: &Value, container_port: u16) -> Option<(String, u16)> {
    let (host, port, cport) = published_port(inspect, container_port);
    if let (Some(h), Some(p)) = (host, port) {
        return Some((h, p));
    }
    let cport = cport.unwrap_or(container_port);
    let mode = inspect.pointer("/HostConfig/NetworkMode").and_then(Value::as_str).unwrap_or("");
    if mode == "host" {
        return Some(("127.0.0.1".into(), cport));
    }
    let ip = inspect
        .pointer("/NetworkSettings/IPAddress")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            inspect.pointer("/NetworkSettings/Networks").and_then(Value::as_object).and_then(|nets| {
                nets.values().filter_map(|n| n.get("IPAddress").and_then(Value::as_str)).find(|s| !s.is_empty()).map(str::to_string)
            })
        })?;
    Some((ip, cport))
}

/// Map one `docker inspect` entry of a remote server to a source.
pub fn remote_docker_entry(host_id: &str, host_label: &str, inspect: &Value, sudo: bool) -> Option<SourceEntry> {
    let mut e = entry_from_inspect(inspect, &[])?;
    let engine = e.ds().engine;
    let cport = e.container_port.or(engine.default_port()).unwrap_or(0);
    let target = remote_target(inspect, cport);
    let ds = e.ds.as_mut()?;
    let name = ds.container_name.clone().unwrap_or_else(|| ds.name.clone());
    ds.id = format!("remote:{host_id}:docker:{name}");
    ds.origin = SourceOrigin::Remote;
    ds.host_id = Some(host_id.to_string());
    ds.host = Some(host_label.to_string());
    ds.port = target.as_ref().map(|t| t.1);
    ds.project_ids = vec![];
    e.remote = Some(RemoteInfo { host_id: host_id.to_string(), kind: RemoteKind::Docker, target, sudo });
    Some(e)
}

// ------------------------------------------------------------------ systemd parsing

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitInfo {
    pub id: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub description: String,
}

/// `systemctl show -p Id,LoadState,ActiveState,SubState,Description …` blocks.
pub fn parse_systemctl_show(text: &str) -> Vec<UnitInfo> {
    let mut out: Vec<UnitInfo> = Vec::new();
    let mut cur = UnitInfo::default();
    let flush = |cur: &mut UnitInfo, out: &mut Vec<UnitInfo>| {
        if !cur.id.is_empty() && !out.iter().any(|u| u.id == cur.id) {
            out.push(std::mem::take(cur));
        } else {
            *cur = UnitInfo::default();
        }
    };
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() {
            flush(&mut cur, &mut out);
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            match k {
                "Id" => {
                    if !cur.id.is_empty() {
                        flush(&mut cur, &mut out);
                    }
                    cur.id = v.to_string();
                }
                "LoadState" => cur.load = v.to_string(),
                "ActiveState" => cur.active = v.to_string(),
                "SubState" => cur.sub = v.to_string(),
                "Description" => cur.description = v.to_string(),
                _ => {}
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Database engine of a systemd unit name.
pub fn unit_engine(unit: &str) -> Option<DbEngine> {
    let u = unit.to_lowercase();
    let base = u.trim_end_matches(".service");
    if base.contains("sentinel") || base.contains("exporter") || base.contains("mms") || base.contains("router") {
        return None;
    }
    if base.starts_with("postgresql") {
        Some(DbEngine::Postgres)
    } else if base.starts_with("mariadb") {
        Some(DbEngine::Mariadb)
    } else if base.starts_with("mysql") {
        Some(DbEngine::Mysql)
    } else if base.starts_with("mongod") {
        Some(DbEngine::Mongodb)
    } else if base.starts_with("redis") || base.starts_with("valkey") {
        Some(DbEngine::Redis)
    } else {
        None
    }
}

/// Config files printed by the discovery script (`==> path` headers).
pub fn parse_config_dump(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        if let Some(path) = line.strip_prefix("==> ") {
            out.push((path.trim().to_string(), String::new()));
        } else if let Some(last) = out.last_mut() {
            last.1.push_str(line);
            last.1.push('\n');
        }
    }
    out
}

/// Port (and Redis password when readable) of a remote unit from its configs.
pub fn unit_config(engine: DbEngine, unit: &str, files: &[(String, String)]) -> (Option<u16>, Option<String>) {
    let base = unit.trim_end_matches(".service");
    let instance = base.split_once('@').map(|x| x.1).unwrap_or("");
    match engine {
        DbEngine::Postgres => {
            let confs: Vec<&(String, String)> = files.iter().filter(|(p, _)| p.ends_with("postgresql.conf")).collect();
            // postgresql@16-main → /etc/postgresql/16/main ; postgresql-16 → /var/lib/pgsql/16
            let wanted = if let Some((ver, cluster)) = instance.split_once('-') {
                Some(format!("/{ver}/{cluster}/"))
            } else {
                base.strip_prefix("postgresql-").map(|v| format!("/{v}/"))
            };
            let pick = match &wanted {
                Some(w) => confs.iter().find(|(p, _)| p.contains(w.as_str())).or(confs.first()),
                None => confs.first(),
            };
            (pick.and_then(|(_, t)| discover::parse_pg_conf(t)), None)
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            let port = files.iter().filter(|(p, _)| p.ends_with(".cnf")).find_map(|(_, t)| discover::parse_my_ini(t));
            (port, None)
        }
        DbEngine::Mongodb => (files.iter().filter(|(p, _)| p.ends_with("mongod.conf")).find_map(|(_, t)| discover::parse_mongo_cfg(t)), None),
        DbEngine::Redis => {
            let confs: Vec<&(String, String)> = files.iter().filter(|(p, _)| p.contains("redis") || p.contains("valkey")).collect();
            let pick = if instance.is_empty() {
                confs.iter().find(|(p, _)| p.ends_with("/redis.conf") || p.ends_with("/valkey.conf")).or(confs.first())
            } else {
                confs.iter().find(|(p, _)| p.contains(instance)).or(confs.first())
            };
            match pick {
                Some((_, t)) => {
                    let c = discover::parse_redis_conf(t);
                    (c.port, c.password)
                }
                None => (None, None),
            }
        }
        DbEngine::Sqlite => (None, None),
    }
}

/// Units → sources (umbrella `postgresql.service` dropped when clusters exist).
pub fn remote_service_entries(host_id: &str, host_label: &str, units: &[UnitInfo], files: &[(String, String)]) -> Vec<SourceEntry> {
    let has_clusters = units.iter().any(|u| u.id.starts_with("postgresql@"));
    let mut out = Vec::new();
    for u in units {
        if u.load != "loaded" {
            continue;
        }
        let Some(engine) = unit_engine(&u.id) else { continue };
        if engine == DbEngine::Postgres && has_clusters && u.id == "postgresql.service" {
            continue;
        }
        let (port, password) = unit_config(engine, &u.id, files);
        let port = port.or(engine.default_port());
        let status = match (u.active.as_str(), u.sub.as_str()) {
            ("active", "running") => SourceStatus::Running,
            ("inactive", _) | ("failed", _) => SourceStatus::Stopped,
            _ => SourceStatus::Unknown,
        };
        let user = match engine {
            DbEngine::Postgres => Some("postgres".to_string()),
            DbEngine::Mysql | DbEngine::Mariadb => Some("root".to_string()),
            _ => None,
        };
        let ds = DataSource {
            id: format!("remote:{host_id}:service:{}", u.id),
            engine,
            origin: SourceOrigin::Remote,
            name: if u.description.is_empty() { u.id.trim_end_matches(".service").to_string() } else { u.description.clone() },
            host: Some(host_label.to_string()),
            port,
            user,
            has_password: password.is_some(),
            database: (engine == DbEngine::Postgres).then(|| "postgres".to_string()),
            file_path: None,
            status,
            version: None,
            container_id: None,
            container_name: None,
            image: None,
            service_name: Some(u.id.clone()),
            connection_id: None,
            project_ids: vec![],
            can_start: status == SourceStatus::Stopped,
            read_only: false,
            host_id: Some(host_id.to_string()),
        };
        out.push(SourceEntry {
            ds: Some(ds),
            secret: password,
            no_auth: engine == DbEngine::Mongodb || engine == DbEngine::Redis,
            remote: Some(RemoteInfo {
                host_id: host_id.to_string(),
                kind: RemoteKind::Service,
                target: port.map(|p| ("127.0.0.1".to_string(), p)),
                sudo: false,
            }),
            ..Default::default()
        });
    }
    out
}

// ------------------------------------------------------------------ discovery over SSH

pub(crate) const DOCKER_PS: &str = "docker ps -a --no-trunc --format '{{json .}}'";

pub(crate) const UNITS_SCRIPT: &str = "{ systemctl list-units --type=service --all --no-legend --plain --no-pager 'postgresql*' 'mysql*' 'mariadb*' 'mongod*' 'redis*' 'valkey*'; \
systemctl list-unit-files --type=service --no-legend --no-pager 'postgresql*' 'mysql*' 'mariadb*' 'mongod*' 'redis*' 'valkey*'; } 2>/dev/null \
| awk '{print $1}' | grep '\\.service$' | grep -v '@\\.service$' | sort -u | xargs -r systemctl show --no-pager -p Id,LoadState,ActiveState,SubState,Description 2>/dev/null";

pub(crate) const CONFIG_SCRIPT: &str = "for f in /etc/postgresql/*/*/postgresql.conf /var/lib/pgsql/data/postgresql.conf /var/lib/pgsql/*/data/postgresql.conf \
/etc/mysql/my.cnf /etc/mysql/mysql.conf.d/*.cnf /etc/mysql/mariadb.conf.d/*.cnf /etc/mysql/conf.d/*.cnf /etc/my.cnf /etc/my.cnf.d/*.cnf \
/etc/mongod.conf /etc/redis/*.conf /etc/redis.conf /etc/valkey/*.conf; do [ -f \"$f\" ] && [ -r \"$f\" ] && { echo \"==> $f\"; head -c 200000 \"$f\"; echo; }; done 2>/dev/null; true";

/// Hosts whose SSH session is up (never connects anything).
async fn connected_hosts() -> Vec<String> {
    let Ok(v) = devflow_core::call("remote:status", vec![]).await else { return vec![] };
    v.as_array()
        .map(|a| {
            a.iter()
                .filter(|s| s.get("state").and_then(Value::as_str) == Some("connected"))
                .filter_map(|s| s.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn host_label(host_id: &str) -> String {
    devflow_remote::host(host_id)
        .and_then(|h| h.get("host").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| host_id.to_string())
}

fn permission_denied(out: &devflow_remote::ExecOutput) -> bool {
    let e = out.stderr.to_lowercase();
    e.contains("permission denied") && e.contains("docker")
}

/// Run a docker CLI command on the server (falls back to `sudo -n` when the
/// user is not in the docker group). Returns (output, used_sudo).
async fn remote_docker(host_id: &str, args: &str, sudo_hint: bool) -> Result<(devflow_remote::ExecOutput, bool), String> {
    if !sudo_hint {
        let out = devflow_remote::exec(host_id, &format!("docker {args}"), EXEC_TIMEOUT).await?;
        if !permission_denied(&out) {
            return Ok((out, false));
        }
    }
    let out = devflow_remote::exec(host_id, &format!("sudo -n docker {args}"), EXEC_TIMEOUT).await?;
    Ok((out, true))
}

async fn scan_host_docker(host_id: &str, label: &str) -> Vec<SourceEntry> {
    let Ok((ps, sudo)) = remote_docker(host_id, DOCKER_PS.trim_start_matches("docker "), false).await else { return vec![] };
    if !ps.ok() {
        return vec![];
    }
    let ids: Vec<String> = ps
        .stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|v| v.get("Image").and_then(Value::as_str).and_then(discover::engine_from_image).is_some())
        .filter_map(|v| v.get("ID").and_then(Value::as_str).map(str::to_string))
        .filter(|id| id.chars().all(|c| c.is_ascii_hexdigit()))
        .collect();
    if ids.is_empty() {
        return vec![];
    }
    let Ok((out, _)) = remote_docker(host_id, &format!("inspect {}", ids.join(" ")), sudo).await else { return vec![] };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&out.stdout) else { return vec![] };
    items.iter().filter_map(|d| remote_docker_entry(host_id, label, d, sudo)).collect()
}

async fn scan_host_services(host_id: &str, label: &str) -> Vec<SourceEntry> {
    let Ok(units) = devflow_remote::exec(host_id, UNITS_SCRIPT, EXEC_TIMEOUT).await else { return vec![] };
    let units = parse_systemctl_show(&units.stdout);
    if !units.iter().any(|u| unit_engine(&u.id).is_some()) {
        return vec![];
    }
    let files = devflow_remote::exec(host_id, CONFIG_SCRIPT, EXEC_TIMEOUT).await.map(|o| parse_config_dump(&o.stdout)).unwrap_or_default();
    remote_service_entries(host_id, label, &units, &files)
}

/// Sources on every connected remote host.
pub async fn scan() -> Vec<SourceEntry> {
    let hosts = connected_hosts().await;
    let per_host = futures::future::join_all(hosts.iter().map(|h| async move {
        let label = host_label(h);
        let (d, s) = tokio::join!(scan_host_docker(h, &label), scan_host_services(h, &label));
        let mut v = d;
        v.extend(s);
        v
    }))
    .await;
    let mut all: Vec<SourceEntry> = per_host.into_iter().flatten().collect();
    all.sort_by(|a, b| (a.ds().host_id.clone(), a.ds().name.to_lowercase()).cmp(&(b.ds().host_id.clone(), b.ds().name.to_lowercase())));
    all
}

// ------------------------------------------------------------------ tunnels

/// Open (or reuse) the forward for a source; returns the local `(host, port)`.
pub async fn open_tunnel(source_id: &str, info: &RemoteInfo) -> Result<(String, u16), String> {
    let (th, tp) = info.target.clone().ok_or_else(|| {
        match info.kind {
            RemoteKind::Docker => "The container has no reachable address on the server (is it running, with a network?).",
            RemoteKind::Service => "No port is known for this service.",
        }
        .to_string()
    })?;
    let addr = devflow_remote::tunnel_tcp(&info.host_id, &th, tp, &purpose(source_id)).await.map_err(|e| format!("SSH tunnel failed: {e}"))?;
    Ok((addr.ip().to_string(), addr.port()))
}

pub fn close_tunnel(source_id: &str) {
    let Some(host) = host_of(source_id).map(str::to_string) else { return };
    let p = purpose(source_id);
    if let Ok(rt) = tokio::runtime::Handle::try_current() {
        rt.spawn(async move { devflow_remote::close_tunnels(&host, &p).await });
    }
}

// ------------------------------------------------------------------ start

pub async fn start(entry: &SourceEntry) -> Result<(), String> {
    let ds = entry.ds();
    let info = entry.remote.as_ref().ok_or("Not a remote source.")?;
    if devflow_remote::is_read_only(&info.host_id) {
        return Err("This server is read-only — starting services and containers is disabled for it.".into());
    }
    match info.kind {
        RemoteKind::Docker => {
            let name = ds.container_name.clone().unwrap_or_else(|| ds.name.clone());
            if !safe_name(&name) {
                return Err("Invalid container name.".into());
            }
            let (out, _) = remote_docker(&info.host_id, &format!("start {}", sh_quote(&name)), info.sudo).await?;
            if out.ok() {
                Ok(())
            } else {
                Err(sudo_error(&out, &format!("docker start {name}")))
            }
        }
        RemoteKind::Service => {
            let unit = ds.service_name.clone().unwrap_or_default();
            if !safe_name(&unit) {
                return Err("Invalid service name.".into());
            }
            let out = devflow_remote::exec(&info.host_id, &format!("sudo -n systemctl start {}", sh_quote(&unit)), Duration::from_secs(90)).await?;
            if out.ok() {
                Ok(())
            } else {
                Err(sudo_error(&out, &format!("sudo systemctl start {unit}")))
            }
        }
    }
}

/// Clear wording for `sudo -n` failures.
pub fn sudo_error(out: &devflow_remote::ExecOutput, manual: &str) -> String {
    let e = out.stderr.to_lowercase();
    if e.contains("a password is required") || e.contains("a terminal is required") || e.contains("no tty present") || e.contains("not in the sudoers") {
        format!("This needs root on the server and passwordless sudo is not configured (needs sudo). Open a server terminal and run: {manual}")
    } else {
        let line = out.stderr.lines().chain(out.stdout.lines()).find(|l| !l.trim().is_empty()).unwrap_or("The command failed.").trim().to_string();
        line
    }
}

// ------------------------------------------------------------------ shells

/// The remote command line (one string, quoted for the server's shell).
pub fn remote_client_command(entry: &SourceEntry, creds: &Creds, db: Option<&str>) -> Result<String, String> {
    let ds = entry.ds();
    let info = entry.remote.as_ref().ok_or("Not a remote source.")?;
    let user = creds.user.clone().filter(|u| !u.is_empty());
    let db = db.filter(|d| !d.is_empty());
    let needs_pw = !entry.no_auth;
    let q = |s: &str| sh_quote(s);
    let mut client: Vec<String> = Vec::new();
    let local = info.kind == RemoteKind::Service;
    let port = info.target.as_ref().map(|t| t.1).or(ds.engine.default_port()).unwrap_or(0).to_string();
    match ds.engine {
        DbEngine::Postgres => {
            client.push("psql".into());
            if local {
                client.extend(["-h".into(), "127.0.0.1".into(), "-p".into(), port]);
            }
            client.extend(["-U".into(), q(&user.unwrap_or_else(|| "postgres".into()))]);
            if let Some(d) = db {
                client.extend(["-d".into(), q(&crate::shell::pg_dbname_arg(d))]);
            }
        }
        DbEngine::Mysql | DbEngine::Mariadb => {
            // MariaDB 11 ships only `mariadb`, MySQL only `mysql`
            let bin = if local { "mysql" } else { "\"$(command -v mariadb || command -v mysql)\"" };
            client.push(bin.into());
            if local {
                client.extend(["--protocol=TCP".into(), "-h".into(), "127.0.0.1".into(), "-P".into(), port]);
            }
            client.extend(["-u".into(), q(&user.unwrap_or_else(|| "root".into()))]);
            if needs_pw {
                client.push("-p".into()); // prompts in the terminal
            }
            if let Some(d) = db {
                client.push(q(&crate::shell::my_database_arg(d)));
            }
        }
        DbEngine::Mongodb => {
            client.push("mongosh".into());
            let p: u16 = if local { port.parse().unwrap_or(27017) } else { 27017 };
            // the database name is URL-encoded into the URI path
            let target = crate::shell::mongo_uri("127.0.0.1", p, None, None, db);
            client.push(q(&target));
            if let Some(u) = user {
                client.extend(["-u".into(), q(&u), "-p".into(), "--authenticationDatabase".into(), "admin".into()]);
            }
        }
        DbEngine::Redis => {
            client.push("redis-cli".into());
            if local {
                client.extend(["-h".into(), "127.0.0.1".into(), "-p".into(), port]);
            }
            if let Some(u) = user.filter(|u| u != "default") {
                client.extend(["--user".into(), q(&u)]);
            }
            if creds.password.is_some() || !entry.no_auth || ds.has_password {
                client.push("--askpass".into());
            }
            if let Some(n) = db.and_then(crate::shell::redis_db_index) {
                client.extend(["-n".into(), n.to_string()]);
            }
        }
        DbEngine::Sqlite => return Err("SQLite files are not discovered on servers.".into()),
    }
    let client = client.join(" ");
    Ok(match info.kind {
        RemoteKind::Service => client,
        RemoteKind::Docker => {
            let name = ds.container_name.clone().unwrap_or_else(|| ds.name.clone());
            if !safe_name(&name) {
                return Err("Invalid container name.".into());
            }
            let docker = if info.sudo { "sudo docker" } else { "docker" };
            // `sh -c` inside the container so `command -v` works for the MySQL client choice
            format!("{docker} exec -it {} sh -c {}", sh_quote(&name), sh_quote(&format!("exec {client}")))
        }
    })
}

pub fn shell_spec(entry: &SourceEntry, creds: &Creds, db: Option<&str>) -> Result<ShellSpec, String> {
    let info = entry.remote.as_ref().ok_or("Not a remote source.")?;
    let ds = entry.ds();
    if ds.status == SourceStatus::Stopped {
        return Err(format!("{} is not running on the server — start it first.", ds.name));
    }
    let cmd = remote_client_command(entry, creds, db)?;
    let argv = devflow_remote::ssh_argv(&info.host_id, &["-t", &cmd])?;
    let what = match ds.engine {
        DbEngine::Postgres => "psql",
        DbEngine::Mysql => "mysql",
        DbEngine::Mariadb => "mariadb",
        DbEngine::Mongodb => "mongosh",
        DbEngine::Redis => "redis-cli",
        DbEngine::Sqlite => "sqlite3",
    };
    Ok(ShellSpec { command: argv, env: Default::default(), title: format!("{what} · {} ({})", ds.name, ds.host.clone().unwrap_or_default()) })
}

/// Group sources by host for quick lookups (tests, UI helpers).
pub fn by_host(entries: &[SourceEntry]) -> HashMap<String, Vec<String>> {
    let mut m: HashMap<String, Vec<String>> = HashMap::new();
    for e in entries {
        if let Some(h) = e.ds().host_id.clone() {
            m.entry(h).or_default().push(e.ds().id.clone());
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn inspect(ports: Value, networks: Value, running: bool) -> Value {
        json!({
            "Id": "c0ffee", "Name": "/shop-db",
            "Config": { "Image": "postgres:16", "Env": ["POSTGRES_PASSWORD=pw", "POSTGRES_DB=shop"] },
            "State": { "Status": if running { "running" } else { "exited" }, "Running": running },
            "HostConfig": { "NetworkMode": "bridge" },
            "NetworkSettings": { "Ports": ports, "IPAddress": "", "Networks": networks }
        })
    }

    #[test]
    fn ids_and_hosts() {
        assert_eq!(host_of("remote:h1:docker:db"), Some("h1"));
        assert_eq!(host_of("remote:h1:service:postgresql@16-main.service"), Some("h1"));
        assert_eq!(host_of("docker:db"), None);
        assert_eq!(host_of("remote::docker:x"), None);
        assert_eq!(purpose("remote:h1:docker:db"), "data:remote:h1:docker:db");
        assert_eq!(sh_quote("plain-name_1"), "plain-name_1");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote("a b;rm -rf /"), "'a b;rm -rf /'");
        assert!(safe_name("postgresql@16-main.service"));
        assert!(!safe_name("x; reboot"));
    }

    #[test]
    fn target_selection() {
        // published on all interfaces → the server's loopback
        let d = inspect(json!({ "5432/tcp": [ { "HostIp": "0.0.0.0", "HostPort": "15432" } ] }), json!({ "bridge": { "IPAddress": "172.17.0.5" } }), true);
        assert_eq!(remote_target(&d, 5432), Some(("127.0.0.1".into(), 15432)));
        // published on a specific address
        let d = inspect(json!({ "5432/tcp": [ { "HostIp": "10.1.2.3", "HostPort": "6000" } ] }), json!({}), true);
        assert_eq!(remote_target(&d, 5432), Some(("10.1.2.3".into(), 6000)));
        // not published → bridge IP + container port
        let d = inspect(json!({ "5432/tcp": null }), json!({ "app_net": { "IPAddress": "172.20.0.7" } }), true);
        assert_eq!(remote_target(&d, 5432), Some(("172.20.0.7".into(), 5432)));
        // host networking
        let mut d = inspect(json!({}), json!({ "host": { "IPAddress": "" } }), true);
        d["HostConfig"]["NetworkMode"] = json!("host");
        assert_eq!(remote_target(&d, 5432), Some(("127.0.0.1".into(), 5432)));
        // stopped, unpublished: nothing to reach
        let d = inspect(json!({}), json!({ "bridge": { "IPAddress": "" } }), false);
        assert_eq!(remote_target(&d, 5432), None);
    }

    #[test]
    fn remote_docker_mapping() {
        let d = inspect(json!({}), json!({ "bridge": { "IPAddress": "172.17.0.9" } }), true);
        let e = remote_docker_entry("h1", "db.example.com", &d, true).unwrap();
        let ds = e.ds();
        assert_eq!(ds.id, "remote:h1:docker:shop-db");
        assert_eq!(ds.origin, SourceOrigin::Remote);
        assert_eq!(ds.host_id.as_deref(), Some("h1"));
        assert_eq!(ds.host.as_deref(), Some("db.example.com"));
        assert_eq!(ds.port, Some(5432));
        assert_eq!(ds.database.as_deref(), Some("shop"));
        assert!(ds.has_password);
        assert_eq!(e.secret.as_deref(), Some("pw"));
        assert_eq!(e.remote, Some(RemoteInfo { host_id: "h1".into(), kind: RemoteKind::Docker, target: Some(("172.17.0.9".into(), 5432)), sudo: true }));
        let v = serde_json::to_value(ds).unwrap();
        assert_eq!(v["origin"], "remote");
        assert_eq!(v["hostId"], "h1");
        // local sources keep omitting hostId
        let local = discover::sqlite_entry(std::path::Path::new("C:\\x.db"), vec![]);
        assert!(serde_json::to_value(local.ds()).unwrap().get("hostId").is_none());
    }

    #[test]
    fn systemd_parsing() {
        let text = "Id=postgresql@16-main.service\nLoadState=loaded\nActiveState=active\nSubState=running\nDescription=PostgreSQL Cluster 16-main\n\n\
                    Id=postgresql.service\nLoadState=loaded\nActiveState=active\nSubState=exited\nDescription=PostgreSQL RDBMS\n\n\
                    Id=mariadb.service\nLoadState=loaded\nActiveState=inactive\nSubState=dead\nDescription=MariaDB 10.11 database server\n\n\
                    Id=mariadb.service\nLoadState=loaded\nActiveState=inactive\nSubState=dead\nDescription=MariaDB 10.11 database server\n\n\
                    Id=redis-sentinel.service\nLoadState=loaded\nActiveState=inactive\nSubState=dead\nDescription=Sentinel\n\n\
                    Id=mongod.service\nLoadState=not-found\nActiveState=inactive\nSubState=dead\nDescription=mongod.service\n\n\
                    Id=redis-server.service\nLoadState=loaded\nActiveState=active\nSubState=running\nDescription=Advanced key-value store\n";
        let units = parse_systemctl_show(text);
        assert_eq!(units.len(), 6, "duplicates (aliases) collapse");
        let files = parse_config_dump(
            "==> /etc/postgresql/16/main/postgresql.conf\nport = 5433\n==> /etc/postgresql/15/main/postgresql.conf\nport = 5432\n\
             ==> /etc/mysql/mariadb.conf.d/50-server.cnf\n[mysqld]\nport = 3307\n==> /etc/redis/redis.conf\nport 6380\nrequirepass s3cret\n",
        );
        assert_eq!(files.len(), 4);
        let entries = remote_service_entries("h1", "srv", &units, &files);
        let ids: Vec<String> = entries.iter().map(|e| e.ds().id.clone()).collect();
        assert_eq!(ids, vec!["remote:h1:service:postgresql@16-main.service", "remote:h1:service:mariadb.service", "remote:h1:service:redis-server.service"]);
        let pg = &entries[0];
        assert_eq!((pg.ds().port, pg.ds().status, pg.ds().can_start), (Some(5433), SourceStatus::Running, false));
        assert_eq!(pg.ds().name, "PostgreSQL Cluster 16-main");
        assert_eq!(pg.remote.as_ref().unwrap().target, Some(("127.0.0.1".into(), 5433)));
        let maria = &entries[1];
        assert_eq!((maria.ds().engine, maria.ds().port, maria.ds().status, maria.ds().can_start), (DbEngine::Mariadb, Some(3307), SourceStatus::Stopped, true));
        let redis = &entries[2];
        assert_eq!((redis.ds().port, redis.secret.as_deref(), redis.ds().has_password), (Some(6380), Some("s3cret"), true));
        assert_eq!(unit_engine("mysqld.service"), Some(DbEngine::Mysql));
        assert_eq!(unit_engine("valkey-server.service"), Some(DbEngine::Redis));
        assert_eq!(unit_engine("nginx.service"), None);
        assert_eq!(unit_config(DbEngine::Postgres, "postgresql-15.service", &[("/var/lib/pgsql/15/data/postgresql.conf".into(), "port=5444\n".into())]).0, Some(5444));
    }

    #[test]
    fn shells_never_carry_passwords() {
        let d = inspect(json!({}), json!({ "bridge": { "IPAddress": "172.17.0.9" } }), true);
        let mut e = remote_docker_entry("h1", "srv", &d, false).unwrap();
        let creds = Creds { user: Some("app".into()), password: Some("topsecret".into()), database: None };
        let cmd = remote_client_command(&e, &creds, Some("shop")).unwrap();
        assert_eq!(cmd, "docker exec -it shop-db sh -c 'exec psql -U app -d shop'");
        assert!(!cmd.contains("topsecret"));
        // MariaDB in a container: client chosen inside, password prompted
        e.ds.as_mut().unwrap().engine = DbEngine::Mariadb;
        let cmd = remote_client_command(&e, &creds, None).unwrap();
        assert!(cmd.contains("command -v mariadb") && cmd.contains(" -p"), "{cmd}");
        assert!(!cmd.contains("topsecret"));
        // a database name can't turn into a client option / a libpq connection string
        let cmd = remote_client_command(&e, &creds, Some("--execute=DROP DATABASE x")).unwrap();
        assert!(cmd.contains("--database=--execute=DROP DATABASE x") && !cmd.contains(" --execute"), "{cmd}");
        e.ds.as_mut().unwrap().engine = DbEngine::Postgres;
        let cmd = remote_client_command(&e, &creds, Some("host=evil dbname=x")).unwrap();
        assert!(cmd.contains("-d '\\''dbname="), "{cmd}");
        e.ds.as_mut().unwrap().engine = DbEngine::Mariadb;
        // a service: TCP to the configured port, client prompts
        let units = parse_systemctl_show("Id=redis-server.service\nLoadState=loaded\nActiveState=active\nSubState=running\nDescription=r\n");
        let r = remote_service_entries("h1", "srv", &units, &[("/etc/redis/redis.conf".into(), "port 6390\nrequirepass x\n".into())]);
        let cmd = remote_client_command(&r[0], &Creds::default(), Some("db3")).unwrap();
        assert_eq!(cmd, "redis-cli -h 127.0.0.1 -p 6390 --askpass -n 3");
        assert!(!cmd.contains(" x"));
    }
}
