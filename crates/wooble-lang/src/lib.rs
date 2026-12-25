//! Wooble Lang — ultra-lightweight embedded customization DSL and bytecode VM
//! for the Wooble browser.

pub mod ast;
pub mod compiler;
pub mod edit;
pub mod lexer;
mod modules;
pub mod parser;
pub mod trackers;
pub mod vm;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use wooble_types::{
    Action, CosmeticFilter, KeyBinding, LangDiagnostic, MemoryPolicy, PaletteCommand, RequestFilter, RequestInfo,
    RuleDecision, ScriptEngine, SearchEngine, StatusBarConfig, TabOpenFilter, TabSnapshot, ThemeConfig,
    WorkspaceConfig,
};

use crate::compiler::{CompiledHook, compile_program};
use crate::vm::EvalContext;

/// Built-in default `.wbl` script compiled by [`WoobleRuntime::default_runtime`].
pub const DEFAULT_SCRIPT: &str = r#"// Wooble Browser Default Customization Script (.wbl)

theme "folders" {
    bg: #ffffff
    surface: #f0f0f3
    fg: #16161a
    muted: #5c5c66
    accent: #2f5bd8
    border: #dcdce2
    radius: 10
    font_size: 14
    tabs: folders
    topbar: normal
}

// While Windows is dark. What is not set here comes from the theme above.
theme "night" dark {
    bg: #15161b
    surface: #22242c
    fg: #ececf1
    muted: #a0a1ad
    accent: #3a5fc4
    border: #33353f
}

memory {
    hibernate_after: 3m
    ram_budget: 512mb
    max_active_tabs: 4
    keep_alive: ["music.*", "web.telegram.org", "localhost"]
    suspend_media_in_bg: true
}

on request where host.is_tracker() {
    block()
}

on request where resource_type == "document" {
    url.strip_tracking()
}

on tab.open where host.matches("*.news.*") {
    tab.set_js(false)
    notify("JS disabled on heavy news domain")
}

site ["youtube.com", "youtu.be", "twitch.tv", "vimeo.com"] {
    renderer: gpu
}

// More examples, all options are in docs/WOOBLE-LANG.md:
// workspace "Work" { color: #2b8a57 }
// site "github.com" { zoom: 110 }
// search "w" => "https://en.wikipedia.org/w/index.php?search=%s"
// command "Morning" => { tabs.open("mail.google.com"), tabs.open("github.com") }

on tab.idle(3m) where !tab.audio and !tab.pinned {
    tab.hibernate()
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+H" => tabs.hibernate_others()
bind "Ctrl+T"       => tabs.new()
bind "Ctrl+W"       => tabs.close()
bind "Ctrl+Shift+T" => tabs.reopen()
bind "Alt+S"        => view.split_toggle()
bind "Ctrl+B"       => view.sidebar_toggle()
bind "Ctrl+Shift+Z" => view.zen_toggle()
bind "Ctrl+E"       => config.toggle()
bind "Shift+Esc"    => view.task_manager()
"#;

/// Memory and entry statistics for compiled external `blocklist` domain rules.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BlocklistStats {
    pub blocked_domains: usize,
    pub allowed_domains: usize,
    pub heap_bytes: usize,
}

/// Compiled Wooble Lang runtime implementing [`wooble_types::ScriptEngine`].
#[derive(Debug, Clone)]
pub struct WoobleRuntime {
    source: String,
    config_path: Option<PathBuf>,
    domains: Arc<modules::DomainRules>,
    managed_domains: Arc<modules::DomainRules>,
    /// The theme in use: one of the three below, or a preview.
    theme: ThemeConfig,
    plain_theme: ThemeConfig,
    light_theme: Option<ThemeConfig>,
    dark_theme: Option<ThemeConfig>,
    system_dark: bool,
    workspaces: Vec<WorkspaceConfig>,
    memory: MemoryPolicy,
    status_bar: StatusBarConfig,
    bindings: Vec<KeyBinding>,
    commands: Vec<PaletteCommand>,
    search_engines: Vec<SearchEngine>,
    request_hooks: Vec<CompiledHook>,
    tab_open_hooks: Vec<CompiledHook>,
    tab_idle_hooks: Vec<CompiledHook>,
    bytecode_bytes: usize,
}

impl WoobleRuntime {
    /// Lex, parse, validate, and compile a `.wbl` script into a ready-to-execute runtime.
    pub fn compile(source: &str) -> Result<Self, Vec<LangDiagnostic>> {
        Self::compile_source(source, None)
    }

    pub fn compile_at(source: &str, path: &Path) -> Result<Self, Vec<LangDiagnostic>> {
        Self::compile_source(source, Some(path))
    }

    fn compile_source(source: &str, path: Option<&Path>) -> Result<Self, Vec<LangDiagnostic>> {
        let (program, domains) = match path {
            Some(path) => modules::load(source, path)?,
            None => (parser::parse(source)?, modules::DomainRules::default()),
        };
        let compiled = compile_program(&program)?;
        let mut runtime = Self {
            source: source.to_string(),
            config_path: path.map(Path::to_path_buf),
            domains: Arc::new(domains),
            managed_domains: Arc::new(modules::DomainRules::default()),
            theme: compiled.theme.clone(),
            plain_theme: compiled.theme,
            light_theme: compiled.light_theme,
            dark_theme: compiled.dark_theme,
            system_dark: false,
            workspaces: compiled.workspaces,
            memory: compiled.memory,
            status_bar: compiled.status_bar,
            bindings: compiled.bindings,
            commands: compiled.commands,
            search_engines: compiled.search_engines,
            request_hooks: compiled.request_hooks,
            tab_open_hooks: compiled.tab_open_hooks,
            tab_idle_hooks: compiled.tab_idle_hooks,
            bytecode_bytes: compiled.bytecode_bytes,
        };
        runtime.set_system_dark(false);
        Ok(runtime)
    }

    /// Construct a runtime loaded with Wooble's built-in default configuration and rules.
    pub fn default_runtime() -> Self {
        Self::compile(DEFAULT_SCRIPT).expect("built-in default Wooble script must compile")
    }

    /// Return counts and heap bytes consumed by loaded external `blocklist` domain rules.
    pub fn blocklist_stats(&self) -> BlocklistStats {
        BlocklistStats {
            blocked_domains: self.domains.blocked_count(),
            allowed_domains: self.domains.allowed_count(),
            heap_bytes: self.domains.heap_bytes(),
        }
    }
}

impl Default for WoobleRuntime {
    fn default() -> Self {
        Self::default_runtime()
    }
}

impl ScriptEngine for WoobleRuntime {
    fn reload(&mut self, source: &str) -> Result<(), Vec<LangDiagnostic>> {
        let managed = Arc::clone(&self.managed_domains);
        let mut next = Self::compile_source(source, self.config_path.as_deref())?;
        next.managed_domains = managed;
        next.set_system_dark(self.system_dark);
        *self = next;
        Ok(())
    }

    fn source(&self) -> &str {
        &self.source
    }

    fn theme(&self) -> &ThemeConfig {
        &self.theme
    }

    fn set_system_dark(&mut self, dark: bool) {
        self.system_dark = dark;
        let chosen = if dark { &self.dark_theme } else { &self.light_theme };
        self.theme = chosen.as_ref().unwrap_or(&self.plain_theme).clone();
    }

    fn theme_mode(&self) -> Option<bool> {
        let chosen = if self.system_dark { &self.dark_theme } else { &self.light_theme };
        chosen.as_ref().map(|_| self.system_dark)
    }

    fn has_system_themes(&self) -> bool {
        self.light_theme.is_some() || self.dark_theme.is_some()
    }

    fn preview_theme(&mut self, theme: ThemeConfig) {
        self.theme = theme;
    }

    fn status_bar(&self) -> StatusBarConfig {
        self.status_bar
    }

    fn memory_policy(&self) -> &MemoryPolicy {
        &self.memory
    }

    fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }

    fn commands(&self) -> &[PaletteCommand] {
        &self.commands
    }

    fn search_engines(&self) -> &[SearchEngine] {
        &self.search_engines
    }

    fn workspaces(&self) -> &[WorkspaceConfig] {
        &self.workspaces
    }

    fn rule_count(&self) -> usize {
        self.request_hooks.len() + self.tab_open_hooks.len() + self.tab_idle_hooks.len()
    }

    fn bytecode_bytes(&self) -> usize {
        self.bytecode_bytes
    }

    fn eval_request(&self, req: &RequestInfo) -> (RuleDecision, Vec<Action>) {
        let ctx = EvalContext::Request(req);
        let mut decision: Option<RuleDecision> = None;
        let mut all_actions = Vec::new();

        for hook in &self.request_hooks {
            let actions = vm::execute(&hook.chunk, &ctx).into_actions();
            for action in actions {
                decision = decision.or_else(|| request_decision(&action, req));
                all_actions.push(action);
            }
            if decision.is_some() {
                break;
            }
        }

        let final_decision = decision.unwrap_or_else(|| {
            if domain_rules_block(&self.domains, &self.managed_domains, &req.host, req.is_third_party) {
                RuleDecision::Block
            } else {
                RuleDecision::Allow
            }
        });
        (final_decision, all_actions)
    }

    fn eval_tab_open(&self, tab: &TabSnapshot) -> Vec<Action> {
        let ctx = EvalContext::Tab(tab);
        let mut all_actions = Vec::new();
        for hook in &self.tab_open_hooks {
            all_actions.extend(vm::execute(&hook.chunk, &ctx).into_actions());
        }
        all_actions
    }

    fn eval_tab_idle(&self, tab: &TabSnapshot) -> Vec<Action> {
        let ctx = EvalContext::Tab(tab);
        let mut all_actions = Vec::new();
        for hook in &self.tab_idle_hooks {
            all_actions.extend(vm::execute(&hook.chunk, &ctx).into_actions());
        }
        all_actions
    }

    fn snapshot_request_filter(&self) -> Option<RequestFilter> {
        let hooks = self.request_hooks.clone();
        let domains = Arc::clone(&self.domains);
        let managed = Arc::clone(&self.managed_domains);
        Some(Arc::new(move |req: &RequestInfo| {
            let ctx = EvalContext::Request(req);
            for hook in &hooks {
                for action in vm::execute(&hook.chunk, &ctx).into_actions() {
                    if let Some(decision) = request_decision(&action, req) {
                        return decision;
                    }
                }
            }
            if domain_rules_block(&domains, &managed, &req.host, req.is_third_party) {
                RuleDecision::Block
            } else {
                RuleDecision::Allow
            }
        }))
    }

    fn snapshot_tab_open_filter(&self) -> Option<TabOpenFilter> {
        let hooks = self.tab_open_hooks.clone();
        Some(std::rc::Rc::new(move |tab: &TabSnapshot| {
            let ctx = EvalContext::Tab(tab);
            let mut all_actions = Vec::new();
            for hook in &hooks {
                all_actions.extend(vm::execute(&hook.chunk, &ctx).into_actions());
            }
            all_actions
        }))
    }

    fn snapshot_cosmetic_filter(&self) -> Option<CosmeticFilter> {
        let domains = Arc::clone(&self.domains);
        let managed = Arc::clone(&self.managed_domains);
        let has_request_blocking = !self.request_hooks.is_empty()
            || domains.blocked_count() > 0
            || managed.blocked_count() > 0;
        Some(std::rc::Rc::new(move |host: &str| {
            domains.combined_cosmetic_css(&managed, host, has_request_blocking)
        }))
    }

    fn load_managed_blocklists(&mut self, paths: &[PathBuf]) -> (usize, usize) {
        let loaded = modules::load_managed_files(paths);
        let counts = (loaded.blocked_count(), loaded.cosmetic_count());
        self.managed_domains = Arc::new(loaded);
        counts
    }

    fn blocklist_counts(&self) -> (usize, usize) {
        (
            self.domains.blocked_count() + self.managed_domains.blocked_count(),
            self.domains.cosmetic_count() + self.managed_domains.cosmetic_count(),
        )
    }
}

/// Mistakes of `source` found without its imports and block lists: fast enough to run while typing.
pub fn check(source: &str) -> Vec<LangDiagnostic> {
    let mut program = match parser::parse(source) {
        Ok(program) => program,
        Err(errors) => return errors,
    };
    // An imported file may define the constants used here.
    if program.items.iter().any(|item| matches!(item, ast::Item::Import(_))) {
        return Vec::new();
    }
    program.items.retain(|item| !matches!(item, ast::Item::Blocklist(_)));
    compile_program(&program).err().unwrap_or_default()
}

/// User `@@||` allowlists in `domains` override blocks from `managed`.
fn domain_rules_block(
    domains: &modules::DomainRules,
    managed: &modules::DomainRules,
    host: &str,
    is_third_party: bool,
) -> bool {
    if domains.allows(host) {
        return false;
    }
    domains.blocks(host, is_third_party) || managed.blocks(host, is_third_party)
}

/// Parse and validate a `redirect(...)` target URL: only `http://` and `https://` URLs with a host
/// and without control characters are allowed.
pub(crate) fn parse_redirect_url(raw: &str) -> Option<url::Url> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some() {
        Some(parsed)
    } else {
        None
    }
}

/// What `action` decides about `req`. The first decision of a rule is the one in force.
fn request_decision(action: &Action, req: &RequestInfo) -> Option<RuleDecision> {
    match action {
        Action::BlockRequest => Some(RuleDecision::Block),
        Action::AllowRequest => Some(RuleDecision::Allow),
        // Only allow http/https redirects, and normalize before comparing so a page
        // redirected to itself (e.g. `https://example.com` vs `https://example.com/`) cannot loop.
        Action::Redirect(target) => {
            let target_url = parse_redirect_url(target)?;
            if let Ok(req_url) = url::Url::parse(req.url.trim()) {
                if target_url == req_url {
                    return None;
                }
            } else if target.trim() == req.url.trim() {
                return None;
            }
            Some(RuleDecision::Redirect(target.clone()))
        }
        Action::StripTracking => strip_tracking(&req.url).map(RuleDecision::Redirect),
        _ => None,
    }
}

fn strip_tracking(raw_url: &str) -> Option<String> {
    let mut url = url::Url::parse(raw_url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let query = url.query()?;
    let kept: Vec<_> = query.split('&').filter(|pair| {
        let key = url::form_urlencoded::parse(pair.as_bytes())
            .next()
            .map(|(key, _)| key.to_ascii_lowercase())
            .unwrap_or_default();
        !key.starts_with("utm_") && !matches!(key.as_str(), "fbclid" | "gclid" | "yclid")
    }).collect();
    let cleaned = kept.join("&");
    if cleaned == query {
        return None;
    }
    url.set_query((!cleaned.is_empty()).then_some(cleaned.as_str()));
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::{Span, TokenKind, tokenize};
    use crate::vm::{Chunk, Const, OpCode, VmOutcome, execute_with_fuel};
    use wooble_types::{Color, TabLayout, TopbarStyle};

    const REAL_WOOBLE_WBL: &str = include_str!("../../../wooble.wbl");

    #[test]
    fn resolves_config_files_and_applies_tracking_cleanup_to_live_requests() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("wooble.wbl");
        std::fs::write(directory.path().join("site.wbl"),
            r#"on tab.open where host == "example.org" { tab.set_zoom(125) }
               status_bar { shield: false }"#,
        ).unwrap();
        std::fs::write(directory.path().join("domains.txt"),
            "||tracker.example^\n@@||allowed.tracker.example^\n0.0.0.0 ads.example\n",
        ).unwrap();
        let source = r#"import "site.wbl"
            blocklist "domains.txt"
            memory { ram_budget: 0.5gb }
            on request where resource_type == "document" { url.strip_tracking() }"#;
        let mut runtime = WoobleRuntime::compile_at(source, &root).unwrap();
        assert!(!runtime.status_bar().shield);
        assert_eq!(runtime.memory_policy().ram_budget_mib, Some(512));
        assert_eq!(runtime.eval_tab_open(&sample_tab("example.org", 0, false, false, true)), vec![Action::SetZoom(125)]);
        let filter = runtime.snapshot_request_filter().unwrap();
        let tracking = sample_req("example.org", "/?keep=a%20b&UTM_source=test&gclid=123#anchor", "document", false);
        let cleaned = RuleDecision::Redirect("https://example.org/?keep=a%20b#anchor".into());
        assert_eq!(filter(&tracking), cleaned);
        assert_eq!(runtime.eval_request(&tracking).0, cleaned);
        assert_eq!(filter(&sample_req("sub.tracker.example", "/", "image", true)), RuleDecision::Block);
        assert_eq!(filter(&sample_req("allowed.tracker.example", "/", "image", true)), RuleDecision::Allow);
        assert_eq!(filter(&sample_req("ads.example", "/", "image", true)), RuleDecision::Block);
        std::fs::write(directory.path().join("site.wbl"), r#"import "site.wbl""#).unwrap();
        assert!(runtime.reload(source).is_err());
        assert!(!runtime.status_bar().shield);
    }

    #[test]
    fn cosmetic_hiding_rules_cache_and_managed_blocklists_work() {
        let dir = tempfile::tempdir().unwrap();
        let list = dir.path().join("easylist-mini.txt");
        std::fs::write(
            &list,
            concat!(
                "! Title: Mini EasyList\n",
                "||ad.blocked.example^\n",
                "||widget.example^$third-party\n",
                "||popup-only.example^$popup\n",
                "##.global-ad-banner\n",
                "##div:has-text(unsafe-procedural)\n",
                "news.example.org##.sponsored-card\n",
                "safe.example.org#@#.global-ad-banner\n",
            ),
        )
        .unwrap();

        let mut rt = WoobleRuntime::default_runtime();
        let (domains, cosmetic) = rt.load_managed_blocklists(&[list.clone()]);
        assert_eq!(domains, 2);
        assert_eq!(cosmetic, 3);
        assert_eq!(
            rt.eval_request(&sample_req("sub.ad.blocked.example", "/a.js", "script", true)).0,
            RuleDecision::Block
        );

        let cosmetic_fn = rt.snapshot_cosmetic_filter().unwrap();
        let news_css = cosmetic_fn("www.news.example.org").unwrap();
        assert!(news_css.contains(".global-ad-banner"));
        assert!(news_css.contains(".sponsored-card"));
        assert!(!news_css.contains("has-text"));

        let safe_css = cosmetic_fn("safe.example.org").unwrap();
        assert!(!safe_css.contains(".global-ad-banner"));

        // Reloading user script preserves managed blocklists AND warm .wooble-cache works.
        rt.reload(DEFAULT_SCRIPT).unwrap();
        assert_eq!(rt.blocklist_counts(), (2, 3));
        let mut rt2 = WoobleRuntime::default_runtime();
        assert_eq!(rt2.load_managed_blocklists(&[list]), (2, 3));
        // Same verdicts from freshly parsed rules and from the disk cache.
        for runtime in [&rt, &rt2] {
            let verdict = |host, third_party| {
                runtime.eval_request(&sample_req(host, "/", "script", third_party)).0
            };
            assert_eq!(verdict("cdn.widget.example", true), RuleDecision::Block);
            assert_eq!(verdict("widget.example", false), RuleDecision::Allow);
            assert_eq!(verdict("popup-only.example", true), RuleDecision::Allow);
        }
    }

    fn sample_req(host: &str, path: &str, resource_type: &str, third_party: bool) -> RequestInfo {
        RequestInfo {
            url: format!("https://{host}{path}"),
            host: host.to_string(),
            path: path.to_string(),
            resource_type: resource_type.to_string(),
            is_third_party: third_party,
        }
    }

    fn sample_tab(
        host: &str,
        idle_secs: u64,
        has_audio: bool,
        pinned: bool,
        js_enabled: bool,
    ) -> TabSnapshot {
        TabSnapshot {
            id: 7,
            url: format!("https://{host}/article/42"),
            host: host.to_string(),
            title: "Sample Tab".to_string(),
            idle_secs,
            has_audio,
            pinned,
            js_enabled,
        }
    }

    #[test]
    fn parses_and_executes_real_wooble_wbl() {
        let rt = WoobleRuntime::compile(REAL_WOOBLE_WBL).expect("wooble.wbl must compile cleanly");

        // The theme is the folder one
        assert_eq!(rt.theme().tabs, TabLayout::Folders);

        // Memory policy matches MemoryPolicy::default()
        assert_eq!(rt.memory_policy(), &MemoryPolicy::default());

        // 10 key bindings
        assert_eq!(rt.bindings().len(), 10);
        assert_eq!(
            rt.bindings()[0],
            KeyBinding {
                chord: "Ctrl+K".into(),
                action: Action::TogglePalette
            }
        );
        assert_eq!(
            rt.bindings()[1],
            KeyBinding {
                chord: "Ctrl+Shift+H".into(),
                action: Action::HibernateOthers
            }
        );
        assert_eq!(
            rt.bindings()[8],
            KeyBinding {
                chord: "Ctrl+E".into(),
                action: Action::ToggleConfigEditor
            }
        );
        assert_eq!(
            rt.bindings()[9],
            KeyBinding {
                chord: "Shift+Esc".into(),
                action: Action::ToggleTaskManager
            }
        );

        // 5 compiled hooks with compact bytecode (includes GPU renderer for video sites)
        assert_eq!(rt.rule_count(), 5);
        assert!(rt.bytecode_bytes() > 65 && rt.bytecode_bytes() < 512);
        assert_eq!(
            rt.eval_tab_open(&sample_tab("www.youtube.com", 0, false, false, true)),
            vec![Action::SetRenderer(wooble_types::RendererMode::Gpu)]
        );

        // Request hook: tracker & ads blocked, clean host allowed
        let (dec, actions) = rt.eval_request(&sample_req(
            "stats.g.doubleclick.net",
            "/pixel.gif",
            "image",
            true,
        ));
        assert_eq!(dec, RuleDecision::Block);
        assert_eq!(actions, vec![Action::BlockRequest]);

        let (dec, actions) = rt.eval_request(&sample_req("ads.example.org", "/ad.js", "script", true));
        assert_eq!(dec, RuleDecision::Block);
        assert_eq!(actions, vec![Action::BlockRequest]);

        let (dec, actions) = rt.eval_request(&sample_req("rust-lang.org", "/", "document", false));
        assert_eq!(dec, RuleDecision::Allow);
        assert_eq!(actions, vec![Action::StripTracking]);

        let (dec, _) = rt.eval_request(&sample_req(
            "rust-lang.org",
            "/?utm_source=x&fbclid=1&keep=yes",
            "document",
            false,
        ));
        assert_eq!(
            dec,
            RuleDecision::Redirect("https://rust-lang.org/?keep=yes".into())
        );

        // Tab open hook: *.news.* disables JS and notifies
        let news_actions = rt.eval_tab_open(&sample_tab("world.news.example", 0, false, false, true));
        assert_eq!(
            news_actions,
            vec![
                Action::SetJs(false),
                Action::Notify("JS disabled on heavy news domain".into()),
            ]
        );
        assert!(rt.eval_tab_open(&sample_tab("docs.rs", 0, false, false, true)).is_empty());

        // Tab idle hook: 3m = 180s threshold, skips audio & pinned tabs
        assert!(rt.eval_tab_idle(&sample_tab("example.com", 179, false, false, true)).is_empty());
        assert_eq!(
            rt.eval_tab_idle(&sample_tab("example.com", 180, false, false, true)),
            vec![Action::HibernateTab]
        );
        assert!(rt.eval_tab_idle(&sample_tab("example.com", 500, true, false, true)).is_empty());
        assert!(rt.eval_tab_idle(&sample_tab("example.com", 500, false, true, true)).is_empty());
    }

    #[test]
    fn site_blocks_set_up_a_domain_and_its_subdomains() {
        let rt = WoobleRuntime::compile(r#"
let video = ["youtube.com", "music.*"]
site "GitHub.com" {
    zoom: 115
    js: false
    css: """
        body::before { content: "\201C"; }
    """
    script: "go()"
    user_agent: "UA"
}
site video { renderer: gpu, sleep: false }
site "awake.test" { sleep: false }
memory { keep_alive: ["localhost"] }
"#).unwrap();
        let open = |host: &str| rt.eval_tab_open(&sample_tab(host, 0, false, false, true));
        let github = vec![
            Action::SetZoom(115),
            Action::SetJs(false),
            Action::InjectCss("\n        body::before { content: \"\\201C\"; }\n    ".into()),
            Action::InjectJs("go()".into()),
            Action::SetUserAgent("UA".into()),
        ];
        assert_eq!(open("github.com"), github);
        assert_eq!(open("gist.github.com"), github);
        assert!(open("notgithub.com").is_empty());
        assert_eq!(open("music.example").len(), 1);
        assert_eq!(open("m.youtube.com").len(), 1);
        assert!(open("awake.test").is_empty());
        assert_eq!(rt.rule_count(), 2);
        assert_eq!(
            rt.memory_policy().keep_alive,
            ["localhost", "youtube.com", "*.youtube.com", "music.*", "awake.test", "*.awake.test"]
        );
    }

    #[test]
    fn hooks_branch_with_if_and_else() {
        let rt = WoobleRuntime::compile(r#"
on request where resource_type.matches(["image", "media"]) {
    if host.in_domain("cdn.test") { allow() }
    else if is_third_party and path.ends_with([".gif", ".mp4"]) { block(), notify("Blocked " + host) }
    else { if path == "/" { redirect("https://home.test/") } }
    block()
}
"#).unwrap();
        let filter = rt.snapshot_request_filter().unwrap();
        let home = RuleDecision::Redirect("https://home.test/".into());
        for (host, path, kind, third_party, expected) in [
            ("a.cdn.test", "/x.gif", "image", true, RuleDecision::Allow),
            ("ads.test", "/x.gif", "image", true, RuleDecision::Block),
            ("own.test", "/", "media", false, home),
            ("own.test", "/x.gif", "media", false, RuleDecision::Block),
            ("own.test", "/x.gif", "script", false, RuleDecision::Allow),
        ] {
            let req = sample_req(host, path, kind, third_party);
            assert_eq!(rt.eval_request(&req).0, expected, "{host}{path}");
            assert_eq!(filter(&req), expected, "{host}{path}");
        }
        let blocked = rt.eval_request(&sample_req("ads.test", "/x.gif", "image", true)).1;
        assert!(blocked.contains(&Action::Notify("Blocked ads.test".into())));
    }

    #[test]
    fn text_is_joined_and_replaced() {
        let rt = WoobleRuntime::compile(r#"
let old = "old." + "reddit.com"
on request where host.in_domain("reddit.com") { redirect(url.replace("www.reddit.com", old)) }
on tab.idle where tab.host == "a.test" { notify(tab.host + ": " + tab.idle_secs + " s") }
"#).unwrap();
        let filter = rt.snapshot_request_filter().unwrap();
        let old = RuleDecision::Redirect("https://old.reddit.com/r/rust/?sort=new".into());
        let page = sample_req("www.reddit.com", "/r/rust/?sort=new", "document", false);
        assert_eq!((rt.eval_request(&page).0, filter(&page)), (old.clone(), old));
        // The rule fits the new address too, but a redirect to the same address would never end.
        let page = sample_req("old.reddit.com", "/r/rust/", "document", false);
        assert_eq!((rt.eval_request(&page).0, filter(&page)), (RuleDecision::Allow, RuleDecision::Allow));
        assert_eq!(rt.eval_tab_idle(&sample_tab("a.test", 7, false, false, true)), vec![Action::Notify("a.test: 7 s".into())]);
    }

    #[test]
    fn text_cannot_grow_without_a_limit() {
        let doubled = |lines: usize| (1..=lines).map(|n| format!("let a{n} = a{} + a{}\n", n - 1, n - 1)).collect::<String>();
        let source = format!("let a0 = \"0123456789abcdef\"\n{}", doubled(40));
        let errors = WoobleRuntime::compile(&source).unwrap_err();
        assert!(errors[0].message.contains("too long"), "{errors:?}");

        let source = format!(
            "let a0 = \"0123456789abcdef\"\n{}on tab.idle {{ notify(tab.host.replace(\"\", a14).replace(\"0\", a14)) }}",
            doubled(14)
        );
        let rt = WoobleRuntime::compile(&source).unwrap();
        assert!(rt.eval_tab_idle(&sample_tab("a.test", 1, false, false, true)).is_empty());
    }

    #[test]
    fn binds_and_commands_run_several_actions() {
        let rt = WoobleRuntime::compile(r#"
let mail = "mail.test"
bind "Ctrl+1" => tabs.open(mail)
bind "Ctrl+2" => { workspace.open("Dev") tabs.open(mail), tabs.pin_toggle() }
command "Big text" => { tab.set_zoom(150), tab.set_js(false) }
command "Dark page" => tab.inject_js("""document.body.style.filter = "invert(1)";""")
search "https://ya.ru/search/?text=%s"
search "w" => "https://ru.wikipedia.org/w/index.php?search=%s"
"#).unwrap();
        let actions: Vec<_> = rt.bindings().iter().map(|bind| bind.action.clone()).collect();
        let open = Action::OpenUrl("mail.test".into());
        assert_eq!(actions, [open.clone(), Action::Many(vec![Action::OpenWorkspace("Dev".into()), open, Action::TogglePin])]);
        let commands: Vec<_> = rt.commands().iter().map(|command| (command.title.as_str(), command.action.clone())).collect();
        assert_eq!(commands, [
            ("Big text", Action::Many(vec![Action::SetZoom(150), Action::SetJs(false)])),
            ("Dark page", Action::InjectJs(r#"document.body.style.filter = "invert(1)";"#.into())),
        ]);
        let engines: Vec<_> = rt.search_engines().iter().map(|engine| engine.keyword.as_str()).collect();
        assert_eq!(engines, ["", "w"]);
    }

    #[test]
    fn words_of_new_blocks_are_still_free_names() {
        let rt = WoobleRuntime::compile(r#"
let site = "a.test"
let search = "https://s.test/?q=%s"
let command = "Go"
let if = 120
site site { zoom: if }
search search
command command => tabs.open(site)
on tab.open where host == site { notify(command) }
"#).unwrap();
        assert_eq!(
            rt.eval_tab_open(&sample_tab("a.test", 0, false, false, true)),
            vec![Action::SetZoom(120), Action::Notify("Go".into())]
        );
        assert_eq!((rt.commands().len(), rt.search_engines().len()), (1, 1));
    }

    #[test]
    fn examples_in_the_documentation_compile() {
        let docs = include_str!("../../../docs/WOOBLE-LANG.md");
        let examples: Vec<_> = docs.split("```wbl").skip(1).map(|rest| rest.split("```").next().unwrap()).collect();
        assert_eq!(examples.len(), 2);
        for example in examples {
            WoobleRuntime::compile(example).unwrap_or_else(|errors| panic!("{errors:?}\n{example}"));
        }
    }

    #[test]
    fn mistakes_in_new_blocks_are_explained() {
        for (source, line, col, message) in [
            ("site \"https://a.test/\" { zoom: 110 }", 1, 6, "without `https://`"),
            ("site \"a.test\" {\n  zom: 110\n}", 2, 3, "unknown `site` field `zom`"),
            ("site \"a.test\" { zoom: 1000 }", 1, 17, "from 50 to 300"),
            ("site [\"a.test\", 5] { zoom: 110 }", 1, 6, "list of strings"),
            ("search \"https://a.test/\"", 1, 8, "`%s`"),
            ("search \"two words\" => \"https://a.test/%s\"", 1, 8, "one word"),
            ("command \"x\" => {}", 1, 17, "expected action name"),
            ("command \"\" => tabs.new()", 1, 9, "command title cannot be empty"),
            ("bind \"Ctrl+1\" => tabs.open()", 1, 18, "expects 1 argument"),
            ("on tab.open { if host { tab.hibernate() } }", 1, 18, "`if` condition"),
            ("on tab.open { if tab.js { block() } }", 1, 27, "on request"),
            ("on tab.open { notify(1 + 2) }", 1, 24, "joins text"),
            ("on tab.open where host.replace(\"a\") == \"b\" {}", 1, 24, "2 strings"),
            ("let a = \"\"\"\n\nx", 1, 9, "unterminated"),
            ("let a = \"\"\"\n\n\"\"\" + #fff000", 3, 5, "joins text"),
        ] {
            let errors = WoobleRuntime::compile(source).unwrap_err();
            let error = &errors[0];
            assert!(error.message.contains(message), "{source}: {errors:?}");
            assert_eq!((error.line, error.col), (line, col), "{source}: {errors:?}");
        }
    }

    #[test]
    fn default_runtime_works() {
        let rt = WoobleRuntime::default_runtime();
        assert_eq!(rt.theme().tabs, TabLayout::Folders);
        assert_eq!(rt.memory_policy(), &MemoryPolicy::default());
        assert_eq!(rt.rule_count(), 5);
        assert_eq!(
            rt.eval_tab_open(&sample_tab("www.youtube.com", 0, false, false, true)),
            vec![Action::SetRenderer(wooble_types::RendererMode::Gpu)]
        );
        assert!(rt.eval_tab_open(&sample_tab("example.com", 0, false, false, true)).is_empty());
        assert!(rt.bytecode_bytes() > 0);
        assert!(!rt.source().is_empty());
    }

    #[test]
    fn lexer_tracks_spans_comments_literals_and_escapes() {
        let src = r#"// line comment
/* multi-line
   block comment */
let col = #11223344
let dur_ms = 500ms
let dur_h = 1h
let msg = "hi \"wooble\"\n\t\\"
"#;
        let tokens = tokenize(src).expect("should lex cleanly");
        assert_eq!(tokens[0].kind, TokenKind::Let);
        assert_eq!(tokens[0].span, Span::new(4, 1));

        assert_eq!(tokens[3].kind, TokenKind::Color(Color::rgba(0x11, 0x22, 0x33, 0x44)));
        assert_eq!(tokens[3].span, Span::new(4, 11));

        assert_eq!(tokens[7].kind, TokenKind::Duration(0.5));
        assert_eq!(tokens[7].span, Span::new(5, 14));

        assert_eq!(tokens[11].kind, TokenKind::Duration(3600.0));
        assert_eq!(tokens[11].span, Span::new(6, 13));

        assert_eq!(tokens[15].kind, TokenKind::Str("hi \"wooble\"\n\t\\".into()));
        assert_eq!(tokens[15].span, Span::new(7, 11));
    }

    #[test]
    fn let_constants_work_across_theme_memory_binds_and_hooks() {
        let src = r#"
let theme_name = "solar"
let bg_hex = #102030
let accent_hex = #ff8800aa
let sidebar_w = 260
let auto_hide = true
let bar_mode = "hidden"
let idle_limit = 45s
let max_tabs = 6
let kept = ["localhost", "music.*"]
let ad_pat = "*.tracker.test"
let redir = "https://safe.local/blank"
let alert_msg = "Redirected!"
let key_reload = "Ctrl+R"

theme theme_name {
    bg: bg_hex,
    accent: accent_hex,
    radius: 12.5,
    font_size: 15,
    tabs: vertical(width: sidebar_w, autohide: auto_hide),
    topbar: bar_mode,
}

memory {
    hibernate_after: idle_limit,
    max_active_tabs: max_tabs,
    keep_alive: kept,
    suspend_media_in_bg: false,
}

on request where host.matches(ad_pat) and is_third_party {
    redirect(redir)
    notify(alert_msg)
}

on tab.idle(idle_limit) where tab.idle_secs >= idle_limit and not tab.pinned {
    tab.hibernate()
}

bind key_reload => nav.reload()
bind "Alt+N" => notify(alert_msg)
"#;
        let rt = WoobleRuntime::compile(src).expect("constants script must compile");
        assert_eq!(rt.theme().name, "solar");
        assert_eq!(rt.theme().bg, Color::rgb(0x10, 0x20, 0x30));
        assert_eq!(rt.theme().accent, Color::rgba(0xff, 0x88, 0x00, 0xaa));
        assert_eq!(rt.theme().radius, 12.5);
        assert_eq!(rt.theme().font_size, 15.0);
        assert_eq!(
            rt.theme().tabs,
            TabLayout::Vertical {
                width: 260.0,
                autohide: true
            }
        );
        assert_eq!(rt.theme().topbar, TopbarStyle::Hidden);

        assert_eq!(rt.memory_policy().hibernate_after_secs, 45);
        assert_eq!(rt.memory_policy().max_active_tabs, 6);
        assert_eq!(
            rt.memory_policy().keep_alive,
            vec!["localhost".to_string(), "music.*".to_string()]
        );
        assert!(!rt.memory_policy().suspend_media_in_bg);

        assert_eq!(
            rt.bindings(),
            &[
                KeyBinding {
                    chord: "Ctrl+R".into(),
                    action: Action::Reload,
                },
                KeyBinding {
                    chord: "Alt+N".into(),
                    action: Action::Notify("Redirected!".into()),
                },
            ]
        );

        let (dec, actions) =
            rt.eval_request(&sample_req("x.tracker.test", "/p", "script", true));
        assert_eq!(dec, RuleDecision::Redirect("https://safe.local/blank".into()));
        assert_eq!(
            actions,
            vec![
                Action::Redirect("https://safe.local/blank".into()),
                Action::Notify("Redirected!".into()),
            ]
        );

        // First-party does not match `and is_third_party`
        let (dec, actions) =
            rt.eval_request(&sample_req("x.tracker.test", "/p", "script", false));
        assert_eq!(dec, RuleDecision::Allow);
        assert!(actions.is_empty());

        // Tab idle at 44s vs 45s
        assert!(rt.eval_tab_idle(&sample_tab("a.com", 44, false, false, true)).is_empty());
        assert_eq!(
            rt.eval_tab_idle(&sample_tab("a.com", 45, false, false, true)),
            vec![Action::HibernateTab]
        );
    }

    #[test]
    fn supports_all_bind_actions_and_horizontal_theme() {
        let src = r#"
theme "flat" {
    tabs: horizontal
    topbar: normal
}
bind "1"  => palette.toggle()
bind "2"  => tabs.hibernate_others()
bind "3"  => tabs.hibernate()
bind "4"  => tabs.new()
bind "5"  => tabs.close()
bind "6"  => tabs.next()
bind "7"  => tabs.prev()
bind "8"  => view.split_toggle()
bind "9"  => view.sidebar_toggle()
bind "10" => view.zen_toggle()
bind "11" => config.toggle()
bind "12" => nav.reload()
bind "13" => nav.back()
bind "14" => nav.forward()
bind "15" => nav.focus_url()
bind "16" => notify("hello")
"#;
        let rt = WoobleRuntime::compile(src).expect("all actions must compile");
        assert_eq!(rt.theme().tabs, TabLayout::Horizontal);
        assert_eq!(rt.theme().topbar, TopbarStyle::Normal);
        let folders = WoobleRuntime::compile("theme \"f\" { tabs: folders }").unwrap();
        assert_eq!(folders.theme().tabs, TabLayout::Folders);
        let actions: Vec<Action> = rt.bindings().iter().map(|b| b.action.clone()).collect();
        assert_eq!(
            actions,
            vec![
                Action::TogglePalette,
                Action::HibernateOthers,
                Action::HibernateCurrent,
                Action::NewTab,
                Action::CloseTab,
                Action::NextTab,
                Action::PrevTab,
                Action::ToggleSplitView,
                Action::ToggleSidebar,
                Action::ToggleZenMode,
                Action::ToggleConfigEditor,
                Action::Reload,
                Action::Back,
                Action::Forward,
                Action::FocusAddressBar,
                Action::Notify("hello".into()),
            ]
        );
    }

    #[test]
    fn evaluates_all_expression_methods_operators_and_properties() {
        let src = r#"
on request where url.host == "allow.doubleclick.net" {
    allow()
    notify("allowlisted")
}

on request where (path.starts_with("/track") or url.contains("utm_source=") or host.ends_with(".ads")) and resource_type != "document" {
    block()
}

on tab.open where tab.title.contains("Breaking") and tab.url.starts_with("https://") and tab.js == true and tab.host.ends_with(".org") {
    tab.set_js(false)
}

on tab.idle where tab.idle_secs > 10 and tab.idle_secs <= 60 and not tab.audio {
    notify("warming down")
}
"#;
        let rt = WoobleRuntime::compile(src).expect("expression showcase must compile");

        // Allowlist beats later rules
        let (dec, actions) = rt.eval_request(&sample_req(
            "allow.doubleclick.net",
            "/track/x",
            "script",
            true,
        ));
        assert_eq!(dec, RuleDecision::Allow);
        assert_eq!(
            actions,
            vec![Action::AllowRequest, Action::Notify("allowlisted".into())]
        );

        // Path starts_with + resource_type != "document"
        let (dec, _) = rt.eval_request(&sample_req("site.com", "/track/pixel", "xhr", true));
        assert_eq!(dec, RuleDecision::Block);

        // Document resource_type excluded
        let (dec, _) = rt.eval_request(&sample_req("site.com", "/track/page", "document", false));
        assert_eq!(dec, RuleDecision::Allow);

        // url.contains + host.ends_with
        let (dec, _) = rt.eval_request(&sample_req("site.com", "/p?utm_source=x", "script", true));
        assert_eq!(dec, RuleDecision::Block);
        let (dec, _) = rt.eval_request(&sample_req("banner.ads", "/img.png", "image", true));
        assert_eq!(dec, RuleDecision::Block);

        // tab.open properties
        let mut tab = sample_tab("daily.org", 0, false, false, true);
        tab.title = "Breaking News".into();
        assert_eq!(rt.eval_tab_open(&tab), vec![Action::SetJs(false)]);

        // tab.idle without explicit duration (defaults to 0s)
        let idle_tab = sample_tab("example.com", 30, false, false, true);
        assert_eq!(
            rt.eval_tab_idle(&idle_tab),
            vec![Action::Notify("warming down".into())]
        );
        let too_old_tab = sample_tab("example.com", 61, false, false, true);
        assert!(rt.eval_tab_idle(&too_old_tab).is_empty());
    }

    #[test]
    fn reports_clear_diagnostics_with_line_and_column() {
        // Invalid hex color
        let errs = WoobleRuntime::compile("theme \"bad\" {\n    bg: #12345\n}").unwrap_err();
        assert_eq!(errs[0].line, 2);
        assert_eq!(errs[0].col, 9);

        // Unknown duration unit
        let errs = WoobleRuntime::compile("memory {\n  hibernate_after: 5w\n}").unwrap_err();
        assert_eq!(errs[0].line, 2);
        assert_eq!(errs[0].col, 20);

        // Syntax error recovery reports multiple errors across items
        let errs = WoobleRuntime::compile(
            "theme \"a\" { bg: #000000 }\nbind \"Ctrl+K\" palette.toggle()\non bad.event { block() }",
        )
        .unwrap_err();
        assert!(errs.len() >= 2, "expected multiple diagnostics, got {errs:?}");
        assert_eq!(errs[0].line, 2);
        assert_eq!(errs[1].line, 3);

        // Type & context errors in hooks
        let errs = WoobleRuntime::compile("on request where tab.audio { block() }").unwrap_err();
        assert!(errs[0].message.contains("tab.audio"));

        let errs = WoobleRuntime::compile("on tab.open where host { tab.hibernate() }").unwrap_err();
        assert!(errs[0].message.contains("boolean"));

        let errs = WoobleRuntime::compile("on tab.open { block() }").unwrap_err();
        assert!(errs[0].message.contains("on request"));
    }

    #[test]
    fn reload_preserves_previous_state_on_compile_error() {
        let mut rt = WoobleRuntime::compile(REAL_WOOBLE_WBL).expect("initial compile");
        let prev_theme = rt.theme().clone();
        let prev_memory = rt.memory_policy().clone();
        let prev_bindings = rt.bindings().to_vec();
        let prev_rules = rt.rule_count();
        let prev_bytes = rt.bytecode_bytes();
        let prev_source = rt.source().to_string();

        let err = rt.reload("theme \"broken\" { bg: #nope }\non request where 123 { block() }");
        assert!(err.is_err());

        assert_eq!(rt.theme(), &prev_theme);
        assert_eq!(rt.memory_policy(), &prev_memory);
        assert_eq!(rt.bindings(), prev_bindings.as_slice());
        assert_eq!(rt.rule_count(), prev_rules);
        assert_eq!(rt.bytecode_bytes(), prev_bytes);
        assert_eq!(rt.source(), prev_source);

        // Valid reload updates state
        rt.reload("theme \"light\" { bg: #ffffff }\nmemory { max_active_tabs: 8 }")
            .expect("valid reload");
        assert_eq!(rt.theme().name, "light");
        assert_eq!(rt.theme().bg, Color::rgb(0xff, 0xff, 0xff));
        assert_eq!(rt.memory_policy().max_active_tabs, 8);
        assert_eq!(rt.rule_count(), 0);
        assert_eq!(rt.bytecode_bytes(), 0);
    }

    #[test]
    fn vm_enforces_fuel_limit_on_infinite_loop() {
        let mut chunk = Chunk::new();
        // Infinite self-jump at IP 0: `Jump 0`
        chunk.emit_op(OpCode::Jump);
        chunk.emit_u16(0);

        let req = sample_req("example.com", "/", "document", false);
        let outcome = execute_with_fuel(&chunk, &EvalContext::Request(&req), 64);
        assert_eq!(outcome, VmOutcome::FuelExhausted { actions: vec![] });
    }

    #[test]
    fn empty_and_comment_only_scripts_compile_to_defaults() {
        let rt = WoobleRuntime::compile("  // empty script\n  /* nothing here */\n")
            .expect("comment-only script must compile");
        assert_eq!(rt.theme(), &ThemeConfig::default());
        assert_eq!(rt.memory_policy(), &MemoryPolicy::default());
        assert!(rt.bindings().is_empty());
        assert_eq!(rt.rule_count(), 0);
        assert_eq!(rt.bytecode_bytes(), 0);
    }

    #[test]
    fn unconditional_hooks_and_subsecond_durations_work() {
        let src = r#"
memory {
    hibernate_after: 500ms
}

on request {
    notify("audit")
}

on tab.idle(500ms) {
    tab.hibernate()
}
"#;
        let rt = WoobleRuntime::compile(src).expect("subsecond script must compile");
        assert_eq!(rt.memory_policy().hibernate_after_secs, 1);

        let (dec, actions) = rt.eval_request(&sample_req("example.com", "/", "document", false));
        assert_eq!(dec, RuleDecision::Allow);
        assert_eq!(actions, vec![Action::Notify("audit".into())]);

        // 0s < 0.5s => no hibernate; 1s >= 0.5s => hibernate
        assert!(rt.eval_tab_idle(&sample_tab("a.com", 0, false, false, true)).is_empty());
        assert_eq!(
            rt.eval_tab_idle(&sample_tab("a.com", 1, false, false, true)),
            vec![Action::HibernateTab]
        );
    }

    #[test]
    fn operator_precedence_and_short_circuit_evaluation() {
        let src = r#"
on request where host == "a.com" or host == "b.com" and is_third_party {
    block()
}

on tab.open where not host == "trusted.dev" and !tab.pinned {
    tab.set_js(false)
}
"#;
        let rt = WoobleRuntime::compile(src).expect("precedence script must compile");

        // `host == "a.com"` short-circuits true even when `is_third_party` is false
        let (dec, _) = rt.eval_request(&sample_req("a.com", "/", "document", false));
        assert_eq!(dec, RuleDecision::Block);

        // `and` binds tighter than `or`, so `b.com` + first-party does NOT block
        let (dec, _) = rt.eval_request(&sample_req("b.com", "/", "document", false));
        assert_eq!(dec, RuleDecision::Allow);
        let (dec, _) = rt.eval_request(&sample_req("b.com", "/", "script", true));
        assert_eq!(dec, RuleDecision::Block);

        // `not host == "trusted.dev"` parses as `!(host == "trusted.dev")`
        assert!(rt.eval_tab_open(&sample_tab("trusted.dev", 0, false, false, true)).is_empty());
        assert!(rt.eval_tab_open(&sample_tab("other.dev", 0, false, true, true)).is_empty());
        assert_eq!(
            rt.eval_tab_open(&sample_tab("other.dev", 0, false, false, true)),
            vec![Action::SetJs(false)]
        );
    }

    #[test]
    fn lexer_errors_for_unterminated_tokens_and_invalid_escapes() {
        let errs = tokenize("/* unclosed").unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].message.contains("unterminated block comment"));

        let errs = tokenize("\"unclosed string").unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].message.contains("unterminated string"));

        let errs = tokenize("\"bad \\q escape\"").unwrap_err();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].message.contains("escape"));
    }

    #[test]
    fn parser_recovers_after_missing_closing_brace() {
        let src = "theme \"a\" {\n    bg: #000000\nmemory {\n    bad_field: 1\n}\n";
        let errs = WoobleRuntime::compile(src).unwrap_err();
        // Should report the missing `}` at line 3 (before `memory`)
        assert!(errs.iter().any(|d| d.line == 3 && d.message.contains("`}`")));
    }

    #[test]
    fn url_host_extracts_from_url_when_host_empty() {
        let rt = WoobleRuntime::compile(
            "on request where url.host.is_tracker() { block() }",
        )
        .expect("compile");
        let req = RequestInfo {
            url: "https://mc.yandex.ru/watch/123".into(),
            host: String::new(),
            path: "/watch/123".into(),
            resource_type: "script".into(),
            is_third_party: true,
        };
        let (dec, actions) = rt.eval_request(&req);
        assert_eq!(dec, RuleDecision::Block);
        assert_eq!(actions, vec![Action::BlockRequest]);
    }

    #[test]
    fn pages_named_like_trackers_open_when_the_user_goes_there() {
        let rt = WoobleRuntime::default_runtime();
        for host in ["ads.google.com", "analytics.google.com", "hotjar.com"] {
            let decision = |kind| rt.eval_request(&sample_req(host, "/", kind, true)).0;
            assert_eq!(decision("document"), RuleDecision::Allow, "{host}");
            assert_eq!(decision("script"), RuleDecision::Block, "{host}");
            assert_eq!(decision("iframe"), RuleDecision::Block, "{host}");
        }
    }

    #[test]
    fn tab_set_user_agent_compiles_evaluates_and_validates() {
        let rt = WoobleRuntime::compile(
            r#"
            on tab.open where host.matches("*.mobile.example") {
                tab.set_user_agent("WoobleMobile/1.0")
            }
            "#,
        )
        .expect("tab.set_user_agent must compile");

        let tab_filter = rt.snapshot_tab_open_filter().expect("tab_open_filter");
        assert_eq!(
            rt.eval_tab_open(&sample_tab("m.mobile.example", 0, false, false, true)),
            vec![Action::SetUserAgent("WoobleMobile/1.0".into())]
        );
        assert_eq!(
            tab_filter(&sample_tab("m.mobile.example", 0, false, false, true)),
            vec![Action::SetUserAgent("WoobleMobile/1.0".into())]
        );
        assert!(rt.eval_tab_open(&sample_tab("desktop.example", 0, false, false, true)).is_empty());

        let err = WoobleRuntime::compile(r#"on request { tab.set_user_agent("x") }"#).unwrap_err();
        assert!(err[0].message.contains("on tab.open"));

        let err = WoobleRuntime::compile(r#"on tab.open { tab.set_user_agent(123) }"#).unwrap_err();
        assert!(err[0].message.contains("string"));
    }

    #[test]
    fn tab_set_renderer_supports_gpu_and_software_modes() {
        let rt = WoobleRuntime::compile(
            r#"
            let heavy = "gpu"
            on tab.open where host.matches("*.webgl.example") {
                tab.set_renderer(gpu)
            }
            on tab.open where host == "canvas.example" {
                tab.set_renderer(heavy)
            }
            on tab.open where host == "docs.example" {
                tab.set_renderer(software)
            }
            "#,
        )
        .expect("tab.set_renderer must compile");

        assert_eq!(
            rt.eval_tab_open(&sample_tab("demo.webgl.example", 0, false, false, true)),
            vec![Action::SetRenderer(wooble_types::RendererMode::Gpu)]
        );
        assert_eq!(
            rt.eval_tab_open(&sample_tab("canvas.example", 0, false, false, true)),
            vec![Action::SetRenderer(wooble_types::RendererMode::Gpu)]
        );
        assert_eq!(
            rt.eval_tab_open(&sample_tab("docs.example", 0, false, false, true)),
            vec![Action::SetRenderer(wooble_types::RendererMode::Software)]
        );

        assert!(WoobleRuntime::compile("on tab.open { tab.set_renderer(vulkan) }").is_err());
        assert!(WoobleRuntime::compile("on request { tab.set_renderer(gpu) }").is_err());
    }

    #[test]
    fn compact_blocklist_reuses_disk_cache_and_stays_compact() {
        let dir = tempfile::tempdir().unwrap();
        let list_path = dir.path().join("full-sample.txt");
        let mut list = String::with_capacity(256 * 1024);
        list.push_str("! Title: Sample EasyList + Hosts\n");
        for i in 0..5_000 {
            list.push_str(&format!("||tracker-{i:05}.adnet.example^\n"));
        }
        for i in 0..250 {
            list.push_str(&format!("@@||safe-{i:04}.tracker-00001.adnet.example^\n"));
        }
        std::fs::write(&list_path, &list).unwrap();

        let root = dir.path().join("wooble.wbl");
        let source = r#"blocklist "full-sample.txt""#;

        let cold = WoobleRuntime::compile_at(source, &root).unwrap();
        let stats = cold.blocklist_stats();
        assert_eq!(stats.blocked_domains, 5_000);
        assert_eq!(stats.allowed_domains, 250);
        // Compact arena: ~35 bytes/domain instead of ~100 bytes/domain for BTreeSet<String>.
        assert!(
            stats.heap_bytes < 220 * 1024,
            "expected compact heap footprint < 220 KiB, got {} bytes",
            stats.heap_bytes
        );

        let cache_dir = dir.path().join(".wooble-cache");
        assert!(cache_dir.exists(), ".wooble-cache must be written on cold load");

        let warm = WoobleRuntime::compile_at(source, &root).unwrap();
        assert_eq!(warm.blocklist_stats(), stats);
        assert_eq!(
            warm.eval_request(&sample_req("sub.tracker-00001.adnet.example", "/", "script", true)).0,
            RuleDecision::Block
        );
        assert_eq!(
            warm.eval_request(&sample_req("safe-0005.tracker-00001.adnet.example", "/", "script", true)).0,
            RuleDecision::Allow
        );
        assert_eq!(
            warm.eval_request(&sample_req("clean.example.org", "/", "document", false)).0,
            RuleDecision::Allow
        );
    }

    #[test]
    fn blocks_const_list_oom_bomb_and_deep_recursion_in_parser_and_compiler() {
        // Exponential ConstVal::List bomb must fail cleanly instead of OOMing.
        let mut bomb = String::from("let a0 = [\"x\", \"y\"]\n");
        for i in 1..=25 {
            bomb.push_str(&format!("let a{i} = [a{}, a{}]\n", i - 1, i - 1));
        }
        assert!(WoobleRuntime::compile(&bomb).is_err());

        // Deep parser nesting must emit diagnostics instead of overflowing the stack.
        let deep_parens = format!("let x = {}true{}", "(".repeat(200), ")".repeat(200));
        let deep_lists = format!("let x = {}1{}", "[".repeat(200), "]".repeat(200));
        let deep_not = format!("let x = {}true", "not ".repeat(200));
        let deep_bang = format!("let x = {}true", "!".repeat(200));
        let deep_if = format!(
            "on request {{ {}block(){} }}",
            "if true { ".repeat(100),
            " }".repeat(100)
        );
        let mut deep_else_if = String::from("on request { if false { block() }");
        for _ in 0..100 {
            deep_else_if.push_str(" else if false { block() }");
        }
        deep_else_if.push_str(" }");
        for src in [deep_parens, deep_lists, deep_not, deep_bang, deep_if, deep_else_if] {
            let errs = WoobleRuntime::compile(&src).unwrap_err();
            assert!(!errs.is_empty());
        }

        // Direct compiler call with deeply nested AST must also enforce depth limits.
        let mut nested_expr = ast::Expr {
            kind: ast::ExprKind::Bool(true),
            span: Span::new(1, 1),
        };
        for _ in 0..100 {
            nested_expr = ast::Expr {
                kind: ast::ExprKind::Unary {
                    op: ast::UnaryOp::Not,
                    expr: Box::new(nested_expr),
                },
                span: Span::new(1, 1),
            };
        }
        let program = ast::Program {
            items: vec![ast::Item::Let(ast::LetDecl {
                name: "x".into(),
                name_span: Span::new(1, 1),
                value: nested_expr,
                span: Span::new(1, 1),
            })],
        };
        assert!(compiler::compile_program(&program).is_err());

        // Empty token slice and missing trailing Eof must never panic or loop forever.
        assert!(parser::parse_tokens(Vec::new()).is_ok());
        assert!(
            parser::parse_tokens(vec![crate::lexer::Token {
                kind: TokenKind::Let,
                span: Span::new(1, 1),
                range: 0..3,
            }])
            .is_err()
        );
    }

    #[test]
    fn vm_enforces_fuel_on_glob_dos_lists_and_fixes_replace_and_in_domain() {
        // Adversarial O(N*M) glob pattern in 1 VM step must exhaust fuel rapidly.
        let mut chunk = Chunk::new();
        let hay = chunk.add_const(Const::Str("a".repeat(20_000))).unwrap();
        let pat = chunk.add_const(Const::Str(format!("*{}b", "a".repeat(10_000)))).unwrap();
        chunk.emit_op(OpCode::LoadConst);
        chunk.emit_u16(hay);
        chunk.emit_op(OpCode::LoadConst);
        chunk.emit_u16(pat);
        chunk.emit_op(OpCode::Matches);
        chunk.emit_op(OpCode::Halt);
        let req = sample_req("example.com", "/", "document", false);
        assert_eq!(
            execute_with_fuel(&chunk, &EvalContext::Request(&req), vm::DEFAULT_FUEL),
            VmOutcome::FuelExhausted { actions: vec![] }
        );

        // Unbounded Const::List iteration must exhaust fuel.
        let mut list_chunk = Chunk::new();
        let hay = list_chunk.add_const(Const::Str("example.com".into())).unwrap();
        let pats = list_chunk
            .add_const(Const::List((0..2_000).map(|i| format!("nope-{i}.test")).collect()))
            .unwrap();
        list_chunk.emit_op(OpCode::LoadConst);
        list_chunk.emit_u16(hay);
        list_chunk.emit_op(OpCode::LoadConst);
        list_chunk.emit_u16(pats);
        list_chunk.emit_op(OpCode::Matches);
        list_chunk.emit_op(OpCode::Halt);
        assert_eq!(
            execute_with_fuel(&list_chunk, &EvalContext::Request(&req), vm::DEFAULT_FUEL),
            VmOutcome::FuelExhausted { actions: vec![] }
        );

        // OpCode::Replace exact length: same-length replacement on 700 KiB text succeeds.
        let mut rep_chunk = Chunk::new();
        let src = rep_chunk.add_const(Const::Str("abcd".repeat(175_000))).unwrap();
        let from = rep_chunk.add_const(Const::Str("abcd".into())).unwrap();
        let to = rep_chunk.add_const(Const::Str("wxyz".into())).unwrap();
        rep_chunk.emit_op(OpCode::LoadConst);
        rep_chunk.emit_u16(src);
        rep_chunk.emit_op(OpCode::LoadConst);
        rep_chunk.emit_u16(from);
        rep_chunk.emit_op(OpCode::LoadConst);
        rep_chunk.emit_u16(to);
        rep_chunk.emit_op(OpCode::Replace);
        rep_chunk.emit_op(OpCode::EmitNotify);
        rep_chunk.emit_op(OpCode::Halt);
        let outcome = execute_with_fuel(&rep_chunk, &EvalContext::Request(&req), vm::DEFAULT_FUEL);
        assert!(matches!(outcome, VmOutcome::Completed { .. }), "{outcome:?}");

        // in_domain normalizes case and strips trailing dots.
        let rt = WoobleRuntime::compile(
            "on request where host.in_domain(\"Example.COM.\") { block() }",
        )
        .unwrap();
        assert_eq!(
            rt.eval_request(&sample_req("SUB.EXAMPLE.COM.", "/", "script", true)).0,
            RuleDecision::Block
        );
        assert_eq!(
            rt.eval_request(&sample_req("notexample.com", "/", "script", true)).0,
            RuleDecision::Allow
        );
    }

    #[test]
    fn validates_redirect_and_tabs_open_urls_and_prevents_self_redirect_loop() {
        for bad_redirect in [
            "on request { redirect(\"javascript:alert(1)\") }",
            "on request { redirect(\"data:text/html,<h1>hi</h1>\") }",
            "on request { redirect(\"file:///C:/Windows/win.ini\") }",
            "let u = \"java\" + \"script:alert(1)\"\non request { redirect(u) }",
        ] {
            assert!(
                WoobleRuntime::compile(bad_redirect).is_err(),
                "expected compile error for `{bad_redirect}`"
            );
        }

        // Dynamic redirect producing javascript: is blocked at runtime too.
        let dyn_rt = WoobleRuntime::compile(
            "on request { redirect(url.replace(\"https://\", \"javascript:\")) }",
        )
        .unwrap();
        let filter = dyn_rt.snapshot_request_filter().unwrap();
        let req = sample_req("example.com", "/", "document", false);
        assert_eq!(dyn_rt.eval_request(&req).0, RuleDecision::Allow);
        assert_eq!(filter(&req), RuleDecision::Allow);

        // Self-redirect loop with equivalent normalized URLs (`https://example.com` vs `https://example.com/`).
        let loop_rt = WoobleRuntime::compile(
            "on request where host == \"example.com\" { redirect(\"https://EXAMPLE.COM:443\") }",
        )
        .unwrap();
        let loop_filter = loop_rt.snapshot_request_filter().unwrap();
        assert_eq!(loop_rt.eval_request(&req).0, RuleDecision::Allow);
        assert_eq!(loop_filter(&req), RuleDecision::Allow);

        // tabs.open scheme validation.
        for ok in [
            "bind \"F1\" => tabs.open(\"https://example.com\")",
            "bind \"F1\" => tabs.open(\"http://localhost:3000\")",
            "bind \"F1\" => tabs.open(\"wooble://history\")",
            "bind \"F1\" => tabs.open(\"about:blank\")",
            "bind \"F1\" => tabs.open(\"mail.google.com\")",
        ] {
            assert!(WoobleRuntime::compile(ok).is_ok(), "expected valid `{ok}`");
        }
        for bad in [
            "bind \"F1\" => tabs.open(\"javascript:alert(1)\")",
            "bind \"F1\" => tabs.open(\"data:text/html,hi\")",
            "bind \"F1\" => tabs.open(\"file:///etc/passwd\")",
            "bind \"F1\" => tabs.open(\"about:srcdoc\")",
            "bind \"F1\" => tabs.open(\"ftp://example.com\")",
            "bind \"F1\" => tabs.open(\"\")",
        ] {
            assert!(WoobleRuntime::compile(bad).is_err(), "expected rejection for `{bad}`");
        }
    }

    #[test]
    fn user_allowlists_override_managed_lists_and_cosmetic_exceptions_combine() {
        let dir = tempfile::tempdir().unwrap();
        let user_list = dir.path().join("user.txt");
        let managed_list = dir.path().join("managed.txt");
        std::fs::write(
            &user_list,
            "@@||override.ad.example^\nnews.example.org#@#.managed-only-ad\n",
        )
        .unwrap();
        std::fs::write(
            &managed_list,
            "||ad.example^\nnews.example.org##.managed-only-ad\nsafe.example.org#@##player-ads\n",
        )
        .unwrap();

        let root = dir.path().join("wooble.wbl");
        let mut rt = WoobleRuntime::compile_at("blocklist \"user.txt\"", &root).unwrap();
        rt.load_managed_blocklists(&[managed_list]);

        let filter = rt.snapshot_request_filter().unwrap();
        let blocked = sample_req("sub.ad.example", "/a.js", "script", true);
        let overridden = sample_req("override.ad.example", "/a.js", "script", true);
        assert_eq!(rt.eval_request(&blocked).0, RuleDecision::Block);
        assert_eq!(filter(&blocked), RuleDecision::Block);
        assert_eq!(rt.eval_request(&overridden).0, RuleDecision::Allow);
        assert_eq!(filter(&overridden), RuleDecision::Allow);

        let cosmetic = rt.snapshot_cosmetic_filter().unwrap();
        let safe_css = cosmetic("safe.example.org").unwrap();
        assert!(!safe_css.contains("#player-ads"), "{safe_css}");
        let news_css = cosmetic("news.example.org").unwrap();
        assert!(!news_css.contains(".managed-only-ad"), "{news_css}");
    }

    #[test]
    fn rejects_non_finite_numbers_and_fixes_const_eval_and_system_theme_let_order() {
        // Overflowing duration (v * 3600 -> inf) must fail cleanly.
        let huge_dur = format!("let d = {}h", "9".repeat(308));
        assert!(WoobleRuntime::compile(&huge_dur).is_err());

        // f64 -> f32 infinity in ThemeConfig must fail cleanly.
        let huge_radius = format!("theme \"bad\" {{ radius: {}.0 }}", "1".to_string() + &"0".repeat(39));
        assert!(WoobleRuntime::compile(&huge_radius).is_err());

        // Exact i64 comparison and formatting in eval_const.
        let rt = WoobleRuntime::compile(
            r#"
let eq_check = 9007199254740993 == 9007199254740992
let ord_check = 9007199254740993 > 9007199254740992
let msg = "" + 9007199254740993
on request where !eq_check and ord_check { notify(msg) }
"#,
        )
        .unwrap();
        let (_, actions) = rt.eval_request(&sample_req("example.com", "/", "document", false));
        assert_eq!(actions, vec![Action::Notify("9007199254740993".into())]);

        // System dark theme captures `let` values in declaration order.
        let mut theme_rt = WoobleRuntime::compile(
            r#"
let c = #112233
theme "night" dark { bg: c }
let c = #445566
theme "day" { bg: c, radius: 12 }
"#,
        )
        .unwrap();
        assert_eq!(theme_rt.theme().bg, Color::rgb(0x44, 0x55, 0x66));
        theme_rt.set_system_dark(true);
        assert_eq!(theme_rt.theme().bg, Color::rgb(0x11, 0x22, 0x33));
        assert_eq!(theme_rt.theme().radius, 12.0);
    }

    #[test]
    #[ignore = "benchmarks memory and lookup speed on full real filter lists in WOOBLE_BLOCKLIST_DIR"]
    fn benchmark_full_blocklists_memory_and_lookup() {
        use std::time::Instant;

        let dir = PathBuf::from(
            std::env::var("WOOBLE_BLOCKLIST_DIR")
                .expect("set WOOBLE_BLOCKLIST_DIR to a folder with .txt filter lists"),
        );
        let mut files: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| {
                let path = entry.ok()?.path();
                if path.is_file() && path.extension().is_some_and(|e| e == "txt") {
                    path.file_name().and_then(|n| n.to_str()).map(str::to_owned)
                } else {
                    None
                }
            })
            .collect();
        files.sort();
        assert!(!files.is_empty(), "no .txt filter lists found in {}", dir.display());

        let cache_dir = dir.join(".wooble-cache");
        let _ = std::fs::remove_dir_all(&cache_dir);

        let mut source = String::new();
        let mut total_input_bytes = 0u64;
        for name in &files {
            total_input_bytes += std::fs::metadata(dir.join(name)).unwrap().len();
            source.push_str(&format!("blocklist \"{name}\"\n"));
        }
        let root = dir.join("bench.wbl");

        let cold_start = Instant::now();
        let cold_rt = WoobleRuntime::compile_at(&source, &root).unwrap();
        let cold_ms = cold_start.elapsed().as_secs_f64() * 1000.0;
        drop(cold_rt);

        let warm_start = Instant::now();
        let warm_rt = WoobleRuntime::compile_at(&source, &root).unwrap();
        let warm_ms = warm_start.elapsed().as_secs_f64() * 1000.0;
        let stats = warm_rt.blocklist_stats();

        let filter = warm_rt.snapshot_request_filter().unwrap();
        let probes = [
            sample_req("stats.g.doubleclick.net", "/pixel.gif", "image", true),
            sample_req("pagead2.googlesyndication.com", "/pagead/js/adsbygoogle.js", "script", true),
            sample_req("www.google-analytics.com", "/g/collect", "xhr", true),
            sample_req("docs.rs", "/servo/latest/servo/", "document", false),
            sample_req("github.com", "/servo/servo", "document", false),
            sample_req("en.wikipedia.org", "/wiki/Rust", "document", false),
        ];
        let iters = 100_000usize;
        let lookup_start = Instant::now();
        let mut blocked_hits = 0usize;
        for i in 0..iters {
            if matches!(filter(&probes[i % probes.len()]), RuleDecision::Block) {
                blocked_hits += 1;
            }
        }
        let lookup_ns = lookup_start.elapsed().as_nanos() as f64 / iters as f64;

        let bytes_per_domain = stats.heap_bytes as f64
            / (stats.blocked_domains + stats.allowed_domains).max(1) as f64;
        println!(
            "BLOCKLIST_BENCH files={} input_kib={:.1} blocked={} allowed={} heap_kib={:.1} heap_mib={:.2} bytes_per_domain={:.1} cold_ms={:.1} warm_ms={:.1} lookup_ns={:.0} blocked_hits={}",
            files.len(),
            total_input_bytes as f64 / 1024.0,
            stats.blocked_domains,
            stats.allowed_domains,
            stats.heap_bytes as f64 / 1024.0,
            stats.heap_bytes as f64 / (1024.0 * 1024.0),
            bytes_per_domain,
            cold_ms,
            warm_ms,
            lookup_ns,
            blocked_hits,
        );
    }
}
