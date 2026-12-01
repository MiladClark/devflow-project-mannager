//! Background toasts for dev-server crashes and finished builds
//! (port of the runtime half of electron/lib/notify.ts; update polling lives in
//! devflow-account).

use std::collections::HashMap;
use std::sync::OnceLock;

use devflow_core::store;
use parking_lot::Mutex;

#[derive(Clone, Copy)]
pub enum Kind {
    Crash,
    Build,
    Update,
}

/// Show a toast if the user enabled that kind and the window is not focused.
pub fn notify(kind: Kind, title: &str, body: &str, route: Option<&str>) {
    let s = store::settings();
    let enabled = match kind {
        Kind::Crash => s.notify_crash,
        Kind::Build => s.notify_build,
        Kind::Update => s.notify_updates,
    };
    if !enabled {
        return;
    }
    let host = devflow_core::host::host();
    // in-app banner when focused; system toast when in background
    if host.window_focused() {
        return;
    }
    host.notify(title, body, route);
}

fn prev() -> &'static Mutex<HashMap<String, String>> {
    static P: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn start() {
    // runner:status (projectId, RuntimeInfo)
    devflow_core::subscribe("runner:status", |args| {
        let Some(project_id) = args.first().and_then(|v| v.as_str()) else { return };
        let Some(info) = args.get(1) else { return };
        let status = info.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let kind = info.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let exit = info
            .get("exitCode")
            .and_then(|v| v.as_i64())
            .map(|c| c.to_string())
            .unwrap_or_else(|| "?".into());
        let before = prev().lock().insert(project_id.to_string(), status.clone());
        if before.as_deref() == Some(status.as_str()) {
            return;
        }
        let Some(project) = store::project(project_id) else { return };
        let route = format!("/projects/{project_id}");
        if kind == "dev" && status == "error" {
            notify(
                Kind::Crash,
                "Dev server crashed",
                &format!("{} exited with code {exit}", project.name),
                Some(&route),
            );
        } else if kind == "build" && before.as_deref() == Some("building") {
            if status == "stopped" && info.get("exitCode").and_then(|v| v.as_i64()) == Some(0) {
                notify(Kind::Build, "Build finished", &format!("{} built successfully.", project.name), Some(&route));
            } else if status == "error" {
                notify(Kind::Build, "Build failed", &format!("{} exited with code {exit}", project.name), Some(&route));
            }
        }
    });

    // devflow-account emits this after it finds an update in the background
    devflow_core::subscribe("updates:available", |args| {
        let version = args
            .first()
            .and_then(|p| p.get("version"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !version.is_empty() {
            notify(Kind::Update, "DevFlow update available", &format!("Version {version} is ready."), Some("/account"));
        }
    });
}
