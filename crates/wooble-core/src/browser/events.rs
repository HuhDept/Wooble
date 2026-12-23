//! Per-frame tick, engine events, input forwarding and toasts.

use crate::*;

impl BrowserCore {
    /// Forward normalized pointer/scroll/keyboard input into a tab's web view.
    pub fn send_input(&mut self, tab_id: u64, input: EngineInput) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.last_active = Instant::now();
            tab.extra_idle_secs = 0;
        }
        // First, because the page may clear or leave the form when it gets the input.
        self.watch_login(tab_id, &input);
        self.engine.send_input(tab_id, input);
    }

    /// Periodic maintenance tick: pump engine, apply engine events, expire toasts, enforce RAM policy.
    pub fn tick(&mut self, script: &dyn ScriptEngine) {
        self.sync_visible_views();
        self.engine.tick();
        self.drain_engine_events(script);
        self.prune_expired_toasts();
        for message in self.downloads.poll() {
            self.push_toast(message);
        }
        for (tab_id, url) in self.downloads.take_pages() {
            self.engine.open_as_page(tab_id, &url);
            self.navigate_tab(tab_id, &url, script);
        }
        self.poll_logins();
        self.poll_bookmark_transfer();
        self.poll_chromium_import();
        self.autosave_session();
        if self.last_policy_sweep.elapsed() >= POLICY_SWEEP_INTERVAL {
            self.last_policy_sweep = Instant::now();
            let hibernated = self.enforce_memory_policy(script);
            if hibernated > 0 {
                self.push_toast(tr!(
                    "Усыплено неактивных вкладок: {hibernated}",
                    "Inactive tabs put to sleep: {hibernated}"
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
                    let mut tab = Tab::new(id, workspace_id, "about:blank".into(), tr("Новая вкладка", "New tab").into());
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
                EngineEvent::UrlChanged { tab_id, url, replaced } => {
                    if url.is_empty() || url == "about:blank" {
                        continue;
                    }
                    let host = extract_host(&url);
                    let prefs = if self.is_tab_private(tab_id) {
                        wooble_storage::SitePrefs::default()
                    } else {
                        self.site_prefs(&host)
                    };
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        let replaces = std::mem::take(&mut tab.own_load) || replaced;
                        if tab.url != url {
                            if tab.host() != host {
                                let snapshot = TabSnapshot { url: url.clone(), host, ..tab.snapshot() };
                                tab.js_enabled = prefs.js_enabled.unwrap_or(true);
                                tab.zoom_percent = prefs.zoom_percent.unwrap_or(100);
                                for action in script.eval_tab_open(&snapshot) {
                                    match action {
                                        Action::SetJs(enabled) => tab.js_enabled = enabled,
                                        Action::SetZoom(percent) => tab.zoom_percent = percent,
                                        _ => {}
                                    }
                                }
                                self.engine.set_js_enabled(tab_id, tab.js_enabled);
                                self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
                            }
                            match tab.history.get_mut(tab.history_index) {
                                Some(entry) if replaces => entry.clone_from(&url),
                                _ => tab.push_history(url.clone()),
                            }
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
                    private,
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
                    self.network.record(&req, &decision, private);
                }
                EngineEvent::Crashed { tab_id, reason } => {
                    if let Some(tab) = self.tab_mut(tab_id) {
                        tab.loading = false;
                    }
                    self.push_toast(tr!("Вкладка аварийно закрылась: {reason}", "The tab crashed: {reason}"));
                }
                EngineEvent::DownloadRequested {
                    tab_id,
                    url,
                    suggested_filename,
                    headers,
                } => {
                    let private = self.is_tab_private(tab_id);
                    self.downloads.start_download_with_headers(
                        url,
                        suggested_filename.as_deref(),
                        downloads::DownloadRequestHeaders {
                            cookie: headers.cookie,
                            user_agent: headers.user_agent,
                            referer: headers.referer,
                        },
                        Some(downloads::DownloadSource { tab_id, private }),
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
                EngineEvent::AutoActionBlocked { tab_id, download } => {
                    let host = self.tab(tab_id).map(Tab::host).unwrap_or_default();
                    self.push_toast(if download {
                        tr!("{host} пытается скачать ещё один файл без вашего клика, загрузка остановлена", "{host} tried to download another file without your click, the download was stopped")
                    } else {
                        tr!("{host} пытается открыть окно без вашего клика, окно заблокировано", "{host} tried to open a window without your click, the window was blocked")
                    });
                }
                EngineEvent::FrameReady { .. } => {}
            }
        }
    }

    /// Push a transient notification toast (bounded to 5 visible items, without repeats).
    pub fn push_toast(&mut self, message: impl Into<String>) {
        let toast = Toast::new(message);
        self.toasts.retain(|shown| shown.message != toast.message);
        self.toasts.push(toast);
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
