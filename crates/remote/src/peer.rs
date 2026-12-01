//! Who is on the other end of a tunnel connection. A forward reaches a
//! remote service with the SSH user's rights — a database, or the Docker API
//! (root on the server) — so it serves only processes of the Windows account
//! running DevFlow, not every account on this machine that can reach
//! 127.0.0.1 (other signed-in users, services). Same policy as a unix-socket
//! forward with 0600 permissions.

use std::net::SocketAddr;

/// Ok when the process that opened `peer` → `local` (our listener) runs as
/// the same Windows user as DevFlow. Fails closed: an owner that cannot be
/// determined or inspected is refused.
pub(crate) fn check(peer: SocketAddr, local: SocketAddr) -> Result<(), String> {
    imp::check(peer, local)
}

#[cfg(windows)]
mod imp {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::sync::OnceLock;

    use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
    };
    use windows::Win32::Networking::WinSock::AF_INET;
    use windows::Win32::Security::{GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};

    fn port(raw: u32) -> u16 {
        u16::from_be((raw & 0xffff) as u16)
    }

    fn v4(raw: u32) -> Ipv4Addr {
        Ipv4Addr::from(raw.to_ne_bytes())
    }

    /// IPv4 TCP connections with their owning process.
    fn rows() -> Option<Vec<MIB_TCPROW_OWNER_PID>> {
        let mut size: u32 = 64 * 1024;
        for _ in 0..6 {
            let mut buf = vec![0u64; (size as usize).div_ceil(8) + 1];
            let ret = unsafe {
                GetExtendedTcpTable(Some(buf.as_mut_ptr() as *mut _), &mut size, false, AF_INET.0 as u32, TCP_TABLE_OWNER_PID_CONNECTIONS, 0)
            };
            if ret == NO_ERROR.0 {
                return Some(unsafe {
                    let t = buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
                    let n = (*t).dwNumEntries as usize;
                    std::slice::from_raw_parts((*t).table.as_ptr(), n).to_vec()
                });
            }
            if ret != ERROR_INSUFFICIENT_BUFFER.0 {
                return None;
            }
            size += 16 * 1024; // the table can grow between calls
        }
        None
    }

    /// The process owning the client end `peer` of a connection to `local`.
    pub(super) fn owning_pid(peer: SocketAddr, local: SocketAddr) -> Option<u32> {
        let (IpAddr::V4(pip), IpAddr::V4(lip)) = (peer.ip(), local.ip()) else { return None };
        rows()?
            .into_iter()
            .find(|r| {
                v4(r.dwLocalAddr) == pip && port(r.dwLocalPort) == peer.port() && v4(r.dwRemoteAddr) == lip && port(r.dwRemotePort) == local.port()
            })
            .map(|r| r.dwOwningPid)
    }

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// The user SID (binary) of a process' token.
    fn user_sid(process: HANDLE) -> Option<Vec<u8>> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
            let token = Handle(token);
            let mut len = 0u32;
            let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut len);
            if len == 0 || len > 64 * 1024 {
                return None;
            }
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            GetTokenInformation(token.0, TokenUser, Some(buf.as_mut_ptr() as *mut _), len, &mut len).ok()?;
            let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
            let n = GetLengthSid(sid) as usize;
            if n == 0 || n > 256 {
                return None;
            }
            Some(std::slice::from_raw_parts(sid.0 as *const u8, n).to_vec())
        }
    }

    fn own_sid() -> Option<&'static [u8]> {
        static OWN: OnceLock<Option<Vec<u8>>> = OnceLock::new();
        OWN.get_or_init(|| user_sid(unsafe { GetCurrentProcess() })).as_deref()
    }

    pub(super) fn same_user(pid: u32) -> bool {
        if pid == std::process::id() {
            return true;
        }
        let Some(own) = own_sid() else { return false };
        let Ok(h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
            // another account's process is not even queryable
            return false;
        };
        let h = Handle(h);
        user_sid(h.0).is_some_and(|sid| sid == own)
    }

    pub(super) fn check(peer: SocketAddr, local: SocketAddr) -> Result<(), String> {
        let pid = owning_pid(peer, local).ok_or_else(|| format!("cannot tell which process connected from {peer}"))?;
        if same_user(pid) {
            Ok(())
        } else {
            Err(format!("refused a connection from {peer} (process {pid} runs as another Windows user)"))
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::net::SocketAddr;

    pub(super) fn check(_peer: SocketAddr, _local: SocketAddr) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Connections from DevFlow's own process and from other processes of
    /// the same user are served; the owner lookup finds the right process.
    #[test]
    fn same_user_connections_are_allowed() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let local = l.local_addr().unwrap();
        let c = std::net::TcpStream::connect(local).unwrap();
        let (_s, peer) = l.accept().unwrap();
        assert_eq!(peer, c.local_addr().unwrap());
        assert_eq!(imp::owning_pid(peer, local), Some(std::process::id()));
        assert!(check(peer, local).is_ok());

        // another process of this user (PowerShell connecting to the listener)
        let script = format!(
            "$c = New-Object Net.Sockets.TcpClient('127.0.0.1', {}); Start-Sleep -Seconds 5; $c.Close()",
            local.port()
        );
        let mut child = devflow_core::proc::std_command("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .spawn()
            .unwrap();
        let (_s2, peer2) = l.accept().unwrap();
        let pid = imp::owning_pid(peer2, local);
        assert!(pid.is_some_and(|p| p != std::process::id()), "{pid:?}");
        assert!(imp::same_user(pid.unwrap()));
        assert!(check(peer2, local).is_ok());
        let _ = child.kill();
        let _ = child.wait();

        // a connection that is not in the table (made-up peer) is refused
        let bogus: SocketAddr = "127.0.0.1:1".parse().unwrap();
        assert!(check(bogus, local).is_err());
        // a process of another account (System, pid 4) is refused
        assert!(!imp::same_user(4));
    }
}
