//! Zero-pipe Windows Shared Memory (`CreateFileMappingW` / `MapViewOfFile`) transport for
//! streaming RGBA frames from `--private-engine` to the parent UI process with a lock-free
//! sequence guard (prevents tearing without adding round-trip IPC latency).

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering, fence};

type Handle = *mut c_void;
const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
const PAGE_READWRITE: u32 = 0x04;
const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
const FILE_MAP_READ: u32 = 0x0004;
const ERROR_ALREADY_EXISTS: u32 = 183;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_USER_INFO_CLASS: u32 = 1;
const SDDL_REVISION_1: u32 = 1;
const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
const MAX_CREATE_ATTEMPTS: usize = 8;

/// 16-byte seqlock header at offset 0 of every shared mapping:
/// `[seq_begin: AtomicU32, seq_end: AtomicU32, reserved: [u8; 8]]`.
/// Keeping the header 16 bytes guarantees 4-byte (and 16-byte) alignment for payload words.
pub const HEADER_BYTES: usize = 16;

/// Prefix required for all private shared memory section names.
pub const SHM_NAME_PREFIX: &str = "Local\\WooblePrivShm-";

/// Upper bound on section name length (`Local\WooblePrivShm-<pid>-<epoch>-<32-hex>`).
pub const MAX_SHM_NAME_BYTES: usize = 128;

#[repr(C)]
struct SecurityAttributes {
    n_length: u32,
    lp_security_descriptor: *mut c_void,
    b_inherit_handle: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn GetLastError() -> u32;
    fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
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

#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenProcessToken(
        process_handle: Handle,
        desired_access: u32,
        token_handle: *mut Handle,
    ) -> i32;
    fn GetTokenInformation(
        token_handle: Handle,
        token_information_class: u32,
        token_information: *mut c_void,
        token_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
    fn ConvertSidToStringSidW(sid: *mut c_void, string_sid: *mut *mut u16) -> i32;
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_security_descriptor: *const u16,
        string_sd_revision: u32,
        security_descriptor: *mut *mut c_void,
        security_descriptor_size: *mut u32,
    ) -> i32;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    fn BCryptGenRandom(
        h_algorithm: *mut c_void,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> i32;
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Validate that `name` is a well-formed private SHM section name under `Local\WooblePrivShm-`.
pub fn is_valid_shm_name(name: &str) -> bool {
    if name.len() > MAX_SHM_NAME_BYTES || name.contains('\0') {
        return false;
    }
    let Some(suffix) = name.strip_prefix(SHM_NAME_PREFIX) else {
        return false;
    };
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn random_hex_128() -> Option<String> {
    let mut bytes = [0u8; 16];
    let status = unsafe {
        BCryptGenRandom(
            ptr::null_mut(),
            bytes.as_mut_ptr(),
            bytes.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status != 0 {
        return None;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Some(out)
}

struct OwnedHandle(Handle);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

struct LocalAllocGuard(*mut c_void);

impl Drop for LocalAllocGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                LocalFree(self.0);
            }
        }
    }
}

/// Build and cache an SDDL string granting `GENERIC_ALL` exclusively to the current user SID.
fn current_user_sddl() -> Option<&'static [u16]> {
    static SDDL: OnceLock<Option<Vec<u16>>> = OnceLock::new();
    SDDL.get_or_init(|| unsafe {
        let mut token: Handle = ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 || token.is_null() {
            return None;
        }
        let _token_guard = OwnedHandle(token);

        let mut needed: u32 = 0;
        let _ = GetTokenInformation(
            token,
            TOKEN_USER_INFO_CLASS,
            ptr::null_mut(),
            0,
            &mut needed,
        );
        if needed < std::mem::size_of::<*mut c_void>() as u32 {
            return None;
        }

        let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buf = vec![0usize; words];
        if GetTokenInformation(
            token,
            TOKEN_USER_INFO_CLASS,
            buf.as_mut_ptr() as *mut c_void,
            needed,
            &mut needed,
        ) == 0
        {
            return None;
        }

        // TOKEN_USER begins with SID_AND_ATTRIBUTES { Sid: PSID, Attributes: DWORD }.
        let sid = *(buf.as_ptr() as *const *mut c_void);
        if sid.is_null() {
            return None;
        }

        let mut sid_str_ptr: *mut u16 = ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut sid_str_ptr) == 0 || sid_str_ptr.is_null() {
            return None;
        }
        let _sid_guard = LocalAllocGuard(sid_str_ptr as *mut c_void);

        let mut len = 0usize;
        while *sid_str_ptr.add(len) != 0 {
            len += 1;
        }
        let user_sid = String::from_utf16(std::slice::from_raw_parts(sid_str_ptr, len)).ok()?;
        if user_sid.is_empty() || user_sid.contains('\0') {
            return None;
        }
        let sddl = format!("D:P(A;;GA;;;{user_sid})");
        Some(to_wide_nul(&sddl))
    })
    .as_deref()
}

fn build_user_security_descriptor() -> Option<LocalAllocGuard> {
    let sddl = current_user_sddl()?;
    let mut sd_ptr: *mut c_void = ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd_ptr,
            ptr::null_mut(),
        )
    };
    if ok == 0 || sd_ptr.is_null() {
        return None;
    }
    Some(LocalAllocGuard(sd_ptr))
}

/// Write `src` into shared memory using only relaxed atomic stores (zero non-atomic data races).
///
/// # Safety
/// `dst` must be 4-byte aligned and valid for atomic writes of `capacity` bytes, with
/// `src.len() <= capacity`.
unsafe fn atomic_write_bytes(dst: *mut u8, capacity: usize, src: &[u8]) {
    let full_words = src.len() / 4;
    let rem = src.len() % 4;
    let dst_words = dst as *const AtomicU32;

    for i in 0..full_words {
        let off = i * 4;
        let word = u32::from_ne_bytes([src[off], src[off + 1], src[off + 2], src[off + 3]]);
        unsafe {
            (*dst_words.add(i)).store(word, Ordering::Relaxed);
        }
    }

    if rem > 0 {
        let tail = &src[full_words * 4..];
        if (full_words + 1) * 4 <= capacity {
            let mut pad = [0u8; 4];
            pad[..rem].copy_from_slice(tail);
            unsafe {
                (*dst_words.add(full_words)).store(u32::from_ne_bytes(pad), Ordering::Relaxed);
            }
        } else {
            let dst_bytes = unsafe { dst.add(full_words * 4) } as *const AtomicU8;
            for (i, &byte) in tail.iter().enumerate() {
                unsafe {
                    (*dst_bytes.add(i)).store(byte, Ordering::Relaxed);
                }
            }
        }
    }
}

/// Read `dst.len()` bytes from shared memory using only relaxed atomic loads (zero non-atomic data races).
///
/// # Safety
/// `src` must be 4-byte aligned and valid for atomic reads of `capacity` bytes, with
/// `dst.len() <= capacity`.
unsafe fn atomic_read_bytes(src: *const u8, capacity: usize, dst: &mut [u8]) {
    let full_words = dst.len() / 4;
    let rem = dst.len() % 4;
    let src_words = src as *const AtomicU32;

    for i in 0..full_words {
        let word = unsafe { (*src_words.add(i)).load(Ordering::Relaxed) };
        let bytes = word.to_ne_bytes();
        let off = i * 4;
        dst[off..off + 4].copy_from_slice(&bytes);
    }

    if rem > 0 {
        let tail = &mut dst[full_words * 4..];
        if (full_words + 1) * 4 <= capacity {
            let word = unsafe { (*src_words.add(full_words)).load(Ordering::Relaxed) };
            let bytes = word.to_ne_bytes();
            tail.copy_from_slice(&bytes[..rem]);
        } else {
            let src_bytes = unsafe { src.add(full_words * 4) } as *const AtomicU8;
            for (i, slot) in tail.iter_mut().enumerate() {
                *slot = unsafe { (*src_bytes.add(i)).load(Ordering::Relaxed) };
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CreateShmError {
    AlreadyExists,
    Failed,
}

pub(super) struct ShmWriteSlot {
    handle: Handle,
    ptr: *mut u8,
    capacity: usize,
    name: String,
}

impl ShmWriteSlot {
    pub(super) fn create_exclusive(name: String, total_bytes: usize) -> Result<Self, CreateShmError> {
        if !is_valid_shm_name(&name)
            || total_bytes < HEADER_BYTES
            || total_bytes > super::MAX_FRAME_BYTES
        {
            return Err(CreateShmError::Failed);
        }
        let sd = build_user_security_descriptor().ok_or(CreateShmError::Failed)?;
        let sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: sd.0,
            b_inherit_handle: 0,
        };
        let wide = to_wide_nul(&name);
        let size_u64 = total_bytes as u64;
        let hi = (size_u64 >> 32) as u32;
        let lo = size_u64 as u32;
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                &sa as *const SecurityAttributes as *const c_void,
                PAGE_READWRITE,
                hi,
                lo,
                wide.as_ptr(),
            )
        };
        let last_err = unsafe { GetLastError() };
        if handle.is_null() {
            return Err(CreateShmError::Failed);
        }
        if last_err == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return Err(CreateShmError::AlreadyExists);
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, total_bytes) };
        if view.is_null() || !(view as usize).is_multiple_of(std::mem::align_of::<AtomicU32>()) {
            unsafe {
                if !view.is_null() {
                    UnmapViewOfFile(view as *const c_void);
                }
                CloseHandle(handle);
            }
            return Err(CreateShmError::Failed);
        }
        // Initialize the 16-byte seqlock header cleanly before exposing the section name.
        unsafe {
            let header = view as *const AtomicU32;
            for i in 0..(HEADER_BYTES / 4) {
                (*header.add(i)).store(0, Ordering::Release);
            }
        }
        Ok(Self {
            handle,
            ptr: view as *mut u8,
            capacity: total_bytes,
            name,
        })
    }

    pub(super) fn write_frame(&mut self, seq: u32, rgba: &[u8]) -> bool {
        if seq == 0 {
            return false;
        }
        let Some(end_offset) = HEADER_BYTES.checked_add(rgba.len()) else {
            return false;
        };
        if end_offset > self.capacity {
            return false;
        }
        unsafe {
            let seq_begin = &*(self.ptr as *const AtomicU32);
            let seq_end = &*(self.ptr.add(4) as *const AtomicU32);
            seq_begin.store(seq, Ordering::Relaxed);
            // Pairs with the Acquire fence in `read_frame`: any reader observing a payload word
            // written below is guaranteed to observe the updated `seq_begin`.
            fence(Ordering::Release);
            atomic_write_bytes(self.ptr.add(HEADER_BYTES), self.capacity - HEADER_BYTES, rgba);
            // Pairs with the Acquire load of `seq_end` in `read_frame`.
            seq_end.store(seq, Ordering::Release);
        }
        true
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
    next_seq: u32,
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
    pub fn write(&mut self, tab_id: u64, rgba: &[u8]) -> Option<(String, usize, u32)> {
        let required = HEADER_BYTES.checked_add(rgba.len())?;
        if required > super::MAX_FRAME_BYTES {
            return None;
        }
        if self.slots.get(&tab_id).is_none_or(|slot| slot.capacity < required) {
            // Round up to 256 KiB granularity to avoid reallocating on tiny resizes.
            let alloc_bytes = ((required + 0x3_FFFF) & !0x3_FFFF).min(super::MAX_FRAME_BYTES);
            let mut created = None;
            for _ in 0..MAX_CREATE_ATTEMPTS {
                self.epoch = self.epoch.wrapping_add(1);
                let rand_hex = random_hex_128()?;
                let name = format!("{SHM_NAME_PREFIX}{}-{}-{rand_hex}", self.pid, self.epoch);
                match ShmWriteSlot::create_exclusive(name, alloc_bytes) {
                    Ok(slot) => {
                        created = Some(slot);
                        break;
                    }
                    Err(CreateShmError::AlreadyExists) => continue,
                    Err(CreateShmError::Failed) => return None,
                }
            }
            self.slots.insert(tab_id, created?);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        if self.next_seq == 0 {
            self.next_seq = 1;
        }
        let slot = self.slots.get_mut(&tab_id)?;
        if !slot.write_frame(seq, rgba) {
            return None;
        }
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
        if !is_valid_shm_name(name)
            || mapping_bytes < HEADER_BYTES
            || mapping_bytes > super::MAX_FRAME_BYTES
        {
            return None;
        }
        let wide = to_wide_nul(name);
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, mapping_bytes) };
        if view.is_null() || !(view as usize).is_multiple_of(std::mem::align_of::<AtomicU32>()) {
            unsafe {
                if !view.is_null() {
                    UnmapViewOfFile(view as *const c_void);
                }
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
    pub fn read_frame(&self, expected_seq: u32, data_len: usize) -> Option<Vec<u8>> {
        if expected_seq == 0 {
            return None;
        }
        let end_offset = HEADER_BYTES.checked_add(data_len)?;
        if end_offset > self.capacity {
            return None;
        }
        unsafe {
            let seq_begin = &*(self.ptr as *const AtomicU32);
            let seq_end = &*(self.ptr.add(4) as *const AtomicU32);
            if seq_end.load(Ordering::Acquire) != expected_seq {
                return None;
            }
            let mut out = vec![0u8; data_len];
            atomic_read_bytes(
                self.ptr.add(HEADER_BYTES),
                self.capacity - HEADER_BYTES,
                &mut out,
            );
            // Pairs with the Release fence in `write_frame` before checking `seq_begin`.
            fence(Ordering::Acquire);
            if seq_begin.load(Ordering::Relaxed) != expected_seq {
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
