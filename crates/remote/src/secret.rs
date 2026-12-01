//! Host secrets (password / key passphrase) at rest: Windows DPAPI
//! (`CryptProtectData`, current-user scope) with per-host entropy, stored as
//! base64 in the host record. Plaintext copies we own are wiped on drop.

use base64::Engine as _;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// A plaintext secret that is zeroed when dropped.
pub(crate) struct Secret(String);

impl Secret {
    pub fn new(s: String) -> Self {
        Self(s)
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

/// Overwrite `buf` with zeros in a way the optimizer cannot drop. A plain
/// `fill(0)` right before the buffer is freed is a dead store LLVM may
/// remove (Rust's deallocator is known to it), leaving the plaintext in the
/// freed heap block.
pub(crate) fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

impl Drop for Secret {
    fn drop(&mut self) {
        // SAFETY: zero bytes are valid UTF-8.
        wipe(unsafe { self.0.as_bytes_mut() });
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

fn entropy(host_id: &str) -> Vec<u8> {
    format!("devflow-remote/v1/{host_id}").into_bytes()
}

/// Encrypt `plain` for `host_id` → base64 DPAPI blob.
pub(crate) fn seal(host_id: &str, plain: &str) -> Result<String, String> {
    let blob = dpapi::protect(plain.as_bytes(), &entropy(host_id))?;
    Ok(B64.encode(blob))
}

/// Decrypt a blob written by [`seal`] for the same host id (and Windows user).
pub(crate) fn open(host_id: &str, blob_b64: &str) -> Result<Secret, String> {
    let blob = B64.decode(blob_b64.trim()).map_err(|_| "The stored secret is corrupt — enter it again.".to_string())?;
    let mut plain = dpapi::unprotect(&blob, &entropy(host_id))
        .map_err(|e| format!("The stored secret cannot be decrypted (it was saved by another Windows user or machine?) — enter it again. ({e})"))?;
    let s = String::from_utf8(std::mem::take(&mut plain)).map_err(|e| {
        wipe(&mut e.into_bytes());
        "The stored secret is corrupt — enter it again.".to_string()
    })?;
    Ok(Secret::new(s))
}

#[cfg(windows)]
mod dpapi {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    fn blob(b: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: b.len() as u32, pbData: b.as_ptr() as *mut u8 }
    }

    /// Copy the LocalAlloc'ed output blob and free it (wiping it first).
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
        unsafe {
            std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
            LocalFree(Some(HLOCAL(out.pbData as _)));
        }
        v
    }

    pub fn protect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(data);
        let ent = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(&input, PCWSTR::null(), Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| format!("CryptProtectData failed: {e}"))?;
            Ok(take(out))
        }
    }

    pub fn unprotect(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>, String> {
        let input = blob(data);
        let ent = blob(entropy);
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptUnprotectData(&input, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
                .map_err(|e| format!("CryptUnprotectData failed: {e}"))?;
            Ok(take(out))
        }
    }
}

#[cfg(not(windows))]
mod dpapi {
    pub fn protect(_data: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, String> {
        Err("secret storage (DPAPI) is only available on Windows".into())
    }
    pub fn unprotect(_data: &[u8], _entropy: &[u8]) -> Result<Vec<u8>, String> {
        Err("secret storage (DPAPI) is only available on Windows".into())
    }
}

#[cfg(test)]
mod wipe_tests {
    #[test]
    fn wipe_zeroes_every_byte() {
        let mut b = *b"hunter2-secret";
        super::wipe(&mut b);
        assert!(b.iter().all(|&x| x == 0));
        assert_eq!(format!("{:?}", super::Secret::new("pw".into())), "Secret(***)");
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip_is_bound_to_host_id() {
        let blob = seal("host-a", "s3cret pässword").unwrap();
        assert!(!blob.contains("s3cret"));
        assert_eq!(open("host-a", &blob).unwrap().expose(), "s3cret pässword");
        // different entropy (another host id) must not decrypt
        assert!(open("host-b", &blob).is_err());
        assert!(open("host-a", "!!notbase64").is_err());
        // empty secret round-trips too
        assert_eq!(open("x", &seal("x", "").unwrap()).unwrap().expose(), "");
    }
}
