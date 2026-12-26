use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use egui::{
    Align2, Area, Context, Frame, Id, Key, Margin, Modifiers, Order, Stroke, TextEdit, Vec2,
};
use wooble_core::BrowserCore;
use wooble_engine::{BackendKind, FindDirection, PageFindResult, is_internal_url};
use wooble_types::tr;

use crate::theme::UiPalette;

#[derive(Default)]
pub struct FindBar {
    tab_id: Option<u64>,
    query: String,
    focus_requested: bool,
    pending: Option<Receiver<PageFindResult>>,
    result: Option<PageFindResult>,
}

impl FindBar {
    pub fn is_open(&self) -> bool {
        self.tab_id.is_some()
    }

    pub fn handle_shortcuts(&mut self, ctx: &Context, core: &mut BrowserCore) {
        let on_live_web_page = core.engine.kind() == BackendKind::Servo
            && core.active_tab().is_some_and(|tab| !is_internal_url(&tab.url));
        if self.tab_id.is_some() && (self.tab_id != core.active_tab_id || !on_live_web_page) {
            self.close(core);
        }
        let code_editor_focused = ctx.memory(|m| m.has_focus(Id::unique("wooble_code_editor")));
        if on_live_web_page
            && !code_editor_focused
            && crate::keybinds::consume_chord(ctx, "Ctrl+F")
            && let Some(tab) = core.active_tab()
        {
            self.tab_id = Some(tab.id);
            self.focus_requested = true;
        }
        if self.tab_id.is_some()
            && !egui::Popup::is_any_open(ctx)
            && !core.palette_open
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
        {
            self.close(core);
        }
    }

    pub fn render(&mut self, ctx: &Context, core: &mut BrowserCore, palette: &UiPalette, page: egui::Rect) {
        let Some(tab_id) = self.tab_id else {
            return;
        };
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok(result) => {
                    self.result = Some(result);
                    self.pending = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(30)),
                Err(TryRecvError::Disconnected) => self.pending = None,
            }
        }
        let mut direction = None;
        let mut close = false;
        Area::new(Id::unique("wooble_find_bar"))
            .order(Order::Foreground)
            .pivot(Align2::RIGHT_TOP)
            .fixed_pos(page.right_top() + Vec2::new(-12.0, 8.0))
            .show(ctx, |ui| {
                Frame::NONE
                    .fill(palette.surface)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.corner_radius())
                    .inner_margin(Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let field = ui.add(
                                TextEdit::singleline(&mut self.query)
                                    .desired_width(190.0)
                                    .hint_text(tr("Найти на странице", "Find in page")),
                            );
                            if self.focus_requested {
                                field.request_focus();
                                self.focus_requested = false;
                            }
                            if field.changed() {
                                direction = Some(FindDirection::First);
                            }
                            if let Some(result) = &self.result
                                && !self.query.is_empty()
                            {
                                ui.label(format!("{}/{}", result.current, result.total));
                            }
                            if ui
                                .button("↑")
                                .on_hover_text(tr("Предыдущее (Shift+Enter)", "Previous (Shift+Enter)"))
                                .clicked()
                            {
                                direction = Some(FindDirection::Previous);
                            }
                            if ui.button("↓").on_hover_text(tr("Следующее (Enter)", "Next (Enter)")).clicked() {
                                direction = Some(FindDirection::Next);
                            }
                            let enter = ui.input(|input| {
                                input.key_pressed(Key::Enter)
                                    && !input
                                        .events
                                        .iter()
                                        .any(|e| matches!(e, egui::Event::Ime(_)))
                            });
                            if (field.has_focus() || field.lost_focus()) && enter {
                                field.request_focus();
                                direction = Some(if ui.input(|input| input.modifiers.shift) {
                                    FindDirection::Previous
                                } else {
                                    FindDirection::Next
                                });
                            }
                            close = ui.button("×").on_hover_text(tr("Закрыть (Esc)", "Close (Esc)")).clicked();
                        });
                    });
            });
        if close {
            self.close(core);
        } else if let Some(direction) = direction {
            self.pending = core.engine.find_in_page(tab_id, &self.query, direction);
            self.result = None;
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    fn close(&mut self, core: &mut BrowserCore) {
        if let Some(tab_id) = self.tab_id.take()
            && !self.query.is_empty()
        {
            core.engine.find_in_page(tab_id, "", FindDirection::First);
        }
        *self = Self::default();
    }
}
