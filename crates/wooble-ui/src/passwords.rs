//! Saved passwords: the offer to save, the key in the address bar, and `wooble://passwords`.

use std::time::{Duration, Instant};

use egui::{Align, Align2, Area, Context, Frame, Id, Layout, Margin, Order, Popup, RichText, Stroke, Ui, Vec2};
use wooble_core::{BrowserCore, Login, LoginAnswer};
use wooble_types::{ScriptEngine, extract_host, tr};

use crate::icons::{self, Icon};
use crate::internal_pages::LibraryAction;
use crate::theme::UiPalette;

fn name_of(login: &Login) -> &str {
    if login.username.is_empty() { tr("без имени", "no name") } else { &login.username }
}

/// Ask whether to save the password of a sign-in that went through.
pub(crate) fn render_offer(ctx: &Context, core: &mut BrowserCore, palette: &UiPalette, page: egui::Rect) {
    let Some(offer) = core.login_offer() else { return };
    let host = extract_host(&offer.login.origin);
    let name = name_of(&offer.login);
    let (question, save) = if offer.update {
        (tr!("Обновить пароль {name} на {host}?", "Update the password of {name} on {host}?"), tr("Обновить", "Update"))
    } else {
        (tr!("Сохранить пароль {name} на {host}?", "Save the password of {name} on {host}?"), tr("Сохранить", "Save"))
    };
    let mut answer = None;
    Area::new(Id::unique("wooble_password_offer")).order(Order::Foreground).pivot(Align2::RIGHT_TOP).fixed_pos(page.right_top() + Vec2::new(-12.0, 8.0)).show(ctx, |ui| {
        let frame = Frame::NONE.fill(palette.surface).stroke(Stroke::new(1.0, palette.border)).corner_radius(palette.corner_radius());
        frame.inner_margin(Margin::same(12)).show(ui, |ui| {
            ui.set_max_width(360.0);
            ui.label(RichText::new(question).strong().color(palette.fg));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let save = egui::Button::new(RichText::new(save).strong().color(palette.accent_fg)).fill(palette.accent);
                if ui.add(save).clicked() {
                    answer = Some(LoginAnswer::Save);
                }
                if ui.button(tr("Не сейчас", "Not now")).clicked() {
                    answer = Some(LoginAnswer::NotNow);
                }
                if ui.button(tr("Никогда для этого сайта", "Never for this site")).clicked() {
                    answer = Some(LoginAnswer::Never);
                }
            });
        });
    });
    if let Some(answer) = answer {
        core.answer_login_offer(answer);
    }
}

/// The key in the address bar, only on pages with a saved password.
pub(crate) fn key_button(ui: &mut Ui, core: &mut BrowserCore, script: &dyn ScriptEngine, palette: &UiPalette) {
    let Some(tab_id) = core.active_tab_id else { return };
    let logins = core.logins_for(tab_id);
    if logins.is_empty() {
        return;
    }
    let button = icons::button(ui, Icon::Key, 26.0, true, false, palette, tr("Подставить сохранённый пароль", "Fill in a saved password"));
    Popup::menu(&button).show(|ui| {
        for login in logins {
            if ui.button(name_of(&login)).clicked() {
                core.fill_login(tab_id, login);
            }
        }
        ui.separator();
        if ui.button(tr("Все пароли", "All passwords")).clicked() {
            core.open_or_focus_internal_page("wooble://passwords", script);
        }
    });
}

/// What `wooble://passwords` shows. Reset when the page is not on screen, so a shown password goes away.
#[derive(Default)]
pub(crate) struct PasswordsPage {
    logins: Vec<Login>,
    never: Vec<String>,
    shown: Option<(Login, String)>,
    asked_at: Option<Instant>,
    /// Waiting for the second click on "delete".
    deleting: Option<Login>,
}

const PASSWORD_POLL_TIMEOUT: Duration = Duration::from_secs(2);

impl PasswordsPage {
    pub(crate) fn update(&mut self, ctx: &Context, core: &mut BrowserCore) {
        let (logins, never) = core.saved_logins();
        (self.logins, self.never) = (logins.to_vec(), never.to_vec());
        if let Some(asked_at) = self.asked_at {
            let toast_before = core.toasts.last().map(|t| t.created_at);
            if let Some(shown) = core.shown_password() {
                self.shown = Some(shown);
                self.asked_at = None;
            } else {
                // Stop polling immediately if decryption emitted an error toast, or after the timeout.
                let new_toast = core.toasts.last().map(|t| t.created_at) != toast_before;
                if new_toast || asked_at.elapsed() >= PASSWORD_POLL_TIMEOUT {
                    self.asked_at = None;
                } else {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
            }
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, palette: &UiPalette, actions: &mut Vec<LibraryAction>) {
        ui.label(RichText::new(tr("Пароли", "Passwords")).size(palette.font_size + 8.0).strong().color(palette.fg));
        let note = tr(
            "Пароли зашифрованы Windows для вашей учётной записи. Любая программа, запущенная от вашего имени, может их расшифровать, как и в других браузерах.",
            "Windows encrypts the passwords for your account. Any program that runs as you can decrypt them, as in other browsers.",
        );
        ui.label(RichText::new(note).small().color(palette.muted));
        ui.add_space(12.0);
        if self.logins.is_empty() {
            ui.label(RichText::new(tr("Сохранённых паролей нет. Wooble предложит сохранить пароль после входа на сайт.", "No saved passwords. Wooble offers to save one after you sign in to a site.")).color(palette.muted));
        }
        for (index, login) in self.logins.iter().enumerate() {
            let shown = self.shown.as_ref().filter(|(other, _)| other == login).map(|(_, password)| password.clone());
            let card = Frame::NONE.fill(palette.bg_deep).stroke(Stroke::new(1.0, palette.border)).corner_radius(palette.corner_radius());
            card.inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.push_id(index, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(login.origin.trim_start_matches("https://")).strong().color(palette.fg));
                            ui.label(RichText::new(name_of(login)).color(palette.muted));
                            if let Some(password) = &shown {
                                ui.add(egui::Label::new(RichText::new(password).monospace().color(palette.fg)).selectable(true));
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let sure = self.deleting.as_ref() == Some(login);
                            let text = if sure { tr("Точно удалить", "Yes, delete") } else { tr("Удалить", "Delete") };
                            let delete = ui.button(RichText::new(text).color(if sure { palette.danger } else { palette.fg }));
                            if delete.clicked() && sure {
                                actions.push(LibraryAction::DeletePassword(login.clone()));
                                self.deleting = None;
                            } else if delete.clicked() {
                                self.deleting = Some(login.clone());
                            } else if sure && delete.clicked_elsewhere() {
                                self.deleting = None;
                            }
                            let text = if shown.is_some() { tr("Скрыть", "Hide") } else { tr("Показать", "Show") };
                            if ui.button(text).clicked() {
                                self.shown = None;
                                if shown.is_none() {
                                    self.asked_at = Some(Instant::now());
                                    actions.push(LibraryAction::ShowPassword(login.clone()));
                                } else {
                                    self.asked_at = None;
                                }
                            }
                        });
                    });
                });
            });
            ui.add_space(6.0);
        }
        if self.never.is_empty() {
            return;
        }
        ui.add_space(10.0);
        ui.label(RichText::new(tr("Сайты, где Wooble не предлагает сохранить пароль", "Sites where Wooble does not offer to save a password")).strong().color(palette.fg));
        for origin in &self.never {
            ui.horizontal(|ui| {
                if icons::button(ui, Icon::Close, 22.0, true, false, palette, tr("Снова предлагать", "Offer again")).clicked() {
                    actions.push(LibraryAction::AskAboutPasswords(origin.clone()));
                }
                ui.label(origin);
            });
        }
    }
}
