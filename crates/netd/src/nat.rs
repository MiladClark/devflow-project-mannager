//! Source-NAT table behind "use this connection for this app".
//!
//! Windows has no per-app routing, so a NEW flow of a pinned app gets its
//! source address rewritten to the pinned adapter's address (strong-host send
//! then routes it out of that adapter). Replies to `(nat_ip, port)` are
//! rewritten back to the original local address and re-injected inbound on the
//! ORIGINAL interface (strong-host receive). Ports are never changed.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use crate::packet::{PROTO_TCP, TCP_ACK, TCP_FIN, TCP_RST, TCP_SYN};

pub const TCP_IDLE_MS: u64 = 300_000;
pub const UDP_IDLE_MS: u64 = 60_000;
/// Half-closed TCP (one FIN seen) expires faster.
pub const TCP_HALF_CLOSED_MS: u64 = 120_000;
/// After both FINs or an RST keep the entry briefly for the last ACKs/retransmits.
pub const TCP_LINGER_MS: u64 = 10_000;
pub const DEFAULT_MAX_ENTRIES: usize = 65_536;

/// Original 5-tuple, seen from the local side (local = original address).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FlowKey {
    pub proto: u8,
    pub local: SocketAddr,
    pub remote: SocketAddr,
}

/// What replies look like: they are addressed to `(nat_ip, local port)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RevKey {
    pub proto: u8,
    pub nat: SocketAddr,
    pub remote: SocketAddr,
}

#[derive(Debug, Clone)]
pub struct NatEntry {
    pub key: FlowKey,
    pub nat_ip: IpAddr,
    /// Interface owning the original local address (inbound re-injection).
    pub orig_if: u32,
    /// Interface owning `nat_ip`.
    pub nat_if: u32,
    /// App slot (engine-internal app index).
    pub app: u32,
    pub created_ms: u64,
    pub last_ms: u64,
    pub fin_out: bool,
    pub fin_in: bool,
    /// Set once both FINs or an RST were seen.
    pub closing_since: Option<u64>,
    /// MSS to clamp SYN (re)transmissions to (0 = none): the pinned adapter's
    /// MTU may be smaller than the one the stack sized the SYN for.
    pub mss_clamp: u16,
}

impl NatEntry {
    pub fn rev_key(&self) -> RevKey {
        RevKey { proto: self.key.proto, nat: SocketAddr::new(self.nat_ip, self.key.local.port()), remote: self.key.remote }
    }

    fn observe_tcp(&mut self, outbound: bool, flags: u8, now: u64) {
        if self.key.proto != PROTO_TCP {
            return;
        }
        // A fresh SYN on a closing tuple = port reuse → start over.
        if flags & (TCP_SYN | TCP_ACK) == TCP_SYN && self.closing_since.is_some() {
            self.fin_out = false;
            self.fin_in = false;
            self.closing_since = None;
            self.created_ms = now;
            return;
        }
        if flags & TCP_RST != 0 {
            self.closing_since.get_or_insert(now);
            return;
        }
        if flags & TCP_FIN != 0 {
            if outbound {
                self.fin_out = true;
            } else {
                self.fin_in = true;
            }
            if self.fin_out && self.fin_in {
                self.closing_since.get_or_insert(now);
            }
        }
    }

    pub fn expired(&self, now: u64) -> bool {
        if let Some(t) = self.closing_since {
            return now.saturating_sub(t) >= TCP_LINGER_MS;
        }
        let idle = now.saturating_sub(self.last_ms);
        if self.key.proto == PROTO_TCP {
            if self.fin_out || self.fin_in {
                idle >= TCP_HALF_CLOSED_MS
            } else {
                idle >= TCP_IDLE_MS
            }
        } else {
            idle >= UDP_IDLE_MS
        }
    }
}

#[derive(Debug)]
pub struct NatTable {
    fwd: HashMap<FlowKey, NatEntry>,
    rev: HashMap<RevKey, FlowKey>,
    max: usize,
}

impl Default for NatTable {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_ENTRIES)
    }
}

impl NatTable {
    pub fn new(max: usize) -> Self {
        Self { fwd: HashMap::new(), rev: HashMap::new(), max }
    }

    pub fn len(&self) -> usize {
        self.fwd.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fwd.is_empty()
    }

    /// Insert a new mapping. Fails when the table is full or the reply tuple
    /// would be ambiguous (another flow already owns `(nat_ip, port, remote)`).
    pub fn insert(&mut self, e: NatEntry) -> bool {
        if self.fwd.len() >= self.max && !self.fwd.contains_key(&e.key) {
            return false;
        }
        let rk = e.rev_key();
        if let Some(owner) = self.rev.get(&rk) {
            if *owner != e.key {
                return false;
            }
        }
        if let Some(old) = self.fwd.get(&e.key) {
            let old_rk = old.rev_key();
            self.rev.remove(&old_rk);
        }
        self.rev.insert(rk, e.key);
        self.fwd.insert(e.key, e);
        true
    }

    /// Outbound packet of a known flow: refresh + track TCP state.
    pub fn outbound(&mut self, key: &FlowKey, tcp_flags: u8, now: u64) -> Option<&NatEntry> {
        let e = self.fwd.get_mut(key)?;
        e.last_ms = now;
        e.observe_tcp(true, tcp_flags, now);
        Some(e)
    }

    /// Inbound packet addressed to `(nat_ip, port)` from `remote`.
    pub fn inbound(&mut self, rk: &RevKey, tcp_flags: u8, now: u64) -> Option<&NatEntry> {
        let key = *self.rev.get(rk)?;
        let e = self.fwd.get_mut(&key)?;
        e.last_ms = now;
        e.observe_tcp(false, tcp_flags, now);
        Some(e)
    }

    #[cfg(test)]
    pub fn get(&self, key: &FlowKey) -> Option<&NatEntry> {
        self.fwd.get(key)
    }

    /// Drop finished / idle entries. Returns how many were removed.
    pub fn expire(&mut self, now: u64) -> usize {
        let dead: Vec<FlowKey> = self.fwd.values().filter(|e| e.expired(now)).map(|e| e.key).collect();
        for k in &dead {
            if let Some(e) = self.fwd.remove(k) {
                self.rev.remove(&e.rev_key());
            }
        }
        dead.len()
    }

    #[cfg(test)]
    pub fn clear(&mut self) {
        self.fwd.clear();
        self.rev.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::PROTO_UDP;

    fn sa(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn entry(proto: u8, local: &str, remote: &str, nat_ip: &str, now: u64) -> NatEntry {
        NatEntry {
            key: FlowKey { proto, local: sa(local), remote: sa(remote) },
            nat_ip: nat_ip.parse().unwrap(),
            orig_if: 7,
            nat_if: 12,
            app: 3,
            created_ms: now,
            last_ms: now,
            fin_out: false,
            fin_in: false,
            closing_since: None,
            mss_clamp: 0,
        }
    }

    #[test]
    fn forward_and_reverse_lookup() {
        let mut t = NatTable::default();
        let e = entry(PROTO_TCP, "192.168.1.10:50000", "1.2.3.4:443", "10.0.0.5", 0);
        assert!(t.insert(e.clone()));
        let rk = RevKey { proto: PROTO_TCP, nat: sa("10.0.0.5:50000"), remote: sa("1.2.3.4:443") };
        let back = t.inbound(&rk, TCP_ACK, 10).unwrap();
        assert_eq!(back.key.local, sa("192.168.1.10:50000"));
        assert_eq!(back.orig_if, 7);
        assert!(t.outbound(&e.key, TCP_ACK, 20).is_some());
        // unrelated remote → no match
        let other = RevKey { proto: PROTO_TCP, nat: sa("10.0.0.5:50000"), remote: sa("1.2.3.4:80") };
        assert!(t.inbound(&other, 0, 30).is_none());
    }

    #[test]
    fn fin_both_ways_then_linger() {
        let mut t = NatTable::default();
        let e = entry(PROTO_TCP, "192.168.1.10:50001", "1.2.3.4:443", "10.0.0.5", 0);
        let rk = e.rev_key();
        t.insert(e.clone());
        t.outbound(&e.key, TCP_FIN | TCP_ACK, 1_000);
        assert_eq!(t.expire(1_000 + TCP_LINGER_MS + 1), 0, "half-closed is not closing yet");
        t.inbound(&rk, TCP_FIN | TCP_ACK, 2_000);
        assert_eq!(t.expire(2_000 + TCP_LINGER_MS - 1), 0);
        assert_eq!(t.expire(2_000 + TCP_LINGER_MS), 1);
        assert!(t.is_empty());
        assert!(t.inbound(&rk, TCP_ACK, 50_000).is_none(), "reverse index cleaned up");
    }

    #[test]
    fn rst_closes_and_syn_reuses() {
        let mut t = NatTable::default();
        let e = entry(PROTO_TCP, "192.168.1.10:50002", "1.2.3.4:443", "10.0.0.5", 0);
        t.insert(e.clone());
        t.inbound(&e.rev_key(), TCP_RST, 500);
        assert!(t.get(&e.key).unwrap().closing_since.is_some());
        // Same tuple reused by a new connection before the linger ran out.
        t.outbound(&e.key, TCP_SYN, 600);
        assert!(t.get(&e.key).unwrap().closing_since.is_none());
        assert_eq!(t.expire(600 + TCP_LINGER_MS + 1), 0);
    }

    #[test]
    fn idle_expiry_tcp_vs_udp() {
        let mut t = NatTable::default();
        let tcp = entry(PROTO_TCP, "192.168.1.10:50003", "1.2.3.4:443", "10.0.0.5", 0);
        let udp = entry(PROTO_UDP, "192.168.1.10:50004", "8.8.8.8:443", "10.0.0.5", 0);
        t.insert(tcp.clone());
        t.insert(udp.clone());
        assert_eq!(t.expire(UDP_IDLE_MS - 1), 0);
        assert_eq!(t.expire(UDP_IDLE_MS), 1);
        assert!(t.get(&tcp.key).is_some());
        t.outbound(&tcp.key, TCP_ACK, 200_000); // activity refreshes
        assert_eq!(t.expire(200_000 + TCP_IDLE_MS - 1), 0);
        assert_eq!(t.expire(200_000 + TCP_IDLE_MS), 1);
        // half-closed uses the shorter timeout
        let hc = entry(PROTO_TCP, "192.168.1.10:50005", "1.2.3.4:443", "10.0.0.5", 0);
        t.insert(hc.clone());
        t.outbound(&hc.key, TCP_FIN | TCP_ACK, 0);
        assert_eq!(t.expire(TCP_HALF_CLOSED_MS), 1);
    }

    #[test]
    fn capacity_and_reply_collisions() {
        let mut t = NatTable::new(2);
        assert!(t.insert(entry(PROTO_UDP, "192.168.1.10:1000", "8.8.8.8:53", "10.0.0.5", 0)));
        // Different original IP, same port & remote, same NAT IP → replies would be ambiguous.
        assert!(!t.insert(entry(PROTO_UDP, "192.168.2.10:1000", "8.8.8.8:53", "10.0.0.5", 0)));
        assert!(t.insert(entry(PROTO_UDP, "192.168.1.10:1001", "8.8.8.8:53", "10.0.0.5", 0)));
        assert!(!t.insert(entry(PROTO_UDP, "192.168.1.10:1002", "8.8.8.8:53", "10.0.0.5", 0)), "full");
        assert_eq!(t.len(), 2);
        t.clear();
        assert!(t.is_empty());
    }
}
