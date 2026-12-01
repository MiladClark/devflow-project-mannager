//! System and process-tree statistics (port of `electron/lib/stats.ts`).
//!
//! The TS version shelled out to `Get-CimInstance Win32_Process` (≈1 s of
//! PowerShell per call). Here the same numbers come straight from the kernel:
//! the process table (`ProcessId`, `ParentProcessId`, `WorkingSetSize`,
//! `UserModeTime`, `KernelModeTime` — the data WMI's `Win32_Process` reads)
//! is one `NtQuerySystemInformation(SystemProcessInformation)` call taking a
//! few milliseconds, so [`get_process_tree_stats`] is cheap enough for the
//! 2.5 s stats poller. System CPU/memory/uptime use `GetSystemTimes`,
//! `GlobalMemoryStatusEx` and `GetTickCount64` (what Node's `os` module uses).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::OnceLock;

use parking_lot::Mutex;
use serde::Serialize;

use crate::types::{ProjectStats, SystemStats};

/// One row of the process table (`Win32_Process` subset). Times are in
/// 100 ns units, like WMI's `UserModeTime` / `KernelModeTime`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcInfo {
    pub pid: u32,
    pub parent_pid: u32,
    /// Image name, e.g. `node.exe` (`System` for PID 4, `System Idle Process`
    /// for PID 0) — the same name `tasklist` prints.
    pub name: String,
    /// Working set, bytes.
    pub working_set_size: u64,
    /// User-mode CPU time, 100 ns units.
    pub user_time: u64,
    /// Kernel-mode CPU time, 100 ns units.
    pub kernel_time: u64,
}

impl ProcInfo {
    /// `UserModeTime + KernelModeTime` (100 ns units).
    pub fn cpu_time(&self) -> u64 {
        self.user_time.saturating_add(self.kernel_time)
    }
}

/// Snapshot of every process on the machine (`queryProcesses()`). Empty on
/// failure. Synchronous and fast (single syscall, no child process).
pub fn query_processes() -> Vec<ProcInfo> {
    #[cfg(windows)]
    {
        win::process_snapshot()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Full command line of a process (`Win32_Process.CommandLine`), read with
/// `NtQueryInformationProcess(ProcessCommandLineInformation)`. `None` when the
/// process is gone or not accessible (protected / other users' elevated
/// processes — WMI returns null for those too). ~tens of µs per call.
pub fn process_command_line(pid: u32) -> Option<String> {
    #[cfg(windows)]
    {
        win::command_line(pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

/// `pid → image name` for every running process (from [`query_processes`]).
pub fn process_names() -> HashMap<u32, String> {
    query_processes().into_iter().map(|p| (p.pid, p.name)).collect()
}

/// Number of logical processors (`os.cpus().length || 1`).
pub fn cpu_count() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

// ---------------------------------------------------------------- system stats

fn prev_cpu() -> &'static Mutex<(u64, u64)> {
    static P: OnceLock<Mutex<(u64, u64)>> = OnceLock::new();
    P.get_or_init(|| Mutex::new((0, 0)))
}

/// `getSystemStats()` — CPU % since the previous call (the first call returns
/// the average since boot, as in TS), physical memory used/total in bytes and
/// uptime in whole seconds.
pub fn get_system_stats() -> SystemStats {
    let (idle, total) = cpu_times();
    let cpu = {
        let mut prev = prev_cpu().lock();
        let d_idle = idle.wrapping_sub(prev.0) as f64;
        let d_total = total.wrapping_sub(prev.1) as f64;
        *prev = (idle, total);
        if d_total > 0.0 {
            (100.0 * (1.0 - d_idle / d_total)).clamp(0.0, 100.0)
        } else {
            0.0
        }
    };
    let (mem_total, mem_free) = memory();
    SystemStats { cpu, mem_used: mem_total.saturating_sub(mem_free), mem_total, uptime: uptime_secs() }
}

/// (idle, total) CPU time across all processors, 100 ns units.
fn cpu_times() -> (u64, u64) {
    #[cfg(windows)]
    {
        win::cpu_times()
    }
    #[cfg(not(windows))]
    {
        (0, 0)
    }
}

/// (total, available) physical memory in bytes.
fn memory() -> (u64, u64) {
    #[cfg(windows)]
    {
        win::memory()
    }
    #[cfg(not(windows))]
    {
        (0, 0)
    }
}

fn uptime_secs() -> u64 {
    #[cfg(windows)]
    {
        win::uptime_ms() / 1000
    }
    #[cfg(not(windows))]
    {
        0
    }
}

// ---------------------------------------------------------------- process trees

struct ProcIndex<'a> {
    by_pid: HashMap<u32, &'a ProcInfo>,
    by_parent: HashMap<u32, Vec<&'a ProcInfo>>,
}

impl<'a> ProcIndex<'a> {
    fn new(procs: &'a [ProcInfo]) -> Self {
        let mut by_pid = HashMap::with_capacity(procs.len());
        let mut by_parent: HashMap<u32, Vec<&ProcInfo>> = HashMap::new();
        for p in procs {
            by_pid.insert(p.pid, p);
            by_parent.entry(p.parent_pid).or_default().push(p);
        }
        Self { by_pid, by_parent }
    }

    /// `collectTree` — the root (if alive) and all its descendants, BFS order.
    fn tree(&self, root: u32) -> Vec<&'a ProcInfo> {
        let mut out = Vec::new();
        let mut queue = VecDeque::from([root]);
        let mut seen = HashSet::new();
        while let Some(pid) = queue.pop_front() {
            if !seen.insert(pid) {
                continue;
            }
            if let Some(info) = self.by_pid.get(&pid) {
                out.push(*info);
            }
            if let Some(children) = self.by_parent.get(&pid) {
                queue.extend(children.iter().map(|c| c.pid));
            }
        }
        out
    }
}

/// PIDs in the process tree rooted at `root` (root included even if it has
/// exited), computed from an existing snapshot.
pub fn tree_pids(procs: &[ProcInfo], root: u32) -> HashSet<u32> {
    let mut set: HashSet<u32> = ProcIndex::new(procs).tree(root).into_iter().map(|p| p.pid).collect();
    set.insert(root);
    set
}

/// Pure core of [`find_owning_roots`] over a given snapshot.
pub fn find_owning_roots_in(procs: &[ProcInfo], pids: &[u32], root_pids: &[u32]) -> HashMap<u32, u32> {
    let mut out = HashMap::new();
    if pids.is_empty() || root_pids.is_empty() {
        return out;
    }
    let index = ProcIndex::new(procs);
    for &root in root_pids {
        let mut members: HashSet<u32> = index.tree(root).into_iter().map(|p| p.pid).collect();
        members.insert(root);
        for &pid in pids {
            if !out.contains_key(&pid) && members.contains(&pid) {
                out.insert(pid, root);
            }
        }
    }
    out
}

/// `findOwningRoots(pids, rootPids)` — maps each PID in `pids` to the first
/// root PID (from `root_pids`) whose process tree contains it. Dev servers
/// spawn via a shell, so the listener PID is a descendant of the tracked PID.
pub async fn find_owning_roots(pids: &[u32], root_pids: &[u32]) -> HashMap<u32, u32> {
    if pids.is_empty() || root_pids.is_empty() {
        return HashMap::new();
    }
    find_owning_roots_in(&query_processes(), pids, root_pids)
}

/// Previous CPU-time sample for [`get_process_tree_stats`].
#[derive(Debug, Default)]
pub struct TreeSampler {
    prev_cpu_times: HashMap<u32, u64>,
    prev_sample_at: u64,
}

impl TreeSampler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Forget the previous sample.
    pub fn reset(&mut self) {
        self.prev_cpu_times.clear();
        self.prev_sample_at = 0;
    }

    /// Per-root stats from a snapshot taken at `now_ms`: memory = sum of the
    /// tree's working sets; CPU = CPU-time delta since the previous sample as
    /// a % of total capacity across `cores` (0 on the first sample).
    pub fn sample(&mut self, procs: &[ProcInfo], root_pids: &[u32], now_ms: u64, cores: usize) -> HashMap<u32, ProjectStats> {
        let mut out = HashMap::new();
        if root_pids.is_empty() {
            self.reset();
            return out;
        }
        let index = ProcIndex::new(procs);
        let elapsed_ms = if self.prev_sample_at > 0 { now_ms.saturating_sub(self.prev_sample_at) } else { 0 };
        let cores = cores.max(1) as f64;
        let mut next = HashMap::new();
        for &root in root_pids {
            let mut mem: u64 = 0;
            let mut delta_100ns: u64 = 0;
            for p in index.tree(root) {
                mem = mem.saturating_add(p.working_set_size);
                let t = p.cpu_time();
                next.insert(p.pid, t);
                if let Some(&prev) = self.prev_cpu_times.get(&p.pid) {
                    if t >= prev {
                        delta_100ns += t - prev;
                    }
                }
            }
            // 100 ns units → ms: /10000; % of total capacity across all cores
            let cpu = if elapsed_ms > 0 {
                (delta_100ns as f64 / 10_000.0 / (elapsed_ms as f64 * cores) * 100.0).min(100.0)
            } else {
                0.0
            };
            out.insert(root, ProjectStats { cpu, mem });
        }
        self.prev_cpu_times = next;
        self.prev_sample_at = now_ms;
        out
    }
}

fn tree_sampler() -> &'static Mutex<TreeSampler> {
    static S: OnceLock<Mutex<TreeSampler>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(TreeSampler::new()))
}

/// `getProcessTreeStats(rootPids)` — per-root-PID CPU % (of all cores) and
/// memory bytes for each whole process tree. CPU is measured against the
/// previous call (process-global state, like the TS module); the first call
/// reports 0 %. An empty `root_pids` resets that state.
pub async fn get_process_tree_stats(root_pids: &[u32]) -> HashMap<u32, ProjectStats> {
    if root_pids.is_empty() {
        tree_sampler().lock().reset();
        return HashMap::new();
    }
    let procs = query_processes();
    let now = devflow_core::now_ms();
    tree_sampler().lock().sample(&procs, root_pids, now, cpu_count())
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows::Win32::System::SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows::Win32::System::Threading::{GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    use super::ProcInfo;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    /// Leading part of `SYSTEM_PROCESS_INFORMATION` (winternl/phnt layout).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SystemProcessInformation {
        next_entry_offset: u32,
        number_of_threads: u32,
        working_set_private_size: i64,
        hard_fault_count: u32,
        number_of_threads_high_watermark: u32,
        cycle_time: u64,
        create_time: i64,
        user_time: i64,
        kernel_time: i64,
        image_name: UnicodeString,
        base_priority: i32,
        unique_process_id: usize,
        inherited_from_unique_process_id: usize,
        handle_count: u32,
        session_id: u32,
        unique_process_key: usize,
        peak_virtual_size: usize,
        virtual_size: usize,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
    }

    const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
    const PROCESS_COMMAND_LINE_INFORMATION_CLASS: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;
    const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023_u32 as i32;

    #[link(name = "ntdll", kind = "raw-dylib")]
    extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
        fn NtQueryInformationProcess(
            process: *mut c_void,
            class: u32,
            info: *mut c_void,
            len: u32,
            ret_len: *mut u32,
        ) -> i32;
    }

    struct OwnedHandle(HANDLE);

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: the handle came from OpenProcess and is closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    pub(super) fn command_line(pid: u32) -> Option<String> {
        if pid == 0 || pid == 4 {
            return None;
        }
        // SAFETY: plain Win32 call; the handle is wrapped for cleanup.
        let handle = OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?);
        let mut cap_bytes: usize = 4096;
        for _ in 0..4 {
            let mut buf: Vec<u64> = vec![0; cap_bytes / 8];
            let len_bytes = buf.len() * 8;
            let mut needed: u32 = 0;
            // SAFETY: valid handle; buffer pointer/length describe memory we own.
            let status = unsafe {
                NtQueryInformationProcess(
                    handle.0 .0,
                    PROCESS_COMMAND_LINE_INFORMATION_CLASS,
                    buf.as_mut_ptr().cast(),
                    len_bytes as u32,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_TOO_SMALL {
                cap_bytes = (needed as usize).max(cap_bytes * 2) + 64;
                continue;
            }
            if status < 0 || len_bytes < size_of::<UnicodeString>() {
                return None;
            }
            // SAFETY: on success the buffer starts with a UNICODE_STRING whose
            // Buffer points into the same allocation.
            let us: UnicodeString = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<UnicodeString>()) };
            if us.buffer.is_null() || us.length == 0 {
                return Some(String::new());
            }
            let chars = unsafe { std::slice::from_raw_parts(us.buffer, us.length as usize / 2) };
            return Some(String::from_utf16_lossy(chars));
        }
        None
    }

    pub(super) fn process_snapshot() -> Vec<ProcInfo> {
        let mut cap_bytes: usize = 512 * 1024;
        for _ in 0..8 {
            // u64 backing store keeps the buffer 8-byte aligned
            let mut buf: Vec<u64> = vec![0; cap_bytes / 8];
            let len_bytes = buf.len() * 8;
            let mut needed: u32 = 0;
            // SAFETY: buffer pointer/length describe a writable allocation we own.
            let status = unsafe {
                NtQuerySystemInformation(
                    SYSTEM_PROCESS_INFORMATION_CLASS,
                    buf.as_mut_ptr().cast(),
                    len_bytes as u32,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH {
                cap_bytes = (needed as usize).max(cap_bytes) + 128 * 1024;
                continue;
            }
            if status < 0 {
                return Vec::new();
            }
            return walk(&buf, len_bytes);
        }
        Vec::new()
    }

    fn walk(buf: &[u64], len_bytes: usize) -> Vec<ProcInfo> {
        let base = buf.as_ptr().cast::<u8>();
        let mut out = Vec::with_capacity(512);
        let mut off = 0usize;
        while off + size_of::<SystemProcessInformation>() <= len_bytes {
            // SAFETY: bounds checked above; the kernel filled this region with
            // SYSTEM_PROCESS_INFORMATION entries chained by NextEntryOffset.
            let spi: SystemProcessInformation =
                unsafe { std::ptr::read_unaligned(base.add(off).cast::<SystemProcessInformation>()) };
            let name = if spi.image_name.buffer.is_null() || spi.image_name.length == 0 {
                // tasklist / WMI call PID 0 "System Idle Process"
                if spi.unique_process_id == 0 { "System Idle Process".to_string() } else { "unknown".to_string() }
            } else {
                // SAFETY: ImageName.Buffer points inside `buf` (filled by the kernel).
                let s = unsafe {
                    std::slice::from_raw_parts(spi.image_name.buffer, spi.image_name.length as usize / 2)
                };
                String::from_utf16_lossy(s)
            };
            out.push(ProcInfo {
                pid: spi.unique_process_id as u32,
                parent_pid: spi.inherited_from_unique_process_id as u32,
                name,
                working_set_size: spi.working_set_size as u64,
                user_time: spi.user_time.max(0) as u64,
                kernel_time: spi.kernel_time.max(0) as u64,
            });
            if spi.next_entry_offset == 0 {
                break;
            }
            off += spi.next_entry_offset as usize;
        }
        out
    }

    fn ft(f: FILETIME) -> u64 {
        ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64
    }

    /// (idle, kernel + user) across all processors; kernel time includes idle.
    pub(super) fn cpu_times() -> (u64, u64) {
        let (mut idle, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
        // SAFETY: valid out-pointers to stack FILETIMEs.
        if unsafe { GetSystemTimes(Some(&mut idle as *mut _), Some(&mut kernel as *mut _), Some(&mut user as *mut _)) }
            .is_err()
        {
            return (0, 0);
        }
        (ft(idle), ft(kernel).wrapping_add(ft(user)))
    }

    pub(super) fn memory() -> (u64, u64) {
        let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        // SAFETY: dwLength set, valid out-pointer.
        if unsafe { GlobalMemoryStatusEx(&mut m) }.is_err() {
            return (0, 0);
        }
        (m.ullTotalPhys, m.ullAvailPhys)
    }

    pub(super) fn uptime_ms() -> u64 {
        // SAFETY: no arguments.
        unsafe { GetTickCount64() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(pid: u32, parent: u32, ws: u64, t: u64) -> ProcInfo {
        ProcInfo { pid, parent_pid: parent, name: format!("p{pid}.exe"), working_set_size: ws, user_time: t, kernel_time: 0 }
    }

    #[test]
    fn owning_roots() {
        let procs = vec![p(0, 0, 0, 0), p(1, 0, 10, 0), p(10, 1, 10, 0), p(11, 10, 10, 0), p(20, 0, 5, 0), p(21, 20, 5, 0)];
        let m = find_owning_roots_in(&procs, &[11, 21, 99, 10], &[10, 20]);
        assert_eq!(m.get(&11), Some(&10));
        assert_eq!(m.get(&10), Some(&10));
        assert_eq!(m.get(&21), Some(&20));
        assert_eq!(m.get(&99), None);
        // exited root still owns itself
        let m = find_owning_roots_in(&procs, &[77], &[77]);
        assert_eq!(m.get(&77), Some(&77));
        assert!(find_owning_roots_in(&procs, &[], &[1]).is_empty());
        assert_eq!(tree_pids(&procs, 1), HashSet::from([1, 10, 11]));
    }

    #[test]
    fn tree_sampler_math() {
        let mut s = TreeSampler::new();
        let first = s.sample(&[p(1, 0, 100, 0), p(2, 1, 50, 0)], &[1], 1_000, 4);
        assert_eq!(first[&1], ProjectStats { cpu: 0.0, mem: 150 });
        // 1000 ms elapsed, 4 cores, tree used 2000 ms CPU (2e7 * 100ns) → 50 %
        let second = s.sample(&[p(1, 0, 100, 10_000_000), p(2, 1, 50, 10_000_000)], &[1], 2_000, 4);
        assert!((second[&1].cpu - 50.0).abs() < 1e-9);
        let capped = s.sample(&[p(1, 0, 100, 1_000_000_000)], &[1], 2_100, 1);
        assert_eq!(capped[&1].cpu, 100.0);
        assert!(s.sample(&[], &[], 3_000, 1).is_empty());
        assert_eq!(s.prev_sample_at, 0);
    }

    #[cfg(windows)]
    #[test]
    fn live_snapshot_and_system_stats() {
        let procs = query_processes();
        assert!(procs.len() > 10, "process table should not be empty");
        let me = std::process::id();
        let row = procs.iter().find(|p| p.pid == me).expect("own process in snapshot");
        assert!(row.working_set_size > 0);
        assert!(row.name.to_lowercase().ends_with(".exe"));
        assert!(procs.iter().any(|p| p.pid == 4 && p.name == "System"));
        let cmd = process_command_line(me).expect("own command line");
        assert!(cmd.to_lowercase().contains("devflow_sys"), "{cmd}");
        assert_eq!(process_command_line(4), None);
        let s = get_system_stats();
        assert!(s.mem_total > 0 && s.mem_used > 0 && s.mem_used <= s.mem_total);
        assert!(s.uptime > 0);
        assert!((0.0..=100.0).contains(&s.cpu));
    }
}
