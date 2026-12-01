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

pub const GUEST_ACTION_ERROR: &str = "Sign in with DevTune to unlock this feature.";
pub const DEFAULT_SERVER_URL: &str = "https://devtune.app";

#[derive(Debug, Clone)]
pub struct LicenseSnapshot {
    /// What the client enforces right now (guest/free/pro…).
    pub entitlements: Entitlements,
    /// Signed-out browse mode — every action is blocked.
    pub guest: bool,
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
