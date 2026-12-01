//! Port availability (port of `electron/lib/ports.ts`) and the `ports:*` IPC
//! handlers (registered from electron/ipc/projects.ts in the TS app).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener};

use devflow_core::{handle, store, Args};
use serde::Deserialize;

use crate::port_owner::{get_port_owner, list_occupied_ports, takeover_port};
use crate::types::{PortCheck, PortStatusOverview};

/// Try to listen on `ip:port` and close again (`probe`). True when the bind
/// succeeded, i.e. nothing else holds that address.
pub fn probe(port: u16, ip: IpAddr) -> bool {
    TcpListener::bind(SocketAddr::new(ip, port)).is_ok()
}

/// `isPortFree(port)` — dev servers may bind either stack, so the port is
/// only free if both `127.0.0.1` and `::1` can be bound.
pub async fn is_port_free(port: u16) -> bool {
    is_port_free_sync(port)
}

/// Blocking-context version of [`is_port_free`] (binding is instantaneous).
pub fn is_port_free_sync(port: u16) -> bool {
    let v4 = probe(port, IpAddr::V4(Ipv4Addr::LOCALHOST));
    let v6 = probe(port, IpAddr::V6(Ipv6Addr::LOCALHOST));
    v4 && v6
}

/// Pure part of [`check_port`]: is `port` reserved, and which other project
/// (by name) is configured for it. `projects` = `(id, name, preferredPort ?? defaultPort)`.
pub fn port_usage<'a>(
    port: u16,
    reserved_ports: &[u16],
    projects: impl IntoIterator<Item = (&'a str, &'a str, u16)>,
    exclude_project_id: Option<&str>,
) -> (bool, Option<String>) {
    let reserved = reserved_ports.contains(&port);
    let owner = projects
        .into_iter()
        .find(|(id, _, p)| Some(*id) != exclude_project_id && *p == port)
        .map(|(_, name, _)| name.to_string());
    (reserved, owner)
}

/// `checkPort(port, excludeProjectId)` — free/reserved state of a port and
/// the name of another project (not `exclude_project_id`) configured for it.
pub async fn check_port(port: u16, exclude_project_id: Option<&str>) -> PortCheck {
    let settings = store::settings();
    let projects = store::projects();
    let (reserved, used_by_project) = port_usage(
        port,
        &settings.reserved_ports,
        projects.iter().map(|p| (p.id.as_str(), p.name.as_str(), p.port())),
        exclude_project_id,
    );
    let free = is_port_free(port).await;
    PortCheck { port, free, reserved, used_by_project }
}

/// `getPortStatusOverview()` — reserved ports (ascending) + every LISTENING port.
pub async fn get_port_status_overview() -> PortStatusOverview {
    let mut reserved = store::settings().reserved_ports;
    reserved.sort_unstable();
    let occupied = list_occupied_ports().await;
    PortStatusOverview { reserved, occupied }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TakeoverOpts {
    #[serde(default)]
    skip_confirm: Option<bool>,
}

pub(crate) fn register() {
    // ports:check (port, excludeProjectId?) → PortCheck
    handle("ports:check", |a: Args| async move {
        let port: u16 = a.get(0)?;
        let exclude = a.opt_str(1);
        Ok(check_port(port, exclude.as_deref()).await)
    });
    // ports:status () → PortStatusOverview
    handle("ports:status", |_a: Args| async move { Ok(get_port_status_overview().await) });
    // ports:owner (port) → PortOwner | null
    handle("ports:owner", |a: Args| async move {
        let port: u16 = a.get(0)?;
        Ok(get_port_owner(port).await)
    });
    // ports:takeover (port, { skipConfirm? }?) → { ok, error? }
    handle("ports:takeover", |a: Args| async move {
        let port: u16 = a.get(0)?;
        let opts: TakeoverOpts = a.opt(1).unwrap_or_default();
        Ok(takeover_port(port, opts.skip_confirm.unwrap_or(false)).await)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage() {
        let projects = [("a", "Alpha", 3000), ("b", "Beta", 5173)];
        let (reserved, owner) = port_usage(3000, &[3000, 3001], projects, None);
        assert!(reserved);
        assert_eq!(owner.as_deref(), Some("Alpha"));
        let (_, owner) = port_usage(3000, &[], projects, Some("a"));
        assert_eq!(owner, None);
        let (reserved, owner) = port_usage(5173, &[3000], projects, Some("a"));
        assert!(!reserved);
        assert_eq!(owner.as_deref(), Some("Beta"));
    }

    #[test]
    fn probing() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(!probe(port, IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_port_free_sync(port));
        drop(l);
        assert!(probe(port, IpAddr::V4(Ipv4Addr::LOCALHOST)));
    }
}
