//! `NetEngineStatus` assembly + change notifications (`net:status`).

use devflow_netproto::{Capabilities, DriverState, EngineMode, NetEngineStatus, ServiceState, ServiceStatus};

use crate::state::state;
use crate::{client, helper};

#[derive(Debug, Clone)]
pub struct StatusInput {
    /// From the Service Control Manager.
    pub scm: ServiceState,
    /// The pipe is connected (the engine is reachable).
    pub connected: bool,
    /// `getStatus` result (only meaningful while connected).
    pub svc: Option<ServiceStatus>,
    pub helper_path: Option<String>,
    pub helper_version: Option<String>,
    pub elevated: bool,
}

pub fn monitor_only() -> Capabilities {
    Capabilities { monitor: true, ..Default::default() }
}

pub fn assemble(i: StatusInput) -> NetEngineStatus {
    let platform_supported = cfg!(windows);
    let svc = if i.connected { i.svc.clone() } else { None };
    // reachable over the pipe = running, whatever the SCM says (e.g. a dev
    // build of the service started from a console)
    let service = if i.connected { ServiceState::Running } else { i.scm };
    let service_version = svc.as_ref().map(|s| s.version.clone()).filter(|v| !v.is_empty());
    let service_outdated = match (&service_version, &i.helper_version) {
        (Some(s), Some(h)) => !helper::same_version(s, h),
        _ => false,
    };
    let capabilities = svc.as_ref().map(|s| s.capabilities.clone()).unwrap_or_else(monitor_only);
    let driver = svc.as_ref().map(|s| s.driver).unwrap_or(DriverState::Unknown);
    let driver_error = svc.as_ref().and_then(|s| s.driver_error.clone()).filter(|e| !e.is_empty());
    let engine_mode = svc.as_ref().map(|s| s.engine_mode).unwrap_or(EngineMode::Off);
    let backend = capabilities.backend.clone().unwrap_or_default();

    let message: Option<String> = if !platform_supported {
        Some("Network control is only available on Windows.".into())
    } else if !i.connected {
        match service {
            ServiceState::NotInstalled if i.helper_path.is_none() => Some(format!(
                "Monitoring only. The network helper ({}) is missing — reinstall DevFlow to enable blocking, limits and routing.",
                helper::HELPER_EXE
            )),
            ServiceState::NotInstalled => Some(
                "Monitoring only. Install the network engine to block, limit and route apps (Windows asks for administrator approval once)."
                    .into(),
            ),
            ServiceState::Stopped => Some("The network engine is stopped — start it to apply blocks, limits and routing.".into()),
            ServiceState::Starting => Some("The network engine is starting…".into()),
            ServiceState::Running => Some("Connecting to the network engine…".into()),
            ServiceState::Unknown => Some("Could not query the network engine service.".into()),
        }
    } else if service_outdated {
        Some(format!(
            "The network engine is out of date (installed {}, bundled {}) — reinstall it to update.",
            service_version.clone().unwrap_or_default(),
            i.helper_version.clone().unwrap_or_default()
        ))
    } else if backend == "native" {
        let why = match (&driver, &driver_error) {
            (DriverState::Error | DriverState::Missing, Some(e)) => format!(" ({e})"),
            _ => String::new(),
        };
        Some(format!(
            "Compatibility mode: live stats, blocking and upload limits work. Download limits and per-app routing need the WinDivert packet driver, which could not be used{why} — antivirus software may have blocked it."
        ))
    } else if matches!(driver, DriverState::Error | DriverState::Missing) {
        Some(match &driver_error {
            Some(e) => format!("The packet driver could not be loaded: {e}"),
            None => "The packet driver could not be loaded — limits and routing are unavailable.".into(),
        })
    } else {
        None
    };

    NetEngineStatus {
        platform_supported,
        service,
        service_version,
        service_outdated,
        driver,
        driver_error,
        engine_mode,
        helper_found: i.helper_path.is_some(),
        helper_path: i.helper_path,
        elevated: i.elevated,
        capabilities,
        message,
    }
}

/// Gather inputs (blocking parts on the blocking pool) and assemble.
pub async fn compute() -> NetEngineStatus {
    let connected = client::is_connected();
    let svc = client::service_status();
    let blocking = tokio::task::spawn_blocking(|| {
        let scm = helper::scm_state();
        let helper = helper::find_helper();
        let version = helper.as_deref().and_then(helper::helper_version);
        (scm, helper.map(|p| p.to_string_lossy().into_owned()), version, devflow_netsys::is_elevated())
    })
    .await;
    let (scm, helper_path, helper_version, elevated) = blocking.unwrap_or((ServiceState::Unknown, None, None, false));
    assemble(StatusInput { scm, connected, svc, helper_path, helper_version, elevated })
}

/// Recompute; emit `net:status` when it differs from the last emitted one.
pub async fn refresh_and_emit() -> NetEngineStatus {
    let s = compute().await;
    let changed = {
        let mut last = state().last_status.lock();
        let changed = last.as_ref() != Some(&s);
        *last = Some(s.clone());
        changed
    };
    if changed {
        devflow_core::emit!("net:status", s);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(scm: ServiceState) -> StatusInput {
        StatusInput {
            scm,
            connected: false,
            svc: None,
            helper_path: Some(r"C:\Program Files\DevFlow\devflow-netd.exe".into()),
            helper_version: Some("0.2.0".into()),
            elevated: false,
        }
    }

    fn svc(version: &str, backend: Option<&str>, driver: DriverState) -> ServiceStatus {
        ServiceStatus {
            version: version.into(),
            protocol: 1,
            driver,
            driver_error: if driver == DriverState::Ok { None } else { Some("access denied".into()) },
            engine_mode: EngineMode::Intercept,
            uptime_secs: 5,
            config_rev: 3,
            capabilities: Capabilities {
                monitor: true,
                block: true,
                limit: true,
                route: backend == Some("windivert"),
                adapters: true,
                limit_download: backend == Some("windivert"),
                backend: backend.map(|b| b.to_string()),
            },
        }
    }

    #[test]
    fn not_installed_is_monitor_only() {
        let s = assemble(input(ServiceState::NotInstalled));
        assert_eq!(s.service, ServiceState::NotInstalled);
        assert!(s.helper_found);
        assert_eq!(s.capabilities, monitor_only());
        assert_eq!(s.capabilities.backend, None);
        assert_eq!((s.driver, s.engine_mode), (DriverState::Unknown, EngineMode::Off));
        assert!(s.message.unwrap().contains("Install the network engine"));
        let mut i = input(ServiceState::NotInstalled);
        i.helper_path = None;
        let s = assemble(i);
        assert!(!s.helper_found && s.message.unwrap().contains("missing"));
    }

    #[test]
    fn running_but_not_connected() {
        let mut i = input(ServiceState::Running);
        i.svc = Some(svc("0.2.0", Some("windivert"), DriverState::Ok)); // stale, ignored
        let s = assemble(i);
        assert_eq!(s.service, ServiceState::Running);
        assert_eq!(s.service_version, None);
        assert_eq!(s.capabilities, monitor_only());
        assert!(s.message.unwrap().contains("Connecting"));
    }

    #[test]
    fn connected_full() {
        let mut i = input(ServiceState::NotInstalled); // dev: console-run service
        i.connected = true;
        i.svc = Some(svc("0.2.0", Some("windivert"), DriverState::Ok));
        let s = assemble(i);
        assert_eq!(s.service, ServiceState::Running);
        assert_eq!(s.service_version.as_deref(), Some("0.2.0"));
        assert!(!s.service_outdated);
        assert!(s.capabilities.route && s.capabilities.limit_download);
        assert_eq!(s.message, None);
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(json["service"], "running");
        assert_eq!(json["capabilities"]["backend"], "windivert");
    }

    #[test]
    fn outdated_and_native() {
        let mut i = input(ServiceState::Running);
        i.connected = true;
        i.svc = Some(svc("0.1.9", Some("windivert"), DriverState::Ok));
        let s = assemble(i.clone());
        assert!(s.service_outdated);
        assert!(s.message.unwrap().contains("out of date"));
        i.svc = Some(svc("0.2.0", Some("native"), DriverState::Error));
        let s = assemble(i);
        assert!(!s.service_outdated);
        let m = s.message.unwrap();
        assert!(m.contains("WinDivert") && m.contains("access denied") && m.contains("antivirus"));
        assert_eq!(s.driver_error.as_deref(), Some("access denied"));
    }

    #[test]
    fn stopped_and_starting() {
        assert!(assemble(input(ServiceState::Stopped)).message.unwrap().contains("stopped"));
        assert!(assemble(input(ServiceState::Starting)).message.unwrap().contains("starting"));
    }
}
