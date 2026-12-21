//! Wooble Task Manager & Live Memory Profiler (`Shift+Esc`).

use egui::{Align, Context, Frame, Layout, Margin, ProgressBar, RichText, ScrollArea, Stroke, Vec2};
use wooble_core::{BrowserCore, BrowserMetrics, TabState};
use wooble_types::ScriptEngine;

use crate::theme::{UiPalette, with_alpha};

enum TaskAction {
    Hibernate(u64),
    Activate(u64),
    Close(u64),
    TrimRam,
    HibernateOthers,
    RefreshReport,
}

pub(crate) fn render_task_manager(
    ctx: &Context,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    config_path: &std::path::Path,
    stats: &BrowserMetrics,
    palette: &UiPalette,
) {
    if !core.task_manager_open {
        return;
    }

    let mut open = core.task_manager_open;
    let mut actions = Vec::new();
    let policy = script.memory_policy();
    let report = core.engine.memory_report();

    egui::Window::new("Wooble Task Manager & Memory · Shift+Esc")
        .open(&mut open)
        .default_size([760.0, 480.0])
        .resizable(true)
        .frame(
            Frame::NONE
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(palette.corner_radius())
                .inner_margin(Margin::same(14)),
        )
        .show(ctx, |ui| {
            // Top summary cards & controls
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                metric_pill(
                    ui,
                    &format!("Total RSS: {:.1} MiB", stats.process_ram_mb),
                    palette.accent,
                    palette.accent_soft,
                    palette,
                );
                metric_pill(
                    ui,
                    &format!("Main: {:.1} MiB", stats.main_ram_mb),
                    palette.fg,
                    palette.bg_deep,
                    palette,
                );
                if stats.worker_ram_mb > 0.05 {
                    metric_pill(
                        ui,
                        &format!("Private Worker: {:.1} MiB", stats.worker_ram_mb),
                        egui::Color32::from_rgb(0xa7, 0x77, 0xff),
                        with_alpha(egui::Color32::from_rgb(0xa7, 0x77, 0xff), 32),
                        palette,
                    );
                }
                metric_pill(
                    ui,
                    &format!(
                        "Live: {} · Sleep: {} (~{:.0} MiB saved)",
                        stats.active_tabs + stats.background_tabs,
                        stats.hibernated_tabs,
                        stats.estimated_ram_saved_mb
                    ),
                    palette.success,
                    palette.success_soft,
                    palette,
                );
            });

            if let Some(budget_mib) = policy.ram_budget_mib {
                ui.add_space(6.0);
                let frac = (stats.process_ram_mb / budget_mib.max(1) as f32).clamp(0.0, 1.0);
                let bar_color = if stats.process_ram_mb > budget_mib as f32 {
                    palette.danger
                } else if frac > 0.8 {
                    palette.warning
                } else {
                    palette.accent
                };
                ui.add(
                    ProgressBar::new(frac)
                        .fill(bar_color)
                        .text(format!(
                            "RAM Budget: {:.1} / {} MiB (max_active_tabs: {})",
                            stats.process_ram_mb, budget_mib, policy.max_active_tabs
                        )),
                );
            }

            ui.add_space(8.0);
            let current = (
                policy.ram_budget_mib.unwrap_or(512),
                policy.max_active_tabs,
                (policy.hibernate_after_secs / 60).max(1),
            );
            // Edits live in egui's scratch memory until applied to the `.wbl` file.
            let draft_id = egui::Id::new("wooble_limits_draft");
            let mut draft = ui.data_mut(|d| *d.get_temp_mut_or(draft_id, current));
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Лимиты:").strong().color(palette.fg));
                ui.label("память");
                ui.add(egui::DragValue::new(&mut draft.0).range(256..=16384).speed(16).suffix(" МБ"));
                ui.label("вкладок в памяти");
                ui.add(egui::DragValue::new(&mut draft.1).range(1..=50));
                ui.label("усыплять через");
                ui.add(egui::DragValue::new(&mut draft.2).range(1..=240).suffix(" мин"));
                if ui
                    .add_enabled(draft != current, egui::Button::new("Сохранить"))
                    .on_hover_text("Записывается в wooble.wbl. Лимит памяти JavaScript меняется после перезапуска.")
                    .clicked()
                {
                    let saved = std::fs::read_to_string(config_path).and_then(|source| {
                        std::fs::write(config_path, with_limits(&source, draft.0, draft.1, draft.2))
                    });
                    if saved.is_err() {
                        core.push_toast("Не удалось сохранить лимиты в wooble.wbl");
                    }
                }
            });
            ui.data_mut(|d| d.insert_temp(draft_id, draft));

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("Trigger Servo GC & Trim RAM")
                    .on_hover_text("Force SpiderMonkey GC, clear inactive image/HTTP caches & trim Windows working set")
                    .clicked()
                {
                    actions.push(TaskAction::TrimRam);
                }
                if ui.button("Hibernate Background Tabs").clicked() {
                    actions.push(TaskAction::HibernateOthers);
                }
                if ui.button("Refresh Servo Breakdown").clicked() {
                    actions.push(TaskAction::RefreshReport);
                }
            });

            // Real Servo subsystem memory breakdown (when Servo is active)
            if let Some(ref rep) = report {
                ui.add_space(8.0);
                Frame::NONE
                    .fill(palette.bg_deep)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.small_radius())
                    .inner_margin(Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Servo Subsystem Breakdown (live memory profiler)")
                                .strong()
                                .small()
                                .color(palette.fg),
                        );
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            metric_pill(
                                ui,
                                &format!("JS / SpiderMonkey: {}", fmt_bytes(rep.js_bytes)),
                                palette.warning,
                                palette.warning_soft,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &format!("WebRender: {}", fmt_bytes(rep.webrender_bytes)),
                                palette.accent,
                                palette.accent_soft,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &format!("Images: {}", fmt_bytes(rep.image_cache_bytes)),
                                palette.fg,
                                palette.surface,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &format!("HTTP Cache: {}", fmt_bytes(rep.http_cache_bytes)),
                                palette.fg,
                                palette.surface,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &format!("DOM/Layout: {}", fmt_bytes(rep.dom_layout_bytes)),
                                palette.fg,
                                palette.surface,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &format!("Explicit Total: {}", fmt_bytes(rep.total_explicit_bytes)),
                                palette.success,
                                palette.success_soft,
                                palette,
                            );
                        });
                        if !rep.top_entries.is_empty() {
                            ui.add_space(4.0);
                            egui::CollapsingHeader::new(
                                RichText::new("Top Engine Allocations")
                                    .small()
                                    .color(palette.muted),
                            )
                            .show(ui, |ui| {
                                for (path, bytes) in rep.top_entries.iter().take(8) {
                                    ui.monospace(format!("{:>9}  {path}", fmt_bytes(*bytes)));
                                }
                            });
                        }
                    });
            }

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(RichText::new("Open Tabs").strong().color(palette.fg));
            ui.add_space(4.0);

            ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                for tab in &core.tabs {
                    let is_active = core.active_tab_id == Some(tab.id);
                    let is_split = core.split_tab_id == Some(tab.id);
                    let is_private = core.is_tab_private(tab.id);
                    let (state_text, state_fg, state_bg) = match tab.state {
                        TabState::Active => ("ACTIVE", palette.success, palette.success_soft),
                        TabState::Background if is_split => {
                            ("SPLIT", palette.accent, palette.accent_soft)
                        }
                        TabState::Background => ("BG", palette.warning, palette.warning_soft),
                        TabState::Hibernated { .. } => {
                            ("SLEEP", palette.muted, palette.surface)
                        }
                    };
                    let ws_name = core
                        .workspaces
                        .iter()
                        .find(|w| w.id == tab.workspace_id)
                        .map_or("?", |w| w.name.as_str());

                    Frame::NONE
                        .fill(palette.bg_deep)
                        .corner_radius(palette.small_radius())
                        .inner_margin(Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                metric_pill(ui, state_text, state_fg, state_bg, palette);
                                ui.label(
                                    RichText::new(format!("[{ws_name}]"))
                                        .monospace()
                                        .small()
                                        .color(palette.muted),
                                );
                                let mut flags = String::new();
                                if tab.has_audio {
                                    flags.push_str(" [AUDIO]");
                                }
                                if tab.pinned {
                                    flags.push_str(" [PIN]");
                                }
                                if tab.form_dirty {
                                    flags.push_str(" [FORM]");
                                }
                                if is_private {
                                    flags.push_str(" [PRIV]");
                                }
                                if tab.renderer == wooble_engine::RendererMode::Gpu {
                                    flags.push_str(" [GPU]");
                                }
                                ui.label(
                                    RichText::new(format!("{}{flags}", tab.title))
                                        .small()
                                        .strong()
                                        .color(palette.fg),
                                )
                                .on_hover_text(&tab.url);

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("Close").clicked() {
                                        actions.push(TaskAction::Close(tab.id));
                                    }
                                    if tab.state.is_hibernated() {
                                        if ui.small_button("Wake").clicked() {
                                            actions.push(TaskAction::Activate(tab.id));
                                        }
                                    } else if !is_active
                                        && !is_split
                                        && ui.small_button("Sleep").clicked()
                                    {
                                        actions.push(TaskAction::Hibernate(tab.id));
                                    }
                                    if !is_active && ui.small_button("Focus").clicked() {
                                        actions.push(TaskAction::Activate(tab.id));
                                    }
                                    ui.label(
                                        RichText::new(if tab.state.is_hibernated() {
                                            format!("{:.0} KB", tab.estimated_ram_mb * 1024.0)
                                        } else {
                                            format!("idle {}s", tab.idle_secs())
                                        })
                                        .monospace()
                                        .size(10.5)
                                        .color(palette.muted),
                                    );
                                });
                            });
                        });
                    ui.add_space(3.0);
                }
            });
        });

    core.task_manager_open = open;

    for action in actions {
        match action {
            TaskAction::Hibernate(id) => {
                if core.hibernate_tab(id) {
                    core.ram_monitor.trim_if_cooled_down(false);
                }
            }
            TaskAction::Activate(id) => core.activate_tab(id),
            TaskAction::Close(id) => core.close_tab(id),
            TaskAction::TrimRam => {
                let before = core.ram_monitor.process_ram_mb();
                core.trim_memory_now();
                let after = core.ram_monitor.process_ram_mb();
                core.push_toast(format!(
                    "Servo GC triggered & OS RAM trimmed ({before:.1} -> {after:.1} MiB)"
                ));
            }
            TaskAction::HibernateOthers => {
                let count = core.hibernate_others();
                core.push_toast(format!("Hibernated {count} tab(s)"));
            }
            TaskAction::RefreshReport => {
                core.engine.request_memory_report();
                core.ram_monitor.refresh_now();
            }
        }
    }
}

fn metric_pill(
    ui: &mut egui::Ui,
    text: &str,
    fg: egui::Color32,
    bg: egui::Color32,
    palette: &UiPalette,
) {
    Frame::NONE
        .fill(bg)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(7, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.5).strong().color(fg));
        });
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Rewrite the memory limits in `.wbl` source, keeping every other line.
/// The first `on tab.idle(..)` hook follows the sleep time, or it would still fire at its own.
fn with_limits(source: &str, ram_mb: u64, tabs: usize, sleep_min: u64) -> String {
    let settings = [
        ("ram_budget:", format!("ram_budget: {ram_mb}mb")),
        ("max_active_tabs:", format!("max_active_tabs: {tabs}")),
        ("hibernate_after:", format!("hibernate_after: {sleep_min}m")),
    ];
    let mut found = [false; 3];
    let mut hook_done = false;
    let mut lines: Vec<String> = source.lines().map(str::to_owned).collect();
    for line in &mut lines {
        let trimmed = line.trim_start();
        let indent = &line[..line.len() - trimmed.len()];
        if let Some(i) = settings.iter().position(|(key, _)| trimmed.starts_with(key)) {
            found[i] = true;
            *line = format!("{indent}{}", settings[i].1);
        } else if !hook_done
            && let Some(rest) = trimmed.strip_prefix("on tab.idle(")
            && let Some((_, tail)) = rest.split_once(')')
        {
            hook_done = true;
            *line = format!("{indent}on tab.idle({sleep_min}m){tail}");
        }
    }
    let missing: Vec<String> = settings
        .iter()
        .zip(found)
        .filter(|(_, found)| !found)
        .map(|((_, text), _)| format!("    {text}"))
        .collect();
    if !missing.is_empty() {
        match lines.iter().position(|line| line.trim_start().starts_with("memory {")) {
            Some(at) => drop(lines.splice(at + 1..at + 1, missing)),
            None => {
                lines.push("memory {".into());
                lines.extend(missing);
                lines.push("}".into());
            }
        }
    }
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    #[test]
    fn limits_replace_existing_values_and_add_missing_ones() {
        let source = "memory {\n    ram_budget: 512mb\n}\non tab.idle(3m) where !tab.audio {\n}\n";
        assert_eq!(
            super::with_limits(source, 1024, 8, 10),
            "memory {\n    max_active_tabs: 8\n    hibernate_after: 10m\n    ram_budget: 1024mb\n}\non tab.idle(10m) where !tab.audio {\n}\n"
        );
        assert!(super::with_limits("", 256, 1, 1).starts_with("memory {\n"));
    }
}
