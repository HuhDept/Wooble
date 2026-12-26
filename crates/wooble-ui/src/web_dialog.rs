use std::collections::HashMap;

use egui::{Color32, Context, Frame, Id, Key, Layout, Margin, Modal, RichText, ScrollArea, Stroke};
use wooble_core::Tab;
use wooble_engine::{
    PageAuthRequest, PageDialog, PageDialogKind, PageDialogResponse, PagePermissionRequest,
};
use wooble_types::tr;

use crate::theme::UiPalette;
use crate::topbar::sanitize_display;

pub(crate) enum PermissionDecision {
    Allow,
    Deny,
    CloseTab,
}

pub(crate) enum AuthDecision {
    Submit(String, String),
    Cancel,
    CloseTab,
}

pub(crate) struct PromptOrigin<'a> {
    pub host: &'a str,
    pub tab_title: &'a str,
    pub background: bool,
}

#[derive(Default)]
pub(crate) struct WebDialogState {
    id: Option<u64>,
    /// Per-tab dialog count so alternating tabs cannot evade the "Close tab" escape hatch.
    dialog_counts: HashMap<u64, u32>,
    repeated: bool,
    input: String,
    perm_id: Option<u64>,
    perm_counts: HashMap<u64, u32>,
    perm_repeated: bool,
    auth_id: Option<u64>,
    auth_counts: HashMap<u64, u32>,
    auth_repeated: bool,
    auth_user: String,
    auth_pass: String,
    tab_urls: HashMap<u64, String>,
}

impl WebDialogState {
    pub(crate) fn clear(&mut self) {
        self.id = None;
        self.input.clear();
    }

    pub(crate) fn clear_permission(&mut self) {
        self.perm_id = None;
    }

    pub(crate) fn clear_auth(&mut self) {
        self.auth_id = None;
        self.auth_user.clear();
        self.auth_pass.clear();
    }

    /// Clear per-tab prompt counters when a tab closes or navigates to a different URL.
    pub(crate) fn sync_tabs(&mut self, tabs: &[Tab]) {
        self.tab_urls.retain(|tab_id, url| {
            match tabs.iter().find(|tab| tab.id == *tab_id) {
                Some(tab) if tab.url == *url => true,
                _ => {
                    self.dialog_counts.remove(tab_id);
                    self.perm_counts.remove(tab_id);
                    self.auth_counts.remove(tab_id);
                    false
                }
            }
        });
        for tab in tabs {
            self.tab_urls.entry(tab.id).or_insert_with(|| tab.url.clone());
        }
    }

    pub(crate) fn forget_tab(&mut self, tab_id: u64) {
        self.dialog_counts.remove(&tab_id);
        self.perm_counts.remove(&tab_id);
        self.auth_counts.remove(&tab_id);
        self.tab_urls.remove(&tab_id);
    }

    fn origin_label(origin: &PromptOrigin<'_>) -> String {
        let host = sanitize_display(origin.host);
        if host.is_empty() {
            tr("Эта страница", "This page").to_owned()
        } else {
            host
        }
    }

    fn show_background_banner(ui: &mut egui::Ui, origin: &PromptOrigin<'_>, palette: &UiPalette) {
        if !origin.background {
            return;
        }
        let host = sanitize_display(origin.host);
        let title = sanitize_display(origin.tab_title);
        let label = if !title.is_empty() && !host.is_empty() {
            format!("{title} ({host})")
        } else if !title.is_empty() {
            title
        } else if !host.is_empty() {
            host
        } else {
            tr("Эта страница", "This page").to_owned()
        };
        ui.label(
            RichText::new(tr!("Фоновая вкладка: {label}", "Background tab: {label}"))
                .small()
                .strong()
                .color(palette.warning),
        );
    }

    /// The user's answer once there is one; `Some(None)` means "close the tab". That button comes
    /// with the second dialog from a tab, because `while (true) alert()` (even across alternating
    /// tabs) leaves no other way out.
    pub(crate) fn render(
        &mut self,
        ctx: &Context,
        dialog: &PageDialog,
        origin: &PromptOrigin<'_>,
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
            let count = self.dialog_counts.entry(dialog.tab_id).or_insert(0);
            *count = count.saturating_add(1);
            self.repeated = *count >= 2;
            self.input = default.cloned().unwrap_or_default();
        }

        let enter = !opening && non_ime_enter_pressed(ctx);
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
                let source = Self::origin_label(origin);
                let source_color = if origin.host.is_empty() { palette.warning } else { palette.muted };
                ui.label(RichText::new(source).color(source_color));
                Self::show_background_banner(ui, origin, palette);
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
                    let cancel = (dialog.kind != PageDialogKind::Alert)
                        .then(|| ui.button(tr("Отмена", "Cancel")));
                    let close_tab = self
                        .repeated
                        .then(|| ui.button(tr("Закрыть вкладку", "Close tab")));

                    if cancel.as_ref().is_some_and(|btn| btn.clicked()) {
                        Some(Some(PageDialogResponse::Cancel))
                    } else if close_tab.as_ref().is_some_and(|btn| btn.clicked()) {
                        Some(None)
                    } else if ok.clicked()
                        || (enter
                            && !cancel.as_ref().is_some_and(|btn| btn.has_focus())
                            && !close_tab.as_ref().is_some_and(|btn| btn.has_focus()))
                    {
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
        origin: &PromptOrigin<'_>,
        palette: &UiPalette,
    ) -> Option<PermissionDecision> {
        let opening = self.perm_id != Some(perm.id);
        if opening {
            self.perm_id = Some(perm.id);
            let count = self.perm_counts.entry(perm.tab_id).or_insert(0);
            *count = count.saturating_add(1);
            self.perm_repeated = *count >= 2;
        }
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
                Self::show_background_banner(ui, origin, palette);
                let site = Self::origin_label(origin);
                ui.add_space(6.0);
                ui.label(
                    RichText::new(tr!("{site} просит доступ: {}", "{site} asks for access: {}", perm.feature))
                        .color(palette.fg),
                );
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    let allow = ui.button(tr("Разрешить", "Allow"));
                    let deny = ui.button(tr("Запретить", "Deny"));
                    let close_tab = self
                        .perm_repeated
                        .then(|| ui.button(tr("Закрыть вкладку", "Close tab")));
                    if allow.clicked() {
                        Some(PermissionDecision::Allow)
                    } else if deny.clicked() {
                        Some(PermissionDecision::Deny)
                    } else if close_tab.is_some_and(|btn| btn.clicked()) {
                        Some(PermissionDecision::CloseTab)
                    } else {
                        None
                    }
                })
                .inner
            });
        let dismissed = modal.inner.is_none() && modal.should_close();
        modal.inner.or(dismissed.then_some(PermissionDecision::Deny))
    }

    pub(crate) fn render_auth(
        &mut self,
        ctx: &Context,
        auth: &PageAuthRequest,
        origin: &PromptOrigin<'_>,
        palette: &UiPalette,
    ) -> Option<AuthDecision> {
        let opening = self.auth_id != Some(auth.id);
        if opening {
            self.auth_id = Some(auth.id);
            let count = self.auth_counts.entry(auth.tab_id).or_insert(0);
            *count = count.saturating_add(1);
            self.auth_repeated = *count >= 2;
            self.auth_user.clear();
            self.auth_pass.clear();
        }
        let enter = !opening && non_ime_enter_pressed(ctx);
        let insecure = !auth.url.to_ascii_lowercase().starts_with("https://");
        let display_url = sanitize_display(&auth.url);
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
                ui.label(RichText::new(&display_url).small().color(palette.muted));
                Self::show_background_banner(ui, origin, palette);
                if insecure {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(tr(
                            "Соединение не зашифровано (HTTP): логин и пароль будут переданы открытым текстом.",
                            "Connection is not encrypted (HTTP): your credentials will be sent in plain text.",
                        ))
                        .small()
                        .color(palette.danger),
                    );
                }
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
                    let sign_in = ui.button(tr("Войти", "Sign in"));
                    let cancel = ui.button(tr("Отмена", "Cancel"));
                    let close_tab = self
                        .auth_repeated
                        .then(|| ui.button(tr("Закрыть вкладку", "Close tab")));
                    if cancel.clicked() {
                        Some(AuthDecision::Cancel)
                    } else if close_tab.as_ref().is_some_and(|btn| btn.clicked()) {
                        Some(AuthDecision::CloseTab)
                    } else if sign_in.clicked()
                        || (enter
                            && !cancel.has_focus()
                            && !close_tab.as_ref().is_some_and(|btn| btn.has_focus()))
                    {
                        Some(AuthDecision::Submit(
                            std::mem::take(&mut self.auth_user),
                            std::mem::take(&mut self.auth_pass),
                        ))
                    } else {
                        None
                    }
                })
                .inner
            });
        let dismissed = modal.inner.is_none() && modal.should_close();
        let result = modal.inner.or(dismissed.then_some(AuthDecision::Cancel));
        if matches!(result, Some(AuthDecision::Cancel | AuthDecision::CloseTab)) {
            self.clear_auth();
        } else if matches!(result, Some(AuthDecision::Submit(_, _))) {
            self.auth_id = None;
        }
        result
    }
}

fn non_ime_enter_pressed(ctx: &Context) -> bool {
    ctx.input(|input| {
        input.key_pressed(Key::Enter)
            && !input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Ime(_)))
    })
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
                |_| {
                    let origin = PromptOrigin { host: "", tab_title: "", background: false };
                    response = state.render(&ctx, &dialog, &origin, &palette);
                },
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

#[cfg(test)]
mod tests {
    use super::*;

    fn collect_texts(output: &egui::FullOutput) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
                egui::Shape::Vec(list) => {
                    for s in list {
                        walk(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn empty_host_never_displays_wooble_and_alternating_tabs_show_close_tab() {
        let ctx = Context::default();
        let palette = UiPalette::from_theme(&wooble_types::ThemeConfig::default());
        let mut state = WebDialogState::default();
        let run = |state: &mut WebDialogState, dialog: &PageDialog, origin: &PromptOrigin<'_>| {
            // Run two frames so Modal finishes its initial sizing pass.
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 500.0),
                        )),
                        focused: true,
                        ..Default::default()
                    },
                    |_| {
                        let _ = state.render(&ctx, dialog, origin, &palette);
                    },
                );
                output.textures_delta.clear();
                texts = collect_texts(&output);
            }
            texts
        };

        let d1 = PageDialog { id: 1, tab_id: 10, message: "Hi".into(), kind: PageDialogKind::Alert };
        let empty_origin = PromptOrigin { host: "", tab_title: "", background: false };
        let texts1 = run(&mut state, &d1, &empty_origin);
        assert!(texts1.iter().all(|t| !t.contains("Wooble")), "empty host must not spoof Wooble: {texts1:?}");
        assert!(texts1.iter().any(|t| t == tr("Эта страница", "This page")), "{texts1:?}");
        assert!(!state.repeated);

        // Interleave a dialog from another tab, then return to tab 10.
        let d2 = PageDialog { id: 2, tab_id: 20, message: "Other".into(), kind: PageDialogKind::Alert };
        let _ = run(&mut state, &d2, &empty_origin);
        assert!(!state.repeated);

        let d3 = PageDialog { id: 3, tab_id: 10, message: "Spam".into(), kind: PageDialogKind::Alert };
        let texts3 = run(&mut state, &d3, &empty_origin);
        assert!(state.repeated);
        assert!(
            texts3.iter().any(|t| t == tr("Закрыть вкладку", "Close tab")),
            "alternating tabs must trigger Close tab: {texts3:?}"
        );
    }

    #[test]
    fn http_auth_warns_about_plain_text_and_clears_credentials_on_cancel() {
        let ctx = Context::default();
        let palette = UiPalette::from_theme(&wooble_types::ThemeConfig::default());
        let mut state = WebDialogState::default();
        let auth = PageAuthRequest {
            id: 7,
            tab_id: 1,
            url: "http://example.test/admin".into(),
            for_proxy: false,
        };
        let origin = PromptOrigin { host: "example.test", tab_title: "Admin", background: false };
        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 500.0),
                    )),
                    focused: true,
                    ..Default::default()
                },
                |_| {
                    let _ = state.render_auth(&ctx, &auth, &origin, &palette);
                },
            );
            output.textures_delta.clear();
            texts = collect_texts(&output);
        }
        assert!(
            texts.iter().any(|t| t.contains("HTTP")),
            "expected HTTP plaintext warning: {texts:?}"
        );

        // Type credentials, then dismiss with Escape: credentials must be cleared.
        state.auth_user = "alice".into();
        state.auth_pass = "secret".into();
        let mut decision = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 500.0),
                )),
                focused: true,
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |_| {
                decision = state.render_auth(&ctx, &auth, &origin, &palette);
            },
        );
        output.textures_delta.clear();
        assert!(matches!(decision, Some(AuthDecision::Cancel)));
        assert!(state.auth_user.is_empty() && state.auth_pass.is_empty());
    }
}
