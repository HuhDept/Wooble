use egui::{Color32, Context, Frame, Id, Key, Layout, Margin, Modal, RichText, ScrollArea, Stroke};
use wooble_engine::{
    PageAuthRequest, PageDialog, PageDialogKind, PageDialogResponse, PagePermissionRequest,
};
use wooble_types::tr;

use crate::theme::UiPalette;

#[derive(Default)]
pub(crate) struct WebDialogState {
    id: Option<u64>,
    /// Tab of the previous dialog and whether the current one follows it.
    last_tab: Option<u64>,
    repeated: bool,
    input: String,
    auth_id: Option<u64>,
    auth_user: String,
    auth_pass: String,
}

impl WebDialogState {
    pub(crate) fn clear(&mut self) {
        self.id = None;
        self.input.clear();
    }

    pub(crate) fn clear_auth(&mut self) {
        self.auth_id = None;
        self.auth_user.clear();
        self.auth_pass.clear();
    }

    /// The user's answer once there is one; `Some(None)` means "close the tab". That button comes
    /// with the second dialog, because `while (true) alert()` leaves no other way out.
    pub(crate) fn render(
        &mut self,
        ctx: &Context,
        dialog: &PageDialog,
        host: &str,
        palette: &UiPalette,
    ) -> Option<Option<PageDialogResponse>> {
        let opening = self.id != Some(dialog.id);
        let (title, default) = match &dialog.kind {
            PageDialogKind::Alert => (tr("Сообщение страницы", "Message from the page"), None),
            PageDialogKind::Confirm => (tr("Подтверждение страницы", "The page asks to confirm"), None),
            PageDialogKind::Prompt { default } => (tr("Запрос ввода со страницы", "The page asks for input"), Some(default)),
        };
        if opening {
            self.id = Some(dialog.id);
            self.repeated = self.last_tab.replace(dialog.tab_id) == Some(dialog.tab_id);
            self.input = default.cloned().unwrap_or_default();
        }

        let enter = !opening
            && ctx.input(|input| {
                input.key_pressed(Key::Enter)
                    && !input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Ime(_)))
            });
        let modal = Modal::new(Id::unique("wooble_web_dialog"))
            .backdrop_color(Color32::from_black_alpha(135))
            .frame(
                Frame::NONE
                    .fill(palette.surface)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.corner_radius())
                    .inner_margin(Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.set_width(420.0);
                ui.heading(title);
                if host.is_empty() {
                    ui.label(RichText::new("Wooble").color(palette.muted));
                } else {
                    ui.label(RichText::new(format!("Wooble · {host}")).color(palette.muted));
                }
                ui.add_space(8.0);
                ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    ui.add(egui::Label::new(&dialog.message).wrap());
                });

                if default.is_some() {
                    ui.add_space(8.0);
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut self.input)
                            .desired_width(f32::INFINITY)
                            .id(Id::unique(("wooble_web_dialog_input", dialog.id))),
                    );
                    if opening {
                        field.request_focus();
                    }
                }

                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    let ok = ui.button("OK");
                    if opening && default.is_none() {
                        ok.request_focus();
                    }
                    if dialog.kind != PageDialogKind::Alert && ui.button(tr("Отмена", "Cancel")).clicked() {
                        Some(Some(PageDialogResponse::Cancel))
                    } else if self.repeated && ui.button(tr("Закрыть вкладку", "Close tab")).clicked() {
                        Some(None)
                    } else if ok.clicked() || enter {
                        Some(Some(PageDialogResponse::Accept(std::mem::take(&mut self.input))))
                    } else {
                        None
                    }
                })
                .inner
            });
        let dismissed = modal.inner.is_none() && modal.should_close();
        modal
            .inner
            .or(dismissed.then_some(Some(PageDialogResponse::Cancel)))
    }

    pub(crate) fn render_permission(
        &mut self,
        ctx: &Context,
        perm: &PagePermissionRequest,
        host: &str,
        palette: &UiPalette,
    ) -> Option<bool> {
        let modal = Modal::new(Id::unique(("wooble_web_permission", perm.id)))
            .backdrop_color(Color32::from_black_alpha(120))
            .frame(
                Frame::NONE
                    .fill(palette.surface)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.corner_radius())
                    .inner_margin(Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.heading(tr("Запрос разрешения", "Permission request"));
                let site = if host.is_empty() { tr("Эта страница", "This page") } else { host };
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr!("{site} просит доступ: {}", "{site} asks for access: {}", perm.feature))
                        .color(palette.fg),
                );
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tr("Разрешить", "Allow")).clicked() {
                        Some(true)
                    } else if ui.button(tr("Запретить", "Deny")).clicked() {
                        Some(false)
                    } else {
                        None
                    }
                })
                .inner
            });
        let dismissed = modal.inner.is_none() && modal.should_close();
        modal.inner.or(dismissed.then_some(false))
    }

    pub(crate) fn render_auth(
        &mut self,
        ctx: &Context,
        auth: &PageAuthRequest,
        palette: &UiPalette,
    ) -> Option<Option<(String, String)>> {
        let opening = self.auth_id != Some(auth.id);
        if opening {
            self.auth_id = Some(auth.id);
            self.auth_user.clear();
            self.auth_pass.clear();
        }
        let enter = !opening && ctx.input(|i| i.key_pressed(Key::Enter));
        let modal = Modal::new(Id::unique(("wooble_web_auth", auth.id)))
            .backdrop_color(Color32::from_black_alpha(135))
            .frame(
                Frame::NONE
                    .fill(palette.surface)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.corner_radius())
                    .inner_margin(Margin::same(16)),
            )
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.heading(if auth.for_proxy {
                    tr("Вход на прокси-сервер", "Sign in to the proxy server")
                } else {
                    tr("Войти", "Sign in")
                });
                ui.label(RichText::new(&auth.url).small().color(palette.muted));
                ui.add_space(8.0);
                ui.label(tr("Имя пользователя", "User name"));
                let user_field = ui.add(
                    egui::TextEdit::singleline(&mut self.auth_user)
                        .desired_width(f32::INFINITY),
                );
                if opening {
                    user_field.request_focus();
                }
                ui.add_space(6.0);
                ui.label(tr("Пароль", "Password"));
                ui.add(
                    egui::TextEdit::singleline(&mut self.auth_pass)
                        .password(true)
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(tr("Войти", "Sign in")).clicked() || enter {
                        Some(Some((
                            std::mem::take(&mut self.auth_user),
                            std::mem::take(&mut self.auth_pass),
                        )))
                    } else if ui.button(tr("Отмена", "Cancel")).clicked() {
                        Some(None)
                    } else {
                        None
                    }
                })
                .inner
            });
        let dismissed = modal.inner.is_none() && modal.should_close();
        modal.inner.or(dismissed.then_some(None))
    }
}

#[cfg(test)]
pub(crate) fn verify_dialogs_on_servo(
    core: &mut wooble_core::BrowserCore,
    script: &dyn wooble_types::ScriptEngine,
) {
    use std::time::{Duration, Instant};

    let url = concat!(
        "data:text/html,<script>",
        "document.title = 'waiting';",
        "const alertResult = alert('Notice');",
        "const accepted = confirm('Accept this');",
        "const canceled = confirm('Cancel this');",
        "const edited = prompt('Edit value', 'draft');",
        "const defaulted = prompt('Keep default', 'original');",
        "const empty = prompt('Empty response', 'delete me');",
        "const dismissed = prompt('Dismiss prompt', 'ignored');",
        "document.title = JSON.stringify([alertResult === undefined, accepted, canceled, ",
        "edited, defaulted, empty, dismissed]);",
        "</script>",
    );
    let tab_id = core.open_url_in_workspace(core.active_workspace, url.into(), true, script);
    let ctx = Context::default();
    let palette = UiPalette::from_theme(script.theme());
    let mut state = WebDialogState::default();
    let mut last_dialog = None;
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed: true,
        repeat: false,
        modifiers,
    };
    for (message, kind, edit, submit) in [
        ("Notice", PageDialogKind::Alert, None, Key::Enter),
        ("Accept this", PageDialogKind::Confirm, None, Key::Enter),
        ("Cancel this", PageDialogKind::Confirm, None, Key::Escape),
        (
            "Edit value",
            PageDialogKind::Prompt {
                default: "draft".into(),
            },
            Some("Привет"),
            Key::Enter,
        ),
        (
            "Keep default",
            PageDialogKind::Prompt {
                default: "original".into(),
            },
            None,
            Key::Enter,
        ),
        (
            "Empty response",
            PageDialogKind::Prompt {
                default: "delete me".into(),
            },
            Some(""),
            Key::Enter,
        ),
        (
            "Dismiss prompt",
            PageDialogKind::Prompt {
                default: "ignored".into(),
            },
            None,
            Key::Escape,
        ),
    ] {
        let deadline = Instant::now() + Duration::from_secs(10);
        let dialog = loop {
            core.tick(script);
            if let Some(dialog) = core.engine.page_dialog() {
                break dialog;
            }
            assert!(
                Instant::now() < deadline,
                "Servo did not request {message:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(dialog.tab_id, tab_id);
        assert_eq!(dialog.message, message);
        assert_eq!(dialog.kind, kind);
        assert_ne!(Some(dialog.id), last_dialog);
        last_dialog = Some(dialog.id);

        let mut frame = |events| {
            let mut response = None;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 500.0),
                    )),
                    focused: true,
                    events,
                    ..Default::default()
                },
                |_| response = state.render(&ctx, &dialog, "", &palette),
            );
            output.textures_delta.clear();
            response
        };
        assert!(frame(vec![]).is_none());
        if let Some(text) = edit {
            let replace = if text.is_empty() {
                key(Key::Backspace, egui::Modifiers::NONE)
            } else {
                egui::Event::Text(text.into())
            };
            assert!(frame(vec![key(Key::A, egui::Modifiers::COMMAND), replace]).is_none());
        }
        let response = frame(vec![key(submit, egui::Modifiers::NONE)])
            .flatten()
            .unwrap_or_else(|| panic!("modal did not answer {message:?}"));
        core.engine.respond_to_page_dialog(dialog.id, response);
        assert!(core.engine.page_dialog().is_none());
    }

    let deadline = Instant::now() + Duration::from_secs(10);
    let expected = r#"[true,true,false,"Привет","original","",null]"#;
    while core.tab(tab_id).unwrap().title != expected {
        core.tick(script);
        assert!(
            Instant::now() < deadline,
            "unexpected JavaScript dialog results: {}",
            core.tab(tab_id).unwrap().title,
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}
