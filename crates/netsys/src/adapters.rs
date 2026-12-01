//! Adapter enumeration (GetAdaptersAddresses + GetIfTable2 + IP interface
//! metrics + default route), counters, Wi-Fi details and admin actions.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use windows::core::GUID;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR, WIN32_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetAdaptersAddresses, GetIfTable2, GetIpForwardTable2, GetIpInterfaceEntry,
    InitializeIpInterfaceEntry, SetIpInterfaceEntry, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
    GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH, MIB_IF_TABLE2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW,
};
use windows::Win32::NetworkManagement::Ndis::{IfOperStatusUp, NET_LUID_LH};
use windows::Win32::Networking::WinSock::{ADDRESS_FAMILY, AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6};

use crate::cmd;
use crate::parse::{self, DefaultRoute, NetshInterface};
use crate::AdapterInfo;

const IF_OPER_NOT_PRESENT: i32 = 6;

pub(crate) fn win_err(code: u32) -> String {
    let e = windows::core::Error::from_hresult(windows::core::HRESULT::from_win32(code));
    let m = e.message();
    if m.trim().is_empty() {
        format!("Windows error {code}")
    } else {
        format!("{} (error {code})", m.trim())
    }
}

pub(crate) fn guid_string(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7]
    )
}

pub(crate) unsafe fn sockaddr_ip(sa: *const SOCKADDR) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    let fam = (*sa).sa_family;
    if fam == AF_INET {
        let sin = &*(sa as *const SOCKADDR_IN);
        Some(IpAddr::V4(Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes())))
    } else if fam == AF_INET6 {
        let s6 = &*(sa as *const SOCKADDR_IN6);
        Some(IpAddr::V6(Ipv6Addr::from(s6.sin6_addr.u.Byte)))
    } else {
        None
    }
}

fn wide_buf_to_string(buf: &[u16]) -> String {
    let n = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

// ------------------------------------------------------------------ GetIfTable2

#[derive(Debug, Clone)]
pub(crate) struct IfRow {
    pub luid: u64,
    pub index: u32,
    pub guid: String,
    pub alias: String,
    pub description: String,
    pub if_type: u32,
    pub admin_up: bool,
    pub oper_status: i32,
    pub hardware: bool,
    pub filter: bool,
    pub mac: Vec<u8>,
    pub mtu: u32,
    pub rx: u64,
    pub tx: u64,
    pub rx_speed: u64,
}

pub(crate) fn if_table() -> Vec<IfRow> {
    let mut out = Vec::new();
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != NO_ERROR || table.is_null() {
            return out;
        }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        for r in rows {
            let flags = r.InterfaceAndOperStatusFlags._bitfield;
            let mac_len = (r.PhysicalAddressLength as usize).min(r.PhysicalAddress.len());
            out.push(IfRow {
                luid: r.InterfaceLuid.Value,
                index: r.InterfaceIndex,
                guid: guid_string(&r.InterfaceGuid),
                alias: wide_buf_to_string(&r.Alias),
                description: wide_buf_to_string(&r.Description),
                if_type: r.Type,
                admin_up: r.AdminStatus.0 == 1,
                oper_status: r.OperStatus.0,
                hardware: flags & 0x01 != 0,
                filter: flags & 0x02 != 0,
                mac: r.PhysicalAddress[..mac_len].to_vec(),
                mtu: r.Mtu,
                rx: r.InOctets,
                tx: r.OutOctets,
                rx_speed: r.ReceiveLinkSpeed,
            });
        }
        FreeMibTable(table as *const _);
    }
    out
}

/// IPv4 interface index → (rx, tx) byte counters.
pub fn interface_counters() -> HashMap<u32, (u64, u64)> {
    if_table().into_iter().filter(|r| !r.filter).map(|r| (r.index, (r.rx, r.tx))).collect()
}

// ------------------------------------------------------------------ IP interface + routes

/// (metric, automatic) for one interface/family.
fn ip_interface_metric(luid: u64, family: ADDRESS_FAMILY) -> Option<(u32, bool)> {
    unsafe {
        let mut row = MIB_IPINTERFACE_ROW::default();
        InitializeIpInterfaceEntry(&mut row);
        row.Family = family;
        row.InterfaceLuid = NET_LUID_LH { Value: luid };
        if GetIpInterfaceEntry(&mut row) != NO_ERROR {
            return None;
        }
        Some((row.Metric, row.UseAutomaticMetric))
    }
}

fn ipv4_default_routes() -> Vec<DefaultRoute> {
    let mut out = Vec::new();
    unsafe {
        let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
        if GetIpForwardTable2(AF_INET, &mut table) != NO_ERROR || table.is_null() {
            return out;
        }
        let n = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), n);
        for r in rows {
            if r.DestinationPrefix.PrefixLength == 0 {
                out.push(DefaultRoute { luid: r.InterfaceLuid.Value, route_metric: r.Metric });
            }
        }
        FreeMibTable(table as *const _);
    }
    out
}

// ------------------------------------------------------------------ GetAdaptersAddresses

struct GaaEntry {
    info: AdapterInfo,
    if_type: u32,
}

fn gaa() -> Result<Vec<GaaEntry>, String> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut ok = false;
    for _ in 0..5 {
        buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let ret = unsafe {
            GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH), &mut size)
        };
        if ret == NO_ERROR.0 {
            ok = true;
            break;
        } else if ret == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        } else if ret == ERROR_NO_DATA.0 {
            return Ok(vec![]);
        } else {
            return Err(format!("GetAdaptersAddresses failed: {}", win_err(ret)));
        }
    }
    if !ok {
        return Err("GetAdaptersAddresses: buffer kept growing".into());
    }
    let mut out = Vec::new();
    unsafe {
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            let a = &*p;
            let id_raw = a.AdapterName.to_string().unwrap_or_default();
            let id = parse::normalize_guid(&id_raw).unwrap_or(id_raw);
            let alias = if a.FriendlyName.is_null() { String::new() } else { a.FriendlyName.to_string().unwrap_or_default() };
            let description = if a.Description.is_null() { String::new() } else { a.Description.to_string().unwrap_or_default() };
            let mac_len = (a.PhysicalAddressLength as usize).min(a.PhysicalAddress.len());
            let mut info = AdapterInfo {
                id,
                index: a.Anonymous1.Anonymous.IfIndex,
                ipv6_index: a.Ipv6IfIndex,
                luid: a.Luid.Value,
                alias,
                description,
                kind: None,
                oper_up: a.OperStatus == IfOperStatusUp,
                admin_enabled: true,
                mac: parse::format_mac(&a.PhysicalAddress[..mac_len]),
                mtu: if a.Mtu == 0 || a.Mtu == u32::MAX { None } else { Some(a.Mtu) },
                link_speed_bps: if a.ReceiveLinkSpeed == 0 || a.ReceiveLinkSpeed == u64::MAX {
                    None
                } else {
                    Some(a.ReceiveLinkSpeed)
                },
                auto_metric: true,
                ..Default::default()
            };
            info.kind = Some(parse::classify_kind(a.IfType, &info.description, &info.alias));
            // unicast addresses
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                let ua = &*u;
                // skip invalid / duplicate addresses
                if ua.DadState.0 != 0 && ua.DadState.0 != 2 {
                    match sockaddr_ip(ua.Address.lpSockaddr) {
                        Some(IpAddr::V4(v4)) => info.ipv4.push(v4),
                        Some(IpAddr::V6(v6)) => info.ipv6.push(v6),
                        None => {}
                    }
                }
                u = ua.Next;
            }
            // link-local IPv6 last
            info.ipv6.sort_by_key(|a| (a.segments()[0] & 0xffc0) == 0xfe80);
            let mut g = a.FirstGatewayAddress;
            while !g.is_null() {
                let ga = &*g;
                match sockaddr_ip(ga.Address.lpSockaddr) {
                    Some(IpAddr::V4(v4)) if !v4.is_unspecified() => info.gateways_v4.push(v4),
                    Some(IpAddr::V6(v6)) if !v6.is_unspecified() => info.gateways_v6.push(v6),
                    _ => {}
                }
                g = ga.Next;
            }
            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                let da = &*d;
                if let Some(ip) = sockaddr_ip(da.Address.lpSockaddr) {
                    // fec0:0:0:ffff::1/2/3 are placeholder site-local resolvers
                    let placeholder = matches!(ip, IpAddr::V6(v6) if v6.segments()[..4] == [0xfec0, 0, 0, 0xffff]);
                    if !placeholder && !info.dns.contains(&ip) {
                        info.dns.push(ip);
                    }
                }
                d = da.Next;
            }
            out.push(GaaEntry { info, if_type: a.IfType });
            p = a.Next;
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ disabled adapters (cached)

struct NetshCache {
    at: Instant,
    rows: Vec<NetshInterface>,
}

static NETSH_CACHE: Mutex<Option<NetshCache>> = Mutex::new(None);
const NETSH_TTL: Duration = Duration::from_secs(20);

fn netsh_interfaces() -> Vec<NetshInterface> {
    if let Ok(g) = NETSH_CACHE.lock() {
        if let Some(c) = g.as_ref() {
            if c.at.elapsed() < NETSH_TTL {
                return c.rows.clone();
            }
        }
    }
    let out = cmd::run("netsh", &["interface", "show", "interface"], Duration::from_secs(8));
    let rows = if out.ok() { parse::parse_netsh_interfaces(&out.stdout) } else { vec![] };
    if let Ok(mut g) = NETSH_CACHE.lock() {
        *g = Some(NetshCache { at: Instant::now(), rows: rows.clone() });
    }
    rows
}

/// Forget cached adapter facts (call after enabling/disabling an adapter).
pub fn invalidate_cache() {
    if let Ok(mut g) = NETSH_CACHE.lock() {
        *g = None;
    }
    if let Ok(mut g) = WIFI_CACHE.lock() {
        *g = None;
    }
}

const NET_CLASS_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Network\{4D36E972-E325-11CE-BFC1-08002BE10318}";

/// Connection name ("Wi-Fi") → interface GUID via the registry.
fn guid_for_connection_name(name: &str) -> Option<String> {
    use crate::registry::{read_string, subkeys, HKEY_LOCAL_MACHINE};
    for sk in subkeys(HKEY_LOCAL_MACHINE, NET_CLASS_KEY) {
        let Some(guid) = parse::normalize_guid(&sk) else { continue };
        let path = format!(r"{NET_CLASS_KEY}\{sk}\Connection");
        if read_string(HKEY_LOCAL_MACHINE, &path, "Name").is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Some(guid);
        }
    }
    None
}

fn disabled_from_if_row(r: &IfRow) -> AdapterInfo {
    AdapterInfo {
        id: r.guid.clone(),
        index: 0,
        ipv6_index: 0,
        luid: r.luid,
        alias: r.alias.clone(),
        description: r.description.clone(),
        kind: Some(parse::classify_kind(r.if_type, &r.description, &r.alias)),
        oper_up: false,
        admin_enabled: false,
        mac: parse::format_mac(&r.mac),
        mtu: if r.mtu == 0 || r.mtu == u32::MAX { None } else { Some(r.mtu) },
        auto_metric: true,
        rx_bytes: r.rx,
        tx_bytes: r.tx,
        ..Default::default()
    }
}

// ------------------------------------------------------------------ list_adapters

pub fn list_adapters() -> Result<Vec<AdapterInfo>, String> {
    let entries = gaa()?;
    let rows = if_table();
    let by_luid: HashMap<u64, &IfRow> = rows.iter().map(|r| (r.luid, r)).collect();
    let netsh = netsh_interfaces();
    let netsh_names: HashSet<String> = netsh.iter().map(|n| n.name.to_lowercase()).collect();

    let mut list: Vec<AdapterInfo> = Vec::new();
    for e in entries {
        let mut info = e.info;
        if parse::is_pseudo_interface(e.if_type, &info.description, &info.alias) {
            continue;
        }
        if let Some(r) = by_luid.get(&info.luid) {
            info.admin_enabled = r.admin_up;
            info.rx_bytes = r.rx;
            info.tx_bytes = r.tx;
            if info.link_speed_bps.is_none() && r.rx_speed != 0 && r.rx_speed != u64::MAX {
                info.link_speed_bps = Some(r.rx_speed);
            }
        }
        if let Some((m, auto)) = ip_interface_metric(info.luid, AF_INET) {
            info.metric_v4 = Some(m);
            info.auto_metric = auto;
        }
        list.push(info);
    }

    // administratively disabled adapters vanish from GetAdaptersAddresses
    let mut known_ids: HashSet<String> = list.iter().map(|a| a.id.clone()).collect();
    let mut known_names: HashSet<String> = list.iter().map(|a| a.alias.to_lowercase()).collect();
    for r in &rows {
        if r.filter || r.admin_up || r.alias.is_empty() || known_ids.contains(&r.guid) {
            continue;
        }
        if parse::is_pseudo_interface(r.if_type, &r.description, &r.alias) {
            continue;
        }
        // netsh lists exactly the user-visible connections (ncpa.cpl); without it,
        // fall back to "physical, disabled" so ghost/pseudo rows stay hidden
        let visible = if netsh.is_empty() {
            r.hardware && r.oper_status == IF_OPER_NOT_PRESENT
        } else {
            netsh_names.contains(&r.alias.to_lowercase())
        };
        if !visible {
            continue;
        }
        known_ids.insert(r.guid.clone());
        known_names.insert(r.alias.to_lowercase());
        list.push(disabled_from_if_row(r));
    }
    // last resort: netsh rows we still don't know (disabled per netsh, or simply
    // missing from both tables) → GUID from the registry
    for n in &netsh {
        if known_names.contains(&n.name.to_lowercase()) || n.admin_enabled == Some(true) {
            continue;
        }
        let Some(guid) = guid_for_connection_name(&n.name) else { continue };
        if known_ids.contains(&guid) {
            continue;
        }
        known_ids.insert(guid.clone());
        known_names.insert(n.name.to_lowercase());
        list.push(AdapterInfo {
            id: guid,
            alias: n.name.clone(),
            description: n.name.clone(),
            kind: Some(parse::classify_kind(0, "", &n.name)),
            admin_enabled: false,
            auto_metric: true,
            ..Default::default()
        });
    }

    // default route holder
    let routes = ipv4_default_routes();
    let metrics: HashMap<u64, u32> = list.iter().filter_map(|a| a.metric_v4.map(|m| (a.luid, m))).collect();
    let up: HashSet<u64> = list.iter().filter(|a| a.oper_up).map(|a| a.luid).collect();
    if let Some(luid) = parse::pick_default_route(&routes, &metrics, &up) {
        for a in list.iter_mut() {
            a.is_default_route = a.luid == luid;
        }
    }

    list.sort_by_key(|a| {
        let state = if a.is_default_route {
            0
        } else if a.oper_up {
            1
        } else if a.admin_enabled {
            2
        } else {
            3
        };
        let kind = match a.kind() {
            devflow_netproto::AdapterKind::Ethernet => 0,
            devflow_netproto::AdapterKind::Wifi => 1,
            devflow_netproto::AdapterKind::Cellular => 2,
            devflow_netproto::AdapterKind::Vpn => 3,
            devflow_netproto::AdapterKind::Other => 4,
            devflow_netproto::AdapterKind::Virtual => 5,
            devflow_netproto::AdapterKind::Loopback => 6,
        };
        (state, kind, a.alias.to_lowercase())
    });
    Ok(list)
}

// ------------------------------------------------------------------ Wi-Fi

struct WifiCache {
    at: Instant,
    map: HashMap<String, (String, u32)>,
}

static WIFI_CACHE: Mutex<Option<WifiCache>> = Mutex::new(None);
const WIFI_TTL: Duration = Duration::from_secs(3);

pub fn wifi_info() -> HashMap<String, (String, u32)> {
    if let Ok(g) = WIFI_CACHE.lock() {
        if let Some(c) = g.as_ref() {
            if c.at.elapsed() < WIFI_TTL {
                return c.map.clone();
            }
        }
    }
    let out = cmd::run("netsh", &["wlan", "show", "interfaces"], Duration::from_secs(6));
    // non-zero exit when WLAN AutoConfig is off / no location permission → empty
    let map = if out.ok() { parse::parse_wlan_interfaces(&out.stdout) } else { HashMap::new() };
    if let Ok(mut g) = WIFI_CACHE.lock() {
        *g = Some(WifiCache { at: Instant::now(), map: map.clone() });
    }
    map
}

// ------------------------------------------------------------------ admin actions

pub fn set_adapter_enabled(alias: &str, enabled: bool) -> Result<(), String> {
    if alias.trim().is_empty() {
        return Err("Adapter name is empty.".into());
    }
    let args = vec![
        "interface".to_string(),
        "set".to_string(),
        "interface".to_string(),
        format!("name={}", cmd::netsh_quote(alias)),
        format!("admin={}", if enabled { "enable" } else { "disable" }),
    ];
    let out = cmd::run_raw("netsh", &args, Duration::from_secs(30));
    invalidate_cache();
    if out.ok() {
        return Ok(());
    }
    if out.timed_out {
        return Err("netsh timed out while changing the adapter state.".into());
    }
    let msg = out.combined();
    Err(if msg.is_empty() { format!("netsh failed (exit code {:?})", out.code) } else { msg })
}

fn set_metric_family(index: u32, family: ADDRESS_FAMILY, metric: Option<u32>) -> Result<(), WIN32_ERROR> {
    unsafe {
        let mut row = MIB_IPINTERFACE_ROW::default();
        InitializeIpInterfaceEntry(&mut row);
        row.Family = family;
        row.InterfaceIndex = index;
        let r = GetIpInterfaceEntry(&mut row);
        if r != NO_ERROR {
            return Err(r);
        }
        if family == AF_INET {
            // required by SetIpInterfaceEntry for IPv4 rows
            row.SitePrefixLength = 0;
        }
        match metric {
            Some(m) => {
                row.UseAutomaticMetric = false;
                row.Metric = m;
            }
            None => {
                row.UseAutomaticMetric = true;
            }
        }
        let r = SetIpInterfaceEntry(&mut row);
        if r != NO_ERROR {
            return Err(r);
        }
    }
    Ok(())
}

/// IPv4 (required) + IPv6 (best effort) interface metric via
/// `SetIpInterfaceEntry` (what `Set-NetIPInterface` uses; persistent).
/// `None` turns Windows' automatic metric back on.
pub fn set_interface_metric(index: u32, metric: Option<u32>) -> Result<(), String> {
    if index == 0 {
        return Err("The adapter has no IPv4 interface (is it disabled?).".into());
    }
    let v4 = set_metric_family(index, AF_INET, metric);
    let _ = set_metric_family(index, AF_INET6, metric);
    match v4 {
        Ok(()) => Ok(()),
        Err(e) if e == ERROR_ACCESS_DENIED => Err("Administrator rights are required to change the interface metric.".into()),
        Err(e) => {
            // fall back to the command-line tools
            let out = match metric {
                Some(m) => cmd::run(
                    "netsh",
                    &["interface", "ipv4", "set", "interface", &format!("interface={index}"), &format!("metric={m}")],
                    Duration::from_secs(15),
                ),
                None => cmd::run(
                    "powershell.exe",
                    &[
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        &format!("Set-NetIPInterface -InterfaceIndex {index} -AddressFamily IPv4 -AutomaticMetric Enabled"),
                    ],
                    Duration::from_secs(30),
                ),
            };
            if out.ok() {
                Ok(())
            } else {
                Err(format!("Could not set the interface metric: {} {}", win_err(e.0), out.combined()).trim().to_string())
            }
        }
    }
}
