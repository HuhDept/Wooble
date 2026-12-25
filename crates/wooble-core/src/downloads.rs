//! Lightweight streaming file download manager.
//!
//! Streams HTTP/HTTPS responses in 64 KiB chunks directly to a `.part` file on disk
//! (never buffering entire files in RAM), then atomically renames the `.part` file
//! to its unique destination path on completion.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use wooble_types::tr;

/// Unique identifier for a tracked download item.
pub type DownloadId = u64;

/// Streaming buffer size (64 KiB) so large downloads stay constant-memory.
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

/// Minimum interval between progress updates sent from worker threads to the UI.
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(80);

/// Fallback filename when neither headers nor URL yield a usable name.
const FALLBACK_FILENAME: &str = "download.bin";

/// Maximum filename length (in characters) after sanitization.
const MAX_FILENAME_CHARS: usize = 200;

/// Optional HTTP headers carried from the active Servo browsing context so
/// authenticated downloads (cookies, custom User-Agent, Referer) succeed.
#[derive(Debug, Clone, Default)]
pub struct DownloadRequestHeaders {
    pub cookie: Option<String>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
}

/// The tab whose page started a download, as opposed to an explicit "save" by the user.
#[derive(Debug, Clone, Copy)]
pub struct DownloadSource {
    pub tab_id: u64,
    pub private: bool,
}

/// Lifecycle state of a single download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadStatus {
    Downloading,
    Completed,
    Failed(String),
    Cancelled,
}

/// Snapshot of a tracked download shown in the browser UI.
#[derive(Debug, Clone)]
pub struct DownloadItem {
    pub id: DownloadId,
    pub url: String,
    pub filename: String,
    pub dest_path: PathBuf,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bytes_per_sec: f64,
    pub status: DownloadStatus,
    /// Kept in memory until the download completes so a retry stays signed in.
    headers: DownloadRequestHeaders,
    source: Option<DownloadSource>,
    suggested_filename: Option<String>,
}

impl DownloadItem {
    /// Whether the download is currently transferring in the background.
    pub fn is_active(&self) -> bool {
        matches!(self.status, DownloadStatus::Downloading)
    }

    /// Completion fraction in `0.0..=1.0` when `total_bytes` is known and positive.
    pub fn progress(&self) -> Option<f32> {
        let total = self.total_bytes?;
        if total == 0 {
            return None;
        }
        Some((self.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    /// Human-readable byte progress (e.g. `"1.2 MB / 4.8 MB"` or `"840 KB"`).
    pub fn formatted_progress(&self) -> String {
        match self.total_bytes {
            Some(total) if total > 0 => format!(
                "{} / {}",
                format_bytes(self.downloaded_bytes),
                format_bytes(total)
            ),
            _ => format_bytes(self.downloaded_bytes),
        }
    }

    /// Human-readable transfer speed (e.g. `"2.4 MB/s"`).
    pub fn formatted_speed(&self) -> String {
        let speed = if self.speed_bytes_per_sec.is_finite() && self.speed_bytes_per_sec > 0.0 {
            self.speed_bytes_per_sec.round() as u64
        } else {
            0
        };
        format!("{}/s", format_bytes(speed))
    }
}

/// Platform default downloads directory (`USERPROFILE\Downloads` on Windows,
/// `HOME/Downloads` on Unix, falling back to `<cwd>/downloads`).
pub fn default_downloads_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let trimmed = profile.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("Downloads");
            }
        }
    }

    #[cfg(not(windows))]
    {
        if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                return PathBuf::from(trimmed).join("Downloads");
            }
        }
    }

    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("downloads")
}

/// Extract a filename from an HTTP `Content-Disposition` header value.
///
/// Supports quoted (`filename="report.pdf"`), unquoted (`filename=archive.zip`),
/// and RFC 5987 extended (`filename*=UTF-8''my%20file.zip`) parameters.
/// Per RFC 6266, `filename*` takes precedence over `filename` when both exist.
pub fn parse_content_disposition_filename(header: &str) -> Option<String> {
    let mut basic_name: Option<String> = None;
    let mut ext_name: Option<String> = None;

    for raw_param in split_header_params(header) {
        let param = raw_param.trim();
        if param.is_empty() {
            continue;
        }
        let Some((key, value)) = param.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();

        if key.eq_ignore_ascii_case("filename*") {
            if let Some(decoded) = parse_rfc5987_value(value)
                && !decoded.is_empty()
            {
                ext_name = Some(decoded);
            }
        } else if key.eq_ignore_ascii_case("filename") {
            let parsed = parse_header_param_value(value);
            if !parsed.is_empty() {
                basic_name = Some(parsed);
            }
        }
    }

    ext_name.or(basic_name)
}

/// Sanitize an untrusted filename into a safe single path component.
///
/// Takes the basename (splitting on `/` and `\`), strips Windows-forbidden
/// characters (`< > : " | ? *`), slashes, control characters, and leading/trailing
/// dots or whitespace, and falls back to `"download.bin"` if empty.
pub fn sanitize_filename(raw: &str) -> String {
    let trimmed_slashes = raw.trim().trim_end_matches(['/', '\\']);
    let basename = trimmed_slashes
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();

    let cleaned: String = basename
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !is_invisible(c)
                && !matches!(c, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
        })
        .collect();

    let mut result = cleaned
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();

    if result.is_empty() {
        return FALLBACK_FILENAME.to_string();
    }

    // Truncate overly long filenames while preserving the extension when possible.
    if result.chars().count() > MAX_FILENAME_CHARS {
        let (stem, ext) = split_filename_stem_ext(&result);
        let ext_len = ext.chars().count();
        if ext_len > 0 && ext_len < MAX_FILENAME_CHARS / 2 {
            let max_stem = MAX_FILENAME_CHARS - ext_len;
            let short_stem: String = stem.chars().take(max_stem).collect();
            let short_stem = short_stem.trim_end_matches(|c: char| c == '.' || c.is_whitespace());
            result = if short_stem.is_empty() {
                FALLBACK_FILENAME.to_string()
            } else {
                format!("{short_stem}{ext}")
            };
        } else {
            result = result.chars().take(MAX_FILENAME_CHARS).collect();
            result = result
                .trim_matches(|c: char| c == '.' || c.is_whitespace())
                .to_string();
            if result.is_empty() {
                return FALLBACK_FILENAME.to_string();
            }
        }
    }

    // Guard against Windows reserved device names (CON, PRN, AUX, NUL, CONIN$, CONOUT$,
    // COM0-9, LPT0-9, and Unicode superscript variants).
    let stem_upper = result
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if is_windows_reserved_name(&stem_upper) {
        result.insert(0, '_');
    }

    result
}

/// Compute a non-colliding destination path inside `dir`.
///
/// Avoids overwriting existing files (or active `.part` files) by appending a
/// numeric suffix: `foo.zip` -> `foo (1).zip`, `foo (2).zip`, etc.
/// Handles compound archive extensions (`.tar.gz`, `.tar.xz`, ...), multi-dot
/// filenames, and extensionless filenames cleanly.
pub fn unique_dest_path(dir: &Path, filename: &str) -> PathBuf {
    let clean = sanitize_filename(filename);
    let candidate = dir.join(&clean);
    if !path_or_part_exists(&candidate) {
        return candidate;
    }

    let (stem, ext) = split_filename_stem_ext(&clean);
    for idx in 1u64..=100_000 {
        let numbered = format!("{stem} ({idx}){ext}");
        let candidate = dir.join(numbered);
        if !path_or_part_exists(&candidate) {
            return candidate;
        }
    }

    dir.join(clean)
}

/// Format a byte count into a compact human-readable string (`B`, `KB`, `MB`, `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        let kb = b / KB;
        if kb >= 100.0 {
            format!("{kb:.0} KB")
        } else {
            format!("{kb:.1} KB")
        }
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

/// Reveal a file or open a directory in the OS native file manager.
///
/// Spawn failures are silently ignored so UI actions never panic.
pub fn open_in_file_manager(path: &Path) {
    #[cfg(windows)]
    {
        if path.is_file() {
            if !reveal_file_windows(path)
                && let Some(parent) = path.parent().filter(|p| p.is_dir())
            {
                let _ = Command::new("explorer.exe").arg(parent).spawn();
            }
        } else if path.is_dir() {
            let _ = Command::new("explorer.exe").arg(path).spawn();
        } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
            let _ = Command::new("explorer.exe").arg(parent).spawn();
        }
    }

    #[cfg(target_os = "macos")]
    {
        if path.is_file() {
            let _ = Command::new("open").arg("-R").arg(path).spawn();
        } else if path.is_dir() {
            let _ = Command::new("open").arg(path).spawn();
        } else if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
            let _ = Command::new("open").arg(parent).spawn();
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = if path.is_dir() {
            path
        } else {
            path.parent().filter(|p| p.is_dir()).unwrap_or(path)
        };
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
}

#[cfg(windows)]
fn reveal_file_windows(path: &Path) -> bool {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }
    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ILCreateFromPathW(psz_path: *const u16) -> *mut c_void;
        fn ILFree(pidl: *mut c_void);
        fn SHOpenFolderAndSelectItems(
            pidl_folder: *const c_void,
            cidl: u32,
            apidl: *const *const c_void,
            dw_flags: u32,
        ) -> i32;
    }

    let full = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let full_str = full.to_string_lossy();
    let cleaned = if let Some(unc) = full_str.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = full_str.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        full_str.into_owned()
    };
    let wide: Vec<u16> = std::ffi::OsStr::new(&cleaned)
        .encode_wide()
        .chain(Some(0))
        .collect();

    unsafe {
        let hr_com = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let com_inited = hr_com == S_OK || hr_com == S_FALSE;
        let pidl = ILCreateFromPathW(wide.as_ptr());
        let ok = if !pidl.is_null() {
            let hr = SHOpenFolderAndSelectItems(pidl, 0, std::ptr::null(), 0);
            ILFree(pidl);
            hr >= 0
        } else {
            false
        };
        if com_inited {
            CoUninitialize();
        }
        ok
    }
}

/// Events emitted asynchronously from background download worker threads.
enum WorkerEvent {
    Started {
        id: DownloadId,
        filename: String,
        dest_path: PathBuf,
        total_bytes: Option<u64>,
    },
    Progress {
        id: DownloadId,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
        speed_bytes_per_sec: f64,
    },
    Completed {
        id: DownloadId,
        filename: String,
        dest_path: PathBuf,
        total_bytes: u64,
    },
    Failed {
        id: DownloadId,
        error: String,
    },
    Cancelled {
        id: DownloadId,
    },
    /// The server answered with a web page instead of a file.
    IsPage {
        id: DownloadId,
    },
}

/// Non-blocking streaming download manager driven by lightweight background threads.
pub struct DownloadManager {
    downloads_dir: PathBuf,
    items: Vec<DownloadItem>,
    next_id: DownloadId,
    cancel_flags: HashMap<DownloadId, Arc<AtomicBool>>,
    pages: Vec<(u64, String)>,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
}

impl Default for DownloadManager {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DownloadManager {
    fn drop(&mut self) {
        for flag in self.cancel_flags.values() {
            flag.store(true, Ordering::Release);
        }
    }
}

impl DownloadManager {
    /// Create a download manager targeting the platform's default Downloads folder.
    pub fn new() -> Self {
        Self::with_dir(default_downloads_dir())
    }

    /// Create a download manager saving files into `dir`.
    pub fn with_dir(dir: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            downloads_dir: dir,
            items: Vec::new(),
            next_id: 1,
            cancel_flags: HashMap::new(),
            pages: Vec::new(),
            tx,
            rx,
        }
    }

    /// Target directory where downloaded files are saved.
    pub fn downloads_dir(&self) -> &Path {
        &self.downloads_dir
    }

    /// Start streaming `url` to disk in a dedicated background thread.
    ///
    /// Immediately inserts a new [`DownloadItem`] at index `0` (newest first)
    /// and returns its [`DownloadId`].
    pub fn start_download(
        &mut self,
        url: impl Into<String>,
        suggested_filename: Option<&str>,
    ) -> DownloadId {
        self.start_download_with_headers(
            url,
            suggested_filename,
            DownloadRequestHeaders::default(),
            None,
        )
    }

    /// Start streaming `url` to disk using cookies / User-Agent / Referer from the browser session.
    pub fn start_download_with_headers(
        &mut self,
        url: impl Into<String>,
        suggested_filename: Option<&str>,
        headers: DownloadRequestHeaders,
        source: Option<DownloadSource>,
    ) -> DownloadId {
        let url = url.into();
        let id = self.next_id;
        self.next_id += 1;

        let suggested_owned = suggested_filename
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let initial_filename = suggested_owned
            .as_deref()
            .map(sanitize_filename)
            .unwrap_or_else(|| derive_filename_from_url(&url));

        let tentative_dest = self.downloads_dir.join(&initial_filename);

        let item = DownloadItem {
            id,
            url: url.clone(),
            filename: initial_filename.clone(),
            dest_path: tentative_dest,
            downloaded_bytes: 0,
            total_bytes: None,
            speed_bytes_per_sec: 0.0,
            status: DownloadStatus::Downloading,
            headers: headers.clone(),
            source,
            suggested_filename: suggested_owned,
        };
        self.items.insert(0, item);

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flags.insert(id, Arc::clone(&cancel));

        let tx = self.tx.clone();
        let dir = self.downloads_dir.clone();

        let spawn_result = thread::Builder::new()
            .name(format!("wooble-dl-{id}"))
            .spawn(move || {
                let from_page = source.is_some();
                run_download_worker(id, url, initial_filename, headers, from_page, dir, cancel, tx);
            });

        if let Err(err) = spawn_result {
            let _ = self.tx.send(WorkerEvent::Failed {
                id,
                error: format!("Failed to spawn download thread: {err}"),
            });
        }

        id
    }

    /// Drain pending worker events without blocking, updating `self.items` and
    /// returning toast messages for newly completed, failed, or cancelled downloads.
    pub fn poll(&mut self) -> Vec<String> {
        let mut toasts = Vec::new();

        while let Ok(event) = self.rx.try_recv() {
            match event {
                WorkerEvent::Started {
                    id,
                    filename,
                    dest_path,
                    total_bytes,
                } => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id)
                        && item.is_active()
                    {
                        item.filename = filename;
                        item.dest_path = dest_path;
                        item.total_bytes = total_bytes;
                    }
                }
                WorkerEvent::Progress {
                    id,
                    downloaded_bytes,
                    total_bytes,
                    speed_bytes_per_sec,
                } => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id)
                        && item.is_active()
                    {
                        item.downloaded_bytes = downloaded_bytes;
                        item.total_bytes = total_bytes;
                        item.speed_bytes_per_sec = speed_bytes_per_sec;
                    }
                }
                WorkerEvent::Completed {
                    id,
                    filename,
                    dest_path,
                    total_bytes,
                } => {
                    self.cancel_flags.remove(&id);
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
                        item.filename = filename;
                        item.dest_path = dest_path;
                        item.downloaded_bytes = total_bytes;
                        item.total_bytes = Some(total_bytes);
                        item.speed_bytes_per_sec = 0.0;
                        item.status = DownloadStatus::Completed;
                        item.headers = DownloadRequestHeaders::default();
                        toasts.push(tr!("Загружено: {}", "Downloaded: {}", item.filename));
                    }
                }
                WorkerEvent::Failed { id, error } => {
                    self.cancel_flags.remove(&id);
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
                        item.speed_bytes_per_sec = 0.0;
                        item.status = DownloadStatus::Failed(error.clone());
                        toasts.push(tr!("Не удалось загрузить {}: {}", "Could not download {}: {}", item.filename, error));
                    }
                }
                WorkerEvent::IsPage { id } => {
                    self.cancel_flags.remove(&id);
                    if let Some(pos) = self.items.iter().position(|i| i.id == id) {
                        let item = self.items.remove(pos);
                        self.pages.extend(item.source.map(|source| (source.tab_id, item.url)));
                    }
                }
                WorkerEvent::Cancelled { id } => {
                    self.cancel_flags.remove(&id);
                    if let Some(item) = self.items.iter_mut().find(|i| i.id == id) {
                        item.speed_bytes_per_sec = 0.0;
                        item.status = DownloadStatus::Cancelled;
                        toasts.push(tr!("Загрузка отменена: {}", "Download cancelled: {}", item.filename));
                    }
                }
            }
        }

        toasts
    }

    /// Signal an active download to stop immediately and clean up its `.part` file.
    pub fn cancel(&mut self, id: DownloadId) {
        if let Some(flag) = self.cancel_flags.get(&id) {
            flag.store(true, Ordering::Release);
        }
    }

    /// Restart a failed or cancelled download from its original URL.
    ///
    /// Replaces the old failed/cancelled entry and returns the new [`DownloadId`],
    /// or `None` if `id` does not exist or is not retryable.
    pub fn retry(&mut self, id: DownloadId) -> Option<DownloadId> {
        let pos = self.items.iter().position(|item| item.id == id)?;
        if !matches!(
            self.items[pos].status,
            DownloadStatus::Failed(_) | DownloadStatus::Cancelled
        ) {
            return None;
        }
        let item = self.items.remove(pos);
        Some(self.start_download_with_headers(
            item.url,
            item.suggested_filename.as_deref(),
            item.headers,
            item.source,
        ))
    }

    /// Erase stored request cookies from all tracked downloads (e.g. after clearing site data).
    pub fn clear_cookies(&mut self) {
        for item in &mut self.items {
            item.headers.cookie = None;
        }
    }

    /// Links that looked like files but lead to pages: the tab to open each one in and its URL.
    pub(crate) fn take_pages(&mut self) -> Vec<(u64, String)> {
        std::mem::take(&mut self.pages)
    }

    /// Drop private downloads from the list when the private session ends. One that is still
    /// running finishes unlisted: the user asked for that file.
    pub(crate) fn forget_private(&mut self) {
        self.items.retain(|item| !item.source.is_some_and(|source| source.private));
    }

    /// Remove all finished (completed, failed, or cancelled) items from the list.
    pub fn clear_finished(&mut self) {
        self.items.retain(|item| item.is_active());
    }

    /// All tracked download items, ordered newest-first.
    pub fn items(&self) -> &[DownloadItem] {
        &self.items
    }

    /// Number of currently active downloads.
    pub fn active_count(&self) -> usize {
        self.items.iter().filter(|item| item.is_active()).count()
    }

    /// Whether at least one download is currently in progress.
    pub fn has_active(&self) -> bool {
        self.items.iter().any(|item| item.is_active())
    }

    /// Weighted completion fraction (`0.0..=1.0`) across active downloads with a known total size.
    pub fn aggregate_progress(&self) -> Option<f32> {
        let mut known_downloaded: u64 = 0;
        let mut known_total: u64 = 0;

        for item in &self.items {
            if !item.is_active() {
                continue;
            }
            if let Some(total) = item.total_bytes
                && total > 0
            {
                known_downloaded = known_downloaded.saturating_add(item.downloaded_bytes.min(total));
                known_total = known_total.saturating_add(total);
            }
        }

        if known_total == 0 {
            return None;
        }
        Some((known_downloaded as f64 / known_total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// Worker loop executed on a dedicated background thread per download.
fn run_download_worker(
    id: DownloadId,
    url: String,
    initial_filename: String,
    headers: DownloadRequestHeaders,
    from_page: bool,
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: Sender<WorkerEvent>,
) {
    if cancel.load(Ordering::Acquire) {
        let _ = tx.send(WorkerEvent::Cancelled { id });
        return;
    }

    if let Err(err) = fs::create_dir_all(&dir) {
        let _ = tx.send(WorkerEvent::Failed {
            id,
            error: format!("Cannot create downloads folder: {err}"),
        });
        return;
    }

    let ua = sanitize_user_agent(headers.user_agent.as_deref());
    let config = ureq::Agent::config_builder()
        .user_agent(ua)
        .accept_encoding("")
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(60)))
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let initial_origin = url::Url::parse(&url).ok().map(|parsed| parsed.origin());
    let mut current_url = url.clone();
    let mut redirects = 0usize;
    const MAX_REDIRECTS: usize = 10;

    let response = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = tx.send(WorkerEvent::Cancelled { id });
            return;
        }

        let mut req = agent.get(&current_url);
        let same_initial_origin = initial_origin.as_ref().is_some_and(|orig| {
            url::Url::parse(&current_url)
                .ok()
                .is_some_and(|parsed| parsed.origin() == *orig)
        });
        if same_initial_origin
            && let Some(cookie) = &headers.cookie
            && !cookie.is_empty()
        {
            req = req.header("Cookie", cookie);
        }
        if let Some(referer) = compute_referer(headers.referer.as_deref(), &current_url) {
            req = req.header("Referer", &referer);
        }

        let resp = match req.call() {
            Ok(resp) => resp,
            Err(err) => {
                if cancel.load(Ordering::Acquire) {
                    let _ = tx.send(WorkerEvent::Cancelled { id });
                } else {
                    let _ = tx.send(WorkerEvent::Failed {
                        id,
                        error: format_ureq_error(&err),
                    });
                }
                return;
            }
        };

        let status = resp.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let Some(location) = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                let _ = tx.send(WorkerEvent::Failed {
                    id,
                    error: format!("HTTP {status}"),
                });
                return;
            };
            if redirects >= MAX_REDIRECTS {
                let _ = tx.send(WorkerEvent::Failed {
                    id,
                    error: "Too many redirects".into(),
                });
                return;
            }
            let next_url = match url::Url::parse(&current_url)
                .and_then(|base| base.join(location))
            {
                Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => parsed.into(),
                Ok(_) => {
                    let _ = tx.send(WorkerEvent::Failed {
                        id,
                        error: "Unsupported redirect scheme".into(),
                    });
                    return;
                }
                Err(err) => {
                    let _ = tx.send(WorkerEvent::Failed {
                        id,
                        error: format!("Invalid redirect URL: {err}"),
                    });
                    return;
                }
            };
            redirects += 1;
            current_url = next_url;
            continue;
        }

        break resp;
    };

    if cancel.load(Ordering::Acquire) {
        let _ = tx.send(WorkerEvent::Cancelled { id });
        return;
    }

    let total_bytes = response.body().content_length().or_else(|| {
        response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
    });

    let disposition = response
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let is_html = response.body().mime_type().is_some_and(|mime| {
        mime.eq_ignore_ascii_case("text/html") || mime.eq_ignore_ascii_case("application/xhtml+xml")
    });
    // A page may be named like a file, e.g. github.com/user/repo/blob/main/data.csv.
    if from_page
        && is_html
        && !disposition.trim_start().to_ascii_lowercase().starts_with("attachment")
    {
        let _ = tx.send(WorkerEvent::IsPage { id });
        return;
    }

    let header_filename = parse_content_disposition_filename(disposition)
        .map(|name| sanitize_filename(&name));

    let chosen_name = header_filename.unwrap_or(initial_filename);
    const MAX_DEST_ATTEMPTS: usize = 10_000;
    let mut attempts = 0usize;
    let (dest_path, part, mut file) = loop {
        if cancel.load(Ordering::Acquire) {
            let _ = tx.send(WorkerEvent::Cancelled { id });
            return;
        }
        attempts += 1;
        if attempts > MAX_DEST_ATTEMPTS {
            let _ = tx.send(WorkerEvent::Failed {
                id,
                error: "Cannot allocate unique destination filename".into(),
            });
            return;
        }
        let dest_path = unique_dest_path(&dir, &chosen_name);
        let part = part_path(&dest_path);
        match File::create_new(&part) {
            Ok(file) if dest_path.symlink_metadata().is_err() => break (dest_path, part, file),
            Ok(file) => {
                // Another transfer finalized this name before we acquired its partial file.
                drop(file);
                let _ = fs::remove_file(&part);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                let _ = tx.send(WorkerEvent::Failed {
                    id,
                    error: format!("Cannot create file: {err}"),
                });
                return;
            }
        }
    };
    let final_filename = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| chosen_name.clone());

    let _ = tx.send(WorkerEvent::Started {
        id,
        filename: final_filename.clone(),
        dest_path: dest_path.clone(),
        total_bytes,
    });

    let mut reader = response.into_body().into_reader();
    let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
    let mut downloaded: u64 = 0;
    let mut first_progress_sent = false;
    let mut last_emit = Instant::now();
    let mut window_start = Instant::now();
    let mut window_bytes: u64 = 0;
    let mut ema_speed: f64 = 0.0;

    loop {
        if cancel.load(Ordering::Acquire) {
            drop(file);
            let _ = fs::remove_file(&part);
            let _ = tx.send(WorkerEvent::Cancelled { id });
            return;
        }

        let read_len = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                drop(file);
                let _ = fs::remove_file(&part);
                if cancel.load(Ordering::Acquire) {
                    let _ = tx.send(WorkerEvent::Cancelled { id });
                } else {
                    let _ = tx.send(WorkerEvent::Failed {
                        id,
                        error: format!("Read error: {err}"),
                    });
                }
                return;
            }
        };

        if cancel.load(Ordering::Acquire) {
            drop(file);
            let _ = fs::remove_file(&part);
            let _ = tx.send(WorkerEvent::Cancelled { id });
            return;
        }

        if let Err(err) = file.write_all(&buf[..read_len]) {
            drop(file);
            let _ = fs::remove_file(&part);
            let _ = tx.send(WorkerEvent::Failed {
                id,
                error: format!("Disk write error: {err}"),
            });
            return;
        }

        downloaded = downloaded.saturating_add(read_len as u64);
        window_bytes = window_bytes.saturating_add(read_len as u64);

        let should_emit = !first_progress_sent || last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL;
        if should_emit {
            let dt = window_start.elapsed().as_secs_f64();
            if dt >= 0.02 {
                let instant_speed = window_bytes as f64 / dt;
                ema_speed = if ema_speed <= 0.0 {
                    instant_speed
                } else {
                    0.35 * instant_speed + 0.65 * ema_speed
                };
                window_bytes = 0;
                window_start = Instant::now();
            }

            let _ = tx.send(WorkerEvent::Progress {
                id,
                downloaded_bytes: downloaded,
                total_bytes,
                speed_bytes_per_sec: ema_speed,
            });
            first_progress_sent = true;
            last_emit = Instant::now();
        }
    }

    if cancel.load(Ordering::Acquire) {
        drop(file);
        let _ = fs::remove_file(&part);
        let _ = tx.send(WorkerEvent::Cancelled { id });
        return;
    }

    if let Err(err) = file.flush() {
        drop(file);
        let _ = fs::remove_file(&part);
        let _ = tx.send(WorkerEvent::Failed {
            id,
            error: format!("Flush error: {err}"),
        });
        return;
    }

    // Close the file handle before finalizing (required on Windows).
    drop(file);
    mark_from_internet(&part);

    let (dest_path, final_filename) = match finalize_part_file(&dir, &part, dest_path, &chosen_name)
    {
        Ok(finalized) => finalized,
        Err(err) => {
            let _ = fs::remove_file(&part);
            let _ = tx.send(WorkerEvent::Failed {
                id,
                error: format!("Cannot finalize file: {err}"),
            });
            return;
        }
    };

    let _ = tx.send(WorkerEvent::Completed {
        id,
        filename: final_filename,
        dest_path,
        total_bytes: downloaded,
    });
}

fn sanitize_user_agent(raw: Option<&str>) -> &str {
    match raw.map(str::trim) {
        Some(ua) if !ua.is_empty() && ua.bytes().all(|b| (0x20..=0x7E).contains(&b)) => ua,
        _ => "Wooble/0.1",
    }
}

/// Apply `strict-origin-when-cross-origin` referrer policy:
/// - Drop `Referer` on `https -> http` downgrade or non-HTTP(S) referer.
/// - Strip fragment and userinfo.
/// - Send origin only (`https://origin/`) on cross-origin requests.
fn compute_referer(referer: Option<&str>, target_url: &str) -> Option<String> {
    let referer_raw = referer?.trim();
    if referer_raw.is_empty() {
        return None;
    }
    let mut ref_url = url::Url::parse(referer_raw).ok()?;
    let target = url::Url::parse(target_url).ok()?;
    if !matches!(ref_url.scheme(), "http" | "https") {
        return None;
    }
    if ref_url.scheme() == "https" && target.scheme() == "http" {
        return None;
    }
    ref_url.set_fragment(None);
    let _ = ref_url.set_username("");
    let _ = ref_url.set_password(None);
    if ref_url.origin() == target.origin() {
        Some(ref_url.into())
    } else {
        Some(format!("{}/", ref_url.origin().ascii_serialization()))
    }
}

/// Atomically move `part` into a non-existing destination path without clobbering existing files.
fn finalize_part_file(
    dir: &Path,
    part: &Path,
    initial_dest: PathBuf,
    chosen_name: &str,
) -> io::Result<(PathBuf, String)> {
    const MAX_FINALIZE_ATTEMPTS: usize = 10_000;
    let mut dest = initial_dest;
    for _ in 0..MAX_FINALIZE_ATTEMPTS {
        match move_part_no_overwrite(part, &dest) {
            Ok(()) => {
                let filename = dest
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| chosen_name.to_owned());
                return Ok((dest, filename));
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                dest = unique_dest_path(dir, chosen_name);
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many destination filename collisions",
    ))
}

#[cfg(windows)]
fn move_part_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }
    let src_wide: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_wide: Vec<u16> = dst.as_os_str().encode_wide().chain(Some(0)).collect();
    // Flags = 0 (without MOVEFILE_REPLACE_EXISTING) fails with AlreadyExists instead of overwriting.
    let ok = unsafe { MoveFileExW(src_wide.as_ptr(), dst_wide.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(windows))]
fn move_part_no_overwrite(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::hard_link(src, dst) {
        Ok(()) => {
            let _ = fs::remove_file(src);
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(err),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            if dst.symlink_metadata().is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination already exists",
                ));
            }
            fs::rename(src, dst)
        }
        Err(err) => Err(err),
    }
}

/// Let Windows check the file when it is opened (SmartScreen, Office protected view).
fn mark_from_internet(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_os_string();
        stream.push(":Zone.Identifier");
        // Fails on file systems without alternate streams, such as FAT32 drives.
        let _ = fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
}

/// Invisible characters that can hide the real extension: `invoice\u{202E}fdp.exe` looks like a PDF.
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

fn format_ureq_error(err: &ureq::Error) -> String {
    match err {
        ureq::Error::StatusCode(code) => format!("HTTP {code}"),
        other => other.to_string(),
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_os_string();
    os.push(".part");
    PathBuf::from(os)
}

fn path_or_part_exists(candidate: &Path) -> bool {
    candidate.symlink_metadata().is_ok() || part_path(candidate).symlink_metadata().is_ok()
}

fn derive_filename_from_url(url: &str) -> String {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);

    let path_part = if let Some((_, after_scheme)) = without_query.split_once("://") {
        match after_scheme.find('/') {
            Some(slash) => &after_scheme[slash..],
            None => "",
        }
    } else {
        without_query
    };

    let last_segment = path_part
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();

    if last_segment.is_empty() {
        return FALLBACK_FILENAME.to_string();
    }

    let decoded = percent_decode(last_segment);
    sanitize_filename(&decoded)
}

/// Split a `Content-Disposition` header on `;` outside of double-quoted strings.
fn split_header_params(header: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut start = 0usize;

    for (idx, ch) in header.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&header[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start <= header.len() {
        parts.push(&header[start..]);
    }
    parts
}

/// Parse an unquoted or quoted `Content-Disposition` parameter value.
fn parse_header_param_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let mut out = String::with_capacity(rest.len());
        let mut escaped = false;
        for ch in rest.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break;
            } else {
                out.push(ch);
            }
        }
        out.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Parse an RFC 5987 `charset'language'percent-encoded` value (e.g. `UTF-8''my%20file.zip`).
fn parse_rfc5987_value(raw: &str) -> Option<String> {
    let unquoted = raw.trim().trim_matches('"').trim();
    let first_quote = unquoted.find('\'')?;
    let after_first = &unquoted[first_quote + 1..];
    let second_quote = after_first.find('\'')?;
    let encoded = &after_first[second_quote + 1..];
    let decoded = percent_decode(encoded);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (from_hex_digit(bytes[i + 1]), from_hex_digit(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Split a sanitized filename into `(stem, ext_with_dot)`, preserving common
/// compound archive suffixes such as `.tar.gz` or `.tar.xz`.
fn split_filename_stem_ext(filename: &str) -> (&str, &str) {
    const COMPOUND_EXTS: &[&str] = &[
        ".tar.gz",
        ".tar.bz2",
        ".tar.xz",
        ".tar.zst",
        ".tar.lz4",
        ".tar.lzma",
    ];
    let lower = filename.to_ascii_lowercase();
    for compound in COMPOUND_EXTS {
        if lower.ends_with(compound) && filename.len() > compound.len() {
            let split_at = filename.len() - compound.len();
            return (&filename[..split_at], &filename[split_at..]);
        }
    }

    if let Some(dot) = filename.rfind('.')
        && dot > 0
        && dot + 1 < filename.len()
    {
        return (&filename[..dot], &filename[dot..]);
    }

    (filename, "")
}

fn is_windows_reserved_name(upper_stem: &str) -> bool {
    matches!(
        upper_stem,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "COM\u{00B9}"
            | "COM\u{00B2}"
            | "COM\u{00B3}"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
            | "LPT\u{00B9}"
            | "LPT\u{00B2}"
            | "LPT\u{00B3}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicUsize;

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("wooble_dl_test_{label}_{pid}_{seq}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn drain_http_request(stream: &mut std::net::TcpStream) {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if line == "\r\n" || line == "\n" => break,
                Ok(_) => {}
            }
        }
    }

    #[test]
    fn sanitize_filename_handles_edge_cases() {
        assert_eq!(sanitize_filename(""), "download.bin");
        assert_eq!(sanitize_filename("   "), "download.bin");
        assert_eq!(sanitize_filename("."), "download.bin");
        assert_eq!(sanitize_filename(".."), "download.bin");
        assert_eq!(sanitize_filename("..."), "download.bin");
        assert_eq!(sanitize_filename("/"), "download.bin");
        assert_eq!(sanitize_filename("\\"), "download.bin");
        assert_eq!(sanitize_filename("../../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_filename(r"C:\Users\alice\Downloads\report.pdf"),
            "report.pdf"
        );
        assert_eq!(
            sanitize_filename("bad<name>:with\"|?*chars\x00\n.zip"),
            "badnamewithchars.zip"
        );
        assert_eq!(
            sanitize_filename("  ..trimmed.file..  "),
            "trimmed.file"
        );
        assert_eq!(sanitize_filename("CON.txt"), "_CON.txt");
        assert_eq!(
            sanitize_filename("wooble-0.1.0.tar.gz"),
            "wooble-0.1.0.tar.gz"
        );
    }

    #[test]
    fn hidden_characters_cannot_disguise_the_extension() {
        assert_eq!(sanitize_filename("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(sanitize_filename("photo.jpg\u{200B}.exe"), "photo.jpg.exe");
    }

    #[test]
    fn a_page_named_like_a_file_opens_in_its_tab() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/blob/main/data.csv", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                drain_http_request(&mut stream);
                let body = "<!doctype html><title>data.csv</title>";
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let dir = TestTempDir::new("page");
        let mut mgr = DownloadManager::with_dir(dir.path().to_path_buf());
        let source = DownloadSource { tab_id: 7, private: false };
        let headers = DownloadRequestHeaders::default();
        mgr.start_download_with_headers(url.clone(), Some("data.csv"), headers, Some(source));
        // Saving the same address on purpose still gives a file.
        mgr.start_download(url.clone(), None);
        let deadline = Instant::now() + Duration::from_secs(10);
        while mgr.has_active() && Instant::now() < deadline {
            mgr.poll();
            thread::sleep(Duration::from_millis(5));
        }
        server.join().unwrap();
        assert_eq!(mgr.take_pages(), [(7, url)]);
        assert_eq!(mgr.items().len(), 1);
        let saved = &mgr.items()[0].dest_path;
        assert!(saved.is_file());
        if cfg!(windows) {
            let zone = fs::read_to_string(format!("{}:Zone.Identifier", saved.display())).unwrap();
            assert!(zone.contains("ZoneId=3"), "{zone}");
        }
    }

    #[test]
    fn parse_content_disposition_supports_quoted_unquoted_and_rfc5987() {
        assert_eq!(
            parse_content_disposition_filename(r#"attachment; filename="report.pdf""#).as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=archive.zip").as_deref(),
            Some("archive.zip")
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename*=UTF-8''my%20file.zip")
                .as_deref(),
            Some("my file.zip")
        );
        // RFC 5987 UTF-8 multi-byte percent-encoding + precedence over basic filename.
        assert_eq!(
            parse_content_disposition_filename(
                r#"attachment; filename="fallback.pdf"; filename*=utf-8'en'caf%C3%A9%20notes.pdf"#
            )
            .as_deref(),
            Some("café notes.pdf")
        );
        // Semicolon inside quoted string must not truncate the filename.
        assert_eq!(
            parse_content_disposition_filename(r#"attachment; filename="a;b.txt""#).as_deref(),
            Some("a;b.txt")
        );
        assert_eq!(parse_content_disposition_filename("inline"), None);
        assert_eq!(
            parse_content_disposition_filename(r#"attachment; filename="""#),
            None
        );
    }

    #[test]
    fn unique_dest_path_deduplicates_collisions() {
        let dir = TestTempDir::new("unique");

        // Regular single-dot filename.
        let p0 = unique_dest_path(dir.path(), "foo.zip");
        assert_eq!(p0, dir.path().join("foo.zip"));
        File::create(&p0).unwrap();

        let p1 = unique_dest_path(dir.path(), "foo.zip");
        assert_eq!(p1, dir.path().join("foo (1).zip"));
        File::create(&p1).unwrap();

        let p2 = unique_dest_path(dir.path(), "foo.zip");
        assert_eq!(p2, dir.path().join("foo (2).zip"));

        // Active `.part` file also counts as a collision.
        File::create(part_path(&p2)).unwrap();
        let p3 = unique_dest_path(dir.path(), "foo.zip");
        assert_eq!(p3, dir.path().join("foo (3).zip"));

        // Compound multi-dot archive extension.
        let tar0 = unique_dest_path(dir.path(), "release.tar.gz");
        assert_eq!(tar0, dir.path().join("release.tar.gz"));
        File::create(&tar0).unwrap();
        let tar1 = unique_dest_path(dir.path(), "release.tar.gz");
        assert_eq!(tar1, dir.path().join("release (1).tar.gz"));

        // Regular multi-dot versioned filename.
        let ver0 = unique_dest_path(dir.path(), "app.v1.2.bin");
        File::create(&ver0).unwrap();
        let ver1 = unique_dest_path(dir.path(), "app.v1.2.bin");
        assert_eq!(ver1, dir.path().join("app.v1.2 (1).bin"));

        // Extensionless filename.
        let bare0 = unique_dest_path(dir.path(), "README");
        assert_eq!(bare0, dir.path().join("README"));
        File::create(&bare0).unwrap();
        let bare1 = unique_dest_path(dir.path(), "README");
        assert_eq!(bare1, dir.path().join("README (1)"));
    }

    #[test]
    fn format_bytes_and_item_helpers() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(840 * 1024), "840 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");

        let item = DownloadItem {
            id: 1,
            url: "https://example.com/file.bin".to_string(),
            filename: "file.bin".to_string(),
            dest_path: PathBuf::from("file.bin"),
            downloaded_bytes: 512 * 1024,
            total_bytes: Some(1024 * 1024),
            speed_bytes_per_sec: 2.0 * 1024.0 * 1024.0,
            status: DownloadStatus::Downloading,
            headers: Default::default(),
            source: None,
            suggested_filename: None,
        };
        assert!(item.is_active());
        assert_eq!(item.progress(), Some(0.5));
        assert_eq!(item.formatted_progress(), "512 KB / 1.0 MB");
        assert_eq!(item.formatted_speed(), "2.0 MB/s");
    }

    #[test]
    fn streaming_download_end_to_end_saves_file_and_cleans_part() {
        let dir = TestTempDir::new("e2e");
        // 192 KiB payload (> 3 chunks of 64 KiB) with deterministic bytes.
        let payload: Vec<u8> = (0..(192 * 1024)).map(|i| (i % 251) as u8).collect();
        let payload_server = payload.clone();

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind local tcp listener");
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            drain_http_request(&mut stream);
            let headers = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Length: {}\r\n\
                 Content-Disposition: attachment; filename=\"hello.zip\"\r\n\
                 Content-Type: application/zip\r\n\
                 Connection: close\r\n\r\n",
                payload_server.len()
            );
            stream.write_all(headers.as_bytes()).unwrap();
            for chunk in payload_server.chunks(16 * 1024) {
                stream.write_all(chunk).unwrap();
            }
            stream.flush().unwrap();
        });

        let mut mgr = DownloadManager::with_dir(dir.path().to_path_buf());
        let id = mgr.start_download(format!("http://{addr}/download?token=abc"), None);
        assert_eq!(mgr.active_count(), 1);
        assert!(mgr.has_active());

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut toasts = Vec::new();
        while mgr.has_active() && Instant::now() < deadline {
            toasts.extend(mgr.poll());
            thread::sleep(Duration::from_millis(10));
        }
        toasts.extend(mgr.poll());

        server.join().expect("server thread finished cleanly");

        assert!(!mgr.has_active());
        assert_eq!(mgr.active_count(), 0);
        assert_eq!(mgr.items().len(), 1);

        let item = &mgr.items()[0];
        assert_eq!(item.id, id);
        assert_eq!(item.filename, "hello.zip");
        assert_eq!(item.status, DownloadStatus::Completed);
        assert_eq!(item.downloaded_bytes, payload.len() as u64);
        assert_eq!(item.total_bytes, Some(payload.len() as u64));
        assert_eq!(item.progress(), Some(1.0));

        let expected_path = dir.path().join("hello.zip");
        assert_eq!(item.dest_path, expected_path);
        assert!(expected_path.is_file());
        assert!(!part_path(&expected_path).exists());

        let saved = fs::read(&expected_path).expect("read saved download");
        assert_eq!(saved, payload);

        assert!(
            toasts.iter().any(|t| t.contains("hello.zip")),
            "expected completion toast mentioning hello.zip, got: {toasts:?}"
        );
    }

    #[test]
    fn cancelling_slow_download_stops_transfer_and_removes_part() {
        let dir = TestTempDir::new("cancel");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind slow tcp listener");
        let addr = listener.local_addr().unwrap();
        let stop_server = Arc::new(AtomicBool::new(false));
        let stop_server_clone = Arc::clone(&stop_server);

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept slow client");
            drain_http_request(&mut stream);
            let total_size = 10 * 1024 * 1024;
            let headers = format!(
                "HTTP/1.1 200 OK\r\n\
                 Content-Length: {total_size}\r\n\
                 Content-Disposition: attachment; filename=\"slow.bin\"\r\n\
                 Connection: close\r\n\r\n"
            );
            if stream.write_all(headers.as_bytes()).is_err() {
                return;
            }
            let chunk = vec![0xABu8; 4096];
            while !stop_server_clone.load(Ordering::Relaxed) {
                if stream.write_all(&chunk).is_err() {
                    break;
                }
                let _ = stream.flush();
                thread::sleep(Duration::from_millis(25));
            }
        });

        let mut mgr = DownloadManager::with_dir(dir.path().to_path_buf());
        let id = mgr.start_download(format!("http://{addr}/slow.bin"), None);

        // Wait until the worker has created the `.part` file and streamed some bytes.
        let start_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < start_deadline {
            let _ = mgr.poll();
            if mgr.items()[0].downloaded_bytes > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            mgr.items()[0].downloaded_bytes > 0,
            "expected download to stream initial bytes before cancel"
        );

        let target_path = mgr.items()[0].dest_path.clone();
        mgr.cancel(id);

        let cancel_deadline = Instant::now() + Duration::from_secs(5);
        let mut toasts = Vec::new();
        while mgr.has_active() && Instant::now() < cancel_deadline {
            toasts.extend(mgr.poll());
            thread::sleep(Duration::from_millis(10));
        }
        toasts.extend(mgr.poll());

        stop_server.store(true, Ordering::Relaxed);
        let _ = server.join();

        assert!(!mgr.has_active());
        assert_eq!(mgr.items()[0].status, DownloadStatus::Cancelled);
        assert!(!target_path.exists());
        assert!(!part_path(&target_path).exists());
        assert!(
            toasts.iter().any(|t| t.contains(tr("отменена", "cancelled"))),
            "expected cancellation toast, got: {toasts:?}"
        );
    }

    #[test]
    fn http_failure_retry_and_clear_finished() {
        let dir = TestTempDir::new("retry");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind retry tcp listener");
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            // Attempt 1: 404 Not Found
            let (mut s1, _) = listener.accept().expect("accept attempt 1");
            drain_http_request(&mut s1);
            let _ = s1.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            let _ = s1.flush();

            // Attempt 2: 200 OK
            let (mut s2, _) = listener.accept().expect("accept attempt 2");
            let mut request = [0u8; 4096];
            let read = s2.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
            assert!(request.contains("cookie: session=1"), "retry lost the cookie: {request}");
            let body = b"retry-succeeded";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Disposition: attachment; filename=\"recovered.txt\"\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s2.write_all(resp.as_bytes());
            let _ = s2.write_all(body);
            let _ = s2.flush();
        });

        let mut mgr = DownloadManager::with_dir(dir.path().to_path_buf());
        let first_id = mgr.start_download_with_headers(
            format!("http://{addr}/missing.txt"),
            None,
            DownloadRequestHeaders { cookie: Some("session=1".into()), ..Default::default() },
            None,
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.has_active() && Instant::now() < deadline {
            let _ = mgr.poll();
            thread::sleep(Duration::from_millis(10));
        }
        let _ = mgr.poll();

        assert_eq!(
            mgr.items()[0].status,
            DownloadStatus::Failed("HTTP 404".to_string())
        );

        let retry_id = mgr.retry(first_id).expect("retry failed download");
        assert_ne!(retry_id, first_id);

        let deadline2 = Instant::now() + Duration::from_secs(5);
        while mgr.has_active() && Instant::now() < deadline2 {
            let _ = mgr.poll();
            thread::sleep(Duration::from_millis(10));
        }
        let _ = mgr.poll();
        server.join().expect("retry server joined");

        assert_eq!(mgr.items().len(), 1);
        assert_eq!(mgr.items()[0].id, retry_id);
        assert_eq!(mgr.items()[0].status, DownloadStatus::Completed);
        assert_eq!(
            fs::read(dir.path().join("recovered.txt")).unwrap(),
            b"retry-succeeded"
        );

        // Retrying a completed download returns None.
        assert_eq!(mgr.retry(retry_id), None);

        mgr.clear_finished();
        assert!(mgr.items().is_empty());
    }

    #[test]
    fn aggregate_progress_weights_known_active_items() {
        let mut mgr = DownloadManager::with_dir(PathBuf::from("."));
        assert_eq!(mgr.aggregate_progress(), None);

        mgr.items.push(DownloadItem {
            id: 1,
            url: "https://example.com/a.bin".into(),
            filename: "a.bin".into(),
            dest_path: PathBuf::from("a.bin"),
            downloaded_bytes: 50,
            total_bytes: Some(100),
            speed_bytes_per_sec: 0.0,
            status: DownloadStatus::Downloading,
            headers: Default::default(),
            source: None,
            suggested_filename: None,
        });
        mgr.items.push(DownloadItem {
            id: 2,
            url: "https://example.com/b.bin".into(),
            filename: "b.bin".into(),
            dest_path: PathBuf::from("b.bin"),
            downloaded_bytes: 250,
            total_bytes: Some(300),
            speed_bytes_per_sec: 0.0,
            status: DownloadStatus::Downloading,
            headers: Default::default(),
            source: None,
            suggested_filename: None,
        });
        // Completed item should not affect aggregate active progress.
        mgr.items.push(DownloadItem {
            id: 3,
            url: "https://example.com/c.bin".into(),
            filename: "c.bin".into(),
            dest_path: PathBuf::from("c.bin"),
            downloaded_bytes: 1000,
            total_bytes: Some(1000),
            speed_bytes_per_sec: 0.0,
            status: DownloadStatus::Completed,
            headers: Default::default(),
            source: None,
            suggested_filename: None,
        });

        let agg = mgr.aggregate_progress().expect("known active total");
        assert!((agg - 0.75).abs() < 1e-6);
    }

    #[test]
    fn sanitize_filename_guards_extended_windows_reserved_device_names() {
        for raw in [
            "CON .txt",
            "NUL   .bin",
            "COM0.txt",
            "LPT0.log",
            "CONIN$.txt",
            "CONOUT$.bin",
            "COM\u{00B9}.txt",
            "COM\u{00B2}.txt",
            "COM\u{00B3}.txt",
            "LPT\u{00B9}.txt",
            "LPT\u{00B2}.txt",
            "LPT\u{00B3}.txt",
        ] {
            let sanitized = sanitize_filename(raw);
            assert!(
                sanitized.starts_with('_'),
                "expected reserved name {raw:?} to be prefixed with '_', got {sanitized:?}"
            );
        }
    }

    #[test]
    fn user_agent_and_referer_policy_enforce_privacy_and_ascii_safety() {
        assert_eq!(sanitize_user_agent(None), "Wooble/0.1");
        assert_eq!(sanitize_user_agent(Some("  ")), "Wooble/0.1");
        assert_eq!(sanitize_user_agent(Some("Wooble/1.0")), "Wooble/1.0");
        assert_eq!(sanitize_user_agent(Some("Bad\r\nX-Injected: 1")), "Wooble/0.1");
        assert_eq!(sanitize_user_agent(Some("Wooble/🚀")), "Wooble/0.1");

        // HTTPS -> HTTP downgrade must drop Referer completely.
        assert_eq!(
            compute_referer(Some("https://secret.example/path?k=1#frag"), "http://cdn.example/f.bin"),
            None
        );
        // Cross-origin HTTPS -> HTTPS sends origin only.
        assert_eq!(
            compute_referer(
                Some("https://user:pass@secret.example/private/page?token=abc#h"),
                "https://cdn.other.example/file.zip"
            ).as_deref(),
            Some("https://secret.example/")
        );
        // Same-origin preserves path & query while stripping credentials and fragment.
        assert_eq!(
            compute_referer(
                Some("https://user:pass@app.example/docs/1?tab=2#top"),
                "https://app.example/files/a.zip"
            ).as_deref(),
            Some("https://app.example/docs/1?tab=2")
        );
        // Non-HTTP(S) referers are never sent.
        assert_eq!(compute_referer(Some("file:///C:/secret.html"), "https://a.example/f"), None);
        assert_eq!(compute_referer(Some("wooble://history"), "https://a.example/f"), None);
    }

    #[test]
    fn redirect_trims_referer_strips_cross_origin_cookie_and_handles_non_ascii_ua() {
        let dir = TestTempDir::new("redirect_policy");
        let target_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin_addr = origin_listener.local_addr().unwrap();

        let target_server = thread::spawn(move || {
            let (mut stream, _) = target_listener.accept().unwrap();
            let mut req = [0u8; 4096];
            let n = stream.read(&mut req).unwrap();
            let req_text = String::from_utf8_lossy(&req[..n]).to_ascii_lowercase();
            assert!(!req_text.contains("cookie:"), "cross-origin redirect leaked cookie: {req_text}");
            assert!(
                !req_text.contains("referer:"),
                "https referer must not be sent over plaintext http: {req_text}"
            );
            let body = b"redirected-ok";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        });

        let origin_server = thread::spawn(move || {
            let (mut stream, _) = origin_listener.accept().unwrap();
            let mut req = [0u8; 4096];
            let n = stream.read(&mut req).unwrap();
            let req_text = String::from_utf8_lossy(&req[..n]).to_ascii_lowercase();
            assert!(req_text.contains("cookie: sid=secret"), "initial request missing cookie: {req_text}");
            assert!(req_text.contains("user-agent: wooble/0.1"), "bad UA should fall back: {req_text}");
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://{target_addr}/final.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });

        let mut mgr = DownloadManager::with_dir(dir.path().to_path_buf());
        mgr.start_download_with_headers(
            format!("http://{origin_addr}/start.bin"),
            Some("custom-name.bin"),
            DownloadRequestHeaders {
                cookie: Some("sid=secret".into()),
                user_agent: Some("Bad\r\nUA 🚀".into()),
                referer: Some("https://private.example/secret/path".into()),
            },
            None,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while mgr.has_active() && Instant::now() < deadline {
            mgr.poll();
            thread::sleep(Duration::from_millis(10));
        }
        mgr.poll();
        origin_server.join().unwrap();
        target_server.join().unwrap();

        assert_eq!(mgr.items()[0].status, DownloadStatus::Completed);
        assert_eq!(mgr.items()[0].filename, "custom-name.bin");
        assert_eq!(fs::read(dir.path().join("custom-name.bin")).unwrap(), b"redirected-ok");
    }

    #[test]
    fn clear_cookies_and_retry_preserves_suggested_filename() {
        let dir = TestTempDir::new("clear_cookies_retry");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let (mut s1, _) = listener.accept().unwrap();
            drain_http_request(&mut s1);
            let _ = s1.write_all(
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );

            let (mut s2, _) = listener.accept().unwrap();
            let mut req = [0u8; 4096];
            let n = s2.read(&mut req).unwrap();
            let req_text = String::from_utf8_lossy(&req[..n]).to_ascii_lowercase();
            assert!(!req_text.contains("cookie:"), "cleared cookie must not be re-sent: {req_text}");
            let body = b"ok";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s2.write_all(resp.as_bytes());
            let _ = s2.write_all(body);
        });

        let mut mgr = DownloadManager::with_dir(dir.path().to_path_buf());
        let id = mgr.start_download_with_headers(
            format!("http://{addr}/blob"),
            Some("suggested-report.pdf"),
            DownloadRequestHeaders {
                cookie: Some("auth=secret".into()),
                ..Default::default()
            },
            None,
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.has_active() && Instant::now() < deadline {
            mgr.poll();
            thread::sleep(Duration::from_millis(10));
        }
        mgr.poll();
        assert!(matches!(mgr.items()[0].status, DownloadStatus::Failed(_)));

        mgr.clear_cookies();
        mgr.retry(id).expect("retry");

        let deadline = Instant::now() + Duration::from_secs(5);
        while mgr.has_active() && Instant::now() < deadline {
            mgr.poll();
            thread::sleep(Duration::from_millis(10));
        }
        mgr.poll();
        server.join().unwrap();

        assert_eq!(mgr.items()[0].status, DownloadStatus::Completed);
        assert_eq!(mgr.items()[0].filename, "suggested-report.pdf");
        assert!(dir.path().join("suggested-report.pdf").is_file());
    }

    #[test]
    fn finalize_part_file_does_not_overwrite_existing_file() {
        let dir = TestTempDir::new("no_clobber");
        let existing = dir.path().join("report.bin");
        fs::write(&existing, b"original-data").unwrap();
        let part = dir.path().join("report.bin.part");
        fs::write(&part, b"new-download").unwrap();

        let (final_dest, final_name) =
            finalize_part_file(dir.path(), &part, existing.clone(), "report.bin").unwrap();

        assert_eq!(fs::read(&existing).unwrap(), b"original-data");
        assert_eq!(final_name, "report (1).bin");
        assert_eq!(final_dest, dir.path().join("report (1).bin"));
        assert_eq!(fs::read(&final_dest).unwrap(), b"new-download");
        assert!(!part.exists());
    }
}
