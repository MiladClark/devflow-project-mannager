//! Traffic → process → app attribution.
//!
//! * [`PortMap`]: `(proto, local port[, remote])` → pid, fed in real time by the
//!   WinDivert SOCKET layer (bind/connect/listen/accept/close) and refreshed
//!   from the OS owner tables (GetExtendedTcp/UdpTable) as a fallback.
//! * [`ProcCache`]: pid → app slot (exe path → `normalize_app_id`), refreshed
//!   wholesale every tick (exit detection) with on-demand lookups for new pids.
//! * [`AppTable`]: interned app ids → small integer slots used on the hot path.
//! * [`UdpSeen`]: recently seen UDP 5-tuples, so routing only touches NEW flows.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use devflow_netproto::normalize_app_id;

/// Slot 0 is always the pseudo-app `"system"` (kernel, pid 0/4, unknown).
pub const SYSTEM_SLOT: u32 = 0;
pub const SYSTEM_ID: &str = "system";

/// Keep a closed socket's owner around this long (late FIN/ACKs, TIME_WAIT).
pub const CLOSED_GRACE_MS: u64 = 60_000;
/// Do not retry a pid whose image path could not be read for this long.
pub const NEGATIVE_TTL_MS: u64 = 5_000;
pub const UDP_SEEN_IDLE_MS: u64 = 60_000;
pub const UDP_SEEN_MAX: usize = 262_144;

#[derive(Debug)]
pub struct AppTable {
    ids: Vec<Arc<str>>,
    paths: Vec<String>,
    by_id: HashMap<Arc<str>, u32>,
}

impl Default for AppTable {
    fn default() -> Self {
        let sys: Arc<str> = Arc::from(SYSTEM_ID);
        let mut by_id = HashMap::new();
        by_id.insert(sys.clone(), SYSTEM_SLOT);
        Self { ids: vec![sys], paths: vec![String::new()], by_id }
    }
}

impl AppTable {
    /// Slot for an app id (already normalized), creating it if needed.
    pub fn intern(&mut self, id: &str, path: &str) -> u32 {
        if let Some(&s) = self.by_id.get(id) {
            if self.paths[s as usize].is_empty() && !path.is_empty() {
                self.paths[s as usize] = path.to_string();
            }
            return s;
        }
        let slot = self.ids.len() as u32;
        let a: Arc<str> = Arc::from(id);
        self.ids.push(a.clone());
        self.paths.push(path.to_string());
        self.by_id.insert(a, slot);
        slot
    }

    #[cfg(test)]
    pub fn get(&self, id: &str) -> Option<u32> {
        self.by_id.get(id).copied()
    }

    pub fn id(&self, slot: u32) -> &Arc<str> {
        &self.ids[slot as usize]
    }

    pub fn path(&self, slot: u32) -> &str {
        &self.paths[slot as usize]
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.ids.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SockKind {
    Bind,
    Connect,
    Listen,
    Accept,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketEvent {
    pub kind: SockKind,
    pub proto: u8,
    pub local_port: u16,
    /// `None` when the event carries no remote endpoint (bind/listen).
    pub remote: Option<SocketAddr>,
    pub pid: u32,
}

#[derive(Debug, Clone, Copy)]
struct PortEntry {
    pid: u32,
    closed_ms: Option<u64>,
}

impl PortEntry {
    fn live(&self, now: u64) -> bool {
        self.closed_ms.map(|c| now.saturating_sub(c) < CLOSED_GRACE_MS).unwrap_or(true)
    }
}

type PortKey = (u8, u16);
type TupleKey = (u8, u16, SocketAddr);

#[derive(Debug, Default)]
pub struct PortMap {
    by_port: HashMap<PortKey, PortEntry>,
    by_tuple: HashMap<TupleKey, PortEntry>,
    fb_port: HashMap<PortKey, u32>,
    fb_tuple: HashMap<TupleKey, u32>,
}

fn real_remote(r: Option<SocketAddr>) -> Option<SocketAddr> {
    r.filter(|a| a.port() != 0 && !a.ip().is_unspecified())
}

impl PortMap {
    pub fn on_event(&mut self, ev: &SocketEvent, now: u64) {
        let pk = (ev.proto, ev.local_port);
        let remote = real_remote(ev.remote);
        match ev.kind {
            SockKind::Close => {
                if let Some(e) = self.by_port.get_mut(&pk) {
                    if e.pid == ev.pid {
                        e.closed_ms = Some(now);
                    }
                }
                if let Some(r) = remote {
                    if let Some(e) = self.by_tuple.get_mut(&(ev.proto, ev.local_port, r)) {
                        if e.pid == ev.pid {
                            e.closed_ms = Some(now);
                        }
                    }
                }
            }
            _ => {
                if ev.local_port != 0 {
                    // Accepted connections share the listening port; never
                    // let them clobber a different owner of the bare port.
                    if ev.kind != SockKind::Accept || !self.by_port.contains_key(&pk) {
                        self.by_port.insert(pk, PortEntry { pid: ev.pid, closed_ms: None });
                    }
                    if let Some(r) = remote {
                        self.by_tuple.insert((ev.proto, ev.local_port, r), PortEntry { pid: ev.pid, closed_ms: None });
                    }
                }
            }
        }
    }

    /// Replace the OS-table fallback: `(proto, local port, remote, pid)`.
    pub fn set_fallback<I: IntoIterator<Item = (u8, u16, Option<SocketAddr>, u32)>>(&mut self, entries: I) {
        self.fb_port.clear();
        self.fb_tuple.clear();
        for (proto, port, remote, pid) in entries {
            if port == 0 {
                continue;
            }
            match real_remote(remote) {
                Some(r) => {
                    self.fb_tuple.insert((proto, port, r), pid);
                    self.fb_port.entry((proto, port)).or_insert(pid);
                }
                None => {
                    self.fb_port.insert((proto, port), pid);
                }
            }
        }
    }

    pub fn lookup(&self, proto: u8, local_port: u16, remote: SocketAddr, now: u64) -> Option<u32> {
        let tk = (proto, local_port, remote);
        if let Some(e) = self.by_tuple.get(&tk) {
            if e.live(now) {
                return Some(e.pid);
            }
        }
        if let Some(&pid) = self.fb_tuple.get(&tk) {
            return Some(pid);
        }
        let pk = (proto, local_port);
        if let Some(e) = self.by_port.get(&pk) {
            if e.live(now) {
                return Some(e.pid);
            }
        }
        self.fb_port.get(&pk).copied()
    }

    /// Port-level owner only (when the remote end is unknown).
    pub fn lookup_port(&self, proto: u8, local_port: u16, now: u64) -> Option<u32> {
        let pk = (proto, local_port);
        if let Some(e) = self.by_port.get(&pk) {
            if e.live(now) {
                return Some(e.pid);
            }
        }
        self.fb_port.get(&pk).copied()
    }

    pub fn sweep(&mut self, now: u64) {
        self.by_port.retain(|_, e| e.live(now));
        self.by_tuple.retain(|_, e| e.live(now));
    }
}

/// pid → app slot.
#[derive(Debug, Default)]
pub struct ProcCache {
    map: HashMap<u32, u32>,
    negative: HashMap<u32, u64>,
}

impl ProcCache {
    /// Full refresh from a process listing (drops exited pids, fixes reuse).
    pub fn replace(&mut self, procs: &HashMap<u32, String>, apps: &mut AppTable) {
        self.map.clear();
        for (&pid, path) in procs {
            if pid == 0 || pid == 4 || path.is_empty() {
                continue;
            }
            let slot = apps.intern(&normalize_app_id(path), path);
            self.map.insert(pid, slot);
        }
        self.negative.clear();
    }

    pub fn resolve(&mut self, pid: u32, apps: &mut AppTable, now: u64, resolver: &dyn Fn(u32) -> Option<String>) -> u32 {
        if pid == 0 || pid == 4 {
            return SYSTEM_SLOT;
        }
        if let Some(&s) = self.map.get(&pid) {
            return s;
        }
        if let Some(&t) = self.negative.get(&pid) {
            if now.saturating_sub(t) < NEGATIVE_TTL_MS {
                return SYSTEM_SLOT;
            }
        }
        match resolver(pid) {
            Some(path) if !path.is_empty() => {
                let slot = apps.intern(&normalize_app_id(&path), &path);
                self.map.insert(pid, slot);
                slot
            }
            _ => {
                self.negative.insert(pid, now);
                SYSTEM_SLOT
            }
        }
    }

    #[cfg(test)]
    pub fn slot_of(&self, pid: u32) -> Option<u32> {
        self.map.get(&pid).copied()
    }
}

/// Recently seen UDP 5-tuples (local, remote).
#[derive(Debug, Default)]
pub struct UdpSeen {
    map: HashMap<(SocketAddr, SocketAddr), u64>,
}

impl UdpSeen {
    /// Record traffic; returns whether the tuple was already active.
    pub fn touch(&mut self, local: SocketAddr, remote: SocketAddr, now: u64) -> bool {
        if let Some(t) = self.map.get_mut(&(local, remote)) {
            let known = now.saturating_sub(*t) < UDP_SEEN_IDLE_MS;
            *t = now;
            return known;
        }
        if self.map.len() >= UDP_SEEN_MAX {
            // Cannot track more: report "known" so nothing gets re-routed blindly.
            return true;
        }
        self.map.insert((local, remote), now);
        false
    }

    pub fn sweep(&mut self, now: u64) {
        self.map.retain(|_, t| now.saturating_sub(*t) < UDP_SEEN_IDLE_MS);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn app_table_interning() {
        let mut t = AppTable::default();
        assert_eq!(t.get("system"), Some(SYSTEM_SLOT));
        let a = t.intern(r"c:\steam\steam.exe", r"C:\Steam\steam.exe");
        assert_eq!(t.intern(r"c:\steam\steam.exe", ""), a);
        assert_eq!(&**t.id(a), r"c:\steam\steam.exe");
        assert_eq!(t.path(a), r"C:\Steam\steam.exe");
        assert_eq!(t.len(), 2);
    }

    #[test]
    fn socket_events_and_fallback() {
        let mut m = PortMap::default();
        let now = 1_000;
        m.on_event(&SocketEvent { kind: SockKind::Bind, proto: 17, local_port: 5000, remote: None, pid: 10 }, now);
        assert_eq!(m.lookup(17, 5000, sa("8.8.8.8:53"), now), Some(10));
        m.on_event(&SocketEvent { kind: SockKind::Connect, proto: 6, local_port: 50000, remote: Some(sa("1.1.1.1:443")), pid: 20 }, now);
        assert_eq!(m.lookup(6, 50000, sa("1.1.1.1:443"), now), Some(20));
        // Closing keeps the owner for the grace period, then forgets it.
        m.on_event(&SocketEvent { kind: SockKind::Close, proto: 6, local_port: 50000, remote: Some(sa("1.1.1.1:443")), pid: 20 }, now);
        assert_eq!(m.lookup(6, 50000, sa("1.1.1.1:443"), now + CLOSED_GRACE_MS - 1), Some(20));
        m.sweep(now + CLOSED_GRACE_MS);
        // Both the port and the tuple entry were closed by the owner → gone.
        assert_eq!(m.lookup(6, 50000, sa("1.1.1.1:443"), now + CLOSED_GRACE_MS), None);
        // Fallback table fills the gap for sockets opened before we started.
        m.set_fallback(vec![(6, 50000, Some(sa("1.1.1.1:443")), 30), (17, 6000, None, 40)]);
        assert_eq!(m.lookup(6, 50000, sa("1.1.1.1:443"), now), Some(30));
        assert_eq!(m.lookup(6, 50000, sa("9.9.9.9:80"), now), Some(30), "port-level fallback");
        assert_eq!(m.lookup(17, 6000, sa("4.4.4.4:1"), now), Some(40));
        assert_eq!(m.lookup(17, 6001, sa("4.4.4.4:1"), now), None);
    }

    #[test]
    fn close_by_other_pid_is_ignored_and_accept_does_not_clobber() {
        let mut m = PortMap::default();
        m.on_event(&SocketEvent { kind: SockKind::Listen, proto: 6, local_port: 8080, remote: None, pid: 1 }, 0);
        m.on_event(&SocketEvent { kind: SockKind::Accept, proto: 6, local_port: 8080, remote: Some(sa("5.5.5.5:1234")), pid: 1 }, 0);
        m.on_event(&SocketEvent { kind: SockKind::Close, proto: 6, local_port: 8080, remote: None, pid: 99 }, 0);
        m.sweep(CLOSED_GRACE_MS * 2);
        assert_eq!(m.lookup(6, 8080, sa("6.6.6.6:1"), CLOSED_GRACE_MS * 2), Some(1));
        assert_eq!(m.lookup(6, 8080, sa("5.5.5.5:1234"), CLOSED_GRACE_MS * 2), Some(1));
    }

    #[test]
    fn proc_cache_resolution() {
        let mut apps = AppTable::default();
        let mut c = ProcCache::default();
        let mut procs = HashMap::new();
        procs.insert(100u32, r"C:\Apps\Game.exe".to_string());
        c.replace(&procs, &mut apps);
        let none = |_: u32| None;
        let s = c.resolve(100, &mut apps, 0, &none);
        assert_eq!(&**apps.id(s), r"c:\apps\game.exe");
        assert_eq!(c.resolve(4, &mut apps, 0, &none), SYSTEM_SLOT);
        // unknown pid → resolver, cached
        let r = |pid: u32| (pid == 200).then(|| r"C:\New\new.exe".to_string());
        let n = c.resolve(200, &mut apps, 0, &r);
        assert_eq!(&**apps.id(n), r"c:\new\new.exe");
        // unreadable pid → system, negative-cached
        assert_eq!(c.resolve(300, &mut apps, 0, &r), SYSTEM_SLOT);
        let always = |_: u32| Some(r"C:\x.exe".to_string());
        assert_eq!(c.resolve(300, &mut apps, 1_000, &always), SYSTEM_SLOT);
        assert_ne!(c.resolve(300, &mut apps, NEGATIVE_TTL_MS + 1, &always), SYSTEM_SLOT);
        // a refresh without pid 100 forgets it (process exited)
        c.replace(&HashMap::new(), &mut apps);
        assert_eq!(c.slot_of(100), None);
    }

    #[test]
    fn udp_seen_tracks_new_flows() {
        let mut u = UdpSeen::default();
        let (l, r) = (sa("192.168.1.2:5000"), sa("8.8.8.8:443"));
        assert!(!u.touch(l, r, 0));
        assert!(u.touch(l, r, 1_000));
        assert!(!u.touch(l, r, 1_000 + UDP_SEEN_IDLE_MS), "idle long enough → new flow");
        u.sweep(10 * UDP_SEEN_IDLE_MS);
        assert_eq!(u.len(), 0);
    }
}
