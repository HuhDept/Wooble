//! Wooble Core — tab lifecycle, true webview hibernation, workspaces,
//! throttled RAM telemetry, and `.wbl`-driven network shield.

pub mod default_browser;
pub mod downloads;
pub mod filters;
mod logins;
pub mod network;
pub mod ram;
mod address;
mod browser;
#[cfg(test)]
mod pressure_tests;
mod session;
pub mod tab;
mod tab_views;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::{Duration, Instant};

use wooble_engine::{
    BackendKind, EngineEvent, EngineInput, PageInjection, RendererMode, WebEngineBackend,
};
use wooble_types::{
    Action, MemoryPolicy, RequestInfo, RuleDecision, ScriptEngine, SearchEngine, TabOpenFilter, TabSnapshot,
    WorkspaceConfig, extract_host, glob_match, tr,
};

use address::*;
pub use address::{derive_title, normalize_url_input};
use tab_views::*;
pub use network::{MAX_NETWORK_LOG, NetworkEvent, NetworkOutcome, NetworkShield};
pub use ram::RamMonitor;
pub use logins::{LoginAnswer, LoginOffer};
pub use session::default_servo_profile_dir;
pub use tab::{ACTIVE_TAB_RAM_MB, ClosedTab, HIBERNATED_TAB_RAM_MB, Tab, TabState, Workspace};
pub use wooble_storage::{
    BookmarkDetails, BookmarkRecord, ChromiumImportSummary, DetectedBrowserProfile, HistoryEntry,
    HistoryRecord, Login, detect_chromium_profiles,
};

/// Default duration for transient UI toast notifications.
pub const DEFAULT_TOAST_DURATION: Duration = Duration::from_secs(3);

/// Default webview viewport dimensions before the first UI layout pass.
const DEFAULT_VIEWPORT_SIZE: (u32, u32) = (1280, 800);

/// Interval between background memory-policy enforcement sweeps during UI ticks.
const POLICY_SWEEP_INTERVAL: Duration = Duration::from_secs(1);
const PRESSURE_COOLDOWN: Duration = Duration::from_secs(60);
const MAX_PRESSURE_COOLDOWN: Duration = Duration::from_secs(15 * 60);

/// The last forced cleanup.
#[derive(Debug, Clone, Copy)]
struct Pressure {
    at: Instant,
    ram_mb: f32,
    cooldown: Duration,
}

impl Pressure {
    /// Memory grew since the last cleanup, so there is something new to collect.
    fn has_new_garbage(&self, ram_mb: f32) -> bool {
        ram_mb > self.ram_mb * 1.125
    }

    /// Back off while cleaning up does not help, e.g. when one visible page needs the memory.
    fn next(last: Option<Self>, ram_mb: f32) -> Self {
        let cooldown = match last {
            Some(last) if !last.has_new_garbage(ram_mb) => {
                (last.cooldown * 2).min(MAX_PRESSURE_COOLDOWN)
            }
            _ => PRESSURE_COOLDOWN,
        };
        Self { at: Instant::now(), ram_mb, cooldown }
    }
}

fn pressure_due(last: Option<Pressure>, ram_mb: f32) -> bool {
    last.is_none_or(|last| {
        let elapsed = last.at.elapsed();
        elapsed >= last.cooldown || (elapsed >= PRESSURE_COOLDOWN && last.has_new_garbage(ram_mb))
    })
}

fn should_trigger_memory_pressure(
    over_ram_budget: bool,
    last_pressure: Option<Pressure>,
    ram_mb: f32,
    visible_media_playing: bool,
    severe_ram_overage: bool,
) -> bool {
    over_ram_budget
        && pressure_due(last_pressure, ram_mb)
        && (!visible_media_playing || severe_ram_overage)
}

/// Ephemeral notification banner displayed by the browser shell.
#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub created_at: Instant,
    pub duration: Duration,
}

impl Toast {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            created_at: Instant::now(),
            duration: DEFAULT_TOAST_DURATION,
        }
    }

    /// Fraction in `[0.0, 1.0]` representing opacity (smooth fade over final 0.5s).
    pub fn opacity(&self) -> f32 {
        let elapsed = self.created_at.elapsed().as_secs_f32();
        let total = self.duration.as_secs_f32().max(0.1);
        let remaining = (total - elapsed).max(0.0);
        if remaining >= 0.5 {
            1.0
        } else {
            (remaining / 0.5).clamp(0.0, 1.0)
        }
    }

    pub fn is_expired(&self) -> bool {
        self.created_at.elapsed() >= self.duration
    }
}

/// Snapshot of live browser telemetry for the HUD and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrowserMetrics {
    pub process_ram_mb: f32,
    /// The part of `process_ram_mb` that counts towards `ram_budget`.
    pub budget_ram_mb: f32,
    pub main_ram_mb: f32,
    pub worker_ram_mb: f32,
    pub active_views: usize,
    pub active_tabs: usize,
    pub background_tabs: usize,
    pub hibernated_tabs: usize,
    pub total_tabs: usize,
    pub estimated_active_ram_mb: f32,
    pub estimated_ram_saved_mb: f32,
    pub blocked_requests: u64,
    pub allowed_requests: u64,
}

/// Maximum number of recently closed tabs preserved for `Ctrl+Shift+T`.
const MAX_RECENTLY_CLOSED: usize = 25;

/// Core stateful controller of the Wooble browser.
pub struct BrowserCore {
    pub workspaces: Vec<Workspace>,
    pub tabs: Vec<Tab>,
    pub active_workspace: usize,
    pub active_tab_id: Option<u64>,
    pub split_tab_id: Option<u64>,
    pub engine: Box<dyn WebEngineBackend>,
    pub downloads: downloads::DownloadManager,
    pub filters: filters::FilterUpdater,
    pub network: NetworkShield,
    pub ram_monitor: RamMonitor,
    pub toasts: Vec<Toast>,
    pub zen_mode: bool,
    pub sidebar_visible: bool,
    pub config_editor_open: bool,
    pub palette_open: bool,
    pub task_manager_open: bool,
    pub page_fullscreen_tab: Option<u64>,
    pub focus_address_bar_requested: bool,
    /// The user wants to hide the element at this point of the tab, both in `0.0..=1.0`.
    pub hide_element_requested: Option<(u64, f32, f32)>,
    /// The user wants to edit the CSS of the site in the active tab.
    pub site_css_requested: bool,
    pub dark_mode: bool,
    /// The `on tab.open` rules, for loads that start without a script at hand.
    tab_open_rules: Option<TabOpenFilter>,
    recently_closed: Vec<ClosedTab>,
    next_tab_id: u64,
    next_workspace_id: usize,
    default_viewport: (u32, u32),
    last_policy_sweep: Instant,
    last_pressure: Option<Pressure>,
    session: Option<session::SessionPersistence>,
    logins: logins::Logins,
}

impl BrowserCore {
    pub fn new(engine: Box<dyn WebEngineBackend>) -> Self {
        let workspaces = Workspace::defaults();
        let next_workspace_id = workspaces
            .iter()
            .map(|w| w.id.saturating_add(1))
            .max()
            .unwrap_or(0);
        Self {
            workspaces,
            tabs: Vec::new(),
            active_workspace: 0,
            active_tab_id: None,
            split_tab_id: None,
            engine,
            downloads: downloads::DownloadManager::new(),
            filters: filters::FilterUpdater::default(),
            network: NetworkShield::new(),
            ram_monitor: RamMonitor::new(),
            toasts: Vec::new(),
            zen_mode: false,
            sidebar_visible: true,
            config_editor_open: false,
            palette_open: false,
            task_manager_open: false,
            page_fullscreen_tab: None,
            focus_address_bar_requested: false,
            hide_element_requested: None,
            site_css_requested: false,
            dark_mode: true,
            tab_open_rules: None,
            recently_closed: Vec::new(),
            next_tab_id: 1,
            next_workspace_id,
            default_viewport: DEFAULT_VIEWPORT_SIZE,
            last_policy_sweep: Instant::now(),
            last_pressure: None,
            session: None,
            logins: Default::default(),
        }
    }

}
