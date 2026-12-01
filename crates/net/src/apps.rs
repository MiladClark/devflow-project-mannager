//! Per-app view: the service's snapshot when it runs, otherwise a local
//! connection census from the TCP/UDP owner tables. Plus app icons.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use base64::Engine as _;
use devflow_netproto::{normalize_app_id, AppPolicy, NetAppUsage};
use devflow_netsys::{AdapterInfo, Proto, SocketEntry};

use crate::state::state;

const TCP_CLOSED: u32 = 1;
const TCP_LISTEN: u32 = 2;
const TCP_TIME_WAIT: u32 = 11;
const TCP_DELETE_TCB: u32 = 12;
const PID_CACHE_TTL: Duration = Duration::from_secs(30);
const ICON_CACHE_MAX: usize = 512;

pub fn exe_of(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn counted(s: &SocketEntry) -> bool {
    match s.proto {
        Proto::Tcp => {
            let st = s.state.unwrap_or(0);
            if matches!(st, TCP_CLOSED | TCP_LISTEN | TCP_TIME_WAIT | TCP_DELETE_TCB) {
                return false;
            }
            match s.remote {
                Some(r) => !r.ip().is_loopback() && !r.ip().is_unspecified(),
                None => false,
            }
        }
        Proto::Udp => !s.local.ip().is_loopback(),
    }
}

#[derive(Default)]
struct Acc {
    path: String,
    pids: BTreeSet<u32>,
    connections: u32,
    remotes: HashSet<IpAddr>,
    adapters: BTreeSet<String>,
}

/// Group sockets by owning executable (local "connection counts only" view).
/// `name_of(app_id, path)` resolves display names (cached by the caller).
pub fn group_local(
    sockets: &[SocketEntry],
    paths: &HashMap<u32, String>,
    exe_names: &HashMap<u32, String>,
    ip_adapter: &HashMap<IpAddr, String>,
    now: u64,
    name_of: &mut dyn FnMut(&str, &str) -> String,
) -> Vec<NetAppUsage> {
    let mut by_app: HashMap<String, Acc> = HashMap::new();
    for s in sockets {
        if s.pid == 0 || !counted(s) {
            continue;
        }
        let (id, path) = if s.pid == 4 {
            ("system".to_string(), String::new())
        } else if let Some(p) = paths.get(&s.pid) {
            (normalize_app_id(p), p.clone())
        } else if let Some(exe) = exe_names.get(&s.pid) {
            // full path not readable (protected process) — fall back to the exe name
            (exe.to_lowercase(), exe.clone())
        } else {
            continue; // process already gone
        };
        let acc = by_app.entry(id).or_default();
        if acc.path.is_empty() {
            acc.path = path;
        }
        acc.pids.insert(s.pid);
        acc.connections += 1;
        if let Some(r) = s.remote {
            acc.remotes.insert(r.ip());
        }
        if !s.local.ip().is_unspecified() {
            if let Some(a) = ip_adapter.get(&s.local.ip()) {
                acc.adapters.insert(a.clone());
            }
        }
    }
    let mut apps: Vec<NetAppUsage> = by_app
        .into_iter()
        .map(|(id, acc)| {
            let name = if id == "system" { "System".to_string() } else { name_of(&id, &acc.path) };
            NetAppUsage {
                exe: if id == "system" { String::new() } else { exe_of(&acc.path) },
                name,
                path: acc.path,
                id,
                pids: acc.pids.into_iter().collect(),
                connections: acc.connections,
                remote_hosts: acc.remotes.len() as u32,
                rate_down: 0.0,
                rate_up: 0.0,
                total_down: 0,
                total_up: 0,
                today_down: 0,
                today_up: 0,
                adapters: acc.adapters.into_iter().collect(),
                last_seen: now,
                running: true,
                effective: None,
            }
        })
        .collect();
    sort_apps(&mut apps);
    apps
}

/// Add apps that have a policy but are not in the list (not running), so the
/// UI can show and edit them.
pub fn merge_policy_apps(apps: &mut Vec<NetAppUsage>, policies: &[AppPolicy], name_of: &mut dyn FnMut(&str, &str) -> String) {
    for p in policies {
        if apps.iter().any(|a| a.id == p.app_id) {
            continue;
        }
        let name = p.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| name_of(&p.app_id, &p.path));
        apps.push(NetAppUsage {
            id: p.app_id.clone(),
            name,
            path: p.path.clone(),
            exe: exe_of(&p.path),
            pids: vec![],
            connections: 0,
            remote_hosts: 0,
            rate_down: 0.0,
            rate_up: 0.0,
            total_down: 0,
            total_up: 0,
            today_down: 0,
            today_up: 0,
            adapters: vec![],
            last_seen: 0,
            running: false,
            effective: None,
        });
    }
}

/// Running apps first, busiest first, then by name.
pub fn sort_apps(apps: &mut [NetAppUsage]) {
    apps.sort_by(|a, b| {
        b.running
            .cmp(&a.running)
            .then((b.rate_down + b.rate_up).partial_cmp(&(a.rate_down + a.rate_up)).unwrap_or(std::cmp::Ordering::Equal))
            .then(b.connections.cmp(&a.connections))
            .then(a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Display name for an app id, cached (version-resource reads hit the disk).
pub fn cached_name(id: &str, path: &str) -> String {
    if let Some(n) = state().names.lock().get(id) {
        return n.clone();
    }
    let n = if path.is_empty() { id.to_string() } else { devflow_netsys::app_display_name(path) };
    let mut g = state().names.lock();
    if g.len() > 4096 {
        g.clear();
    }
    g.insert(id.to_string(), n.clone());
    n
}

/// pid → image path for the pids in `pids`, cached (blocking).
fn pid_paths(pids: &HashSet<u32>) -> (HashMap<u32, String>, bool) {
    let st = state();
    let mut g = st.pid_paths.lock();
    if g.0.is_none_or(|at| at.elapsed() > PID_CACHE_TTL) {
        g.1.clear();
        g.0 = Some(Instant::now());
    }
    let mut out = HashMap::new();
    let mut missing = false;
    for pid in pids {
        if *pid == 0 || *pid == 4 {
            continue;
        }
        let p = g.1.entry(*pid).or_insert_with(|| devflow_netsys::process_path(*pid)).clone();
        match p {
            Some(p) => {
                out.insert(*pid, p);
            }
            None => missing = true,
        }
    }
    (out, missing)
}

pub fn ip_adapter_map(infos: &[AdapterInfo]) -> HashMap<IpAddr, String> {
    let mut m = HashMap::new();
    for a in infos {
        for ip in &a.ipv4 {
            m.insert(IpAddr::V4(*ip), a.id.clone());
        }
        for ip in &a.ipv6 {
            m.insert(IpAddr::V6(*ip), a.id.clone());
        }
    }
    m
}

/// Local census (blocking): connection counts per app, no rates.
pub fn local_apps(infos: &[AdapterInfo], policies: &[AppPolicy]) -> Vec<NetAppUsage> {
    let mut sockets = devflow_netsys::tcp_table();
    sockets.extend(devflow_netsys::udp_table());
    let pids: HashSet<u32> = sockets.iter().filter(|s| counted(s)).map(|s| s.pid).collect();
    let (paths, missing) = pid_paths(&pids);
    let exe_names = if missing { devflow_netsys::process_exe_names() } else { HashMap::new() };
    let ip_adapter = ip_adapter_map(infos);
    let mut name_of = |id: &str, path: &str| cached_name(id, path);
    let mut apps = group_local(&sockets, &paths, &exe_names, &ip_adapter, devflow_core::now_ms(), &mut name_of);
    merge_policy_apps(&mut apps, policies, &mut name_of);
    apps
}

/// Service apps + policy-only apps.
pub fn with_policies(mut apps: Vec<NetAppUsage>, policies: &[AppPolicy]) -> Vec<NetAppUsage> {
    let mut name_of = |id: &str, path: &str| cached_name(id, path);
    merge_policy_apps(&mut apps, policies, &mut name_of);
    sort_apps(&mut apps);
    apps
}

/// PIDs currently running an app (for a local connection reset).
pub fn pids_of(app_id: &str) -> Vec<u32> {
    let want = normalize_app_id(app_id);
    devflow_netsys::process_paths()
        .into_iter()
        .filter(|(_, p)| normalize_app_id(p) == want)
        .map(|(pid, _)| pid)
        .collect()
}

// ------------------------------------------------------------------ icons

/// `data:image/png;base64,…` for an exe (32 px), cached (blocking).
pub fn icon_data_url(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty() || path.eq_ignore_ascii_case("system") {
        return None;
    }
    let key = normalize_app_id(path);
    if let Some(v) = state().icons.lock().get(&key) {
        return v.clone();
    }
    let url = devflow_netsys::exe_icon_png(path, 32)
        .map(|png| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png)));
    let mut g = state().icons.lock();
    if g.len() >= ICON_CACHE_MAX {
        g.clear();
    }
    g.insert(key, url.clone());
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr};

    fn tcp(pid: u32, local: &str, remote: Option<&str>, state: u32) -> SocketEntry {
        SocketEntry {
            proto: Proto::Tcp,
            local: local.parse().unwrap(),
            remote: remote.map(|r| r.parse::<SocketAddr>().unwrap()),
            state: Some(state),
            pid,
        }
    }

    fn udp(pid: u32, local: &str) -> SocketEntry {
        SocketEntry { proto: Proto::Udp, local: local.parse().unwrap(), remote: None, state: None, pid }
    }

    #[test]
    fn local_grouping() {
        let sockets = vec![
            tcp(100, "192.168.1.5:5000", Some("1.2.3.4:443"), 5),
            tcp(101, "192.168.1.5:5001", Some("1.2.3.4:443"), 5),
            tcp(101, "192.168.1.5:5002", Some("5.6.7.8:443"), 3),
            tcp(100, "0.0.0.0:8080", None, 2),                         // listening: ignored
            tcp(100, "127.0.0.1:5003", Some("127.0.0.1:9000"), 5),     // loopback: ignored
            tcp(100, "192.168.1.5:5004", Some("9.9.9.9:443"), 11),     // TIME_WAIT: ignored
            tcp(0, "192.168.1.5:5005", Some("9.9.9.9:443"), 5),        // idle pid: ignored
            tcp(4, "192.168.1.5:445", Some("192.168.1.9:50000"), 5),   // kernel
            udp(200, "0.0.0.0:5353"),
            udp(200, "127.0.0.1:1900"),                                  // loopback: ignored
            tcp(300, "10.0.0.2:6000", Some("8.8.8.8:443"), 5),          // protected process, exe name only
            tcp(400, "10.0.0.2:6001", Some("8.8.8.8:443"), 5),          // exited process
        ];
        let paths: HashMap<u32, String> = [
            (100, r"C:\Apps\Chrome.exe".to_string()),
            (101, r"c:\apps\chrome.exe".to_string()),
            (200, r"C:\Windows\System32\svchost.exe".to_string()),
        ]
        .into_iter()
        .collect();
        let exe: HashMap<u32, String> = [(300, "MsMpEng.exe".to_string())].into_iter().collect();
        let ip_adapter: HashMap<IpAddr, String> =
            [(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 5)), "{ETH}".to_string())].into_iter().collect();
        let mut names = |id: &str, _p: &str| format!("name:{id}");
        let apps = group_local(&sockets, &paths, &exe, &ip_adapter, 42, &mut names);
        let chrome = apps.iter().find(|a| a.id == r"c:\apps\chrome.exe").unwrap();
        assert_eq!(chrome.pids, vec![100, 101]);
        assert_eq!(chrome.connections, 3);
        assert_eq!(chrome.remote_hosts, 2);
        assert_eq!(chrome.adapters, vec!["{ETH}".to_string()]);
        assert_eq!(chrome.exe, "Chrome.exe");
        assert!(chrome.running && chrome.last_seen == 42 && chrome.rate_down == 0.0);
        let sys = apps.iter().find(|a| a.id == "system").unwrap();
        assert_eq!((sys.name.as_str(), sys.connections), ("System", 1));
        let svc = apps.iter().find(|a| a.id.ends_with("svchost.exe")).unwrap();
        assert_eq!((svc.connections, svc.remote_hosts), (1, 0));
        assert!(svc.adapters.is_empty());
        assert!(apps.iter().any(|a| a.id == "msmpeng.exe" && a.path == "MsMpEng.exe"));
        assert_eq!(apps.len(), 4);
        // busiest first
        assert_eq!(apps[0].id, r"c:\apps\chrome.exe");
    }

    #[test]
    fn policy_apps_are_merged_as_not_running() {
        let mut apps = vec![];
        let policies: Vec<AppPolicy> = vec![serde_json::from_value(serde_json::json!({
            "appId": r"c:\games\cs2.exe", "path": r"C:\Games\cs2.exe", "blocked": true
        }))
        .unwrap()];
        let mut names = |_: &str, p: &str| exe_of(p);
        merge_policy_apps(&mut apps, &policies, &mut names);
        merge_policy_apps(&mut apps, &policies, &mut names);
        assert_eq!(apps.len(), 1);
        assert!(!apps[0].running);
        assert_eq!((apps[0].name.as_str(), apps[0].exe.as_str()), ("cs2.exe", "cs2.exe"));
    }
}
