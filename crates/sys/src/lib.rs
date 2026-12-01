//! Shared system helpers used by several feature crates (port of the shared
//! parts of electron/lib: tools detection, package managers, node version,
//! framework sniffing, scripts, ports/port owners, process stats, slugs).
//!
//! `env` and `slug` are pre-written and their signatures are relied on by
//! other crates — extend, do not change. See `crates/sys/API.md` for the full
//! public API.
//!
//! IPC channels registered here: `proxy:validateSlug`, `proxy:domain`,
//! `tools:detect`, `ports:check`, `ports:status`, `ports:owner`,
//! `ports:takeover`.

pub mod env;
pub mod framework;
pub mod node_version;
pub mod pkgmanager;
pub mod pm_adapter;
pub mod port_owner;
pub mod ports;
pub mod scripts;
pub mod slug;
pub mod stats;
pub mod tooldefs;
pub mod tools;
pub mod types;

pub use types::*;

/// Register IPC handlers owned by this crate.
pub fn register() {
    slug::register();
    tools::register();
    ports::register();
}

pub async fn start() {}

pub async fn shutdown() {}
