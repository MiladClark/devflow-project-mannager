//! devflow-account: licensing + DevTune OAuth sign-in, update check + updater,
//! and the local HTTPS proxy (mkcert + Caddy + hosts block).
//!
//! Channels: `license:*`, `auth:*`, `updates:*`, `proxy:status`,
//! `proxy:setup`, `internal:proxy.register`, `internal:proxy.unregister`.
//! Events: `license:changed`, `updates:available`, `updates:progress`.

mod entitlements;
mod licensing;
mod oauth;
mod platform;
mod proxy;
mod trial;
mod updater;
mod updates;
mod util;

use std::future::Future;
use std::sync::OnceLock;

/// Runtime captured in [`start`] so synchronous event listeners (which run on
/// the emitting thread, possibly outside tokio) can spawn async work.
fn runtime_handle() -> &'static OnceLock<tokio::runtime::Handle> {
    static H: OnceLock<tokio::runtime::Handle> = OnceLock::new();
    &H
}

pub(crate) fn spawn<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        h.spawn(fut);
    } else if let Some(h) = runtime_handle().get() {
        h.spawn(fut);
    } else {
        log::debug!("devflow-account: no runtime yet, dropping background task");
    }
}

/// Register IPC handlers / event subscriptions. Called once before the window opens.
pub fn register() {
    licensing::register();
    updater::register();
    proxy::register();
}

/// Start background work (pollers, servers). Called once after the window exists.
pub async fn start() {
    let _ = runtime_handle().set(tokio::runtime::Handle::current());
    licensing::start();
    updater::start();
}

/// Stop background work / child processes. Called once on quit.
pub async fn shutdown() {
    licensing::shutdown();
    updater::shutdown();
    proxy::stop_proxy().await;
}
