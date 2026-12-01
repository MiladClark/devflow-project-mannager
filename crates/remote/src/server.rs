//! Phase 3 — server dashboard (Linux): metrics, systemd services, processes,
//! journald logs. Every probe is ONE POSIX `sh` script fed on stdin
//! (`sh -s`), so the login shell (bash, zsh, fish…) never parses it and no
//! user input is interpolated except through [`shell_quote`] after strict
//! validation. Parsers are pure and unit-tested against real output.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::types::{DiskUsage, HostMetrics, RemoteLogLine, RemoteProcess, RemoteService, RemoteServiceState};
use crate::validate::shell_quote;

pub(crate) const SCRIPT_TIMEOUT: Duration = Duration::from_secs(20);

// ---------------------------------------------------------------- sections

/// Split script output into `@@name` sections (text before the first marker —
/// e.g. a noisy shell rc file — is ignored).
pub(crate) fn sections(out: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut cur: Option<String> = None;
    for line in out.lines() {
        if let Some(name) = line.strip_prefix("@@") {
            let name = name.trim().to_string();
            map.entry(name.clone()).or_default();
            cur = Some(name);
            continue;
        }
        if let Some(c) = &cur {
            let s = map.get_mut(c).expect("section exists");
            s.push_str(line);
            s.push('\n');
        }
    }
    map
}

/// Common failure detection for dashboard scripts.
pub(crate) fn check_platform(out: &str, stderr: &str, secs: &HashMap<String, String>) -> Result<(), String> {
    if let Some(u) = secs.get("notlinux") {
        let u = u.trim();
        return Err(format!(
            "The server dashboard supports Linux servers only — this host reports \"{}\".",
            if u.is_empty() { "unknown" } else { u }
        ));
    }
    if secs.is_empty() {
        let first = stderr.lines().chain(out.lines()).map(str::trim).find(|l| !l.is_empty()).unwrap_or("no output");
        return Err(format!(
            "This server did not run the POSIX shell script (no `sh`? Windows servers are not supported): {first}"
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------- metrics

const SAMPLE: &str = r#"sample() {
  echo "@@up$1"; cat /proc/uptime
  echo "@@stat$1"; grep '^cpu' /proc/stat
  echo "@@net$1"; cat /proc/net/dev
}"#;

/// The metrics script. `double` takes two samples ~0.5 s apart (first call
/// for a host, or a stale previous sample) so CPU % and rates are real.
pub(crate) fn metrics_script(double: bool) -> String {
    let mut s = String::from(
        "export LC_ALL=C\n\
         if [ \"$(uname -s 2>/dev/null)\" != Linux ] || [ ! -r /proc/stat ]; then echo @@notlinux; uname -sr 2>/dev/null; exit 0; fi\n",
    );
    s.push_str(SAMPLE);
    s.push('\n');
    if double {
        s.push_str("sample 0\nsleep 0.5 2>/dev/null || sleep 1\n");
    }
    s.push_str(
        "sample ''\n\
         echo @@loadavg; cat /proc/loadavg\n\
         echo @@meminfo; cat /proc/meminfo\n\
         echo @@mounts; cut -d' ' -f1-3 /proc/mounts\n\
         echo @@df\n\
         if command -v timeout >/dev/null 2>&1; then T='timeout 5'; else T=''; fi\n\
         $T df -PB1 2>/dev/null || $T df -Pk 2>/dev/null\n\
         echo @@procs; set -- /proc/[0-9]*; echo $#\n\
         echo @@end\n",
    );
    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct CpuTimes {
    pub total: u64,
    pub idle: u64,
}

/// `grep ^cpu /proc/stat` → aggregate times + number of `cpuN` lines.
pub(crate) fn parse_cpu(stat: &str) -> Option<(CpuTimes, u32)> {
    let mut agg = None;
    let mut cores = 0u32;
    for line in stat.lines() {
        let mut it = line.split_whitespace();
        let Some(label) = it.next() else { continue };
        if label == "cpu" {
            // user nice system idle iowait irq softirq steal (guest* are already in user/nice)
            let v: Vec<u64> = it.take(8).map(|x| x.parse().unwrap_or(0)).collect();
            let get = |i: usize| v.get(i).copied().unwrap_or(0);
            agg = Some(CpuTimes { total: v.iter().sum(), idle: get(3) + get(4) });
        } else if label.strip_prefix("cpu").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            cores += 1;
        }
    }
    agg.map(|a| (a, cores.max(1)))
}

pub(crate) fn cpu_percent(prev: CpuTimes, cur: CpuTimes) -> f64 {
    let dt = cur.total.saturating_sub(prev.total);
    if dt == 0 || cur.total < prev.total {
        return 0.0;
    }
    let di = cur.idle.saturating_sub(prev.idle).min(dt);
    round1(100.0 * (dt - di) as f64 / dt as f64)
}

/// `/proc/net/dev` → (rx bytes, tx bytes) summed over non-loopback interfaces.
pub(crate) fn parse_net_dev(text: &str) -> (u64, u64) {
    let (mut rx, mut tx) = (0u64, 0u64);
    for line in text.lines() {
        let Some((iface, rest)) = line.split_once(':') else { continue };
        let iface = iface.trim();
        if iface == "lo" || iface.contains('|') {
            continue;
        }
        let f: Vec<u64> = rest.split_whitespace().map(|x| x.parse().unwrap_or(0)).collect();
        if f.len() >= 9 {
            rx = rx.saturating_add(f[0]);
            tx = tx.saturating_add(f[8]);
        }
    }
    (rx, tx)
}

/// `/proc/uptime` → seconds since boot (fractional).
pub(crate) fn parse_uptime(text: &str) -> Option<f64> {
    text.split_whitespace().next()?.parse().ok()
}

pub(crate) fn parse_loadavg(text: &str) -> [f64; 3] {
    let v: Vec<f64> = text.split_whitespace().take(3).map(|x| x.parse().unwrap_or(0.0)).collect();
    [v.first().copied().unwrap_or(0.0), v.get(1).copied().unwrap_or(0.0), v.get(2).copied().unwrap_or(0.0)]
}

/// `/proc/meminfo` → bytes per key.
pub(crate) fn parse_meminfo(text: &str) -> HashMap<String, u64> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let mut it = v.split_whitespace();
        let Some(n) = it.next().and_then(|n| n.parse::<u64>().ok()) else { continue };
        let mult = match it.next() {
            Some("kB") | Some("KB") => 1024,
            _ => 1,
        };
        m.insert(k.trim().to_string(), n.saturating_mul(mult));
    }
    m
}

/// (total, used, swap total, swap used) in bytes.
pub(crate) fn memory(m: &HashMap<String, u64>) -> (u64, u64, u64, u64) {
    let g = |k: &str| m.get(k).copied().unwrap_or(0);
    let total = g("MemTotal");
    let available = match m.get("MemAvailable") {
        Some(a) => *a,
        None => g("MemFree") + g("Buffers") + g("Cached") + g("SReclaimable"),
    };
    let swap_total = g("SwapTotal");
    (total, total.saturating_sub(available), swap_total, swap_total.saturating_sub(g("SwapFree")))
}

/// Decode the octal escapes the kernel uses in `/proc/mounts` (`\040` = space).
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = (b[i + 1] - b'0') as u32 * 64 + (b[i + 2] - b'0') as u32 * 8 + (b[i + 3] - b'0') as u32;
            out.push(v as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `cut -d' ' -f1-3 /proc/mounts` → mount point → fs type (later mounts win).
pub(crate) fn parse_mounts(text: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(_dev), Some(mp), Some(fs)) = (it.next(), it.next(), it.next()) else { continue };
        m.insert(unescape_mount(mp), fs.to_string());
    }
    m
}

const PSEUDO_FS: &[&str] = &[
    "tmpfs", "devtmpfs", "devfs", "proc", "sysfs", "cgroup", "cgroup2", "squashfs", "ramfs", "rootfs", "autofs",
    "mqueue", "hugetlbfs", "debugfs", "tracefs", "securityfs", "pstore", "bpf", "configfs", "fusectl", "binfmt_misc",
    "nsfs", "rpc_pipefs", "efivarfs", "devpts", "selinuxfs", "nfsd", "shm", "none", "iso9660", "udf",
    "fuse.lxcfs", "fuse.gvfsd-fuse", "fuse.portal", "fuse.snapfuse", "fuse.rawBridge", "fuse.kio-fuse",
];

fn real_mount(mount: &str, fs: Option<&str>, device: &str) -> bool {
    // kernel/runtime trees and file bind-mounts (/etc/hosts in containers)
    for p in ["/proc", "/sys", "/dev", "/run", "/snap"] {
        if mount == p || mount.strip_prefix(p).is_some_and(|r| r.starts_with('/')) {
            return false;
        }
    }
    if mount.starts_with("/etc/") {
        return false;
    }
    match fs {
        Some(fs) if PSEUDO_FS.contains(&fs) => false,
        // container layers: only the root of a container counts
        Some("overlay") | Some("aufs") => mount == "/",
        Some(_) => true,
        None => device.starts_with('/'),
    }
}

/// Byte multiplier from the df header (`1-blocks`, `1024-blocks`, `1K-blocks`, `1B-blocks`).
fn df_block_size(header: &str) -> u64 {
    for tok in header.split_whitespace() {
        if let Some(n) = tok.strip_suffix("-blocks") {
            let (digits, unit) = n.split_at(n.find(|c: char| !c.is_ascii_digit()).unwrap_or(n.len()));
            let base: u64 = digits.parse().unwrap_or(1);
            let mult = match unit.trim_end_matches('B') {
                "K" | "k" => 1024,
                "M" => 1024 * 1024,
                _ => 1,
            };
            return base.max(1) * mult;
        }
    }
    1024
}

/// `df -P` output (+ fs types from /proc/mounts) → real filesystems, one per
/// device (the shortest mount path), `/` first.
pub(crate) fn parse_df(df: &str, mounts: &HashMap<String, String>) -> Vec<DiskUsage> {
    let mut lines = df.lines();
    let Some(header) = lines.next() else { return Vec::new() };
    let bs = df_block_size(header);
    let mut by_dev: HashMap<String, DiskUsage> = HashMap::new();
    for line in lines {
        // tokens with byte offsets so a mount path keeps its inner spaces
        let mut toks: Vec<(usize, &str)> = Vec::new();
        let mut pos = 0;
        for t in line.split_whitespace() {
            let at = pos + line[pos..].find(t).unwrap_or(0);
            toks.push((at, t));
            pos = at + t.len();
        }
        let Some(cap) = toks.iter().enumerate().skip(4).find(|(_, (_, t))| t.ends_with('%')).map(|(i, _)| i) else { continue };
        let total: u64 = toks[cap - 3].1.parse().unwrap_or(0);
        let used: u64 = toks[cap - 2].1.parse().unwrap_or(0);
        let device = toks[..cap - 3].iter().map(|(_, t)| *t).collect::<Vec<_>>().join(" ");
        let Some(&(mstart, _)) = toks.get(cap + 1) else { continue };
        let mount = line[mstart..].trim_end().to_string();
        let fs = mounts.get(&mount).map(String::as_str);
        if total == 0 || !real_mount(&mount, fs, &device) {
            continue;
        }
        let d = DiskUsage {
            mount: mount.clone(),
            fs: fs.unwrap_or("").to_string(),
            total_bytes: total.saturating_mul(bs),
            used_bytes: used.saturating_mul(bs),
        };
        match by_dev.get(&device) {
            Some(prev) if prev.mount.len() <= d.mount.len() => {}
            _ => {
                by_dev.insert(device, d);
            }
        }
    }
    let mut v: Vec<DiskUsage> = by_dev.into_values().collect();
    v.sort_by(|a, b| (a.mount != "/", &a.mount).cmp(&(b.mount != "/", &b.mount)));
    v
}

/// One metrics sample (for deltas between calls).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sample {
    pub uptime: f64,
    pub cpu: CpuTimes,
    pub rx: u64,
    pub tx: u64,
}

fn sample_from(secs: &HashMap<String, String>, suffix: &str) -> Option<Sample> {
    let uptime = parse_uptime(secs.get(&format!("up{suffix}"))?)?;
    let (cpu, _) = parse_cpu(secs.get(&format!("stat{suffix}"))?)?;
    let (rx, tx) = parse_net_dev(secs.get(&format!("net{suffix}"))?);
    Some(Sample { uptime, cpu, rx, tx })
}

fn rate(prev: u64, cur: u64, dt: f64) -> f64 {
    if dt <= 0.0 || cur < prev {
        0.0
    } else {
        round1((cur - prev) as f64 / dt)
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// Build `HostMetrics` from script output. `prev` is the previous sample for
/// this host (used when the script took a single sample). Returns the new
/// sample to remember.
pub(crate) fn build_metrics(secs: &HashMap<String, String>, prev: Option<Sample>, ts: u64) -> Result<(HostMetrics, Sample), String> {
    let cur = sample_from(secs, "").ok_or("Could not read /proc on the server (unexpected output).")?;
    let base = sample_from(secs, "0").or(prev.filter(|p| p.uptime < cur.uptime));
    let (cpu_percent, rx_rate, tx_rate) = match base {
        Some(b) => {
            let dt = cur.uptime - b.uptime;
            (cpu_percent(b.cpu, cur.cpu), rate(b.rx, cur.rx, dt), rate(b.tx, cur.tx, dt))
        }
        // no baseline at all: average since boot
        None => (cpu_percent(CpuTimes::default(), cur.cpu), 0.0, 0.0),
    };
    let cores = secs.get("stat").and_then(|s| parse_cpu(s)).map(|(_, c)| c).unwrap_or(1);
    let mem = parse_meminfo(secs.get("meminfo").map(String::as_str).unwrap_or(""));
    let (mem_total, mem_used, swap_total, swap_used) = memory(&mem);
    let mounts = parse_mounts(secs.get("mounts").map(String::as_str).unwrap_or(""));
    let disks = parse_df(secs.get("df").map(String::as_str).unwrap_or(""), &mounts);
    let m = HostMetrics {
        ts,
        cpu_percent,
        cpu_cores: cores,
        load: parse_loadavg(secs.get("loadavg").map(String::as_str).unwrap_or("")),
        mem_total_bytes: mem_total,
        mem_used_bytes: mem_used,
        swap_total_bytes: swap_total,
        swap_used_bytes: swap_used,
        disks,
        uptime_secs: cur.uptime as u64,
        net_rx_rate: rx_rate,
        net_tx_rate: tx_rate,
        process_count: secs.get("procs").and_then(|p| p.trim().parse().ok()).unwrap_or(0),
    };
    Ok((m, cur))
}

/// Per-host previous samples (CPU / network deltas between calls).
static PREV: Mutex<Option<HashMap<String, (Sample, Instant)>>> = Mutex::new(None);
const PREV_MAX_AGE: Duration = Duration::from_secs(120);

pub(crate) fn prev_sample(host_id: &str) -> Option<Sample> {
    let g = PREV.lock();
    g.as_ref()?.get(host_id).filter(|(_, at)| at.elapsed() < PREV_MAX_AGE).map(|(s, _)| *s)
}

pub(crate) fn remember_sample(host_id: &str, s: Sample) {
    PREV.lock().get_or_insert_with(HashMap::new).insert(host_id.to_string(), (s, Instant::now()));
}

pub(crate) fn forget_host(host_id: &str) {
    if let Some(m) = PREV.lock().as_mut() {
        m.remove(host_id);
    }
}

// ---------------------------------------------------------------- services

pub(crate) const SERVICES_SCRIPT: &str = "export LC_ALL=C SYSTEMD_COLORS=0\n\
if [ \"$(uname -s 2>/dev/null)\" != Linux ]; then echo @@notlinux; uname -sr 2>/dev/null; exit 0; fi\n\
if ! command -v systemctl >/dev/null 2>&1 || [ ! -d /run/systemd/system ]; then echo @@nosystemd; exit 0; fi\n\
echo @@units; systemctl list-units --type=service --all --no-legend --plain --no-pager\n\
echo @@files; systemctl list-unit-files --type=service --no-legend --no-pager\n\
echo @@end\n";

pub(crate) const NO_SYSTEMD: &str =
    "systemd is not running on this server — service control needs a systemd-based Linux (Ubuntu, Debian, RHEL, …).";

/// Rest of `line` after skipping `n` whitespace-separated tokens.
fn rest_after(line: &str, n: usize) -> &str {
    let mut s = line.trim_start();
    for _ in 0..n {
        let end = s.find(char::is_whitespace).unwrap_or(s.len());
        s = s[end..].trim_start();
    }
    s.trim_end()
}

pub(crate) fn engine_for(unit: &str) -> Option<&'static str> {
    let n = unit.to_ascii_lowercase();
    if n.starts_with("postgresql") {
        Some("postgres")
    } else if n.starts_with("mariadb") {
        Some("mariadb")
    } else if n.starts_with("mysql") {
        Some("mysql")
    } else if n.starts_with("mongod") {
        Some("mongodb")
    } else if n.starts_with("redis") {
        Some("redis")
    } else {
        None
    }
}

fn enabled_state(s: &str) -> Option<bool> {
    match s {
        "enabled" | "enabled-runtime" => Some(true),
        "disabled" | "masked" | "masked-runtime" => Some(false),
        _ => None, // static, indirect, generated, transient, alias, linked, bad
    }
}

/// `systemctl list-units --plain` + `list-unit-files` → services.
pub(crate) fn parse_services(units: &str, files: &str) -> Vec<RemoteService> {
    let mut file_state: HashMap<&str, &str> = HashMap::new();
    for line in files.lines() {
        let mut it = line.split_whitespace();
        if let (Some(name), Some(state)) = (it.next(), it.next()) {
            file_state.insert(name, state);
        }
    }
    let mut out = Vec::new();
    for line in units.lines() {
        let line = line.trim_start().trim_start_matches(['●', '*', '×']).trim_start();
        let mut it = line.split_whitespace();
        let (Some(name), Some(load), Some(active), Some(sub)) = (it.next(), it.next(), it.next(), it.next()) else { continue };
        if !name.ends_with(".service") || load == "not-found" {
            continue;
        }
        let state = match (active, sub) {
            ("active", "running") => RemoteServiceState::Running,
            ("failed", _) => RemoteServiceState::Failed,
            ("inactive", _) => RemoteServiceState::Stopped,
            _ => RemoteServiceState::Other,
        };
        let template = name.split_once('@').map(|(stem, _)| format!("{stem}@.service"));
        let enabled = file_state
            .get(name)
            .or_else(|| template.as_deref().and_then(|t| file_state.get(t)))
            .and_then(|s| enabled_state(s));
        let enabled = if load == "masked" { Some(false) } else { enabled };
        out.push(RemoteService {
            name: name.to_string(),
            description: rest_after(line, 4).to_string(),
            state,
            sub_state: sub.to_string(),
            enabled,
            engine: engine_for(name),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// Service control script. `unit` MUST come from `validate::unit_name`;
/// `action` from the fixed set.
pub(crate) fn service_action_script(unit: &str, action: &str) -> String {
    debug_assert!(matches!(action, "start" | "stop" | "restart"));
    format!(
        "export LC_ALL=C SYSTEMD_COLORS=0\n\
         command -v systemctl >/dev/null 2>&1 || {{ echo 'systemctl: not found (no systemd)' >&2; exit 127; }}\n\
         unit={}\n\
         if [ \"$(id -u)\" = 0 ]; then systemctl {action} -- \"$unit\"; \
         elif command -v sudo >/dev/null 2>&1; then sudo -n systemctl {action} -- \"$unit\"; \
         else echo 'devflow: sudo is not installed and this user is not root' >&2; exit 126; fi\n",
        shell_quote(unit)
    )
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ActionOutcome {
    Ok,
    NeedsSudo,
    Failed(String),
}

pub(crate) fn classify_action(code: Option<i32>, stderr: &str) -> ActionOutcome {
    if code == Some(0) {
        return ActionOutcome::Ok;
    }
    let e = stderr.to_ascii_lowercase();
    // "must have a tty": sudo's `requiretty` (RHEL/CentOS) — also only from a terminal
    let password_needed = ["a password is required", "a terminal is required", "no tty present", "askpass", "must have a tty"];
    if password_needed.iter().any(|p| e.contains(p)) {
        return ActionOutcome::NeedsSudo;
    }
    let msg = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("See \"systemctl status") && !l.starts_with("See 'systemctl status"))
        .collect::<Vec<_>>()
        .join(" ");
    let msg = msg.trim_start_matches("devflow: ").to_string();
    ActionOutcome::Failed(if msg.is_empty() { format!("systemctl exited with code {}", code.map(|c| c.to_string()).unwrap_or("?".into())) } else { msg })
}

// ---------------------------------------------------------------- processes

pub(crate) const MAX_PROCESSES: usize = 100;

pub(crate) fn processes_script() -> String {
    format!(
        "export LC_ALL=C\n\
         if [ \"$(uname -s 2>/dev/null)\" != Linux ]; then echo @@notlinux; uname -sr 2>/dev/null; exit 0; fi\n\
         out=$(ps -eww -o pid,user:32,pcpu,pmem,rss,args --sort=-pcpu 2>&1) || {{ echo @@nops; printf '%s\\n' \"$out\" | head -n 3; exit 0; }}\n\
         echo @@ps; printf '%s\\n' \"$out\" | head -n {}\n\
         echo @@end\n",
        MAX_PROCESSES + 2
    )
}

pub(crate) const NO_PROCPS: &str =
    "`ps` on this server does not support the needed columns (BusyBox?) — install procps (e.g. `apk add procps`).";

/// `ps -eo pid,user,pcpu,pmem,rss,args` → processes (header skipped, our own
/// `ps` dropped, command capped at 1000 chars).
pub(crate) fn parse_ps(text: &str) -> Vec<RemoteProcess> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(pid), Some(user), Some(cpu), Some(mem), Some(rss)) = (it.next(), it.next(), it.next(), it.next(), it.next()) else { continue };
        let Ok(pid) = pid.parse::<u32>() else { continue }; // header "PID USER …"
        let command = rest_after(line, 5);
        if command.starts_with("ps -eww -o pid,user:32") {
            continue;
        }
        out.push(RemoteProcess {
            pid,
            user: user.to_string(),
            cpu_percent: cpu.parse().unwrap_or(0.0),
            mem_percent: mem.parse().unwrap_or(0.0),
            rss_bytes: rss.parse::<u64>().unwrap_or(0).saturating_mul(1024),
            command: command.chars().take(1000).collect(),
        });
        if out.len() == MAX_PROCESSES {
            break;
        }
    }
    out
}

// ---------------------------------------------------------------- logs

pub(crate) const MAX_LOG_LINES: u32 = 5000;

/// journalctl script. `unit` MUST come from `validate::unit_name`.
pub(crate) fn logs_script(unit: Option<&str>, lines: u32) -> String {
    let u = unit.map(|u| format!(" -u {}", shell_quote(u))).unwrap_or_default();
    format!(
        "export LC_ALL=C SYSTEMD_COLORS=0\n\
         command -v journalctl >/dev/null 2>&1 || {{ echo @@nojournal; exit 0; }}\n\
         v=$(journalctl --version 2>/dev/null | sed -n '1s/^systemd \\([0-9]*\\).*/\\1/p')\n\
         F=''; if [ \"${{v:-0}}\" -ge 236 ] 2>/dev/null; then F='--output-fields=MESSAGE,PRIORITY,_SYSTEMD_UNIT,UNIT,SYSLOG_IDENTIFIER'; fi\n\
         echo @@log\n\
         journalctl -n {lines} --no-pager -o json $F{u}\n"
    )
}

pub(crate) const NO_JOURNAL: &str =
    "journald is not available on this server (journalctl not found) — logs need a systemd-based Linux.";

fn json_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(s.clone()),
        // binary-safe fields arrive as byte arrays
        serde_json::Value::Array(a) => {
            let bytes: Vec<u8> = a.iter().filter_map(|b| b.as_u64().map(|b| b as u8)).collect();
            Some(String::from_utf8_lossy(&bytes).into_owned())
        }
        serde_json::Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// `journalctl -o json` → log lines (unparseable lines skipped).
pub(crate) fn parse_journal(text: &str) -> Vec<RemoteLogLine> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with('{') {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let ts = v.get("__REALTIME_TIMESTAMP").and_then(json_text).and_then(|s| s.parse::<u64>().ok()).map(|us| us / 1000).unwrap_or(0);
        let unit = ["UNIT", "_SYSTEMD_UNIT", "SYSLOG_IDENTIFIER"].iter().find_map(|k| v.get(*k).and_then(json_text)).filter(|s| !s.is_empty());
        let priority = v.get("PRIORITY").and_then(json_text).and_then(|p| p.trim().parse::<u8>().ok());
        let mut text = v.get("MESSAGE").and_then(json_text).unwrap_or_default();
        if text.len() > 16 * 1024 {
            let mut cut = 16 * 1024;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push('…');
        }
        out.push(RemoteLogLine { ts, unit, priority, text });
    }
    out
}

pub(crate) fn journal_permission_problem(stderr: &str) -> bool {
    let e = stderr.to_ascii_lowercase();
    e.contains("insufficient permissions") || e.contains("not seeing messages from other users")
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
