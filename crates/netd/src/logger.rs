//! Tiny file logger: `%ProgramData%\DevFlow\netd\netd.log`, rotated to
//! `netd.log.1` at ~1 MB. Optionally mirrors to stderr (`run` mode).

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use parking_lot::Mutex;

pub const MAX_LOG_BYTES: u64 = 1024 * 1024;

struct Sink {
    file: Option<File>,
    size: u64,
}

pub struct FileLogger {
    path: PathBuf,
    stderr: bool,
    sink: Mutex<Sink>,
}

impl FileLogger {
    fn open(path: &PathBuf) -> (Option<File>, u64) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match OpenOptions::new().create(true).append(true).open(path) {
            Ok(f) => {
                let size = f.metadata().map(|m| m.len()).unwrap_or(0);
                (Some(f), size)
            }
            Err(_) => (None, 0),
        }
    }

    fn rotate(&self, sink: &mut Sink) {
        sink.file = None;
        let old = self.path.with_extension("log.1");
        let _ = std::fs::remove_file(&old);
        let _ = std::fs::rename(&self.path, &old);
        let (f, size) = Self::open(&self.path);
        sink.file = f;
        sink.size = size;
    }
}

impl log::Log for FileLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::max_level()
    }

    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!(
            "{} {:<5} [{}] {}\r\n",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"),
            r.level(),
            r.target().trim_start_matches("devflow_netd::"),
            r.args()
        );
        if self.stderr {
            eprint!("{line}");
        }
        let mut s = self.sink.lock();
        if s.size + line.len() as u64 > MAX_LOG_BYTES {
            self.rotate(&mut s);
        }
        if let Some(f) = s.file.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                s.size += line.len() as u64;
            }
        }
    }

    fn flush(&self) {
        if let Some(f) = self.sink.lock().file.as_mut() {
            let _ = f.flush();
        }
    }
}

/// Install the logger once (later calls are ignored).
pub fn init(stderr: bool) {
    let path = crate::paths::log_path();
    let (file, size) = FileLogger::open(&path);
    let logger = FileLogger { path, stderr, sink: Mutex::new(Sink { file, size }) };
    // Leaked once for the process lifetime (`set_logger` needs `&'static`).
    if log::set_logger(Box::leak(Box::new(logger))).is_ok() {
        let level = match std::env::var("DEVFLOW_NETD_LOG").ok().as_deref() {
            Some("trace") => log::LevelFilter::Trace,
            Some("debug") => log::LevelFilter::Debug,
            Some("warn") => log::LevelFilter::Warn,
            _ => log::LevelFilter::Info,
        };
        log::set_max_level(level);
    }
}
