//! File locations. Everything lives in `%ProgramData%\DevFlow\netd\`, which
//! `install` locks down to SYSTEM/Administrators (users: read) because the
//! LocalSystem service loads `WinDivert.dll` from there.

use std::path::{Path, PathBuf};

pub const EXE_NAME: &str = "devflow-netd.exe";
pub const DIVERT_DLL: &str = "WinDivert.dll";
pub const DIVERT_SYS: &str = "WinDivert64.sys";

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("DevFlow").join("netd")
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn usage_path() -> PathBuf {
    data_dir().join("usage.json")
}

pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

pub fn log_path() -> PathBuf {
    data_dir().join("netd.log")
}

pub fn installed_exe() -> PathBuf {
    data_dir().join(EXE_NAME)
}

/// Folder of the running executable (where `WinDivert.dll` is looked up).
pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_else(data_dir)
}

/// Write via a temp file + rename so readers never see half a file.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("replace {}: {e}", path.display())
    })
}
