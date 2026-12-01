//! Pure conversions from engine models to the contract types (unit-tested).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use bollard::models::{
    ContainerInspectResponse, ContainerStateStatusEnum, ContainerSummary as ApiSummary, ContainerSummaryHealthStatusEnum,
    ContainerSummaryStateEnum, HealthStatusEnum, MountPoint, PortMap, PortSummary, RestartPolicyNameEnum,
};
use regex::Regex;

use crate::types::{ContainerDetail, ContainerSummary, DbEngine, EnvVar, MountInfo, PortBinding};

pub const LABEL_PROJECT: &str = "com.docker.compose.project";
pub const LABEL_SERVICE: &str = "com.docker.compose.service";
pub const LABEL_CONFIG_FILES: &str = "com.docker.compose.project.config_files";
pub const LABEL_WORKING_DIR: &str = "com.docker.compose.project.working_dir";
pub const LABEL_ENV_FILE: &str = "com.docker.compose.project.environment_file";

// ---------------------------------------------------------------------------
// small helpers

/// `/hosh-postgres-1` → `hosh-postgres-1`
pub fn strip_slash(s: &str) -> String {
    s.strip_prefix('/').unwrap_or(s).to_string()
}

/// RFC 3339 → ms since the epoch; Docker's zero time (`0001-01-01T00:00:00Z`)
/// and anything unparsable → `None`.
pub fn parse_ts_ms(s: &str) -> Option<u64> {
    let t = s.trim();
    if t.is_empty() || t.starts_with("0001-01-01") {
        return None;
    }
    let ms = chrono::DateTime::parse_from_rfc3339(t).ok()?.timestamp_millis();
    u64::try_from(ms).ok().filter(|m| *m > 0)
}

/// Seconds since the epoch (list APIs) → ms.
pub fn secs_to_ms(secs: i64) -> u64 {
    u64::try_from(secs).unwrap_or(0).saturating_mul(1000)
}

/// `KEY=value` names that look like secrets — the UI masks those values.
pub fn is_secret_key(key: &str) -> bool {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)PASS|SECRET|TOKEN|KEY|PWD|CREDENTIAL").expect("static regex"));
    RE.is_match(key)
}

/// `Config.Env` → key/value pairs (split on the first `=`; a bare `NAME`
/// means "inherit" and has an empty value).
pub fn split_env(env: &[String]) -> Vec<EnvVar> {
    env.iter()
        .filter(|e| !e.is_empty())
        .map(|e| {
            let (k, v) = e.split_once('=').unwrap_or((e.as_str(), ""));
            EnvVar { key: k.to_string(), value: v.to_string(), secret: is_secret_key(k) }
        })
        .collect()
}

/// argv → one display line; arguments with spaces/quotes are double-quoted.
pub fn join_command(argv: &[String]) -> String {
    argv.iter()
        .map(|a| {
            if a.is_empty() {
                "\"\"".to_string()
            } else if a.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'') {
                format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// database engine detection

/// Path segments of an image reference without the registry host, tag and
/// digest, lowercased: `docker.io/bitnami/postgresql:16` → `["bitnami", "postgresql"]`.
fn image_segments(image: &str) -> Vec<String> {
    let s = image.trim().to_ascii_lowercase();
    if s.starts_with("sha256:") {
        return vec![];
    }
    let s = s.split('@').next().unwrap_or("");
    let mut segs: Vec<&str> = s.split('/').collect();
    if segs.len() > 1 {
        let first = segs[0];
        if first.contains('.') || first.contains(':') || first == "localhost" || first.starts_with('[') {
            segs.remove(0);
        }
    }
    // tag on the last segment (the registry port was removed with the host)
    if let Some(last) = segs.last_mut() {
        if let Some(i) = last.find(':') {
            *last = &last[..i];
        }
    }
    segs.into_iter().filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// Images that only *talk to* a database (admin UIs, exporters, proxies).
const NOT_A_SERVER: [&str; 14] = [
    "exporter", "express", "commander", "insight", "admin", "ui", "web", "gui", "backup", "operator", "proxy",
    "sentinel", "client", "cli",
];

/// Recognise a database server image: postgres / mysql / mariadb /
/// mongo(db) / redis (+ well-known variants such as postgis, pgvector,
/// timescaledb, bitnami/postgresql, percona, valkey, keydb, redis-stack).
pub fn engine_from_image(image: &str) -> Option<DbEngine> {
    let tokens: Vec<String> = image_segments(image)
        .iter()
        .flat_map(|seg| seg.split(['-', '_', '.']).map(str::to_string).collect::<Vec<_>>())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() || tokens.iter().any(|t| NOT_A_SERVER.contains(&t.as_str())) {
        return None;
    }
    let has = |names: &[&str]| tokens.iter().any(|t| names.contains(&t.as_str()));
    if has(&["mongo", "mongodb"]) {
        Some(DbEngine::Mongodb)
    } else if has(&["mariadb"]) {
        Some(DbEngine::Mariadb)
    } else if has(&["postgres", "postgresql", "postgis", "pgvector", "timescaledb"]) {
        Some(DbEngine::Postgres)
    } else if has(&["mysql", "percona"]) {
        Some(DbEngine::Mysql)
    } else if has(&["redis", "valkey", "keydb"]) {
        Some(DbEngine::Redis)
    } else {
        None
    }
}

/// Explorer source id for a database container (same scheme as crates/data):
/// `docker:<name>` here, `remote:<hostId>:docker:<name>` on a remote host.
pub fn source_id(host_id: Option<&str>, container_name: &str) -> String {
    crate::context::source_id(host_id, container_name)
}

// ---------------------------------------------------------------------------
// state / health / ports

pub fn summary_state(s: Option<ContainerSummaryStateEnum>) -> &'static str {
    use ContainerSummaryStateEnum as S;
    match s {
        Some(S::RUNNING) | Some(S::STOPPING) => "running",
        Some(S::PAUSED) => "paused",
        Some(S::RESTARTING) => "restarting",
        Some(S::REMOVING) => "removing",
        Some(S::DEAD) => "dead",
        Some(S::EXITED) | Some(S::STOPPED) => "exited",
        Some(S::CREATED) | Some(S::EMPTY) | None => "created",
    }
}

pub fn inspect_state(s: Option<ContainerStateStatusEnum>) -> &'static str {
    use ContainerStateStatusEnum as S;
    match s {
        Some(S::RUNNING) | Some(S::STOPPING) => "running",
        Some(S::PAUSED) => "paused",
        Some(S::RESTARTING) => "restarting",
        Some(S::REMOVING) => "removing",
        Some(S::DEAD) => "dead",
        Some(S::EXITED) | Some(S::STOPPED) => "exited",
        Some(S::CREATED) | Some(S::EMPTY) | None => "created",
    }
}

/// Health from the human status (`Up 2 hours (healthy)`, `(health: starting)`).
pub fn health_from_status(status: &str) -> Option<&'static str> {
    if status.contains("(healthy)") {
        Some("healthy")
    } else if status.contains("(unhealthy)") {
        Some("unhealthy")
    } else if status.contains("(health: starting)") {
        Some("starting")
    } else {
        None
    }
}

fn summary_health(h: Option<ContainerSummaryHealthStatusEnum>, status: &str) -> Option<String> {
    use ContainerSummaryHealthStatusEnum as H;
    let v = match h {
        Some(H::HEALTHY) => Some("healthy"),
        Some(H::UNHEALTHY) => Some("unhealthy"),
        Some(H::STARTING) => Some("starting"),
        Some(H::NONE) => None,
        Some(H::EMPTY) | None => health_from_status(status),
    };
    v.map(str::to_string)
}

fn inspect_health(h: Option<HealthStatusEnum>) -> Option<String> {
    match h {
        Some(HealthStatusEnum::HEALTHY) => Some("healthy".into()),
        Some(HealthStatusEnum::UNHEALTHY) => Some("unhealthy".into()),
        Some(HealthStatusEnum::STARTING) => Some("starting".into()),
        _ => None,
    }
}

/// Sort + dedupe: Docker reports `0.0.0.0` and `::` bindings of the same port
/// separately — keep one (IPv4 first); an unpublished exposed port is dropped
/// when the same container port is also published.
pub fn normalize_ports(mut ports: Vec<PortBinding>) -> Vec<PortBinding> {
    let is_v6 = |p: &PortBinding| p.host_ip.as_deref().is_some_and(|ip| ip.contains(':'));
    ports.sort_by(|a, b| {
        (a.container_port, &a.protocol, a.host_port.is_none(), a.host_port, is_v6(a), &a.host_ip).cmp(&(
            b.container_port,
            &b.protocol,
            b.host_port.is_none(),
            b.host_port,
            is_v6(b),
            &b.host_ip,
        ))
    });
    let mut out: Vec<PortBinding> = Vec::new();
    for p in ports {
        let dup = out.iter().any(|q| {
            q.container_port == p.container_port
                && q.protocol == p.protocol
                && (q.host_port == p.host_port || p.host_port.is_none())
        });
        if !dup {
            out.push(p);
        }
    }
    out
}

pub fn ports_from_summary(ports: &[PortSummary]) -> Vec<PortBinding> {
    normalize_ports(
        ports
            .iter()
            .map(|p| PortBinding {
                host_ip: p.ip.clone().filter(|s| !s.is_empty()),
                host_port: p.public_port.filter(|p| *p > 0),
                container_port: p.private_port,
                protocol: p.typ.map(|t| t.to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "tcp".into()),
            })
            .collect(),
    )
}

/// `NetworkSettings.Ports` (`"5432/tcp": [{HostIp, HostPort}] | null`).
pub fn ports_from_map(map: &PortMap) -> Vec<PortBinding> {
    let mut out = Vec::new();
    for (key, bindings) in map {
        let (port, proto) = key.split_once('/').unwrap_or((key.as_str(), "tcp"));
        let Ok(container_port) = port.parse::<u16>() else { continue };
        match bindings.as_deref() {
            Some(list) if !list.is_empty() => {
                for b in list {
                    out.push(PortBinding {
                        host_ip: b.host_ip.clone().filter(|s| !s.is_empty()),
                        host_port: b.host_port.as_deref().and_then(|p| p.parse().ok()).filter(|p| *p > 0),
                        container_port,
                        protocol: proto.to_string(),
                    });
                }
            }
            _ => out.push(PortBinding { host_ip: None, host_port: None, container_port, protocol: proto.to_string() }),
        }
    }
    normalize_ports(out)
}

// ---------------------------------------------------------------------------
// containers

fn label(labels: Option<&HashMap<String, String>>, key: &str) -> Option<String> {
    labels.and_then(|l| l.get(key)).map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn engine_fields(host_id: Option<&str>, name: &str, image: &str) -> (Option<DbEngine>, Option<String>) {
    let engine = engine_from_image(image);
    (engine, engine.map(|_| source_id(host_id, name)))
}

/// `GET /containers/json` entry → `ContainerSummary` (`host_id`: the remote
/// host the engine runs on, `None` = this computer).
pub fn summary_from_list(c: &ApiSummary, host_id: Option<&str>) -> ContainerSummary {
    let name = c.names.as_deref().and_then(|n| n.first()).map(|n| strip_slash(n)).unwrap_or_default();
    let image = c.image.clone().unwrap_or_default();
    let status = c.status.clone().unwrap_or_default();
    let mut networks: Vec<String> = c
        .network_settings
        .as_ref()
        .and_then(|n| n.networks.as_ref())
        .map(|n| n.keys().cloned().collect())
        .unwrap_or_default();
    networks.sort();
    let (engine, source_id) = engine_fields(host_id, &name, &image);
    ContainerSummary {
        id: c.id.clone().unwrap_or_default(),
        state: summary_state(c.state).to_string(),
        health: summary_health(c.health.as_ref().and_then(|h| h.status), &status),
        status,
        created_at: secs_to_ms(c.created.unwrap_or(0)),
        ports: ports_from_summary(c.ports.as_deref().unwrap_or_default()),
        compose_project: label(c.labels.as_ref(), LABEL_PROJECT),
        compose_service: label(c.labels.as_ref(), LABEL_SERVICE),
        engine,
        source_id,
        networks,
        name,
        image,
    }
}

/// A human status like `docker ps` shows, for when only inspect data exists.
fn synth_status(state: &str, exit_code: Option<i64>) -> String {
    match state {
        "running" => "Up".into(),
        "paused" => "Up (Paused)".into(),
        "restarting" => "Restarting".into(),
        "exited" => format!("Exited ({})", exit_code.unwrap_or(0)),
        "created" => "Created".into(),
        "removing" => "Removal In Progress".into(),
        _ => "Dead".into(),
    }
}

fn mount_info(m: &MountPoint) -> MountInfo {
    let kind = m.typ.clone().unwrap_or_default();
    // named volumes: the volume name says more than /var/lib/docker/volumes/<n>/_data
    let source = match (&*kind, m.name.as_deref()) {
        ("volume", Some(n)) if !n.is_empty() => n.to_string(),
        _ => m.source.clone().unwrap_or_default(),
    };
    MountInfo {
        kind,
        source,
        destination: m.destination.clone().unwrap_or_default(),
        mode: m.mode.clone().unwrap_or_default(),
        rw: m.rw.unwrap_or(false),
    }
}

/// `GET /containers/{id}/json` (+ the list entry for the human status /
/// published ports when available) → `ContainerDetail`.
pub fn detail_from(listed: Option<ContainerSummary>, c: &ContainerInspectResponse, host_id: Option<&str>) -> ContainerDetail {
    let config = c.config.as_ref();
    let state = c.state.as_ref();
    let state_str = inspect_state(state.and_then(|s| s.status));
    let running = matches!(state_str, "running" | "paused" | "restarting");
    let finished_at = state.and_then(|s| s.finished_at.as_deref()).and_then(parse_ts_ms);
    let exit_code = if running || finished_at.is_none() { None } else { state.and_then(|s| s.exit_code) };
    let labels_map = config.and_then(|c| c.labels.as_ref());
    let summary = listed.unwrap_or_else(|| {
        let name = strip_slash(c.name.as_deref().unwrap_or(""));
        let image = config.and_then(|c| c.image.clone()).or_else(|| c.image.clone()).unwrap_or_default();
        let (engine, source_id) = engine_fields(host_id, &name, &image);
        let mut networks: Vec<String> = c
            .network_settings
            .as_ref()
            .and_then(|n| n.networks.as_ref())
            .map(|n| n.keys().cloned().collect())
            .unwrap_or_default();
        networks.sort();
        ContainerSummary {
            id: c.id.clone().unwrap_or_default(),
            name,
            image,
            state: state_str.to_string(),
            status: synth_status(state_str, state.and_then(|s| s.exit_code)),
            created_at: c.created.as_deref().and_then(parse_ts_ms).unwrap_or(0),
            ports: c.network_settings.as_ref().and_then(|n| n.ports.as_ref()).map(ports_from_map).unwrap_or_default(),
            compose_project: label(labels_map, LABEL_PROJECT),
            compose_service: label(labels_map, LABEL_SERVICE),
            engine,
            source_id,
            networks,
            health: inspect_health(state.and_then(|s| s.health.as_ref()).and_then(|h| h.status)),
        }
    });
    let restart_policy = c
        .host_config
        .as_ref()
        .and_then(|h| h.restart_policy.as_ref())
        .map(|r| {
            let name = match r.name {
                Some(RestartPolicyNameEnum::EMPTY) | None => "no".to_string(),
                Some(n) => n.to_string(),
            };
            match r.maximum_retry_count {
                Some(n) if n > 0 && name == "on-failure" => format!("on-failure:{n}"),
                _ => name,
            }
        })
        .unwrap_or_else(|| "no".into());
    let ip_addresses: BTreeMap<String, String> = c
        .network_settings
        .as_ref()
        .and_then(|n| n.networks.as_ref())
        .map(|nets| {
            nets.iter()
                .filter_map(|(k, v)| v.ip_address.clone().filter(|ip| !ip.is_empty()).map(|ip| (k.clone(), ip)))
                .collect()
        })
        .unwrap_or_default();
    ContainerDetail {
        command: join_command(config.and_then(|c| c.cmd.as_deref()).unwrap_or_default()),
        entrypoint: join_command(config.and_then(|c| c.entrypoint.as_deref()).unwrap_or_default()),
        working_dir: config.and_then(|c| c.working_dir.clone()).unwrap_or_default(),
        env: split_env(config.and_then(|c| c.env.as_deref()).unwrap_or_default()),
        mounts: c.mounts.as_deref().unwrap_or_default().iter().map(mount_info).collect(),
        labels: labels_map.map(|l| l.iter().map(|(k, v)| (k.clone(), v.clone())).collect()).unwrap_or_default(),
        restart_policy,
        ip_addresses,
        started_at: state.and_then(|s| s.started_at.as_deref()).and_then(parse_ts_ms),
        finished_at,
        exit_code,
        platform: c.platform.clone().filter(|p| !p.is_empty()),
        summary,
    }
}

// ---------------------------------------------------------------------------
// compose

/// `docker compose ls` status: `running(2), exited(1)` (states sorted by name).
pub fn combined_status<'a>(states: impl IntoIterator<Item = &'a str>) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for s in states {
        *counts.entry(s).or_default() += 1;
    }
    counts.iter().map(|(s, n)| format!("{s}({n})")).collect::<Vec<_>>().join(", ")
}

/// `a.yml,b.yml` (compose label / `compose ls` ConfigFiles) → unique list.
pub fn split_config_files(s: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    s.split(',')
        .map(str::trim)
        .filter(|f| !f.is_empty() && seen.insert(f.to_ascii_lowercase()))
        .map(str::to_string)
        .collect()
}

/// Windows path for prefix comparisons: `\` separators, no trailing `\`,
/// no `\\?\` prefix, lowercase.
fn norm_path(p: &str) -> String {
    let s = p.trim().replace('/', "\\");
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches('\\').to_lowercase()
}

/// The DevFlow project (`(id, path)`) whose folder contains `dir`; the most
/// specific (longest path) wins.
pub fn project_for_dir(dir: &str, projects: &[(String, String)]) -> Option<String> {
    let d = norm_path(dir);
    if d.is_empty() {
        return None;
    }
    projects
        .iter()
        .filter_map(|(id, path)| {
            let p = norm_path(path);
            (!p.is_empty() && (d == p || d.starts_with(&format!("{p}\\")))).then_some((p.len(), id))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, id)| id.clone())
}

/// Parent folder of a config file path.
pub fn parent_dir(file: &str) -> Option<String> {
    let f = file.replace('/', "\\");
    f.rfind('\\').map(|i| f[..i].to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn engines_from_image_names() {
        use DbEngine::*;
        let cases: &[(&str, Option<DbEngine>)] = &[
            ("postgres:17-alpine", Some(Postgres)),
            ("postgres", Some(Postgres)),
            ("docker.io/library/postgres:16@sha256:aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb791341686928560263b3", Some(Postgres)),
            ("bitnami/postgresql:16", Some(Postgres)),
            ("postgis/postgis:16-3.4", Some(Postgres)),
            ("pgvector/pgvector:pg16", Some(Postgres)),
            ("timescale/timescaledb-ha:pg16", Some(Postgres)),
            ("supabase/postgres:15.1.0.147", Some(Postgres)),
            ("mysql:8.4", Some(Mysql)),
            ("mysql/mysql-server", Some(Mysql)),
            ("container-registry.oracle.com/mysql/community-server:9", Some(Mysql)),
            ("percona/percona-server:8.0", Some(Mysql)),
            ("mariadb:11", Some(Mariadb)),
            ("bitnami/mariadb", Some(Mariadb)),
            ("mongo:7", Some(Mongodb)),
            ("mongodb/mongodb-community-server:7.0-ubi8", Some(Mongodb)),
            ("percona/percona-server-mongodb:7.0", Some(Mongodb)),
            ("redis:7-alpine", Some(Redis)),
            ("redis/redis-stack-server:latest", Some(Redis)),
            ("valkey/valkey:8", Some(Redis)),
            ("eqalpha/keydb", Some(Redis)),
            ("localhost:5000/redis:7", Some(Redis)),
            // not database servers
            ("postgrest/postgrest", None),
            ("dpage/pgadmin4", None),
            ("prometheuscommunity/postgres-exporter", None),
            ("oliver006/redis_exporter", None),
            ("rediscommander/redis-commander", None),
            ("redislabs/redisinsight", None),
            ("mongo-express:1", None),
            ("phpmyadmin", None),
            ("adminer", None),
            ("livekit/livekit-server:latest", None),
            ("docker.elastic.co/elasticsearch/elasticsearch:9.1.0", None),
            ("redis.example.com/app:1", None), // registry host is not the image
            ("sha256:b0f9560a2de0aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb79134168", None),
            ("hosh-website:ci2", None),
            ("", None),
        ];
        for (image, want) in cases {
            assert_eq!(engine_from_image(image), *want, "{image}");
        }
        assert_eq!(source_id(None, "hosh-postgres-1"), "docker:hosh-postgres-1");
        assert_eq!(source_id(Some("h1"), "pg"), "remote:h1:docker:pg");
    }

    #[test]
    fn env_secrets() {
        let env: Vec<String> = [
            "POSTGRES_PASSWORD=s3cret",
            "MYSQL_ROOT_PASSWORD=x=y",
            "API_KEY=k",
            "GITHUB_TOKEN=t",
            "aws_secret_access_key=a",
            "DB_PWD=p",
            "GOOGLE_APPLICATION_CREDENTIALS=/c.json",
            "PATH=/usr/local/bin:/usr/bin",
            "POSTGRES_USER=app",
            "LANG=C.UTF-8",
            "INHERITED",
            "",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let v = split_env(&env);
        let got: Vec<(&str, &str, bool)> = v.iter().map(|e| (e.key.as_str(), e.value.as_str(), e.secret)).collect();
        assert_eq!(
            got,
            vec![
                ("POSTGRES_PASSWORD", "s3cret", true),
                ("MYSQL_ROOT_PASSWORD", "x=y", true),
                ("API_KEY", "k", true),
                ("GITHUB_TOKEN", "t", true),
                ("aws_secret_access_key", "a", true),
                ("DB_PWD", "p", true),
                ("GOOGLE_APPLICATION_CREDENTIALS", "/c.json", true),
                ("PATH", "/usr/local/bin:/usr/bin", false),
                ("POSTGRES_USER", "app", false),
                ("LANG", "C.UTF-8", false),
                ("INHERITED", "", false),
            ]
        );
    }

    #[test]
    fn timestamps_and_commands() {
        assert_eq!(parse_ts_ms("2026-11-30T21:14:05.123456789Z"), Some(1_796_073_245_123));
        assert_eq!(parse_ts_ms("2026-11-30T23:14:05.5+02:00"), Some(1_796_073_245_500));
        assert_eq!(parse_ts_ms("0001-01-01T00:00:00Z"), None);
        assert_eq!(parse_ts_ms(""), None);
        assert_eq!(parse_ts_ms("yesterday"), None);
        assert_eq!(secs_to_ms(1_700_000_000), 1_700_000_000_000);
        assert_eq!(secs_to_ms(-5), 0);
        let argv: Vec<String> = ["redis-server", "--save", "", "--requirepass", "a b"].iter().map(|s| s.to_string()).collect();
        assert_eq!(join_command(&argv), r#"redis-server --save "" --requirepass "a b""#);
        assert_eq!(join_command(&[]), "");
    }

    #[test]
    fn ports_are_deduped_and_sorted() {
        let list: Vec<PortSummary> = serde_json::from_value(json!([
            { "IP": "::", "PrivatePort": 5432, "PublicPort": 5432, "Type": "tcp" },
            { "IP": "0.0.0.0", "PrivatePort": 5432, "PublicPort": 5432, "Type": "tcp" },
            { "PrivatePort": 8080, "Type": "tcp" },
            { "IP": "127.0.0.1", "PrivatePort": 6379, "PublicPort": 16379, "Type": "tcp" },
            { "IP": "0.0.0.0", "PrivatePort": 7882, "PublicPort": 7882, "Type": "udp" }
        ]))
        .unwrap();
        let p = ports_from_summary(&list);
        let short: Vec<(Option<&str>, Option<u16>, u16, &str)> =
            p.iter().map(|b| (b.host_ip.as_deref(), b.host_port, b.container_port, b.protocol.as_str())).collect();
        assert_eq!(
            short,
            vec![
                (Some("0.0.0.0"), Some(5432), 5432, "tcp"),
                (Some("127.0.0.1"), Some(16379), 6379, "tcp"),
                (Some("0.0.0.0"), Some(7882), 7882, "udp"),
                (None, None, 8080, "tcp"),
            ]
        );
        let map: PortMap = serde_json::from_value(json!({
            "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "5434" }],
            "9000/tcp": null,
            "bad/tcp": null
        }))
        .unwrap();
        let p = ports_from_map(&map);
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].host_port, p[0].container_port), (Some(5434), 5432));
        assert_eq!((p[1].host_port, p[1].container_port), (None, 9000));
    }

    /// Real `GET /containers/json` + `/containers/{id}/json` shapes (Docker 29).
    #[test]
    fn summary_and_detail() {
        let listed: ApiSummary = serde_json::from_value(json!({
            "Id": "ae83861b22cd5e0a6a3b0f2f0b5f5c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b",
            "Names": ["/hosh-postgres-1"],
            "Image": "postgres:17-alpine",
            "ImageID": "sha256:aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb791341686928560263b3",
            "Command": "docker-entrypoint.sh postgres",
            "Created": 1764000000,
            "Ports": [{ "IP": "127.0.0.1", "PrivatePort": 5432, "PublicPort": 5437, "Type": "tcp" }],
            "Labels": {
                "com.docker.compose.project": "hosh",
                "com.docker.compose.service": "postgres",
                "com.docker.compose.project.working_dir": "D:\\dev\\hosh"
            },
            "State": "running",
            "Status": "Up 2 hours (healthy)",
            "HostConfig": { "NetworkMode": "hosh_default" },
            "NetworkSettings": { "Networks": { "hosh_default": { "IPAddress": "172.19.0.2" } } },
            "Mounts": [{ "Type": "volume", "Name": "hosh_hosh-postgres", "Source": "", "Destination": "/var/lib/postgresql/data", "Driver": "local", "Mode": "z", "RW": true, "Propagation": "" }]
        }))
        .unwrap();
        let s = summary_from_list(&listed, None);
        assert_eq!(s.name, "hosh-postgres-1");
        assert_eq!(s.state, "running");
        assert_eq!(s.health.as_deref(), Some("healthy"));
        assert_eq!(s.created_at, 1_764_000_000_000);
        assert_eq!((s.compose_project.as_deref(), s.compose_service.as_deref()), (Some("hosh"), Some("postgres")));
        assert_eq!(s.engine, Some(DbEngine::Postgres));
        assert_eq!(s.source_id.as_deref(), Some("docker:hosh-postgres-1"));
        assert_eq!(s.networks, vec!["hosh_default"]);
        assert_eq!(s.ports[0].host_port, Some(5437));

        let inspect: ContainerInspectResponse = serde_json::from_value(json!({
            "Id": "ae83861b22cd5e0a6a3b0f2f0b5f5c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a3b",
            "Created": "2025-11-24T16:00:00.5Z",
            "Path": "docker-entrypoint.sh",
            "Args": ["postgres"],
            "State": {
                "Status": "running", "Running": true, "Paused": false, "Restarting": false, "OOMKilled": false,
                "Dead": false, "Pid": 42, "ExitCode": 0, "Error": "",
                "StartedAt": "2026-11-30T10:00:00.000000001Z", "FinishedAt": "0001-01-01T00:00:00Z",
                "Health": { "Status": "healthy", "FailingStreak": 0, "Log": [] }
            },
            "Image": "sha256:aa90e97ee862e558111d34cfb8b2c4bec768c2b039fb791341686928560263b3",
            "Name": "/hosh-postgres-1",
            "RestartCount": 0,
            "Platform": "linux",
            "HostConfig": { "RestartPolicy": { "Name": "unless-stopped", "MaximumRetryCount": 0 } },
            "Mounts": [{ "Type": "volume", "Name": "hosh_hosh-postgres", "Source": "/var/lib/docker/volumes/hosh_hosh-postgres/_data", "Destination": "/var/lib/postgresql/data", "Driver": "local", "Mode": "z", "RW": true, "Propagation": "" },
                       { "Type": "bind", "Source": "/run/desktop/mnt/host/d/dev/hosh/init", "Destination": "/docker-entrypoint-initdb.d", "Mode": "ro", "RW": false, "Propagation": "rprivate" }],
            "Config": {
                "Hostname": "ae83861b22cd", "Env": ["POSTGRES_PASSWORD=hunter2", "POSTGRES_USER=hosh", "PGDATA=/var/lib/postgresql/data"],
                "Cmd": ["postgres"], "Image": "postgres:17-alpine", "WorkingDir": "/", "Entrypoint": ["docker-entrypoint.sh"],
                "Labels": { "com.docker.compose.project": "hosh", "com.docker.compose.service": "postgres" }
            },
            "NetworkSettings": {
                "Ports": { "5432/tcp": [{ "HostIp": "127.0.0.1", "HostPort": "5437" }] },
                "Networks": { "hosh_default": { "IPAddress": "172.19.0.2", "Gateway": "172.19.0.1" } }
            }
        }))
        .unwrap();
        let d = detail_from(Some(s.clone()), &inspect, None);
        assert_eq!(d.summary, s);
        assert_eq!((d.command.as_str(), d.entrypoint.as_str(), d.working_dir.as_str()), ("postgres", "docker-entrypoint.sh", "/"));
        assert!(d.env[0].secret && !d.env[1].secret);
        assert_eq!(d.mounts[0].source, "hosh_hosh-postgres");
        assert_eq!((d.mounts[1].kind.as_str(), d.mounts[1].rw, d.mounts[1].mode.as_str()), ("bind", false, "ro"));
        assert_eq!(d.restart_policy, "unless-stopped");
        assert_eq!(d.ip_addresses["hosh_default"], "172.19.0.2");
        assert_eq!(d.started_at, Some(1_796_032_800_000));
        assert_eq!((d.finished_at, d.exit_code), (None, None));
        assert_eq!(d.platform.as_deref(), Some("linux"));
        assert_eq!(d.labels.len(), 2);

        // detail without a list entry: summary synthesized from inspect
        let d2 = detail_from(None, &inspect, None);
        assert_eq!(d2.summary.name, "hosh-postgres-1");
        assert_eq!(d2.summary.image, "postgres:17-alpine");
        assert_eq!(d2.summary.status, "Up");
        assert_eq!(d2.summary.health.as_deref(), Some("healthy"));
        assert_eq!(d2.summary.created_at, 1_764_000_000_500);
        assert_eq!(d2.summary.ports[0].host_port, Some(5437));

        // an exited container reports its exit code + finish time
        let mut stopped = inspect.clone();
        let st = stopped.state.as_mut().unwrap();
        st.status = Some(ContainerStateStatusEnum::EXITED);
        st.exit_code = Some(137);
        st.finished_at = Some("2026-11-30T11:00:00Z".into());
        let d3 = detail_from(None, &stopped, None);
        assert_eq!((d3.summary.state.as_str(), d3.summary.status.as_str()), ("exited", "Exited (137)"));
        assert_eq!(d3.exit_code, Some(137));
        assert_eq!(d3.finished_at, Some(1_796_036_400_000));
        let mut on_failure = inspect.clone();
        on_failure.host_config.as_mut().unwrap().restart_policy =
            Some(serde_json::from_value(json!({ "Name": "on-failure", "MaximumRetryCount": 5 })).unwrap());
        assert_eq!(detail_from(None, &on_failure, None).restart_policy, "on-failure:5");

        // the same containers on a remote host get remote Explorer ids
        let r = summary_from_list(&listed, Some("srv-1"));
        assert_eq!(r.source_id.as_deref(), Some("remote:srv-1:docker:hosh-postgres-1"));
        assert_eq!(r.engine, Some(DbEngine::Postgres));
        let rd = detail_from(None, &inspect, Some("srv-1"));
        assert_eq!(rd.summary.source_id.as_deref(), Some("remote:srv-1:docker:hosh-postgres-1"));
        // non-database containers never get a source id
        let mut web = listed.clone();
        web.image = Some("nginx:1.27".into());
        assert_eq!(summary_from_list(&web, Some("srv-1")).source_id, None);
    }

    #[test]
    fn health_from_human_status() {
        assert_eq!(health_from_status("Up 3 hours (healthy)"), Some("healthy"));
        assert_eq!(health_from_status("Up 1 second (health: starting)"), Some("starting"));
        assert_eq!(health_from_status("Up 5 minutes (unhealthy)"), Some("unhealthy"));
        assert_eq!(health_from_status("Exited (0) 2 days ago"), None);
    }

    #[test]
    fn compose_mapping() {
        assert_eq!(combined_status(["running", "exited", "running"]), "exited(1), running(2)");
        assert_eq!(combined_status(["running"]), "running(1)");
        assert_eq!(combined_status(Vec::<&str>::new()), "");
        assert_eq!(
            split_config_files(r"D:\dev\x\compose.yml, D:\dev\x\compose.override.yml,d:\DEV\x\compose.yml,"),
            vec![r"D:\dev\x\compose.yml".to_string(), r"D:\dev\x\compose.override.yml".to_string()]
        );
        let projects = vec![
            ("p-root".to_string(), r"D:\dev\iranrender-dev-kit".to_string()),
            ("p-inner".to_string(), r"d:/dev/iranrender-dev-kit/iranrender/".to_string()),
            ("p-hosh".to_string(), r"D:\dev\hosh".to_string()),
            ("p-empty".to_string(), String::new()),
        ];
        let dir = r"D:\dev\iranrender-dev-kit\iranrender\.local-dev";
        assert_eq!(project_for_dir(dir, &projects).as_deref(), Some("p-inner")); // most specific wins
        assert_eq!(project_for_dir(r"D:\dev\hosh", &projects).as_deref(), Some("p-hosh"));
        assert_eq!(project_for_dir(r"\\?\D:\DEV\HOSH\", &projects).as_deref(), Some("p-hosh"));
        assert_eq!(project_for_dir(r"D:\dev\hosh-2", &projects), None); // not a path prefix
        assert_eq!(project_for_dir(r"D:\dev", &projects), None);
        assert_eq!(project_for_dir("", &projects), None);
        assert_eq!(parent_dir(r"D:\dev\siq\docker-compose.yml").as_deref(), Some(r"D:\dev\siq"));
        assert_eq!(parent_dir("compose.yml"), None);
    }
}
