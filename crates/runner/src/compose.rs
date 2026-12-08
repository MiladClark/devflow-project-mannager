//! Docker Compose integration (port of `electron/lib/compose.ts` +
//! `electron/ipc/compose.ts`).
//!
//! Channels: `compose:detect|ps|up|down|logs`. Event: `compose:log (LogLine)`.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use devflow_core::{emit, handle, proc, store, Args, Value};
use devflow_sys::{LogLine, LogStream};
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::util::{js_trim, quitting, run_tracked, spawn_path, track_aux, Utf8Decoder};

pub const COMPOSE_NAMES: [&str; 4] = ["docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"];
const DOCKER_TIMEOUT: Duration = Duration::from_millis(120_000);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ComposeService {
    pub name: String,
    pub state: String,
    pub ports: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ComposeStatus {
    pub ok: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    pub services: Vec<ComposeService>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ComposeResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ComposeResult {
    fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()) }
    }
}

pub fn detect_compose_file(project_path: &Path) -> Option<String> {
    COMPOSE_NAMES.iter().find(|n| project_path.join(n).exists()).map(|n| n.to_string())
}

fn compose_args(file: &str, profile: Option<&str>) -> Vec<String> {
    let mut args = vec!["compose".to_string(), "-f".into(), file.to_string()];
    if let Some(p) = profile.filter(|p| !p.is_empty()) {
        args.push("--profile".into());
        args.push(p.to_string());
    }
    args
}

fn log(text: &str, stream: LogStream) {
    emit!("compose:log", LogLine::now(stream, text));
}

struct ComposeConfig {
    project_path: String,
    file: String,
    profile: Option<String>,
}

fn compose_config(project_id: &str) -> Option<ComposeConfig> {
    let p = store::project(project_id)?;
    let file = p.compose_file.clone().or_else(|| detect_compose_file(Path::new(&p.path)))?;
    Some(ComposeConfig { project_path: p.path, file, profile: p.compose_profile })
}

async fn docker_command(args: &[String], cwd: &str) -> tokio::process::Command {
    let mut c = proc::command("docker");
    c.args(args).current_dir(cwd).env("PATH", spawn_path().await);
    c
}

struct DockerOut {
    ok: bool,
    stdout: String,
    stderr: String,
}

/// `execFile('docker', args, { cwd, timeout: 120000 })`
async fn run_docker(args: &[String], cwd: &str) -> DockerOut {
    let out = run_tracked(docker_command(args, cwd).await, DOCKER_TIMEOUT).await;
    DockerOut { ok: out.ok(), stdout: out.stdout, stderr: out.stderr }
}

/// Parse `docker compose ps --format json` output: one JSON object per line
/// (Compose ≥ 2.21) or a single JSON array (older Compose v2).
pub fn parse_compose_ps(stdout: &str) -> Vec<ComposeService> {
    fn service(row: &Value) -> Option<ComposeService> {
        let row = row.as_object()?;
        let mut seen = Vec::<String>::new();
        if let Some(pubs) = row.get("Publishers").and_then(Value::as_array) {
            for p in pubs {
                let published = p.get("PublishedPort").and_then(Value::as_u64).unwrap_or(0);
                let target = p.get("TargetPort").and_then(Value::as_u64).unwrap_or(0);
                let proto = p.get("Protocol").and_then(Value::as_str).unwrap_or("tcp");
                let label = if published > 0 && target > 0 {
                    format!("{published}->{target}/{proto}")
                } else if published > 0 {
                    format!("{published}/{proto}")
                } else if target > 0 {
                    format!("{target}/{proto}")
                } else {
                    continue;
                };
                if !seen.contains(&label) {
                    seen.push(label);
                }
            }
        }
        let ports = if !seen.is_empty() {
            seen.join(", ")
        } else {
            row.get("Ports").and_then(Value::as_str).unwrap_or("").trim().to_string()
        };
        let text = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or("?").to_string();
        Some(ComposeService { name: text("Service"), state: text("State"), ports })
    }
    let mut services = Vec::new();
    for line in stdout.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).filter(|l| !l.is_empty()) {
        match serde_json::from_str::<Value>(line) {
            // older Compose printed one JSON array for all containers
            Ok(Value::Array(rows)) => services.extend(rows.iter().filter_map(service)),
            Ok(v) => services.extend(service(&v)),
            Err(_) => { /* skip malformed line */ }
        }
    }
    services
}

pub async fn compose_ps(project_id: &str) -> ComposeStatus {
    let Some(cfg) = compose_config(project_id) else {
        return ComposeStatus { error: Some("No compose file found.".into()), ..Default::default() };
    };
    let mut args = compose_args(&cfg.file, cfg.profile.as_deref());
    args.extend(["ps", "--format", "json"].map(String::from));
    let res = run_docker(&args, &cfg.project_path).await;
    if !res.ok {
        let err = js_trim(&res.stderr);
        return ComposeStatus {
            file: Some(cfg.file),
            error: Some(if err.is_empty() { "docker compose ps failed".into() } else { err.to_string() }),
            ..Default::default()
        };
    }
    let services = parse_compose_ps(&res.stdout);
    let running = services.iter().any(|s| s.state.to_lowercase().contains("running"));
    ComposeStatus { ok: true, running, file: Some(cfg.file), services, error: None }
}

pub async fn compose_up(project_id: &str) -> ComposeResult {
    let Some(cfg) = compose_config(project_id) else { return ComposeResult::fail("No compose file found.") };
    log(&format!("$ docker compose -f {} up -d", cfg.file), LogStream::Sys);
    let mut args = compose_args(&cfg.file, cfg.profile.as_deref());
    args.extend(["up", "-d"].map(String::from));
    let res = run_docker(&args, &cfg.project_path).await;
    if !res.ok {
        let err = js_trim(&res.stderr);
        let err = if err.is_empty() { "docker compose up failed".to_string() } else { err.to_string() };
        log(&err, LogStream::Err);
        return ComposeResult::fail(err);
    }
    let out = js_trim(&res.stdout);
    if !out.is_empty() {
        log(out, LogStream::Out);
    }
    ComposeResult { ok: true, error: None }
}

pub async fn compose_down(project_id: &str) -> ComposeResult {
    let Some(cfg) = compose_config(project_id) else { return ComposeResult::fail("No compose file found.") };
    log(&format!("$ docker compose -f {} down", cfg.file), LogStream::Sys);
    let mut args = compose_args(&cfg.file, cfg.profile.as_deref());
    args.push("down".into());
    let res = run_docker(&args, &cfg.project_path).await;
    if !res.ok {
        let err = js_trim(&res.stderr);
        let err = if err.is_empty() { "docker compose down failed".to_string() } else { err.to_string() };
        log(&err, LogStream::Err);
        return ComposeResult::fail(err);
    }
    ComposeResult { ok: true, error: None }
}

pub async fn compose_restart(project_id: &str, service: Option<&str>) -> ComposeResult {
    let Some(cfg) = compose_config(project_id) else { return ComposeResult::fail("No compose file found.") };
    let svc = service.filter(|s| !s.trim().is_empty());
    match svc {
        Some(s) => log(&format!("$ docker compose -f {} restart {s}", cfg.file), LogStream::Sys),
        None => log(&format!("$ docker compose -f {} restart", cfg.file), LogStream::Sys),
    }
    let mut args = compose_args(&cfg.file, cfg.profile.as_deref());
    args.push("restart".into());
    if let Some(s) = svc {
        args.push(s.to_string());
    }
    let res = run_docker(&args, &cfg.project_path).await;
    if !res.ok {
        let err = js_trim(&res.stderr);
        let err = if err.is_empty() { "docker compose restart failed".to_string() } else { err.to_string() };
        log(&err, LogStream::Err);
        return ComposeResult::fail(err);
    }
    let out = js_trim(&res.stdout);
    if !out.is_empty() {
        log(out, LogStream::Out);
    }
    ComposeResult { ok: true, error: None }
}

/// Forward each output chunk as one `compose:log` entry (as the TS did).
async fn forward_chunks<R: AsyncRead + Unpin>(mut r: R, stream: LogStream) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut dec = Utf8Decoder::default();
    while let Ok(n) = r.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let text = dec.push(&buf[..n]);
        if !text.is_empty() {
            log(&text, stream);
        }
    }
    let rest = dec.finish();
    if !rest.is_empty() {
        log(&rest, stream);
    }
}

pub async fn compose_logs(project_id: &str, service: Option<&str>) -> ComposeResult {
    let Some(cfg) = compose_config(project_id) else { return ComposeResult::fail("No compose file found.") };
    if quitting() {
        return ComposeResult::fail("DevFlow is quitting");
    }
    let mut args = compose_args(&cfg.file, cfg.profile.as_deref());
    args.extend(["logs", "--tail", "100"].map(String::from));
    if let Some(s) = service.filter(|s| !s.is_empty()) {
        args.push(s.to_string());
    }
    let mut cmd = docker_command(&args, &cfg.project_path).await;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ComposeResult::fail(e.to_string()),
    };
    let _guard = child.id().map(track_aux);
    let out = child.stdout.take().map(|o| tokio::spawn(forward_chunks(o, LogStream::Out)));
    let err = child.stderr.take().map(|e| tokio::spawn(forward_chunks(e, LogStream::Err)));
    let status = child.wait().await;
    let readers: Vec<_> = [out, err].into_iter().flatten().collect();
    let aborts: Vec<_> = readers.iter().map(|h| h.abort_handle()).collect();
    let _ = tokio::time::timeout(Duration::from_millis(1500), futures::future::join_all(readers)).await;
    for a in aborts {
        a.abort();
    }
    match status {
        Ok(s) if s.code() == Some(0) => ComposeResult { ok: true, error: None },
        Ok(s) => ComposeResult::fail(format!("exit {}", s.code().map_or_else(|| "null".into(), |c| c.to_string()))),
        Err(e) => ComposeResult::fail(e.to_string()),
    }
}

pub fn register() {
    handle("compose:detect", |a: Args| async move {
        let id = a.opt_str(0).unwrap_or_default();
        let file = store::project(&id).and_then(|p| p.compose_file.clone().or_else(|| detect_compose_file(Path::new(&p.path))));
        Ok(file)
    });
    handle("compose:ps", |a: Args| async move { Ok(compose_ps(&a.opt_str(0).unwrap_or_default()).await) });
    handle("compose:up", |a: Args| async move { Ok(compose_up(&a.opt_str(0).unwrap_or_default()).await) });
    handle("compose:down", |a: Args| async move { Ok(compose_down(&a.opt_str(0).unwrap_or_default()).await) });
    handle("compose:restart", |a: Args| async move {
        let service = a.opt_str(1);
        Ok(compose_restart(&a.opt_str(0).unwrap_or_default(), service.as_deref()).await)
    });
    handle("compose:logs", |a: Args| async move {
        let service = a.opt_str(1);
        Ok(compose_logs(&a.opt_str(0).unwrap_or_default(), service.as_deref()).await)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_ndjson_ps_output() {
        // docker compose v2.29 `ps --format json` (one object per line)
        let out = concat!(
            r#"{"Command":"\"docker-entrypoint.s…\"","CreatedAt":"2024-10-01 10:00:00 +0200 CEST","ExitCode":0,"Health":"","ID":"1a2b","Image":"postgres:16","Labels":"","LocalVolumes":"1","Mounts":"pgdata","Name":"app-db-1","Names":"app-db-1","Networks":"app_default","Ports":"0.0.0.0:5432->5432/tcp, :::5432->5432/tcp","Project":"app","Publishers":[{"URL":"0.0.0.0","TargetPort":5432,"PublishedPort":5432,"Protocol":"tcp"},{"URL":"::","TargetPort":5432,"PublishedPort":5432,"Protocol":"tcp"}],"RunningFor":"2 minutes ago","Service":"db","Size":"0B","State":"running","Status":"Up 2 minutes"}"#,
            "\r\n",
            r#"{"Command":"\"redis-server\"","ExitCode":0,"ID":"3c4d","Image":"redis:7","Name":"app-cache-1","Project":"app","Publishers":[],"Service":"cache","State":"exited","Status":"Exited (0) 5 seconds ago"}"#,
            "\n",
            "not json\n",
        );
        let s = parse_compose_ps(out);
        assert_eq!(
            s,
            vec![
                ComposeService { name: "db".into(), state: "running".into(), ports: "5432->5432/tcp".into() },
                ComposeService { name: "cache".into(), state: "exited".into(), ports: String::new() },
            ]
        );
    }

    #[test]
    fn parses_array_ps_output_and_missing_fields() {
        let out = r#"[{"Service":"web","State":"running","Publishers":[{"URL":"","PublishedPort":0},{"URL":"127.0.0.1","PublishedPort":8080}]},{"Name":"x"}]"#;
        let s = parse_compose_ps(out);
        assert_eq!(s[0], ComposeService { name: "web".into(), state: "running".into(), ports: "8080/tcp".into() });
        assert_eq!(s[1], ComposeService { name: "?".into(), state: "?".into(), ports: String::new() });
        assert!(parse_compose_ps("").is_empty());
    }

    #[test]
    fn status_serializes_like_ts() {
        let s = ComposeStatus { error: Some("No compose file found.".into()), ..Default::default() };
        assert_eq!(
            serde_json::to_value(&s).unwrap(),
            json!({ "ok": false, "running": false, "services": [], "error": "No compose file found." })
        );
        assert_eq!(compose_args("compose.yml", Some("")), vec!["compose", "-f", "compose.yml"]);
        assert_eq!(compose_args("compose.yml", Some("dev")), vec!["compose", "-f", "compose.yml", "--profile", "dev"]);
    }
}
