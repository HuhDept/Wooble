//! Zero-pipe Windows Shared Memory (`CreateFileMappingW` / `MapViewOfFile`) transport for
//! streaming RGBA frames from `--private-engine` to the parent UI process with a lock-free
//! sequence guard (prevents tearing without adding round-trip IPC latency).

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU64, Ordering};

type Handle = *mut c_void;
const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
const FILE_MAP_READ: u32 = 0x0004;

/// 16-byte seqlock header at offset 0 of every shared mapping: `[seq_begin, seq_end]`.
pub const HEADER_BYTES: usize = 16;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileMappingW(
        h_file: Handle,
        lp_file_mapping_attributes: *const c_void,
        fl_protect: u32,
        dw_maximum_size_high: u32,
        dw_maximum_size_low: u32,
        lp_name: *const u16,
    ) -> Handle;
    fn OpenFileMappingW(
        dw_desired_access: u32,
        b_inherit_handle: i32,
        lp_name: *const u16,
    ) -> Handle;
    fn MapViewOfFile(
        h_file_mapping_object: Handle,
        dw_desired_access: u32,
        dw_file_offset_high: u32,
        dw_file_offset_low: u32,
        dw_number_of_bytes_to_map: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
    fn CloseHandle(h_object: Handle) -> i32;
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct ShmWriteSlot {
    handle: Handle,
    ptr: *mut u8,
    capacity: usize,
    name: String,
}

impl ShmWriteSlot {
    fn create(name: String, total_bytes: usize) -> Option<Self> {
        let wide = to_wide_nul(&name);
        let size_u64 = total_bytes as u64;
        let hi = (size_u64 >> 32) as u32;
        let lo = size_u64 as u32;
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                hi,
                lo,
                wide.as_ptr(),
            )
        };
        if handle.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, total_bytes) };
        if view.is_null() {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        // Zero the 16-byte sequence header so initial state is clean.
        unsafe {
            ptr::write_bytes(view as *mut u8, 0, HEADER_BYTES);
        }
        Some(Self {
            handle,
            ptr: view as *mut u8,
            capacity: total_bytes,
            name,
        })
    }

    fn write_frame(&mut self, seq: u64, rgba: &[u8]) {
        debug_assert!(HEADER_BYTES + rgba.len() <= self.capacity);
        unsafe {
            let seq_begin = &*(self.ptr as *const AtomicU64);
            let seq_end = &*(self.ptr.add(8) as *const AtomicU64);
            seq_begin.store(seq, Ordering::SeqCst);
            ptr::copy_nonoverlapping(rgba.as_ptr(), self.ptr.add(HEADER_BYTES), rgba.len());
            seq_end.store(seq, Ordering::SeqCst);
        }
    }
}

impl Drop for ShmWriteSlot {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.ptr as *const c_void);
            CloseHandle(self.handle);
        }
    }
}

/// One mapping per tab. A frame overwritten before the parent reads it is dropped there, and the
/// message about the newer frame of the same tab is already on its way.
pub struct ShmWriterPool {
    pid: u32,
    slots: HashMap<u64, ShmWriteSlot>,
    epoch: u64,
    next_seq: u64,
}

impl ShmWriterPool {
    pub fn new() -> Self {
        Self {
            pid: std::process::id(),
            slots: HashMap::new(),
            epoch: 0,
            next_seq: 1,
        }
    }

    /// Free the mappings of all other tabs. Returns whether there were any.
    pub fn keep_only(&mut self, tab_ids: &[u64]) -> bool {
        let before = self.slots.len();
        self.slots.retain(|tab_id, _| tab_ids.contains(tab_id));
        self.slots.len() != before
    }

    /// Write `rgba` into the shared mapping of the tab, growing on demand.
    /// Returns `(section_name, total_mapping_bytes, seq)`.
    pub fn write(&mut self, tab_id: u64, rgba: &[u8]) -> Option<(String, usize, u64)> {
        let required = HEADER_BYTES.checked_add(rgba.len())?;
        if required > super::MAX_FRAME_BYTES {
            return None;
        }
        if self.slots.get(&tab_id).is_none_or(|slot| slot.capacity < required) {
            // Round up to 256 KiB granularity to avoid reallocating on tiny resizes.
            let alloc_bytes = ((required + 0x3_FFFF) & !0x3_FFFF).min(super::MAX_FRAME_BYTES);
            self.epoch = self.epoch.wrapping_add(1);
            let name = format!("Local\\WooblePrivShm-{}-{}", self.pid, self.epoch);
            self.slots.insert(tab_id, ShmWriteSlot::create(name, alloc_bytes)?);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        let slot = self.slots.get_mut(&tab_id)?;
        slot.write_frame(seq, rgba);
        Some((slot.name.clone(), slot.capacity, seq))
    }
}

pub struct ShmReadSlot {
    handle: Handle,
    ptr: *const u8,
    capacity: usize,
    pub name: String,
}

impl ShmReadSlot {
    pub fn open(name: &str, mapping_bytes: usize) -> Option<Self> {
        if mapping_bytes < HEADER_BYTES || mapping_bytes > super::MAX_FRAME_BYTES {
            return None;
        }
        let wide = to_wide_nul(name);
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, mapping_bytes) };
        if view.is_null() {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        Some(Self {
            handle,
            ptr: view as *const u8,
            capacity: mapping_bytes,
            name: name.to_string(),
        })
    }

    /// Copy `data_len` bytes from the shared mapping if and only if the seqlock confirms
    /// frame `expected_seq` was completely written and not overwritten during our copy.
    pub fn read_frame(&self, expected_seq: u64, data_len: usize) -> Option<Vec<u8>> {
        let end_offset = HEADER_BYTES.checked_add(data_len)?;
        if end_offset > self.capacity {
            return None;
        }
        unsafe {
            let seq_begin = &*(self.ptr as *const AtomicU64);
            let seq_end = &*(self.ptr.add(8) as *const AtomicU64);
            if seq_end.load(Ordering::SeqCst) != expected_seq {
                return None;
            }
            let mut out = vec![0u8; data_len];
            ptr::copy_nonoverlapping(self.ptr.add(HEADER_BYTES), out.as_mut_ptr(), data_len);
            if seq_begin.load(Ordering::SeqCst) != expected_seq {
                return None;
            }
            Some(out)
        }
    }
}

impl Drop for ShmReadSlot {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(self.ptr as *const c_void);
            CloseHandle(self.handle);
        }
    }
}
