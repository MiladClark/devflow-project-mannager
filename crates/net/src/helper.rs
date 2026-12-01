//! The privileged helper (`devflow-netd.exe`): discovery, version, elevated
//! one-shot runs (UAC), and Service Control Manager queries.
//!
//! Helper CLI contract (implemented by devflow-netd):
//! `install | uninstall | start | stop | version | adapter --id {GUID} --enable|--disable
//!  | primary --id {GUID}|--auto`, each with `--result-file <path>` receiving
//! `{"ok":true}` / `{"ok":false,"error":"…"}`; exit code 0 = ok.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use devflow_netproto::{NetActionResult, ServiceState, SERVICE_NAME};
use parking_lot::Mutex;
use serde_json::Value;

pub const HELPER_EXE: &str = "devflow-netd.exe";
const HELPER_ALT: &str = "devflow-netd-x86_64-pc-windows-msvc.exe";
pub const ELEVATED_TIMEOUT: Duration = Duration::from_secs(90);

// ------------------------------------------------------------------ discovery

fn candidate_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    let host = devflow_core::host::try_host();
    let exe = host.map(|h| h.exe_path()).or_else(|| std::env::current_exe().ok()).unwrap_or_default();
    if let Some(dir) = exe.parent() {
        push(dir.to_path_buf());
        push(dir.join("resources"));
        push(dir.join("bin"));
    }
    if let Some(res) = host.and_then(|h| h.resource_dir()) {
        push(res.clone());
        push(res.join("bin"));
        push(res.join("resources"));
    }
    // dev builds: <repo>/target/<profile>/app.exe → sibling profiles + src-tauri/resources
    if let Some(target) = exe.parent().and_then(|d| d.parent()) {
        for profile in ["debug", "release"] {
            push(target.join(profile));
        }
        if let Some(repo) = target.parent() {
            push(repo.join("src-tauri").join("resources"));
            push(repo.join("src-tauri").join("binaries"));
        }
    }
    dirs
}

/// Locate the bundled helper.
pub fn find_helper() -> Option<PathBuf> {
    for dir in candidate_dirs() {
        for name in [HELPER_EXE, HELPER_ALT] {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

// ------------------------------------------------------------------ version

/// Version from `devflow-netd.exe version` output: a JSON object with a
/// `version` field, or the first token that looks like a version number.
pub fn parse_version_output(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<Value>(t) {
        if let Some(ver) = v.get("version").and_then(|x| x.as_str()) {
            return Some(ver.trim().to_string());
        }
        if let Some(ver) = v.as_str() {
            return parse_version_output(ver);
        }
    }
    t.split(|c: char| c.is_whitespace() || c == ',' || c == '"' || c == ':')
        .map(|tok| tok.trim_start_matches(['v', 'V']))
        .find(|tok| {
            let mut parts = tok.split('.');
            tok.contains('.') && parts.all(|p| !p.is_empty()) && tok.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .map(|s| s.to_string())
}

/// (helper path, its mtime, version) of the last `version` query.
type VersionCacheEntry = (PathBuf, Option<SystemTime>, Option<String>);
static VERSION_CACHE: Mutex<Option<VersionCacheEntry>> = Mutex::new(None);

/// Version of the bundled helper (cached per file + mtime; blocking).
pub fn helper_version(path: &Path) -> Option<String> {
    let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if let Some((p, m, v)) = VERSION_CACHE.lock().as_ref() {
        if p == path && *m == mtime {
            return v.clone();
        }
    }
    let result_file = temp_result_file();
    let rf = result_file.to_string_lossy().into_owned();
    let out = devflow_core::proc::run_blocking(
        &path.to_string_lossy(),
        &["version", "--result-file", &rf],
        path.parent(),
        Duration::from_secs(10),
    );
    let from_file = std::fs::read_to_string(&result_file).ok().and_then(|s| {
        serde_json::from_str::<Value>(&s).ok().and_then(|v| v.get("version").and_then(|x| x.as_str()).map(|x| x.to_string()))
    });
    let _ = std::fs::remove_file(&result_file);
    let v = from_file.or_else(|| parse_version_output(&out.stdout));
    *VERSION_CACHE.lock() = Some((path.to_path_buf(), mtime, v.clone()));
    v
}

/// Compare versions ignoring a leading `v` and build metadata.
pub fn same_version(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_start_matches(['v', 'V']).split('+').next().unwrap_or("").to_string();
    norm(a) == norm(b)
}

// ------------------------------------------------------------------ elevated runs

fn temp_result_file() -> PathBuf {
    std::env::temp_dir().join(format!("devflow-netd-result-{}.json", devflow_core::new_id()))
}

/// Quote one argument for `CommandLineToArgvW`.
pub fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.chars().any(|c| c.is_whitespace() || c == '"') {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in a.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
    out
}

/// Interpret the helper's result file (or its exit code when the file is missing).
pub fn interpret_result(file: Option<&str>, exit_code: Option<u32>) -> NetActionResult {
    if let Some(v) = file.and_then(|s| serde_json::from_str::<Value>(s.trim()).ok()) {
        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false);
        if ok {
            return NetActionResult::ok();
        }
        let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("The network helper reported a failure.");
        return NetActionResult::err(err);
    }
    match exit_code {
        Some(0) => NetActionResult::ok(),
        Some(c) => NetActionResult::err(format!("The network helper failed (exit code {c}).")),
        None => NetActionResult::err("The network helper did not report a result."),
    }
}

/// Run the helper elevated (UAC prompt via `ShellExecuteExW` verb `runas`),
/// hidden, wait up to `timeout`, read its result file. Blocking.
pub fn run_elevated(helper: &Path, args: &[&str], timeout: Duration) -> NetActionResult {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    let result_file = temp_result_file();
    let rf = result_file.to_string_lossy().into_owned();
    let mut all: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    all.push("--result-file".into());
    all.push(rf);
    let params = all.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ");

    let verb = wide("runas");
    let file = wide(&helper.to_string_lossy());
    let wparams = wide(&params);
    let dir = wide(&helper.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default());

    let exit_code: Option<u32>;
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let mut sei = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(wparams.as_ptr()),
            lpDirectory: PCWSTR(dir.as_ptr()),
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        let r = ShellExecuteExW(&mut sei);
        if hr.is_ok() {
            CoUninitialize();
        }
        if let Err(e) = r {
            let _ = std::fs::remove_file(&result_file);
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return NetActionResult::err("Administrator permission was declined.");
            }
            return NetActionResult::err(format!("Could not start the network helper: {}", e.message()));
        }
        if sei.hProcess.is_invalid() {
            // no process handle (should not happen with NOCLOSEPROCESS) — give it a moment
            std::thread::sleep(Duration::from_secs(3));
            exit_code = None;
        } else {
            let ms = timeout.as_millis().min(u32::MAX as u128 - 1) as u32;
            let w = WaitForSingleObject(sei.hProcess, ms);
            if w == WAIT_TIMEOUT {
                let _ = CloseHandle(sei.hProcess);
                let _ = std::fs::remove_file(&result_file);
                return NetActionResult::err(format!(
                    "The network helper did not finish within {} s.",
                    timeout.as_secs()
                ));
            }
            let mut code = 0u32;
            exit_code = if w == WAIT_OBJECT_0 && GetExitCodeProcess(sei.hProcess, &mut code).is_ok() { Some(code) } else { None };
            let _ = CloseHandle(sei.hProcess);
        }
    }
    let content = std::fs::read_to_string(&result_file).ok();
    let _ = std::fs::remove_file(&result_file);
    interpret_result(content.as_deref(), exit_code)
}

/// Locate the helper and run it elevated; a clear error when it is missing.
pub fn run_helper(args: &[&str]) -> NetActionResult {
    match find_helper() {
        Some(h) => run_elevated(&h, args, ELEVATED_TIMEOUT),
        None => NetActionResult::needs_service(format!(
            "The network helper ({HELPER_EXE}) was not found next to DevFlow — reinstall DevFlow to enable network control."
        )),
    }
}

// ------------------------------------------------------------------ SCM

/// Service state from the Service Control Manager (blocking).
pub fn scm_state() -> ServiceState {
    use windows_service::service::{ServiceAccess, ServiceState as S};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    let Ok(m) = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT) else {
        return ServiceState::Unknown;
    };
    match m.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
        Ok(s) => match s.query_status() {
            Ok(st) => match st.current_state {
                S::Running => ServiceState::Running,
                S::StartPending | S::ContinuePending => ServiceState::Starting,
                _ => ServiceState::Stopped,
            },
            Err(_) => ServiceState::Unknown,
        },
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => ServiceState::NotInstalled,
        Err(_) => ServiceState::Unknown,
    }
}

pub enum StartError {
    AccessDenied,
    Other(String),
}

/// Start the service without elevation (works when its DACL lets users start it).
pub fn scm_start() -> Result<(), StartError> {
    use windows_service::service::ServiceAccess;
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| StartError::Other(e.to_string()))?;
    let map = |e: windows_service::Error| match &e {
        windows_service::Error::Winapi(io) if io.raw_os_error() == Some(5) => StartError::AccessDenied,
        windows_service::Error::Winapi(io) if io.raw_os_error() == Some(1060) => {
            StartError::Other("The network engine is not installed.".into())
        }
        _ => StartError::Other(e.to_string()),
    };
    let s = m.open_service(SERVICE_NAME, ServiceAccess::START | ServiceAccess::QUERY_STATUS).map_err(map)?;
    match s.start::<&str>(&[]) {
        Ok(()) => Ok(()),
        // ERROR_SERVICE_ALREADY_RUNNING
        Err(windows_service::Error::Winapi(io)) if io.raw_os_error() == Some(1056) => Ok(()),
        Err(e) => Err(map(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing() {
        assert_eq!(parse_version_output("0.2.0\r\n").as_deref(), Some("0.2.0"));
        assert_eq!(parse_version_output("devflow-netd 0.2.1").as_deref(), Some("0.2.1"));
        assert_eq!(parse_version_output("devflow-netd v1.4.0-beta.2").as_deref(), Some("1.4.0-beta.2"));
        assert_eq!(parse_version_output(r#"{"version":"0.3.0","protocol":1}"#).as_deref(), Some("0.3.0"));
        assert_eq!(parse_version_output(""), None);
        assert_eq!(parse_version_output("no version here"), None);
        assert!(same_version("v0.2.0", "0.2.0+abc"));
        assert!(!same_version("0.2.0", "0.2.1"));
    }

    #[test]
    fn arg_quoting() {
        assert_eq!(quote_arg("install"), "install");
        assert_eq!(quote_arg("{ABC-1}"), "{ABC-1}");
        assert_eq!(quote_arg(r"C:\Users\John Doe\AppData\Local\Temp\r.json"), r#""C:\Users\John Doe\AppData\Local\Temp\r.json""#);
        assert_eq!(quote_arg(r"C:\dir with space\"), r#""C:\dir with space\\""#);
        assert_eq!(quote_arg(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote_arg(""), r#""""#);
    }

    #[test]
    fn result_interpretation() {
        assert!(interpret_result(Some(r#"{"ok":true}"#), Some(0)).ok);
        let r = interpret_result(Some(r#"{"ok":false,"error":"Driver blocked"}"#), Some(1));
        assert_eq!((r.ok, r.error.as_deref()), (false, Some("Driver blocked")));
        assert!(interpret_result(None, Some(0)).ok);
        let r = interpret_result(Some("garbage"), Some(3));
        assert_eq!(r.error.as_deref(), Some("The network helper failed (exit code 3)."));
        assert!(!interpret_result(None, None).ok);
    }
}
