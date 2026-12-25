//! Shared data structures and contracts across Wooble crates.

mod language;
pub use language::{russian, tr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let s = hex.strip_prefix('#').unwrap_or(hex);
        if !s.is_ascii() {
            return None;
        }
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                let a = u8::from_str_radix(&s[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_hex(&self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TabLayout {
    Vertical { width: f32, autohide: bool },
    Horizontal,
    /// Folder tabs above the page; the frame takes the color of the workspace.
    Folders,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopbarStyle {
    Normal,
    Compact,
    Hidden,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ThemeConfig {
    pub name: String,
    pub bg: Color,
    pub surface: Color,
    pub fg: Color,
    pub muted: Color,
    pub accent: Color,
    pub border: Color,
    pub radius: f32,
    pub font_size: f32,
    pub tabs: TabLayout,
    pub topbar: TopbarStyle,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            name: "midnight".to_string(),
            bg: Color::rgb(0x0e, 0x10, 0x17),
            surface: Color::rgb(0x16, 0x1a, 0x24),
            fg: Color::rgb(0xe6, 0xeb, 0xf5),
            muted: Color::rgb(0x8b, 0x95, 0xad),
            accent: Color::rgb(0x6c, 0x8c, 0xff),
            border: Color::rgb(0x25, 0x2b, 0x3b),
            radius: 8.0,
            font_size: 14.0,
            tabs: TabLayout::Vertical {
                width: 224.0,
                autohide: false,
            },
            topbar: TopbarStyle::Compact,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryPolicy {
    pub hibernate_after_secs: u64,
    pub ram_budget_mib: Option<u64>,
    pub max_active_tabs: usize,
    pub keep_alive: Vec<String>,
    pub suspend_media_in_bg: bool,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            hibernate_after_secs: 180,
            ram_budget_mib: Some(512),
            max_active_tabs: 4,
            keep_alive: vec!["music.*".into(), "web.telegram.org".into(), "localhost".into()],
            suspend_media_in_bg: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RendererMode {
    /// Low-power GPU adapter (default). The name is historical: pages are drawn through OpenGL.
    #[default]
    Software,
    /// Hardware-accelerated GPU offscreen WebRender via `surfman`.
    Gpu,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    TogglePalette,
    HibernateOthers,
    HibernateCurrent,
    ToggleSplitView,
    NewTab,
    CloseTab,
    ReopenClosedTab,
    NextTab,
    PrevTab,
    Reload,
    Back,
    Forward,
    FocusAddressBar,
    ToggleSidebar,
    ToggleZenMode,
    ToggleConfigEditor,
    ToggleTaskManager,
    TogglePrivateWorkspace,
    ToggleReaderMode,
    OpenHistory,
    OpenBookmarks,
    BlockRequest,
    AllowRequest,
    Redirect(String),
    StripTracking,
    SetJs(bool),
    SetZoom(u16),
    SetUserAgent(String),
    SetRenderer(RendererMode),
    InjectCss(String),
    InjectJs(String),
    HibernateTab,
    Notify(String),
    OpenUrl(String),
    TogglePin,
    /// Switch to the workspace with this name.
    OpenWorkspace(String),
    /// Several actions of one `bind` or `command`, in order.
    Many(Vec<Action>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusBarConfig {
    pub memory: bool,
    pub downloads: bool,
    pub shield: bool,
}

impl Default for StatusBarConfig {
    fn default() -> Self {
        Self { memory: true, downloads: true, shield: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding {
    pub chord: String,
    pub action: Action,
}

/// Entry that the user adds to the command palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteCommand {
    pub title: String,
    pub action: Action,
}

/// Workspace that the user declares. Without a color it takes one by its position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceConfig {
    pub name: String,
    pub color: Option<Color>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchEngine {
    /// Typed before the query in the address bar. Empty for the engine used without a keyword.
    pub keyword: String,
    /// Address with `%s` in place of the query.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestInfo {
    pub url: String,
    pub host: String,
    pub path: String,
    pub resource_type: String,
    pub is_third_party: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabSnapshot {
    pub id: u64,
    pub url: String,
    pub host: String,
    pub title: String,
    pub idle_secs: u64,
    pub has_audio: bool,
    pub pinned: bool,
    pub js_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleDecision {
    Allow,
    Block,
    Redirect(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LangDiagnostic {
    pub line: usize,
    pub col: usize,
    pub message: String,
}

impl std::fmt::Display for LangDiagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}, col {}: {}", self.line, self.col, self.message)
    }
}

/// Lightweight request policy evaluator. The engine calls it on its network threads too.
pub type RequestFilter = std::sync::Arc<dyn Fn(&RequestInfo) -> RuleDecision + Send + Sync>;

/// Lightweight main-thread `on tab.open` rule evaluator used inside web engine navigation hooks
/// (e.g. early `UserContentManager` injection and per-domain User-Agent selection).
pub type TabOpenFilter = std::rc::Rc<dyn Fn(&TabSnapshot) -> Vec<Action>>;

/// Lightweight main-thread cosmetic ad-hiding CSS generator (`host -> UserStyleSheet CSS`).
pub type CosmeticFilter = std::rc::Rc<dyn Fn(&str) -> Option<String>>;

/// Shared interface between `wooble-lang` and the rest of the browser.
pub trait ScriptEngine {
    fn reload(&mut self, source: &str) -> Result<(), Vec<LangDiagnostic>>;
    fn source(&self) -> &str;
    fn theme(&self) -> &ThemeConfig;
    /// Choose between the `light` and `dark` themes of the script. Kept across reloads.
    fn set_system_dark(&mut self, _dark: bool) {}
    /// `Some(dark)` while a `light` or `dark` theme is in use, `None` for the plain one.
    fn theme_mode(&self) -> Option<bool> {
        None
    }
    /// The script has a `light` or a `dark` theme.
    fn has_system_themes(&self) -> bool {
        false
    }
    /// Show `theme` until the next reload without touching the source.
    fn preview_theme(&mut self, _theme: ThemeConfig) {}
    fn status_bar(&self) -> StatusBarConfig {
        StatusBarConfig::default()
    }
    fn memory_policy(&self) -> &MemoryPolicy;
    fn bindings(&self) -> &[KeyBinding];
    fn commands(&self) -> &[PaletteCommand] {
        &[]
    }
    fn search_engines(&self) -> &[SearchEngine] {
        &[]
    }
    /// Empty when the script declares none.
    fn workspaces(&self) -> &[WorkspaceConfig] {
        &[]
    }
    fn rule_count(&self) -> usize;
    fn bytecode_bytes(&self) -> usize;
    fn eval_request(&self, req: &RequestInfo) -> (RuleDecision, Vec<Action>);
    fn eval_tab_open(&self, tab: &TabSnapshot) -> Vec<Action>;
    fn eval_tab_idle(&self, tab: &TabSnapshot) -> Vec<Action>;

    /// Snapshot compiled `on request` rules into a self-contained closure for live
    /// web-engine request interception.
    fn snapshot_request_filter(&self) -> Option<RequestFilter> {
        None
    }

    /// Snapshot compiled `on tab.open` rules into a self-contained closure for live
    /// early content injection and per-domain navigation settings.
    fn snapshot_tab_open_filter(&self) -> Option<TabOpenFilter> {
        None
    }

    /// Snapshot compiled cosmetic ad-hiding rules (`##selector`, `domain##selector`)
    /// into a lightweight closure producing pure `UserStyleSheet` CSS for a host.
    fn snapshot_cosmetic_filter(&self) -> Option<CosmeticFilter> {
        None
    }

    /// Load additional managed external filter list files (e.g. auto-updated EasyList/EasyPrivacy)
    /// without mutating the user's `wooble.wbl` file. Returns `(blocked_domains, cosmetic_rules)`.
    fn load_managed_blocklists(&mut self, _paths: &[std::path::PathBuf]) -> (usize, usize) {
        (0, 0)
    }

    /// Number of active compiled blocklist domains and cosmetic hiding rules.
    fn blocklist_counts(&self) -> (usize, usize) {
        (0, 0)
    }
}

/// Lightweight wildcard/glob matcher (`*` matches any sequence, `?` matches one char).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

/// Extract host from a URL string without pulling heavy URL parsing crates.
pub fn extract_host(url: &str) -> String {
    let trimmed = url.trim_matches(|c: char| c <= ' ');
    let cleaned_owned;
    let url = if trimmed.bytes().any(|b| matches!(b, b'\t' | b'\r' | b'\n')) {
        cleaned_owned = trimmed
            .chars()
            .filter(|&c| !matches!(c, '\t' | '\r' | '\n'))
            .collect::<String>();
        cleaned_owned.as_str()
    } else {
        trimmed
    };
    if url.is_empty() {
        return String::new();
    }

    let before_delim = url.split(['/', '\\', '?', '#']).next().unwrap_or("");
    let mut is_file_scheme = false;
    let without_scheme = if let Some(colon) = before_delim.find(':') {
        let candidate = &before_delim[..colon];
        let is_valid_scheme = !candidate.is_empty()
            && candidate.as_bytes()[0].is_ascii_alphabetic()
            && candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
        if is_valid_scheme {
            // Non-hierarchical / opaque schemes never carry a network host.
            if candidate.eq_ignore_ascii_case("data")
                || candidate.eq_ignore_ascii_case("about")
                || candidate.eq_ignore_ascii_case("javascript")
                || candidate.eq_ignore_ascii_case("blob")
                || candidate.eq_ignore_ascii_case("mailto")
                || candidate.eq_ignore_ascii_case("view-source")
            {
                return String::new();
            }
            let after_colon = &url[colon + 1..];
            if candidate.eq_ignore_ascii_case("file") {
                is_file_scheme = true;
                let b = after_colon.as_bytes();
                if b.len() >= 2 && matches!(b[0], b'/' | b'\\') && matches!(b[1], b'/' | b'\\') {
                    &after_colon[2..]
                } else {
                    return String::new();
                }
            } else if candidate.eq_ignore_ascii_case("http")
                || candidate.eq_ignore_ascii_case("https")
                || candidate.eq_ignore_ascii_case("ws")
                || candidate.eq_ignore_ascii_case("wss")
                || candidate.eq_ignore_ascii_case("ftp")
            {
                if after_colon.starts_with('/') || after_colon.starts_with('\\') {
                    after_colon.trim_start_matches(['/', '\\'])
                } else {
                    return String::new();
                }
            } else if let Some(rest) = after_colon.strip_prefix("//") {
                rest
            } else {
                // Distinguish bare `host:port/path` from opaque `scheme:opaque`.
                let port_part = &before_delim[colon + 1..];
                if !port_part.is_empty() && port_part.bytes().all(|b| b.is_ascii_digit()) {
                    url
                } else {
                    return String::new();
                }
            }
        } else {
            url
        }
    } else {
        url
    };

    let authority = without_scheme
        .split(['/', '\\', '?', '#'])
        .next()
        .unwrap_or("");
    if is_file_scheme
        && authority.len() == 2
        && authority.as_bytes()[0].is_ascii_alphabetic()
        && authority.as_bytes()[1] == b':'
    {
        return String::new();
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    // An IPv6 host keeps its brackets and its colons.
    let end = if host_port.starts_with('[') {
        host_port.find(']').map(|i| i + 1)
    } else {
        host_port.find(':')
    };
    host_port[..end.unwrap_or(host_port.len())]
        .trim_end_matches('.')
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_from_hex_rejects_non_ascii_without_panicking() {
        assert_eq!(Color::from_hex("#112233"), Some(Color::rgb(0x11, 0x22, 0x33)));
        assert_eq!(
            Color::from_hex("11223344"),
            Some(Color::rgba(0x11, 0x22, 0x33, 0x44))
        );
        // Multi-byte UTF-8 strings with byte length 6 or 8 must not panic when slicing.
        assert_eq!(Color::from_hex("#€€"), None);
        assert_eq!(Color::from_hex("€€"), None);
        assert_eq!(Color::from_hex("#€€ab"), None);
        assert_eq!(Color::from_hex("фффф"), None);
    }

    #[test]
    fn extract_host_handles_schemes_control_chars_backslashes_and_fqdn_dots() {
        // Non-hierarchical / opaque schemes must never leak hosts from their payload.
        for url in [
            "data:text/html,https://evil.example/page",
            "DATA:text/html,http://evil.example/page",
            "about:blank",
            "about:https://evil.example/",
            "javascript://example.com/%0aalert(1)",
            "JavaScript:fetch('https://evil.example')",
            "blob:https://example.com/550e8400-e29b-41d4-a716-446655440000",
            "mailto:user@example.com",
            "view-source:https://example.com/page",
            "file:///C:/Users/alice/index.html",
            "file:/C:/Users/alice/index.html",
            "file://C:/Users/alice/index.html",
        ] {
            assert_eq!(extract_host(url), "", "{url}");
        }

        assert_eq!(extract_host("file://fileserver/share/doc.html"), "fileserver");
        assert_eq!(extract_host("https://example.com./path"), "example.com");
        assert_eq!(extract_host("https://Example.COM.:8443/path"), "example.com");
        assert_eq!(extract_host("https://evil.com\\@good.com/"), "evil.com");
        assert_eq!(extract_host("https://ex\tample.com/\r\nfoo"), "example.com");
        assert_eq!(extract_host("https://user:pass@Example.org:443/x"), "example.org");
        assert_eq!(extract_host("http://[::1]:8080/a"), "[::1]");
        assert_eq!(extract_host("[::1]:8080/a"), "[::1]");
        assert_eq!(extract_host("localhost:8080/a"), "localhost");
        assert_eq!(extract_host("wooble://history"), "history");
    }
}
