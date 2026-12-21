//! Command Palette modal (`Ctrl+K`), Live `.wbl` Customization Drawer (`Ctrl+E`),
//! fading Toast stack, and Zen / Hidden-Topbar floating escape pill.

use std::path::Path;
use std::time::SystemTime;

use egui::{
    Align, Align2, Area, Color32, Frame, Id, Key, Layout, Margin, Modal, Order, RichText,
    ScrollArea, Stroke, TextEdit, Ui, Vec2,
};
use wooble_core::BrowserCore;
use wooble_types::{Action, LangDiagnostic, ScriptEngine, TopbarStyle};

use crate::presets::PRESETS;
use crate::theme::{UiPalette, with_alpha};

#[derive(Clone)]
enum PaletteItemAction {
    ActivateTab(u64),
    BrowserAction(Action),
    SwapSplit,
    RunShieldProbe,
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
            entries.insert(entries.len().saturating_sub(1), PaletteEntry {
                title: entry.title.clone(),
                subtitle: entry.url.clone(),
                badge: if entry.bookmarked { "BOOKMARK" } else { "HISTORY" }.into(),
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

    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)) && !entries.is_empty() {
        *selected_idx = (*selected_idx + 1) % entries.len();
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)) && !entries.is_empty() {
        *selected_idx = (*selected_idx + entries.len() - 1) % entries.len();
    }

    let mut chosen: Option<PaletteItemAction> = None;
    let enter_pressed = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter));

    let modal_frame = Frame::NONE
        .fill(palette.surface)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(palette.corner_radius())
        .inner_margin(Margin::same(14));

    let modal_resp = Modal::new(Id::unique("wooble_command_palette"))
        .backdrop_color(Color32::from_black_alpha(135))
        .frame(modal_frame)
        .show(ctx, |ui| {
            ui.set_width(540.0);

            Frame::NONE
                .fill(palette.bg_deep)
                .stroke(Stroke::new(1.2, palette.accent))
                .corner_radius(palette.small_radius())
                .inner_margin(Margin::symmetric(10, 7))
                .show(ui, |ui| {
                    let edit = ui.add_sized(
                        Vec2::new(ui.available_width(), 22.0),
                        TextEdit::singleline(query)
                            .id(Id::unique("wooble_palette_input"))
                            .frame(Frame::NONE)
                            .hint_text("Type a command, switch/wake a tab, or enter a URL..."),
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

            ui.add_space(10.0);

            ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (idx, entry) in entries.iter().enumerate() {
                        let is_selected = idx == *selected_idx;
                        let fill = if is_selected {
                            palette.surface_active
                        } else {
                            Color32::TRANSPARENT
                        };
                        let stroke = if is_selected {
                            Stroke::new(1.0, with_alpha(palette.accent, 170))
                        } else {
                            Stroke::NONE
                        };

                        let row = Frame::NONE
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(palette.small_radius())
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(&entry.title)
                                                .strong()
                                                .color(palette.fg),
                                        );
                                        if !entry.subtitle.is_empty() {
                                            ui.label(
                                                RichText::new(&entry.subtitle)
                                                    .monospace()
                                                    .size(10.5)
                                                    .color(palette.muted),
                                            );
                                        }
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        Frame::NONE
                                            .fill(if is_selected {
                                                palette.accent_soft
                                            } else {
                                                palette.bg_deep
                                            })
                                            .corner_radius(palette.small_radius())
                                            .inner_margin(Margin::symmetric(6, 2))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    RichText::new(&entry.badge)
                                                        .monospace()
                                                        .size(10.0)
                                                        .strong()
                                                        .color(if is_selected {
                                                            palette.accent
                                                        } else {
                                                            palette.muted
                                                        }),
                                                );
                                            });
                                    });
                                });
                            })
                            .response;

                        let click = ui.interact(
                            row.rect,
                            ui.scope_id().with(("palette_row", idx)),
                            egui::Sense::click(),
                        );
                        if click.hovered() {
                            *selected_idx = idx;
                        }
                        if click.clicked() {
                            chosen = Some(entry.action.clone());
                        }
                        ui.add_space(2.0);
                    }
                });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Up/Down Navigate   Enter Run   Esc Close")
                        .monospace()
                        .size(10.5)
                        .color(palette.muted),
                );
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

fn build_palette_entries(core: &BrowserCore, query: &str) -> Vec<PaletteEntry> {
    let q = query.trim().to_lowercase();
    let mut items = Vec::new();

    // 1. Open & hibernated tabs across all workspaces
    for tab in &core.tabs {
        let ws_name = core
            .workspaces
            .get(tab.workspace_id)
            .map(|w| w.name.as_str())
            .unwrap_or("Main");
        let hay = format!("{} {} {}", tab.title, tab.url, ws_name).to_lowercase();
        if q.is_empty() || hay.contains(&q) {
            let badge = if tab.state.is_hibernated() {
                format!("{ws_name} · zzz")
            } else if core.active_tab_id == Some(tab.id) {
                format!("{ws_name} · ACTIVE")
            } else {
                ws_name.to_string()
            };
            items.push(PaletteEntry {
                title: tab.title.clone(),
                subtitle: tab.url.clone(),
                badge,
                action: PaletteItemAction::ActivateTab(tab.id),
            });
        }
    }

    // 2. Built-in browser commands
    let commands: &[(&str, &str, &str, PaletteItemAction)] = &[
        ("New Tab", "Open a fresh tab in current workspace", "Ctrl+T", PaletteItemAction::BrowserAction(Action::NewTab)),
        ("Reopen Closed Tab", "Restore the most recently closed tab", "Ctrl+Shift+T", PaletteItemAction::BrowserAction(Action::ReopenClosedTab)),
        ("Browsing History", "Search and manage visited pages (zero-RAM wooble://history)", "Ctrl+H", PaletteItemAction::BrowserAction(Action::OpenHistory)),
        ("Bookmarks Manager", "Manage bookmark folders, tags & Chrome import (wooble://bookmarks)", "Ctrl+Shift+O", PaletteItemAction::BrowserAction(Action::OpenBookmarks)),
        ("Toggle Reader Mode", "Clean distraction-free reading view on current article", "Alt+R", PaletteItemAction::BrowserAction(Action::ToggleReaderMode)),
        ("Import from Chrome / Edge / Brave…", "Select a Chromium profile folder to import bookmarks & history", "IMPORT", PaletteItemAction::ImportFromChromium),
        ("Set Wooble as Default Browser", "Register Wooble in Windows (HKCU, no admin) & open Default Apps", "WINDOWS", PaletteItemAction::RegisterDefaultBrowser),
        ("Task Manager & Memory", "Inspect live Servo memory breakdown & manage tabs", "Shift+Esc", PaletteItemAction::BrowserAction(Action::ToggleTaskManager)),
        ("Trigger Servo GC & Trim OS RAM", "Force SpiderMonkey GC, purge caches & reclaim resident OS pages", "RAM", PaletteItemAction::TrimMemory),
        ("Update Adblock Lists", "Download EasyList, EasyPrivacy & Peter Lowe (domain + cosmetic rules)", "SHIELD", PaletteItemAction::UpdateFilterLists),
        ("Hibernate Other Tabs", "Destroy engine views for all background unpinned tabs", "Ctrl+Shift+H", PaletteItemAction::BrowserAction(Action::HibernateOthers)),
        ("Hibernate Current Tab", "Put current tab to sleep and switch away", "SLEEP", PaletteItemAction::BrowserAction(Action::HibernateCurrent)),
        ("Toggle Split View", "Show two tabs side-by-side", "Alt+S", PaletteItemAction::BrowserAction(Action::ToggleSplitView)),
        ("Swap Split Panes", "Exchange primary and split tabs", "SPLIT", PaletteItemAction::SwapSplit),
        ("Toggle Live .wbl Editor", "Edit theme, memory policy, rules, and bindings live", "Ctrl+E", PaletteItemAction::BrowserAction(Action::ToggleConfigEditor)),
        ("Run Shield Tracker Probe", "Test .wbl network rules against sample trackers & assets", "SHIELD", PaletteItemAction::RunShieldProbe),
        ("Toggle Zen Mode", "Hide all chrome for distraction-free reading", "Ctrl+Shift+Z", PaletteItemAction::BrowserAction(Action::ToggleZenMode)),
        ("Toggle Sidebar", "Show or hide vertical tab sidebar", "Ctrl+B", PaletteItemAction::BrowserAction(Action::ToggleSidebar)),
        ("Close Current Tab", "Close active tab and free its engine view", "Ctrl+W", PaletteItemAction::BrowserAction(Action::CloseTab)),
        ("Switch Workspace: Main", "Focus Main workspace tabs", "WS 1", PaletteItemAction::SwitchWorkspace(0)),
        ("Switch Workspace: Dev", "Focus Dev workspace tabs", "WS 2", PaletteItemAction::SwitchWorkspace(1)),
        ("Switch Workspace: Media", "Focus Media workspace tabs", "WS 3", PaletteItemAction::SwitchWorkspace(2)),
        ("Import Bookmarks", "Open a JSON or Netscape HTML bookmark file", "BOOKMARK", PaletteItemAction::ImportBookmarks),
        ("Open Private Workspace", "Isolated private workspace inside this window", "PRIVATE", PaletteItemAction::OpenPrivateWorkspace),
        ("Close & Clear Private Workspace", "Erase isolated private tabs, cookies, and storage", "PRIVATE", PaletteItemAction::ClosePrivateWorkspace),
        ("New Private Window", "Browse with a temporary profile in a separate window", "PRIVATE", PaletteItemAction::OpenPrivateWindow),
        ("Export Bookmarks as JSON", "Save bookmarks with folders and tags", "BOOKMARK", PaletteItemAction::ExportBookmarks("json")),
        ("Export Bookmarks as HTML", "Save a Netscape bookmark file", "BOOKMARK", PaletteItemAction::ExportBookmarks("html")),
    ];

    for (title, sub, badge, act) in commands {
        let hay = format!("{title} {sub} {badge}").to_lowercase();
        if q.is_empty() || hay.contains(&q) {
            items.push(PaletteEntry {
                title: (*title).to_string(),
                subtitle: (*sub).to_string(),
                badge: (*badge).to_string(),
                action: act.clone(),
            });
        }
    }

    // 3. Direct URL / search fallback when user typed a query
    if !q.is_empty() {
        items.push(PaletteEntry {
            title: format!("Open / Search \"{query}\""),
            subtitle: "Navigate active tab or run search".to_string(),
            badge: "GO".to_string(),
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
        PaletteItemAction::RunShieldProbe => {
            core.simulate_tracker_probe(script);
        }
        PaletteItemAction::SwitchWorkspace(ws) => core.switch_workspace(ws),
        PaletteItemAction::OpenPrivateWorkspace => {
            core.open_private_workspace(script);
        }
        PaletteItemAction::ClosePrivateWorkspace => {
            if !core.close_private_workspace() {
                core.push_toast("No in-window private workspace is open");
            }
        }
        PaletteItemAction::OpenPrivateWindow => {
            let result = std::env::current_exe().and_then(|exe| {
                std::process::Command::new(exe).arg("--private").spawn()
            });
            if let Err(error) = result {
                core.push_toast(format!("Could not open private window: {error}"));
            }
        }
        PaletteItemAction::TrimMemory => {
            let before = core.ram_monitor.process_ram_mb();
            core.trim_memory_now();
            let after = core.ram_monitor.process_ram_mb();
            core.push_toast(format!(
                "Servo GC triggered & OS RAM trimmed ({before:.1} -> {after:.1} MiB)"
            ));
        }
        PaletteItemAction::UpdateFilterLists => {
            core.start_filter_update();
        }
        PaletteItemAction::ImportFromChromium => {
            if let Some(dir) = rfd::FileDialog::new()
                .set_title("Select Chrome / Edge / Brave Profile Folder (e.g. Default)")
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
                    RichText::new("Live .wbl Script")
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
                        .on_hover_text("Close Drawer (Ctrl+E)")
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
                    &format!("Bytecode: {} B", script.bytecode_bytes()),
                    palette.accent,
                    palette.accent_soft,
                    palette,
                );
                small_stat(
                    ui,
                    &format!("Rules: {}", script.rule_count()),
                    palette.success,
                    palette.success_soft,
                    palette,
                );
                small_stat(
                    ui,
                    &format!("Bindings: {}", script.bindings().len()),
                    palette.muted,
                    palette.surface,
                    palette,
                );
            });

            ui.add_space(8.0);
            ui.label(
                RichText::new("INSTANT PRESETS")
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
                        .on_hover_text(preset.subtitle)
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
                            RichText::new(format!(
                                "Script Diagnostics ({})",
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
                            RichText::new("Apply")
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
                        egui::Button::new(RichText::new("Apply & Save").color(palette.fg))
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.border))
                            .corner_radius(palette.small_radius()),
                    )
                    .on_hover_text(format!("Save to {}", config_path.display()))
                    .clicked()
                {
                    save_clicked = true;
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("Revert").color(palette.muted))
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
        *editor_buf = preset_src.to_string();
        match script.reload(editor_buf) {
            Ok(()) => {
                diagnostics.clear();
                core.sync_request_filter(script);
                core.sync_script_context(script, Some(config_path));
                core.enforce_memory_policy(script);
                core.push_toast(format!("Loaded preset: {preset_name}"));
            }
            Err(errs) => {
                *diagnostics = errs;
                core.push_toast(format!("Preset {preset_name} failed to compile"));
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
                core.push_toast(format!(
                    "Applied .wbl ({} B bytecode, {} rules)",
                    script.bytecode_bytes(),
                    script.rule_count()
                ));
            }
            Err(errs) => {
                *diagnostics = errs;
                core.push_toast("Fix .wbl diagnostics before applying");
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
                        core.push_toast(format!("Saved & applied {}", config_path.display()));
                    }
                    Err(e) => {
                        core.push_toast(format!("Applied in memory (save failed: {e})"));
                    }
                }
            }
            Err(errs) => {
                *diagnostics = errs;
                core.push_toast("Not saved: .wbl script has syntax errors");
            }
        }
    }

    if revert_clicked {
        *editor_buf = script.source().to_string();
        diagnostics.clear();
        core.push_toast("Reverted editor to active .wbl script");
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
                                        RichText::new("Zen Mode · Exit (Ctrl+Shift+Z)")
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
                                    RichText::new("WBL Editor (Ctrl+E)")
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
