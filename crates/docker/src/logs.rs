//! Container logs: `docker:logs` (tail N) and `docker:followLogs` (live,
//! ref-counted per container, streamed as `docker:containerLog`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use bollard::container::LogOutput;
use bollard::query_parameters::LogsOptions;
use bollard::Docker;
use devflow_core::{emit, now_ms};
use devflow_sys::{LogLine, LogStream};
use futures::StreamExt;
use parking_lot::Mutex;
use regex::Regex;
use tokio::sync::watch;

use crate::client::{docker, friendly, timed, T_QUICK};
use crate::convert::parse_ts_ms;
use crate::validate;

pub const DEFAULT_TAIL: u64 = 200;
pub const MAX_TAIL: u64 = 10_000;
const T_LOGS: Duration = Duration::from_secs(20);
/// Hard cap on what one `docker:logs` call reads (very long lines).
const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;
/// Live lines per container per second before the rest is summarized.
const MAX_LINES_PER_SEC: u32 = 1000;

// ---------------------------------------------------------------------------
// parsing (unit-tested)

fn strip_ansi(s: &str) -> std::borrow::Cow<'_, str> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("static regex")
    });
    if s.contains('\x1b') {
        RE.replace_all(s, "")
    } else {
        std::borrow::Cow::Borrowed(s)
    }
}

/// Split one `timestamps=true` log chunk into lines. Each line normally
/// starts with an RFC 3339 timestamp + space (Docker writes one frame per
/// log entry); lines without one inherit the previous timestamp.
pub fn parse_chunk(stream: LogStream, bytes: &[u8], last_ts: &mut u64) -> Vec<LogLine> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    let mut pieces: Vec<&str> = text.split('\n').collect();
    if pieces.last().is_some_and(|l| l.is_empty()) {
        pieces.pop(); // trailing newline
    }
    for raw in pieces {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let (ts, body) = match raw.split_once(' ') {
            Some((head, rest)) if head.len() >= 20 && head.as_bytes()[4] == b'-' => match parse_ts_ms(head) {
                Some(t) => (t, rest),
                None => (*last_ts, raw),
            },
            _ => match parse_ts_ms(raw) {
                Some(t) => (t, ""), // timestamp of an empty line
                None => (*last_ts, raw),
            },
        };
        *last_ts = ts;
        out.push(LogLine { ts, stream, text: strip_ansi(body).into_owned() });
    }
    out
}

fn output_parts(o: &LogOutput) -> (LogStream, &[u8]) {
    match o {
        LogOutput::StdErr { message } => (LogStream::Err, message),
        LogOutput::StdOut { message } | LogOutput::Console { message } => (LogStream::Out, message),
        LogOutput::StdIn { message } => (LogStream::Out, message),
    }
}

/// `tail` argument → the API's `tail` (clamped; `<= 0` / missing → default).
pub fn tail_arg(tail: Option<f64>) -> u64 {
    match tail {
        Some(t) if t.is_finite() && t >= 1.0 => (t as u64).min(MAX_TAIL),
        _ => DEFAULT_TAIL,
    }
}

// ---------------------------------------------------------------------------
// tail

pub async fn tail(id: &str, tail: Option<f64>) -> Result<Vec<LogLine>, String> {
    let id = validate::container_ref(id)?;
    let n = tail_arg(tail);
    let d = docker().await?;
    let opts = LogsOptions {
        follow: false,
        stdout: true,
        stderr: true,
        timestamps: true,
        tail: n.to_string(),
        ..Default::default()
    };
    let mut stream = d.logs(&id, Some(opts));
    let mut lines: Vec<LogLine> = Vec::new();
    let mut last_ts = 0u64;
    let mut bytes = 0usize;
    let read = async {
        while let Some(item) = stream.next().await {
            let o = item?;
            let (s, b) = output_parts(&o);
            bytes += b.len();
            lines.extend(parse_chunk(s, b, &mut last_ts));
            if bytes > MAX_LOG_BYTES {
                break;
            }
        }
        Ok::<(), bollard::errors::Error>(())
    };
    timed(T_LOGS, read).await?;
    // lines without a timestamp before the first stamped one
    let first = lines.iter().map(|l| l.ts).find(|t| *t > 0).unwrap_or_else(now_ms);
    for l in lines.iter_mut().take_while(|l| l.ts == 0) {
        l.ts = first;
    }
    let n = n as usize;
    if lines.len() > n {
        lines.drain(..lines.len() - n);
    }
    Ok(lines)
}

// ---------------------------------------------------------------------------
// follow

struct Follow {
    refs: usize,
    gen: u64,
    stop: watch::Sender<bool>,
}

static FOLLOWS: LazyLock<Mutex<HashMap<String, Follow>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static GEN: AtomicU64 = AtomicU64::new(1);

fn sys_line(text: &str) -> LogLine {
    LogLine { ts: now_ms(), stream: LogStream::Sys, text: text.to_string() }
}

/// Number of live follow streams (tests).
#[cfg(test)]
pub fn active_follows() -> usize {
    FOLLOWS.lock().len()
}

/// `docker:followLogs(id, on)` — ref-counted per container id.
pub async fn follow(id: &str, on: bool) -> Result<(), String> {
    let id = validate::container_ref(id)?;
    if !on {
        let mut f = FOLLOWS.lock();
        if let Some(e) = f.get_mut(&id) {
            e.refs = e.refs.saturating_sub(1);
            if e.refs == 0 {
                if let Some(e) = f.remove(&id) {
                    let _ = e.stop.send(true);
                }
            }
        }
        return Ok(());
    }
    if crate::shutting_down() {
        return Err("DevFlow is quitting".to_string());
    }
    // Count the reference BEFORE the first await: an `off` arriving while the
    // container is being checked (quick view switches, React effects that
    // mount / unmount / mount) must find it, or the stream would leak with a
    // count nobody can bring back to zero.
    let (gen, rx) = {
        let mut f = FOLLOWS.lock();
        if let Some(e) = f.get_mut(&id) {
            e.refs += 1;
            return Ok(());
        }
        let gen = GEN.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(false);
        f.insert(id.clone(), Follow { refs: 1, gen, stop: tx });
        (gen, rx)
    };
    // surface "No such container" / engine-down errors to the caller
    let checked = async {
        let d = docker().await?;
        timed(T_QUICK, d.inspect_container(&id, None)).await?;
        Ok::<_, String>(d)
    }
    .await;
    let d = match checked {
        Ok(d) => d,
        Err(e) => {
            let mut f = FOLLOWS.lock();
            if f.get(&id).is_some_and(|x| x.gen == gen) {
                f.remove(&id);
            }
            return Err(e);
        }
    };
    // every reference was released (or everything stopped) while we checked
    if *rx.borrow() || !FOLLOWS.lock().get(&id).is_some_and(|x| x.gen == gen) {
        return Ok(());
    }
    tokio::spawn(run_follow(d, id, gen, rx));
    Ok(())
}

/// Stop every live stream (shutdown).
pub fn stop_all() {
    let all: Vec<Follow> = FOLLOWS.lock().drain().map(|(_, f)| f).collect();
    for f in all {
        let _ = f.stop.send(true);
    }
}

/// Per-second line budget so a log flood can't swamp the IPC channel.
struct Budget {
    window: Instant,
    sent: u32,
    dropped: u64,
}

impl Budget {
    fn new() -> Self {
        Self { window: Instant::now(), sent: 0, dropped: 0 }
    }
    /// `(allowed, lines dropped in the previous window to report)`
    fn take(&mut self, now: Instant) -> (bool, u64) {
        let mut report = 0;
        if now.duration_since(self.window) >= Duration::from_secs(1) {
            report = std::mem::take(&mut self.dropped);
            self.window = now;
            self.sent = 0;
        }
        if self.sent < MAX_LINES_PER_SEC {
            self.sent += 1;
            (true, report)
        } else {
            self.dropped += 1;
            (false, report)
        }
    }
}

async fn run_follow(d: Docker, id: String, gen: u64, mut stop: watch::Receiver<bool>) {
    let opts = LogsOptions {
        follow: true,
        stdout: true,
        stderr: true,
        timestamps: true,
        tail: "0".to_string(),
        ..Default::default()
    };
    let mut stream = d.logs(&id, Some(opts));
    let mut last_ts = now_ms();
    let mut budget = Budget::new();
    let end: Option<String> = loop {
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break None;
                }
            }
            item = stream.next() => match item {
                Some(Ok(o)) => {
                    let (s, b) = output_parts(&o);
                    for line in parse_chunk(s, b, &mut last_ts) {
                        let (ok, dropped) = budget.take(Instant::now());
                        if dropped > 0 {
                            emit!("docker:containerLog", id, sys_line(&format!("… {dropped} lines skipped (output too fast)")));
                        }
                        if ok {
                            emit!("docker:containerLog", id, line);
                        }
                    }
                }
                Some(Err(e)) => break Some(format!("Log stream error: {}", friendly(&e))),
                None => break Some("Log stream ended (container stopped)".to_string()),
            }
        }
    };
    if budget.dropped > 0 {
        emit!("docker:containerLog", id, sys_line(&format!("… {} lines skipped (output too fast)", budget.dropped)));
    }
    if let Some(msg) = end {
        emit!("docker:containerLog", id, sys_line(&msg));
    }
    let mut f = FOLLOWS.lock();
    if f.get(&id).is_some_and(|e| e.gen == gen) {
        f.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_parsing() {
        let mut last = 0;
        let lines = parse_chunk(
            LogStream::Out,
            b"2026-11-30T21:14:05.123456789Z Ready to accept connections tcp\n",
            &mut last,
        );
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].ts, lines[0].text.as_str()), (1_796_073_245_123, "Ready to accept connections tcp"));
        assert_eq!(last, 1_796_073_245_123);

        // several entries in one chunk, CRLF, ANSI colours, an empty line, invalid UTF-8
        let raw = b"2026-11-30T21:14:06Z \x1b[32mINFO\x1b[0m started\r\n2026-11-30T21:14:07.5Z \n2026-11-30T21:14:08Z bad \xff byte\n";
        let lines = parse_chunk(LogStream::Err, raw, &mut last);
        let got: Vec<(u64, &str)> = lines.iter().map(|l| (l.ts, l.text.as_str())).collect();
        assert_eq!(
            got,
            vec![(1_796_073_246_000, "INFO started"), (1_796_073_247_500, ""), (1_796_073_248_000, "bad \u{FFFD} byte")]
        );
        assert!(lines.iter().all(|l| l.stream == LogStream::Err));

        // a continuation without a timestamp inherits the previous one
        let lines = parse_chunk(LogStream::Out, b"  at frame (x.js:1:2)\n", &mut last);
        assert_eq!((lines[0].ts, lines[0].text.as_str()), (1_796_073_248_000, "  at frame (x.js:1:2)"));
        // a line that merely starts with a date-like word is not a timestamp
        let lines = parse_chunk(LogStream::Out, b"2026-11-30 is a date\n", &mut last);
        assert_eq!(lines[0].text, "2026-11-30 is a date");
        // timestamp with an empty message and no trailing space
        let lines = parse_chunk(LogStream::Out, b"2026-11-30T21:14:09Z\n", &mut last);
        assert_eq!((lines[0].ts, lines[0].text.as_str()), (1_796_073_249_000, ""));
        assert!(parse_chunk(LogStream::Out, b"", &mut last).is_empty());

        // JSON wire shape of a LogLine
        let v = serde_json::to_value(&lines[0]).unwrap();
        assert_eq!(v, serde_json::json!({ "ts": 1_796_073_249_000u64, "stream": "out", "text": "" }));
    }

    #[test]
    fn tail_clamping() {
        assert_eq!(tail_arg(None), DEFAULT_TAIL);
        assert_eq!(tail_arg(Some(0.0)), DEFAULT_TAIL);
        assert_eq!(tail_arg(Some(-5.0)), DEFAULT_TAIL);
        assert_eq!(tail_arg(Some(f64::NAN)), DEFAULT_TAIL);
        assert_eq!(tail_arg(Some(50.7)), 50);
        assert_eq!(tail_arg(Some(1e12)), MAX_TAIL);
    }

    #[test]
    fn flood_budget() {
        let t0 = Instant::now();
        let mut b = Budget::new();
        b.window = t0;
        for _ in 0..MAX_LINES_PER_SEC {
            assert_eq!(b.take(t0), (true, 0));
        }
        assert_eq!(b.take(t0), (false, 0));
        assert_eq!(b.take(t0 + Duration::from_millis(500)), (false, 0));
        // next window: allowed again and reports what was dropped
        assert_eq!(b.take(t0 + Duration::from_millis(1001)), (true, 2));
        assert_eq!(b.dropped, 0);
    }
}
