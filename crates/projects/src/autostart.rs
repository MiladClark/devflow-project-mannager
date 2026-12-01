//! Port of electron/lib/autostart.ts — login-item registration and project
//! auto-start on launch.

use std::sync::OnceLock;
use std::time::Duration;

use devflow_core::types::ActivityLevel;
use devflow_core::{activity, call, json, license, store};
use parking_lot::Mutex;
use serde::Deserialize;
use tokio::task::JoinHandle;

/// Delay between auto-started projects so they don't fight over CPU.
const STAGGER: Duration = Duration::from_millis(3000);

/// Electron ran autoStartProjects() after every other startup step (window,
/// tray, stats). Our `start()` runs before the runner crate's, so give the
/// remaining crates a moment to come up first.
const INITIAL_DELAY: Duration = Duration::from_millis(1000);

fn login_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn task() -> &'static Mutex<Option<JoinHandle<()>>> {
    static T: OnceLock<Mutex<Option<JoinHandle<()>>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

/// `applyLoginItemSettings()` — register/unregister DevFlow in the Windows
/// startup list from the current settings. The host skips this for dev builds
/// (TS: `if (!app.isPackaged) return`). `reg.exe` blocks, so it runs on the
/// blocking pool; calls are serialized and each reads the settings when it
/// runs, so the last one always applies the latest values.
pub fn apply_login_item_settings() {
    let Some(h) = devflow_core::host::try_host() else { return };
    let work = move || {
        let _g = login_lock().lock();
        let s = store::settings();
        if let Err(e) = h.set_login_item(s.launch_at_login, s.start_minimized) {
            log::warn!("autostart: set_login_item failed: {e}");
        }
    };
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => {
            rt.spawn_blocking(work);
        }
        Err(_) => work(),
    }
}

#[derive(Deserialize, Default)]
struct StartResult {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

/// `autoStartProjects()` — start every project flagged `autoStart`, staggered.
pub async fn auto_start_projects() {
    let flagged: Vec<_> = store::projects().into_iter().filter(|p| p.auto_start == Some(true)).collect();
    if flagged.is_empty() {
        return;
    }
    if !license::entitlements().auto_start_projects {
        activity(ActivityLevel::Warn, "Auto-start skipped", "Project auto-start requires a Pro license.");
        return;
    }
    for p in flagged {
        let res = match call("runner:start", vec![json!(p.id)]).await {
            Ok(v) => serde_json::from_value::<StartResult>(v).unwrap_or_default(),
            Err(e) => StartResult { ok: false, error: Some(e) },
        };
        if !res.ok {
            let err = res.error.unwrap_or_else(|| "unknown error".into());
            activity(ActivityLevel::Warn, "Auto-start failed", &format!("{}: {err}", p.name));
        }
        // stagger startups; never auto-terminate whatever holds a port
        tokio::time::sleep(STAGGER).await;
    }
}

/// Run [`auto_start_projects`] in the background (once).
pub fn spawn_auto_start() {
    let handle = tokio::spawn(async {
        tokio::time::sleep(INITIAL_DELAY).await;
        auto_start_projects().await;
    });
    if let Some(prev) = task().lock().replace(handle) {
        prev.abort();
    }
}

/// Stop a still-running auto-start sequence (app quitting).
pub fn cancel() {
    if let Some(h) = task().lock().take() {
        h.abort();
    }
}
