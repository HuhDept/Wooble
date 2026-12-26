//! Wooble Task Manager & Live Memory Profiler (`Shift+Esc`).

use egui::{
    Align, Color32, Context, CornerRadius, Frame, Layout, Margin, Rect, RichText, ScrollArea, Sense,
    Stroke, Ui, Vec2,
};
use wooble_core::{BrowserCore, BrowserMetrics, TabState};
use wooble_types::{ScriptEngine, tr};

use crate::icons::{self, Icon};
use crate::settings::{Config, SettingsState, limit_fields, limits_of};
use crate::tabs::{budget_color, memory_text};
use crate::theme::{UiPalette, semibold, text_line};

enum TaskAction {
    Hibernate(u64),
    Activate(u64),
    Close(u64),
    TrimRam,
    HibernateOthers,
    RefreshReport,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_task_manager(
    ctx: &Context,
    core: &mut BrowserCore,
    script: &mut dyn ScriptEngine,
    settings: &mut SettingsState,
    config: &mut Config<'_>,
    stats: &BrowserMetrics,
    palette: &UiPalette,
) {
    if !core.task_manager_open {
        return;
    }

    let mut open = core.task_manager_open;
    let mut actions = Vec::new();
    let policy = script.memory_policy().clone();
    let report = core.engine.memory_report();
    let mut save_limits: Option<(wooble_lang::edit::Limits, wooble_lang::edit::Limits)> = None;

    egui::Window::new(tr("Память и вкладки", "Memory and tabs"))
        .open(&mut open)
        .default_size([860.0, 560.0])
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center())
        .collapsible(false)
        .resizable(true)
        .frame(
            Frame::NONE
                .fill(palette.surface)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(palette.corner_radius())
                .inner_margin(Margin::same(14)),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                let share = policy.ram_budget_mib.map_or(0.0, |budget| stats.budget_ram_mb / budget.max(1) as f32);
                let color = if share > 0.8 { budget_color(share, palette) } else { palette.fg };
                ui.label(RichText::new(memory_text(script, stats)).font(semibold(ui.ctx(), 24.0)).color(color));
                if stats.hibernated_tabs > 0 {
                    ui.label(
                        RichText::new(tr!("Спит вкладок: {}", "Tabs asleep: {}", stats.hibernated_tabs)).color(palette.muted),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button(tr("Усыпить остальные", "Put others to sleep")).clicked() {
                        actions.push(TaskAction::HibernateOthers);
                    }
                    if ui
                        .button(tr("Освободить память", "Free memory"))
                        .on_hover_text(tr("Сборка мусора JavaScript и очистка неактивных кэшей картинок и сети", "Collects JavaScript garbage and clears idle image and network caches"))
                        .clicked()
                    {
                        actions.push(TaskAction::TrimRam);
                    }
                    if ui.button(tr("Обновить", "Refresh")).on_hover_text(tr("Измерить страницы заново", "Measure the pages again")).clicked() {
                        actions.push(TaskAction::RefreshReport);
                    }
                });
            });
            ui.add_space(10.0);
            let pages = report.as_ref().map_or(&[][..], |report| &report.page_bytes);
            memory_map(ui, core, stats, policy.ram_budget_mib, pages, palette, &mut actions);

            ui.add_space(8.0);
            let current = limits_of(&policy);
            // Edits live in egui's scratch memory until applied, and re-sync when external edits change `current`.
            let draft_id = egui::Id::unique("wooble_limits_draft");
            let (mut draft, last_current) = ui
                .data_mut(|d| *d.get_temp_mut_or(draft_id, (current, current)));
            if last_current != current {
                draft = current;
            }
            let row = Vec2::new(ui.available_width(), 28.0);
            ui.allocate_ui_with_layout(row, Layout::left_to_right(Align::Center), |ui| {
                ui.label(RichText::new(tr("Лимиты:", "Limits:")).strong().color(palette.fg));
                limit_fields(ui, &mut draft);
                if ui
                    .add_enabled(draft != current, egui::Button::new(tr("Сохранить", "Save")))
                    .on_hover_text(tr("Записывается в wooble.wbl. Лимит памяти JavaScript меняется после перезапуска.", "Saved to wooble.wbl. The JavaScript memory limit changes after a restart."))
                    .clicked()
                {
                    save_limits = Some((current, draft));
                }
            });
            ui.data_mut(|d| d.insert_temp(draft_id, (draft, current)));

            // Real Servo subsystem memory breakdown (when Servo is active)
            if let Some(ref rep) = report {
                ui.add_space(6.0);
                egui::CollapsingHeader::new(tr("Из чего складывается память движка", "What the engine memory consists of"))
                    .id_salt("wooble_servo_breakdown")
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            metric_pill(
                                ui,
                                &format!("JavaScript: {}", fmt_bytes(rep.js_bytes)),
                                palette.warning,
                                palette.warning_soft,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &tr!("Отрисовка: {}", "Rendering: {}", fmt_bytes(rep.webrender_bytes)),
                                palette.accent,
                                palette.accent_soft,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &tr!("Картинки: {}", "Images: {}", fmt_bytes(rep.image_cache_bytes)),
                                palette.fg,
                                palette.surface,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &tr!("Сетевой кэш: {}", "Network cache: {}", fmt_bytes(rep.http_cache_bytes)),
                                palette.fg,
                                palette.surface,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &tr!("DOM и вёрстка: {}", "DOM and layout: {}", fmt_bytes(rep.dom_layout_bytes)),
                                palette.fg,
                                palette.surface,
                                palette,
                            );
                            metric_pill(
                                ui,
                                &tr!("Всего учтено: {}", "Total accounted: {}", fmt_bytes(rep.total_explicit_bytes)),
                                palette.success,
                                palette.success_soft,
                                palette,
                            );
                        });
                        if !rep.top_entries.is_empty() {
                            ui.add_space(4.0);
                            egui::CollapsingHeader::new(
                                RichText::new(tr("Крупнейшие блоки", "Largest blocks"))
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

            egui::CollapsingHeader::new(tr!("Все вкладки ({})", "All tabs ({})", core.tabs.len()))
                .id_salt("wooble_all_tabs")
                .default_open(true)
                .show(ui, |ui| {
            ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                for tab in &core.tabs {
                    let is_active = core.active_tab_id == Some(tab.id);
                    let is_split = core.split_tab_id == Some(tab.id);
                    let is_private = core.is_tab_private(tab.id);
                    let (state_text, state_fg, state_bg) = match tab.state {
                        TabState::Active => (tr("открыта", "open"), palette.success, palette.success_soft),
                        TabState::Background if is_split => {
                            ("Split", palette.accent, palette.accent_soft)
                        }
                        TabState::Background => (tr("в фоне", "background"), palette.warning, palette.warning_soft),
                        TabState::Hibernated { .. } => {
                            (tr("спит", "asleep"), palette.muted, palette.surface)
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
                                    RichText::new(format!("{ws_name}"))
                                        .monospace()
                                        .small()
                                        .color(palette.muted),
                                );
                                let mut notes = Vec::new();
                                if !is_active {
                                    notes.push(tr!("без дела {} мин", "idle for {} min", tab.idle_secs() / 60));
                                }
                                for (set, note) in [
                                    (tab.has_audio, tr("звук", "audio")),
                                    (tab.pinned, tr("закреплена", "pinned")),
                                    (tab.form_dirty, tr("заполнена форма", "form filled in")),
                                    (is_private, tr("приватная", "private")),
                                    (tab.renderer == wooble_engine::RendererMode::Gpu, "GPU"),
                                ] {
                                    if set {
                                        notes.push(note.to_owned());
                                    }
                                }

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button(tr("Закрыть", "Close")).clicked() {
                                        actions.push(TaskAction::Close(tab.id));
                                    }
                                    if tab.state.is_hibernated() {
                                        if ui.small_button(tr("Разбудить", "Wake")).clicked() {
                                            actions.push(TaskAction::Activate(tab.id));
                                        }
                                    } else if !is_active
                                        && !is_split
                                        && ui.small_button(tr("Усыпить", "Put to sleep")).clicked()
                                    {
                                        actions.push(TaskAction::Hibernate(tab.id));
                                    }
                                    if !is_active && ui.small_button(tr("Открыть", "Open")).clicked() {
                                        actions.push(TaskAction::Activate(tab.id));
                                    }
                                    ui.label(
                                        RichText::new(notes.join(" · "))
                                            .small()
                                            .color(palette.muted),
                                    );
                                    // The title comes last and is cut to the space that is left.
                                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                        let title = RichText::new(&tab.title)
                                            .small()
                                            .strong()
                                            .color(palette.fg);
                                        ui.add(egui::Label::new(title).truncate())
                                            .on_hover_text(&tab.url);
                                    });
                                });
                            });
                        });
                    ui.add_space(3.0);
                }
            });
                });
        });

    core.task_manager_open = open;

    if let Some((before, after)) = save_limits {
        if *config.text != script.source() {
            core.push_toast(tr(
                "В редакторе .wbl есть несохранённые изменения — сначала примените или верните их",
                "The .wbl editor has unsaved changes — apply or revert them first",
            ));
        } else {
            let edited = wooble_lang::edit::with_limits(config.text, before, after);
            if !settings.commit(core, script, config, edited) {
                core.push_toast(tr(
                    "Сначала исправьте ошибки в wooble.wbl",
                    "Fix the errors in wooble.wbl first",
                ));
            }
        }
    }

    for action in actions {
        match action {
            TaskAction::Hibernate(id) => {
                core.hibernate_tab_on_request(id);
                core.engine.request_memory_report();
            }
            TaskAction::Activate(id) => core.activate_tab(id),
            TaskAction::Close(id) => core.close_tab(id),
            TaskAction::TrimRam => {
                let before = core.ram_monitor.process_ram_mb();
                core.trim_memory_now();
                let after = core.ram_monitor.process_ram_mb();
                core.push_toast(tr!(
                    "Память освобождена: было {before:.0}, стало {after:.0} МБ",
                    "Memory freed: {before:.0} MB before, {after:.0} MB now"
                ));
            }
            TaskAction::HibernateOthers => {
                let count = core.hibernate_others();
                core.engine.request_memory_report();
                core.push_toast(tr!("Усыплено вкладок: {count}", "Tabs put to sleep: {count}"));
            }
            TaskAction::RefreshReport => {
                core.engine.request_memory_report();
                core.ram_monitor.refresh_now();
            }
        }
    }
}

/// Measured size of each live tab in MiB; `None` until Servo has reported on its page.
/// A script thread shared by several open tabs is split evenly between them.
fn tab_sizes(tabs: &[(u64, &str)], pages: &[(Vec<String>, u64)]) -> Vec<(u64, Option<f32>)> {
    let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
    let mut sizes: Vec<(u64, Option<f32>)> = tabs.iter().map(|(id, _)| (*id, None)).collect();
    for (urls, bytes) in pages {
        let owners: Vec<usize> = (0..tabs.len())
            .filter(|&index| urls.iter().any(|url| same(url, tabs[index].1)))
            .collect();
        for &index in &owners {
            *sizes[index].1.get_or_insert(0.0) += *bytes as f32 / 1048576.0 / owners.len() as f32;
        }
    }
    sizes
}

/// Lengths proportional to `sizes` that fill `total`, none shorter than `min` while there is room.
fn proportional(sizes: &[f32], total: f32, min: f32) -> Vec<f32> {
    if sizes.is_empty() {
        return Vec::new();
    }
    let total = total.max(0.0);
    let min = min.max(0.0).min(total / sizes.len() as f32);
    let sum: f32 = sizes.iter().map(|s| s.max(0.0)).sum();
    let spare = (total - min * sizes.len() as f32).max(0.0);
    sizes
        .iter()
        .map(|size| {
            let weight = size.max(0.0);
            min + if sum > 0.0 {
                spare * weight / sum
            } else {
                spare / sizes.len() as f32
            }
        })
        .collect()
}

struct Block {
    size: Option<f32>,
    label: String,
    fill: Color32,
    text: Color32,
    /// The tab, and whether it may be put to sleep.
    tab: Option<(u64, bool)>,
}

/// Memory as area: the engine, a column of tabs per workspace, and what is left of the budget.
fn memory_map(
    ui: &mut Ui,
    core: &BrowserCore,
    stats: &BrowserMetrics,
    budget: Option<u64>,
    pages: &[(Vec<String>, u64)],
    palette: &UiPalette,
    actions: &mut Vec<TaskAction>,
) {
    const SPACES: [Color32; 4] = [
        Color32::from_rgb(0x2c, 0x4f, 0xc4),
        Color32::from_rgb(0xa8, 0x3d, 0x2a),
        Color32::from_rgb(0x83, 0x58, 0x05),
        Color32::from_rgb(0x1c, 0x70, 0x66),
    ];
    // Private pages live in a worker process that reports only its total.
    let live: Vec<_> = core
        .tabs
        .iter()
        .filter(|tab| !tab.state.is_hibernated() && !wooble_engine::is_internal_url(&tab.url))
        .collect();
    let urls: Vec<(u64, &str)> = live
        .iter()
        .filter(|tab| !core.is_tab_private(tab.id))
        .map(|tab| (tab.id, tab.url.as_str()))
        .collect();
    let sizes = tab_sizes(&urls, pages);

    let total = if budget.is_some() { stats.budget_ram_mb } else { stats.process_ram_mb };
    let measured: f32 = sizes.iter().filter_map(|(_, size)| *size).sum();
    let mut columns = vec![vec![Block {
        size: Some((total - measured - stats.worker_ram_mb).max(0.0)),
        label: tr("Движок и окно", "Engine and window").into(),
        fill: palette.surface_hover,
        text: palette.fg,
        tab: None,
    }]];
    for (index, space) in core.workspaces.iter().enumerate() {
        let mut blocks: Vec<Block> = live
            .iter()
            .filter(|tab| tab.workspace_id == space.id)
            .map(|tab| Block {
                size: sizes.iter().find(|(id, _)| *id == tab.id).and_then(|(_, size)| *size),
                label: tab.title.clone(),
                fill: if space.private { Color32::from_rgb(0x6d, 0x3f, 0xc0) } else { SPACES[index % SPACES.len()] },
                text: Color32::WHITE,
                tab: Some((tab.id, core.active_tab_id != Some(tab.id) && core.split_tab_id != Some(tab.id))),
            })
            .collect();
        if space.private && stats.worker_ram_mb > 0.05 {
            let share = stats.worker_ram_mb / blocks.len().max(1) as f32;
            blocks.iter_mut().for_each(|block| block.size = Some(share));
        }
        blocks.sort_by(|a, b| b.size.unwrap_or(0.0).total_cmp(&a.size.unwrap_or(0.0)));
        if !blocks.is_empty() {
            columns.push(blocks);
        }
    }
    if let Some(free) = budget.map(|budget| budget as f32 - total).filter(|free| *free > 0.0) {
        columns.push(vec![Block {
            size: Some(free),
            label: tr("Свободно до лимита", "Free up to the limit").into(),
            fill: palette.bg_deep,
            text: palette.muted,
            tab: None,
        }]);
    }

    let gap: f32 = 3.0;
    let (area, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(0.0), 250.0), Sense::hover());
    let weight = |block: &Block| block.size.unwrap_or(0.0);
    let weights: Vec<f32> = columns.iter().map(|blocks| blocks.iter().map(weight).sum()).collect();
    let col_gap = if columns.len() > 1 {
        gap.min((area.width() * 0.25) / (columns.len() - 1) as f32).max(0.0)
    } else {
        0.0
    };
    let widths = proportional(
        &weights,
        (area.width() - col_gap * columns.len().saturating_sub(1) as f32).max(0.0),
        104.0,
    );
    let mut x = area.left();
    for (blocks, width) in columns.iter().zip(widths) {
        let weights: Vec<f32> = blocks.iter().map(weight).collect();
        let row_gap = if blocks.len() > 1 {
            gap.min((area.height() * 0.25) / (blocks.len() - 1) as f32).max(0.0)
        } else {
            0.0
        };
        let heights = proportional(
            &weights,
            (area.height() - row_gap * blocks.len().saturating_sub(1) as f32).max(0.0),
            46.0,
        );
        let mut y = area.top();
        for (block, height) in blocks.iter().zip(heights) {
            let rect = Rect::from_min_size(egui::pos2(x, y), Vec2::new(width.max(0.0), height.max(0.0)));
            y += height + row_gap;
            paint_block(ui, rect, block, palette, actions);
        }
        x += width + col_gap;
    }
}

fn paint_block(ui: &mut Ui, rect: Rect, block: &Block, palette: &UiPalette, actions: &mut Vec<TaskAction>) {
    let id = ui.scope_id().with(("memory_block", block.tab.map(|(id, _)| id), &block.label));
    let sense = if block.tab.is_some() { Sense::click() } else { Sense::hover() };
    let response = ui.interact(rect, id, sense);
    ui.painter().rect_filled(rect, CornerRadius::same(4), block.fill);
    let inner = rect.shrink2(Vec2::new(10.0, 5.0));
    let size = block.size.map_or_else(|| "…".to_owned(), |size| {
        if size < 10.0 { format!("{size:.1}") } else { format!("{size:.0}") }
    });
    let big = if rect.height() >= 70.0 { 23.0 } else { 15.0 };
    let line = |top: f32, height: f32| Rect::from_min_size(egui::pos2(inner.left(), inner.top() + top), Vec2::new(inner.width(), height));
    text_line(ui.painter(), line(0.0, big * 1.15), Align::Min, &size, semibold(ui.ctx(), big), block.text);
    let small = egui::FontId::proportional((palette.font_size - 1.5).max(11.0));
    text_line(ui.painter(), line(big * 1.15, 18.0), Align::Min, &block.label, small.clone(), block.text);

    let Some((tab, may_sleep)) = block.tab else {
        response.on_hover_text(tr!("{}: {size} МБ", "{}: {size} MB", block.label));
        return;
    };
    if may_sleep && response.contains_pointer() {
        let button = Rect::from_min_size(rect.right_top() + Vec2::new(-32.0, 6.0), Vec2::splat(26.0));
        let sleep = ui.interact(button, id.with("sleep"), Sense::click());
        ui.painter().rect_filled(button, CornerRadius::same(6), Color32::from_black_alpha(if sleep.hovered() { 130 } else { 70 }));
        icons::paint(ui.painter(), Icon::Moon, button.center(), 15.0, Color32::WHITE);
        if sleep.on_hover_text(tr("Усыпить вкладку", "Put the tab to sleep")).clicked() {
            actions.push(TaskAction::Hibernate(tab));
        }
    }
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, tr!("{}: {size} МБ", "{}: {size} MB", block.label))
    });
    let note = if block.size.is_some() {
        tr!("{}\n{size} МБ: скрипты, DOM и вёрстка. Картинки и кадры входят в блок «Движок и окно».", "{}\n{size} MB: scripts, DOM and layout. Images and frames are in the “Engine and window” block.", block.label)
    } else {
        tr!("{}\nServo ещё не измерил эту страницу.", "{}\nServo has not measured this page yet.", block.label)
    };
    if response.on_hover_text(note).clicked() {
        actions.push(TaskAction::Activate(tab));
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
            ui.label(RichText::new(text).size(12.0).color(fg));
        });
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        tr!("{:.1} МБ", "{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        tr!("{:.1} КБ", "{:.1} KB", bytes as f64 / 1024.0)
    } else {
        tr!("{bytes} Б", "{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tab_sizes_match_urls_and_split_shared_threads() {
        let pages = vec![
            (vec!["https://a.test/".to_owned(), "https://a.test/two".to_owned()], 4 << 20),
            (vec!["https://b.test/".to_owned()], 3 << 20),
            (vec!["https://b.test/".to_owned()], 1 << 20),
        ];
        let tabs = [(1, "https://a.test"), (2, "https://a.test/two"), (3, "https://b.test/"), (4, "https://c.test/")];
        assert_eq!(
            super::tab_sizes(&tabs, &pages),
            [(1, Some(2.0)), (2, Some(2.0)), (3, Some(4.0)), (4, None)]
        );
    }

    #[test]
    fn map_lengths_fill_the_space_and_stay_readable() {
        let lengths = super::proportional(&[96.0, 0.0, 300.0], 500.0, 100.0);
        assert!((lengths.iter().sum::<f32>() - 500.0).abs() < 0.01);
        assert!(lengths.iter().all(|length| *length >= 100.0));
        assert!(super::proportional(&[0.0, 0.0], 50.0, 100.0).iter().all(|length| *length == 25.0));
        // Even with >84 live tabs or negative spare space, proportional never yields negative heights.
        let many = vec![1.0_f32; 120];
        let heights = super::proportional(&many, 250.0, 46.0);
        assert!(heights.iter().all(|h| *h >= 0.0 && h.is_finite()));
        assert!(super::proportional(&many, -10.0, 46.0).iter().all(|h| *h == 0.0));
    }
}
