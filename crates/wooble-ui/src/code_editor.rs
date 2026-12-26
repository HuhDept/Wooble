//! The `.wbl` text field of the settings: colors, mistakes while typing, and words to choose from.

use std::hash::{Hash, Hasher};

use egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use egui::{Color32, FontId, Id, Key, Modifiers, Order, Rect, RichText, Stroke, TextEdit, Ui, Vec2};
use wooble_lang::lexer::{Token, TokenKind, tokenize_unfinished};
use wooble_types::LangDiagnostic;

use crate::theme::{UiPalette, is_dark_color, to_color32};

const DECLARATIONS: &[&str] = &[
    "theme \"", "memory {", "status_bar {", "site \"", "workspace \"", "on request where ", "on tab.open where ", "on tab.idle(3m) where ",
    "bind \"", "command \"", "search \"", "let ", "import \"", "blocklist \"",
];
const THEME: &[&str] = &["bg: ", "surface: ", "fg: ", "muted: ", "accent: ", "border: ", "radius: ", "font_size: ", "tabs: ", "topbar: "];
const MEMORY: &[&str] = &["hibernate_after: ", "ram_budget: ", "max_active_tabs: ", "keep_alive: ", "suspend_media_in_bg: "];
const STATUS_BAR: &[&str] = &["memory: ", "downloads: ", "shield: "];
const SITE: &[&str] = &["zoom: ", "js: ", "css: ", "script: ", "sleep: ", "renderer: ", "user_agent: "];
const WORKSPACE: &[&str] = &["color: "];
/// Actions of `bind` and `command`.
const COMMANDS: &[&str] = &[
    "tabs.open(\"", "tabs.new()", "tabs.close()", "tabs.reopen()", "tabs.next()", "tabs.prev()", "tabs.pin_toggle()", "tabs.hibernate()",
    "tabs.hibernate_others()", "tab.set_zoom(", "tab.set_js(", "tab.inject_css(\"", "tab.inject_js(\"", "workspace.open(\"",
    "workspace.private_toggle()", "nav.back()", "nav.forward()", "nav.reload()", "nav.focus_url()", "nav.history()", "nav.bookmarks()",
    "palette.toggle()", "config.toggle()", "view.split_toggle()", "view.sidebar_toggle()", "view.zen_toggle()", "view.reader_toggle()",
    "view.task_manager()", "notify(\"",
];
const ON_REQUEST: &[&str] = &["block()", "allow()", "redirect(\"", "url.strip_tracking()", "notify(\"", "if ", "else "];
const ON_TAB: &[&str] = &[
    "tab.set_zoom(", "tab.set_js(", "tab.inject_css(\"", "tab.inject_js(\"", "tab.set_user_agent(\"", "tab.set_renderer(", "tab.hibernate()",
    "notify(\"", "if ", "else ",
];
const REQUEST_VALUES: &[&str] = &["host", "url", "path", "resource_type", "is_third_party"];
const TAB_VALUES: &[&str] = &["host", "url", "path", "tab.title", "tab.audio", "tab.pinned", "tab.js", "tab.idle_secs"];
const METHODS: &[&str] = &["in_domain(\"", "matches(\"", "contains(\"", "starts_with(\"", "ends_with(\"", "replace(\"", "is_tracker()"];
const MAX_SHOWN: usize = 8;

#[derive(Default)]
pub(crate) struct CodeEditor {
    /// The colored text and the hash of what it was made from.
    job: Option<(u64, LayoutJob)>,
    suggestions: Vec<&'static str>,
    selected: usize,
    /// Byte offsets of the word before the text cursor.
    word: std::ops::Range<usize>,
    cursor: Option<Rect>,
    /// Signature of the last text observed by this editor, to drop stale suggestions on external edits.
    last_text_sig: Option<(u64, usize)>,
}

fn text_sig(text: &str) -> (u64, usize) {
    let mut hasher = std::hash::DefaultHasher::new();
    text.hash(&mut hasher);
    (hasher.finish(), text.len())
}

impl CodeEditor {
    pub(crate) fn clear_suggestions(&mut self) {
        self.suggestions.clear();
        self.word = 0..0;
        self.selected = 0;
    }

    /// Changes of the text refresh `diagnostics`.
    pub(crate) fn show(&mut self, ui: &mut Ui, size: Vec2, text: &mut String, diagnostics: &mut Vec<LangDiagnostic>, palette: &UiPalette) {
        let id = Id::unique("wooble_code_editor");
        let sig = text_sig(text);
        if self.last_text_sig != Some(sig) {
            self.clear_suggestions();
            self.last_text_sig = Some(sig);
        }
        let mut chosen = None;
        if !self.suggestions.is_empty() && ui.memory(|memory| memory.has_focus(id)) {
            let count = self.suggestions.len();
            ui.input_mut(|input| {
                if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    self.selected = (self.selected + 1) % count;
                }
                if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    self.selected = (self.selected + count - 1) % count;
                }
                if input.consume_key(Modifiers::NONE, Key::Tab) || input.consume_key(Modifiers::NONE, Key::Enter) {
                    chosen = Some(self.selected);
                }
                if input.consume_key(Modifiers::NONE, Key::Escape) {
                    self.suggestions.clear();
                }
            });
        }
        let clicked = self.popup(ui, id, palette);
        if let Some(word) = chosen.or(clicked).and_then(|index| self.suggestions.get(index)) {
            let word = *word;
            self.insert(ui, id, text, word);
            *diagnostics = wooble_lang::check(text);
            self.last_text_sig = Some(text_sig(text));
        }

        let mut layouter = |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap: f32| {
            let font = egui::TextStyle::Monospace.resolve(ui.style());
            let mut hasher = std::hash::DefaultHasher::new();
            (
                buffer.as_str(),
                wrap.to_bits(),
                font.size.to_bits(),
                palette.fg,
                palette.accent,
                palette.success,
                palette.warning,
                palette.muted,
                palette.danger,
            )
                .hash(&mut hasher);
            diagnostics.iter().for_each(|problem| problem.line.hash(&mut hasher));
            let key = hasher.finish();
            if self.job.as_ref().is_none_or(|(made, _)| *made != key) {
                let mut job = highlight(buffer.as_str(), diagnostics, palette, font);
                job.wrap.max_width = wrap;
                self.job = Some((key, job));
            }
            let job = self.job.as_ref().unwrap().1.clone();
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let output = TextEdit::multiline(text)
            .id(id)
            .code_editor()
            .frame(egui::Frame::NONE)
            .lock_focus(true)
            .min_size(size)
            .desired_width(size.x)
            .layouter(&mut layouter)
            .show(ui);
        let position = output.cursor_range.filter(|range| range.is_empty()).map(|range| range.primary);
        if output.response.response.changed() {
            *diagnostics = wooble_lang::check(text);
            let at = position.map_or(0, |cursor| byte_offset(text, cursor));
            (self.word, self.suggestions) = suggest(text, at);
            self.selected = 0;
            ui.ctx().request_repaint();
        } else if position.is_none_or(|cursor| byte_offset(text, cursor) != self.word.end) {
            // The cursor was moved away, or the field lost the focus. A click on a word also takes the focus.
            if !ui.input(|input| input.pointer.any_down() || input.pointer.any_released()) {
                self.suggestions.clear();
            }
        }
        self.last_text_sig = Some(text_sig(text));
        if let Some(cursor) = position {
            self.cursor = Some(output.galley.pos_from_cursor(cursor).translate(output.galley_pos.to_vec2()));
        }
    }

    fn popup(&self, ui: &Ui, id: Id, palette: &UiPalette) -> Option<usize> {
        let cursor = self.cursor.filter(|_| !self.suggestions.is_empty())?;
        let area = egui::Area::new(id.with("words")).order(Order::Foreground).fixed_pos(cursor.left_bottom() + Vec2::new(0.0, 2.0)).constrain(true);
        let shown = area.show(ui.ctx(), |ui| {
            let frame = egui::Frame::NONE.fill(palette.bg_deep).stroke(Stroke::new(1.0, palette.border));
            frame.corner_radius(palette.small_radius()).inner_margin(4).show(ui, |ui| {
                let mut clicked = None;
                for (index, word) in self.suggestions.iter().enumerate() {
                    let text = RichText::new(word.trim_end_matches(['"', ' ', '{'])).monospace();
                    if ui.selectable_label(index == self.selected, text).clicked() {
                        clicked = Some(index);
                    }
                }
                clicked
            })
        });
        shown.inner.inner
    }

    fn insert(&mut self, ui: &Ui, id: Id, text: &mut String, word: &str) {
        if self.word.start > self.word.end
            || self.word.end > text.len()
            || !text.is_char_boundary(self.word.start)
            || !text.is_char_boundary(self.word.end)
        {
            self.clear_suggestions();
            return;
        }
        text.replace_range(self.word.clone(), word);
        let end = self.word.start + word.len();
        let cursor = CCursor::new(text[..end].chars().count());
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
        TextEdit::store_state(ui.ctx(), id, state);
        ui.memory_mut(|memory| memory.request_focus(id));
        self.word = end..end;
        self.suggestions.clear();
    }
}

fn byte_offset(text: &str, cursor: CCursor) -> usize {
    text.char_indices().nth(cursor.index.into()).map_or(text.len(), |(at, _)| at)
}

/// Declarations that are ordinary words elsewhere.
fn is_declaration(token: &Token) -> bool {
    match &token.kind {
        TokenKind::Ident(word) => ["site", "workspace", "command", "search"].contains(&word.as_str()),
        kind => matches!(kind, TokenKind::Theme | TokenKind::Memory | TokenKind::StatusBar | TokenKind::On | TokenKind::Bind),
    }
}

/// Returns `true` when `gap` contains only whitespace and fully terminated comments (`//...\n` or `/*...*/`).
fn is_whitespace_or_closed_comments(mut gap: &str) -> bool {
    loop {
        gap = gap.trim_start();
        if gap.is_empty() {
            return true;
        }
        if let Some(rest) = gap.strip_prefix("//") {
            let Some(newline) = rest.find(['\n', '\r']) else {
                return false;
            };
            gap = &rest[newline + 1..];
        } else if let Some(rest) = gap.strip_prefix("/*") {
            let Some(close) = rest.find("*/") else {
                return false;
            };
            gap = &rest[close + 2..];
        } else {
            return false;
        }
    }
}

/// The word that ends at `at`, and what may stand there instead of it.
fn suggest(text: &str, at: usize) -> (std::ops::Range<usize>, Vec<&'static str>) {
    if at > text.len() || !text.is_char_boundary(at) {
        return (0..0, Vec::new());
    }
    let before = &text[..at];
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    let start = before.char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(at, |(at, _)| at);
    let word = &before[start..];
    let nothing = (at..at, Vec::new());
    let line = before.rfind('\n').map_or(0, |at| at + 1);
    let tokens = tokenize_unfinished(&before[..start]);
    let tokens = &tokens[..tokens.iter().rposition(|token| token.kind != TokenKind::Eof).map_or(0, |last| last + 1)];
    // Inside an unclosed string or comment the text is not code; completed comments before this line are fine.
    let code_end = tokens.last().map_or(0, |token| token.range.end);
    if word.is_empty()
        || !is_whitespace_or_closed_comments(&before[code_end..start])
        || word.starts_with(|c: char| c.is_ascii_digit())
    {
        return nothing;
    }

    // The declaration around the word, and its depth in braces.
    let mut depth = 0;
    let mut head: Option<usize> = None;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LBrace => depth += 1,
            TokenKind::RBrace => depth = (depth - 1).max(0),
            _ if depth == 0 && is_declaration(token) => {
                // `bind "x" => workspace.open()` and `tab.open` are not declarations.
                let named = index > 0 && matches!(tokens[index - 1].kind, TokenKind::FatArrow | TokenKind::Dot);
                head = if named { head } else { Some(index) };
            }
            _ => {}
        }
    }
    let last = tokens.last().map(|token| &token.kind);
    let first_on_line = is_whitespace_or_closed_comments(&before[line..start]);
    let head_kind = head.map(|index| &tokens[index].kind);
    let on_request = head.and_then(|index| tokens.get(index + 1)).is_some_and(|token| token.kind == TokenKind::Ident("request".into()));
    let values = if on_request { REQUEST_VALUES } else { TAB_VALUES };
    let in_condition = |tokens: &[Token]| {
        let word = |token: &Token| token.kind == TokenKind::Where || token.kind == TokenKind::Ident("if".into());
        tokens.iter().rev().take_while(|token| !matches!(token.kind, TokenKind::LBrace | TokenKind::RBrace)).any(word)
    };
    let starts_item = first_on_line || matches!(last, Some(TokenKind::LBrace | TokenKind::Comma));
    let words: &[&'static str] = match (depth, head_kind) {
        (_, Some(TokenKind::On)) if in_condition(tokens) => values,
        (0, Some(TokenKind::Bind)) if last == Some(&TokenKind::FatArrow) => COMMANDS,
        (0, Some(TokenKind::Ident(word))) if word == "command" && last == Some(&TokenKind::FatArrow) => COMMANDS,
        (0, _) if first_on_line => DECLARATIONS,
        (0, _) => &[],
        (_, Some(TokenKind::Theme)) => match (last, tokens.get(tokens.len().wrapping_sub(2)).map(|token| &token.kind)) {
            (Some(TokenKind::Colon), Some(TokenKind::Ident(field))) if field == "tabs" => &["vertical", "horizontal", "folders"],
            (Some(TokenKind::Colon), Some(TokenKind::Ident(field))) if field == "topbar" => &["normal", "compact", "hidden"],
            _ if starts_item => THEME,
            _ => &[],
        },
        (_, Some(TokenKind::Memory)) if starts_item => MEMORY,
        (_, Some(TokenKind::StatusBar)) if starts_item => STATUS_BAR,
        (_, Some(TokenKind::On)) if starts_item => if on_request { ON_REQUEST } else { ON_TAB },
        (_, Some(TokenKind::Bind)) if starts_item => COMMANDS,
        (_, Some(TokenKind::Ident(word))) if starts_item => match word.as_str() {
            "site" => SITE,
            "workspace" => WORKSPACE,
            "command" => COMMANDS,
            _ => &[],
        },
        _ => &[],
    };
    let matching = |words: &[&'static str], typed: &str| -> Vec<&'static str> {
        words.iter().filter(|word| word.starts_with(typed) && word.trim_end() != typed).take(MAX_SHOWN).copied().collect()
    };
    let found = matching(words, word);
    // `host.` and the like: checks of a text.
    if let (true, Some((value, method))) = (found.is_empty() && words == values, word.rsplit_once('.'))
        && ["host", "url", "path", "tab.title", "resource_type"].contains(&value)
    {
        return (at - method.len()..at, matching(METHODS, method));
    }
    (start..at, found)
}

/// `text` in colors, with the lines of `problems` underlined.
fn highlight(text: &str, problems: &[LangDiagnostic], palette: &UiPalette, font: FontId) -> LayoutJob {
    let plain = TextFormat::simple(font, palette.fg);
    let mut job = LayoutJob::default();
    let mut line = 1;
    let mut add = |range: std::ops::Range<usize>, color: Color32, background: Option<Color32>| {
        for part in text[range].split_inclusive('\n') {
            let mut format = TextFormat { color, ..plain.clone() };
            format.background = background.unwrap_or(Color32::TRANSPARENT);
            if problems.iter().any(|problem| problem.line == line) && !part.trim().is_empty() {
                format.underline = Stroke::new(1.5, palette.danger);
            }
            job.append(part, 0.0, format);
            line += usize::from(part.ends_with('\n'));
        }
    };
    let mut done = 0;
    for token in tokenize_unfinished(text).iter().filter(|token| token.kind != TokenKind::Eof) {
        // What the lexer skips is spaces, comments and unfinished text.
        gap(text, done..token.range.start, palette, &mut add);
        let (color, background) = match &token.kind {
            TokenKind::Str(_) => (palette.success, None),
            TokenKind::Int(_) | TokenKind::Float(_) | TokenKind::Duration(_) | TokenKind::MemoryMiB(_) | TokenKind::Bool(_) => (palette.warning, None),
            TokenKind::Color(color) => {
                let fill = to_color32(*color);
                (if is_dark_color(fill) { Color32::WHITE } else { Color32::BLACK }, Some(fill))
            }
            TokenKind::Let | TokenKind::Import | TokenKind::Blocklist | TokenKind::Where | TokenKind::And | TokenKind::Or | TokenKind::Not => (palette.accent, None),
            TokenKind::Ident(word) if word == "if" || word == "else" => (palette.accent, None),
            _ if is_declaration(token) => (palette.accent, None),
            _ => (palette.fg, None),
        };
        add(token.range.clone(), color, background);
        done = token.range.end;
    }
    gap(text, done..text.len(), palette, &mut add);
    job
}

fn gap(text: &str, range: std::ops::Range<usize>, palette: &UiPalette, add: &mut impl FnMut(std::ops::Range<usize>, Color32, Option<Color32>)) {
    let mut start = range.start;
    for line in text[range].split_inclusive('\n') {
        let comment = line.find("//").unwrap_or(line.len());
        add(start..start + comment, palette.fg, None);
        add(start + comment..start + line.len(), palette.muted, None);
        start += line.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Suggestions at the `|`.
    fn at(text: &str) -> Vec<&'static str> {
        let cursor = text.find('|').unwrap();
        suggest(&text.replacen('|', "", 1), cursor).1
    }

    #[test]
    fn words_fit_the_place() {
        for (text, first) in [
            ("th|", "theme \""),
            ("memory { }\nsi|\nbind \"a\" => tabs.new()", "site \""),
            ("theme \"x\" {\n  ac|\n}", "accent: "),
            ("theme \"x\" { bg: #fff, tabs: fo|", "folders"),
            ("bind \"Ctrl+J\" => tabs.n|", "tabs.new()"),
            ("command \"x\" => {\n  na|", "nav.back()"),
            ("site \"a.test\" { z|", "zoom: "),
            ("on request where ho|", "host"),
            ("on request where host.in|", "in_domain(\""),
            ("on tab.open where url == \"x\" {\n  if tab.a|", "tab.audio"),
            ("on tab.open {\n  tab.set_z|", "tab.set_zoom("),
            ("on request { bl|", "block()"),
        ] {
            assert_eq!(at(text).first(), Some(&first), "{text}");
        }
        for text in ["// th|", "let a = \"th|", "let a = \"\"\"\nth|", "theme \"x\" { bg: #fff }\n|", "bind \"a\" => palette.toggle()|", "site \"a\" { zoom: 1|"] {
            assert!(at(text).is_empty(), "{text}: {:?}", at(text));
        }
    }

    #[test]
    fn every_word_is_known_to_the_language() {
        // Values and arguments are missing, so mistakes are expected, only not in the word itself.
        let check = |source: String| {
            for problem in wooble_lang::check(&source) {
                assert!(!problem.message.contains("unknown") && !problem.message.contains("not available"), "{source}: {problem}");
            }
        };
        for (block, fields) in [("theme \"x\"", THEME), ("memory", MEMORY), ("status_bar", STATUS_BAR), ("site \"a.test\"", SITE), ("workspace \"x\"", WORKSPACE)] {
            fields.iter().for_each(|field| check(format!("{block} {{ {field} 1 }}")));
        }
        let call = |word: &str| match word {
            _ if word.ends_with("(\"") => format!("{word}a\")"),
            "tab.set_js(" => "tab.set_js(false)".into(),
            "tab.set_renderer(" => "tab.set_renderer(gpu)".into(),
            _ if word.ends_with('(') => format!("{word}100)"),
            _ => word.to_owned(),
        };
        let compiles = |source: String| assert_eq!(wooble_lang::check(&source), [], "{source}");
        COMMANDS.iter().for_each(|word| compiles(format!("bind \"F2\" => {}", call(word))));
        let actions = |words: &[&str], event: &str| {
            for word in words.iter().filter(|word| !["if ", "else "].contains(word)) {
                compiles(format!("on {event} {{ {} }}", call(word)));
            }
        };
        actions(ON_REQUEST, "request");
        actions(ON_TAB, "tab.open");
        REQUEST_VALUES.iter().for_each(|word| check(format!("on request where {word} == \"a\" {{ block() }}")));
        TAB_VALUES.iter().for_each(|word| check(format!("on tab.open where {word} == \"a\" {{ tab.hibernate() }}")));
        METHODS.iter().for_each(|word| check(format!("on request where host.{} {{ block() }}", call(word))));
    }

    #[test]
    fn colors_cover_the_whole_text_even_a_broken_one() {
        let palette = UiPalette::from_theme(&wooble_types::ThemeConfig::default());
        for text in [wooble_lang::DEFAULT_SCRIPT, "let a = \"не закрыто\ntheme { // é\n\"\"\" x", "@ № §", ""] {
            let problems = wooble_lang::check(text);
            assert_eq!(highlight(text, &problems, &palette, FontId::monospace(12.0)).text, text);
        }
    }

    #[test]
    fn a_word_is_typed_chosen_and_checked() {
        let ctx = egui::Context::default();
        let palette = UiPalette::from_theme(&wooble_types::ThemeConfig::default());
        let (mut editor, mut text, mut diagnostics) = (CodeEditor::default(), String::new(), Vec::new());
        ctx.memory_mut(|memory| memory.request_focus(Id::unique("wooble_code_editor")));
        let mut frame = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                editor.show(ui, Vec2::new(300.0, 200.0), &mut text, &mut diagnostics, &palette);
            });
            output.textures_delta.clear();
            (text.clone(), diagnostics.len())
        };
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        frame(vec![]);
        assert_eq!(frame(vec![egui::Event::Text("bi".into())]), ("bi".into(), 1));
        assert_eq!(frame(vec![key(Key::Enter)]).0, "bind \"");
        assert_eq!(frame(vec![egui::Event::Text("F2\" => tabs.ne".into())]).1, 1);
        frame(vec![key(Key::ArrowDown)]);
        assert_eq!(frame(vec![key(Key::Tab)]), ("bind \"F2\" => tabs.next()".into(), 0));
    }

    #[test]
    fn suggest_works_after_completed_comments_and_ignores_unclosed_ones() {
        assert_eq!(at("// section header\nth|").first(), Some(&"theme \""));
        assert_eq!(at("memory { }\n// comment\nsi|").first(), Some(&"site \""));
        assert_eq!(at("/* block comment */ th|").first(), Some(&"theme \""));
        assert_eq!(at("theme \"x\" {\n  // color\n  ac|\n}").first(), Some(&"accent: "));
        assert!(at("/* unclosed comment th|").is_empty());
        assert!(at("// still in comment th|").is_empty());
    }

    #[test]
    fn insert_safely_ignores_stale_out_of_bounds_and_utf8_mid_char_ranges() {
        let ctx = egui::Context::default();
        let id = Id::unique("wooble_code_editor");
        let mut editor = CodeEditor::default();
        // Mid-character Cyrillic boundary: "привет" has 2-byte UTF-8 chars, byte 1 is not a char boundary.
        let mut text = "привет".to_owned();
        editor.word = 1..3;
        editor.suggestions = vec!["theme \""];
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            editor.insert(ui, id, &mut text, "theme \"");
        });
        output.textures_delta.clear();
        assert_eq!(text, "привет");
        assert!(editor.suggestions.is_empty());

        // Out-of-bounds range after external truncation (e.g. Revert).
        let mut short = "ok".to_owned();
        editor.word = 10..20;
        editor.suggestions = vec!["site \""];
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            editor.insert(ui, id, &mut short, "site \"");
        });
        output.textures_delta.clear();
        assert_eq!(short, "ok");
        assert!(editor.suggestions.is_empty());

        // Inverted range.
        editor.word = 2..1;
        editor.suggestions = vec!["site \""];
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            editor.insert(ui, id, &mut short, "site \"");
        });
        output.textures_delta.clear();
        assert_eq!(short, "ok");
        assert!(editor.suggestions.is_empty());
    }
}
