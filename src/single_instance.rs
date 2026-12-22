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

/// Running single-instance listener owned by the primary browser process.
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    pipe_name: String,
    #[cfg(windows)]
    stop: Arc<AtomicBool>,
    #[cfg(windows)]
    thread: Option<JoinHandle<()>>,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            self.stop.store(true, Ordering::Release);
            // Wake the blocking `ConnectNamedPipe` call so the background thread exits cleanly.
            let _ = win_pipe::send_payload(&self.pipe_name, "");
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

/// Parse positional CLI arguments (ignoring `--flags`) into URLs ready for Wooble tabs.
/// Existing local files are converted to `file:///...` URLs.
pub fn parse_cli_urls<I, S>(args: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut urls = Vec::new();
    for raw in args {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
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
    let authority = text.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.split(':').next().unwrap_or_default();
    host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.rsplit_once('.').is_some_and(|(name, zone)| {
            !name.is_empty()
                && !text.contains(char::is_whitespace)
                && (zone.starts_with("xn--") || zone.chars().count() > 1 && zone.chars().all(char::is_alphabetic))
        })
}

fn path_to_file_url(path: &Path) -> Option<String> {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = canonical.to_string_lossy();
    let stripped = match raw.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string(),
    };
    let normalized = stripped.replace('\\', "/");
    let encoded = normalized
        .replace('%', "%25")
        .replace(' ', "%20")
        .replace('#', "%23")
        .replace('?', "%3F");
    if encoded.starts_with("//") {
        Some(format!("file:{encoded}"))
    } else if encoded.starts_with('/') {
        Some(format!("file://{encoded}"))
    } else {
        Some(format!("file:///{encoded}"))
    }
}

fn pipe_name_for_profile(profile_key: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in profile_key.to_ascii_lowercase().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!(r"\\.\pipe\WoobleBrowser-{hash:016x}")
}

/// Attempt to forward `urls` (or a `"FOCUS"` request if empty) to an already-running Wooble
/// instance sharing `profile_key`. Returns `true` if forwarded and this process should exit.
pub fn try_forward_to_existing(profile_key: &str, urls: &[String]) -> bool {
    #[cfg(windows)]
    {
        let name = pipe_name_for_profile(profile_key);
        let payload = if urls.is_empty() {
            format!("{FOCUS_COMMAND}\n")
        } else {
            let mut out = String::new();
            for url in urls {
                out.push_str(url);
                out.push('\n');
            }
            out
        };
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
/// Returns `Ok(Some((guard, rx, wake_slot)))` when this process claimed the primary instance,
/// or `Ok(None)` if a racing instance claimed the pipe first and our `urls` were forwarded to it.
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
                    pipe_name,
                    stop: Arc::new(AtomicBool::new(true)),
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

        let thread = thread::Builder::new()
            .name("wooble-single-instance".into())
            .spawn(move || {
                win_pipe::serve_loop(handle, &thread_stop, &tx, &thread_wake);
            })
            .ok();

        Some((
            SingleInstanceGuard {
                pipe_name,
                stop,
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

    use super::WakeSlot;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const ERROR_PIPE_BUSY: u32 = 231;
    const ERROR_PIPE_CONNECTED: u32 = 535;
    const MAX_MESSAGE_BYTES: usize = 64 * 1024;

    pub struct OwnedPipeHandle(Handle);
    // Windows kernel pipe handles can be transferred to a single owning listener thread.
    unsafe impl Send for OwnedPipeHandle {}

    impl Drop for OwnedPipeHandle {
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
            lp_security_attributes: *const c_void,
        ) -> Handle;
        fn ConnectNamedPipe(h_named_pipe: Handle, lp_overlapped: *mut c_void) -> i32;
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
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn FlushFileBuffers(h_file: Handle) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn create_first_instance_pipe(pipe_name: &str) -> Option<OwnedPipeHandle> {
        let wide = to_wide_nul(pipe_name);
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                0,
                8192,
                0,
                ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            None
        } else {
            Some(OwnedPipeHandle(handle))
        }
    }

    pub fn send_payload(pipe_name: &str, payload: &str) -> bool {
        let wide = to_wide_nul(pipe_name);
        let mut handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_WRITE,
                0,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            if unsafe { GetLastError() } == ERROR_PIPE_BUSY
                && unsafe { WaitNamedPipeW(wide.as_ptr(), 1500) } != 0
            {
                handle = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        GENERIC_WRITE,
                        0,
                        ptr::null(),
                        OPEN_EXISTING,
                        0,
                        ptr::null_mut(),
                    )
                };
            }
        }
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return false;
        }
        let bytes = payload.as_bytes();
        let mut offset = 0usize;
        let mut ok = true;
        while offset < bytes.len() {
            let chunk = &bytes[offset..];
            let mut written: u32 = 0;
            let res = unsafe {
                WriteFile(
                    handle,
                    chunk.as_ptr(),
                    chunk.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if res == 0 || written == 0 {
                ok = false;
                break;
            }
            offset += written as usize;
        }
        unsafe {
            FlushFileBuffers(handle);
            CloseHandle(handle);
        }
        ok
    }

    pub fn serve_loop(
        pipe: OwnedPipeHandle,
        stop: &AtomicBool,
        tx: &Sender<String>,
        wake_slot: &WakeSlot,
    ) {
        let handle = pipe.0;
        let mut buf = [0u8; 4096];
        let mut message = Vec::with_capacity(512);

        while !stop.load(Ordering::Acquire) {
            let connected = unsafe { ConnectNamedPipe(handle, ptr::null_mut()) };
            if connected == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
                break;
            }
            if stop.load(Ordering::Acquire) {
                unsafe {
                    DisconnectNamedPipe(handle);
                }
                break;
            }

            message.clear();
            loop {
                let mut read_bytes: u32 = 0;
                let ok = unsafe {
                    ReadFile(
                        handle,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut read_bytes,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 || read_bytes == 0 {
                    break;
                }
                let take = (read_bytes as usize).min(MAX_MESSAGE_BYTES.saturating_sub(message.len()));
                message.extend_from_slice(&buf[..take]);
                if message.len() >= MAX_MESSAGE_BYTES {
                    break;
                }
            }
            unsafe {
                DisconnectNamedPipe(handle);
            }

            if let Ok(text) = std::str::from_utf8(&message) {
                let mut delivered = false;
                for line in text.lines() {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() && tx.send(trimmed.to_string()).is_ok() {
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
            "not a url with spaces",
            "e.g.",
            "v0.1",
            "10.0.0.1:8080",
            "пример.рф/путь",
        ]);
        assert_eq!(
            parsed,
            vec!["https://example.com/hello", "wooble://start", "servo.org", "10.0.0.1:8080", "пример.рф/путь"]
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_named_pipe_forwards_urls_and_focus() {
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

        // Third invocation without URLs forwards FOCUS.
        assert!(try_forward_to_existing(&profile_key, &[]));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2)).unwrap(),
            FOCUS_COMMAND
        );

        // Joining the listener thread guarantees every post-send wake callback has completed.
        drop(guard);
        assert!(wakes.load(Ordering::SeqCst) >= 2);
    }
}
