//! Windows networking helpers shared by `devflow-net` (the unprivileged app)
//! and `devflow-netd` (the privileged service).
//!
//! CONTRACT: the public signatures in this file are relied on by both crates —
//! add new functions freely, but do not change or remove existing ones.
//! Functions marked (admin) need an elevated process (the service runs as
//! LocalSystem); everything else works for a normal user.
//!
//! Every child process (netsh, powershell) is spawned with `CREATE_NO_WINDOW`
//! ([`cmd::command`]); this crate deliberately does not depend on devflow-core.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

pub use devflow_netproto::{normalize_app_id, AdapterKind};

mod adapters;
pub mod cmd;
pub mod firewall;
pub mod parse;
mod probe;
mod process;
mod registry;
mod sockets;

pub use cmd::CREATE_NO_WINDOW;

/// Raw adapter facts (no rates — callers compute rates from counter deltas).
#[derive(Debug, Clone, Default)]
pub struct AdapterInfo {
    /// Interface GUID `{…}` (uppercase hex, braces) — stable id.
    pub id: String,
    /// IPv4 interface index (`IfIndex`); 0 if not bound (e.g. disabled).
    pub index: u32,
    /// IPv6 interface index (usually equal to `index`).
    pub ipv6_index: u32,
    pub luid: u64,
    pub alias: String,
    pub description: String,
    pub kind: Option<AdapterKind>,
    /// Operational status is up (link up + bound).
    pub oper_up: bool,
    /// Administratively enabled (false = disabled in Network Connections).
    pub admin_enabled: bool,
    pub mac: Option<String>,
    pub ipv4: Vec<Ipv4Addr>,
    pub ipv6: Vec<Ipv6Addr>,
    pub gateways_v4: Vec<Ipv4Addr>,
    pub gateways_v6: Vec<Ipv6Addr>,
    pub dns: Vec<IpAddr>,
    pub link_speed_bps: Option<u64>,
    pub mtu: Option<u32>,
    pub metric_v4: Option<u32>,
    pub auto_metric: bool,
    /// Holds the lowest-cost IPv4 default route right now.
    pub is_default_route: bool,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

impl AdapterInfo {
    pub fn kind(&self) -> AdapterKind {
        self.kind.unwrap_or(AdapterKind::Other)
    }
    /// First usable IPv4 address (not APIPA 169.254/16).
    pub fn primary_ipv4(&self) -> Option<Ipv4Addr> {
        self.ipv4.iter().copied().find(|a| !(a.octets()[0] == 169 && a.octets()[1] == 254))
    }
    /// First global (non link-local, non ULA-less-useful) IPv6 address.
    pub fn primary_ipv6(&self) -> Option<Ipv6Addr> {
        self.ipv6.iter().copied().find(|a| {
            let s = a.segments()[0];
            (s & 0xffc0) != 0xfe80 && !a.is_loopback() && !a.is_unspecified()
        })
    }
    /// Has an IPv4 or IPv6 default gateway.
    pub fn has_gateway(&self) -> bool {
        !self.gateways_v4.is_empty() || !self.gateways_v6.is_empty()
    }
    /// Best local address to bind probes/tests to (IPv4 preferred when it has a gateway).
    pub fn probe_address(&self) -> Option<IpAddr> {
        let v4 = self.primary_ipv4().map(IpAddr::V4);
        let v6 = self.primary_ipv6().map(IpAddr::V6);
        if !self.gateways_v4.is_empty() && v4.is_some() {
            return v4;
        }
        if !self.gateways_v6.is_empty() && v6.is_some() {
            return v6;
        }
        v4.or(v6)
    }
}

/// Every interface worth showing: physical NICs, Wi-Fi, cellular, VPN/virtual
/// adapters — including administratively DISABLED ones (so they can be
/// re-enabled). Loopback and pseudo/filter interfaces are excluded.
pub fn list_adapters() -> Result<Vec<AdapterInfo>, String> {
    adapters::list_adapters()
}

/// One adapter by interface GUID (case-insensitive, braces optional).
pub fn find_adapter(id: &str) -> Option<AdapterInfo> {
    let want = parse::normalize_guid(id).unwrap_or_else(|| id.to_string());
    list_adapters().ok()?.into_iter().find(|a| a.id.eq_ignore_ascii_case(&want))
}

/// Drop cached adapter facts (netsh listings, Wi-Fi info). Call after
/// enabling/disabling an adapter from another process (e.g. the service).
pub fn invalidate_adapter_cache() {
    adapters::invalidate_cache()
}

/// Fast byte counters for 1 s sampling: IPv4 interface index → (rx, tx).
pub fn interface_counters() -> HashMap<u32, (u64, u64)> {
    adapters::interface_counters()
}

/// Wi-Fi details keyed by interface GUID: (SSID, signal 0–100).
pub fn wifi_info() -> HashMap<String, (String, u32)> {
    adapters::wifi_info()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Proto {
    Tcp,
    Udp,
}

/// One socket from the OS owner tables.
#[derive(Debug, Clone)]
pub struct SocketEntry {
    pub proto: Proto,
    pub local: SocketAddr,
    /// `None` for listening TCP sockets and UDP endpoints.
    pub remote: Option<SocketAddr>,
    /// MIB_TCP_STATE_* for TCP (5 = ESTABLISHED, 2 = LISTEN, 3 = SYN_SENT…).
    pub state: Option<u32>,
    pub pid: u32,
}

/// All TCP sockets (IPv4 + IPv6) with owning PIDs (GetExtendedTcpTable).
pub fn tcp_table() -> Vec<SocketEntry> {
    sockets::tcp_table()
}

/// All UDP endpoints (IPv4 + IPv6) with owning PIDs (GetExtendedUdpTable).
pub fn udp_table() -> Vec<SocketEntry> {
    sockets::udp_table()
}

/// Full image path of a process (QueryFullProcessImageNameW), `None` if it
/// exited or access is denied.
pub fn process_path(pid: u32) -> Option<String> {
    process::process_path(pid)
}

/// Every running process: pid → image path (when readable).
pub fn process_paths() -> HashMap<u32, String> {
    process::process_paths()
}

/// Every running process: pid → exe file name (always available, even when
/// the full path is not readable).
pub fn process_exe_names() -> HashMap<u32, String> {
    process::process_exe_names()
}

/// Human name for an executable: version-resource FileDescription, else the
/// file stem ("steam").
pub fn app_display_name(path: &str) -> String {
    process::app_display_name(path)
}

/// PNG bytes of the executable's icon at roughly `size`×`size` px.
pub fn exe_icon_png(path: &str, size: u32) -> Option<Vec<u8>> {
    process::exe_icon_png(path, size)
}

/// (admin) Enable/disable an adapter by its friendly name.
pub fn set_adapter_enabled(alias: &str, enabled: bool) -> Result<(), String> {
    adapters::set_adapter_enabled(alias, enabled)
}

/// (admin) Set the IPv4 (and IPv6) interface metric; `None` = automatic.
pub fn set_interface_metric(index: u32, metric: Option<u32>) -> Result<(), String> {
    adapters::set_interface_metric(index, metric)
}

/// (admin) Drop the TCP connections owned by these PIDs (SetTcpEntry
/// DELETE_TCB) so apps reconnect — used to apply an adapter switch at once.
/// Returns how many connections were reset.
pub fn reset_tcp_connections(pids: &[u32]) -> usize {
    sockets::reset_tcp_connections(pids)
}

/// True when the current process token is elevated.
pub fn is_elevated() -> bool {
    process::is_elevated()
}

/// Probe internet reachability through a specific local address (TCP connect
/// to well-known anycast hosts, socket bound to `local_ip`). Returns the
/// connect latency.
pub fn probe_internet(local_ip: IpAddr, timeout: Duration) -> Result<Duration, String> {
    probe::probe_internet(local_ip, timeout)
}
