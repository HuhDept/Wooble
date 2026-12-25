use super::*;
use wooble_engine::StubEngine;
use wooble_types::{KeyBinding, LangDiagnostic, MemoryPolicy, TabSnapshot, ThemeConfig};

struct MockScript {
    theme: ThemeConfig,
    policy: MemoryPolicy,
    bindings: Vec<KeyBinding>,
    idle_hook_secs: Option<u64>,
    redirect_from: Option<(String, String)>,
    page_rules: Option<TabOpenFilter>,
}

impl Default for MockScript {
    fn default() -> Self {
        Self {
            theme: ThemeConfig::default(),
            policy: MemoryPolicy::default(),
            bindings: Vec::new(),
            idle_hook_secs: None,
            redirect_from: None,
            page_rules: None,
        }
    }
}

impl ScriptEngine for MockScript {
    fn reload(&mut self, _source: &str) -> Result<(), Vec<LangDiagnostic>> {
        Ok(())
    }
    fn source(&self) -> &str {
        ""
    }
    fn theme(&self) -> &ThemeConfig {
        &self.theme
    }
    fn memory_policy(&self) -> &MemoryPolicy {
        &self.policy
    }
    fn bindings(&self) -> &[KeyBinding] {
        &self.bindings
    }
    fn rule_count(&self) -> usize {
        3
    }
    fn bytecode_bytes(&self) -> usize {
        128
    }

    fn eval_request(&self, req: &RequestInfo) -> (RuleDecision, Vec<Action>) {
        if let Some((pat, target)) = &self.redirect_from
            && glob_match(pat, &req.host)
        {
            return (RuleDecision::Redirect(target.clone()), vec![]);
        }
        if glob_match("ads.*", &req.host)
            || glob_match("*.doubleclick.net", &req.host)
            || req.host.contains("yandex.ru")
            || req.host.contains("google-analytics.com")
            || req.host.contains("facebook.com")
        {
            (RuleDecision::Block, vec![])
        } else {
            (RuleDecision::Allow, vec![])
        }
    }

    fn snapshot_tab_open_filter(&self) -> Option<TabOpenFilter> {
        self.page_rules.clone()
    }

    fn eval_tab_open(&self, tab: &TabSnapshot) -> Vec<Action> {
        if glob_match("*.news.*", &tab.host) {
            vec![
                Action::SetJs(false),
                Action::Notify("JS disabled on news domain".into()),
            ]
        } else if tab.host == "zoomed.test" {
            vec![Action::SetZoom(130)]
        } else {
            vec![]
        }
    }

    fn eval_tab_idle(&self, tab: &TabSnapshot) -> Vec<Action> {
        if let Some(secs) = self.idle_hook_secs
            && tab.idle_secs >= secs
            && !tab.has_audio
            && !tab.pinned
        {
            vec![Action::HibernateTab, Action::Notify("idle".into())]
        } else {
            vec![]
        }
    }
}

#[test]
fn hibernation_destroys_and_waking_recreates_engine_views() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));

    let t1 = core.open_tab("https://docs.rs/servo", &script);
    let t2 = core.open_tab("https://github.com/servo/servo", &script);
    assert_eq!(core.engine.active_view_count(), 2);
    assert_eq!(core.active_tab_id, Some(t2));

    // Cannot hibernate the currently active tab directly.
    assert!(!core.hibernate_tab(t2));
    assert_eq!(core.engine.active_view_count(), 2);

    // Hibernating background tab destroys its engine view and drops estimated RAM.
    assert!(core.hibernate_tab(t1));
    assert_eq!(core.engine.active_view_count(), 1);
    assert!(core.engine.view_info(t1).is_none());
    assert!(core.tab(t1).unwrap().state.is_hibernated());
    assert!((core.tab(t1).unwrap().estimated_ram_mb - HIBERNATED_TAB_RAM_MB).abs() < 0.001);

    // Waking recreates engine view and restores active RAM estimate.
    core.activate_tab(t1);
    assert_eq!(core.engine.active_view_count(), 2);
    assert!(core.engine.view_info(t1).is_some());
    assert!(core.tab(t1).unwrap().state.is_active());
    assert!((core.tab(t1).unwrap().estimated_ram_mb - ACTIVE_TAB_RAM_MB).abs() < 0.001);
}

#[test]
fn split_view_and_pinned_tabs_are_protected_from_hibernation() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));

    let t1 = core.open_tab("https://one.example.com", &script);
    let t2 = core.open_tab("https://two.example.com", &script);
    let t3 = core.open_tab("https://three.example.com", &script);
    let t4 = core.open_tab("https://four.example.com", &script);

    core.toggle_pin(t1);
    core.set_split_tab(Some(t2));
    assert_eq!(core.active_tab_id, Some(t4));
    assert_eq!(core.split_tab_id, Some(t2));

    // Direct hibernation of split tab must be rejected.
    assert!(!core.hibernate_tab(t2));

    // Hibernate others must only sleep t3 (t1 pinned, t2 split, t4 active).
    let slept = core.hibernate_others();
    assert_eq!(slept, 1);
    assert!(!core.tab(t1).unwrap().state.is_hibernated());
    assert!(!core.tab(t2).unwrap().state.is_hibernated());
    assert!(core.tab(t3).unwrap().state.is_hibernated());
    assert!(!core.tab(t4).unwrap().state.is_hibernated());
    assert_eq!(core.engine.active_view_count(), 3);
}

#[test]
fn memory_policy_respects_keep_alive_and_triggers_idle_hooks() {
    let mut script = MockScript::default();
    script.policy.hibernate_after_secs = 180;
    script.policy.keep_alive = vec!["music.*".into(), "localhost".into()];
    script.idle_hook_secs = Some(60);

    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let keep_tab = core.open_tab("https://music.example.com/radio", &script);
    let normal_tab = core.open_tab("https://example.org/article", &script);
    let _active_tab = core.open_tab("https://wooble.dev/start", &script);

    core.tab_mut(keep_tab).unwrap().extra_idle_secs = 600;
    core.tab_mut(normal_tab).unwrap().extra_idle_secs = 75; // Triggers 60s `.wbl` idle hook!

    let hibernated = core.enforce_memory_policy(&script);
    assert_eq!(hibernated, 1);
    assert!(
        !core.tab(keep_tab).unwrap().state.is_hibernated(),
        "keep_alive glob must protect music.example.com"
    );
    assert!(
        core.tab(normal_tab).unwrap().state.is_hibernated(),
        ".wbl on tab.idle hook must hibernate idle normal tab"
    );
    assert_eq!(core.engine.active_view_count(), 2);
}

#[test]
fn max_active_tabs_evicts_oldest_unprotected_background_tabs() {
    let mut script = MockScript::default();
    script.policy.hibernate_after_secs = 9999;
    script.policy.max_active_tabs = 2;
    script.policy.keep_alive = vec!["localhost".into()];

    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let t_oldest = core.open_tab("https://oldest.example.com", &script);
    let t_mid = core.open_tab("https://mid.example.com", &script);
    let t_local = core.open_tab("http://localhost:3000", &script);
    let t_active = core.open_tab("https://active.example.com", &script);

    core.tab_mut(t_oldest).unwrap().extra_idle_secs = 50;
    core.tab_mut(t_mid).unwrap().extra_idle_secs = 20;
    core.tab_mut(t_local).unwrap().extra_idle_secs = 100;

    let evicted = core.enforce_memory_policy(&script);
    assert_eq!(evicted, 2);
    assert!(core.tab(t_oldest).unwrap().state.is_hibernated());
    assert!(core.tab(t_mid).unwrap().state.is_hibernated());
    assert!(!core.tab(t_local).unwrap().state.is_hibernated());
    assert!(!core.tab(t_active).unwrap().state.is_hibernated());
    assert_eq!(core.engine.active_view_count(), 2);
}

#[test]
fn history_navigation_and_tab_open_js_policy_work() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));

    let id = core.open_tab("https://wooble.dev/start", &script);
    assert!(core.tab(id).unwrap().js_enabled);

    core.navigate_tab(id, "world.news.example/breaking", &script);
    assert_eq!(core.tab(id).unwrap().url, "https://world.news.example/breaking");
    assert!(
        !core.tab(id).unwrap().js_enabled,
        "*.news.* tab.open rule should disable JS"
    );
    assert!(!core.engine.view_info(id).unwrap().js_enabled);

    core.navigate_tab(id, "rust servo browser", &script);
    assert!(core.tab(id).unwrap().url.starts_with("https://duckduckgo.com/?q="));
    assert!(core.tab(id).unwrap().can_go_back());
    assert!(!core.tab(id).unwrap().can_go_forward());

    assert!(core.go_back(id));
    assert_eq!(core.tab(id).unwrap().url, "https://world.news.example/breaking");
    assert!(core.tab(id).unwrap().can_go_forward());

    assert!(core.go_back(id));
    assert_eq!(core.tab(id).unwrap().url, "https://wooble.dev/start");
    assert!(!core.go_back(id));

    assert!(core.go_forward(id));
    assert_eq!(core.tab(id).unwrap().url, "https://world.news.example/breaking");

    // Navigating to a new page from mid-history truncates old forward entries.
    core.navigate_tab(id, "https://docs.rs/servo", &script);
    assert!(!core.tab(id).unwrap().can_go_forward());
    assert_eq!(core.tab(id).unwrap().history.len(), 3);

    let tab = core.tab_mut(id).unwrap();
    for page in 0..200 {
        tab.push_history(format!("https://example.org/{page}"));
    }
    assert_eq!((tab.history.len(), tab.history_index), (50, 49));
    assert_eq!(tab.history[49], "https://example.org/199");
}

#[test]
fn network_shield_blocks_redirects_and_bounds_log_to_40_entries() {
    let mut script = MockScript::default();
    script.redirect_from = Some((
        "old.example.com".into(),
        "https://new.example.com/migrated".into(),
    ));

    let mut core = BrowserCore::new(Box::new(StubEngine::new()));

    let blocked_id = core.open_tab("https://ads.example.com/tracker", &script);
    assert!(core.tab(blocked_id).unwrap().url.starts_with("wooble://blocked/"));
    assert_eq!(core.network.blocked_count, 1);

    let redir_id = core.open_tab("https://old.example.com", &script);
    assert_eq!(
        core.tab(redir_id).unwrap().url,
        "https://new.example.com/migrated"
    );
    assert_eq!(core.network.redirected_count, 1);

    let request = address::build_request_info("https://cdn.example.com/app.css", "stylesheet", false);
    for _ in 0..MAX_NETWORK_LOG + 5 {
        core.network.record(&request, &RuleDecision::Allow, false);
    }
    assert_eq!(core.network.recent().len(), MAX_NETWORK_LOG);
    assert_eq!(core.network.allowed_count, MAX_NETWORK_LOG as u64 + 5);
}

#[test]
fn in_window_private_workspace_isolates_profile_session_and_resets_engine() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("wooble-priv-ws-{stamp}.sqlite3"));
    let script = MockScript::default();

    {
        let mut core = BrowserCore::new(Box::new(StubEngine::new()));
        assert!(!core.open_profile_at(&db_path));

        let normal_tab = core.open_tab("https://public.example.org/docs", &script);
        assert!(!core.is_tab_private(normal_tab));
        assert!(!core.engine.view_info(normal_tab).unwrap().private);
        core.record_visit(normal_tab);

        let priv_ws = core.open_private_workspace(&script);
        assert!(core.is_workspace_private(priv_ws));
        assert_eq!(core.active_workspace, priv_ws);

        let priv_tab = core.open_tab_in_workspace(
            priv_ws,
            "https://secret.example.org/vault",
            true,
            &script,
        );
        assert!(core.is_tab_private(priv_tab));
        assert!(core.engine.view_info(priv_tab).unwrap().private);

        // Private tabs must never write history or site_prefs to SQLite.
        core.record_visit(priv_tab);
        core.toggle_js(priv_tab);
        core.change_page_zoom(Some(25));
        core.toggle_site_keep_alive(priv_tab);

        // Moving tabs across normal/private boundary is blocked.
        core.move_tab_to_workspace(priv_tab, 0);
        assert_eq!(core.tab(priv_tab).unwrap().workspace_id, priv_ws);
        core.move_tab_to_workspace(normal_tab, priv_ws);
        assert_eq!(core.tab(normal_tab).unwrap().workspace_id, 0);

        // Drop core while Private Workspace is STILL open — SQLite session must exclude it!
    }

    // Reopen profile: Private workspace, private tabs, private history, and private site_prefs
    // must all be completely absent!
    let (storage, profile) = wooble_storage::Storage::open(&db_path).unwrap();
    let saved = profile.session.expect("normal session was saved");
    assert!(saved.workspaces.iter().all(|w| w.name != "Private"));
    assert!(saved.tabs.iter().all(|t| !t.url.contains("secret.example.org")));
    assert!(saved.tabs.iter().any(|t| t.url == "https://public.example.org/docs"));
    assert!(!profile.sites.contains_key("secret.example.org"));
    let hits = storage
        .search_history("secret".into())
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    assert!(hits.is_empty(), "private visit must never enter SQLite history");
    drop(storage);

    // Verify close_private_workspace clears private tabs and returns to normal workspace.
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let normal_tab = core.open_tab("https://public.example.org/", &script);
    let priv_ws = core.open_private_workspace(&script);
    assert_eq!(core.private_workspace_id(), Some(priv_ws));
    assert!(core.close_private_workspace());
    assert_eq!(core.private_workspace_id(), None);
    assert_eq!(core.active_workspace, 0);
    assert_eq!(core.active_tab_id, Some(normal_tab));

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("sqlite3-shm"));
}

#[test]
fn restored_built_in_pages_get_titles_in_the_current_language() {
    let db_path = std::env::temp_dir().join(format!("wooble-titles-{}.sqlite3", std::process::id()));
    let script = MockScript::default();
    {
        let mut core = BrowserCore::new(Box::new(StubEngine::new()));
        core.open_profile_at(&db_path);
        for url in ["wooble://history", "https://example.org/"] {
            let tab = core.open_tab(url, &script);
            core.tab_mut(tab).unwrap().title = "Saved title".into();
        }
    }
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    core.open_profile_at(&db_path);
    let titles: Vec<_> = core.tabs.iter().map(|tab| tab.title.as_str()).collect();
    assert_eq!(titles, [tr("История", "History"), "Saved title"]);
    drop(core);

    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(db_path.with_extension("sqlite3-wal"));
    let _ = std::fs::remove_file(db_path.with_extension("sqlite3-shm"));
}

#[test]
fn reopen_closed_tabs_dirty_form_protection_and_compact_rgb565_preview() {
    let mut script = MockScript::default();
    script.policy.hibernate_after_secs = 60;
    script.policy.ram_budget_mib = None;
    script.policy.max_active_tabs = 8;

    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let t1 = core.open_tab("https://docs.rs/servo", &script);
    let t2 = core.open_tab("https://example.org/editor", &script);
    let t3 = core.open_tab("https://active.example.org", &script);

    // Dirty form protects background tab from idle timeout hibernation.
    core.tab_mut(t2).unwrap().form_dirty = true;
    core.tab_mut(t2).unwrap().extra_idle_secs = 600;
    core.tab_mut(t1).unwrap().extra_idle_secs = 600;
    let slept = core.enforce_memory_policy(&script);
    assert_eq!(slept, 1);
    assert!(core.tab(t1).unwrap().state.is_hibernated());
    assert!(!core.tab(t2).unwrap().state.is_hibernated(), "dirty form must be protected from idle sleep");

    // Going over the RAM budget must not discard typed text either.
    script.policy.ram_budget_mib = Some(0);
    core.enforce_memory_policy(&script);
    assert!(!core.tab(t2).unwrap().state.is_hibernated(), "over budget: dirty form must survive");
    assert!(!core.policy_may_hibernate(core.tab(t2).unwrap(), &script.policy));
    script.policy.ram_budget_mib = None;

    // Closing normal tab records it for Ctrl+Shift+T; private tabs are never recorded.
    core.close_tab(t2);
    assert_eq!(core.recently_closed_count(), 1);
    let priv_ws = core.open_private_workspace(&script);
    let priv_tab = core.open_tab_in_workspace(priv_ws, "https://secret.example.org", true, &script);
    core.close_tab(priv_tab);
    assert_eq!(core.recently_closed_count(), 1, "private tabs must not enter recently_closed");

    let reopened = core.reopen_closed_tab(&script).expect("reopened tab");
    assert_eq!(core.tab(reopened).unwrap().url, "https://example.org/editor");
    assert_eq!(core.recently_closed_count(), 0);

    // Ctrl+1..9 tab index switching works within active workspace.
    core.activate_workspace_tab_index(0);
    assert!(core.active_tab_id.is_some());
    core.activate_workspace_tab_index(usize::MAX);
    assert_eq!(core.active_tab_id, Some(reopened));
    let _ = t3;

    // Compact RGB565 preview uses <= 20 KiB and round-trips to RGBA8.
    let rgba = vec![0x80u8; 640 * 400 * 4];
    let preview = tab::TabPreview::from_rgba(640, 400, &rgba).expect("preview");
    assert!(preview.width <= 128 && preview.height <= 80);
    assert!(preview.byte_len() <= 128 * 80 * 2);
    assert_eq!(preview.to_rgba().len(), preview.width * preview.height * 4);
}

/// A page load as the engine saw it: address, User-Agent, number of injections.
type Load = (String, Option<String>, usize);

/// Reports the normalized address after each load, as Servo does.
#[derive(Default)]
struct LoadingEngine {
    inner: StubEngine,
    events: Vec<EngineEvent>,
    loads: std::rc::Rc<std::cell::RefCell<Vec<Load>>>,
}

impl LoadingEngine {
    fn loaded(&mut self, tab_id: u64, url: &str) {
        self.loads.borrow_mut().push((
            url.to_string(),
            self.inner.user_agent(tab_id).map(str::to_string),
            self.inner.early_content(tab_id).len(),
        ));
        if let Ok(url) = url::Url::parse(url) {
            self.events.push(EngineEvent::UrlChanged { tab_id, url: url.into(), replaced: false });
        }
    }
}

impl WebEngineBackend for LoadingEngine {
    fn kind(&self) -> BackendKind { self.inner.kind() }
    fn name(&self) -> &'static str { "loading" }
    fn create_view(&mut self, id: u64, url: &str, w: u32, h: u32, js: bool) {
        self.inner.create_view(id, url, w, h, js);
        self.loaded(id, url);
    }
    fn destroy_view(&mut self, id: u64) { self.inner.destroy_view(id); }
    fn navigate(&mut self, id: u64, url: &str) {
        self.inner.navigate(id, url);
        self.loaded(id, url);
    }
    fn resize(&mut self, id: u64, w: u32, h: u32) { self.inner.resize(id, w, h); }
    fn set_js_enabled(&mut self, id: u64, on: bool) { self.inner.set_js_enabled(id, on); }
    fn set_tab_user_agent(&mut self, id: u64, ua: Option<String>) { self.inner.set_tab_user_agent(id, ua); }
    fn set_early_page_content(&mut self, id: u64, content: Vec<PageInjection>) {
        self.inner.set_early_page_content(id, content);
    }
    fn active_view_count(&self) -> usize { self.inner.active_view_count() }
    fn view_info(&self, id: u64) -> Option<&wooble_engine::SurfaceInfo> { self.inner.view_info(id) }
    fn drain_events(&mut self) -> Vec<EngineEvent> { std::mem::take(&mut self.events) }
    fn tick(&mut self) {}
}

#[test]
fn back_leaves_an_address_the_engine_rewrote() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(LoadingEngine::default()));
    let id = core.open_tab("https://first.test", &script);
    core.drain_engine_events(&script);
    core.navigate_tab(id, "second.test", &script);
    core.drain_engine_events(&script);
    assert_eq!(core.tab(id).unwrap().history, ["https://first.test/", "https://second.test/"]);

    // A link adds an entry, `replaceState` does not.
    for (url, replaced) in [("https://second.test/a", false), ("https://second.test/a?tab=1", true)] {
        let event = EngineEvent::UrlChanged { tab_id: id, url: url.into(), replaced };
        let engine = LoadingEngine { events: vec![event], ..Default::default() };
        let previous = std::mem::replace(&mut core.engine, Box::new(engine));
        core.drain_engine_events(&script);
        core.engine = previous;
    }
    assert_eq!(core.tab(id).unwrap().history[2..], ["https://second.test/a?tab=1"]);

    for expected in ["https://second.test/", "https://first.test/"] {
        assert!(core.go_back(id));
        core.drain_engine_events(&script);
        assert_eq!(core.tab(id).unwrap().url, expected);
    }
    assert!(!core.go_back(id));
}

#[test]
fn a_command_runs_all_its_actions() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    core.open_tab("https://first.test/", &script);
    core.apply_action(
        Action::Many(vec![
            Action::OpenWorkspace("dev".into()),
            Action::OpenUrl("mail.test".into()),
            Action::TogglePin,
            Action::SetZoom(150),
        ]),
        &script,
    );
    let tab = core.active_tab().unwrap();
    assert_eq!((tab.url.as_str(), tab.workspace_id, tab.pinned, tab.zoom_percent), ("https://mail.test", 1, true, 150));

    core.apply_action(Action::OpenWorkspace("nowhere".into()), &script);
    assert_eq!(core.active_workspace, 1);
    assert!(core.toasts.last().unwrap().message.contains("nowhere"));
}

#[test]
fn zoom_rules_work_after_a_link_to_another_site() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(LoadingEngine::default()));
    let id = core.open_tab("https://plain.test/", &script);
    core.drain_engine_events(&script);
    for (url, zoom) in [("https://zoomed.test/", 130), ("https://plain.test/", 100)] {
        let event = EngineEvent::UrlChanged { tab_id: id, url: url.into(), replaced: false };
        core.engine = Box::new(LoadingEngine { events: vec![event], ..Default::default() });
        core.drain_engine_events(&script);
        assert_eq!(core.tab(id).unwrap().zoom_percent, zoom, "{url}");
    }
}

#[test]
fn page_rules_survive_waking_back_and_restart() {
    let db_path = std::env::temp_dir().join(format!("wooble-rules-{}.sqlite3", std::process::id()));
    let _ = std::fs::remove_file(&db_path);
    let mut script = MockScript::default();
    script.page_rules = Some(std::rc::Rc::new(|tab: &TabSnapshot| {
        if tab.host != "a.test" {
            return vec![];
        }
        vec![Action::SetUserAgent("UA".into()), Action::InjectCss("x{}".into())]
    }));
    let with_rules = |url: &str| (url.to_string(), Some("UA".to_string()), 1);
    let plain = |url: &str| (url.to_string(), None, 0);

    let engine = LoadingEngine::default();
    let loads = engine.loads.clone();
    let mut core = BrowserCore::new(Box::new(engine));
    core.sync_request_filter(&script);
    assert!(!core.open_profile_at(&db_path));
    let a = core.open_tab("https://a.test/", &script);
    core.drain_engine_events(&script);
    let b = core.open_tab("https://b.test/", &script);
    core.hibernate_tab(a);
    core.activate_tab(a);
    assert_eq!(loads.borrow().last(), Some(&with_rules("https://a.test/")), "waking");

    core.navigate_tab(a, "https://b.test/x", &script);
    core.drain_engine_events(&script);
    assert_eq!(loads.borrow().last(), Some(&plain("https://b.test/x")));
    core.go_back(a);
    core.drain_engine_events(&script);
    assert_eq!(loads.borrow().last(), Some(&with_rules("https://a.test/")), "Back");
    core.go_forward(a);
    assert_eq!(loads.borrow().last(), Some(&plain("https://b.test/x")), "Forward");
    core.go_back(a);
    core.close_tab(b);
    drop(core);

    let engine = LoadingEngine::default();
    let loads = engine.loads.clone();
    let mut core = BrowserCore::new(Box::new(engine));
    core.sync_request_filter(&script);
    assert!(core.open_profile_at(&db_path));
    assert_eq!(*loads.borrow(), [with_rules("https://a.test/")], "restart");
    drop(core);
    for suffix in ["sqlite3", "sqlite3-wal", "sqlite3-shm"] {
        let _ = std::fs::remove_file(db_path.with_extension(suffix));
    }
}

#[test]
fn typed_text_survives_every_way_to_sleep_a_tab() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let form = core.open_tab("https://form.test/", &script);
    core.open_tab("https://other.test/", &script);
    core.tab_mut(form).unwrap().form_dirty = true;

    assert_eq!(core.hibernate_others(), 0);
    core.hibernate_tab_on_request(form);
    core.activate_tab(form);
    core.apply_action(Action::HibernateCurrent, &script);
    assert!(!core.tab(form).unwrap().state.is_hibernated());
    assert_eq!(core.active_tab_id, Some(form));
    assert!(core.toasts.last().unwrap().message.contains(tr("несохранённый текст", "unsaved text")));
}

#[test]
fn idle_actions_run_once_per_idle_period() {
    let mut script = MockScript::default();
    script.idle_hook_secs = Some(60);
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let idle = core.open_tab("https://a.test/", &script);
    let other = core.open_tab("https://b.test/", &script);
    // Typed text keeps the tab awake, so the hook matches on every sweep.
    core.tab_mut(idle).unwrap().form_dirty = true;
    let mut shown = 0;
    for _ in 0..2 {
        core.tab_mut(idle).unwrap().extra_idle_secs = 120;
        for _ in 0..4 {
            core.enforce_memory_policy(&script);
            shown += core.toasts.drain(..).filter(|toast| toast.message == "idle").count();
        }
        core.activate_tab(idle);
        core.activate_tab(other);
    }
    assert_eq!(shown, 2);
}

#[test]
fn closing_a_tab_selects_its_neighbour() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let ids: Vec<u64> =
        (0..4).map(|i| core.open_tab(&format!("https://s{i}.test/"), &script)).collect();
    core.close_tab(ids[3]);
    assert_eq!(core.active_tab_id, Some(ids[2]));
    core.activate_tab(ids[1]);
    core.close_tab(ids[1]);
    assert_eq!(core.active_tab_id, Some(ids[2]));
}

#[test]
fn private_addresses_leave_no_trace_in_the_window() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    core.open_tab("https://normal.test/", &script);
    core.open_private_workspace(&script);
    let secret = core.open_tab("https://secret.test/page", &script);
    core.navigate_tab(secret, "https://secret.test/other", &script);
    assert!(core.network.recent().iter().all(|event| !event.url.contains("secret.test")));
    assert_eq!(core.network.allowed_count, 4);

    let dir = std::env::temp_dir().join(format!("wooble-private-dl-{}", std::process::id()));
    core.downloads = downloads::DownloadManager::with_dir(dir.clone());
    for (tab_id, private) in [(1, false), (secret, true)] {
        core.downloads.start_download_with_headers(
            "http://127.0.0.1:1/file.zip",
            None,
            Default::default(),
            Some(downloads::DownloadSource { tab_id, private }),
        );
    }
    assert!(core.close_private_workspace());
    assert_eq!(core.downloads.items().len(), 1);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn workspaces_follow_the_script_and_never_lose_tabs() {
    let named = |name: &str| WorkspaceConfig { name: name.into(), color: None };
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let names = |core: &BrowserCore| core.workspaces.iter().map(|ws| ws.name.clone()).collect::<Vec<_>>();
    let main = core.open_tab_in_workspace(0, "https://a.test/", true, &script);
    let dev = core.open_tab_in_workspace(1, "https://b.test/", true, &script);
    let private = core.open_private_workspace(&script);

    // Renamed, moved and added: the tabs of `Dev` stay together under the new name.
    core.sync_workspaces(&[named("Media"), named("Работа"), named("main"), named("Дом")]);
    assert_eq!(names(&core), ["Media", "Работа", "main", "Дом", "Private"]);
    let of = |core: &BrowserCore, tab| {
        let id = core.tab(tab).unwrap().workspace_id;
        core.workspaces.iter().find(|ws| ws.id == id).unwrap().name.clone()
    };
    assert_eq!((of(&core, main).as_str(), of(&core, dev).as_str()), ("main", "Работа"));
    let mut ids: Vec<_> = core.workspaces.iter().map(|ws| ws.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 5);
    assert!(core.active_workspace == private && core.is_workspace_private(private));

    core.switch_workspace(core.tab(dev).unwrap().workspace_id);
    core.sync_workspaces(&[named("Media")]);
    assert_eq!((of(&core, main).as_str(), of(&core, dev).as_str()), ("Media", "Media"));
    assert_eq!(core.active_workspace, core.workspaces[0].id);
    core.sync_workspaces(&[]);
    assert_eq!(names(&core), ["Main", "Dev", "Media", "Private"]);
}

#[test]
fn non_web_schemes_do_not_persist_site_prefs() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("wooble-site-prefs-scheme-{stamp}.sqlite3"));
    let script = MockScript::default();

    {
        let mut core = BrowserCore::new(Box::new(StubEngine::new()));
        core.open_profile_at(&db_path);
        for url in [
            "data:text/html,https://evil.example/payload",
            "file:///C:/Users/test/index.html",
            "about:blank",
        ] {
            let tab = core.open_tab(url, &script);
            core.change_page_zoom(Some(25));
            core.toggle_js(tab);
        }
        let web = core.open_tab("https://real.example/page", &script);
        core.change_page_zoom(Some(25));
        core.toggle_js(web);
    }

    let (_storage, profile) = wooble_storage::Storage::open(&db_path).unwrap();
    assert!(!profile.sites.contains_key("evil.example"));
    assert!(!profile.sites.contains_key(""));
    assert!(!profile.sites.contains_key("about"));
    let real = profile.sites.get("real.example").expect("https site prefs saved");
    assert_eq!(real.zoom_percent, Some(125));
    assert_eq!(real.js_enabled, Some(false));

    for suffix in ["sqlite3", "sqlite3-wal", "sqlite3-shm"] {
        let _ = std::fs::remove_file(db_path.with_extension(suffix));
    }
}

#[test]
fn private_isolation_covers_bookmarks_keep_alive_split_hibernate_and_close() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let db_path = std::env::temp_dir().join(format!("wooble-priv-iso-{stamp}.sqlite3"));
    let mut script = MockScript::default();
    script.policy.hibernate_after_secs = 60;
    script.policy.ram_budget_mib = None;
    script.policy.max_active_tabs = 8;

    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    core.open_profile_at(&db_path);

    // Put a tab in workspace 1 (not workspace 0) and mark keep_alive in normal profile.
    let normal = core.open_tab_in_workspace(1, "https://stay.example/app", true, &script);
    core.toggle_site_keep_alive(normal);
    assert!(core.site_keeps_alive(normal));

    let priv_ws = core.open_private_workspace(&script);
    let priv_tab = core.open_tab_in_workspace(priv_ws, "https://stay.example/secret", true, &script);

    // active_bookmark must return None for private tabs without querying/mutating SQLite.
    assert!(core.active_bookmark(false).is_none());
    assert!(core.active_bookmark(true).is_none());

    // Normal-profile keep_alive must NOT apply to private tabs.
    assert!(!core.site_keeps_alive(priv_tab));
    let _priv_other = core.open_tab_in_workspace(priv_ws, "https://other.example/", true, &script);
    assert!(core.policy_may_hibernate(core.tab(priv_tab).unwrap(), &script.policy));
    core.tab_mut(priv_tab).unwrap().extra_idle_secs = 120;
    assert_eq!(core.enforce_memory_policy(&script), 1);
    assert!(core.tab(priv_tab).unwrap().state.is_hibernated());

    // Closing all other private tabs leaves one private tab; toggle_split_auto and hibernate_current
    // must NOT cross into normal tabs.
    let extra_priv_tabs: Vec<u64> = core
        .tabs
        .iter()
        .filter(|t| t.workspace_id == priv_ws && t.id != priv_tab)
        .map(|t| t.id)
        .collect();
    for id in extra_priv_tabs {
        core.close_tab(id);
    }
    core.activate_tab(priv_tab);
    core.toggle_split_auto();
    assert_eq!(core.split_tab_id, None);
    assert!(!core.hibernate_current());
    assert_eq!(core.active_tab_id, Some(priv_tab));

    // close_private_workspace clears fullscreen, private toasts, and selects a normal workspace with tabs.
    core.page_fullscreen_tab = Some(priv_tab);
    core.push_toast("secret.example toast");
    assert!(core.close_private_workspace());
    assert_eq!(core.page_fullscreen_tab, None);
    assert!(core.toasts.iter().all(|t| !t.message.contains("secret.example")));
    assert_eq!(core.active_workspace, 1);
    assert_eq!(core.active_tab_id, Some(normal));

    drop(core);
    for suffix in ["sqlite3", "sqlite3-wal", "sqlite3-shm"] {
        let _ = std::fs::remove_file(db_path.with_extension(suffix));
    }
}

#[test]
fn reopen_closed_tab_never_lands_in_private_workspace_and_respects_blocked_and_js() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));

    // Close a normal tab in workspace 2 ("Media"), remove workspace 2 via sync_workspaces,
    // then open a Private Workspace. Reopening must never place the normal tab into Private!
    let ws2_tab = core.open_tab_in_workspace(2, "https://docs.example/guide", true, &script);
    core.set_js(ws2_tab, false);
    core.close_tab(ws2_tab);
    core.sync_workspaces(&[WorkspaceConfig { name: "Main".into(), color: None }]);
    let priv_ws = core.open_private_workspace(&script);

    let reopened = core.reopen_closed_tab(&script).expect("reopen");
    assert_ne!(core.tab(reopened).unwrap().workspace_id, priv_ws);
    assert!(!core.is_tab_private(reopened));
    assert!(!core.tab(reopened).unwrap().js_enabled);
    assert!(!core.engine.view_info(reopened).unwrap().js_enabled);

    // If a closed tab's URL is now blocked, reopening must keep the blocked URL/title/JS=false.
    core.recently_closed.push(ClosedTab {
        workspace_id: 0,
        url: "https://ads.example.com/banner".into(),
        title: "Original Ad Title".into(),
        pinned: false,
        js_enabled: true,
        zoom_percent: 120,
        history: vec!["https://ads.example.com/banner".into()],
        history_index: 0,
    });
    let blocked_id = core.reopen_closed_tab(&script).expect("reopen blocked");
    let tab = core.tab(blocked_id).unwrap();
    assert!(tab.url.starts_with("wooble://blocked/"));
    assert!(!tab.js_enabled);
    assert_ne!(tab.title, "Original Ad Title");
}

#[test]
fn activate_tab_enforces_distinct_split_and_internal_navigation_resets_page_state() {
    let script = MockScript::default();
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));

    let t1 = core.open_tab("https://one.example/", &script);
    let t2 = core.open_tab("https://two.example/", &script);
    core.set_split_tab(Some(t1));
    assert_eq!(core.active_tab_id, Some(t2));
    assert_eq!(core.split_tab_id, Some(t1));

    // Activating the split tab swaps split to the previous active tab so active != split.
    core.activate_tab(t1);
    assert_eq!(core.active_tab_id, Some(t1));
    assert_eq!(core.split_tab_id, Some(t2));
    assert_ne!(core.active_tab_id, core.split_tab_id);

    // Navigating to an internal URL resets transient web page state & fullscreen.
    {
        let tab = core.tab_mut(t1).unwrap();
        tab.form_dirty = true;
        tab.has_audio = true;
        tab.loading = true;
        tab.favicon = Some(std::sync::Arc::from([0u8; 4]));
        tab.status_text = Some("https://hover.example".into());
    }
    core.page_fullscreen_tab = Some(t1);
    core.navigate_tab(t1, "wooble://history", &script);
    let tab = core.tab(t1).unwrap();
    assert!(!tab.form_dirty);
    assert!(!tab.has_audio);
    assert!(!tab.loading);
    assert!(tab.favicon.is_none());
    assert!(tab.status_text.is_none());
    assert_eq!(core.page_fullscreen_tab, None);

    // Navigating back to an internal URL via history also resets transient state.
    core.navigate_tab(t1, "https://three.example/", &script);
    {
        let tab = core.tab_mut(t1).unwrap();
        tab.form_dirty = true;
        tab.has_audio = true;
        tab.loading = true;
        tab.status_text = Some("status".into());
    }
    core.page_fullscreen_tab = Some(t1);
    assert!(core.go_back(t1));
    let tab = core.tab(t1).unwrap();
    assert_eq!(tab.url, "wooble://history");
    assert!(!tab.form_dirty && !tab.has_audio && !tab.loading && tab.status_text.is_none());
    assert_eq!(core.page_fullscreen_tab, None);
}

#[test]
fn restore_session_sanitizes_empty_workspaces_missing_primary_and_zoom() {
    let mut core = BrowserCore::new(Box::new(StubEngine::new()));
    let session = wooble_storage::Session {
        active_workspace: 99,
        primary: None,
        split: Some(u64::MAX),
        workspaces: Vec::new(),
        tabs: vec![wooble_storage::SessionTab {
            id: u64::MAX,
            workspace_id: 99,
            url: "https://example.org/".into(),
            title: "Example".into(),
            pinned: false,
            js_enabled: true,
            zoom_percent: 999,
            scroll_y: 0,
            history: vec![],
            history_index: 0,
        }],
    };
    core.restore_session(&session);
    assert!(!core.workspaces.is_empty());
    assert_eq!(core.active_tab_id, Some(u64::MAX));
    assert_eq!(core.split_tab_id, None);
    assert_eq!(core.tab(u64::MAX).unwrap().zoom_percent, 300);
    assert_eq!(core.next_tab_id, u64::MAX);
}

#[test]
fn events_actions_and_js_injection_respect_bounds_scope_and_js_enabled() {
    struct ZoomAndInjectScript {
        base: MockScript,
    }
    impl ScriptEngine for ZoomAndInjectScript {
        fn reload(&mut self, s: &str) -> Result<(), Vec<LangDiagnostic>> { self.base.reload(s) }
        fn source(&self) -> &str { self.base.source() }
        fn theme(&self) -> &ThemeConfig { self.base.theme() }
        fn memory_policy(&self) -> &MemoryPolicy { self.base.memory_policy() }
        fn bindings(&self) -> &[KeyBinding] { self.base.bindings() }
        fn rule_count(&self) -> usize { self.base.rule_count() }
        fn bytecode_bytes(&self) -> usize { self.base.bytecode_bytes() }
        fn eval_request(&self, req: &RequestInfo) -> (RuleDecision, Vec<Action>) {
            self.base.eval_request(req)
        }
        fn eval_tab_open(&self, tab: &TabSnapshot) -> Vec<Action> {
            if tab.host == "hugezoom.example" {
                vec![Action::SetZoom(999)]
            } else {
                vec![]
            }
        }
        fn eval_tab_idle(&self, tab: &TabSnapshot) -> Vec<Action> { self.base.eval_tab_idle(tab) }
    }

    #[derive(Default)]
    struct RecordingEngine {
        inner: StubEngine,
        events: Vec<EngineEvent>,
        injected: std::rc::Rc<std::cell::RefCell<Vec<(u64, PageInjection)>>>,
    }
    impl WebEngineBackend for RecordingEngine {
        fn kind(&self) -> BackendKind { self.inner.kind() }
        fn name(&self) -> &'static str { "recording" }
        fn create_view(&mut self, id: u64, url: &str, w: u32, h: u32, js: bool) {
            self.inner.create_view(id, url, w, h, js);
        }
        fn destroy_view(&mut self, id: u64) { self.inner.destroy_view(id); }
        fn navigate(&mut self, id: u64, url: &str) { self.inner.navigate(id, url); }
        fn resize(&mut self, id: u64, w: u32, h: u32) { self.inner.resize(id, w, h); }
        fn set_js_enabled(&mut self, id: u64, on: bool) { self.inner.set_js_enabled(id, on); }
        fn inject_page_content(&mut self, tab_id: u64, _url: &str, content: Vec<PageInjection>) {
            let mut log = self.injected.borrow_mut();
            for item in content {
                log.push((tab_id, item));
            }
        }
        fn active_view_count(&self) -> usize { self.inner.active_view_count() }
        fn view_info(&self, id: u64) -> Option<&wooble_engine::SurfaceInfo> { self.inner.view_info(id) }
        fn drain_events(&mut self) -> Vec<EngineEvent> { std::mem::take(&mut self.events) }
        fn tick(&mut self) {}
    }

    let script = ZoomAndInjectScript { base: MockScript::default() };
    let engine = RecordingEngine::default();
    let injected = engine.injected.clone();
    let mut core = BrowserCore::new(Box::new(engine));
    let t1 = core.open_tab("https://first.example/", &script);
    let t2 = core.open_tab("https://second.example/", &script);
    assert_eq!(core.active_tab_id, Some(t2));

    // Action::InjectJs must not inject JS when tab.js_enabled is false, while InjectCss still works.
    core.set_js(t2, false);
    core.apply_action(Action::InjectJs("alert(1)".into()), &script);
    core.apply_action(Action::InjectCss("body{}".into()), &script);
    assert_eq!(
        *injected.borrow(),
        vec![(t2, PageInjection::Css("body{}".into()))]
    );

    // apply_tab_scoped_action targets t1 (not active t2) for TogglePin, Many, CloseTab.
    core.apply_tab_scoped_action(
        t1,
        Action::Many(vec![Action::TogglePin, Action::SetZoom(10)]),
        &script,
    );
    assert!(core.tab(t1).unwrap().pinned);
    assert!(!core.tab(t2).unwrap().pinned);
    assert_eq!(core.tab(t1).unwrap().zoom_percent, 50);

    core.apply_tab_scoped_action(t1, Action::CloseTab, &script);
    assert!(core.tab(t1).is_none());
    assert!(core.tab(t2).is_some());

    // UrlChanged clamps SetZoom to 50..=300 and NetworkObserved strips ?query/#fragment from path.
    let mut engine = RecordingEngine::default();
    engine.events.push(EngineEvent::UrlChanged {
        tab_id: t2,
        url: "https://hugezoom.example/page".into(),
        replaced: false,
    });
    engine.events.push(EngineEvent::NetworkObserved {
        url: "https://cdn.example/assets/app.js?token=secret#hash".into(),
        host: "cdn.example".into(),
        resource_type: "script".into(),
        is_third_party: true,
        decision: RuleDecision::Allow,
        private: false,
    });
    core.engine = Box::new(engine);
    core.drain_engine_events(&script);

    assert_eq!(core.tab(t2).unwrap().zoom_percent, 300);
    let last_net = core.network.recent().front().expect("network event recorded");
    assert_eq!(last_net.host, "cdn.example");
    assert_eq!(
        extract_path("https://cdn.example/assets/app.js?token=secret#hash"),
        "/assets/app.js"
    );
}
