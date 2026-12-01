//! Tiny read-only registry helpers (HKLM, readable by normal users).

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegGetValueW, RegOpenKeyExW, HKEY, KEY_READ, REG_SZ, RRF_RT_REG_SZ,
};

pub use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn open(root: HKEY, subkey: &str) -> Option<Key> {
    let w = wide(subkey);
    let mut h = HKEY::default();
    let r = unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), None, KEY_READ, &mut h) };
    if r == ERROR_SUCCESS {
        Some(Key(h))
    } else {
        None
    }
}

/// REG_SZ value `root\subkey\value`.
pub fn read_string(root: HKEY, subkey: &str, value: &str) -> Option<String> {
    let sk = wide(subkey);
    let vn = wide(value);
    let mut size: u32 = 0;
    unsafe {
        let r = RegGetValueW(root, PCWSTR(sk.as_ptr()), PCWSTR(vn.as_ptr()), RRF_RT_REG_SZ, None, None, Some(&mut size));
        if r != ERROR_SUCCESS || size == 0 {
            return None;
        }
        let mut buf = vec![0u16; (size as usize / 2) + 1];
        let mut size2 = (buf.len() * 2) as u32;
        let r = RegGetValueW(
            root,
            PCWSTR(sk.as_ptr()),
            PCWSTR(vn.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size2),
        );
        if r != ERROR_SUCCESS {
            return None;
        }
        let n = (size2 as usize / 2).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string())
    }
}

/// Names of the direct subkeys.
pub fn subkeys(root: HKEY, subkey: &str) -> Vec<String> {
    let Some(k) = open(root, subkey) else { return vec![] };
    let mut out = Vec::new();
    let mut i = 0u32;
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(k.0, i, Some(PWSTR(name.as_mut_ptr())), &mut len, None, None, None, None) };
        if r == ERROR_NO_MORE_ITEMS {
            break;
        }
        if r == ERROR_SUCCESS {
            out.push(String::from_utf16_lossy(&name[..len as usize]));
        }
        i += 1;
        if i > 10_000 {
            break;
        }
    }
    out
}

/// All REG_SZ values of a key: (value name, data). `None` if the key can't be opened.
pub fn string_values(root: HKEY, subkey: &str) -> Option<Vec<(String, String)>> {
    let k = open(root, subkey)?;
    let mut out = Vec::new();
    let mut i = 0u32;
    let mut data: Vec<u16> = vec![0; 2048];
    loop {
        let mut name = [0u16; 512];
        let mut name_len = name.len() as u32;
        let mut ty = 0u32;
        let mut data_len = (data.len() * 2) as u32;
        let r = unsafe {
            RegEnumValueW(
                k.0,
                i,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr() as *mut u8),
                Some(&mut data_len),
            )
        };
        if r == ERROR_NO_MORE_ITEMS {
            break;
        }
        if r == ERROR_MORE_DATA {
            // grow and retry the same index
            data = vec![0; (data_len as usize / 2) + 64];
            continue;
        }
        if r == ERROR_SUCCESS && ty == REG_SZ.0 {
            let n = (data_len as usize / 2).min(data.len());
            let v = String::from_utf16_lossy(&data[..n]).trim_end_matches('\0').to_string();
            out.push((String::from_utf16_lossy(&name[..name_len as usize]), v));
        }
        i += 1;
        if i > 100_000 {
            break;
        }
    }
    Some(out)
}
