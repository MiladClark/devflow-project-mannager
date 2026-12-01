//! Pure parsers / heuristics (unit-tested, no OS calls).

use std::collections::{HashMap, HashSet};

use devflow_netproto::AdapterKind;

// ------------------------------------------------------------------ GUIDs

/// `17f605dd-d9c7-…` / `{17F605DD-…}` → `{17F605DD-D9C7-…}` (uppercase, braces).
pub fn normalize_guid(s: &str) -> Option<String> {
    let t = s.trim().trim_start_matches('{').trim_end_matches('}');
    let parts: Vec<&str> = t.split('-').collect();
    let lens = [8, 4, 4, 4, 12];
    if parts.len() != 5 || parts.iter().zip(lens).any(|(p, l)| p.len() != l || !p.chars().all(|c| c.is_ascii_hexdigit())) {
        return None;
    }
    Some(format!("{{{}}}", t.to_ascii_uppercase()))
}

// ------------------------------------------------------------------ adapter kind

const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
const IF_TYPE_PPP: u32 = 23;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_PROP_VIRTUAL: u32 = 53;
const IF_TYPE_FASTETHER: u32 = 62;
const IF_TYPE_FASTETHER_FX: u32 = 69;
const IF_TYPE_IEEE80211: u32 = 71;
const IF_TYPE_GIGABITETHERNET: u32 = 117;
const IF_TYPE_TUNNEL: u32 = 131;
const IF_TYPE_WWANPP: u32 = 243;
const IF_TYPE_WWANPP2: u32 = 244;

const VPN_MARKERS: &[&str] = &[
    "vpn",
    "tap-windows",
    "tap-win32",
    "tap adapter",
    "wireguard",
    "wintun",
    "openvpn",
    "tailscale",
    "zerotier",
    "nordlynx",
    "fortinet",
    "forticlient",
    "anyconnect",
    "globalprotect",
    "pangp",
    "juniper",
    "pulse secure",
    "sonicwall",
    "cloudflare warp",
    "hamachi",
    "softether",
    "check point",
    "array networks",
];

const VIRTUAL_MARKERS: &[&str] = &[
    "hyper-v",
    "vethernet",
    "vmware",
    "virtualbox",
    "vbox",
    "docker",
    "wsl",
    "parallels",
    "qemu",
    "virtio",
    "npcap loopback",
    "km-test loopback",
    "loopback adapter",
    "virtual ethernet",
    "virtual adapter",
    "virtual network",
];

const CELLULAR_MARKERS: &[&str] = &["mobile broadband", "wwan", "lte", "5g modem", "cellular"];

/// Classify an interface from its IANA ifType + names.
pub fn classify_kind(if_type: u32, description: &str, alias: &str) -> AdapterKind {
    if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
        return AdapterKind::Loopback;
    }
    let text = format!("{} {}", description.to_lowercase(), alias.to_lowercase());
    let has = |list: &[&str]| list.iter().any(|m| text.contains(m));
    if has(VPN_MARKERS) || text.contains(" tap ") || description.to_lowercase().starts_with("tap ") {
        return AdapterKind::Vpn;
    }
    match if_type {
        IF_TYPE_IEEE80211 => return AdapterKind::Wifi,
        IF_TYPE_WWANPP | IF_TYPE_WWANPP2 => return AdapterKind::Cellular,
        _ => {}
    }
    if has(VIRTUAL_MARKERS) {
        return AdapterKind::Virtual;
    }
    if has(CELLULAR_MARKERS) {
        return AdapterKind::Cellular;
    }
    if text.contains("wi-fi") || text.contains("wireless") || text.contains("wlan") || text.contains("802.11") {
        return AdapterKind::Wifi;
    }
    match if_type {
        IF_TYPE_ETHERNET_CSMACD | IF_TYPE_FASTETHER | IF_TYPE_FASTETHER_FX | IF_TYPE_GIGABITETHERNET => {
            if text.contains("bluetooth") {
                AdapterKind::Other
            } else {
                AdapterKind::Ethernet
            }
        }
        IF_TYPE_PPP | IF_TYPE_TUNNEL => AdapterKind::Vpn,
        IF_TYPE_PROP_VIRTUAL => AdapterKind::Virtual,
        _ => AdapterKind::Other,
    }
}

/// Pseudo / plumbing interfaces nobody wants in the Adapters list
/// (Teredo, IP-HTTPS, 6to4, ISATAP, kernel debugger, WAN miniports,
/// Wi-Fi Direct virtual adapters, Hyper-V switch extension ports).
pub fn is_pseudo_interface(if_type: u32, description: &str, alias: &str) -> bool {
    if if_type == IF_TYPE_SOFTWARE_LOOPBACK {
        return true;
    }
    let d = description.to_lowercase();
    let a = alias.to_lowercase();
    const PSEUDO: &[&str] = &[
        "teredo",
        "ip-https",
        "6to4",
        "isatap",
        "kernel debug",
        "wan miniport",
        "wi-fi direct virtual",
        "virtual switch extension",
        "pseudo-interface",
        "loopback pseudo",
        "microsoft tun miniport",
    ];
    PSEUDO.iter().any(|m| d.contains(m) || a.contains(m)) || a.starts_with("vswitch (")
}

// ------------------------------------------------------------------ default route

/// One IPv4 default route (0.0.0.0/0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultRoute {
    pub luid: u64,
    pub route_metric: u32,
}

/// Pick the interface (LUID) that holds the preferred IPv4 default route:
/// lowest route metric + interface metric, among interfaces that are up.
/// Ties go to the lower LUID for determinism.
pub fn pick_default_route(routes: &[DefaultRoute], if_metric: &HashMap<u64, u32>, up: &HashSet<u64>) -> Option<u64> {
    routes
        .iter()
        .filter(|r| up.contains(&r.luid))
        .map(|r| (r.route_metric.saturating_add(*if_metric.get(&r.luid).unwrap_or(&0)), r.luid))
        .min()
        .map(|(_, luid)| luid)
}

// ------------------------------------------------------------------ netsh interface show interface

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetshInterface {
    /// `Some(true)` = "Enabled", `Some(false)` = "Disabled", `None` = unknown (localized).
    pub admin_enabled: Option<bool>,
    pub connected: Option<bool>,
    pub name: String,
}

/// Column start offsets (in chars) of a header like
/// `Admin State    State          Type             Interface Name`.
fn column_starts(header: &str) -> Vec<usize> {
    let chars: Vec<char> = header.chars().collect();
    let mut starts = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_whitespace() {
            let run_before = (0..i).rev().take_while(|&j| chars[j].is_whitespace()).count();
            if i == 0 || run_before >= 2 || (run_before == i) {
                starts.push(i);
            }
        }
        i += 1;
    }
    starts
}

fn split_2plus(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut spaces = 0usize;
    for c in line.trim().chars() {
        if c == ' ' || c == '\t' {
            spaces += if c == '\t' { 2 } else { 1 };
            continue;
        }
        if spaces >= 2 {
            out.push(std::mem::take(&mut cur));
        } else if spaces == 1 {
            cur.push(' ');
        }
        spaces = 0;
        cur.push(c);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Parse `netsh interface show interface`.
pub fn parse_netsh_interfaces(out: &str) -> Vec<NetshInterface> {
    let lines: Vec<&str> = out.lines().collect();
    let Some(dash_idx) = lines.iter().position(|l| {
        let t = l.trim();
        t.len() >= 10 && t.chars().all(|c| c == '-')
    }) else {
        return vec![];
    };
    let header = if dash_idx > 0 { lines[dash_idx - 1] } else { "" };
    let starts = column_starts(header);
    let mut result = Vec::new();
    for line in &lines[dash_idx + 1..] {
        if line.trim().is_empty() {
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let (admin, state, name) = if starts.len() >= 4 && chars.len() > starts[3] {
            let col = |a: usize, b: usize| chars[a.min(chars.len())..b.min(chars.len())].iter().collect::<String>().trim().to_string();
            (col(starts[0], starts[1]), col(starts[1], starts[2]), col(starts[3], chars.len()))
        } else {
            let parts = split_2plus(line);
            if parts.len() < 4 {
                continue;
            }
            (parts[0].clone(), parts[1].clone(), parts[3..].join("  "))
        };
        if name.is_empty() {
            continue;
        }
        let admin_enabled = match admin.to_lowercase().as_str() {
            "enabled" => Some(true),
            "disabled" => Some(false),
            _ => None,
        };
        let connected = match state.to_lowercase().as_str() {
            "connected" => Some(true),
            "disconnected" => Some(false),
            _ => None,
        };
        result.push(NetshInterface { admin_enabled, connected, name });
    }
    result
}

// ------------------------------------------------------------------ netsh wlan show interfaces

/// Parse `netsh wlan show interfaces` → GUID `{…}` → (SSID, signal %).
/// Only connected interfaces (those with an SSID) are returned.
pub fn parse_wlan_interfaces(out: &str) -> HashMap<String, (String, u32)> {
    let mut map = HashMap::new();
    let mut guid: Option<String> = None;
    let mut ssid: Option<String> = None;
    let mut signal: Option<u32> = None;
    let mut flush = |guid: &mut Option<String>, ssid: &mut Option<String>, signal: &mut Option<u32>| {
        if let (Some(g), Some(s)) = (guid.take(), ssid.take()) {
            if !s.is_empty() {
                map.insert(g, (s, signal.unwrap_or(0)));
            }
        }
        *ssid = None;
        *signal = None;
    };
    for line in out.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let key = k.trim().to_lowercase();
        let val = v.trim();
        if key == "guid" {
            flush(&mut guid, &mut ssid, &mut signal);
            guid = normalize_guid(val);
        } else if key == "name" && guid.is_some() {
            // next interface block starts (Name comes before GUID)
            flush(&mut guid, &mut ssid, &mut signal);
        } else if key == "ssid" {
            ssid = Some(val.to_string());
        } else if let Some(pct) = val.strip_suffix('%') {
            // "Signal : 92%" (key is localized on some systems; the value is not)
            if signal.is_none() && (key.contains("signal") || key.len() <= 16) {
                if let Ok(n) = pct.trim().parse::<u32>() {
                    signal = Some(n.min(100));
                }
            }
        }
    }
    flush(&mut guid, &mut ssid, &mut signal);
    map
}

// ------------------------------------------------------------------ firewall rules (registry form)

/// Parse one `FirewallPolicy\FirewallRules` registry value
/// (`v2.33|Action=Block|Dir=Out|App=C:\x.exe|Name=…|`) → (name, app).
pub fn parse_fw_rule_value(v: &str) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut app = None;
    for field in v.split('|') {
        if let Some((k, val)) = field.split_once('=') {
            match k {
                "Name" => name = Some(val.to_string()),
                "App" => app = Some(val.to_string()),
                _ => {}
            }
        }
    }
    (name, app)
}

/// Exe path from one of our rule names (`"DevFlow Net Block - C:\x.exe"`).
pub fn app_from_rule_name(name: &str, prefix: &str) -> Option<String> {
    let rest = name.strip_prefix(prefix)?;
    let rest = rest.strip_prefix(" - ")?;
    let p = rest.trim();
    if p.is_empty() {
        None
    } else {
        Some(p.to_string())
    }
}

/// Parse `netsh advfirewall firewall show rule name=all` output: every
/// `Rule Name:` value (English output only — used as a fallback).
pub fn parse_netsh_rule_names(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case("rule name"))
        .map(|(_, v)| v.trim().to_string())
        .collect()
}

/// Format a MAC address `AA-BB-CC-DD-EE-FF`; `None` for empty / all-zero.
pub fn format_mac(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.iter().all(|b| *b == 0) {
        return None;
    }
    Some(bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join("-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guid_normalization() {
        assert_eq!(
            normalize_guid("17f605dd-d9c7-4133-8adc-683f4d021144").as_deref(),
            Some("{17F605DD-D9C7-4133-8ADC-683F4D021144}")
        );
        assert_eq!(
            normalize_guid("{5A34A187-4680-4354-B5B0-52D2E52D1C86}").as_deref(),
            Some("{5A34A187-4680-4354-B5B0-52D2E52D1C86}")
        );
        assert_eq!(normalize_guid("not-a-guid"), None);
        assert_eq!(normalize_guid("17f605dd-d9c7-4133-8adc-683f4d02114"), None);
    }

    #[test]
    fn kind_heuristics() {
        use AdapterKind::*;
        assert_eq!(classify_kind(71, "Realtek RTL8188FTV Wireless LAN 802.11n USB 2.0 Network Adapter", "Wi-Fi"), Wifi);
        assert_eq!(classify_kind(6, "Intel(R) Ethernet Connection I217-LM", "Ethernet"), Ethernet);
        assert_eq!(classify_kind(243, "Generic Mobile Broadband Adapter", "Cellular"), Cellular);
        assert_eq!(classify_kind(6, "Hyper-V Virtual Ethernet Adapter", "vEthernet (Default Switch)"), Virtual);
        assert_eq!(classify_kind(6, "VMware Virtual Ethernet Adapter for VMnet8", "VMware Network Adapter VMnet8"), Virtual);
        assert_eq!(classify_kind(6, "VirtualBox Host-Only Ethernet Adapter", "Ethernet 3"), Virtual);
        assert_eq!(classify_kind(53, "TAP-Windows Adapter V9 for OpenVPN Connect", "Local Area Connection 2"), Vpn);
        assert_eq!(classify_kind(53, "WireGuard Tunnel", "wg0"), Vpn);
        assert_eq!(classify_kind(53, "Tailscale Tunnel", "Tailscale"), Vpn);
        assert_eq!(classify_kind(23, "WAN Miniport (PPPOE)", "Broadband"), Vpn);
        assert_eq!(classify_kind(24, "Software Loopback Interface 1", "Loopback Pseudo-Interface 1"), Loopback);
        assert_eq!(classify_kind(6, "Bluetooth Device (Personal Area Network)", "Bluetooth Network Connection"), Other);
        assert_eq!(classify_kind(53, "Some Virtual Thing", "x"), Virtual);
        assert_eq!(classify_kind(1, "Mystery", "x"), Other);
    }

    #[test]
    fn pseudo_filter() {
        assert!(is_pseudo_interface(131, "Teredo Tunneling Pseudo-Interface", "Teredo Tunneling Pseudo-Interface"));
        assert!(is_pseudo_interface(6, "Microsoft Kernel Debug Network Adapter", "Ethernet (Kernel Debugger)"));
        assert!(is_pseudo_interface(6, "WAN Miniport (IP)", "Local Area Connection* 6"));
        assert!(is_pseudo_interface(6, "Hyper-V Virtual Switch Extension Adapter", "vSwitch (Default Switch)"));
        assert!(is_pseudo_interface(24, "Software Loopback Interface 1", "Loopback"));
        assert!(!is_pseudo_interface(6, "Hyper-V Virtual Ethernet Adapter", "vEthernet (Default Switch)"));
        assert!(!is_pseudo_interface(71, "Intel Wi-Fi 6 AX201", "Wi-Fi"));
        assert!(!is_pseudo_interface(53, "TAP-Windows Adapter V9", "Local Area Connection 2"));
    }

    #[test]
    fn default_route_selection() {
        let routes = [
            DefaultRoute { luid: 10, route_metric: 0 },
            DefaultRoute { luid: 20, route_metric: 0 },
            DefaultRoute { luid: 30, route_metric: 0 },
        ];
        let metrics: HashMap<u64, u32> = [(10, 25), (20, 35), (30, 5)].into_iter().collect();
        let up: HashSet<u64> = [10, 20].into_iter().collect();
        // 30 has the lowest metric but is down
        assert_eq!(pick_default_route(&routes, &metrics, &up), Some(10));
        let up_all: HashSet<u64> = [10, 20, 30].into_iter().collect();
        assert_eq!(pick_default_route(&routes, &metrics, &up_all), Some(30));
        // route metric counts too
        let routes2 = [DefaultRoute { luid: 10, route_metric: 100 }, DefaultRoute { luid: 20, route_metric: 0 }];
        assert_eq!(pick_default_route(&routes2, &metrics, &up), Some(20));
        // ties → lower LUID
        let tie: HashMap<u64, u32> = [(10, 25), (20, 25)].into_iter().collect();
        assert_eq!(pick_default_route(&routes, &tie, &up), Some(10));
        assert_eq!(pick_default_route(&[], &metrics, &up), None);
    }

    const NETSH_SHOW_INTERFACE: &str = "\r\n\
Admin State    State          Type             Interface Name\r\n\
-------------------------------------------------------------------------\r\n\
Enabled        Disconnected   Dedicated        Local Area Connection 2\r\n\
Enabled        Connected      Dedicated        Ethernet\r\n\
Disabled       Disconnected   Dedicated        Wi-Fi\r\n\
\r\n";

    #[test]
    fn netsh_show_interface() {
        let v = parse_netsh_interfaces(NETSH_SHOW_INTERFACE);
        assert_eq!(v.len(), 3);
        assert_eq!(
            v[0],
            NetshInterface { admin_enabled: Some(true), connected: Some(false), name: "Local Area Connection 2".into() }
        );
        assert_eq!(v[1].name, "Ethernet");
        assert_eq!(v[1].connected, Some(true));
        assert_eq!(v[2], NetshInterface { admin_enabled: Some(false), connected: Some(false), name: "Wi-Fi".into() });
    }

    #[test]
    fn netsh_show_interface_localized() {
        let de = "\nAdministratorstatus Status         Typ              Schnittstellenname\n\
-------------------------------------------------------------------------\n\
Aktiviert           Verbunden      Dediziert        Ethernet 2\n\
Deaktiviert         Getrennt       Dediziert        WLAN\n";
        let v = parse_netsh_interfaces(de);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "Ethernet 2");
        assert_eq!(v[0].admin_enabled, None);
        assert_eq!(v[1].name, "WLAN");
        assert!(parse_netsh_interfaces("garbage").is_empty());
    }

    const NETSH_WLAN: &str = "\r\n\
There is 1 interface on the system: \r\n\
\r\n\
    Name                   : Wi-Fi\r\n\
    Description            : Intel(R) Wi-Fi 6 AX201 160MHz\r\n\
    GUID                   : 17f605dd-d9c7-4133-8adc-683f4d021144\r\n\
    Physical address       : 3c:a9:f4:00:11:22\r\n\
    Interface type         : Primary\r\n\
    State                  : connected\r\n\
    SSID                   : Home Net 5G\r\n\
    AP BSSID               : 70:4f:57:aa:bb:cc\r\n\
    Band                   : 5 GHz\r\n\
    Channel                : 44\r\n\
    Receive rate (Mbps)    : 866.7\r\n\
    Transmit rate (Mbps)   : 866.7\r\n\
    Signal                 : 92% \r\n\
    Profile                : Home Net 5G \r\n\
\r\n\
    Name                   : Wi-Fi 2\r\n\
    Description            : USB Wi-Fi\r\n\
    GUID                   : 00f0f8c8-07c0-47b0-ae50-9f896f85ecd9\r\n\
    State                  : disconnected\r\n\
    Radio status           : Hardware On\r\n\
\r\n\
    Hosted network status  : Not available\r\n";

    #[test]
    fn wlan_interfaces() {
        let m = parse_wlan_interfaces(NETSH_WLAN);
        assert_eq!(m.len(), 1);
        let (ssid, sig) = &m["{17F605DD-D9C7-4133-8ADC-683F4D021144}"];
        assert_eq!(ssid, "Home Net 5G");
        assert_eq!(*sig, 92);
        assert!(parse_wlan_interfaces("The Wireless AutoConfig Service (wlansvc) is not running.").is_empty());
    }

    #[test]
    fn firewall_rule_parsing() {
        let v = r"v2.33|Action=Block|Active=TRUE|Dir=Out|App=C:\Games\x.exe|Name=DevFlow Net Block - C:\Games\x.exe|Desc=d|";
        let (name, app) = parse_fw_rule_value(v);
        assert_eq!(name.as_deref(), Some(r"DevFlow Net Block - C:\Games\x.exe"));
        assert_eq!(app.as_deref(), Some(r"C:\Games\x.exe"));
        assert_eq!(
            app_from_rule_name(r"DevFlow Net Block - C:\Games\x.exe", "DevFlow Net Block").as_deref(),
            Some(r"C:\Games\x.exe")
        );
        assert_eq!(app_from_rule_name("Other rule", "DevFlow Net Block"), None);
        let netsh = "\r\nRule Name:                            DevFlow Net Block - C:\\a.exe\r\n----------\r\nEnabled:   Yes\r\n\r\nRule Name:   Other\r\n";
        assert_eq!(parse_netsh_rule_names(netsh), vec!["DevFlow Net Block - C:\\a.exe".to_string(), "Other".to_string()]);
    }

    #[test]
    fn mac_format() {
        assert_eq!(format_mac(&[0x3c, 0xa9, 0xf4, 0, 0x11, 0x22]).as_deref(), Some("3C-A9-F4-00-11-22"));
        assert_eq!(format_mac(&[0, 0, 0, 0, 0, 0]), None);
        assert_eq!(format_mac(&[]), None);
    }
}
