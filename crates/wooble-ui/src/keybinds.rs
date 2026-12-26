//! Keybinding chord parser and egui input dispatcher.

use egui::{Context, Event, Key, Modifiers};
use wooble_core::BrowserCore;
use wooble_types::{Action, ScriptEngine};

enum NavigationShortcut {
    Action(Action),
    Zoom(Option<i16>),
    SwitchTabIndex(usize),
    ExitFullscreen,
}

/// Dispatch browser shortcuts left unhandled by the user's Wooble Lang bindings.
pub(crate) fn dispatch_navigation(
    ctx: &Context,
    core: &mut BrowserCore,
    script: &dyn ScriptEngine,
) {
    let mut shortcuts = Vec::new();
    ctx.input_mut(|input| {
        input.events.retain(|event| {
            let Event::Key {
                key,
                physical_key,
                pressed,
                repeat,
                modifiers,
            } = event
            else {
                return true;
            };
            let shortcut = if modifiers.is_none() && *key == Key::Escape && core.page_fullscreen_tab.is_some() {
                Some(NavigationShortcut::ExitFullscreen)
            } else {
                built_in(*modifiers, *key, *physical_key)
            };
            if let Some(shortcut) = shortcut {
                if *pressed && (!repeat || matches!(shortcut, NavigationShortcut::Zoom(_))) {
                    shortcuts.push(shortcut);
                }
                false
            } else {
                true
            }
        });
    });
    for shortcut in shortcuts {
        match shortcut {
            NavigationShortcut::Action(action) => core.apply_action(action, script),
            NavigationShortcut::Zoom(step) => core.change_page_zoom(step),
            NavigationShortcut::SwitchTabIndex(idx) => core.activate_workspace_tab_index(idx),
            NavigationShortcut::ExitFullscreen => {
                if let Some(tab_id) = core.page_fullscreen_tab.take() {
                    core.engine.exit_fullscreen(tab_id);
                }
            }
        }
    }
}

fn built_in(modifiers: Modifiers, key: Key, physical_key: Option<Key>) -> Option<NavigationShortcut> {
    if modifiers.matches_exact(Modifiers::COMMAND) {
        match key {
            Key::L => Some(NavigationShortcut::Action(Action::FocusAddressBar)),
            Key::R => Some(NavigationShortcut::Action(Action::Reload)),
            Key::H => Some(NavigationShortcut::Action(Action::OpenHistory)),
            Key::Equals | Key::Plus => Some(NavigationShortcut::Zoom(Some(10))),
            Key::Minus => Some(NavigationShortcut::Zoom(Some(-10))),
            Key::Num0 => Some(NavigationShortcut::Zoom(None)),
            Key::Num1 => Some(NavigationShortcut::SwitchTabIndex(0)),
            Key::Num2 => Some(NavigationShortcut::SwitchTabIndex(1)),
            Key::Num3 => Some(NavigationShortcut::SwitchTabIndex(2)),
            Key::Num4 => Some(NavigationShortcut::SwitchTabIndex(3)),
            Key::Num5 => Some(NavigationShortcut::SwitchTabIndex(4)),
            Key::Num6 => Some(NavigationShortcut::SwitchTabIndex(5)),
            Key::Num7 => Some(NavigationShortcut::SwitchTabIndex(6)),
            Key::Num8 => Some(NavigationShortcut::SwitchTabIndex(7)),
            Key::Num9 => Some(NavigationShortcut::SwitchTabIndex(usize::MAX)),
            Key::Tab => Some(NavigationShortcut::Action(Action::NextTab)),
            _ => match physical_key {
                Some(Key::L) => Some(NavigationShortcut::Action(Action::FocusAddressBar)),
                Some(Key::R) => Some(NavigationShortcut::Action(Action::Reload)),
                Some(Key::H) => Some(NavigationShortcut::Action(Action::OpenHistory)),
                _ => None,
            },
        }
    } else if modifiers.matches_exact(Modifiers::ALT) {
        match key {
            Key::ArrowLeft => Some(NavigationShortcut::Action(Action::Back)),
            Key::ArrowRight => Some(NavigationShortcut::Action(Action::Forward)),
            Key::R => Some(NavigationShortcut::Action(Action::ToggleReaderMode)),
            _ => match physical_key {
                Some(Key::R) => Some(NavigationShortcut::Action(Action::ToggleReaderMode)),
                _ => None,
            },
        }
    } else if modifiers.is_none() && key == Key::F5 {
        Some(NavigationShortcut::Action(Action::Reload))
    } else if modifiers.matches_exact(Modifiers::SHIFT) && key == Key::Escape {
        Some(NavigationShortcut::Action(Action::ToggleTaskManager))
    } else if modifiers.matches_exact(Modifiers::COMMAND | Modifiers::SHIFT) {
        match key {
            Key::Equals | Key::Plus => Some(NavigationShortcut::Zoom(Some(10))),
            Key::T => Some(NavigationShortcut::Action(Action::ReopenClosedTab)),
            Key::O => Some(NavigationShortcut::Action(Action::OpenBookmarks)),
            Key::Tab => Some(NavigationShortcut::Action(Action::PrevTab)),
            _ => match physical_key {
                Some(Key::T) => Some(NavigationShortcut::Action(Action::ReopenClosedTab)),
                Some(Key::O) => Some(NavigationShortcut::Action(Action::OpenBookmarks)),
                _ => None,
            },
        }
    } else {
        None
    }
}

/// The browser itself uses this shortcut for something else than `action`.
pub(crate) fn taken_by_browser(modifiers: Modifiers, key: Key, action: &Action) -> bool {
    // The find bar and the inspector look at the keys before the bindings do.
    if key == Key::F12 && modifiers.is_none() || key == Key::F && modifiers.matches_exact(Modifiers::COMMAND) {
        return true;
    }
    match built_in(modifiers, key, None) {
        Some(NavigationShortcut::Action(own)) => own != *action,
        other => other.is_some(),
    }
}

/// The text for a `bind`, which [`parse_chord`] reads back.
pub(crate) fn chord_text(modifiers: Modifiers, key: Key) -> String {
    let mut text = String::new();
    for (held, name) in [(modifiers.command || modifiers.ctrl, "Ctrl+"), (modifiers.alt, "Alt+"), (modifiers.shift, "Shift+")] {
        if held {
            text.push_str(name);
        }
    }
    text + key.name()
}

/// Parse a `.wbl` chord string such as `"Ctrl+K"`, `"Ctrl+Shift+H"`, or `"Alt+S"`. `None` when any part
/// of it is unknown or more than one primary key is specified.
pub fn parse_chord(chord: &str) -> Option<(Modifiers, Key)> {
    let mut modifiers = Modifiers::NONE;
    let mut key: Option<Key> = None;

    for raw_part in chord.split('+') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "cmd" | "command" | "super" | "meta" => {
                modifiers.command = true;
            }
            "shift" => {
                modifiers.shift = true;
            }
            "alt" | "opt" | "option" => {
                modifiers.alt = true;
            }
            token => {
                if key.is_some() {
                    return None;
                }
                key = Some(parse_key(token)?);
            }
        }
    }

    key.map(|k| (modifiers, k))
}

fn is_function_key(key: Key) -> bool {
    matches!(
        key,
        Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
    )
}

fn is_symbol_key(key: Key) -> bool {
    matches!(
        key,
        Key::Plus
            | Key::Equals
            | Key::Minus
            | Key::Slash
            | Key::Backslash
            | Key::Comma
            | Key::Period
            | Key::Colon
            | Key::Semicolon
            | Key::OpenBracket
            | Key::CloseBracket
            | Key::OpenCurlyBracket
            | Key::CloseCurlyBracket
            | Key::Backtick
            | Key::Pipe
            | Key::Questionmark
            | Key::Exclamationmark
            | Key::Quote
    )
}

/// Attempt to consume a matching keybinding chord from the current egui frame input.
pub fn consume_chord(ctx: &Context, chord: &str) -> bool {
    let Some((modifiers, key)) = parse_chord(chord) else {
        return false;
    };

    // Never steal unmodified typing while a text input has keyboard focus.
    // On the web viewport canvas (not a TextEdit), unmodified F1-F12 and Shift+Escape are allowed.
    let text_input_focused = ctx.text_edit_focused();
    let allow_without_cmd_alt = if text_input_focused {
        key == Key::Escape && modifiers.is_none()
    } else {
        key == Key::Escape || is_function_key(key)
    };
    if ctx.egui_wants_keyboard_input()
        && !modifiers.command
        && !modifiers.alt
        && !allow_without_cmd_alt
    {
        return false;
    }

    // Some layouts need Shift to type a punctuation symbol (e.g. Shift+= for '+').
    // Never relax Shift for arrows/navigation keys or when Alt is held (Windows AltGr = Ctrl+Alt).
    let is_symbol = is_symbol_key(key);
    let modifiers_match = |held: Modifiers| {
        if held.command != modifiers.command || held.alt != modifiers.alt {
            return false;
        }
        if held.shift == modifiers.shift {
            true
        } else {
            is_symbol && !modifiers.shift && held.shift && !held.alt
        }
    };

    ctx.input_mut(|input| {
        let mut fired = false;
        let mut consumed_any = false;
        input.events.retain(|event| {
            let Event::Key {
                key: event_key,
                modifiers: held,
                pressed: true,
                repeat,
                ..
            } = event
            else {
                return true;
            };
            if *event_key == key && modifiers_match(*held) {
                consumed_any = true;
                if !*repeat {
                    fired = true;
                }
                false
            } else {
                true
            }
        });
        if consumed_any {
            let symbol = key.symbol_or_name();
            if symbol.chars().count() == 1 {
                input.events.retain(|event| match event {
                    Event::Text(text) => !text.eq_ignore_ascii_case(symbol),
                    _ => true,
                });
            }
        }
        fired
    })
}

fn parse_key(token: &str) -> Option<Key> {
    match token {
        "a" => Some(Key::A),
        "b" => Some(Key::B),
        "c" => Some(Key::C),
        "d" => Some(Key::D),
        "e" => Some(Key::E),
        "f" => Some(Key::F),
        "g" => Some(Key::G),
        "h" => Some(Key::H),
        "i" => Some(Key::I),
        "j" => Some(Key::J),
        "k" => Some(Key::K),
        "l" => Some(Key::L),
        "m" => Some(Key::M),
        "n" => Some(Key::N),
        "o" => Some(Key::O),
        "p" => Some(Key::P),
        "q" => Some(Key::Q),
        "r" => Some(Key::R),
        "s" => Some(Key::S),
        "t" => Some(Key::T),
        "u" => Some(Key::U),
        "v" => Some(Key::V),
        "w" => Some(Key::W),
        "x" => Some(Key::X),
        "y" => Some(Key::Y),
        "z" => Some(Key::Z),
        "0" => Some(Key::Num0),
        "=" | "equals" => Some(Key::Equals),
        "-" | "minus" => Some(Key::Minus),
        "plus" => Some(Key::Plus),
        "1" => Some(Key::Num1),
        "2" => Some(Key::Num2),
        "3" => Some(Key::Num3),
        "4" => Some(Key::Num4),
        "5" => Some(Key::Num5),
        "6" => Some(Key::Num6),
        "7" => Some(Key::Num7),
        "8" => Some(Key::Num8),
        "9" => Some(Key::Num9),
        "tab" => Some(Key::Tab),
        "enter" | "return" => Some(Key::Enter),
        "esc" | "escape" => Some(Key::Escape),
        "space" => Some(Key::Space),
        "backspace" => Some(Key::Backspace),
        "delete" | "del" => Some(Key::Delete),
        "left" | "arrowleft" => Some(Key::ArrowLeft),
        "right" | "arrowright" => Some(Key::ArrowRight),
        "up" | "arrowup" => Some(Key::ArrowUp),
        "down" | "arrowdown" => Some(Key::ArrowDown),
        "f1" => Some(Key::F1),
        "f2" => Some(Key::F2),
        "f3" => Some(Key::F3),
        "f4" => Some(Key::F4),
        "f5" => Some(Key::F5),
        "f6" => Some(Key::F6),
        "f7" => Some(Key::F7),
        "f8" => Some(Key::F8),
        "f9" => Some(Key::F9),
        "f10" => Some(Key::F10),
        "f11" => Some(Key::F11),
        "f12" => Some(Key::F12),
        "/" | "slash" => Some(Key::Slash),
        "," | "comma" => Some(Key::Comma),
        "." | "period" => Some(Key::Period),
        "[" | "openbracket" => Some(Key::OpenBracket),
        "]" | "closebracket" => Some(Key::CloseBracket),
        _ => Key::ALL.iter().find(|key| key.name().eq_ignore_ascii_case(token)).copied(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wooble_engine::{BackendKind, create_default_backend};
    use wooble_lang::WoobleRuntime;
    use wooble_types::tr;

    fn press(ctx: &Context, key: Key, modifiers: Modifiers, mut run: impl FnMut(&mut egui::Ui)) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events: vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            },
            |ui| run(ui),
        );
        output.textures_delta.clear();
    }

    #[test]
    fn every_key_can_be_written_and_read_back() {
        for &key in Key::ALL {
            let modifiers = Modifiers::COMMAND | Modifiers::ALT;
            assert_eq!(parse_chord(&chord_text(modifiers, key)), Some((modifiers, key)), "{key:?}");
        }
        assert_eq!((parse_chord("Ctrl+Shft+K"), parse_chord("Ctrl+Kk"), parse_chord("Ctrl")), (None, None, None));
    }

    #[test]
    fn a_chord_ignores_presses_with_extra_modifiers() {
        let shift = Modifiers::COMMAND | Modifiers::SHIFT;
        for (key, held, chord, expected) in [
            (Key::T, shift, "Ctrl+T", false),
            (Key::T, shift, "Ctrl+Shift+T", true),
            (Key::T, Modifiers::COMMAND, "Ctrl+T", true),
            (Key::Plus, shift, "Ctrl+Plus", true),
        ] {
            let ctx = Context::default();
            let mut fired = false;
            press(&ctx, key, held, |ui| fired |= consume_chord(ui.ctx(), chord));
            assert_eq!(fired, expected, "{chord}");
        }
    }

    #[test]
    fn address_bar_enter_navigates() {
        let ctx = Context::default();
        let script = WoobleRuntime::default_runtime();
        let mut core = BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        core.open_tab("wooble://start", &script);
        let mut url = String::new();
        let mut synced_id = None;
        let mut synced_url = String::new();
        let mut render = |ui: &mut egui::Ui| {
            dispatch_navigation(ui.ctx(), &mut core, &script);
            let stats = core.stats();
            crate::topbar::render_topbar(ui, &mut core, &script, &stats,
                &crate::theme::UiPalette::from_theme(script.theme()),
                &mut url, &mut synced_id, &mut synced_url);
        };
        press(&ctx, Key::L, Modifiers::COMMAND, &mut render);
        drop(render);
        url = "https://example.org".into();
        press(&ctx, Key::Enter, Modifiers::NONE, |ui| {
            let stats = core.stats();
            crate::topbar::render_topbar(ui, &mut core, &script, &stats,
                &crate::theme::UiPalette::from_theme(script.theme()),
                &mut url, &mut synced_id, &mut synced_url);
        });
        assert_eq!(core.active_tab().unwrap().url, "https://example.org");
    }

    #[test]
    fn ctrl_l_focuses_and_selects_the_address_in_zen_mode() {
        let ctx = Context::default();
        let script = WoobleRuntime::default_runtime();
        let mut core = BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        core.zen_mode = true;
        core.open_tab("https://example.test", &script);
        let mut url = String::new();
        let mut synced_id = None;
        let mut synced_url = String::new();
        press(&ctx, Key::L, Modifiers::COMMAND, |ui| {
            dispatch_navigation(ui.ctx(), &mut core, &script);
            let stats = core.stats();
            crate::topbar::render_topbar(
                ui,
                &mut core,
                &script,
                &stats,
                &crate::theme::UiPalette::from_theme(script.theme()),
                &mut url,
                &mut synced_id,
                &mut synced_url,
            );
        });
        let address = egui::Id::unique("wooble_address_bar");
        assert!(ctx.memory(|memory| memory.has_focus(address)));
        let state = egui::TextEdit::load_state(&ctx, address).unwrap();
        assert_eq!(
            state.cursor.char_range(),
            Some(egui::text::CCursorRange::select_all_str(&url)),
        );
    }

    #[test]
    fn servo_browser_shortcuts_context_menu_dialogs_and_forms() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::{Duration, Instant};

        let engine = create_default_backend();
        if engine.kind() != BackendKind::Servo {
            return;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let first = format!("{base}/first");
        let second = format!("{base}/second");
        let script = WoobleRuntime::default_runtime();
        let mut visits = [0; 2];
        let mut wait_for_page = |core: &mut BrowserCore,
                                 prefix: &str,
                                 width_ok: &dyn Fn(u32) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                while let Ok((mut stream, _)) = listener.accept() {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(1)))
                        .unwrap();
                    let mut request = BufReader::new(&mut stream);
                    let mut line = String::new();
                    if !matches!(request.read_line(&mut line), Ok(1..)) {
                        continue;
                    }
                    let route = match line.split_whitespace().nth(1) {
                        Some("/first") => Some((0, "first")),
                        Some("/second") => Some((1, "second")),
                        _ => None,
                    };
                    loop {
                        line.clear();
                        if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                            break;
                        }
                    }
                    let body = if let Some((index, name)) = route {
                        visits[index] += 1;
                        format!(
                            concat!(
                                "<body style='margin:0'><a style='display:block;height:80px' href='/first'>Link</a>",
                                "<div style='height:80px'>Plain text</div>",
                                "<script>onresize = () => document.title = '{name}{}:' + innerWidth; onresize();</script>",
                            ),
                            visits[index],
                            name = name,
                        )
                    } else {
                        String::new()
                    };
                    write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(), body
                    ).unwrap();
                }
                core.tick(&script);
                let tab = core.active_tab().unwrap();
                if let Some(width) = tab
                    .title
                    .strip_prefix(prefix)
                    .and_then(|value| value.parse::<u32>().ok())
                    && width_ok(width)
                    && core.engine.frame_buffer(tab.id).is_some()
                    && core
                        .engine
                        .view_info(tab.id)
                        .is_some_and(|view| view.loaded)
                {
                    return width;
                }
                assert!(
                    Instant::now() < deadline,
                    "expected {prefix}, got {}",
                    tab.title
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let ctx = Context::default();
        ctx.options_mut(|options| options.zoom_with_keyboard = false);
        let mut core = BrowserCore::new(engine);
        let tab_id = core.open_tab(&first, &script);
        wait_for_page(&mut core, "first1:", &|_| true);
        core.navigate_tab(tab_id, &second, &script);
        wait_for_page(&mut core, "second1:", &|_| true);
        let shortcut = |core: &mut BrowserCore, key, modifiers| {
            press(&ctx, key, modifiers, |ui| {
                dispatch_navigation(ui.ctx(), core, &script)
            });
        };
        shortcut(&mut core, Key::ArrowLeft, Modifiers::ALT);
        wait_for_page(&mut core, "first2:", &|_| true);
        assert_eq!(core.active_tab().unwrap().url, first);
        shortcut(&mut core, Key::ArrowRight, Modifiers::ALT);
        wait_for_page(&mut core, "second2:", &|_| true);
        assert_eq!(core.active_tab().unwrap().url, second);
        shortcut(&mut core, Key::F5, Modifiers::NONE);
        wait_for_page(&mut core, "second3:", &|_| true);
        shortcut(&mut core, Key::R, Modifiers::COMMAND);
        let initial_width = wait_for_page(&mut core, "second4:", &|_| true);

        shortcut(&mut core, Key::Equals, Modifiers::COMMAND);
        wait_for_page(&mut core, "second4:", &|width| width < initial_width);
        assert_eq!(core.active_tab().unwrap().zoom_percent, 110);
        shortcut(&mut core, Key::Minus, Modifiers::COMMAND);
        wait_for_page(&mut core, "second4:", &|width| width == initial_width);
        shortcut(&mut core, Key::Minus, Modifiers::COMMAND);
        wait_for_page(&mut core, "second4:", &|width| width > initial_width);
        shortcut(&mut core, Key::Num0, Modifiers::COMMAND);
        wait_for_page(&mut core, "second4:", &|width| width == initial_width);
        assert_eq!(core.active_tab().unwrap().zoom_percent, 100);
        assert_eq!(ctx.zoom_factor(), 1.0);

        use wooble_engine::{EngineInput, EngineModifiers, EngineMouseButton};
        let right_click = |core: &mut BrowserCore, y, expected_link: Option<&str>| {
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut next_click = Instant::now();
            loop {
                core.tick(&script);
                if let Some(menu) = core.engine.context_menu() {
                    assert_eq!(menu.tab_id, tab_id);
                    assert_eq!(menu.link_url.as_deref(), expected_link);
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "Servo did not present a context menu at y={y} on {}",
                    core.tab(tab_id).unwrap().url,
                );
                // A newly painted frame and its hit-test data can arrive on different ticks.
                if Instant::now() >= next_click {
                    core.send_input(tab_id, EngineInput::MouseMove { x: 20.0, y });
                    core.send_input(
                        tab_id,
                        EngineInput::MouseDown {
                            x: 20.0,
                            y,
                            button: EngineMouseButton::Right,
                            modifiers: EngineModifiers::default(),
                        },
                    );
                    core.send_input(
                        tab_id,
                        EngineInput::MouseUp {
                            x: 20.0,
                            y,
                            button: EngineMouseButton::Right,
                            modifiers: EngineModifiers::default(),
                        },
                    );
                    next_click = Instant::now() + Duration::from_millis(250);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        right_click(&mut core, 100.0, None);
        crate::page_menu::test_pick_item(&mut core, &script, tab_id, tr("Назад", "Back"));
        wait_for_page(&mut core, "first3:", &|_| true);
        right_click(&mut core, 100.0, None);
        crate::page_menu::test_pick_item(&mut core, &script, tab_id, tr("Вперёд", "Forward"));
        wait_for_page(&mut core, "second5:", &|_| true);

        right_click(&mut core, 20.0, Some(&first));
        let output =
            crate::page_menu::test_pick_item(&mut core, &script, tab_id, tr("Копировать ссылку", "Copy link"));
        assert!(
            output
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(first.clone()))
        );

        right_click(&mut core, 100.0, None);
        crate::page_menu::test_frame(
            &Context::default(),
            &mut core,
            &script,
            tab_id,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: Some(Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(core.engine.context_menu().is_none());

        right_click(&mut core, 20.0, Some(&first));
        crate::page_menu::test_pick_item(&mut core, &script, tab_id, tr("Открыть в новой вкладке", "Open in a new tab"));
        let link_tab = core.active_tab().unwrap();
        assert_ne!(link_tab.id, tab_id);
        assert_eq!(link_tab.url, first);
        assert_eq!(
            link_tab.workspace_id,
            core.tab(tab_id).unwrap().workspace_id
        );
        wait_for_page(&mut core, "first4:", &|_| true);

        core.activate_tab(tab_id);
        right_click(&mut core, 20.0, Some(&first));
        crate::page_menu::test_pick_item(&mut core, &script, tab_id, tr("Открыть в Split View", "Open in Split View"));
        assert_eq!(core.active_tab_id, Some(tab_id));
        let split = core.split_tab().unwrap();
        assert_eq!(split.url, first);
        assert!(core.engine.view_info(split.id).is_some());

        // Servo can only initialize its process-wide configuration once.
        crate::web_dialog::verify_dialogs_on_servo(&mut core, &script);
        crate::web_form::verify_forms_on_servo(&mut core, &script);
    }

    #[test]
    fn parses_standard_wbl_chords() {
        let (m, k) = parse_chord("Ctrl+K").unwrap();
        assert!(m.command && !m.shift && !m.alt);
        assert_eq!(k, Key::K);

        let (m, k) = parse_chord("Ctrl+Shift+H").unwrap();
        assert!(m.command && m.shift && !m.alt);
        assert_eq!(k, Key::H);

        let (m, k) = parse_chord("Alt+S").unwrap();
        assert!(!m.command && !m.shift && m.alt);
        assert_eq!(k, Key::S);

        let (m, k) = parse_chord("Ctrl+Shift+Z").unwrap();
        assert!(m.command && m.shift);
        assert_eq!(k, Key::Z);

        assert!(parse_chord("Ctrl+").is_none());
        assert!(parse_chord("Ctrl+A+B").is_none());
        assert!(parse_chord("A+B").is_none());
    }

    #[test]
    fn arrows_altgr_repeat_and_function_keys_behave_accurately() {
        let ctx = Context::default();

        // ArrowLeft must NOT be treated as a symbol: Ctrl+Left must never steal Ctrl+Shift+Left.
        let mut fired = false;
        press(&ctx, Key::ArrowLeft, Modifiers::COMMAND | Modifiers::SHIFT, |ui| {
            fired |= consume_chord(ui.ctx(), "Ctrl+Left");
        });
        assert!(!fired, "Ctrl+Left must not consume Ctrl+Shift+Left");

        // Windows AltGr (Ctrl+Alt) must NOT misfire a Ctrl+Plus chord.
        let mut fired = false;
        press(&ctx, Key::Plus, Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, |ui| {
            fired |= consume_chord(ui.ctx(), "Ctrl+Plus");
        });
        assert!(!fired, "AltGr must not misfire Ctrl+Plus");

        // Key repeat must NOT fire consume_chord (prevents holding Ctrl+W from closing many tabs).
        let repeat_ctx = Context::default();
        let mut first_fired = false;
        press(&repeat_ctx, Key::W, Modifiers::COMMAND, |ui| {
            first_fired |= consume_chord(ui.ctx(), "Ctrl+W");
        });
        assert!(first_fired, "initial press should fire chord");
        // Second press while W is still held causes egui to mark the event as `repeat: true`.
        let mut repeat_fired = false;
        press(&repeat_ctx, Key::W, Modifiers::COMMAND, |ui| {
            repeat_fired |= consume_chord(ui.ctx(), "Ctrl+W");
        });
        assert!(!repeat_fired, "repeat key event must not fire chord");

        // Unmodified F2 and Shift+Escape work when a non-TextEdit canvas has focus.
        let canvas_id = egui::Id::unique("test_web_canvas");
        ctx.memory_mut(|m| m.request_focus(canvas_id));
        let mut f2_fired = false;
        press(&ctx, Key::F2, Modifiers::NONE, |ui| {
            f2_fired |= consume_chord(ui.ctx(), "F2");
        });
        assert!(f2_fired, "F2 should work while web canvas has focus");

        let mut shift_esc_fired = false;
        press(&ctx, Key::Escape, Modifiers::SHIFT, |ui| {
            shift_esc_fired |= consume_chord(ui.ctx(), "Shift+Escape");
        });
        assert!(shift_esc_fired, "Shift+Escape should work while web canvas has focus");

        // Matching Event::Text is consumed alongside the key chord.
        let text_ctx = Context::default();
        let mut remaining_text = false;
        let mut out = text_ctx.run_ui(
            egui::RawInput {
                events: vec![
                    Event::Key {
                        key: Key::Plus,
                        physical_key: Some(Key::Plus),
                        pressed: true,
                        repeat: false,
                        modifiers: Modifiers::COMMAND,
                    },
                    Event::Text("+".into()),
                ],
                ..Default::default()
            },
            |ui| {
                assert!(consume_chord(ui.ctx(), "Ctrl+Plus"));
                remaining_text = ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Text(_))));
            },
        );
        out.textures_delta.clear();
        assert!(!remaining_text, "matching Event::Text should be consumed with the chord");
    }
}
