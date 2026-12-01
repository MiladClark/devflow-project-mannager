//! Docker events → debounced `docker:changed`. Reconnects with backoff when
//! the engine stops / starts; never spins hot. The watcher is bound to the
//! context it was started for; a context switch restarts it.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use bollard::models::{EventMessage, EventMessageTypeEnum};
use bollard::query_parameters::EventsOptions;
use devflow_core::emit;
use futures::StreamExt;
use parking_lot::Mutex;
use tokio::sync::{mpsc, watch};

use crate::client::{docker_for, reset_client, timed};
use crate::context::{self, Target};

pub const DEBOUNCE: Duration = Duration::from_millis(300);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(15);
/// A remote host that is down is retried less often (each try is an SSH connect).
const BACKOFF_MAX_REMOTE: Duration = Duration::from_secs(60);

/// `start()` was called by the app (context switches restart the watcher only then).
static ENABLED: AtomicBool = AtomicBool::new(false);

struct Watcher {
    stop: watch::Sender<bool>,
    dirty: mpsc::Sender<()>,
}

static WATCHER: LazyLock<Mutex<Option<Watcher>>> = LazyLock::new(|| Mutex::new(None));

/// Container actions that don't change anything the UI lists.
const QUIET_CONTAINER_ACTIONS: [&str; 9] =
    ["attach", "detach", "resize", "top", "export", "archive-path", "extract-to-dir", "copy", "commit"];

/// Does this event change what the Containers UI shows?
pub fn is_relevant(ev: &EventMessage) -> bool {
    let action = ev.action.as_deref().unwrap_or("");
    match ev.typ {
        Some(EventMessageTypeEnum::CONTAINER) => {
            !action.starts_with("exec_") && !QUIET_CONTAINER_ACTIONS.contains(&action)
        }
        Some(EventMessageTypeEnum::VOLUME) => !matches!(action, "mount" | "unmount"),
        Some(EventMessageTypeEnum::IMAGE) | Some(EventMessageTypeEnum::NETWORK) => true,
        _ => false,
    }
}

/// Ask for a (debounced) `docker:changed`. Without a running watcher (tests,
/// before `start()`) the event is emitted directly.
pub fn mark_dirty() {
    let tx = WATCHER.lock().as_ref().map(|w| w.dirty.clone());
    match tx {
        Some(tx) => {
            let _ = tx.try_send(());
        }
        None => emit!("docker:changed"),
    }
}

async fn sleep_or_stop(d: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(d) => false,
        _ = stop.changed() => true,
    }
}

/// Coalesce bursts: the first request opens a 300 ms window, everything in
/// it becomes one `docker:changed`.
async fn debouncer(mut rx: mpsc::Receiver<()>, mut stop: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            r = rx.recv() => if r.is_none() { return },
            _ = stop.changed() => return,
        }
        if sleep_or_stop(DEBOUNCE, &mut stop).await {
            return;
        }
        while rx.try_recv().is_ok() {}
        crate::resources::mark_df_stale();
        emit!("docker:changed");
    }
}

fn events_options() -> EventsOptions {
    let types = ["container", "image", "volume", "network"].iter().map(|s| s.to_string()).collect();
    EventsOptions { since: None, until: None, filters: Some(HashMap::from([("type".to_string(), types)])) }
}

async fn watch_loop(target: Target, dirty: mpsc::Sender<()>, mut stop: watch::Receiver<bool>) {
    let max_backoff = if target.is_remote() { BACKOFF_MAX_REMOTE } else { BACKOFF_MAX };
    // only drop the shared client while it still belongs to this watcher's context
    let reset = |t: &Target| {
        if context::current() == *t {
            reset_client();
        }
    };
    let mut backoff = BACKOFF_MIN;
    let mut was_up: Option<bool> = None;
    loop {
        if *stop.borrow() {
            return;
        }
        let connect = async {
            let d = docker_for(&target).await?;
            timed(Duration::from_secs(10), d.ping()).await.map(|_| d)
        };
        let up = tokio::select! {
            r = connect => r,
            _ = stop.changed() => return,
        };
        match up {
            Ok(d) => {
                if was_up != Some(true) {
                    if was_up.is_some() {
                        let _ = dirty.try_send(()); // engine came (back) up
                    }
                    was_up = Some(true);
                }
                let connected = Instant::now();
                let mut stream = d.events(Some(events_options()));
                loop {
                    tokio::select! {
                        _ = stop.changed() => return,
                        item = stream.next() => match item {
                            Some(Ok(ev)) => {
                                if is_relevant(&ev) {
                                    let _ = dirty.try_send(());
                                }
                            }
                            Some(Err(e)) => {
                                log::debug!("docker events: {e}");
                                break;
                            }
                            None => break,
                        }
                    }
                }
                // stream ended: the engine stopped or the connection broke
                reset(&target);
                let _ = dirty.try_send(());
                backoff = if connected.elapsed() > Duration::from_secs(30) { BACKOFF_MIN } else { (backoff * 2).min(max_backoff) };
            }
            Err(_) => {
                if was_up == Some(true) {
                    let _ = dirty.try_send(()); // engine went away
                }
                was_up = Some(false);
                reset(&target);
                backoff = (backoff * 2).min(max_backoff);
            }
        }
        if sleep_or_stop(backoff, &mut stop).await {
            return;
        }
    }
}

/// Start the watcher for the current context (idempotent).
pub fn start() {
    ENABLED.store(true, Ordering::SeqCst);
    let mut w = WATCHER.lock();
    if w.is_some() {
        return;
    }
    let (stop_tx, stop_rx) = watch::channel(false);
    let (dirty_tx, dirty_rx) = mpsc::channel::<()>(64);
    tokio::spawn(debouncer(dirty_rx, stop_rx.clone()));
    tokio::spawn(watch_loop(context::current(), dirty_tx.clone(), stop_rx));
    *w = Some(Watcher { stop: stop_tx, dirty: dirty_tx });
}

pub fn was_started() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

pub fn stop() {
    if let Some(w) = WATCHER.lock().take() {
        let _ = w.stop.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(v: serde_json::Value) -> EventMessage {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn relevant_events() {
        assert!(is_relevant(&ev(json!({ "Type": "container", "Action": "start", "Actor": { "ID": "x" } }))));
        assert!(is_relevant(&ev(json!({ "Type": "container", "Action": "die" }))));
        assert!(is_relevant(&ev(json!({ "Type": "container", "Action": "health_status: healthy" }))));
        assert!(!is_relevant(&ev(json!({ "Type": "container", "Action": "exec_create: which bash" }))));
        assert!(!is_relevant(&ev(json!({ "Type": "container", "Action": "exec_die" }))));
        assert!(!is_relevant(&ev(json!({ "Type": "container", "Action": "resize" }))));
        assert!(is_relevant(&ev(json!({ "Type": "image", "Action": "pull" }))));
        assert!(is_relevant(&ev(json!({ "Type": "volume", "Action": "destroy" }))));
        assert!(!is_relevant(&ev(json!({ "Type": "volume", "Action": "mount" }))));
        assert!(is_relevant(&ev(json!({ "Type": "network", "Action": "connect" }))));
        assert!(!is_relevant(&ev(json!({ "Type": "daemon", "Action": "reload" }))));
        let o = events_options();
        assert_eq!(o.filters.unwrap()["type"].len(), 4);
    }

    #[tokio::test]
    async fn debounce_coalesces_bursts() {
        let _serial = crate::TEST_SERIAL.lock().await;
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = count.clone();
        let sub = devflow_core::subscribe("docker:changed", move |_| {
            c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        let (stop_tx, stop_rx) = watch::channel(false);
        let (tx, rx) = mpsc::channel(64);
        let task = tokio::spawn(debouncer(rx, stop_rx));
        for _ in 0..20 {
            tx.send(()).await.unwrap();
            tokio::task::yield_now().await;
        }
        // a burst of 20 events → one emit, 300 ms after the first
        tokio::time::sleep(Duration::from_millis(600)).await;
        let after_burst = count.load(std::sync::atomic::Ordering::SeqCst);
        tx.send(()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(600)).await;
        let after_second = count.load(std::sync::atomic::Ordering::SeqCst);
        stop_tx.send(true).unwrap();
        task.await.unwrap();
        devflow_core::events::unsubscribe(sub);
        assert_eq!((after_burst, after_second), (1, 2));
    }
}
