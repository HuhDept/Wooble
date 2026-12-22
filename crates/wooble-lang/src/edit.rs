//! Edits of `.wbl` source that keep the user's rules, comments and layout.

use std::ops::Range;

use wooble_types::LangDiagnostic;

use crate::lexer::{Token, TokenKind, tokenize};

/// Token positions of the last `keyword ... { ... }` block, both ends included.
fn block(tokens: &[Token], keyword: &TokenKind) -> Option<(usize, usize, usize)> {
    let start = tokens.iter().rposition(|token| token.kind == *keyword)?;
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

/// Set the memory limits of `source`. The first `on tab.idle(..)` hook follows the sleep time, or
/// it would still fire at its own.
pub fn with_limits(
    source: &str,
    ram_mb: u64,
    tabs: usize,
    sleep_min: u64,
) -> Result<String, Vec<LangDiagnostic>> {
    let tokens = tokenize(source)?;
    let is = |at: usize, name: &str| {
        matches!(&tokens[at].kind, TokenKind::Ident(ident) if ident == name)
    };
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    if let Some(at) = (3..tokens.len()).find(|&at| {
        is(at - 3, "tab")
            && tokens[at - 2].kind == TokenKind::Dot
            && is(at - 1, "idle")
            && tokens[at].kind == TokenKind::LParen
    }) {
        edits.push((tokens[at + 1].range.clone(), format!("{sleep_min}m")));
    }

    let memory = block(&tokens, &TokenKind::Memory);
    let mut missing = String::new();
    for (key, value) in [
        ("ram_budget", format!("{ram_mb}mb")),
        ("max_active_tabs", tabs.to_string()),
        ("hibernate_after", format!("{sleep_min}m")),
    ] {
        let found = memory.and_then(|(_, open, close)| {
            (open..close).find(|&at| is(at, key) && tokens[at + 1].kind == TokenKind::Colon)
        });
        match found {
            Some(at) => edits.push((tokens[at + 2].range.clone(), value)),
            None => missing.push_str(&format!("\n    {key}: {value}")),
        }
    }
    if !missing.is_empty() {
        match memory {
            Some((_, open, _)) => {
                let at = tokens[open].range.end;
                edits.push((at..at, missing));
            }
            None => edits.push((source.len()..source.len(), format!("\nmemory {{{missing}\n}}\n"))),
        }
    }

    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut result = source.to_owned();
    for (range, text) in edits {
        result.replace_range(range, &text);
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
            with_limits(source, 1024, 8, 10).unwrap(),
            "memory {\n    max_active_tabs: 8\n    hibernate_after: 10m\n    ram_budget: 1024mb // half\n}\non tab.idle(10m) where !tab.audio {\n}\n"
        );
        for source in ["", "memory { ram_budget: 512mb }", "memory { ram_budget: false }", source] {
            let edited = with_limits(source, 1024, 8, 10).unwrap();
            let runtime = WoobleRuntime::compile(&edited).unwrap_or_else(|e| panic!("{e:?}\n{edited}"));
            let memory = runtime.memory_policy();
            assert_eq!((memory.ram_budget_mib, memory.max_active_tabs), (Some(1024), 8), "{edited}");
        }
    }
}
