//! Process-wide state of the network feature.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use devflow_netproto::{InternetState, NetEngineStatus, ServiceSnapshot};
use devflow_netsys::AdapterInfo;
use parking_lot::Mutex;

#[derive(Debug, Clone)]
pub struct ProbeResult {
    pub internet: InternetState,
    pub latency_ms: Option<f64>,
    pub at: Instant,
}

/// Interface index → (rx, tx) byte counters.
pub type CounterSample = HashMap<u32, (u64, u64)>;
/// pid → image path (None = not readable), with the time the cache was reset.
pub type PidPathCache = (Option<Instant>, HashMap<u32, Option<String>>);

#[derive(Default)]
pub struct Sampler {
    /// Last counter sample (IPv4 interface index → rx, tx).
    pub prev: Option<(Instant, CounterSample)>,
    /// Rates computed from the last two samples (bytes/s).
    pub rates: HashMap<u32, (f64, f64)>,
}

pub struct State {
    pub watchers: AtomicUsize,
    pub ticker_running: AtomicBool,
    pub shutdown: AtomicBool,
    pub sampler: Mutex<Sampler>,
    pub adapters: Mutex<Option<(Instant, Vec<AdapterInfo>)>>,
    pub probes: Mutex<HashMap<String, ProbeResult>>,
    pub probing: AtomicBool,
    pub last_probe_round: Mutex<Option<Instant>>,
    /// Latest snapshot pushed/returned by the service.
    pub service_snapshot: Mutex<Option<(Instant, ServiceSnapshot)>>,
    /// Rule id → last time (ms) it was seen active.
    pub rule_last_triggered: Mutex<HashMap<String, u64>>,
    pub last_status: Mutex<Option<NetEngineStatus>>,
    pub icons: Mutex<HashMap<String, Option<String>>>,
    /// App id → display name.
    pub names: Mutex<HashMap<String, String>>,
    /// pid → image path cache (refreshed periodically).
    pub pid_paths: Mutex<PidPathCache>,
}

pub fn state() -> &'static State {
    static S: OnceLock<State> = OnceLock::new();
    S.get_or_init(|| State {
        watchers: AtomicUsize::new(0),
        ticker_running: AtomicBool::new(false),
        shutdown: AtomicBool::new(false),
        sampler: Mutex::new(Sampler::default()),
        adapters: Mutex::new(None),
        probes: Mutex::new(HashMap::new()),
        probing: AtomicBool::new(false),
        last_probe_round: Mutex::new(None),
        service_snapshot: Mutex::new(None),
        rule_last_triggered: Mutex::new(HashMap::new()),
        last_status: Mutex::new(None),
        icons: Mutex::new(HashMap::new()),
        names: Mutex::new(HashMap::new()),
        pid_paths: Mutex::new((None, HashMap::new())),
    })
}

pub fn watched() -> bool {
    state().watchers.load(Ordering::SeqCst) > 0
}

pub fn shutting_down() -> bool {
    state().shutdown.load(Ordering::SeqCst)
}

/// Latest service snapshot if it is younger than `max_age_ms`.
pub fn fresh_service_snapshot(max_age_ms: u128) -> Option<ServiceSnapshot> {
    let g = state().service_snapshot.lock();
    g.as_ref().filter(|(at, _)| at.elapsed().as_millis() <= max_age_ms).map(|(_, s)| s.clone())
}

pub fn store_service_snapshot(snap: ServiceSnapshot) {
    {
        let mut last = state().rule_last_triggered.lock();
        for r in &snap.active_rules {
            last.insert(r.id.clone(), r.since);
        }
    }
    *state().service_snapshot.lock() = Some((Instant::now(), snap));
}
