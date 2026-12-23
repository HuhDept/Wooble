//! Top navigation bar: Back/Forward/Reload, a centered address field with page controls, tool buttons.

use egui::{
    Align, Color32, Frame, Id, Layout, Margin, Popup, PopupCloseBehavior, RichText, ScrollArea,
    Stroke, TextEdit, Ui, Vec2,
};
use wooble_core::{BrowserCore, BrowserMetrics, NetworkOutcome};
use wooble_types::{ScriptEngine, TabLayout, TopbarStyle, tr};

use crate::icons::{self, Icon};
use crate::theme::UiPalette;

const ADDRESS_WIDTH: f32 = 680.0;

/// Draw the top browser chrome bar (if visible under current `TopbarStyle` and Zen Mode).
pub fn render_topbar(
    ui: &mut Ui,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    stats: &BrowserMetrics,
    palette: &UiPalette,
    url_buf: &mut String,
    url_synced_id: &mut Option<u64>,
    url_synced_value: &mut String,
) {
    let style = script.theme().topbar;
    let url_input_id = Id::unique("wooble_address_bar");
    let url_focused = ui.ctx().memory(|m| m.has_focus(url_input_id));
    if (core.zen_mode || style == TopbarStyle::Hidden)
        && !core.focus_address_bar_requested
        && !url_focused
    {
        return;
    }

    let compact = style == TopbarStyle::Compact;
    let v_pad = if compact { 6 } else { 9 };
    let has_sidebar = matches!(script.theme().tabs, TabLayout::Vertical { .. });
    let bar_frame = Frame::NONE
        .fill(if palette.folders { palette.bg } else { palette.bg_deep })
        .inner_margin(Margin::symmetric(10, v_pad))
        .stroke(Stroke::NONE);

    // Keep the address bar synchronized with the active tab unless the user is actively typing.
    let active_url = core
        .active_tab()
        .map(|t| t.url.clone())
        .unwrap_or_default();
    if !url_focused && (*url_synced_id != core.active_tab_id || *url_synced_value != active_url) {
        *url_buf = active_url.clone();
        *url_synced_id = core.active_tab_id;
        *url_synced_value = active_url.clone();
    }

    let can_back = core.active_tab().is_some_and(|t| t.can_go_back());
    let can_forward = core.active_tab().is_some_and(|t| t.can_go_forward());
    let active_id = core.active_tab_id;

    let mut nav_back = false;
    let mut nav_forward = false;
    let mut nav_reload = false;
    let mut submit_url: Option<String> = None;
    let mut switch_to_tab = None;
    let mut clear_shield_log = false;
    let mut update_filters = false;
    let mut toggle_split = false;
    let mut toggle_editor = false;
    let mut toggle_sidebar = false;
    let mut open_palette = false;
    let mut toggle_task_manager = false;
    let mut toggle_site_js = false;
    let mut toggle_site_keep_alive = false;
    let mut toggle_reader = false;
    let mut zoom_delta: Option<Option<i16>> = None;

    egui::Panel::top("wooble_topbar")
        .resizable(false)
        .show_separator_line(false)
        .frame(bar_frame)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                let nav = |ui: &mut Ui, icon, enabled, label| {
                    icons::button(ui, icon, 30.0, enabled, false, palette, label).clicked()
                };
                if has_sidebar && nav(ui, Icon::Sidebar, true, tr("Боковая панель (Ctrl+B)", "Sidebar (Ctrl+B)")) {
                    toggle_sidebar = true;
                }
                nav_back = nav(ui, Icon::Back, can_back, tr("Назад", "Back"));
                nav_forward = nav(ui, Icon::Forward, can_forward, tr("Вперёд", "Forward"));
                nav_reload = nav(ui, Icon::Reload, active_id.is_some(), tr("Обновить", "Reload"));

                ui.add_space(2.0);

                // Place right-hand utility cluster first via right-to-left layout,
                // then stretch the URL pill across the exact remaining middle width.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;

                    let status_bar = script.status_bar();
                    if icons::button(ui, Icon::Menu, 30.0, true, core.palette_open, palette, tr("Все команды (Ctrl+K)", "All commands (Ctrl+K)")).clicked() {
                        open_palette = true;
                    }
                    if icons::button(ui, Icon::Settings, 30.0, true, core.config_editor_open, palette, tr("Настройки (Ctrl+E)", "Settings (Ctrl+E)")).clicked() {
                        toggle_editor = true;
                    }
                    if status_bar.downloads || core.downloads.has_active() {
                        crate::downloads_ui::render_downloads_button(ui, &mut core.downloads, palette);
                    }
                    if icons::button(ui, Icon::Split, 30.0, true, core.split_tab_id.is_some(), palette, "Split View (Alt+S)").clicked() {
                        toggle_split = true;
                    }
                    // The sidebar has its own memory meter.
                    if status_bar.memory && !(has_sidebar && core.sidebar_visible) {
                        let text = RichText::new(crate::tabs::memory_text(script, stats))
                            .size((palette.font_size - 1.5).max(11.0))
                            .color(if core.task_manager_open { palette.accent } else { palette.muted });
                        let response = ui
                            .add(egui::Button::new(text).fill(Color32::TRANSPARENT))
                            .on_hover_ui(|ui| crate::tabs::memory_details(ui, stats));
                        if response.clicked() {
                            toggle_task_manager = true;
                        }
                    }

                    // The address field takes the middle, no wider than ADDRESS_WIDTH. Folder tabs give it the whole row.
                    let free = ui.available_width();
                    let field_width = (free - 12.0).clamp(140.0, if palette.folders { f32::INFINITY } else { ADDRESS_WIDTH });
                    // A narrow window keeps the address readable; the reader and the shield log wait for more room.
                    let roomy = field_width >= 260.0;
                    ui.add_space(((free - field_width) * 0.5).max(0.0));
                    Frame::NONE
                        .fill(palette.surface)
                        .stroke(if url_focused { Stroke::new(1.5, palette.accent) } else { Stroke::NONE })
                        .corner_radius(if palette.folders { egui::CornerRadius::same(17) } else { palette.corner_radius() })
                        .inner_margin(Margin::symmetric(4, 0))
                        .show(ui, |ui| {
                            ui.set_width(field_width - 8.0);
                            ui.set_height(if compact { 30.0 } else { 34.0 });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if let Some((bookmarked, pending)) = core.active_bookmark(false) {
                        let response = icons::button(
                            ui, Icon::Star, 26.0, !pending, bookmarked.is_some(), palette,
                            if bookmarked.is_some() { tr("Убрать из закладок. Правый щелчок: папка и метки", "Remove the bookmark. Right-click: folder and tags") } else { tr("Добавить в закладки", "Add to bookmarks") },
                        );
                        if response.clicked() {
                            core.active_bookmark(true);
                            ui.ctx().request_repaint();
                        } else if pending {
                            ui.ctx().request_repaint_after(std::time::Duration::from_millis(25));
                        }
                        if let Some(details) = bookmarked {
                            response.context_menu(|ui| {
                                let id = Id::unique("wooble_bookmark_edit");
                                let mut draft = ui.ctx().data(|data| data.get_temp::<(String, wooble_core::BookmarkDetails)>(id))
                                    .filter(|(url, _)| *url == active_url)
                                    .map_or(details, |(_, details)| details);
                                ui.label(tr("Папка", "Folder"));
                                ui.text_edit_singleline(&mut draft.folder);
                                ui.label(tr("Метки", "Tags"));
                                ui.text_edit_singleline(&mut draft.tags);
                                if ui.button(tr("Сохранить", "Save")).clicked() {
                                    core.edit_active_bookmark(draft);
                                    ui.ctx().data_mut(|data| data.remove::<(String, wooble_core::BookmarkDetails)>(id));
                                    ui.close();
                                } else {
                                    ui.ctx().data_mut(|data| data.insert_temp(id, (active_url.clone(), draft)));
                                }
                            });
                        }
                    }
                    crate::passwords::key_button(ui, core, script, palette);
                    if roomy && (active_url.starts_with("https://") || active_url.starts_with("http://"))
                        && icons::button(ui, Icon::Reader, 26.0, true, false, palette, tr("Режим чтения (Alt+R)", "Reader mode (Alt+R)")).clicked()
                    {
                        toggle_reader = true;
                    }
                    // 4. Network Shield button + live Popover.
                    if roomy && status_bar.shield {
                        let blocked = stats.blocked_requests;
                        let shield_btn = icons::button(
                            ui, Icon::Shield, 26.0, true, false, palette,
                            &tr!("Заблокировано запросов: {blocked}", "Requests blocked: {blocked}"),
                        );
                        if blocked > 0 {
                            ui.label(
                                RichText::new(blocked.to_string())
                                    .size((palette.font_size - 2.0).max(10.0))
                                    .color(palette.muted),
                            );
                        }

                        Popup::from_toggle_button_response(&shield_btn)
                            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                            .width(380.0)
                            .frame(
                                Frame::NONE
                                    .fill(palette.surface)
                                    .stroke(Stroke::new(1.0, palette.border))
                                    .corner_radius(palette.corner_radius())
                                    .inner_margin(Margin::same(12)),
                            )
                            .show(|ui| {
                                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(tr("Защита от слежки", "Tracking protection"))
                                                .strong()
                                                .color(palette.fg),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui
                                                .small_button(tr("Очистить", "Clear"))
                                                .on_hover_text(tr("Очистить журнал", "Clear the log"))
                                                .clicked()
                                            {
                                                clear_shield_log = true;
                                            }
                                        });
                                    });

                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        stat_chip(
                                            ui,
                                            &tr!("Заблокировано: {}", "Blocked: {}", core.network.blocked_count),
                                            palette.danger,
                                            palette.danger_soft,
                                            palette,
                                        );
                                        stat_chip(
                                            ui,
                                            &tr!("Разрешено: {}", "Allowed: {}", core.network.allowed_count),
                                            palette.success,
                                            palette.success_soft,
                                            palette,
                                        );
                                        stat_chip(
                                            ui,
                                            &tr!("Перенаправлено: {}", "Redirected: {}", core.network.redirected_count),
                                            palette.warning,
                                            palette.warning_soft,
                                            palette,
                                        );
                                    });

                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        let (domain_rules, cosmetic_rules) =
                                            script.blocklist_counts();
                                        let summary = if domain_rules == 0 && cosmetic_rules == 0 {
                                            tr("Встроенный список, около 180 трекеров", "Built-in list, about 180 trackers").to_string()
                                        } else {
                                            tr!(
                                                "Доменов: {domain_rules}, скрытие элементов: {cosmetic_rules}",
                                                "Domains: {domain_rules}, element hiding: {cosmetic_rules}"
                                            )
                                        };
                                        ui.label(
                                            RichText::new(summary)
                                                .monospace()
                                                .size(10.0)
                                                .color(palette.muted),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            let updating = core.filters.is_updating();
                                            let btn_label = if updating {
                                                tr("Обновляется…", "Updating…")
                                            } else {
                                                tr("Обновить списки", "Update lists")
                                            };
                                            if ui
                                                .add_enabled(
                                                    !updating,
                                                    egui::Button::new(
                                                        RichText::new(btn_label)
                                                            .small()
                                                            .color(palette.fg),
                                                    )
                                                    .fill(palette.bg_deep)
                                                    .stroke(Stroke::new(1.0, palette.border))
                                                    .corner_radius(palette.small_radius()),
                                                )
                                                .on_hover_text(
                                                    tr("Скачать EasyList, EasyPrivacy и Peter Lowe", "Download EasyList, EasyPrivacy and Peter Lowe"),
                                                )
                                                .clicked()
                                            {
                                                update_filters = true;
                                            }
                                        });
                                    });

                                    ui.add_space(8.0);
                                    ui.separator();
                                    ui.add_space(4.0);

                                    if core.network.recent().is_empty() {
                                        ui.label(
                                            RichText::new(
                                                tr("Запросов пока не было.", "No requests yet."),
                                            )
                                            .small()
                                            .color(palette.muted),
                                        );
                                    } else {
                                        ScrollArea::vertical()
                                            .max_height(260.0)
                                            .show(ui, |ui| {
                                                for event in core.network.recent() {
                                                    let (badge_fg, badge_bg) = match &event.outcome {
                                                        NetworkOutcome::Blocked => {
                                                            (palette.danger, palette.danger_soft)
                                                        }
                                                        NetworkOutcome::Allowed => {
                                                            (palette.success, palette.success_soft)
                                                        }
                                                        NetworkOutcome::Redirected(_) => {
                                                            (palette.warning, palette.warning_soft)
                                                        }
                                                    };

                                                    Frame::NONE
                                                        .fill(palette.bg_deep)
                                                        .corner_radius(palette.small_radius())
                                                        .inner_margin(Margin::symmetric(8, 5))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                stat_chip(
                                                                    ui,
                                                                    event.outcome.label(),
                                                                    badge_fg,
                                                                    badge_bg,
                                                                    palette,
                                                                );
                                                                ui.label(
                                                                    RichText::new(&event.host)
                                                                        .strong()
                                                                        .small()
                                                                        .color(palette.fg),
                                                                );
                                                                ui.with_layout(
                                                                    Layout::right_to_left(Align::Center),
                                                                    |ui| {
                                                                        ui.label(
                                                                            RichText::new(
                                                                                &event.resource_type,
                                                                            )
                                                                            .monospace()
                                                                            .size(10.0)
                                                                            .color(palette.muted),
                                                                        );
                                                                    },
                                                                );
                                                            });
                                                            ui.label(
                                                                RichText::new(&event.url)
                                                                    .monospace()
                                                                    .size(10.5)
                                                                    .color(palette.muted),
                                                            );
                                                        });
                                                    ui.add_space(3.0);
                                                }
                                            });
                                    }
                                });
                            });
                    }

                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                if core.is_workspace_private(core.active_workspace) {
                                    ui.add_space(6.0);
                                    ui.label(
                                        RichText::new(tr("Приватно", "Private"))
                                            .size((palette.font_size - 2.0).max(10.0))
                                            .color(crate::tabs::PRIVATE_ACCENT),
                                    );
                                }
                                let secure = active_url.starts_with("https://");
                                let insecure = active_url.starts_with("http://");
                                let (site_icon, prefix_color) = if active_url.starts_with("wooble://blocked/") {
                                    (Icon::Shield, palette.danger)
                                } else if secure {
                                    (Icon::Lock, palette.muted)
                                } else if insecure {
                                    (Icon::Warning, palette.warning)
                                } else {
                                    (Icon::Globe, palette.muted)
                                };
                                let site_btn = icons::button(
                                    ui, site_icon, 28.0, true, false, palette,
                                    if insecure { tr("Соединение не защищено. Настройки сайта", "The connection is not secure. Site settings") } else { tr("Настройки сайта", "Site settings") },
                                );
                                if insecure {
                                    let center = site_btn.rect.center();
                                    icons::paint(ui.painter(), site_icon, center, 16.0, palette.warning);
                                }

                                if let Some(tab_snapshot) = core.active_tab().cloned() {
                                    let is_keep_alive = core.site_keeps_alive(tab_snapshot.id);
                                    let is_private_tab = core.is_tab_private(tab_snapshot.id);
                                    Popup::from_toggle_button_response(&site_btn)
                                        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
                                        .width(270.0)
                                        .frame(
                                            Frame::NONE
                                                .fill(palette.surface)
                                                .stroke(Stroke::new(1.0, palette.border))
                                                .corner_radius(palette.corner_radius())
                                                .inner_margin(Margin::same(12)),
                                        )
                                        .show(|ui| {
                                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                                let host = tab_snapshot.host();
                                                ui.label(
                                                    RichText::new(if host.is_empty() {
                                                        tr("Страница Wooble", "Wooble page")
                                                    } else {
                                                        &host
                                                    })
                                                    .strong()
                                                    .color(palette.fg),
                                                );
                                                let conn_note = if active_url.starts_with("https://") {
                                                    tr("Защищённое соединение HTTPS", "Secure HTTPS connection")
                                                } else if active_url.starts_with("http://") {
                                                    tr("Соединение не защищено", "The connection is not secure")
                                                } else {
                                                    tr("Встроенная страница", "Built-in page")
                                                };
                                                ui.label(
                                                    RichText::new(conn_note)
                                                        .small()
                                                        .color(prefix_color),
                                                );
                                                ui.add_space(6.0);
                                                ui.separator();
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    ui.label(RichText::new(tr("Отрисовка:", "Rendering:")).small().color(palette.muted));
                                                    ui.monospace(
                                                        if tab_snapshot.renderer
                                                            == wooble_engine::RendererMode::Gpu
                                                        {
                                                            "GPU"
                                                        } else {
                                                            tr("обычная", "standard")
                                                        },
                                                    );
                                                });
                                                ui.horizontal(|ui| {
                                                    ui.label(RichText::new(tr("Масштаб:", "Zoom:")).small().color(palette.muted));
                                                    if ui.small_button("-").clicked() {
                                                        zoom_delta = Some(Some(-10));
                                                    }
                                                    if ui
                                                        .small_button(format!("{}%", tab_snapshot.zoom_percent))
                                                        .clicked()
                                                    {
                                                        zoom_delta = Some(None);
                                                    }
                                                    if ui.small_button("+").clicked() {
                                                        zoom_delta = Some(Some(10));
                                                    }
                                                });
                                                if !is_private_tab && crate::page_style::can_style(&tab_snapshot.url) {
                                                    ui.add_space(4.0);
                                                    let hint = tr("Изменить вид этого сайта. Записывается в файл настроек", "Change how this site looks. Written into the settings file");
                                                    if ui.button(tr("Свой CSS…", "Your own CSS…")).on_hover_text(hint).clicked() {
                                                        core.site_css_requested = true;
                                                        ui.close();
                                                    }
                                                }
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    let js_label = if tab_snapshot.js_enabled {
                                                        tr("JavaScript: вкл", "JavaScript: on")
                                                    } else {
                                                        tr("JavaScript: выкл", "JavaScript: off")
                                                    };
                                                    if ui.button(js_label).clicked() {
                                                        toggle_site_js = true;
                                                    }
                                                    if !is_private_tab {
                                                        let ka_label = if is_keep_alive {
                                                            tr("Не усыплять: вкл", "Keep awake: on")
                                                        } else {
                                                            tr("Не усыплять: выкл", "Keep awake: off")
                                                        };
                                                        if ui.button(ka_label).clicked() {
                                                            toggle_site_keep_alive = true;
                                                        }
                                                    }
                                                });
                                            });
                                        });
                                }

                                if core.active_tab().is_some_and(|t| t.loading) {
                                    ui.spinner();
                                }

                                let edit_resp = ui.add_sized(
                                    Vec2::new(ui.available_width().max(20.0), 18.0),
                                    TextEdit::singleline(url_buf)
                                        .id(url_input_id)
                                        .frame(Frame::NONE)
                                        .hint_text(tr("Поиск или адрес", "Search or address")),
                                );

                                if core.focus_address_bar_requested {
                                    edit_resp.request_focus();
                                    if let Some(mut state) = TextEdit::load_state(ui.ctx(), url_input_id) {
                                        state.cursor.set_char_range(Some(
                                            egui::text::CCursorRange::select_all_str(url_buf),
                                        ));
                                        TextEdit::store_state(ui.ctx(), url_input_id, state);
                                    }
                                    core.focus_address_bar_requested = false;
                                }

                                if edit_resp.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    submit_url = Some(url_buf.clone());
                                }

                                if edit_resp.has_focus() && !core.palette_open && *url_buf != active_url
                                    && !url_buf.trim().is_empty()
                                {
                                    let query = url_buf.trim().to_lowercase();
                                    let in_private = core.is_workspace_private(core.active_workspace);
                                    let open_tabs = core.tabs.iter()
                                        .filter(|tab| in_private || !core.is_tab_private(tab.id))
                                        .filter(|tab| tab.title.to_lowercase().contains(&query)
                                            || tab.url.to_lowercase().contains(&query))
                                        .take(6)
                                        .map(|tab| (tab.id, tab.title.clone(), tab.url.clone()))
                                        .collect::<Vec<_>>();
                                    let (matches, pending) = core.history_matches(url_buf);
                                    if pending {
                                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(25));
                                    }
                                    Popup::from_response(&edit_resp).open(true).show(|ui| {
                                        for (id, title, url) in &open_tabs {
                                            if ui.button(tr!("Перейти: {title}", "Go to: {title}")).on_hover_text(url).clicked() {
                                                switch_to_tab = Some(*id);
                                                edit_resp.surrender_focus();
                                            }
                                        }
                                        for page in matches.iter().filter(|page| !open_tabs.iter().any(|(_, _, url)| *url == page.url)) {
                                            let title = if page.title.is_empty() { &page.url } else { &page.title };
                                            let label = if page.bookmarked { format!("★ {title}") } else { title.clone() };
                                            if ui.button(label).on_hover_text(&page.url).clicked() {
                                                submit_url = Some(page.url.clone());
                                                edit_resp.surrender_focus();
                                            }
                                        }
                                        if ui.button(tr("Открыть или искать", "Open or search")).clicked() {
                                            submit_url = Some(url_buf.clone());
                                            edit_resp.surrender_focus();
                                        }
                                    });
                                }
                            });
                            });
                        });
                });
            });
        });

    if toggle_sidebar {
        core.sidebar_visible = !core.sidebar_visible;
    }
    if nav_back && let Some(id) = active_id {
        core.go_back(id);
    }
    if nav_forward && let Some(id) = active_id {
        core.go_forward(id);
    }
    if nav_reload && let Some(id) = active_id {
        core.reload_tab(id, script);
    }
    if let Some(target) = submit_url {
        if let Some(id) = active_id {
            core.navigate_tab(id, &target, script);
        } else {
            core.open_tab(&target, script);
        }
        *url_synced_id = None;
    }
    if let Some(tab) = switch_to_tab {
        core.activate_tab(tab);
        *url_synced_id = None;
    }
    if clear_shield_log {
        core.network.clear_log();
    }
    if update_filters {
        core.start_filter_update();
    }
    if toggle_split {
        core.toggle_split_auto();
    }
    if toggle_editor {
        core.config_editor_open = !core.config_editor_open;
    }
    if open_palette {
        core.palette_open = !core.palette_open;
    }
    if toggle_task_manager {
        core.task_manager_open = !core.task_manager_open;
        if core.task_manager_open {
            core.engine.request_memory_report();
        }
    }
    if toggle_site_js && let Some(id) = active_id {
        core.toggle_js(id);
    }
    if toggle_site_keep_alive && let Some(id) = active_id {
        core.toggle_site_keep_alive(id);
    }
    if toggle_reader && let Some(id) = active_id {
        core.toggle_reader_mode(id);
    }
    if let Some(step) = zoom_delta {
        core.change_page_zoom(step);
    }
}

fn stat_chip(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, palette: &UiPalette) {
    Frame::NONE
        .fill(bg)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.5).strong().color(fg));
        });
}
