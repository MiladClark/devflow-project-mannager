//! Session manager: one authenticated SSH session per host, shared by every
//! user (tunnels, exec, dashboard). Keepalive + latency pings, reconnect with
//! backoff while something uses the host, idle disconnect after
//! [`IDLE_AFTER`] without tunnels or calls, `remote:status` on every change.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, LazyLock, Weak};
use std::time::{Duration, Instant};

use devflow_core::license;
use parking_lot::Mutex;
use tokio::sync::{Mutex as AsyncMutex, Notify};

use crate::ssh::{self, SshHandle};
use crate::store;
use crate::types::{HostConnState, HostStatus, TunnelInfo};

pub(crate) const IDLE_AFTER: Duration = Duration::from_secs(10 * 60);
const MONITOR_TICK: Duration = Duration::from_secs(5);
const PING_EVERY: Duration = Duration::from_secs(30);
/// on-demand callers (tunnel connections, exec) don't hammer a failing server
const RETRY_GUARD: Duration = Duration::from_secs(5);
/// …and wait much longer after a failure that retrying cannot fix (login
/// rejected, host key changed): repeated bad logins trip fail2ban / lockouts
const PERMANENT_GUARD: Duration = Duration::from_secs(60);
const BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 20, 30, 60];
const MAX_RECONNECT_ATTEMPTS: usize = 60;

// ---------------------------------------------------------------- tunnels

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Tcp { host: String, port: u16 },
    Unix { path: String },
}

impl Target {
    pub fn describe(&self) -> String {
        match self {
            Target::Tcp { host, port } if host.contains(':') => format!("[{host}]:{port}"),
            Target::Tcp { host, port } => format!("{host}:{port}"),
            Target::Unix { path } => format!("unix:{path}"),
        }
    }
}

pub(crate) struct Tunnel {
    pub info: TunnelInfo,
    pub addr: SocketAddr,
    accept: tokio::task::AbortHandle,
    conns: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
}

impl Tunnel {
    fn close(&self) {
        self.accept.abort();
        for c in self.conns.lock().drain(..) {
            c.abort();
        }
    }
}

// ---------------------------------------------------------------- entries

struct State {
    handle: Option<Arc<SshHandle>>,
    /// bumped on every new session / disconnect / drop — stale monitors and
    /// in-flight connects compare against it
    gen: u64,
    status: HostConnState,
    error: Option<String>,
    latency_ms: Option<u64>,
    connected_at: Option<u64>,
    tunnels: Vec<Arc<Tunnel>>,
    last_used: Instant,
    /// `remote:connect` was called (cleared by disconnect / idle)
    wanted: bool,
    reconnecting: bool,
    last_failure: Option<LastFailure>,
    /// calls in flight (exec, dashboard scripts) — never idle-closed under them
    busy: u32,
}

#[derive(Debug, Clone)]
struct LastFailure {
    at: Instant,
    msg: String,
    permanent: bool,
}

impl LastFailure {
    /// The error an on-demand (non-forced) caller gets instead of a new
    /// attempt, while the back-off for this failure lasts.
    fn guarding(&self) -> Option<&str> {
        let guard = if self.permanent { PERMANENT_GUARD } else { RETRY_GUARD };
        (self.at.elapsed() < guard).then_some(self.msg.as_str())
    }
}

/// Idle-close rule: a live session without tunnels or calls in flight,
/// unused for `idle_after`.
fn is_idle(has_session: bool, tunnels: usize, busy: u32, unused_for: Duration, idle_after: Duration) -> bool {
    has_session && tunnels == 0 && busy == 0 && unused_for >= idle_after
}

pub(crate) struct Entry {
    id: String,
    connect_lock: AsyncMutex<()>,
    tunnel_lock: AsyncMutex<()>,
    st: Mutex<State>,
}

static ENTRIES: LazyLock<Mutex<HashMap<String, Arc<Entry>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn entry(id: &str) -> Arc<Entry> {
    ENTRIES
        .lock()
        .entry(id.to_string())
        .or_insert_with(|| {
            Arc::new(Entry {
                id: id.to_string(),
                connect_lock: AsyncMutex::new(()),
                tunnel_lock: AsyncMutex::new(()),
                st: Mutex::new(State {
                    handle: None,
                    gen: 0,
                    status: HostConnState::Disconnected,
                    error: None,
                    latency_ms: None,
                    connected_at: None,
                    tunnels: Vec::new(),
                    last_used: Instant::now(),
                    wanted: false,
                    reconnecting: false,
                    last_failure: None,
                    busy: 0,
                }),
            })
        })
        .clone()
}

fn existing(id: &str) -> Option<Arc<Entry>> {
    ENTRIES.lock().get(id).cloned()
}

impl Entry {
    fn live(&self) -> Option<Arc<SshHandle>> {
        let st = self.st.lock();
        st.handle.as_ref().filter(|h| !h.is_closed()).cloned()
    }

    fn status(&self) -> HostStatus {
        let st = self.st.lock();
        HostStatus {
            id: self.id.clone(),
            state: st.status,
            latency_ms: st.latency_ms,
            error: st.error.clone(),
            tunnels: st.tunnels.iter().map(|t| t.info.clone()).collect(),
            connected_at: st.connected_at,
        }
    }

    fn emit(&self) {
        let s = self.status();
        devflow_core::emit!("remote:status", s);
    }
}

pub(crate) fn status(id: &str) -> HostStatus {
    existing(id).map(|e| e.status()).unwrap_or_else(|| HostStatus::disconnected(id))
}

/// Statuses of all saved hosts (in store order).
pub(crate) fn statuses() -> Vec<HostStatus> {
    store::records().iter().map(|r| status(r.id())).collect()
}

pub(crate) fn touch(id: &str) {
    if let Some(e) = existing(id) {
        e.st.lock().last_used = Instant::now();
    }
}

/// The host's settings / pin changed: the last failure (and its back-off)
/// no longer applies.
pub(crate) fn forget_failure(id: &str) {
    if let Some(e) = existing(id) {
        e.st.lock().last_failure = None;
    }
}

/// Marks the host's session as in use while alive (a call in flight): the
/// idle sweep leaves it alone, and the idle clock restarts when it ends.
pub(crate) struct Busy(Arc<Entry>);

pub(crate) fn busy(id: &str) -> Busy {
    let e = entry(id);
    e.st.lock().busy += 1;
    Busy(e)
}

impl Drop for Busy {
    fn drop(&mut self) {
        let mut st = self.0.st.lock();
        st.busy = st.busy.saturating_sub(1);
        st.last_used = Instant::now();
    }
}

/// The host's live session, connecting (or reconnecting) when needed.
/// `force` skips the short retry guard after a recent failure.
pub(crate) async fn ensure(id: &str, force: bool) -> Result<Arc<SshHandle>, String> {
    if license::is_guest() {
        return Err(license::GUEST_ACTION_ERROR.to_string());
    }
    if crate::shutting_down() {
        return Err("DevFlow is shutting down.".into());
    }
    let e = entry(id);
    if let Some(h) = e.live() {
        e.st.lock().last_used = Instant::now();
        return Ok(h);
    }
    let _g = e.connect_lock.lock().await;
    if let Some(h) = e.live() {
        e.st.lock().last_used = Instant::now();
        return Ok(h);
    }
    let rec = store::record(id).ok_or_else(|| format!("Unknown remote host \"{id}\"."))?;
    let g0 = {
        let mut st = e.st.lock();
        if !force {
            if let Some(msg) = st.last_failure.as_ref().and_then(LastFailure::guarding) {
                return Err(msg.to_string());
            }
        }
        if st.handle.take().is_some() {
            st.gen += 1; // a dead session the monitor has not noticed yet
        }
        st.status = HostConnState::Connecting;
        st.latency_ms = None;
        st.connected_at = None;
        st.gen
    };
    e.emit();

    let secret = match rec.secret() {
        Ok(s) => s,
        Err(msg) => return Err(fail(&e, g0, msg, true)),
    };
    let (hs, latency) = match ssh::connect(&rec, secret.as_ref().map(|s| s.expose())).await {
        Ok(x) => x,
        Err(f) => return Err(fail(&e, g0, f.msg, f.permanent)),
    };
    drop(secret);
    let handle = Arc::new(hs.handle);
    let probe = ssh::probe(&handle).await;
    let now = devflow_core::now_ms();
    let gen = {
        let mut st = e.st.lock();
        if st.gen != g0 {
            None // disconnected (or deleted / edited) while we were connecting
        } else {
            st.gen += 1;
            st.handle = Some(handle.clone());
            st.status = HostConnState::Connected;
            st.error = None;
            st.latency_ms = Some(latency);
            st.connected_at = Some(now);
            st.last_used = Instant::now();
            st.last_failure = None;
            Some(st.gen)
        }
    };
    let Some(gen) = gen else {
        ssh::close(&handle).await;
        return Err("The connection was closed while connecting.".into());
    };
    // what the probe saw belongs to this endpoint only (the record may have
    // been edited meanwhile)
    store::mutate(id, |r| {
        if r.host.host.eq_ignore_ascii_case(&rec.host.host) && r.host.port == rec.host.port {
            r.host.last_connected_at = Some(now);
            if let Some(p) = &probe {
                r.host.os = p.os.clone();
                r.host.docker_available = Some(p.docker);
            }
        }
    });
    log::info!("remote: connected to {} ({latency} ms)", rec.label());
    tokio::spawn(monitor(id.to_string(), gen, Arc::downgrade(&handle), hs.closed));
    e.emit();
    Ok(handle)
}

fn fail(e: &Entry, g0: u64, msg: String, permanent: bool) -> String {
    {
        let mut st = e.st.lock();
        if st.gen == g0 {
            st.status = HostConnState::Error;
            st.error = Some(msg.clone());
            st.handle = None;
        }
        st.last_failure = Some(LastFailure { at: Instant::now(), msg: msg.clone(), permanent });
    }
    e.emit();
    msg
}

/// `remote:connect` — connect and keep the session (until disconnect/idle).
pub(crate) async fn connect(id: &str) -> HostStatus {
    if license::is_guest() {
        return HostStatus { state: HostConnState::Error, error: Some(license::GUEST_ACTION_ERROR.into()), ..status(id) };
    }
    if store::record(id).is_none() {
        return HostStatus { state: HostConnState::Error, error: Some(format!("Unknown remote host \"{id}\".")), ..HostStatus::disconnected(id) };
    }
    entry(id).st.lock().wanted = true;
    let _ = ensure(id, true).await;
    status(id)
}

/// Close the session and every tunnel of the host.
pub(crate) async fn disconnect(id: &str) -> HostStatus {
    let Some(e) = existing(id) else { return HostStatus::disconnected(id) };
    teardown(&e, None).await;
    e.status()
}

/// Tear the host's session and tunnels down — with `only_if_idle`, only when
/// it is (still) idle, checked under the state lock so a call that started
/// after the sweep looked is not cut off. Returns whether it tore down.
async fn teardown(e: &Entry, only_if_idle: Option<Duration>) -> bool {
    let (handle, tunnels) = {
        let mut st = e.st.lock();
        if let Some(after) = only_if_idle {
            if !is_idle(st.handle.is_some(), st.tunnels.len(), st.busy, st.last_used.elapsed(), after) {
                return false;
            }
        }
        st.gen += 1;
        st.wanted = false;
        st.status = HostConnState::Disconnected;
        st.error = None;
        st.latency_ms = None;
        st.connected_at = None;
        st.last_failure = None;
        (st.handle.take(), std::mem::take(&mut st.tunnels))
    };
    for t in &tunnels {
        t.close();
    }
    if let Some(h) = handle {
        ssh::close(&h).await;
    }
    e.emit();
    true
}

/// Forget a deleted host entirely.
pub(crate) async fn remove(id: &str) {
    disconnect(id).await;
    ENTRIES.lock().remove(id);
}

/// Watches one session generation: notices drops, pings for latency.
async fn monitor(id: String, gen: u64, handle: Weak<SshHandle>, closed: Arc<Notify>) {
    let mut last_ping = Instant::now();
    loop {
        tokio::select! {
            _ = closed.notified() => {}
            _ = tokio::time::sleep(MONITOR_TICK) => {}
        }
        let Some(e) = existing(&id) else { return };
        if e.st.lock().gen != gen {
            return;
        }
        let Some(h) = handle.upgrade() else { return };
        if h.is_closed() {
            drop(h);
            on_dropped(&id, gen, "The connection was lost");
            return;
        }
        if last_ping.elapsed() >= PING_EVERY {
            last_ping = Instant::now();
            match ssh::ping(&h).await {
                Some(ms) => {
                    let changed = {
                        let mut st = e.st.lock();
                        if st.gen != gen {
                            return;
                        }
                        let changed = st.latency_ms != Some(ms);
                        st.latency_ms = Some(ms);
                        changed
                    };
                    if changed {
                        e.emit();
                    }
                }
                None => {
                    ssh::close(&h).await;
                    drop(h);
                    on_dropped(&id, gen, "The server stopped responding");
                    return;
                }
            }
        }
    }
}

fn on_dropped(id: &str, gen: u64, reason: &str) {
    let Some(e) = existing(id) else { return };
    let reconnect = {
        let mut st = e.st.lock();
        if st.gen != gen {
            return;
        }
        st.gen += 1;
        st.handle = None;
        st.latency_ms = None;
        st.connected_at = None;
        let users = !st.tunnels.is_empty() || st.wanted;
        if users {
            st.status = HostConnState::Connecting;
            st.error = Some(format!("{reason} — reconnecting…"));
        } else {
            st.status = HostConnState::Disconnected;
            st.error = Some(reason.to_string());
        }
        let start = users && !st.reconnecting;
        if start {
            st.reconnecting = true;
        }
        start
    };
    log::warn!("remote: session to {id} dropped: {reason}");
    e.emit();
    if reconnect {
        tokio::spawn(reconnect_loop(id.to_string()));
    }
}

async fn reconnect_loop(id: String) {
    for attempt in 0..MAX_RECONNECT_ATTEMPTS {
        let delay = BACKOFF_SECS[attempt.min(BACKOFF_SECS.len() - 1)];
        tokio::time::sleep(Duration::from_secs(delay)).await;
        let Some(e) = existing(&id) else { return };
        {
            let st = e.st.lock();
            let users = !st.tunnels.is_empty() || st.wanted;
            if !users || crate::shutting_down() || st.handle.as_ref().is_some_and(|h| !h.is_closed()) {
                drop(st);
                e.st.lock().reconnecting = false;
                return;
            }
        }
        match ensure(&id, true).await {
            Ok(_) => {
                e.st.lock().reconnecting = false;
                return;
            }
            Err(msg) => {
                let next = BACKOFF_SECS[(attempt + 1).min(BACKOFF_SECS.len() - 1)];
                let stop = {
                    let mut st = e.st.lock();
                    // a rejected login / changed host key does not heal by
                    // retrying (and repeated bad logins get accounts locked)
                    let permanent = st.last_failure.as_ref().is_some_and(|f| f.permanent);
                    if permanent {
                        st.reconnecting = false;
                    } else {
                        st.error = Some(format!("{msg} (retrying in {next} s)"));
                    }
                    permanent
                };
                if stop {
                    log::warn!("remote: not reconnecting to {id}: {msg}");
                    return;
                }
                e.emit();
            }
        }
    }
    if let Some(e) = existing(&id) {
        e.st.lock().reconnecting = false;
    }
}

/// Disconnect sessions without tunnels or calls in flight that were unused
/// for [`IDLE_AFTER`].
pub(crate) async fn idle_sweep(idle_after: Duration) {
    let idle: Vec<Arc<Entry>> = ENTRIES
        .lock()
        .values()
        .filter(|e| {
            let st = e.st.lock();
            is_idle(st.handle.is_some(), st.tunnels.len(), st.busy, st.last_used.elapsed(), idle_after)
        })
        .cloned()
        .collect();
    for e in idle {
        if teardown(&e, Some(idle_after)).await {
            log::info!("remote: closed the idle session to {}", e.id);
        }
    }
}

pub(crate) async fn shutdown_all() {
    let ids: Vec<String> = ENTRIES.lock().keys().cloned().collect();
    let all = futures::future::join_all(ids.iter().map(|id| disconnect(id)));
    let _ = tokio::time::timeout(Duration::from_secs(3), all).await;
}

// ---------------------------------------------------------------- tunnels

fn describe_open_error(e: &russh::Error, target: &Target) -> String {
    let t = target.describe();
    match e {
        russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::AdministrativelyProhibited) => format!(
            "The SSH server refused to forward to {t} (port/socket forwarding is disabled for this user — AllowTcpForwarding / AllowStreamLocalForwarding in sshd_config)."
        ),
        russh::Error::ChannelOpenFailure(russh::ChannelOpenFailure::ConnectFailed) => match target {
            Target::Unix { path } => format!(
                "The server could not open {path} (no such socket, or the SSH user lacks permission — for Docker add it to the `docker` group)."
            ),
            Target::Tcp { .. } => format!("{t} is not reachable from the server (connection refused, or the service is not listening)."),
        },
        other => format!("Could not open a forward to {t}: {other}"),
    }
}

async fn open_channel(h: &SshHandle, target: &Target, peer_port: u16) -> Result<russh::Channel<russh::client::Msg>, String> {
    let fut = async {
        match target {
            Target::Tcp { host, port } => h.channel_open_direct_tcpip(host.clone(), *port as u32, "127.0.0.1", peer_port as u32).await,
            Target::Unix { path } => h.channel_open_direct_streamlocal(path.clone()).await,
        }
    };
    match tokio::time::timeout(Duration::from_secs(15), fut).await {
        Err(_) => Err(format!("Timed out opening a forward to {}.", target.describe())),
        Ok(Err(e)) => Err(describe_open_error(&e, target)),
        Ok(Ok(ch)) => Ok(ch),
    }
}

/// Open (or reuse) a forward `127.0.0.1:<ephemeral>` → `target`.
pub(crate) async fn open_tunnel(id: &str, target: Target, purpose: &str) -> Result<SocketAddr, String> {
    let purpose: String = purpose.trim().chars().filter(|c| !c.is_control()).take(200).collect();
    if purpose.is_empty() {
        return Err("tunnel: a purpose is required".into());
    }
    let handle = ensure(id, false).await?;
    let e = entry(id);
    let _g = e.tunnel_lock.lock().await;
    let remote_target = target.describe();
    {
        let mut st = e.st.lock();
        let reuse = st.tunnels.iter().find(|t| t.info.remote_target == remote_target && t.info.purpose == purpose).map(|t| t.addr);
        if let Some(addr) = reuse {
            st.last_used = Instant::now();
            return Ok(addr);
        }
    }
    // probe once so a wrong host/port/socket fails here with a clear message
    let probe = open_channel(&handle, &target, 0).await?;
    let _ = probe.close().await;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| format!("Could not open a local port: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let conns = Arc::new(Mutex::new(Vec::new()));
    let accept = tokio::spawn(accept_loop(id.to_string(), target, listener, conns.clone())).abort_handle();
    let t = Arc::new(Tunnel {
        info: TunnelInfo { local_port: addr.port(), remote_target, purpose: purpose.clone(), opened_at: devflow_core::now_ms() },
        addr,
        accept,
        conns,
    });
    {
        let mut st = e.st.lock();
        if st.handle.is_none() && st.status == HostConnState::Disconnected {
            // disconnected while we were opening it
            drop(st);
            t.close();
            return Err("The host was disconnected.".into());
        }
        st.tunnels.push(t.clone());
        st.last_used = Instant::now();
    }
    log::info!("remote: tunnel 127.0.0.1:{} → {} ({purpose}) via {id}", addr.port(), t.info.remote_target);
    e.emit();
    Ok(addr)
}

async fn accept_loop(id: String, target: Target, listener: tokio::net::TcpListener, conns: Arc<Mutex<Vec<tokio::task::AbortHandle>>>) {
    let local = listener.local_addr().ok();
    loop {
        let (sock, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                log::debug!("remote: tunnel accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let _ = sock.set_nodelay(true);
        let task = tokio::spawn(serve(id.clone(), target.clone(), sock, peer, local));
        let mut c = conns.lock();
        c.retain(|a| !a.is_finished());
        c.push(task.abort_handle());
    }
}

async fn serve(id: String, target: Target, mut sock: tokio::net::TcpStream, peer: SocketAddr, local: Option<SocketAddr>) {
    // only this Windows user's processes may use the forward
    let allowed = match local {
        Some(local) => tokio::task::spawn_blocking(move || crate::peer::check(peer, local)).await.unwrap_or_else(|e| Err(e.to_string())),
        None => Err("unknown listener address".to_string()),
    };
    if let Err(e) = allowed {
        log::warn!("remote: tunnel to {} via {id}: {e}", target.describe());
        return;
    }
    let peer_port = peer.port();
    let handle = match ensure(&id, false).await {
        Ok(h) => h,
        Err(e) => {
            log::warn!("remote: tunnel to {} via {id}: {e}", target.describe());
            return;
        }
    };
    let ch = match open_channel(&handle, &target, peer_port).await {
        Ok(ch) => ch,
        Err(e) => {
            log::warn!("remote: {e}");
            return;
        }
    };
    drop(handle);
    let mut stream = ch.into_stream();
    let _ = tokio::io::copy_bidirectional(&mut sock, &mut stream).await;
    touch(&id);
}

/// Close the host's forwards opened for `purpose`.
pub(crate) fn close_tunnels(id: &str, purpose: &str) -> usize {
    let Some(e) = existing(id) else { return 0 };
    let closed: Vec<Arc<Tunnel>> = {
        let mut st = e.st.lock();
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut st.tunnels).into_iter().partition(|t| t.info.purpose == purpose);
        st.tunnels = keep;
        st.last_used = Instant::now();
        gone
    };
    for t in &closed {
        t.close();
    }
    if !closed.is_empty() {
        e.emit();
    }
    closed.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_descriptions() {
        assert_eq!(Target::Tcp { host: "10.0.0.5".into(), port: 5432 }.describe(), "10.0.0.5:5432");
        assert_eq!(Target::Tcp { host: "::1".into(), port: 6379 }.describe(), "[::1]:6379");
        assert_eq!(Target::Unix { path: "/var/run/docker.sock".into() }.describe(), "unix:/var/run/docker.sock");
    }

    /// Regression: the idle sweep closed a session while a long `exec`
    /// (e.g. a 15-minute `docker compose up`) was still running on it.
    #[test]
    fn calls_in_flight_keep_a_session_from_idling() {
        let long = Duration::from_secs(3600);
        assert!(is_idle(true, 0, 0, long, IDLE_AFTER));
        assert!(!is_idle(true, 0, 1, long, IDLE_AFTER), "busy session idle-closed");
        assert!(!is_idle(true, 1, 0, long, IDLE_AFTER));
        assert!(!is_idle(false, 0, 0, long, IDLE_AFTER));
        assert!(!is_idle(true, 0, 0, Duration::from_secs(1), IDLE_AFTER));

        let id = "busy-guard-test";
        let g1 = busy(id);
        let g2 = busy(id);
        assert_eq!(existing(id).unwrap().st.lock().busy, 2);
        drop(g1);
        assert_eq!(existing(id).unwrap().st.lock().busy, 1);
        drop(g2);
        let e = existing(id).unwrap();
        let st = e.st.lock();
        assert_eq!(st.busy, 0);
        assert!(st.last_used.elapsed() < Duration::from_secs(5), "the idle clock restarts when a call ends");
        drop(st);
        ENTRIES.lock().remove(id);
    }

    /// Rejected logins / changed keys back off much longer than transient
    /// failures for on-demand callers.
    #[test]
    fn failure_backoff() {
        let f = |secs_ago: u64, permanent: bool| LastFailure {
            at: Instant::now() - Duration::from_secs(secs_ago),
            msg: "x".into(),
            permanent,
        };
        assert_eq!(f(1, false).guarding(), Some("x"));
        assert_eq!(f(10, false).guarding(), None);
        assert_eq!(f(10, true).guarding(), Some("x"));
        assert_eq!(f(61, true).guarding(), None);
        // trusting the key / saving new settings lifts the back-off at once
        let id = "forget-failure-test";
        entry(id).st.lock().last_failure = Some(f(0, true));
        forget_failure(id);
        assert!(existing(id).unwrap().st.lock().last_failure.is_none());
        ENTRIES.lock().remove(id);
    }

    #[test]
    fn unknown_host_status_is_disconnected() {
        let s = status("never-seen");
        assert_eq!(s.state, HostConnState::Disconnected);
        assert!(s.tunnels.is_empty() && s.error.is_none());
    }
}
