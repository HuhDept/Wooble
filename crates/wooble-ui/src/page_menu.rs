use egui::{Context, Id, Popup, PopupCloseBehavior};
use wooble_core::BrowserCore;
use wooble_engine::PageContextMenu;
use wooble_types::{ScriptEngine, tr};

#[derive(Clone, Copy)]
enum Command {
    Back,
    Forward,
    CopyLink,
    OpenTab,
    OpenSplit,
    HideElement(f32, f32),
}

pub(crate) fn surface_id(tab_id: u64) -> Id {
    Id::unique(("servo_surface", tab_id))
}

#[cfg(test)]
pub(crate) fn test_frame(
    ctx: &Context,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    tab_id: u64,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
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
        |ui| {
            let (_, rect) = ui.allocate_space(egui::vec2(640.0, 400.0));
            ui.interact(rect, surface_id(tab_id), egui::Sense::click());
            render(ctx, core, script);
        },
    );
    output.textures_delta.clear();
    output
}

#[cfg(test)]
pub(crate) fn test_pick_item(
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    tab_id: u64,
    label: &str,
) -> egui::FullOutput {
    let ctx = Context::default();
    // The first pass measures and positions the popup.
    test_frame(&ctx, core, script, tab_id, vec![]);
    let menu = test_frame(&ctx, core, script, tab_id, vec![]);
    let position = menu
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == label => {
                Some(text.pos + text.galley.rect.center().to_vec2())
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("context menu has no item {label:?}"));

    let mut click = |pressed| {
        test_frame(
            &ctx,
            core,
            script,
            tab_id,
            vec![
                egui::Event::PointerMoved(position),
                egui::Event::PointerButton {
                    pos: position,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        )
    };
    click(true);
    let output = click(false);
    assert!(
        core.engine.context_menu().is_none(),
        "{label:?} did not close the menu"
    );
    output
}

fn openable_link(menu: &PageContextMenu) -> Option<&str> {
    menu.link_url.as_deref().filter(|url| {
        url.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        })
    })
}

fn apply(
    ctx: &Context,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
    menu: &PageContextMenu,
    command: Command,
) {
    let Some(tab) = core.tab(menu.tab_id) else {
        return;
    };
    let workspace_id = tab.workspace_id;
    match command {
        Command::Back => {
            core.go_back(menu.tab_id);
        }
        Command::Forward => {
            core.go_forward(menu.tab_id);
        }
        Command::CopyLink => {
            if let Some(url) = &menu.link_url {
                ctx.copy_text(url.clone());
            }
        }
        Command::HideElement(x, y) => core.hide_element_requested = Some((menu.tab_id, x, y)),
        Command::OpenTab | Command::OpenSplit => {
            if let Some(url) = openable_link(menu) {
                let activate = matches!(command, Command::OpenTab);
                let id = core.open_url_in_workspace(workspace_id, url.to_owned(), activate, script);
                if !activate {
                    core.set_split_tab(Some(id));
                }
            }
        }
    }
}

pub(crate) fn render(ctx: &Context, core: &mut BrowserCore, script: &dyn ScriptEngine) {
    let Some(menu) = core.engine.context_menu() else {
        return;
    };
    let visible = [core.active_tab_id, core.split_tab_id].contains(&Some(menu.tab_id));
    let Some(((tab, surface), frame)) = core
        .tab(menu.tab_id)
        .zip(ctx.read_response(surface_id(menu.tab_id)))
        .zip(core.engine.frame_buffer(menu.tab_id))
        .filter(|((_, _), frame)| frame.width > 0 && frame.height > 0)
        .filter(|_| visible && !core.palette_open && ctx.input(|input| input.focused))
    else {
        core.engine.dismiss_context_menu();
        return;
    };
    let (width, height) = (frame.width.max(1) as f32, frame.height.max(1) as f32);
    let scale = crate::viewport::surface_points_per_pixel(surface.rect, frame);
    let position = surface
        .rect
        .clamp(surface.rect.min + egui::vec2(menu.x as f32, menu.y as f32) * scale);
    let popup = Popup::menu(&surface)
        .open(true)
        .at_position(position)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            for (enabled, label, command) in [
                (tab.can_go_back(), tr("Назад", "Back"), Command::Back),
                (tab.can_go_forward(), tr("Вперёд", "Forward"), Command::Forward),
                (
                    menu.link_url.is_some(),
                    tr("Копировать ссылку", "Copy link"),
                    Command::CopyLink,
                ),
                (
                    openable_link(&menu).is_some(),
                    tr("Открыть в новой вкладке", "Open in a new tab"),
                    Command::OpenTab,
                ),
                (
                    openable_link(&menu).is_some(),
                    tr("Открыть в Split View", "Open in Split View"),
                    Command::OpenSplit,
                ),
                (
                    crate::page_style::can_style(&tab.url),
                    tr("Скрыть элемент", "Hide the element"),
                    Command::HideElement(menu.x as f32 / width, menu.y as f32 / height),
                ),
            ] {
                if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                    return Some(command);
                }
            }
            None
        });
    if let Some(popup) = popup {
        if let Some(command) = popup.inner {
            core.engine.dismiss_context_menu();
            apply(ctx, core, script, &menu, command);
        } else if popup.response.should_close() {
            core.engine.dismiss_context_menu();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu_with(url: &str) -> PageContextMenu {
        PageContextMenu { tab_id: 1, x: 0, y: 0, link_url: Some(url.to_owned()) }
    }

    #[test]
    fn openable_link_allows_only_http_and_https() {
        assert_eq!(openable_link(&menu_with("https://example.test/a")), Some("https://example.test/a"));
        assert_eq!(openable_link(&menu_with("HTTPS://example.test/a")), Some("HTTPS://example.test/a"));
        assert_eq!(openable_link(&menu_with("HTTP://example.test/a")), Some("HTTP://example.test/a"));
        for blocked in [
            "file:///C:/Windows/win.ini",
            "FILE:///etc/passwd",
            "wooble://settings",
            "WOOBLE://passwords",
            "javascript:alert(1)",
            "data:text/html,<script>",
            "blob:https://example.test/123",
            "about:blank",
        ] {
            assert_eq!(openable_link(&menu_with(blocked)), None, "{blocked}");
        }
    }
}
