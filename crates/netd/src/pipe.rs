//! JSON-lines named-pipe server on [`PIPE_NAME`]: many concurrent clients,
//! `Request{id, method, params}` → `Response`, plus pushed events after
//! `subscribe`: `{"event":"stats","data":ServiceSnapshot}` every `intervalMs`
//! and `{"event":"status","data":ServiceStatus}` whenever the driver/backend/
//! mode/capabilities change.
//!
//! Security: the pipe DACL grants SYSTEM and Administrators full access and
//! Authenticated Users read/write (so the unprivileged app can connect);
//! remote clients are rejected; the first instance is created with
//! `FILE_FLAG_FIRST_PIPE_INSTANCE` so nobody can squat the name before us.

use std::ffi::c_void;
use std::sync::Arc;
use std::time::Duration;

use devflow_netproto::{Call, EventMsg, Request, Response, PIPE_NAME};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use tokio::sync::mpsc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};

use crate::daemon::Daemon;

/// SYSTEM + Administrators: full; Authenticated Users: generic read/write.
pub const PIPE_SDDL: &str = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)";
const MAX_LINE: usize = 8 * 1024 * 1024;
const MIN_INTERVAL_MS: u32 = 250;
const MAX_INTERVAL_MS: u32 = 60_000;

/// Owned security descriptor built from SDDL.
pub struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

// SAFETY: the descriptor is immutable after creation and freed once on drop.
unsafe impl Send for SecurityDescriptor {}
unsafe impl Sync for SecurityDescriptor {}

impl SecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> Result<Self, String> {
        let w: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
        let mut sd = PSECURITY_DESCRIPTOR::default();
        // SAFETY: NUL-terminated SDDL, valid out pointer; freed with LocalFree.
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(w.as_ptr()), SDDL_REVISION_1, &mut sd, None) }
            .map_err(|e| format!("SDDL {sddl}: {e}"))?;
        Ok(SecurityDescriptor(sd))
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.0 .0
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0 .0)));
        }
    }
}

fn create(sd: &SecurityDescriptor, first: bool) -> std::io::Result<NamedPipeServer> {
    let mut sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.as_ptr(),
        bInheritHandle: false.into(),
    };
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first).reject_remote_clients(true).pipe_mode(PipeMode::Byte).max_instances(64);
    // SAFETY: `sa` points to a valid SECURITY_ATTRIBUTES whose descriptor outlives the call.
    unsafe { opts.create_with_security_attributes_raw(PIPE_NAME, &mut sa as *mut SECURITY_ATTRIBUTES as *mut c_void) }
}

/// Accept clients until `shutdown` resolves.
pub async fn serve(daemon: Arc<Daemon>, mut shutdown: tokio::sync::watch::Receiver<bool>) -> Result<(), String> {
    let sd = Arc::new(SecurityDescriptor::from_sddl(PIPE_SDDL)?);
    let mut server = create(&sd, true).map_err(|e| format!("create pipe {PIPE_NAME}: {e} (is another netd instance running?)"))?;
    log::info!("listening on {PIPE_NAME}");
    loop {
        tokio::select! {
            r = server.connect() => {
                if let Err(e) = r {
                    log::warn!("pipe connect: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    server = match create(&sd, false) { Ok(s) => s, Err(e) => return Err(format!("recreate pipe: {e}")) };
                    continue;
                }
                let client = server;
                server = match create(&sd, false) {
                    Ok(s) => s,
                    Err(e) => return Err(format!("create next pipe instance: {e}")),
                };
                tokio::spawn(handle_client(client, daemon.clone()));
            }
            _ = shutdown.changed() => {
                log::info!("pipe server stopping");
                return Ok(());
            }
        }
    }
}

async fn handle_client(pipe: NamedPipeServer, daemon: Arc<Daemon>) {
    let (rd, mut wr) = tokio::io::split(pipe);
    let (tx, mut rx) = mpsc::channel::<String>(64);
    let writer = tokio::spawn(async move {
        while let Some(mut line) = rx.recv().await {
            line.push('\n');
            if wr.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            let _ = wr.flush().await;
        }
    });
    let mut reader = BufReader::new(rd);
    let mut buf = Vec::new();
    let mut sub: Option<tokio::task::JoinHandle<()>> = None;
    loop {
        buf.clear();
        let n = match (&mut reader).take(MAX_LINE as u64 + 1).read_until(b'\n', &mut buf).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if n == 0 {
            break;
        }
        if buf.len() > MAX_LINE {
            let _ = tx.send(ser(&Response::err(0, "request too large"))).await;
            break;
        }
        let text = String::from_utf8_lossy(&buf);
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(text) {
            Ok(r) => r,
            Err(e) => {
                let id = serde_json::from_str::<serde_json::Value>(text).ok().and_then(|v| v.get("id").and_then(|i| i.as_u64())).unwrap_or(0);
                if tx.send(ser(&Response::err(id, format!("bad request: {e}")))).await.is_err() {
                    break;
                }
                continue;
            }
        };
        let id = req.id;
        let resp = match req.call {
            Call::Subscribe { interval_ms } => {
                if let Some(h) = sub.take() {
                    h.abort();
                    daemon.add_subscriber(-1);
                }
                daemon.add_subscriber(1);
                let interval = Duration::from_millis(interval_ms.clamp(MIN_INTERVAL_MS, MAX_INTERVAL_MS) as u64);
                sub = Some(tokio::spawn(push_loop(daemon.clone(), tx.clone(), interval)));
                Response::ok(id, serde_json::Value::Null)
            }
            Call::Unsubscribe => {
                if let Some(h) = sub.take() {
                    h.abort();
                    daemon.add_subscriber(-1);
                }
                Response::ok(id, serde_json::Value::Null)
            }
            call => {
                let d = daemon.clone();
                match tokio::task::spawn_blocking(move || d.handle(call)).await {
                    Ok(Ok(v)) => Response::ok(id, v),
                    Ok(Err(e)) => Response::err(id, e),
                    Err(e) => Response::err(id, format!("internal error: {e}")),
                }
            }
        };
        if tx.send(ser(&resp)).await.is_err() {
            break;
        }
    }
    if let Some(h) = sub.take() {
        h.abort();
        daemon.add_subscriber(-1);
    }
    drop(tx);
    let _ = writer.await;
}

async fn push_loop(daemon: Arc<Daemon>, tx: mpsc::Sender<String>, interval: Duration) {
    let mut last_status = 0u64;
    let mut tick = tokio::time::interval(interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tick.tick().await;
        let seq = daemon.status_seq();
        if seq != last_status {
            last_status = seq;
            let ev = EventMsg { event: "status".into(), data: serde_json::to_value(daemon.status()).unwrap_or_default() };
            if tx.send(ser(&ev)).await.is_err() {
                return;
            }
        }
        let snap = daemon.snapshot();
        let ev = EventMsg { event: "stats".into(), data: serde_json::to_value(&*snap).unwrap_or_default() };
        // Slow reader: skip this sample instead of queueing unbounded data.
        match tx.try_send(ser(&ev)) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => return,
        }
    }
}

fn ser<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!(r#"{{"id":0,"ok":false,"error":"serialize: {e}"}}"#))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sddl_parses() {
        let sd = SecurityDescriptor::from_sddl(PIPE_SDDL).unwrap();
        assert!(!sd.as_ptr().is_null());
        assert!(SecurityDescriptor::from_sddl("D:(garbage").is_err());
    }
}
