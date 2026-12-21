//! Address bar navigation, history, reload.

use crate::*;

impl BrowserCore {
    /// Navigate an existing tab to a URL or search query, evaluating shield & tab-open rules.
    pub fn navigate_tab(&mut self, tab_id: u64, raw_input: &str, script: &dyn ScriptEngine) {
        let trimmed = raw_input.trim();
        if trimmed.is_empty() {
            return;
        }
        if self.tab(tab_id).is_none() {
            return;
        }

        let normalized = normalize_url_input(trimmed);
        let req = build_request_info(&normalized, "document", false);
        let (decision, req_actions) = script.eval_request(&req);
        self.network.record(&req, &decision);

        let mut js_default = true;
        let (final_url, title) = match decision {
            RuleDecision::Allow => {
                let title = derive_title(&normalized);
                (normalized, title)
            }
            RuleDecision::Redirect(target) => {
                let title = derive_title(&target);
                self.push_toast(format!("Redirected to {}", extract_host(&target)));
                (target, title)
            }
            RuleDecision::Block => {
                js_default = false;
                let host = if req.host.is_empty() {
                    normalized.clone()
                } else {
                    req.host.clone()
                };
                self.push_toast(format!("Shield blocked {host}"));
                (format!("wooble://blocked/{host}"), format!("Blocked · {host}"))
            }
        };

        let (w, h) = self.default_viewport;
        let is_private = self.is_tab_private(tab_id);
        let prefs = if is_private {
            wooble_storage::SitePrefs::default()
        } else {
            self.site_prefs(&extract_host(&final_url))
        };
        let remaining_open_actions = {
            let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
                return;
            };

            if tab.url != final_url {
                tab.history.truncate(tab.history_index + 1);
                tab.history.push(final_url.clone());
                tab.history_index = tab.history.len() - 1;
            }
            tab.url = final_url.clone();
            tab.title = title;
            tab.js_enabled = js_default && prefs.js_enabled.unwrap_or(true);
            tab.zoom_percent = prefs.zoom_percent.unwrap_or(100);
            tab.user_agent = None;
            tab.renderer = RendererMode::Software;
            tab.last_active = Instant::now();
            tab.extra_idle_secs = 0;

            let open_actions = script.eval_tab_open(&tab.snapshot());
            let (early_content, remaining) = apply_pre_load_tab_actions(tab, open_actions);
            self.engine.set_tab_private(tab_id, is_private);
            self.engine.set_tab_user_agent(tab_id, tab.user_agent.clone());
            self.engine.set_tab_renderer(tab_id, tab.renderer);
            self.engine.set_early_page_content(tab_id, early_content);

            if tab.state.is_hibernated() || self.engine.view_info(tab_id).is_none() {
                tab.state = if self.active_tab_id == Some(tab_id) {
                    TabState::Active
                } else {
                    TabState::Background
                };
                tab.estimated_ram_mb = ACTIVE_TAB_RAM_MB;
                create_tab_view(self.engine.as_mut(), tab, is_private, w, h);
            } else {
                self.engine.set_js_enabled(tab_id, tab.js_enabled);
                self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
                self.engine.navigate(tab_id, &final_url);
            }
            if let Some(info) = self.engine.view_info(tab_id) {
                tab.renderer = info.renderer;
            }

            remaining
        };

        for action in req_actions {
            self.apply_tab_scoped_action(tab_id, action, script);
        }

        for action in remaining_open_actions {
            self.apply_tab_scoped_action(tab_id, action, script);
        }
    }

    /// Navigate backward in a tab's session history.
    pub fn go_back(&mut self, tab_id: u64) -> bool {
        self.navigate_history(tab_id, -1)
    }

    /// Navigate forward in a tab's session history.
    pub fn go_forward(&mut self, tab_id: u64) -> bool {
        self.navigate_history(tab_id, 1)
    }

    pub(crate) fn navigate_history(&mut self, tab_id: u64, offset: isize) -> bool {
        let (w, h) = self.default_viewport;
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return false;
        };
        let Some(next) = self.tabs[index].history_index.checked_add_signed(offset) else {
            return false;
        };
        let Some(target) = self.tabs[index].history.get(next).cloned() else {
            return false;
        };
        let is_private = self.is_workspace_private(self.tabs[index].workspace_id);
        let prefs = if is_private {
            wooble_storage::SitePrefs::default()
        } else {
            self.site_prefs(&extract_host(&target))
        };
        let tab = &mut self.tabs[index];
        tab.history_index = next;
        tab.url = target.clone();
        tab.title = derive_title(&target);
        tab.last_active = Instant::now();
        tab.extra_idle_secs = 0;
        if let Some(enabled) = prefs.js_enabled {
            tab.js_enabled = enabled;
        }
        if let Some(zoom) = prefs.zoom_percent {
            tab.zoom_percent = zoom;
        }

        if tab.state.is_hibernated() || self.engine.view_info(tab_id).is_none() {
            tab.state = if self.active_tab_id == Some(tab_id) {
                TabState::Active
            } else {
                TabState::Background
            };
            tab.estimated_ram_mb = ACTIVE_TAB_RAM_MB;
            create_tab_view(self.engine.as_mut(), tab, is_private, w, h);
        } else {
            self.engine.set_js_enabled(tab_id, tab.js_enabled);
            self.engine.navigate(tab_id, &target);
            self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
        }
        true
    }

    /// Reload a tab's current URL and re-run `eval_tab_open`.
    pub fn reload_tab(&mut self, tab_id: u64, script: &dyn ScriptEngine) {
        let (w, h) = self.default_viewport;
        let is_private = self.is_tab_private(tab_id);
        let Some(remaining_open_actions) = self.tabs.iter_mut().find(|t| t.id == tab_id).map(|tab| {
            tab.last_active = Instant::now();
            tab.extra_idle_secs = 0;
            tab.user_agent = None;
            tab.renderer = RendererMode::Software;
            let open_actions = script.eval_tab_open(&tab.snapshot());
            let (early_content, remaining) = apply_pre_load_tab_actions(tab, open_actions);
            self.engine.set_tab_private(tab_id, is_private);
            self.engine.set_tab_user_agent(tab_id, tab.user_agent.clone());
            self.engine.set_tab_renderer(tab_id, tab.renderer);
            self.engine.set_early_page_content(tab_id, early_content);
            if tab.state.is_hibernated() || self.engine.view_info(tab_id).is_none() {
                tab.state = if self.active_tab_id == Some(tab_id) {
                    TabState::Active
                } else {
                    TabState::Background
                };
                tab.estimated_ram_mb = ACTIVE_TAB_RAM_MB;
                create_tab_view(self.engine.as_mut(), tab, is_private, w, h);
            } else if self.engine.kind() == BackendKind::Servo {
                self.engine.set_js_enabled(tab_id, tab.js_enabled);
                self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
                if !wooble_engine::is_internal_url(&tab.url) {
                    tab.loading = true;
                    self.engine.reload(tab_id);
                }
            } else {
                self.engine.set_js_enabled(tab_id, tab.js_enabled);
                self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
                self.engine.navigate(tab_id, &tab.url);
            }
            remaining
        }) else {
            return;
        };

        for action in remaining_open_actions {
            self.apply_tab_scoped_action(tab_id, action, script);
        }
    }

    /// Simulate a realistic batch of page sub-requests (trackers + legitimate assets)
    /// through `.wbl` `on request` rules and record verdicts in [`NetworkShield`].
    pub fn simulate_tracker_probe(&mut self, script: &dyn ScriptEngine) -> (usize, usize) {
        let probe_requests = [
            ("https://ads.example.com/banner.js", "script", true),
            ("https://stats.doubleclick.net/pixel.gif", "image", true),
            ("https://mc.yandex.ru/metrika/tag.js", "script", true),
            ("https://www.google-analytics.com/g/collect", "xhr", true),
            ("https://pixel.facebook.com/tr?id=42", "image", true),
            ("https://cdn.wooble.dev/styles/app.css", "stylesheet", false),
            ("https://fonts.wooble.dev/inter-var.woff2", "font", false),
            ("https://api.wooble.dev/v1/articles.json", "fetch", false),
            ("https://images.wooble.dev/hero-banner.webp", "image", false),
        ];

        let mut blocked = 0usize;
        let mut allowed = 0usize;

        for (url, rtype, third_party) in probe_requests {
            let req = build_request_info(url, rtype, third_party);
            let (decision, actions) = script.eval_request(&req);
            self.network.record(&req, &decision);
            match decision {
                RuleDecision::Block => blocked += 1,
                RuleDecision::Allow | RuleDecision::Redirect(_) => allowed += 1,
            }
            for action in actions {
                if let Action::Notify(msg) = action {
                    self.push_toast(msg);
                }
            }
        }

        self.push_toast(format!(
            "Shield probe: {blocked} blocked, {allowed} allowed"
        ));
        (blocked, allowed)
    }
}
