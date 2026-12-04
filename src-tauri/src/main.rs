//! DevFlow Manager — Tauri shell.
//!
//! All app logic lives in the `crates/*` feature crates and is reached from the
//! renderer through ONE command, `ipc_invoke(channel, args)`, which dispatches
//! to the handler registry in devflow-core. The renderer bridge
//! (`src/lib/tauri-bridge.ts`) exposes the same `window.api` object the
//! Electron preload used, so the React code is unchanged.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod host;
mod notify;
mod tray;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use devflow_core::{handle, json, Args, Value};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

static QUITTING: AtomicBool = AtomicBool::new(false);
static APP: OnceLock<AppHandle> = OnceLock::new();

/// Renderer → backend: every `window.api.*` call lands here.
#[tauri::command]
async fn ipc_invoke(channel: String, args: Option<Vec<Value>>) -> Result<Value, String> {
    // Trial over with no license, or a Pro feature on a plan without it.
    devflow_core::license::gate_channel(&channel)?;
    devflow_core::call(&channel, args.unwrap_or_default()).await
}

/// Fire-and-forget variant (`ipcRenderer.send`), e.g. terminal keystrokes.
#[tauri::command]
fn ipc_send(channel: String, args: Option<Vec<Value>>) {
    if let Err(e) = devflow_core::license::gate_channel(&channel) {
        log::debug!("ipc_send {channel} refused: {e}");
        return;
    }
    // Terminal keystrokes must keep their order: queue them synchronously
    // (a task per call could reorder consecutive writes).
    if channel == "term:write" {
        let a = Args::new(args.unwrap_or_default());
        if let (Ok(id), Ok(data)) = (a.str(0), a.str(1)) {
            devflow_runner::write_terminal(&id, data);
        }
        return;
    }
    tauri::async_runtime::spawn(async move {
        if let Err(e) = devflow_core::call(&channel, args.unwrap_or_default()).await {
            log::debug!("ipc_send {channel}: {e}");
        }
    });
}

/// Graceful quit: stop dev servers, terminals, proxy, network watchers, then exit.
pub fn request_quit(app: AppHandle) {
    if QUITTING.swap(true, Ordering::SeqCst) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        shutdown_all().await;
        app.exit(0);
    });
}

async fn shutdown_all() {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(8), async {
        devflow_runner::shutdown().await;
        devflow_scaffold::shutdown().await;
        devflow_build::shutdown().await;
        devflow_projects::shutdown().await;
        devflow_account::shutdown().await;
        devflow_net::shutdown().await;
        devflow_data::shutdown().await;
        devflow_docker::shutdown().await;
        devflow_remote::shutdown().await;
        devflow_sys::shutdown().await;
    })
    .await;
}

fn register_all() {
    devflow_sys::register();
    devflow_projects::register();
    devflow_runner::register();
    devflow_scaffold::register();
    devflow_build::register();
    devflow_account::register();
    devflow_net::register();
    devflow_data::register();
    devflow_docker::register();
    devflow_remote::register();
    register_shell_handlers();
}

/// Handlers that need the window or are pure host passthroughs.
fn register_shell_handlers() {
    fn win() -> Option<tauri::WebviewWindow> {
        APP.get().and_then(|a| a.get_webview_window("main"))
    }
    handle("window:minimize", |_a: Args| async move {
        if let Some(w) = win() {
            let _ = w.minimize();
        }
        Ok(Value::Null)
    });
    handle("window:toggleMaximize", |_a: Args| async move {
        let Some(w) = win() else { return Ok(false) };
        if w.is_maximized().unwrap_or(false) {
            let _ = w.unmaximize();
        } else {
            let _ = w.maximize();
        }
        Ok(w.is_maximized().unwrap_or(false))
    });
    handle("window:isMaximized", |_a: Args| async move {
        Ok(win().map(|w| w.is_maximized().unwrap_or(false)).unwrap_or(false))
    });
    handle("window:close", |_a: Args| async move {
        if let Some(w) = win() {
            let _ = w.close();
        }
        Ok(Value::Null)
    });
    handle("system:openExternal", |a: Args| async move {
        let url = a.str(0)?;
        if url.starts_with("http://") || url.starts_with("https://") {
            devflow_core::host::host().open_url(&url)?;
        }
        Ok(Value::Null)
    });
    devflow_core::handle_blocking("system:pickFolder", |a: Args| {
        let title = a.opt_str(0).unwrap_or_else(|| "Select a folder".into());
        Ok(devflow_core::host::host().pick_folder(&title, None).map(|p| p.to_string_lossy().into_owned()))
    });
    handle("app:info", |_a: Args| async move {
        let h = devflow_core::host::host();
        Ok(json!({
            "version": h.app_version(),
            "packaged": h.is_packaged(),
            "dataDir": h.data_dir(),
            "runtime": "tauri",
        }))
    });
}

#[cfg(test)]
mod tests {
    /// Every channel the renderer bridge can invoke must have a Rust handler.
    #[test]
    fn every_bridge_channel_has_a_handler() {
        let tmp = std::env::temp_dir().join(format!("devflow-channel-test-{}", std::process::id()));
        devflow_core::host::set_host(Box::new(devflow_core::host::NullHost { data_dir: tmp.clone() }));
        super::register_all();

        let bridge = include_str!("../../src/lib/tauri-bridge.ts");
        let re_like = |prefix: &str| -> Vec<String> {
            bridge
                .match_indices(prefix)
                .filter_map(|(i, _)| {
                    let rest = &bridge[i + prefix.len()..];
                    rest.find('\'').map(|end| rest[..end].to_string())
                })
                .collect()
        };
        let mut wanted: Vec<String> = re_like("inv('");
        wanted.extend(re_like("snd('"));
        wanted.sort();
        wanted.dedup();
        assert!(wanted.len() > 100, "bridge parse failed: {} channels", wanted.len());

        let missing: Vec<&String> = wanted.iter().filter(|c| !devflow_core::registry::has_handler(c)).collect();
        let _ = std::fs::remove_dir_all(&tmp);
        assert!(missing.is_empty(), "{} renderer channels have no Rust handler:\n{:#?}", missing.len(), missing);
    }
}

fn on_close_requested(window: &tauri::Window, api: &tauri::CloseRequestApi) {
    if window.label() != "main" || QUITTING.load(Ordering::SeqCst) {
        return;
    }
    if devflow_core::runtime::flag("quittingForUpdate") {
        return;
    }
    // A required update is mid-download/apply — hide so it can finish.
    if devflow_core::runtime::flag("updateRequiredActive") {
        api.prevent_close();
        let _ = window.hide();
        return;
    }
    api.prevent_close();
    if devflow_core::store::settings().close_to_tray {
        let _ = window.hide();
    } else {
        request_quit(window.app_handle().clone());
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let start_hidden = std::env::args().any(|a| a == "--hidden");

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .invoke_handler(tauri::generate_handler![ipc_invoke, ipc_send])
        .setup(move |app| {
            let handle = app.handle().clone();
            let _ = APP.set(handle.clone());
            devflow_core::host::set_host(Box::new(host::TauriHost { app: handle.clone() }));
            devflow_core::store::init();
            register_all();
            notify::start();
            if let Err(e) = tray::create(&handle) {
                log::warn!("tray: {e}");
            }

            if let Some(w) = app.get_webview_window("main") {
                if !start_hidden {
                    let _ = w.show();
                    let _ = w.set_focus();
                }
                // keep the custom title bar's maximize icon in sync
                let w2 = w.clone();
                let last = std::sync::Arc::new(AtomicBool::new(false));
                w.on_window_event(move |ev| {
                    if let WindowEvent::Resized(_) = ev {
                        let m = w2.is_maximized().unwrap_or(false);
                        if last.swap(m, Ordering::Relaxed) != m {
                            let _ = w2.emit("window:maximized", [m]);
                        }
                    }
                });
            }

            tauri::async_runtime::spawn(async move {
                devflow_sys::start().await;
                devflow_account::start().await;
                devflow_projects::start().await;
                devflow_runner::start().await;
                devflow_scaffold::start().await;
                devflow_build::start().await;
                devflow_net::start().await;
                devflow_data::start().await;
                devflow_docker::start().await;
                devflow_remote::start().await;
            });
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => on_close_requested(window, api),
            // crates react to the window regaining focus (e.g. license refresh-if-due)
            WindowEvent::Focused(true) => devflow_core::emit("app:focused", vec![]),
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("error while building DevFlow Manager");

    app.run(|app, event| {
        if let RunEvent::ExitRequested { api, code, .. } = event {
            // Window-close path already ran the graceful shutdown; an exit
            // request without a code (last window gone) is turned into one.
            if code.is_none() && !QUITTING.load(Ordering::SeqCst) {
                api.prevent_exit();
                request_quit(app.clone());
            }
        }
    });
}
