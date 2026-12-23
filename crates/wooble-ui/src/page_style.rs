//! Changing how a site looks from its page: hide an element, or write CSS. Both end up in the
//! `site "…" { css: … }` block of the `.wbl` file.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use egui::{Align2, Area, Context, Frame, Id, Key, Margin, Modifiers, Order, RichText, Stroke, TextEdit, Vec2};
use wooble_core::BrowserCore;
use wooble_engine::PageInjection;
use wooble_lang::edit;
use wooble_types::{ScriptEngine, extract_host, tr};

use crate::settings::{Config, SettingsState};
use crate::theme::UiPalette;

struct Hiding {
    tab_id: u64,
    url: String,
    pending: Option<Receiver<String>>,
    asked: Instant,
    /// The element and its parents, from the inside out.
    selectors: Vec<String>,
    level: usize,
}

struct CssEditor {
    tab_id: u64,
    host: String,
    css: String,
}

#[derive(Default)]
pub(crate) struct PageStyle {
    hiding: Option<Hiding>,
    editor: Option<CssEditor>,
}

/// Pages that a `site` block can match.
pub(crate) fn can_style(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| url.starts_with(scheme))
}

fn site_of(url: &str) -> String {
    let host = extract_host(url);
    host.strip_prefix("www.").unwrap_or(&host).to_owned()
}

/// The page answers with these, and they go into the settings file: only what a plain selector needs.
fn safe_selectors(answer: &str) -> Vec<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || " #.>:()_-".contains(c);
    let lines = answer.lines().take(12).filter(|line| !line.is_empty() && line.len() <= 600 && line.chars().all(allowed));
    lines.map(str::to_owned).collect()
}

fn hide_rule(selector: &str) -> String {
    format!("{selector} {{ display: none !important; }}")
}

/// Outline `selector` on the page, or nothing.
fn outline(core: &mut BrowserCore, tab_id: u64, selector: Option<&String>) {
    let css = selector.map(|selector| {
        format!("{selector} {{ outline: 3px solid #e5484d !important; outline-offset: -3px !important; background-color: rgba(229, 72, 77, .25) !important; }}")
    });
    let css = format!("{:?}", css.unwrap_or_default());
    core.engine.run_page_script(tab_id, format!("(() => {{
        let style = document.getElementById('wooble-hide-preview');
        if (!style) {{ style = document.createElement('style'); style.id = 'wooble-hide-preview'; document.head?.append(style); }}
        style.textContent = {css};
    }})()"));
}

impl PageStyle {
    pub(crate) fn render(
        &mut self,
        ctx: &Context,
        page: egui::Rect,
        core: &mut BrowserCore,
        script: &mut dyn ScriptEngine,
        palette: &UiPalette,
        settings: &mut SettingsState,
        config: &mut Config,
    ) {
        if let Some((tab_id, x, y)) = core.hide_element_requested.take()
            && let Some(url) = core.tab(tab_id).map(|tab| tab.url.clone())
        {
            self.stop_hiding(core);
            let source = format!("(() => {{ const at = [{x}, {y}];\n{}\n}})()", include_str!("hide_element.js"));
            let pending = core.engine.run_page_script(tab_id, source);
            self.hiding = Some(Hiding { tab_id, url, pending, asked: Instant::now(), selectors: Vec::new(), level: 0 });
        }
        if std::mem::take(&mut core.site_css_requested)
            && let Some(tab) = core.active_tab()
        {
            let host = site_of(&tab.url);
            self.editor = Some(CssEditor { tab_id: tab.id, css: edit::site_css(config.text, &host), host });
        }
        self.hide_bar(ctx, core, script, palette, settings, config);
        self.css_window(ctx, page, core, script, palette, settings, config);
    }

    fn stop_hiding(&mut self, core: &mut BrowserCore) {
        if let Some(hiding) = self.hiding.take() {
            outline(core, hiding.tab_id, None);
        }
    }

    fn hide_bar(
        &mut self,
        ctx: &Context,
        core: &mut BrowserCore,
        script: &mut dyn ScriptEngine,
        palette: &UiPalette,
        settings: &mut SettingsState,
        config: &mut Config,
    ) {
        let Some(hiding) = &mut self.hiding else { return };
        let tab_id = hiding.tab_id;
        if core.active_tab_id != Some(tab_id) && core.split_tab_id != Some(tab_id)
            || core.tab(tab_id).is_none_or(|tab| tab.url != hiding.url)
        {
            self.stop_hiding(core);
            return;
        }
        if let Some(pending) = &hiding.pending {
            match pending.try_recv() {
                // A page without JavaScript may never answer.
                Err(TryRecvError::Empty) if hiding.asked.elapsed() < Duration::from_secs(3) => return ctx.request_repaint_after(Duration::from_millis(30)),
                answer => hiding.selectors = safe_selectors(&answer.unwrap_or_default()),
            }
            hiding.pending = None;
            outline(core, tab_id, hiding.selectors.first());
        }
        if hiding.selectors.is_empty() {
            self.hiding = None;
            core.push_toast(tr("Этот элемент скрыть не получится", "This element cannot be hidden"));
            return;
        }
        let shown = hiding.level;
        let (mut hide, mut cancel) = (false, ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)));
        Area::new(Id::unique("wooble_hide_bar")).order(Order::Foreground).anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -24.0)).show(ctx, |ui| {
            panel(palette).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Скрыть выделенное?", "Hide what is outlined?"));
                    if ui.add_enabled(hiding.level > 0, egui::Button::new(tr("Меньше", "Smaller"))).clicked() {
                        hiding.level -= 1;
                    }
                    if ui.add_enabled(hiding.level + 1 < hiding.selectors.len(), egui::Button::new(tr("Больше", "Larger"))).clicked() {
                        hiding.level += 1;
                    }
                    let text = RichText::new(tr("Скрыть", "Hide")).strong().color(palette.accent_fg);
                    hide = ui.add(egui::Button::new(text).fill(palette.accent)).clicked();
                    cancel |= ui.button(tr("Отмена", "Cancel")).clicked();
                });
            });
        });
        let selector = hiding.selectors[hiding.level].clone();
        if hide {
            let url = hiding.url.clone();
            self.stop_hiding(core);
            hide_element(core, script, settings, config, tab_id, &url, &selector);
        } else if cancel {
            self.stop_hiding(core);
        } else if hiding.level != shown {
            outline(core, tab_id, Some(&selector));
        }
    }

    fn css_window(
        &mut self,
        ctx: &Context,
        page: egui::Rect,
        core: &mut BrowserCore,
        script: &mut dyn ScriptEngine,
        palette: &UiPalette,
        settings: &mut SettingsState,
        config: &mut Config,
    ) {
        let Some(editor) = &mut self.editor else { return };
        if core.active_tab_id != Some(editor.tab_id) || core.active_tab().is_none_or(|tab| site_of(&tab.url) != editor.host) {
            self.editor = None;
            return;
        }
        let (mut save, mut cancel) = (false, ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)));
        egui::Window::new(tr!("Свой CSS: {}", "Your own CSS: {}", editor.host))
            .id(Id::unique("wooble_site_css"))
            .collapsible(false)
            .default_pos(page.left_top() + Vec2::new(12.0, 8.0))
            .default_size([420.0, 260.0])
            .frame(panel(palette))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height((ui.available_height() - 40.0).max(120.0)).show(ui, |ui| {
                    let field = TextEdit::multiline(&mut editor.css).code_editor().desired_rows(10).desired_width(f32::INFINITY);
                    ui.add(field.hint_text("h1 { color: teal }"));
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    save = ui.button(tr("Сохранить и обновить страницу", "Save and reload the page")).clicked();
                    cancel |= ui.button(tr("Отмена", "Cancel")).clicked();
                });
            });
        if save {
            let edited = edit::with_site_css(config.text, &editor.host, &editor.css);
            if settings.commit(core, script, config, edited) {
                core.reload_tab(editor.tab_id, script);
                self.editor = None;
            } else {
                core.push_toast(broken_settings());
            }
        } else if cancel {
            self.editor = None;
        }
    }
}

fn panel(palette: &UiPalette) -> Frame {
    Frame::NONE.fill(palette.surface).stroke(Stroke::new(1.0, palette.border)).corner_radius(palette.corner_radius()).inner_margin(Margin::same(10))
}

fn broken_settings() -> &'static str {
    tr("Не сохранено: в коде настроек есть ошибка", "Not saved: the settings code has an error")
}

/// Hide `selector` now and, except in a private tab, on every later visit.
fn hide_element(
    core: &mut BrowserCore,
    script: &mut dyn ScriptEngine,
    settings: &mut SettingsState,
    config: &mut Config,
    tab_id: u64,
    url: &str,
    selector: &str,
) {
    let rule = hide_rule(selector);
    core.engine.inject_page_content(tab_id, url, vec![PageInjection::Css(rule.clone())]);
    if core.is_tab_private(tab_id) {
        core.push_toast(tr("Скрыто до обновления страницы: приватные вкладки ничего не записывают", "Hidden until the page reloads: private tabs write nothing down"));
        return;
    }
    let host = site_of(url);
    let css = edit::site_css(config.text, &host);
    let edited = edit::with_site_css(config.text, &host, &format!("{css}\n{rule}"));
    let saved = settings.commit(core, script, config, edited);
    core.push_toast(if saved {
        tr("Скрыто. Вернуть можно в настройках: «Отменить изменение» или «Свой CSS» сайта", "Hidden. To bring it back use “Undo the change” in the settings, or the CSS of the site")
    } else {
        broken_settings()
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use wooble_engine::StubEngine;
    use wooble_lang::WoobleRuntime;

    #[test]
    fn only_plain_selectors_are_taken_from_a_page() {
        let good = "#ad\ndiv.card.wide\n#main > div:nth-of-type(3)";
        assert_eq!(safe_selectors(good), good.lines().collect::<Vec<_>>());
        for bad in ["a { } b", "a[href=\"x\"]", "a\\", "\"\"\"", "a, b", "a/*", "", "я", &"a".repeat(601)] {
            assert!(safe_selectors(bad).is_empty(), "{bad}");
        }
    }

    #[test]
    fn hiding_adds_to_the_css_of_the_site_and_private_tabs_write_nothing() {
        let source = "site \"a.test\" { css: \"h1 { color: red }\" }\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wooble.wbl");
        let mut script = WoobleRuntime::compile(source).unwrap();
        let mut core = BrowserCore::new(Box::new(StubEngine::new()));
        let (mut text, mut diagnostics, mut mtime) = (source.to_owned(), Vec::new(), None);
        let mut settings = SettingsState::default();
        let url = "https://www.a.test/page";
        let private = core.open_private_workspace(&script);
        let private = core.open_tab_in_workspace(private, url, true, &script);
        let tab = core.open_tab_in_workspace(0, url, true, &script);
        let mut config = Config { path: &path, text: &mut text, diagnostics: &mut diagnostics, mtime: &mut mtime };
        hide_element(&mut core, &mut script, &mut settings, &mut config, private, url, "#ad");
        assert_eq!(config.text, source);
        for selector in ["#ad", "div > p:nth-of-type(2)"] {
            hide_element(&mut core, &mut script, &mut settings, &mut config, tab, url, selector);
        }
        let css = edit::site_css(config.text, "a.test");
        assert_eq!(css, "h1 { color: red }\n#ad { display: none !important; }\ndiv > p:nth-of-type(2) { display: none !important; }");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), *config.text);
    }
}
