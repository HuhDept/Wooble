//! Tab lifecycle state, metadata, compact RGB565 previews, and workspace definitions.

use std::sync::Arc;
use std::time::Instant;
use wooble_engine::{EngineCursor, FrameBuffer, RendererMode};
use wooble_types::{Action, TabSnapshot, extract_host};

/// Estimated RAM footprint (in MB) of an active web engine view.
pub const ACTIVE_TAB_RAM_MB: f32 = 42.0;

/// Estimated RAM footprint (in MB) of a hibernated tab (URL + metadata + scroll offset only).
pub const HIBERNATED_TAB_RAM_MB: f32 = 0.004;

/// Compact RGB565 thumbnail (<= 128x80 = <= 20 KiB, >3x smaller than raw 160x100 RGBA).
#[derive(Debug, Clone)]
pub struct TabPreview {
    pub width: usize,
    pub height: usize,
    pub rgb565: Arc<[u8]>,
}

impl TabPreview {
    pub(super) fn from_frame(frame: &FrameBuffer) -> Option<Self> {
        Self::from_rgba(frame.width as usize, frame.height as usize, &frame.rgba)
    }

    pub(super) fn from_rgba(width: usize, height: usize, src_rgba: &[u8]) -> Option<Self> {
        if width == 0
            || height == 0
            || width.checked_mul(height)?.checked_mul(4)? != src_rgba.len()
        {
            return None;
        }
        let scale = (128.0 / width as f64).min(80.0 / height as f64).min(1.0);
        let preview_width = ((width as f64 * scale).round() as usize).max(1);
        let preview_height = ((height as f64 * scale).round() as usize).max(1);
        let mut rgb565 = Vec::with_capacity(preview_width * preview_height * 2);
        for row in 0..preview_height {
            let y = row * height / preview_height;
            for column in 0..preview_width {
                let x = column * width / preview_width;
                let offset = (y * width + x) * 4;
                let r = src_rgba[offset] as u16;
                let g = src_rgba[offset + 1] as u16;
                let b = src_rgba[offset + 2] as u16;
                let packed = ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3);
                rgb565.extend_from_slice(&packed.to_le_bytes());
            }
        }
        Some(Self {
            width: preview_width,
            height: preview_height,
            rgb565: rgb565.into(),
        })
    }

    /// Decode compact RGB565 thumbnail on-demand into RGBA8 when hovering a hibernated tab.
    pub fn to_rgba(&self) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(self.width * self.height * 4);
        for pair in self.rgb565.chunks_exact(2) {
            let packed = u16::from_le_bytes([pair[0], pair[1]]);
            let r5 = (packed >> 11) & 0x1f;
            let g6 = (packed >> 5) & 0x3f;
            let b5 = packed & 0x1f;
            rgba.push(((r5 << 3) | (r5 >> 2)) as u8);
            rgba.push(((g6 << 2) | (g6 >> 4)) as u8);
            rgba.push(((b5 << 3) | (b5 >> 2)) as u8);
            rgba.push(255);
        }
        rgba
    }

    /// Exact heap bytes retained for this preview.
    pub fn byte_len(&self) -> usize {
        self.rgb565.len()
    }
}

/// Lifecycle state of a browser tab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabState {
    /// Focused primary tab with a live webview surface.
    Active,
    /// Unfocused tab that still owns a live webview surface.
    Background,
    /// Suspended tab whose engine view has been completely destroyed to reclaim RAM.
    Hibernated { saved_scroll_y: f32 },
}

impl TabState {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    pub fn is_background(self) -> bool {
        matches!(self, Self::Background)
    }

    pub fn is_hibernated(self) -> bool {
        matches!(self, Self::Hibernated { .. })
    }
}

/// Logical grouping of tabs (e.g. Main, Dev, Media, or an isolated Private workspace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workspace {
    pub id: usize,
    pub name: String,
    pub badge: String,
    pub private: bool,
}

impl Workspace {
    pub fn defaults() -> Vec<Self> {
        vec![
            Self {
                id: 0,
                name: "Main".to_string(),
                badge: "1".to_string(),
                private: false,
            },
            Self {
                id: 1,
                name: "Dev".to_string(),
                badge: "2".to_string(),
                private: false,
            },
            Self {
                id: 2,
                name: "Media".to_string(),
                badge: "3".to_string(),
                private: false,
            },
        ]
    }

    pub fn private(id: usize) -> Self {
        Self {
            id,
            name: "Private".to_string(),
            badge: "P".to_string(),
            private: true,
        }
    }
}

/// Lightweight record kept for `Ctrl+Shift+T` (Reopen Closed Tab).
#[derive(Debug, Clone)]
pub struct ClosedTab {
    pub workspace_id: usize,
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub js_enabled: bool,
    pub zoom_percent: u16,
    pub history: Vec<String>,
    pub history_index: usize,
}

/// Back/forward entries kept (and saved to the session) per tab.
const MAX_TAB_HISTORY: usize = 50;

/// A browser tab managed by [`crate::BrowserCore`].
#[derive(Debug, Clone)]
pub struct Tab {
    pub id: u64,
    pub workspace_id: usize,
    pub url: String,
    pub title: String,
    pub state: TabState,
    pub pinned: bool,
    pub has_audio: bool,
    pub js_enabled: bool,
    pub zoom_percent: u16,
    pub user_agent: Option<String>,
    pub renderer: RendererMode,
    pub history: Vec<String>,
    pub history_index: usize,
    /// The browser started the current load, so its final address (after redirects) replaces the
    /// current history entry instead of adding one that "Back" could never get past.
    pub(crate) own_load: bool,
    /// `on tab.idle` actions already run for the current idle period.
    pub(crate) idle_ran: Vec<Action>,
    pub last_active: Instant,
    /// Extra synthetic idle seconds added to elapsed time (useful for testing/simulation).
    pub extra_idle_secs: u64,
    pub estimated_ram_mb: f32,
    pub loading: bool,
    pub cursor: EngineCursor,
    pub status_text: Option<String>,
    pub form_dirty: bool,
    pub preview: Option<TabPreview>,
    pub favicon: Option<Arc<[u8]>>,
}

impl Tab {
    pub fn new(id: u64, workspace_id: usize, url: String, title: String) -> Self {
        Self {
            id,
            workspace_id,
            history: vec![url.clone()],
            history_index: 0,
            own_load: true,
            idle_ran: Vec::new(),
            url,
            title,
            state: TabState::Active,
            pinned: false,
            has_audio: false,
            js_enabled: true,
            zoom_percent: 100,
            user_agent: None,
            renderer: RendererMode::Software,
            last_active: Instant::now(),
            extra_idle_secs: 0,
            estimated_ram_mb: ACTIVE_TAB_RAM_MB,
            loading: false,
            cursor: EngineCursor::Default,
            status_text: None,
            form_dirty: false,
            preview: None,
            favicon: None,
        }
    }

    /// Record a navigation: drops forward entries and keeps the newest [`MAX_TAB_HISTORY`].
    pub fn push_history(&mut self, url: String) {
        self.history.truncate(self.history_index + 1);
        self.history.push(url);
        let excess = self.history.len().saturating_sub(MAX_TAB_HISTORY);
        self.history.drain(..excess);
        self.history_index = self.history.len() - 1;
    }

    /// Lowercase hostname extracted from the current URL.
    pub fn host(&self) -> String {
        extract_host(&self.url)
    }

    /// Total idle seconds since this tab was last active.
    pub fn idle_secs(&self) -> u64 {
        self.last_active
            .elapsed()
            .as_secs()
            .saturating_add(self.extra_idle_secs)
    }

    /// Build a [`TabSnapshot`] for evaluating `.wbl` hooks.
    pub fn snapshot(&self) -> TabSnapshot {
        TabSnapshot {
            id: self.id,
            url: self.url.clone(),
            host: self.host(),
            title: self.title.clone(),
            idle_secs: self.idle_secs(),
            has_audio: self.has_audio,
            pinned: self.pinned,
            js_enabled: self.js_enabled,
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }
}
