//! Windows service plumbing: the SCM entry point (`service`), the shared
//! runtime used by `service` and `run`, and install/uninstall/start/stop.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use devflow_netproto::{SERVICE_DISPLAY_NAME, SERVICE_NAME};
use windows::core::PCWSTR;
use windows::Win32::Security::Authorization::{SetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode,
    ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult, ServiceStatusHandle};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::daemon::Daemon;
use crate::paths;
use crate::pipe::SecurityDescriptor;

pub const DESCRIPTION: &str =
    "DevFlow Manager network control: per-app traffic stats, blocking, bandwidth limits and connection routing.";
/// Data folder: SYSTEM/Administrators full control, Users read/execute — the
/// LocalSystem service loads WinDivert.dll from here, so users must not write.
/// Owner = Administrators, so a user who pre-created the folder cannot keep
/// implicit WRITE_DAC on it.
pub const DATA_DIR_SDDL: &str = "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";
/// Kernel-driver service the WinDivert DLL registers.
pub const WINDIVERT_DRIVER_SERVICE: &str = "WinDivert";

// ------------------------------------------------------------------ runtime

/// Daemon + pipe server on a tokio runtime (used by `service` and `run`).
pub struct Runner {
    rt: tokio::runtime::Runtime,
    daemon: Arc<Daemon>,
    stop_tx: tokio::sync::watch::Sender<bool>,
}

impl Runner {
    pub fn start() -> Result<Runner, String> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("netd-rt")
            .build()
            .map_err(|e| format!("tokio runtime: {e}"))?;
        let daemon = Daemon::start();
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let d = daemon.clone();
        rt.spawn(async move {
            if let Err(e) = crate::pipe::serve(d, stop_rx).await {
                log::error!("pipe server: {e}");
            }
        });
        Ok(Runner { rt, daemon, stop_tx })
    }

    /// Block until Ctrl+C (console `run` mode).
    pub fn wait_ctrl_c(&self) {
        self.rt.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
    }

    pub fn stop(self) {
        let _ = self.stop_tx.send(true);
        self.daemon.shutdown();
        self.rt.shutdown_timeout(Duration::from_secs(3));
    }
}

// ------------------------------------------------------------------ SCM entry

define_windows_service!(ffi_service_main, service_main);

/// `devflow-netd service` — only meaningful when started by the SCM.
pub fn run_dispatcher() -> Result<(), String> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
        .map_err(|e| format!("service dispatcher: {e} (the `service` command is started by the Service Control Manager; use `run` in a console)"))
}

fn service_main(_args: Vec<OsString>) {
    crate::logger::init(false);
    if let Err(e) = run_service() {
        log::error!("service failed: {e}");
    }
}

fn set_state(h: &ServiceStatusHandle, state: ServiceState, wait: Duration, checkpoint: u32) {
    let accept = if state == ServiceState::Running { ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN } else { ServiceControlAccept::empty() };
    let _ = h.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint,
        wait_hint: wait,
        process_id: None,
    });
}

fn run_service() -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let handler = move |ctrl| match ctrl {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = tx.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let h = service_control_handler::register(SERVICE_NAME, handler).map_err(|e| format!("register control handler: {e}"))?;
    set_state(&h, ServiceState::StartPending, Duration::from_secs(15), 1);
    let runner = match Runner::start() {
        Ok(r) => r,
        Err(e) => {
            let _ = h.set_service_status(ServiceStatus {
                service_type: ServiceType::OWN_PROCESS,
                current_state: ServiceState::Stopped,
                controls_accepted: ServiceControlAccept::empty(),
                exit_code: ServiceExitCode::ServiceSpecific(1),
                checkpoint: 0,
                wait_hint: Duration::default(),
                process_id: None,
            });
            return Err(e);
        }
    };
    set_state(&h, ServiceState::Running, Duration::default(), 0);
    let _ = rx.recv();
    log::info!("stop requested by the Service Control Manager");
    set_state(&h, ServiceState::StopPending, Duration::from_secs(40), 1);
    runner.stop();
    set_state(&h, ServiceState::Stopped, Duration::default(), 0);
    Ok(())
}

// ------------------------------------------------------------------ install / uninstall

fn scm_err(what: &str, e: windows_service::Error) -> String {
    if let windows_service::Error::Winapi(io) = &e {
        if io.raw_os_error() == Some(5) {
            return format!("{what}: access denied — administrator rights are required");
        }
    }
    format!("{what}: {e}")
}

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager, String> {
    ServiceManager::local_computer(None::<&str>, access).map_err(|e| scm_err("open Service Control Manager", e))
}

fn wait_state(svc: &windows_service::service::Service, want: ServiceState, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        let st = svc.query_status().map_err(|e| scm_err("query service", e))?;
        if st.current_state == want {
            return Ok(());
        }
        if want == ServiceState::Running && st.current_state == ServiceState::Stopped {
            let code = match st.exit_code {
                ServiceExitCode::Win32(c) => c,
                ServiceExitCode::ServiceSpecific(c) => c,
            };
            return Err(format!("service stopped right after starting (exit code {code}); see {}", paths::log_path().display()));
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for the service to become {want:?} (now {:?})", st.current_state));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn stop_and_wait(svc: &windows_service::service::Service, timeout: Duration) -> Result<(), String> {
    let st = svc.query_status().map_err(|e| scm_err("query service", e))?;
    if st.current_state == ServiceState::Stopped {
        return Ok(());
    }
    if st.current_state != ServiceState::StopPending {
        svc.stop().map_err(|e| scm_err("stop service", e))?;
    }
    wait_state(svc, ServiceState::Stopped, timeout)
}

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

/// Delete `p` at the next reboot (for files locked right now).
fn delete_on_reboot(p: &Path) -> Result<(), String> {
    let w = wide(p);
    // SAFETY: NUL-terminated path; NULL target = delete.
    unsafe { MoveFileExW(PCWSTR(w.as_ptr()), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) }.map_err(|e| format!("schedule delete {}: {e}", p.display()))
}

/// Lock the data folder down: owner Administrators, protected DACL that is
/// propagated to (and inherited by) its files.
pub fn secure_dir(dir: &Path) -> Result<(), String> {
    let sd = SecurityDescriptor::from_sddl(DATA_DIR_SDDL)?;
    let psd = PSECURITY_DESCRIPTOR(sd.as_ptr());
    let mut present = windows::core::BOOL::default();
    let mut defaulted = windows::core::BOOL::default();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut owner = PSID::default();
    // SAFETY: valid descriptor and out pointers; results point into `sd`.
    unsafe {
        GetSecurityDescriptorDacl(psd, &mut present, &mut dacl, &mut defaulted).map_err(|e| format!("read DACL: {e}"))?;
        GetSecurityDescriptorOwner(psd, &mut owner, &mut defaulted).map_err(|e| format!("read owner: {e}"))?;
    }
    let w = wide(dir);
    // SAFETY: NUL-terminated path; owner SID and DACL owned by `sd`, alive for the call.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            PCWSTR(w.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            Some(owner),
            None,
            Some(dacl as *const ACL),
            None,
        )
    };
    if rc.0 != 0 {
        return Err(format!("secure {}: {}", dir.display(), std::io::Error::from_raw_os_error(rc.0 as i32)));
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn same_content(a: &Path, b: &Path) -> bool {
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(ma), Ok(mb)) if ma.len() == mb.len() => matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y),
        _ => false,
    }
}

/// Put a fresh copy of `src` at `dst`. The old file is deleted first (so the
/// new one is created by us and inherits the folder's DACL, whoever owned the
/// old one); a locked destination (e.g. the loaded driver image) is renamed
/// aside and deleted at the next reboot — unless it is already identical.
fn install_file(src: &Path, dst: &Path) -> Result<(), String> {
    if same_file(src, dst) {
        return Ok(());
    }
    if dst.exists() && std::fs::remove_file(dst).is_err() {
        if same_content(src, dst) {
            return Ok(()); // in use but already current
        }
        let aside = dst.with_extension(format!("old-{}", crate::engine::now_ms()));
        std::fs::rename(dst, &aside).map_err(|e| format!("replace {} (in use): {e}", dst.display()))?;
        let _ = delete_on_reboot(&aside);
    }
    std::fs::copy(src, dst).map(|_| ()).map_err(|e| format!("copy {} → {}: {e}", src.display(), dst.display()))
}

fn remove_file(p: &Path) -> Result<(), String> {
    if !p.exists() {
        return Ok(());
    }
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(_) => delete_on_reboot(p),
    }
}

fn service_info(exe: PathBuf) -> ServiceInfo {
    ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: SERVICE_DISPLAY_NAME.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec!["service".into()],
        dependencies: vec![],
        account_name: None, // LocalSystem
        account_password: None,
    }
}

/// `install`: copy binaries to `%ProgramData%\DevFlow\netd\`, create or
/// update the service, start it. Safe to run over an existing install.
pub fn install() -> Result<(), String> {
    let src_dir = paths::exe_dir();
    let dest = paths::data_dir();
    std::fs::create_dir_all(&dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    secure_dir(&dest)?;
    let mgr = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::START | ServiceAccess::STOP | ServiceAccess::CHANGE_CONFIG;
    let existing = mgr.open_service(SERVICE_NAME, access).ok();
    if let Some(svc) = &existing {
        log::info!("install: stopping the existing service");
        stop_and_wait(svc, Duration::from_secs(30))?;
    }
    let exe_src = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let exe_dst = paths::installed_exe();
    install_file(&exe_src, &exe_dst)?;
    for name in [paths::DIVERT_DLL, paths::DIVERT_SYS] {
        let s = src_dir.join(name);
        if s.is_file() {
            install_file(&s, &dest.join(name))?;
        } else {
            // Never keep a WinDivert binary we did not just ship: the
            // LocalSystem service would load whatever sits there.
            remove_file(&dest.join(name))?;
            log::warn!("install: {name} not found next to the helper — the service will use the native backend");
        }
    }
    let info = service_info(exe_dst);
    let svc = match existing {
        Some(svc) => {
            svc.change_config(&info).map_err(|e| scm_err("update service", e))?;
            svc
        }
        None => mgr.create_service(&info, access).map_err(|e| scm_err("create service", e))?,
    };
    let _ = svc.set_description(DESCRIPTION);
    let actions = ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![
            ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(5) },
            ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(15) },
            ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(60) },
        ]),
    };
    svc.update_failure_actions(actions).map_err(|e| scm_err("set failure actions", e))?;
    let _ = svc.set_failure_actions_on_non_crash_failures(true);
    svc.start(&[] as &[&OsStr]).map_err(|e| scm_err("start service", e))?;
    wait_state(&svc, ServiceState::Running, Duration::from_secs(30))?;
    log::info!("install: service {SERVICE_NAME} running from {}", paths::installed_exe().display());
    Ok(())
}

/// `uninstall`: stop + delete the service, remove every DevFlow firewall rule
/// and QoS policy, restore interface metrics, delete the copied binaries
/// (config/usage/state/log are kept).
pub fn uninstall() -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    match manager(ServiceManagerAccess::CONNECT) {
        Ok(mgr) => {
            if let Ok(svc) = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE) {
                if let Err(e) = stop_and_wait(&svc, Duration::from_secs(30)) {
                    errors.push(e);
                }
                if let Err(e) = svc.delete() {
                    errors.push(scm_err("delete service", e));
                }
            }
            // Unload the WinDivert driver if nobody else uses it (best effort).
            if let Ok(drv) = mgr.open_service(WINDIVERT_DRIVER_SERVICE, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP) {
                let _ = drv.stop();
            }
        }
        Err(e) => errors.push(e),
    }
    if let Err(e) = devflow_netsys::firewall::clear_all() {
        errors.push(format!("firewall: {e}"));
    }
    if let Err(e) = crate::enforce::clear_all_qos() {
        errors.push(format!("QoS: {e}"));
    }
    if let Err(e) = crate::adapters::restore_all() {
        errors.push(format!("metrics: {e}"));
    }
    crate::etw::stop_stale();
    let dir = paths::data_dir();
    for name in [paths::EXE_NAME, paths::DIVERT_DLL, paths::DIVERT_SYS] {
        if let Err(e) = remove_file(&dir.join(name)) {
            errors.push(e);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

pub fn start() -> Result<(), String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::START).map_err(|e| scm_err("open service", e))?;
    if svc.query_status().map(|s| s.current_state == ServiceState::Running).unwrap_or(false) {
        return Ok(());
    }
    svc.start(&[] as &[&OsStr]).map_err(|e| scm_err("start service", e))?;
    wait_state(&svc, ServiceState::Running, Duration::from_secs(30))
}

pub fn stop() -> Result<(), String> {
    let mgr = manager(ServiceManagerAccess::CONNECT)?;
    let svc = mgr.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS | ServiceAccess::STOP).map_err(|e| scm_err("open service", e))?;
    stop_and_wait(&svc, Duration::from_secs(30))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_sddl_parses() {
        assert!(SecurityDescriptor::from_sddl(DATA_DIR_SDDL).is_ok());
    }

    #[test]
    fn service_info_shape() {
        let i = service_info(PathBuf::from(r"C:\ProgramData\DevFlow\netd\devflow-netd.exe"));
        assert_eq!(i.name, OsString::from(SERVICE_NAME));
        assert_eq!(i.launch_arguments, vec![OsString::from("service")]);
        assert_eq!(i.start_type, ServiceStartType::AutoStart);
        assert!(i.account_name.is_none(), "LocalSystem");
    }

    #[test]
    fn install_file_copies_and_skips_identical() {
        let dir = std::env::temp_dir().join(format!("netd-install-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.bin"), dir.join("b.bin"));
        std::fs::write(&a, b"one").unwrap();
        install_file(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"one");
        std::fs::write(&a, b"two!").unwrap();
        install_file(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"two!");
        install_file(&a, &a).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }
}
