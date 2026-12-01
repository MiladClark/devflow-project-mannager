//! One-shot container stats computed the way `docker stats` does
//! (cli/command/container/stats_helpers.go).

use std::time::{Duration, Instant};

use bollard::models::ContainerStatsResponse;
use bollard::query_parameters::{ListContainersOptions, StatsOptions};
use futures::StreamExt;

use crate::client::{docker_for, timed, T_QUICK};
use crate::context::{self, Target};
use crate::convert::parse_ts_ms;
use crate::types::ContainerStats;

/// Per-container stats request (the engine samples twice, ~1 s apart, so
/// `precpu_stats` is filled and the CPU % is meaningful).
const T_STATS: Duration = Duration::from_secs(10);
const PARALLEL: usize = 8;

/// CPU % for Linux containers: (Δcontainer / Δsystem) × online CPUs × 100.
fn cpu_percent_unix(s: &ContainerStatsResponse) -> f64 {
    let (Some(cpu), Some(pre)) = (s.cpu_stats.as_ref(), s.precpu_stats.as_ref()) else { return 0.0 };
    let total = cpu.cpu_usage.as_ref().and_then(|u| u.total_usage).unwrap_or(0);
    let pre_total = pre.cpu_usage.as_ref().and_then(|u| u.total_usage).unwrap_or(0);
    let system = cpu.system_cpu_usage.unwrap_or(0);
    let pre_system = pre.system_cpu_usage.unwrap_or(0);
    let cpu_delta = total as f64 - pre_total as f64;
    let system_delta = system as f64 - pre_system as f64;
    let online = match cpu.online_cpus {
        Some(n) if n > 0 => n as f64,
        _ => cpu.cpu_usage.as_ref().and_then(|u| u.percpu_usage.as_ref()).map(|p| p.len() as f64).unwrap_or(0.0),
    };
    if system_delta > 0.0 && cpu_delta > 0.0 {
        cpu_delta / system_delta * online * 100.0
    } else {
        0.0
    }
}

/// CPU % for Windows containers: 100 ns intervals used / intervals possible.
fn cpu_percent_windows(s: &ContainerStatsResponse) -> f64 {
    let read = s.read.as_deref().and_then(parse_ts_ms);
    let pre = s.preread.as_deref().and_then(parse_ts_ms);
    let (Some(read), Some(pre)) = (read, pre) else { return 0.0 };
    let procs = s.num_procs.unwrap_or(0) as f64;
    let possible = (read.saturating_sub(pre) as f64) * 10_000.0 * procs; // ms → 100 ns
    let used = s.cpu_stats.as_ref().and_then(|c| c.cpu_usage.as_ref()).and_then(|u| u.total_usage).unwrap_or(0) as f64
        - s.precpu_stats.as_ref().and_then(|c| c.cpu_usage.as_ref()).and_then(|u| u.total_usage).unwrap_or(0) as f64;
    if possible > 0.0 && used > 0.0 {
        used / possible * 100.0
    } else {
        0.0
    }
}

/// Memory the way the CLI shows it: usage minus the inactive page cache
/// (`total_inactive_file` on cgroup v1, `inactive_file` on v2).
fn mem_usage_no_cache(s: &ContainerStatsResponse) -> u64 {
    let Some(m) = s.memory_stats.as_ref() else { return 0 };
    let usage = m.usage.unwrap_or(0);
    let stats = m.stats.as_ref();
    if let Some(v) = stats.and_then(|st| st.get("total_inactive_file")) {
        if *v < usage {
            return usage - v;
        }
    }
    match stats.and_then(|st| st.get("inactive_file")) {
        Some(v) if *v < usage => usage - v,
        _ => usage,
    }
}

/// `ContainerStatsResponse` → `ContainerStats` (Linux and Windows containers).
pub fn compute(id: &str, s: &ContainerStatsResponse) -> ContainerStats {
    let windows = s.os_type.as_deref().is_some_and(|o| o.eq_ignore_ascii_case("windows"));
    let (net_rx, net_tx) = s.networks.as_ref().map_or((0, 0), |n| {
        n.values().fold((0u64, 0u64), |(rx, tx), v| {
            (rx.saturating_add(v.rx_bytes.unwrap_or(0)), tx.saturating_add(v.tx_bytes.unwrap_or(0)))
        })
    });
    let (block_read, block_write) = if windows {
        let st = s.storage_stats.as_ref();
        (st.and_then(|x| x.read_size_bytes).unwrap_or(0), st.and_then(|x| x.write_size_bytes).unwrap_or(0))
    } else {
        s.blkio_stats
            .as_ref()
            .and_then(|b| b.io_service_bytes_recursive.as_ref())
            .map_or((0, 0), |entries| {
                entries.iter().fold((0u64, 0u64), |(r, w), e| {
                    let v = e.value.unwrap_or(0);
                    match e.op.as_deref().map(str::to_ascii_lowercase).as_deref() {
                        Some("read") => (r.saturating_add(v), w),
                        Some("write") => (r, w.saturating_add(v)),
                        _ => (r, w),
                    }
                })
            })
    };
    let (cpu_percent, mem_bytes) = if windows {
        (cpu_percent_windows(s), s.memory_stats.as_ref().and_then(|m| m.privateworkingset).unwrap_or(0))
    } else {
        (cpu_percent_unix(s), mem_usage_no_cache(s))
    };
    let cpu_percent = if cpu_percent.is_finite() { (cpu_percent * 100.0).round() / 100.0 } else { 0.0 };
    ContainerStats {
        id: id.to_string(),
        cpu_percent,
        mem_bytes,
        mem_limit_bytes: s.memory_stats.as_ref().and_then(|m| m.limit).unwrap_or(0),
        net_rx_bytes: net_rx,
        net_tx_bytes: net_tx,
        block_read_bytes: block_read,
        block_write_bytes: block_write,
        pids: s.pids_stats.as_ref().and_then(|p| p.current).unwrap_or(0),
    }
}

/// One sample for one container.
pub async fn sample(target: &Target, id: &str) -> Result<ContainerStats, String> {
    let d = docker_for(target).await?;
    let opts = StatsOptions { stream: false, one_shot: false };
    let mut stream = d.stats(id, Some(opts));
    match timed(T_STATS, async { stream.next().await.transpose() }).await? {
        Some(s) => Ok(compute(id, &s)),
        None => Err("No stats returned".to_string()),
    }
}

/// A sample this young is reused by callers that queued behind it.
const REUSE: Duration = Duration::from_millis(1500);

static GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static LAST: parking_lot::Mutex<Option<(Target, Instant, Vec<ContainerStats>)>> = parking_lot::Mutex::new(None);

/// Forget the shared sample (context switch).
pub fn reset() {
    *LAST.lock() = None;
}

/// Stats for every running container (failures are skipped). An unreachable
/// engine yields an empty list — the overview reports that state.
/// Single-flight: a sample takes ~1–2 s, so overlapping polls wait for the
/// one in progress and share its result instead of stacking up requests.
pub async fn all() -> Vec<ContainerStats> {
    let _gate = GATE.lock().await;
    let target = context::current();
    if let Some((t, at, v)) = LAST.lock().as_ref() {
        if *t == target && at.elapsed() < REUSE {
            return v.clone();
        }
    }
    let v = collect(&target).await;
    *LAST.lock() = Some((target, Instant::now(), v.clone()));
    v
}

async fn collect(target: &Target) -> Vec<ContainerStats> {
    let Ok(d) = docker_for(target).await else { return vec![] };
    let opts = ListContainersOptions {
        all: false,
        filters: Some([("status".to_string(), vec!["running".to_string()])].into()),
        ..Default::default()
    };
    let Ok(list) = timed(T_QUICK, d.list_containers(Some(opts))).await else { return vec![] };
    let ids: Vec<String> = list.into_iter().filter_map(|c| c.id).collect();
    let mut out: Vec<ContainerStats> = futures::stream::iter(ids)
        .map(|id| async move { sample(target, &id).await.ok() })
        .buffer_unordered(PARALLEL)
        .filter_map(|r| async move { r })
        .collect()
        .await;
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Captured from Docker 29.7.2 (Docker Desktop, WSL2 / cgroup v2) for a
    /// `redis:7-alpine` container under load (`GET /containers/{id}/stats?stream=false`).
    pub const SAMPLE_LINUX: &str = include_str!("../testdata/stats_redis_cgroup2.json");

    #[test]
    fn linux_stats_math() {
        let s: ContainerStatsResponse = serde_json::from_str(SAMPLE_LINUX).unwrap();
        let st = compute("abc", &s);
        let cpu = s.cpu_stats.as_ref().unwrap();
        let pre = s.precpu_stats.as_ref().unwrap();
        let cpu_delta =
            cpu.cpu_usage.as_ref().unwrap().total_usage.unwrap() - pre.cpu_usage.as_ref().unwrap().total_usage.unwrap();
        let sys_delta = cpu.system_cpu_usage.unwrap() - pre.system_cpu_usage.unwrap();
        let expect = cpu_delta as f64 / sys_delta as f64 * cpu.online_cpus.unwrap() as f64 * 100.0;
        assert!((st.cpu_percent - (expect * 100.0).round() / 100.0).abs() < 1e-9, "{} vs {expect}", st.cpu_percent);
        assert!(st.cpu_percent > 0.0);
        let m = s.memory_stats.as_ref().unwrap();
        let inactive = m.stats.as_ref().unwrap()["inactive_file"];
        assert_eq!(st.mem_bytes, m.usage.unwrap() - inactive);
        assert_eq!(st.mem_limit_bytes, m.limit.unwrap());
        let nets = s.networks.as_ref().unwrap();
        assert_eq!(st.net_rx_bytes, nets.values().map(|n| n.rx_bytes.unwrap()).sum::<u64>());
        assert_eq!(st.net_tx_bytes, nets.values().map(|n| n.tx_bytes.unwrap()).sum::<u64>());
        assert_eq!(st.pids, s.pids_stats.as_ref().unwrap().current.unwrap());
        assert!(st.pids > 0);
        assert_eq!(st.id, "abc");
    }

    #[test]
    fn cgroup_v1_and_edge_cases() {
        // cgroup v1 shape (Docker API docs example): total_inactive_file, blkio Read/Write ops, percpu
        let s: ContainerStatsResponse = serde_json::from_value(serde_json::json!({
            "read": "2015-01-08T22:57:31.547920715Z",
            "preread": "2015-01-08T22:57:30.547920715Z",
            "pids_stats": { "current": 3 },
            "networks": {
                "eth0": { "rx_bytes": 5338, "tx_bytes": 648 },
                "eth5": { "rx_bytes": 4641, "tx_bytes": 690 }
            },
            "memory_stats": {
                "stats": { "total_inactive_file": 1000000, "cache": 2000000 },
                "max_usage": 6651904, "usage": 6537216, "failcnt": 0, "limit": 67108864
            },
            "blkio_stats": { "io_service_bytes_recursive": [
                { "major": 8, "minor": 0, "op": "Read", "value": 4096 },
                { "major": 8, "minor": 0, "op": "Write", "value": 8192 },
                { "major": 8, "minor": 0, "op": "Sync", "value": 12288 },
                { "major": 8, "minor": 0, "op": "Total", "value": 12288 }
            ] },
            "cpu_stats": {
                "cpu_usage": { "percpu_usage": [8646879, 24472255, 36438778, 30657443], "total_usage": 100215355 },
                "system_cpu_usage": 739306590000000u64
            },
            "precpu_stats": {
                "cpu_usage": { "percpu_usage": [8646879, 24350896, 36438778, 30657443], "total_usage": 100093996 },
                "system_cpu_usage": 739305590000000u64
            }
        }))
        .unwrap();
        let st = compute("x", &s);
        // Δcpu 121359 / Δsys 1e9 × 4 cpus (from percpu_usage) × 100
        assert!((st.cpu_percent - 0.05).abs() < 1e-9, "{}", st.cpu_percent);
        assert_eq!(st.mem_bytes, 6537216 - 1000000);
        assert_eq!((st.net_rx_bytes, st.net_tx_bytes), (9979, 1338));
        assert_eq!((st.block_read_bytes, st.block_write_bytes), (4096, 8192));
        assert_eq!((st.pids, st.mem_limit_bytes), (3, 67108864));

        // first sample of a just-started container: empty precpu → 0 %, not NaN
        let s: ContainerStatsResponse = serde_json::from_value(serde_json::json!({
            "cpu_stats": { "cpu_usage": { "total_usage": 5 }, "system_cpu_usage": 10, "online_cpus": 2 },
            "precpu_stats": { "cpu_usage": { "total_usage": 0 } },
            "memory_stats": {}
        }))
        .unwrap();
        let st = compute("y", &s);
        assert!(st.cpu_percent.is_finite());
        assert_eq!(st.mem_bytes, 0);
        // a stopped container's stats are all zeros
        let st = compute("z", &ContainerStatsResponse::default());
        assert_eq!((st.cpu_percent, st.mem_bytes, st.pids), (0.0, 0, 0));
    }

    #[test]
    fn windows_container_stats() {
        let s: ContainerStatsResponse = serde_json::from_value(serde_json::json!({
            "os_type": "windows",
            "read": "2026-01-01T00:00:02Z",
            "preread": "2026-01-01T00:00:01Z",
            "num_procs": 2,
            "cpu_stats": { "cpu_usage": { "total_usage": 15000000 } },
            "precpu_stats": { "cpu_usage": { "total_usage": 5000000 } },
            "memory_stats": { "privateworkingset": 123456, "commitbytes": 999 },
            "storage_stats": { "read_size_bytes": 11, "write_size_bytes": 22 }
        }))
        .unwrap();
        let st = compute("w", &s);
        // 10e6 intervals used of 1 s × 1e7 × 2 procs = 50 %
        assert!((st.cpu_percent - 50.0).abs() < 1e-9, "{}", st.cpu_percent);
        assert_eq!((st.mem_bytes, st.block_read_bytes, st.block_write_bytes), (123456, 11, 22));
    }
}
