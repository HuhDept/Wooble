//! Real Servo 0.9.0 engine backend using one offscreen GL context per tab.
//!
//! Architecture highlights:
//! - **Zero Chromium/WebView2 GPU process overhead:** renders each active tab into an
//!   offscreen GL context and only updates the `FrameBuffer` when Servo signals
//!   `notify_new_frame_ready`, so static pages cost nothing.
//! - **True hibernation memory reclamation:** calling `destroy_view(tab_id)` drops both
//!   Servo's `WebView` (closing its constellation pipeline and display lists) and its
//!   rendering context.
//! - **Live `.wbl` bytecode ad/tracker blocking:** `RequestGate` evaluates every HTTP/HTTPS
//!   request through the live `wooble-lang` `RequestFilter` on Servo's network threads, and
//!   `WebViewDelegate::load_web_resource` cancels the blocked ones.

mod backend;
mod convert;
mod delegate;
mod lifecycle;
#[cfg(test)]
mod tests;
mod request_gate;
mod user_content;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use dpi::PhysicalSize;
use euclid::Scale;
use servo::profile_traits::mem::{MemoryReportResult, ReportKind};
use servo::user_contents::UserStyleSheet;
use servo::{
    AuthenticationRequest, ClipboardAction, CompositionEvent, CompositionState, ContextMenu,
    CookieSource, CreateNewWebViewRequest, Cursor, DevicePoint,
    EmbedderControl, EmbedderControlId, EventLoopWaker, FilePicker, GenericCallback, ImeEvent,
    InputEvent, InputEventId, InputEventResult, JSValue, Key, KeyState, KeyboardEvent, LoadStatus,
    MediaSessionActionType, MediaSessionEvent, MediaSessionPlaybackState, Modifiers, MouseButton,
    MouseButtonAction, MouseButtonEvent, MouseMoveEvent, NamedKey,
    PermissionRequest, PixelFormat, RenderingContext, SelectElement, SelectElementOption,
    SelectElementOptionOrOptgroup, Servo, ServoBuilder, SimpleDialog, SoftwareRenderingContext,
    StorageType, Theme, UserContentManager, UserScript, WebResourceLoad, WebResourceResponse,
    WebView, WebViewBuilder, WebViewDelegate, WebViewId, WheelDelta, WheelEvent, WheelMode,
};
use url::Url;
use wooble_types::{
    Action, CosmeticFilter, RendererMode, RequestFilter, RequestInfo, RuleDecision, TabOpenFilter,
    TabSnapshot, extract_host,
};

use crate::frame_gl::FrameReader;
use crate::hardware_context::HardwareRenderingContext;
use crate::private_ipc::PrivateWorkerProxy;

use crate::{
    BackendKind, DownloadHeaders, EngineCursor, EngineEvent, EngineInput, EngineKey,
    EngineMemoryReport, EngineModifiers, EngineMouseButton, FindDirection, FrameBuffer, ImeArea,
    PageAuthRequest, PageContextMenu, PageDialog, PageDialogKind, PageDialogResponse,
    PageFilePicker, PageFindResult, PageInjection, PagePermissionRequest, PageSelect,
    PageSelectItem, PageSelectOption, SurfaceInfo, WebEngineBackend, is_internal_url,
    is_likely_download_url, restore_host_gl_context,
};

use convert::*;
use request_gate::*;

static CRYPTO_PROVIDER_INIT: OnceLock<()> = OnceLock::new();
const RESIZE_DEBOUNCE: Duration = Duration::from_millis(65);
pub(super) const PENDING_CLICK_TIMEOUT: Duration = Duration::from_millis(1500);
pub(super) const MAX_QUEUED_INPUT_PER_TAB: usize = 64;
pub(super) const MAX_PENDING_PROMPTS_PER_TAB: usize = 4;
pub(super) const MAX_NOT_DOWNLOADS_PER_TAB: usize = 16;

pub(super) struct RestoreHostGl;

impl Drop for RestoreHostGl {
    fn drop(&mut self) {
        restore_host_gl_context();
    }
}

pub(super) struct PendingClick {
    pub(super) event_id: InputEventId,
    pub(super) background: bool,
    pub(super) created_at: Instant,
}

pub(super) struct PendingNavRestore {
    pub(super) committed_host: String,
    pub(super) js_enabled: bool,
    pub(super) user_agent: Option<String>,
    pub(super) injections: Vec<PageInjection>,
    pub(super) renderer: Option<RendererMode>,
}

pub(super) fn is_risky_download_filename(filename: &str) -> bool {
    let lower = filename.trim_end_matches(['.', ' ']).to_ascii_lowercase();
    const RISKY_EXTS: &[&str] = &[
        ".exe", ".msi", ".bat", ".cmd", ".ps1", ".vbs", ".js", ".scr", ".com", ".pif", ".hta",
        ".lnk", ".reg", ".dll", ".jar", ".iso", ".img",
    ];
    RISKY_EXTS.iter().any(|ext| lower.ends_with(ext))
}

pub(super) fn push_queued_input(queue: &mut Vec<EngineInput>, input: EngineInput) {
    if matches!(input, EngineInput::MouseMove { .. })
        && matches!(queue.last(), Some(EngineInput::MouseMove { .. }))
    {
        if let Some(last) = queue.last_mut() {
            *last = input;
        }
        return;
    }
    if queue.len() >= MAX_QUEUED_INPUT_PER_TAB {
        if let Some(pos) = queue
            .iter()
            .position(|entry| matches!(entry, EngineInput::MouseMove { .. }))
        {
            queue.remove(pos);
        } else {
            queue.remove(0);
        }
    }
    queue.push(input);
}

fn ensure_crypto_provider() {
    CRYPTO_PROVIDER_INIT.get_or_init(|| {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    });
}

type RepaintCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Clone)]
struct WoobleWaker {
    woken: Arc<AtomicBool>,
    repaint_waker: Arc<Mutex<Option<RepaintCallback>>>,
}

impl EventLoopWaker for WoobleWaker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        self.woken.store(true, Ordering::Release);
        if let Ok(guard) = self.repaint_waker.lock()
            && let Some(cb) = guard.as_ref()
        {
            cb();
        }
    }
}

#[derive(Default)]
struct TabUserContent {
    manager: Option<Rc<UserContentManager>>,
    scripts: Vec<Rc<UserScript>>,
    stylesheets: Vec<Rc<UserStyleSheet>>,
    injections: Vec<PageInjection>,
    user_agent: Option<String>,
    host: String,
    /// Whether the registered scripts were chosen for a page with JavaScript.
    js_enabled: bool,
}

/// What a page may start on its own depends on the user's last click or key press in it.
#[derive(Default)]
struct Activation {
    at: Option<Instant>,
    downloads: u32,
}

impl Activation {
    fn is_fresh(&self) -> bool {
        self.at.is_some_and(|at| at.elapsed() < Duration::from_secs(5))
    }

    /// One click or key press opens at most one window.
    fn allows_new_view(&mut self) -> bool {
        let fresh = self.is_fresh();
        self.at = None;
        fresh
    }

    /// Pages like "your download starts shortly" get one non-executable file;
    /// risky/executable downloads and multiple files require fresh user activation.
    fn allows_download(&mut self, filename: &str) -> bool {
        let fresh = self.is_fresh();
        if is_risky_download_filename(filename) && !fresh {
            return false;
        }
        self.downloads += 1;
        self.downloads <= if fresh { 10 } else { 1 }
    }
}

#[cfg(all(windows, feature = "media-gstreamer"))]
fn configure_bundled_media() {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    let Some(directory) = executable.parent() else {
        return;
    };
    let plugins = directory.join("gstreamer-plugins");
    let scanner = directory.join("gst-plugin-scanner.exe");
    if !plugins.is_dir() || !scanner.is_file() {
        return;
    }
    // Environment changes are thread-safe on Windows. Set both API-specific
    // paths before Servo initializes GStreamer.
    unsafe {
        std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", plugins);
        std::env::set_var("GST_PLUGIN_SCANNER_1_0", scanner);
        std::env::set_var("GST_PLUGIN_PATH_1_0", "");
    }
}

#[derive(Default)]
struct PageLog {
    started: Option<Instant>,
    rows: std::collections::VecDeque<String>,
    bytes: usize,
}

/// Always recorded, so each tab's log is capped by size as well as by row count.
const MAX_PAGE_LOG_BYTES: usize = 128 * 1024;

impl PageLog {
    fn push(&mut self, kind: &str, message: &str) {
        let ms = self.started.get_or_insert_with(Instant::now).elapsed().as_millis();
        let text: String = message.chars().take(1500)
            .map(|c| if c.is_control() { ' ' } else { c }).collect();
        let row = format!("{ms:>7}ms [{kind}] {text}");
        self.bytes += row.len();
        self.rows.push_back(row);
        while self.rows.len() > 1024 || self.bytes > MAX_PAGE_LOG_BYTES {
            self.bytes -= self.rows.pop_front().map_or(0, |row| row.len());
        }
    }
}

#[derive(Default)]
struct SharedEngineState {
    logs: HashMap<u64, PageLog>,
    webview_to_tab: HashMap<WebViewId, u64>,
    tab_js_enabled: HashMap<u64, bool>,
    tab_renderers: HashMap<u64, RendererMode>,
    tab_content: HashMap<u64, TabUserContent>,
    history_positions: HashMap<u64, usize>,
    tab_origins: HashMap<u64, String>,
    pending_nav_restore: HashMap<u64, PendingNavRestore>,
    activations: HashMap<u64, Activation>,
    /// Addresses that look like files but turned out to be pages; scoped per tab and opened once.
    not_downloads: HashMap<u64, VecDeque<String>>,
    visibility_filtering: bool,
    visible_tabs: HashSet<u64>,
    dirty_frames: HashSet<u64>,
    deferred_hidden_frames: HashSet<u64>,
    events: Vec<EngineEvent>,
    new_views: HashMap<u64, VecDeque<CreateNewWebViewRequest>>,
    pending_clicks: HashMap<u64, PendingClick>,
    queued_input: HashMap<u64, Vec<EngineInput>>,
    ime_areas: HashMap<u64, (EmbedderControlId, ImeArea)>,
    context_menu: Option<(PageContextMenu, ContextMenu)>,
    dialogs: VecDeque<(PageDialog, EmbedderControlId, SimpleDialog)>,
    select: Option<(PageSelect, SelectElement)>,
    file_pickers: VecDeque<(PageFilePicker, FilePicker)>,
    permissions: VecDeque<(PagePermissionRequest, PermissionRequest)>,
    auth_requests: VecDeque<(PageAuthRequest, AuthenticationRequest)>,
    hidden_previews: HashMap<u64, (u32, u32, Vec<u8>)>,
    next_control_id: u64,
    gate: Arc<RequestGate>,
    tab_open_filter: Option<TabOpenFilter>,
    cosmetic_filter: Option<CosmeticFilter>,
    scroll_positions: HashMap<u64, (Instant, f32)>,
    restore_scroll: HashMap<u64, (String, f32)>,
    /// Tabs reloaded because their page broke off, until a page loads completely.
    reloaded_after_break: HashSet<u64>,
}

impl SharedEngineState {
    fn allocate_control_id(&mut self) -> u64 {
        let id = self.next_control_id;
        self.next_control_id += 1;
        id
    }

    fn observe_request(&mut self, webview_id: WebViewId, checked: CheckedRequest) {
        if let Some(tab_id) = self.webview_to_tab.get(&webview_id) {
            let (kind, text) = &checked.log;
            self.logs.entry(*tab_id).or_default().push(kind, text);
        }
        let RequestInfo { url, host, resource_type, is_third_party, .. } = checked.info;
        self.events.push(EngineEvent::NetworkObserved {
            url,
            host,
            resource_type,
            is_third_party,
            decision: checked.decision,
            private: false,
        });
    }

    fn is_tab_visible(&self, tab_id: u64) -> bool {
        !self.visibility_filtering || self.visible_tabs.contains(&tab_id)
    }

    pub(super) fn mark_not_download(&mut self, tab_id: u64, url: &str) {
        let queue = self.not_downloads.entry(tab_id).or_default();
        if queue.iter().any(|entry| entry == url) {
            return;
        }
        while queue.len() >= MAX_NOT_DOWNLOADS_PER_TAB {
            queue.pop_front();
        }
        queue.push_back(url.to_string());
    }

    pub(super) fn take_not_download(&mut self, tab_id: u64, url: &str) -> bool {
        let Some(queue) = self.not_downloads.get_mut(&tab_id) else {
            return false;
        };
        let Some(pos) = queue.iter().position(|entry| entry == url) else {
            return false;
        };
        queue.remove(pos);
        if queue.is_empty() {
            self.not_downloads.remove(&tab_id);
        }
        true
    }

    pub(super) fn expire_stale_pending_clicks(&mut self, now: Instant) {
        self.pending_clicks
            .retain(|_, click| now.saturating_duration_since(click.created_at) < PENDING_CLICK_TIMEOUT);
    }

    pub(super) fn clear_prompts_for_tab(&mut self, tab_id: u64) {
        let mut kept_dialogs = VecDeque::with_capacity(self.dialogs.len());
        while let Some((details, control_id, dialog)) = self.dialogs.pop_front() {
            if details.tab_id == tab_id {
                dialog.dismiss();
            } else {
                kept_dialogs.push_back((details, control_id, dialog));
            }
        }
        self.dialogs = kept_dialogs;

        let mut kept_permissions = VecDeque::with_capacity(self.permissions.len());
        while let Some((details, request)) = self.permissions.pop_front() {
            if details.tab_id == tab_id {
                request.deny();
            } else {
                kept_permissions.push_back((details, request));
            }
        }
        self.permissions = kept_permissions;

        let mut kept_pickers = VecDeque::with_capacity(self.file_pickers.len());
        while let Some((details, picker)) = self.file_pickers.pop_front() {
            if details.tab_id == tab_id {
                picker.dismiss();
            } else {
                kept_pickers.push_back((details, picker));
            }
        }
        self.file_pickers = kept_pickers;

        let mut kept_auth = VecDeque::with_capacity(self.auth_requests.len());
        while let Some((details, request)) = self.auth_requests.pop_front() {
            if details.tab_id == tab_id {
                drop(request);
            } else {
                kept_auth.push_back((details, request));
            }
        }
        self.auth_requests = kept_auth;

        if self
            .select
            .as_ref()
            .is_some_and(|(select, _)| select.tab_id == tab_id)
            && let Some((_, select)) = self.select.take()
        {
            select.submit();
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|(menu, _)| menu.tab_id == tab_id)
            && let Some((_, menu)) = self.context_menu.take()
        {
            menu.dismiss();
        }
    }
}

struct WoobleWebViewDelegate {
    state: Rc<RefCell<SharedEngineState>>,
}

struct LiveServoView {
    webview: WebView,
    #[cfg_attr(not(test), allow(dead_code))]
    rendering_context: Rc<dyn RenderingContext>,
    renderer_mode: RendererMode,
    frame: Option<FrameBuffer>,
    generation: u64,
    reader: FrameReader,
    composing: Cell<Option<EmbedderControlId>>,
}

impl LiveServoView {
    fn composition(&self, state: CompositionState, data: String) {
        self.webview.notify_input_event(InputEvent::Ime(ImeEvent::Composition(
            CompositionEvent { state, data },
        )));
    }

    fn preedit(&self, control: EmbedderControlId, text: String) {
        let active = self.composing.get() == Some(control);
        if !text.is_empty() && !active {
            self.composition(CompositionState::Start, String::new());
            self.composing.set(Some(control));
        }
        if active || !text.is_empty() {
            let canceled = text.is_empty();
            self.composition(CompositionState::Update, text);
            if canceled {
                self.composition(CompositionState::End, String::new());
                self.composing.set(None);
            }
        }
    }

    fn commit(&self, control: EmbedderControlId, text: String) {
        if self.composing.take() == Some(control) {
            // Servo replaces the preedit on Update and finalizes its selection on End.
            self.composition(CompositionState::Update, text.clone());
            self.composition(CompositionState::End, text);
        } else if !text.is_empty() {
            self.webview.notify_input_event(InputEvent::Ime(ImeEvent::Commit(text)));
        }
    }
}

struct TabSlot {
    info: SurfaceInfo,
    live: Option<LiveServoView>,
    scale_factor: f32,
    page_zoom: f32,
    pending_resize: Option<(PhysicalSize<u32>, Instant)>,
}

pub struct ServoEngine {
    servo: Option<Servo>,
    temporary_storage: bool,
    profile_dir: Option<PathBuf>,
    ram_budget_mib: Option<u64>,
    woken: Arc<AtomicBool>,
    repaint_waker: Arc<Mutex<Option<RepaintCallback>>>,
    latest_memory_report: Arc<Mutex<Option<EngineMemoryReport>>>,
    memory_report_inflight: Arc<AtomicBool>,
    shared: Rc<RefCell<SharedEngineState>>,
    delegate: Rc<WoobleWebViewDelegate>,
    slots: HashMap<u64, TabSlot>,
    private_tabs: HashSet<u64>,
    private_worker: PrivateWorkerProxy,
    input_modifiers: HashMap<u64, Modifiers>,
    dark_mode: bool,
}
