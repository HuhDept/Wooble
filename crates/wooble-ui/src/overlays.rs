//! Command Palette modal (`Ctrl+K`), Live `.wbl` Customization Drawer (`Ctrl+E`),
//! fading Toast stack, and Zen / Hidden-Topbar floating escape pill.

use std::path::Path;
use std::time::SystemTime;

use egui::{
    Align, Align2, Area, Color32, Frame, Id, Key, Layout, Margin, Modal, Order, RichText,
    ScrollArea, Stroke, TextEdit, Ui, Vec2,
};
use wooble_core::BrowserCore;
use wooble_types::{Action, LangDiagnostic, ScriptEngine, TopbarStyle, tr};

use crate::presets::PRESETS;
use crate::icons::{self, Icon};
use crate::tabs::paint_favicon;
use crate::theme::{UiPalette, semibold, text_line, with_alpha};

#[derive(Clone)]
enum PaletteItemAction {
    ActivateTab(u64),
    BrowserAction(Action),
    SwapSplit,
    SwitchWorkspace(usize),
    NavigateQuery(String),
    ImportBookmarks,
    ExportBookmarks(&'static str),
    OpenPrivateWorkspace,
    ClosePrivateWorkspace,
    OpenPrivateWindow,
    TrimMemory,
    UpdateFilterLists,
    ImportFromChromium,
    RegisterDefaultBrowser,
}

struct PaletteEntry {
    section: &'static str,
    icon: Icon,
    title: String,
    subtitle: String,
    badge: String,
    action: PaletteItemAction,
}

/// Render the centered `Ctrl+K` Command Palette searching both tabs and commands.
pub fn render_command_palette(
    ctx: &egui::Context,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    palette: &UiPalette,
    query: &mut String,
    selected_idx: &mut usize,
    just_opened: &mut bool,
) {
    if !core.palette_open {
        *just_opened = true;
        return;
    }

    let mut entries = build_palette_entries(core, query);
    let (history, pending) = core.history_matches(query);
    for entry in history {
        if !entries.iter().any(|item| item.subtitle == entry.url) {
            // Before the search row, unless that row comes first.
            let last_is_search = entries.len() > 1 && entries.last().is_some_and(|last| last.section == tr("Поиск", "Search"));
            let at = entries.len() - usize::from(last_is_search);
            entries.insert(at, PaletteEntry {
                section: tr("История и закладки", "History and bookmarks"),
                icon: if entry.bookmarked { Icon::Star } else { Icon::Clock },
                title: entry.title.clone(),
                subtitle: entry.url.clone(),
                badge: String::new(),
                action: PaletteItemAction::NavigateQuery(entry.url.clone()),
            });
        }
    }
    if pending {
        ctx.request_repaint_after(std::time::Duration::from_millis(25));
    }
    if entries.is_empty() {
        *selected_idx = 0;
    } else if *selected_idx >= entries.len() {
        *selected_idx = entries.len() - 1;
    }

    let mut moved = false;
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) && !entries.is_empty() {
        moved = true;
        *selected_idx = (*selected_idx + 1) % entries.len();
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) && !entries.is_empty() {
        moved = true;
        *selected_idx = (*selected_idx + entries.len() - 1) % entries.len();
    }

    let mut chosen: Option<PaletteItemAction> = None;
    let enter_pressed = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));

    let modal_frame = Frame::NONE
        .fill(palette.surface)
        .corner_radius(palette.pill_radius())
        .inner_margin(Margin::same(8));

    let modal_resp = Modal::new(Id::unique("wooble_command_palette"))
        .backdrop_color(Color32::from_black_alpha(135))
        .frame(modal_frame)
        .show(ctx, |ui| {
            ui.set_width(620.0_f32.min(ctx.content_rect().width() - 48.0));
            ui.spacing_mut().item_spacing.y = 0.0;

            Frame::NONE
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    let edit = ui.add_sized(
                        Vec2::new(ui.available_width(), 26.0),
                        TextEdit::singleline(query)
                            .id(Id::unique("wooble_palette_input"))
                            .frame(Frame::NONE)
                            .font(egui::FontId::proportional(palette.font_size + 3.0))
                            .hint_text(tr("Адрес, вкладка или команда", "Address, tab or command")),
                    );
                    if *just_opened {
                        edit.request_focus();
                        *just_opened = false;
                    }
                    if edit.changed() {
                        *selected_idx = 0;
                        ctx.request_repaint();
                    }
                });

            ui.separator();
            ScrollArea::vertical()
                .max_height(440.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let mut section = "";
                    for (idx, entry) in entries.iter().enumerate() {
                        if entry.section != section {
                            section = entry.section;
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.label(RichText::new(section).font(semibold(ui.ctx(), palette.font_size - 1.5)).color(palette.muted));
                            });
                            ui.add_space(4.0);
                        }
                        let response = palette_row(ui, core, entry, idx == *selected_idx, palette);
                        // A resting pointer must not take the selection back from the arrow keys.
                        if response.hovered() && ui.input(|i| i.pointer.is_moving()) {
                            *selected_idx = idx;
                        }
                        if moved && idx == *selected_idx {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            chosen = Some(entry.action.clone());
                        }
                    }
                });
        });

    if enter_pressed && chosen.is_none() && let Some(entry) = entries.get(*selected_idx) {
        chosen = Some(entry.action.clone());
    }

    if let Some(action) = chosen {
        execute_palette_action(core, script, action);
        core.palette_open = false;
        query.clear();
        *selected_idx = 0;
        *just_opened = true;
    } else if modal_resp.should_close() {
        core.palette_open = false;
        query.clear();
        *selected_idx = 0;
        *just_opened = true;
    }
}

fn palette_row(
    ui: &mut Ui,
    core: &BrowserCore,
    entry: &PaletteEntry,
    selected: bool,
    palette: &UiPalette,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), egui::Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if selected {
        ui.painter().rect_filled(rect, palette.small_radius(), palette.surface_active);
    }
    let icon = egui::Rect::from_center_size(egui::pos2(rect.left() + 21.0, rect.center().y), Vec2::splat(17.0));
    let tab = match entry.action {
        PaletteItemAction::ActivateTab(id) => core.tab(id),
        _ => None,
    };
    match tab {
        Some(tab) => paint_favicon(ui, icon, tab, tab.state.is_hibernated()),
        None => icons::paint(ui.painter(), entry.icon, icon.center(), 17.0, palette.muted),
    }
    let mut area = egui::Rect::from_min_max(egui::pos2(rect.left() + 40.0, rect.top()), rect.right_bottom() - Vec2::new(12.0, 0.0));
    let small = egui::FontId::proportional((palette.font_size - 1.5).max(10.5));
    area.max.x -= text_line(ui.painter(), area, Align::Max, &entry.badge, small.clone(), palette.muted) + 12.0;
    let font = egui::FontId::proportional(palette.font_size);
    area.min.x += text_line(ui.painter(), area, Align::Min, &entry.title, font, palette.fg) + 10.0;
    text_line(ui.painter(), area, Align::Min, &entry.subtitle, small, palette.muted);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::accesskit::Role::Button, true, selected, &entry.title)
    });
    response
}

fn build_palette_entries(core: &BrowserCore, query: &str) -> Vec<PaletteEntry> {
    let q = query.trim().to_lowercase();
    let mut items = Vec::new();

    // 1. Open & hibernated tabs across all workspaces; private ones only inside the private workspace
    let in_private = core.is_workspace_private(core.active_workspace);
    for tab in core.tabs.iter().filter(|tab| in_private || !core.is_tab_private(tab.id)) {
        let ws_name = core
            .workspaces
            .get(tab.workspace_id)
            .map(|w| w.name.as_str())
            .unwrap_or("Main");
        let hay = format!("{} {} {}", tab.title, tab.url, ws_name).to_lowercase();
        if q.is_empty() || hay.contains(&q) {
            let badge = if tab.state.is_hibernated() {
                tr!("{ws_name}, спит", "{ws_name}, asleep")
            } else if core.active_tab_id == Some(tab.id) {
                tr!("{ws_name}, открыта", "{ws_name}, open")
            } else {
                ws_name.to_string()
            };
            items.push(PaletteEntry {
                section: tr("Вкладки", "Tabs"),
                icon: Icon::Globe,
                title: tab.title.clone(),
                subtitle: tab.url.clone(),
                badge,
                action: PaletteItemAction::ActivateTab(tab.id),
            });
        }
    }

    // 2. Built-in browser commands
    // Title in both languages, more English words that also find it, shortcut.
    let commands: &[(&'static str, &'static str, &str, &str, Icon, PaletteItemAction)] = &[
        ("Новая вкладка", "New tab", "New Tab Open a fresh tab in current workspace", "Ctrl+T", Icon::Plus, PaletteItemAction::BrowserAction(Action::NewTab)),
        ("Вернуть закрытую вкладку", "Reopen closed tab", "Reopen Closed Tab Restore the most recently closed tab", "Ctrl+Shift+T", Icon::Reload, PaletteItemAction::BrowserAction(Action::ReopenClosedTab)),
        ("История", "History", "Browsing History Search and manage visited pages (zero-RAM wooble://history)", "Ctrl+H", Icon::Clock, PaletteItemAction::BrowserAction(Action::OpenHistory)),
        ("Удалить cookies и данные сайтов…", "Delete cookies and site data…", "Clear Site Data Opens the history page, which has the button", "", Icon::Clock, PaletteItemAction::BrowserAction(Action::OpenHistory)),
        ("Закладки", "Bookmarks", "Bookmarks Manager Manage bookmark folders, tags & Chrome import (wooble://bookmarks)", "Ctrl+Shift+O", Icon::Star, PaletteItemAction::BrowserAction(Action::OpenBookmarks)),
        ("Режим чтения", "Reader mode", "Toggle Reader Mode Clean distraction-free reading view on current article", "Alt+R", Icon::Reader, PaletteItemAction::BrowserAction(Action::ToggleReaderMode)),
        ("Импорт из Chrome, Edge, Brave…", "Import from Chrome, Edge, Brave…", "Import from Chrome / Edge / Brave… Select a Chromium profile folder to import bookmarks & history", "", Icon::Download, PaletteItemAction::ImportFromChromium),
        ("Сделать Wooble браузером по умолчанию", "Make Wooble the default browser", "Set Wooble as Default Browser Register Wooble in Windows (HKCU, no admin) & open Default Apps", "", Icon::Globe, PaletteItemAction::RegisterDefaultBrowser),
        ("Память и вкладки", "Memory and tabs", "Task Manager & Memory Inspect live Servo memory breakdown & manage tabs", "Shift+Esc", Icon::Memory, PaletteItemAction::BrowserAction(Action::ToggleTaskManager)),
        ("Освободить память", "Free memory", "Trigger Servo GC & Trim OS RAM Force SpiderMonkey GC, purge caches & reclaim resident OS pages", "", Icon::Memory, PaletteItemAction::TrimMemory),
        ("Обновить списки блокировки", "Update blocklists", "Update Adblock Lists Download EasyList, EasyPrivacy & Peter Lowe (domain + cosmetic rules)", "", Icon::Shield, PaletteItemAction::UpdateFilterLists),
        ("Усыпить остальные вкладки", "Put other tabs to sleep", "Hibernate Other Tabs Destroy engine views for all background unpinned tabs", "Ctrl+Shift+H", Icon::Moon, PaletteItemAction::BrowserAction(Action::HibernateOthers)),
        ("Усыпить текущую вкладку", "Put this tab to sleep", "Hibernate Current Tab Put current tab to sleep and switch away", "", Icon::Moon, PaletteItemAction::BrowserAction(Action::HibernateCurrent)),
        ("Split View: две вкладки рядом", "Split View: two tabs side by side", "Toggle Split View Show two tabs side-by-side", "Alt+S", Icon::Split, PaletteItemAction::BrowserAction(Action::ToggleSplitView)),
        ("Поменять половины Split View", "Swap the Split View halves", "Swap Split Panes Exchange primary and split tabs", "", Icon::Split, PaletteItemAction::SwapSplit),
        ("Редактор .wbl", ".wbl editor", "Toggle Live .wbl Editor Edit theme, memory policy, rules, and bindings live", "Ctrl+E", Icon::Code, PaletteItemAction::BrowserAction(Action::ToggleConfigEditor)),
        ("Дзен-режим", "Zen mode", "Toggle Zen Mode Hide all chrome for distraction-free reading", "Ctrl+Shift+Z", Icon::Reader, PaletteItemAction::BrowserAction(Action::ToggleZenMode)),
        ("Боковая панель", "Sidebar", "Toggle Sidebar Show or hide vertical tab sidebar", "Ctrl+B", Icon::Sidebar, PaletteItemAction::BrowserAction(Action::ToggleSidebar)),
        ("Закрыть вкладку", "Close tab", "Close Current Tab Close active tab and free its engine view", "Ctrl+W", Icon::Close, PaletteItemAction::BrowserAction(Action::CloseTab)),
        ("Пространство Main", "Main workspace", "Switch Workspace: Main Focus Main workspace tabs", "", Icon::Globe, PaletteItemAction::SwitchWorkspace(0)),
        ("Пространство Dev", "Dev workspace", "Switch Workspace: Dev Focus Dev workspace tabs", "", Icon::Globe, PaletteItemAction::SwitchWorkspace(1)),
        ("Пространство Media", "Media workspace", "Switch Workspace: Media Focus Media workspace tabs", "", Icon::Globe, PaletteItemAction::SwitchWorkspace(2)),
        ("Импорт закладок из файла…", "Import bookmarks from a file…", "Import Bookmarks Open a JSON or Netscape HTML bookmark file", "", Icon::Star, PaletteItemAction::ImportBookmarks),
        ("Открыть приватное пространство", "Open a private workspace", "Open Private Workspace Isolated private workspace inside this window", "", Icon::Lock, PaletteItemAction::OpenPrivateWorkspace),
        ("Закрыть и стереть приватное пространство", "Close and erase the private workspace", "Close & Clear Private Workspace Erase isolated private tabs, cookies, and storage", "", Icon::Lock, PaletteItemAction::ClosePrivateWorkspace),
        ("Новое приватное окно", "New private window", "New Private Window Browse with a temporary profile in a separate window", "", Icon::Lock, PaletteItemAction::OpenPrivateWindow),
        ("Экспорт закладок в JSON", "Export bookmarks to JSON", "Export Bookmarks as JSON Save bookmarks with folders and tags", "", Icon::Star, PaletteItemAction::ExportBookmarks("json")),
        ("Экспорт закладок в HTML", "Export bookmarks to HTML", "Export Bookmarks as HTML Save a Netscape bookmark file", "", Icon::Star, PaletteItemAction::ExportBookmarks("html")),
    ];

    let mut names_command = false;
    for (ru, en, words, badge, icon, act) in commands {
        names_command |= [ru, en, words].iter().any(|name| name.to_lowercase().starts_with(&q));
        let hay = format!("{ru} {en} {words} {badge}").to_lowercase();
        if q.is_empty() || hay.contains(&q) {
            items.push(PaletteEntry {
                section: tr("Команды", "Commands"),
                icon: *icon,
                title: tr(ru, en).to_string(),
                subtitle: String::new(),
                badge: (*badge).to_string(),
                action: act.clone(),
            });
        }
    }

    // 3. Direct URL / search. Enter runs the first row, so a command goes first only when the query
    // starts its name: "cookies" is a search, not "close the private workspace".
    if !q.is_empty() {
        items.insert(if names_command { items.len() } else { 0 }, PaletteEntry {
            section: tr("Поиск", "Search"),
            icon: Icon::Search,
            title: tr!("Открыть или искать «{}»", "Open or search “{}”", query.trim()),
            subtitle: String::new(),
            badge: String::new(),
            action: PaletteItemAction::NavigateQuery(query.trim().to_string()),
        });
    }

    items
}

fn execute_palette_action(
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    action: PaletteItemAction,
) {
    match action {
        PaletteItemAction::ActivateTab(id) => core.activate_tab(id),
        PaletteItemAction::BrowserAction(act) => core.apply_action(act, script),
        PaletteItemAction::SwapSplit => core.swap_split_tabs(),
        PaletteItemAction::SwitchWorkspace(ws) => core.switch_workspace(ws),
        PaletteItemAction::OpenPrivateWorkspace => {
            core.open_private_workspace(script);
        }
        PaletteItemAction::ClosePrivateWorkspace => {
            if !core.close_private_workspace() {
                core.push_toast(tr("Приватное пространство не открыто", "No private workspace is open"));
            }
        }
        PaletteItemAction::OpenPrivateWindow => {
            let result = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe).arg("--private").spawn()
            });
            if let Err(error) = result {
                core.push_toast(tr!("Не удалось открыть приватное окно: {error}", "Could not open a private window: {error}"));
            }
        }
        PaletteItemAction::TrimMemory => {
            let before = core.ram_monitor.process_ram_mb();
            core.trim_memory_now();
            let after = core.ram_monitor.process_ram_mb();
            core.push_toast(tr!(
                "Память освобождена: было {before:.0}, стало {after:.0} МБ",
                "Memory freed: {before:.0} MB before, {after:.0} MB now"
            ));
        }
        PaletteItemAction::UpdateFilterLists => {
            core.start_filter_update();
        }
        PaletteItemAction::ImportFromChromium => {
            if let Some(dir) = rfd::FileDialog::new()
                .set_title(tr("Папка профиля Chrome, Edge или Brave (с файлами Bookmarks и History)", "Chrome, Edge or Brave profile folder (with the Bookmarks and History files)"))
                .pick_folder()
            {
                let label = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Chromium")
                    .to_string();
                core.import_chromium_profile(label, dir, true, true);
            }
        }
        PaletteItemAction::RegisterDefaultBrowser => {
            core.register_as_default_browser();
        }
        PaletteItemAction::ImportBookmarks => {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Bookmark files", &["html", "htm", "json"])
                .pick_file()
            {
                core.transfer_bookmarks(path, true);
            }
        }
        PaletteItemAction::ExportBookmarks(extension) => {
            if let Some(mut path) = rfd::FileDialog::new()
                .add_filter("Bookmark file", &[extension])
                .set_file_name(format!("bookmarks.{extension}"))
                .save_file()
            {
                if path.extension().is_none() {
                    path.set_extension(extension);
                }
                core.transfer_bookmarks(path, false);
            }
        }
        PaletteItemAction::NavigateQuery(q) => {
            if let Some(id) = core.active_tab_id {
                core.navigate_tab(id, &q, script);
            } else {
                core.open_tab(&q, script);
            }
        }
    }
}

/// Render the right-side Live `.wbl` Customization Drawer (`Ctrl+E`).
#[allow(clippy::too_many_arguments)]
pub fn render_config_drawer(
    ui: &mut Ui,
    core: &mut BrowserCore,
    script: &mut dyn ScriptEngine,
    config_path: &Path,
    palette: &UiPalette,
    editor_buf: &mut String,
    diagnostics: &mut Vec<LangDiagnostic>,
    last_file_mtime: &mut Option<SystemTime>,
) {
    if !core.config_editor_open {
        return;
    }

    let mut apply_clicked = false;
    let mut save_clicked = false;
    let mut revert_clicked = false;
    let mut close_clicked = false;
    let mut chosen_preset: Option<(&'static str, &'static str)> = None;

    let drawer_frame = Frame::NONE
        .fill(palette.bg_deep)
        .inner_margin(Margin::same(12));

    let resp = egui::Panel::right("wooble_wbl_drawer")
        .resizable(true)
        .default_size(400.0)
        .min_size(310.0)
        .max_size(680.0)
        .show_separator_line(false)
        .frame(drawer_frame)
        .show(ui, |ui| {
            // Header
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr("Настройки .wbl", ".wbl settings"))
                        .strong()
                        .size(palette.font_size + 1.0)
                        .color(palette.fg),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("x").monospace().color(palette.muted))
                                .frame(false),
                        )
                        .on_hover_text(tr("Закрыть (Ctrl+E)", "Close (Ctrl+E)"))
                        .clicked()
                    {
                        close_clicked = true;
                    }
                });
            });

            ui.add_space(4.0);

            // Live compiler metrics row
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                small_stat(
                    ui,
                    &tr!("Байткод: {} Б", "Bytecode: {} B", script.bytecode_bytes()),
                    palette.accent,
                    palette.accent_soft,
                    palette,
                );
                small_stat(
                    ui,
                    &tr!("Правил: {}", "Rules: {}", script.rule_count()),
                    palette.success,
                    palette.success_soft,
                    palette,
                );
                small_stat(
                    ui,
                    &tr!("Клавиш: {}", "Keys: {}", script.bindings().len()),
                    palette.muted,
                    palette.surface,
                    palette,
                );
            });

            ui.add_space(8.0);
            ui.label(
                RichText::new(tr("Готовые темы", "Ready-made themes"))
                    .monospace()
                    .size(10.0)
                    .strong()
                    .color(palette.muted),
            );
            ui.add_space(4.0);

            // 3 Built-in Preset Buttons
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 5.0);
                for preset in PRESETS {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(preset.name)
                                    .size((palette.font_size - 2.0).max(10.5))
                                    .strong()
                                    .color(palette.fg),
                            )
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.border))
                            .corner_radius(palette.small_radius()),
                        )
                        .on_hover_text(tr(preset.subtitle_ru, preset.subtitle))
                        .clicked()
                    {
                        chosen_preset = Some((preset.name, preset.source));
                    }
                }
            });

            // Instant Diagnostic Error Banner
            if !diagnostics.is_empty() {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(palette.danger_soft)
                    .stroke(Stroke::new(1.0, palette.danger))
                    .corner_radius(palette.small_radius())
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tr!(
                                "Ошибки ({})",
                                "Errors ({})",
                                diagnostics.len()
                            ))
                            .small()
                            .strong()
                            .color(palette.danger),
                        );
                        for diag in diagnostics.iter().take(4) {
                            ui.label(
                                RichText::new(diag.to_string())
                                    .monospace()
                                    .size(10.5)
                                    .color(palette.fg),
                            );
                        }
                    });
            }

            ui.add_space(8.0);

            // Monospace code editor filling available height above footer
            let footer_h = 44.0;
            let editor_h = (ui.available_height() - footer_h).max(120.0);

            Frame::NONE
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(palette.small_radius())
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ScrollArea::both()
                        .id_salt("wooble_wbl_editor_scroll")
                        .max_height(editor_h - 16.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add_sized(
                                Vec2::new(ui.available_width(), (editor_h - 24.0).max(100.0)),
                                TextEdit::multiline(editor_buf)
                                    .code_editor()
                                    .frame(Frame::NONE)
                                    .lock_focus(true),
                            );
                        });
                });

            ui.add_space(8.0);

            // Footer buttons
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new(tr("Применить", "Apply"))
                                .strong()
                                .color(palette.accent_fg),
                        )
                        .fill(palette.accent)
                        .stroke(Stroke::NONE)
                        .corner_radius(palette.small_radius()),
                    )
                    .clicked()
                {
                    apply_clicked = true;
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new(tr("Применить и сохранить", "Apply and save")).color(palette.fg))
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.border))
                            .corner_radius(palette.small_radius()),
                    )
                    .on_hover_text(tr!("Записать в {}", "Write to {}", config_path.display()))
                    .clicked()
                {
                    save_clicked = true;
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new(tr("Вернуть", "Revert")).color(palette.muted))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0, palette.border))
                                .corner_radius(palette.small_radius()),
                        )
                        .clicked()
                    {
                        revert_clicked = true;
                    }
                });
            });
        });

    let r = resp.response.rect;
    ui.painter().line_segment(
        [r.left_top(), r.left_bottom()],
        Stroke::new(1.0, palette.border),
    );

    if close_clicked {
        core.config_editor_open = false;
    }

    if let Some((preset_name, preset_src)) = chosen_preset {
        let applied = wooble_lang::edit::with_theme(editor_buf, preset_src).and_then(|source| {
            *editor_buf = source;
            script.reload(editor_buf)
        });
        match applied {
            Ok(()) => {
                diagnostics.clear();
                core.sync_request_filter(script);
                core.sync_script_context(script, Some(config_path));
                core.enforce_memory_policy(script);
                core.push_toast(tr!("Загружена тема {preset_name}", "Theme {preset_name} loaded"));
            }
            Err(errs) => {
                *diagnostics = errs;
                core.push_toast(tr!("Тема {preset_name} не собралась", "Theme {preset_name} did not compile"));
            }
        }
    }

    if apply_clicked {
        match script.reload(editor_buf) {
            Ok(()) => {
                diagnostics.clear();
                core.sync_request_filter(script);
                core.sync_script_context(script, Some(config_path));
                core.enforce_memory_policy(script);
                core.push_toast(tr!(
                    "Применено. Байткод: {} Б, правил: {}",
                    "Applied. Bytecode: {} B, rules: {}",
                    script.bytecode_bytes(),
                    script.rule_count()
                ));
            }
            Err(errs) => {
                *diagnostics = errs;
                core.push_toast(tr("Сначала исправьте ошибки в .wbl", "Fix the errors in the .wbl first"));
            }
        }
    }

    if save_clicked {
        match script.reload(editor_buf) {
            Ok(()) => {
                diagnostics.clear();
                core.sync_request_filter(script);
                core.sync_script_context(script, Some(config_path));
                core.enforce_memory_policy(script);
                match std::fs::write(config_path, editor_buf.as_bytes()) {
                    Ok(()) => {
                        *last_file_mtime = std::fs::metadata(config_path)
                            .and_then(|m| m.modified())
                            .ok();
                        core.push_toast(tr!("Сохранено и применено: {}", "Saved and applied: {}", config_path.display()));
                    }
                    Err(e) => {
                        core.push_toast(tr!("Применено, но файл не сохранён: {e}", "Applied, but the file was not saved: {e}"));
                    }
                }
            }
            Err(errs) => {
                *diagnostics = errs;
                core.push_toast(tr("Не сохранено: в .wbl есть ошибки", "Not saved: the .wbl has errors"));
            }
        }
    }

    if revert_clicked {
        *editor_buf = script.source().to_string();
        diagnostics.clear();
        core.push_toast(tr("Возвращён действующий .wbl", "Went back to the .wbl in use"));
    }
}

/// Render fading bottom-right toast notifications.
pub fn render_toasts(ctx: &egui::Context, core: &BrowserCore, palette: &UiPalette) {
    if core.toasts.is_empty() {
        return;
    }

    Area::new(Id::unique("wooble_toasts"))
        .order(Order::Foreground)
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -16.0))
        .interactable(false)
        .show(ctx, |ui| {
            ui.with_layout(Layout::bottom_up(Align::Max), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for toast in core.toasts.iter().rev() {
                    let opacity = toast.opacity();
                    let alpha = (opacity * 245.0).round() as u8;
                    let text_alpha = (opacity * 255.0).round() as u8;

                    Frame::NONE
                        .fill(with_alpha(palette.surface, alpha))
                        .stroke(Stroke::new(1.0, with_alpha(palette.accent, alpha)))
                        .corner_radius(palette.small_radius())
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(&toast.message)
                                    .size((palette.font_size - 1.0).max(11.5))
                                    .color(with_alpha(palette.fg, text_alpha)),
                            );
                        });
                }
            });
        });
}

/// Render an unobtrusive floating top-right escape pill when Zen Mode or `topbar: hidden` hides chrome.
pub fn render_chrome_escape_pill(
    ctx: &egui::Context,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    palette: &UiPalette,
) {
    let topbar_hidden = script.theme().topbar == TopbarStyle::Hidden;
    if !core.zen_mode && !topbar_hidden {
        return;
    }

    Area::new(Id::unique("wooble_zen_pill"))
        .order(Order::Foreground)
        .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 12.0))
        .show(ctx, |ui| {
            Frame::NONE
                .fill(with_alpha(palette.surface, 230))
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(palette.pill_radius())
                .inner_margin(Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if core.zen_mode {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr("Выйти из дзен-режима (Ctrl+Shift+Z)", "Exit zen mode (Ctrl+Shift+Z)"))
                                            .small()
                                            .color(palette.accent),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                core.zen_mode = false;
                            }
                        } else if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(tr("Редактор .wbl (Ctrl+E)", ".wbl editor (Ctrl+E)"))
                                        .small()
                                        .color(palette.accent),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            core.config_editor_open = !core.config_editor_open;
                        }
                    });
                });
        });
}

fn small_stat(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, palette: &UiPalette) {
    Frame::NONE
        .fill(bg)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.0).strong().color(fg));
        });
}

#[cfg(test)]
mod tests {
    use wooble_types::tr;

    #[test]
    fn palette_finds_commands_in_russian_and_english() {
        let core = wooble_core::BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        for query in ["Усыпить тек", "hibernate current"] {
            let entries = super::build_palette_entries(&core, query);
            assert_eq!(entries[0].title, tr("Усыпить текущую вкладку", "Put this tab to sleep"));
            assert_eq!(entries.last().unwrap().section, tr("Поиск", "Search"));
        }
    }

    #[test]
    fn enter_searches_for_words_that_commands_only_mention() {
        let core = wooble_core::BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        for query in ["windows", "cookies", "chrome", "storage", "json", "rust", "погода"] {
            assert_eq!(super::build_palette_entries(&core, query)[0].section, tr("Поиск", "Search"), "{query}");
        }
    }

    #[test]
    fn private_tabs_are_listed_only_in_the_private_workspace() {
        let script = wooble_lang::WoobleRuntime::default_runtime();
        let mut core = wooble_core::BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        core.open_tab("https://normal.test/", &script);
        core.open_private_workspace(&script);
        core.open_tab("https://secret.test/", &script);
        let listed = |core: &wooble_core::BrowserCore| {
            super::build_palette_entries(core, "secret").iter().any(|entry| entry.section == tr("Вкладки", "Tabs"))
        };
        assert!(listed(&core));
        core.switch_workspace(0);
        assert!(!listed(&core));
    }
}
