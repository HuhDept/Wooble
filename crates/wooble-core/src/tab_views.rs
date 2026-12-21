//! Creating and waking engine views for tabs.

use crate::*;

pub(crate) fn apply_pre_load_tab_actions(
    tab: &mut Tab,
    actions: Vec<Action>,
) -> (Vec<PageInjection>, Vec<Action>) {
    let mut injections = Vec::new();
    let mut remaining = Vec::new();
    for action in actions {
        match action {
            Action::SetJs(enabled) => tab.js_enabled = enabled,
            Action::SetZoom(percent) => tab.zoom_percent = percent.clamp(50, 300),
            Action::SetUserAgent(ua) => tab.user_agent = Some(ua),
            Action::SetRenderer(mode) => tab.renderer = mode,
            Action::InjectCss(css) => injections.push(PageInjection::Css(css)),
            Action::InjectJs(js) => injections.push(PageInjection::JavaScript(js)),
            other => remaining.push(other),
        }
    }
    if !tab.js_enabled {
        injections.retain(|entry| matches!(entry, PageInjection::Css(_)));
    }
    (injections, remaining)
}

pub(crate) fn create_tab_view(
    engine: &mut dyn WebEngineBackend,
    tab: &mut Tab,
    private: bool,
    width: u32,
    height: u32,
) {
    tab.preview = None;
    engine.set_tab_private(tab.id, private);
    engine.set_tab_user_agent(tab.id, tab.user_agent.clone());
    engine.set_tab_renderer(tab.id, tab.renderer);
    engine.create_view(tab.id, &tab.url, width, height, tab.js_enabled);
    if tab.zoom_percent != 100 {
        engine.set_page_zoom(tab.id, f32::from(tab.zoom_percent) / 100.0);
    }
}

pub(crate) fn wake_tab_view(
    engine: &mut dyn WebEngineBackend,
    tab: &mut Tab,
    private: bool,
    width: u32,
    height: u32,
) {
    let previous = tab.state;
    create_tab_view(engine, tab, private, width, height);
    if let TabState::Hibernated { saved_scroll_y } = previous {
        engine.restore_scroll_after_load(tab.id, saved_scroll_y);
    }
}
