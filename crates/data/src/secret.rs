//! Persisted Explorer state in the store extension key `"data"`:
//! remembered credentials (password DPAPI-encrypted, base64), read-only
//! flags and SQLite files added by the user.
//!
//! ```json
//! "data": {
//!   "creds":    { "<sourceId>": { "user": "u", "password": "<base64 DPAPI blob>", "database": "db" } },
//!   "readOnly": { "<sourceId>": true },
//!   "sqliteFiles": ["C:\\path\\app.db"]
//! }
//! ```

use std::collections::BTreeMap;

use base64::Engine as _;
use devflow_core::store;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

const KEY: &str = "data";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredCreds {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// base64 of the DPAPI-protected UTF-8 password
    #[serde(skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub database: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DataExt {
    pub creds: BTreeMap<String, StoredCreds>,
    pub read_only: BTreeMap<String, bool>,
    pub sqlite_files: Vec<String>,
}

/// Plain-text credentials after decryption.
#[derive(Clone, Default, PartialEq)]
pub struct Creds {
    pub user: Option<String>,
    pub password: Option<String>,
    pub database: Option<String>,
}

impl std::fmt::Debug for Creds {
    // never print passwords
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Creds")
            .field("user", &self.user)
            .field("password", &self.password.as_ref().map(|_| "***"))
            .field("database", &self.database)
            .finish()
    }
}

fn lock() -> &'static Mutex<()> {
    static L: Mutex<()> = Mutex::new(());
    &L
}

pub fn load() -> DataExt {
    store::ext_get(KEY).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default()
}

fn update<R>(f: impl FnOnce(&mut DataExt) -> R) -> R {
    let _g = lock().lock();
    let mut d = load();
    let r = f(&mut d);
    if let Ok(v) = serde_json::to_value(&d) {
        store::ext_set(KEY, v);
    }
    r
}

pub fn read_only(source_id: &str) -> bool {
    load().read_only.get(source_id).copied().unwrap_or(false)
}

pub fn set_read_only(source_id: &str, on: bool) {
    update(|d| {
        if on {
            d.read_only.insert(source_id.to_string(), true);
        } else {
            d.read_only.remove(source_id);
        }
    });
}

pub fn has_remembered(source_id: &str) -> bool {
    load().creds.contains_key(source_id)
}

pub fn has_remembered_password(source_id: &str) -> bool {
    load().creds.get(source_id).is_some_and(|c| c.password.is_some())
}

/// Remembered credentials, decrypted. A blob that no longer decrypts (other
/// Windows user / machine) yields no password.
pub fn remembered(source_id: &str) -> Option<Creds> {
    let c = load().creds.get(source_id).cloned()?;
    let password = c.password.as_deref().and_then(|b64| {
        let blob = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        let plain = dpapi::unprotect(&blob).ok()?;
        String::from_utf8(plain).ok()
    });
    Some(Creds { user: c.user, password, database: c.database })
}

/// Store credentials (password encrypted with DPAPI for the current user).
pub fn remember(source_id: &str, creds: &Creds) -> Result<(), String> {
    let password = match &creds.password {
        Some(p) => {
            let blob = dpapi::protect(p.as_bytes())?;
            Some(base64::engine::general_purpose::STANDARD.encode(blob))
        }
        None => None,
    };
    update(|d| {
        d.creds.insert(
            source_id.to_string(),
            StoredCreds { user: creds.user.clone(), password, database: creds.database.clone() },
        );
    });
    Ok(())
}

pub fn forget(source_id: &str) -> bool {
    update(|d| d.creds.remove(source_id).is_some())
}

pub fn sqlite_files() -> Vec<String> {
    load().sqlite_files
}

pub fn add_sqlite_file(path: &str) {
    update(|d| {
        if !d.sqlite_files.iter().any(|p| p.eq_ignore_ascii_case(path)) {
            d.sqlite_files.push(path.to_string());
        }
    });
}

/// Windows DPAPI (CryptProtectData / CryptUnprotectData), current-user scope.
pub mod dpapi {
    /// Extra entropy so other apps using DPAPI for this user can't trivially
    /// decrypt our blobs by accident.
    #[cfg(windows)]
    const ENTROPY: &[u8] = b"DevFlow Manager / data explorer v1";

    #[cfg(windows)]
    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: input/entropy point at live slices for the duration of the call;
        // `out` is allocated by DPAPI and released with LocalFree below.
        unsafe {
            CryptProtectData(&input, windows::core::PCWSTR::null(), Some(&entropy as *const _), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| format!("Could not encrypt the password: {e}"))?;
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
            Ok(v)
        }
    }

    #[cfg(windows)]
    pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
        let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`.
        unsafe {
            CryptUnprotectData(&input, None, Some(&entropy as *const _), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| format!("Could not decrypt the stored password: {e}"))?;
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
            Ok(v)
        }
    }

    #[cfg(not(windows))]
    pub fn protect(_data: &[u8]) -> Result<Vec<u8>, String> {
        Err("Remembering passwords requires Windows DPAPI.".into())
    }

    #[cfg(not(windows))]
    pub fn unprotect(_blob: &[u8]) -> Result<Vec<u8>, String> {
        Err("Remembering passwords requires Windows DPAPI.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn dpapi_round_trip() {
        let secret = "p@ss wörd ✓".as_bytes();
        let blob = dpapi::protect(secret).unwrap();
        assert_ne!(blob, secret);
        assert!(!blob.windows(secret.len()).any(|w| w == secret));
        assert_eq!(dpapi::unprotect(&blob).unwrap(), secret);
        assert!(dpapi::unprotect(b"garbage").is_err());
    }

    #[test]
    fn creds_debug_hides_password() {
        let c = Creds { user: Some("u".into()), password: Some("hunter2".into()), database: None };
        let s = format!("{c:?}");
        assert!(!s.contains("hunter2"));
        assert!(s.contains("***"));
    }

    #[test]
    fn ext_shape_round_trips() {
        let v = serde_json::json!({ "creds": { "docker:x": { "user": "u", "password": "AAA=" } }, "readOnly": { "a": true }, "sqliteFiles": ["C:\\a.db"], "future": 1 });
        let d: DataExt = serde_json::from_value(v).unwrap();
        assert_eq!(d.creds["docker:x"].user.as_deref(), Some("u"));
        assert!(d.read_only["a"]);
        assert_eq!(d.sqlite_files, vec!["C:\\a.db".to_string()]);
    }
}
