//! Web engine abstraction for Wooble.
//!
//! Isolates the rendering engine behind [`WebEngineBackend`] so UI, tab hibernation,
//! and `wooble-lang` build in seconds without recompiling `servo` (`0.9.0`).
//! Enable `--features servo-backend` for live Servo 0.9.0 rendering via
//! `SoftwareRenderingContext` (zero Chromium/WebView2 GPU-process overhead).

#[cfg(feature = "servo-backend")]
mod frame_gl;
mod host_gl;
pub use host_gl::{capture_host_gl_context, restore_host_gl_context};
#[cfg(feature = "servo-backend")]
mod hardware_context;
#[cfg(feature = "servo-backend")]
pub mod private_ipc;
#[cfg(feature = "servo-backend")]
pub mod servo_backend;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub use wooble_types::RendererMode;
use wooble_types::{CosmeticFilter, RequestFilter, RuleDecision, TabOpenFilter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendKind {
    /// Lightweight built-in stub/preview renderer used while developing UI & DSL.
    PreviewStub,
    /// Real Servo (`0.9.0`) engine with one offscreen GL context per tab.
    Servo,
}

#[derive(Debug, Clone)]
pub struct SurfaceInfo {
    pub tab_id: u64,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub js_enabled: bool,
    pub loaded: bool,
    pub renderer: RendererMode,
    pub private: bool,
}

/// Frame produced by the web engine: a texture shared with the window's GL context when `texture`
/// is set, otherwise CPU-resident RGBA8 (uploaded to egui ONLY when `generation` increments).
#[derive(Debug, Clone)]
pub struct FrameBuffer {
    pub width: u32,
    pub height: u32,
    /// Top-down premultiplied RGBA8. Empty when the frame lives in `texture`.
    pub rgba: Vec<u8>,
    /// GL texture name, valid in the window's GL context and owned by the engine.
    pub texture: Option<std::num::NonZeroU32>,
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineCursor {
    #[default]
    Default,
    Pointer,
    Text,
    Wait,
    Grab,
    Grabbing,
    NotAllowed,
    Crosshair,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineMouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineModifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineKey {
    Char(String),
    Enter,
    Backspace,
    Delete,
    Tab,
    Escape,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
}

/// Normalized pointer, wheel, and keyboard input forwarded from the native UI into a tab's view.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineInput {
    MouseMove {
        x: f32,
        y: f32,
    },
    MouseDown {
        x: f32,
        y: f32,
        button: EngineMouseButton,
        modifiers: EngineModifiers,
    },
    MouseUp {
        x: f32,
        y: f32,
        button: EngineMouseButton,
        modifiers: EngineModifiers,
    },
    Scroll {
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    },
    KeyDown {
        key: EngineKey,
        modifiers: EngineModifiers,
    },
    KeyUp {
        key: EngineKey,
        modifiers: EngineModifiers,
    },
    TextInput(String),
    Copy,
    Cut,
    Paste,
    ImePreedit(String),
    ImeCommit(String),
}

/// Web field bounds in physical pixels relative to the view.
#[derive(Debug, Clone, Copy)]
pub struct ImeArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub password: bool,
}

/// A Servo context menu anchored in physical pixels relative to its web view.
#[derive(Debug, Clone)]
pub struct PageContextMenu {
    pub tab_id: u64,
    pub x: i32,
    pub y: i32,
    pub link_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageDialogKind {
    Alert,
    Confirm,
    Prompt { default: String },
}

#[derive(Debug, Clone)]
pub struct PageDialog {
    pub id: u64,
    pub tab_id: u64,
    pub message: String,
    pub kind: PageDialogKind,
}

pub enum PageDialogResponse {
    Accept(String),
    Cancel,
}

#[derive(Debug, Clone)]
pub struct PageSelectOption {
    pub id: usize,
    pub label: String,
    pub disabled: bool,
}

#[derive(Debug, Clone)]
pub enum PageSelectItem {
    Option(PageSelectOption),
    Group { label: String, options: Vec<PageSelectOption> },
}

#[derive(Debug, Clone)]
pub struct PageSelect {
    pub id: u64,
    pub tab_id: u64,
    // Element bounds in physical pixels relative to the web view.
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub items: Vec<PageSelectItem>,
    pub selected: Vec<usize>,
    pub multiple: bool,
}

#[derive(Debug, Clone)]
pub struct PageFilePicker {
    pub id: u64,
    pub tab_id: u64,
    pub extensions: Vec<String>,
    pub current_paths: Vec<PathBuf>,
    pub multiple: bool,
    pub directory: bool,
}

#[derive(Debug, Clone)]
pub struct PagePermissionRequest {
    pub id: u64,
    pub tab_id: u64,
    pub feature: String,
}

#[derive(Debug, Clone)]
pub struct PageAuthRequest {
    pub id: u64,
    pub tab_id: u64,
    pub url: String,
    pub for_proxy: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DownloadHeaders {
    pub cookie: Option<String>,
    pub user_agent: Option<String>,
    pub referer: Option<String>,
}

/// Real subsystem memory breakdown reported by Servo's memory profiler.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineMemoryReport {
    pub total_explicit_bytes: u64,
    pub js_bytes: u64,
    pub webrender_bytes: u64,
    pub image_cache_bytes: u64,
    pub http_cache_bytes: u64,
    pub dom_layout_bytes: u64,
    pub resident_bytes: u64,
    pub top_entries: Vec<(String, u64)>,
    /// JS, DOM and layout bytes per set of pages: one script thread may serve several URLs.
    pub page_bytes: Vec<(Vec<String>, u64)>,
}

/// Asynchronous notifications emitted by the web engine back to `BrowserCore`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    NewViewRequested {
        opener_id: u64,
        background: bool,
    },
    UrlChanged {
        tab_id: u64,
        url: String,
        /// The page swapped the current history entry (`replaceState`, `location.replace`).
        replaced: bool,
    },
    TitleChanged {
        tab_id: u64,
        title: String,
    },
    LoadStatusChanged {
        tab_id: u64,
        loading: bool,
    },
    PageLoaded {
        tab_id: u64,
        url: String,
    },
    FaviconChanged {
        tab_id: u64,
        rgba: Option<std::sync::Arc<[u8]>>,
    },
    CursorChanged {
        tab_id: u64,
        cursor: EngineCursor,
    },
    FrameReady {
        tab_id: u64,
    },
    NetworkObserved {
        url: String,
        host: String,
        resource_type: String,
        is_third_party: bool,
        decision: RuleDecision,
        /// Seen in the private browsing process.
        private: bool,
    },
    DownloadRequested {
        tab_id: u64,
        url: String,
        suggested_filename: Option<String>,
        headers: DownloadHeaders,
    },
    AudioStateChanged {
        tab_id: u64,
        playing: bool,
    },
    FullscreenChanged {
        tab_id: u64,
        fullscreen: bool,
    },
    StatusTextChanged {
        tab_id: u64,
        text: Option<String>,
    },
    FormDirtyChanged {
        tab_id: u64,
        dirty: bool,
    },
    /// The page tried to open a window or start another download without a click.
    AutoActionBlocked {
        tab_id: u64,
        download: bool,
    },
    Crashed {
        tab_id: u64,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageInjection {
    Css(String),
    JavaScript(String),
}

#[derive(Clone, Copy)]
pub enum FindDirection {
    First,
    Next,
    Previous,
}

pub struct PageFindResult {
    pub current: usize,
    pub total: usize,
}

/// Core engine interface so Servo (and future backends) plug in cleanly.
pub trait WebEngineBackend {
    fn kind(&self) -> BackendKind;
    fn name(&self) -> &'static str;
    fn create_view(&mut self, tab_id: u64, url: &str, width: u32, height: u32, js_enabled: bool);
    /// Accept a pending auxiliary view while preserving its Servo browsing context.
    fn accept_new_view(&mut self, _opener_id: u64, _tab_id: u64) -> bool {
        false
    }
    fn diagnostics(&self, _id: u64) -> Vec<String> { vec![] }
    fn clear_diagnostics(&mut self, _id: u64) {}
    fn probe_page(&mut self, _id: u64) {}
    fn destroy_view(&mut self, tab_id: u64);
    fn navigate(&mut self, tab_id: u64, url: &str);
    /// The next load of `url` is a page even though its name looks like a file.
    fn open_as_page(&mut self, _tab_id: u64, _url: &str) {}
    fn reload(&mut self, tab_id: u64) {
        let _ = tab_id;
    }
    fn go_back(&mut self, tab_id: u64) {
        let _ = tab_id;
    }
    fn go_forward(&mut self, tab_id: u64) {
        let _ = tab_id;
    }
    fn set_page_zoom(&mut self, _tab_id: u64, _zoom: f32) {}
    fn resize(&mut self, tab_id: u64, width: u32, height: u32);
    fn set_scale_factor(&mut self, tab_id: u64, scale: f32) {
        let _ = (tab_id, scale);
    }
    fn set_focused(&mut self, tab_id: u64, focused: bool) {
        let _ = (tab_id, focused);
    }
    fn set_dark_mode(&mut self, dark: bool) {
        let _ = dark;
    }
    /// Size of the screen and the window's `[x, y, width, height]` in physical pixels, which pages
    /// read as `screen.*`, `outerWidth` and `screenX`. Zeros until the first call.
    fn set_screen(&mut self, size: [i32; 2], window: [i32; 4]) {
        let _ = (size, window);
    }
    fn set_js_enabled(&mut self, tab_id: u64, enabled: bool);
    /// Choose the low-power (`Software`, default) or high-performance (`Gpu`) adapter for a tab.
    fn set_tab_renderer(&mut self, _tab_id: u64, _mode: RendererMode) {}
    /// Mark a tab as belonging to an isolated in-window Private Workspace before `create_view`.
    fn set_tab_private(&mut self, _tab_id: u64, _private: bool) {}
    /// Sync active `.wbl` script source and path for any isolated child engine workers.
    fn set_script_context(&mut self, _source: &str, _config_path: Option<&Path>) {}
    /// Tear down the isolated private engine session, erasing cookies, storage, and cache.
    fn reset_private_session(&mut self) {}
    /// Set a per-tab User-Agent override before navigating or creating a view.
    fn set_tab_user_agent(&mut self, _tab_id: u64, _user_agent: Option<String>) {}
    /// Register CSS/JS content to inject early during page load (`UserContentManager` + `UserScript`).
    fn set_early_page_content(&mut self, _tab_id: u64, _content: Vec<PageInjection>) {}
    fn inject_page_content(&mut self, _tab_id: u64, _url: &str, _content: Vec<PageInjection>) {}
    /// Run JavaScript on the page and receive the text it returns. Nothing arrives after an error.
    fn run_page_script(&mut self, _tab_id: u64, _source: String) -> Option<std::sync::mpsc::Receiver<String>> {
        None
    }
    fn find_in_page(
        &mut self,
        _tab_id: u64,
        _query: &str,
        _direction: FindDirection,
    ) -> Option<std::sync::mpsc::Receiver<PageFindResult>> {
        None
    }
    fn send_input(&mut self, tab_id: u64, input: EngineInput) {
        let _ = (tab_id, input);
    }
    /// Register a callback invoked from engine worker threads when new frames or events arrive.
    fn set_repaint_waker(&mut self, _waker: std::sync::Arc<dyn Fn() + Send + Sync>) {}
    fn set_request_filter(&mut self, filter: Option<RequestFilter>) {
        let _ = filter;
    }
    fn set_tab_open_filter(&mut self, filter: Option<TabOpenFilter>) {
        let _ = filter;
    }
    fn set_cosmetic_filter(&mut self, filter: Option<CosmeticFilter>) {
        let _ = filter;
    }
    /// Inform the engine which tab IDs are currently visible on screen (Primary + optional Split).
    /// Hidden/background views skip expensive `paint()` and `read_to_image()` readbacks until shown.
    fn set_visible_views(&mut self, _visible_ids: &[u64]) {}
    /// Configure persistent profile directory for cookies, storage, and disk HTTP cache.
    fn set_profile_dir(&mut self, _dir: Option<PathBuf>) {}
    /// Inform the engine of the user's configured RAM budget (MiB) for GC/cache tuning.
    fn set_ram_budget_mib(&mut self, _budget_mib: Option<u64>) {}
    /// Return OS PIDs of any auxiliary child engine processes (e.g. Private Workspace worker).
    fn auxiliary_pids(&self) -> Vec<u32> {
        Vec::new()
    }
    /// Pause active media playback in a tab (used when `suspend_media_in_bg` is enabled).
    fn pause_media(&mut self, _tab_id: u64) {}
    /// Toggle distraction-free Reader Mode on a live web document without reloading.
    fn toggle_reader_mode(&mut self, _tab_id: u64, _dark_mode: bool) {}
    /// Exit DOM fullscreen mode for a tab.
    fn exit_fullscreen(&mut self, _tab_id: u64) {}
    /// Request an asynchronous subsystem memory breakdown from the engine.
    fn request_memory_report(&mut self) {}
    /// Latest completed memory breakdown from `request_memory_report()`.
    fn memory_report(&self) -> Option<EngineMemoryReport> {
        None
    }
    /// Retrieve a compact downscaled RGBA preview captured when a tab was hidden.
    fn cached_hidden_preview(&self, _tab_id: u64) -> Option<(u32, u32, Vec<u8>)> {
        None
    }
    fn clear_http_cache(&mut self) {}
    /// Erase cookies and everything else sites have stored in the profile. What Servo cannot erase
    /// while it runs goes before its next start.
    fn clear_site_data(&mut self) -> std::io::Result<()> {
        Ok(())
    }
    /// Trigger aggressive engine memory reclamation: SpiderMonkey GC across script threads/workers,
    /// inactive image cache purge, hidden tab bfcache clear, and HTTP cache eviction.
    fn trigger_memory_pressure(&mut self) {
        self.clear_http_cache();
    }
    fn cached_scroll_y(&self, _tab_id: u64) -> f32 { 0.0 }
    fn restore_scroll_after_load(&mut self, _tab_id: u64, _y: f32) {}
    fn active_view_count(&self) -> usize;
    fn view_info(&self, tab_id: u64) -> Option<&SurfaceInfo>;
    fn frame_buffer(&self, tab_id: u64) -> Option<&FrameBuffer> {
        let _ = tab_id;
        None
    }
    fn ime_area(&self, _tab_id: u64) -> Option<ImeArea> {
        None
    }
    fn context_menu(&self) -> Option<PageContextMenu> {
        None
    }
    fn dismiss_context_menu(&mut self) {}
    fn page_dialog(&self) -> Option<PageDialog> {
        None
    }
    fn respond_to_page_dialog(&mut self, _id: u64, _response: PageDialogResponse) {}
    fn page_select(&self) -> Option<PageSelect> {
        None
    }
    fn respond_to_page_select(&mut self, _id: u64, _selection: Option<Vec<usize>>) {}
    fn page_file_picker(&self) -> Option<PageFilePicker> {
        None
    }
    fn respond_to_file_picker(&mut self, _id: u64, _paths: Option<Vec<PathBuf>>) {}
    fn page_permission(&self) -> Option<PagePermissionRequest> {
        None
    }
    fn respond_to_permission(&mut self, _id: u64, _allow: bool) {}
    fn page_auth(&self) -> Option<PageAuthRequest> {
        None
    }
    fn respond_to_auth(&mut self, _id: u64, _credentials: Option<(String, String)>) {}
    fn drain_events(&mut self) -> Vec<EngineEvent> {
        Vec::new()
    }
    fn has_pending_activity(&self) -> bool {
        false
    }
    /// The earliest time a queued viewport resize needs to be applied.
    fn next_resize_deadline(&self) -> Option<Instant> {
        None
    }
    fn tick(&mut self);
}

/// Returns `true` when a URL is an internal Wooble UI page (`wooble://...` or start page)
/// that should be rendered natively by `wooble-ui` instead of fetching over the network.
pub fn is_internal_url(url: &str) -> bool {
    url.starts_with("wooble://")
        || url == "https://wooble.dev/start"
        || url == "https://wooble.dev/newtab"
}

/// Detect whether a top-level navigation URL points directly to a downloadable binary/archive/document
/// (e.g. `.zip`, `.pdf`, `.exe`, `.msi`, `.7z`, `.tar.gz`) and return its suggested filename.
pub fn is_likely_download_url(url: &str) -> Option<String> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return None;
    }
    let without_scheme = url.split_once("://").map(|(_, r)| r)?;
    let path_part = without_scheme
        .find('/')
        .map(|i| &without_scheme[i..])
        .unwrap_or("");
    let clean_path = path_part.split(['?', '#']).next().unwrap_or("");
    let segment = clean_path.rsplit('/').next().unwrap_or("");
    if !segment.is_empty() && segment.contains('.') {
        let lower = segment.to_ascii_lowercase();
        const DOWNLOAD_EXTS: &[&str] = &[
            ".zip", ".7z", ".rar", ".tar", ".tar.gz", ".tgz", ".tar.xz", ".tar.bz2", ".tar.zst",
            ".gz", ".xz", ".bz2", ".zst", ".pdf", ".exe", ".msi", ".msix", ".dmg", ".pkg", ".deb",
            ".rpm", ".appimage", ".apk", ".iso", ".img", ".bin", ".torrent", ".epub", ".doc", ".docx",
            ".xls", ".xlsx", ".ppt", ".pptx", ".csv", ".mp3", ".flac", ".wav", ".ogg", ".mp4", ".mkv",
            ".mov", ".avi",
        ];

        if DOWNLOAD_EXTS.iter().any(|ext| lower.ends_with(ext)) {
            return Some(percent_decode_simple(segment));
        }
    }

    // Also recognize explicit attachment disposition query parameters (common on S3/CDN signed URLs).
    if let Some((_, query)) = path_part.split_once('?') {
        let query_no_frag = query.split('#').next().unwrap_or(query);
        for pair in query_no_frag.split('&') {
            if let Some((key, val)) = pair.split_once('=') {
                let key_lower = key.to_ascii_lowercase();
                if key_lower == "response-content-disposition"
                    || key_lower == "content-disposition"
                {
                    let decoded = percent_decode_query(val);
                    if decoded.to_ascii_lowercase().contains("attachment") {
                        if let Some(name) = extract_disposition_filename(&decoded) {
                            return Some(name);
                        }
                        if !segment.is_empty() {
                            return Some(percent_decode_simple(segment));
                        }
                        return Some("download.bin".to_string());
                    }
                }
            }
        }
    }

    None
}

fn extract_disposition_filename(disposition: &str) -> Option<String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in disposition.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some(q) => {
                if ch == '\\' && q == '"' {
                    escaped = true;
                } else if ch == q {
                    quote = None;
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                ';' => {
                    parts.push(&disposition[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            },
        }
    }
    parts.push(&disposition[start..]);

    let mut fallback_filename: Option<String> = None;
    for raw_part in parts {
        let Some((raw_key, raw_val)) = raw_part.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();
        if key.eq_ignore_ascii_case("filename*") {
            let trimmed = unquote_disposition_value(val);
            // RFC 5987 format: charset'language'percent-encoded-value
            let encoded = trimmed
                .split_once('\'')
                .and_then(|(_, rest)| rest.split_once('\''))
                .map(|(_, value)| value)
                .unwrap_or(&trimmed);
            let decoded = percent_decode_simple(encoded);
            if !decoded.is_empty() {
                return Some(decoded);
            }
        } else if key.eq_ignore_ascii_case("filename") && fallback_filename.is_none() {
            let name = unquote_disposition_value(val);
            if !name.is_empty() {
                fallback_filename = Some(name);
            }
        }
    }
    fallback_filename
}

fn unquote_disposition_value(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        let inner = &trimmed[1..trimmed.len() - 1];
        if trimmed.starts_with('"') {
            let mut out = String::with_capacity(inner.len());
            let mut chars = inner.chars();
            while let Some(ch) = chars.next() {
                if ch == '\\'
                    && let Some(next) = chars.next()
                {
                    out.push(next);
                } else {
                    out.push(ch);
                }
            }
            return out.trim().to_string();
        }
        return inner.trim().to_string();
    }
    trimmed.to_string()
}

fn percent_decode_simple(input: &str) -> String {
    percent_decode(input, false)
}

fn percent_decode_query(input: &str) -> String {
    percent_decode(input, true)
}

fn percent_decode(input: &str, plus_as_space: bool) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if plus_as_space && bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_string())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Fast zero-GPU-overhead preview backend for instant development & testing.
#[derive(Default)]
pub struct StubEngine {
    views: HashMap<u64, SurfaceInfo>,
    user_agents: HashMap<u64, String>,
    early_content: HashMap<u64, Vec<PageInjection>>,
    renderers: HashMap<u64, RendererMode>,
    private_tabs: HashSet<u64>,
    pub private_resets: usize,
}

impl StubEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn user_agent(&self, tab_id: u64) -> Option<&str> {
        self.user_agents.get(&tab_id).map(String::as_str)
    }

    pub fn early_content(&self, tab_id: u64) -> &[PageInjection] {
        self.early_content.get(&tab_id).map_or(&[], Vec::as_slice)
    }

    pub fn renderer(&self, tab_id: u64) -> RendererMode {
        self.renderers.get(&tab_id).copied().unwrap_or_default()
    }
}

impl WebEngineBackend for StubEngine {
    fn kind(&self) -> BackendKind {
        BackendKind::PreviewStub
    }

    fn name(&self) -> &'static str {
        "Servo Bridge (Preview — run with --features servo-backend)"
    }

    fn create_view(&mut self, tab_id: u64, url: &str, width: u32, height: u32, js_enabled: bool) {
        let renderer = self.renderers.get(&tab_id).copied().unwrap_or_default();
        let private = self.private_tabs.contains(&tab_id);
        self.views.insert(
            tab_id,
            SurfaceInfo {
                tab_id,
                url: url.to_string(),
                width,
                height,
                js_enabled,
                loaded: true,
                renderer,
                private,
            },
        );
    }

    fn destroy_view(&mut self, tab_id: u64) {
        self.views.remove(&tab_id);
        self.user_agents.remove(&tab_id);
        self.early_content.remove(&tab_id);
        self.renderers.remove(&tab_id);
        self.private_tabs.remove(&tab_id);
    }

    fn navigate(&mut self, tab_id: u64, url: &str) {
        if let Some(view) = self.views.get_mut(&tab_id) {
            view.url = url.to_string();
            view.loaded = true;
        }
    }

    fn resize(&mut self, tab_id: u64, width: u32, height: u32) {
        if let Some(view) = self.views.get_mut(&tab_id) {
            view.width = width;
            view.height = height;
        }
    }

    fn set_js_enabled(&mut self, tab_id: u64, enabled: bool) {
        if let Some(view) = self.views.get_mut(&tab_id) {
            view.js_enabled = enabled;
        }
    }

    fn set_tab_renderer(&mut self, tab_id: u64, mode: RendererMode) {
        self.renderers.insert(tab_id, mode);
        if let Some(view) = self.views.get_mut(&tab_id) {
            view.renderer = mode;
        }
    }

    fn set_tab_private(&mut self, tab_id: u64, private: bool) {
        if private {
            self.private_tabs.insert(tab_id);
        } else {
            self.private_tabs.remove(&tab_id);
        }
        if let Some(view) = self.views.get_mut(&tab_id) {
            view.private = private;
        }
    }

    fn reset_private_session(&mut self) {
        self.private_resets += 1;
        let ids: Vec<u64> = self.private_tabs.drain().collect();
        for id in ids {
            self.views.remove(&id);
            self.user_agents.remove(&id);
            self.early_content.remove(&id);
            self.renderers.remove(&id);
        }
    }

    fn set_tab_user_agent(&mut self, tab_id: u64, user_agent: Option<String>) {
        match user_agent {
            Some(ua) => {
                self.user_agents.insert(tab_id, ua);
            }
            None => {
                self.user_agents.remove(&tab_id);
            }
        }
    }

    fn set_early_page_content(&mut self, tab_id: u64, content: Vec<PageInjection>) {
        if content.is_empty() {
            self.early_content.remove(&tab_id);
        } else {
            self.early_content.insert(tab_id, content);
        }
    }

    fn active_view_count(&self) -> usize {
        self.views.len()
    }

    fn view_info(&self, tab_id: u64) -> Option<&SurfaceInfo> {
        self.views.get(&tab_id)
    }

    fn tick(&mut self) {}
}

pub fn create_default_backend() -> Box<dyn WebEngineBackend> {
    create_backend(false)
}

pub fn create_backend(temporary_storage: bool) -> Box<dyn WebEngineBackend> {
    create_backend_with_profile(temporary_storage, None)
}

pub fn create_backend_with_profile(
    temporary_storage: bool,
    profile_dir: Option<PathBuf>,
) -> Box<dyn WebEngineBackend> {
    #[cfg(feature = "servo-backend")]
    {
        let mut engine = servo_backend::ServoEngine::with_temporary_storage(temporary_storage);
        engine.set_profile_dir(profile_dir);
        Box::new(engine)
    }
    #[cfg(not(feature = "servo-backend"))]
    {
        let _ = (temporary_storage, profile_dir);
        Box::new(StubEngine::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_download_urls_and_ignores_regular_pages() {
        assert_eq!(
            is_likely_download_url("https://example.org/files/wooble%20v0.1.zip?dl=1"),
            Some("wooble v0.1.zip".to_string())
        );
        assert_eq!(
            is_likely_download_url("https://cdn.example.org/docs/manual.PDF#page=2"),
            Some("manual.PDF".to_string())
        );
        assert_eq!(
            is_likely_download_url("https://releases.example.org/app-setup.exe"),
            Some("app-setup.exe".to_string())
        );
        assert_eq!(
            is_likely_download_url(
                "https://cdn.example.org/object/abc123?response-content-disposition=attachment%3B%20filename%3D%22report.csv%22"
            ),
            Some("report.csv".to_string())
        );
        assert_eq!(is_likely_download_url("https://example.org/index.html"), None);
        assert_eq!(is_likely_download_url("https://docs.rs/servo"), None);
        assert_eq!(is_likely_download_url("wooble://start"), None);
    }

    #[test]
    fn percent_decode_query_and_quoted_disposition_filenames() {
        assert_eq!(
            is_likely_download_url("https://example.org/files/c++.zip"),
            Some("c++.zip".to_string())
        );
        assert_eq!(
            is_likely_download_url(
                "https://cdn.example.org/obj?response-content-disposition=attachment%3B+filename%3D%22my+report.csv%22"
            ),
            Some("my report.csv".to_string())
        );
        assert_eq!(
            is_likely_download_url(
                "https://cdn.example.org/obj?response-content-disposition=attachment%3B%20filename%3D%22a%3Bb.csv%22%3B%20size%3D42"
            ),
            Some("a;b.csv".to_string())
        );
        assert_eq!(
            is_likely_download_url(
                "https://cdn.example.org/obj?content-disposition=attachment%3B+filename*%3DUTF-8%27%27hello%2520world.pdf"
            ),
            Some("hello world.pdf".to_string())
        );
        assert_eq!(percent_decode_simple("a+b%20c"), "a+b c");
        assert_eq!(percent_decode_query("a+b%20c"), "a b c");
    }

    #[test]
    fn injected_scripts_avoid_global_markers_and_enforce_guards() {
        for (name, src) in [
            ("observe.js", include_str!("observe.js")),
            ("svg_fix.js", include_str!("svg_fix.js")),
            ("youtube_ads.js", include_str!("youtube_ads.js")),
            ("youtube_search.js", include_str!("youtube_search.js")),
            ("reader_mode.js", include_str!("reader_mode.js")),
        ] {
            assert!(
                !src.contains("Symbol.for("),
                "{name} must not expose probeable Symbol.for markers"
            );
        }
        let reader = include_str!("reader_mode.js");
        assert!(!reader.contains("window.__WOOBLE_READER_"));
        assert!(!reader.contains("window.__wooble_reader_prev_scroll"));
        assert!(reader.contains("if (!document.body) return;"));
        assert!(reader.contains("html.__wooble_reader_active > body > :not(#${ROOT_ID})"));

        let google = include_str!("google_search.js");
        assert!(google.contains(r"/^www\.google\.(com|[a-z]{2}|co\.[a-z]{2}|com\.[a-z]{2})$/"));

        let yt_ads = include_str!("youtube_ads.js");
        assert!(yt_ads.contains("window !== window.top"));
        assert!(yt_ads.contains("document.hidden"));
    }
}

