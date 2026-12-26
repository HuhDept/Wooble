//! `ServoEngine`'s implementation of the public `WebEngineBackend` trait.

use super::*;

impl WebEngineBackend for ServoEngine {
    fn kind(&self) -> BackendKind {
        BackendKind::Servo
    }

    fn name(&self) -> &'static str {
        "Servo 0.9.0 · WebRender (OpenGL)"
    }

    fn create_view(&mut self, tab_id: u64, url: &str, width: u32, height: u32, js_enabled: bool) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.destroy_view(tab_id);
        }
        if let Some(old) = self.slots.remove(&tab_id) {
            self.tear_down_live(tab_id, old.live);
        }

        self.shared
            .borrow_mut()
            .tab_js_enabled
            .insert(tab_id, js_enabled);

        let is_private = self.private_tabs.contains(&tab_id);
        if !self.temporary_storage && is_private {
            let (ua, renderer, early_content) = self.tab_private_settings(tab_id);
            self.private_worker.create_view(
                tab_id,
                url,
                width,
                height,
                js_enabled,
                ua,
                renderer,
                &early_content,
            );
            return;
        }

        let w = width.max(64);
        let h = height.max(64);
        let live = if is_internal_url(url) {
            None
        } else {
            self.spawn_live_view(tab_id, url, w, h, 1.0)
        };
        let active_renderer = live
            .as_ref()
            .map_or(RendererMode::Software, |v| v.renderer_mode);

        self.slots.insert(
            tab_id,
            TabSlot {
                info: SurfaceInfo {
                    tab_id,
                    url: url.to_string(),
                    width: w,
                    height: h,
                    js_enabled,
                    loaded: is_internal_url(url),
                    renderer: active_renderer,
                    private: is_private || self.temporary_storage,
                },
                live,
                scale_factor: 1.0,
                page_zoom: 1.0,
                pending_resize: None,
            },
        );
    }

    fn accept_new_view(&mut self, opener_id: u64, tab_id: u64) -> bool {
        if self.private_worker.has_tab(opener_id) {
            self.private_tabs.insert(tab_id);
            return self.private_worker.accept_new_view(opener_id, tab_id);
        }
        let _restore = RestoreHostGl;
        let request = self
            .shared
            .borrow_mut()
            .new_views
            .get_mut(&opener_id)
            .and_then(VecDeque::pop_front);
        let Some(request) = request else {
            return false;
        };
        let Some(opener) = self.slots.get(&opener_id) else {
            return false;
        };
        let SurfaceInfo {
            width,
            height,
            js_enabled,
            renderer,
            ..
        } = opener.info;
        let scale_factor = opener.scale_factor;
        let opener_host = extract_host(&opener.info.url);
        let opener_origin = Url::parse(&opener.info.url)
            .map(|u| u.origin().ascii_serialization())
            .unwrap_or_default();
        let servo = self.ensure_servo();
        let user_content_manager = Rc::new(UserContentManager::new(&servo));
        {
            let mut state = self.shared.borrow_mut();
            state.tab_renderers.insert(tab_id, renderer);
            let cosmetic = state.cosmetic_filter.clone();
            let content = state.tab_content.entry(tab_id).or_default();
            content.clear_registered();
            content.host = opener_host.clone();
            content.manager = Some(user_content_manager.clone());
            content.sync_to_manager(js_enabled, cosmetic.as_ref());
        }
        let Some((rendering_context, reader, actual_mode)) =
            Self::create_rendering_context(renderer, width, height)
        else {
            return false;
        };
        let webview = request
            .builder(rendering_context.clone())
            .user_content_manager(user_content_manager)
            .scripting_enabled(js_enabled)
            .hidpi_scale_factor(Scale::new(scale_factor))
            .delegate(self.delegate.clone())
            .build();
        webview.notify_theme_change(if self.dark_mode {
            Theme::Dark
        } else {
            Theme::Light
        });

        let is_visible = {
            let mut state = self.shared.borrow_mut();
            state.webview_to_tab.insert(webview.id(), tab_id);
            state.tab_js_enabled.insert(tab_id, js_enabled);
            if !opener_origin.is_empty() {
                state.tab_origins.insert(tab_id, opener_origin);
            }
            state.gate.update_page(webview.id(), |page| {
                page.hosts = [opener_host.clone(), opener_host];
                page.js_blocked = !js_enabled;
            });
            state.is_tab_visible(tab_id)
        };
        if !is_visible {
            webview.hide();
        }

        self.slots.insert(
            tab_id,
            TabSlot {
                info: SurfaceInfo {
                    tab_id,
                    url: "about:blank".into(),
                    width,
                    height,
                    js_enabled,
                    loaded: false,
                    renderer: actual_mode,
                    private: self.private_tabs.contains(&opener_id) || self.temporary_storage,
                },
                live: Some(LiveServoView {
                    webview,
                    reader,
                    rendering_context,
                    renderer_mode: actual_mode,
                    frame: None,
                    generation: 0,
                    composing: Cell::new(None),
                }),
                scale_factor,
                page_zoom: 1.0,
                pending_resize: None,
            },
        );
        true
    }

    fn destroy_view(&mut self, tab_id: u64) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.destroy_view(tab_id);
        }
        if let Some(slot) = self.slots.remove(&tab_id) {
            self.tear_down_live(tab_id, slot.live);
        }
        self.private_tabs.remove(&tab_id);
        let mut state = self.shared.borrow_mut();
        state.tab_js_enabled.remove(&tab_id);
        state.tab_renderers.remove(&tab_id);
        state.tab_content.remove(&tab_id);
    }

    fn open_as_page(&mut self, tab_id: u64, url: &str) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.open_as_page(tab_id, url);
        } else {
            self.shared.borrow_mut().mark_not_download(tab_id, url);
        }
    }

    fn navigate(&mut self, tab_id: u64, url: &str) {
        if self.private_worker.has_tab(tab_id) {
            let (ua, renderer, early_content) = self.tab_private_settings(tab_id);
            self.private_worker
                .navigate(tab_id, url, ua, renderer, &early_content);
            return;
        }
        let _restore = RestoreHostGl;
        if !self.slots.contains_key(&tab_id) {
            return;
        }

        if is_internal_url(url) {
            let old_live = {
                let slot = self.slots.get_mut(&tab_id).expect("checked key");
                slot.info.url = url.to_string();
                if let Some((size, _)) = slot.pending_resize.take() {
                    slot.info.width = size.width;
                    slot.info.height = size.height;
                }
                slot.info.loaded = true;
                slot.info.renderer = RendererMode::Software;
                slot.live.take()
            };
            {
                let mut state = self.shared.borrow_mut();
                state.clear_prompts_for_tab(tab_id);
                state.pending_clicks.remove(&tab_id);
                state.queued_input.remove(&tab_id);
                state.pending_nav_restore.remove(&tab_id);
                state.activations.remove(&tab_id);
            }
            self.tear_down_live(tab_id, old_live);
            return;
        }

        let Ok(parsed) = Url::parse(url) else {
            return;
        };

        let slot = self.slots.get_mut(&tab_id).expect("checked key");
        slot.info.url = url.to_string();

        let desired_renderer = self
            .shared
            .borrow()
            .tab_renderers
            .get(&tab_id)
            .copied()
            .unwrap_or_default();
        let needs_respawn = slot
            .live
            .as_ref()
            .is_none_or(|live| live.renderer_mode != desired_renderer);

        {
            let mut state = self.shared.borrow_mut();
            state.clear_prompts_for_tab(tab_id);
            state.pending_clicks.remove(&tab_id);
            state.queued_input.remove(&tab_id);
            state.pending_nav_restore.remove(&tab_id);
            state.activations.remove(&tab_id);
        }

        if !needs_respawn && let Some(live) = &slot.live {
            let mut state = self.shared.borrow_mut();
            let js_enabled = state.tab_js_enabled.get(&tab_id).copied().unwrap_or(true);
            let cosmetic = state.cosmetic_filter.clone();
            let content = state.tab_content.entry(tab_id).or_default();
            content.host = extract_host(url);
            content.sync_to_manager(js_enabled, cosmetic.as_ref());
            drop(state);
            slot.info.loaded = false;
            live.webview.load(parsed);
        } else {
            let (w, h, scale, page_zoom) = (
                slot.info.width,
                slot.info.height,
                slot.scale_factor,
                slot.page_zoom,
            );
            let old_live = slot.live.take();
            self.tear_down_live(tab_id, old_live);
            let live = self.spawn_live_view(tab_id, url, w, h, scale);
            let actual_renderer = live
                .as_ref()
                .map_or(RendererMode::Software, |v| v.renderer_mode);
            if let Some(live) = &live {
                live.webview.set_page_zoom(page_zoom);
            }
            if let Some(slot) = self.slots.get_mut(&tab_id) {
                slot.info.loaded = false;
                slot.info.renderer = actual_renderer;
                slot.live = live;
            }
        }
    }

    fn diagnostics(&self, id: u64) -> Vec<String> {
        self.shared.borrow().logs.get(&id)
            .map(|log| log.rows.iter().cloned().collect()).unwrap_or_default()
    }

    fn clear_diagnostics(&mut self, id: u64) {
        self.shared.borrow_mut().logs.remove(&id);
    }

    fn probe_page(&mut self, id: u64) {
        let Some(live) = self.slots.get(&id).and_then(|slot| slot.live.as_ref()) else { return };
        let state = self.shared.clone();
        let view = live.webview.id();
        self.shared.borrow_mut().logs.entry(id).or_default()
            .push("Probe", if cfg!(feature = "media-gstreamer") {
                "Requested snapshot | media backend: GStreamer"
            } else {
                "Requested snapshot | media backend: dummy"
            });
        live.webview.evaluate_javascript(include_str!("../probe.js"), move |result| {
            let mut state = state.borrow_mut();
            if state.webview_to_tab.get(&view) != Some(&id) { return }
            let log = state.logs.entry(id).or_default();
            if let Ok(JSValue::Array(rows)) = result {
                for row in rows.into_iter().take(80) {
                    if let JSValue::String(text) = row { log.push("Probe", &text); }
                }
            } else {
                log.push("Probe", "Snapshot failed (script error or navigation)");
            }
        });
    }

    fn reload(&mut self, tab_id: u64) {
        if self.private_worker.has_tab(tab_id) {
            let (ua, renderer, early_content) = self.tab_private_settings(tab_id);
            self.private_worker
                .reload(tab_id, ua, renderer, &early_content);
            return;
        }
        let desired_renderer = self
            .shared
            .borrow()
            .tab_renderers
            .get(&tab_id)
            .copied()
            .unwrap_or_default();
        if let Some(slot) = self.slots.get(&tab_id)
            && let Some(live) = &slot.live
        {
            if live.renderer_mode != desired_renderer {
                let target_url = live
                    .webview
                    .url()
                    .map(|u| u.to_string())
                    .unwrap_or_else(|| slot.info.url.clone());
                self.navigate(tab_id, &target_url);
                return;
            }
            let mut state = self.shared.borrow_mut();
            state.pending_clicks.remove(&tab_id);
            state.queued_input.remove(&tab_id);
            let js_enabled = state.tab_js_enabled.get(&tab_id).copied().unwrap_or(true);
            let cosmetic = state.cosmetic_filter.clone();
            let content = state.tab_content.entry(tab_id).or_default();
            content.sync_to_manager(js_enabled, cosmetic.as_ref());
            drop(state);
            live.webview.reload();
        }
    }

    fn set_page_zoom(&mut self, tab_id: u64, zoom: f32) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.set_page_zoom(tab_id, zoom);
            return;
        }
        if let Some(slot) = self.slots.get_mut(&tab_id) {
            slot.page_zoom = zoom;
            if let Some(live) = &slot.live {
                live.webview.set_page_zoom(zoom);
            }
        }
    }

    fn go_back(&mut self, tab_id: u64) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.go_back(tab_id);
            return;
        }
        if let Some(slot) = self.slots.get(&tab_id)
            && let Some(live) = &slot.live
            && live.webview.can_go_back()
        {
            live.webview.go_back(1);
        }
    }

    fn go_forward(&mut self, tab_id: u64) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.go_forward(tab_id);
            return;
        }
        if let Some(slot) = self.slots.get(&tab_id)
            && let Some(live) = &slot.live
            && live.webview.can_go_forward()
        {
            live.webview.go_forward(1);
        }
    }

    fn resize(&mut self, tab_id: u64, width: u32, height: u32) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.resize(tab_id, width, height);
            return;
        }
        let Some(slot) = self.slots.get_mut(&tab_id) else {
            return;
        };
        let size = PhysicalSize::new(width.max(64), height.max(64));
        if slot.live.is_none() {
            slot.info.width = size.width;
            slot.info.height = size.height;
        } else if (slot.info.width, slot.info.height) == (size.width, size.height) {
            slot.pending_resize = None;
        } else if !slot.pending_resize.is_some_and(|(pending, _)| pending == size) {
            slot.pending_resize = Some((size, Instant::now() + RESIZE_DEBOUNCE));
        }
    }

    fn set_scale_factor(&mut self, tab_id: u64, scale: f32) {
        let clamped = scale.clamp(0.5, 4.0);
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.set_scale_factor(tab_id, clamped);
            return;
        }
        if let Some(slot) = self.slots.get_mut(&tab_id) {
            if (slot.scale_factor - clamped).abs() < 0.01 {
                return;
            }
            slot.scale_factor = clamped;
            if let Some(live) = &slot.live {
                live.webview.set_hidpi_scale_factor(Scale::new(clamped));
            }
        }
    }

    fn set_focused(&mut self, tab_id: u64, focused: bool) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.set_focused(tab_id, focused);
            return;
        }
        if let Some(slot) = self.slots.get(&tab_id)
            && let Some(live) = &slot.live
        {
            live.webview.set_focused(focused);
        }
    }

    fn set_screen(&mut self, size: [i32; 2], window: [i32; 4]) {
        self.private_worker.set_screen(size, window);
        let [x, y, width, height] = window;
        servo::set_screen_geometry(servo::ScreenGeometry {
            size: size.into(),
            available_size: size.into(),
            window_rect: servo::DeviceIntRect::from_origin_and_size((x, y).into(), (width, height).into()),
        });
    }

    fn set_dark_mode(&mut self, dark: bool) {
        if self.dark_mode == dark {
            return;
        }
        self.dark_mode = dark;
        self.private_worker.set_dark_mode(dark);
        let theme = if dark { Theme::Dark } else { Theme::Light };
        for slot in self.slots.values() {
            if let Some(live) = &slot.live {
                live.webview.notify_theme_change(theme);
            }
        }
    }

    fn set_js_enabled(&mut self, tab_id: u64, enabled: bool) {
        {
            let mut state = self.shared.borrow_mut();
            state.tab_js_enabled.insert(tab_id, enabled);
            if let Some(pending) = state.pending_nav_restore.get_mut(&tab_id) {
                pending.js_enabled = enabled;
            }
        }
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.set_js_enabled(tab_id, enabled);
            return;
        }
        if let Some(slot) = self.slots.get_mut(&tab_id) {
            slot.info.js_enabled = enabled;
            if let Some(live) = &slot.live {
                live.webview.set_scripting_enabled(enabled);
                self.shared.borrow().gate.update_page(live.webview.id(), |page| page.js_blocked = !enabled);
            }
        }
    }

    fn set_tab_renderer(&mut self, tab_id: u64, mode: RendererMode) {
        self.shared.borrow_mut().tab_renderers.insert(tab_id, mode);
    }

    fn set_tab_private(&mut self, tab_id: u64, private: bool) {
        if private {
            self.private_tabs.insert(tab_id);
        } else {
            self.private_tabs.remove(&tab_id);
        }
    }

    fn set_script_context(&mut self, source: &str, config_path: Option<&Path>) {
        self.private_worker.set_script_context(source, config_path);
    }

    fn reset_private_session(&mut self) {
        self.private_worker.shutdown();
        let fallback_ids: Vec<u64> = self
            .private_tabs
            .drain()
            .filter(|id| self.slots.contains_key(id))
            .collect();
        for id in fallback_ids {
            if let Some(slot) = self.slots.remove(&id) {
                self.tear_down_live(id, slot.live);
            }
        }
    }

    fn send_input(&mut self, tab_id: u64, input: EngineInput) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.send_input(tab_id, input);
            return;
        }
        let Some(slot) = self.slots.get(&tab_id) else {
            return;
        };
        let Some(live) = &slot.live else {
            return;
        };

        // Servo's new-view delegate supplies only the opener. Keep at most one
        // release in flight per view so a later click cannot change its disposition.
        {
            let mut state = self.shared.borrow_mut();
            if state.pending_clicks.contains_key(&tab_id) {
                push_queued_input(state.queued_input.entry(tab_id).or_default(), input);
                return;
            }
        }

        if matches!(
            input,
            EngineInput::MouseDown { .. } | EngineInput::MouseUp { .. } | EngineInput::KeyDown { .. }
        ) {
            self.shared.borrow_mut().activations.insert(
                tab_id,
                Activation { at: Some(Instant::now()), downloads: 0 },
            );
        }

        let webview = live.webview.clone();
        match input {
            EngineInput::MouseMove { x, y } => {
                webview.notify_input_event(InputEvent::MouseMove(
                    MouseMoveEvent::new(DevicePoint::new(x, y).into()),
                ));
            }
            EngineInput::MouseDown {
                x,
                y,
                button,
                modifiers,
            } => {
                self.sync_pointer_modifiers(tab_id, &webview, map_modifiers(modifiers));
                webview.notify_input_event(InputEvent::MouseButton(
                    MouseButtonEvent::new(
                        MouseButtonAction::Down,
                        map_mouse_button(button),
                        DevicePoint::new(x, y).into(),
                    ),
                ));
            }
            EngineInput::MouseUp {
                x,
                y,
                button,
                modifiers,
            } => {
                let mut modifiers = map_modifiers(modifiers);
                let alternate_modifier = if cfg!(target_os = "macos") {
                    if modifiers.contains(Modifiers::CONTROL) && button == EngineMouseButton::Left {
                        modifiers.insert(Modifiers::META);
                    }
                    Modifiers::META
                } else {
                    Modifiers::CONTROL
                };
                self.sync_pointer_modifiers(tab_id, &webview, modifiers);
                let background = button == EngineMouseButton::Middle
                    || (button == EngineMouseButton::Left
                        && modifiers.contains(alternate_modifier));
                let event_id = webview.notify_input_event(InputEvent::MouseButton(
                    MouseButtonEvent::new(
                        MouseButtonAction::Up,
                        map_mouse_button(button),
                        DevicePoint::new(x, y).into(),
                    ),
                ));
                if button != EngineMouseButton::Right {
                    self.shared.borrow_mut().pending_clicks.insert(
                        tab_id,
                        PendingClick {
                            event_id,
                            background,
                            created_at: Instant::now(),
                        },
                    );
                }
            }
            EngineInput::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => {
                webview.notify_input_event(InputEvent::Wheel(WheelEvent::new(
                    WheelDelta {
                        x: delta_x as f64,
                        y: delta_y as f64,
                        z: 0.0,
                        mode: WheelMode::DeltaPixel,
                    },
                    DevicePoint::new(x, y).into(),
                    Modifiers::default(),
                )));
                self.delegate.capture_scroll_y(tab_id, &webview, false);
            }
            EngineInput::KeyDown { key, modifiers } => {
                let is_scroll_key = matches!(
                    key,
                    EngineKey::ArrowUp
                        | EngineKey::ArrowDown
                        | EngineKey::PageUp
                        | EngineKey::PageDown
                        | EngineKey::Home
                        | EngineKey::End
                );
                let is_enter = matches!(key, EngineKey::Enter);
                let mapped = map_modifiers(modifiers);
                self.input_modifiers.insert(tab_id, mapped);
                let mut ev =
                    KeyboardEvent::from_state_and_key(KeyState::Down, map_engine_key(key));
                ev.event.modifiers = mapped;
                webview.notify_input_event(InputEvent::Keyboard(ev));
                if is_scroll_key {
                    self.delegate.capture_scroll_y(tab_id, &webview, false);
                } else if is_enter {
                    self.delegate.check_typed_text(tab_id, &webview);
                }
            }
            EngineInput::KeyUp { key, modifiers } => {
                let mapped = map_modifiers(modifiers);
                self.input_modifiers.insert(tab_id, mapped);
                let mut ev = KeyboardEvent::from_state_and_key(KeyState::Up, map_engine_key(key));
                ev.event.modifiers = mapped;
                webview.notify_input_event(InputEvent::Keyboard(ev));
            }
            EngineInput::TextInput(text) => {
                self.input_modifiers.insert(tab_id, Modifiers::empty());
                let non_password_ime = self
                    .shared
                    .borrow()
                    .ime_areas
                    .get(&tab_id)
                    .is_some_and(|(_, area)| !area.password);
                for ch in text.chars() {
                    let s = ch.to_string();
                    for state in [KeyState::Down, KeyState::Up] {
                        webview.notify_input_event(InputEvent::Keyboard(
                            KeyboardEvent::from_state_and_key(state, Key::Character(s.clone())),
                        ));
                    }
                }
                if non_password_ime && !text.trim().is_empty() {
                    self.shared
                        .borrow_mut()
                        .events
                        .push(EngineEvent::FormDirtyChanged { tab_id, dirty: true });
                }
            }
            EngineInput::Copy | EngineInput::Cut | EngineInput::Paste => {
                let is_paste = matches!(input, EngineInput::Paste);
                let action = match input {
                    EngineInput::Copy => ClipboardAction::Copy,
                    EngineInput::Cut => ClipboardAction::Cut,
                    _ => ClipboardAction::Paste,
                };
                webview.notify_input_event(InputEvent::EditingAction(action));
                if is_paste
                    && self
                        .shared
                        .borrow()
                        .ime_areas
                        .get(&tab_id)
                        .is_some_and(|(_, area)| !area.password)
                {
                    self.shared
                        .borrow_mut()
                        .events
                        .push(EngineEvent::FormDirtyChanged { tab_id, dirty: true });
                }
            }
            EngineInput::ImePreedit(_) | EngineInput::ImeCommit(_) => {
                let ime_entry = self.shared.borrow().ime_areas.get(&tab_id).copied();
                if let Some((control, area)) = ime_entry {
                    match input {
                        EngineInput::ImePreedit(text) => live.preedit(control, text),
                        EngineInput::ImeCommit(text) => {
                            let dirty = !area.password && !text.trim().is_empty();
                            live.commit(control, text);
                            if dirty {
                                self.shared
                                    .borrow_mut()
                                    .events
                                    .push(EngineEvent::FormDirtyChanged { tab_id, dirty: true });
                            }
                        }
                        _ => unreachable!(),
                    }
                } else {
                    live.composing.set(None);
                }
            }
        }
    }

    fn ime_area(&self, tab_id: u64) -> Option<ImeArea> {
        if self.private_worker.has_tab(tab_id) {
            return self.private_worker.ime_area(tab_id);
        }
        self.shared
            .borrow()
            .ime_areas
            .get(&tab_id)
            .map(|&(_, area)| area)
    }

    fn context_menu(&self) -> Option<PageContextMenu> {
        self.shared
            .borrow()
            .context_menu
            .as_ref()
            .map(|(details, _)| details.clone())
            .or_else(|| self.private_worker.context_menu())
    }

    fn dismiss_context_menu(&mut self) {
        if let Some((_, menu)) = self.shared.borrow_mut().context_menu.take() {
            menu.dismiss();
        }
        self.private_worker.dismiss_context_menu();
    }

    fn page_dialog(&self) -> Option<PageDialog> {
        self.shared
            .borrow()
            .dialogs
            .front()
            .map(|(details, _, _)| details.clone())
            .or_else(|| self.private_worker.page_dialog())
    }

    fn respond_to_page_dialog(&mut self, id: u64, response: PageDialogResponse) {
        if self
            .private_worker
            .page_dialog()
            .is_some_and(|dialog| dialog.id == id)
        {
            self.private_worker.respond_to_page_dialog(id, response);
            return;
        }
        let dialog = {
            let mut state = self.shared.borrow_mut();
            if state
                .dialogs
                .front()
                .is_some_and(|(details, _, _)| details.id == id)
            {
                state.dialogs.pop_front()
            } else {
                None
            }
        };
        if let Some((_, _, mut dialog)) = dialog {
            match response {
                PageDialogResponse::Accept(value) => {
                    if let SimpleDialog::Prompt(prompt) = &mut dialog {
                        prompt.set_current_value(&value);
                    }
                    dialog.confirm();
                }
                PageDialogResponse::Cancel => dialog.dismiss(),
            }
        }
    }

    fn page_select(&self) -> Option<PageSelect> {
        self.shared
            .borrow()
            .select
            .as_ref()
            .map(|(details, _)| details.clone())
            .or_else(|| self.private_worker.page_select())
    }

    fn respond_to_page_select(&mut self, id: u64, selection: Option<Vec<usize>>) {
        if self
            .private_worker
            .page_select()
            .is_some_and(|select| select.id == id)
        {
            self.private_worker.respond_to_page_select(id, selection);
            return;
        }
        let mut state = self.shared.borrow_mut();
        if state
            .select
            .as_ref()
            .is_some_and(|(details, _)| details.id == id)
            && let Some((_, mut select)) = state.select.take()
        {
            if let Some(selection) = selection {
                select.select(selection);
            }
            select.submit();
        }
    }

    fn page_file_picker(&self) -> Option<PageFilePicker> {
        self.shared
            .borrow()
            .file_pickers
            .front()
            .map(|(details, _)| details.clone())
            .or_else(|| self.private_worker.page_file_picker())
    }

    fn respond_to_file_picker(&mut self, id: u64, paths: Option<Vec<PathBuf>>) {
        if self
            .private_worker
            .page_file_picker()
            .is_some_and(|picker| picker.id == id)
        {
            self.private_worker.respond_to_file_picker(id, paths);
            return;
        }
        let mut state = self.shared.borrow_mut();
        if state
            .file_pickers
            .front()
            .is_some_and(|(details, _)| details.id == id)
            && let Some((_, mut picker)) = state.file_pickers.pop_front()
        {
            if let Some(paths) = paths {
                picker.select(&paths);
                picker.submit();
            } else {
                picker.dismiss();
            }
        }
    }

    fn page_permission(&self) -> Option<PagePermissionRequest> {
        self.shared
            .borrow()
            .permissions
            .front()
            .map(|(details, _)| details.clone())
    }

    fn respond_to_permission(&mut self, id: u64, allow: bool) {
        let item = {
            let mut state = self.shared.borrow_mut();
            if state
                .permissions
                .front()
                .is_some_and(|(details, _)| details.id == id)
            {
                state.permissions.pop_front()
            } else {
                None
            }
        };
        if let Some((_, request)) = item {
            if allow {
                request.allow();
            } else {
                request.deny();
            }
        }
    }

    fn page_auth(&self) -> Option<PageAuthRequest> {
        self.shared
            .borrow()
            .auth_requests
            .front()
            .map(|(details, _)| details.clone())
    }

    fn respond_to_auth(&mut self, id: u64, credentials: Option<(String, String)>) {
        let item = {
            let mut state = self.shared.borrow_mut();
            if state
                .auth_requests
                .front()
                .is_some_and(|(details, _)| details.id == id)
            {
                state.auth_requests.pop_front()
            } else {
                None
            }
        };
        if let Some((_, request)) = item
            && let Some((username, password)) = credentials
        {
            request.authenticate(username, password);
        }
    }

    fn set_profile_dir(&mut self, dir: Option<PathBuf>) {
        self.profile_dir = dir;
    }

    fn set_ram_budget_mib(&mut self, budget_mib: Option<u64>) {
        self.ram_budget_mib = budget_mib;
    }

    fn auxiliary_pids(&self) -> Vec<u32> {
        self.private_worker.worker_pid().into_iter().collect()
    }

    fn pause_media(&mut self, tab_id: u64) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.pause_media(tab_id);
            return;
        }
        if let Some(live) = self.slots.get(&tab_id).and_then(|s| s.live.as_ref()) {
            live.webview
                .notify_media_session_action_event(MediaSessionActionType::Pause);
        }
    }

    fn toggle_reader_mode(&mut self, tab_id: u64, dark_mode: bool) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.toggle_reader_mode(tab_id, dark_mode);
            return;
        }
        if let Some(live) = self.slots.get(&tab_id).and_then(|s| s.live.as_ref()) {
            let script = format!(
                "({})({}, {});",
                include_str!("../reader_mode.js"),
                dark_mode,
                wooble_types::russian(),
            );
            live.webview.evaluate_javascript(script, |result| {
                if let Err(error) = result {
                    eprintln!("Wooble Reader Mode error: {error:?}");
                }
            });
        }
    }

    fn exit_fullscreen(&mut self, tab_id: u64) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.exit_fullscreen(tab_id);
            return;
        }
        if let Some(live) = self.slots.get(&tab_id).and_then(|s| s.live.as_ref()) {
            live.webview.exit_fullscreen();
        }
    }

    fn request_memory_report(&mut self) {
        let Some(servo) = &self.servo else {
            return;
        };
        if self
            .memory_report_inflight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let target = self.latest_memory_report.clone();
        let inflight = self.memory_report_inflight.clone();
        let waker = self.repaint_waker.clone();
        if let Ok(callback) = GenericCallback::new(move |result: Result<MemoryReportResult, _>| {
            if let Ok(report) = result {
                let summary = summarize_memory_report(&report);
                if let Ok(mut guard) = target.lock() {
                    *guard = Some(summary);
                }
            }
            inflight.store(false, Ordering::Release);
            if let Ok(guard) = waker.lock()
                && let Some(cb) = guard.as_ref()
            {
                cb();
            }
        }) {
            servo.create_memory_report(callback);
        } else {
            self.memory_report_inflight.store(false, Ordering::Release);
        }
    }

    fn memory_report(&self) -> Option<EngineMemoryReport> {
        self.latest_memory_report
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn cached_hidden_preview(&self, tab_id: u64) -> Option<(u32, u32, Vec<u8>)> {
        self.shared.borrow().hidden_previews.get(&tab_id).cloned()
    }

    fn set_repaint_waker(&mut self, waker: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut guard) = self.repaint_waker.lock() {
            *guard = Some(waker);
        }
    }

    fn set_request_filter(&mut self, filter: Option<RequestFilter>) {
        self.shared.borrow().gate.set_filter(filter);
    }

    fn set_tab_open_filter(&mut self, filter: Option<TabOpenFilter>) {
        self.shared.borrow_mut().tab_open_filter = filter;
    }

    fn set_cosmetic_filter(&mut self, filter: Option<CosmeticFilter>) {
        self.shared.borrow_mut().cosmetic_filter = filter;
    }

    fn set_tab_user_agent(&mut self, tab_id: u64, user_agent: Option<String>) {
        self.shared.borrow_mut().tab_content.entry(tab_id).or_default().user_agent = user_agent;
    }

    fn set_early_page_content(&mut self, tab_id: u64, content: Vec<PageInjection>) {
        self.shared.borrow_mut().tab_content.entry(tab_id).or_default().injections = content;
    }

    fn inject_page_content(&mut self, tab_id: u64, url: &str, content: Vec<PageInjection>) {
        if self.private_worker.has_tab(tab_id) {
            return self.private_worker.inject_page_content(tab_id, url, &content);
        }
        let Some(live) = self.slots.get(&tab_id).and_then(|slot| slot.live.as_ref()) else {
            return;
        };
        if live.webview.url().as_ref().is_none_or(|current| current.as_str() != url) {
            return;
        }
        let expected = serde_json::Value::String(url.into());
        let mut script = format!("(() => {{ if (location.href !== {expected}) return;\n");
        for entry in content {
            match entry {
                PageInjection::Css(css) => {
                    let source = serde_json::Value::String(css);
                    let _ = writeln!(script,
                        "{{ const style = document.createElement('style'); style.textContent = {source}; document.head?.append(style); }}");
                }
                PageInjection::JavaScript(source) => {
                    let _ = writeln!(script, "try {{ (() => {{\n{source}\n}})(); }} catch (error) {{ console.error(error); }}");
                }
            }
        }
        script.push_str("})()");
        live.webview.evaluate_javascript(script, |result| {
            if let Err(error) = result {
                eprintln!("Wooble page customization failed: {error:?}");
            }
        });
    }

    fn run_page_script(&mut self, tab_id: u64, source: String) -> Option<std::sync::mpsc::Receiver<String>> {
        if self.private_worker.has_tab(tab_id) {
            return self.private_worker.run_page_script(tab_id, source);
        }
        let live = self.slots.get(&tab_id)?.live.as_ref()?;
        let (sender, receiver) = std::sync::mpsc::channel();
        live.webview.evaluate_javascript(source, move |result| {
            if let Ok(JSValue::String(text)) = result {
                let _ = sender.send(text);
            }
        });
        Some(receiver)
    }

    fn find_in_page(
        &mut self, tab_id: u64, query: &str, direction: FindDirection,
    ) -> Option<std::sync::mpsc::Receiver<PageFindResult>> {
        if self.private_worker.has_tab(tab_id) {
            return self.private_worker.find_in_page(tab_id, query, direction);
        }
        let live = self.slots.get(&tab_id)?.live.as_ref()?;
        let step = match direction {
            FindDirection::First => 0,
            FindDirection::Next => 1,
            FindDirection::Previous => -1,
        };
        let source = format!(
            "({})({}, {step})",
            include_str!("../find_in_page.js"),
            serde_json::Value::String(query.into()),
        );
        let (sender, receiver) = std::sync::mpsc::channel();
        live.webview.evaluate_javascript(source, move |result| {
            if let Ok(JSValue::Array(values)) = result
                && let [JSValue::Number(current), JSValue::Number(total)] = values.as_slice()
                && current.is_finite()
                && total.is_finite()
                && *current >= 0.0
                && *total >= 0.0
                && *current <= usize::MAX as f64
                && *total <= usize::MAX as f64
            {
                let _ = sender.send(PageFindResult {
                    current: *current as usize,
                    total: *total as usize,
                });
            }
        });
        Some(receiver)
    }

    fn set_visible_views(&mut self, visible_ids: &[u64]) {
        self.private_worker.set_visible_views(visible_ids);
        let _restore = RestoreHostGl;
        let next_visible: HashSet<u64> = visible_ids.iter().copied().collect();
        let mut to_paint: Vec<u64> = Vec::new();
        let mut to_show: Vec<u64> = Vec::new();
        let mut to_hide: Vec<u64> = Vec::new();

        {
            let mut state = self.shared.borrow_mut();
            if state.visibility_filtering && state.visible_tabs == next_visible {
                return;
            }
            let prev_filtering = state.visibility_filtering;
            let prev_visible = std::mem::replace(&mut state.visible_tabs, next_visible);
            state.visibility_filtering = true;

            for (&tab_id, slot) in &self.slots {
                let Some(live) = &slot.live else {
                    continue;
                };
                let was_visible = !prev_filtering || prev_visible.contains(&tab_id);
                let now_visible = state.visible_tabs.contains(&tab_id);

                if now_visible && !was_visible {
                    to_show.push(tab_id);
                    let had_deferred = state.deferred_hidden_frames.remove(&tab_id);
                    if had_deferred || live.frame.is_none() {
                        to_paint.push(tab_id);
                        state.dirty_frames.insert(tab_id);
                    }
                } else if !now_visible && was_visible {
                    to_hide.push(tab_id);
                    if state.dirty_frames.remove(&tab_id) {
                        state.deferred_hidden_frames.insert(tab_id);
                    }
                }
            }
        }

        for tab_id in to_hide {
            if let Some(live) = self.slots.get_mut(&tab_id).and_then(|s| s.live.as_mut()) {
                live.webview.hide();
                self.delegate.capture_scroll_y(tab_id, &live.webview, true);
                // Immediately drop the large uncompressed RGBA frame buffer (8-15 MiB)
                // when a tab goes to background, retaining only a compact thumbnail for hibernation.
                let shown = live.reader.shared_thumbnail().or_else(|| live.frame.take());
                live.frame = None;
                if live.reader.release() {
                    self.shared.borrow_mut().deferred_hidden_frames.insert(tab_id);
                }
                if let Some(thumb) = shown.as_ref().and_then(downscale_frame_preview)
                {
                    self.shared
                        .borrow_mut()
                        .hidden_previews
                        .insert(tab_id, thumb);
                }
            }
        }
        for tab_id in to_show {
            self.shared.borrow_mut().hidden_previews.remove(&tab_id);
            if let Some(live) = self.slots.get(&tab_id).and_then(|s| s.live.as_ref()) {
                live.webview.show();
            }
        }
        for tab_id in to_paint {
            if let Some(live) = self.slots.get(&tab_id).and_then(|s| s.live.as_ref()) {
                live.webview.paint();
            }
        }
    }

    fn active_view_count(&self) -> usize {
        self.slots.len() + self.private_worker.active_view_count()
    }

    fn clear_http_cache(&mut self) {
        if let Some(servo) = &self.servo {
            servo.network_manager().clear_cache();
        }
        self.private_worker.clear_http_cache();
    }

    fn clear_site_data(&mut self) -> std::io::Result<()> {
        // Servo has no call to erase IndexedDB, CacheStorage, saved HTTP logins or HSTS.
        if let Some(dir) = self.profile_dir.as_ref().filter(|dir| dir.is_dir()) {
            std::fs::write(dir.join(lifecycle::ERASE_MARKER), "")?;
        }
        if let Some(servo) = &self.servo {
            let manager = servo.site_data_manager();
            manager.clear_cookies(None);
            let storage = StorageType::Local | StorageType::Session;
            let sites: Vec<String> = manager.site_data(storage).iter().map(|site| site.name()).collect();
            manager.clear_site_data(&sites.iter().map(String::as_str).collect::<Vec<_>>(), storage);
            servo.network_manager().clear_cache();
        } else if let Some(dir) = &self.profile_dir {
            lifecycle::erase_marked_profile(dir)?;
        }
        Ok(())
    }

    fn trigger_memory_pressure(&mut self) {
        if let Some(servo) = &self.servo {
            servo.trigger_memory_pressure();
        }
        // Clear session bfcache trees on hidden background tabs and wake one script thread
        // so the Constellation immediately broadcasts TriggerGarbageCollection everywhere.
        let mut woke_script = false;
        let state = self.shared.borrow();
        for (&tab_id, slot) in &self.slots {
            if let Some(live) = &slot.live {
                if !state.is_tab_visible(tab_id) {
                    live.webview.clear_session_history();
                }
                if !woke_script {
                    live.webview.evaluate_javascript("void 0", |_| {});
                    woke_script = true;
                }
            }
        }
        drop(state);
        self.private_worker.trigger_memory_pressure();
    }

    fn cached_scroll_y(&self, tab_id: u64) -> f32 {
        if self.private_worker.has_tab(tab_id) {
            return self.private_worker.cached_scroll_y(tab_id);
        }
        self.shared.borrow().scroll_positions.get(&tab_id).map_or(0.0, |(_, y)| *y)
    }

    fn restore_scroll_after_load(&mut self, tab_id: u64, y: f32) {
        if self.private_worker.has_tab(tab_id) {
            self.private_worker.restore_scroll_after_load(tab_id, y);
            return;
        }
        if y.is_finite() && y != 0.0
            && let Some(slot) = self.slots.get(&tab_id)
            && let Ok(url) = Url::parse(&slot.info.url)
        {
            self.shared.borrow_mut().restore_scroll.insert(tab_id, (url.into(), y));
        }
    }

    fn view_info(&self, tab_id: u64) -> Option<&SurfaceInfo> {
        self.private_worker
            .view_info(tab_id)
            .or_else(|| self.slots.get(&tab_id).map(|s| &s.info))
    }

    fn frame_buffer(&self, tab_id: u64) -> Option<&FrameBuffer> {
        self.private_worker.frame_buffer(tab_id).or_else(|| {
            self.slots
                .get(&tab_id)
                .and_then(|s| s.live.as_ref())
                .and_then(|l| l.frame.as_ref())
        })
    }

    fn drain_events(&mut self) -> Vec<EngineEvent> {
        let mut events = {
            let mut state = self.shared.borrow_mut();
            for (webview_id, checked) in state.gate.take_passed() {
                state.observe_request(webview_id, checked);
            }
            std::mem::take(&mut state.events)
        };
        for event in &mut events {
            match event {
                EngineEvent::UrlChanged { tab_id, url, .. } => {
                    if let Some(slot) = self.slots.get_mut(tab_id) {
                        slot.info.url.clone_from(url);
                    }
                }
                EngineEvent::LoadStatusChanged { tab_id, loading } => {
                    if let Some(slot) = self.slots.get_mut(tab_id) {
                        slot.info.loaded = !*loading;
                    }
                }
                EngineEvent::DownloadRequested { url, headers, .. } => {
                    if headers.cookie.is_none()
                        && let Some(servo) = &self.servo
                        && let Ok(parsed) = Url::parse(url)
                    {
                        let cookies = servo
                            .site_data_manager()
                            .cookies_for_url(parsed, CookieSource::HTTP);
                        if !cookies.is_empty() {
                            let header_val = cookies
                                .iter()
                                .map(|c| format!("{}={}", c.name(), c.value()))
                                .collect::<Vec<_>>()
                                .join("; ");
                            headers.cookie = Some(header_val);
                        }
                    }
                }
                _ => {}
            }
        }
        events.extend(self.private_worker.drain_events());
        events
    }

    fn has_pending_activity(&self) -> bool {
        if self.woken.load(Ordering::Acquire) || self.private_worker.has_pending_activity() {
            return true;
        }
        let state = self.shared.borrow();
        if !state.dirty_frames.is_empty() {
            return true;
        }
        // A loading page needs no polling: Servo's waker requests a repaint when it has work.
        self.slots.iter().any(|(&tab_id, slot)| {
            slot.live
                .as_ref()
                .is_some_and(|l| {
                    state.is_tab_visible(tab_id) && (l.webview.animating() || l.reader.is_pending())
                })
        })
    }

    fn next_resize_deadline(&self) -> Option<Instant> {
        self.slots
            .values()
            .filter_map(|slot| slot.pending_resize.map(|(_, deadline)| deadline))
            .min()
    }

    fn tick(&mut self) {
        self.private_worker.poll();
        self.woken.store(false, Ordering::Release);
        self.apply_pending_resizes(Instant::now());
        let Some(servo) = self.servo.as_ref() else {
            return;
        };
        servo.spin_event_loop();

        let ready: Vec<(u64, Vec<EngineInput>)> = {
            let mut state = self.shared.borrow_mut();
            state.expire_stale_pending_clicks(Instant::now());
            let ready_ids: Vec<u64> = state
                .queued_input
                .keys()
                .copied()
                .filter(|id| !state.pending_clicks.contains_key(id))
                .collect();
            ready_ids
                .into_iter()
                .filter_map(|id| state.queued_input.remove(&id).map(|inputs| (id, inputs)))
                .collect()
        };
        for (id, inputs) in ready {
            for input in inputs {
                self.send_input(id, input);
            }
        }

        let dirty: Vec<u64> = {
            let mut state = self.shared.borrow_mut();
            let mut visible_dirty = Vec::new();
            for tab_id in state.dirty_frames.drain().collect::<Vec<_>>() {
                if state.is_tab_visible(tab_id) {
                    visible_dirty.push(tab_id);
                } else {
                    state.deferred_hidden_frames.insert(tab_id);
                }
            }
            visible_dirty
        };
        // Collect finished readbacks first so their slots are free for this tick's paints.
        for live in self.slots.values_mut().filter_map(|s| s.live.as_mut()) {
            live.reader.finish(&mut live.frame, &mut live.generation);
        }
        for tab_id in dirty {
            if let Some(live) = self.slots.get_mut(&tab_id).and_then(|s| s.live.as_mut())
                && !live.reader.capture(&mut live.frame, &mut live.generation)
            {
                self.shared.borrow_mut().dirty_frames.insert(tab_id);
            }
        }
        if restore_host_gl_context() {
            crate::frame_gl::wait_shared_texture_syncs();
            // Closed tabs may still be on screen until this frame's UI pass, so free them here.
            crate::frame_gl::delete_retired_textures();
        }
    }
}
