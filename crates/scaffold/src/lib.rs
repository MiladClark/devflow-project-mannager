//! devflow-scaffold — new-project scaffolder, Apps & Tools install/uninstall
//! and local database services (port of `electron/ipc/scaffold.ts`, the
//! install half of `electron/lib/tools.ts` + `electron/ipc/tools.ts`, and
//! `electron/lib/services.ts`).
//!
//! IPC channels registered here:
//! * `scaffold:create`, `scaffold:cancel`, `scaffold:input` — event `scaffold:log`
//! * `tools:install`, `tools:uninstall`, `tools:cancelInstall`, `tools:installStates`
//!   — events `tools:installLog`, `tools:installState` (`tools:detect` is devflow-sys')
//! * `services:list`, `services:action`

pub mod install;
pub mod scaffold;
pub mod services;
pub mod text;

/// Register IPC handlers / event subscriptions. Called once before the window opens.
pub fn register() {
    scaffold::register();
    install::register();
    services::register();
}

/// Start background work (pollers, servers). Called once after the window exists.
pub async fn start() {}

/// Stop background work / child processes. Called once on quit: kills a
/// running scaffold command and every running installer (whole process trees).
pub async fn shutdown() {
    let work = async {
        tokio::join!(scaffold::shutdown(), install::shutdown());
    };
    let _ = tokio::time::timeout(std::time::Duration::from_secs(4), work).await;
}
