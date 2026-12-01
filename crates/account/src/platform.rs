//! Windows specifics: device identity inputs (exactly what Node's
//! `os.hostname()` / `os.release()` / `reg query … MachineGuid` returned),
//! launching the NSIS installer and running an elevated helper (UAC).

use std::sync::OnceLock;

/// Node `os.hostname()` — libuv calls `GetHostNameW` (the DNS host name with
/// its original casing, NOT the upper-cased NetBIOS `%COMPUTERNAME%`).
pub fn hostname() -> String {
    static H: OnceLock<String> = OnceLock::new();
    H.get_or_init(|| {
        #[cfg(windows)]
        if let Some(h) = win::host_name() {
            return h;
        }
        std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default()
    })
    .clone()
}

/// Node `os.release()` on Windows: `major.minor.build` (e.g. `10.0.26200`).
pub fn os_release() -> String {
    static R: OnceLock<String> = OnceLock::new();
    R.get_or_init(|| {
        #[cfg(windows)]
        if let Some(r) = win::os_release() {
            return r;
        }
        String::new()
    })
    .clone()
}

/// `HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid` (64-bit view, like the
/// 64-bit `reg.exe` the Electron build ran). `None` when unreadable.
pub fn machine_guid() -> Option<String> {
    #[cfg(windows)]
    {
        win::reg_sz(r"SOFTWARE\Microsoft\Cryptography", "MachineGuid")
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Launch `file params` through the shell ("open" verb, so an installer whose
/// manifest requests elevation gets its UAC prompt). Does not wait.
pub fn shell_open(file: &std::path::Path, params: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::shell_execute(file, params, "open", false, None).map(|_| ())
    }
    #[cfg(not(windows))]
    {
        let _ = (file, params);
        Err("Installing updates is only supported on Windows.".into())
    }
}

/// Run `file params` elevated (UAC "runas"), hidden, and wait for it.
/// Returns the exit code. Errors when the user declines the prompt.
pub fn run_elevated(file: &std::path::Path, params: &str, timeout_ms: u32) -> Result<u32, String> {
    #[cfg(windows)]
    {
        win::shell_execute(file, params, "runas", true, Some(timeout_ms)).map(|c| c.unwrap_or(1))
    }
    #[cfg(not(windows))]
    {
        let _ = (file, params, timeout_ms);
        Err("Elevation is only supported on Windows.".into())
    }
}

#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, WAIT_OBJECT_0};
    use windows::Win32::Networking::WinSock::{GetHostNameW, WSAStartup, WSADATA};
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
    };
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNORMAL};

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn wide_os(p: &Path) -> Vec<u16> {
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    pub fn host_name() -> Option<String> {
        unsafe {
            let mut data = WSADATA::default();
            // ref-counted; harmless if tokio/reqwest already initialised Winsock
            if WSAStartup(0x0202, &mut data) != 0 {
                return None;
            }
            let mut buf = [0u16; 256];
            if GetHostNameW(&mut buf) != 0 {
                return None;
            }
            let s = from_wide(&buf);
            (!s.is_empty()).then_some(s)
        }
    }

    pub fn reg_sz(subkey: &str, value: &str) -> Option<String> {
        let sk = wide(subkey);
        let vn = wide(value);
        let mut buf = vec![0u16; 512];
        let mut size = (buf.len() * 2) as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(sk.as_ptr()),
                PCWSTR(vn.as_ptr()),
                RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
                None,
                Some(buf.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        buf.truncate((size as usize) / 2);
        // same as the TS regex `MachineGuid\s+REG_SZ\s+(\S+)`: first token
        from_wide(&buf).split_whitespace().next().map(str::to_string)
    }

    fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
        let sk = wide(subkey);
        let vn = wide(value);
        let mut v: u32 = 0;
        let mut size = 4u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(sk.as_ptr()),
                PCWSTR(vn.as_ptr()),
                RRF_RT_REG_DWORD | RRF_SUBKEY_WOW6464KEY,
                None,
                Some((&mut v as *mut u32).cast()),
                Some(&mut size),
            )
        };
        (rc == ERROR_SUCCESS).then_some(v)
    }

    pub fn os_release() -> Option<String> {
        const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let major = reg_dword(KEY, "CurrentMajorVersionNumber")?;
        let minor = reg_dword(KEY, "CurrentMinorVersionNumber")?;
        let build = reg_sz(KEY, "CurrentBuildNumber")?;
        Some(format!("{major}.{minor}.{build}"))
    }

    /// ShellExecuteExW. With `wait`, blocks until the process exits (or the
    /// timeout) and returns its exit code.
    pub fn shell_execute(
        file: &Path,
        params: &str,
        verb: &str,
        wait: bool,
        timeout_ms: Option<u32>,
    ) -> Result<Option<u32>, String> {
        let file_w = wide_os(file);
        let params_w = wide(params);
        let verb_w = wide(verb);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | if wait { SEE_MASK_NOCLOSEPROCESS } else { 0 },
            lpVerb: PCWSTR(verb_w.as_ptr()),
            lpFile: PCWSTR(file_w.as_ptr()),
            lpParameters: PCWSTR(params_w.as_ptr()),
            nShow: if wait { SW_HIDE.0 } else { SW_SHOWNORMAL.0 },
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut info) }.map_err(|e| {
            // 0x800704C7 = ERROR_CANCELLED (the user declined the UAC prompt)
            if e.code().0 as u32 == 0x8007_04C7 {
                "The administrator permission prompt was cancelled.".to_string()
            } else {
                e.message().to_string()
            }
        })?;
        if !wait {
            return Ok(None);
        }
        let h = info.hProcess;
        if h.is_invalid() {
            return Ok(None);
        }
        let code = unsafe {
            let r = WaitForSingleObject(h, timeout_ms.unwrap_or(u32::MAX));
            let mut code = 1u32;
            let finished = r == WAIT_OBJECT_0;
            if finished {
                let _ = GetExitCodeProcess(h, &mut code);
            }
            let _ = CloseHandle(h);
            if !finished {
                return Err("Timed out waiting for the elevated helper.".into());
            }
            code
        };
        Ok(Some(code))
    }
}

/// `${guid}|${os.hostname()}` — the device fingerprint the licensing server
/// keys seats on. Must stay byte-identical to the Electron build.
pub fn format_fingerprint(guid: &str, hostname: &str) -> String {
    format!("{guid}|{hostname}")
}

/// `getFingerprint()` — MachineGuid (falls back to the hostname, like the TS)
/// joined with the hostname.
pub fn fingerprint() -> String {
    static GUID: OnceLock<String> = OnceLock::new();
    let guid = GUID.get_or_init(|| machine_guid().unwrap_or_else(hostname));
    format_fingerprint(guid, &hostname())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_format() {
        assert_eq!(
            format_fingerprint("1b2c3d4e-0000-1111-2222-333344445555", "Parag-PC"),
            "1b2c3d4e-0000-1111-2222-333344445555|Parag-PC"
        );
    }

    #[cfg(windows)]
    #[test]
    fn identity_inputs_resolve() {
        assert!(!hostname().is_empty());
        let guid = machine_guid().expect("MachineGuid readable");
        assert_eq!(guid.len(), 36, "{guid}");
        assert!(os_release().starts_with("10."), "{}", os_release());
        assert!(fingerprint().ends_with(&format!("|{}", hostname())));
    }

    /// Runs the exact TS `getFingerprint()` logic in Node (when installed)
    /// and requires a byte-identical result, plus the same `os.release()`.
    #[cfg(windows)]
    #[test]
    fn fingerprint_matches_node() {
        let script = r#"const {execFileSync}=require('child_process');const os=require('os');let out='';try{out=execFileSync('reg',['query','HKLM\\SOFTWARE\\Microsoft\\Cryptography','/v','MachineGuid'],{windowsHide:true,timeout:5000}).toString()}catch(e){}const m=out.match(/MachineGuid\s+REG_SZ\s+(\S+)/);process.stdout.write((m?m[1]:os.hostname())+'|'+os.hostname()+'\n'+os.release())"#;
        let Ok(out) = std::process::Command::new("node").arg("-e").arg(script).output() else {
            eprintln!("node not installed; skipping");
            return;
        };
        if !out.status.success() {
            eprintln!("node failed; skipping: {}", String::from_utf8_lossy(&out.stderr));
            return;
        }
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        let mut lines = text.lines();
        assert_eq!(lines.next().unwrap_or(""), fingerprint());
        assert_eq!(lines.next().unwrap_or(""), os_release());
    }
}
