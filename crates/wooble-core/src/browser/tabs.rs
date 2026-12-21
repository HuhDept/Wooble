//! Creating, closing, ordering and looking up tabs.

use crate::*;

impl BrowserCore {
    /// Seed starter tabs across Main, Dev, and Media workspaces, leaving several
    /// background tabs pre-hibernated so Wooble's memory savings are visible immediately.
    pub fn seed_default_tabs(&mut self, script: &dyn ScriptEngine) {
        if !self.tabs.is_empty() {
            return;
        }

        // Workspace 0: Main
        let start_id = self.open_tab_in_workspace(0, "wooble://start", true, script);
        if let Some(t) = self.tab_mut(start_id) {
            t.title = "Wooble Start".to_string();
        }

        let docs_id = self.open_tab_in_workspace(0, "https://docs.rs/servo", false, script);
        if let Some(t) = self.tab_mut(docs_id) {
            t.title = "Servo Engine Docs".to_string();
        }

        let hn_id = self.open_tab_in_workspace(0, "https://news.ycombinator.com", false, script);
        if let Some(t) = self.tab_mut(hn_id) {
            t.title = "Hacker News".to_string();
        }
        self.hibernate_tab(hn_id);

        let news_id =
            self.open_tab_in_workspace(0, "https://world.news.example/today", false, script);
        if let Some(t) = self.tab_mut(news_id) {
            t.title = "World News Digest".to_string();
        }
        self.hibernate_tab(news_id);

        // Workspace 1: Dev
        let gh_id =
            self.open_tab_in_workspace(1, "https://github.com/servo/servo", false, script);
        if let Some(t) = self.tab_mut(gh_id) {
            t.title = "servo/servo · GitHub".to_string();
        }
        self.hibernate_tab(gh_id);

        let local_id = self.open_tab_in_workspace(1, "http://localhost:3000", false, script);
        if let Some(t) = self.tab_mut(local_id) {
            t.title = "Local Dev Server".to_string();
            t.pinned = true;
        }

        // Workspace 2: Media
        let music_id =
            self.open_tab_in_workspace(2, "https://music.example.com/focus", false, script);
        if let Some(t) = self.tab_mut(music_id) {
            t.title = "Focus Lo-Fi Stream".to_string();
            t.has_audio = true;
        }

        // Keep startup quiet on toasts, focused on Main -> Wooble Start.
        self.toasts.clear();
        self.active_workspace = 0;
        self.activate_tab(start_id);
    }

    /// Open a new tab in the active workspace, evaluate `.wbl` request & tab-open rules,
    /// create its engine view, and focus it.
    pub fn open_tab(&mut self, raw_url: &str, script: &dyn ScriptEngine) -> u64 {
        self.open_tab_in_workspace(self.active_workspace, raw_url, true, script)
    }

    /// Open a new tab inside a specific workspace, optionally activating it.
    pub fn open_tab_in_workspace(
        &mut self,
        workspace_id: usize,
        raw_url: &str,
        activate: bool,
        script: &dyn ScriptEngine,
    ) -> u64 {
        self.open_url_in_workspace(workspace_id, normalize_url_input(raw_url), activate, script)
    }

    /// Open an already-resolved URL, such as a hyperlink supplied by the engine.
    pub fn open_url_in_workspace(
        &mut self,
        workspace_id: usize,
        url: String,
        activate: bool,
        script: &dyn ScriptEngine,
    ) -> u64 {
        let ws = if self.workspaces.iter().any(|w| w.id == workspace_id) {
            workspace_id
        } else {
            self.workspaces.first().map_or(0, |w| w.id)
        };
        let is_private = self.is_workspace_private(ws);

        let req = build_request_info(&url, "document", false);
        let (decision, req_actions) = script.eval_request(&req);
        self.network.record(&req, &decision);

        let mut js_enabled = true;
        let (final_url, title) = match decision {
            RuleDecision::Allow => {
                let title = derive_title(&url);
                (url, title)
            }
            RuleDecision::Redirect(target) => {
                let title = derive_title(&target);
                self.push_toast(format!("Redirected to {}", extract_host(&target)));
                (target, title)
            }
            RuleDecision::Block => {
                js_enabled = false;
                let host = if req.host.is_empty() {
                    url
                } else {
                    req.host.clone()
                };
                self.push_toast(format!("Shield blocked {host}"));
                (format!("wooble://blocked/{host}"), format!("Blocked · {host}"))
            }
        };

        let id = self.next_tab_id;
        self.next_tab_id += 1;

        if activate {
            for tab in &mut self.tabs {
                if tab.state.is_active() {
                    tab.state = TabState::Background;
                }
            }
        }

        let mut tab = Tab::new(id, ws, final_url.clone(), title);
        let prefs = if is_private {
            wooble_storage::SitePrefs::default()
        } else {
            self.site_prefs(&tab.host())
        };
        tab.js_enabled = js_enabled && prefs.js_enabled.unwrap_or(true);
        tab.zoom_percent = prefs.zoom_percent.unwrap_or(100);
        tab.state = if activate {
            TabState::Active
        } else {
            TabState::Background
        };

        let open_actions = script.eval_tab_open(&tab.snapshot());
        let (early_content, remaining_open_actions) = apply_pre_load_tab_actions(&mut tab, open_actions);

        self.engine.set_tab_private(id, is_private);
        self.engine.set_tab_user_agent(id, tab.user_agent.clone());
        self.engine.set_tab_renderer(id, tab.renderer);
        self.engine.set_early_page_content(id, early_content);
        let (w, h) = self.default_viewport;
        create_tab_view(self.engine.as_mut(), &mut tab, is_private, w, h);
        if let Some(info) = self.engine.view_info(id) {
            tab.renderer = info.renderer;
        }

        self.tabs.push(tab);

        if activate {
            self.active_workspace = ws;
            self.active_tab_id = Some(id);
        }

        for action in req_actions {
            self.apply_tab_scoped_action(id, action, script);
        }

        for action in remaining_open_actions {
            self.apply_tab_scoped_action(id, action, script);
        }

        id
    }

    /// Close a tab, immediately freeing its engine view and updating active/split focus.
    pub fn close_tab(&mut self, id: u64) {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let closed_ws = self.tabs[pos].workspace_id;
        let was_private = self.is_workspace_private(closed_ws);
        self.engine.destroy_view(id);
        let removed = self.tabs.remove(pos);

        if !was_private && !wooble_engine::is_internal_url(&removed.url) {
            self.recently_closed.push(ClosedTab {
                workspace_id: removed.workspace_id,
                url: removed.url,
                title: removed.title,
                pinned: removed.pinned,
                js_enabled: removed.js_enabled,
                zoom_percent: removed.zoom_percent,
                history: removed.history,
                history_index: removed.history_index,
            });
            if self.recently_closed.len() > MAX_RECENTLY_CLOSED {
                let overflow = self.recently_closed.len() - MAX_RECENTLY_CLOSED;
                self.recently_closed.drain(0..overflow);
            }
        }

        if self.page_fullscreen_tab == Some(id) {
            self.page_fullscreen_tab = None;
        }

        if was_private && !self.tabs.iter().any(|t| self.is_workspace_private(t.workspace_id)) {
            self.engine.reset_private_session();
        }

        if self.split_tab_id == Some(id) {
            self.split_tab_id = None;
        }

        if self.active_tab_id == Some(id) {
            self.active_tab_id = None;
            // Prefer a neighbor in the same workspace, else any remaining tab.
            let next_id = self
                .tabs
                .iter()
                .find(|t| t.workspace_id == closed_ws)
                .or_else(|| self.tabs.first())
                .map(|t| t.id);

            if let Some(target_id) = next_id {
                self.activate_tab(target_id);
                if self.split_tab_id == Some(target_id) {
                    self.split_tab_id = None;
                }
            }
        }
    }

    /// Focus a tab, automatically waking its engine view if hibernated.
    pub fn activate_tab(&mut self, id: u64) {
        let Some(idx) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };

        for (i, tab) in self.tabs.iter_mut().enumerate() {
            if i != idx && tab.state.is_active() {
                tab.state = TabState::Background;
            }
        }

        let (w, h) = self.default_viewport;
        let is_private = self.is_workspace_private(self.tabs[idx].workspace_id);
        let ws = {
            let tab = &mut self.tabs[idx];
            if tab.state.is_hibernated() || self.engine.view_info(id).is_none() {
                wake_tab_view(self.engine.as_mut(), tab, is_private, w, h);
            }
            tab.state = TabState::Active;
            tab.estimated_ram_mb = ACTIVE_TAB_RAM_MB;
            tab.last_active = Instant::now();
            tab.extra_idle_secs = 0;
            tab.workspace_id
        };

        self.active_workspace = ws;
        self.active_tab_id = Some(id);
        self.sync_visible_views();
    }

    /// Reopen the most recently closed non-private tab (`Ctrl+Shift+T`).
    pub fn reopen_closed_tab(&mut self, script: &dyn ScriptEngine) -> Option<u64> {
        let closed = self.recently_closed.pop()?;
        let id = self.open_url_in_workspace(closed.workspace_id, closed.url, true, script);
        if let Some(tab) = self.tab_mut(id) {
            if !closed.title.is_empty() {
                tab.title = closed.title;
            }
            tab.pinned = closed.pinned;
            tab.js_enabled = closed.js_enabled;
            tab.zoom_percent = closed.zoom_percent;
            if !closed.history.is_empty() {
                tab.history = closed.history;
                tab.history_index = closed.history_index.min(tab.history.len().saturating_sub(1));
            }
        }
        Some(id)
    }

    /// Number of closed tabs available to reopen.
    pub fn recently_closed_count(&self) -> usize {
        self.recently_closed.len()
    }

    /// Activate the N-th tab in the active workspace (0-indexed; `usize::MAX` selects the last tab).
    pub fn activate_workspace_tab_index(&mut self, index: usize) {
        let mut ws_tabs: Vec<(bool, u64)> = self
            .tabs
            .iter()
            .filter(|t| t.workspace_id == self.active_workspace)
            .map(|t| (!t.pinned, t.id))
            .collect();
        if ws_tabs.is_empty() {
            return;
        }
        ws_tabs.sort_by_key(|(unpinned, _)| *unpinned);
        let chosen = if index == usize::MAX {
            ws_tabs.last().map(|(_, id)| *id)
        } else {
            ws_tabs.get(index).map(|(_, id)| *id)
        };
        if let Some(id) = chosen {
            self.activate_tab(id);
        }
    }

    pub fn toggle_pin(&mut self, tab_id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.pinned = !tab.pinned;
        }
    }

    pub fn move_tab_to_workspace(&mut self, tab_id: u64, workspace_id: usize) {
        if self.workspaces.iter().any(|workspace| workspace.id == workspace_id)
            && let Some(from) = self.tabs.iter().position(|tab| tab.id == tab_id)
        {
            if self.is_workspace_private(self.tabs[from].workspace_id)
                != self.is_workspace_private(workspace_id)
            {
                return;
            }
            let mut tab = self.tabs.remove(from);
            tab.workspace_id = workspace_id;
            self.tabs.push(tab);
            if Some(tab_id) == self.active_tab_id {
                self.active_workspace = workspace_id;
            }
        }
    }

    pub fn move_tab_next_to(&mut self, tab_id: u64, target_id: u64, after: bool) {
        if tab_id == target_id {
            return;
        }
        if let Some(target) = self.tabs.iter().position(|tab| tab.id == target_id)
            && let Some(source) = self.tabs.iter().position(|tab| tab.id == tab_id)
        {
            let workspace = self.tabs[target].workspace_id;
            if self.is_workspace_private(self.tabs[source].workspace_id)
                != self.is_workspace_private(workspace)
            {
                return;
            }
            let mut tab = self.tabs.remove(source);
            tab.workspace_id = workspace;
            let adjusted = target - usize::from(source < target) + usize::from(after);
            self.tabs.insert(adjusted, tab);
            if Some(tab_id) == self.active_tab_id {
                self.active_workspace = workspace;
            }
        }
    }

    pub(crate) fn cycle_tab(&mut self, delta: isize) {
        let ws_ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.workspace_id == self.active_workspace)
            .map(|t| t.id)
            .collect();
        if ws_ids.is_empty() {
            return;
        }
        let current_idx = self
            .active_tab_id
            .and_then(|id| ws_ids.iter().position(|&tid| tid == id))
            .unwrap_or(0) as isize;
        let len = ws_ids.len() as isize;
        let next_idx = ((current_idx + delta).rem_euclid(len)) as usize;
        self.activate_tab(ws_ids[next_idx]);
    }

    /// Open an internal page (`wooble://history`, `wooble://bookmarks`, etc.) or focus it if
    /// already open in the active workspace.
    pub fn open_or_focus_internal_page(&mut self, url: &str, script: &dyn ScriptEngine) -> u64 {
        if let Some(existing) = self
            .tabs
            .iter()
            .find(|t| t.workspace_id == self.active_workspace && t.url == url)
            .map(|t| t.id)
        {
            self.activate_tab(existing);
            self.invalidate_library_pages();
            return existing;
        }
        self.invalidate_library_pages();
        self.open_tab(url, script)
    }

    pub fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.active_tab_id.and_then(|id| self.tab(id))
    }
}
