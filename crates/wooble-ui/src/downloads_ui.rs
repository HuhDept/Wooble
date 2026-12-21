//! Compact topbar download progress pill & popover for [`wooble_core::downloads::DownloadManager`].

use std::path::PathBuf;
use std::time::Duration;

use egui::{
    Align, Color32, CornerRadius, Frame, Label, Layout, Margin, Popup, PopupCloseBehavior, Pos2,
    Rect, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
};
use wooble_core::downloads::{
    DownloadId, DownloadItem, DownloadManager, DownloadStatus, format_bytes, open_in_file_manager,
};

use crate::theme::{UiPalette, with_alpha};

/// Render the compact Downloads pill button in the topbar along with its interactive popover.
pub fn render_downloads_button(
    ui: &mut Ui,
    downloads: &mut DownloadManager,
    palette: &UiPalette,
) {
    let active = downloads.active_count();
    let total = downloads.items().len();
    let agg_progress = downloads.aggregate_progress();
    let has_completed = downloads
        .items()
        .iter()
        .any(|item| item.status == DownloadStatus::Completed);

    let label = if active > 0 {
        if let Some(frac) = agg_progress {
            let pct = (frac * 100.0).round().clamp(0.0, 100.0) as u32;
            format!("DL {active} · {pct}%")
        } else {
            format!("DL {active}")
        }
    } else if total > 0 {
        format!("DL {total}")
    } else {
        "DL".to_string()
    };

    let (fill, stroke, text_color) = if active > 0 {
        (
            palette.accent_soft,
            Stroke::new(1.0, with_alpha(palette.accent, 185)),
            palette.accent,
        )
    } else if has_completed {
        (
            palette.success_soft,
            Stroke::new(1.0, with_alpha(palette.success, 165)),
            palette.success,
        )
    } else if total > 0 {
        (palette.surface, Stroke::new(1.0, palette.border), palette.fg)
    } else {
        (
            palette.surface,
            Stroke::new(1.0, palette.border),
            palette.muted,
        )
    };

    let hover_tip = if active > 0 {
        format!("Downloads — {active} active transfer(s)")
    } else if total > 0 {
        format!("Downloads — {total} item(s)")
    } else {
        "Downloads".to_string()
    };

    let btn = ui
        .add(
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
        .on_hover_text(hover_tip);

    // Paint a sleek 2.5px rounded progress bar along the bottom edge while downloading.
    if active > 0 {
        paint_button_progress_bar(ui, btn.rect, agg_progress, palette);
        ui.ctx().request_repaint_after(Duration::from_millis(80));
    }

    let mut cancel_id: Option<DownloadId> = None;
    let mut retry_id: Option<DownloadId> = None;
    let mut open_path: Option<PathBuf> = None;
    let mut clear_finished = false;

    Popup::menu(&btn)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(340.0)
        .frame(
            Frame::NONE
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(palette.corner_radius())
                .inner_margin(Margin::same(12)),
        )
        .show(|ui| {
            ui.with_layout(Layout::top_down(Align::Min), |ui| {
                // Header row: title + Folder & Clear buttons.
                let has_finished = downloads.items().iter().any(|item| !item.is_active());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Downloads").strong().color(palette.fg));
                    if total > 0 {
                        ui.label(
                            RichText::new(format!("({total})"))
                                .small()
                                .color(palette.muted),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        if action_button(
                            ui,
                            "Clear",
                            has_finished,
                            palette.muted,
                            palette.surface_hover,
                            palette,
                            "Clear finished downloads",
                        )
                        .clicked()
                        {
                            clear_finished = true;
                        }
                        if action_button(
                            ui,
                            "Folder",
                            true,
                            palette.fg,
                            palette.surface_hover,
                            palette,
                            "Open Downloads folder",
                        )
                        .clicked()
                        {
                            open_path = Some(downloads.downloads_dir().to_path_buf());
                        }
                    });
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);

                if downloads.items().is_empty() {
                    Frame::NONE
                        .fill(palette.bg_deep)
                        .corner_radius(palette.small_radius())
                        .inner_margin(Margin::symmetric(10, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new("No downloads yet.")
                                    .small()
                                    .strong()
                                    .color(palette.muted),
                            );
                            ui.add_space(2.0);
                            let folder_str = downloads.downloads_dir().display().to_string();
                            ui.add(
                                Label::new(
                                    RichText::new(format!("Saves to {folder_str}"))
                                        .monospace()
                                        .size(10.5)
                                        .color(with_alpha(palette.muted, 200)),
                                )
                                .wrap(),
                            );
                        });
                } else {
                    ScrollArea::vertical()
                        .max_height(280.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for item in downloads.items() {
                                render_download_row(
                                    ui,
                                    item,
                                    palette,
                                    &mut cancel_id,
                                    &mut retry_id,
                                    &mut open_path,
                                );
                                ui.add_space(4.0);
                            }
                        });
                }
            });
        });

    if clear_finished {
        downloads.clear_finished();
    }
    if let Some(id) = cancel_id {
        downloads.cancel(id);
    }
    if let Some(id) = retry_id {
        downloads.retry(id);
    }
    if let Some(path) = open_path {
        open_in_file_manager(&path);
    }
}

fn render_download_row(
    ui: &mut Ui,
    item: &DownloadItem,
    palette: &UiPalette,
    cancel_id: &mut Option<DownloadId>,
    retry_id: &mut Option<DownloadId>,
    open_path: &mut Option<PathBuf>,
) {
    let (badge_label, badge_fg, badge_bg) = match &item.status {
        DownloadStatus::Downloading => ("Downloading", palette.accent, palette.accent_soft),
        DownloadStatus::Completed => ("Done", palette.success, palette.success_soft),
        DownloadStatus::Failed(_) => ("Failed", palette.danger, palette.danger_soft),
        DownloadStatus::Cancelled => ("Cancelled", palette.warning, palette.warning_soft),
    };

    Frame::NONE
        .fill(palette.bg_deep)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());

            // Top line: truncated bold filename on left, status badge pinned on right.
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                status_badge(ui, badge_label, badge_fg, badge_bg, palette);
                ui.add_space(4.0);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(&item.filename)
                                .strong()
                                .small()
                                .color(palette.fg),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&item.filename);
                });
            });

            match &item.status {
                DownloadStatus::Downloading => {
                    ui.add_space(5.0);
                    render_item_progress_bar(ui, item.progress(), palette);
                    ui.add_space(5.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if action_button(
                            ui,
                            "Cancel",
                            true,
                            palette.danger,
                            palette.danger_soft,
                            palette,
                            "Cancel download",
                        )
                        .clicked()
                        {
                            *cancel_id = Some(item.id);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let meta = format!(
                                "{} · {}",
                                item.formatted_progress(),
                                item.formatted_speed()
                            );
                            ui.add(
                                Label::new(
                                    RichText::new(meta)
                                        .monospace()
                                        .size(10.5)
                                        .color(palette.muted),
                                )
                                .truncate(),
                            );
                        });
                    });
                }
                DownloadStatus::Completed => {
                    ui.add_space(4.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if action_button(
                            ui,
                            "Show",
                            true,
                            palette.accent,
                            palette.accent_soft,
                            palette,
                            "Reveal file in folder",
                        )
                        .clicked()
                        {
                            *open_path = Some(item.dest_path.clone());
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format_bytes(item.downloaded_bytes))
                                    .monospace()
                                    .size(10.5)
                                    .color(palette.muted),
                            );
                        });
                    });
                }
                DownloadStatus::Failed(reason) => {
                    ui.add_space(4.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if action_button(
                            ui,
                            "Retry",
                            true,
                            palette.accent,
                            palette.accent_soft,
                            palette,
                            "Retry download",
                        )
                        .clicked()
                        {
                            *retry_id = Some(item.id);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                Label::new(
                                    RichText::new(reason)
                                        .size(10.5)
                                        .color(palette.danger),
                                )
                                .truncate(),
                            )
                            .on_hover_text(reason);
                        });
                    });
                }
                DownloadStatus::Cancelled => {
                    ui.add_space(4.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if action_button(
                            ui,
                            "Retry",
                            true,
                            palette.accent,
                            palette.accent_soft,
                            palette,
                            "Retry download",
                        )
                        .clicked()
                        {
                            *retry_id = Some(item.id);
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.label(
                                RichText::new("Transfer cancelled")
                                    .size(10.5)
                                    .color(palette.muted),
                            );
                        });
                    });
                }
            }
        });
}

fn paint_button_progress_bar(
    ui: &Ui,
    btn_rect: Rect,
    progress: Option<f32>,
    palette: &UiPalette,
) {
    let bar_h = 2.5;
    let inset_x = 3.0;
    let track = Rect::from_min_max(
        Pos2::new(btn_rect.min.x + inset_x, btn_rect.max.y - bar_h - 1.0),
        Pos2::new(btn_rect.max.x - inset_x, btn_rect.max.y - 1.0),
    );
    if track.width() <= 2.0 {
        return;
    }

    let radius = CornerRadius::same(2);
    ui.painter()
        .rect_filled(track, radius, with_alpha(palette.accent, 55));

    let fill_rect = if let Some(frac) = progress {
        let fill_w = (track.width() * frac.clamp(0.0, 1.0)).max(2.0);
        Rect::from_min_max(track.min, Pos2::new(track.min.x + fill_w, track.max.y))
    } else {
        let phase = (ui.input(|i| i.time) * 0.9).fract() as f32;
        let seg_w = (track.width() * 0.35).max(8.0).min(track.width());
        let start_x = track.min.x + (track.width() - seg_w) * phase;
        Rect::from_min_max(
            Pos2::new(start_x, track.min.y),
            Pos2::new(start_x + seg_w, track.max.y),
        )
    };

    ui.painter().rect_filled(fill_rect, radius, palette.accent);
}

fn render_item_progress_bar(ui: &mut Ui, progress: Option<f32>, palette: &UiPalette) {
    let width = ui.available_width().max(40.0);
    let (track, _) = ui.allocate_exact_size(Vec2::new(width, 4.0), Sense::hover());
    let radius = CornerRadius::same(2);

    ui.painter()
        .rect_filled(track, radius, with_alpha(palette.border, 140));

    let fill_rect = if let Some(frac) = progress {
        let fill_w = (track.width() * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { 3.0 } else { 0.0 });
        Rect::from_min_max(track.min, Pos2::new(track.min.x + fill_w, track.max.y))
    } else {
        let phase = (ui.input(|i| i.time) * 0.85).fract() as f32;
        let seg_w = (track.width() * 0.3).max(16.0).min(track.width());
        let start_x = track.min.x + (track.width() - seg_w) * phase;
        Rect::from_min_max(
            Pos2::new(start_x, track.min.y),
            Pos2::new(start_x + seg_w, track.max.y),
        )
    };

    if fill_rect.width() > 0.0 {
        ui.painter().rect_filled(fill_rect, radius, palette.accent);
    }
}

fn status_badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, palette: &UiPalette) {
    Frame::NONE
        .fill(bg)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.0).strong().color(fg));
        });
}

fn action_button(
    ui: &mut Ui,
    label: &str,
    enabled: bool,
    fg: Color32,
    bg: Color32,
    palette: &UiPalette,
    tooltip: &str,
) -> egui::Response {
    let text_color = if enabled {
        fg
    } else {
        with_alpha(palette.muted, 110)
    };
    let fill = if enabled {
        bg
    } else {
        with_alpha(palette.surface, 120)
    };
    let stroke = if enabled {
        Stroke::new(1.0, with_alpha(fg, 90))
    } else {
        Stroke::new(1.0, with_alpha(palette.border, 100))
    };

    ui.add_enabled(
        enabled,
        egui::Button::new(RichText::new(label).size(10.5).strong().color(text_color))
            .fill(fill)
            .stroke(stroke)
            .corner_radius(palette.small_radius()),
    )
    .on_hover_text(tooltip)
}
