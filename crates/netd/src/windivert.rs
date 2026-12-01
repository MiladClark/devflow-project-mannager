//! Hand-written FFI for WinDivert 2.2, loaded at runtime with `libloading`
//! from the executable's folder (never from the DLL search path).
//!
//! ABI verified against the official `include/windivert.h` of v2.2.2
//! (identical on `master`), plus `sys/windivert.c` for the address encoding:
//! * `WINDIVERT_ADDRESS` is 80 bytes: `INT64 Timestamp` @0; one `UINT32`
//!   bitfield @8 (MSVC packs from the LSB: Layer:8, Event:8, Sniffed:1,
//!   Outbound:1, Loopback:1, Impostor:1, IPv6:1, IPChecksum:1, TCPChecksum:1,
//!   UDPChecksum:1, Reserved1:8); `UINT32 Reserved2` @12; a 64-byte union @16
//!   (8-byte aligned because of the UINT64 endpoint ids).
//! * `WINDIVERT_DATA_NETWORK { UINT32 IfIdx, SubIfIdx }`;
//!   `WINDIVERT_DATA_FLOW` / `_SOCKET { UINT64 EndpointId, ParentEndpointId;
//!   UINT32 ProcessId, LocalAddr[4], RemoteAddr[4]; UINT16 LocalPort,
//!   RemotePort; UINT8 Protocol }` (offsets 0/8/16/20/36/52/54/56, size 64).
//! * FLOW/SOCKET addresses are in host order with word 3 most significant;
//!   IPv4 is IPv4-mapped: `{addr, 0x0000FFFF, 0, 0}` (driver:
//!   `windivert_get_ipv4_addr` / `windivert_get_ipv6_addr`). Ports are host order.
//! * Functions use the default C calling convention (`extern __declspec(dllimport)`).

use std::ffi::{c_char, c_void, CString};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub type Handle = *mut c_void;
const INVALID_HANDLE_VALUE: isize = -1;

// WINDIVERT_LAYER
pub const LAYER_NETWORK: i32 = 0;
#[allow(dead_code)]
pub const LAYER_NETWORK_FORWARD: i32 = 1;
#[allow(dead_code)]
pub const LAYER_FLOW: i32 = 2;
pub const LAYER_SOCKET: i32 = 3;
#[allow(dead_code)]
pub const LAYER_REFLECT: i32 = 4;

// WINDIVERT_EVENT
pub const EVENT_SOCKET_BIND: u8 = 3;
pub const EVENT_SOCKET_CONNECT: u8 = 4;
pub const EVENT_SOCKET_LISTEN: u8 = 5;
pub const EVENT_SOCKET_ACCEPT: u8 = 6;
pub const EVENT_SOCKET_CLOSE: u8 = 7;

// WINDIVERT_FLAG_*
pub const FLAG_SNIFF: u64 = 0x0001;
#[allow(dead_code)]
pub const FLAG_DROP: u64 = 0x0002;
pub const FLAG_RECV_ONLY: u64 = 0x0004;
#[allow(dead_code)]
pub const FLAG_SEND_ONLY: u64 = 0x0008;
#[allow(dead_code)]
pub const FLAG_NO_INSTALL: u64 = 0x0010;
#[allow(dead_code)]
pub const FLAG_FRAGMENTS: u64 = 0x0020;

// WINDIVERT_PARAM
pub const PARAM_QUEUE_LENGTH: i32 = 0;
pub const PARAM_QUEUE_TIME: i32 = 1;
pub const PARAM_QUEUE_SIZE: i32 = 2;
pub const PARAM_VERSION_MAJOR: i32 = 3;
pub const PARAM_VERSION_MINOR: i32 = 4;

pub const PARAM_QUEUE_LENGTH_MAX: u64 = 16384;
#[allow(dead_code)]
pub const PARAM_QUEUE_TIME_MAX: u64 = 16000;
pub const PARAM_QUEUE_SIZE_MAX: u64 = 33_554_432;

// WINDIVERT_SHUTDOWN
pub const SHUTDOWN_RECV: i32 = 0x1;
#[allow(dead_code)]
pub const SHUTDOWN_SEND: i32 = 0x2;
pub const SHUTDOWN_BOTH: i32 = 0x3;

pub const BATCH_MAX: usize = 0xFF;
pub const MTU_MAX: usize = 40 + 0xFFFF;

// Win32 error codes we care about.
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
pub const ERROR_NO_DATA: u32 = 232;
pub const ERROR_INVALID_IMAGE_HASH: u32 = 577;
pub const ERROR_DRIVER_FAILED_PRIOR_UNLOAD: u32 = 654;
pub const ERROR_OPERATION_ABORTED: u32 = 995;
pub const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
pub const ERROR_HOST_UNREACHABLE: u32 = 1232;
pub const ERROR_DRIVER_BLOCKED: u32 = 1275;
pub const EPT_S_NOT_REGISTERED: u32 = 1753;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DataNetwork {
    pub if_idx: u32,
    pub sub_if_idx: u32,
}

/// `WINDIVERT_DATA_FLOW` and `WINDIVERT_DATA_SOCKET` (identical layout).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct DataEndpoint {
    pub endpoint_id: u64,
    pub parent_endpoint_id: u64,
    pub process_id: u32,
    pub local_addr: [u32; 4],
    pub remote_addr: [u32; 4],
    pub local_port: u16,
    pub remote_port: u16,
    pub protocol: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub union AddrData {
    pub network: DataNetwork,
    pub flow: DataEndpoint,
    pub socket: DataEndpoint,
    pub reserved: [u8; 64],
}

/// `WINDIVERT_ADDRESS`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Address {
    pub timestamp: i64,
    bits: u32,
    reserved2: u32,
    pub data: AddrData,
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<Address>() == 80);
    assert!(align_of::<Address>() == 8);
    assert!(offset_of!(Address, bits) == 8);
    assert!(offset_of!(Address, data) == 16);
    assert!(size_of::<AddrData>() == 64);
    assert!(size_of::<DataNetwork>() == 8);
    assert!(size_of::<DataEndpoint>() == 64);
    assert!(offset_of!(DataEndpoint, process_id) == 16);
    assert!(offset_of!(DataEndpoint, local_addr) == 20);
    assert!(offset_of!(DataEndpoint, remote_addr) == 36);
    assert!(offset_of!(DataEndpoint, local_port) == 52);
    assert!(offset_of!(DataEndpoint, remote_port) == 54);
    assert!(offset_of!(DataEndpoint, protocol) == 56);
};

const BIT_SNIFFED: u32 = 1 << 16;
const BIT_OUTBOUND: u32 = 1 << 17;
#[allow(dead_code)]
const BIT_LOOPBACK: u32 = 1 << 18;
#[allow(dead_code)]
const BIT_IMPOSTOR: u32 = 1 << 19;
#[allow(dead_code)]
const BIT_IPV6: u32 = 1 << 20;
const BIT_IP_CSUM: u32 = 1 << 21;
const BIT_TCP_CSUM: u32 = 1 << 22;
const BIT_UDP_CSUM: u32 = 1 << 23;

impl Default for Address {
    fn default() -> Self {
        Self { timestamp: 0, bits: 0, reserved2: 0, data: AddrData { reserved: [0; 64] } }
    }
}

impl Address {
    fn bit(&self, b: u32) -> bool {
        self.bits & b != 0
    }
    fn set_bit(&mut self, b: u32, v: bool) {
        if v {
            self.bits |= b
        } else {
            self.bits &= !b
        }
    }
#[allow(dead_code)]
    pub fn layer(&self) -> u8 {
        (self.bits & 0xFF) as u8
    }
    pub fn event(&self) -> u8 {
        ((self.bits >> 8) & 0xFF) as u8
    }
    #[allow(dead_code)]
    pub fn sniffed(&self) -> bool {
        self.bit(BIT_SNIFFED)
    }
    pub fn outbound(&self) -> bool {
        self.bit(BIT_OUTBOUND)
    }
#[allow(dead_code)]
    pub fn loopback(&self) -> bool {
        self.bit(BIT_LOOPBACK)
    }
#[allow(dead_code)]
    pub fn impostor(&self) -> bool {
        self.bit(BIT_IMPOSTOR)
    }
#[allow(dead_code)]
    pub fn ipv6(&self) -> bool {
        self.bit(BIT_IPV6)
    }
    pub fn ip_checksum(&self) -> bool {
        self.bit(BIT_IP_CSUM)
    }
    pub fn tcp_checksum(&self) -> bool {
        self.bit(BIT_TCP_CSUM)
    }
    pub fn udp_checksum(&self) -> bool {
        self.bit(BIT_UDP_CSUM)
    }
    pub fn set_checksums_valid(&mut self, ip: bool, tcp: bool, udp: bool) {
        self.set_bit(BIT_IP_CSUM, ip);
        self.set_bit(BIT_TCP_CSUM, tcp);
        self.set_bit(BIT_UDP_CSUM, udp);
    }
    #[cfg(test)]
    pub fn set_outbound(&mut self, v: bool) {
        self.set_bit(BIT_OUTBOUND, v)
    }
    #[cfg(test)]
    pub fn set_layer_event(&mut self, layer: u8, event: u8) {
        self.bits = (self.bits & !0xFFFF) | layer as u32 | ((event as u32) << 8);
    }
    /// Network-layer data (valid for NETWORK packets).
    pub fn network(&self) -> DataNetwork {
        // SAFETY: plain-old-data union; every bit pattern is a valid DataNetwork.
        unsafe { self.data.network }
    }
    pub fn set_network(&mut self, if_idx: u32, sub_if_idx: u32) {
        self.data.network = DataNetwork { if_idx, sub_if_idx };
    }
    /// SOCKET/FLOW-layer data.
    pub fn endpoint(&self) -> DataEndpoint {
        // SAFETY: plain-old-data union; every bit pattern is a valid DataEndpoint.
        unsafe { self.data.socket }
    }
    #[cfg(test)]
    pub fn set_endpoint(&mut self, e: DataEndpoint) {
        self.data.socket = e;
    }
}

/// Decode a FLOW/SOCKET-layer address (`UINT32[4]`, host order, word 3 most
/// significant; IPv4 as `::ffff:a.b.c.d`).
pub fn decode_addr(a: &[u32; 4]) -> IpAddr {
    if a[3] == 0 && a[2] == 0 && a[1] == 0x0000_FFFF {
        return IpAddr::V4(Ipv4Addr::from(a[0]));
    }
    let v = (a[3] as u128) << 96 | (a[2] as u128) << 64 | (a[1] as u128) << 32 | a[0] as u128;
    IpAddr::V6(Ipv6Addr::from(v))
}

#[allow(dead_code)]
pub fn encode_addr(ip: IpAddr) -> [u32; 4] {
    match ip {
        IpAddr::V4(v) => [u32::from(v), 0x0000_FFFF, 0, 0],
        IpAddr::V6(v) => {
            let n = u128::from(v);
            [n as u32, (n >> 32) as u32, (n >> 64) as u32, (n >> 96) as u32]
        }
    }
}

impl DataEndpoint {
#[allow(dead_code)]
    pub fn local(&self) -> SocketAddr {
        SocketAddr::new(decode_addr(&self.local_addr), self.local_port)
    }
    pub fn remote(&self) -> SocketAddr {
        SocketAddr::new(decode_addr(&self.remote_addr), self.remote_port)
    }
}

type FnOpen = unsafe extern "C" fn(filter: *const c_char, layer: i32, priority: i16, flags: u64) -> Handle;
type FnRecvEx = unsafe extern "C" fn(
    handle: Handle,
    packet: *mut c_void,
    packet_len: u32,
    recv_len: *mut u32,
    flags: u64,
    addr: *mut Address,
    addr_len: *mut u32,
    overlapped: *mut c_void,
) -> i32;
type FnSendEx = unsafe extern "C" fn(
    handle: Handle,
    packet: *const c_void,
    packet_len: u32,
    send_len: *mut u32,
    flags: u64,
    addr: *const Address,
    addr_len: u32,
    overlapped: *mut c_void,
) -> i32;
type FnShutdown = unsafe extern "C" fn(handle: Handle, how: i32) -> i32;
type FnClose = unsafe extern "C" fn(handle: Handle) -> i32;
type FnSetParam = unsafe extern "C" fn(handle: Handle, param: i32, value: u64) -> i32;
type FnGetParam = unsafe extern "C" fn(handle: Handle, param: i32, value: *mut u64) -> i32;
type FnCalcChecksums = unsafe extern "C" fn(packet: *mut c_void, packet_len: u32, addr: *mut Address, flags: u64) -> i32;

/// Exports we bind (checked against the shipped DLL's export table in tests).
#[allow(dead_code)]
pub const EXPORTS: &[&str] = &[
    "WinDivertOpen",
    "WinDivertRecvEx",
    "WinDivertSendEx",
    "WinDivertShutdown",
    "WinDivertClose",
    "WinDivertSetParam",
    "WinDivertGetParam",
    "WinDivertHelperCalcChecksums",
];

pub struct Lib {
    _lib: libloading::Library,
    open: FnOpen,
    recv_ex: FnRecvEx,
    send_ex: FnSendEx,
    shutdown: FnShutdown,
    close: FnClose,
    set_param: FnSetParam,
    get_param: FnGetParam,
    calc_checksums: FnCalcChecksums,
}

// SAFETY: WinDivert's API is thread-safe (handles may be used from several
// threads at once, see the "passthru" sample); we only hold fn pointers.
unsafe impl Send for Lib {}
unsafe impl Sync for Lib {}

fn last_error() -> u32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32
}

impl Lib {
    /// Load `WinDivert.dll` from `dir` (absolute path — no search-path hijack).
    pub fn load(dir: &Path) -> Result<Lib, String> {
        let dll = dir.join(crate::paths::DIVERT_DLL);
        if !dll.is_file() {
            return Err(format!("{} not found", dll.display()));
        }
        // SAFETY: loading the official WinDivert user-mode library; its
        // DllMain only records the module handle.
        let lib = unsafe { libloading::Library::new(&dll) }.map_err(|e| format!("load {}: {e}", dll.display()))?;
        // SAFETY: the symbol types match the v2.2 prototypes (see module docs).
        unsafe {
            macro_rules! sym {
                ($name:literal) => {
                    *lib.get(concat!($name, "\0").as_bytes()).map_err(|e| format!("{}: {e}", $name))?
                };
            }
            Ok(Lib {
                open: sym!("WinDivertOpen"),
                recv_ex: sym!("WinDivertRecvEx"),
                send_ex: sym!("WinDivertSendEx"),
                shutdown: sym!("WinDivertShutdown"),
                close: sym!("WinDivertClose"),
                set_param: sym!("WinDivertSetParam"),
                get_param: sym!("WinDivertGetParam"),
                calc_checksums: sym!("WinDivertHelperCalcChecksums"),
                _lib: lib,
            })
        }
    }

    /// Full checksum recalculation (also sets the address' checksum flags).
    pub fn calc_checksums(&self, pkt: &mut [u8], addr: &mut Address) -> bool {
        // SAFETY: valid buffer/len and a valid address struct.
        unsafe { (self.calc_checksums)(pkt.as_mut_ptr() as *mut c_void, pkt.len() as u32, addr, 0) != 0 }
    }
}

/// Human message for a `WinDivertOpen` failure.
pub fn open_error_message(code: u32) -> String {
    match code {
        ERROR_FILE_NOT_FOUND => "WinDivert64.sys was not found next to WinDivert.dll".into(),
        ERROR_ACCESS_DENIED => "WinDivert needs administrator rights".into(),
        ERROR_INVALID_PARAMETER => "WinDivert rejected the filter/layer/flags".into(),
        ERROR_INVALID_IMAGE_HASH => "the WinDivert driver signature was rejected (Secure Boot / HVCI / missing SHA-2 support)".into(),
        ERROR_DRIVER_FAILED_PRIOR_UNLOAD => "an incompatible WinDivert driver version is already loaded (reboot or stop it)".into(),
        ERROR_SERVICE_DOES_NOT_EXIST => "the WinDivert driver is not installed".into(),
        ERROR_DRIVER_BLOCKED => "the WinDivert driver was blocked (security software, Memory Integrity, or virtualization)".into(),
        EPT_S_NOT_REGISTERED => "the Base Filtering Engine service is not running".into(),
        c => format!("WinDivertOpen failed (error {c})"),
    }
}

/// Errors that will not go away by retrying soon.
pub fn open_error_is_permanent(code: u32) -> bool {
    matches!(
        code,
        ERROR_FILE_NOT_FOUND | ERROR_INVALID_IMAGE_HASH | ERROR_DRIVER_BLOCKED | ERROR_SERVICE_DOES_NOT_EXIST | ERROR_INVALID_PARAMETER
    )
}

/// An open WinDivert handle. Closing is idempotent; dropping closes.
pub struct DivertHandle {
    lib: Arc<Lib>,
    raw: isize,
    closed: AtomicBool,
}

impl DivertHandle {
    pub fn open(lib: &Arc<Lib>, filter: &str, layer: i32, priority: i16, flags: u64) -> Result<Arc<DivertHandle>, u32> {
        let f = CString::new(filter).map_err(|_| ERROR_INVALID_PARAMETER)?;
        // SAFETY: NUL-terminated filter, documented layer/flag values.
        let h = unsafe { (lib.open)(f.as_ptr(), layer, priority, flags) };
        if h as isize == INVALID_HANDLE_VALUE || h.is_null() {
            return Err(last_error());
        }
        Ok(Arc::new(DivertHandle { lib: lib.clone(), raw: h as isize, closed: AtomicBool::new(false) }))
    }

    fn h(&self) -> Handle {
        self.raw as Handle
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn set_param(&self, param: i32, value: u64) -> Result<(), u32> {
        // SAFETY: open handle.
        if unsafe { (self.lib.set_param)(self.h(), param, value) } != 0 {
            Ok(())
        } else {
            Err(last_error())
        }
    }

    pub fn get_param(&self, param: i32) -> Option<u64> {
        let mut v = 0u64;
        // SAFETY: open handle, valid out pointer.
        (unsafe { (self.lib.get_param)(self.h(), param, &mut v) } != 0).then_some(v)
    }

    /// Batched receive: returns (bytes written, number of packets/events).
    pub fn recv_batch(&self, buf: &mut [u8], addrs: &mut [Address]) -> Result<(usize, usize), u32> {
        if self.is_closed() {
            return Err(ERROR_OPERATION_ABORTED);
        }
        let mut recv_len = 0u32;
        let mut addr_len = std::mem::size_of_val(addrs) as u32;
        let (pkt, plen) = if buf.is_empty() { (std::ptr::null_mut(), 0) } else { (buf.as_mut_ptr() as *mut c_void, buf.len() as u32) };
        // SAFETY: buffers are valid for the given lengths; synchronous call.
        let ok = unsafe {
            (self.lib.recv_ex)(self.h(), pkt, plen, &mut recv_len, 0, addrs.as_mut_ptr(), &mut addr_len, std::ptr::null_mut())
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok((recv_len as usize, addr_len as usize / std::mem::size_of::<Address>()))
    }

    /// Batched send of back-to-back packets (≤ [`BATCH_MAX`]).
    pub fn send_batch(&self, buf: &[u8], addrs: &[Address]) -> Result<usize, u32> {
        if addrs.is_empty() {
            return Ok(0);
        }
        if self.is_closed() {
            return Err(ERROR_OPERATION_ABORTED);
        }
        let mut sent = 0u32;
        // SAFETY: buffers valid; addr_len is the byte size of the address array.
        let ok = unsafe {
            (self.lib.send_ex)(
                self.h(),
                buf.as_ptr() as *const c_void,
                buf.len() as u32,
                &mut sent,
                0,
                addrs.as_ptr(),
                std::mem::size_of_val(addrs) as u32,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error());
        }
        Ok(sent as usize)
    }

    pub fn shutdown(&self, how: i32) {
        if !self.is_closed() {
            // SAFETY: open handle.
            unsafe { (self.lib.shutdown)(self.h(), how) };
        }
    }

    /// Close once. Closing an intercept handle hands all traffic back to the
    /// normal stack immediately — this is the fail-open path.
    pub fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            // SAFETY: handle was open and is closed exactly once.
            unsafe { (self.lib.close)(self.h()) };
        }
    }

    pub fn lib(&self) -> &Arc<Lib> {
        &self.lib
    }
}

impl Drop for DivertHandle {
    fn drop(&mut self) {
        self.close();
    }
}

// SAFETY: the raw handle is only used through WinDivert's thread-safe API.
unsafe impl Send for DivertHandle {}
unsafe impl Sync for DivertHandle {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Little-endian read of `len` initialized bytes at `off` inside the struct.
    fn raw(a: &Address, off: usize, len: usize) -> u64 {
        let p = a as *const Address as *const u8;
        // SAFETY: in-bounds reads of bytes that were written by the test.
        (0..len).map(|i| unsafe { *p.add(off + i) } as u64).enumerate().map(|(i, b)| b << (8 * i)).sum()
    }

    #[test]
    fn address_bitfield_layout() {
        let mut a = Address::default();
        a.set_layer_event(LAYER_SOCKET as u8, EVENT_SOCKET_CONNECT);
        assert_eq!(a.layer(), 3);
        assert_eq!(a.event(), 4);
        a.set_outbound(true);
        assert!(a.outbound());
        assert_eq!(a.bits, 3 | (4 << 8) | (1 << 17));
        a.set_checksums_valid(true, false, true);
        assert!(a.ip_checksum() && !a.tcp_checksum() && a.udp_checksum());
        assert!(!a.loopback() && !a.impostor() && !a.ipv6());
        a.set_network(12, 3);
        assert_eq!(a.network().if_idx, 12);
        // raw bytes: bitfield at offset 8, IfIdx at offset 16
        assert_eq!(raw(&a, 8, 4), a.bits as u64);
        assert_eq!(raw(&a, 16, 4), 12);
    }

    #[test]
    fn endpoint_address_decoding_matches_driver_encoding() {
        // windivert_get_ipv4_addr: addr[0] = host-order IPv4, addr[1] = 0xFFFF.
        let v4 = [u32::from(Ipv4Addr::new(192, 168, 1, 20)), 0x0000_FFFF, 0, 0];
        assert_eq!(decode_addr(&v4), "192.168.1.20".parse::<IpAddr>().unwrap());
        // windivert_get_ipv6_addr: the 16 network-order bytes reversed → LE u128.
        let ip: Ipv6Addr = "2001:db8::1234:5678".parse().unwrap();
        let mut bytes = ip.octets();
        bytes.reverse();
        let words: [u32; 4] = std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap()));
        assert_eq!(decode_addr(&words), IpAddr::V6(ip));
        assert_eq!(encode_addr(IpAddr::V6(ip)), words);
        assert_eq!(encode_addr("10.0.0.1".parse().unwrap()), [0x0A00_0001, 0xFFFF, 0, 0]);
        let mut a = Address::default();
        a.set_endpoint(DataEndpoint {
            process_id: 77,
            local_addr: v4,
            remote_addr: encode_addr("1.1.1.1".parse().unwrap()),
            local_port: 50000,
            remote_port: 443,
            protocol: 6,
            ..Default::default()
        });
        let e = a.endpoint();
        assert_eq!(e.local(), "192.168.1.20:50000".parse::<SocketAddr>().unwrap());
        assert_eq!(e.remote(), "1.1.1.1:443".parse::<SocketAddr>().unwrap());
        assert_eq!(raw(&a, 16 + 16, 4), 77, "ProcessId at union offset 16");
        assert_eq!(raw(&a, 16 + 52, 2), 50000, "LocalPort at union offset 52");
        assert_eq!(raw(&a, 16 + 56, 1), 6, "Protocol at union offset 56");
    }

    /// Minimal PE export-table reader — verifies the shipped DLL exports every
    /// symbol we bind WITHOUT loading (executing) it.
    fn pe_exports(bytes: &[u8]) -> Vec<String> {
        let u16at = |o: usize| u16::from_le_bytes([bytes[o], bytes[o + 1]]) as usize;
        let u32at = |o: usize| u32::from_le_bytes(bytes[o..o + 4].try_into().unwrap()) as usize;
        let pe = u32at(0x3C);
        assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
        let coff = pe + 4;
        let nsec = u16at(coff + 2);
        let opt_size = u16at(coff + 16);
        let opt = coff + 20;
        let magic = u16at(opt);
        let dd = if magic == 0x20B { opt + 112 } else { opt + 96 };
        let (exp_rva, _) = (u32at(dd), u32at(dd + 4));
        let secs = opt + opt_size;
        let rva_to_off = |rva: usize| -> usize {
            for i in 0..nsec {
                let s = secs + i * 40;
                let va = u32at(s + 12);
                let raw_size = u32at(s + 16).max(u32at(s + 8));
                let raw_ptr = u32at(s + 20);
                if rva >= va && rva < va + raw_size {
                    return rva - va + raw_ptr;
                }
            }
            panic!("rva {rva:#x} not mapped");
        };
        let ed = rva_to_off(exp_rva);
        let n = u32at(ed + 24);
        let names = rva_to_off(u32at(ed + 32));
        (0..n)
            .map(|i| {
                let o = rva_to_off(u32at(names + i * 4));
                let end = bytes[o..].iter().position(|&b| b == 0).unwrap();
                String::from_utf8_lossy(&bytes[o..o + end]).into_owned()
            })
            .collect()
    }

    #[test]
    fn shipped_dll_exports_every_bound_symbol() {
        let dll = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src-tauri/resources/WinDivert.dll");
        let Ok(bytes) = std::fs::read(&dll) else {
            eprintln!("skipped: {} not present", dll.display());
            return;
        };
        let names = pe_exports(&bytes);
        for s in EXPORTS {
            assert!(names.iter().any(|n| n == s), "{s} missing from WinDivert.dll exports: {names:?}");
        }
    }
}
