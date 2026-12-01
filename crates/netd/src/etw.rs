//! Driver-free per-app traffic monitoring: a real-time ETW session on the
//! `Microsoft-Windows-Kernel-Network` provider. Used by the "native" backend
//! when WinDivert is missing or blocked.
//!
//! Event layouts (verified with `Get-WinEvent -ListProvider
//! Microsoft-Windows-Kernel-Network` on Windows 11, all version 0):
//! * IPv4 TCP send/recv (10/11), UDP send/recv (42/43):
//!   `PID u32 @0, size u32 @4, daddr u32 @8, saddr u32 @12, dport u16 @16, sport u16 @18, …`
//! * IPv6 TCP send/recv (26/27), UDP send/recv (58/59):
//!   `PID @0, size @4, daddr [16] @8, saddr [16] @24, dport @40, sport @42, …`
//! * Addresses (`win:IPv4` / `win:IPv6`) are raw network-order bytes; ports use
//!   the `win:Port` out-type, i.e. network (big-endian) byte order.
//! * `size` is the transport payload, so totals are slightly below wire bytes.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::core::{GUID, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_SUCCESS, WIN32_ERROR};
use windows::Win32::System::Diagnostics::Etw::{
    CloseTrace, ControlTraceW, EnableTraceEx2, OpenTraceW, ProcessTrace, StartTraceW, CONTROLTRACE_HANDLE,
    EVENT_CONTROL_CODE_ENABLE_PROVIDER, EVENT_RECORD, EVENT_TRACE_CONTROL_STOP, EVENT_TRACE_LOGFILEW, EVENT_TRACE_PROPERTIES,
    EVENT_TRACE_REAL_TIME_MODE, PROCESSTRACE_HANDLE, PROCESS_TRACE_MODE_EVENT_RECORD, PROCESS_TRACE_MODE_REAL_TIME,
    TRACE_LEVEL_INFORMATION, WNODE_FLAG_TRACED_GUID,
};

pub const SESSION_NAME: &str = "DevFlowNetd";
/// Microsoft-Windows-Kernel-Network {7DD42A49-5329-4832-8DFD-43D979153A88}.
pub const KERNEL_NETWORK: GUID = GUID::from_u128(0x7dd42a49_5329_4832_8dfd_43d979153a88);
/// KERNEL_NETWORK_KEYWORD_IPV4 | KERNEL_NETWORK_KEYWORD_IPV6.
pub const KEYWORDS: u64 = 0x10 | 0x20;

const FLUSH_EVERY: Duration = Duration::from_millis(200);
const FLUSH_EVENTS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetEvent {
    pub pid: u32,
    pub size: u32,
    pub outbound: bool,
    pub proto: u8,
    /// As reported (`saddr:sport`) — normally the local endpoint.
    pub saddr: SocketAddr,
    /// As reported (`daddr:dport`) — normally the remote endpoint.
    pub daddr: SocketAddr,
}

/// Decode one Kernel-Network event payload; `None` for events we ignore.
pub fn parse_event(id: u16, data: &[u8]) -> Option<NetEvent> {
    let (proto, outbound, v6) = match id {
        10 => (6, true, false),
        11 => (6, false, false),
        26 => (6, true, true),
        27 => (6, false, true),
        42 => (17, true, false),
        43 => (17, false, false),
        58 => (17, true, true),
        59 => (17, false, true),
        _ => return None,
    };
    let u32le = |o: usize| u32::from_le_bytes(data[o..o + 4].try_into().unwrap());
    let be16 = |o: usize| u16::from_be_bytes([data[o], data[o + 1]]);
    let (daddr, saddr, dport, sport) = if v6 {
        if data.len() < 44 {
            return None;
        }
        let d: [u8; 16] = data[8..24].try_into().ok()?;
        let s: [u8; 16] = data[24..40].try_into().ok()?;
        (IpAddr::V6(Ipv6Addr::from(d)), IpAddr::V6(Ipv6Addr::from(s)), be16(40), be16(42))
    } else {
        if data.len() < 20 {
            return None;
        }
        let d = Ipv4Addr::new(data[8], data[9], data[10], data[11]);
        let s = Ipv4Addr::new(data[12], data[13], data[14], data[15]);
        (IpAddr::V4(d), IpAddr::V4(s), be16(16), be16(18))
    };
    Some(NetEvent {
        pid: u32le(0),
        size: u32le(4),
        outbound,
        proto,
        saddr: SocketAddr::new(saddr, sport),
        daddr: SocketAddr::new(daddr, dport),
    })
}

pub type Sink = Arc<dyn Fn(&[NetEvent]) + Send + Sync>;

struct Ctx {
    sink: Sink,
    pending: Mutex<(Vec<NetEvent>, Instant)>,
}

impl Ctx {
    fn push(&self, ev: NetEvent) {
        let batch = {
            let mut p = self.pending.lock();
            p.0.push(ev);
            if p.0.len() >= FLUSH_EVENTS || p.1.elapsed() >= FLUSH_EVERY {
                p.1 = Instant::now();
                std::mem::take(&mut p.0)
            } else {
                return;
            }
        };
        (self.sink)(&batch);
    }

    fn flush(&self) {
        let batch = {
            let mut p = self.pending.lock();
            p.1 = Instant::now();
            std::mem::take(&mut p.0)
        };
        if !batch.is_empty() {
            (self.sink)(&batch);
        }
    }
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    // SAFETY: ETW passes a valid record for the duration of the callback;
    // UserContext is the Arc<Ctx> pointer we registered (alive until the
    // processing thread has returned).
    let r = unsafe { &*rec };
    if r.EventHeader.ProviderId != KERNEL_NETWORK || r.UserContext.is_null() || r.UserData.is_null() {
        return;
    }
    let data = unsafe { std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize) };
    if let Some(ev) = parse_event(r.EventHeader.EventDescriptor.Id, data) {
        let ctx = unsafe { &*(r.UserContext as *const Ctx) };
        ctx.push(ev);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `EVENT_TRACE_PROPERTIES` followed by room for the session name, 8-aligned.
struct Props {
    buf: Vec<u64>,
}

impl Props {
    fn new() -> Self {
        let base = std::mem::size_of::<EVENT_TRACE_PROPERTIES>();
        let total = base + 1024;
        let mut p = Props { buf: vec![0u64; total.div_ceil(8)] };
        let props = p.ptr();
        // SAFETY: buffer is large enough and 8-byte aligned.
        unsafe {
            (*props).Wnode.BufferSize = total as u32;
            (*props).Wnode.Flags = WNODE_FLAG_TRACED_GUID;
            (*props).Wnode.ClientContext = 1; // QPC timestamps
            (*props).LogFileMode = EVENT_TRACE_REAL_TIME_MODE;
            (*props).FlushTimer = 1;
            (*props).BufferSize = 64; // KB
            (*props).MinimumBuffers = 4;
            (*props).MaximumBuffers = 64;
            (*props).LoggerNameOffset = base as u32;
        }
        p
    }
    fn ptr(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
        self.buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES
    }
}

fn werr(e: WIN32_ERROR) -> String {
    format!("{} (error {})", std::io::Error::from_raw_os_error(e.0 as i32), e.0)
}

/// Stop a session with our name left over from a crash (ignores errors).
pub fn stop_stale() {
    let name = wide(SESSION_NAME);
    let mut props = Props::new();
    // SAFETY: valid props buffer and NUL-terminated name.
    unsafe {
        let _ = ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, PCWSTR(name.as_ptr()), props.ptr(), EVENT_TRACE_CONTROL_STOP);
    }
}

pub struct Session {
    control: CONTROLTRACE_HANDLE,
    trace: PROCESSTRACE_HANDLE,
    props: Props,
    ctx: Arc<Ctx>,
    thread: Option<JoinHandle<()>>,
}

// SAFETY: the handles are plain integers; Ctx is Sync.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

impl Session {
    /// Start (or take over) the real-time session and begin delivering
    /// batched events to `sink` on a dedicated thread. Needs admin/SYSTEM.
    pub fn start(sink: Sink) -> Result<Session, String> {
        let name = wide(SESSION_NAME);
        let mut props = Props::new();
        let mut control = CONTROLTRACE_HANDLE::default();
        // SAFETY: valid out-pointer, NUL-terminated name, props buffer.
        let mut rc = unsafe { StartTraceW(&mut control, PCWSTR(name.as_ptr()), props.ptr()) };
        if rc == ERROR_ALREADY_EXISTS {
            stop_stale();
            props = Props::new();
            rc = unsafe { StartTraceW(&mut control, PCWSTR(name.as_ptr()), props.ptr()) };
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("StartTrace: {}", werr(rc)));
        }
        let stop_control = |props: &mut Props| unsafe {
            let _ = ControlTraceW(control, PCWSTR::null(), props.ptr(), EVENT_TRACE_CONTROL_STOP);
        };
        // SAFETY: control handle from StartTraceW; provider GUID static.
        let rc = unsafe {
            EnableTraceEx2(control, &KERNEL_NETWORK, EVENT_CONTROL_CODE_ENABLE_PROVIDER.0, TRACE_LEVEL_INFORMATION as u8, KEYWORDS, 0, 0, None)
        };
        if rc != ERROR_SUCCESS {
            stop_control(&mut props);
            return Err(format!("EnableTraceEx2(Kernel-Network): {}", werr(rc)));
        }
        let ctx = Arc::new(Ctx { sink, pending: Mutex::new((Vec::with_capacity(FLUSH_EVENTS), Instant::now())) });
        let mut lname = wide(SESSION_NAME);
        // SAFETY: zeroed EVENT_TRACE_LOGFILEW is a valid initial state.
        let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
        logfile.LoggerName = PWSTR(lname.as_mut_ptr());
        logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD;
        logfile.Anonymous2.EventRecordCallback = Some(on_event);
        logfile.Context = Arc::as_ptr(&ctx) as *mut _;
        // SAFETY: logfile fully initialized for real-time consumption.
        let trace = unsafe { OpenTraceW(&mut logfile) };
        if trace.Value == u64::MAX || trace.Value == 0 {
            let e = std::io::Error::last_os_error();
            stop_control(&mut props);
            return Err(format!("OpenTrace: {e}"));
        }
        let thread = std::thread::Builder::new()
            .name("netd-etw".into())
            .spawn(move || {
                // SAFETY: trace handle stays valid until CloseTrace in stop().
                let rc = unsafe { ProcessTrace(&[trace], None, None) };
                if rc != ERROR_SUCCESS && rc.0 != 1223 {
                    log::warn!("ETW ProcessTrace ended: {}", werr(rc));
                }
            })
            .map_err(|e| e.to_string())?;
        log::info!("ETW monitor started (session {SESSION_NAME})");
        Ok(Session { control, trace, props, ctx, thread: Some(thread) })
    }

    /// True while the processing thread is alive.
    pub fn running(&self) -> bool {
        self.thread.as_ref().map(|t| !t.is_finished()).unwrap_or(false)
    }

    /// Push buffered events to the sink (called from the 1 s tick).
    pub fn flush(&self) {
        self.ctx.flush();
    }

    pub fn stop(mut self) {
        // SAFETY: handles from start(); stopping then closing ends ProcessTrace.
        unsafe {
            let _ = ControlTraceW(self.control, PCWSTR::null(), self.props.ptr(), EVENT_TRACE_CONTROL_STOP);
            let _ = CloseTrace(self.trace);
        }
        if let Some(t) = self.thread.take() {
            let deadline = Instant::now() + Duration::from_secs(3);
            while !t.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                let _ = t.join();
            } else {
                // The callback context is an Arc we still own, so a straggling
                // thread cannot use freed memory; just leak the thread.
                log::warn!("ETW processing thread did not stop in time");
                std::mem::forget(self.ctx.clone());
            }
        }
        self.ctx.flush();
        log::info!("ETW monitor stopped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v4_payload(pid: u32, size: u32, d: [u8; 4], s: [u8; 4], dport: u16, sport: u16) -> Vec<u8> {
        let mut v = Vec::new();
        v.extend_from_slice(&pid.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(&d);
        v.extend_from_slice(&s);
        v.extend_from_slice(&dport.to_be_bytes());
        v.extend_from_slice(&sport.to_be_bytes());
        v.extend_from_slice(&[0u8; 16]); // startime/endtime/seqnum/connid
        v
    }

    #[test]
    fn parses_ipv4_tcp_send_and_udp_recv() {
        let p = v4_payload(1234, 1460, [93, 184, 216, 34], [192, 168, 1, 10], 443, 50123);
        let e = parse_event(10, &p).unwrap();
        assert_eq!(e.pid, 1234);
        assert_eq!(e.size, 1460);
        assert!(e.outbound);
        assert_eq!(e.proto, 6);
        assert_eq!(e.saddr, "192.168.1.10:50123".parse().unwrap());
        assert_eq!(e.daddr, "93.184.216.34:443".parse().unwrap());
        let e = parse_event(43, &p).unwrap();
        assert!(!e.outbound);
        assert_eq!(e.proto, 17);
        assert!(parse_event(12, &p).is_none(), "connect events are ignored");
        assert!(parse_event(10, &p[..19]).is_none(), "truncated");
    }

    #[test]
    fn parses_ipv6() {
        let d: Ipv6Addr = "2606:4700::1111".parse().unwrap();
        let s: Ipv6Addr = "2001:db8::10".parse().unwrap();
        let mut v = Vec::new();
        v.extend_from_slice(&77u32.to_le_bytes());
        v.extend_from_slice(&999u32.to_le_bytes());
        v.extend_from_slice(&d.octets());
        v.extend_from_slice(&s.octets());
        v.extend_from_slice(&443u16.to_be_bytes());
        v.extend_from_slice(&40000u16.to_be_bytes());
        let e = parse_event(59, &v).unwrap();
        assert_eq!(e.proto, 17);
        assert!(!e.outbound);
        assert_eq!(e.saddr, SocketAddr::new(IpAddr::V6(s), 40000));
        assert_eq!(e.daddr, SocketAddr::new(IpAddr::V6(d), 443));
        assert!(parse_event(26, &v[..43]).is_none());
    }

    #[test]
    fn ctx_batches_until_flush() {
        let seen = Arc::new(Mutex::new(Vec::<NetEvent>::new()));
        let s2 = seen.clone();
        let ctx = Ctx { sink: Arc::new(move |b: &[NetEvent]| s2.lock().extend_from_slice(b)), pending: Mutex::new((Vec::new(), Instant::now())) };
        let ev = parse_event(10, &v4_payload(1, 2, [1, 1, 1, 1], [2, 2, 2, 2], 3, 4)).unwrap();
        ctx.push(ev);
        assert!(seen.lock().is_empty(), "buffered");
        ctx.flush();
        assert_eq!(seen.lock().len(), 1);
        for _ in 0..FLUSH_EVENTS {
            ctx.push(ev);
        }
        assert_eq!(seen.lock().len(), 1 + FLUSH_EVENTS, "size-triggered flush");
    }
}
