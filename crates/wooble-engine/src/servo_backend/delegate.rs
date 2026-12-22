//! Servo -> Wooble callbacks (`WebViewDelegate`): navigation, dialogs, requests, frames.

use super::*;

pub(super) fn page_select_option(option: &SelectElementOption) -> PageSelectOption {
    PageSelectOption {
        id: option.id,
        label: option.label.clone(),
        disabled: option.is_disabled,
    }
}

impl WoobleWebViewDelegate {
    pub(super) fn tab_id_for(&self, webview: &WebView) -> Option<u64> {
        self.state.borrow().webview_to_tab.get(&webview.id()).copied()
    }

    /// Apply the `.wbl` tab-open rules to the document the main frame is about to load. Done here
    /// because redirects and form submissions pass through it too, and only the document request
    /// tells the main frame apart from iframes.
    fn apply_page_rules(&self, webview: &WebView, url: &str, host: &str, page_host: &str) {
        let Some(tab_id) = self.tab_id_for(webview) else { return };
        let mut guard = self.state.borrow_mut();
        let state = &mut *guard;
        let mut js_enabled = state.tab_js_enabled.get(&tab_id).copied().unwrap_or(true);
        // A new site starts from its own JavaScript setting, not from the one of the page before it.
        let new_site = !page_host.is_empty() && host != page_host;
        if new_site {
            js_enabled = true;
        }
        let content = state.tab_content.entry(tab_id).or_default();
        let mut user_agent = content.user_agent.clone();
        let mut injections = None;
        if let Some(filter) = &state.tab_open_filter {
            user_agent = None;
            let injections = injections.insert(Vec::new());
            for action in filter(&TabSnapshot {
                id: tab_id,
                url: url.to_string(),
                host: host.to_string(),
                title: String::new(),
                idle_secs: 0,
                has_audio: false,
                pinned: false,
                js_enabled,
            }) {
                match action {
                    Action::SetJs(enabled) if new_site => js_enabled = enabled,
                    Action::SetUserAgent(ua) => user_agent = Some(ua),
                    Action::SetRenderer(mode) => {
                        state.tab_renderers.insert(tab_id, mode);
                    }
                    Action::InjectCss(css) => injections.push(PageInjection::Css(css)),
                    Action::InjectJs(js) => injections.push(PageInjection::JavaScript(js)),
                    _ => {}
                }
            }
        }
        let injections = injections.unwrap_or_else(|| content.injections.clone());
        if content.host != host
            || content.js_enabled != js_enabled
            || content.user_agent != user_agent
            || content.injections != injections
        {
            content.host = host.to_string();
            content.user_agent = user_agent;
            content.injections = injections;
            content.sync_to_manager(js_enabled, state.cosmetic_filter.as_ref());
        }
        webview.set_user_agent(content.user_agent.as_deref());
        state.tab_js_enabled.insert(tab_id, js_enabled);
        webview.set_scripting_enabled(js_enabled);
        state.gate.update_page(webview.id(), |page| {
            page.hosts = [page_host.to_string(), host.to_string()];
            page.js_blocked = !js_enabled;
        });
    }

    /// After Enter the page may have sent the typed text; ask it instead of guessing, because
    /// hibernation would lose what is still there.
    pub(super) fn check_typed_text(&self, tab_id: u64, webview: &WebView) {
        let state = Rc::clone(&self.state);
        let webview_id = webview.id();
        webview.evaluate_javascript(include_str!("../typed_text.js"), move |result| {
            let mut state = state.borrow_mut();
            if let Ok(JSValue::Boolean(false)) = result
                && state.webview_to_tab.get(&webview_id) == Some(&tab_id)
            {
                state.events.push(EngineEvent::FormDirtyChanged { tab_id, dirty: false });
            }
        });
    }

    pub(super) fn capture_scroll_y(&self, tab_id: u64, webview: &WebView, force: bool) {
        let mut state = self.state.borrow_mut();
        let now = Instant::now();
        let position = state.scroll_positions.entry(tab_id).or_insert((now, 0.0));
        if !force && now.saturating_duration_since(position.0) < Duration::from_millis(300) {
            return;
        }
        position.0 = now;
        drop(state);
        let state = Rc::clone(&self.state);
        let webview_id = webview.id();
        webview.evaluate_javascript("window.scrollY", move |result| {
            if let Ok(JSValue::Number(y)) = result
                && y.is_finite()
            {
                let mut state = state.borrow_mut();
                if state.webview_to_tab.get(&webview_id) == Some(&tab_id)
                    && let Some(position) = state.scroll_positions.get_mut(&tab_id)
                    && position.0 == now
                {
                    position.1 = y as f32;
                }
            }
        });
    }
}

impl WebViewDelegate for WoobleWebViewDelegate {
    fn show_embedder_control(&self, webview: WebView, control: EmbedderControl) {
        let Some(tab_id) = self.tab_id_for(&webview) else {
            return;
        };
        let control_id = control.id();
        match control {
            EmbedderControl::InputMethod(control) => {
                let rect = control.position();
                self.state.borrow_mut().ime_areas.insert(
                    tab_id,
                    (
                        control.id(),
                        ImeArea {
                            x: rect.min.x,
                            y: rect.min.y,
                            width: rect.size().width,
                            height: rect.size().height,
                            password: control.input_method_type() == servo::InputMethodType::Password,
                        },
                    ),
                );
            }
            EmbedderControl::ContextMenu(menu) => {
                let point = menu.position().min;
                let details = PageContextMenu {
                    tab_id,
                    x: point.x,
                    y: point.y,
                    link_url: menu.element_info().link_url.as_ref().map(ToString::to_string),
                };
                self.state.borrow_mut().context_menu = Some((details, menu));
            }
            EmbedderControl::SimpleDialog(dialog) => {
                let kind = match &dialog {
                    SimpleDialog::Alert(_) => PageDialogKind::Alert,
                    SimpleDialog::Confirm(_) => PageDialogKind::Confirm,
                    SimpleDialog::Prompt(prompt) => PageDialogKind::Prompt {
                        default: prompt.current_value().to_owned(),
                    },
                };
                let mut state = self.state.borrow_mut();
                let details = PageDialog {
                    id: state.allocate_control_id(),
                    tab_id,
                    message: dialog.message().to_owned(),
                    kind,
                };
                state.dialogs.push_back((details, control_id, dialog));
            }
            EmbedderControl::SelectElement(select) => {
                let position = select.position();
                let items = select
                    .options()
                    .iter()
                    .map(|item| match item {
                        SelectElementOptionOrOptgroup::Option(option) => {
                            PageSelectItem::Option(page_select_option(option))
                        }
                        SelectElementOptionOrOptgroup::Optgroup { label, options } => {
                            PageSelectItem::Group {
                                label: label.clone(),
                                options: options.iter().map(page_select_option).collect(),
                            }
                        }
                    })
                    .collect();
                let mut state = self.state.borrow_mut();
                let details = PageSelect {
                    id: state.allocate_control_id(),
                    tab_id,
                    x: position.min.x,
                    y: position.min.y,
                    width: position.size().width,
                    height: position.size().height,
                    items,
                    selected: select.selected_options().to_vec(),
                    multiple: select.allow_select_multiple(),
                };
                state.select = Some((details, select));
            }
            EmbedderControl::FilePicker(picker) => {
                let mut state = self.state.borrow_mut();
                let details = PageFilePicker {
                    id: state.allocate_control_id(),
                    tab_id,
                    extensions: picker
                        .filter_patterns()
                        .iter()
                        .map(|pattern| pattern.0.clone())
                        .collect(),
                    current_paths: picker.current_paths().to_vec(),
                    multiple: picker.allow_select_multiple(),
                    directory: picker.select_directory(),
                };
                state.file_pickers.push_back((details, picker));
            }
            _ => {}
        }
    }

    fn hide_embedder_control(&self, webview: WebView, control_id: EmbedderControlId) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            let mut state = self.state.borrow_mut();
            if state
                .ime_areas
                .get(&tab_id)
                .is_some_and(|&(id, _)| id == control_id)
            {
                state.ime_areas.remove(&tab_id);
            }
            if state
                .context_menu
                .as_ref()
                .is_some_and(|(_, menu)| menu.id() == control_id)
            {
                state.context_menu.take();
            }
            state.dialogs.retain(|(_, id, _)| *id != control_id);
            if state
                .select
                .as_ref()
                .is_some_and(|(_, select)| select.id() == control_id)
            {
                state.select.take();
            }
            state
                .file_pickers
                .retain(|(_, picker)| picker.id() != control_id);
        }
    }

    fn request_create_new(&self, parent: WebView, request: CreateNewWebViewRequest) {
        if let Some(opener_id) = self.tab_id_for(&parent) {
            let mut state = self.state.borrow_mut();
            // Dropping the request tells the page that no window was opened.
            if !state.activations.entry(opener_id).or_default().allows_new_view() {
                state.events.push(EngineEvent::AutoActionBlocked { tab_id: opener_id, download: false });
                return;
            }
            let background = state
                .pending_clicks
                .get(&opener_id)
                .is_some_and(|&(_, background)| background);
            state
                .new_views
                .entry(opener_id)
                .or_default()
                .push_back(request);
            state.events.push(EngineEvent::NewViewRequested {
                opener_id,
                background,
            });
        }
    }

    fn notify_input_event_handled(
        &self,
        webview: WebView,
        event_id: InputEventId,
        _result: InputEventResult,
    ) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            let mut state = self.state.borrow_mut();
            if state
                .pending_clicks
                .get(&tab_id)
                .is_some_and(|&(id, _)| id == event_id)
            {
                state.pending_clicks.remove(&tab_id);
            }
        }
    }

    fn notify_history_changed(&self, webview: WebView, entries: Vec<Url>, current: usize) {
        if let Some(tab_id) = self.tab_id_for(&webview)
            && let Some(url) = entries.get(current)
        {
            let mut state = self.state.borrow_mut();
            let previous = state.history_positions.insert(tab_id, current);
            let host = extract_host(url.as_str());
            state.gate.update_page(webview.id(), |page| page.hosts = [host.clone(), host]);
            state.events.push(EngineEvent::UrlChanged {
                tab_id,
                url: url.to_string(),
                replaced: previous.is_none_or(|previous| previous == current),
            });
        }
    }

    fn notify_page_title_changed(&self, webview: WebView, title: Option<String>) {
        let Some(title) = title.filter(|t| !t.trim().is_empty()) else {
            return;
        };
        if let Some(tab_id) = self.tab_id_for(&webview) {
            self.state
                .borrow_mut()
                .events
                .push(EngineEvent::TitleChanged { tab_id, title });
        }
    }

    fn notify_load_status_changed(&self, webview: WebView, status: LoadStatus) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            let loading = !matches!(status, LoadStatus::Complete | LoadStatus::Stopped);
            let mut state = self.state.borrow_mut();
            state.logs.entry(tab_id).or_default().push("Load", &format!("{status:?}"));
            state.events.push(EngineEvent::LoadStatusChanged { tab_id, loading });
            if status == LoadStatus::Started {
                state.scroll_positions.remove(&tab_id);
                state.events.push(EngineEvent::FormDirtyChanged { tab_id, dirty: false });
            }
            if status == LoadStatus::Complete {
                if !servo::take_broken_document(webview.id()) {
                    state.reloaded_after_break.remove(&tab_id);
                } else if state.reloaded_after_break.insert(tab_id) {
                    drop(state);
                    webview.reload();
                    return;
                }
            }
            if status == LoadStatus::Complete
                && let Some(url) = webview.url()
            {
                state.events.push(EngineEvent::PageLoaded { tab_id, url: url.to_string() });
                if let Some((expected, y)) = state.restore_scroll.remove(&tab_id)
                    && expected == url.as_str()
                {
                    drop(state);
                    webview.evaluate_javascript(format!("window.scrollTo(0, {y})"), |_| {});
                }
            }
        }
    }

    fn notify_favicon_changed(&self, webview: WebView) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            let rgba = webview.favicon().as_deref().and_then(thumbnail_favicon);
            self.state.borrow_mut().events.push(EngineEvent::FaviconChanged { tab_id, rgba });
        }
    }

    fn notify_cursor_changed(&self, webview: WebView, cursor: Cursor) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            self.state
                .borrow_mut()
                .events
                .push(EngineEvent::CursorChanged {
                    tab_id,
                    cursor: map_servo_cursor(cursor),
                });
        }
    }

    fn notify_new_frame_ready(&self, webview: WebView) {
        let Some(tab_id) = self.tab_id_for(&webview) else {
            return;
        };
        let visible = self.state.borrow().is_tab_visible(tab_id);
        if visible {
            webview.paint();
            let mut state = self.state.borrow_mut();
            state.deferred_hidden_frames.remove(&tab_id);
            state.dirty_frames.insert(tab_id);
            state.events.push(EngineEvent::FrameReady { tab_id });
        } else {
            // Skip `paint()` and `read_to_image()` while hidden; remember that a fresh
            // frame should be captured as soon as this tab becomes visible again.
            self.state
                .borrow_mut()
                .deferred_hidden_frames
                .insert(tab_id);
        }
    }

    fn notify_media_session_event(&self, webview: WebView, event: MediaSessionEvent) {
        if let MediaSessionEvent::PlaybackStateChange(playback) = event
            && let Some(tab_id) = self.tab_id_for(&webview)
        {
            let playing = matches!(playback, MediaSessionPlaybackState::Playing);
            self.state
                .borrow_mut()
                .events
                .push(EngineEvent::AudioStateChanged { tab_id, playing });
        }
    }

    fn notify_fullscreen_state_changed(&self, webview: WebView, is_fullscreen: bool) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            self.state
                .borrow_mut()
                .events
                .push(EngineEvent::FullscreenChanged {
                    tab_id,
                    fullscreen: is_fullscreen,
                });
        }
    }

    fn notify_status_text_changed(&self, webview: WebView, status: Option<String>) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            let text = status.filter(|s| !s.trim().is_empty());
            self.state
                .borrow_mut()
                .events
                .push(EngineEvent::StatusTextChanged { tab_id, text });
        }
    }

    fn request_permission(&self, webview: WebView, request: PermissionRequest) {
        let Some(tab_id) = self.tab_id_for(&webview) else {
            request.deny();
            return;
        };
        let mut state = self.state.borrow_mut();
        let details = PagePermissionRequest {
            id: state.allocate_control_id(),
            tab_id,
            feature: format!("{:?}", request.feature()),
        };
        state.permissions.push_back((details, request));
    }

    fn request_authentication(&self, webview: WebView, request: AuthenticationRequest) {
        let Some(tab_id) = self.tab_id_for(&webview) else {
            return;
        };
        let mut state = self.state.borrow_mut();
        let details = PageAuthRequest {
            id: state.allocate_control_id(),
            tab_id,
            url: request.url().to_string(),
            for_proxy: request.for_proxy(),
        };
        state.auth_requests.push_back((details, request));
    }

    fn show_console_message(&self, webview: WebView, level: servo::ConsoleLogLevel, message: String) {
        if let Some(id) = self.tab_id_for(&webview) {
            self.state.borrow_mut().logs.entry(id).or_default()
                .push(&format!("Console {level:?}"), &message);
        }
    }

    fn notify_crashed(&self, webview: WebView, reason: String, _backtrace: Option<String>) {
        if let Some(tab_id) = self.tab_id_for(&webview) {
            self.state.borrow_mut().logs.entry(tab_id).or_default().push("Crash", &reason);
            self.state
                .borrow_mut()
                .events
                .push(EngineEvent::Crashed { tab_id, reason });
        }
    }

    fn load_web_resource(&self, webview: WebView, load: WebResourceLoad) {
        let gate = self.state.borrow().gate.clone();
        let checked = gate.check(webview.id(), &load.request);
        let decision = checked.decision.clone();
        let unsupported_media = checked.unsupported_media;
        let url_str = checked.info.url.clone();
        let host = checked.info.host.clone();
        self.state.borrow_mut().observe_request(webview.id(), checked);

        if matches!(decision, RuleDecision::Block) {
            if let Ok(parsed) = Url::parse(&url_str) {
                let response = WebResourceResponse::new(parsed);
                load.intercept(response).cancel();
            }
        } else if unsupported_media {
            if let Ok(parsed) = Url::parse(&url_str) {
                load.intercept(WebResourceResponse::new(parsed)).cancel();
            }
        } else if let RuleDecision::Redirect(ref target) = decision
            && load.request.is_for_main_frame
            && load.request.method.as_str() == "GET"
            && let Ok(target_url) = Url::parse(target)
        {
            if let Ok(parsed) = Url::parse(&url_str) {
                load.intercept(WebResourceResponse::new(parsed)).cancel();
            }
            webview.load(target_url);
        } else if load.request.is_for_main_frame
            && load.request.method.as_str() == "GET"
            && let Some(filename) = is_likely_download_url(&url_str)
            && let Some(tab_id) = self.tab_id_for(&webview)
            && !self.state.borrow_mut().not_downloads.remove(&url_str)
            && let Ok(parsed) = Url::parse(&url_str)
        {
            let referer = load.request.referrer_url.as_ref().map(ToString::to_string);
            load.intercept(WebResourceResponse::new(parsed)).cancel();
            let mut state = self.state.borrow_mut();
            let event = if state.activations.entry(tab_id).or_default().allows_download() {
                EngineEvent::DownloadRequested {
                    tab_id,
                    url: url_str.clone(),
                    suggested_filename: Some(filename),
                    headers: DownloadHeaders {
                        cookie: None,
                        user_agent: state.tab_content.get(&tab_id).and_then(|c| c.user_agent.clone()),
                        referer,
                    },
                }
            } else {
                EngineEvent::AutoActionBlocked { tab_id, download: true }
            };
            state.events.push(event);
        } else if load.request.is_for_main_frame {
            let page_host = webview.url().map(|url| extract_host(url.as_str())).unwrap_or_default();
            self.apply_page_rules(&webview, &url_str, &host, &page_host);
        }
    }
}
