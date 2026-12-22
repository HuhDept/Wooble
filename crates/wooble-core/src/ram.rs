//! Throttled private memory monitor powered by `sysinfo` + OS working-set trimming.
//!
//! Private (committed) bytes are what the process really holds. The working set also shrinks when
//! Windows merely pages memory out, so it would make the RAM budget meaningless.

use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, get_current_pid};

/// Minimum interval between OS process memory queries so UI frames remain lightweight.
const REFRESH_INTERVAL: Duration = Duration::from_millis(1500);

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn GetProcessHeap() -> *mut core::ffi::c_void;
    fn HeapCompact(h_heap: *mut core::ffi::c_void, dw_flags: u32) -> usize;
    fn SetProcessWorkingSetSize(
        h_process: *mut core::ffi::c_void,
        dw_minimum_working_set_size: usize,
        dw_maximum_working_set_size: usize,
    ) -> i32;
}

/// Ask the OS heap and virtual memory manager to compact free blocks and release
/// unused resident pages back to the system. Call only after freeing something: evicted pages
/// that are still needed are faulted straight back in.
pub fn trim_os_memory() {
    #[cfg(windows)]
    unsafe {
        let heap = GetProcessHeap();
        if !heap.is_null() {
            let _ = HeapCompact(heap, 0);
        }
        let process = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(process, usize::MAX, usize::MAX);
    }
}

/// Measures private memory (MiB) of Wooble and any isolated child engine workers.
pub struct RamMonitor {
    system: Option<System>,
    pid: Option<Pid>,
    extra_pids: Vec<Pid>,
    last_refresh: Option<Instant>,
    cached_main_mb: f32,
    cached_worker_mb: f32,
}

impl Default for RamMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl RamMonitor {
    pub fn new() -> Self {
        let mut monitor = Self {
            system: System::new().ok(),
            pid: get_current_pid().ok(),
            extra_pids: Vec::new(),
            last_refresh: None,
            cached_main_mb: 0.0,
            cached_worker_mb: 0.0,
        };
        monitor.refresh_now();
        monitor
    }

    /// Update the list of auxiliary child process PIDs (e.g. `--private-engine`) included in the total.
    pub fn set_auxiliary_pids(&mut self, pids: &[u32]) {
        let next: Vec<Pid> = pids.iter().map(|&p| Pid::from_u32(p)).collect();
        if self.extra_pids != next {
            self.extra_pids = next;
            self.refresh_now();
        }
    }

    /// Return combined private memory (main process + child engine workers) in MiB,
    /// refreshing at most every 1.5 seconds.
    pub fn process_ram_mb(&mut self) -> f32 {
        let should_refresh = match self.last_refresh {
            None => true,
            Some(prev) => prev.elapsed() >= REFRESH_INTERVAL,
        };

        if should_refresh {
            self.refresh_now();
        }

        self.cached_main_mb + self.cached_worker_mb
    }

    /// Private memory of the primary browser process alone (MiB).
    pub fn main_process_ram_mb(&self) -> f32 {
        self.cached_main_mb
    }

    /// Private memory of auxiliary child workers (e.g. Private Workspace Servo process, MiB).
    pub fn worker_ram_mb(&self) -> f32 {
        self.cached_worker_mb
    }

    /// OS heap compaction and working-set trim, after tabs were freed or on user request.
    pub fn trim(&mut self) {
        trim_os_memory();
        self.refresh_now();
    }

    /// Force an immediate memory measurement for Wooble and its tracked child workers.
    pub fn refresh_now(&mut self) {
        self.last_refresh = Some(Instant::now());
        let (Some(system), Some(main_pid)) = (&mut self.system, self.pid) else {
            return;
        };

        let mut pids = Vec::with_capacity(1 + self.extra_pids.len());
        pids.push(main_pid);
        pids.extend(self.extra_pids.iter().copied());

        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            false,
            ProcessRefreshKind::nothing().with_memory(),
        );

        let to_mib = |bytes: u64| (bytes as f64 / (1024.0 * 1024.0)) as f32;
        self.cached_main_mb = system.process(main_pid).map_or(0.0, |p| to_mib(private_bytes(p)));
        self.cached_worker_mb = self
            .extra_pids
            .iter()
            .filter_map(|pid| system.process(*pid))
            .map(|p| to_mib(private_bytes(p)))
            .sum();
    }
}

/// `virtual_memory()` is the private commit charge on Windows, but the whole address space elsewhere.
fn private_bytes(process: &sysinfo::Process) -> u64 {
    if cfg!(windows) { process.virtual_memory() } else { process.memory() }
}
