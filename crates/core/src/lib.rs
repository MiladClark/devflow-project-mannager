//! DevFlow core: the pieces every feature crate shares.
//!
//! * [`host`]     — the UI host (Tauri) behind a trait: dialogs, shell, events.
//! * [`events`]   — `emit(channel, args)` to the renderer + in-process subscribers.
//! * [`registry`] — the IPC handler table (`channel → async handler`), also used
//!                  for crate-to-crate calls (`registry::call("runner:start", ...)`).
//! * [`store`]    — the persisted JSON store (`devflow-store.json`), same file
//!                  format and location the Electron build used.
//! * [`license`]  — a read-only snapshot of the current entitlements, published
//!                  by the account crate and read by everyone else.
//! * [`proc`]     — child-process helpers that never flash a console window.
//! * [`runtime`]  — small shared runtime state (running dev-server PIDs).

pub mod events;
pub mod host;
pub mod license;
pub mod path_heal;
pub mod proc;
pub mod registry;
pub mod runtime;
pub mod store;
pub mod types;

pub use events::{activity, emit, subscribe};
pub use registry::{call, handle, handle_blocking, Args};
pub use serde_json::{json, Value};

/// `emit!("runner:log", project_id, line)` — serializes each argument and emits.
#[macro_export]
macro_rules! emit {
    ($channel:expr $(, $arg:expr)* $(,)?) => {
        $crate::events::emit($channel, vec![$($crate::events::to_value(&$arg)),*])
    };
}

/// Current time in milliseconds since the Unix epoch (JS `Date.now()`).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Random UUID v4 string (JS `crypto.randomUUID()`).
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
