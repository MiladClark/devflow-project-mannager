//! System tray (port of electron/lib/tray.ts).

use std::sync::OnceLock;

use devflow_core::{call, json, store};
use tauri::menu::{Menu, MenuBuilder, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

static TRAY: OnceLock<TrayIcon> = OnceLock::new();
static APP: OnceLock<AppHandle> = OnceLock::new();

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let settings = store::settings();
    let projects: Vec<_> = store::projects().into_iter().take(settings.tray_project_count as usize).collect();
    let runtime = tauri::async_runtime::block_on(call("runner:getRuntime", vec![])).unwrap_or(json!({}));

    let mut b = MenuBuilder::new(app).item(&MenuItem::with_id(app, "show", "Show DevFlow", true, None::<&str>)?);
    b = b.item(&PredefinedMenuItem::separator(app)?);
    for p in &projects {
        let status = runtime.get(&p.id).and_then(|r| r.get("status")).and_then(|s| s.as_str()).unwrap_or("stopped");
        let running = status == "running" || status == "starting";
        let toggle = if running {
            MenuItem::with_id(app, format!("stop:{}", p.id), "Stop", true, None::<&str>)?
        } else {
            MenuItem::with_id(app, format!("start:{}", p.id), "Start", true, None::<&str>)?
        };
        let open = MenuItem::with_id(app, format!("open:{}", p.id), "Open in DevFlow", true, None::<&str>)?;
        let label = format!("{}{}", if running { "● " } else { "○ " }, p.name);
        let sub = Submenu::with_items(app, label, true, &[&toggle, &open])?;
        b = b.item(&sub);
    }
    if !projects.is_empty() {
        b = b.item(&PredefinedMenuItem::separator(app)?);
    }
    b = b
        .item(&MenuItem::with_id(app, "network", "Network control", true, None::<&str>)?)
        .item(&MenuItem::with_id(app, "stopall", "Stop all projects", true, None::<&str>)?)
        .item(&PredefinedMenuItem::separator(app)?)
        .item(&MenuItem::with_id(app, "quit", "Quit DevFlow", true, None::<&str>)?);
    b.build()
}

pub fn refresh() {
    let (Some(app), Some(tray)) = (APP.get(), TRAY.get()) else { return };
    let app = app.clone();
    let tray = tray.clone();
    // menu building calls into the runner; keep it off the emitting thread
    std::thread::spawn(move || {
        if let Ok(menu) = build_menu(&app) {
            let _ = tray.set_menu(Some(menu));
        }
    });
}

fn on_menu(app: &AppHandle, id: &str) {
    let host = devflow_core::host::host();
    match id {
        "show" => host.show_window(None),
        "network" => host.show_window(Some("/network")),
        "stopall" => {
            tauri::async_runtime::spawn(async {
                let _ = call("runner:stopAll", vec![]).await;
            });
        }
        "quit" => crate::request_quit(app.clone()),
        other => {
            if let Some(pid) = other.strip_prefix("start:") {
                let pid = pid.to_string();
                tauri::async_runtime::spawn(async move {
                    let _ = call("runner:start", vec![json!(pid)]).await;
                });
            } else if let Some(pid) = other.strip_prefix("stop:") {
                let pid = pid.to_string();
                tauri::async_runtime::spawn(async move {
                    let _ = call("runner:stop", vec![json!(pid)]).await;
                });
            } else if let Some(pid) = other.strip_prefix("open:") {
                host.show_window(Some(&format!("/projects/{pid}")));
            }
        }
    }
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let _ = APP.set(app.clone());
    let menu = build_menu(app)?;
    let mut b = TrayIconBuilder::with_id("main")
        .tooltip("DevFlow Manager")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| on_menu(app, ev.id().as_ref()))
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                if let Some(w) = tray.app_handle().get_webview_window("main") {
                    let _ = w.unminimize();
                    let _ = w.show();
                    let _ = w.set_focus();
                }
            }
        });
    if let Some(icon) = app.default_window_icon() {
        b = b.icon(icon.clone());
    }
    let tray = b.build(app)?;
    let _ = TRAY.set(tray);

    for ch in ["runner:status", "projects:changed"] {
        devflow_core::subscribe(ch, |_| refresh());
    }
    Ok(())
}
