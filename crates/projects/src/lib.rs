//! devflow-projects — port of the Electron main-process project features:
//!
//! * `electron/ipc/projects.ts`    → [`projects`] (projects:*, activity:list, settings:*,
//!   `internal:projects.importFromPath`)
//! * `electron/lib/detect.ts`      → [`detect`]
//! * `electron/lib/scanProjects.ts`→ [`scan`]
//! * `electron/lib/editor.ts`      → [`editor`]
//! * `electron/ipc/envfiles.ts`    → [`envfiles`] (env:*)
//! * `electron/ipc/backup.ts`      → [`backup`] (backup:*)
//! * `electron/ipc/connections.ts` → [`connections`] (connections:*)
//! * `electron/lib/docker.ts` + `electron/ipc/docker.ts` → [`docker`] (docker:*)
//! * `electron/lib/git.ts` + `electron/ipc/git.ts`       → [`git`] (git:*)
//! * Git workspace (branches, history, diffs, stashes, tags, `git:op`) → [`git_ops`]
//! * GitHub through the `gh` CLI (gh:*) → [`github`]
//! * `electron/lib/autostart.ts`   → [`autostart`]
//!
//! The `ports:*` channels that used to live in projects.ts are registered by
//! devflow-sys.

pub mod autostart;
pub mod backup;
pub mod connections;
pub mod detect;
pub mod docker;
pub mod editor;
pub mod envfiles;
mod exec;
pub mod inspect;
pub mod git;
pub mod git_ops;
pub mod github;
#[cfg(test)]
mod ipc_tests;
mod jsutil;
pub mod projects;
pub mod scan;

pub use detect::detect_project;
pub use projects::{import_project_from_path, notify_changed};

/// Register IPC handlers / event subscriptions. Called once before the window opens.
pub fn register() {
    projects::register();
    inspect::register();
    envfiles::register();
    backup::register();
    connections::register();
    docker::register();
    git::register();
    git_ops::register();
    github::register();
}

/// Start background work (pollers, servers). Called once after the window exists.
pub async fn start() {
    // main.ts: applyLoginItemSettings() once at startup, then autoStartProjects()
    autostart::apply_login_item_settings();
    autostart::spawn_auto_start();
}

/// Stop background work / child processes. Called once on quit.
pub async fn shutdown() {
    // never start more dev servers while the app is quitting
    autostart::cancel();
}
