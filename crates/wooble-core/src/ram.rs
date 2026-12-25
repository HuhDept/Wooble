//! Throttled private memory monitor powered by `sysinfo` + OS working-set trimming.
//!
//! Private (committed) bytes are what the process really holds. The working set also shrinks when
//! Windows merely pages memory out, so it would make the RAM budget meaningless.

use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, get_current_pid};

/// Minimum interval between OS process memory queries so UI frames remain lightweight.
const REFRESH_INTERVAL: Duration = Duration::from_millis(1500);
/// Walking the address space is slower than a process query, and driver memory changes rarely.
const DRIVER_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

#[cfg(windows)]
#[repr(C)]
struct MemoryRegion {
    base: *mut core::ffi::c_void,
    allocation_base: *mut core::ffi::c_void,
    allocation_protect: u32,
    #[cfg(target_pointer_width = "64")]
    partition: u16,
    size: usize,
    state: u32,
    protect: u32,
    kind: u32,
}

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
    fn VirtualQuery(
        address: *const core::ffi::c_void,
        region: *mut MemoryRegion,
        length: usize,
    ) -> usize;
}

/// Private memory (MiB) that the graphics driver committed in this process. Only drivers map
/// private pages as write-combined. Neither GC nor hibernating a tab reliably returns it.
fn graphics_driver_mb() -> f32 {
    #[cfg(windows)]
    {
        const MEM_COMMIT: u32 = 0x1000;
        const MEM_PRIVATE: u32 = 0x20000;
        const PAGE_WRITECOMBINE: u32 = 0x400;
        let length = size_of::<MemoryRegion>();
        let mut address = 0usize;
        let mut bytes = 0usize;
        loop {
            let mut region = std::mem::MaybeUninit::<MemoryRegion>::uninit();
            let written =
                unsafe { VirtualQuery(address as *const _, region.as_mut_ptr(), length) };
            if written != length {
                break;
            }
            let region = unsafe { region.assume_init() };
            if region.state == MEM_COMMIT
                && region.kind == MEM_PRIVATE
                && region.protect & PAGE_WRITECOMBINE != 0
            {
                bytes = bytes.saturating_add(region.size);
            }
            let Some(next) = (region.base as usize).checked_add(region.size) else {
                break;
            };
            if next <= address {
                break;
            }
            address = next;
        }
        (bytes as f64 / (1024.0 * 1024.0)) as f32
    }
    #[cfg(not(windows))]
    0.0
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
    driver_mb: Option<(Instant, f32)>,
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
            driver_mb: None,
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

    /// Memory that counts towards `ram_budget`: everything except the graphics driver's share,
    /// which cleaning up cannot free.
    /// shortcut: the private worker's driver memory still counts, measure it if that matters.
    pub fn budget_ram_mb(&mut self) -> f32 {
        let driver = match self.driver_mb {
            Some((at, mb)) if at.elapsed() < DRIVER_REFRESH_INTERVAL => mb,
            _ => {
                let mb = graphics_driver_mb();
                self.driver_mb = Some((Instant::now(), mb));
                mb
            }
        };
        (self.process_ram_mb() - driver).max(0.0)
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn driver_memory_counts_only_write_combined_pages() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn VirtualAlloc(
                address: *mut core::ffi::c_void,
                size: usize,
                kind: u32,
                protect: u32,
            ) -> *mut core::ffi::c_void;
        }
        let before = graphics_driver_mb();
        // MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE | PAGE_WRITECOMBINE. Freed with the process.
        assert!(!unsafe { VirtualAlloc(std::ptr::null_mut(), 8 << 20, 0x3000, 0x404) }.is_null());
        assert!(!unsafe { VirtualAlloc(std::ptr::null_mut(), 8 << 20, 0x3000, 0x04) }.is_null());
        assert_eq!(graphics_driver_mb() - before, 8.0);
    }
}
