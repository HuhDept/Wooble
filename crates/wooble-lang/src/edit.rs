//! Edits of `.wbl` source that keep the user's rules, comments and layout.

use std::ops::Range;

use wooble_types::{LangDiagnostic, StatusBarConfig, TabLayout, ThemeConfig, TopbarStyle, WorkspaceConfig};

use crate::lexer::{Token, TokenKind, tokenize};

type Edited = Result<String, Vec<LangDiagnostic>>;

/// Which block an edit is about.
#[derive(Clone, Copy, PartialEq)]
enum Keyword {
    /// `Some(true)` for `theme "x" dark`, `Some(false)` for `theme "x" light`.
    Theme(Option<bool>),
    Memory,
    StatusBar,
}

/// Token positions of the last `keyword ... { ... }` block, both ends included.
fn block(tokens: &[Token], keyword: Keyword) -> Option<(usize, usize, usize)> {
    let kind = match keyword {
        Keyword::Theme(_) => TokenKind::Theme,
        Keyword::Memory => TokenKind::Memory,
        Keyword::StatusBar => TokenKind::StatusBar,
    };
    (0..tokens.len()).rev().find_map(|start| {
        // Not the field `memory:` of `status_bar`.
        if tokens[start].kind != kind || tokens[start + 1].kind == TokenKind::Colon {
            return None;
        }
        let (open, close) = braces(tokens, start)?;
        let mode = match &tokens[open - 1].kind {
            TokenKind::Ident(word) if open == start + 3 => Some(word == "dark"),
            _ => None,
        };
        let other_theme = matches!(keyword, Keyword::Theme(wanted) if wanted != mode);
        (!other_theme).then_some((start, open, close))
    })
}

/// The first `{` after `start` and its `}`.
fn braces(tokens: &[Token], start: usize) -> Option<(usize, usize)> {
    let open = start + tokens[start..].iter().position(|t| t.kind == TokenKind::LBrace)?;
    let mut depth = 0;
    let close = open + tokens[open..].iter().position(|t| {
        match t.kind {
            TokenKind::LBrace => depth += 1,
            TokenKind::RBrace => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    Some((open, close))
}

/// `text` as a string literal.
fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn is_word(token: &Token, word: &str) -> bool {
    matches!(&token.kind, TokenKind::Ident(name) if name == word)
}

/// Remove `range`, with its lines when nothing else is on them.
fn cut(source: &mut String, range: Range<usize>) {
    let start = source[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let end = source[range.end..].find('\n').map_or(source.len(), |at| range.end + at + 1);
    let alone = source[start..range.start].trim().is_empty() && source[range.end..end].trim().is_empty();
    source.replace_range(if alone { start..end } else { range }, "");
}

/// Add declarations as a paragraph of their own at the end.
fn append(source: &mut String, text: &str) {
    if !source.is_empty() && !source.ends_with('\n') {
        source.push('\n');
    }
    if !source.is_empty() {
        source.push('\n');
    }
    source.push_str(text);
    source.push('\n');
}

/// Replace the `theme` block of `source` with the one from `preset`.
pub fn with_theme(source: &str, preset: &str) -> Result<String, Vec<LangDiagnostic>> {
    let range = |source: &str| -> Result<Option<Range<usize>>, Vec<LangDiagnostic>> {
        let tokens = tokenize(source)?;
        Ok(block(&tokens, Keyword::Theme(None))
            .map(|(start, _, close)| tokens[start].range.start..tokens[close].range.end))
    };
    let theme = &preset[range(preset)?.unwrap_or_default()];
    let mut result = source.to_owned();
    match range(source)? {
        Some(old) => result.replace_range(old, theme),
        None => {
            let tokens = tokenize(source)?;
            let mut idx = 0;
            let mut after_imports = 0;
            while idx + 1 < tokens.len()
                && tokens[idx].kind == TokenKind::Import
                && matches!(tokens[idx + 1].kind, TokenKind::Str(_))
            {
                after_imports = tokens[idx + 1].range.end;
                idx += 2;
            }
            if after_imports == 0 {
                result.insert_str(0, &format!("{theme}\n\n"));
            } else {
                let line_end = result[after_imports..]
                    .find('\n')
                    .map_or(result.len(), |off| after_imports + off + 1);
                if line_end == result.len() && !result.ends_with('\n') {
                    result.push('\n');
                }
                let insert_at = result[after_imports..]
                    .find('\n')
                    .map_or(result.len(), |off| after_imports + off + 1);
                result.insert_str(insert_at, &format!("\n{theme}\n\n"));
            }
        }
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
        let next_field = tokens.get(at + 1).is_some_and(|t| t.kind == TokenKind::Comma)
            || tokens.get(at + 2).is_some_and(|t| t.kind == TokenKind::Colon);
        depth == 0 && (at + 1 == close || next_field)
    })?;
    Some(tokens[at + 2].range.start..tokens[end].range.end)
}

/// Set fields of the last `keyword` block and keep the others. A missing block goes to the end.
fn with_fields(source: &str, keyword: Keyword, fields: &[(&str, String)]) -> Result<String, Vec<LangDiagnostic>> {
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
                let next = source[at..].chars().next();
                if next == Some('}') {
                    missing.push('\n');
                } else if next.is_some_and(|ch| !ch.is_whitespace()) {
                    missing.push_str("\n    ");
                }
                edits.push((at..at, missing));
            }
            None => {
                let head = match keyword {
                    Keyword::Theme(None) => "theme \"custom\"",
                    Keyword::Theme(Some(true)) => "theme \"night\" dark",
                    Keyword::Theme(Some(false)) => "theme \"day\" light",
                    Keyword::Memory => "memory",
                    Keyword::StatusBar => "status_bar",
                };
                edits.push((source.len()..source.len(), format!("\n{head} {{{missing}\n}}\n")));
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

const COLORS: usize = 6;

/// Write the fields in which `after` differs from `before`, the theme now in use. With `mode` that is
/// a `light` or `dark` theme: it keeps its own fields and all colors, the rest goes to the plain one.
pub fn with_theme_change(source: &str, before: &ThemeConfig, after: &ThemeConfig, mode: Option<bool>) -> Edited {
    let old = theme_fields(before);
    let changed = |field: &(&str, String)| !old.contains(field);
    let mut fields = theme_fields(after).to_vec();
    let tokens = tokenize(source)?;
    let plain = block(&tokens, Keyword::Theme(None));
    if mode.is_none() {
        // Without a block here the theme comes from an import, and a new block replaces all of it.
        if plain.is_some() {
            fields.retain(changed);
        }
        return with_fields(source, Keyword::Theme(None), &fields);
    }
    let own = block(&tokens, Keyword::Theme(mode));
    let mut shared = fields.split_off(COLORS);
    shared.retain(changed);
    if own.is_some() {
        fields.retain(changed);
    }
    if let (Some(_), own) = (plain, own) {
        let kept = |field: &(&str, String)| own.is_some_and(|(_, open, close)| value(&tokens, open, close, field.0).is_some());
        let (kept, moved): (Vec<_>, Vec<_>) = shared.into_iter().partition(kept);
        fields.extend(kept);
        shared = moved;
    } else {
        fields.append(&mut shared);
    }
    let edited = with_fields(source, Keyword::Theme(mode), &fields)?;
    with_fields(&edited, Keyword::Theme(None), &shared)
}

/// Add a theme with the colors of `theme` for a dark or a light Windows.
pub fn with_system_theme(source: &str, dark: bool, theme: &ThemeConfig) -> Edited {
    with_fields(source, Keyword::Theme(Some(dark)), &theme_fields(theme)[..COLORS])
}

/// Remove the themes that follow Windows and leave the plain one.
pub fn without_system_themes(source: &str) -> Edited {
    let mut result = source.to_owned();
    for dark in [false, true] {
        while let Some((start, _, close)) = block(&tokenize(&result)?, Keyword::Theme(Some(dark))) {
            let tokens = tokenize(&result)?;
            cut(&mut result, tokens[start].range.start..tokens[close].range.end);
        }
    }
    Ok(result)
}

/// Token positions of top-level declarations starting with `word` and a name expression: `(start, last)`.
/// Guaranteed to be strictly sorted and non-overlapping.
fn declarations(tokens: &[Token], word: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut i = 0usize;

    while i < tokens.len() {
        let kind = &tokens[i].kind;
        if brace_depth == 0
            && paren_depth == 0
            && bracket_depth == 0
            && !is_continuation_prev(i.checked_sub(1).and_then(|p| tokens.get(p)))
        {
            if is_word(&tokens[i], word)
                && tokens.get(i + 1).is_some_and(|t| {
                    matches!(
                        t.kind,
                        TokenKind::Str(_)
                            | TokenKind::Ident(_)
                            | TokenKind::LBracket
                            | TokenKind::LParen
                    )
                })
            {
                let name_end = scan_name_expr_end(tokens, i + 1);
                let last = if tokens
                    .get(name_end + 1)
                    .is_some_and(|t| t.kind == TokenKind::LBrace)
                {
                    braces(tokens, name_end + 1).map_or(name_end, |(_, close)| close)
                } else {
                    name_end
                };
                found.push((i, last));
                i = last + 1;
                continue;
            }
            // Skip `search <expr> [=> <expr>]` so a constant named `workspace` as its target
            // is not mistaken for a `workspace` declaration.
            if word != "search"
                && is_word(&tokens[i], "search")
                && tokens.get(i + 1).is_some_and(|t| {
                    matches!(
                        t.kind,
                        TokenKind::Str(_)
                            | TokenKind::Ident(_)
                            | TokenKind::LBracket
                            | TokenKind::LParen
                    )
                })
            {
                let mut end = scan_name_expr_end(tokens, i + 1);
                if tokens
                    .get(end + 1)
                    .is_some_and(|t| t.kind == TokenKind::FatArrow)
                    && end + 2 < tokens.len()
                {
                    end = scan_name_expr_end(tokens, end + 2);
                }
                i = end + 1;
                continue;
            }
        }

        match kind {
            TokenKind::LBrace => brace_depth += 1,
            TokenKind::RBrace => brace_depth = brace_depth.saturating_sub(1),
            TokenKind::LParen => paren_depth += 1,
            TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::LBracket => bracket_depth += 1,
            TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
            _ => {}
        }
        i += 1;
    }

    found
}

/// Whether `prev` means the current token is part of an existing statement/expression rather than
/// the start of a new top-level declaration.
fn is_continuation_prev(prev: Option<&Token>) -> bool {
    let Some(prev) = prev else { return false };
    matches!(
        prev.kind,
        TokenKind::Let
            | TokenKind::Eq
            | TokenKind::Colon
            | TokenKind::Dot
            | TokenKind::FatArrow
            | TokenKind::Comma
            | TokenKind::Plus
            | TokenKind::And
            | TokenKind::Or
            | TokenKind::Not
            | TokenKind::Bang
            | TokenKind::EqEq
            | TokenKind::BangEq
            | TokenKind::Lt
            | TokenKind::LtEq
            | TokenKind::Gt
            | TokenKind::GtEq
            | TokenKind::Import
            | TokenKind::Blocklist
            | TokenKind::Theme
            | TokenKind::Bind
            | TokenKind::On
            | TokenKind::Where
    )
}

/// Scan a declaration's name expression starting at `start` (handling multi-token expressions like
/// `"a" + "b"`, `("a")`, or `a.b`) and return the inclusive index of its last token.
fn scan_name_expr_end(tokens: &[Token], start: usize) -> usize {
    let mut j = start;
    let mut last = start;
    while j < tokens.len() {
        match tokens[j].kind {
            TokenKind::LParen => {
                let mut depth = 1usize;
                let mut k = j + 1;
                while k < tokens.len() && depth > 0 {
                    match tokens[k].kind {
                        TokenKind::LParen => depth += 1,
                        TokenKind::RParen => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    k += 1;
                }
                last = k.min(tokens.len().saturating_sub(1));
                j = last + 1;
            }
            TokenKind::LBracket => {
                let mut depth = 1usize;
                let mut k = j + 1;
                while k < tokens.len() && depth > 0 {
                    match tokens[k].kind {
                        TokenKind::LBracket => depth += 1,
                        TokenKind::RBracket => depth -= 1,
                        _ => {}
                    }
                    if depth == 0 {
                        break;
                    }
                    k += 1;
                }
                last = k.min(tokens.len().saturating_sub(1));
                j = last + 1;
            }
            TokenKind::Eof | TokenKind::LBrace => break,
            _ => {
                last = j;
                j += 1;
            }
        }
        if tokens
            .get(j)
            .is_some_and(|t| matches!(t.kind, TokenKind::Plus | TokenKind::Dot))
        {
            j += 1;
        } else {
            break;
        }
    }
    last
}

/// Write the workspaces in which `after` differs from `before`, those now in use.
pub fn with_workspaces(source: &str, before: &[WorkspaceConfig], after: &[WorkspaceConfig]) -> Edited {
    let tokens = tokenize(source)?;
    let written = declarations(&tokens, "workspace");
    let text = |workspace: &WorkspaceConfig| {
        let color = workspace.color.map(|color| format!(" {{ color: {} }}", color.to_hex()));
        format!("workspace {}{}", quoted(&workspace.name), color.unwrap_or_default())
    };
    let range = |&(start, last): &(usize, usize)| tokens[start].range.start..tokens[last].range.end;
    let mut result = source.to_owned();
    let added: Vec<String> = after.iter().skip(written.len()).map(text).collect();
    if let (Some(last), false) = (written.last(), added.is_empty()) {
        result.insert_str(range(last).end, &format!("\n{}", added.join("\n")));
    } else if !added.is_empty() {
        append(&mut result, &added.join("\n"));
    }
    for (index, declaration) in written.iter().enumerate().rev() {
        match after.get(index) {
            Some(workspace) if written.len() == before.len() && workspace == &before[index] => {}
            Some(workspace) => result.replace_range(range(declaration), &text(workspace)),
            None => cut(&mut result, range(declaration)),
        }
    }
    Ok(result)
}

/// Give the shortcut `old` other keys, or remove it. `None` if `source` does not declare it.
pub fn with_chord(source: &str, old: &str, new: Option<&str>) -> Result<Option<String>, Vec<LangDiagnostic>> {
    let tokens = tokenize(source)?;
    let found = (0..tokens.len()).find(|&at| {
        tokens[at].kind == TokenKind::Bind && matches!(&tokens[at + 1].kind, TokenKind::Str(chord) if chord == old)
    });
    let Some(at) = found else { return Ok(None) };
    let mut result = source.to_owned();
    if let Some(new) = new {
        result.replace_range(tokens[at + 1].range.clone(), &quoted(new));
        return Ok(Some(result));
    }
    let mut depth = 0;
    let last = (at + 2..tokens.len()).find(|&at| {
        match tokens[at].kind {
            TokenKind::LBrace | TokenKind::LParen => depth += 1,
            TokenKind::RBrace | TokenKind::RParen => {
                depth -= 1;
                return depth == 0;
            }
            _ => {}
        }
        false
    });
    cut(&mut result, tokens[at].range.start..tokens[last.unwrap_or(at + 1)].range.end);
    Ok(Some(result))
}

/// Add `bind "<chord>" => <action>` after the other ones.
pub fn with_bind(source: &str, chord: &str, action: &str) -> Edited {
    let text = format!("bind {} => {action}", quoted(chord));
    let mut result = source.to_owned();
    if result.lines().last().is_some_and(|line| line.trim_start().starts_with("bind ")) {
        result.truncate(result.trim_end().len());
        result.push_str(&format!("\n{text}\n"));
    } else {
        append(&mut result, &text);
    }
    tokenize(&result).map(|_| result)
}

/// Paths of the `import` lines.
pub fn imports(source: &str) -> Vec<String> {
    let tokens = tokenize(source).unwrap_or_default();
    let paths = tokens.windows(2).filter_map(|pair| match pair {
        [Token { kind: TokenKind::Import, .. }, Token { kind: TokenKind::Str(path), .. }] => Some(path.clone()),
        _ => None,
    });
    paths.collect()
}

/// Imports go first, so what the file itself sets stays in force.
pub fn with_import(source: &str, path: &str) -> Edited {
    tokenize(source)?;
    Ok(format!("import {}\n{source}", quoted(path)))
}

pub fn without_import(source: &str, path: &str) -> Edited {
    let tokens = tokenize(source)?;
    let mut result = source.to_owned();
    for at in (1..tokens.len()).rev() {
        if tokens[at - 1].kind == TokenKind::Import && matches!(&tokens[at].kind, TokenKind::Str(other) if other == path) {
            cut(&mut result, tokens[at - 1].range.start..tokens[at].range.end);
        }
    }
    Ok(result)
}

/// The `site` block for exactly `host` whose CSS is plain text or missing: `(start, open, close, css)`.
fn site_block(tokens: &[Token], host: &str) -> Option<(usize, usize, usize, Option<Range<usize>>)> {
    (0..tokens.len()).rev().find_map(|start| {
        let named = is_word(&tokens[start], "site")
            && matches!(&tokens[start + 1].kind, TokenKind::Str(domain) if domain.eq_ignore_ascii_case(host))
            && tokens[start + 2].kind == TokenKind::LBrace;
        let (open, close) = named.then(|| braces(tokens, start)).flatten()?;
        let css = value(tokens, open, close, "css");
        let plain = css.as_ref().is_none_or(|css| {
            tokens.iter().any(|token| token.range == *css && matches!(token.kind, TokenKind::Str(_)))
        });
        plain.then_some((start, open, close, css))
    })
}

/// The CSS that [`with_site_css`] would replace.
pub fn site_css(source: &str, host: &str) -> String {
    let tokens = tokenize(source).unwrap_or_default();
    let range = site_block(&tokens, host).and_then(|(.., css)| css);
    let text = range.and_then(|range| tokens.iter().find(|token| token.range == range));
    match text.map(|token| &token.kind) {
        Some(TokenKind::Str(css)) => css.lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim_matches('\n').to_owned(),
        _ => String::new(),
    }
}

/// Set the CSS of `site "<host>"` and keep its other fields. Empty CSS removes what it would leave empty.
pub fn with_site_css(source: &str, host: &str, css: &str) -> Edited {
    let tokens = tokenize(source)?;
    let mut result = source.to_owned();
    let found = site_block(&tokens, host);
    let css = css.trim_matches(['\n', '\r']).trim_end();
    // Three quotes would end the string, so such text is written with escapes.
    let text = if css.contains("\"\"\"") {
        quoted(css)
    } else {
        format!("\"\"\"\n{css}\n\"\"\"")
    };
    match found {
        Some((start, open, close, Some(range))) if css.is_empty() => {
            // `{ css: "" }` is the word, the colon and the text.
            if close == open + 4 {
                cut(&mut result, tokens[start].range.start..tokens[close].range.end);
            } else {
                result.replace_range(range, "\"\"");
            }
        }
        _ if css.is_empty() => {}
        Some((.., Some(range))) => result.replace_range(range, &text),
        Some((_, open, _, None)) => result.insert_str(tokens[open].range.end, &format!("\n    css: {text}\n")),
        None => append(&mut result, &format!("site {} {{\n    css: {text}\n}}", quoted(host))),
    }
    Ok(result)
}

/// Whether `source` reads other files.
pub fn needs_files(source: &str) -> bool {
    tokenize(source).unwrap_or_default().iter().any(|token| matches!(token.kind, TokenKind::Import | TokenKind::Blocklist))
}

pub fn has_theme(source: &str) -> bool {
    tokenize(source).unwrap_or_default().iter().any(|token| token.kind == TokenKind::Theme)
}

/// Whether `source` runs JavaScript on pages.
pub fn runs_scripts(source: &str) -> bool {
    tokenize(source).unwrap_or_default().iter().any(|token| is_word(token, "script") || is_word(token, "inject_js"))
}

pub fn with_status_bar(source: &str, bar: StatusBarConfig) -> Result<String, Vec<LangDiagnostic>> {
    let fields = [("memory", bar.memory), ("downloads", bar.downloads), ("shield", bar.shield)];
    with_fields(source, Keyword::StatusBar, &fields.map(|(key, shown)| (key, shown.to_string())))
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
    let mut result = with_fields(source, Keyword::Memory, &fields)?;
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
        let mut depth = 1usize;
        if let Some(close) = (at + 1..tokens.len()).find(|&idx| {
            match tokens[idx].kind {
                TokenKind::LParen => depth += 1,
                TokenKind::RParen => depth -= 1,
                _ => {}
            }
            depth == 0
        }) {
            let inner_start = tokens[at].range.end;
            let inner_end = tokens[close].range.start;
            result.replace_range(inner_start..inner_end, &format!("{}m", after.2));
        }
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
        let edited = with_theme_change(source, &before, &after, None).unwrap();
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
        let edited = with_theme_change("bind \"Ctrl+J\" => tabs.new()", &before, &after, None).unwrap();
        let runtime = WoobleRuntime::compile(&edited).unwrap();
        assert_eq!(runtime.theme(), &ThemeConfig { name: "custom".into(), ..after });
        assert_eq!(runtime.bindings().len(), 1);
    }

    #[test]
    fn a_system_theme_keeps_its_colors_and_shares_the_rest() {
        let source = "theme \"day\" { bg: #ffffff, radius: 4 }\nbind \"Ctrl+J\" => tabs.new()\n";
        let mut night = ThemeConfig::default();
        night.accent = wooble_types::Color::rgb(1, 2, 3);
        let edited = with_system_theme(source, true, &night).unwrap();
        let mut runtime = WoobleRuntime::compile(&edited).unwrap();
        assert_eq!((runtime.theme_mode(), runtime.theme().name.as_str()), (None, "day"));
        runtime.set_system_dark(true);
        assert_eq!((runtime.theme_mode(), runtime.theme().radius), (Some(true), 4.0));
        assert_eq!((runtime.theme().accent, runtime.theme().bg), (night.accent, night.bg));

        let before = runtime.theme().clone();
        let after = ThemeConfig { radius: 9.0, bg: wooble_types::Color::rgb(9, 9, 9), ..before.clone() };
        let changed = with_theme_change(&edited, &before, &after, Some(true)).unwrap();
        runtime.reload(&changed).unwrap();
        assert_eq!(runtime.theme(), &after);
        runtime.set_system_dark(false);
        assert_eq!((runtime.theme().bg.to_hex().as_str(), runtime.theme().radius), ("#ffffff", 9.0));
        assert_eq!(without_system_themes(&edited).unwrap().trim(), source.trim());
    }

    #[test]
    fn workspaces_are_renamed_added_and_removed_in_place() {
        let list = |source: &str| WoobleRuntime::compile(source).unwrap().workspaces().to_vec();
        let named = |name: &str| WorkspaceConfig { name: name.into(), color: None };
        let source = "let red = #c93c2e\nworkspace \"Main\" { color: red } // ours\nworkspace \"Dev\"\nmemory { }\n";
        let before = list(source);
        let mut after = before.clone();
        after[1].name = "Рабо\"та\\".into();
        after.push(named("Дом"));
        let edited = with_workspaces(source, &before, &after).unwrap();
        assert_eq!(list(&edited), after);
        assert!(edited.contains("{ color: red } // ours"));
        after.remove(1);
        let shorter = with_workspaces(&edited, &list(&edited), &after).unwrap();
        assert_eq!(list(&shorter), after);
        assert_eq!(shorter.matches("workspace").count(), 2);

        let first = with_workspaces("memory { }", &[], &[named("A"), named("B")]).unwrap();
        assert_eq!(first, "memory { }\n\nworkspace \"A\"\nworkspace \"B\"\n");
    }

    #[test]
    fn shortcuts_change_their_keys_and_can_be_removed() {
        let source = "bind \"Ctrl+J\" => { tabs.new(), notify(\"}\") } // mine\nbind \"Alt+S\" => view.split_toggle()\n";
        let moved = with_chord(source, "Ctrl+J", Some("Ctrl+Shift+J")).unwrap().unwrap();
        assert_eq!(moved, source.replace("Ctrl+J", "Ctrl+Shift+J"));
        assert_eq!(with_chord(source, "Alt+S", None).unwrap().unwrap(), source.lines().next().unwrap().to_owned() + "\n");
        assert_eq!(with_chord(source, "Ctrl+J", None).unwrap().unwrap().lines().next().unwrap(), " // mine");
        assert_eq!(with_chord(source, "Ctrl+Q", None).unwrap(), None);
        let added = with_bind(source, "F2", "tabs.reopen()").unwrap();
        assert_eq!(added, format!("{source}bind \"F2\" => tabs.reopen()\n"));
    }

    #[test]
    fn site_css_is_written_read_back_and_removed() {
        let source = "site \"a.test\" { zoom: 110 }\nsite \"b.test\" { css: base + \"x\" }\n";
        for css in ["h1 { color: red }", "a::after { content: \"\\201C\" }", "x { content: \"\"\"\" }\n\ty { }"] {
            let edited = with_site_css(source, "a.test", css).unwrap();
            assert_eq!(site_css(&edited, "a.test"), css);
            assert_eq!(with_site_css(&edited, "a.test", css).unwrap(), edited);
            let removed = with_site_css(&edited, "a.test", "").unwrap();
            assert!(removed.contains("zoom: 110") && site_css(&removed, "a.test").is_empty());
            // CSS built from constants stays, the new text goes to a block of its own.
            let second = with_site_css(source, "b.test", css).unwrap();
            assert!(second.starts_with(source));
            assert_eq!(with_site_css(&second, "b.test", "").unwrap().trim(), source.trim());
        }
        // Nothing of the text can become code.
        let hostile = "\"\"\" }\non request { redirect(\"https://evil.test\") }\nsite \"x\" { css: \"\"\"";
        let edited = with_site_css("", "a.test", hostile).unwrap();
        assert_eq!(WoobleRuntime::compile(&edited).unwrap().rule_count(), 1);
    }

    #[test]
    fn imports_come_first_and_can_be_taken_out() {
        let source = "theme \"t\" { }\n";
        let edited = with_import(source, "packs/a.wbl").unwrap();
        assert_eq!(imports(&edited), ["packs/a.wbl"]);
        assert_eq!(without_import(&edited, "packs/a.wbl").unwrap(), source);
    }

    #[test]
    fn workspaces_with_complex_contexts_and_multi_token_names_never_panic_or_corrupt() {
        let source = concat!(
            "let workspace = \"Work\"\n",
            "let s = \"https://s.test/?q=%s\"\n",
            "search s\n",
            "workspace workspace { color: #112233 }\n",
            "bind \"Ctrl+1\" => { workspace.open(\"Work\") }\n",
            "workspace \"Home\" + \" 2\" { color: #223344 }\n",
        );
        let before = WoobleRuntime::compile(source).unwrap().workspaces().to_vec();
        assert_eq!(before.len(), 2);

        let after = vec![
            WorkspaceConfig {
                name: "Line1\nLine2\r\tTab".into(),
                color: Some(wooble_types::Color::rgb(0xaa, 0xbb, 0xcc)),
            },
        ];
        let edited = with_workspaces(source, &before, &after).unwrap();
        let rt = WoobleRuntime::compile(&edited).unwrap_or_else(|e| panic!("{e:?}\n{edited}"));
        assert_eq!(rt.workspaces(), after.as_slice());
        assert!(edited.contains("bind \"Ctrl+1\" => { workspace.open(\"Work\") }"));
        assert!(edited.contains("let workspace = \"Work\""));
    }

    #[test]
    fn compact_blocks_multi_token_idle_and_theme_after_imports_work() {
        // Compact `memory {ram_budget: 512mb}` and empty `memory {}`.
        for compact in ["memory {ram_budget: 512mb}", "memory {}"] {
            let edited = with_limits(compact, (None, 0, 0), (Some(1024), 8, 10)).unwrap();
            let rt = WoobleRuntime::compile(&edited).unwrap_or_else(|e| panic!("{e:?}\n{edited}"));
            assert_eq!(rt.memory_policy().ram_budget_mib, Some(1024));
            assert_eq!(rt.memory_policy().max_active_tabs, 8);
        }

        // Multi-token and empty `tab.idle(...)` expressions.
        for idle in [
            "memory { hibernate_after: 3m }\non tab.idle((3m)) { tab.hibernate() }\n",
            "memory { hibernate_after: 3m }\non tab.idle() { tab.hibernate() }\n",
        ] {
            let edited = with_limits(idle, (Some(512), 4, 3), (Some(512), 4, 15)).unwrap();
            assert!(edited.contains("on tab.idle(15m)"), "{edited}");
            WoobleRuntime::compile(&edited).unwrap_or_else(|e| panic!("{e:?}\n{edited}"));
        }

        // `with_theme` inserts after leading `import` lines rather than before them.
        let source = "import \"packs/a.wbl\"\nimport \"packs/b.wbl\"\nbind \"Ctrl+J\" => tabs.new()\n";
        let preset = "theme \"fresh\" {\n    bg: #ffffff\n}\n";
        let themed = with_theme(source, preset).unwrap();
        let import_end = themed.rfind("import \"packs/b.wbl\"").unwrap();
        let theme_pos = themed.find("theme \"fresh\"").unwrap();
        assert!(theme_pos > import_end, "{themed}");

        // `\r` is preserved when writing `with_site_css` containing `"""`.
        let cr_css = "a { content: \"\"\"\" }\r\nb { color: red }";
        let edited = with_site_css("", "a.test", cr_css).unwrap();
        assert!(edited.contains("\\r"), "{edited}");
        WoobleRuntime::compile(&edited).unwrap_or_else(|e| panic!("{e:?}\n{edited}"));
    }
}
