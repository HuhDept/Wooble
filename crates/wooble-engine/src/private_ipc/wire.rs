//! Wire format between the UI process and `--private-engine`: framing, `Wire*` mirrors of
//! engine types, `WorkerCommand` (parent -> worker) and `WorkerMessage` (worker -> parent).

use super::*;

pub(super) const FRAME_KIND_CMD: u8 = 1;
pub(super) const FRAME_KIND_MSG: u8 = 2;
pub(super) const FRAME_KIND_RGBA: u8 = 3;
pub(super) const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn sanitize_f32(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

pub(super) fn is_valid_frame_dimensions(width: u32, height: u32, byte_len: usize) -> bool {
    width > 0
        && height > 0
        && (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            == Some(byte_len)
}

pub(super) fn write_packet(writer: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    if payload.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC packet exceeded safety limit",
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "IPC packet too large"))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&[kind])?;
    writer.write_all(payload)?;
    writer.flush()
}

pub(super) fn read_packet_header(reader: &mut impl Read) -> io::Result<(u8, usize)> {
    let mut header = [0u8; 5];
    reader.read_exact(&mut header)?;
    let len = u32::from_le_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC packet exceeded safety limit",
        ));
    }
    Ok((header[4], len))
}

pub(super) fn read_packet(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let (kind, len) = read_packet_header(reader)?;
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok((kind, payload))
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireRendererMode {
    Software,
    Gpu,
}

impl From<RendererMode> for WireRendererMode {
    fn from(mode: RendererMode) -> Self {
        match mode {
            RendererMode::Software => Self::Software,
            RendererMode::Gpu => Self::Gpu,
        }
    }
}

impl From<WireRendererMode> for RendererMode {
    fn from(mode: WireRendererMode) -> Self {
        match mode {
            WireRendererMode::Software => Self::Software,
            WireRendererMode::Gpu => Self::Gpu,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireInjection {
    Css(String),
    JavaScript(String),
}

impl From<&PageInjection> for WireInjection {
    fn from(entry: &PageInjection) -> Self {
        match entry {
            PageInjection::Css(s) => Self::Css(s.clone()),
            PageInjection::JavaScript(s) => Self::JavaScript(s.clone()),
        }
    }
}

impl From<WireInjection> for PageInjection {
    fn from(entry: WireInjection) -> Self {
        match entry {
            WireInjection::Css(s) => Self::Css(s),
            WireInjection::JavaScript(s) => Self::JavaScript(s),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireMouseButton {
    Left,
    Right,
    Middle,
}

impl From<EngineMouseButton> for WireMouseButton {
    fn from(btn: EngineMouseButton) -> Self {
        match btn {
            EngineMouseButton::Left => Self::Left,
            EngineMouseButton::Right => Self::Right,
            EngineMouseButton::Middle => Self::Middle,
        }
    }
}

impl From<WireMouseButton> for EngineMouseButton {
    fn from(btn: WireMouseButton) -> Self {
        match btn {
            WireMouseButton::Left => Self::Left,
            WireMouseButton::Right => Self::Right,
            WireMouseButton::Middle => Self::Middle,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireModifiers {
    pub(super) shift: bool,
    pub(super) ctrl: bool,
    pub(super) alt: bool,
    pub(super) meta: bool,
}

impl From<EngineModifiers> for WireModifiers {
    fn from(m: EngineModifiers) -> Self {
        Self {
            shift: m.shift,
            ctrl: m.ctrl,
            alt: m.alt,
            meta: m.meta,
        }
    }
}

impl From<WireModifiers> for EngineModifiers {
    fn from(m: WireModifiers) -> Self {
        Self {
            shift: m.shift,
            ctrl: m.ctrl,
            alt: m.alt,
            meta: m.meta,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireKey {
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

impl From<EngineKey> for WireKey {
    fn from(key: EngineKey) -> Self {
        match key {
            EngineKey::Char(s) => Self::Char(s),
            EngineKey::Enter => Self::Enter,
            EngineKey::Backspace => Self::Backspace,
            EngineKey::Delete => Self::Delete,
            EngineKey::Tab => Self::Tab,
            EngineKey::Escape => Self::Escape,
            EngineKey::ArrowUp => Self::ArrowUp,
            EngineKey::ArrowDown => Self::ArrowDown,
            EngineKey::ArrowLeft => Self::ArrowLeft,
            EngineKey::ArrowRight => Self::ArrowRight,
            EngineKey::Home => Self::Home,
            EngineKey::End => Self::End,
            EngineKey::PageUp => Self::PageUp,
            EngineKey::PageDown => Self::PageDown,
        }
    }
}

impl From<WireKey> for EngineKey {
    fn from(key: WireKey) -> Self {
        match key {
            WireKey::Char(s) => Self::Char(s),
            WireKey::Enter => Self::Enter,
            WireKey::Backspace => Self::Backspace,
            WireKey::Delete => Self::Delete,
            WireKey::Tab => Self::Tab,
            WireKey::Escape => Self::Escape,
            WireKey::ArrowUp => Self::ArrowUp,
            WireKey::ArrowDown => Self::ArrowDown,
            WireKey::ArrowLeft => Self::ArrowLeft,
            WireKey::ArrowRight => Self::ArrowRight,
            WireKey::Home => Self::Home,
            WireKey::End => Self::End,
            WireKey::PageUp => Self::PageUp,
            WireKey::PageDown => Self::PageDown,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireInput {
    MouseMove { x: f32, y: f32 },
    MouseDown {
        x: f32,
        y: f32,
        button: WireMouseButton,
        modifiers: WireModifiers,
    },
    MouseUp {
        x: f32,
        y: f32,
        button: WireMouseButton,
        modifiers: WireModifiers,
    },
    Scroll {
        x: f32,
        y: f32,
        delta_x: f32,
        delta_y: f32,
    },
    KeyDown {
        key: WireKey,
        modifiers: WireModifiers,
    },
    KeyUp {
        key: WireKey,
        modifiers: WireModifiers,
    },
    TextInput(String),
    Copy,
    Cut,
    Paste,
    ImePreedit(String),
    ImeCommit(String),
}

impl WireInput {
    pub(super) fn sanitize(&mut self) {
        match self {
            Self::MouseMove { x, y }
            | Self::MouseDown { x, y, .. }
            | Self::MouseUp { x, y, .. } => {
                *x = sanitize_f32(*x, 0.0);
                *y = sanitize_f32(*y, 0.0);
            }
            Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => {
                *x = sanitize_f32(*x, 0.0);
                *y = sanitize_f32(*y, 0.0);
                *delta_x = sanitize_f32(*delta_x, 0.0);
                *delta_y = sanitize_f32(*delta_y, 0.0);
            }
            _ => {}
        }
    }
}

impl From<EngineInput> for WireInput {
    fn from(input: EngineInput) -> Self {
        let mut wire = match input {
            EngineInput::MouseMove { x, y } => Self::MouseMove { x, y },
            EngineInput::MouseDown {
                x,
                y,
                button,
                modifiers,
            } => Self::MouseDown {
                x,
                y,
                button: button.into(),
                modifiers: modifiers.into(),
            },
            EngineInput::MouseUp {
                x,
                y,
                button,
                modifiers,
            } => Self::MouseUp {
                x,
                y,
                button: button.into(),
                modifiers: modifiers.into(),
            },
            EngineInput::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            },
            EngineInput::KeyDown { key, modifiers } => Self::KeyDown {
                key: key.into(),
                modifiers: modifiers.into(),
            },
            EngineInput::KeyUp { key, modifiers } => Self::KeyUp {
                key: key.into(),
                modifiers: modifiers.into(),
            },
            EngineInput::TextInput(s) => Self::TextInput(s),
            EngineInput::Copy => Self::Copy,
            EngineInput::Cut => Self::Cut,
            EngineInput::Paste => Self::Paste,
            EngineInput::ImePreedit(s) => Self::ImePreedit(s),
            EngineInput::ImeCommit(s) => Self::ImeCommit(s),
        };
        wire.sanitize();
        wire
    }
}

impl From<WireInput> for EngineInput {
    fn from(input: WireInput) -> Self {
        match input {
            WireInput::MouseMove { x, y } => Self::MouseMove { x, y },
            WireInput::MouseDown {
                x,
                y,
                button,
                modifiers,
            } => Self::MouseDown {
                x,
                y,
                button: button.into(),
                modifiers: modifiers.into(),
            },
            WireInput::MouseUp {
                x,
                y,
                button,
                modifiers,
            } => Self::MouseUp {
                x,
                y,
                button: button.into(),
                modifiers: modifiers.into(),
            },
            WireInput::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            },
            WireInput::KeyDown { key, modifiers } => Self::KeyDown {
                key: key.into(),
                modifiers: modifiers.into(),
            },
            WireInput::KeyUp { key, modifiers } => Self::KeyUp {
                key: key.into(),
                modifiers: modifiers.into(),
            },
            WireInput::TextInput(s) => Self::TextInput(s),
            WireInput::Copy => Self::Copy,
            WireInput::Cut => Self::Cut,
            WireInput::Paste => Self::Paste,
            WireInput::ImePreedit(s) => Self::ImePreedit(s),
            WireInput::ImeCommit(s) => Self::ImeCommit(s),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireCursor {
    Default,
    Pointer,
    Text,
    Wait,
    Grab,
    Grabbing,
    NotAllowed,
    Crosshair,
}

impl From<EngineCursor> for WireCursor {
    fn from(c: EngineCursor) -> Self {
        match c {
            EngineCursor::Default => Self::Default,
            EngineCursor::Pointer => Self::Pointer,
            EngineCursor::Text => Self::Text,
            EngineCursor::Wait => Self::Wait,
            EngineCursor::Grab => Self::Grab,
            EngineCursor::Grabbing => Self::Grabbing,
            EngineCursor::NotAllowed => Self::NotAllowed,
            EngineCursor::Crosshair => Self::Crosshair,
        }
    }
}

impl From<WireCursor> for EngineCursor {
    fn from(c: WireCursor) -> Self {
        match c {
            WireCursor::Default => Self::Default,
            WireCursor::Pointer => Self::Pointer,
            WireCursor::Text => Self::Text,
            WireCursor::Wait => Self::Wait,
            WireCursor::Grab => Self::Grab,
            WireCursor::Grabbing => Self::Grabbing,
            WireCursor::NotAllowed => Self::NotAllowed,
            WireCursor::Crosshair => Self::Crosshair,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireDecision {
    Allow,
    Block,
    Redirect(String),
}

impl From<RuleDecision> for WireDecision {
    fn from(d: RuleDecision) -> Self {
        match d {
            RuleDecision::Allow => Self::Allow,
            RuleDecision::Block => Self::Block,
            RuleDecision::Redirect(s) => Self::Redirect(s),
        }
    }
}

impl From<WireDecision> for RuleDecision {
    fn from(d: WireDecision) -> Self {
        match d {
            WireDecision::Allow => Self::Allow,
            WireDecision::Block => Self::Block,
            WireDecision::Redirect(s) => Self::Redirect(s),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireDownloadHeaders {
    pub(super) cookie: Option<String>,
    pub(super) user_agent: Option<String>,
    pub(super) referer: Option<String>,
}

impl From<DownloadHeaders> for WireDownloadHeaders {
    fn from(h: DownloadHeaders) -> Self {
        Self {
            cookie: h.cookie,
            user_agent: h.user_agent,
            referer: h.referer,
        }
    }
}

impl From<WireDownloadHeaders> for DownloadHeaders {
    fn from(h: WireDownloadHeaders) -> Self {
        Self {
            cookie: h.cookie,
            user_agent: h.user_agent,
            referer: h.referer,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireEvent {
    NewViewRequested { opener_id: u64, background: bool },
    UrlChanged { tab_id: u64, url: String, replaced: bool },
    TitleChanged { tab_id: u64, title: String },
    LoadStatusChanged { tab_id: u64, loading: bool },
    PageLoaded { tab_id: u64, url: String },
    FaviconChanged { tab_id: u64, rgba: Option<Vec<u8>> },
    CursorChanged { tab_id: u64, cursor: WireCursor },
    FrameReady { tab_id: u64 },
    NetworkObserved {
        url: String,
        host: String,
        resource_type: String,
        is_third_party: bool,
        decision: WireDecision,
    },
    DownloadRequested {
        tab_id: u64,
        url: String,
        suggested_filename: Option<String>,
        headers: WireDownloadHeaders,
    },
    AudioStateChanged { tab_id: u64, playing: bool },
    FullscreenChanged { tab_id: u64, fullscreen: bool },
    StatusTextChanged { tab_id: u64, text: Option<String> },
    FormDirtyChanged { tab_id: u64, dirty: bool },
    AutoActionBlocked { tab_id: u64, download: bool },
    Crashed { tab_id: u64, reason: String },
}

impl From<EngineEvent> for WireEvent {
    fn from(ev: EngineEvent) -> Self {
        match ev {
            EngineEvent::NewViewRequested {
                opener_id,
                background,
            } => Self::NewViewRequested {
                opener_id,
                background,
            },
            EngineEvent::UrlChanged { tab_id, url, replaced } => {
                Self::UrlChanged { tab_id, url, replaced }
            }
            EngineEvent::TitleChanged { tab_id, title } => Self::TitleChanged { tab_id, title },
            EngineEvent::LoadStatusChanged { tab_id, loading } => {
                Self::LoadStatusChanged { tab_id, loading }
            }
            EngineEvent::PageLoaded { tab_id, url } => Self::PageLoaded { tab_id, url },
            EngineEvent::FaviconChanged { tab_id, rgba } => Self::FaviconChanged {
                tab_id,
                rgba: rgba.map(|buf| buf.to_vec()),
            },
            EngineEvent::CursorChanged { tab_id, cursor } => Self::CursorChanged {
                tab_id,
                cursor: cursor.into(),
            },
            EngineEvent::FrameReady { tab_id } => Self::FrameReady { tab_id },
            EngineEvent::NetworkObserved {
                url,
                host,
                resource_type,
                is_third_party,
                decision,
                private: _,
            } => Self::NetworkObserved {
                url,
                host,
                resource_type,
                is_third_party,
                decision: decision.into(),
            },
            EngineEvent::DownloadRequested {
                tab_id,
                url,
                suggested_filename,
                headers,
            } => Self::DownloadRequested {
                tab_id,
                url,
                suggested_filename,
                headers: headers.into(),
            },
            EngineEvent::AudioStateChanged { tab_id, playing } => {
                Self::AudioStateChanged { tab_id, playing }
            }
            EngineEvent::FullscreenChanged { tab_id, fullscreen } => {
                Self::FullscreenChanged { tab_id, fullscreen }
            }
            EngineEvent::StatusTextChanged { tab_id, text } => {
                Self::StatusTextChanged { tab_id, text }
            }
            EngineEvent::FormDirtyChanged { tab_id, dirty } => {
                Self::FormDirtyChanged { tab_id, dirty }
            }
            EngineEvent::AutoActionBlocked { tab_id, download } => {
                Self::AutoActionBlocked { tab_id, download }
            }
            EngineEvent::Crashed { tab_id, reason } => Self::Crashed { tab_id, reason },
        }
    }
}

impl From<WireEvent> for EngineEvent {
    fn from(ev: WireEvent) -> Self {
        match ev {
            WireEvent::NewViewRequested {
                opener_id,
                background,
            } => Self::NewViewRequested {
                opener_id,
                background,
            },
            WireEvent::UrlChanged { tab_id, url, replaced } => {
                Self::UrlChanged { tab_id, url, replaced }
            }
            WireEvent::TitleChanged { tab_id, title } => Self::TitleChanged { tab_id, title },
            WireEvent::LoadStatusChanged { tab_id, loading } => {
                Self::LoadStatusChanged { tab_id, loading }
            }
            WireEvent::PageLoaded { tab_id, url } => Self::PageLoaded { tab_id, url },
            WireEvent::FaviconChanged { tab_id, rgba } => Self::FaviconChanged {
                tab_id,
                rgba: rgba.map(Arc::from),
            },
            WireEvent::CursorChanged { tab_id, cursor } => Self::CursorChanged {
                tab_id,
                cursor: cursor.into(),
            },
            WireEvent::FrameReady { tab_id } => Self::FrameReady { tab_id },
            WireEvent::NetworkObserved {
                url,
                host,
                resource_type,
                is_third_party,
                decision,
            } => Self::NetworkObserved {
                url,
                host,
                resource_type,
                is_third_party,
                decision: decision.into(),
                private: true,
            },
            WireEvent::DownloadRequested {
                tab_id,
                url,
                suggested_filename,
                headers,
            } => Self::DownloadRequested {
                tab_id,
                url,
                suggested_filename,
                headers: headers.into(),
            },
            WireEvent::AudioStateChanged { tab_id, playing } => {
                Self::AudioStateChanged { tab_id, playing }
            }
            WireEvent::FullscreenChanged { tab_id, fullscreen } => {
                Self::FullscreenChanged { tab_id, fullscreen }
            }
            WireEvent::StatusTextChanged { tab_id, text } => {
                Self::StatusTextChanged { tab_id, text }
            }
            WireEvent::FormDirtyChanged { tab_id, dirty } => {
                Self::FormDirtyChanged { tab_id, dirty }
            }
            WireEvent::AutoActionBlocked { tab_id, download } => {
                Self::AutoActionBlocked { tab_id, download }
            }
            WireEvent::Crashed { tab_id, reason } => Self::Crashed { tab_id, reason },
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireImeArea {
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) password: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireContextMenu {
    pub(super) tab_id: u64,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) link_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireDialogKind {
    Alert,
    Confirm,
    Prompt { default: String },
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireDialog {
    pub(super) id: u64,
    pub(super) tab_id: u64,
    pub(super) message: String,
    pub(super) kind: WireDialogKind,
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireSelectOption {
    pub(super) id: usize,
    pub(super) label: String,
    pub(super) disabled: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireSelectItem {
    Option(WireSelectOption),
    Group {
        label: String,
        options: Vec<WireSelectOption>,
    },
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireSelect {
    pub(super) id: u64,
    pub(super) tab_id: u64,
    pub(super) x: i32,
    pub(super) y: i32,
    pub(super) width: i32,
    pub(super) height: i32,
    pub(super) items: Vec<WireSelectItem>,
    pub(super) selected: Vec<usize>,
    pub(super) multiple: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) struct WireFilePicker {
    pub(super) id: u64,
    pub(super) tab_id: u64,
    pub(super) extensions: Vec<String>,
    pub(super) current_paths: Vec<PathBuf>,
    pub(super) multiple: bool,
    pub(super) directory: bool,
}

#[derive(Serialize, Deserialize)]
pub(super) enum WireFindDirection {
    First,
    Next,
    Previous,
}

#[derive(Serialize, Deserialize)]
pub(super) enum WorkerCommand {
    SetScriptContext {
        source: String,
        config_path: Option<PathBuf>,
    },
    CreateView {
        tab_id: u64,
        url: String,
        width: u32,
        height: u32,
        js_enabled: bool,
        user_agent: Option<String>,
        renderer: WireRendererMode,
        early_content: Vec<WireInjection>,
    },
    AcceptNewView {
        opener_id: u64,
        tab_id: u64,
    },
    DestroyView {
        tab_id: u64,
    },
    Navigate {
        tab_id: u64,
        url: String,
        user_agent: Option<String>,
        renderer: WireRendererMode,
        early_content: Vec<WireInjection>,
    },
    Reload {
        tab_id: u64,
        user_agent: Option<String>,
        renderer: WireRendererMode,
        early_content: Vec<WireInjection>,
    },
    OpenAsPage {
        tab_id: u64,
        url: String,
    },
    GoBack {
        tab_id: u64,
    },
    GoForward {
        tab_id: u64,
    },
    SetPageZoom {
        tab_id: u64,
        zoom: f32,
    },
    InjectPageContent {
        tab_id: u64,
        url: String,
        content: Vec<WireInjection>,
    },
    Resize {
        tab_id: u64,
        width: u32,
        height: u32,
    },
    SetScaleFactor {
        tab_id: u64,
        scale: f32,
    },
    SetFocused {
        tab_id: u64,
        focused: bool,
    },
    SetDarkMode {
        dark: bool,
    },
    SetScreen {
        size: [i32; 2],
        window: [i32; 4],
    },
    SetJsEnabled {
        tab_id: u64,
        enabled: bool,
    },
    SetVisibleViews {
        visible_ids: Vec<u64>,
    },
    SendInput {
        tab_id: u64,
        input: WireInput,
    },
    FindInPage {
        request_id: u64,
        tab_id: u64,
        query: String,
        direction: WireFindDirection,
    },
    RunPageScript {
        request_id: u64,
        tab_id: u64,
        source: String,
    },
    ClearHttpCache,
    ClearSiteData,
    SetRamBudget {
        mib: Option<u64>,
    },
    TriggerMemoryPressure,
    PauseMedia {
        tab_id: u64,
    },
    ToggleReaderMode {
        tab_id: u64,
        dark_mode: bool,
    },
    ExitFullscreen {
        tab_id: u64,
    },
    RestoreScroll {
        tab_id: u64,
        y: f32,
    },
    DismissContextMenu,
    RespondDialog {
        id: u64,
        accept: bool,
        value: String,
    },
    RespondSelect {
        id: u64,
        selection: Option<Vec<usize>>,
    },
    RespondFilePicker {
        id: u64,
        paths: Option<Vec<PathBuf>>,
    },
    Shutdown,
}

impl WorkerCommand {
    /// Replace non-finite `f32` values so `serde_json` never emits `null` and drops the packet.
    pub(super) fn sanitize(&mut self) {
        match self {
            Self::SetPageZoom { zoom, .. } => *zoom = sanitize_f32(*zoom, 1.0),
            Self::SetScaleFactor { scale, .. } => *scale = sanitize_f32(*scale, 1.0),
            Self::RestoreScroll { y, .. } => *y = sanitize_f32(*y, 0.0),
            Self::SendInput { input, .. } => input.sanitize(),
            _ => {}
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum WorkerMessage {
    Ready,
    Events(Vec<WireEvent>),
    FindResult {
        request_id: u64,
        current: usize,
        total: usize,
    },
    /// `None` when the script failed.
    ScriptResult {
        request_id: u64,
        text: Option<String>,
    },
    ViewState {
        pending_activity: bool,
        scroll_positions: Vec<(u64, f32)>,
        ime_areas: Vec<(u64, WireImeArea)>,
        context_menu: Option<WireContextMenu>,
        dialog: Option<WireDialog>,
        select: Option<WireSelect>,
        file_picker: Option<WireFilePicker>,
    },
    #[cfg(windows)]
    FrameShm {
        tab_id: u64,
        width: u32,
        height: u32,
        generation: u64,
        name: String,
        mapping_bytes: usize,
        data_len: usize,
        seq: u32,
    },
    #[cfg(windows)]
    ReleaseShm {
        keep: Vec<u64>,
    },
}

impl WorkerMessage {
    /// Replace non-finite `f32` values so `serde_json` never emits `null` and drops the packet.
    pub(super) fn sanitize(&mut self) {
        if let Self::ViewState {
            scroll_positions, ..
        } = self
        {
            for (_, y) in scroll_positions {
                *y = sanitize_f32(*y, 0.0);
            }
        }
    }
}

pub(super) enum IncomingPacket {
    Message(WorkerMessage),
    Closed,
}
