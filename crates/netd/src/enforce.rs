//! Background reconciliation of slow, OS-level enforcement — Windows Firewall
//! block rules and (native backend) QoS upload throttles — so the 1 s tick
//! never waits on PowerShell/COM. The tick posts the desired state; the worker
//! applies only the differences and retries failures every 30 s.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};

use devflow_netproto::normalize_app_id;
use devflow_netsys::firewall;

use crate::qos::{self, QosPolicy};

pub const RETRY: Duration = Duration::from_secs(30);

/// Native-backend QoS policy for one app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QosDesired {
    pub path: String,
    /// Upload limit in bytes/s.
    pub limit_up: Option<u64>,
    pub dscp: Option<u8>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Desired {
    /// app id → exe path to block.
    pub blocked: BTreeMap<String, String>,
    /// app id → QoS policy (upload throttle and/or DSCP), native backend only.
    pub qos: BTreeMap<String, QosDesired>,
}

type Entries<V> = Vec<(String, V)>;

/// `(to_remove, to_add)` turning `applied` into `desired`; a changed value is
/// a remove + add.
pub fn diff<V: Clone + PartialEq>(applied: &HashMap<String, V>, desired: &BTreeMap<String, V>) -> (Entries<V>, Entries<V>) {
    let remove = applied
        .iter()
        .filter(|(k, v)| desired.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let add = desired
        .iter()
        .filter(|(k, v)| applied.get(*k) != Some(*v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (remove, add)
}

#[derive(Default)]
struct Slot {
    desired: Option<Desired>,
    stop: bool,
    /// Bumped after every reconcile pass (lets `flush` wait for completion).
    passes: u64,
}

pub struct Enforcer {
    shared: Arc<(Mutex<Slot>, Condvar)>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Applied {
    fw: HashMap<String, String>,
    qos: HashMap<String, QosDesired>,
    pending_failures: bool,
    last_desired: Desired,
}

impl Enforcer {
    pub fn start() -> Enforcer {
        let shared: Arc<(Mutex<Slot>, Condvar)> = Arc::default();
        let s2 = shared.clone();
        let thread = std::thread::Builder::new().name("netd-enforce".into()).spawn(move || worker(s2)).ok();
        Enforcer { shared, thread: Mutex::new(thread) }
    }

    /// Hand over the latest desired state (cheap; coalesces).
    pub fn post(&self, d: Desired) {
        let (m, cv) = &*self.shared;
        let mut s = m.lock();
        s.desired = Some(d);
        cv.notify_all();
    }

    /// Apply `last` synchronously-ish (bounded wait) and stop the worker.
    pub fn shutdown(&self, last: Desired, wait: Duration) {
        let (m, cv) = &*self.shared;
        {
            let mut s = m.lock();
            let start_pass = s.passes;
            s.desired = Some(last);
            cv.notify_all();
            let deadline = Instant::now() + wait;
            while s.passes == start_pass && Instant::now() < deadline {
                cv.wait_until(&mut s, deadline);
            }
            s.stop = true;
            cv.notify_all();
        }
        if let Some(t) = self.thread.lock().take() {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            }
        }
    }
}

fn worker(shared: Arc<(Mutex<Slot>, Condvar)>) {
    let mut ap = Applied::default();
    // Adopt existing firewall rules so stale ones get removed, and start QoS from a clean slate.
    for path in firewall::blocked_apps() {
        ap.fw.insert(normalize_app_id(&path), path);
    }
    if let Err(e) = qos::run_powershell(&qos::remove_all_script(), qos::PS_TIMEOUT) {
        log::warn!("could not clear old QoS policies: {e}");
    }
    let (m, cv) = &*shared;
    loop {
        let job = {
            let mut s = m.lock();
            loop {
                if s.stop {
                    return;
                }
                if let Some(d) = s.desired.take() {
                    break d;
                }
                if ap.pending_failures {
                    if cv.wait_for(&mut s, RETRY).timed_out() && s.desired.is_none() && !s.stop {
                        break ap.last_desired.clone();
                    }
                } else {
                    cv.wait(&mut s);
                }
            }
        };
        reconcile(&mut ap, job);
        let mut s = m.lock();
        s.passes += 1;
        cv.notify_all();
    }
}

fn reconcile(ap: &mut Applied, d: Desired) {
    let mut failures = false;
    let (remove, add) = diff(&ap.fw, &d.blocked);
    for (app, path) in remove {
        match firewall::set_app_blocked(&path, false) {
            Ok(()) => {
                ap.fw.remove(&app);
                log::info!("unblocked {path}");
            }
            Err(e) => {
                failures = true;
                log::warn!("firewall unblock {path}: {e}");
            }
        }
    }
    for (app, path) in add {
        match firewall::set_app_blocked(&path, true) {
            Ok(()) => {
                ap.fw.insert(app, path.clone());
                log::info!("blocked {path}");
            }
            Err(e) => {
                failures = true;
                log::warn!("firewall block {path}: {e}");
            }
        }
    }
    let (remove, add) = diff(&ap.qos, &d.qos);
    if !remove.is_empty() || !add.is_empty() {
        let rm_names: Vec<String> = remove.iter().map(|(app, _)| qos::policy_name(app)).collect();
        let adds: Vec<QosPolicy> = add
            .iter()
            .map(|(app, q)| QosPolicy {
                name: qos::policy_name(app),
                path: q.path.clone(),
                bits_per_sec: q.limit_up.map(|b| b.saturating_mul(8)),
                dscp: q.dscp,
            })
            .collect();
        match qos::run_powershell(&qos::sync_script(&rm_names, &adds), qos::PS_TIMEOUT) {
            Ok(out) => {
                for (app, _) in &remove {
                    ap.qos.remove(app);
                }
                let (ok, errs) = qos::parse_results(&out);
                for (app, v) in add {
                    if ok.contains(&qos::policy_name(&app)) {
                        log::info!("QoS policy for {}: upload limit {:?} B/s, DSCP {:?}", v.path, v.limit_up, v.dscp);
                        ap.qos.insert(app, v);
                    } else {
                        failures = true;
                    }
                }
                for (name, msg) in errs {
                    log::warn!("QoS policy {name}: {msg}");
                }
            }
            Err(e) => {
                failures = true;
                log::warn!("QoS sync failed: {e}");
            }
        }
    }
    ap.pending_failures = failures;
    ap.last_desired = d;
}

/// Remove every DevFlow QoS policy (uninstall).
pub fn clear_all_qos() -> Result<(), String> {
    qos::run_powershell(&qos::remove_all_script(), qos::PS_TIMEOUT).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_add_remove_change() {
        let mut applied = HashMap::new();
        applied.insert("a".to_string(), ("A".to_string(), 100u64));
        applied.insert("b".to_string(), ("B".to_string(), 200u64));
        let mut desired = BTreeMap::new();
        desired.insert("b".to_string(), ("B".to_string(), 300u64)); // changed
        desired.insert("c".to_string(), ("C".to_string(), 400u64)); // new
        let (mut rm, add) = diff(&applied, &desired);
        rm.sort();
        assert_eq!(rm, vec![("a".to_string(), ("A".to_string(), 100)), ("b".to_string(), ("B".to_string(), 200))]);
        assert_eq!(add, vec![("b".to_string(), ("B".to_string(), 300)), ("c".to_string(), ("C".to_string(), 400))]);
        // steady state → nothing to do
        let applied: HashMap<String, (String, u64)> = desired.clone().into_iter().collect();
        let (rm, add) = diff(&applied, &desired);
        assert!(rm.is_empty() && add.is_empty());
    }
}
