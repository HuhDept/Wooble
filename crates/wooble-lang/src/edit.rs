//! Edits of `.wbl` source that keep the user's rules, comments and layout.

use std::ops::Range;

use wooble_types::{LangDiagnostic, StatusBarConfig, TabLayout, ThemeConfig, TopbarStyle};

use crate::lexer::{Token, TokenKind, tokenize};

/// Token positions of the last `keyword ... { ... }` block, both ends included.
fn block(tokens: &[Token], keyword: &TokenKind) -> Option<(usize, usize, usize)> {
    // Not the field `memory:` of `status_bar`.
    let start = (0..tokens.len()).rfind(|&at| tokens[at].kind == *keyword && tokens[at + 1].kind != TokenKind::Colon)?;
    let open = start + tokens[start..].iter().position(|t| t.kind == TokenKind::LBrace)?;
    let close = open + tokens[open..].iter().position(|t| t.kind == TokenKind::RBrace)?;
    Some((start, open, close))
}

/// Replace the `theme` block of `source` with the one from `preset`.
pub fn with_theme(source: &str, preset: &str) -> Result<String, Vec<LangDiagnostic>> {
    let range = |source: &str| -> Result<Option<Range<usize>>, Vec<LangDiagnostic>> {
        let tokens = tokenize(source)?;
        Ok(block(&tokens, &TokenKind::Theme)
            .map(|(start, _, close)| tokens[start].range.start..tokens[close].range.end))
    };
    let theme = &preset[range(preset)?.unwrap_or_default()];
    let mut result = source.to_owned();
    match range(source)? {
        Some(old) => result.replace_range(old, theme),
        None => result.insert_str(0, &format!("{theme}\n\n")),
    }
    Ok(result)
}

/// Byte range of the value of `key` in the block between the tokens `open` and `close`.
fn value(tokens: &[Token], open: usize, close: usize, key: &str) -> Option<Range<usize>> {
    // The last one of repeated fields is the one in use.
    let at = (open..close).rev().find(|&at| {
        let named = match &tokens[at].kind {
            TokenKind::Ident(name) => name == key,
            TokenKind::Memory => key == "memory",
            _ => false,
        };
        named && tokens[at + 1].kind == TokenKind::Colon
    })?;
    let mut depth = 0;
    let end = (at + 2..close).find(|&at| {
        match tokens[at].kind {
            TokenKind::LParen | TokenKind::LBracket => depth += 1,
            TokenKind::RParen | TokenKind::RBracket => depth -= 1,
            _ => {}
        }
        let next_field = tokens[at + 1].kind == TokenKind::Comma || tokens[at + 2].kind == TokenKind::Colon;
        depth == 0 && (at + 1 == close || next_field)
    })?;
    Some(tokens[at + 2].range.start..tokens[end].range.end)
}

/// Set fields of the last `keyword` block and keep the others. A missing block goes to the end.
fn with_fields(source: &str, keyword: &TokenKind, fields: &[(&str, String)]) -> Result<String, Vec<LangDiagnostic>> {
    let tokens = tokenize(source)?;
    let found = block(&tokens, keyword);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    let mut missing = String::new();
    for (key, text) in fields {
        match found.and_then(|(_, open, close)| value(&tokens, open, close, key)) {
            Some(range) => edits.push((range, text.clone())),
            None => missing.push_str(&format!("\n    {key}: {text}")),
        }
    }
    if !missing.is_empty() {
        match found {
            Some((_, open, _)) => {
                let at = tokens[open].range.end;
                edits.push((at..at, missing));
            }
            None => {
                let name = keyword.describe().trim_matches('`');
                let title = if *keyword == TokenKind::Theme { " \"custom\"" } else { "" };
                edits.push((source.len()..source.len(), format!("\n{name}{title} {{{missing}\n}}\n")));
            }
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = source.to_owned();
    for (range, text) in edits {
        result.replace_range(range, &text);
    }
    Ok(result)
}

fn theme_fields(theme: &ThemeConfig) -> [(&'static str, String); 10] {
    [
        ("bg", theme.bg.to_hex()),
        ("surface", theme.surface.to_hex()),
        ("fg", theme.fg.to_hex()),
        ("muted", theme.muted.to_hex()),
        ("accent", theme.accent.to_hex()),
        ("border", theme.border.to_hex()),
        ("radius", theme.radius.to_string()),
        ("font_size", theme.font_size.to_string()),
        ("tabs", match theme.tabs {
            TabLayout::Vertical { width, autohide } => format!("vertical(width: {width}, autohide: {autohide})"),
            TabLayout::Horizontal => "horizontal".into(),
            TabLayout::Folders => "folders".into(),
        }),
        ("topbar", match theme.topbar {
            TopbarStyle::Normal => "normal",
            TopbarStyle::Compact => "compact",
            TopbarStyle::Hidden => "hidden",
        }.into()),
    ]
}

/// Write the fields in which `after` differs from `before`, the theme now in use.
pub fn with_theme_change(source: &str, before: &ThemeConfig, after: &ThemeConfig) -> Result<String, Vec<LangDiagnostic>> {
    let mut fields = theme_fields(after).to_vec();
    // Without a block here the theme comes from an import, and a new block replaces all of it.
    if block(&tokenize(source)?, &TokenKind::Theme).is_some() {
        let old = theme_fields(before);
        fields.retain(|field| !old.contains(field));
    }
    with_fields(source, &TokenKind::Theme, &fields)
}

pub fn with_status_bar(source: &str, bar: StatusBarConfig) -> Result<String, Vec<LangDiagnostic>> {
    let fields = [("memory", bar.memory), ("downloads", bar.downloads), ("shield", bar.shield)];
    with_fields(source, &TokenKind::StatusBar, &fields.map(|(key, shown)| (key, shown.to_string())))
}

/// Memory budget in MiB if there is one, tabs kept in memory, minutes before a tab sleeps.
pub type Limits = (Option<u64>, usize, u64);

/// Write the limits in which `after` differs from `before`. The first `on tab.idle(..)` hook
/// follows the sleep time, or it would still fire at its own.
pub fn with_limits(source: &str, before: Limits, after: Limits) -> Result<String, Vec<LangDiagnostic>> {
    let mut fields = Vec::new();
    if after.0 != before.0 {
        fields.push(("ram_budget", after.0.map_or("false".into(), |mb| format!("{mb}mb"))));
    }
    if after.1 != before.1 {
        fields.push(("max_active_tabs", after.1.to_string()));
    }
    if after.2 != before.2 {
        fields.push(("hibernate_after", format!("{}m", after.2)));
    }
    let mut result = with_fields(source, &TokenKind::Memory, &fields)?;
    if after.2 == before.2 {
        return Ok(result);
    }
    let tokens = tokenize(&result)?;
    let is = |at: usize, name: &str| matches!(&tokens[at].kind, TokenKind::Ident(ident) if ident == name);
    if let Some(at) = (3..tokens.len()).find(|&at| {
        is(at - 3, "tab")
            && tokens[at - 2].kind == TokenKind::Dot
            && is(at - 1, "idle")
            && tokens[at].kind == TokenKind::LParen
    }) {
        result.replace_range(tokens[at + 1].range.clone(), &format!("{}m", after.2));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WoobleRuntime;
    use wooble_types::ScriptEngine;

    #[test]
    fn a_new_theme_keeps_everything_else() {
        let source = "// тема \"theme {\"\ntheme \"old\" { bg: #000000 }\r\nbind \"Ctrl+J\" => tabs.new() // моя\n";
        let preset = "// Preset\ntheme \"new\" {\n    bg: #ffffff\n}\n";
        assert_eq!(
            with_theme(source, preset).unwrap(),
            "// тема \"theme {\"\ntheme \"new\" {\n    bg: #ffffff\n}\r\nbind \"Ctrl+J\" => tabs.new() // моя\n"
        );
        assert!(with_theme("bind \"Ctrl+J\" => tabs.new()", preset).unwrap().starts_with("theme \"new\""));
        assert!(with_theme("theme \"broken", preset).is_err());
    }

    #[test]
    fn limits_replace_existing_values_and_add_missing_ones() {
        let source = "memory {\n    ram_budget: 512mb // half\n}\non tab.idle(3m) where !tab.audio {\n}\n";
        assert_eq!(
            with_limits(source, (None, 0, 0), (Some(1024), 8, 10)).unwrap(),
            "memory {\n    max_active_tabs: 8\n    hibernate_after: 10m\n    ram_budget: 1024mb // half\n}\non tab.idle(10m) where !tab.audio {\n}\n"
        );
        for source in ["", "memory { ram_budget: 512mb }", "memory { ram_budget: false }", source] {
            let edited = with_limits(source, (None, 0, 0), (Some(1024), 8, 10)).unwrap();
            let runtime = WoobleRuntime::compile(&edited).unwrap_or_else(|e| panic!("{e:?}\n{edited}"));
            let memory = runtime.memory_policy();
            assert_eq!((memory.ram_budget_mib, memory.max_active_tabs), (Some(1024), 8), "{edited}");
        }
    }
    #[test]
    fn only_changed_limits_are_written() {
        let source = "memory { hibernate_after: 30s, ram_budget: false }\non tab.idle(30s) { tab.hibernate() }\n";
        assert_eq!(
            with_limits(source, (None, 4, 1), (None, 6, 1)).unwrap(),
            "memory {\n    max_active_tabs: 6 hibernate_after: 30s, ram_budget: false }\non tab.idle(30s) { tab.hibernate() }\n"
        );
        let limited = with_limits(source, (None, 4, 1), (Some(1024), 4, 1)).unwrap();
        assert_eq!(limited, source.replace("false", "1024mb"));
        assert_eq!(with_limits(&limited, (Some(1024), 4, 1), (None, 4, 1)).unwrap(), source);
    }

    #[test]
    fn a_theme_change_touches_only_its_fields() {
        let source = "let brand = #112233\ntheme \"mine\" {\n    accent: brand // ours\n    tabs: vertical(width: 200, autohide: true), radius: 4\n}\nstatus_bar { shield: false }\n";
        let before = WoobleRuntime::compile(source).unwrap().theme().clone();
        let after = ThemeConfig { tabs: TabLayout::Folders, radius: 12.0, font_size: 16.0, ..before.clone() };
        let edited = with_theme_change(source, &before, &after).unwrap();
        assert_eq!(
            edited,
            "let brand = #112233\ntheme \"mine\" {\n    font_size: 16\n    accent: brand // ours\n    tabs: folders, radius: 12\n}\nstatus_bar { shield: false }\n"
        );
        assert_eq!(WoobleRuntime::compile(&edited).unwrap().theme(), &after);

        let bar = StatusBarConfig { memory: false, downloads: true, shield: true };
        let edited = with_status_bar(&edited, bar).unwrap();
        assert_eq!(WoobleRuntime::compile(&edited).unwrap().status_bar(), bar);
        assert!(edited.contains("accent: brand // ours"));
        // The `memory` field of the bar is not a `memory` block.
        let limited = with_limits(&edited, (Some(512), 4, 3), (Some(512), 9, 3)).unwrap();
        let runtime = WoobleRuntime::compile(&limited).unwrap();
        assert_eq!((runtime.memory_policy().max_active_tabs, runtime.status_bar()), (9, bar));
    }

    #[test]
    fn a_theme_from_an_import_is_replaced_as_a_whole() {
        let before = ThemeConfig { radius: 3.0, ..ThemeConfig::default() };
        let after = ThemeConfig { accent: wooble_types::Color::rgb(1, 2, 3), ..before.clone() };
        let edited = with_theme_change("bind \"Ctrl+J\" => tabs.new()", &before, &after).unwrap();
        let runtime = WoobleRuntime::compile(&edited).unwrap();
        assert_eq!(runtime.theme(), &ThemeConfig { name: "custom".into(), ..after });
        assert_eq!(runtime.bindings().len(), 1);
    }
}
