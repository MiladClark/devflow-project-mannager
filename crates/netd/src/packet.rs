//! Raw IPv4/IPv6 + TCP/UDP parsing and in-place rewriting with checksum
//! maintenance (RFC 1071 sums, RFC 1624 incremental updates).
//!
//! Everything here is pure and unit-tested; the engine feeds it packets from
//! WinDivert (`WinDivertRecvEx` packs a batch contiguously — see [`split_batch`]).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;

pub const TCP_FIN: u8 = 0x01;
pub const TCP_SYN: u8 = 0x02;
pub const TCP_RST: u8 = 0x04;
pub const TCP_ACK: u8 = 0x10;

/// Transport header facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct L4 {
    /// Offset of the TCP/UDP header inside the packet.
    pub offset: usize,
    /// TCP: data offset in bytes (20..=60); UDP: 8.
    pub hdr_len: usize,
    pub src_port: u16,
    pub dst_port: u16,
    /// TCP flags byte (0 for UDP).
    pub flags: u8,
}

/// Parsed view of one IP packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    pub v6: bool,
    /// Total length according to the IP header.
    pub len: usize,
    /// Final protocol (after IPv6 extension headers).
    pub proto: u8,
    pub src: IpAddr,
    pub dst: IpAddr,
    /// `None` for fragments, truncated or non-TCP/UDP packets.
    pub l4: Option<L4>,
}

impl Packet {
    pub fn is_tcp(&self) -> bool {
        self.proto == PROTO_TCP && self.l4.is_some()
    }
    #[cfg(test)]
    pub fn is_udp(&self) -> bool {
        self.proto == PROTO_UDP && self.l4.is_some()
    }
    /// TCP SYN without ACK — the first packet of a new outbound connection.
    pub fn is_syn_only(&self) -> bool {
        self.is_tcp() && self.l4.map(|l| l.flags & (TCP_SYN | TCP_ACK) == TCP_SYN).unwrap_or(false)
    }
    pub fn tcp_flags(&self) -> u8 {
        if self.proto == PROTO_TCP {
            self.l4.map(|l| l.flags).unwrap_or(0)
        } else {
            0
        }
    }
    /// Absolute offset of the transport checksum field.
    fn l4_csum_off(&self) -> Option<usize> {
        let l4 = self.l4?;
        match self.proto {
            PROTO_TCP => Some(l4.offset + 16),
            PROTO_UDP => Some(l4.offset + 6),
            _ => None,
        }
    }
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

/// Length of the IP packet at the start of `buf` per its header (IPv4 total
/// length; IPv6 40 + payload length). `None` if it is not a sane IP header.
pub fn ip_packet_len(buf: &[u8]) -> Option<usize> {
    match buf.first()? >> 4 {
        4 => {
            if buf.len() < 20 {
                return None;
            }
            let ihl = (buf[0] & 0x0F) as usize * 4;
            let tot = be16(buf, 2) as usize;
            (ihl >= 20 && tot >= ihl).then_some(tot)
        }
        6 => {
            if buf.len() < 40 {
                return None;
            }
            Some(40 + be16(buf, 4) as usize)
        }
        _ => None,
    }
}

/// Split a WinDivert batch (packets packed back to back, no gaps) into
/// `(offset, len)` spans. Returns `false` unless exactly `expected` packets
/// cover the whole buffer — the caller then re-injects the batch untouched.
pub fn split_batch(buf: &[u8], expected: usize, out: &mut Vec<(usize, usize)>) -> bool {
    out.clear();
    let mut off = 0;
    while off < buf.len() && out.len() < expected {
        let Some(len) = ip_packet_len(&buf[off..]) else { return false };
        if len == 0 || off + len > buf.len() {
            return false;
        }
        out.push((off, len));
        off += len;
    }
    out.len() == expected && off == buf.len()
}

/// Parse an IP packet. `None` when the IP header itself is unusable.
pub fn parse(pkt: &[u8]) -> Option<Packet> {
    match pkt.first()? >> 4 {
        4 => {
            if pkt.len() < 20 {
                return None;
            }
            let ihl = (pkt[0] & 0x0F) as usize * 4;
            let tot = be16(pkt, 2) as usize;
            if ihl < 20 || tot < ihl || tot > pkt.len() {
                return None;
            }
            let proto = pkt[9];
            let frag = be16(pkt, 6);
            let fragmented = frag & 0x1FFF != 0 || frag & 0x2000 != 0;
            let src = IpAddr::V4(Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15]));
            let dst = IpAddr::V4(Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19]));
            let l4 = if fragmented { None } else { parse_l4(&pkt[..tot], ihl, proto) };
            Some(Packet { v6: false, len: tot, proto, src, dst, l4 })
        }
        6 => {
            if pkt.len() < 40 {
                return None;
            }
            let tot = 40 + be16(pkt, 4) as usize;
            if tot > pkt.len() {
                return None;
            }
            let mut a = [0u8; 16];
            a.copy_from_slice(&pkt[8..24]);
            let src = IpAddr::V6(Ipv6Addr::from(a));
            a.copy_from_slice(&pkt[24..40]);
            let dst = IpAddr::V6(Ipv6Addr::from(a));
            let mut next = pkt[6];
            let mut off = 40;
            let mut fragmented = false;
            for _ in 0..8 {
                match next {
                    // hop-by-hop, routing, destination options
                    0 | 43 | 60 => {
                        if off + 8 > tot {
                            return Some(Packet { v6: true, len: tot, proto: next, src, dst, l4: None });
                        }
                        let n = pkt[off];
                        off += (pkt[off + 1] as usize + 1) * 8;
                        next = n;
                    }
                    // authentication header
                    51 => {
                        if off + 8 > tot {
                            return Some(Packet { v6: true, len: tot, proto: next, src, dst, l4: None });
                        }
                        let n = pkt[off];
                        off += (pkt[off + 1] as usize + 2) * 4;
                        next = n;
                    }
                    // fragment header
                    44 => {
                        if off + 8 > tot {
                            return Some(Packet { v6: true, len: tot, proto: next, src, dst, l4: None });
                        }
                        next = pkt[off];
                        off += 8;
                        fragmented = true;
                        break;
                    }
                    _ => break,
                }
            }
            let l4 = if fragmented || off > tot { None } else { parse_l4(&pkt[..tot], off, next) };
            Some(Packet { v6: true, len: tot, proto: next, src, dst, l4 })
        }
        _ => None,
    }
}

fn parse_l4(pkt: &[u8], off: usize, proto: u8) -> Option<L4> {
    match proto {
        PROTO_TCP => {
            if off + 20 > pkt.len() {
                return None;
            }
            let doff = (pkt[off + 12] >> 4) as usize * 4;
            if doff < 20 || off + doff > pkt.len() {
                return None;
            }
            Some(L4 {
                offset: off,
                hdr_len: doff,
                src_port: be16(pkt, off),
                dst_port: be16(pkt, off + 2),
                flags: pkt[off + 13],
            })
        }
        PROTO_UDP => {
            if off + 8 > pkt.len() {
                return None;
            }
            Some(L4 { offset: off, hdr_len: 8, src_port: be16(pkt, off), dst_port: be16(pkt, off + 2), flags: 0 })
        }
        _ => None,
    }
}

// ------------------------------------------------------------------ checksums

/// One's-complement accumulation of big-endian 16-bit words (odd tail padded).
fn sum_words(data: &[u8], mut acc: u64) -> u64 {
    let mut chunks = data.chunks_exact(2);
    for c in &mut chunks {
        acc += u16::from_be_bytes([c[0], c[1]]) as u64;
    }
    if let [b] = chunks.remainder() {
        acc += (*b as u64) << 8;
    }
    acc
}

fn fold(mut acc: u64) -> u16 {
    while acc >> 16 != 0 {
        acc = (acc & 0xFFFF) + (acc >> 16);
    }
    acc as u16
}

/// Internet checksum (RFC 1071) of `data`.
#[cfg(test)]
pub fn checksum(data: &[u8]) -> u16 {
    !fold(sum_words(data, 0))
}

fn pseudo_header_sum(src: IpAddr, dst: IpAddr, proto: u8, l4_len: usize) -> u64 {
    let mut acc = match (src, dst) {
        (IpAddr::V4(s), IpAddr::V4(d)) => sum_words(&d.octets(), sum_words(&s.octets(), 0)),
        (IpAddr::V6(s), IpAddr::V6(d)) => sum_words(&d.octets(), sum_words(&s.octets(), 0)),
        _ => 0,
    };
    acc += proto as u64;
    acc += (l4_len as u64 >> 16) + (l4_len as u64 & 0xFFFF);
    acc
}

/// Compute the TCP/UDP checksum from scratch (the stored field is ignored).
pub fn compute_l4_checksum(pkt: &[u8], p: &Packet) -> Option<u16> {
    let l4 = p.l4?;
    let csum_off = p.l4_csum_off()?;
    let seg = &pkt[l4.offset..p.len];
    let rel = csum_off - l4.offset; // even (16 / 6) → word alignment preserved
    let mut acc = pseudo_header_sum(p.src, p.dst, p.proto, seg.len());
    acc = sum_words(&seg[..rel], acc);
    acc = sum_words(&seg[rel + 2..], acc);
    let c = !fold(acc);
    Some(if p.proto == PROTO_UDP && c == 0 { 0xFFFF } else { c })
}

/// IPv4 header checksum computed from scratch.
pub fn compute_ipv4_header_checksum(pkt: &[u8]) -> u16 {
    let ihl = (pkt[0] & 0x0F) as usize * 4;
    !fold(sum_words(&pkt[12..ihl], sum_words(&pkt[..10], 0)))
}

/// Recalculate every checksum (IPv4 header + TCP/UDP) from scratch. An IPv4
/// UDP checksum of 0 ("none") is left at 0. Returns false if unparseable.
pub fn recalc_checksums(pkt: &mut [u8]) -> bool {
    let Some(p) = parse(pkt) else { return false };
    if !p.v6 {
        let c = compute_ipv4_header_checksum(pkt);
        pkt[10..12].copy_from_slice(&c.to_be_bytes());
    }
    if let (Some(off), Some(_)) = (p.l4_csum_off(), p.l4) {
        if !(p.proto == PROTO_UDP && !p.v6 && be16(pkt, off) == 0) {
            if let Some(c) = compute_l4_checksum(pkt, &p) {
                pkt[off..off + 2].copy_from_slice(&c.to_be_bytes());
            }
        }
    }
    true
}

/// True when the stored checksums match a from-scratch computation.
#[cfg(test)]
pub fn checksums_valid(pkt: &[u8]) -> bool {
    let Some(p) = parse(pkt) else { return false };
    if !p.v6 && compute_ipv4_header_checksum(pkt) != be16(pkt, 10) {
        return false;
    }
    match (p.l4_csum_off(), p.l4) {
        (Some(off), Some(_)) => {
            let stored = be16(pkt, off);
            if p.proto == PROTO_UDP && !p.v6 && stored == 0 {
                return true;
            }
            compute_l4_checksum(pkt, &p) == Some(stored)
        }
        _ => true,
    }
}

/// RFC 1624 eqn. 3: `HC' = ~(~HC + ~m + m')`, word by word.
fn csum_update(csum: u16, old: &[u8], new: &[u8]) -> u16 {
    let mut acc: u64 = (!csum) as u64;
    for (o, n) in old.chunks_exact(2).zip(new.chunks_exact(2)) {
        acc += (!u16::from_be_bytes([o[0], o[1]])) as u64;
        acc += u16::from_be_bytes([n[0], n[1]]) as u64;
    }
    !fold(acc)
}

/// Overwrite `new.len()` bytes at `at` and patch the affected checksums
/// incrementally (when `update` is set). `in_ip_hdr` → the IPv4 header
/// checksum covers the field; `in_l4` → the TCP/UDP checksum covers it
/// (directly or through the pseudo-header).
fn write_field(pkt: &mut [u8], p: &Packet, at: usize, new: &[u8], in_ip_hdr: bool, in_l4: bool, update: bool) {
    let start = at & !1;
    let end = (at + new.len() + 1) & !1;
    let mut old_win = [0u8; 40];
    let win = end - start;
    debug_assert!(win <= old_win.len());
    old_win[..win].copy_from_slice(&pkt[start..end]);
    pkt[at..at + new.len()].copy_from_slice(new);
    if !update {
        return;
    }
    let mut new_win = [0u8; 40];
    new_win[..win].copy_from_slice(&pkt[start..end]);
    if in_ip_hdr && !p.v6 {
        let c = csum_update(be16(pkt, 10), &old_win[..win], &new_win[..win]);
        pkt[10..12].copy_from_slice(&c.to_be_bytes());
    }
    if in_l4 {
        if let Some(off) = p.l4_csum_off() {
            let stored = be16(pkt, off);
            if p.proto == PROTO_UDP && !p.v6 && stored == 0 {
                return; // no UDP checksum in use
            }
            let mut c = csum_update(stored, &old_win[..win], &new_win[..win]);
            if p.proto == PROTO_UDP && c == 0 {
                c = 0xFFFF;
            }
            pkt[off..off + 2].copy_from_slice(&c.to_be_bytes());
        }
    }
}

fn addr_bytes(a: &IpAddr) -> ([u8; 16], usize) {
    let mut b = [0u8; 16];
    match a {
        IpAddr::V4(v) => {
            b[..4].copy_from_slice(&v.octets());
            (b, 4)
        }
        IpAddr::V6(v) => {
            b.copy_from_slice(&v.octets());
            (b, 16)
        }
    }
}

/// Rewrite the source address (same family only). With `update_csums` the
/// IPv4 header and TCP/UDP checksums are patched incrementally; otherwise the
/// caller must [`recalc_checksums`].
pub fn set_src(pkt: &mut [u8], p: &mut Packet, addr: IpAddr, update_csums: bool) -> bool {
    if addr.is_ipv6() != p.v6 {
        return false;
    }
    let at = if p.v6 { 8 } else { 12 };
    let (b, n) = addr_bytes(&addr);
    write_field(pkt, p, at, &b[..n], true, p.l4.is_some(), update_csums);
    p.src = addr;
    true
}

/// Rewrite the destination address — see [`set_src`].
pub fn set_dst(pkt: &mut [u8], p: &mut Packet, addr: IpAddr, update_csums: bool) -> bool {
    if addr.is_ipv6() != p.v6 {
        return false;
    }
    let at = if p.v6 { 24 } else { 16 };
    let (b, n) = addr_bytes(&addr);
    write_field(pkt, p, at, &b[..n], true, p.l4.is_some(), update_csums);
    p.dst = addr;
    true
}

/// Clamp the MSS option of a TCP SYN to `max_mss`. Returns the previous MSS
/// when it was lowered.
pub fn clamp_mss(pkt: &mut [u8], p: &Packet, max_mss: u16, update_csums: bool) -> Option<u16> {
    let l4 = p.l4?;
    if p.proto != PROTO_TCP || l4.flags & TCP_SYN == 0 {
        return None;
    }
    let mut i = l4.offset + 20;
    let end = l4.offset + l4.hdr_len;
    while i < end {
        match pkt[i] {
            0 => break,
            1 => i += 1,
            kind => {
                if i + 1 >= end {
                    break;
                }
                let len = pkt[i + 1] as usize;
                if len < 2 || i + len > end {
                    break;
                }
                if kind == 2 && len == 4 {
                    let cur = be16(pkt, i + 2);
                    if cur > max_mss {
                        write_field(pkt, p, i + 2, &max_mss.to_be_bytes(), false, true, update_csums);
                        return Some(cur);
                    }
                    return None;
                }
                i += len;
            }
        }
    }
    None
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Independent (byte-pair, eager end-around-carry) checksum used to
    /// cross-check the production implementation.
    fn naive_csum(parts: &[&[u8]]) -> u16 {
        let mut bytes = Vec::new();
        for p in parts {
            bytes.extend_from_slice(p);
        }
        if bytes.len() % 2 == 1 {
            bytes.push(0);
        }
        let mut s: u32 = 0;
        for i in (0..bytes.len()).step_by(2) {
            s += ((bytes[i] as u32) << 8) | bytes[i + 1] as u32;
            if s > 0xFFFF {
                s = (s & 0xFFFF) + 1;
            }
        }
        !(s as u16)
    }

    fn naive_l4(src: IpAddr, dst: IpAddr, proto: u8, seg: &[u8]) -> u16 {
        let mut pseudo = Vec::new();
        match (src, dst) {
            (IpAddr::V4(s), IpAddr::V4(d)) => {
                pseudo.extend_from_slice(&s.octets());
                pseudo.extend_from_slice(&d.octets());
                pseudo.extend_from_slice(&[0, proto]);
                pseudo.extend_from_slice(&(seg.len() as u16).to_be_bytes());
            }
            (IpAddr::V6(s), IpAddr::V6(d)) => {
                pseudo.extend_from_slice(&s.octets());
                pseudo.extend_from_slice(&d.octets());
                pseudo.extend_from_slice(&(seg.len() as u32).to_be_bytes());
                pseudo.extend_from_slice(&[0, 0, 0, proto]);
            }
            _ => unreachable!(),
        }
        let c = naive_csum(&[&pseudo, seg]);
        if proto == PROTO_UDP && c == 0 {
            0xFFFF
        } else {
            c
        }
    }

    pub fn tcp_segment(sport: u16, dport: u16, flags: u8, options: &[u8], payload: &[u8]) -> Vec<u8> {
        assert!(options.len().is_multiple_of(4));
        let mut t = vec![0u8; 20];
        t[0..2].copy_from_slice(&sport.to_be_bytes());
        t[2..4].copy_from_slice(&dport.to_be_bytes());
        t[4..8].copy_from_slice(&0x1234_5678u32.to_be_bytes());
        t[12] = (((20 + options.len()) / 4) as u8) << 4;
        t[13] = flags;
        t[14..16].copy_from_slice(&64240u16.to_be_bytes());
        t.extend_from_slice(options);
        t.extend_from_slice(payload);
        t
    }

    pub fn udp_segment(sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
        let mut u = vec![0u8; 8];
        u[0..2].copy_from_slice(&sport.to_be_bytes());
        u[2..4].copy_from_slice(&dport.to_be_bytes());
        u[4..6].copy_from_slice(&((8 + payload.len()) as u16).to_be_bytes());
        u.extend_from_slice(payload);
        u
    }

    /// Build an IPv4 packet with correct checksums (computed by the naive
    /// implementation).
    pub fn ipv4(src: [u8; 4], dst: [u8; 4], proto: u8, mut seg: Vec<u8>) -> Vec<u8> {
        let mut h = vec![0u8; 20];
        h[0] = 0x45;
        h[2..4].copy_from_slice(&((20 + seg.len()) as u16).to_be_bytes());
        h[4..6].copy_from_slice(&0xBEEFu16.to_be_bytes());
        h[6] = 0x40; // DF
        h[8] = 128;
        h[9] = proto;
        h[12..16].copy_from_slice(&src);
        h[16..20].copy_from_slice(&dst);
        let c = naive_csum(&[&h]);
        h[10..12].copy_from_slice(&c.to_be_bytes());
        let off = if proto == PROTO_TCP { 16 } else { 6 };
        let c = naive_l4(IpAddr::from(src), IpAddr::from(dst), proto, &seg);
        seg[off..off + 2].copy_from_slice(&c.to_be_bytes());
        h.extend_from_slice(&seg);
        h
    }

    pub fn ipv6(src: Ipv6Addr, dst: Ipv6Addr, proto: u8, ext: Option<u8>, mut seg: Vec<u8>) -> Vec<u8> {
        let mut h = vec![0u8; 40];
        h[0] = 0x60;
        let ext_len = if ext.is_some() { 8 } else { 0 };
        h[4..6].copy_from_slice(&((seg.len() + ext_len) as u16).to_be_bytes());
        h[6] = ext.unwrap_or(proto);
        h[7] = 64;
        h[8..24].copy_from_slice(&src.octets());
        h[24..40].copy_from_slice(&dst.octets());
        if let Some(kind) = ext {
            let mut e = vec![0u8; 8];
            e[0] = proto;
            e[1] = 0;
            assert!(kind == 0 || kind == 60);
            h.extend_from_slice(&e);
        }
        let off = if proto == PROTO_TCP { 16 } else { 6 };
        let c = naive_l4(IpAddr::V6(src), IpAddr::V6(dst), proto, &seg);
        seg[off..off + 2].copy_from_slice(&c.to_be_bytes());
        h.extend_from_slice(&seg);
        h
    }

    #[test]
    fn ipv4_header_checksum_known_vector() {
        // Classic example: 4500 0073 0000 4000 4011 [b861] c0a8 0001 c0a8 00c7
        let mut h = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8, 0x00, 0x01, 0xc0, 0xa8,
            0x00, 0xc7,
        ];
        assert_eq!(compute_ipv4_header_checksum(&h), 0xb861);
        h[10] = 0xb8;
        h[11] = 0x61;
        assert_eq!(checksum(&h), 0);
    }

    #[test]
    fn parse_ipv4_tcp() {
        let pkt = ipv4([192, 168, 1, 10], [93, 184, 216, 34], PROTO_TCP, tcp_segment(50123, 443, TCP_SYN, &[], &[]));
        let p = parse(&pkt).unwrap();
        assert!(!p.v6);
        assert_eq!(p.len, pkt.len());
        assert_eq!(p.src, "192.168.1.10".parse::<IpAddr>().unwrap());
        assert_eq!(p.dst, "93.184.216.34".parse::<IpAddr>().unwrap());
        let l4 = p.l4.unwrap();
        assert_eq!((l4.src_port, l4.dst_port, l4.offset, l4.hdr_len), (50123, 443, 20, 20));
        assert!(p.is_syn_only());
        assert!(checksums_valid(&pkt));
    }

    #[test]
    fn parse_ipv4_udp_and_fragment() {
        let mut pkt = ipv4([10, 0, 0, 2], [8, 8, 8, 8], PROTO_UDP, udp_segment(53000, 53, b"hello dns"));
        let p = parse(&pkt).unwrap();
        assert!(p.is_udp());
        assert_eq!(p.l4.unwrap().dst_port, 53);
        assert!(checksums_valid(&pkt));
        // More-fragments set → no transport header is trusted.
        pkt[6] |= 0x20;
        assert!(parse(&pkt).unwrap().l4.is_none());
    }

    #[test]
    fn parse_rejects_garbage() {
        assert!(parse(&[]).is_none());
        assert!(parse(&[0x45, 0, 0]).is_none());
        let mut pkt = ipv4([1, 1, 1, 1], [2, 2, 2, 2], PROTO_TCP, tcp_segment(1, 2, TCP_ACK, &[], b"x"));
        pkt[2] = 0xFF; // total length beyond buffer
        assert!(parse(&pkt).is_none());
        // TCP data offset beyond packet → IP ok, L4 rejected
        let mut pkt = ipv4([1, 1, 1, 1], [2, 2, 2, 2], PROTO_TCP, tcp_segment(1, 2, TCP_ACK, &[], &[]));
        pkt[20 + 12] = 0xF0;
        assert!(parse(&pkt).unwrap().l4.is_none());
    }

    #[test]
    fn parse_ipv6_with_extension_header() {
        let s: Ipv6Addr = "2001:db8::1".parse().unwrap();
        let d: Ipv6Addr = "2606:4700::1111".parse().unwrap();
        let pkt = ipv6(s, d, PROTO_TCP, Some(0), tcp_segment(40000, 443, TCP_SYN | TCP_ACK, &[], b"abc"));
        let p = parse(&pkt).unwrap();
        assert!(p.v6);
        assert_eq!(p.proto, PROTO_TCP);
        assert_eq!(p.l4.unwrap().offset, 48);
        assert!(!p.is_syn_only());
        assert!(checksums_valid(&pkt));
    }

    #[test]
    fn batch_split() {
        let a = ipv4([1, 2, 3, 4], [5, 6, 7, 8], PROTO_UDP, udp_segment(1, 2, b"aaaa"));
        let b = ipv6("::1".parse().unwrap(), "::2".parse().unwrap(), PROTO_UDP, None, udp_segment(3, 4, b"bb"));
        let mut buf = a.clone();
        buf.extend_from_slice(&b);
        let mut spans = Vec::new();
        assert!(split_batch(&buf, 2, &mut spans));
        assert_eq!(spans, vec![(0, a.len()), (a.len(), b.len())]);
        assert!(!split_batch(&buf, 3, &mut spans));
        assert!(!split_batch(&buf[..buf.len() - 1], 2, &mut spans));
    }

    #[test]
    fn incremental_src_rewrite_matches_full_recompute_v4_tcp() {
        let mut pkt = ipv4([192, 168, 1, 10], [93, 184, 216, 34], PROTO_TCP, tcp_segment(50123, 443, TCP_ACK, &[], b"GET / HTTP/1.1\r\n\r\n!"));
        let mut p = parse(&pkt).unwrap();
        assert!(set_src(&mut pkt, &mut p, "10.20.30.40".parse().unwrap(), true));
        assert!(checksums_valid(&pkt), "incremental update must keep checksums valid");
        let mut full = pkt.clone();
        recalc_checksums(&mut full);
        assert_eq!(pkt, full);
        assert_eq!(parse(&pkt).unwrap().src, "10.20.30.40".parse::<IpAddr>().unwrap());
    }

    #[test]
    fn dst_rewrite_v4_udp_and_zero_checksum() {
        let mut pkt = ipv4([8, 8, 8, 8], [10, 20, 30, 40], PROTO_UDP, udp_segment(53, 53000, b"resp"));
        let mut p = parse(&pkt).unwrap();
        set_dst(&mut pkt, &mut p, "192.168.1.10".parse().unwrap(), true);
        assert!(checksums_valid(&pkt));
        // UDP checksum 0 = "none": must stay 0 after rewriting.
        let mut pkt = ipv4([8, 8, 8, 8], [10, 20, 30, 40], PROTO_UDP, udp_segment(53, 53000, b"resp"));
        pkt[26] = 0;
        pkt[27] = 0;
        let ipc = compute_ipv4_header_checksum(&pkt);
        pkt[10..12].copy_from_slice(&ipc.to_be_bytes());
        let mut p = parse(&pkt).unwrap();
        set_dst(&mut pkt, &mut p, "192.168.1.10".parse().unwrap(), true);
        assert_eq!(&pkt[26..28], &[0, 0]);
        assert!(checksums_valid(&pkt));
    }

    #[test]
    fn ipv6_rewrite_both_ways() {
        let s: Ipv6Addr = "2001:db8:1::10".parse().unwrap();
        let d: Ipv6Addr = "2a00:1450::200e".parse().unwrap();
        let mut pkt = ipv6(s, d, PROTO_UDP, None, udp_segment(5000, 443, b"quic-initial"));
        let mut p = parse(&pkt).unwrap();
        set_src(&mut pkt, &mut p, "2001:db8:2::99".parse().unwrap(), true);
        assert!(checksums_valid(&pkt));
        set_dst(&mut pkt, &mut p, "2001:db8:3::1".parse().unwrap(), true);
        assert!(checksums_valid(&pkt));
        // family mismatch is refused
        assert!(!set_src(&mut pkt, &mut p, "1.2.3.4".parse().unwrap(), true));
    }

    #[test]
    fn rewrite_without_update_then_full_recalc() {
        let mut pkt = ipv4([192, 168, 1, 10], [1, 1, 1, 1], PROTO_TCP, tcp_segment(1000, 80, TCP_ACK | 0x08, &[], b"odd"));
        // Simulate checksum offload: garbage checksums on capture.
        pkt[10] ^= 0x55;
        pkt[36] ^= 0xAA;
        let mut p = parse(&pkt).unwrap();
        set_src(&mut pkt, &mut p, "172.16.0.5".parse().unwrap(), false);
        assert!(!checksums_valid(&pkt));
        assert!(recalc_checksums(&mut pkt));
        assert!(checksums_valid(&pkt));
    }

    #[test]
    fn mss_clamp_aligned_and_unaligned() {
        // MSS 1460 right at the start of the options (aligned).
        let opts = [2, 4, 0x05, 0xB4, 1, 1, 4, 2];
        let mut pkt = ipv4([10, 0, 0, 2], [1, 1, 1, 1], PROTO_TCP, tcp_segment(1, 2, TCP_SYN, &opts, &[]));
        let p = parse(&pkt).unwrap();
        assert_eq!(clamp_mss(&mut pkt, &p, 1380, true), Some(1460));
        assert_eq!(&pkt[40 + 2..40 + 4], &1380u16.to_be_bytes());
        assert!(checksums_valid(&pkt));
        // Already small enough → untouched.
        assert_eq!(clamp_mss(&mut pkt, &p, 1400, true), None);
        // MSS after one NOP → value at an odd offset.
        let opts = [1, 2, 4, 0x05, 0xB4, 1, 1, 0];
        let mut pkt = ipv4([10, 0, 0, 2], [1, 1, 1, 1], PROTO_TCP, tcp_segment(1, 2, TCP_SYN, &opts, &[]));
        let p = parse(&pkt).unwrap();
        assert_eq!(clamp_mss(&mut pkt, &p, 1200, true), Some(1460));
        assert!(checksums_valid(&pkt));
        // Not a SYN → no clamping.
        let mut pkt = ipv4([10, 0, 0, 2], [1, 1, 1, 1], PROTO_TCP, tcp_segment(1, 2, TCP_ACK, &[2, 4, 5, 0xB4], &[]));
        let p = parse(&pkt).unwrap();
        assert_eq!(clamp_mss(&mut pkt, &p, 1000, true), None);
    }

    #[test]
    fn production_checksum_agrees_with_naive_on_random_payloads() {
        let mut seed: u32 = 0x1234_5678;
        for len in 0..64usize {
            let payload: Vec<u8> = (0..len)
                .map(|_| {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (seed >> 16) as u8
                })
                .collect();
            let pkt = ipv4([10, 1, 2, 3], [4, 5, 6, 7], PROTO_TCP, tcp_segment(7, 9, TCP_ACK, &[], &payload));
            assert!(checksums_valid(&pkt), "len {len}");
            let pkt = ipv6("fe80::1".parse().unwrap(), "fe80::2".parse().unwrap(), PROTO_UDP, None, udp_segment(7, 9, &payload));
            assert!(checksums_valid(&pkt), "v6 len {len}");
        }
    }
}
