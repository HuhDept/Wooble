//! Executing `.wbl` / UI `Action`s.

use crate::*;

impl BrowserCore {
    /// Apply a browser-level [`Action`] (e.g. from keybindings or command palette).
    pub fn apply_action(&mut self, action: Action, script: &dyn ScriptEngine) {
        match action {
            Action::TogglePalette => {
                self.palette_open = !self.palette_open;
            }
            Action::HibernateOthers => {
                let count = self.hibernate_others();
                if count > 0 {
                    let saved = count as f32 * (ACTIVE_TAB_RAM_MB - HIBERNATED_TAB_RAM_MB);
                    self.push_toast(tr!(
                        "Усыплено вкладок: {count}, освобождено около {saved:.0} МБ",
                        "Tabs put to sleep: {count}, about {saved:.0} MB freed"
                    ));
                } else {
                    self.push_toast(tr("Нет фоновых вкладок, которые можно усыпить", "No background tabs can be put to sleep"));
                }
            }
            Action::HibernateCurrent => {
                if self.hibernate_current() {
                    self.push_toast(tr("Вкладка усыплена", "Tab put to sleep"));
                } else if self.active_tab().is_some_and(|tab| tab.form_dirty) {
                    self.push_toast(super::memory::unsaved_text());
                } else {
                    self.push_toast(tr("Нельзя усыпить единственную вкладку", "The only tab cannot be put to sleep"));
                }
            }
            Action::ToggleSplitView => {
                self.toggle_split_auto();
            }
            Action::NewTab => {
                self.open_tab("wooble://newtab", script);
                self.focus_address_bar_requested = true;
            }
            Action::CloseTab => {
                if let Some(id) = self.active_tab_id {
                    self.close_tab(id);
                }
            }
            Action::ReopenClosedTab => {
                if self.reopen_closed_tab(script).is_none() {
                    self.push_toast(tr("Нет недавно закрытых вкладок", "No recently closed tabs"));
                }
            }
            Action::NextTab => self.cycle_tab(1),
            Action::PrevTab => self.cycle_tab(-1),
            Action::Reload => {
                if let Some(id) = self.active_tab_id {
                    self.reload_tab(id, script);
                }
            }
            Action::Back => {
                if let Some(id) = self.active_tab_id {
                    self.go_back(id);
                }
            }
            Action::Forward => {
                if let Some(id) = self.active_tab_id {
                    self.go_forward(id);
                }
            }
            Action::FocusAddressBar => {
                self.palette_open = false;
                self.focus_address_bar_requested = true;
            }
            Action::ToggleSidebar => {
                self.sidebar_visible = !self.sidebar_visible;
            }
            Action::ToggleZenMode => {
                self.zen_mode = !self.zen_mode;
                self.push_toast(if self.zen_mode {
                    tr("Дзен-режим включён, выход: Ctrl+Shift+Z", "Zen mode on, exit: Ctrl+Shift+Z")
                } else {
                    tr("Дзен-режим выключен", "Zen mode off")
                });
            }
            Action::ToggleConfigEditor => {
                self.config_editor_open = !self.config_editor_open;
            }
            Action::ToggleTaskManager => {
                self.task_manager_open = !self.task_manager_open;
                if self.task_manager_open {
                    self.engine.request_memory_report();
                }
            }
            Action::TogglePrivateWorkspace => {
                self.toggle_private_workspace(script);
            }
            Action::ToggleReaderMode => {
                if let Some(id) = self.active_tab_id {
                    self.toggle_reader_mode(id);
                }
            }
            Action::OpenHistory => {
                self.open_or_focus_internal_page("wooble://history", script);
            }
            Action::OpenBookmarks => {
                self.open_or_focus_internal_page("wooble://bookmarks", script);
            }
            Action::SetJs(enabled) => {
                if let Some(id) = self.active_tab_id {
                    self.set_js(id, enabled);
                }
            }
            Action::SetZoom(percent) => {
                if let Some(id) = self.active_tab_id {
                    self.set_tab_zoom(id, percent);
                }
            }
            Action::SetUserAgent(ua) => {
                if let Some(id) = self.active_tab_id {
                    self.set_tab_user_agent(id, Some(ua));
                }
            }
            Action::SetRenderer(mode) => {
                if let Some(id) = self.active_tab_id {
                    self.set_tab_renderer(id, mode);
                }
            }
            Action::HibernateTab => {
                self.hibernate_current();
            }
            Action::Notify(msg) => {
                self.push_toast(msg);
            }
            Action::InjectCss(css) => self.inject_into_active_tab(PageInjection::Css(css)),
            Action::InjectJs(js) => self.inject_into_active_tab(PageInjection::JavaScript(js)),
            Action::OpenUrl(url) => {
                self.open_tab(&url, script);
            }
            Action::TogglePin => {
                if let Some(id) = self.active_tab_id {
                    self.toggle_pin(id);
                }
            }
            Action::OpenWorkspace(name) => {
                let named = self.workspaces.iter().find(|ws| ws.name.to_lowercase() == name.to_lowercase());
                match named.map(|ws| ws.id) {
                    Some(id) => self.switch_workspace(id),
                    None => self.push_toast(tr!("Нет пространства «{name}»", "There is no workspace “{name}”")),
                }
            }
            Action::Many(actions) => {
                for action in actions {
                    self.apply_action(action, script);
                }
            }
            Action::BlockRequest | Action::AllowRequest | Action::Redirect(_) | Action::StripTracking => {}
        }
    }

    fn inject_into_active_tab(&mut self, content: PageInjection) {
        if let Some((id, url, js_enabled)) = self
            .active_tab()
            .map(|tab| (tab.id, tab.url.clone(), tab.js_enabled))
        {
            if matches!(content, PageInjection::JavaScript(_)) && !js_enabled {
                return;
            }
            self.engine.inject_page_content(id, &url, vec![content]);
        }
    }

    pub(crate) fn apply_tab_scoped_action(&mut self, tab_id: u64, action: Action, script: &dyn ScriptEngine) {
        match action {
            Action::SetJs(enabled) => self.set_js(tab_id, enabled),
            Action::SetZoom(percent) => self.set_tab_zoom(tab_id, percent),
            Action::SetUserAgent(ua) => self.set_tab_user_agent(tab_id, Some(ua)),
            Action::SetRenderer(mode) => self.set_tab_renderer(tab_id, mode),
            Action::HibernateTab => {
                self.hibernate_tab(tab_id);
            }
            Action::CloseTab => self.close_tab(tab_id),
            Action::Reload => self.reload_tab(tab_id, script),
            Action::TogglePin => self.toggle_pin(tab_id),
            Action::Many(actions) => {
                for action in actions {
                    self.apply_tab_scoped_action(tab_id, action, script);
                }
            }
            Action::Notify(msg) => self.push_toast(msg),
            // Pages get these early in their load, see `set_early_page_content`.
            Action::InjectCss(_) | Action::InjectJs(_) => {}
            other => self.apply_action(other, script),
        }
    }
}
