//! System stats broadcast + developer process list (port of the polling and
//! handlers in `electron/ipc/system.ts` and `electron/lib/devProcesses.ts`).
//!
//! Channels: `system:devProcesses`, `system:killProcess`.
//! Event: `system:stats (SystemStats, Record<projectId, ProjectStats>)` every 2.5 s.
//! (`system:openExternal` / `system:pickFolder` belong to the Tauri shell.)

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use devflow_core::{emit, handle, now_ms, proc, runtime, store, Args};
use devflow_sys::stats::{self, ProcInfo, TreeSampler};
use devflow_sys::ProjectStats;
use parking_lot::Mutex;
use regex::Regex;
use serde::Serialize;

const POLL_INTERVAL: Duration = Duration::from_millis(2500);

// ---------------------------------------------------------------------------
// system:stats poller

static POLLER: LazyLock<Mutex<Option<tokio::task::JoinHandle<()>>>> = LazyLock::new(|| Mutex::new(None));

async fn poll(sampler: &Arc<Mutex<TreeSampler>>) {
    let pids = runtime::running_dev_pids();
    let sampler = sampler.clone();
    let res = tokio::task::spawn_blocking(move || {
        let sys = stats::get_system_stats();
        let mut per_project: BTreeMap<String, ProjectStats> = BTreeMap::new();
        if !pids.is_empty() {
            let roots: Vec<u32> = pids.values().copied().collect();
            let procs = stats::query_processes();
            let per_root = sampler.lock().sample(&procs, &roots, now_ms(), stats::cpu_count());
            for (project_id, pid) in pids {
                if let Some(s) = per_root.get(&pid) {
                    per_project.insert(project_id, *s);
                }
            }
        }
        (sys, per_project)
    })
    .await;
    if let Ok((sys, per_project)) = res {
        emit!("system:stats", sys, per_project);
    }
}

pub fn start_polling() {
    let mut g = POLLER.lock();
    if g.is_some() {
        return;
    }
    *g = Some(tokio::spawn(async {
        let sampler = Arc::new(Mutex::new(TreeSampler::new()));
        let mut iv = tokio::time::interval(POLL_INTERVAL);
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            iv.tick().await; // first tick fires immediately (TS polled once on start)
            poll(&sampler).await;
        }
    }));
}

pub fn stop_polling() {
    if let Some(h) = POLLER.lock().take() {
        h.abort();
    }
}

// ---------------------------------------------------------------------------
// dev processes

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DevProcessCategory {
    Runtime,
    PackageManager,
    Editor,
    Database,
    Container,
    Devflow,
    Shell,
    OtherDev,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevProcess {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub command_line: String,
    pub category: DevProcessCategory,
    pub cpu: f64,
    pub mem: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub managed_project_name: Option<String>,
    pub killable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Totals {
    pub cpu: f64,
    pub mem: u64,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DevProcessSnapshot {
    pub processes: Vec<DevProcess>,
    pub totals: Totals,
    pub sampled_at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct KillResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

const SYSTEM_NAMES: &[&str] = &[
    "system", "idle", "csrss.exe", "wininit.exe", "winlogon.exe", "services.exe", "lsass.exe", "smss.exe",
    "svchost.exe", "explorer.exe", "dwm.exe", "fontdrvhost.exe", "sihost.exe", "taskhostw.exe",
    "runtimebroker.exe", "searchhost.exe", "securityhealthservice.exe",
    // macOS
    "kernel_task", "launchd", "windowserver", "loginwindow", "mds", "mds_stores", "mdworker", "coreaudiod", "logd",
    "securityd", "opendirectoryd", "diskarbitrationd", "systemuiserver", "dock", "finder", "cfprefsd", "notifyd",
    "usernoted", "distnoted",
];

const RUNTIME_NAMES: &[&str] = &[
    "node.exe", "python.exe", "pythonw.exe", "python3.exe", "bun.exe", "deno.exe", "java.exe", "javaw.exe", "php.exe",
    "go.exe", "rustc.exe", "cargo.exe", "dotnet.exe", "electron.exe",
    // macOS (no .exe suffix)
    "node", "python", "python3", "bun", "deno", "java", "php", "go", "rustc", "cargo", "dotnet", "electron",
];

const EDITOR_NAMES: &[&str] = &[
    "code.exe", "cursor.exe", "devenv.exe", "idea64.exe", "webstorm64.exe", "pycharm64.exe",
    // macOS
    "code", "code helper", "cursor", "cursor helper",
];

const DATABASE_NAMES: &[&str] = &[
    "mysqld.exe", "mysql.exe", "postgres.exe", "pg_ctl.exe", "mongod.exe", "redis-server.exe", "memurai.exe",
    // macOS
    "mysqld", "mysql", "postgres", "pg_ctl", "mongod", "redis-server", "mariadbd",
];

const CONTAINER_NAMES: &[&str] = &[
    "docker.exe", "docker-compose.exe", "com.docker.backend.exe", "com.docker.service.exe", "vpnkit.exe",
    // macOS
    "docker", "docker-compose", "com.docker.backend", "com.docker.virtualization", "com.docker.driver.amd64-linux",
];

const SHELL_NAMES: &[&str] = &["cmd.exe", "powershell.exe", "pwsh.exe", "bash.exe", "sh.exe", "zsh", "bash", "sh", "fish"];

fn dev_cmd_re() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)node_modules|npm\s|pnpm\s|yarn\s|bun\s|vite|next|nuxt|webpack|rollup|esbuild|turbo|devflow|strapi|payload|react-scripts|electron-vite|create-vite|jest|vitest|playwright|cypress|tsc\b|tsx\b|nodemon|pm2",
        )
        .expect("static regex")
    });
    &RE
}

pub fn categorize(name: &str, cmd: &str) -> Option<DevProcessCategory> {
    static PM_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)npm\.cmd|pnpm\.cmd|yarn\.cmd|npx\.cmd|corepack\.cmd").expect("static regex"));
    static DEVFLOW_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)devflow-manager").expect("static regex"));
    let lower = name.to_lowercase();
    let lower = lower.as_str();
    if lower.contains("devflow") || DEVFLOW_RE.is_match(cmd) {
        return Some(DevProcessCategory::Devflow);
    }
    if RUNTIME_NAMES.contains(&lower) {
        return Some(DevProcessCategory::Runtime);
    }
    if EDITOR_NAMES.contains(&lower) {
        return Some(DevProcessCategory::Editor);
    }
    if DATABASE_NAMES.contains(&lower) {
        return Some(DevProcessCategory::Database);
    }
    if CONTAINER_NAMES.contains(&lower) {
        return Some(DevProcessCategory::Container);
    }
    if SHELL_NAMES.contains(&lower) && dev_cmd_re().is_match(cmd) {
        return Some(DevProcessCategory::Shell);
    }
    if PM_RE.is_match(lower) {
        return Some(DevProcessCategory::PackageManager);
    }
    if dev_cmd_re().is_match(cmd) {
        return Some(DevProcessCategory::OtherDev);
    }
    None
}

pub fn is_killable(pid: u32, name: &str, managed: bool, own_pid: u32) -> (bool, Option<String>) {
    if pid == 0 || pid == 4 || pid == own_pid {
        return (false, Some("This process belongs to Windows or DevFlow itself.".into()));
    }
    if SYSTEM_NAMES.contains(&name.to_lowercase().as_str()) {
        return (false, Some(format!("{name} is a system process and cannot be terminated safely.")));
    }
    if managed {
        return (true, Some("Managed by DevFlow — prefer stopping the project from the Projects page.".into()));
    }
    (true, None)
}

/// CPU % per process since the previous snapshot (module-global, as in TS).
#[derive(Default)]
struct CpuState {
    prev: HashMap<u32, u64>,
    prev_at: u64,
}

static CPU: LazyLock<Mutex<CpuState>> = LazyLock::new(|| Mutex::new(CpuState::default()));

const MIN_MEM: u64 = 4 * 1024 * 1024;

/// Pure core of `getDevProcesses` (process table + command-line lookup injected).
#[allow(clippy::too_many_arguments)]
pub fn build_snapshot(
    procs: &[ProcInfo],
    command_line: impl Fn(u32) -> Option<String>,
    root_to_project: &HashMap<u32, (String, String)>,
    prev: &HashMap<u32, u64>,
    elapsed_ms: u64,
    cores: usize,
    own_pid: u32,
    now: u64,
) -> (DevProcessSnapshot, HashMap<u32, u64>) {
    let roots: Vec<u32> = root_to_project.keys().copied().collect();
    let all_pids: Vec<u32> = procs.iter().map(|p| p.pid).filter(|&p| p > 0).collect();
    let owning = stats::find_owning_roots_in(procs, &all_pids, &roots);
    let mut pid_to_project: HashMap<u32, &(String, String)> = HashMap::new();
    for (pid, root) in &owning {
        if let Some(m) = root_to_project.get(root) {
            pid_to_project.insert(*pid, m);
        }
    }
    for (root, m) in root_to_project {
        pid_to_project.insert(*root, m);
    }

    let cores = cores.max(1) as f64;
    let mut next = HashMap::new();
    let mut out: Vec<DevProcess> = Vec::new();
    for p in procs {
        let pid = p.pid;
        if pid == 0 {
            continue;
        }
        let name = if p.name.is_empty() { "unknown".to_string() } else { p.name.clone() };
        let mem = p.working_set_size;
        let managed = pid_to_project.get(&pid).copied();
        if mem < MIN_MEM && managed.is_none() {
            continue;
        }
        let cmd = command_line(pid).unwrap_or_default();
        let category = categorize(&name, &cmd);
        if category.is_none() && managed.is_none() {
            continue;
        }

        let t = p.cpu_time();
        next.insert(pid, t);
        let cpu = match prev.get(&pid) {
            Some(&before) if t >= before && elapsed_ms > 0 => {
                ((t - before) as f64 / 10_000.0 / (elapsed_ms as f64 * cores) * 100.0).min(100.0)
            }
            _ => 0.0,
        };
        let (killable, reason) = is_killable(pid, &name, managed.is_some(), own_pid);
        out.push(DevProcess {
            pid,
            parent_pid: p.parent_pid,
            name,
            command_line: cmd,
            category: if managed.is_some() { DevProcessCategory::Devflow } else { category.unwrap_or(DevProcessCategory::OtherDev) },
            cpu,
            mem,
            managed_project_id: managed.map(|m| m.0.clone()),
            managed_project_name: managed.map(|m| m.1.clone()),
            killable,
            reason,
        });
    }

    out.sort_by(|a, b| b.mem.cmp(&a.mem).then(b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal)));
    let totals = out.iter().fold(Totals::default(), |acc, p| Totals {
        cpu: acc.cpu + p.cpu,
        mem: acc.mem + p.mem,
        count: acc.count + 1,
    });
    (DevProcessSnapshot { processes: out, totals, sampled_at: now }, next)
}

fn dev_processes_blocking() -> DevProcessSnapshot {
    let procs = stats::query_processes();
    let now = now_ms();
    let root_to_project: HashMap<u32, (String, String)> = runtime::running_dev_pids()
        .into_iter()
        .map(|(id, pid)| {
            let name = store::project(&id).map(|p| p.name).unwrap_or_else(|| id.clone());
            (pid, (id, name))
        })
        .collect();
    let mut cpu = CPU.lock();
    let elapsed = if cpu.prev_at > 0 { now.saturating_sub(cpu.prev_at) } else { 0 };
    let (snap, next) = build_snapshot(
        &procs,
        stats::process_command_line,
        &root_to_project,
        &cpu.prev,
        elapsed,
        stats::cpu_count(),
        std::process::id(),
        now,
    );
    cpu.prev = next;
    cpu.prev_at = now;
    snap
}

pub async fn get_dev_processes() -> DevProcessSnapshot {
    tokio::task::spawn_blocking(dev_processes_blocking).await.unwrap_or(DevProcessSnapshot {
        processes: Vec::new(),
        totals: Totals::default(),
        sampled_at: now_ms(),
    })
}

pub async fn kill_dev_process(pid: u32) -> KillResult {
    let snap = get_dev_processes().await;
    let Some(target) = snap.processes.iter().find(|p| p.pid == pid) else {
        return KillResult { ok: false, error: Some("Process not found or no longer running.".into()) };
    };
    if !target.killable {
        return KillResult {
            ok: false,
            error: Some(target.reason.clone().unwrap_or_else(|| "Process cannot be terminated.".into())),
        };
    }
    let _ = tokio::task::spawn_blocking(move || proc::kill_tree(pid)).await;
    KillResult { ok: true, error: None }
}

pub fn register() {
    handle("system:devProcesses", |_a: Args| async move { Ok(get_dev_processes().await) });
    handle("system:killProcess", |a: Args| async move {
        let pid = a.opt::<f64>(0).filter(|p| p.is_finite() && *p >= 0.0 && *p <= u32::MAX as f64).unwrap_or(0.0) as u32;
        Ok(kill_dev_process(pid).await)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(pid: u32, ppid: u32, name: &str, mem_mb: u64, cpu: u64) -> ProcInfo {
        ProcInfo {
            pid,
            parent_pid: ppid,
            name: name.into(),
            working_set_size: mem_mb * 1024 * 1024,
            user_time: cpu,
            kernel_time: 0,
        }
    }

    #[test]
    fn categorizes_like_ts() {
        use DevProcessCategory::*;
        assert_eq!(categorize("node.exe", ""), Some(Runtime));
        assert_eq!(categorize("Code.exe", ""), Some(Editor));
        assert_eq!(categorize("postgres.exe", ""), Some(Database));
        assert_eq!(categorize("com.docker.backend.exe", ""), Some(Container));
        assert_eq!(categorize("cmd.exe", "cmd.exe /d /s /c \"npm run dev\""), Some(Shell));
        assert_eq!(categorize("cmd.exe", "C:\\WINDOWS\\system32\\cmd.exe"), None);
        assert_eq!(categorize("DevFlow Manager.exe", ""), Some(Devflow));
        assert_eq!(categorize("x.exe", "C:\\apps\\devflow-manager\\x.exe"), Some(Devflow));
        assert_eq!(categorize("esbuild.exe", "C:\\p\\node_modules\\@esbuild\\win32-x64\\esbuild.exe --service"), Some(OtherDev));
        assert_eq!(categorize("chrome.exe", "chrome.exe --type=renderer"), None);
        assert_eq!(categorize("tsc", "tsc -w"), Some(OtherDev));
    }

    #[test]
    fn killability() {
        assert!(!is_killable(4, "System", false, 99).0);
        assert!(!is_killable(99, "devflow.exe", false, 99).0);
        let (k, r) = is_killable(500, "svchost.exe", false, 99);
        assert!(!k);
        assert_eq!(r.as_deref(), Some("svchost.exe is a system process and cannot be terminated safely."));
        let (k, r) = is_killable(500, "node.exe", true, 99);
        assert!(k);
        assert!(r.unwrap().starts_with("Managed by DevFlow"));
        assert_eq!(is_killable(500, "node.exe", false, 99), (true, None));
    }

    #[test]
    fn snapshot_filters_tags_and_computes_cpu() {
        let procs = vec![
            p(0, 0, "System Idle Process", 0, 0),
            p(10, 1, "cmd.exe", 3, 0),            // managed root (small, still listed)
            p(11, 10, "node.exe", 200, 5_000_000), // child of the managed root
            p(20, 1, "node.exe", 100, 2_000_000),  // unmanaged runtime
            p(30, 1, "notepad.exe", 50, 0),        // not dev-related
            p(40, 1, "node.exe", 1, 0),            // tiny → skipped
        ];
        let roots: HashMap<u32, (String, String)> = [(10, ("p1".to_string(), "App".to_string()))].into();
        let prev: HashMap<u32, u64> = [(11, 0), (20, 1_000_000)].into();
        let (snap, next) =
            build_snapshot(&procs, |pid| (pid == 10).then(|| "cmd.exe /d /s /c \"npm run dev\"".into()), &roots, &prev, 1000, 4, 999, 7);
        let pids: Vec<u32> = snap.processes.iter().map(|d| d.pid).collect();
        assert_eq!(pids, vec![11, 20, 10]); // sorted by memory desc
        let n11 = &snap.processes[0];
        assert_eq!(n11.category, DevProcessCategory::Devflow);
        assert_eq!(n11.managed_project_name.as_deref(), Some("App"));
        // 5_000_000 * 100ns = 500 ms over 1000 ms * 4 cores = 12.5 %
        assert!((n11.cpu - 12.5).abs() < 1e-9);
        assert!((snap.processes[1].cpu - 2.5).abs() < 1e-9);
        assert_eq!(snap.processes[1].category, DevProcessCategory::Runtime);
        assert_eq!(snap.totals.count, 3);
        assert_eq!(snap.sampled_at, 7);
        assert_eq!(next.len(), 3);
        let v = serde_json::to_value(&snap.processes[1]).unwrap();
        assert_eq!(
            v,
            json!({ "pid": 20, "parentPid": 1, "name": "node.exe", "commandLine": "", "category": "runtime",
                    "cpu": 2.5, "mem": 100 * 1024 * 1024, "killable": true })
        );
        assert_eq!(serde_json::to_value(DevProcessCategory::OtherDev).unwrap(), json!("other-dev"));
        assert_eq!(serde_json::to_value(DevProcessCategory::PackageManager).unwrap(), json!("package-manager"));
    }
}
