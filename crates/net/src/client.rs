//! Named-pipe client for the network service: JSON lines, request ids, a
//! reader task that dispatches responses and `stats` events, automatic
//! reconnect with backoff, `hello` + `getStatus` + `setConfig` (+ `subscribe`
//! while watched) on every connect.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use devflow_netproto::{Call, NetConfig, Request, Response, ServerMsg, ServiceSnapshot, ServiceStatus, PIPE_NAME};
use parking_lot::Mutex;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Notify};

use crate::state::{self, state};

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const ERROR_PIPE_BUSY: i32 = 231;

struct Client {
    writer: Mutex<Option<mpsc::UnboundedSender<String>>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Response>>>,
    next_id: AtomicU64,
    connected: AtomicBool,
    subscribed: AtomicBool,
    started: AtomicBool,
    status: Mutex<Option<ServiceStatus>>,
    kick: Notify,
    stop: Notify,
}

fn client() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| Client {
        writer: Mutex::new(None),
        pending: Mutex::new(HashMap::new()),
        next_id: AtomicU64::new(1),
        connected: AtomicBool::new(false),
        subscribed: AtomicBool::new(false),
        started: AtomicBool::new(false),
        status: Mutex::new(None),
        kick: Notify::new(),
        stop: Notify::new(),
    })
}

pub fn is_connected() -> bool {
    client().connected.load(Ordering::SeqCst)
}

pub fn is_subscribed() -> bool {
    client().subscribed.load(Ordering::SeqCst)
}

/// Last `getStatus` result (only while connected).
pub fn service_status() -> Option<ServiceStatus> {
    if is_connected() {
        client().status.lock().clone()
    } else {
        None
    }
}

/// Try to (re)connect right away (after install/start).
pub fn kick() {
    client().kick.notify_one();
}

/// Send one call and wait for its response.
pub async fn request(call: Call, timeout: Duration) -> Result<Value, String> {
    let c = client();
    let tx = c.writer.lock().clone().ok_or_else(|| "The network engine is not running.".to_string())?;
    let id = c.next_id.fetch_add(1, Ordering::SeqCst);
    let line = serde_json::to_string(&Request { id, call }).map_err(|e| e.to_string())? + "\n";
    let (otx, orx) = oneshot::channel();
    c.pending.lock().insert(id, otx);
    if tx.send(line).is_err() {
        c.pending.lock().remove(&id);
        return Err("The connection to the network engine was lost.".into());
    }
    match tokio::time::timeout(timeout, orx).await {
        Ok(Ok(resp)) => {
            if resp.ok {
                Ok(resp.result.unwrap_or(Value::Null))
            } else {
                Err(resp.error.unwrap_or_else(|| "The network engine reported an error.".into()))
            }
        }
        Ok(Err(_)) => Err("The connection to the network engine was lost.".into()),
        Err(_) => {
            c.pending.lock().remove(&id);
            Err("The network engine did not answer in time.".into())
        }
    }
}

/// Push the config (best effort, logged).
pub async fn push_config(cfg: NetConfig) {
    if !is_connected() {
        return;
    }
    if let Err(e) = request(Call::SetConfig { config: cfg }, DEFAULT_TIMEOUT).await {
        log::warn!("net: setConfig failed: {e}");
    }
}

/// Subscribe/unsubscribe to match the watcher count.
pub async fn sync_subscription() {
    if !is_connected() {
        return;
    }
    let want = state::watched();
    let c = client();
    if want == c.subscribed.load(Ordering::SeqCst) {
        return;
    }
    let call = if want { Call::Subscribe { interval_ms: 1000 } } else { Call::Unsubscribe };
    match request(call, DEFAULT_TIMEOUT).await {
        Ok(_) => c.subscribed.store(want, Ordering::SeqCst),
        Err(e) => log::warn!("net: (un)subscribe failed: {e}"),
    }
}

/// Ask the service for a fresh snapshot (also stored for `net:rules`).
pub async fn fetch_snapshot() -> Option<ServiceSnapshot> {
    let v = request(Call::Snapshot, Duration::from_secs(5)).await.ok()?;
    let snap: ServiceSnapshot = serde_json::from_value(v).ok()?;
    state::store_service_snapshot(snap.clone());
    Some(snap)
}

fn dispatch(line: &str) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    match serde_json::from_str::<ServerMsg>(line) {
        Ok(ServerMsg::Response(r)) => {
            if let Some(tx) = client().pending.lock().remove(&r.id) {
                let _ = tx.send(r);
            }
        }
        Ok(ServerMsg::Event(ev)) => match ev.event.as_str() {
            "stats" => match serde_json::from_value::<ServiceSnapshot>(ev.data) {
                Ok(s) => state::store_service_snapshot(s),
                Err(e) => log::warn!("net: bad stats event: {e}"),
            },
            "status" => {
                if let Ok(s) = serde_json::from_value::<ServiceStatus>(ev.data) {
                    *client().status.lock() = Some(s);
                    tokio::spawn(async {
                        crate::status::refresh_and_emit().await;
                    });
                }
            }
            other => log::debug!("net: ignoring service event '{other}'"),
        },
        Err(e) => log::warn!("net: unparseable line from service: {e}"),
    }
}

async fn on_connect() {
    let version = devflow_core::host::try_host().map(|h| h.app_version()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").into());
    if let Err(e) = request(Call::Hello { client_version: version }, DEFAULT_TIMEOUT).await {
        log::warn!("net: hello failed: {e}");
    }
    match request(Call::GetStatus, DEFAULT_TIMEOUT).await {
        Ok(v) => match serde_json::from_value::<ServiceStatus>(v) {
            Ok(s) => *client().status.lock() = Some(s),
            Err(e) => log::warn!("net: bad getStatus result: {e}"),
        },
        Err(e) => log::warn!("net: getStatus failed: {e}"),
    }
    let cfg = tokio::task::spawn_blocking(crate::config::load).await.unwrap_or_default();
    push_config(cfg).await;
    client().subscribed.store(false, Ordering::SeqCst);
    sync_subscription().await;
    crate::status::refresh_and_emit().await;
}

#[cfg(windows)]
async fn session(pipe: tokio::net::windows::named_pipe::NamedPipeClient) {
    let c = client();
    let (rd, mut wr) = tokio::io::split(pipe);
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    *c.writer.lock() = Some(tx);
    let writer = tokio::spawn(async move {
        while let Some(line) = rx.recv().await {
            if wr.write_all(line.as_bytes()).await.is_err() || wr.flush().await.is_err() {
                break;
            }
        }
    });
    c.connected.store(true, Ordering::SeqCst);
    log::info!("net: connected to the network service");
    tokio::spawn(on_connect());

    let mut lines = BufReader::new(rd).lines();
    loop {
        tokio::select! {
            l = lines.next_line() => match l {
                Ok(Some(line)) => dispatch(&line),
                _ => break,
            },
            _ = c.stop.notified() => break,
        }
    }

    c.connected.store(false, Ordering::SeqCst);
    c.subscribed.store(false, Ordering::SeqCst);
    *c.writer.lock() = None;
    *c.status.lock() = None;
    *state().service_snapshot.lock() = None;
    writer.abort();
    // fail everything still waiting
    c.pending.lock().clear();
    log::info!("net: disconnected from the network service");
}

async fn run() {
    let c = client();
    let mut backoff = Duration::from_millis(500);
    #[allow(unused_mut, unused_variables)]
    let mut last_logged: Option<i32> = None;
    loop {
        if state::shutting_down() {
            break;
        }
        #[cfg(windows)]
        {
            use tokio::net::windows::named_pipe::ClientOptions;
            match ClientOptions::new().open(PIPE_NAME) {
                Ok(pipe) => {
                    backoff = Duration::from_millis(500);
                    session(pipe).await;
                    if state::shutting_down() {
                        break;
                    }
                    crate::status::refresh_and_emit().await;
                }
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
                Err(e) => {
                    // 2 = no such pipe (service not running) is the normal case;
                    // anything else (e.g. 5 = the pipe's DACL rejects this user) is worth a log line
                    let code = e.raw_os_error();
                    if code != Some(2) && last_logged != code {
                        log::warn!("net: cannot open {PIPE_NAME}: {e}");
                    }
                    last_logged = code;
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(backoff) => {}
            _ = c.kick.notified() => { backoff = Duration::from_millis(500); continue; }
            _ = c.stop.notified() => break,
        }
        let cap = if state::watched() { Duration::from_secs(3) } else { Duration::from_secs(15) };
        backoff = (backoff * 2).min(cap);
    }
}

/// Start the connection manager (idempotent).
pub fn spawn() {
    if client().started.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(run());
}

/// Unsubscribe (bounded) and close the pipe.
pub async fn shutdown() {
    if is_connected() && is_subscribed() {
        let _ = request(Call::Unsubscribe, Duration::from_millis(500)).await;
    }
    client().stop.notify_waiters();
    *client().writer.lock() = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_routes_responses_and_stats() {
        let (tx, mut rx) = oneshot::channel();
        client().pending.lock().insert(424242, tx);
        dispatch(r#"{"id":424242,"ok":true,"result":{"x":1}}"#);
        let r = rx.try_recv().unwrap();
        assert!(r.ok);
        assert_eq!(r.result.unwrap()["x"], 1);
        dispatch(r#"{"event":"stats","data":{"ts":5,"apps":[],"adapters":[],"activeRules":[{"id":"r9","apps":["a"],"since":9}]}}"#);
        assert_eq!(state::fresh_service_snapshot(10_000).map(|s| s.ts), Some(5));
        assert_eq!(state().rule_last_triggered.lock().get("r9"), Some(&9));
        // garbage never panics
        dispatch("not json");
        dispatch("");
    }
}
