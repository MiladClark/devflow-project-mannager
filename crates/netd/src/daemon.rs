//! The controller: owns config, engine, rules and enforcement; runs the 1 s
//! tick; answers pipe calls; builds snapshots.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv6Addr};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{Datelike, NaiveDate, Timelike};
use devflow_netproto::{
    normalize_app_id, ActiveRule, AdapterStatus, AdapterTraffic, Call, EffectivePolicy, InternetState, NetAppUsage, NetConfig, NetRule,
    RuleTrigger, ServiceSnapshot, ServiceStatus, UsageScope, PROTOCOL_VERSION,
};
use devflow_netsys::{AdapterInfo, Proto};
use parking_lot::{Condvar, Mutex, RwLock};
use serde_json::{json, Value};

use crate::config;
use crate::enforce::{Desired, Enforcer, QosDesired};
use crate::engine::{now_ms, AppRule, Engine, EnginePolicy, RouteTarget};
use crate::flows::SYSTEM_ID;
use crate::priority::{self, AppSample, Headroom};
use crate::rules::{self, guid_key, AdapterView, Inputs, RuleEngine, RuleStatus, WILDCARD};
use crate::usage::UsageStore;
use crate::VERSION;

const TICK: Duration = Duration::from_secs(1);
const ADAPTER_REFRESH: Duration = Duration::from_secs(5);
const USAGE_SAVE: Duration = Duration::from_secs(60);
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// An app's adapter list shows interfaces used within this window.
const ADAPTER_RECENT_MS: u64 = 5_000;
/// Forget idle, non-running apps without a policy after this long.
const KNOWN_TTL_MS: u64 = 3_600_000;

/// (down, up, per-interface (down, up, last ms)) since the engine started.
type AppTotals = (u64, u64, HashMap<u32, (u64, u64, u64)>);

#[derive(Debug, Clone, Copy)]
struct Probe {
    state: InternetState,
}

#[derive(Debug, Clone)]
struct Known {
    path: String,
    last_ms: u64,
}

#[derive(Default)]
struct Conns {
    established: u32,
    remotes: HashSet<IpAddr>,
}

struct Inner {
    rules: RuleEngine,
    rule_status: Vec<RuleStatus>,
    usage: UsageStore,
    usage_saved: Instant,
    today: NaiveDate,
    adapters: Vec<AdapterInfo>,
    adapters_at: Option<Instant>,
    if_prev: HashMap<u32, (u64, u64)>,
    adapter_rates: HashMap<String, (f64, f64)>,
    app_prev: HashMap<String, (u64, u64)>,
    app_if_prev: HashMap<(String, u32), (u64, u64)>,
    app_rates: HashMap<String, (f64, f64)>,
    app_totals: HashMap<String, AppTotals>,
    last_tick: Option<Instant>,
    app_pids: HashMap<String, Vec<u32>>,
    app_paths: HashMap<String, String>,
    conns: HashMap<u32, Conns>,
    names: HashMap<String, String>,
    known: HashMap<String, Known>,
    effective: HashMap<String, EffectivePolicy>,
    last_adapter: HashMap<String, Option<String>>,
    first_eval: bool,
    last_posted: Option<Desired>,
    last_probe: Option<Instant>,
    list_error_logged: bool,
    headroom: Headroom,
    contended: Vec<String>,
}

pub struct Daemon {
    started: Instant,
    pub engine: Engine,
    enforcer: Enforcer,
    cfg: RwLock<Arc<NetConfig>>,
    inner: Mutex<Inner>,
    snapshot: RwLock<Arc<ServiceSnapshot>>,
    status: RwLock<ServiceStatus>,
    status_seq: AtomicU64,
    probes: Arc<Mutex<HashMap<String, Probe>>>,
    probe_busy: Arc<AtomicBool>,
    subscribers: AtomicUsize,
    wake: (Mutex<bool>, Condvar),
    stop: AtomicBool,
    tick_thread: Mutex<Option<JoinHandle<()>>>,
    self_app: String,
}

fn is_global_v6(ip: &Ipv6Addr) -> bool {
    ip.segments()[0] & 0xE000 == 0x2000
}

fn adapter_status(a: &AdapterInfo) -> AdapterStatus {
    if !a.admin_enabled {
        AdapterStatus::Disabled
    } else if a.oper_up {
        AdapterStatus::Up
    } else {
        AdapterStatus::Down
    }
}

/// Route target for a pin: IPv4 when it has an address + gateway; IPv6 only
/// with a global address + IPv6 gateway (otherwise IPv6 flows are left alone).
pub fn route_target(a: &AdapterInfo) -> Option<RouteTarget> {
    let ip_v4 = a.primary_ipv4().filter(|_| a.index != 0 && !a.gateways_v4.is_empty());
    let v6_idx = if a.ipv6_index != 0 { a.ipv6_index } else { a.index };
    let ip_v6 = a.ipv6.iter().copied().find(is_global_v6).filter(|_| v6_idx != 0 && !a.gateways_v6.is_empty());
    if ip_v4.is_none() && ip_v6.is_none() {
        return None;
    }
    Some(RouteTarget { adapter_id: a.id.clone(), if_v4: a.index, ip_v4, if_v6: v6_idx, ip_v6, mtu: a.mtu })
}

fn rules_need_app_stats(cfg: &NetConfig) -> bool {
    cfg.rules.iter().filter(|r| r.enabled).flat_map(|r| r.triggers.iter()).any(|t| {
        matches!(t, RuleTrigger::AppActivity { .. } | RuleTrigger::DataUsage { scope: UsageScope::App, .. })
    })
}

fn exe_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Daemon {
    pub fn start() -> Arc<Daemon> {
        let cfg = config::load(&crate::paths::config_path());
        let today = chrono::Local::now().date_naive();
        let mut usage = UsageStore::load(&crate::paths::usage_path());
        usage.prune(today);
        usage.set_today(today);
        let self_app = std::env::current_exe().map(|p| normalize_app_id(&p.to_string_lossy())).unwrap_or_default();
        let engine = Engine::new(&crate::paths::exe_dir());
        let st = engine.status();
        let d = Arc::new(Daemon {
            started: Instant::now(),
            engine,
            enforcer: Enforcer::start(),
            cfg: RwLock::new(Arc::new(cfg)),
            inner: Mutex::new(Inner {
                rules: RuleEngine::default(),
                rule_status: Vec::new(),
                usage,
                usage_saved: Instant::now(),
                today,
                adapters: Vec::new(),
                adapters_at: None,
                if_prev: HashMap::new(),
                adapter_rates: HashMap::new(),
                app_prev: HashMap::new(),
                app_if_prev: HashMap::new(),
                app_rates: HashMap::new(),
                app_totals: HashMap::new(),
                last_tick: None,
                app_pids: HashMap::new(),
                app_paths: HashMap::new(),
                conns: HashMap::new(),
                names: HashMap::new(),
                known: HashMap::new(),
                effective: HashMap::new(),
                last_adapter: HashMap::new(),
                first_eval: true,
                last_posted: None,
                last_probe: None,
                list_error_logged: false,
                headroom: Headroom::default(),
                contended: Vec::new(),
            }),
            snapshot: RwLock::new(Arc::new(ServiceSnapshot::default())),
            status: RwLock::new(ServiceStatus {
                version: VERSION.into(),
                protocol: PROTOCOL_VERSION,
                driver: st.driver,
                driver_error: st.driver_error,
                engine_mode: st.mode,
                uptime_secs: 0,
                config_rev: 0,
                capabilities: st.capabilities,
            }),
            status_seq: AtomicU64::new(1),
            probes: Arc::default(),
            probe_busy: Arc::default(),
            subscribers: AtomicUsize::new(0),
            wake: (Mutex::new(false), Condvar::new()),
            stop: AtomicBool::new(false),
            tick_thread: Mutex::new(None),
            self_app,
        });
        let d2 = d.clone();
        let t = std::thread::Builder::new().name("netd-tick".into()).spawn(move || d2.tick_loop()).expect("spawn tick thread");
        *d.tick_thread.lock() = Some(t);
        log::info!("devflow-netd {VERSION} started");
        d
    }

    fn tick_loop(self: Arc<Self>) {
        while !self.stop.load(Ordering::Acquire) {
            let started = Instant::now();
            if let Err(p) = std::panic::catch_unwind(AssertUnwindSafe(|| self.tick())) {
                let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
                log::error!("tick panicked: {msg}");
            }
            let (m, cv) = &self.wake;
            let mut woken = m.lock();
            if !*woken {
                let left = TICK.saturating_sub(started.elapsed());
                cv.wait_for(&mut woken, left);
            }
            *woken = false;
        }
    }

    /// Re-evaluate now (config change, subscription change, adapter change).
    pub fn wake(&self) {
        let (m, cv) = &self.wake;
        *m.lock() = true;
        cv.notify_all();
    }

    fn tick(&self) {
        let now = Instant::now();
        let now_ms = now_ms();
        let local = chrono::Local::now();
        let today = local.date_naive();
        let cfg = self.cfg.read().clone();
        let mut guard = self.inner.lock();
        let inner = &mut *guard;
        let dt = inner.last_tick.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(1.0).max(0.2);
        inner.last_tick = Some(now);
        if inner.today != today {
            inner.usage.prune(today);
            inner.today = today;
        }
        inner.usage.set_today(today);

        // 1. Adapters + counters.
        if inner.adapters_at.map(|t| t.elapsed() >= ADAPTER_REFRESH).unwrap_or(true) {
            match devflow_netsys::list_adapters() {
                Ok(l) => {
                    inner.adapters = l;
                    inner.list_error_logged = false;
                }
                Err(e) => {
                    if !inner.list_error_logged {
                        log::warn!("list_adapters: {e}");
                        inner.list_error_logged = true;
                    }
                }
            }
            inner.adapters_at = Some(now);
        }
        let mut idx_guid: HashMap<u32, String> = HashMap::new();
        let mut local_ifs: HashMap<IpAddr, u32> = HashMap::new();
        for a in &inner.adapters {
            if a.index != 0 {
                idx_guid.insert(a.index, guid_key(&a.id));
            }
            if a.ipv6_index != 0 {
                idx_guid.entry(a.ipv6_index).or_insert_with(|| guid_key(&a.id));
            }
            for ip in &a.ipv4 {
                local_ifs.insert(IpAddr::V4(*ip), a.index);
            }
            let v6i = if a.ipv6_index != 0 { a.ipv6_index } else { a.index };
            for ip in &a.ipv6 {
                local_ifs.insert(IpAddr::V6(*ip), v6i);
            }
        }
        let counters = devflow_netsys::interface_counters();
        inner.adapter_rates.clear();
        for (idx, &(rx, tx)) in &counters {
            let Some(guid) = idx_guid.get(idx) else { continue };
            if let Some(&(prx, ptx)) = inner.if_prev.get(idx) {
                let (drx, dtx) = (rx.saturating_sub(prx), tx.saturating_sub(ptx));
                inner.adapter_rates.insert(guid.clone(), (drx as f64 / dt, dtx as f64 / dt));
                inner.usage.add_adapter(today, guid, drx, dtx);
            }
        }
        inner.if_prev = counters;

        // 2. Processes and sockets.
        let procs = devflow_netsys::process_paths();
        inner.app_pids.clear();
        let mut running: HashSet<String> = HashSet::new();
        for (pid, path) in &procs {
            let id = normalize_app_id(path);
            running.insert(exe_name(path).to_lowercase());
            running.insert(id.clone());
            inner.app_paths.entry(id.clone()).or_insert_with(|| path.clone());
            inner.app_pids.entry(id).or_default().push(*pid);
        }
        let tcp = devflow_netsys::tcp_table();
        let udp = devflow_netsys::udp_table();
        inner.conns.clear();
        for s in &tcp {
            if s.state == Some(5) {
                if let Some(r) = s.remote {
                    if !r.ip().is_loopback() {
                        let c = inner.conns.entry(s.pid).or_default();
                        c.established += 1;
                        c.remotes.insert(r.ip());
                    }
                }
            }
        }
        let proto_num = |p: Proto| if p == Proto::Tcp { 6u8 } else { 17u8 };
        let fallback: Vec<(u8, u16, Option<std::net::SocketAddr>, u32)> =
            tcp.iter().chain(udp.iter()).map(|s| (proto_num(s.proto), s.local.port(), s.remote, s.pid)).collect();

        // 3. Engine bookkeeping + counters.
        let (views, nat_active) = {
            let mut c = self.engine.core.lock();
            let core = &mut *c;
            core.procs.replace(&procs, &mut core.apps);
            core.ports.set_fallback(fallback);
            core.local_ifs = local_ifs.clone();
            core.sweep(now_ms);
            (core.counters(), !core.nat.is_empty())
        };
        inner.app_rates.clear();
        for v in &views {
            let id = v.id.to_string();
            let prev = inner.app_prev.get(&id).copied().unwrap_or((0, 0));
            let (dd, du) = (v.c.down.saturating_sub(prev.0), v.c.up.saturating_sub(prev.1));
            inner.app_rates.insert(id.clone(), (dd as f64 / dt, du as f64 / dt));
            inner.app_prev.insert(id.clone(), (v.c.down, v.c.up));
            for (&ifx, &(d, u, _)) in &v.c.by_if {
                let key = (id.clone(), ifx);
                let p = inner.app_if_prev.get(&key).copied().unwrap_or((0, 0));
                let (ddn, dup) = (d.saturating_sub(p.0), u.saturating_sub(p.1));
                if ddn > 0 || dup > 0 {
                    inner.usage.add_app(today, &id, idx_guid.get(&ifx).map(|s| s.as_str()), ddn, dup);
                }
                inner.app_if_prev.insert(key, (d, u));
            }
            inner.app_totals.insert(id.clone(), (v.c.down, v.c.up, v.c.by_if.clone()));
            if id != SYSTEM_ID {
                let path = if v.path.is_empty() { inner.app_paths.get(&id).cloned().unwrap_or_else(|| id.clone()) } else { v.path.clone() };
                inner.known.insert(id, Known { path, last_ms: v.c.last_ms });
            }
        }
        // Apps with open connections count as "seen" too (stats may be off).
        for (id, pids) in &inner.app_pids {
            if pids.iter().any(|p| inner.conns.contains_key(p)) && !inner.known.contains_key(id) {
                let path = inner.app_paths.get(id).cloned().unwrap_or_else(|| id.clone());
                inner.known.insert(id.clone(), Known { path, last_ms: now_ms });
            }
        }
        let policy_ids: HashSet<String> = cfg.policies.iter().map(|p| p.app_id.clone()).collect();
        let app_pids = &inner.app_pids;
        inner.known.retain(|id, k| policy_ids.contains(id) || app_pids.contains_key(id) || now_ms.saturating_sub(k.last_ms) < KNOWN_TTL_MS);
        inner.app_paths.retain(|id, _| app_pids.contains_key(id) || policy_ids.contains(id));

        // 4. Internet probes + adapter views.
        self.maybe_probe(&cfg, inner, now);
        let probes = self.probes.lock().clone();
        let mut aviews: HashMap<String, AdapterView> = HashMap::new();
        for a in &inner.adapters {
            let up = a.oper_up && a.admin_enabled;
            let internet = if !up { InternetState::None } else { probes.get(&guid_key(&a.id)).map(|p| p.state).unwrap_or(InternetState::Unknown) };
            aviews.insert(
                guid_key(&a.id),
                AdapterView {
                    up,
                    has_gateway: !a.gateways_v4.is_empty() || !a.gateways_v6.is_empty(),
                    routable: route_target(a).is_some(),
                    internet,
                },
            );
        }

        // 5. Rules.
        let known_list: Vec<String> = inner.known.keys().cloned().collect();
        let status = inner.rules.evaluate(
            &cfg.rules,
            &Inputs {
                now_ms,
                weekday: local.weekday().num_days_from_sunday() as u8,
                minute_of_day: local.hour() * 60 + local.minute(),
                app_rates: &inner.app_rates,
                running: &running,
                adapters: &aviews,
                usage: &inner.usage,
                known_apps: &known_list,
            },
        );

        // 6. Effective policies.
        let by_id: HashMap<&str, &NetRule> = cfg.rules.iter().map(|r| (r.id.as_str(), r)).collect();
        let mut active_for: HashMap<String, Vec<&NetRule>> = HashMap::new();
        let mut wildcard: Vec<&NetRule> = Vec::new();
        for s in status.iter().filter(|s| s.active) {
            let Some(r) = by_id.get(s.id.as_str()) else { continue };
            for k in &s.keys {
                if k == WILDCARD {
                    wildcard.push(r);
                } else {
                    active_for.entry(k.clone()).or_default().push(r);
                }
            }
        }
        let mut targets: HashSet<String> = policy_ids.clone();
        targets.extend(active_for.keys().cloned());
        if !wildcard.is_empty() {
            targets.extend(inner.known.keys().cloned());
        }
        targets.remove(SYSTEM_ID);
        let divert = self.engine.divert_available();
        let mut effective: HashMap<String, EffectivePolicy> = HashMap::new();
        for app in &targets {
            let base = cfg.policies.iter().find(|p| &p.app_id == app);
            let mut act: Vec<&NetRule> = active_for.get(app).cloned().unwrap_or_default();
            act.extend(wildcard.iter().copied());
            rules::sort_rules(&mut act);
            act.dedup_by(|a, b| a.id == b.id);
            if let Some(mut e) = rules::compose(base, &act, &aviews) {
                if !divert && (e.limit_down.is_some() || e.adapter_id.is_some()) {
                    // Native backend: no download shaping, no per-app routing.
                    e.limit_down = None;
                    e.adapter_id = None;
                    e.source.push("unsupported".into());
                }
                effective.insert(app.clone(), e);
            }
        }

        // 6b. Bandwidth priority: while a HIGH app is busy, LOW apps share 30 %
        // of the line (stricter than user limits wins; upload only when native).
        let samples: Vec<AppSample> = cfg
            .policies
            .iter()
            .filter(|p| p.priority != devflow_netproto::Priority::Normal && !p.blocked)
            .map(|p| {
                let (down, up) = inner.app_rates.get(&p.app_id).copied().unwrap_or((0.0, 0.0));
                let mut adapters: Vec<String> = inner
                    .app_totals
                    .get(&p.app_id)
                    .map(|t| {
                        t.2.iter()
                            .filter(|(_, v)| now_ms.saturating_sub(v.2) <= priority::ADAPTER_RECENT_MS)
                            .filter_map(|(i, _)| idx_guid.get(i).cloned())
                            .collect()
                    })
                    .unwrap_or_default();
                adapters.sort();
                adapters.dedup();
                AppSample { id: p.app_id.clone(), priority: p.priority, down, up, adapters }
            })
            .collect();
        let caps = inner.headroom.update(now_ms, &samples, &inner.adapter_rates);
        let contended = inner.headroom.contended();
        if contended != inner.contended {
            log::info!("priority headroom: contended adapters {contended:?}, capped low-priority apps {}", caps.len());
            inner.contended = contended;
        }
        for (app, c) in caps {
            if let Some(e) = priority::apply_caps(effective.remove(&app), c, divert) {
                effective.insert(app, e);
            }
        }

        // 7. Engine policy + mode.
        let by_guid: HashMap<String, &AdapterInfo> = inner.adapters.iter().map(|a| (guid_key(&a.id), a)).collect();
        let mut ep = EnginePolicy { apps: HashMap::new(), local_ifs };
        if divert {
            for (app, e) in &effective {
                if e.blocked {
                    continue;
                }
                let route = e.adapter_id.as_ref().and_then(|id| by_guid.get(&guid_key(id))).and_then(|a| route_target(a));
                let r = AppRule { limit_down: e.limit_down, limit_up: e.limit_up, route };
                if !r.is_empty() {
                    ep.apps.insert(app.clone(), r);
                }
            }
        }
        self.engine.set_policy(&ep);
        let want_intercept = divert && (ep.needs_intercept() || nat_active);
        let want_monitor = cfg.settings.monitor_always || self.subscribers.load(Ordering::Acquire) > 0 || rules_need_app_stats(&cfg);
        self.engine.reconcile(want_monitor, want_intercept);
        self.engine.housekeeping();

        // 8. Adapter switches → reset connections so they reconnect via the new adapter.
        let mut switched: Vec<(String, Option<String>, Option<String>)> = Vec::new();
        let all_apps: HashSet<String> = effective.keys().chain(inner.last_adapter.keys()).cloned().collect();
        for app in all_apps {
            let new = effective.get(&app).and_then(|e| e.adapter_id.clone()).map(|s| guid_key(&s));
            let old = inner.last_adapter.get(&app).cloned().flatten();
            if new != old {
                switched.push((app.clone(), old, new.clone()));
            }
            if new.is_some() {
                inner.last_adapter.insert(app, new);
            } else {
                inner.last_adapter.remove(&app);
            }
        }
        if !inner.first_eval && cfg.settings.reset_on_switch && divert {
            for (app, old, new) in &switched {
                let pids = inner.app_pids.get(app).cloned().unwrap_or_default();
                if pids.is_empty() {
                    continue;
                }
                let n = devflow_netsys::reset_tcp_connections(&pids);
                log::info!("{app}: adapter {old:?} → {new:?}; reset {n} connection(s)");
            }
        }
        inner.first_eval = false;

        // 9. Firewall blocks + (native) QoS upload limits and DSCP marks.
        let mut desired = Desired::default();
        for (app, e) in &effective {
            if app == &self.self_app || app == SYSTEM_ID {
                continue;
            }
            let path = self.app_path(&cfg, inner, app);
            if e.blocked {
                desired.blocked.insert(app.clone(), path.clone());
            }
            if !divert && !e.blocked {
                if let Some(up) = e.limit_up {
                    desired.qos.insert(app.clone(), QosDesired { path, limit_up: Some(up), dscp: None });
                }
            }
        }
        if !divert {
            for p in &cfg.policies {
                let Some(dscp) = priority::dscp_for(p.priority) else { continue };
                if p.blocked || p.app_id == self.self_app {
                    continue;
                }
                let path = self.app_path(&cfg, inner, &p.app_id);
                desired.qos.entry(p.app_id.clone()).or_insert(QosDesired { path, limit_up: None, dscp: None }).dscp = Some(dscp);
            }
        }
        if inner.last_posted.as_ref() != Some(&desired) {
            self.enforcer.post(desired.clone());
            inner.last_posted = Some(desired);
        }

        // 10. Snapshot + status.
        inner.effective = effective;
        inner.rule_status = status;
        let snap = self.build_snapshot(&cfg, inner, now_ms);
        *self.snapshot.write() = Arc::new(snap);
        self.refresh_status(cfg.rev);

        // 11. Persist usage now and then.
        if inner.usage_saved.elapsed() >= USAGE_SAVE {
            if let Err(e) = inner.usage.save(&crate::paths::usage_path()) {
                log::warn!("save usage: {e}");
            }
            inner.usage_saved = Instant::now();
        }
    }

    fn app_path(&self, cfg: &NetConfig, inner: &Inner, app: &str) -> String {
        cfg.policies
            .iter()
            .find(|p| p.app_id == app)
            .map(|p| p.path.clone())
            .filter(|p| !p.trim().is_empty())
            .or_else(|| inner.app_paths.get(app).cloned())
            .or_else(|| inner.known.get(app).map(|k| k.path.clone()))
            .unwrap_or_else(|| app.to_string())
    }

    fn maybe_probe(&self, cfg: &NetConfig, inner: &mut Inner, now: Instant) {
        let every = cfg.settings.probe_interval_secs;
        if every == 0 || self.probe_busy.load(Ordering::Acquire) {
            return;
        }
        if inner.last_probe.map(|t| now.duration_since(t) < Duration::from_secs(every as u64)).unwrap_or(false) {
            return;
        }
        inner.last_probe = Some(now);
        let targets: Vec<(String, IpAddr)> = inner
            .adapters
            .iter()
            .filter(|a| a.oper_up && a.admin_enabled && (!a.gateways_v4.is_empty() || !a.gateways_v6.is_empty()))
            .filter_map(|a| {
                let ip = a.primary_ipv4().map(IpAddr::V4).or_else(|| a.ipv6.iter().copied().find(is_global_v6).map(IpAddr::V6))?;
                Some((guid_key(&a.id), ip))
            })
            .collect();
        if targets.is_empty() {
            return;
        }
        self.probe_busy.store(true, Ordering::Release);
        let (probes, busy) = (self.probes.clone(), self.probe_busy.clone());
        let spawned = std::thread::Builder::new().name("netd-probe".into()).spawn(move || {
            let handles: Vec<_> = targets
                .into_iter()
                .map(|(id, ip)| std::thread::spawn(move || (id, devflow_netsys::probe_internet(ip, PROBE_TIMEOUT).is_ok())))
                .collect();
            for h in handles {
                if let Ok((id, ok)) = h.join() {
                    probes.lock().insert(id, Probe { state: if ok { InternetState::Ok } else { InternetState::None } });
                }
            }
            busy.store(false, Ordering::Release);
        });
        if spawned.is_err() {
            self.probe_busy.store(false, Ordering::Release);
        }
    }

    fn build_snapshot(&self, cfg: &NetConfig, inner: &mut Inner, now_ms: u64) -> ServiceSnapshot {
        let idx_guid: HashMap<u32, String> = inner
            .adapters
            .iter()
            .flat_map(|a| [(a.index, a.id.clone()), (a.ipv6_index, a.id.clone())])
            .filter(|(i, _)| *i != 0)
            .collect();
        let mut ids: Vec<String> = inner.known.keys().cloned().collect();
        ids.push(SYSTEM_ID.to_string());
        for p in &cfg.policies {
            if !inner.known.contains_key(&p.app_id) {
                ids.push(p.app_id.clone());
            }
        }
        let today = inner.today;
        let mut apps = Vec::with_capacity(ids.len());
        for id in ids {
            let path = if id == SYSTEM_ID { String::new() } else { self.app_path(cfg, inner, &id) };
            let name = if id == SYSTEM_ID {
                "System".to_string()
            } else {
                let p = path.clone();
                inner.names.entry(id.clone()).or_insert_with(|| devflow_netsys::app_display_name(&p)).clone()
            };
            let pids = inner.app_pids.get(&id).cloned().unwrap_or_default();
            let (mut connections, mut remotes) = (0u32, HashSet::new());
            for p in &pids {
                if let Some(c) = inner.conns.get(p) {
                    connections += c.established;
                    remotes.extend(c.remotes.iter().copied());
                }
            }
            let (rate_down, rate_up) = inner.app_rates.get(&id).copied().unwrap_or((0.0, 0.0));
            let (total_down, total_up, adapters, last) = match inner.app_totals.get(&id) {
                Some((d, u, by_if)) => {
                    let mut ad: Vec<String> = by_if
                        .iter()
                        .filter(|(_, (_, _, last))| now_ms.saturating_sub(*last) <= ADAPTER_RECENT_MS)
                        .filter_map(|(i, _)| idx_guid.get(i).cloned())
                        .collect();
                    ad.sort();
                    ad.dedup();
                    let last = by_if.values().map(|v| v.2).max().unwrap_or(0);
                    (*d, *u, ad, last)
                }
                None => (0, 0, Vec::new(), 0),
            };
            let td = inner.usage.app_day(today, &id);
            let running = !pids.is_empty();
            let last_seen = if connections > 0 { now_ms } else { last.max(inner.known.get(&id).map(|k| k.last_ms).unwrap_or(0)) };
            apps.push(NetAppUsage {
                exe: if id == SYSTEM_ID { String::new() } else { exe_name(&path) },
                id: id.clone(),
                name,
                path,
                pids,
                connections,
                remote_hosts: remotes.len() as u32,
                rate_down,
                rate_up,
                total_down,
                total_up,
                today_down: td.down,
                today_up: td.up,
                adapters,
                last_seen,
                running,
                effective: inner.effective.get(&id).cloned(),
            });
        }
        inner.names.retain(|k, _| inner.known.contains_key(k) || cfg.policies.iter().any(|p| &p.app_id == k));
        let adapters = inner
            .adapters
            .iter()
            .map(|a| {
                let (rx_rate, tx_rate) = inner.adapter_rates.get(&guid_key(&a.id)).copied().unwrap_or((0.0, 0.0));
                let (rx_bytes, tx_bytes) = inner.if_prev.get(&a.index).copied().unwrap_or((a.rx_bytes, a.tx_bytes));
                AdapterTraffic { id: a.id.clone(), rx_rate, tx_rate, rx_bytes, tx_bytes, status: adapter_status(a) }
            })
            .collect();
        let active_rules = inner
            .rule_status
            .iter()
            .filter(|s| s.active)
            .map(|s| ActiveRule {
                id: s.id.clone(),
                apps: s.keys.iter().filter(|k| k.as_str() != WILDCARD).cloned().collect(),
                since: s.since_ms.unwrap_or(now_ms),
            })
            .collect();
        ServiceSnapshot { ts: now_ms, apps, adapters, active_rules }
    }

    fn refresh_status(&self, rev: u64) {
        let es = self.engine.status();
        let mut st = self.status.write();
        let changed = st.driver != es.driver || st.driver_error != es.driver_error || st.engine_mode != es.mode || st.capabilities != es.capabilities;
        st.driver = es.driver;
        st.driver_error = es.driver_error;
        st.engine_mode = es.mode;
        st.capabilities = es.capabilities;
        st.config_rev = rev;
        st.uptime_secs = self.started.elapsed().as_secs();
        if changed {
            self.status_seq.fetch_add(1, Ordering::AcqRel);
            log::info!("status: driver {:?}, mode {:?}, backend {:?}", st.driver, st.engine_mode, st.capabilities.backend);
        }
    }

    pub fn status(&self) -> ServiceStatus {
        let mut s = self.status.read().clone();
        s.uptime_secs = self.started.elapsed().as_secs();
        s
    }

    /// Bumped whenever driver/backend/mode/capabilities change (pipe pushes `status`).
    pub fn status_seq(&self) -> u64 {
        self.status_seq.load(Ordering::Acquire)
    }

    pub fn snapshot(&self) -> Arc<ServiceSnapshot> {
        self.snapshot.read().clone()
    }

    pub fn add_subscriber(&self, delta: isize) {
        if delta > 0 {
            self.subscribers.fetch_add(1, Ordering::AcqRel);
        } else {
            let mut cur = self.subscribers.load(Ordering::Acquire);
            while cur > 0 {
                match self.subscribers.compare_exchange(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => break,
                    Err(v) => cur = v,
                }
            }
        }
        self.wake();
    }

    fn config_with_runtime(&self) -> NetConfig {
        let mut c = (**self.cfg.read()).clone();
        let inner = self.inner.lock();
        for r in &mut c.rules {
            if let Some(s) = inner.rule_status.iter().find(|s| s.id == r.id) {
                r.active = Some(s.active);
                r.active_apps = Some(s.keys.iter().filter(|k| k.as_str() != WILDCARD).cloned().collect());
                r.last_triggered_at = s.last_triggered_ms;
            }
        }
        c
    }

    /// Answer one pipe call (blocking; run off the async runtime).
    pub fn handle(&self, call: Call) -> Result<Value, String> {
        match call {
            Call::Hello { client_version } => {
                log::info!("client connected (app {client_version})");
                let driver_version = self.engine.driver_version().map(|(a, b)| format!("{a}.{b}"));
                Ok(json!({ "version": VERSION, "protocol": PROTOCOL_VERSION, "status": self.status(), "driverVersion": driver_version }))
            }
            Call::GetStatus => to_value(self.status()),
            Call::GetConfig => to_value(self.config_with_runtime()),
            Call::SetConfig { config } => {
                let c = config::validate(config)?;
                config::save(&crate::paths::config_path(), &c)?;
                let rev = c.rev;
                *self.cfg.write() = Arc::new(c);
                self.wake();
                log::info!("config rev {rev} applied");
                Ok(json!({ "rev": rev }))
            }
            Call::SetAdapterEnabled { adapter_id, enabled } => {
                crate::adapters::set_enabled(&adapter_id, enabled)?;
                self.adapters_changed();
                Ok(Value::Null)
            }
            Call::SetAdapterMetric { adapter_id, metric } => {
                crate::adapters::set_metric(&adapter_id, metric)?;
                self.adapters_changed();
                Ok(Value::Null)
            }
            Call::SetPrimaryAdapter { adapter_id } => {
                crate::adapters::set_primary(adapter_id.as_deref())?;
                self.adapters_changed();
                Ok(Value::Null)
            }
            Call::Snapshot => to_value(&*self.snapshot()),
            Call::ResetConnections { app_id } => {
                let id = normalize_app_id(&app_id);
                let pids = self.inner.lock().app_pids.get(&id).cloned().unwrap_or_default();
                let n = if pids.is_empty() { 0 } else { devflow_netsys::reset_tcp_connections(&pids) };
                Ok(json!({ "reset": n }))
            }
            // Handled per connection by the pipe server.
            Call::Subscribe { .. } | Call::Unsubscribe => Ok(Value::Null),
        }
    }

    fn adapters_changed(&self) {
        self.inner.lock().adapters_at = None;
        self.wake();
    }

    /// Stop the tick, the engine and the enforcement worker (bounded time).
    /// Base-policy blocks stay in the firewall; rule-driven blocks and QoS
    /// throttles are removed so nothing "sticks" while the service is down.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake();
        if let Some(t) = self.tick_thread.lock().take() {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
        self.engine.stop();
        let cfg = self.cfg.read().clone();
        let mut last = Desired::default();
        {
            let inner = self.inner.lock();
            for p in cfg.policies.iter().filter(|p| p.blocked) {
                if p.app_id != self.self_app {
                    last.blocked.insert(p.app_id.clone(), self.app_path(&cfg, &inner, &p.app_id));
                }
            }
            if let Err(e) = inner.usage.save(&crate::paths::usage_path()) {
                log::warn!("save usage: {e}");
            }
        }
        self.enforcer.shutdown(last, Duration::from_secs(20));
        log::info!("devflow-netd stopped");
    }
}

fn to_value<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// Desired firewall state while the service is down (exposed for tests).
#[allow(dead_code)]
pub fn base_blocks(cfg: &NetConfig) -> BTreeMap<String, String> {
    cfg.policies.iter().filter(|p| p.blocked).map(|p| (p.app_id.clone(), p.path.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adapter(id: &str, index: u32) -> AdapterInfo {
        AdapterInfo { id: id.into(), index, ipv6_index: index, oper_up: true, admin_enabled: true, ..Default::default() }
    }

    #[test]
    fn route_targets_need_gateway_and_global_v6() {
        let mut a = adapter("{ETH}", 12);
        a.ipv4 = vec!["169.254.1.1".parse().unwrap(), "10.0.0.5".parse().unwrap()];
        assert!(route_target(&a).is_none(), "no gateway → not routable");
        a.gateways_v4 = vec!["10.0.0.1".parse().unwrap()];
        a.mtu = Some(1500);
        let t = route_target(&a).unwrap();
        assert_eq!(t.ip_v4, Some("10.0.0.5".parse().unwrap()), "APIPA skipped");
        assert_eq!(t.ip_v6, None);
        a.ipv6 = vec!["fe80::1".parse().unwrap(), "fd00::1".parse().unwrap(), "2001:db8::5".parse().unwrap()];
        assert_eq!(route_target(&a).unwrap().ip_v6, None, "no IPv6 gateway");
        a.gateways_v6 = vec!["fe80::ffff".parse().unwrap()];
        assert_eq!(route_target(&a).unwrap().ip_v6, Some("2001:db8::5".parse().unwrap()), "global only");
        assert_eq!(route_target(&a).unwrap().if_v6, 12);
    }

    #[test]
    fn app_stats_triggers_detected() {
        let mut c = NetConfig::default();
        assert!(!rules_need_app_stats(&c));
        let r: NetRule = serde_json::from_value(json!({
            "id": "r", "name": "n",
            "triggers": [{ "type": "appActivity", "metric": "down", "op": "above", "rate": 1, "forSecs": 1 }]
        }))
        .unwrap();
        c.rules.push(r);
        assert!(rules_need_app_stats(&c));
        c.rules[0].enabled = false;
        assert!(!rules_need_app_stats(&c));
    }

    #[test]
    fn base_blocks_only_policy_blocks() {
        let c: NetConfig = serde_json::from_value(json!({
            "policies": [
                { "appId": "a.exe", "path": "C:\\a.exe", "blocked": true },
                { "appId": "b.exe", "path": "C:\\b.exe", "limitUp": 5 }
            ]
        }))
        .unwrap();
        let b = base_blocks(&c);
        assert_eq!(b.len(), 1);
        assert_eq!(b.get("a.exe").map(|s| s.as_str()), Some("C:\\a.exe"));
    }
}
