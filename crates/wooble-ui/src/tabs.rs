//! Dynamic tab navigation supporting both Vertical Sidebar (with optional autohide)
//! Horizontal Tab Strip and Folder Tabs directly driven by `ThemeConfig::tabs`.

use std::collections::VecDeque;
use std::sync::Arc;

use egui::{Align, Color32, CornerRadius, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense, Ui, Vec2};
use wooble_core::{BrowserCore, BrowserMetrics, Tab};
use wooble_types::{Color, ScriptEngine, TabLayout, ThemeConfig, tr};

use crate::icons::{self, Icon};
use crate::theme::{UiPalette, mix, semibold, text_line, with_alpha};

/// Where a [`tab_row`] stands.
#[derive(Clone, Copy, PartialEq)]
enum Row {
    Sidebar,
    Strip,
    Folder,
}

enum TabAction {
    SwitchWorkspace(usize),
    Activate(u64),
    Close(u64),
    Hibernate(u64),
    Wake(u64),
    TogglePin(u64),
    ToggleAudio(u64),
    ToggleJs(u64),
    ToggleSiteKeepAlive(u64),
    MoveToWorkspace(u64, usize),
    MoveNextTo(u64, u64, bool),
    SetSplit(u64),
    NewTab,
    HibernateOthers,
    OpenPrivateWorkspace,
    ClosePrivateWorkspace,
    ToggleTaskManager,
}

pub(crate) const PRIVATE_ACCENT: Color32 = Color32::from_rgb(0xa7, 0x77, 0xff);

pub(crate) struct DraggedTab(pub u64);

/// The accent in the workspace `id`: its own color, or with folder tabs one by its position.
/// The first one keeps the accent of the theme.
pub(crate) fn workspace_accent(core: &BrowserCore, theme: &ThemeConfig, id: usize) -> Color {
    const COLORS: [Color; 3] = [Color::rgb(0xb8, 0x43, 0x0f), Color::rgb(0xa8, 0x29, 0x6b), Color::rgb(0x0e, 0x6b, 0x6b)];
    const PRIVATE: Color = Color::rgb(0x4a, 0x3f, 0x6b);
    let own = core.workspaces.iter().find(|ws| ws.id == id).and_then(|ws| ws.color);
    let by_position = || match core.workspaces.iter().filter(|ws| !ws.private).position(|ws| ws.id == id) {
        _ if theme.tabs != TabLayout::Folders => theme.accent,
        Some(0) => theme.accent,
        Some(index) => COLORS[(index - 1) % COLORS.len()],
        None => PRIVATE,
    };
    own.unwrap_or_else(by_position)
}

/// The theme with the accent of the active workspace.
pub(crate) fn workspace_theme(core: &BrowserCore, theme: &ThemeConfig) -> ThemeConfig {
    ThemeConfig { accent: workspace_accent(core, theme, core.active_workspace), ..theme.clone() }
}

/// Render either the vertical sidebar or horizontal tab strip based on `script.theme().tabs`.
pub fn render_tabs(
    ui: &mut Ui,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    stats: &BrowserMetrics,
    palette: &UiPalette,
) {
    if core.zen_mode {
        return;
    }

    let mut actions = Vec::new();

    match script.theme().tabs.clone() {
        TabLayout::Vertical { width, autohide } => {
            if !core.sidebar_visible {
                return;
            }
            render_vertical_sidebar(ui, core, script, stats, palette, width, autohide, &mut actions);
        }
        TabLayout::Horizontal => {
            render_horizontal_strip(ui, core, palette, &mut actions);
        }
        TabLayout::Folders => render_folders(ui, core, palette, &mut actions),
    }

    apply_tab_actions(core, script, actions);
}

const ROW_HEIGHT: f32 = 34.0;
const RAIL_WIDTH: f32 = 48.0;

fn render_vertical_sidebar(
    ui: &mut Ui,
    core: &BrowserCore,
    script: &dyn ScriptEngine,
    stats: &BrowserMetrics,
    palette: &UiPalette,
    configured_width: f32,
    autohide: bool,
    actions: &mut Vec<TabAction>,
) {
    let target_width = configured_width.clamp(176.0, 360.0);
    // The folded rail opens under the pointer; the open sidebar folds a bit past its own edge,
    // staying open while any context menu or popup is active so moving onto the menu doesn't close it.
    let width_id = egui::Id::unique("wooble_autohide_width");
    let shown_width = ui.data(|data| data.get_temp::<f32>(width_id)).unwrap_or(RAIL_WIDTH);
    let pointer_near_left = ui.ctx().pointer_hover_pos().is_some_and(|p| p.x <= shown_width);
    let popup_open = egui::Popup::is_any_open(ui.ctx());
    if autohide && !pointer_near_left && !popup_open {
        ui.data_mut(|data| data.insert_temp(width_id, RAIL_WIDTH));
        render_collapsed_rail(ui, core, palette, actions);
        return;
    }

    let sidebar = egui::Panel::left("wooble_sidebar")
        .resizable(true)
        .default_size(target_width)
        .min_size(176.0)
        .max_size(360.0)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(palette.bg_deep).inner_margin(Margin { left: 10, right: 10, top: 8, bottom: 10 }))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let width = ui.available_width();
            workspace_segments(ui, core, width, palette, actions);
            ui.add_space(6.0);

            if core.is_workspace_private(core.active_workspace)
                && core.workspaces.iter().any(|w| !w.private)
            {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(tr("Без истории и cookies", "No history or cookies")).small().color(PRIVATE_ACCENT));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(tr("Очистить", "Clear"))
                            .on_hover_text(tr("Закрыть приватное пространство и стереть его cookies и данные", "Close the private workspace and erase its cookies and data"))
                            .clicked()
                        {
                            actions.push(TabAction::ClosePrivateWorkspace);
                        }
                    });
                });
                ui.add_space(4.0);
            }

            let tabs = workspace_tabs_ordered(core);
            let (pinned, rest): (Vec<_>, Vec<_>) = tabs.into_iter().partition(|tab| tab.pinned);
            let (asleep, awake): (Vec<_>, Vec<_>) = rest.into_iter().partition(|tab| {
                tab.state.is_hibernated() && core.active_tab_id != Some(tab.id)
            });
            if !pinned.is_empty() {
                pinned_tiles(ui, core, &pinned, width, palette, actions);
                ui.add_space(6.0);
            }

            let footer = if script.status_bar().memory { 84.0 } else { 38.0 };
            ScrollArea::vertical()
                .id_salt("wooble_vertical_tabs_scroll")
                .max_height((ui.available_height() - footer).max(80.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let size = Vec2::new(ui.available_width(), ROW_HEIGHT);
                    for tab in awake {
                        tab_row(ui, core, tab, size, Row::Sidebar, palette, actions);
                    }
                    if asleep.is_empty() {
                        return;
                    }
                    ui.add_space(6.0);
                    let folded_id = egui::Id::unique("wooble_sleeping_folded");
                    let mut folded = ui.data(|data| data.get_temp::<bool>(folded_id).unwrap_or(false));
                    let icon = if folded { Icon::ChevronRight } else { Icon::ChevronDown };
                    let label = format!("{} {}", asleep.len(), sleeping_word(asleep.len()));
                    if menu_row(ui, icon, &label, 30.0, palette.muted, palette).clicked() {
                        folded = !folded;
                        ui.data_mut(|data| data.insert_temp(folded_id, folded));
                    }
                    if !folded {
                        for tab in asleep {
                            tab_row(ui, core, tab, size, Row::Sidebar, palette, actions);
                        }
                    }
                });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.allocate_ui(Vec2::new(width - ROW_HEIGHT - 2.0, ROW_HEIGHT), |ui| {
                    if menu_row(ui, Icon::Plus, tr("Новая вкладка", "New tab"), ROW_HEIGHT, palette.fg, palette).on_hover_text("Ctrl+T").clicked() {
                        actions.push(TabAction::NewTab);
                    }
                });
                if icons::button(ui, Icon::Moon, ROW_HEIGHT, true, false, palette, tr("Усыпить остальные вкладки (Ctrl+Shift+H)", "Put other tabs to sleep (Ctrl+Shift+H)")).clicked() {
                    actions.push(TabAction::HibernateOthers);
                }
            });
            if script.status_bar().memory {
                memory_meter(ui, script, stats, width, palette, actions);
            }
        });
    ui.data_mut(|data| data.insert_temp(width_id, sidebar.response.rect.width() + 24.0));
}

/// "Is asleep" for `count` tabs, with the Russian plural.
fn sleeping_word(count: usize) -> &'static str {
    if count % 10 == 1 && count % 100 != 11 { tr("спит", "asleep") } else { tr("спят", "asleep") }
}

fn render_collapsed_rail(
    ui: &mut Ui,
    core: &BrowserCore,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    egui::Panel::left("wooble_sidebar_collapsed")
        .resizable(false)
        .exact_size(RAIL_WIDTH)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(palette.bg_deep).inner_margin(Margin::symmetric(7, 8)))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            if let Some(ws) = core.workspaces.iter().find(|ws| ws.id == core.active_workspace) {
                let (rect, response) = ui.allocate_exact_size(Vec2::splat(ROW_HEIGHT), Sense::hover());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    &ws.badge,
                    semibold(ui.ctx(), palette.font_size),
                    if ws.private { PRIVATE_ACCENT } else { palette.muted },
                );
                response.on_hover_text(&ws.name);
            }
            ScrollArea::vertical()
                .id_salt("wooble_rail_scroll")
                .max_height((ui.available_height() - ROW_HEIGHT - 6.0).max(80.0))
                .show(ui, |ui| {
                    for tab in workspace_tabs_ordered(core) {
                        let active = core.active_tab_id == Some(tab.id);
                        tile(ui, core, tab, Vec2::splat(ROW_HEIGHT), active, Color32::TRANSPARENT, palette, actions);
                    }
                });
            if icons::button(ui, Icon::Plus, ROW_HEIGHT, true, false, palette, tr("Новая вкладка (Ctrl+T)", "New tab (Ctrl+T)")).clicked() {
                actions.push(TabAction::NewTab);
            }
        });
}

/// Equal segments for the workspaces, with a lock at the end for the private one.
fn workspace_segments(
    ui: &mut Ui,
    core: &BrowserCore,
    width: f32,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    const LOCK_WIDTH: f32 = 30.0;
    const ROW: f32 = 28.0;
    // Many workspaces take several rows, so their names stay readable.
    let columns = ((width - 6.0 - LOCK_WIDTH) / 48.0).floor().max(1.0) as usize;
    let public: Vec<_> = core.workspaces.iter().filter(|ws| !ws.private).collect();
    let rows = public.len().div_ceil(columns).max(1);
    let (bar, _) = ui.allocate_exact_size(Vec2::new(width, ROW * rows as f32 + 6.0), Sense::hover());
    ui.painter().rect_filled(bar, palette.corner_radius(), palette.surface);
    let inner = bar.shrink(3.0);
    let per_row = public.len().div_ceil(rows).max(1);
    let each = if public.is_empty() {
        0.0
    } else {
        ((inner.width() - LOCK_WIDTH) / per_row as f32).max(0.0)
    };
    for (index, ws) in public.iter().enumerate() {
        let cell = Vec2::new((index % per_row) as f32 * each, (index / per_row) as f32 * ROW);
        let rect = Rect::from_min_size(inner.min + cell, Vec2::new(each, ROW));
        let response = ui.interact(rect, ui.scope_id().with(("workspace", ws.id)), Sense::click());
        let selected = ws.id == core.active_workspace;
        if selected || response.hovered() {
            let fill = if selected { palette.surface_active } else { palette.surface_hover };
            ui.painter().rect_filled(rect, palette.small_radius(), fill);
        }
        let color = if selected { palette.fg } else { palette.muted };
        let font = egui::FontId::proportional(palette.font_size - 0.5);
        text_line(ui.painter(), rect.shrink(4.0), Align::Center, &ws.name, font, color);
        response.widget_info(|| egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, &ws.name));
        let response = response.on_hover_text(tr!("{} · вкладок: {}", "{} · tabs: {}", ws.name, core.workspace_tab_count(ws.id)));
        handle_workspace_button(&response, ws.id, actions);
    }

    let private = core.private_workspace_id();
    let lock_left = (inner.left() + each * per_row as f32).min(inner.right());
    let rect = Rect::from_min_max(egui::pos2(lock_left, inner.top()), inner.right_bottom());
    let response = ui.interact(rect, ui.scope_id().with("workspace_private"), Sense::click());
    let selected = private == Some(core.active_workspace);
    if selected || response.hovered() {
        let fill = if selected { with_alpha(PRIVATE_ACCENT, 42) } else { palette.surface_hover };
        ui.painter().rect_filled(rect, palette.small_radius(), fill);
    }
    let color = if private.is_some() { PRIVATE_ACCENT } else { palette.muted };
    icons::paint(ui.painter(), Icon::Lock, rect.center(), 15.0, color);
    let label = tr("Приватное пространство: без истории и cookies", "Private workspace: no history or cookies");
    response.widget_info(|| egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, label));
    let response = response.on_hover_text(label);
    match private {
        Some(id) => handle_workspace_button(&response, id, actions),
        None if response.clicked() => actions.push(TabAction::OpenPrivateWorkspace),
        None => {}
    }
}

/// Pinned tabs as favicon tiles, wrapped into rows.
fn pinned_tiles(
    ui: &mut Ui,
    core: &BrowserCore,
    tabs: &[&Tab],
    width: f32,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let gap = 6.0;
    let columns = ((width + gap) / (44.0 + gap)).floor().max(1.0) as usize;
    for row in tabs.chunks(columns) {
        let each = (width - gap * (row.len() - 1) as f32) / row.len() as f32;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for tab in row {
                let active = core.active_tab_id == Some(tab.id);
                tile(ui, core, tab, Vec2::new(each, 36.0), active, palette.surface, palette, actions);
            }
        });
        ui.add_space(gap - 2.0);
    }
}

/// A tab shown by its favicon alone.
fn tile(
    ui: &mut Ui,
    core: &BrowserCore,
    tab: &Tab,
    size: Vec2,
    active: bool,
    fill: Color32,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let fill = if active {
        palette.surface_active
    } else if response.hovered() {
        palette.surface_hover
    } else {
        fill
    };
    // Hidden tiles must not push the visible icons out of the texture cache.
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().rect_filled(rect, palette.small_radius(), fill);
    let asleep = tab.state.is_hibernated();
    paint_favicon(ui, Rect::from_center_size(rect.center(), Vec2::splat(18.0)), tab, asleep);
    if tab.has_audio {
        let at = rect.right_top() + Vec2::new(-9.0, 9.0);
        icons::paint(ui.painter(), Icon::Audio, at, 11.0, palette.fg);
    }
    finish_tab(ui, core, tab, response, active, false, false, actions);
}

/// One tab as a single line, used by the sidebar, the horizontal strip and the folders.
fn tab_row(
    ui: &mut Ui,
    core: &BrowserCore,
    tab: &Tab,
    size: Vec2,
    place: Row,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let active = core.active_tab_id == Some(tab.id);
    let split = core.split_tab_id == Some(tab.id);
    let asleep = tab.state.is_hibernated();
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let hovered = ui.rect_contains_pointer(rect);
    let frame = palette.folder_frame();
    let mut rect = rect;
    let mut palette = palette;
    if place == Row::Folder {
        // The active folder is part of the page below it, the others stand behind in the frame.
        let fill = if active { palette.bg } else if hovered { frame.surface_hover } else { frame.surface };
        if !active {
            rect.min.y += 4.0;
            palette = &frame;
        }
        ui.painter().rect_filled(rect, CornerRadius { nw: 10, ne: 10, sw: 0, se: 0 }, fill);
    } else if active || hovered {
        let fill = if active { palette.surface_active } else { palette.surface_hover };
        ui.painter().rect_filled(rect, palette.small_radius(), fill);
    }

    let mut right = rect.right() - 3.0;
    let mut small_button = |icon: Icon, label: &str, name: &str| {
        let area = Rect::from_center_size(egui::pos2(right - 13.0, rect.center().y), Vec2::splat(26.0));
        right -= 26.0;
        let button = ui.interact(area, response.id.with(name), Sense::click());
        let color = if button.hovered() { palette.fg } else { palette.muted };
        icons::paint(ui.painter(), icon, area.center(), 14.0, color);
        button.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, label));
        button.on_hover_text(label).clicked()
    };
    if active || hovered {
        if small_button(Icon::Close, tr("Закрыть вкладку", "Close tab"), "close") {
            actions.push(TabAction::Close(tab.id));
        }
        if !asleep && !active && !split && small_button(Icon::Moon, tr("Усыпить вкладку", "Put the tab to sleep"), "sleep") {
            actions.push(TabAction::Hibernate(tab.id));
        }
    }
    let mut mark = |icon: Icon, color: Color32| {
        icons::paint(ui.painter(), icon, egui::pos2(right - 10.0, rect.center().y), 14.0, color);
        right -= 20.0;
    };
    if tab.has_audio {
        mark(Icon::Audio, palette.fg);
    }
    if split {
        mark(Icon::Split, palette.accent);
    }
    if !tab.js_enabled {
        mark(Icon::Code, palette.warning);
    }

    let icon = Rect::from_center_size(egui::pos2(rect.left() + 18.0, rect.center().y), Vec2::splat(16.0));
    paint_favicon(ui, icon, tab, asleep);
    let color = if active {
        palette.fg
    } else if asleep {
        palette.muted
    } else {
        mix(palette.fg, palette.muted, 0.2)
    };
    let area = Rect::from_min_max(egui::pos2(rect.left() + 34.0, rect.top()), egui::pos2(right - 2.0, rect.bottom()));
    let font = egui::FontId::proportional(palette.font_size - 0.5);
    text_line(ui.painter(), area, Align::Min, &tab.title, font, color);
    finish_tab(ui, core, tab, response, active, split, place != Row::Sidebar, actions);
}

/// Clicks, dragging, hover and the context menu shared by every tab widget.
fn finish_tab(
    ui: &Ui,
    core: &BrowserCore,
    tab: &Tab,
    response: egui::Response,
    active: bool,
    split: bool,
    horizontal: bool,
    actions: &mut Vec<TabAction>,
) {
    let asleep = tab.state.is_hibernated();
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::accesskit::Role::Tab, ui.is_enabled(), active, &tab.title)
    });
    handle_tab_drag(&response, tab.id, horizontal, actions);
    if response.clicked() {
        actions.push(TabAction::Activate(tab.id));
    }
    let response = response.on_hover_ui(|ui| {
        ui.label(&tab.title);
        if asleep && tab.preview.is_some() {
            render_tab_preview(ui, tab);
        }
    });
    response.context_menu(|ui| tab_menu(ui, core, tab, active, split, actions));
}

fn tab_menu(
    ui: &mut Ui,
    core: &BrowserCore,
    tab: &Tab,
    active: bool,
    split: bool,
    actions: &mut Vec<TabAction>,
) {
    let mut item = |ui: &mut Ui, label: &str, action: TabAction| {
        if ui.button(label).clicked() {
            actions.push(action);
            ui.close();
        }
    };
    let asleep = tab.state.is_hibernated();
    item(ui, if tab.pinned { tr("Открепить", "Unpin") } else { tr("Закрепить", "Pin") }, TabAction::TogglePin(tab.id));
    if !active {
        item(ui, tr("Открыть в Split View", "Open in Split View"), TabAction::SetSplit(tab.id));
    }
    if asleep {
        item(ui, tr("Разбудить", "Wake"), TabAction::Wake(tab.id));
    } else if !active && !split {
        item(ui, tr("Усыпить", "Put to sleep"), TabAction::Hibernate(tab.id));
    }
    if tab.url.starts_with("https://") || tab.url.starts_with("http://") {
        let label = if core.site_keeps_alive(tab.id) { tr("Разрешить усыплять сайт", "Let this site sleep") } else { tr("Не усыплять этот сайт", "Keep this site awake") };
        item(ui, label, TabAction::ToggleSiteKeepAlive(tab.id));
    }
    ui.separator();
    item(ui, if tab.js_enabled { tr("Выключить JavaScript", "Turn JavaScript off") } else { tr("Включить JavaScript", "Turn JavaScript on") }, TabAction::ToggleJs(tab.id));
    item(ui, if tab.has_audio { tr("Снять отметку звука", "Unmark as playing audio") } else { tr("Отметить как играющую звук", "Mark as playing audio") }, TabAction::ToggleAudio(tab.id));
    ui.separator();
    item(ui, tr("Закрыть вкладку", "Close tab"), TabAction::Close(tab.id));
}

/// A full-width text row with an icon.
fn menu_row(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    height: f32,
    color: Color32,
    palette: &UiPalette,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, palette.small_radius(), palette.surface_hover);
    }
    icons::paint(ui.painter(), icon, egui::pos2(rect.left() + 18.0, rect.center().y), 15.0, color);
    let area = Rect::from_min_max(egui::pos2(rect.left() + 34.0, rect.top()), rect.right_bottom() - Vec2::new(8.0, 0.0));
    let font = egui::FontId::proportional(palette.font_size - 0.5);
    text_line(ui.painter(), area, Align::Min, label, font, color);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, label));
    response
}

/// Memory in use against the budget; opens the task manager.
fn memory_meter(
    ui: &mut Ui,
    script: &dyn ScriptEngine,
    stats: &BrowserMetrics,
    width: f32,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 44.0), Sense::click());
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, palette.small_radius(), palette.surface_hover);
    }
    let inner = rect.shrink2(Vec2::new(9.0, 7.0));
    let text = inner.with_max_y(inner.top() + 18.0);
    let font = egui::FontId::proportional((palette.font_size - 1.5).max(11.0));
    let value = memory_text(script, stats);
    let used = text_line(ui.painter(), text, Align::Max, &value, font.clone(), palette.muted);
    text_line(ui.painter(), text.with_max_x(text.right() - used - 6.0), Align::Min, tr("Память", "Memory"), font, palette.muted);
    if let Some(budget) = script.memory_policy().ram_budget_mib {
        let share = stats.budget_ram_mb / budget.max(1) as f32;
        let track = Rect::from_min_max(egui::pos2(inner.left(), inner.bottom() - 5.0), inner.right_bottom());
        ui.painter().rect_filled(track, CornerRadius::same(2), palette.surface_hover);
        let filled = track.with_max_x(track.left() + track.width() * share.clamp(0.0, 1.0));
        ui.painter().rect_filled(filled, CornerRadius::same(2), budget_color(share, palette));
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, tr!("Память: {value}", "Memory: {value}")));
    let response = response.on_hover_ui(|ui| memory_details(ui, stats));
    if response.clicked() {
        actions.push(TabAction::ToggleTaskManager);
    }
}

pub(crate) fn budget_color(share: f32, palette: &UiPalette) -> Color32 {
    if share > 1.0 {
        palette.danger
    } else if share > 0.8 {
        palette.warning
    } else {
        palette.accent
    }
}

pub(crate) fn memory_text(script: &dyn ScriptEngine, stats: &BrowserMetrics) -> String {
    match script.memory_policy().ram_budget_mib {
        Some(budget) => tr!("{:.0} из {budget} МБ", "{:.0} of {budget} MB", stats.budget_ram_mb),
        None => tr!("{:.0} МБ", "{:.0} MB", stats.process_ram_mb),
    }
}

pub(crate) fn memory_details(ui: &mut Ui, stats: &BrowserMetrics) {
    ui.label(tr!("Всего: {:.1} МБ", "Total: {:.1} MB", stats.process_ram_mb));
    ui.label(tr!("Основной процесс: {:.1} МБ", "Main process: {:.1} MB", stats.main_ram_mb));
    if stats.worker_ram_mb > 0.05 {
        ui.label(tr!("Приватный процесс: {:.1} МБ", "Private process: {:.1} MB", stats.worker_ram_mb));
    }
    ui.label(tr!("Живых страниц: {}, спит: {}", "Live pages: {}, asleep: {}", stats.active_views, stats.hibernated_tabs));
    ui.label(tr("Подробнее: Shift+Esc", "Details: Shift+Esc"));
}

fn render_horizontal_strip(
    ui: &mut Ui,
    core: &BrowserCore,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    egui::Panel::top("wooble_horizontal_tabs")
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(palette.bg_deep).inner_margin(Margin { left: 8, right: 8, top: 6, bottom: 2 }))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let spaces = core.workspaces.iter().filter(|ws| !ws.private).count();
                let width = (36.0 + 64.0 * spaces as f32).min(ui.available_width() * 0.5);
                workspace_segments(ui, core, width, palette, actions);
                if core.is_workspace_private(core.active_workspace)
                    && core.workspaces.iter().any(|w| !w.private)
                    && ui
                        .button(tr("Очистить", "Clear"))
                        .on_hover_text(tr("Закрыть приватное пространство и стереть его cookies и данные", "Close the private workspace and erase its cookies and data"))
                        .clicked()
                {
                    actions.push(TabAction::ClosePrivateWorkspace);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icons::button(ui, Icon::Moon, 30.0, true, false, palette, tr("Усыпить остальные вкладки (Ctrl+Shift+H)", "Put other tabs to sleep (Ctrl+Shift+H)")).clicked() {
                        actions.push(TabAction::HibernateOthers);
                    }
                    if icons::button(ui, Icon::Plus, 30.0, true, false, palette, tr("Новая вкладка (Ctrl+T)", "New tab (Ctrl+T)")).clicked() {
                        actions.push(TabAction::NewTab);
                    }

                    let strip = ui.available_width().max(120.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(strip, 34.0),
                        Layout::left_to_right(Align::Center),
                        |ui| tab_strip(ui, core, strip, Row::Strip, palette, actions),
                    );
                });
            });
        });
}

/// Workspace names above a row of folder tabs, on a frame in the color of the workspace.
fn render_folders(ui: &mut Ui, core: &BrowserCore, palette: &UiPalette, actions: &mut Vec<TabAction>) {
    let frame = palette.folder_frame();
    egui::Panel::top("wooble_folder_tabs")
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(frame.bg_deep).inner_margin(Margin { left: 10, right: 10, top: 2, bottom: 0 }))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(4.0, 6.0);
            ui.horizontal(|ui| {
                let spaces = core.workspaces.iter().filter(|ws| !ws.private).count().max(1);
                let widest = ((ui.available_width() - 180.0) / spaces as f32 - 4.0).max(30.0);
                for ws in core.workspaces.iter().filter(|ws| !ws.private) {
                    let selected = ws.id == core.active_workspace;
                    let font = semibold(ui.ctx(), palette.font_size + 2.0);
                    let color = if selected { frame.fg } else { frame.muted };
                    let text = ui.painter().layout_no_wrap(ws.name.clone(), font.clone(), color).size().x;
                    let (rect, response) = ui.allocate_exact_size(Vec2::new((text + 24.0).min(widest), 32.0), Sense::click());
                    if selected || response.hovered() || response.has_focus() {
                        let fill = if selected { frame.surface_active } else { frame.surface };
                        ui.painter().rect_filled(rect, CornerRadius::same(16), fill);
                    }
                    // One point more than the text, or rounding could cut it.
                    text_line(ui.painter(), rect.shrink2(Vec2::new(11.0, 0.0)), Align::Center, &ws.name, font, color);
                    response.widget_info(|| egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, &ws.name));
                    let response = response.on_hover_text(tr!("{} · вкладок: {}", "{} · tabs: {}", ws.name, core.workspace_tab_count(ws.id)));
                    handle_workspace_button(&response, ws.id, actions);
                }
                let private = core.private_workspace_id();
                let selected = private == Some(core.active_workspace);
                let label = tr("Приватное пространство: без истории и cookies", "Private workspace: no history or cookies");
                let lock = icons::button(ui, Icon::Lock, 32.0, true, selected, &frame, label);
                match private {
                    Some(id) => handle_workspace_button(&lock, id, actions),
                    None if lock.clicked() => actions.push(TabAction::OpenPrivateWorkspace),
                    None => {}
                }
                if selected
                    && core.workspaces.iter().any(|ws| !ws.private)
                    && ui
                        .add(egui::Button::new(RichText::new(tr("Очистить", "Clear")).color(frame.fg)).fill(frame.surface))
                        .on_hover_text(tr("Закрыть приватное пространство и стереть его cookies и данные", "Close the private workspace and erase its cookies and data"))
                        .clicked()
                {
                    actions.push(TabAction::ClosePrivateWorkspace);
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icons::button(ui, Icon::Moon, 32.0, true, false, &frame, tr("Усыпить остальные вкладки (Ctrl+Shift+H)", "Put other tabs to sleep (Ctrl+Shift+H)")).clicked() {
                        actions.push(TabAction::HibernateOthers);
                    }
                });
            });
            ui.horizontal(|ui| {
                let strip = ui.available_width() - 38.0;
                tab_strip(ui, core, strip, Row::Folder, palette, actions);
                if icons::button(ui, Icon::Plus, 34.0, true, false, &frame, tr("Новая вкладка (Ctrl+T)", "New tab (Ctrl+T)")).clicked() {
                    actions.push(TabAction::NewTab);
                }
            });
        });
}

/// The tabs side by side. They shrink to fit before the strip starts to scroll.
fn tab_strip(ui: &mut Ui, core: &BrowserCore, width: f32, place: Row, palette: &UiPalette, actions: &mut Vec<TabAction>) {
    let tabs = workspace_tabs_ordered(core);
    let labelled = tabs.iter().filter(|tab| !tab.pinned).count().max(1) as f32;
    let height = if place == Row::Folder { 38.0 } else { 34.0 };
    let pinned = tabs.iter().filter(|tab| tab.pinned).count() as f32 * (height + 4.0);
    let each = ((width - pinned) / labelled - 4.0).clamp(110.0, 200.0);
    ScrollArea::horizontal().id_salt("wooble_horiz_tabs_scroll").max_width(width).show(ui, |ui| {
        ui.horizontal(|ui| {
            for tab in tabs {
                if !tab.pinned {
                    tab_row(ui, core, tab, Vec2::new(each, height), place, palette, actions);
                    continue;
                }
                let active = core.active_tab_id == Some(tab.id);
                let frame = palette.folder_frame();
                // On the frame a selected tile is light, as an active folder is.
                let (palette, fill) = match place {
                    Row::Folder => (&UiPalette { surface_active: palette.bg, ..frame }, frame.surface),
                    _ => (palette, Color32::TRANSPARENT),
                };
                tile(ui, core, tab, Vec2::splat(height), active, fill, palette, actions);
            }
        });
    });
}

fn workspace_tabs_ordered(core: &BrowserCore) -> Vec<&Tab> {
    let mut tabs: Vec<&Tab> = core
        .tabs
        .iter()
        .filter(|t| t.workspace_id == core.active_workspace)
        .collect();
    tabs.sort_by_key(|t| !t.pinned);
    tabs
}

#[derive(Clone)]
struct CachedTexture {
    source: Arc<[u8]>,
    texture: egui::TextureHandle,
}

/// Texture for `source`, kept in the `name` cache of the `limit` most recently used ones.
fn cached_texture(
    ctx: &egui::Context,
    name: &'static str,
    limit: usize,
    source: &Arc<[u8]>,
    pixels: impl FnOnce() -> egui::ColorImage,
) -> egui::TextureId {
    let id = egui::Id::unique(name);
    let mut cache = ctx.data_mut(|data| {
        std::mem::take(data.get_temp_mut_or_default::<VecDeque<CachedTexture>>(id))
    });
    let cached = cache.iter().position(|entry| Arc::ptr_eq(&entry.source, source));
    let entry = cached.and_then(|index| cache.remove(index)).unwrap_or_else(|| CachedTexture {
        source: Arc::clone(source),
        texture: ctx.load_texture(name, pixels(), egui::TextureOptions::LINEAR),
    });
    let texture = entry.texture.id();
    cache.push_front(entry);
    cache.truncate(limit);
    ctx.data_mut(|data| data.insert_temp(id, cache));
    texture
}

/// The saved picture of a sleeping tab and its size.
pub(crate) fn preview_texture(ctx: &egui::Context, tab: &Tab) -> Option<(egui::TextureId, Vec2)> {
    let preview = tab.preview.as_ref()?;
    let texture = cached_texture(ctx, "Hibernated tab preview", 4, &preview.rgb565, || {
        egui::ColorImage::from_rgba_unmultiplied([preview.width, preview.height], &preview.to_rgba())
    });
    Some((texture, Vec2::new(preview.width as f32, preview.height as f32)))
}

fn render_tab_preview(ui: &mut Ui, tab: &Tab) {
    if let Some(image) = preview_texture(ui.ctx(), tab) {
        ui.image(image);
    }
}

/// Paint the site icon, or a colored letter when the site has none.
pub(crate) fn paint_favicon(ui: &Ui, rect: Rect, tab: &Tab, faded: bool) {
    let alpha = if faded { 130 } else { 255 };
    if let Some(rgba) = &tab.favicon
        && rgba.len() == 16 * 16 * 4
    {
        let texture = cached_texture(ui.ctx(), "Tab favicon", 64, rgba, || {
            egui::ColorImage::from_rgba_unmultiplied([16, 16], rgba)
        });
        let whole = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(texture, rect, whole, Color32::from_white_alpha(alpha));
    } else {
        paint_letter(ui, rect, &tab.host(), &tab.title, alpha);
    }
}

/// A letter tile whose color depends only on the host.
pub(crate) fn paint_letter(ui: &Ui, rect: Rect, host: &str, title: &str, alpha: u8) {
    const COLORS: [Color32; 7] = [
        Color32::from_rgb(0x2f, 0x7f, 0xc0),
        Color32::from_rgb(0x1a, 0x85, 0x78),
        Color32::from_rgb(0xb0, 0x5a, 0x10),
        Color32::from_rgb(0xb8, 0x3a, 0x64),
        Color32::from_rgb(0x74, 0x4c, 0xc4),
        Color32::from_rgb(0xb8, 0x40, 0x2f),
        Color32::from_rgb(0x5b, 0x60, 0x70),
    ];
    let name = host.trim_start_matches("www.");
    let letter = name
        .chars()
        .chain(title.chars())
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "W".to_owned(), |c| c.to_uppercase().to_string());
    let sum = name.bytes().fold(6usize, |sum, byte| sum.wrapping_mul(31).wrapping_add(byte as usize));
    let radius = CornerRadius::same((rect.width() * 0.27) as u8);
    ui.painter().rect_filled(rect, radius, with_alpha(COLORS[sum % COLORS.len()], alpha));
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        semibold(ui.ctx(), rect.width() * 0.62),
        Color32::from_white_alpha(alpha),
    );
}

fn apply_tab_actions(core: &mut BrowserCore, script: &dyn ScriptEngine, actions: Vec<TabAction>) {
    for action in actions {
        match action {
            TabAction::SwitchWorkspace(ws) => core.switch_workspace(ws),
            TabAction::Activate(id) | TabAction::Wake(id) => core.activate_tab(id),
            TabAction::Close(id) => core.close_tab(id),
            TabAction::Hibernate(id) => core.hibernate_tab_on_request(id),
            TabAction::TogglePin(id) => core.toggle_pin(id),
            TabAction::ToggleAudio(id) => core.toggle_audio(id),
            TabAction::ToggleJs(id) => core.toggle_js(id),
            TabAction::ToggleSiteKeepAlive(id) => core.toggle_site_keep_alive(id),
            TabAction::MoveToWorkspace(id, workspace) => core.move_tab_to_workspace(id, workspace),
            TabAction::MoveNextTo(id, target, after) => core.move_tab_next_to(id, target, after),
            TabAction::SetSplit(id) => core.set_split_tab(Some(id)),
            TabAction::NewTab => {
                core.open_tab("wooble://newtab", script);
                core.focus_address_bar_requested = true;
            }
            TabAction::HibernateOthers => {
                core.apply_action(wooble_types::Action::HibernateOthers, script);
            }
            TabAction::OpenPrivateWorkspace => {
                core.open_private_workspace(script);
            }
            TabAction::ClosePrivateWorkspace => {
                core.close_private_workspace();
            }
            TabAction::ToggleTaskManager => {
                core.apply_action(wooble_types::Action::ToggleTaskManager, script);
            }
        }
    }
}

fn handle_workspace_button(response: &egui::Response, workspace: usize, actions: &mut Vec<TabAction>) {
    if let Some(dragged) = response.dnd_release_payload::<DraggedTab>() {
        actions.push(TabAction::MoveToWorkspace(dragged.0, workspace));
    } else if response.clicked() {
        actions.push(TabAction::SwitchWorkspace(workspace));
    }
}

fn handle_tab_drag(response: &egui::Response, id: u64, horizontal: bool, actions: &mut Vec<TabAction>) {
    response.dnd_set_drag_payload(DraggedTab(id));
    if let Some(dragged) = response.dnd_release_payload::<DraggedTab>()
        && dragged.0 != id
        && let Some(pointer) = response.ctx.pointer_interact_pos()
    {
        let center = response.rect.center();
        let after = if horizontal { pointer.x >= center.x } else { pointer.y >= center.y };
        actions.push(TabAction::MoveNextTo(dragged.0, id, after));
    }
}

#[cfg(test)]
mod tests {
    use wooble_types::tr;

    #[test]
    fn sleeping_word_follows_russian_plurals() {
        for (count, word) in [(1, tr("спит", "asleep")), (2, tr("спят", "asleep")), (11, tr("спят", "asleep")), (21, tr("спит", "asleep"))] {
            assert_eq!(super::sleeping_word(count), word);
        }
    }

    #[test]
    fn sidebar_row_opens_its_menu_and_puts_the_tab_to_sleep() {
        use egui::{Event, PointerButton, Pos2, Rect, Shape};
        let script = wooble_lang::WoobleRuntime::default_runtime();
        let mut core = wooble_core::BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        let first = core.open_tab("https://first.test/", &script);
        core.open_tab("https://second.test/", &script);
        let title = core.tab(first).unwrap().title.clone();
        let palette = crate::theme::UiPalette::from_theme(wooble_types::ScriptEngine::theme(&script));
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);

        let frame = |core: &mut wooble_core::BrowserCore, events: Vec<Event>| {
            let stats = core.stats();
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 600.0))),
                focused: true,
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| super::render_tabs(ui, core, &script, &stats, &palette));
            output.textures_delta.clear();
            output
        };
        let find = |output: &egui::FullOutput, label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.job.text == label => {
                    Some(text.pos + text.galley.rect.center().to_vec2())
                }
                _ => None,
            })
        };
        let click = |pos, button| {
            let press = |pressed| Event::PointerButton { pos, button, pressed, modifiers: Default::default() };
            vec![Event::PointerMoved(pos), press(true), press(false)]
        };

        frame(&mut core, vec![]);
        let row = find(&frame(&mut core, vec![]), &title).expect("tab row");
        frame(&mut core, click(row, PointerButton::Secondary));
        frame(&mut core, vec![]);
        let item = find(&frame(&mut core, vec![]), tr("Усыпить", "Put to sleep")).expect("menu item");
        frame(&mut core, click(item, PointerButton::Primary));
        assert!(core.tab(first).unwrap().state.is_hibernated());
    }

    #[test]
    fn folder_tabs_color_each_workspace_and_leave_other_layouts_alone() {
        let script = wooble_lang::WoobleRuntime::default_runtime();
        let theme = wooble_types::ScriptEngine::theme(&script).clone();
        let mut core = wooble_core::BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        let public: Vec<usize> = core.workspaces.iter().filter(|ws| !ws.private).map(|ws| ws.id).collect();
        let mut seen = Vec::new();
        for id in public {
            core.active_workspace = id;
            let accent = super::workspace_theme(&core, &theme).accent;
            assert!(!seen.contains(&accent));
            seen.push(accent);
        }
        assert_eq!(seen[0], theme.accent);
        let strip = wooble_types::ThemeConfig { tabs: wooble_types::TabLayout::Horizontal, ..theme };
        assert_eq!(super::workspace_theme(&core, &strip), strip);
        // A color of its own shows in every layout.
        let own = Some(wooble_types::Color::rgb(1, 2, 3));
        core.workspaces.iter_mut().find(|ws| ws.id == core.active_workspace).unwrap().color = own;
        assert_eq!(Some(super::workspace_theme(&core, &strip).accent), own);
    }

    #[test]
    fn an_autohide_sidebar_opens_at_the_edge_and_closes_past_its_own() {
        let source = "theme \"t\" {\n tabs: vertical(width: 224, autohide: true)\n}\n";
        let script = wooble_lang::WoobleRuntime::compile(source).unwrap();
        let mut core = wooble_core::BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        core.open_tab("https://a.test/", &script);
        let palette = crate::theme::UiPalette::from_theme(wooble_types::ScriptEngine::theme(&script));
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut is_open = |x: f32| {
            let mut free = 0.0;
            for _ in 0..3 {
                let stats = core.stats();
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0))),
                    events: vec![egui::Event::PointerMoved(egui::pos2(x, 300.0))],
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    super::render_tabs(ui, &mut core, &script, &stats, &palette);
                    free = ui.available_width();
                });
                out.textures_delta.clear();
            }
            free < 1100.0
        };
        let opened = [200.0, 20.0, 200.0, 400.0, 200.0].map(&mut is_open);
        assert_eq!(opened, [false, true, true, false, false]);
    }
}
