//! Console tool runner (netsh, powershell). Replicates devflow-core's
//! `CREATE_NO_WINDOW` rule locally because this crate must not depend on
//! devflow-core (the service links it standalone).

use std::ffi::OsStr;
use std::process::{Command, Stdio};
use std::time::Duration;

/// `CREATE_NO_WINDOW` — never flash a console window from the GUI app or the service.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Default)]
pub struct CmdOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CmdOutput {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
    /// stdout + stderr, trimmed (for error messages).
    pub fn combined(&self) -> String {
        let mut s = self.stdout.trim().to_string();
        let e = self.stderr.trim();
        if !e.is_empty() {
            if !s.is_empty() {
                s.push('\n');
            }
            s.push_str(e);
        }
        s
    }
}

/// `std::process::Command` with `CREATE_NO_WINDOW`.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Decode console output: UTF-8 when valid, else the OEM code page (what
/// netsh & co. write when their output is redirected).
pub fn decode_console(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    #[cfg(windows)]
    unsafe {
        use windows::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
        let n = MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if n > 0 {
            let mut buf = vec![0u16; n as usize];
            let m = MultiByteToWideChar(CP_OEMCP, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, Some(&mut buf));
            if m > 0 {
                buf.truncate(m as usize);
                return String::from_utf16_lossy(&buf);
            }
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Run a prepared command, capturing output; killed after `timeout`.
pub fn run_cmd(mut cmd: Command, timeout: Duration) -> CmdOutput {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return CmdOutput { code: None, stderr: e.to_string(), ..Default::default() },
    };
    // read pipes on helper threads so a chatty child can't dead-lock on a full pipe
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(p) = out_pipe.as_mut() {
            let _ = std::io::Read::read_to_end(p, &mut v);
        }
        v
    });
    let t_err = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(p) = err_pipe.as_mut() {
            let _ = std::io::Read::read_to_end(p, &mut v);
        }
        v
    });
    let deadline = std::time::Instant::now() + timeout;
    let mut timed_out = false;
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code(),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    timed_out = true;
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => break None,
        }
    };
    let stdout = t_out.join().unwrap_or_default();
    let stderr = t_err.join().unwrap_or_default();
    CmdOutput { code, stdout: decode_console(&stdout), stderr: decode_console(&stderr), timed_out }
}

/// `run("netsh", &["interface", "show", "interface"], 10s)`.
pub fn run(program: &str, args: &[&str], timeout: Duration) -> CmdOutput {
    let mut c = command(program);
    c.args(args);
    run_cmd(c, timeout)
}

/// Like [`run`] but every argument is passed RAW (no Rust re-quoting), so
/// `name="Ethernet 2"` reaches netsh exactly as written.
pub fn run_raw(program: &str, raw_args: &[String], timeout: Duration) -> CmdOutput {
    #[allow(unused_mut)]
    let mut c = command(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        for a in raw_args {
            c.raw_arg(a);
        }
    }
    #[cfg(not(windows))]
    c.args(raw_args);
    run_cmd(c, timeout)
}

/// Value for a netsh `key="value"` argument: embedded quotes can't be escaped
/// for netsh, so they are dropped.
pub fn netsh_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', ""))
}
