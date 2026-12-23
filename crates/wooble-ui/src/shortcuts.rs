//! The shortcuts of the settings page. A shortcut is set by pressing its keys.

use egui::{Context, Event, Key, Modifiers, RichText, Ui};
use wooble_lang::edit;
use wooble_types::{Action, KeyBinding, LangDiagnostic, ScriptEngine, tr};

use crate::icons::{self, Icon};
use crate::keybinds::{chord_text, parse_chord, taken_by_browser};
use crate::theme::UiPalette;

/// An action that can be given a shortcut here.
struct Known {
    action: Action,
    /// How `.wbl` calls it.
    code: &'static str,
    label: &'static str,
    /// Works without a `bind`.
    built_in: &'static str,
}

fn known_actions() -> Vec<Known> {
    [
        (Action::TogglePalette, "palette.toggle()", tr("Палитра команд", "Command palette"), ""),
        (Action::NewTab, "tabs.new()", tr("Новая вкладка", "New tab"), ""),
        (Action::CloseTab, "tabs.close()", tr("Закрыть вкладку", "Close the tab"), ""),
        (Action::ReopenClosedTab, "tabs.reopen()", tr("Вернуть закрытую вкладку", "Reopen the closed tab"), "Ctrl+Shift+T"),
        (Action::NextTab, "tabs.next()", tr("Следующая вкладка", "Next tab"), "Ctrl+Tab"),
        (Action::PrevTab, "tabs.prev()", tr("Предыдущая вкладка", "Previous tab"), "Ctrl+Shift+Tab"),
        (Action::TogglePin, "tabs.pin_toggle()", tr("Закрепить вкладку", "Pin the tab"), ""),
        (Action::HibernateCurrent, "tabs.hibernate()", tr("Усыпить вкладку", "Put the tab to sleep"), ""),
        (Action::HibernateOthers, "tabs.hibernate_others()", tr("Усыпить остальные вкладки", "Put the other tabs to sleep"), ""),
        (Action::FocusAddressBar, "nav.focus_url()", tr("Адресная строка", "Address bar"), "Ctrl+L"),
        (Action::Reload, "nav.reload()", tr("Обновить страницу", "Reload the page"), "Ctrl+R"),
        (Action::Back, "nav.back()", tr("Назад", "Back"), "Alt+Left"),
        (Action::Forward, "nav.forward()", tr("Вперёд", "Forward"), "Alt+Right"),
        (Action::OpenHistory, "nav.history()", tr("История", "History"), "Ctrl+H"),
        (Action::OpenBookmarks, "nav.bookmarks()", tr("Закладки", "Bookmarks"), "Ctrl+Shift+O"),
        (Action::ToggleReaderMode, "view.reader_toggle()", tr("Режим чтения", "Reader mode"), "Alt+R"),
        (Action::ToggleSplitView, "view.split_toggle()", tr("Две страницы рядом", "Two pages side by side"), ""),
        (Action::ToggleSidebar, "view.sidebar_toggle()", tr("Боковая панель", "Sidebar"), ""),
        (Action::ToggleZenMode, "view.zen_toggle()", tr("Только страница", "Page only"), ""),
        (Action::ToggleTaskManager, "view.task_manager()", tr("Диспетчер задач", "Task manager"), "Shift+Esc"),
        (Action::TogglePrivateWorkspace, "workspace.private_toggle()", tr("Приватное пространство", "Private workspace"), ""),
        (Action::ToggleConfigEditor, "config.toggle()", tr("Настройки", "Settings"), ""),
    ]
    .map(|(action, code, label, built_in)| Known { action, code, label, built_in })
    .into()
}

fn label(action: &Action) -> String {
    match action {
        Action::OpenUrl(url) => tr!("Открыть {url}", "Open {url}"),
        Action::OpenWorkspace(name) => tr!("Пространство {name}", "Workspace {name}"),
        _ => {
            let known = known_actions().into_iter().find(|known| known.action == *action);
            known.map_or(tr("Своё действие", "Your own action"), |known| known.label).to_owned()
        }
    }
}

/// Shortcuts of the script with a mistake in the keys: they never fire.
pub(crate) fn bad_chords(script: &dyn ScriptEngine) -> Vec<String> {
    let bad = script.bindings().iter().filter(|binding| parse_chord(&binding.chord).is_none());
    bad.map(|binding| binding.chord.clone()).collect()
}

pub(crate) fn bad_chord_message(chord: &str) -> String {
    tr!("Сочетание «{chord}» не сработает: в нём есть неизвестная клавиша", "The shortcut “{chord}” will not work: it has an unknown key")
}

#[derive(Debug, PartialEq)]
pub(crate) enum ShortcutEdit {
    Add { chord: String, code: &'static str },
    Change { old: String, new: String },
    Remove(String),
}

impl ShortcutEdit {
    /// The new source, or `None` if the shortcut comes from an imported file.
    pub(crate) fn apply(&self, source: &str) -> Result<Option<String>, Vec<LangDiagnostic>> {
        match self {
            Self::Add { chord, code } => edit::with_bind(source, chord, code).map(Some),
            Self::Change { old, new } => edit::with_chord(source, old, Some(new)),
            Self::Remove(chord) => edit::with_chord(source, chord, None),
        }
    }
}

struct Recording {
    /// The keys in the file now, if the action has any.
    old: Option<String>,
    action: Action,
    code: &'static str,
    /// Why the last pressed keys do not fit.
    problem: Option<String>,
}

#[derive(Default)]
pub(crate) struct Shortcuts {
    recording: Option<Recording>,
    pub(crate) edit: Option<ShortcutEdit>,
}

impl Shortcuts {
    /// While a shortcut is being set, take every key press before anything else reacts to it.
    pub(crate) fn capture(&mut self, ctx: &Context, visible: bool, script: &dyn ScriptEngine) {
        if !visible {
            self.recording = None;
        }
        let Some(recording) = &mut self.recording else { return };
        let mut pressed = None;
        ctx.input_mut(|input| {
            input.events.retain(|event| match event {
                Event::Key { key, pressed: down, repeat, modifiers, .. } => {
                    if *down && !repeat && !is_modifier(*key) {
                        pressed = Some((*modifiers, *key));
                    }
                    false
                }
                _ => !matches!(event, Event::Text(_) | Event::Copy | Event::Cut | Event::Paste(_)),
            });
        });
        let Some((modifiers, key)) = pressed else { return };
        let new = chord_text(modifiers, key);
        if new == "Escape" || recording.old.as_deref().and_then(canonical).as_ref() == Some(&new) {
            self.recording = None;
            return;
        }
        recording.problem = problem(modifiers, key, recording, script.bindings());
        if recording.problem.is_none() {
            self.edit = Some(match recording.old.take() {
                Some(old) => ShortcutEdit::Change { old, new },
                None => ShortcutEdit::Add { chord: new, code: recording.code },
            });
            self.recording = None;
        }
    }

    pub(crate) fn rows(&mut self, ui: &mut Ui, script: &dyn ScriptEngine, palette: &UiPalette) {
        let known = known_actions();
        let mut rows: Vec<(String, &Action, &'static str, Option<&str>, &str)> = Vec::new();
        for action in &known {
            let before = rows.len();
            for binding in script.bindings().iter().filter(|binding| binding.action == action.action) {
                rows.push((action.label.into(), &action.action, action.code, Some(&binding.chord), ""));
            }
            if rows.len() == before {
                rows.push((action.label.into(), &action.action, action.code, None, action.built_in));
            }
        }
        for binding in script.bindings().iter().filter(|binding| known.iter().all(|known| known.action != binding.action)) {
            rows.push((label(&binding.action), &binding.action, "", Some(&binding.chord), ""));
        }
        egui::Grid::new("wooble_shortcut_grid").num_columns(3).spacing([12.0, 6.0]).show(ui, |ui| {
            for (index, (label, action, code, chord, built_in)) in rows.into_iter().enumerate() {
                ui.push_id(index, |ui| {
                    ui.set_max_width(190.0);
                    ui.add(egui::Label::new(&label).truncate());
                });
                let active = self.recording.as_ref().is_some_and(|now| now.action == *action && now.old.as_deref() == chord);
                let text = match chord {
                    _ if active => RichText::new(tr("Нажмите клавиши…", "Press the keys…")).color(palette.accent),
                    Some(chord) if parse_chord(chord).is_none() => RichText::new(chord).color(palette.danger),
                    Some(chord) => RichText::new(chord),
                    None if built_in.is_empty() => RichText::new(tr("Задать", "Set")).color(palette.muted),
                    None => RichText::new(built_in).color(palette.muted),
                };
                let mut button = ui.push_id(index, |ui| ui.button(text)).inner;
                button = button.on_hover_text(tr("Нажмите, а затем введите сочетание на клавиатуре", "Click, then press the keys"));
                if button.clicked() {
                    let old = chord.map(str::to_owned);
                    self.recording = (!active).then(|| Recording { old, action: action.clone(), code, problem: None });
                } else if active && button.clicked_elsewhere() {
                    self.recording = None;
                }
                if let Some(chord) = chord {
                    let remove = ui.push_id(index, |ui| {
                        icons::button(ui, Icon::Close, 22.0, true, false, palette, tr("Убрать сочетание", "Remove the shortcut"))
                    });
                    if remove.inner.clicked() {
                        self.edit = Some(ShortcutEdit::Remove(chord.to_owned()));
                    }
                }
                ui.end_row();
                if let Some(problem) = self.recording.as_ref().filter(|_| active).and_then(|now| now.problem.as_ref()) {
                    ui.label("");
                    ui.label(RichText::new(problem).small().color(palette.danger));
                    ui.end_row();
                }
            }
        });
    }
}

fn canonical(chord: &str) -> Option<String> {
    parse_chord(chord).map(|(modifiers, key)| chord_text(modifiers, key))
}

fn is_modifier(key: Key) -> bool {
    ["Shift", "Control", "Alt", "Super"].iter().any(|name| key.name().starts_with(name))
}

fn problem(modifiers: Modifiers, key: Key, recording: &Recording, bindings: &[KeyBinding]) -> Option<String> {
    let is_function_key = key.name().strip_prefix('F').is_some_and(|number| number.parse::<u8>().is_ok());
    if !modifiers.command && !modifiers.alt && !is_function_key && !(modifiers.shift && key == Key::Escape) {
        return Some(tr("Добавьте Ctrl или Alt, иначе клавиша не будет печатать", "Add Ctrl or Alt, or the key could no longer type").into());
    }
    let chord = chord_text(modifiers, key);
    let same = bindings.iter().find(|binding| {
        Some(&binding.chord) != recording.old.as_ref() && canonical(&binding.chord).as_ref() == Some(&chord)
    });
    if let Some(binding) = same {
        let name = label(&binding.action);
        return Some(tr!("{chord} уже занято: {name}", "{chord} is taken: {name}"));
    }
    taken_by_browser(modifiers, key, &recording.action)
        .then(|| tr!("{chord} нужно самому браузеру", "The browser itself needs {chord}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wooble_lang::WoobleRuntime;

    #[test]
    fn known_actions_match_the_language_and_the_built_in_keys() {
        for known in known_actions() {
            let script = WoobleRuntime::compile(&format!("bind \"F2\" => {}", known.code)).unwrap();
            assert_eq!(script.bindings()[0].action, known.action);
            if let Some((modifiers, key)) = parse_chord(known.built_in) {
                assert!(!taken_by_browser(modifiers, key, &known.action), "{}", known.code);
                assert!(taken_by_browser(modifiers, key, &Action::BlockRequest), "{}", known.code);
            } else {
                assert!(known.built_in.is_empty());
            }
        }
    }

    #[test]
    fn pressed_keys_become_a_shortcut_unless_they_are_taken() {
        let source = "bind \"ctrl+j\" => tabs.new()\nbind \"Alt+S\" => view.split_toggle()\n";
        let script = WoobleRuntime::compile(source).unwrap();
        let ctx = Context::default();
        let mut state = Shortcuts::default();
        let mut press = |old: Option<&str>, modifiers, key| {
            let old = old.map(str::to_owned);
            state.recording = Some(Recording { old, action: Action::NewTab, code: "tabs.new()", problem: None });
            let event = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            let input = egui::RawInput { events: vec![event(true), event(false)], ..Default::default() };
            let mut left = 0;
            let mut output = ctx.run_ui(input, |ui| {
                state.capture(ui.ctx(), true, &script);
                left += ui.input(|input| input.events.len());
            });
            output.textures_delta.clear();
            assert_eq!(left, 0);
            (state.edit.take(), state.recording.take().map(|now| now.problem.is_some()))
        };
        let ctrl = Modifiers::COMMAND | Modifiers::CTRL;
        let change = ShortcutEdit::Change { old: "ctrl+j".into(), new: "Ctrl+Shift+J".into() };
        assert_eq!(press(Some("ctrl+j"), ctrl | Modifiers::SHIFT, Key::J), (Some(change), None));
        assert_eq!(press(None, Modifiers::NONE, Key::F2), (Some(ShortcutEdit::Add { chord: "F2".into(), code: "tabs.new()" }), None));
        for (modifiers, key) in [(Modifiers::ALT, Key::S), (Modifiers::NONE, Key::A), (ctrl, Key::F), (ctrl, Key::L)] {
            assert_eq!(press(Some("ctrl+j"), modifiers, key), (None, Some(true)), "{key:?}");
        }
        assert_eq!(press(Some("ctrl+j"), ctrl, Key::ShiftLeft), (None, Some(false)));
        assert_eq!(press(Some("ctrl+j"), ctrl, Key::J), (None, None));
        assert_eq!(press(Some("ctrl+j"), Modifiers::NONE, Key::Escape), (None, None));
    }
}
