//! Top navigation bar: Back/Forward/Reload, a centered address field with page controls, tool buttons.

use egui::{
    Align, Color32, Frame, Id, Layout, Margin, Popup, PopupCloseBehavior, Rect, RichText, ScrollArea,
    Stroke, TextEdit, Ui, Vec2,
};
use wooble_core::{BrowserCore, BrowserMetrics, NetworkOutcome};
use wooble_engine::BackendKind;
use wooble_types::{ScriptEngine, TabLayout, TopbarStyle, tr};

use crate::icons::{self, Icon};
use crate::theme::UiPalette;

const ADDRESS_WIDTH: f32 = 680.0;

/// Strip Unicode BiDi override and directional formatting characters to prevent URL/origin spoofing.
pub(crate) fn sanitize_display(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{061C}'
            )
        })
        .collect()
}

/// Returns `true` if an `http://` or `https://` URL contains userinfo (`user@host`) in its authority.
pub(crate) fn url_has_userinfo(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    authority.contains('@')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SiteBadgeKind {
    Blocked,
    BuiltIn,
    HttpsLoading,
    HttpsNotLoaded,
    HttpsSecure,
    HttpInsecure,
    LocalFile,
    DataPage,
    Other,
}

pub(crate) fn classify_site_badge(url: &str, loading: bool, view_loaded: bool) -> SiteBadgeKind {
    let lower = url.to_ascii_lowercase();
    if lower.starts_with("wooble://blocked/") {
        SiteBadgeKind::Blocked
    } else if lower.starts_with("wooble://") || lower == "about:blank" {
        SiteBadgeKind::BuiltIn
    } else if lower.starts_with("file://") {
        SiteBadgeKind::LocalFile
    } else if lower.starts_with("data:") || lower.starts_with("blob:") {
        SiteBadgeKind::DataPage
    } else if lower.starts_with("https://") {
        if loading {
            SiteBadgeKind::HttpsLoading
        } else if !view_loaded {
            SiteBadgeKind::HttpsNotLoaded
        } else {
            SiteBadgeKind::HttpsSecure
        }
    } else if lower.starts_with("http://") {
        SiteBadgeKind::HttpInsecure
    } else {
        SiteBadgeKind::Other
    }
}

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
    let popup_open_id = url_input_id.with("autocomplete_open");
    let popup_rect_id = url_input_id.with("autocomplete_rect");
    let url_focused = ui.ctx().memory(|m| m.has_focus(url_input_id));
    let autocomplete_was_open = ui.ctx().data(|d| d.get_temp::<bool>(popup_open_id).unwrap_or(false));
    if (core.zen_mode || style == TopbarStyle::Hidden)
        && !core.focus_address_bar_requested
        && !url_focused
        && !autocomplete_was_open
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

    // Keep the address bar synchronized with the active tab unless the user is actively typing
    // or interacting with its autocomplete popup.
    let active_url = core
        .active_tab()
        .map(|t| t.url.clone())
        .unwrap_or_default();
    if !url_focused
        && !autocomplete_was_open
        && (*url_synced_id != core.active_tab_id || *url_synced_value != active_url)
    {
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
                                let active_loading = core.active_tab().is_some_and(|t| t.loading);
                                let view_loaded = match core.active_tab_id {
                                    Some(id) if core.engine.kind() == BackendKind::Servo => {
                                        core.engine.view_info(id).is_some_and(|v| v.loaded)
                                    }
                                    _ => true,
                                };
                                let badge_kind = classify_site_badge(&active_url, active_loading, view_loaded);
                                let has_userinfo = url_has_userinfo(&active_url);
                                let (site_icon, icon_override, prefix_color, site_tooltip) = match badge_kind {
                                    SiteBadgeKind::Blocked => (
                                        Icon::Shield,
                                        Some(palette.danger),
                                        palette.danger,
                                        tr("Заблокировано правилом Wooble. Настройки сайта", "Blocked by a Wooble rule. Site settings"),
                                    ),
                                    SiteBadgeKind::BuiltIn => (
                                        Icon::Globe,
                                        None,
                                        palette.muted,
                                        tr("Встроенная страница Wooble", "Built-in Wooble page"),
                                    ),
                                    SiteBadgeKind::LocalFile => (
                                        Icon::Warning,
                                        Some(palette.warning),
                                        palette.warning,
                                        tr("Локальный файл. Настройки сайта", "Local file. Site settings"),
                                    ),
                                    SiteBadgeKind::DataPage => (
                                        Icon::Warning,
                                        Some(palette.warning),
                                        palette.warning,
                                        tr("Встроенные данные. Настройки сайта", "Data page. Site settings"),
                                    ),
                                    SiteBadgeKind::HttpsSecure if !has_userinfo => (
                                        Icon::Lock,
                                        None,
                                        palette.muted,
                                        tr("Настройки сайта", "Site settings"),
                                    ),
                                    SiteBadgeKind::HttpsLoading if !has_userinfo => (
                                        Icon::Globe,
                                        None,
                                        palette.muted,
                                        tr("Загрузка по HTTPS… Настройки сайта", "Loading over HTTPS… Site settings"),
                                    ),
                                    SiteBadgeKind::HttpsNotLoaded => (
                                        Icon::Warning,
                                        Some(palette.warning),
                                        palette.warning,
                                        tr("Соединение не установлено. Настройки сайта", "Connection not established. Site settings"),
                                    ),
                                    SiteBadgeKind::HttpInsecure | SiteBadgeKind::Other | SiteBadgeKind::HttpsSecure | SiteBadgeKind::HttpsLoading => (
                                        Icon::Warning,
                                        Some(palette.warning),
                                        palette.warning,
                                        if has_userinfo {
                                            tr("Адрес содержит «@» — проверьте настоящий домен. Настройки сайта", "Address contains “@” — check the actual domain. Site settings")
                                        } else {
                                            tr("Соединение не защищено. Настройки сайта", "The connection is not secure. Site settings")
                                        },
                                    ),
                                };
                                let site_btn = icons::tinted_button(
                                    ui, site_icon, 28.0, true, false, icon_override, palette, site_tooltip,
                                );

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
                                                let host = sanitize_display(&tab_snapshot.host());
                                                let heading = match badge_kind {
                                                    SiteBadgeKind::Blocked => tr("Заблокировано", "Blocked").to_owned(),
                                                    SiteBadgeKind::BuiltIn => tr("Страница Wooble", "Wooble page").to_owned(),
                                                    SiteBadgeKind::LocalFile => tr("Локальный файл", "Local file").to_owned(),
                                                    SiteBadgeKind::DataPage => tr("Встроенные данные", "Data page").to_owned(),
                                                    _ if !host.is_empty() => host,
                                                    _ => tr("Неизвестный адрес", "Unknown address").to_owned(),
                                                };
                                                ui.label(
                                                    RichText::new(heading)
                                                        .strong()
                                                        .color(palette.fg),
                                                );
                                                let conn_note = match badge_kind {
                                                    SiteBadgeKind::Blocked => tr("Заблокировано правилом Wooble", "Blocked by a Wooble rule"),
                                                    SiteBadgeKind::BuiltIn => tr("Встроенная страница", "Built-in page"),
                                                    SiteBadgeKind::LocalFile => tr("Локальный файл", "Local file"),
                                                    SiteBadgeKind::DataPage => tr("Встроенные данные", "Data page"),
                                                    SiteBadgeKind::HttpsLoading => tr("Загрузка по HTTPS…", "Loading over HTTPS…"),
                                                    SiteBadgeKind::HttpsNotLoaded => tr("Соединение не установлено", "Connection not established"),
                                                    SiteBadgeKind::HttpsSecure => tr("Защищённое соединение HTTPS", "Secure HTTPS connection"),
                                                    SiteBadgeKind::HttpInsecure => tr("Соединение не защищено", "The connection is not secure"),
                                                    SiteBadgeKind::Other => tr("Неизвестный протокол", "Unknown scheme"),
                                                };
                                                ui.label(
                                                    RichText::new(conn_note)
                                                        .small()
                                                        .color(prefix_color),
                                                );
                                                if has_userinfo {
                                                    ui.add_space(4.0);
                                                    ui.label(
                                                        RichText::new(tr(
                                                            "Адрес содержит имя пользователя перед «@» — проверьте настоящий домен.",
                                                            "This address contains a username before “@” — check the actual domain.",
                                                        ))
                                                        .small()
                                                        .color(palette.warning),
                                                    );
                                                }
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
                                    && ui.input(|i| {
                                        i.key_pressed(egui::Key::Enter)
                                            && !i
                                                .events
                                                .iter()
                                                .any(|e| matches!(e, egui::Event::Ime(_)))
                                    })
                                {
                                    submit_url = Some(url_buf.clone());
                                }

                                let last_popup_rect = ui.ctx().data(|d| d.get_temp::<Rect>(popup_rect_id));
                                let pointer_in_popup = last_popup_rect.is_some_and(|rect| {
                                    ui.ctx()
                                        .pointer_interact_pos()
                                        .or_else(|| ui.ctx().pointer_hover_pos())
                                        .is_some_and(|pos| rect.contains(pos))
                                });
                                let esc_pressed = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                let can_suggest = !core.palette_open
                                    && !esc_pressed
                                    && *url_buf != active_url
                                    && !url_buf.trim().is_empty();
                                // Keep the popup open across the pointer press/release frames when clicking a
                                // suggestion, even after TextEdit surrenders focus on the outside press.
                                let show_popup = can_suggest
                                    && (edit_resp.has_focus()
                                        || (autocomplete_was_open && pointer_in_popup));
                                let mut popup_still_open = false;
                                let mut new_popup_rect = None;

                                if show_popup {
                                    let query = url_buf.trim().to_lowercase();
                                    let in_private = core.is_workspace_private(core.active_workspace);
                                    let open_tabs = core.tabs.iter()
                                        .filter(|tab| in_private || !core.is_tab_private(tab.id))
                                        .filter(|tab| tab.title.to_lowercase().contains(&query)
                                            || tab.url.to_lowercase().contains(&query))
                                        .take(6)
                                        .map(|tab| (tab.id, tab.title.clone(), tab.url.clone()))
                                        .collect::<Vec<_>>();
                                    // Never leak normal-profile history/bookmarks into a Private Workspace.
                                    let (matches, pending) = if in_private {
                                        (&[][..], false)
                                    } else {
                                        core.history_matches(url_buf)
                                    };
                                    if pending {
                                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(25));
                                    }
                                    let mut picked = false;
                                    let popup_resp = Popup::from_response(&edit_resp)
                                        .open(true)
                                        .close_behavior(PopupCloseBehavior::IgnoreClicks)
                                        .show(|ui| {
                                            for (id, title, url) in &open_tabs {
                                                let clean_title = sanitize_display(title);
                                                let clean_url = sanitize_display(url);
                                                if ui
                                                    .button(tr!("Перейти: {clean_title}", "Go to: {clean_title}"))
                                                    .on_hover_text(clean_url)
                                                    .clicked()
                                                {
                                                    switch_to_tab = Some(*id);
                                                    edit_resp.surrender_focus();
                                                    picked = true;
                                                }
                                            }
                                            for page in matches.iter().filter(|page| !open_tabs.iter().any(|(_, _, url)| *url == page.url)) {
                                                let raw_title = if page.title.is_empty() { &page.url } else { &page.title };
                                                let title = sanitize_display(raw_title);
                                                let clean_url = sanitize_display(&page.url);
                                                let label = if page.bookmarked { format!("★ {title}") } else { title };
                                                if ui.button(label).on_hover_text(clean_url).clicked() {
                                                    submit_url = Some(page.url.clone());
                                                    edit_resp.surrender_focus();
                                                    picked = true;
                                                }
                                            }
                                            if ui.button(tr("Открыть или искать", "Open or search")).clicked() {
                                                submit_url = Some(url_buf.clone());
                                                edit_resp.surrender_focus();
                                                picked = true;
                                            }
                                        });
                                    if !picked && let Some(resp) = popup_resp {
                                        popup_still_open = true;
                                        new_popup_rect = Some(resp.response.rect);
                                    }
                                }
                                ui.ctx().data_mut(|d| {
                                    d.insert_temp(popup_open_id, popup_still_open);
                                    if let Some(rect) = new_popup_rect {
                                        d.insert_temp(popup_rect_id, rect);
                                    } else {
                                        d.remove::<Rect>(popup_rect_id);
                                    }
                                });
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

#[cfg(test)]
mod tests {
    use super::*;
    use wooble_lang::WoobleRuntime;

    #[test]
    fn site_badge_distinguishes_builtin_file_data_and_loading_https() {
        assert_eq!(classify_site_badge("wooble://start", false, true), SiteBadgeKind::BuiltIn);
        assert_eq!(classify_site_badge("about:blank", false, true), SiteBadgeKind::BuiltIn);
        assert_eq!(classify_site_badge("wooble://blocked/ads.test", false, true), SiteBadgeKind::Blocked);
        assert_eq!(classify_site_badge("file:///C:/secret.html", false, true), SiteBadgeKind::LocalFile);
        assert_eq!(classify_site_badge("FILE:///etc/hosts", false, true), SiteBadgeKind::LocalFile);
        assert_eq!(classify_site_badge("data:text/html,<h1>hi</h1>", false, true), SiteBadgeKind::DataPage);
        assert_eq!(classify_site_badge("blob:https://a.test/uuid", false, true), SiteBadgeKind::DataPage);
        assert_eq!(classify_site_badge("https://example.test/", true, false), SiteBadgeKind::HttpsLoading);
        assert_eq!(classify_site_badge("https://example.test/", false, false), SiteBadgeKind::HttpsNotLoaded);
        assert_eq!(classify_site_badge("https://example.test/", false, true), SiteBadgeKind::HttpsSecure);
        assert_eq!(classify_site_badge("http://example.test/", false, true), SiteBadgeKind::HttpInsecure);
    }

    #[test]
    fn sanitizes_bidi_overrides_and_detects_userinfo_spoofing() {
        let spoofed = "https://\u{202E}moc.knab\u{202C}@evil.test/\u{2066}path\u{2069}";
        assert_eq!(sanitize_display(spoofed), "https://moc.knab@evil.test/path");
        assert!(url_has_userinfo("https://bank.com@evil.com/login"));
        assert!(url_has_userinfo("http://user:pass@example.test/"));
        assert!(!url_has_userinfo("https://example.test/user@host"));
        assert!(!url_has_userinfo("https://example.test/?email=a@b.com"));
        assert!(!url_has_userinfo("mailto:a@b.com"));
    }

    #[test]
    fn clicking_address_bar_autocomplete_suggestion_switches_tab_or_navigates() {
        let ctx = egui::Context::default();
        let script = WoobleRuntime::default_runtime();
        let palette = UiPalette::from_theme(script.theme());
        let mut core = BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        let first = core.open_tab("https://alpha.test/", &script);
        core.open_tab("https://beta.test/", &script);
        let first_title = core.tab(first).unwrap().title.clone();

        let mut url_buf = "alpha".to_owned();
        let mut synced_id = core.active_tab_id;
        let mut synced_url = core.active_tab().unwrap().url.clone();
        ctx.memory_mut(|m| m.request_focus(Id::unique("wooble_address_bar")));

        let frame = |core: &mut BrowserCore,
                     url_buf: &mut String,
                     synced_id: &mut Option<u64>,
                     synced_url: &mut String,
                     events: Vec<egui::Event>| {
            let stats = core.stats();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 600.0),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |ui| {
                    render_topbar(
                        ui,
                        core,
                        &script,
                        &stats,
                        &palette,
                        url_buf,
                        synced_id,
                        synced_url,
                    );
                },
            );
            output.textures_delta.clear();
            output
        };

        let find_label = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
        };

        // Frame 1 & 2: render popup and measure layout.
        frame(&mut core, &mut url_buf, &mut synced_id, &mut synced_url, vec![]);
        let out = frame(&mut core, &mut url_buf, &mut synced_id, &mut synced_url, vec![]);
        let go_to_label = tr!("Перейти: {first_title}", "Go to: {first_title}");
        let btn_pos = find_label(&out, &go_to_label).expect("Go to suggestion button");

        // Press and release on the suggestion button across two frames (realistic pointer click).
        frame(
            &mut core,
            &mut url_buf,
            &mut synced_id,
            &mut synced_url,
            vec![
                egui::Event::PointerMoved(btn_pos),
                egui::Event::PointerButton {
                    pos: btn_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        frame(
            &mut core,
            &mut url_buf,
            &mut synced_id,
            &mut synced_url,
            vec![
                egui::Event::PointerMoved(btn_pos),
                egui::Event::PointerButton {
                    pos: btn_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(core.active_tab_id, Some(first), "clicking suggestion must switch to matching tab");

        // Now test clicking "Open or search".
        url_buf = "https://gamma.test/".to_owned();
        synced_id = core.active_tab_id;
        synced_url = core.active_tab().unwrap().url.clone();
        ctx.memory_mut(|m| m.request_focus(Id::unique("wooble_address_bar")));
        frame(&mut core, &mut url_buf, &mut synced_id, &mut synced_url, vec![]);
        let out = frame(&mut core, &mut url_buf, &mut synced_id, &mut synced_url, vec![]);
        let open_pos = find_label(&out, tr("Открыть или искать", "Open or search"))
            .expect("Open or search suggestion button");
        frame(
            &mut core,
            &mut url_buf,
            &mut synced_id,
            &mut synced_url,
            vec![
                egui::Event::PointerMoved(open_pos),
                egui::Event::PointerButton {
                    pos: open_pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        frame(
            &mut core,
            &mut url_buf,
            &mut synced_id,
            &mut synced_url,
            vec![
                egui::Event::PointerMoved(open_pos),
                egui::Event::PointerButton {
                    pos: open_pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        assert_eq!(core.active_tab().unwrap().url, "https://gamma.test/");
    }
}
