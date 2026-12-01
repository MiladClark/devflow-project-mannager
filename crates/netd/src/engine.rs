//! The traffic engine. Two backends:
//!
//! * **windivert** (full control): a NETWORK-layer handle in SNIFF mode while
//!   nothing needs enforcing (stats only, zero added latency), switched to
//!   intercept mode (priority 0, loopback excluded) as soon as any per-app
//!   limit or route applies. Batches of up to [`BATCH`] packets are received;
//!   packets of unmanaged apps go straight back with one `WinDivertSendEx`.
//!   A SOCKET-layer sniff handle keeps the port → pid map fresh. Any failure in
//!   the intercept path closes the handle immediately — closing hands all
//!   traffic back to the normal stack, so nothing is ever black-holed.
//! * **native** (no driver): an ETW Kernel-Network session for per-app stats;
//!   upload limits are applied as Windows QoS policies by the daemon.
//!
//! [`Core`] holds all per-packet state and logic and is unit-tested with
//! synthetic packets; the thread code around it needs admin + the driver.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use devflow_netproto::{Capabilities, DriverState, EngineMode};
use parking_lot::{Condvar, Mutex};

use crate::etw;
use crate::flows::{AppTable, PortMap, ProcCache, SockKind, SocketEvent, UdpSeen, SYSTEM_SLOT};
use crate::nat::{FlowKey, NatEntry, NatTable, RevKey};
use crate::packet::{self, PROTO_TCP, PROTO_UDP};
use crate::shaper::{Admit, Shaper};
use crate::windivert::{self as wd, Address, DivertHandle, Lib};

pub const BATCH: usize = 64;
/// Same filter for sniff and intercept: everything but loopback, TCP/UDP only
/// (ICMP etc. never needs per-app handling and stays on the native path).
pub const NETWORK_FILTER: &str = "!loopback and (tcp or udp)";
pub const SOCKET_FILTER: &str = "!loopback and (tcp or udp)";
/// A batch still being processed after this long → the intercept handle is closed.
pub const STALL_MS: u64 = 3_000;
pub const UNRESOLVED_MAX_AGE_MS: u64 = 5_000;
const DIVERT_RETRY: Duration = Duration::from_secs(30);
const DIVERT_RETRY_PERMANENT: Duration = Duration::from_secs(600);
const ETW_RETRY: Duration = Duration::from_secs(60);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Monotonic nanoseconds (for token buckets).
pub fn clock_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

// ------------------------------------------------------------------ policy

/// Where a pinned app's new flows go.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RouteTarget {
    pub adapter_id: String,
    pub if_v4: u32,
    pub ip_v4: Option<Ipv4Addr>,
    /// Only set when the adapter has a global IPv6 address.
    pub if_v6: u32,
    pub ip_v6: Option<Ipv6Addr>,
    pub mtu: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppRule {
    pub limit_down: Option<u64>,
    pub limit_up: Option<u64>,
    pub route: Option<RouteTarget>,
}

impl AppRule {
    pub fn is_empty(&self) -> bool {
        self.limit_down.is_none() && self.limit_up.is_none() && self.route.is_none()
    }
}

/// What the engine enforces (wildcard rules are expanded by the daemon).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EnginePolicy {
    pub apps: HashMap<String, AppRule>,
    /// Local address → interface index (IPv4 IfIndex / IPv6 index).
    pub local_ifs: HashMap<IpAddr, u32>,
}

impl EnginePolicy {
    pub fn needs_intercept(&self) -> bool {
        self.apps.values().any(|r| !r.is_empty())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dir {
    Down,
    Up,
}

pub type ShapeKey = (u32, Dir);

#[derive(Debug, Clone, Default)]
pub struct AppCounters {
    pub down: u64,
    pub up: u64,
    /// interface index → (down, up, last activity ms)
    pub by_if: HashMap<u32, (u64, u64, u64)>,
    pub last_ms: u64,
}

#[derive(Debug, Clone)]
pub struct CounterView {
    pub id: Arc<str>,
    pub path: String,
    pub c: AppCounters,
}

/// Per-packet facts from / back to the WinDivert address.
#[derive(Debug, Clone, Copy, Default)]
pub struct PktMeta {
    pub outbound: bool,
    pub if_idx: u32,
    pub sub_if_idx: u32,
    pub ip_ok: bool,
    pub tcp_ok: bool,
    pub udp_ok: bool,
    /// Relevant checksums were valid on capture (→ incremental updates suffice).
    pub csum_ok: bool,
    pub modified: bool,
    /// Rewritten but the captured checksums were not valid → recompute fully.
    pub needs_full_csum: bool,
    /// Interface to attribute the bytes to.
    pub count_if: u32,
}

impl PktMeta {
    pub fn from_addr(a: &Address) -> Self {
        let n = a.network();
        PktMeta {
            outbound: a.outbound(),
            if_idx: n.if_idx,
            sub_if_idx: n.sub_if_idx,
            ip_ok: a.ip_checksum(),
            tcp_ok: a.tcp_checksum(),
            udp_ok: a.udp_checksum(),
            ..Default::default()
        }
    }

    pub fn apply(&self, a: &mut Address) {
        if self.modified {
            a.set_network(self.if_idx, self.sub_if_idx);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// Rate-limited: hand to the shaper.
    Queue(ShapeKey),
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Unresolved {
    pub down: u64,
    pub up: u64,
    pub first_ms: u64,
    pub if_idx: u32,
}

/// All per-packet state. One lock, taken once per batch.
pub struct Core {
    pub apps: AppTable,
    pub ports: PortMap,
    pub procs: ProcCache,
    pub counters: Vec<AppCounters>,
    pub unresolved: HashMap<(u8, u16), Unresolved>,
    pub nat: NatTable,
    pub udp_seen: UdpSeen,
    rules: HashMap<u32, AppRule>,
    pub local_ifs: HashMap<IpAddr, u32>,
    resolver: fn(u32) -> Option<String>,
}

impl Core {
    pub fn new(resolver: fn(u32) -> Option<String>) -> Self {
        Core {
            apps: AppTable::default(),
            ports: PortMap::default(),
            procs: ProcCache::default(),
            counters: Vec::new(),
            unresolved: HashMap::new(),
            nat: NatTable::default(),
            udp_seen: UdpSeen::default(),
            rules: HashMap::new(),
            local_ifs: HashMap::new(),
            resolver,
        }
    }

    /// Install a policy; returns the shaper limits it implies.
    pub fn set_policy(&mut self, p: &EnginePolicy) -> HashMap<ShapeKey, u64> {
        self.rules.clear();
        let mut limits = HashMap::new();
        for (id, r) in &p.apps {
            if r.is_empty() {
                continue;
            }
            let slot = self.apps.intern(id, "");
            if slot == SYSTEM_SLOT {
                continue;
            }
            if let Some(d) = r.limit_down {
                limits.insert((slot, Dir::Down), d);
            }
            if let Some(u) = r.limit_up {
                limits.insert((slot, Dir::Up), u);
            }
            self.rules.insert(slot, r.clone());
        }
        self.local_ifs = p.local_ifs.clone();
        limits
    }

    pub fn count_bytes(&mut self, slot: u32, if_idx: u32, down: u64, up: u64, now: u64) {
        let i = slot as usize;
        if self.counters.len() <= i {
            self.counters.resize_with(i + 1, Default::default);
        }
        let c = &mut self.counters[i];
        c.down += down;
        c.up += up;
        let e = c.by_if.entry(if_idx).or_insert((0, 0, 0));
        e.0 += down;
        e.1 += up;
        e.2 = now;
        c.last_ms = now;
    }

    fn count(&mut self, slot: u32, outbound: bool, if_idx: u32, len: usize, now: u64) {
        let len = len as u64;
        if outbound {
            self.count_bytes(slot, if_idx, 0, len, now)
        } else {
            self.count_bytes(slot, if_idx, len, 0, now)
        }
    }

    /// Classify (and, in intercept mode, NAT-rewrite) one packet in place.
    pub fn process(&mut self, pkt: &mut [u8], meta: &mut PktMeta, now: u64, intercept: bool) -> Verdict {
        let len = pkt.len();
        let arrival_if = meta.if_idx;
        meta.count_if = arrival_if;
        let Some(mut p) = packet::parse(pkt) else {
            self.count(SYSTEM_SLOT, meta.outbound, arrival_if, len, now);
            return Verdict::Pass;
        };
        let Some(l4) = p.l4 else {
            self.count(SYSTEM_SLOT, meta.outbound, arrival_if, len, now);
            return Verdict::Pass;
        };
        let out = meta.outbound;
        let proto = p.proto;
        meta.csum_ok = (p.v6 || meta.ip_ok) && if proto == PROTO_TCP { meta.tcp_ok } else { meta.udp_ok };
        let mut local = if out { SocketAddr::new(p.src, l4.src_port) } else { SocketAddr::new(p.dst, l4.dst_port) };
        let remote = if out { SocketAddr::new(p.dst, l4.dst_port) } else { SocketAddr::new(p.src, l4.src_port) };
        let flags = p.tcp_flags();

        // 1. Existing NAT mappings (both directions).
        let mut slot = None;
        let mut nat_hit = false;
        if intercept && !self.nat.is_empty() {
            if out {
                if let Some(e) = self.nat.outbound(&FlowKey { proto, local, remote }, flags, now) {
                    let (ip, nif, app, mss) = (e.nat_ip, e.nat_if, e.app, e.mss_clamp);
                    packet::set_src(pkt, &mut p, ip, meta.csum_ok);
                    if mss != 0 && p.is_syn_only() {
                        packet::clamp_mss(pkt, &p, mss, meta.csum_ok);
                    }
                    meta.if_idx = nif;
                    meta.sub_if_idx = 0;
                    meta.modified = true;
                    slot = Some(app);
                    nat_hit = true;
                }
            } else if let Some(e) = self.nat.inbound(&RevKey { proto, nat: local, remote }, flags, now) {
                let (orig, oif, app) = (e.key.local, e.orig_if, e.app);
                packet::set_dst(pkt, &mut p, orig.ip(), meta.csum_ok);
                // Strong-host receive: re-inject on the interface owning the original address.
                meta.if_idx = oif;
                meta.sub_if_idx = 0;
                meta.modified = true;
                local = orig;
                slot = Some(app);
                nat_hit = true;
            }
        }
        if out {
            meta.count_if = meta.if_idx;
        }
        let udp_new = proto == PROTO_UDP && !self.udp_seen.touch(local, remote, now);

        // 2. Attribution.
        let slot = match slot {
            Some(s) => s,
            None => match self.ports.lookup(proto, local.port(), remote, now) {
                Some(pid) => self.procs.resolve(pid, &mut self.apps, now, &self.resolver),
                None => {
                    let u = self.unresolved.entry((proto, local.port())).or_insert(Unresolved { first_ms: now, if_idx: meta.count_if, ..Default::default() });
                    if out {
                        u.up += len as u64;
                    } else {
                        u.down += len as u64;
                    }
                    finish_csum(meta);
                    return Verdict::Pass;
                }
            },
        };

        // 3. Policy (route new flows, rate limits).
        let mut verdict = Verdict::Pass;
        if intercept && slot != SYSTEM_SLOT {
            if let Some(rule) = self.rules.get(&slot) {
                if out && !nat_hit {
                    if let Some(rt) = &rule.route {
                        let new_flow = if proto == PROTO_TCP { p.is_syn_only() } else { udp_new };
                        let target = match p.src {
                            IpAddr::V4(_) => rt.ip_v4.map(|ip| (IpAddr::V4(ip), rt.if_v4)),
                            IpAddr::V6(_) => rt.ip_v6.map(|ip| (IpAddr::V6(ip), rt.if_v6)),
                        };
                        if let (true, Some((nat_ip, nat_if))) = (new_flow, target) {
                            if nat_ip != p.src && nat_if != 0 {
                                let orig_if = self.local_ifs.get(&p.src).copied().unwrap_or(arrival_if);
                                let overhead = if p.v6 { 60 } else { 40 };
                                let mss_clamp = rt.mtu.filter(|m| *m >= overhead + 536).map(|m| (m - overhead).min(u16::MAX as u32) as u16).unwrap_or(0);
                                let entry = NatEntry {
                                    key: FlowKey { proto, local, remote },
                                    nat_ip,
                                    orig_if,
                                    nat_if,
                                    app: slot,
                                    created_ms: now,
                                    last_ms: now,
                                    fin_out: false,
                                    fin_in: false,
                                    closing_since: None,
                                    mss_clamp,
                                };
                                if self.nat.insert(entry) {
                                    packet::set_src(pkt, &mut p, nat_ip, meta.csum_ok);
                                    if mss_clamp != 0 && p.is_syn_only() {
                                        packet::clamp_mss(pkt, &p, mss_clamp, meta.csum_ok);
                                    }
                                    meta.if_idx = nat_if;
                                    meta.sub_if_idx = 0;
                                    meta.modified = true;
                                    meta.count_if = nat_if;
                                }
                            }
                        }
                    }
                }
                let lim = if out { rule.limit_up } else { rule.limit_down };
                if lim.is_some() {
                    verdict = Verdict::Queue((slot, if out { Dir::Up } else { Dir::Down }));
                }
            }
        }
        finish_csum(meta);
        if verdict == Verdict::Pass {
            self.count(slot, out, meta.count_if, len, now);
        }
        verdict
    }

    /// Driver-free accounting from an ETW send/recv event.
    pub fn account_event(&mut self, ev: &etw::NetEvent, now: u64) {
        let (local, remote) = if self.local_ifs.contains_key(&ev.saddr.ip()) {
            (ev.saddr, ev.daddr)
        } else if self.local_ifs.contains_key(&ev.daddr.ip()) {
            (ev.daddr, ev.saddr)
        } else {
            (ev.saddr, ev.daddr)
        };
        let (l, r) = (local.ip(), remote.ip());
        if l.is_loopback() || r.is_loopback() || r.is_unspecified() || self.local_ifs.contains_key(&r) {
            return; // loopback / host-local traffic never touches an adapter
        }
        let slot = self.procs.resolve(ev.pid, &mut self.apps, now, &self.resolver);
        let if_idx = self.local_ifs.get(&l).copied().unwrap_or(0);
        self.count(slot, ev.outbound, if_idx, ev.size as usize, now);
    }

    /// Late attribution of bytes whose socket owner was unknown at capture time.
    pub fn resolve_unresolved(&mut self, now: u64) {
        let keys: Vec<(u8, u16)> = self.unresolved.keys().copied().collect();
        for k in keys {
            let u = self.unresolved[&k];
            let slot = match self.ports.lookup_port(k.0, k.1, now) {
                Some(pid) => Some(self.procs.resolve(pid, &mut self.apps, now, &self.resolver)),
                None if now.saturating_sub(u.first_ms) >= UNRESOLVED_MAX_AGE_MS => Some(SYSTEM_SLOT),
                None => None,
            };
            if let Some(s) = slot {
                self.unresolved.remove(&k);
                self.count_bytes(s, u.if_idx, u.down, u.up, now);
            }
        }
    }

    /// Periodic housekeeping (1 s tick).
    pub fn sweep(&mut self, now: u64) {
        let expired = self.nat.expire(now);
        if expired > 0 {
            log::debug!("expired {expired} NAT entries ({} left)", self.nat.len());
        }
        self.udp_seen.sweep(now);
        self.ports.sweep(now);
        self.resolve_unresolved(now);
    }

    pub fn counters(&self) -> Vec<CounterView> {
        self.counters
            .iter()
            .enumerate()
            .filter(|(_, c)| c.last_ms != 0)
            .map(|(i, c)| CounterView { id: self.apps.id(i as u32).clone(), path: self.apps.path(i as u32).to_string(), c: c.clone() })
            .collect()
    }
}

fn finish_csum(meta: &mut PktMeta) {
    if meta.modified && !meta.csum_ok {
        meta.needs_full_csum = true;
    }
}

fn socket_event(a: &Address) -> Option<SocketEvent> {
    let kind = match a.event() {
        wd::EVENT_SOCKET_BIND => SockKind::Bind,
        wd::EVENT_SOCKET_CONNECT => SockKind::Connect,
        wd::EVENT_SOCKET_LISTEN => SockKind::Listen,
        wd::EVENT_SOCKET_ACCEPT => SockKind::Accept,
        wd::EVENT_SOCKET_CLOSE => SockKind::Close,
        _ => return None,
    };
    let e = a.endpoint();
    if e.protocol != PROTO_TCP && e.protocol != PROTO_UDP {
        return None;
    }
    Some(SocketEvent { kind, proto: e.protocol, local_port: e.local_port, remote: Some(e.remote()), pid: e.process_id })
}

// ------------------------------------------------------------------ threads

/// A rate-limited packet waiting in the shaper.
struct QPkt {
    data: Vec<u8>,
    addr: Address,
    key: ShapeKey,
    if_idx: u32,
}

struct ShaperInner {
    shaper: Shaper<ShapeKey, QPkt>,
    handle: Option<Arc<DivertHandle>>,
    stop: bool,
}

struct ShaperShared {
    m: Mutex<ShaperInner>,
    cv: Condvar,
}

#[derive(Default)]
struct Health {
    dead: AtomicBool,
    busy_since_ms: AtomicU64,
    error: Mutex<Option<String>>,
}

struct NetSession {
    handle: Arc<DivertHandle>,
    mode: EngineMode,
    thread: JoinHandle<()>,
    health: Arc<Health>,
}

struct SockSession {
    handle: Arc<DivertHandle>,
    thread: JoinHandle<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    WinDivert,
    Native,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::WinDivert => "windivert",
            Backend::Native => "native",
        }
    }
}

struct DivertFailure {
    code: u32,
    msg: String,
    retry_at: Instant,
}

#[derive(Default)]
struct EngineState {
    net: Option<NetSession>,
    sock: Option<SockSession>,
    pacer: Option<JoinHandle<()>>,
    etw: Option<etw::Session>,
    mode: Option<EngineMode>,
    backend: Option<Backend>,
    divert_failed: Option<DivertFailure>,
    driver_opened: bool,
    driver_version: Option<(u64, u64)>,
    etw_error: Option<(String, Instant)>,
}

/// Snapshot of the engine for `getStatus`.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineStatus {
    pub mode: EngineMode,
    pub backend: Option<Backend>,
    pub driver: DriverState,
    pub driver_error: Option<String>,
    pub capabilities: Capabilities,
    /// WinDivert can be used (DLL loaded, driver not failing).
    pub divert_available: bool,
}

pub struct Engine {
    lib: Option<Arc<Lib>>,
    lib_error: Option<String>,
    pub core: Arc<Mutex<Core>>,
    shaper: Arc<ShaperShared>,
    st: Mutex<EngineState>,
}

fn resolve_pid(pid: u32) -> Option<String> {
    devflow_netsys::process_path(pid)
}

impl Engine {
    /// Load WinDivert from `dir` if present (never fails; see [`EngineStatus`]).
    pub fn new(dir: &Path) -> Engine {
        let (lib, lib_error) = match Lib::load(dir) {
            Ok(l) => (Some(Arc::new(l)), None),
            Err(e) => {
                log::warn!("WinDivert unavailable: {e} — using the native backend (ETW + QoS)");
                (None, Some(e))
            }
        };
        Engine {
            lib,
            lib_error,
            core: Arc::new(Mutex::new(Core::new(resolve_pid))),
            shaper: Arc::new(ShaperShared {
                m: Mutex::new(ShaperInner { shaper: Shaper::default(), handle: None, stop: false }),
                cv: Condvar::new(),
            }),
            st: Mutex::new(EngineState::default()),
        }
    }

    /// Install a new policy (limits take effect immediately).
    pub fn set_policy(&self, p: &EnginePolicy) {
        let limits = self.core.lock().set_policy(p);
        let mut flush = Vec::new();
        let handle = {
            let mut s = self.shaper.m.lock();
            s.shaper.set_limits(&limits, clock_ns(), &mut flush);
            s.handle.clone()
        };
        if let Some(h) = handle {
            send_qpkts(&h, &mut flush, &self.core);
        }
    }

    /// True if WinDivert could be used right now.
    pub fn divert_available(&self) -> bool {
        let st = self.st.lock();
        self.lib.is_some() && st.divert_failed.as_ref().map(|f| Instant::now() >= f.retry_at).unwrap_or(true)
    }

    /// Bring the engine to the wanted state. Called every tick; cheap when
    /// nothing changes. Never panics, never leaves an intercept handle stuck.
    pub fn reconcile(&self, want_monitor: bool, want_intercept: bool) {
        let mut st = self.st.lock();
        self.reap(&mut st);
        if !want_monitor && !want_intercept {
            self.stop_divert(&mut st);
            stop_etw(&mut st);
            st.mode = Some(EngineMode::Off);
            st.backend = None;
            return;
        }
        let divert_ok = self.lib.is_some() && st.divert_failed.as_ref().map(|f| Instant::now() >= f.retry_at).unwrap_or(true);
        if divert_ok {
            let mode = if want_intercept { EngineMode::Intercept } else { EngineMode::Sniff };
            match self.ensure_divert(&mut st, mode) {
                Ok(()) => {
                    if st.divert_failed.take().is_some() {
                        log::info!("WinDivert backend recovered");
                    }
                    stop_etw(&mut st);
                    st.mode = Some(mode);
                    st.backend = Some(Backend::WinDivert);
                    return;
                }
                Err(code) => {
                    let msg = wd::open_error_message(code);
                    let wait = if wd::open_error_is_permanent(code) { DIVERT_RETRY_PERMANENT } else { DIVERT_RETRY };
                    log::error!("WinDivert backend unavailable: {msg} — falling back to the native backend");
                    st.divert_failed = Some(DivertFailure { code, msg, retry_at: Instant::now() + wait });
                    self.stop_divert(&mut st);
                }
            }
        } else {
            self.stop_divert(&mut st);
        }
        // Native backend.
        let etw_alive = st.etw.as_ref().map(|s| s.running()).unwrap_or(false);
        if !etw_alive {
            if let Some(s) = st.etw.take() {
                s.stop();
            }
            let may_try = st.etw_error.as_ref().map(|(_, at)| at.elapsed() >= ETW_RETRY).unwrap_or(true);
            if may_try {
                let core = self.core.clone();
                let sink: etw::Sink = Arc::new(move |evs: &[etw::NetEvent]| {
                    let now = now_ms();
                    let mut c = core.lock();
                    for e in evs {
                        c.account_event(e, now);
                    }
                });
                match etw::Session::start(sink) {
                    Ok(s) => {
                        st.etw = Some(s);
                        st.etw_error = None;
                    }
                    Err(e) => {
                        log::error!("ETW monitor failed: {e}");
                        st.etw_error = Some((e, Instant::now()));
                    }
                }
            }
        }
        st.mode = Some(if st.etw.is_some() { EngineMode::Sniff } else { EngineMode::Off });
        st.backend = Some(Backend::Native);
    }

    /// Flush buffered ETW events + intercept-stall watchdog (1 s tick).
    pub fn housekeeping(&self) {
        let st = self.st.lock();
        if let Some(s) = &st.etw {
            s.flush();
        }
        if let Some(n) = &st.net {
            let busy = n.health.busy_since_ms.load(Ordering::Acquire);
            if n.mode == EngineMode::Intercept && busy != 0 && now_ms().saturating_sub(busy) > STALL_MS {
                log::error!("intercept thread stalled for > {STALL_MS} ms — closing the handle (traffic flows natively)");
                *n.health.error.lock() = Some("packet processing stalled".into());
                n.handle.close();
            }
        }
    }

    pub fn status(&self) -> EngineStatus {
        let st = self.st.lock();
        let failed_now = st.divert_failed.as_ref().filter(|f| Instant::now() < f.retry_at);
        let divert_available = self.lib.is_some() && failed_now.is_none();
        let (driver, driver_error) = match (&self.lib, &st.divert_failed) {
            (None, _) => (DriverState::Missing, self.lib_error.clone()),
            (Some(_), Some(f)) if f.code == wd::ERROR_FILE_NOT_FOUND => (DriverState::Missing, Some(f.msg.clone())),
            (Some(_), Some(f)) => (DriverState::Error, Some(f.msg.clone())),
            (Some(_), None) if st.driver_opened => (DriverState::Ok, None),
            (Some(_), None) => (DriverState::Unknown, None),
        };
        let etw_ok = st.etw_error.is_none();
        let mode = st.mode.unwrap_or(EngineMode::Off);
        let backend = if mode == EngineMode::Off { None } else { st.backend };
        EngineStatus {
            mode,
            backend,
            driver,
            driver_error,
            capabilities: Capabilities {
                monitor: divert_available || etw_ok,
                block: true,
                limit: true,
                route: divert_available,
                adapters: true,
                limit_download: divert_available,
                backend: backend.map(|b| b.as_str().to_string()),
            },
            divert_available,
        }
    }

    pub fn driver_version(&self) -> Option<(u64, u64)> {
        self.st.lock().driver_version
    }

    /// Stop everything gracefully (service stop).
    pub fn stop(&self) {
        let mut st = self.st.lock();
        self.stop_divert(&mut st);
        stop_etw(&mut st);
        st.mode = Some(EngineMode::Off);
        st.backend = None;
    }

    // -------------------------------------------------------------- internals

    fn reap(&self, st: &mut EngineState) {
        let dead = st.net.as_ref().map(|n| n.health.dead.load(Ordering::Acquire)).unwrap_or(false);
        if dead {
            let n = st.net.take().unwrap();
            let err = n.health.error.lock().take();
            n.handle.close();
            let _ = n.thread.join();
            self.detach_shaper(&n.handle);
            if let Some(e) = err {
                st.divert_failed = Some(DivertFailure { code: 0, msg: e, retry_at: Instant::now() + DIVERT_RETRY });
            }
        }
        if st.sock.as_ref().map(|s| s.thread.is_finished()).unwrap_or(false) {
            let s = st.sock.take().unwrap();
            s.handle.close();
            let _ = s.thread.join();
        }
    }

    fn ensure_divert(&self, st: &mut EngineState, mode: EngineMode) -> Result<(), u32> {
        let lib = self.lib.as_ref().ok_or(wd::ERROR_FILE_NOT_FOUND)?;
        if st.net.as_ref().map(|n| n.mode == mode).unwrap_or(false) {
            self.ensure_socket_layer(st, lib);
            return Ok(());
        }
        let flags = if mode == EngineMode::Sniff { wd::FLAG_SNIFF | wd::FLAG_RECV_ONLY } else { 0 };
        let h = DivertHandle::open(lib, NETWORK_FILTER, wd::LAYER_NETWORK, 0, flags)?;
        st.driver_opened = true;
        let _ = h.set_param(wd::PARAM_QUEUE_LENGTH, wd::PARAM_QUEUE_LENGTH_MAX);
        let _ = h.set_param(wd::PARAM_QUEUE_TIME, 4_000);
        let _ = h.set_param(wd::PARAM_QUEUE_SIZE, wd::PARAM_QUEUE_SIZE_MAX / 2);
        if st.driver_version.is_none() {
            if let (Some(a), Some(b)) = (h.get_param(wd::PARAM_VERSION_MAJOR), h.get_param(wd::PARAM_VERSION_MINOR)) {
                log::info!("WinDivert driver {a}.{b} loaded");
                st.driver_version = Some((a, b));
            }
        }
        if mode == EngineMode::Intercept {
            self.shaper.m.lock().handle = Some(h.clone());
            self.ensure_pacer(st);
        }
        let health = Arc::new(Health::default());
        let thread = {
            let (h2, core, shaper, health2) = (h.clone(), self.core.clone(), self.shaper.clone(), health.clone());
            std::thread::Builder::new()
                .name(if mode == EngineMode::Intercept { "netd-intercept".into() } else { "netd-sniff".into() })
                .spawn(move || net_thread(h2, mode, core, shaper, health2))
        };
        let thread = match thread {
            Ok(t) => t,
            Err(e) => {
                log::error!("spawn packet thread: {e}");
                h.close();
                self.detach_shaper(&h);
                return Err(0);
            }
        };
        // New handle is live → retire the previous one (open-before-close).
        if let Some(old) = st.net.take() {
            self.stop_net(old);
        }
        log::info!("engine mode → {mode:?}");
        st.net = Some(NetSession { handle: h, mode, thread, health });
        self.ensure_socket_layer(st, lib);
        Ok(())
    }

    fn ensure_socket_layer(&self, st: &mut EngineState, lib: &Arc<Lib>) {
        if st.sock.is_some() {
            return;
        }
        match DivertHandle::open(lib, SOCKET_FILTER, wd::LAYER_SOCKET, 0, wd::FLAG_SNIFF | wd::FLAG_RECV_ONLY) {
            Ok(h) => {
                let (h2, core) = (h.clone(), self.core.clone());
                match std::thread::Builder::new().name("netd-socket".into()).spawn(move || sock_thread(h2, core)) {
                    Ok(thread) => st.sock = Some(SockSession { handle: h, thread }),
                    Err(e) => log::warn!("spawn socket thread: {e}"),
                }
            }
            // Non-fatal: the OS socket tables still attribute traffic (1 s refresh).
            Err(code) => log::warn!("SOCKET layer unavailable: {}", wd::open_error_message(code)),
        }
    }

    fn ensure_pacer(&self, st: &mut EngineState) {
        if st.pacer.as_ref().map(|t| !t.is_finished()).unwrap_or(false) {
            return;
        }
        self.shaper.m.lock().stop = false;
        let (shaper, core) = (self.shaper.clone(), self.core.clone());
        st.pacer = std::thread::Builder::new().name("netd-pacer".into()).spawn(move || pacer_thread(shaper, core)).ok();
    }

    /// Graceful stop of a network session: stop queueing, drain what the
    /// driver still holds (re-injecting it), flush shaped packets, close.
    fn stop_net(&self, n: NetSession) {
        n.handle.shutdown(wd::SHUTDOWN_RECV);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !n.thread.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if n.mode == EngineMode::Intercept {
            let mut flush = Vec::new();
            {
                let mut s = self.shaper.m.lock();
                if s.handle.as_ref().map(|h| Arc::ptr_eq(h, &n.handle)).unwrap_or(false) {
                    s.shaper.drain_all(&mut flush);
                    s.handle = None;
                }
            }
            send_qpkts(&n.handle, &mut flush, &self.core);
        }
        n.handle.close();
        if n.thread.is_finished() {
            let _ = n.thread.join();
        }
    }

    fn detach_shaper(&self, h: &Arc<DivertHandle>) {
        let mut s = self.shaper.m.lock();
        if s.handle.as_ref().map(|x| Arc::ptr_eq(x, h)).unwrap_or(false) {
            let mut dropped = Vec::new();
            s.shaper.drain_all(&mut dropped);
            s.handle = None;
        }
    }

    fn stop_divert(&self, st: &mut EngineState) {
        if let Some(n) = st.net.take() {
            self.stop_net(n);
            log::info!("WinDivert network handle closed");
        }
        if let Some(s) = st.sock.take() {
            s.handle.shutdown(wd::SHUTDOWN_BOTH);
            let deadline = Instant::now() + Duration::from_secs(1);
            while !s.thread.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            s.handle.close();
            if s.thread.is_finished() {
                let _ = s.thread.join();
            }
        }
        if let Some(p) = st.pacer.take() {
            self.shaper.m.lock().stop = true;
            self.shaper.cv.notify_all();
            let _ = p.join();
        }
    }
}

fn stop_etw(st: &mut EngineState) {
    if let Some(s) = st.etw.take() {
        s.stop();
    }
}

fn net_thread(h: Arc<DivertHandle>, mode: EngineMode, core: Arc<Mutex<Core>>, shaper: Arc<ShaperShared>, health: Arc<Health>) {
    let res = std::panic::catch_unwind(AssertUnwindSafe(|| net_loop(&h, mode, &core, &shaper, &health)));
    let err = match res {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e),
        Err(_) => Some("packet thread panicked".to_string()),
    };
    if let Some(e) = err {
        // Fail open: closing the handle releases every diverted packet path.
        h.close();
        log::error!("{mode:?} loop stopped: {e}");
        let mut slot = health.error.lock();
        if slot.is_none() {
            *slot = Some(e);
        }
    }
    health.busy_since_ms.store(0, Ordering::Release);
    health.dead.store(true, Ordering::Release);
}

fn net_loop(h: &Arc<DivertHandle>, mode: EngineMode, core: &Mutex<Core>, shaper: &ShaperShared, health: &Health) -> Result<(), String> {
    let mut buf = vec![0u8; BATCH * wd::MTU_MAX];
    let mut addrs = vec![Address::default(); BATCH];
    let mut spans = Vec::with_capacity(BATCH);
    let mut out_buf: Vec<u8> = Vec::with_capacity(BATCH * 1600);
    let mut out_addrs: Vec<Address> = Vec::with_capacity(BATCH);
    let mut verdicts = Vec::with_capacity(BATCH);
    let intercept = mode == EngineMode::Intercept;
    loop {
        let (bytes, n) = match h.recv_batch(&mut buf, &mut addrs) {
            Ok(x) => x,
            Err(wd::ERROR_NO_DATA) => return Ok(()), // shut down and drained
            Err(_) if h.is_closed() => return Ok(()),
            Err(wd::ERROR_INSUFFICIENT_BUFFER) => continue,
            Err(e) => return Err(format!("WinDivertRecvEx failed (error {e})")),
        };
        if n == 0 {
            continue;
        }
        health.busy_since_ms.store(now_ms(), Ordering::Release);
        let data = &mut buf[..bytes];
        if !packet::split_batch(data, n, &mut spans) {
            if intercept {
                // Unparseable batch: give it back exactly as the driver produced it.
                h.send_batch(data, &addrs[..n]).map_err(|e| format!("re-inject unparsed batch failed (error {e})"))?;
            }
            health.busy_since_ms.store(0, Ordering::Release);
            continue;
        }
        let now = now_ms();
        verdicts.clear();
        {
            let mut c = core.lock();
            for (i, &(off, len)) in spans.iter().enumerate() {
                let pkt = &mut data[off..off + len];
                let mut meta = PktMeta::from_addr(&addrs[i]);
                let v = c.process(pkt, &mut meta, now, intercept);
                if intercept {
                    meta.apply(&mut addrs[i]);
                    if meta.needs_full_csum && !h.lib().calc_checksums(pkt, &mut addrs[i]) {
                        packet::recalc_checksums(pkt);
                        addrs[i].set_checksums_valid(true, true, true);
                    }
                }
                verdicts.push((v, meta.count_if));
            }
        }
        if !intercept {
            health.busy_since_ms.store(0, Ordering::Release);
            continue;
        }
        if verdicts.iter().all(|(v, _)| *v == Verdict::Pass) {
            send_all(h, data, &addrs[..n])?;
        } else {
            out_buf.clear();
            out_addrs.clear();
            let mut shaped_sent: Vec<(ShapeKey, u32, usize)> = Vec::new();
            let mut queued_any = false;
            {
                let now_ns = clock_ns();
                let mut s = shaper.m.lock();
                for (i, &(off, len)) in spans.iter().enumerate() {
                    match verdicts[i].0 {
                        Verdict::Pass => {
                            out_buf.extend_from_slice(&data[off..off + len]);
                            out_addrs.push(addrs[i]);
                        }
                        Verdict::Queue(key) => {
                            let item = QPkt { data: data[off..off + len].to_vec(), addr: addrs[i], key, if_idx: verdicts[i].1 };
                            match s.shaper.admit(&key, len, item, now_ns) {
                                Admit::Send(item) => {
                                    out_buf.extend_from_slice(&item.data);
                                    out_addrs.push(item.addr);
                                    shaped_sent.push((key, item.if_idx, len));
                                }
                                Admit::Queued => queued_any = true,
                                Admit::Dropped(_) => {}
                            }
                        }
                    }
                }
            }
            if queued_any {
                shaper.cv.notify_one();
            }
            if !shaped_sent.is_empty() {
                let mut c = core.lock();
                for (key, if_idx, len) in shaped_sent {
                    c.count(key.0, key.1 == Dir::Up, if_idx, len, now);
                }
            }
            send_all(h, &out_buf, &out_addrs)?;
        }
        health.busy_since_ms.store(0, Ordering::Release);
    }
}

/// Send a contiguous batch; on failure retry packet by packet so one bad
/// packet cannot stall the flow. Errors only if nothing could be sent.
fn send_all(h: &DivertHandle, buf: &[u8], addrs: &[Address]) -> Result<(), String> {
    if addrs.is_empty() {
        return Ok(());
    }
    let first_err = match h.send_batch(buf, addrs) {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    if h.is_closed() {
        return Err("handle closed".into());
    }
    let mut off = 0;
    let mut sent = 0;
    let mut last = first_err;
    for a in addrs {
        let Some(len) = packet::ip_packet_len(&buf[off..]).filter(|l| off + l <= buf.len()) else { break };
        match h.send_batch(&buf[off..off + len], std::slice::from_ref(a)) {
            Ok(_) => sent += 1,
            Err(e) => last = e,
        }
        off += len;
    }
    if sent == 0 && last != wd::ERROR_HOST_UNREACHABLE {
        return Err(format!("WinDivertSendEx failed (error {last})"));
    }
    Ok(())
}

/// Send shaper output in chunks of ≤ BATCH_MAX and account it.
fn send_qpkts(h: &DivertHandle, items: &mut Vec<QPkt>, core: &Mutex<Core>) {
    if items.is_empty() {
        return;
    }
    let now = now_ms();
    {
        let mut c = core.lock();
        for it in items.iter() {
            c.count(it.key.0, it.key.1 == Dir::Up, it.if_idx, it.data.len(), now);
        }
    }
    let mut buf = Vec::new();
    let mut addrs = Vec::new();
    for chunk in items.chunks(wd::BATCH_MAX) {
        buf.clear();
        addrs.clear();
        for it in chunk {
            buf.extend_from_slice(&it.data);
            addrs.push(it.addr);
        }
        if let Err(e) = send_all(h, &buf, &addrs) {
            log::debug!("shaped send failed: {e}");
        }
    }
    items.clear();
}

fn pacer_thread(shaper: Arc<ShaperShared>, core: Arc<Mutex<Core>>) {
    let mut out: Vec<QPkt> = Vec::new();
    loop {
        let handle = {
            let mut s = shaper.m.lock();
            if s.stop {
                return;
            }
            if s.shaper.queued_packets() == 0 {
                shaper.cv.wait_for(&mut s, Duration::from_millis(200));
                continue;
            }
            s.shaper.release_all(clock_ns(), &mut out);
            if s.handle.is_none() {
                // Intercept handle gone: queued packets cannot be re-injected.
                s.shaper.drain_all(&mut out);
                out.clear();
            }
            s.handle.clone()
        };
        if let Some(h) = handle {
            send_qpkts(&h, &mut out, &core);
        }
        // std::thread::sleep uses a high-resolution waitable timer on
        // Windows 10 1803+, so this is a ~1 ms pacing tick.
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn sock_thread(h: Arc<DivertHandle>, core: Arc<Mutex<Core>>) {
    let mut addrs = vec![Address::default(); BATCH];
    loop {
        match h.recv_batch(&mut [], &mut addrs) {
            Ok((_, n)) => {
                let now = now_ms();
                let mut c = core.lock();
                for a in &addrs[..n] {
                    if let Some(ev) = socket_event(a) {
                        c.ports.on_event(&ev, now);
                    }
                }
            }
            Err(e) => {
                if !h.is_closed() && e != wd::ERROR_NO_DATA {
                    log::warn!("SOCKET layer receive failed (error {e}); relying on socket tables");
                }
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::tests::{ipv4, tcp_segment, udp_segment};
    use crate::packet::{checksums_valid, parse, TCP_ACK, TCP_FIN, TCP_SYN};

    const STEAM: &str = r"c:\steam\steam.exe";

    fn resolver(pid: u32) -> Option<String> {
        match pid {
            100 => Some(r"C:\Steam\steam.exe".into()),
            200 => Some(r"C:\Other\other.exe".into()),
            _ => None,
        }
    }

    fn core_with_route() -> Core {
        let mut c = Core::new(resolver);
        let mut p = EnginePolicy::default();
        p.local_ifs.insert("192.168.1.10".parse().unwrap(), 7); // Wi-Fi (default route)
        p.local_ifs.insert("10.0.0.5".parse().unwrap(), 12); // Ethernet (pinned)
        p.apps.insert(
            STEAM.into(),
            AppRule {
                route: Some(RouteTarget { adapter_id: "{ETH}".into(), if_v4: 12, ip_v4: Some("10.0.0.5".parse().unwrap()), mtu: Some(1400), ..Default::default() }),
                ..Default::default()
            },
        );
        assert!(p.needs_intercept());
        let limits = c.set_policy(&p);
        assert!(limits.is_empty());
        c
    }

    fn out_meta(if_idx: u32) -> PktMeta {
        PktMeta { outbound: true, if_idx, ip_ok: true, tcp_ok: true, udp_ok: true, ..Default::default() }
    }

    fn in_meta(if_idx: u32) -> PktMeta {
        PktMeta { outbound: false, if_idx, ip_ok: true, tcp_ok: true, udp_ok: true, ..Default::default() }
    }

    #[test]
    fn tcp_flow_is_source_natted_both_ways() {
        let mut c = core_with_route();
        c.ports.on_event(&SocketEvent { kind: SockKind::Connect, proto: 6, local_port: 50000, remote: None, pid: 100 }, 0);
        // Outbound SYN on Wi-Fi → rewritten to the Ethernet address, interface 12, MSS clamped.
        let mut syn = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50000, 443, TCP_SYN, &[2, 4, 0x05, 0xB4], &[]));
        let mut m = out_meta(7);
        assert_eq!(c.process(&mut syn, &mut m, 1_000, true), Verdict::Pass);
        let p = parse(&syn).unwrap();
        assert_eq!(p.src, "10.0.0.5".parse::<IpAddr>().unwrap());
        assert!(m.modified && !m.needs_full_csum);
        assert_eq!(m.if_idx, 12);
        assert_eq!(&syn[40 + 2..40 + 4], &1360u16.to_be_bytes(), "MSS clamped to MTU 1400 - 40");
        assert!(checksums_valid(&syn));
        assert_eq!(c.nat.len(), 1);
        // Inbound SYN-ACK to the NAT address → destination restored, re-injected on Wi-Fi (7).
        let mut synack = ipv4([1, 2, 3, 4], [10, 0, 0, 5], 6, tcp_segment(443, 50000, TCP_SYN | TCP_ACK, &[], &[]));
        let mut m = in_meta(12);
        c.process(&mut synack, &mut m, 1_010, true);
        assert_eq!(parse(&synack).unwrap().dst, "192.168.1.10".parse::<IpAddr>().unwrap());
        assert_eq!(m.if_idx, 7);
        assert_eq!(m.count_if, 12, "bytes are attributed to the adapter that carried them");
        assert!(checksums_valid(&synack));
        // Later outbound data of the same flow keeps being rewritten.
        let mut data = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50000, 443, TCP_ACK, &[], b"payload"));
        let mut m = out_meta(7);
        c.process(&mut data, &mut m, 1_020, true);
        assert_eq!(parse(&data).unwrap().src, "10.0.0.5".parse::<IpAddr>().unwrap());
        // Everything counted for Steam on interface 12.
        let steam = c.apps.get(STEAM).unwrap();
        let ctr = &c.counters[steam as usize];
        assert_eq!(ctr.up, (syn.len() + data.len()) as u64);
        assert_eq!(ctr.down, synack.len() as u64);
        assert!(ctr.by_if.contains_key(&12) && !ctr.by_if.contains_key(&7));
        // FIN both ways → entry lingers, then expires.
        let mut fin = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50000, 443, TCP_FIN | TCP_ACK, &[], &[]));
        c.process(&mut fin, &mut out_meta(7), 2_000, true);
        let mut fin2 = ipv4([1, 2, 3, 4], [10, 0, 0, 5], 6, tcp_segment(443, 50000, TCP_FIN | TCP_ACK, &[], &[]));
        c.process(&mut fin2, &mut in_meta(12), 2_001, true);
        c.sweep(2_001 + crate::nat::TCP_LINGER_MS);
        assert!(c.nat.is_empty());
    }

    #[test]
    fn existing_flows_and_unpinned_apps_are_untouched() {
        let mut c = core_with_route();
        c.ports.on_event(&SocketEvent { kind: SockKind::Connect, proto: 6, local_port: 50001, remote: None, pid: 100 }, 0);
        c.ports.on_event(&SocketEvent { kind: SockKind::Connect, proto: 6, local_port: 50002, remote: None, pid: 200 }, 0);
        // Mid-connection packet of the pinned app (flow predates the pin).
        let mut ack = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50001, 443, TCP_ACK, &[], b"x"));
        let orig = ack.clone();
        let mut m = out_meta(7);
        c.process(&mut ack, &mut m, 0, true);
        assert_eq!(ack, orig);
        assert!(!m.modified);
        // New flow of another app.
        let mut syn = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50002, 443, TCP_SYN, &[], &[]));
        let orig = syn.clone();
        c.process(&mut syn, &mut out_meta(7), 0, true);
        assert_eq!(syn, orig);
        // Already on the pinned adapter → no NAT.
        let mut syn = ipv4([10, 0, 0, 5], [1, 2, 3, 4], 6, tcp_segment(50001, 80, TCP_SYN, &[], &[]));
        c.process(&mut syn, &mut out_meta(12), 0, true);
        assert!(c.nat.is_empty());
        // Sniff mode never modifies anything.
        let mut syn = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50001, 8443, TCP_SYN, &[], &[]));
        let orig = syn.clone();
        c.process(&mut syn, &mut out_meta(7), 0, false);
        assert_eq!(syn, orig);
    }

    #[test]
    fn udp_new_flow_detection_and_full_checksum_fallback() {
        let mut c = core_with_route();
        c.ports.on_event(&SocketEvent { kind: SockKind::Bind, proto: 17, local_port: 6000, remote: None, pid: 100 }, 0);
        // A flow first seen before the policy existed (sniffed) stays put …
        let mut c2 = Core::new(resolver);
        c2.ports.on_event(&SocketEvent { kind: SockKind::Bind, proto: 17, local_port: 6000, remote: None, pid: 100 }, 0);
        let mut pkt = ipv4([192, 168, 1, 10], [8, 8, 8, 8], 17, udp_segment(6000, 443, b"q"));
        c2.process(&mut pkt.clone(), &mut out_meta(7), 0, false);
        // … but in a core that has never seen it, the first datagram is "new" and gets NAT'd.
        let mut m = PktMeta { outbound: true, if_idx: 7, ..Default::default() }; // checksums NOT valid (offload)
        c.process(&mut pkt, &mut m, 0, true);
        assert_eq!(parse(&pkt).unwrap().src, "10.0.0.5".parse::<IpAddr>().unwrap());
        assert!(m.needs_full_csum, "offloaded checksum → full recompute requested");
        // A second datagram of the same tuple follows the existing mapping.
        let mut pkt2 = ipv4([192, 168, 1, 10], [8, 8, 8, 8], 17, udp_segment(6000, 443, b"q2"));
        c.process(&mut pkt2, &mut out_meta(7), 10, true);
        assert_eq!(parse(&pkt2).unwrap().src, "10.0.0.5".parse::<IpAddr>().unwrap());
        assert_eq!(c.nat.len(), 1);
    }

    #[test]
    fn limits_queue_and_unresolved_bytes_are_attributed_later() {
        let mut c = Core::new(resolver);
        let mut p = EnginePolicy::default();
        p.apps.insert(STEAM.into(), AppRule { limit_down: Some(1_000_000), ..Default::default() });
        let limits = c.set_policy(&p);
        let steam = c.apps.get(STEAM).unwrap();
        assert_eq!(limits.get(&(steam, Dir::Down)), Some(&1_000_000));
        c.ports.on_event(&SocketEvent { kind: SockKind::Connect, proto: 6, local_port: 50010, remote: None, pid: 100 }, 0);
        let mut pkt = ipv4([1, 2, 3, 4], [192, 168, 1, 10], 6, tcp_segment(443, 50010, TCP_ACK, &[], b"data"));
        assert_eq!(c.process(&mut pkt, &mut in_meta(7), 0, true), Verdict::Queue((steam, Dir::Down)));
        assert_eq!(c.counters.get(steam as usize).map(|x| x.down).unwrap_or(0), 0, "queued bytes count on release");
        // Upload is not limited.
        let mut up = ipv4([192, 168, 1, 10], [1, 2, 3, 4], 6, tcp_segment(50010, 443, TCP_ACK, &[], b"data"));
        assert_eq!(c.process(&mut up, &mut out_meta(7), 0, true), Verdict::Pass);
        // Unknown owner → parked, resolved once the socket tables know the port.
        let mut unk = ipv4([1, 2, 3, 4], [192, 168, 1, 10], 17, udp_segment(53, 7777, b"r"));
        c.process(&mut unk, &mut in_meta(7), 0, true);
        assert_eq!(c.unresolved.len(), 1);
        c.ports.set_fallback(vec![(17u8, 7777u16, None, 200u32)]);
        c.resolve_unresolved(100);
        assert!(c.unresolved.is_empty());
        let other = c.apps.get(r"c:\other\other.exe").unwrap();
        assert_eq!(c.counters[other as usize].down, unk.len() as u64);
        // Never-resolvable bytes end up as "system" after a while.
        let mut unk2 = ipv4([1, 2, 3, 4], [192, 168, 1, 10], 17, udp_segment(53, 9999, b"r"));
        c.process(&mut unk2, &mut in_meta(7), 0, true);
        c.resolve_unresolved(UNRESOLVED_MAX_AGE_MS);
        assert_eq!(c.counters[SYSTEM_SLOT as usize].down, unk2.len() as u64);
    }

    #[test]
    fn etw_events_are_attributed_by_pid_and_local_address() {
        let mut c = Core::new(resolver);
        let mut p = EnginePolicy::default();
        p.local_ifs.insert("192.168.1.10".parse().unwrap(), 7);
        c.set_policy(&p);
        // Receive event reported with the local address in daddr — still attributed to IfIdx 7.
        let ev = etw::NetEvent { pid: 100, size: 1000, outbound: false, proto: 6, saddr: "1.2.3.4:443".parse().unwrap(), daddr: "192.168.1.10:50000".parse().unwrap() };
        c.account_event(&ev, 5);
        let ev2 = etw::NetEvent { pid: 100, size: 10, outbound: true, proto: 6, saddr: "192.168.1.10:50000".parse().unwrap(), daddr: "1.2.3.4:443".parse().unwrap() };
        c.account_event(&ev2, 6);
        // Loopback is ignored.
        let lo = etw::NetEvent { pid: 100, size: 99, outbound: true, proto: 6, saddr: "127.0.0.1:1".parse().unwrap(), daddr: "127.0.0.1:2".parse().unwrap() };
        c.account_event(&lo, 7);
        let steam = c.apps.get(STEAM).unwrap();
        let ctr = &c.counters[steam as usize];
        assert_eq!((ctr.down, ctr.up), (1000, 10));
        assert_eq!(ctr.by_if.get(&7).map(|e| (e.0, e.1)), Some((1000, 10)));
        let views = c.counters();
        assert!(views.iter().any(|v| &*v.id == STEAM && v.path == r"C:\Steam\steam.exe"));
    }
}
