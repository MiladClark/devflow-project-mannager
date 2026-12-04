//! Read-only license snapshot shared across crates.
//!
//! The account crate (licensing) owns the real license state and calls
//! [`publish`] whenever it changes. Everyone else reads with [`entitlements`],
//! [`is_guest`], [`server_url`]. Until the account crate publishes, the
//! defaults are the FREE limits (never more than free).

use std::sync::OnceLock;

use parking_lot::RwLock;
use serde_json::Value;

use crate::types::Entitlements;

pub const GUEST_ACTION_ERROR: &str = "Your DevFlow trial has ended. Add a license to keep using DevFlow.";
pub const DEFAULT_SERVER_URL: &str = "https://devtune.app";

#[derive(Debug, Clone)]
pub struct LicenseSnapshot {
    /// What the client enforces right now (guest/free/pro…).
    pub entitlements: Entitlements,
    /// Every action is blocked: the trial has ended and there is no license.
    /// (Kept under its old name so the crates' existing checks still apply.)
    pub guest: bool,
    /// Same as `guest`, said plainly: the app is locked.
    pub locked: bool,
    /// DevTune website base URL (licensing + update server).
    pub server_url: String,
    /// The full `LicenseState` JSON the renderer sees (`license:state`).
    pub state: Value,
}

impl Default for LicenseSnapshot {
    fn default() -> Self {
        Self {
            entitlements: Entitlements::free(),
            guest: false,
            locked: false,
            server_url: std::env::var("DEVTUNE_URL").unwrap_or_else(|_| DEFAULT_SERVER_URL.to_string()),
            state: Value::Null,
        }
    }
}

fn cell() -> &'static RwLock<LicenseSnapshot> {
    static C: OnceLock<RwLock<LicenseSnapshot>> = OnceLock::new();
    C.get_or_init(|| RwLock::new(LicenseSnapshot::default()))
}

pub fn publish(snapshot: LicenseSnapshot) {
    *cell().write() = snapshot;
}

pub fn snapshot() -> LicenseSnapshot {
    cell().read().clone()
}

/// `getEnforcedEntitlements()`
pub fn entitlements() -> Entitlements {
    cell().read().entitlements.clone()
}

/// `isGuestAccess()`
pub fn is_guest() -> bool {
    cell().read().guest
}

/// `getLicenseState().serverUrl`
pub fn server_url() -> String {
    cell().read().server_url.clone()
}

/// Channels the renderer may always call, even when the app is locked:
/// licensing and sign-in, updates, the window and app settings.
const ALWAYS_OPEN: [&str; 8] = ["license:", "auth:", "updates:", "window:", "system:", "app:", "settings:", "internal:"];

/// Read-only lookups other pages need without the feature: the sidebar's server
/// list, the Connections page finding database containers, a project noticing
/// it has a compose file.
const OPEN_READS: [&str; 6] = ["remote:hosts", "remote:status", "docker:context", "docker:status", "docker:containers", "compose:detect"];

/// Which plan feature a channel group belongs to, with the name people see.
fn feature_for(channel: &str) -> Option<(fn(&Entitlements) -> bool, &'static str)> {
    let p = channel.split(':').next().unwrap_or("");
    match p {
        "data" => Some((|e: &Entitlements| e.data_explorer, "Data Explorer")),
        "docker" | "compose" => Some((|e: &Entitlements| e.containers, "Containers")),
        "remote" => Some((|e: &Entitlements| e.remote_servers, "Servers")),
        "net" => Some((|e: &Entitlements| e.network_control, "Network control")),
        _ => None,
    }
}

/// Gate for calls that come from the renderer. Crate-to-crate calls skip it.
pub fn gate_channel(channel: &str) -> Result<(), String> {
    if ALWAYS_OPEN.iter().any(|p| channel.starts_with(p)) || OPEN_READS.contains(&channel) {
        return Ok(());
    }
    let snap = cell().read();
    if snap.locked {
        return Err(GUEST_ACTION_ERROR.to_string());
    }
    if let Some((allowed, name)) = feature_for(channel) {
        if !allowed(&snap.entitlements) {
            return Err(format!("{name} is part of DevFlow Pro. Upgrade your plan to use it."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_follows_lock_and_plan() {
        let before = snapshot();
        // locked: only licensing, sign-in, updates and window calls get through
        publish(LicenseSnapshot { locked: true, guest: true, entitlements: Entitlements::locked(), ..before.clone() });
        assert!(gate_channel("license:state").is_ok());
        assert!(gate_channel("auth:start").is_ok());
        assert_eq!(gate_channel("projects:list").unwrap_err(), GUEST_ACTION_ERROR);
        // Starter-like plan: no Data Explorer or Network, Containers on
        let ent = Entitlements { containers: true, ..Entitlements::free() };
        publish(LicenseSnapshot { locked: false, guest: false, entitlements: ent, ..before.clone() });
        assert!(gate_channel("projects:list").is_ok());
        assert!(gate_channel("docker:containers").is_ok());
        assert!(gate_channel("data:query").unwrap_err().contains("Data Explorer"));
        assert!(gate_channel("net:apps").unwrap_err().contains("Network"));
        // read-only lookups other pages need stay open
        assert!(gate_channel("remote:hosts").is_ok());
        assert!(gate_channel("compose:detect").is_ok());
        publish(before);
    }
}
