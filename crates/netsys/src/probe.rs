//! Internet reachability probe through one local address.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, SockAddr, Socket, Type};

fn targets(v6: bool) -> [SocketAddr; 2] {
    if v6 {
        [
            SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111)), 443),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888)), 443),
        ]
    } else {
        [
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(1, 1, 1, 1)), 443),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 443),
        ]
    }
}

/// TCP connect to 1.1.1.1:443 then 8.8.8.8:443 (IPv6: Cloudflare/Google
/// resolvers) with the socket bound to `local_ip`; Windows' strong host model
/// keeps the connection on that address's interface. Returns connect latency.
pub fn probe_internet(local_ip: IpAddr, timeout: Duration) -> Result<Duration, String> {
    if local_ip.is_unspecified() || local_ip.is_loopback() {
        return Err(format!("{local_ip} is not a usable local address"));
    }
    let deadline = Instant::now() + timeout;
    let mut last_err = String::new();
    for (i, t) in targets(local_ip.is_ipv6()).iter().enumerate() {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        // leave the second target some of the budget
        let budget = if i == 0 { remaining.mul_f32(0.6).max(Duration::from_millis(300)) } else { remaining };
        let sock = Socket::new(Domain::for_address(*t), Type::STREAM, Some(Protocol::TCP)).map_err(|e| format!("socket: {e}"))?;
        sock.bind(&SockAddr::from(SocketAddr::new(local_ip, 0))).map_err(|e| format!("bind {local_ip}: {e}"))?;
        let start = Instant::now();
        match sock.connect_timeout(&SockAddr::from(*t), budget) {
            Ok(()) => {
                let d = start.elapsed();
                let _ = sock.shutdown(Shutdown::Both);
                return Ok(d);
            }
            Err(e) => last_err = format!("{t}: {e}"),
        }
    }
    Err(if last_err.is_empty() { "timed out".into() } else { last_err })
}
