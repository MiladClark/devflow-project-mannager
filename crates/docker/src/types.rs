//! Wire types of the Containers contract (`src/shared/data.ts`, section
//! "containers"). camelCase JSON; sizes in bytes; times in ms since the epoch.
//! `T | null` fields are `Option<T>` serialized as `null`; optional (`?`)
//! fields are skipped when `None`.

use std::collections::BTreeMap;

use serde::Serialize;

/// `DbEngine` (only the engines a container image can be recognised as).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DbEngine {
    Postgres,
    Mysql,
    Mariadb,
    Mongodb,
    Redis,
}

/// `DockerStatus` (src/shared/types.ts): installed = CLI / Desktop present,
/// running = engine reachable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DockerStatus {
    pub installed: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PortBinding {
    pub host_ip: Option<String>,
    pub host_port: Option<u16>,
    pub container_port: u16,
    pub protocol: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerSummary {
    pub id: String,
    pub name: String,
    pub image: String,
    /// 'running' | 'exited' | 'paused' | 'restarting' | 'created' | 'dead' | 'removing'
    pub state: String,
    pub status: String,
    pub created_at: u64,
    pub ports: Vec<PortBinding>,
    pub compose_project: Option<String>,
    pub compose_service: Option<String>,
    pub engine: Option<DbEngine>,
    pub source_id: Option<String>,
    pub networks: Vec<String>,
    /// 'healthy' | 'unhealthy' | 'starting'
    pub health: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EnvVar {
    pub key: String,
    pub value: String,
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MountInfo {
    #[serde(rename = "type")]
    pub kind: String,
    pub source: String,
    pub destination: String,
    pub mode: String,
    pub rw: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerDetail {
    #[serde(flatten)]
    pub summary: ContainerSummary,
    pub command: String,
    pub entrypoint: String,
    pub working_dir: String,
    pub env: Vec<EnvVar>,
    pub mounts: Vec<MountInfo>,
    pub labels: BTreeMap<String, String>,
    pub restart_policy: String,
    pub ip_addresses: BTreeMap<String, String>,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub exit_code: Option<i64>,
    pub platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContainerStats {
    pub id: String,
    pub cpu_percent: f64,
    pub mem_bytes: u64,
    pub mem_limit_bytes: u64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub block_read_bytes: u64,
    pub block_write_bytes: u64,
    pub pids: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageInfo {
    pub id: String,
    pub repo_tags: Vec<String>,
    pub size_bytes: u64,
    pub created_at: u64,
    pub containers: u32,
    pub dangling: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeInfo {
    pub name: String,
    pub driver: String,
    pub mountpoint: String,
    pub created_at: Option<u64>,
    pub used_by: Vec<String>,
    pub size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkInfo {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub scope: String,
    pub subnet: Option<String>,
    pub gateway: Option<String>,
    pub containers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposeProjectInfo {
    pub name: String,
    pub status: String,
    pub config_files: Vec<String>,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DockerDiskUsage {
    pub images_bytes: u64,
    pub containers_bytes: u64,
    pub volumes_bytes: u64,
    pub build_cache_bytes: u64,
    pub reclaimable_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DockerOverview {
    pub status: DockerStatus,
    pub containers: u32,
    pub running: u32,
    pub images: u32,
    pub volumes: u32,
    pub networks: u32,
    pub disk: Option<DockerDiskUsage>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullProgress {
    pub image: String,
    pub percent: Option<f64>,
    pub status: String,
    pub done: bool,
    pub error: Option<String>,
}

/// `ShellResult`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ShellResult {
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, session_id: None, error: Some(e.into()) }
    }
}

/// `ActionResult` (+ `reclaimedBytes` for `docker:prune`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reclaimed_bytes: Option<u64>,
}

impl ActionResult {
    pub fn success() -> Self {
        Self { ok: true, error: None, reclaimed_bytes: None }
    }
    pub fn fail(e: impl Into<String>) -> Self {
        Self { ok: false, error: Some(e.into()), reclaimed_bytes: None }
    }
    pub fn from_result(r: Result<(), String>) -> Self {
        match r {
            Ok(()) => Self::success(),
            Err(e) => Self::fail(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wire_shapes() {
        let s = ContainerSummary {
            id: "abc".into(),
            name: "db".into(),
            image: "postgres:16".into(),
            state: "running".into(),
            status: "Up 3 hours (healthy)".into(),
            created_at: 1_700_000_000_000,
            ports: vec![PortBinding {
                host_ip: Some("0.0.0.0".into()),
                host_port: Some(5432),
                container_port: 5432,
                protocol: "tcp".into(),
            }],
            compose_project: None,
            compose_service: None,
            engine: Some(DbEngine::Postgres),
            source_id: Some("docker:db".into()),
            networks: vec!["bridge".into()],
            health: Some("healthy".into()),
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(
            v,
            json!({
                "id": "abc", "name": "db", "image": "postgres:16", "state": "running",
                "status": "Up 3 hours (healthy)", "createdAt": 1_700_000_000_000u64,
                "ports": [{ "hostIp": "0.0.0.0", "hostPort": 5432, "containerPort": 5432, "protocol": "tcp" }],
                "composeProject": null, "composeService": null, "engine": "postgres",
                "sourceId": "docker:db", "networks": ["bridge"], "health": "healthy"
            })
        );
        let d = ContainerDetail {
            summary: s,
            command: "postgres".into(),
            entrypoint: "docker-entrypoint.sh".into(),
            working_dir: String::new(),
            env: vec![EnvVar { key: "POSTGRES_PASSWORD".into(), value: "x".into(), secret: true }],
            mounts: vec![MountInfo {
                kind: "volume".into(),
                source: "pgdata".into(),
                destination: "/var/lib/postgresql/data".into(),
                mode: "z".into(),
                rw: true,
            }],
            labels: BTreeMap::new(),
            restart_policy: "unless-stopped".into(),
            ip_addresses: BTreeMap::from([("bridge".to_string(), "172.17.0.2".to_string())]),
            started_at: Some(1),
            finished_at: None,
            exit_code: None,
            platform: Some("linux".into()),
        };
        let v = serde_json::to_value(&d).unwrap();
        assert_eq!(v["id"], "abc"); // flattened summary
        assert_eq!(v["mounts"][0]["type"], "volume");
        assert_eq!(v["restartPolicy"], "unless-stopped");
        assert_eq!(v["ipAddresses"]["bridge"], "172.17.0.2");
        assert!(v["finishedAt"].is_null() && v["exitCode"].is_null());
        assert_eq!(v["env"][0], json!({ "key": "POSTGRES_PASSWORD", "value": "x", "secret": true }));

        assert_eq!(serde_json::to_value(ActionResult::success()).unwrap(), json!({ "ok": true }));
        assert_eq!(
            serde_json::to_value(ActionResult { reclaimed_bytes: Some(5), ..ActionResult::success() }).unwrap(),
            json!({ "ok": true, "reclaimedBytes": 5 })
        );
        assert_eq!(serde_json::to_value(ShellResult::fail("x")).unwrap(), json!({ "ok": false, "error": "x" }));
        let st = DockerStatus { installed: true, running: false, version: None };
        assert_eq!(serde_json::to_value(st).unwrap(), json!({ "installed": true, "running": false }));
        let ov = DockerOverview {
            status: DockerStatus { installed: true, running: true, version: Some("29.0.0".into()) },
            containers: 1,
            running: 1,
            images: 2,
            volumes: 3,
            networks: 4,
            disk: None,
        };
        assert!(serde_json::to_value(ov).unwrap()["disk"].is_null());
        let p = PullProgress { image: "redis".into(), percent: None, status: "x".into(), done: false, error: None };
        assert_eq!(
            serde_json::to_value(p).unwrap(),
            json!({ "image": "redis", "percent": null, "status": "x", "done": false, "error": null })
        );
    }
}
