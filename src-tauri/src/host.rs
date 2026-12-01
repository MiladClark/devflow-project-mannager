//! Tauri implementation of `devflow_core::host::Host`.

use std::path::{Path, PathBuf};

use devflow_core::host::{FileFilter, Host, MessageKind};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_opener::OpenerExt;

pub struct TauriHost {
    pub app: AppHandle,
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "DevFlow Manager";

fn dialog_kind(k: MessageKind) -> MessageDialogKind {
    match k {
        MessageKind::Info => MessageDialogKind::Info,
        MessageKind::Warning => MessageDialogKind::Warning,
        MessageKind::Error => MessageDialogKind::Error,
    }
}

impl TauriHost {
    fn main_window(&self) -> Option<tauri::WebviewWindow> {
        self.app.get_webview_window("main")
    }
}

impl Host for TauriHost {
    fn emit(&self, channel: &str, args: &[Value]) {
        if let Err(e) = self.app.emit(channel, args) {
            log::debug!("emit {channel} failed: {e}");
        }
    }

    fn data_dir(&self) -> PathBuf {
        // Same folder the Electron build used (`app.getPath('userData')`), so
        // existing projects, settings and license files carry over.
        // DEVFLOW_DATA_DIR overrides it (testing a build side by side with an
        // installed copy without both writing the same store file).
        let dir = std::env::var_os("DEVFLOW_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("DevFlow Manager"));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    fn resource_dir(&self) -> Option<PathBuf> {
        self.app.path().resource_dir().ok()
    }

    fn exe_path(&self) -> PathBuf {
        std::env::current_exe().unwrap_or_default()
    }

    fn app_version(&self) -> String {
        self.app.package_info().version.to_string()
    }

    fn is_packaged(&self) -> bool {
        !cfg!(debug_assertions)
    }

    fn pick_folder(&self, title: &str, default_dir: Option<&Path>) -> Option<PathBuf> {
        let mut b = self.app.dialog().file().set_title(title);
        if let Some(w) = self.main_window() {
            b = b.set_parent(&w);
        }
        if let Some(d) = default_dir {
            b = b.set_directory(d);
        }
        b.blocking_pick_folder().and_then(|p| p.into_path().ok())
    }

    fn pick_file(&self, title: &str, filters: &[FileFilter], default_dir: Option<&Path>) -> Option<PathBuf> {
        let mut b = self.app.dialog().file().set_title(title);
        if let Some(w) = self.main_window() {
            b = b.set_parent(&w);
        }
        for f in filters {
            let exts: Vec<&str> = f.extensions.iter().map(|s| s.as_str()).collect();
            b = b.add_filter(&f.name, &exts);
        }
        if let Some(d) = default_dir {
            b = b.set_directory(d);
        }
        b.blocking_pick_file().and_then(|p| p.into_path().ok())
    }

    fn save_file(&self, title: &str, default_name: &str, filters: &[FileFilter]) -> Option<PathBuf> {
        let mut b = self.app.dialog().file().set_title(title).set_file_name(default_name);
        if let Some(w) = self.main_window() {
            b = b.set_parent(&w);
        }
        for f in filters {
            let exts: Vec<&str> = f.extensions.iter().map(|s| s.as_str()).collect();
            b = b.add_filter(&f.name, &exts);
        }
        b.blocking_save_file().and_then(|p| p.into_path().ok())
    }

    fn confirm(&self, kind: MessageKind, title: &str, message: &str, ok_label: &str, cancel_label: &str) -> bool {
        let mut b = self
            .app
            .dialog()
            .message(message)
            .title(title)
            .kind(dialog_kind(kind))
            .buttons(MessageDialogButtons::OkCancelCustom(ok_label.to_string(), cancel_label.to_string()));
        if let Some(w) = self.main_window() {
            b = b.parent(&w);
        }
        b.blocking_show()
    }

    fn message(&self, kind: MessageKind, title: &str, message: &str) {
        let mut b = self.app.dialog().message(message).title(title).kind(dialog_kind(kind));
        if let Some(w) = self.main_window() {
            b = b.parent(&w);
        }
        b.blocking_show();
    }

    fn open_path(&self, path: &Path) -> Result<(), String> {
        self.app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        if !(url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:")) {
            return Err("Only http(s) URLs can be opened".into());
        }
        self.app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
    }

    fn reveal_path(&self, path: &Path) -> Result<(), String> {
        self.app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
    }

    fn clipboard_write(&self, text: &str) -> Result<(), String> {
        self.app.clipboard().write_text(text.to_string()).map_err(|e| e.to_string())
    }

    fn notify(&self, title: &str, body: &str, _route: Option<&str>) {
        // Windows toasts from tauri-plugin-notification have no click callback,
        // so the route is not used here; the in-app notification bell still
        // links to it.
        let _ = self.app.notification().builder().title(title).body(body).show();
    }

    fn window_focused(&self) -> bool {
        self.main_window()
            .map(|w| w.is_visible().unwrap_or(false) && w.is_focused().unwrap_or(false))
            .unwrap_or(false)
    }

    fn show_window(&self, route: Option<&str>) {
        if let Some(w) = self.main_window() {
            let _ = w.unminimize();
            let _ = w.show();
            let _ = w.set_focus();
        }
        if let Some(r) = route {
            let _ = self.app.emit("app:navigate", [r]);
        }
    }

    fn set_login_item(&self, enabled: bool, start_hidden: bool) -> Result<(), String> {
        if !self.is_packaged() {
            // in dev this would register the debug binary — only meaningful when installed
            return Ok(());
        }
        let exe = self.exe_path();
        let out = if enabled {
            let mut data = format!("\"{}\"", exe.display());
            if start_hidden {
                data.push_str(" --hidden");
            }
            devflow_core::proc::run_blocking(
                "reg",
                &["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &data, "/f"],
                None,
                std::time::Duration::from_secs(10),
            )
        } else {
            devflow_core::proc::run_blocking(
                "reg",
                &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"],
                None,
                std::time::Duration::from_secs(10),
            )
        };
        if enabled && !out.ok() {
            return Err(out.combined());
        }
        Ok(())
    }

    fn quit(&self) {
        crate::request_quit(self.app.clone());
    }

    fn exit_now(&self, code: i32) {
        self.app.exit(code);
    }
}
