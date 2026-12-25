//! Single-instance IPC via Windows Named Pipes (`\\.\pipe\WoobleBrowser-<profile-hash>`).
//!
//! Prevents launching duplicate 150+ MiB browser processes when opening external links or
//! launching Wooble a second time on the same profile. The secondary process forwards any
//! CLI URLs (or a `"FOCUS"` signal) over the pipe and exits in milliseconds.

use std::path::Path;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::thread::{self, JoinHandle};

pub type WakeCallback = Arc<dyn Fn() + Send + Sync>;
pub type WakeSlot = Arc<Mutex<Option<WakeCallback>>>;

/// Special marker sent when a second invocation has no URL arguments and just wants to focus.
pub const FOCUS_COMMAND: &str = "FOCUS";

/// Maximum number of URLs accepted from a single incoming IPC connection.
pub const MAX_URLS_PER_MESSAGE: usize = 32;

/// Running single-instance listener owned by the primary browser process.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    stop: Arc<AtomicBool>,
    #[cfg(windows)]
    stop_event: Option<Arc<win_pipe::OwnedHandle>>,
    #[cfg(windows)]
    thread: Option<JoinHandle<()>>,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            self.stop.store(true, Ordering::Release);
            if let Some(event) = self.stop_event.as_ref() {
                win_pipe::signal_event(event);
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Parse positional CLI arguments (ignoring `--flags` before `--`) into URLs ready for Wooble
/// tabs. Existing local files are converted to `file:///...` URLs.
pub fn parse_cli_urls<I, S>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut urls = Vec::new();
    let mut after_separator = false;
    for raw in args {
        let raw_str = raw.as_ref();
        if !after_separator && raw_str == "--" {
            after_separator = true;
            continue;
        }
        let trimmed = raw_str.trim();
        if trimmed.is_empty() || (!after_separator && trimmed.starts_with("--")) {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with("javascript:") {
            continue;
        }
        if lower.starts_with("http://")
            || lower.starts_with("https://")
            || lower.starts_with("file://")
            || lower.starts_with("wooble://")
            || lower.starts_with("about:")
            || lower.starts_with("data:")
        {
            urls.push(trimmed.to_string());
            continue;
        }
        let path = Path::new(trimmed);
        if path.is_file() {
            if let Some(url) = path_to_file_url(path) {
                urls.push(url);
                continue;
            }
        }
        if looks_like_host(trimmed) {
            urls.push(trimmed.to_string());
        }
    }
    urls
}

/// `servo.org/path` or `10.0.0.1:8080`, but not `e.g.` or `v0.1`.
fn looks_like_host(text: &str) -> bool {
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let authority = text.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(port) = port
        && (port.is_empty() || port.parse::<u16>().is_err())
    {
        return false;
    }
    host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.rsplit_once('.').is_some_and(|(name, zone)| {
            !name.is_empty()
                && (zone.starts_with("xn--")
                    || (zone.chars().count() > 1 && zone.chars().all(char::is_alphabetic)))
        })
}

fn path_to_file_url(path: &Path) -> Option<String> {
    let canonical = match std::fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(_) if path.is_absolute() => path.to_path_buf(),
        Err(_) => return None,
    };
    let raw = canonical.to_string_lossy();
    let stripped = match raw.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string(),
    };
    let normalized = stripped.replace('\\', "/");
    let encoded = percent_encode_file_url(&normalized);
    if encoded.starts_with("//") {
        Some(format!("file:{encoded}"))
    } else if encoded.starts_with('/') {
        Some(format!("file://{encoded}"))
    } else {
        Some(format!("file:///{encoded}"))
    }
}

fn percent_encode_file_url(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            ' ' => encoded.push_str("%20"),
            '#' => encoded.push_str("%23"),
            '?' => encoded.push_str("%3F"),
            '[' => encoded.push_str("%5B"),
            ']' => encoded.push_str("%5D"),
            ';' => encoded.push_str("%3B"),
            '<' => encoded.push_str("%3C"),
            '>' => encoded.push_str("%3E"),
            '"' => encoded.push_str("%22"),
            '^' => encoded.push_str("%5E"),
            '`' => encoded.push_str("%60"),
            '{' => encoded.push_str("%7B"),
            '}' => encoded.push_str("%7D"),
            '|' => encoded.push_str("%7C"),
            _ => encoded.push(ch),
        }
    }
    encoded
}

fn pipe_name_for_profile_and_user(profile_key: &str, user_scope: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in user_scope.to_ascii_lowercase().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash ^= 0xff;
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for byte in profile_key.to_ascii_lowercase().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!(r"\\.\pipe\WoobleBrowser-{hash:016x}")
}

#[cfg(windows)]
fn pipe_name_for_profile(profile_key: &str) -> String {
    let scope = win_pipe::current_user_scope();
    pipe_name_for_profile_and_user(profile_key, &scope)
}

fn format_ipc_payload(urls: &[String]) -> String {
    let mut out = String::new();
    for url in urls {
        let sanitized: String = url
            .chars()
            .filter(|&c| c != '\r' && c != '\n')
            .collect();
        let trimmed = sanitized.trim();
        if !trimmed.is_empty() {
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    if out.is_empty() {
        format!("{FOCUS_COMMAND}\n")
    } else {
        out
    }
}

fn is_allowed_ipc_line(line: &str) -> bool {
    if line.is_empty() || line.chars().any(char::is_control) {
        return false;
    }
    if line == FOCUS_COMMAND {
        return true;
    }
    let lower = line.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("wooble://")
    {
        return true;
    }
    looks_like_host(line)
}

fn decode_utf8_dropping_incomplete_tail(bytes: &[u8]) -> Option<&str> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(err) if err.error_len().is_none() => std::str::from_utf8(&bytes[..err.valid_up_to()]).ok(),
        Err(_) => None,
    }
}

fn parse_ipc_message(bytes: &[u8], truncated: bool) -> Vec<String> {
    let usable = if truncated {
        match bytes.iter().rposition(|&b| b == b'\n') {
            Some(last_nl) => &bytes[..last_nl],
            None => return Vec::new(),
        }
    } else {
        bytes
    };

    let mut parsed = Vec::new();
    for raw_line in usable.split(|&b| b == b'\n') {
        if parsed.len() >= MAX_URLS_PER_MESSAGE {
            break;
        }
        let Some(text) = decode_utf8_dropping_incomplete_tail(raw_line) else {
            continue;
        };
        let trimmed = text.trim();
        if is_allowed_ipc_line(trimmed) {
            parsed.push(trimmed.to_string());
        }
    }
    parsed
}

/// Attempt to forward `urls` (or a `"FOCUS"` request if empty) to an already-running Wooble
/// instance sharing `profile_key`. Returns `true` if forwarded and this process should exit.
pub fn try_forward_to_existing(profile_key: &str, urls: &[String]) -> bool {
    #[cfg(windows)]
    {
        let name = pipe_name_for_profile(profile_key);
        let payload = format_ipc_payload(urls);
        win_pipe::send_payload(&name, &payload)
    }
    #[cfg(not(windows))]
    {
        let _ = (profile_key, urls);
        false
    }
}

/// Start listening for incoming URLs on the profile-scoped Named Pipe.
///
/// Returns `Some((guard, rx, wake_slot))` when this process claimed the primary instance,
/// or `None` if a racing instance claimed the pipe first and our `urls` were forwarded to it.
pub fn start_or_forward(
    profile_key: &str,
    urls: &[String],
) -> Option<(SingleInstanceGuard, Receiver<String>, WakeSlot)> {
    if try_forward_to_existing(profile_key, urls) {
        return None;
    }

    #[cfg(windows)]
    {
        let pipe_name = pipe_name_for_profile(profile_key);
        let Some(handle) = win_pipe::create_first_instance_pipe(&pipe_name) else {
            // Another instance raced us and won `FILE_FLAG_FIRST_PIPE_INSTANCE`; forward to it.
            if try_forward_to_existing(profile_key, urls) {
                return None;
            }
            // If forwarding still failed (e.g. restricted environment), proceed standalone.
            let (_tx, rx) = mpsc::channel();
            let wake_slot: WakeSlot = Arc::new(Mutex::new(None));
            return Some((
                SingleInstanceGuard {
                    stop: Arc::new(AtomicBool::new(true)),
                    stop_event: None,
                    thread: None,
                },
                rx,
                wake_slot,
            ));
        };

        let Some(stop_event) = win_pipe::create_manual_reset_event().map(Arc::new) else {
            let (_tx, rx) = mpsc::channel();
            let wake_slot: WakeSlot = Arc::new(Mutex::new(None));
            return Some((
                SingleInstanceGuard {
                    stop: Arc::new(AtomicBool::new(true)),
                    stop_event: None,
                    thread: None,
                },
                rx,
                wake_slot,
            ));
        };

        let (tx, rx) = mpsc::channel::<String>();
        let wake_slot: WakeSlot = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_wake = wake_slot.clone();
        let thread_stop = stop.clone();
        let thread_stop_event = stop_event.clone();

        let thread = thread::Builder::new()
            .name("wooble-single-instance".into())
            .spawn(move || {
                win_pipe::serve_loop(handle, &thread_stop, &thread_stop_event, &tx, &thread_wake);
            })
            .ok();

        Some((
            SingleInstanceGuard {
                stop,
                stop_event: thread.as_ref().map(|_| stop_event),
                thread,
            },
            rx,
            wake_slot,
        ))
    }

    #[cfg(not(windows))]
    {
        let (_tx, rx) = mpsc::channel();
        let wake_slot: WakeSlot = Arc::new(Mutex::new(None));
        Some((SingleInstanceGuard {}, rx, wake_slot))
    }
}

#[cfg(windows)]
mod win_pipe {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::time::{Duration, Instant};

    use super::{WakeSlot, parse_ipc_message};

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_USER_CLASS: u32 = 1;
    const SDDL_REVISION_1: u32 = 1;
    const SE_KERNEL_OBJECT: u32 = 6;
    const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
    const ERROR_SUCCESS: u32 = 0;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const READ_CONTROL: u32 = 0x0002_0000;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
    const SECURITY_ANONYMOUS: u32 = 0x0000_0000;

    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;

    const ERROR_BROKEN_PIPE: u32 = 109;
    const ERROR_PIPE_BUSY: u32 = 231;
    const ERROR_NO_DATA: u32 = 232;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const ERROR_IO_PENDING: u32 = 997;

    const WAIT_OBJECT_0: u32 = 0;
    const INFINITE: u32 = 0xFFFF_FFFF;

    const MAX_MESSAGE_BYTES: usize = 64 * 1024;
    const CONNECTION_READ_TIMEOUT: Duration = Duration::from_secs(2);
    const CLIENT_CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
    const CLIENT_WRITE_TIMEOUT_MS: u32 = 2_000;

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: Handle,
    }

    impl Overlapped {
        fn with_event(h_event: Handle) -> Self {
            Self {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event,
            }
        }
    }

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[repr(C)]
    struct SidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    pub struct OwnedHandle(Handle);
    // Windows kernel pipe and event handles can be shared/transferred across threads safely.
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}

    impl OwnedHandle {
        fn raw(&self) -> Handle {
            self.0
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *const SecurityAttributes,
        ) -> Handle;
        fn ConnectNamedPipe(h_named_pipe: Handle, lp_overlapped: *mut Overlapped) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: Handle) -> i32;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: Handle,
        ) -> Handle;
        fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn GetOverlappedResult(
            h_file: Handle,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
        fn CancelIoEx(h_file: Handle, lp_overlapped: *mut Overlapped) -> i32;
        fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> Handle;
        fn SetEvent(h_event: Handle) -> i32;
        fn ResetEvent(h_event: Handle) -> i32;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
        fn WaitForMultipleObjects(
            n_count: u32,
            lp_handles: *const Handle,
            b_wait_all: i32,
            dw_milliseconds: u32,
        ) -> u32;
        fn GetCurrentProcess() -> Handle;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        fn CloseHandle(h_object: Handle) -> i32;
        fn GetLastError() -> u32;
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
        fn ConvertSidToStringSidW(sid: *const c_void, string_sid: *mut *mut u16) -> i32;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
        fn GetSecurityInfo(
            handle: Handle,
            object_type: u32,
            security_info: u32,
            ppsid_owner: *mut *mut c_void,
            ppsid_group: *mut *mut c_void,
            pp_dacl: *mut *mut c_void,
            pp_sacl: *mut *mut c_void,
            pp_security_descriptor: *mut *mut c_void,
        ) -> u32;
        fn EqualSid(p_sid1: *const c_void, p_sid2: *const c_void) -> i32;
        fn GetLengthSid(p_sid: *const c_void) -> u32;
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct CurrentUserSid {
        string: String,
        // 4-byte aligned raw SID bytes suitable for EqualSid.
        raw: Vec<u32>,
    }

    fn query_current_user_sid() -> Option<CurrentUserSid> {
        let mut token: Handle = ptr::null_mut();
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0
            || token.is_null()
        {
            return None;
        }
        let _token_guard = OwnedHandle(token);

        let mut needed: u32 = 0;
        unsafe {
            GetTokenInformation(token, TOKEN_USER_CLASS, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return None;
        }

        let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buf = vec![0usize; words];
        if unsafe {
            GetTokenInformation(
                token,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr().cast::<c_void>(),
                needed,
                &mut needed,
            )
        } == 0
        {
            return None;
        }

        let user = unsafe { &*(buf.as_ptr().cast::<SidAndAttributes>()) };
        if user.sid.is_null() {
            return None;
        }

        let sid_len = unsafe { GetLengthSid(user.sid) } as usize;
        if sid_len == 0 {
            return None;
        }
        let mut raw = vec![0u32; sid_len.div_ceil(4)];
        unsafe {
            ptr::copy_nonoverlapping(user.sid.cast::<u8>(), raw.as_mut_ptr().cast::<u8>(), sid_len);
        }

        let mut wide_ptr: *mut u16 = ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.sid, &mut wide_ptr) } == 0 || wide_ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        unsafe {
            while *wide_ptr.add(len) != 0 {
                len += 1;
            }
        }
        let string = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(wide_ptr, len) });
        unsafe {
            LocalFree(wide_ptr.cast::<c_void>());
        }

        Some(CurrentUserSid { string, raw })
    }

    pub fn current_user_scope() -> String {
        if let Some(sid) = query_current_user_sid() {
            return sid.string;
        }
        std::env::var("USERNAME").unwrap_or_default()
    }

    fn verify_pipe_owner(handle: Handle) -> bool {
        let Some(me) = query_current_user_sid() else {
            return false;
        };
        let mut owner_sid: *mut c_void = ptr::null_mut();
        let mut sd: *mut c_void = ptr::null_mut();
        let status = unsafe {
            GetSecurityInfo(
                handle,
                SE_KERNEL_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut owner_sid,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut sd,
            )
        };
        let matches = status == ERROR_SUCCESS
            && !owner_sid.is_null()
            && unsafe { EqualSid(owner_sid, me.raw.as_ptr().cast::<c_void>()) } != 0;
        if !sd.is_null() {
            unsafe {
                LocalFree(sd);
            }
        }
        matches
    }

    pub fn create_manual_reset_event() -> Option<OwnedHandle> {
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(OwnedHandle(handle))
        }
    }

    pub fn signal_event(event: &OwnedHandle) {
        unsafe {
            SetEvent(event.raw());
        }
    }

    pub fn create_first_instance_pipe(pipe_name: &str) -> Option<OwnedHandle> {
        let wide = to_wide_nul(pipe_name);
        let mut sd: *mut c_void = ptr::null_mut();
        let mut sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as u32,
            lp_security_descriptor: ptr::null_mut(),
            b_inherit_handle: 0,
        };
        let sa_ptr = if let Some(user_sid) = query_current_user_sid() {
            let sddl = to_wide_nul(&format!("D:(A;;GA;;;{})", user_sid.string));
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            if ok != 0 && !sd.is_null() {
                sa.lp_security_descriptor = sd;
                &sa as *const SecurityAttributes
            } else {
                ptr::null()
            }
        } else {
            ptr::null()
        };

        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                0,
                8192,
                0,
                sa_ptr,
            )
        };
        if !sd.is_null() {
            unsafe {
                LocalFree(sd);
            }
        }
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            None
        } else {
            Some(OwnedHandle(handle))
        }
    }

    pub(super) fn open_existing_pipe(wide_name: &[u16]) -> Option<OwnedHandle> {
        let deadline = Instant::now() + CLIENT_CONNECT_TIMEOUT;
        let flags = SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS | FILE_FLAG_OVERLAPPED;
        loop {
            let handle = unsafe {
                CreateFileW(
                    wide_name.as_ptr(),
                    GENERIC_WRITE | READ_CONTROL,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    flags,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                return Some(OwnedHandle(handle));
            }
            if unsafe { GetLastError() } != ERROR_PIPE_BUSY {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let wait_ms = remaining.as_millis().clamp(1, u32::MAX as u128) as u32;
            if unsafe { WaitNamedPipeW(wide_name.as_ptr(), wait_ms) } == 0 {
                // Another client may have taken the slot right before us; re-check until deadline.
                if Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    pub fn send_payload(pipe_name: &str, payload: &str) -> bool {
        let wide = to_wide_nul(pipe_name);
        let Some(pipe) = open_existing_pipe(&wide) else {
            return false;
        };
        if !verify_pipe_owner(pipe.raw()) {
            return false;
        }
        let Some(io_event) = create_manual_reset_event() else {
            return false;
        };

        let bytes = payload.as_bytes();
        let mut offset = 0usize;
        while offset < bytes.len() {
            let chunk = &bytes[offset..];
            unsafe {
                ResetEvent(io_event.raw());
            }
            let mut overlapped = Overlapped::with_event(io_event.raw());
            let mut written: u32 = 0;
            let res = unsafe {
                WriteFile(
                    pipe.raw(),
                    chunk.as_ptr(),
                    chunk.len().min(u32::MAX as usize) as u32,
                    ptr::null_mut(),
                    &mut overlapped,
                )
            };
            if res == 0 {
                if unsafe { GetLastError() } != ERROR_IO_PENDING {
                    return false;
                }
                let wait = unsafe { WaitForSingleObject(io_event.raw(), CLIENT_WRITE_TIMEOUT_MS) };
                if wait != WAIT_OBJECT_0 {
                    unsafe {
                        CancelIoEx(pipe.raw(), &mut overlapped);
                        let mut dummy: u32 = 0;
                        GetOverlappedResult(pipe.raw(), &mut overlapped, &mut dummy, 1);
                    }
                    return false;
                }
            }
            if unsafe { GetOverlappedResult(pipe.raw(), &mut overlapped, &mut written, 0) } == 0
                || written == 0
            {
                return false;
            }
            offset += written as usize;
        }
        true
    }

    pub fn serve_loop(
        pipe: OwnedHandle,
        stop: &AtomicBool,
        stop_event: &OwnedHandle,
        tx: &Sender<String>,
        wake_slot: &WakeSlot,
    ) {
        let Some(io_event) = create_manual_reset_event() else {
            return;
        };
        let handle = pipe.raw();
        let wait_handles = [stop_event.raw(), io_event.raw()];
        let mut buf = [0u8; 4096];
        let mut message = Vec::with_capacity(512);

        while !stop.load(Ordering::Acquire) {
            unsafe {
                ResetEvent(io_event.raw());
            }
            let mut overlapped = Overlapped::with_event(io_event.raw());
            let connected = unsafe { ConnectNamedPipe(handle, &mut overlapped) };
            if connected == 0 {
                match unsafe { GetLastError() } {
                    // Client connected (or connected, wrote buffered bytes, and closed) before
                    // ConnectNamedPipe ran: fall through to ReadFile so any buffered bytes are
                    // drained before DisconnectNamedPipe resets the pipe.
                    ERROR_PIPE_CONNECTED | ERROR_NO_DATA => {}
                    ERROR_IO_PENDING => {
                        let wait = unsafe {
                            WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, INFINITE)
                        };
                        if wait == WAIT_OBJECT_0 {
                            unsafe {
                                CancelIoEx(handle, &mut overlapped);
                                let mut dummy: u32 = 0;
                                GetOverlappedResult(handle, &mut overlapped, &mut dummy, 1);
                            }
                            break;
                        }
                        if wait != WAIT_OBJECT_0 + 1 {
                            unsafe {
                                CancelIoEx(handle, &mut overlapped);
                                let mut dummy: u32 = 0;
                                GetOverlappedResult(handle, &mut overlapped, &mut dummy, 1);
                            }
                            break;
                        }
                        let mut dummy: u32 = 0;
                        if unsafe { GetOverlappedResult(handle, &mut overlapped, &mut dummy, 0) } == 0
                        {
                            let err = unsafe { GetLastError() };
                            if err != ERROR_NO_DATA && err != ERROR_BROKEN_PIPE {
                                break;
                            }
                        }
                    }
                    _ => break,
                }
            }
            if stop.load(Ordering::Acquire) {
                unsafe {
                    DisconnectNamedPipe(handle);
                }
                break;
            }

            message.clear();
            let mut truncated = false;
            let deadline = Instant::now() + CONNECTION_READ_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                unsafe {
                    ResetEvent(io_event.raw());
                }
                let mut read_ov = Overlapped::with_event(io_event.raw());
                let mut read_bytes: u32 = 0;
                let ok = unsafe {
                    ReadFile(
                        handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        ptr::null_mut(),
                        &mut read_ov,
                    )
                };
                if ok == 0 {
                    if unsafe { GetLastError() } != ERROR_IO_PENDING {
                        break;
                    }
                    let timeout_ms = remaining.as_millis().clamp(1, u32::MAX as u128) as u32;
                    let wait = unsafe {
                        WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, timeout_ms)
                    };
                    if wait != WAIT_OBJECT_0 + 1 {
                        unsafe {
                            CancelIoEx(handle, &mut read_ov);
                            let mut dummy: u32 = 0;
                            GetOverlappedResult(handle, &mut read_ov, &mut dummy, 1);
                        }
                        break;
                    }
                }
                if unsafe { GetOverlappedResult(handle, &mut read_ov, &mut read_bytes, 0) } == 0
                    || read_bytes == 0
                {
                    break;
                }
                let space = MAX_MESSAGE_BYTES.saturating_sub(message.len());
                let take = (read_bytes as usize).min(space);
                message.extend_from_slice(&buf[..take]);
                if (read_bytes as usize) > space || message.len() >= MAX_MESSAGE_BYTES {
                    truncated = true;
                    break;
                }
            }
            unsafe {
                DisconnectNamedPipe(handle);
            }
            if stop.load(Ordering::Acquire) {
                break;
            }

            let lines = parse_ipc_message(&message, truncated);
            let mut delivered = false;
            for line in lines {
                if tx.send(line).is_ok() {
                    delivered = true;
                }
            }
            if delivered
                && let Ok(guard) = wake_slot.lock()
                && let Some(cb) = guard.as_ref()
            {
                cb();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cli_urls_and_skips_flags() {
        let parsed = parse_cli_urls([
            "--portable",
            "https://example.com/hello",
            "wooble://start",
            "servo.org",
            "--private",
            "javascript:alert(1)",
            "JavaScript:void(0)",
            "not a url with spaces",
            "e.g.",
            "v0.1",
            "10.0.0.1:8080",
            "пример.рф/путь",
        ]);
        assert_eq!(
            parsed,
            vec![
                "https://example.com/hello",
                "wooble://start",
                "servo.org",
                "10.0.0.1:8080",
                "пример.рф/путь"
            ]
        );
    }

    #[test]
    fn cli_urls_honors_double_dash_separator() {
        let dir = std::env::temp_dir().join(format!("wooble-cli-sep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("--page.html");
        std::fs::write(&file, "<title>ok</title>").unwrap();
        let parsed = parse_cli_urls([
            "--portable",
            "--ignored.example.com",
            "--",
            "--accepted.example.com",
            "https://example.com/after-sep",
            file.to_str().unwrap(),
            "--not-a-url",
        ]);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0], "--accepted.example.com");
        assert_eq!(parsed[1], "https://example.com/after-sep");
        assert!(parsed[2].starts_with("file:///") && parsed[2].ends_with("/--page.html"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn pipe_name_isolates_different_users_on_same_profile() {
        let a = pipe_name_for_profile_and_user(r"C:\Shared\WoobleProfile", "S-1-5-21-1000");
        let b = pipe_name_for_profile_and_user(r"C:\Shared\WoobleProfile", "S-1-5-21-1001");
        assert_ne!(a, b);
    }

    #[test]
    fn format_ipc_payload_strips_crlf_and_falls_back_to_focus() {
        assert_eq!(
            format_ipc_payload(&["https://a.example/\r\nhttps://evil.example/".to_string()]),
            "https://a.example/https://evil.example/\n"
        );
        assert_eq!(format_ipc_payload(&["\r\n".to_string()]), "FOCUS\n");
        assert_eq!(format_ipc_payload(&[]), "FOCUS\n");
    }

    #[test]
    fn parse_ipc_message_filters_schemes_caps_count_and_handles_truncation() {
        let mut raw = String::from(
            "FOCUS\nhttps://ok.example/\njavascript:alert(1)\ndata:text/html,hi\nfile:///C:/a.html\nwooble://start\nservo.org/path\n",
        );
        for i in 0..50 {
            raw.push_str(&format!("https://tab{i}.example/\n"));
        }
        let parsed = parse_ipc_message(raw.as_bytes(), false);
        assert_eq!(parsed.len(), MAX_URLS_PER_MESSAGE);
        assert_eq!(parsed[0], FOCUS_COMMAND);
        assert_eq!(parsed[1], "https://ok.example/");
        assert_eq!(parsed[2], "file:///C:/a.html");
        assert_eq!(parsed[3], "wooble://start");
        assert_eq!(parsed[4], "servo.org/path");
        assert!(!parsed.iter().any(|u| u.starts_with("javascript:") || u.starts_with("data:")));

        // Truncated mid-UTF-8 after a valid line keeps only complete lines before the cap.
        let mut truncated_bytes = b"https://first.example/\nhttps://second.example/".to_vec();
        truncated_bytes.extend_from_slice(&[0xE2, 0x82]); // incomplete Euro sign
        assert_eq!(
            parse_ipc_message(&truncated_bytes, true),
            vec!["https://first.example/"]
        );
    }

    #[test]
    fn path_to_file_url_encodes_uri_unsafe_chars_and_rejects_unresolved_relative() {
        assert!(path_to_file_url(Path::new("definitely-missing-relative-file.html")).is_none());
        let encoded = percent_encode_file_url("C:/dir/[a];<b^c>`{d}|\"e\"?#% ");
        assert_eq!(
            encoded,
            "C:/dir/%5Ba%5D%3B%3Cb%5Ec%3E%60%7Bd%7D%7C%22e%22%3F%23%25%20"
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_forwards_urls_focus_and_concurrent_clients() {
        use std::sync::atomic::AtomicUsize;
        use std::time::{Duration, SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let profile_key = format!("wooble-test-pipe-{}-{stamp}", std::process::id());

        let (guard, rx, wake_slot) =
            start_or_forward(&profile_key, &[]).expect("first instance must claim pipe");
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = wakes.clone();
        *wake_slot.lock().unwrap() = Some(Arc::new(move || {
            wakes_clone.fetch_add(1, Ordering::SeqCst);
        }));

        // Second invocation with URLs must forward cleanly and return None.
        let forwarded_urls = vec![
            "https://servo.org".to_string(),
            "https://docs.rs/servo".to_string(),
        ];
        assert!(start_or_forward(&profile_key, &forwarded_urls).is_none());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "https://servo.org"
        );
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "https://docs.rs/servo"
        );

        // Concurrent burst of 5 clients must all forward without spawning duplicates.
        let handles: Vec<_> = (0..5)
            .map(|i| {
                let key = profile_key.clone();
                std::thread::spawn(move || {
                    let url = vec![format!("https://burst-{i}.example/")];
                    assert!(start_or_forward(&key, &url).is_none());
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let mut received = Vec::new();
        for _ in 0..5 {
            received.push(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        }
        received.sort();
        assert_eq!(
            received,
            vec![
                "https://burst-0.example/",
                "https://burst-1.example/",
                "https://burst-2.example/",
                "https://burst-3.example/",
                "https://burst-4.example/",
            ]
        );

        // Next invocation without URLs forwards FOCUS.
        assert!(try_forward_to_existing(&profile_key, &[]));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            FOCUS_COMMAND
        );

        // Joining the listener thread guarantees every post-send wake callback has completed.
        drop(guard);
        assert!(wakes.load(Ordering::SeqCst) >= 7);
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_survives_empty_disconnect_and_drops_cleanly_with_stalled_client() {
        use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let profile_key = format!("wooble-test-stall-{}-{stamp}", std::process::id());
        let pipe_name = pipe_name_for_profile(&profile_key);

        let (guard, rx, _wake_slot) =
            start_or_forward(&profile_key, &[]).expect("first instance must claim pipe");

        // Connect and disconnect immediately without writing anything (triggers empty/ERROR_NO_DATA path).
        let wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
        let empty_client = win_pipe::open_existing_pipe(&wide).expect("connect empty client");
        drop(empty_client);

        // Listener must still be alive and receive subsequent forwards.
        assert!(try_forward_to_existing(
            &profile_key,
            &["https://still-alive.example/".to_string()]
        ));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            "https://still-alive.example/"
        );

        // Open a client and stall without writing; dropping guard must cancel I/O and exit promptly.
        let stalled_client = win_pipe::open_existing_pipe(&wide).expect("connect stalled client");
        std::thread::sleep(Duration::from_millis(50));
        let drop_start = Instant::now();
        drop(guard);
        assert!(
            drop_start.elapsed() < Duration::from_secs(1),
            "guard drop stalled on an open client"
        );
        drop(stalled_client);
    }
}
