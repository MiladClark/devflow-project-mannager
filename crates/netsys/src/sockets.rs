//! TCP/UDP owner tables (GetExtendedTcpTable / GetExtendedUdpTable) and
//! connection reset (SetTcpEntry DELETE_TCB).

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6};

use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, SetTcpEntry, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID,
    MIB_TCPROW_LH, MIB_TCPROW_LH_0, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, MIB_TCP_STATE_DELETE_TCB,
    MIB_UDP6ROW_OWNER_PID, MIB_UDP6TABLE_OWNER_PID, MIB_UDPROW_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
    TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};

use crate::{Proto, SocketEntry};

pub const TCP_STATE_LISTEN: u32 = 2;

fn port(raw: u32) -> u16 {
    u16::from_be((raw & 0xffff) as u16)
}

fn v4(raw: u32) -> Ipv4Addr {
    Ipv4Addr::from(raw.to_ne_bytes())
}

/// Fetch a raw owner table into an 8-byte aligned buffer.
fn fetch(tcp: bool, af: u32) -> Option<Vec<u64>> {
    let mut size: u32 = 64 * 1024;
    for _ in 0..6 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        let ret = unsafe {
            if tcp {
                GetExtendedTcpTable(Some(buf.as_mut_ptr() as *mut _), &mut size, false, af, TCP_TABLE_OWNER_PID_ALL, 0)
            } else {
                GetExtendedUdpTable(Some(buf.as_mut_ptr() as *mut _), &mut size, false, af, UDP_TABLE_OWNER_PID, 0)
            }
        };
        if ret == NO_ERROR.0 {
            return Some(buf);
        }
        if ret != ERROR_INSUFFICIENT_BUFFER.0 {
            return None;
        }
        size += 16 * 1024; // the table can grow between calls
    }
    None
}

/// Raw IPv4 TCP rows (needed verbatim for SetTcpEntry).
fn tcp4_rows() -> Vec<MIB_TCPROW_OWNER_PID> {
    let Some(buf) = fetch(true, AF_INET.0 as u32) else { return vec![] };
    unsafe {
        let t = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
        let n = (*t).dwNumEntries as usize;
        std::slice::from_raw_parts((*t).table.as_ptr(), n).to_vec()
    }
}

fn tcp6_rows() -> Vec<MIB_TCP6ROW_OWNER_PID> {
    let Some(buf) = fetch(true, AF_INET6.0 as u32) else { return vec![] };
    unsafe {
        let t = buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
        let n = (*t).dwNumEntries as usize;
        std::slice::from_raw_parts((*t).table.as_ptr(), n).to_vec()
    }
}

pub fn tcp_table() -> Vec<SocketEntry> {
    let mut out = Vec::new();
    for r in tcp4_rows() {
        let local = SocketAddr::new(IpAddr::V4(v4(r.dwLocalAddr)), port(r.dwLocalPort));
        let remote = if r.dwState == TCP_STATE_LISTEN {
            None
        } else {
            Some(SocketAddr::new(IpAddr::V4(v4(r.dwRemoteAddr)), port(r.dwRemotePort)))
        };
        out.push(SocketEntry { proto: Proto::Tcp, local, remote, state: Some(r.dwState), pid: r.dwOwningPid });
    }
    for r in tcp6_rows() {
        let local = SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(r.ucLocalAddr), port(r.dwLocalPort), 0, r.dwLocalScopeId));
        let remote = if r.dwState == TCP_STATE_LISTEN {
            None
        } else {
            Some(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(r.ucRemoteAddr), port(r.dwRemotePort), 0, r.dwRemoteScopeId)))
        };
        out.push(SocketEntry { proto: Proto::Tcp, local, remote, state: Some(r.dwState), pid: r.dwOwningPid });
    }
    out
}

pub fn udp_table() -> Vec<SocketEntry> {
    let mut out = Vec::new();
    if let Some(buf) = fetch(false, AF_INET.0 as u32) {
        let rows: Vec<MIB_UDPROW_OWNER_PID> = unsafe {
            let t = buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID;
            std::slice::from_raw_parts((*t).table.as_ptr(), (*t).dwNumEntries as usize).to_vec()
        };
        for r in rows {
            let local = SocketAddr::new(IpAddr::V4(v4(r.dwLocalAddr)), port(r.dwLocalPort));
            out.push(SocketEntry { proto: Proto::Udp, local, remote: None, state: None, pid: r.dwOwningPid });
        }
    }
    if let Some(buf) = fetch(false, AF_INET6.0 as u32) {
        let rows: Vec<MIB_UDP6ROW_OWNER_PID> = unsafe {
            let t = buf.as_ptr() as *const MIB_UDP6TABLE_OWNER_PID;
            std::slice::from_raw_parts((*t).table.as_ptr(), (*t).dwNumEntries as usize).to_vec()
        };
        for r in rows {
            let local =
                SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(r.ucLocalAddr), port(r.dwLocalPort), 0, r.dwLocalScopeId));
            out.push(SocketEntry { proto: Proto::Udp, local, remote: None, state: None, pid: r.dwOwningPid });
        }
    }
    out
}

/// (admin) DELETE_TCB every non-listening IPv4 TCP connection owned by `pids`.
/// IPv6 connections cannot be reset through this API.
pub fn reset_tcp_connections(pids: &[u32]) -> usize {
    let set: HashSet<u32> = pids.iter().copied().filter(|p| *p != 0 && *p != 4).collect();
    if set.is_empty() {
        return 0;
    }
    let mut n = 0;
    for r in tcp4_rows() {
        if !set.contains(&r.dwOwningPid) || r.dwState == TCP_STATE_LISTEN || r.dwRemoteAddr == 0 {
            continue;
        }
        let row = MIB_TCPROW_LH {
            Anonymous: MIB_TCPROW_LH_0 { State: MIB_TCP_STATE_DELETE_TCB },
            dwLocalAddr: r.dwLocalAddr,
            dwLocalPort: r.dwLocalPort,
            dwRemoteAddr: r.dwRemoteAddr,
            dwRemotePort: r.dwRemotePort,
        };
        if unsafe { SetTcpEntry(&row) } == NO_ERROR.0 {
            n += 1;
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_and_addr_decoding() {
        // port 443 stored in network order in the low word: bytes [0x01, 0xBB, 0, 0]
        let raw = u32::from_ne_bytes([0x01, 0xBB, 0, 0]);
        assert_eq!(port(raw), 443);
        let addr = u32::from_ne_bytes([192, 168, 1, 20]);
        assert_eq!(v4(addr), Ipv4Addr::new(192, 168, 1, 20));
    }
}
