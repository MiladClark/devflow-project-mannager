//! Small cross-crate runtime state.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::RwLock;

fn pids() -> &'static RwLock<HashMap<String, u32>> {
    static P: OnceLock<RwLock<HashMap<String, u32>>> = OnceLock::new();
    P.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Called by the runner whenever a managed dev server starts/stops.
pub fn set_running_pid(project_id: &str, pid: Option<u32>) {
    let mut g = pids().write();
    match pid {
        Some(p) => {
            g.insert(project_id.to_string(), p);
        }
        None => {
            g.remove(project_id);
        }
    }
}

/// `getRunningDevPids()` — projectId → root PID of each running dev server.
pub fn running_dev_pids() -> HashMap<String, u32> {
    pids().read().clone()
}

fn flags() -> &'static RwLock<HashMap<String, bool>> {
    static F: OnceLock<RwLock<HashMap<String, bool>>> = OnceLock::new();
    F.get_or_init(|| RwLock::new(HashMap::new()))
}

/// Process-wide boolean flags shared between crates. Known flags:
/// * `"updateRequiredActive"` — a mandatory update is downloading/applying;
///   closing the window must hide instead of quit (set by devflow-account).
/// * `"quittingForUpdate"` — the updater owns the quit sequence (set by devflow-account).
pub fn set_flag(name: &str, value: bool) {
    flags().write().insert(name.to_string(), value);
}

pub fn flag(name: &str) -> bool {
    flags().read().get(name).copied().unwrap_or(false)
}
