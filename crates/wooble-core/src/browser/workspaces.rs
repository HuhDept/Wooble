//! Workspaces, Split View and the private workspace.

use crate::*;

impl BrowserCore {
    /// Make the public workspaces those of the script, or the default ones. A workspace is found by
    /// its name; one with a new name takes over a vanished one, so renaming keeps the tabs.
    /// Tabs of a removed workspace go to the first one.
    pub fn sync_workspaces(&mut self, declared: &[WorkspaceConfig]) {
        let (private, mut old): (Vec<_>, Vec<_>) = std::mem::take(&mut self.workspaces).into_iter().partition(|ws| ws.private);
        // A private window has only its own workspace.
        if old.is_empty() {
            self.workspaces = private;
            return;
        }
        let mut next_id = private
            .iter()
            .chain(&old)
            .map(|ws| ws.id.saturating_add(1))
            .max()
            .unwrap_or(0)
            .max(self.next_workspace_id);
        let mut wanted = Workspace::defaults();
        if !declared.is_empty() {
            wanted = declared
                .iter()
                .map(|ws| Workspace { name: ws.name.clone(), color: ws.color, ..Workspace::defaults().remove(0) })
                .collect();
        }
        let mut found: Vec<Option<usize>> = wanted
            .iter()
            .map(|ws| old.iter().position(|old| old.name.to_lowercase() == ws.name.to_lowercase()).map(|at| old.remove(at).id))
            .collect();
        for id in found.iter_mut().filter(|id| id.is_none()) {
            *id = (!old.is_empty()).then(|| old.remove(0).id);
        }
        for (index, (ws, id)) in wanted.iter_mut().zip(found).enumerate() {
            ws.badge = (index + 1).to_string();
            ws.id = id.unwrap_or_else(|| {
                let assigned = next_id;
                next_id = next_id.saturating_add(1);
                assigned
            });
        }
        let first = wanted[0].id;
        for tab in &mut self.tabs {
            if old.iter().any(|ws| ws.id == tab.workspace_id) {
                tab.workspace_id = first;
            }
        }
        for closed in &mut self.recently_closed {
            if old.iter().any(|ws| ws.id == closed.workspace_id) {
                closed.workspace_id = first;
            }
        }
        if old.iter().any(|ws| ws.id == self.active_workspace) {
            self.active_workspace = first;
        }
        self.next_workspace_id = next_id;
        wanted.extend(private);
        self.workspaces = wanted;
    }

    /// Toggle Split View on/off, automatically choosing a secondary tab when enabling.
    pub fn toggle_split_auto(&mut self) {
        if self.split_tab_id.is_some() {
            self.split_tab_id = None;
            return;
        }

        let current_private = self
            .active_tab_id
            .map_or_else(|| self.is_workspace_private(self.active_workspace), |id| self.is_tab_private(id));
        let candidate = self
            .tabs
            .iter()
            .find(|t| {
                Some(t.id) != self.active_tab_id
                    && t.workspace_id == self.active_workspace
                    && !t.state.is_hibernated()
            })
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| Some(t.id) != self.active_tab_id && t.workspace_id == self.active_workspace)
            })
            .or_else(|| {
                self.tabs.iter().find(|t| {
                    Some(t.id) != self.active_tab_id
                        && self.is_workspace_private(t.workspace_id) == current_private
                })
            })
            .map(|t| t.id);

        if let Some(id) = candidate {
            self.set_split_tab(Some(id));
        } else {
            self.push_toast(tr("Для Split View нужна вторая вкладка", "Split View needs a second tab"));
        }
    }

    /// Explicitly set or clear the secondary split-view tab, waking it if needed.
    pub fn set_split_tab(&mut self, tab_id: Option<u64>) {
        let Some(id) = tab_id else {
            self.split_tab_id = None;
            return;
        };

        if Some(id) == self.active_tab_id {
            self.split_tab_id = None;
            return;
        }

        let (w, h) = self.default_viewport;
        let is_private = self.is_tab_private(id);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            if tab.state.is_hibernated() || self.engine.view_info(id).is_none() {
                let rules = self.tab_open_rules.as_ref();
                wake_tab_view(self.engine.as_mut(), tab, is_private, rules, w, h);
                tab.state = TabState::Background;
                tab.estimated_ram_mb = ACTIVE_TAB_RAM_MB;
                tab.last_active = Instant::now();
                tab.extra_idle_secs = 0;
            }
            self.split_tab_id = Some(id);
        }
    }

    /// Swap primary active tab and secondary split-view tab.
    pub fn swap_split_tabs(&mut self) {
        if let (Some(primary), Some(secondary)) = (self.active_tab_id, self.split_tab_id) {
            self.split_tab_id = Some(primary);
            self.activate_tab(secondary);
        }
    }

    pub fn split_tab(&self) -> Option<&Tab> {
        self.split_tab_id.and_then(|id| self.tab(id))
    }

    /// Switch workspace and focus a tab inside it if available.
    pub fn switch_workspace(&mut self, workspace_id: usize) {
        if !self.workspaces.iter().any(|w| w.id == workspace_id) {
            return;
        }
        self.active_workspace = workspace_id;

        let active_in_ws = self
            .active_tab_id
            .and_then(|id| self.tab(id))
            .is_some_and(|t| t.workspace_id == workspace_id);

        if !active_in_ws
            && let Some(target_id) = self
                .tabs
                .iter()
                .filter(|t| t.workspace_id == workspace_id)
                .min_by_key(|t| (t.state.is_hibernated(), t.idle_secs()))
                .map(|t| t.id)
        {
            self.activate_tab(target_id);
        }
    }

    pub fn workspace_tab_count(&self, workspace_id: usize) -> usize {
        self.tabs
            .iter()
            .filter(|t| t.workspace_id == workspace_id)
            .count()
    }

    pub fn is_workspace_private(&self, workspace_id: usize) -> bool {
        self.workspaces
            .iter()
            .find(|w| w.id == workspace_id)
            .is_some_and(|w| w.private)
    }

    pub fn is_tab_private(&self, tab_id: u64) -> bool {
        self.tab(tab_id)
            .is_some_and(|tab| self.is_workspace_private(tab.workspace_id))
    }

    pub fn private_workspace_id(&self) -> Option<usize> {
        self.workspaces.iter().find(|w| w.private).map(|w| w.id)
    }

    /// Open (or focus) an isolated in-window Private Workspace alongside normal workspaces.
    pub fn open_private_workspace(&mut self, script: &dyn ScriptEngine) -> usize {
        if let Some(ws_id) = self.private_workspace_id() {
            self.switch_workspace(ws_id);
            if self.workspace_tab_count(ws_id) == 0 {
                self.open_tab_in_workspace(ws_id, "wooble://start", true, script);
            }
            return ws_id;
        }
        let next_id = self
            .workspaces
            .iter()
            .map(|w| w.id.saturating_add(1))
            .chain(
                self.recently_closed
                    .iter()
                    .map(|c| c.workspace_id.saturating_add(1)),
            )
            .max()
            .unwrap_or(0)
            .max(self.next_workspace_id);
        self.next_workspace_id = next_id.saturating_add(1);
        self.workspaces.push(Workspace::private(next_id));
        self.active_workspace = next_id;
        self.open_tab_in_workspace(next_id, "wooble://start", true, script);
        self.push_toast(tr("Открыто приватное пространство, история не сохраняется", "Private workspace opened, history is not saved"));
        next_id
    }

    /// Close the in-window Private Workspace, destroying all its tabs and erasing isolated session data.
    pub fn close_private_workspace(&mut self) -> bool {
        let Some(ws_id) = self.private_workspace_id() else {
            return false;
        };
        let has_normal_workspace = self.workspaces.iter().any(|w| !w.private);
        if !has_normal_workspace {
            return false;
        }
        let private_tab_ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.workspace_id == ws_id)
            .map(|t| t.id)
            .collect();
        for id in private_tab_ids {
            self.engine.destroy_view(id);
            self.clear_logins_for_tab(id);
            if self.page_fullscreen_tab == Some(id) {
                self.page_fullscreen_tab = None;
            }
            if self.split_tab_id == Some(id) {
                self.split_tab_id = None;
            }
            if self.active_tab_id == Some(id) {
                self.active_tab_id = None;
            }
        }
        self.tabs.retain(|t| t.workspace_id != ws_id);
        self.engine.reset_private_session();
        self.downloads.forget_private();
        self.clear_bookmark_cache();
        self.toasts.clear();
        self.workspaces.retain(|w| w.id != ws_id);

        let normal_ws = self
            .workspaces
            .iter()
            .find(|w| !w.private && self.tabs.iter().any(|t| t.workspace_id == w.id))
            .or_else(|| self.workspaces.iter().find(|w| !w.private))
            .map(|w| w.id);
        if let Some(normal_ws) = normal_ws {
            if self.active_workspace == ws_id || self.active_tab_id.is_none() {
                self.switch_workspace(normal_ws);
            }
        }
        self.push_toast(tr("Приватное пространство закрыто, его данные стёрты", "Private workspace closed, its data is erased"));
        true
    }

    /// Toggle focus between the in-window Private Workspace and normal workspaces.
    pub fn toggle_private_workspace(&mut self, script: &dyn ScriptEngine) {
        if self.is_workspace_private(self.active_workspace) {
            if let Some(normal_ws) = self.workspaces.iter().find(|w| !w.private).map(|w| w.id) {
                self.switch_workspace(normal_ws);
            }
        } else {
            self.open_private_workspace(script);
        }
    }
}
