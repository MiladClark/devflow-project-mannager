//! Who is listening on a port, and terminating it (port of
//! `electron/lib/portOwner.ts`).
//!
//! LISTENING ports come from `netstat -ano -p TCP` exactly as in TS (note:
//! `-p TCP` lists IPv4 sockets only, so an IPv6-only listener is not seen —
//! behaviour kept from the TS version). Process names come from the process
//! snapshot in [`crate::stats`] (the same image names `tasklist` prints)
//! instead of one `tasklist` child process per PID.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use devflow_core::host::{host, MessageKind};
use devflow_core::{proc, runtime, store};

use crate::ports::is_port_free;
use crate::stats::{find_owning_roots_in, query_processes, ProcInfo};
use crate::types::{OccupiedPortInfo, OkResult, PortOwner};

/// Processes whose termination would take down the OS or the user's session
/// (lowercase image names).
pub const SYSTEM_PROCESSES: [&str; 15] = [
    "system",
    "idle",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "smss.exe",
    "svchost.exe",
    "explorer.exe",
    // macOS
    "kernel_task",
    "launchd",
    "windowserver",
    "loginwindow",
    "systemuiserver",
];

/// True when `name` (any case) is in [`SYSTEM_PROCESSES`].
pub fn is_system_process(name: &str) -> bool {
    SYSTEM_PROCESSES.contains(&name.to_lowercase().as_str())
}

/// Parse `netstat -ano -p TCP` output: every LISTENING row → port → first PID
/// bound to it (rows with PID 0 or an invalid port are skipped).
pub fn parse_netstat_listening(out: &str) -> BTreeMap<u16, u32> {
    let mut map = BTreeMap::new();
    for line in out.lines() {
        if !line.to_ascii_uppercase().contains("LISTENING") {
            continue;
        }
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 5 {
            continue;
        }
        let local = cols[1];
        let Some((_, port_str)) = local.rsplit_once(':') else { continue };
        if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(port) = port_str.parse::<u32>() else { continue };
        if !(1..=65535).contains(&port) {
            continue;
        }
        let Ok(pid) = cols[cols.len() - 1].parse::<u32>() else { continue };
        if pid == 0 {
            continue;
        }
        map.entry(port as u16).or_insert(pid);
    }
    map
}

/// All TCP (IPv4) ports in LISTENING state → first PID bound to each
/// (`listeningPortMap`). Empty when netstat fails (10 s timeout).
pub async fn listening_port_map() -> BTreeMap<u16, u32> {
    let out = proc::run("netstat", &["-ano", "-p", "TCP"], None, Duration::from_secs(10)).await;
    parse_netstat_listening(&out.stdout)
}

/// PIDs LISTENING on `port` (zero or one entry, as in TS).
pub async fn listening_pids(port: u16) -> Vec<u32> {
    listening_port_map().await.get(&port).map(|p| vec![*p]).unwrap_or_default()
}

fn name_of(procs: &[ProcInfo], pid: u32) -> String {
    procs.iter().find(|p| p.pid == pid).map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "unknown".into())
}

/// Image name of a PID (`processName`), `"unknown"` when not running.
pub fn process_name(pid: u32) -> String {
    name_of(&query_processes(), pid)
}

/// The managed project (id) whose dev-server tree contains `pid`.
fn managed_project_for(procs: &[ProcInfo], pid: u32, dev_pids: &HashMap<String, u32>) -> Option<String> {
    let roots: Vec<u32> = dev_pids.values().copied().collect();
    let owning = find_owning_roots_in(procs, &[pid], &roots);
    let root = *owning.get(&pid)?;
    // TS iterates the whole map and keeps the last match
    dev_pids.iter().filter(|(_, p)| **p == root).map(|(id, _)| id.clone()).last()
}

/// Killability rules of `getPortOwner`, given the owning managed project (if
/// any). Returns `(killable, reason)`.
pub fn killability(pid: u32, name: &str, managed: bool) -> (bool, Option<String>) {
    if managed {
        (false, Some("This port is used by a project managed by DevFlow — stop that project instead.".into()))
    } else if pid == 0 || pid == 4 || pid == std::process::id() {
        (false, Some("This process belongs to Windows or DevFlow itself and cannot be terminated.".into()))
    } else if is_system_process(name) {
        (false, Some(format!("{name} is a system process and cannot be terminated safely.")))
    } else {
        (true, None)
    }
}

/// `getPortOwner(port)` — the process LISTENING on `port` (`None` when free),
/// whether it belongs to a DevFlow-managed dev server, and whether it may be
/// killed.
pub async fn get_port_owner(port: u16) -> Option<PortOwner> {
    let pid = *listening_pids(port).await.first()?;
    let procs = query_processes();
    let name = name_of(&procs, pid);
    let dev_pids = runtime::running_dev_pids();
    let managed_project_id = managed_project_for(&procs, pid, &dev_pids);
    let managed_project_name = managed_project_id.as_deref().and_then(store::project).map(|p| p.name);
    let (killable, reason) = killability(pid, &name, managed_project_id.is_some());
    Some(PortOwner { port, pid, process_name: name, managed_project_id, managed_project_name, killable, reason })
}

/// `listOccupiedPorts()` — every LISTENING TCP port with its PID, process name
/// and (when it belongs to a managed dev server) the project name; ascending
/// by port.
pub async fn list_occupied_ports() -> Vec<OccupiedPortInfo> {
    let port_to_pid = listening_port_map().await;
    if port_to_pid.is_empty() {
        return Vec::new();
    }
    let procs = query_processes();
    let names: HashMap<u32, &str> = procs.iter().map(|p| (p.pid, p.name.as_str())).collect();
    let unique: Vec<u32> = port_to_pid.values().copied().collect::<HashSet<_>>().into_iter().collect();
    let dev_pids = runtime::running_dev_pids();
    let roots: Vec<u32> = dev_pids.values().copied().collect();
    let owning = find_owning_roots_in(&procs, &unique, &roots);
    let projects = store::projects();

    port_to_pid
        .into_iter()
        .map(|(port, pid)| {
            let managed_project_name = owning.get(&pid).and_then(|root| {
                let project_id = dev_pids.iter().find(|(_, p)| *p == root).map(|(id, _)| id)?;
                projects.iter().find(|p| &p.id == project_id).map(|p| p.name.clone())
            });
            OccupiedPortInfo {
                port,
                pid,
                process_name: names.get(&pid).filter(|n| !n.is_empty()).map(|n| n.to_string()).unwrap_or_else(|| "unknown".into()),
                managed_project_name,
            }
        })
        .collect()
}

/// `takeoverPort(port, { skipConfirm })` — re-resolve the owner (never trust
/// a PID from the renderer), refuse non-killable owners, ask for confirmation
/// (native warning dialog, unless `skip_confirm`), force-kill the process tree
/// and wait up to ~3 s for the port to free up.
pub async fn takeover_port(port: u16, skip_confirm: bool) -> OkResult {
    let Some(owner) = get_port_owner(port).await else { return OkResult::success() }; // freed in the meantime
    if !owner.killable {
        return OkResult::fail(owner.reason.unwrap_or_else(|| "Process cannot be terminated.".into()));
    }

    if !skip_confirm {
        let message = format!(
            "Terminate {} (PID {})?\n\nThis will force-kill the process tree holding port {port}. Unsaved work in that application will be lost.",
            owner.process_name, owner.pid
        );
        // Electron showed `message` + `detail`; the host confirm has one body text.
        let confirmed = tokio::task::spawn_blocking(move || {
            host().confirm(MessageKind::Warning, "Terminate process?", &message, "Terminate", "Cancel")
        })
        .await
        .unwrap_or(false);
        if !confirmed {
            return OkResult::fail("Cancelled.");
        }
    }

    let pid = owner.pid.to_string();
    let _ = proc::run("taskkill", &["/pid", &pid, "/t", "/f"], None, Duration::from_secs(15)).await;

    // wait for the port to actually free up (max ~3s)
    for _ in 0..10 {
        if is_port_free(port).await {
            return OkResult::success();
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    OkResult::fail(format!("Port {port} is still in use after terminating the process."))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NETSTAT: &str = "\r
Active Connections\r
\r
  Proto  Local Address          Foreign Address        State           PID\r
  TCP    0.0.0.0:135            0.0.0.0:0              LISTENING       1234\r
  TCP    0.0.0.0:445            0.0.0.0:0              LISTENING       4\r
  TCP    127.0.0.1:3000         0.0.0.0:0              LISTENING       5555\r
  TCP    192.168.1.5:3000       0.0.0.0:0              LISTENING       6666\r
  TCP    127.0.0.1:5173         127.0.0.1:50000        ESTABLISHED     7777\r
  TCP    [::]:8080              [::]:0                 LISTENING       8888\r
  TCP    0.0.0.0:0              0.0.0.0:0              LISTENING       9999\r
  TCP    0.0.0.0:9000           0.0.0.0:0              LISTENING       0\r
  TCP    garbage\r
";

    #[test]
    fn netstat_parsing() {
        let m = parse_netstat_listening(NETSTAT);
        assert_eq!(m.get(&135), Some(&1234));
        assert_eq!(m.get(&445), Some(&4));
        assert_eq!(m.get(&3000), Some(&5555), "first PID per port wins");
        assert_eq!(m.get(&5173), None, "only LISTENING rows");
        assert_eq!(m.get(&8080), Some(&8888));
        assert_eq!(m.get(&0), None);
        assert_eq!(m.get(&9000), None);
        assert_eq!(m.len(), 4);
    }

    #[test]
    fn killable_rules() {
        assert_eq!(killability(1234, "node.exe", false), (true, None));
        assert!(!killability(1234, "node.exe", true).0);
        assert!(killability(4, "System", false).1.unwrap().contains("belongs to Windows or DevFlow"));
        assert!(!killability(std::process::id(), "devflow.exe", false).0);
        assert_eq!(
            killability(900, "SvcHost.exe", false).1.as_deref(),
            Some("SvcHost.exe is a system process and cannot be terminated safely.")
        );
    }

    #[test]
    fn managed_lookup() {
        let procs = vec![
            ProcInfo { pid: 100, parent_pid: 1, name: "cmd.exe".into(), working_set_size: 0, user_time: 0, kernel_time: 0 },
            ProcInfo { pid: 101, parent_pid: 100, name: "node.exe".into(), working_set_size: 0, user_time: 0, kernel_time: 0 },
        ];
        let dev = HashMap::from([("proj".to_string(), 100u32)]);
        assert_eq!(managed_project_for(&procs, 101, &dev).as_deref(), Some("proj"));
        assert_eq!(managed_project_for(&procs, 55, &dev), None);
        assert_eq!(name_of(&procs, 101), "node.exe");
        assert_eq!(name_of(&procs, 55), "unknown");
    }
}
