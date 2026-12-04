//! The 15-day free trial: every feature, no account, counted from the first
//! time DevFlow runs on this Windows account and machine.
//!
//! The start date is kept in three places so deleting one does not restart the
//! trial: a DPAPI-sealed blob in the registry (HKCU), the same blob in a file in
//! the data folder, and a plain copy in the license JSON for display. The
//! earliest start found wins. The latest time ever seen is kept too, so turning
//! the system clock back does not give days back.
//!
//! A fresh Windows user, a reinstalled OS or a new machine starts a new local
//! trial; the server keeps its own one-trial-per-account rule for sign-ins.

use std::sync::OnceLock;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{platform, util};

pub const TRIAL_DAYS: i64 = 15;
const DAY_MS: i64 = 86_400_000;
/// Rewrite the stores at most this often (the clock high-water mark).
const WRITE_EVERY_MS: i64 = 10 * 60_000;
/// Re-read the stores at most this often; `license:state` is called a lot.
const READ_EVERY_MS: i64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrialInfo {
    pub started_at: i64,
    pub ends_at: i64,
    pub days_left: i64,
    pub active: bool,
}

impl TrialInfo {
    /// Trial state for a start date, as of `now` (already clamped to the high-water mark).
    pub fn at(started_at: i64, now: i64, days: i64) -> Self {
        let ends_at = started_at + days * DAY_MS;
        let left_ms = ends_at - now;
        let days_left = if left_ms <= 0 { 0 } else { (left_ms + DAY_MS - 1) / DAY_MS };
        Self { started_at, ends_at, days_left, active: left_ms > 0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Record {
    /// trial start, ms
    s: i64,
    /// latest time seen, ms
    l: i64,
    /// first 16 hex chars of sha256(device fingerprint): a record copied from
    /// another machine does not count here
    m: String,
}

fn machine_tag() -> String {
    let h = Sha256::digest(platform::fingerprint().as_bytes());
    hex::encode(h)[..16].to_string()
}

fn trial_days() -> i64 {
    // Debug builds can shorten the trial to test the lock screen.
    #[cfg(debug_assertions)]
    if let Some(d) = std::env::var("DEVFLOW_TRIAL_DAYS").ok().and_then(|v| v.parse::<i64>().ok()) {
        return d.clamp(0, 365);
    }
    TRIAL_DAYS
}

// ------------------------------------------------------------------ stores

fn file_path() -> std::path::PathBuf {
    util::data_dir().join("devflow-trial.dat")
}

const REG_KEY: &str = r"Software\DevFlow Manager";
const REG_VALUE: &str = "TrialSeal";

fn seal(r: &Record) -> Option<Vec<u8>> {
    let json = serde_json::to_vec(r).ok()?;
    dpapi::protect(&json).ok()
}

fn unseal(blob: &[u8]) -> Option<Record> {
    let json = dpapi::unprotect(blob).ok()?;
    serde_json::from_slice(&json).ok()
}

fn read_records() -> Vec<Record> {
    let mut out = Vec::new();
    if let Some(blob) = reg::read(REG_KEY, REG_VALUE) {
        out.extend(unseal(&blob));
    }
    if let Ok(blob) = std::fs::read(file_path()) {
        out.extend(unseal(&blob));
    }
    out
}

fn write_records(r: &Record) {
    if let Some(blob) = seal(r) {
        if let Err(e) = reg::write(REG_KEY, REG_VALUE, &blob) {
            log::warn!("trial: registry write failed: {e}");
        }
        let path = file_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(e) = std::fs::write(&path, &blob) {
            log::warn!("trial: file write failed: {e}");
        }
    }
}

// ------------------------------------------------------------------ state

struct Cached {
    record: Record,
    read_at: i64,
    written_at: i64,
}

fn cache() -> &'static Mutex<Option<Cached>> {
    static C: OnceLock<Mutex<Option<Cached>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// Combine every store and the plain copy from the license file into one
/// record: earliest start, latest time seen. `None` on a first run.
fn merge(records: &[Record], plain_start: Option<i64>, tag: &str) -> Option<Record> {
    let mine: Vec<&Record> = records.iter().filter(|r| r.m == tag && r.s > 0).collect();
    let start = mine.iter().map(|r| r.s).chain(plain_start.filter(|s| *s > 0)).min()?;
    let last = mine.iter().map(|r| r.l).max().unwrap_or(start).max(start);
    Some(Record { s: start, l: last, m: tag.to_string() })
}

/// The trial as of now. `plain_start` is the copy kept in the license JSON
/// (it can only make the start earlier, never later).
pub fn status(plain_start: Option<i64>) -> TrialInfo {
    let now = util::now_ms();
    let mut g = cache().lock();
    let fresh = g.as_ref().is_some_and(|c| now - c.read_at < READ_EVERY_MS && now >= c.read_at);
    if !fresh {
        let tag = machine_tag();
        let record = merge(&read_records(), plain_start, &tag).unwrap_or(Record { s: now, l: now, m: tag });
        let written_at = g.as_ref().map(|c| c.written_at).unwrap_or(0);
        *g = Some(Cached { record, read_at: now, written_at });
    }
    let c = g.as_mut().expect("cached");
    if let Some(p) = plain_start.filter(|p| *p > 0 && *p < c.record.s) {
        c.record.s = p;
    }
    // Never count time backwards.
    let effective_now = now.max(c.record.l);
    if effective_now > c.record.l {
        c.record.l = effective_now;
    }
    if c.written_at == 0 || now - c.written_at >= WRITE_EVERY_MS || now < c.written_at {
        write_records(&c.record);
        c.written_at = now;
    }
    TrialInfo::at(c.record.s, effective_now, trial_days())
}

// ------------------------------------------------------------------ platform

#[cfg(windows)]
mod dpapi {
    const ENTROPY: &[u8] = b"DevFlow Manager / trial v1";

    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: input/entropy point at live slices for the call; `out` is
        // allocated by DPAPI and released with LocalFree.
        unsafe {
            CryptProtectData(&input, windows::core::PCWSTR::null(), Some(&entropy as *const _), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| e.to_string())?;
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
            Ok(v)
        }
    }

    pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB};
        let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
        let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`.
        unsafe {
            CryptUnprotectData(&input, None, Some(&entropy as *const _), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| e.to_string())?;
            let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
            Ok(v)
        }
    }
}

/// Off Windows (tests on other hosts) the record is stored as-is.
#[cfg(not(windows))]
mod dpapi {
    pub fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
        Ok(data.to_vec())
    }
    pub fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
        Ok(blob.to_vec())
    }
}

#[cfg(windows)]
mod reg {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_BINARY, RRF_RT_REG_BINARY};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn read(key: &str, value: &str) -> Option<Vec<u8>> {
        let (k, v) = (wide(key), wide(value));
        let mut size: u32 = 0;
        // SAFETY: first call asks for the size only; buffers are live wide strings.
        unsafe {
            RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), PCWSTR(v.as_ptr()), RRF_RT_REG_BINARY, None, None, Some(&mut size))
                .ok()
                .ok()?;
        }
        if size == 0 || size > 4096 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        // SAFETY: `buf` holds `size` bytes, as the first call reported.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(k.as_ptr()),
                PCWSTR(v.as_ptr()),
                RRF_RT_REG_BINARY,
                None,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                Some(&mut size),
            )
            .ok()
            .ok()?;
        }
        buf.truncate(size as usize);
        Some(buf)
    }

    pub fn write(key: &str, value: &str, data: &[u8]) -> Result<(), String> {
        let (k, v) = (wide(key), wide(value));
        // SAFETY: wide strings and `data` stay alive for the call; the key is
        // created when missing.
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                PCWSTR(k.as_ptr()),
                PCWSTR(v.as_ptr()),
                REG_BINARY.0,
                Some(data.as_ptr() as *const core::ffi::c_void),
                data.len() as u32,
            )
            .ok()
            .map_err(|e| e.to_string())
        }
    }
}

#[cfg(not(windows))]
mod reg {
    pub fn read(_key: &str, _value: &str) -> Option<Vec<u8>> {
        None
    }
    pub fn write(_key: &str, _value: &str, _data: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_left_rounds_up_and_ends() {
        let t = TrialInfo::at(0, 0, 15);
        assert_eq!((t.days_left, t.active), (15, true));
        let t = TrialInfo::at(0, DAY_MS * 14 + 1, 15);
        assert_eq!((t.days_left, t.active), (1, true));
        let t = TrialInfo::at(0, DAY_MS * 15, 15);
        assert_eq!((t.days_left, t.active), (0, false));
        let t = TrialInfo::at(0, DAY_MS * 40, 15);
        assert_eq!((t.days_left, t.active), (0, false));
    }

    #[test]
    fn merge_keeps_earliest_start_and_latest_seen() {
        let tag = "abc".to_string();
        let recs = vec![
            Record { s: 500, l: 900, m: tag.clone() },
            Record { s: 300, l: 400, m: tag.clone() },
            Record { s: 100, l: 9999, m: "other-machine".into() },
        ];
        let r = merge(&recs, None, &tag).unwrap();
        assert_eq!((r.s, r.l), (300, 900));
        // the plain copy can only move the start earlier
        assert_eq!(merge(&recs, Some(200), &tag).unwrap().s, 200);
        assert_eq!(merge(&recs, Some(800), &tag).unwrap().s, 300);
        assert!(merge(&[], None, &tag).is_none());
        assert_eq!(merge(&[], Some(42), &tag).unwrap().s, 42);
    }
}
