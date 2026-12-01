//! IPC handler registry.
//!
//! The renderer calls `api.someMethod(a, b)` → bridge → `ipc_invoke(channel,
//! [a, b])` → [`call`]. Feature crates register handlers in their
//! `register()` function:
//!
//! ```ignore
//! use devflow_core::{handle, handle_blocking, Args};
//! handle("projects:list", |_args: Args| async move { Ok(store::projects()) });
//! handle_blocking("projects:scan", |args| { /* may block, may open dialogs */ Ok(json!({})) });
//! ```
//!
//! A handler returning `Err(msg)` rejects the renderer promise (like a thrown
//! error in an Electron `ipcMain.handle`). Most handlers instead return
//! `Ok({ ok: false, error })` exactly like the TypeScript versions did — keep
//! the same result shapes so the React code keeps working unchanged.
//!
//! Crates also call each other through here (`call("runner:start", vec![json!(id)]).await`)
//! so they never need a compile-time dependency on one another. Channels that
//! are only for crate-to-crate use are prefixed `internal:`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

pub type HandlerFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub type Handler = Arc<dyn Fn(Args) -> HandlerFuture + Send + Sync>;

/// Positional arguments from the renderer. Missing trailing args and JS
/// `undefined` both arrive as `Value::Null`.
#[derive(Debug, Clone, Default)]
pub struct Args(pub Vec<Value>);

static NULL: Value = Value::Null;

impl Args {
    pub fn new(v: Vec<Value>) -> Self {
        Self(v)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Raw value at `i` (`Null` when absent).
    pub fn raw(&self, i: usize) -> &Value {
        self.0.get(i).unwrap_or(&NULL)
    }
    /// Required, typed argument. Errors when missing/null or the wrong shape.
    pub fn get<T: DeserializeOwned>(&self, i: usize) -> Result<T, String> {
        let v = self.raw(i);
        if v.is_null() {
            return Err(format!("missing argument #{i}"));
        }
        serde_json::from_value(v.clone()).map_err(|e| format!("invalid argument #{i}: {e}"))
    }
    /// Optional, typed argument. `None` when missing, null or not parseable.
    pub fn opt<T: DeserializeOwned>(&self, i: usize) -> Option<T> {
        let v = self.raw(i);
        if v.is_null() {
            return None;
        }
        serde_json::from_value(v.clone()).ok()
    }
    pub fn str(&self, i: usize) -> Result<String, String> {
        self.get::<String>(i)
    }
    pub fn opt_str(&self, i: usize) -> Option<String> {
        self.opt::<String>(i)
    }
}

pub struct Registry {
    handlers: RwLock<HashMap<String, Handler>>,
}

fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(|| Registry { handlers: RwLock::new(HashMap::new()) })
}

fn to_json<R: Serialize>(r: R) -> Result<Value, String> {
    serde_json::to_value(r).map_err(|e| format!("serialize result: {e}"))
}

/// Register an async handler. Later registrations for the same channel replace
/// earlier ones (logged).
pub fn handle<F, Fut, R>(channel: &str, f: F)
where
    F: Fn(Args) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<R, String>> + Send + 'static,
    R: Serialize + 'static,
{
    let f = Arc::new(f);
    let h: Handler = Arc::new(move |args: Args| {
        let f = f.clone();
        Box::pin(async move { f(args).await.and_then(to_json) })
    });
    if registry().handlers.write().insert(channel.to_string(), h).is_some() {
        log::warn!("registry: handler for '{channel}' replaced");
    }
}

/// Register a synchronous handler that may block (file IO, child processes,
/// native dialogs). It runs on tokio's blocking pool.
pub fn handle_blocking<F, R>(channel: &str, f: F)
where
    F: Fn(Args) -> Result<R, String> + Send + Sync + 'static,
    R: Serialize + Send + 'static,
{
    let f = Arc::new(f);
    handle(channel, move |args: Args| {
        let f = f.clone();
        async move {
            tokio::task::spawn_blocking(move || f(args))
                .await
                .map_err(|e| format!("handler panicked: {e}"))?
        }
    });
}

/// Invoke a registered channel (renderer IPC and crate-to-crate calls).
pub async fn call(channel: &str, args: Vec<Value>) -> Result<Value, String> {
    let h = registry().handlers.read().get(channel).cloned();
    match h {
        Some(h) => h(Args(args)).await,
        None => Err(format!("No handler registered for '{channel}'")),
    }
}

/// Typed convenience wrapper over [`call`].
pub async fn call_as<T: DeserializeOwned>(channel: &str, args: Vec<Value>) -> Result<T, String> {
    let v = call(channel, args).await?;
    serde_json::from_value(v).map_err(|e| format!("{channel}: unexpected result shape: {e}"))
}

pub fn has_handler(channel: &str) -> bool {
    registry().handlers.read().contains_key(channel)
}

pub fn channels() -> Vec<String> {
    let mut v: Vec<String> = registry().handlers.read().keys().cloned().collect();
    v.sort();
    v
}
