use egui::{Context, Key, Modifiers};
use wooble_core::BrowserCore;

#[derive(Default)]
pub(crate) struct Inspector {
    open: bool,
    filter: String,
    tab: Option<u64>,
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
            core.engine.probe_page(id);
        }
        egui::Window::new("Servo diagnostics · F12")
            .open(&mut self.open)
            .default_size([800., 420.])
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Snapshot").clicked() {
                        core.engine.probe_page(id);
                    }
                    if ui.button("Clear").clicked() {
                        core.engine.clear_diagnostics(id);
                    }
                    for (name, query) in [("All", ""), ("Console", "[Console"), ("Network", "[Request]"),
                        ("Shield", "[Shield"), ("Media", "media"), ("Snapshot results", "[Probe]")] {
                        if ui.selectable_label(self.filter == query, name).clicked() {
                            self.filter = query.into();
                        }
                    }
                });
                let rows = core.engine.diagnostics(id);
                if rows.is_empty() {
                    ui.label("No events. Reload the page. Private worker tabs do not expose logs.");
                    return;
                }
                ui.horizontal(|ui| {
                    ui.label("Filter");
                    ui.text_edit_singleline(&mut self.filter);
                    ui.label(format!("{} / 1024 events", rows.len()));
                    if ui.button("Copy report").on_hover_text("All events. URLs and console text may contain personal data.").clicked() {
                        ctx.copy_text(rows.join("\n"));
                    }
                });
                ui.weak("Request = attempted load. HTTP=? means status unavailable. Console text comes from the site.");
                ui.separator();
                let query = self.filter.to_lowercase();
                egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for row in rows.iter().filter(|r| query.is_empty() || r.to_lowercase().contains(&query)) {
                        let mut text = egui::RichText::new(row).monospace();
                        if row.contains("[Console Error]") || row.contains("[Crash]") {
                            text = text.color(ui.visuals().error_fg_color);
                        } else if row.contains("[Shield") || row.contains("[Media cancelled") || row.contains("[Console Warn]") {
                            text = text.color(ui.visuals().warn_fg_color);
                        }
                        ui.add(egui::Label::new(text).wrap().selectable(true));
                    }
                });
            });
    }
}
