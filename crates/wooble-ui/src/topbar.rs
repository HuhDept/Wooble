//! Top navigation bar: Back/Forward/Reload, URL bar, Shield popover, Split/Editor toggles, and Memory HUD.

use egui::{
    Align, Color32, Frame, Id, Layout, Margin, Popup, PopupCloseBehavior, RichText, ScrollArea,
    Stroke, TextEdit, Ui, Vec2,
};
use wooble_core::{BrowserCore, BrowserMetrics, NetworkOutcome};
use wooble_types::{ScriptEngine, TopbarStyle};

use crate::theme::{UiPalette, mix, with_alpha};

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
    let v_pad = if compact { 5 } else { 8 };
    let bar_frame = Frame::NONE
        .fill(palette.bg_deep)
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
    let mut run_probe = false;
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

    let resp = egui::Panel::top("wooble_topbar")
        .resizable(false)
        .show_separator_line(false)
        .frame(bar_frame)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;

                // Sidebar toggle button (useful when vertical layout is hidden/toggled).
                if nav_icon_button(
                    ui,
                    "||",
                    true,
                    core.sidebar_visible,
                    palette,
                    "Toggle Sidebar (Ctrl+B)",
                )
                .clicked()
                {
                    toggle_sidebar = true;
                }

                if nav_icon_button(ui, "<", can_back, false, palette, "Back").clicked() {
                    nav_back = true;
                }
                if nav_icon_button(ui, ">", can_forward, false, palette, "Forward").clicked() {
                    nav_forward = true;
                }
                if nav_icon_button(ui, "R", active_id.is_some(), false, palette, "Reload").clicked()
                {
                    nav_reload = true;
                }

                ui.add_space(2.0);

                // Place right-hand utility cluster first via right-to-left layout,
                // then stretch the URL pill across the exact remaining middle width.
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    let status_bar = script.status_bar();
                    // 1. Compact Memory HUD pill (clickable to open Task Manager).
                    if status_bar.memory {
                        let dsl_bytes = script.bytecode_bytes();
                        let active_live = stats.active_tabs + stats.background_tabs;
                        let hud_text = format!(
                            "RAM: {:.1} MB | Active: {} | Sleep: {} | DSL: {} B",
                            stats.process_ram_mb, active_live, stats.hibernated_tabs, dsl_bytes
                        );
                        let hud_resp = ui.add(
                            egui::Button::new(
                                RichText::new(hud_text)
                                    .monospace()
                                    .size((palette.font_size - 2.5).max(10.0))
                                    .color(if core.task_manager_open {
                                        palette.accent
                                    } else {
                                        palette.muted
                                    }),
                            )
                            .fill(if core.task_manager_open {
                                palette.accent_soft
                            } else {
                                palette.surface
                            })
                            .stroke(Stroke::new(
                                1.0,
                                if core.task_manager_open {
                                    palette.accent
                                } else {
                                    palette.border
                                },
                            ))
                            .corner_radius(palette.small_radius()),
                        );
                        if hud_resp.clicked() {
                            toggle_task_manager = true;
                        }

                        hud_resp.on_hover_ui(|ui| {
                            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                                ui.label(
                                    RichText::new("Wooble Memory Telemetry (click for Task Manager)")
                                        .strong(),
                                );
                                ui.separator();
                                ui.monospace(format!("Total RSS:        {:.1} MB", stats.process_ram_mb));
                                ui.monospace(format!("Main process:     {:.1} MB", stats.main_ram_mb));
                                if stats.worker_ram_mb > 0.05 {
                                    ui.monospace(format!(
                                        "Private worker:   {:.1} MB",
                                        stats.worker_ram_mb
                                    ));
                                }
                                if let Some(budget) = script.memory_policy().ram_budget_mib {
                                    ui.monospace(format!("RAM budget:       {budget} MB"));
                                }
                                ui.monospace(format!("Live views:       {}", stats.active_views));
                                ui.monospace(format!("Hibernated tabs:  {}", stats.hibernated_tabs));
                                ui.monospace(format!(
                                    "Est. RAM saved:   ~{:.0} MB",
                                    stats.estimated_ram_saved_mb
                                ));
                                ui.monospace(format!(
                                    "DSL bytecode:     {} bytes ({} rules)",
                                    dsl_bytes,
                                    script.rule_count()
                                ));
                            });
                        });
                    }

                    if status_bar.downloads || core.downloads.has_active() {
                        crate::downloads_ui::render_downloads_button(ui, &mut core.downloads, palette);
                    }

                    // 2. Live `.wbl` Editor toggle button.
                    if pill_toggle_button(
                        ui,
                        "WBL",
                        core.config_editor_open,
                        palette.accent,
                        palette,
                        "Toggle Live .wbl Editor (Ctrl+E)",
                    )
                    .clicked()
                    {
                        toggle_editor = true;
                    }

                    // 3. Split View toggle button.
                    if pill_toggle_button(
                        ui,
                        "Split",
                        core.split_tab_id.is_some(),
                        palette.accent,
                        palette,
                        "Toggle Split View (Alt+S)",
                    )
                    .clicked()
                    {
                        toggle_split = true;
                    }

                    // 4. Network Shield button + live Popover.
                    if status_bar.shield {
                        let blocked = stats.blocked_requests;
                        let shield_label = if blocked > 0 {
                            format!("Shield {blocked}")
                        } else {
                            "Shield".to_string()
                        };
                        let shield_fill = if blocked > 0 {
                            palette.success_soft
                        } else {
                            palette.surface
                        };
                        let shield_stroke = if blocked > 0 {
                            Stroke::new(1.0, with_alpha(palette.success, 170))
                        } else {
                            Stroke::new(1.0, palette.border)
                        };
                        let shield_text_color = if blocked > 0 {
                            palette.success
                        } else {
                            palette.muted
                        };

                        let shield_btn = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(shield_label)
                                        .size((palette.font_size - 1.5).max(11.0))
                                        .strong()
                                        .color(shield_text_color),
                                )
                                .fill(shield_fill)
                                .stroke(shield_stroke)
                                .corner_radius(palette.small_radius()),
                            )
                            .on_hover_text("Wooble Network Shield — inspect blocked trackers & test rules");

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
                                            RichText::new("Wooble Network Shield")
                                                .strong()
                                                .color(palette.fg),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui
                                                .small_button("Clear")
                                                .on_hover_text("Clear recent log")
                                                .clicked()
                                            {
                                                clear_shield_log = true;
                                            }
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        RichText::new("Test Rules")
                                                            .small()
                                                            .strong()
                                                            .color(palette.accent_fg),
                                                    )
                                                    .fill(palette.accent)
                                                    .stroke(Stroke::NONE)
                                                    .corner_radius(palette.small_radius()),
                                                )
                                                .clicked()
                                            {
                                                run_probe = true;
                                            }
                                        });
                                    });

                                    ui.add_space(6.0);
                                    ui.horizontal(|ui| {
                                        stat_chip(
                                            ui,
                                            &format!("Blocked: {}", core.network.blocked_count),
                                            palette.danger,
                                            palette.danger_soft,
                                            palette,
                                        );
                                        stat_chip(
                                            ui,
                                            &format!("Allowed: {}", core.network.allowed_count),
                                            palette.success,
                                            palette.success_soft,
                                            palette,
                                        );
                                        stat_chip(
                                            ui,
                                            &format!("Redirect: {}", core.network.redirected_count),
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
                                            "Filters: built-in (~180 trackers + cosmetic)".to_string()
                                        } else {
                                            format!(
                                                "Filters: {domain_rules} domains · {cosmetic_rules} cosmetic"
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
                                                "Updating…"
                                            } else {
                                                "Update EasyList"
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
                                                    "Download EasyList, EasyPrivacy & Peter Lowe (network + cosmetic rules)",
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
                                                "No requests logged yet. Click \"Test Rules\" to probe your .wbl rules.",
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

                    // 5. Command palette quick-open chip.
                    if pill_toggle_button(
                        ui,
                        "Ctrl+K",
                        core.palette_open,
                        palette.accent,
                        palette,
                        "Open Command Palette (Ctrl+K)",
                    )
                    .clicked()
                    {
                        open_palette = true;
                    }

                    // 6. Flexible URL / Search Bar occupying remaining middle width.
                    if active_url.starts_with("https://") || active_url.starts_with("http://") {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Reader")
                                        .size((palette.font_size - 2.0).max(10.5))
                                        .color(palette.muted),
                                )
                                .fill(palette.surface)
                                .stroke(Stroke::new(1.0, palette.border))
                                .corner_radius(palette.small_radius()),
                            )
                            .on_hover_text("Toggle distraction-free Reader Mode (Alt+R)")
                            .clicked()
                        {
                            toggle_reader = true;
                        }
                    }
                    if let Some((bookmarked, pending)) = core.active_bookmark(false) {
                        let response = ui.add_enabled(!pending, egui::Button::new(
                            if bookmarked.is_some() { "★" } else { "☆" },
                        )).on_hover_text(if bookmarked.is_some() { "Remove bookmark · right-click to edit" } else { "Bookmark this page" });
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
                                ui.label("Folder");
                                ui.text_edit_singleline(&mut draft.folder);
                                ui.label("Tags");
                                ui.text_edit_singleline(&mut draft.tags);
                                if ui.button("Save bookmark").clicked() {
                                    core.edit_active_bookmark(draft);
                                    ui.ctx().data_mut(|data| data.remove::<(String, wooble_core::BookmarkDetails)>(id));
                                    ui.close();
                                } else {
                                    ui.ctx().data_mut(|data| data.insert_temp(id, (active_url.clone(), draft)));
                                }
                            });
                        }
                    }
                    let url_width = ui.available_width().max(140.0);
                    let url_border = if url_focused {
                        Stroke::new(1.5, palette.accent)
                    } else {
                        Stroke::new(1.0, palette.border)
                    };

                    Frame::NONE
                        .fill(palette.surface)
                        .stroke(url_border)
                        .corner_radius(palette.pill_radius())
                        .inner_margin(Margin::symmetric(10, if compact { 3 } else { 5 }))
                        .show(ui, |ui| {
                            ui.set_width((url_width - 22.0).max(110.0));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                if core.is_workspace_private(core.active_workspace) {
                                    stat_chip(
                                        ui,
                                        "PRIVATE",
                                        Color32::from_rgb(0xa7, 0x77, 0xff),
                                        with_alpha(Color32::from_rgb(0xa7, 0x77, 0xff), 36),
                                        palette,
                                    );
                                }
                                let prefix_color = if active_url.starts_with("wooble://blocked/") {
                                    palette.danger
                                } else if active_url.starts_with("https://") {
                                    palette.success
                                } else if active_url.starts_with("http://") {
                                    palette.warning
                                } else {
                                    palette.muted
                                };
                                let prefix = if active_url.starts_with("wooble://blocked/") {
                                    "BLK"
                                } else if active_url.starts_with("https://") {
                                    "TLS"
                                } else if active_url.starts_with("http://") {
                                    "HTTP"
                                } else {
                                    "WEB"
                                };
                                let site_btn = ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(prefix)
                                                .monospace()
                                                .size(10.0)
                                                .strong()
                                                .color(prefix_color),
                                        )
                                        .fill(Color32::TRANSPARENT)
                                        .stroke(Stroke::NONE),
                                    )
                                    .on_hover_text("Site info, JavaScript, Zoom & Keep-Alive");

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
                                                        "Wooble Internal"
                                                    } else {
                                                        &host
                                                    })
                                                    .strong()
                                                    .color(palette.fg),
                                                );
                                                let conn_note = if active_url.starts_with("https://") {
                                                    "Encrypted HTTPS connection"
                                                } else if active_url.starts_with("http://") {
                                                    "Unencrypted HTTP connection"
                                                } else {
                                                    "Built-in browser page"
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
                                                    ui.label(RichText::new("Renderer:").small().color(palette.muted));
                                                    ui.monospace(
                                                        if tab_snapshot.renderer
                                                            == wooble_engine::RendererMode::Gpu
                                                        {
                                                            "Hardware GPU"
                                                        } else {
                                                            "Software (0% GPU idle)"
                                                        },
                                                    );
                                                });
                                                ui.horizontal(|ui| {
                                                    ui.label(RichText::new("Zoom:").small().color(palette.muted));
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
                                                ui.add_space(4.0);
                                                ui.horizontal(|ui| {
                                                    let js_label = if tab_snapshot.js_enabled {
                                                        "JavaScript: ON"
                                                    } else {
                                                        "JavaScript: OFF"
                                                    };
                                                    if ui.button(js_label).clicked() {
                                                        toggle_site_js = true;
                                                    }
                                                    if !is_private_tab {
                                                        let ka_label = if is_keep_alive {
                                                            "Keep-Alive: ON"
                                                        } else {
                                                            "Keep-Alive: OFF"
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
                                    Vec2::new(ui.available_width().max(80.0), 18.0),
                                    TextEdit::singleline(url_buf)
                                        .id(url_input_id)
                                        .frame(Frame::NONE)
                                        .hint_text("Search or enter URL... (Enter to go)"),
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
                                    let open_tabs = core.tabs.iter()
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
                                            if ui.button(format!("Switch to {title}")).on_hover_text(url).clicked() {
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
                                        if ui.button("Open or search").clicked() {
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

    // Crisp bottom hairline under the topbar.
    let rect = resp.response.rect;
    ui.painter().line_segment(
        [rect.left_bottom(), rect.right_bottom()],
        Stroke::new(1.0, palette.border),
    );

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
    if run_probe {
        core.simulate_tracker_probe(script);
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

fn nav_icon_button(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    active: bool,
    palette: &UiPalette,
    tooltip: &str,
) -> egui::Response {
    let text_color = if !enabled {
        with_alpha(palette.muted, 95)
    } else if active {
        palette.accent
    } else {
        palette.fg
    };
    let fill = if active {
        palette.accent_soft
    } else {
        Color32::TRANSPARENT
    };
    let stroke = if active {
        Stroke::new(1.0, with_alpha(palette.accent, 140))
    } else {
        Stroke::new(1.0, mix(palette.border, Color32::TRANSPARENT, 0.5))
    };

    ui.add_enabled(
        enabled,
        egui::Button::new(
            RichText::new(label)
                .monospace()
                .strong()
                .size((palette.font_size - 1.5).max(11.0))
                .color(text_color),
        )
        .min_size(Vec2::new(26.0, 24.0))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(palette.small_radius()),
    )
    .on_hover_text(tooltip)
}

fn pill_toggle_button(
    ui: &mut Ui,
    label: &str,
    active: bool,
    accent: Color32,
    palette: &UiPalette,
    tooltip: &str,
) -> egui::Response {
    let fill = if active {
        with_alpha(accent, 48)
    } else {
        palette.surface
    };
    let stroke = if active {
        Stroke::new(1.0, accent)
    } else {
        Stroke::new(1.0, palette.border)
    };
    let text_color = if active { accent } else { palette.muted };

    ui.add(
        egui::Button::new(
            RichText::new(label)
                .size((palette.font_size - 1.5).max(11.0))
                .strong()
                .color(text_color),
        )
        .fill(fill)
        .stroke(stroke)
        .corner_radius(palette.small_radius()),
    )
    .on_hover_text(tooltip)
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
