//! The UI host behind a trait so feature crates never depend on Tauri.
//!
//! The app crate installs a concrete implementation once at startup with
//! [`set_host`]. Everything here may be called from any thread. Dialog methods
//! BLOCK until the user answers — call them from a blocking context
//! (`registry::handle_blocking` handlers or `tokio::task::spawn_blocking`),
//! never directly on an async executor thread.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageKind {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct FileFilter {
    pub name: String,
    pub extensions: Vec<String>,
}

impl FileFilter {
    pub fn new(name: &str, extensions: &[&str]) -> Self {
        Self { name: name.to_string(), extensions: extensions.iter().map(|s| s.to_string()).collect() }
    }
}

pub trait Host: Send + Sync + 'static {
    /// Deliver an event to the renderer. `args` is the positional argument list
    /// the renderer callback receives (`api.onX((a, b) => …)`).
    fn emit(&self, channel: &str, args: &[Value]);

    /// Persistent per-user data directory (Electron's `app.getPath('userData')`,
    /// i.e. `%APPDATA%\DevFlow Manager`). Created on demand.
    fn data_dir(&self) -> PathBuf;
    /// Directory with bundled resources (icons, helper binaries) if any.
    fn resource_dir(&self) -> Option<PathBuf>;
    /// Path of the running executable.
    fn exe_path(&self) -> PathBuf;
    /// App version (`package.json` / `tauri.conf.json` version).
    fn app_version(&self) -> String;
    /// True for installed/packaged builds, false for `tauri dev`.
    fn is_packaged(&self) -> bool;

    fn pick_folder(&self, title: &str, default_dir: Option<&Path>) -> Option<PathBuf>;
    fn pick_file(&self, title: &str, filters: &[FileFilter], default_dir: Option<&Path>) -> Option<PathBuf>;
    fn save_file(&self, title: &str, default_name: &str, filters: &[FileFilter]) -> Option<PathBuf>;
    /// Two-button confirm dialog; returns true when the OK button was chosen.
    fn confirm(&self, kind: MessageKind, title: &str, message: &str, ok_label: &str, cancel_label: &str) -> bool;
    /// One-button message dialog.
    fn message(&self, kind: MessageKind, title: &str, message: &str);

    /// Open a file/folder with its default handler (Electron `shell.openPath`).
    fn open_path(&self, path: &Path) -> Result<(), String>;
    /// Open an http(s) URL in the default browser.
    fn open_url(&self, url: &str) -> Result<(), String>;
    /// Show a file in Explorer with it selected.
    fn reveal_path(&self, path: &Path) -> Result<(), String>;
    fn clipboard_write(&self, text: &str) -> Result<(), String>;

    /// OS toast. `route` (e.g. `/projects/abc`) is navigated to when clicked
    /// where the platform supports click handling.
    fn notify(&self, title: &str, body: &str, route: Option<&str>);
    /// True when the main window is visible AND focused.
    fn window_focused(&self) -> bool;
    /// Show + focus the main window, optionally navigating the renderer.
    fn show_window(&self, route: Option<&str>);

    /// Register/unregister the app in the OS startup list.
    fn set_login_item(&self, enabled: bool, start_hidden: bool) -> Result<(), String>;

    /// Quit the whole app (runs the normal shutdown sequence).
    fn quit(&self);
    /// Quit without the shutdown sequence (used right after spawning an installer).
    fn exit_now(&self, code: i32);
}

static HOST: OnceLock<Box<dyn Host>> = OnceLock::new();

pub fn set_host(host: Box<dyn Host>) {
    if HOST.set(host).is_err() {
        log::warn!("devflow-core: host already installed");
    }
}

/// The installed host. Panics if called before the app installed one; feature
/// crates only run after `set_host`, so this never fires in practice. Unit
/// tests can install [`NullHost`].
pub fn host() -> &'static dyn Host {
    HOST.get().map(|b| b.as_ref()).expect("devflow-core: host not installed")
}

pub fn try_host() -> Option<&'static dyn Host> {
    HOST.get().map(|b| b.as_ref())
}

/// Headless host for unit tests: no UI, data dir in the system temp folder.
pub struct NullHost {
    pub data_dir: PathBuf,
}

impl Default for NullHost {
    fn default() -> Self {
        Self { data_dir: std::env::temp_dir().join("devflow-test") }
    }
}

impl Host for NullHost {
    fn emit(&self, _channel: &str, _args: &[Value]) {}
    fn data_dir(&self) -> PathBuf {
        let _ = std::fs::create_dir_all(&self.data_dir);
        self.data_dir.clone()
    }
    fn resource_dir(&self) -> Option<PathBuf> {
        None
    }
    fn exe_path(&self) -> PathBuf {
        std::env::current_exe().unwrap_or_default()
    }
    fn app_version(&self) -> String {
        "0.0.0-test".into()
    }
    fn is_packaged(&self) -> bool {
        false
    }
    fn pick_folder(&self, _: &str, _: Option<&Path>) -> Option<PathBuf> {
        None
    }
    fn pick_file(&self, _: &str, _: &[FileFilter], _: Option<&Path>) -> Option<PathBuf> {
        None
    }
    fn save_file(&self, _: &str, _: &str, _: &[FileFilter]) -> Option<PathBuf> {
        None
    }
    fn confirm(&self, _: MessageKind, _: &str, _: &str, _: &str, _: &str) -> bool {
        false
    }
    fn message(&self, _: MessageKind, _: &str, _: &str) {}
    fn open_path(&self, _: &Path) -> Result<(), String> {
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn reveal_path(&self, _: &Path) -> Result<(), String> {
        Ok(())
    }
    fn clipboard_write(&self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: Option<&str>) {}
    fn window_focused(&self) -> bool {
        false
    }
    fn show_window(&self, _: Option<&str>) {}
    fn set_login_item(&self, _: bool, _: bool) -> Result<(), String> {
        Ok(())
    }
    fn quit(&self) {}
    fn exit_now(&self, code: i32) {
        std::process::exit(code)
    }
}
