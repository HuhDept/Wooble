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

    /// Pages like "your download starts shortly" get one file, a click may bring several.
    fn allows_download(&mut self) -> bool {
        self.downloads += 1;
        self.downloads <= if self.is_fresh() { 10 } else { 1 }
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
    activations: HashMap<u64, Activation>,
    /// Addresses that look like files but turned out to be pages; each opens once.
    not_downloads: HashSet<String>,
    visibility_filtering: bool,
    visible_tabs: HashSet<u64>,
    dirty_frames: HashSet<u64>,
    deferred_hidden_frames: HashSet<u64>,
    events: Vec<EngineEvent>,
    new_views: HashMap<u64, VecDeque<CreateNewWebViewRequest>>,
    pending_clicks: HashMap<u64, (InputEventId, bool)>,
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
    queued_input: HashMap<u64, Vec<EngineInput>>,
    input_modifiers: Modifiers,
    dark_mode: bool,
}
