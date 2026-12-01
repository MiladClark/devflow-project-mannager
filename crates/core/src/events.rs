//! Event bus: everything emitted goes to the renderer (via the host) and to any
//! in-process subscribers (tray, notifications, network rules, …).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;
use serde::Serialize;
use serde_json::Value;

use crate::types::{ActivityEvent, ActivityLevel};

type Listener = Arc<dyn Fn(&[Value]) + Send + Sync>;

struct Bus {
    next: AtomicU64,
    listeners: RwLock<HashMap<String, Vec<(u64, Listener)>>>,
}

fn bus() -> &'static Bus {
    static BUS: OnceLock<Bus> = OnceLock::new();
    BUS.get_or_init(|| Bus { next: AtomicU64::new(1), listeners: RwLock::new(HashMap::new()) })
}

pub fn to_value<T: Serialize + ?Sized>(v: &T) -> Value {
    serde_json::to_value(v).unwrap_or(Value::Null)
}

/// Emit `channel` with positional `args` to the renderer and local subscribers.
pub fn emit(channel: &str, args: Vec<Value>) {
    if let Some(h) = crate::host::try_host() {
        h.emit(channel, &args);
    }
    let listeners: Vec<Listener> = bus()
        .listeners
        .read()
        .get(channel)
        .map(|v| v.iter().map(|(_, l)| l.clone()).collect())
        .unwrap_or_default();
    for l in listeners {
        // a misbehaving listener must never take the emitter down
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l(&args)));
    }
}

/// Subscribe to an emitted channel in-process. Listeners run synchronously on
/// the emitting thread — keep them short (spawn work if needed).
pub fn subscribe(channel: &str, f: impl Fn(&[Value]) + Send + Sync + 'static) -> u64 {
    let b = bus();
    let id = b.next.fetch_add(1, Ordering::Relaxed);
    b.listeners.write().entry(channel.to_string()).or_default().push((id, Arc::new(f)));
    id
}

pub fn unsubscribe(id: u64) {
    for v in bus().listeners.write().values_mut() {
        v.retain(|(i, _)| *i != id);
    }
}

/// Record an activity-feed entry and broadcast it (`activity:event`).
pub fn activity(level: ActivityLevel, title: &str, message: &str) -> ActivityEvent {
    let ev = crate::store::add_activity(level, title, message);
    emit("activity:event", vec![to_value(&ev)]);
    ev
}
