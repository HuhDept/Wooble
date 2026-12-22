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

/// Give a page its `.wbl` rules when it loads without a script at hand: waking, Back and Forward.
/// A tab moving to another site starts from that site's saved preferences; otherwise it keeps the
/// JavaScript, zoom and User-Agent it has.
pub(crate) fn apply_page_rules(
    engine: &mut dyn WebEngineBackend,
    tab: &mut Tab,
    rules: Option<&TabOpenFilter>,
    new_site: Option<wooble_storage::SitePrefs>,
) {
    let keep = new_site.is_none();
    if let Some(prefs) = new_site {
        tab.js_enabled = prefs.js_enabled.unwrap_or(true);
        tab.zoom_percent = prefs.zoom_percent.unwrap_or(100);
        tab.user_agent = None;
        tab.renderer = RendererMode::Software;
    }
    let mut actions = rules.map(|rules| rules(&tab.snapshot())).unwrap_or_default();
    actions.retain(|action| !(keep && matches!(action, Action::SetJs(_) | Action::SetZoom(_))));
    let (early_content, _) = apply_pre_load_tab_actions(tab, actions);
    engine.set_tab_user_agent(tab.id, tab.user_agent.clone());
    engine.set_tab_renderer(tab.id, tab.renderer);
    engine.set_early_page_content(tab.id, early_content);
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
    rules: Option<&TabOpenFilter>,
    width: u32,
    height: u32,
) {
    let previous = tab.state;
    apply_page_rules(engine, tab, rules, None);
    create_tab_view(engine, tab, private, width, height);
    if let TabState::Hibernated { saved_scroll_y } = previous {
        engine.restore_scroll_after_load(tab.id, saved_scroll_y);
    }
}
