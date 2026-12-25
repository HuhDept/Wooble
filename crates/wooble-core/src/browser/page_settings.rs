//! Per-page and browser-wide settings: zoom, audio, JS, renderer, viewport, theme.

use crate::*;

impl BrowserCore {
    /// Change the active tab's page zoom by a percentage-point step, or reset it to 100%.
    pub fn change_page_zoom(&mut self, step: Option<i16>) {
        let Some(tab_id) = self.active_tab_id else {
            return;
        };
        let is_private = self.is_tab_private(tab_id);
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            tab.zoom_percent = step.map_or(100, |step| {
                (tab.zoom_percent as i16).saturating_add(step).clamp(50, 300) as u16
            });
            self.engine.set_page_zoom(tab_id, f32::from(tab.zoom_percent) / 100.0);
            let zoom = tab.zoom_percent;
            if !is_private
                && !wooble_engine::is_internal_url(&tab.url)
                && (tab.url.starts_with("http://") || tab.url.starts_with("https://"))
            {
                let host = tab.host();
                if !host.is_empty() {
                    self.update_site_prefs(host, |prefs| prefs.zoom_percent = Some(zoom));
                }
            }
        }
    }

    pub fn toggle_audio(&mut self, tab_id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.has_audio = !tab.has_audio;
        }
    }

    pub fn toggle_js(&mut self, tab_id: u64) {
        let is_private = self.is_tab_private(tab_id);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.js_enabled = !tab.js_enabled;
            let enabled = tab.js_enabled;
            self.engine.set_js_enabled(tab_id, enabled);
            if !is_private
                && !wooble_engine::is_internal_url(&tab.url)
                && (tab.url.starts_with("http://") || tab.url.starts_with("https://"))
            {
                let host = tab.host();
                if !host.is_empty() {
                    self.update_site_prefs(host, |prefs| prefs.js_enabled = Some(enabled));
                }
            }
        }
    }

    pub fn set_js(&mut self, tab_id: u64, enabled: bool) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.js_enabled = enabled;
            self.engine.set_js_enabled(tab_id, enabled);
        }
    }

    pub(crate) fn set_tab_user_agent(&mut self, id: u64, user_agent: Option<String>) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.user_agent = user_agent.clone();
            self.engine.set_tab_user_agent(id, user_agent);
        }
    }

    pub(crate) fn set_tab_renderer(&mut self, id: u64, mode: RendererMode) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.renderer = mode;
            self.engine.set_tab_renderer(id, mode);
        }
    }

    pub(crate) fn set_tab_zoom(&mut self, id: u64, percent: u16) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
            tab.zoom_percent = percent.clamp(50, 300);
            self.engine.set_page_zoom(id, f32::from(tab.zoom_percent) / 100.0);
        }
    }

    /// Report pane dimensions, including a return to the engine's committed size.
    pub fn resize_view(&mut self, tab_id: u64, width: u32, height: u32) {
        let width = width.max(64);
        let height = height.max(64);
        if self.active_tab_id == Some(tab_id) {
            self.default_viewport = (width, height);
        }
        if self.engine.view_info(tab_id).is_some() {
            self.engine.resize(tab_id, width, height);
        }
    }

    /// Update HiDPI scale factor for a tab's live engine view.
    pub fn set_scale_factor(&mut self, tab_id: u64, scale: f32) {
        self.engine.set_scale_factor(tab_id, scale);
    }

    /// Toggle distraction-free Reader Mode on a live HTTP/HTTPS tab without reloading.
    pub fn toggle_reader_mode(&mut self, tab_id: u64) {
        let Some(tab) = self.tab(tab_id) else {
            return;
        };
        if !(tab.url.starts_with("http://") || tab.url.starts_with("https://")) {
            self.push_toast(tr("Режим чтения работает только на веб-страницах", "Reader mode works only on web pages"));
            return;
        }
        self.engine.toggle_reader_mode(tab_id, self.dark_mode);
    }

    /// Register Wooble as a selectable Windows default browser (HKCU) and open Default Apps settings.
    pub fn register_as_default_browser(&mut self) {
        match default_browser::register_and_open_settings() {
            Ok(()) => self.push_toast(
                tr("Выберите Wooble Browser в параметрах Windows", "Choose Wooble Browser in Windows Settings"),
            ),
            Err(error) => self.push_toast(tr!("Не удалось зарегистрировать браузер: {error}", "Could not register the browser: {error}")),
        }
    }

    /// Notify the web engine whether Wooble's active theme is dark or light.
    pub fn set_dark_mode(&mut self, dark: bool) {
        self.dark_mode = dark;
        self.engine.set_dark_mode(dark);
    }
}
