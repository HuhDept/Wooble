use std::hash::{Hash, Hasher};

use egui::{Context, Key, Modifiers, ScrollArea};
use wooble_core::BrowserCore;
use wooble_types::tr;

#[derive(Default)]
pub(crate) struct Inspector {
    open: bool,
    filter: String,
    tab: Option<u64>,
    cached_key: Option<(u64, usize, u64, String)>,
    cached_rows: Vec<String>,
}

fn rows_signature(rows: &[String]) -> u64 {
    let mut hasher = std::hash::DefaultHasher::new();
    rows.len().hash(&mut hasher);
    if let Some(first) = rows.first() {
        first.hash(&mut hasher);
    }
    if let Some(last) = rows.last() {
        last.hash(&mut hasher);
    }
    hasher.finish()
}

impl Inspector {
    pub fn shortcut(&mut self, ctx: &Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F12)) {
            self.open = !self.open;
            self.tab = None;
        }
    }

    pub fn show(&mut self, ctx: &Context, core: &mut BrowserCore) {
        let Some(id) = core.active_tab_id else { return };
        if !self.open {
            return;
        }
        if self.tab != Some(id) {
            self.tab = Some(id);
            self.cached_key = None;
            core.engine.probe_page(id);
        }
        egui::Window::new(tr("Диагностика Servo · F12", "Servo diagnostics · F12"))
            .open(&mut self.open)
            .default_size([800., 420.])
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr("Снимок", "Snapshot")).clicked() {
                        core.engine.probe_page(id);
                    }
                    if ui.button(tr("Очистить", "Clear")).clicked() {
                        core.engine.clear_diagnostics(id);
                        self.cached_key = None;
                    }
                    for (name, query) in [
                        (tr("Все", "All"), ""),
                        (tr("Консоль", "Console"), "[Console"),
                        (tr("Сеть", "Network"), "[Request]"),
                        (tr("Щит", "Shield"), "[Shield"),
                        (tr("Медиа", "Media"), "media"),
                        (tr("Результаты снимка", "Snapshot results"), "[Probe]"),
                    ] {
                        if ui.selectable_label(self.filter == query, name).clicked() {
                            self.filter = query.into();
                        }
                    }
                });
                let rows = core.engine.diagnostics(id);
                if rows.is_empty() {
                    ui.label(tr(
                        "Событий нет. Обновите страницу. Вкладки приватного процесса не передают журнал.",
                        "No events. Reload the page. Private worker tabs do not expose logs.",
                    ));
                    return;
                }
                ui.horizontal(|ui| {
                    ui.label(tr("Фильтр", "Filter"));
                    ui.text_edit_singleline(&mut self.filter);
                    ui.label(tr!("{} / 1024 событий", "{} / 1024 events", rows.len()));
                    if ui
                        .button(tr("Скопировать отчёт", "Copy report"))
                        .on_hover_text(tr(
                            "Все события. Адреса и сообщения консоли могут содержать личные данные.",
                            "All events. URLs and console text may contain personal data.",
                        ))
                        .clicked()
                    {
                        ctx.copy_text(rows.join("\n"));
                    }
                });
                ui.weak(tr(
                    "Request = попытка загрузки. HTTP=? — статус недоступен. Текст консоли приходит от сайта.",
                    "Request = attempted load. HTTP=? means status unavailable. Console text comes from the site.",
                ));
                ui.separator();

                let key = (id, rows.len(), rows_signature(&rows), self.filter.clone());
                if self.cached_key.as_ref() != Some(&key) {
                    let query = self.filter.to_lowercase();
                    self.cached_rows = if query.is_empty() {
                        rows
                    } else {
                        rows.into_iter()
                            .filter(|r| r.to_lowercase().contains(&query))
                            .collect()
                    };
                    self.cached_key = Some(key);
                }

                let row_height = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
                ScrollArea::vertical()
                    .id_salt("wooble_inspector_rows")
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_height, self.cached_rows.len(), |ui, range| {
                        for row in &self.cached_rows[range] {
                            let mut text = egui::RichText::new(row).monospace();
                            if row.contains("[Console Error]") || row.contains("[Crash]") {
                                text = text.color(ui.visuals().error_fg_color);
                            } else if row.contains("[Shield")
                                || row.contains("[Media cancelled")
                                || row.contains("[Console Warn]")
                            {
                                text = text.color(ui.visuals().warn_fg_color);
                            }
                            ui.add(egui::Label::new(text).truncate().selectable(true))
                                .on_hover_text(row);
                        }
                    });
            });
    }
}
