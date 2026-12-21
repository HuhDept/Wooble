//! Dynamic tab navigation supporting both Vertical Sidebar (with optional autohide)
//! and Horizontal Tab Strip directly driven by `ThemeConfig::tabs`.

use std::collections::VecDeque;
use std::sync::Arc;

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Sense, Stroke, Ui,
    Vec2,
};
use wooble_core::{BrowserCore, BrowserMetrics, Tab};
use wooble_types::{ScriptEngine, TabLayout};

use crate::theme::{UiPalette, mix, with_alpha};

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
}

const PRIVATE_ACCENT: Color32 = Color32::from_rgb(0xa7, 0x77, 0xff);

pub(crate) struct DraggedTab(pub u64);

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
    }

    apply_tab_actions(core, script, actions);
}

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
    let pointer_near_left = ui
        .ctx()
        .pointer_hover_pos()
        .is_some_and(|p| p.x <= target_width + 24.0);
    let collapsed = autohide && !pointer_near_left;

    let panel_frame = Frame::NONE
        .fill(palette.bg_deep)
        .inner_margin(Margin::symmetric(if collapsed { 6 } else { 10 }, 10));

    if collapsed {
        let resp = egui::Panel::left("wooble_sidebar_collapsed")
            .resizable(false)
            .exact_size(48.0)
            .show_separator_line(false)
            .frame(panel_frame)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    // Brand dot
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 7.0, palette.accent);
                    ui.add_space(8.0);

                    for ws in &core.workspaces {
                        let selected = ws.id == core.active_workspace;
                        let workspace_button = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(&ws.badge).strong().color(if selected {
                                        palette.accent_fg
                                    } else {
                                        palette.muted
                                    }),
                                )
                                .min_size(Vec2::splat(28.0))
                                .fill(if selected {
                                    palette.accent
                                } else {
                                    palette.surface
                                })
                                .corner_radius(palette.small_radius()),
                            )
                            .on_hover_text(&ws.name);
                        handle_workspace_button(&workspace_button, ws.id, actions);
                        ui.add_space(3.0);
                    }

                    ui.separator();
                    ui.add_space(4.0);

                    for tab in workspace_tabs_ordered(core) {
                        let is_active = core.active_tab_id == Some(tab.id);
                        let is_sleep = tab.state.is_hibernated();
                        let label = if is_sleep { "z" } else { "●" };
                        let color = if is_active {
                            palette.accent
                        } else if is_sleep {
                            with_alpha(palette.muted, 110)
                        } else {
                            palette.fg
                        };
                        let tab_button = ui
                            .add(
                                egui::Button::new(RichText::new(label).color(color))
                                    .sense(Sense::click_and_drag())
                                    .min_size(Vec2::splat(28.0))
                                    .fill(if is_active {
                                        palette.accent_soft
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .corner_radius(palette.small_radius()),
                            )
                            .on_hover_text(&tab.title);
                        handle_tab_drag(&tab_button, tab.id, false, actions);
                        if tab_button.clicked() {
                            actions.push(TabAction::Activate(tab.id));
                        }
                    }

                    ui.add_space(6.0);
                    if ui
                        .add(
                            egui::Button::new(RichText::new("+").strong().color(palette.fg))
                                .min_size(Vec2::splat(28.0))
                                .fill(palette.surface)
                                .corner_radius(palette.small_radius()),
                        )
                        .on_hover_text("New Tab (Ctrl+T)")
                        .clicked()
                    {
                        actions.push(TabAction::NewTab);
                    }
                });
            });

        let r = resp.response.rect;
        ui.painter().line_segment(
            [r.right_top(), r.right_bottom()],
            Stroke::new(1.0, palette.border),
        );
        return;
    }

    let resp = egui::Panel::left("wooble_sidebar")
        .resizable(true)
        .default_size(target_width)
        .min_size(176.0)
        .max_size(360.0)
        .show_separator_line(false)
        .frame(panel_frame)
        .show(ui, |ui| {
            // Brand header
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 5.0, palette.accent);
                ui.label(
                    RichText::new("Wooble")
                        .strong()
                        .size(palette.font_size + 1.0)
                        .color(palette.fg),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    Frame::NONE
                        .fill(palette.surface)
                        .stroke(Stroke::new(1.0, palette.border))
                        .corner_radius(palette.small_radius())
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(&script.theme().name)
                                    .monospace()
                                    .size(10.0)
                                    .color(palette.muted),
                            );
                        });
                });
            });

            ui.add_space(8.0);

            // Workspace switcher pills
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                for ws in &core.workspaces {
                    let selected = ws.id == core.active_workspace;
                    let count = core.workspace_tab_count(ws.id);
                    let accent = if ws.private { PRIVATE_ACCENT } else { palette.accent };
                    let fill = if selected {
                        with_alpha(accent, 42)
                    } else {
                        palette.surface
                    };
                    let stroke = if selected {
                        Stroke::new(1.0, accent)
                    } else if ws.private {
                        Stroke::new(1.0, with_alpha(PRIVATE_ACCENT, 140))
                    } else {
                        Stroke::new(1.0, palette.border)
                    };
                    let fg = if selected || ws.private {
                        accent
                    } else {
                        palette.muted
                    };

                    let workspace_button = ui
                        .add(
                            egui::Button::new(
                                RichText::new(format!("{} {}", ws.name, count))
                                    .size((palette.font_size - 2.0).max(10.5))
                                    .strong()
                                    .color(fg),
                            )
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(palette.pill_radius()),
                        );
                    handle_workspace_button(&workspace_button, ws.id, actions);
                }

                if core.private_workspace_id().is_none() {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("+ Private")
                                    .size((palette.font_size - 2.0).max(10.5))
                                    .strong()
                                    .color(PRIVATE_ACCENT),
                            )
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, with_alpha(PRIVATE_ACCENT, 120)))
                            .corner_radius(palette.pill_radius()),
                        )
                        .on_hover_text("Open an isolated in-window Private Workspace (no history/cookies saved)")
                        .clicked()
                    {
                        actions.push(TabAction::OpenPrivateWorkspace);
                    }
                }
            });

            if core.is_workspace_private(core.active_workspace)
                && core.workspaces.iter().any(|w| !w.private)
            {
                ui.add_space(6.0);
                Frame::NONE
                    .fill(with_alpha(PRIVATE_ACCENT, 28))
                    .stroke(Stroke::new(1.0, with_alpha(PRIVATE_ACCENT, 120)))
                    .corner_radius(palette.small_radius())
                    .inner_margin(Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Isolated Private")
                                    .small()
                                    .strong()
                                    .color(PRIVATE_ACCENT),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if mini_chip_button(
                                    ui,
                                    "Clear",
                                    palette.danger,
                                    palette.danger_soft,
                                    palette,
                                )
                                .on_hover_text("Close private workspace & erase all isolated cookies/storage")
                                .clicked()
                                {
                                    actions.push(TabAction::ClosePrivateWorkspace);
                                }
                            });
                        });
                    });
            }

            ui.add_space(8.0);

            // Footer pinned to bottom, scrollable tab list above it.
            let footer_height = 68.0;
            let list_height = (ui.available_height() - footer_height).max(80.0);

            ScrollArea::vertical()
                .id_salt("wooble_vertical_tabs_scroll")
                .max_height(list_height)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let ordered = workspace_tabs_ordered(core);
                    if ordered.is_empty() {
                        ui.add_space(12.0);
                        ui.label(
                            RichText::new("No tabs in this workspace")
                                .small()
                                .color(palette.muted),
                        );
                    } else {
                        for tab in ordered {
                            render_vertical_tab_card(ui, core, tab, palette, actions);
                            ui.add_space(4.0);
                        }
                    }
                });

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);

            // Bottom quick actions
            ui.horizontal(|ui| {
                let half_w = ((ui.available_width() - 6.0) * 0.5).max(60.0);
                if ui
                    .add_sized(
                        Vec2::new(half_w, 28.0),
                        egui::Button::new(
                            RichText::new("+ New Tab")
                                .size((palette.font_size - 1.5).max(11.0))
                                .strong()
                                .color(palette.accent_fg),
                        )
                        .fill(palette.accent)
                        .stroke(Stroke::NONE)
                        .corner_radius(palette.small_radius()),
                    )
                    .clicked()
                {
                    actions.push(TabAction::NewTab);
                }

                if ui
                    .add_sized(
                        Vec2::new(half_w, 28.0),
                        egui::Button::new(
                            RichText::new("Sleep Others")
                                .size((palette.font_size - 1.5).max(11.0))
                                .color(palette.fg),
                        )
                        .fill(palette.surface)
                        .stroke(Stroke::new(1.0, palette.border))
                        .corner_radius(palette.small_radius()),
                    )
                    .on_hover_text("Hibernate all non-active, unpinned tabs (Ctrl+Shift+H)")
                    .clicked()
                {
                    actions.push(TabAction::HibernateOthers);
                }
            });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Saved ~{:.0} MB ({} sleeping)",
                        stats.estimated_ram_saved_mb, stats.hibernated_tabs
                    ))
                    .monospace()
                    .size(10.5)
                    .color(if stats.hibernated_tabs > 0 {
                        palette.success
                    } else {
                        palette.muted
                    }),
                );
            });
        });

    let r = resp.response.rect;
    ui.painter().line_segment(
        [r.right_top(), r.right_bottom()],
        Stroke::new(1.0, palette.border),
    );
}

fn render_vertical_tab_card(
    ui: &mut Ui,
    core: &BrowserCore,
    tab: &Tab,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let is_active = core.active_tab_id == Some(tab.id);
    let is_split = core.split_tab_id == Some(tab.id);
    let is_sleep = tab.state.is_hibernated();

    let bg = if is_active {
        palette.surface_active
    } else if is_split {
        mix(palette.surface, palette.accent, 0.08)
    } else if is_sleep {
        mix(palette.bg_deep, palette.surface, 0.45)
    } else {
        palette.surface
    };

    let border = if is_active {
        Stroke::new(1.0, with_alpha(palette.accent, 180))
    } else if is_split {
        Stroke::new(1.0, with_alpha(palette.accent, 100))
    } else {
        Stroke::new(1.0, with_alpha(palette.border, 150))
    };

    let frame_resp = Frame::NONE
        .fill(bg)
        .stroke(border)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin {
            left: 10,
            right: 6,
            top: 6,
            bottom: 6,
        })
        .show(ui, |ui| {
            ui.set_width((ui.available_width()).max(120.0));

            // Row 1: Title + Close button
            ui.horizontal(|ui| {
                let title_color = if is_active {
                    palette.fg
                } else if is_sleep {
                    palette.muted
                } else {
                    mix(palette.fg, palette.muted, 0.15)
                };

                let title_text = truncate_str(&tab.title, 22);
                render_tab_favicon(ui, tab);
                let title_resp = ui.add(
                    egui::Label::new(
                        RichText::new(title_text)
                            .strong()
                            .size((palette.font_size - 1.0).max(11.5))
                            .color(title_color),
                    )
                    .sense(Sense::click()),
                );
                if title_resp.clicked() {
                    actions.push(TabAction::Activate(tab.id));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(RichText::new("x").monospace().size(10.5).color(palette.muted))
                                .frame(false)
                                .min_size(Vec2::splat(16.0)),
                        )
                        .on_hover_text("Close tab")
                        .clicked()
                    {
                        actions.push(TabAction::Close(tab.id));
                    }

                    // One-click Sleep / Wake button
                    if is_sleep {
                        if mini_chip_button(ui, "Wake", palette.accent, palette.accent_soft, palette)
                            .on_hover_text("Wake hibernated tab")
                            .clicked()
                        {
                            actions.push(TabAction::Wake(tab.id));
                        }
                    } else if !is_active && !is_split {
                        if mini_chip_button(
                            ui,
                            "Sleep",
                            palette.muted,
                            with_alpha(palette.border, 110),
                            palette,
                        )
                        .on_hover_text("Destroy engine view & hibernate (~42 MB freed)")
                        .clicked()
                        {
                            actions.push(TabAction::Hibernate(tab.id));
                        }
                    }
                });
            });

            // Row 2: Host + status pills (PIN / zzz / JS OFF / AUD / SPLIT)
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let host = tab.host();
                let host_label = truncate_str(&host, 18);
                let host_resp = ui.add(
                    egui::Label::new(
                        RichText::new(host_label)
                            .monospace()
                            .size(10.0)
                            .color(with_alpha(palette.muted, 195)),
                    )
                    .sense(Sense::click()),
                );
                if host_resp.clicked() {
                    actions.push(TabAction::Activate(tab.id));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;

                    if is_sleep {
                        mini_badge(ui, "zzz", palette.muted, with_alpha(palette.border, 120), palette);
                    }
                    if is_split {
                        mini_badge(ui, "SPLIT", palette.accent, palette.accent_soft, palette);
                    }
                    if core.is_workspace_private(tab.workspace_id) {
                        mini_badge(ui, "PRIV", PRIVATE_ACCENT, with_alpha(PRIVATE_ACCENT, 36), palette);
                    }
                    if tab.renderer == wooble_engine::RendererMode::Gpu {
                        mini_badge(ui, "GPU", palette.accent, palette.accent_soft, palette);
                    }
                    if !tab.js_enabled {
                        mini_badge(ui, "JS OFF", palette.warning, palette.warning_soft, palette);
                    }
                    if tab.pinned {
                        mini_badge(ui, "PIN", palette.accent, palette.accent_soft, palette);
                    }

                    let aud_fg = if tab.has_audio {
                        palette.success
                    } else {
                        with_alpha(palette.muted, 120)
                    };
                    let aud_bg = if tab.has_audio {
                        palette.success_soft
                    } else {
                        Color32::TRANSPARENT
                    };
                    if mini_chip_button(ui, "AUD", aud_fg, aud_bg, palette)
                        .on_hover_text(if tab.has_audio {
                            "Audio active (click to mute flag)"
                        } else {
                            "Mark tab as playing audio"
                        })
                        .clicked()
                    {
                        actions.push(TabAction::ToggleAudio(tab.id));
                    }
                });
            });
        })
        .response;

    // Paint sleek 3px vertical accent indicator bar on the left edge for active or split tab.
    if is_active || is_split {
        let r = frame_resp.rect;
        let bar = egui::Rect::from_min_max(
            egui::pos2(r.left() + 1.0, r.top() + 5.0),
            egui::pos2(r.left() + 4.0, r.bottom() - 5.0),
        );
        let bar_color = if is_active {
            palette.accent
        } else {
            with_alpha(palette.accent, 150)
        };
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), bar_color);
    }

    // Whole card click & context menu.
    let card_interact = ui.interact(
        frame_resp.rect,
        ui.scope_id().with(("wooble_tab_card", tab.id)),
        Sense::click_and_drag(),
    );
    handle_tab_drag(&card_interact, tab.id, false, actions);
    if card_interact.clicked() {
        actions.push(TabAction::Activate(tab.id));
    }
    if is_sleep && tab.preview.is_some() {
        card_interact.clone().on_hover_ui(|ui| render_tab_preview(ui, tab));
    }
    card_interact.context_menu(|ui| {
        if ui
            .button(if tab.pinned { "Unpin Tab" } else { "Pin Tab" })
            .clicked()
        {
            actions.push(TabAction::TogglePin(tab.id));
            ui.close();
        }
        if ui
            .button(if tab.js_enabled {
                "Disable JavaScript"
            } else {
                "Enable JavaScript"
            })
            .clicked()
        {
            actions.push(TabAction::ToggleJs(tab.id));
            ui.close();
        }
        if ui
            .button(if tab.has_audio {
                "Clear Audio Flag"
            } else {
                "Mark Audio Playing"
            })
            .clicked()
        {
            actions.push(TabAction::ToggleAudio(tab.id));
            ui.close();
        }
        if (tab.url.starts_with("https://") || tab.url.starts_with("http://"))
            && ui.button(if core.site_keeps_alive(tab.id) {
                "Allow auto-hibernation for this site"
            } else {
                "Keep this site awake"
            }).clicked()
        {
            actions.push(TabAction::ToggleSiteKeepAlive(tab.id));
            ui.close();
        }
        if !is_active && ui.button("Open in Split View").clicked() {
            actions.push(TabAction::SetSplit(tab.id));
            ui.close();
        }
        if is_sleep {
            if ui.button("Wake Tab").clicked() {
                actions.push(TabAction::Wake(tab.id));
                ui.close();
            }
        } else if !is_active && !is_split && ui.button("Hibernate Tab").clicked() {
            actions.push(TabAction::Hibernate(tab.id));
            ui.close();
        }
        ui.separator();
        if ui.button("Close Tab").clicked() {
            actions.push(TabAction::Close(tab.id));
            ui.close();
        }
    });
}

fn render_horizontal_strip(
    ui: &mut Ui,
    core: &BrowserCore,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let strip_frame = Frame::NONE
        .fill(palette.bg)
        .inner_margin(Margin::symmetric(10, 5));

    let resp = egui::Panel::top("wooble_horizontal_tabs")
        .resizable(false)
        .show_separator_line(false)
        .frame(strip_frame)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;

                // Workspace switcher pills on left
                for ws in &core.workspaces {
                    let selected = ws.id == core.active_workspace;
                    let accent = if ws.private { PRIVATE_ACCENT } else { palette.accent };
                    let btn = egui::Button::new(
                        RichText::new(&ws.name)
                            .size((palette.font_size - 2.0).max(10.5))
                            .strong()
                            .color(if selected {
                                palette.accent_fg
                            } else if ws.private {
                                PRIVATE_ACCENT
                            } else {
                                palette.muted
                            }),
                    )
                    .fill(if selected {
                        accent
                    } else {
                        palette.surface
                    })
                    .stroke(Stroke::new(
                        1.0,
                        if ws.private {
                            with_alpha(PRIVATE_ACCENT, 140)
                        } else {
                            palette.border
                        },
                    ))
                    .corner_radius(palette.pill_radius());

                    handle_workspace_button(&ui.add(btn), ws.id, actions);
                }

                if core.private_workspace_id().is_none() {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("+ Private")
                                    .size((palette.font_size - 2.0).max(10.5))
                                    .strong()
                                    .color(PRIVATE_ACCENT),
                            )
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, with_alpha(PRIVATE_ACCENT, 120)))
                            .corner_radius(palette.pill_radius()),
                        )
                        .clicked()
                    {
                        actions.push(TabAction::OpenPrivateWorkspace);
                    }
                } else if core.is_workspace_private(core.active_workspace)
                    && core.workspaces.iter().any(|w| !w.private)
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new("Clear Private")
                                    .size((palette.font_size - 2.0).max(10.5))
                                    .strong()
                                    .color(palette.danger),
                            )
                            .fill(palette.danger_soft)
                            .stroke(Stroke::new(1.0, with_alpha(palette.danger, 140)))
                            .corner_radius(palette.pill_radius()),
                        )
                        .clicked()
                {
                    actions.push(TabAction::ClosePrivateWorkspace);
                }

                ui.separator();

                // Right-side New Tab + Sleep Others
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Sleep Others")
                                    .size((palette.font_size - 2.0).max(10.5))
                                    .color(palette.muted),
                            )
                            .fill(palette.surface)
                            .stroke(Stroke::new(1.0, palette.border))
                            .corner_radius(palette.small_radius()),
                        )
                        .clicked()
                    {
                        actions.push(TabAction::HibernateOthers);
                    }

                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("+")
                                    .strong()
                                    .color(palette.accent_fg),
                            )
                            .min_size(Vec2::new(26.0, 24.0))
                            .fill(palette.accent)
                            .stroke(Stroke::NONE)
                            .corner_radius(palette.small_radius()),
                        )
                        .on_hover_text("New Tab (Ctrl+T)")
                        .clicked()
                    {
                        actions.push(TabAction::NewTab);
                    }

                    // Scrollable tab pills filling center width
                    let strip_w = ui.available_width().max(120.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(strip_w, 28.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ScrollArea::horizontal()
                                .id_salt("wooble_horiz_tabs_scroll")
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        for tab in workspace_tabs_ordered(core) {
                                            render_horizontal_tab_pill(
                                                ui, core, tab, palette, actions,
                                            );
                                        }
                                    });
                                });
                        },
                    );
                });
            });
        });

    let r = resp.response.rect;
    ui.painter().line_segment(
        [r.left_bottom(), r.right_bottom()],
        Stroke::new(1.0, palette.border),
    );
}

fn render_horizontal_tab_pill(
    ui: &mut Ui,
    core: &BrowserCore,
    tab: &Tab,
    palette: &UiPalette,
    actions: &mut Vec<TabAction>,
) {
    let is_active = core.active_tab_id == Some(tab.id);
    let is_split = core.split_tab_id == Some(tab.id);
    let is_sleep = tab.state.is_hibernated();

    let fill = if is_active {
        palette.surface_active
    } else if is_sleep {
        mix(palette.bg, palette.surface, 0.5)
    } else {
        palette.surface
    };
    let stroke = if is_active {
        Stroke::new(1.0, palette.accent)
    } else {
        Stroke::new(1.0, palette.border)
    };

    let pill_resp = Frame::NONE
        .fill(fill)
        .stroke(stroke)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;

                if tab.pinned {
                    mini_badge(ui, "P", palette.accent, palette.accent_soft, palette);
                }

                render_tab_favicon(ui, tab);
                let label_resp = ui.add(
                    egui::Label::new(
                        RichText::new(truncate_str(&tab.title, 18))
                            .size((palette.font_size - 1.5).max(11.0))
                            .strong()
                            .color(if is_active {
                                palette.fg
                            } else {
                                palette.muted
                            }),
                    )
                    .sense(Sense::click_and_drag()),
                );
                handle_tab_drag(&label_resp, tab.id, true, actions);
                if label_resp.clicked() {
                    actions.push(TabAction::Activate(tab.id));
                }
                if is_sleep && tab.preview.is_some() {
                    label_resp.on_hover_ui(|ui| render_tab_preview(ui, tab));
                }

                if !tab.js_enabled {
                    mini_badge(ui, "JS OFF", palette.warning, palette.warning_soft, palette);
                }
                if tab.has_audio {
                    mini_badge(ui, "AUD", palette.success, palette.success_soft, palette);
                }
                if is_sleep {
                    if mini_chip_button(ui, "zzz", palette.accent, palette.accent_soft, palette)
                        .on_hover_text("Click to wake hibernated tab")
                        .clicked()
                    {
                        actions.push(TabAction::Wake(tab.id));
                    }
                } else if !is_active && !is_split {
                    if mini_chip_button(
                        ui,
                        "z",
                        palette.muted,
                        with_alpha(palette.border, 100),
                        palette,
                    )
                    .on_hover_text("Hibernate tab")
                    .clicked()
                    {
                        actions.push(TabAction::Hibernate(tab.id));
                    }
                }

                if ui
                    .add(
                        egui::Button::new(RichText::new("x").monospace().size(10.0).color(palette.muted))
                            .frame(false)
                            .min_size(Vec2::splat(14.0)),
                    )
                    .clicked()
                {
                    actions.push(TabAction::Close(tab.id));
                }
            });
        })
        .response;

    if is_active {
        let r = pill_resp.rect;
        ui.painter().line_segment(
            [
                egui::pos2(r.left() + 6.0, r.bottom() - 1.0),
                egui::pos2(r.right() - 6.0, r.bottom() - 1.0),
            ],
            Stroke::new(2.0, palette.accent),
        );
    }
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
struct HoverPreview {
    rgba: Arc<[u8]>,
    texture: egui::TextureHandle,
}

fn render_tab_preview(ui: &mut Ui, tab: &Tab) {
    let Some(preview) = &tab.preview else { return; };
    let id = egui::Id::unique("wooble_hibernated_tab_hover_preview");
    let cached = ui.ctx().data(|data| data.get_temp::<HoverPreview>(id));
    let texture = if let Some(entry) = cached.filter(|entry| Arc::ptr_eq(&entry.rgba, &preview.rgb565)) {
        entry.texture
    } else {
        let decoded = preview.to_rgba();
        let pixels = egui::ColorImage::from_rgba_unmultiplied(
            [preview.width, preview.height], &decoded,
        );
        let texture = ui.ctx().load_texture("Hibernated tab preview", pixels, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|data| data.insert_temp(id, HoverPreview {
            rgba: Arc::clone(&preview.rgb565),
            texture: texture.clone(),
        }));
        texture
    };
    ui.image((texture.id(), Vec2::new(preview.width as f32, preview.height as f32)));
}

fn render_tab_favicon(ui: &mut Ui, tab: &Tab) {
    let Some(rgba) = &tab.favicon else { return; };
    let id = egui::Id::unique("wooble_favicon_textures");
    let mut cache = ui.ctx().data_mut(|data| {
        std::mem::take(data.get_temp_mut_or_default::<VecDeque<HoverPreview>>(id))
    });
    let cached = cache.iter().position(|entry| Arc::ptr_eq(&entry.rgba, rgba));
    let entry = if let Some(entry) = cached.and_then(|index| cache.remove(index)) {
        entry
    } else {
        let pixels = egui::ColorImage::from_rgba_unmultiplied([16, 16], rgba);
        HoverPreview {
            rgba: Arc::clone(rgba),
            texture: ui.ctx().load_texture("Tab favicon", pixels, egui::TextureOptions::LINEAR),
        }
    };
    ui.image((entry.texture.id(), Vec2::splat(16.0)));
    cache.push_front(entry);
    cache.truncate(32);
    ui.ctx().data_mut(|data| data.insert_temp(id, cache));
}

fn apply_tab_actions(core: &mut BrowserCore, script: &dyn ScriptEngine, actions: Vec<TabAction>) {
    for action in actions {
        match action {
            TabAction::SwitchWorkspace(ws) => core.switch_workspace(ws),
            TabAction::Activate(id) | TabAction::Wake(id) => core.activate_tab(id),
            TabAction::Close(id) => core.close_tab(id),
            TabAction::Hibernate(id) => {
                if core.hibernate_tab(id) {
                    core.push_toast("Tab hibernated — engine view freed (~42 MB)");
                }
            }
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

fn mini_badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, palette: &UiPalette) {
    Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(palette.radius.min(5).max(3)))
        .inner_margin(Margin::symmetric(4, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(9.5).strong().color(fg));
        });
}

fn mini_chip_button(
    ui: &mut Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    palette: &UiPalette,
) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).monospace().size(9.5).strong().color(fg))
            .fill(bg)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(palette.radius.min(5).max(3)))
            .min_size(Vec2::new(16.0, 16.0)),
    )
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let cut: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{cut}...")
    }
}
