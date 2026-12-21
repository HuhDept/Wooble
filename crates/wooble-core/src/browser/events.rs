//! Per-frame tick, engine events, input forwarding and toasts.

use crate::*;

impl BrowserCore {
    /// Forward normalized pointer/scroll/keyboard input into a tab's web view.
    pub fn send_input(&mut self, tab_id: u64, input: EngineInput) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.last_active = Instant::now();
            tab.extra_idle_secs = 0;
        }
        self.engine.send_input(tab_id, input);
    }

    /// Periodic maintenance tick: pump engine, apply engine events, expire toasts, enforce RAM policy.
    pub fn tick(&mut self, script: &dyn ScriptEngine) {
        self.sync_visible_views();
        { let t = std::time::Instant::now(); self.engine.tick(); if t.elapsed().as_millis() > 30 { eprintln!("STALL engine.tick {}ms", t.elapsed().as_millis()); } }
        { let t = std::time::Instant::now(); self.drain_engine_events(script); if t.elapsed().as_millis() > 30 { eprintln!("STALL events {}ms", t.elapsed().as_millis()); } }
        self.prune_expired_toasts();
        for message in self.downloads.poll() {
            self.push_toast(message);
        }
        { let t = std::time::Instant::now(); self.poll_bookmark_transfer(); if t.elapsed().as_millis() > 30 { eprintln!("STALL bookmarks {}ms", t.elapsed().as_millis()); } }
        self.poll_chromium_import();
        { let t = std::time::Instant::now(); self.autosave_session(); if t.elapsed().as_millis() > 30 { eprintln!("STALL autosave {}ms", t.elapsed().as_millis()); } }
        if self.last_policy_sweep.elapsed() >= POLICY_SWEEP_INTERVAL {
            self.last_policy_sweep = Instant::now();
            let t = std::time::Instant::now(); let hibernated = self.enforce_memory_policy(script); if t.elapsed().as_millis() > 30 { eprintln!("STALL policy {}ms", t.elapsed().as_millis()); }
            if hibernated > 0 {
                self.push_toast(format!(
                    "Auto-hibernated {hibernated} idle tab(s) to save RAM"
                ));
            }
        }
    }

    pub(crate) fn sync_visible_views(&mut self) {
        match (self.active_tab_id, self.split_tab_id) {
            (Some(primary), Some(split)) => self.engine.set_visible_views(&[primary, split]),
            (Some(id), None) | (None, Some(id)) => self.engine.set_visible_views(&[id]),
            (None, None) => self.engine.set_visible_views(&[]),
        }
    }

    pub(crate) fn drain_engine_events(&mut self, script: &dyn ScriptEngine) {
        let events = self.engine.drain_events();
        for event in events {
            match event {
                EngineEvent::NewViewRequested { opener_id, background } => {
                    let Some(opener) = self.tabs.iter().find(|tab| tab.id == opener_id) else {
                        continue;
                    };
                    let workspace_id = opener.workspace_id;
                    let id = self.next_tab_id;
                    if !self.engine.accept_new_view(opener_id, id) {
                        continue;
                    }
                    self.next_tab_id += 1;
                    let mut tab = Tab::new(id, workspace_id, "about:blank".into(), "New Tab".into());
                    tab.js_enabled = opener.js_enabled;
                    tab.renderer = opener.renderer;
                    tab.loading = true;
                    tab.state = TabState::Background;
                    let snapshot = tab.snapshot();
                    self.tabs.push(tab);
                    if !background && workspace_id == self.active_workspace {
                        self.activate_tab(id);
                    }
                    for action in script.eval_tab_open(&snapshot) {
                        self.apply_tab_scoped_action(id, action, script);
                    }
                }
                EngineEvent::UrlChanged { tab_id, url } => {
                    let host = extract_host(&url);
                    let prefs = self.site_prefs(&host);
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if tab.url != url && !url.is_empty() && url != "about:blank" {
                            if tab.host() != host {
                                tab.js_enabled = prefs.js_enabled.unwrap_or(true);
                                tab.zoom_percent = prefs.zoom_percent.unwrap_or(100);
                                self.engine.set_js_enabled(tab_id, tab.js_enabled);
                                self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
                            }
                            tab.history.truncate(tab.history_index + 1);
                            tab.history.push(url.clone());
                            tab.history_index = tab.history.len() - 1;
                            tab.url = url;
                        }
                    }
                }
                EngineEvent::TitleChanged { tab_id, title } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.title = title;
                    }
                }
                EngineEvent::LoadStatusChanged { tab_id, loading } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.loading = loading;
                    }
                }
                EngineEvent::PageLoaded { tab_id, url } => {
                    if let Some(tab) = self.tab(tab_id).filter(|tab| tab.url == url) {
                        if self.engine.kind() != BackendKind::Servo {
                            let content: Vec<_> = script.eval_tab_open(&tab.snapshot()).into_iter()
                                .filter_map(|action| match action {
                                    Action::InjectCss(css) => Some(PageInjection::Css(css)),
                                    Action::InjectJs(js) if tab.js_enabled => Some(PageInjection::JavaScript(js)),
                                    _ => None,
                                }).collect();
                            if !content.is_empty() {
                                self.engine.inject_page_content(tab_id, &url, content);
                            }
                        }
                        self.record_visit(tab_id);
                    }
                }
                EngineEvent::FaviconChanged { tab_id, rgba } => {
                    if let Some(tab) = self.tab_mut(tab_id) {
                        tab.favicon = rgba;
                    }
                }
                EngineEvent::CursorChanged { tab_id, cursor } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.cursor = cursor;
                    }
                }
                EngineEvent::NetworkObserved {
                    url,
                    host,
                    resource_type,
                    is_third_party,
                    decision,
                } => {
                    let path = url
                        .split_once("://")
                        .and_then(|(_, rest)| rest.find('/').map(|i| rest[i..].to_string()))
                        .unwrap_or_else(|| "/".to_string());
                    let req = RequestInfo {
                        url,
                        host,
                        path,
                        resource_type,
                        is_third_party,
                    };
                    self.network.record(&req, &decision);
                }
                EngineEvent::Crashed { tab_id, reason } => {
                    self.push_toast(format!("Tab #{tab_id} crashed: {reason}"));
                }
                EngineEvent::DownloadRequested {
                    url,
                    suggested_filename,
                    headers,
                    ..
                } => {
                    self.downloads.start_download_with_headers(
                        url,
                        suggested_filename.as_deref(),
                        downloads::DownloadRequestHeaders {
                            cookie: headers.cookie,
                            user_agent: headers.user_agent,
                            referer: headers.referer,
                        },
                    );
                }
                EngineEvent::AudioStateChanged { tab_id, playing } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.has_audio = playing;
                    }
                }
                EngineEvent::FullscreenChanged { tab_id, fullscreen } => {
                    if fullscreen {
                        self.page_fullscreen_tab = Some(tab_id);
                    } else if self.page_fullscreen_tab == Some(tab_id) {
                        self.page_fullscreen_tab = None;
                    }
                }
                EngineEvent::StatusTextChanged { tab_id, text } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.status_text = text;
                    }
                }
                EngineEvent::FormDirtyChanged { tab_id, dirty } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.form_dirty = dirty;
                    }
                }
                EngineEvent::FrameReady { .. } => {}
            }
        }
    }

    /// Push a transient notification toast (bounded to 5 visible items).
    pub fn push_toast(&mut self, message: impl Into<String>) {
        self.toasts.push(Toast::new(message));
        if self.toasts.len() > 5 {
            let overflow = self.toasts.len() - 5;
            self.toasts.drain(0..overflow);
        }
    }

    /// Remove expired toast notifications.
    pub fn prune_expired_toasts(&mut self) {
        self.toasts.retain(|t| !t.is_expired());
    }

    /// Synchronize the `.wbl` script source and file path for isolated child workers.
    pub fn sync_script_context(&mut self, script: &dyn ScriptEngine, config_path: Option<&Path>) {
        self.engine.set_script_context(script.source(), config_path);
    }
}
