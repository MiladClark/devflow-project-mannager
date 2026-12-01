//! Shared connection plumbing: connection parameters, per-(database, lane)
//! connection maps with idle closing, timeouts, TLS.
//!
//! Every SQL source keeps at most two connections per database:
//! * [`Lane::Meta`]  — browsing (schema, structure, rows, edits); statement timeout 30 s
//! * [`Lane::Query`] — the SQL editor; statement timeout 10 min, cancellable
//!
//! Connections idle for more than [`IDLE_CLOSE`] are closed by the reaper.

use std::collections::HashMap;
use std::hash::Hash;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use crate::model::DbEngine;

pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// server-side statement timeout on browse connections
pub const META_TIMEOUT: Duration = Duration::from_secs(30);
/// server-side statement timeout on SQL-editor connections
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(600);
/// extra client-side grace before a connection is considered hung and dropped
pub const CLIENT_GRACE: Duration = Duration::from_secs(15);
/// exact row counts are attempted only within this budget
pub const COUNT_TIMEOUT: Duration = Duration::from_secs(3);
pub const IDLE_CLOSE: Duration = Duration::from_secs(300);
/// grid pages are capped at this many rows
pub const MAX_PAGE: u64 = 5_000;
pub const DEFAULT_MAX_ROWS: u64 = 1_000;
pub const HARD_MAX_ROWS: u64 = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lane {
    Meta,
    Query,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SslPref {
    Disable,
    Prefer,
    Require,
}

impl SslPref {
    pub fn parse(s: Option<&str>) -> Self {
        match s.map(|s| s.to_ascii_lowercase()) {
            Some(s) if s == "require" || s == "verify-ca" || s == "verify-full" => SslPref::Require,
            Some(s) if s == "prefer" || s == "allow" => SslPref::Prefer,
            _ => SslPref::Disable,
        }
    }
}

/// Everything needed to open a connection to a source.
#[derive(Clone)]
pub struct ConnParams {
    pub source_id: String,
    pub engine: DbEngine,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub password: Option<String>,
    /// default database
    pub database: Option<String>,
    pub file_path: Option<PathBuf>,
    pub ssl: SslPref,
    pub connect_timeout: Duration,
}

impl std::fmt::Debug for ConnParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnParams")
            .field("source_id", &self.source_id)
            .field("engine", &self.engine)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("database", &self.database)
            .field("file_path", &self.file_path)
            .field("ssl", &self.ssl)
            .finish()
    }
}

/// Connection failure; `auth` = credentials rejected / missing.
#[derive(Debug, Clone)]
pub struct ConnectError {
    pub message: String,
    pub auth: bool,
}

impl ConnectError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), auth: false }
    }
    pub fn auth(message: impl Into<String>) -> Self {
        Self { message: message.into(), auth: true }
    }
}

impl From<ConnectError> for String {
    fn from(e: ConnectError) -> String {
        e.message
    }
}

pub fn now_ms() -> u64 {
    devflow_core::now_ms()
}

/// Bookkeeping every pooled connection carries.
#[derive(Debug, Default)]
pub struct LaneState {
    pub touched: AtomicU64,
    pub busy: AtomicBool,
    pub dead: Arc<AtomicBool>,
}

impl LaneState {
    pub fn new() -> Self {
        let s = Self::default();
        s.touch();
        s
    }
    pub fn touch(&self) {
        self.touched.store(now_ms(), Ordering::SeqCst);
    }
    pub fn busy(&self) -> BusyGuard<'_> {
        self.busy.store(true, Ordering::SeqCst);
        self.touch();
        BusyGuard(self)
    }
    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
    pub fn is_dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }
    pub fn kill(&self) {
        self.dead.store(true, Ordering::SeqCst);
    }
    pub fn idle_for(&self) -> Duration {
        Duration::from_millis(now_ms().saturating_sub(self.touched.load(Ordering::SeqCst)))
    }
}

pub struct BusyGuard<'a>(&'a LaneState);
impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::SeqCst);
        self.0.touch();
    }
}

pub trait HasLaneState {
    fn state(&self) -> &LaneState;
}

/// `(key, lane) → connection` map.
pub struct Lanes<K: Eq + Hash + Clone, L: HasLaneState> {
    map: Mutex<HashMap<(K, Lane), Arc<L>>>,
}

impl<K: Eq + Hash + Clone, L: HasLaneState> Default for Lanes<K, L> {
    fn default() -> Self {
        Self { map: Mutex::new(HashMap::new()) }
    }
}

impl<K: Eq + Hash + Clone, L: HasLaneState> Lanes<K, L> {
    /// Live connection for `(key, lane)`, if any (dead ones are dropped).
    pub fn get(&self, key: &K, lane: Lane) -> Option<Arc<L>> {
        let mut m = self.map.lock();
        let k = (key.clone(), lane);
        match m.get(&k) {
            Some(l) if !l.state().is_dead() => {
                l.state().touch();
                Some(l.clone())
            }
            Some(_) => {
                m.remove(&k);
                None
            }
            None => None,
        }
    }
    pub fn put(&self, key: K, lane: Lane, l: Arc<L>) -> Arc<L> {
        let mut m = self.map.lock();
        // another task may have connected meanwhile: keep the existing live one
        if let Some(existing) = m.get(&(key.clone(), lane)) {
            if !existing.state().is_dead() {
                return existing.clone();
            }
        }
        m.insert((key, lane), l.clone());
        l
    }
    pub fn remove(&self, key: &K, lane: Lane) {
        self.map.lock().remove(&(key.clone(), lane));
    }
    pub fn remove_key(&self, key: &K) {
        self.map.lock().retain(|(k, _), _| k != key);
    }
    pub fn clear(&self) {
        self.map.lock().clear();
    }
    pub fn all(&self) -> Vec<Arc<L>> {
        self.map.lock().values().cloned().collect()
    }
    pub fn of_lane(&self, lane: Lane) -> Vec<Arc<L>> {
        self.map.lock().iter().filter(|((_, l), _)| *l == lane).map(|(_, v)| v.clone()).collect()
    }
    /// Close idle / dead connections. Returns how many remain.
    pub fn reap(&self, idle: Duration) -> usize {
        let mut m = self.map.lock();
        m.retain(|_, l| !l.state().is_dead() && (l.state().is_busy() || l.state().idle_for() < idle));
        m.len()
    }
    pub fn len(&self) -> usize {
        self.map.lock().len()
    }
}

/// Run `fut` with a timeout; on expiry the caller should treat the
/// connection as hung (drop it) — the server-side statement timeout normally
/// fires first.
pub async fn with_timeout<T>(d: Duration, fut: impl std::future::Future<Output = T>) -> Result<T, String> {
    tokio::time::timeout(d, fut).await.map_err(|_| format!("Timed out after {} s.", d.as_secs()))
}

// ------------------------------------------------------------------ TLS (rustls, ring)

/// libpq/MySQL `require` semantics: encrypt, but do not verify the server
/// certificate (local and self-signed servers are the norm in development).
#[derive(Debug)]
pub struct NoVerify(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub fn tls_config() -> Result<rustls::ClientConfig, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS setup failed: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify(provider)))
        .with_no_client_auth();
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct L(LaneState);
    impl HasLaneState for L {
        fn state(&self) -> &LaneState {
            &self.0
        }
    }

    #[test]
    fn lanes_reap_and_replace() {
        let lanes: Lanes<String, L> = Lanes::default();
        let a = lanes.put("db".into(), Lane::Meta, Arc::new(L(LaneState::new())));
        assert!(lanes.get(&"db".to_string(), Lane::Meta).is_some());
        assert!(lanes.get(&"db".to_string(), Lane::Query).is_none());
        // a second put keeps the live one
        let b = lanes.put("db".into(), Lane::Meta, Arc::new(L(LaneState::new())));
        assert!(Arc::ptr_eq(&a, &b));
        a.0.touched.store(0, Ordering::SeqCst);
        {
            let _busy = a.0.busy();
            a.0.touched.store(0, Ordering::SeqCst);
            assert_eq!(lanes.reap(Duration::from_secs(1)), 1, "busy lanes survive");
        }
        a.0.touched.store(0, Ordering::SeqCst);
        assert_eq!(lanes.reap(Duration::from_secs(1)), 0);
        let c = lanes.put("db".into(), Lane::Query, Arc::new(L(LaneState::new())));
        c.0.kill();
        assert!(lanes.get(&"db".to_string(), Lane::Query).is_none());
        assert_eq!(lanes.len(), 0);
    }

    #[test]
    fn ssl_modes() {
        assert_eq!(SslPref::parse(Some("require")), SslPref::Require);
        assert_eq!(SslPref::parse(Some("Prefer")), SslPref::Prefer);
        assert_eq!(SslPref::parse(Some("disable")), SslPref::Disable);
        assert_eq!(SslPref::parse(None), SslPref::Disable);
        assert!(tls_config().is_ok());
    }

    #[test]
    fn params_debug_hides_password() {
        let p = ConnParams {
            source_id: "x".into(),
            engine: DbEngine::Postgres,
            host: "h".into(),
            port: 1,
            user: None,
            password: Some("topsecret".into()),
            database: None,
            file_path: None,
            ssl: SslPref::Disable,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
        };
        assert!(!format!("{p:?}").contains("topsecret"));
    }
}
