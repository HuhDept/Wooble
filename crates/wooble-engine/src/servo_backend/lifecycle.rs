//! `ServoEngine` internals: starting Servo, spawning and tearing down live views.

use super::*;

/// A profile folder with this file is emptied before Servo starts.
pub(super) const ERASE_MARKER: &str = "erase-site-data";

/// Empty the Servo profile if the user asked for it. The marker goes last, so a failure is retried.
pub(super) fn erase_marked_profile(dir: &std::path::Path) -> std::io::Result<()> {
    let marker = dir.join(ERASE_MARKER);
    if !marker.is_file() {
        return Ok(());
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.path() == marker {
            continue;
        }
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else {
            std::fs::remove_file(entry.path())?;
        }
    }
    std::fs::remove_file(marker)
}

impl ServoEngine {
    pub fn new() -> Self {
        Self::with_temporary_storage(false)
    }

    pub fn with_temporary_storage(temporary_storage: bool) -> Self {
        let woken = Arc::new(AtomicBool::new(false));
        let repaint_waker: Arc<Mutex<Option<RepaintCallback>>> = Arc::new(Mutex::new(None));
        let shared = Rc::new(RefCell::new(SharedEngineState::default()));
        let delegate = Rc::new(WoobleWebViewDelegate {
            state: shared.clone(),
        });

        Self {
            servo: None,
            temporary_storage,
            profile_dir: None,
            ram_budget_mib: Some(512),
            woken,
            repaint_waker: repaint_waker.clone(),
            latest_memory_report: Arc::new(Mutex::new(None)),
            memory_report_inflight: Arc::new(AtomicBool::new(false)),
            shared,
            delegate,
            slots: HashMap::new(),
            private_tabs: HashSet::new(),
            private_worker: PrivateWorkerProxy::new(repaint_waker),
            queued_input: HashMap::new(),
            input_modifiers: Modifiers::empty(),
            dark_mode: true,
        }
    }

    pub(super) fn tab_private_settings(&self, tab_id: u64) -> (Option<String>, RendererMode, Vec<PageInjection>) {
        let state = self.shared.borrow();
        let renderer = state.tab_renderers.get(&tab_id).copied().unwrap_or_default();
        let (ua, injections) = state
            .tab_content
            .get(&tab_id)
            .map(|c| (c.user_agent.clone(), c.injections.clone()))
            .unwrap_or_default();
        (ua, renderer, injections)
    }

    pub(super) fn ensure_servo(&mut self) -> Servo {
        let temporary_storage = self.temporary_storage;
        let profile_dir = if temporary_storage {
            None
        } else {
            self.profile_dir.clone()
        };
        let ram_budget_mib = self.ram_budget_mib;
        let gate = self.shared.borrow().gate.clone();
        let woken = self.woken.clone();
        let repaint_waker = self.repaint_waker.clone();
        self.servo
            .get_or_insert_with(|| {
                ensure_crypto_provider();
                #[cfg(all(windows, feature = "media-gstreamer"))]
                configure_bundled_media();
                let waker = WoobleWaker { woken, repaint_waker };
                servo::set_request_gate(Arc::new(move |id, request| gate.lets_through(id, request)));
                if let Some(dir) = &profile_dir {
                    if let Err(error) = erase_marked_profile(dir) {
                        eprintln!("Could not erase all site data, will retry at the next start: {error}");
                    }
                    let _ = std::fs::create_dir_all(dir);
                }
                let disk_cache_path = profile_dir
                    .as_ref()
                    .map(|dir| dir.join("http_cache.sqlite3").to_string_lossy().into_owned())
                    .unwrap_or_default();
                let cpus = std::thread::available_parallelism()
                    .map(|n| n.get() as u64)
                    .unwrap_or(4);
                let js_max_mb = ram_budget_mib
                    .map(|mib| (mib / 2).clamp(96, 1024) as i64)
                    .unwrap_or(1024);
                // Low-RAM Servo 0.9.0 tuning:
                // - session_history_max_length=2 (down from 20) prevents huge per-tab bfcache trees
                // - tighter SpiderMonkey GC growth & per-zone GC + 0 retained empty chunks
                // - HTTP cache limited to 800 entries (not bytes), backed by a 64 MiB disk cache
                // - bounded worker pools so idle/active thread stacks stay lean
                ServoBuilder::default()
                    .preferences(servo::Preferences {
                        dom_intersection_observer_enabled: true,
                        // Off by default in Servo 0.9.0, but used by YouTube and other web apps.
                        dom_adoptedstylesheet_enabled: true,
                        // Without it every block sized by `aspect-ratio` has no height: cards, video frames.
                        layout_css_aspect_ratio_enabled: true,
                        dom_fontface_enabled: true,
                        dom_indexeddb_enabled: true,
                        dom_web_animations_enabled: true,
                        dom_media_source_extensions_enabled: cfg!(feature = "media-gstreamer"),
                        session_history_max_length: 2,
                        network_http_cache_size: 800,
                        network_http_disk_cache: disk_cache_path,
                        network_http_disk_cache_size: 64 * 1024 * 1024,
                        js_mem_max: js_max_mb,
                        js_mem_gc_empty_chunk_count_min: 2,
                        js_mem_gc_per_zone_enabled: true,
                        js_mem_gc_high_frequency_low_limit_mb: 64,
                        js_mem_gc_high_frequency_high_limit_mb: 256,
                        js_mem_gc_high_frequency_heap_growth_min: 140,
                        js_mem_gc_high_frequency_heap_growth_max: 180,
                        js_mem_gc_low_frequency_heap_growth: 150,
                        js_mem_gc_malloc_threshold_base_mb: 32,
                        js_mem_gc_urgent_threshold_mb: 16,
                        layout_threads: (cpus / 2).clamp(1, 4),
                        thread_pool_workers_max: (cpus / 2).clamp(1, 3),
                        thread_pool_async_runtime_workers_max: (cpus / 2).clamp(2, 4),
                        thread_pool_fallback_workers: 2,
                        thread_pool_canvas_workers: (cpus / 2).clamp(1, 2),
                        thread_pool_webrender_workers_max: (cpus / 2).clamp(1, 4),
                        ..Default::default()
                    })
                    .opts(servo::Opts {
                        temporary_storage,
                        config_dir: profile_dir,
                        ..Default::default()
                    })
                    .event_loop_waker(Box::new(waker))
                    .build()
            })
            .clone()
    }

    pub(super) fn create_rendering_context(
        mode: RendererMode,
        width: u32,
        height: u32,
    ) -> Option<(Rc<dyn RenderingContext>, FrameReader, RendererMode)> {
        let size = PhysicalSize { width, height };
        match HardwareRenderingContext::new(size, mode) {
            Ok(ctx) => {
                let _ = ctx.make_current();
                let shared = ctx.shares_with_window();
                let ctx: Rc<dyn RenderingContext> = Rc::new(ctx);
                return Some((ctx.clone(), FrameReader::new(ctx, shared), mode));
            }
            Err(err) => {
                eprintln!(
                    "Wooble {mode:?} renderer unavailable ({err:?}); falling back to SoftwareRenderingContext"
                );
            }
        }
        let ctx = SoftwareRenderingContext::new(size).ok()?;
        let _ = ctx.make_current();
        let ctx: Rc<dyn RenderingContext> = Rc::new(ctx);
        Some((ctx.clone(), FrameReader::new(ctx, false), RendererMode::Software))
    }

    pub(super) fn spawn_live_view(
        &mut self,
        tab_id: u64,
        url_str: &str,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Option<LiveServoView> {
        let w = width.max(64);
        let h = height.max(64);

        let servo = self.ensure_servo();
        let requested_mode = self
            .shared
            .borrow()
            .tab_renderers
            .get(&tab_id)
            .copied()
            .unwrap_or_default();
        let (rendering_context, reader, actual_mode) = Self::create_rendering_context(requested_mode, w, h)?;

        let parsed_url = Url::parse(url_str)
            .or_else(|_| Url::parse("about:blank"))
            .ok()?;

        let user_content_manager = Rc::new(UserContentManager::new(&servo));
        {
            let mut state = self.shared.borrow_mut();
            let js_enabled = state.tab_js_enabled.get(&tab_id).copied().unwrap_or(true);
            let cosmetic = state.cosmetic_filter.clone();
            let content = state.tab_content.entry(tab_id).or_default();
            content.clear_registered();
            content.host = extract_host(url_str);
            content.manager = Some(user_content_manager.clone());
            content.sync_to_manager(js_enabled, cosmetic.as_ref());
        }

        let js_enabled = self.shared.borrow().tab_js_enabled.get(&tab_id).copied().unwrap_or(true);
        let webview = WebViewBuilder::new(&servo, rendering_context.clone())
            .scripting_enabled(js_enabled)
            .url(parsed_url)
            .user_content_manager(user_content_manager)
            .hidpi_scale_factor(Scale::new(scale_factor.max(0.5)))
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
            state.gate.update_page(webview.id(), |page| page.js_blocked = !js_enabled);
            state.is_tab_visible(tab_id)
        };
        if !is_visible {
            webview.hide();
        }

        Some(LiveServoView {
            webview,
            reader,
            rendering_context,
            renderer_mode: actual_mode,
            frame: None,
            generation: 0,
            composing: Cell::new(None),
        })
    }

    pub(super) fn tear_down_live(&mut self, tab_id: u64, live: Option<LiveServoView>) {
        if let Some(live_view) = live {
            let wv_id = live_view.webview.id();
            let mut state = self.shared.borrow_mut();
            state.webview_to_tab.remove(&wv_id);
            state.gate.forget_page(wv_id);
            state.logs.remove(&tab_id);
            state.history_positions.remove(&tab_id);
            state.activations.remove(&tab_id);
            if let Some(content) = state.tab_content.get_mut(&tab_id) {
                content.clear_registered();
                content.manager = None;
            }
            state.dirty_frames.remove(&tab_id);
            state.deferred_hidden_frames.remove(&tab_id);
            state.scroll_positions.remove(&tab_id);
            state.restore_scroll.remove(&tab_id);
            state.reloaded_after_break.remove(&tab_id);
            state.new_views.remove(&tab_id);
            state.pending_clicks.remove(&tab_id);
            state.ime_areas.remove(&tab_id);
            state
                .dialogs
                .retain(|(dialog, _, _)| dialog.tab_id != tab_id);
            if state
                .select
                .as_ref()
                .is_some_and(|(select, _)| select.tab_id == tab_id)
            {
                state.select.take();
            }
            state
                .file_pickers
                .retain(|(picker, _)| picker.tab_id != tab_id);
            state
                .permissions
                .retain(|(perm, _)| perm.tab_id != tab_id);
            state
                .auth_requests
                .retain(|(auth, _)| auth.tab_id != tab_id);
            state.hidden_previews.remove(&tab_id);
            if state
                .context_menu
                .as_ref()
                .is_some_and(|(menu, _)| menu.tab_id == tab_id)
            {
                state.context_menu.take();
            }
            self.queued_input.remove(&tab_id);
            drop(state);
            // Dropping `WebView` sends `CloseWebView` to Servo's constellation and releases
            // pipelines, JS realms, display lists, and the SoftwareRenderingContext buffer.
            drop(live_view);
        }
    }

    pub(super) fn sync_pointer_modifiers(&mut self, webview: &WebView, modifiers: Modifiers) {
        // Servo derives pointer modifiers from the most recent keyboard event.
        for (flag, key) in [
            (Modifiers::CONTROL, NamedKey::Control),
            (Modifiers::SHIFT, NamedKey::Shift),
            (Modifiers::ALT, NamedKey::Alt),
            (Modifiers::META, NamedKey::Meta),
        ] {
            let pressed = modifiers.contains(flag);
            if self.input_modifiers.contains(flag) != pressed {
                let state = if pressed { KeyState::Down } else { KeyState::Up };
                let mut event = KeyboardEvent::from_state_and_key(state, Key::Named(key));
                event.event.modifiers = self.input_modifiers;
                webview.notify_input_event(InputEvent::Keyboard(event));
                self.input_modifiers.set(flag, pressed);
            }
        }
    }

    pub(super) fn apply_pending_resizes(&mut self, now: Instant) {
        for slot in self.slots.values_mut() {
            if let Some((size, deadline)) = slot.pending_resize
                && now >= deadline
            {
                slot.pending_resize = None;
                slot.info.width = size.width;
                slot.info.height = size.height;
                if let Some(live) = &slot.live {
                    live.webview.resize(size);
                }
            }
        }
    }
}

impl Default for ServoEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ServoEngine {
    fn drop(&mut self) {
        self.private_worker.shutdown();
        let slots: Vec<(u64, TabSlot)> = self.slots.drain().collect();
        for (tab_id, slot) in slots {
            self.tear_down_live(tab_id, slot.live);
        }
        if !self.temporary_storage
            && let Some(servo) = &self.servo
        {
            servo.network_manager().store_http_cache_to_disk();
        }
    }
}
