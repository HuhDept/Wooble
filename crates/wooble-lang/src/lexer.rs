//! Lexer for Wooble Lang (`.wbl`) with 1-based line and column span tracking.

use wooble_types::{Color, LangDiagnostic};

/// 1-based source location for tokens, AST nodes, and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
}

impl Span {
    pub const fn new(line: usize, col: usize) -> Self {
        Self { line, col }
    }
}

/// Token variants produced by the lexer.
#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Theme,
    Memory,
    StatusBar,
    On,
    Where,
    Bind,
    Let,
    Import,
    Blocklist,
    And,
    Or,
    Not,

    // Literals
    Ident(String),
    Str(String),
    Int(i64),
    Float(f64),
    /// Duration normalized to seconds (`500ms` => `0.5`, `3m` => `180.0`, `1h` => `3600.0`).
    Duration(f64),
    MemoryMiB(u64),
    Color(Color),
    Bool(bool),

    // Multi-char operators
    FatArrow, // =>
    EqEq,     // ==
    BangEq,   // !=
    LtEq,     // <=
    GtEq,     // >=

    // Single-char operators & delimiters
    Lt,       // <
    Gt,       // >
    Bang,     // !
    Plus,     // +
    Eq,       // =
    Dot,      // .
    Colon,    // :
    Comma,    // ,
    LParen,   // (
    RParen,   // )
    LBrace,   // {
    RBrace,   // }
    LBracket, // [
    RBracket, // ]

    Eof,
}

impl TokenKind {
    pub fn describe(&self) -> &'static str {
        match self {
            TokenKind::Theme => "`theme`",
            TokenKind::Memory => "`memory`",
            TokenKind::StatusBar => "`status_bar`",
            TokenKind::On => "`on`",
            TokenKind::Where => "`where`",
            TokenKind::Bind => "`bind`",
            TokenKind::Let => "`let`",
            TokenKind::Import => "`import`",
            TokenKind::Blocklist => "`blocklist`",
            TokenKind::And => "`and`",
            TokenKind::Or => "`or`",
            TokenKind::Not => "`not`",
            TokenKind::Ident(_) => "identifier",
            TokenKind::Str(_) => "string literal",
            TokenKind::Int(_) => "integer literal",
            TokenKind::Float(_) => "float literal",
            TokenKind::Duration(_) => "duration literal",
            TokenKind::MemoryMiB(_) => "memory-size literal",
            TokenKind::Color(_) => "hex color literal",
            TokenKind::Bool(_) => "boolean literal",
            TokenKind::FatArrow => "`=>`",
            TokenKind::EqEq => "`==`",
            TokenKind::BangEq => "`!=`",
            TokenKind::LtEq => "`<=`",
            TokenKind::GtEq => "`>=`",
            TokenKind::Lt => "`<`",
            TokenKind::Gt => "`>`",
            TokenKind::Bang => "`!`",
            TokenKind::Plus => "`+`",
            TokenKind::Eq => "`=`",
            TokenKind::Dot => "`.`",
            TokenKind::Colon => "`:`",
            TokenKind::Comma => "`,`",
            TokenKind::LParen => "`(`",
            TokenKind::RParen => "`)`",
            TokenKind::LBrace => "`{`",
            TokenKind::RBrace => "`}`",
            TokenKind::LBracket => "`[`",
            TokenKind::RBracket => "`]`",
            TokenKind::Eof => "end of file",
        }
    }
}

/// A single lexical token with its source span.
#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// Byte offsets in the source.
    pub range: std::ops::Range<usize>,
}

/// Tokenize a `.wbl` source string into tokens or collect all lexical diagnostics.
pub fn tokenize(source: &str) -> Result<Vec<Token>, Vec<LangDiagnostic>> {
    let mut lexer = Lexer::new(source);
    lexer.lex_all();
    if lexer.errors.is_empty() {
        Ok(lexer.tokens)
    } else {
        Err(lexer.errors)
    }
}

/// The tokens of text that is still being typed: whatever could not be read is left out.
pub fn tokenize_unfinished(source: &str) -> Vec<Token> {
    let mut lexer = Lexer::new(source);
    lexer.lex_all();
    lexer.tokens
}

struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    token_start: usize,
    line: usize,
    col: usize,
    tokens: Vec<Token>,
    errors: Vec<LangDiagnostic>,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            token_start: 0,
            line: 1,
            col: 1,
            tokens: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn span(&self) -> Span {
        Span::new(self.line, self.col)
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_next_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn peek_char(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn bump_char(&mut self) -> Option<char> {
        let ch = self.peek_char()?;
        self.pos += ch.len_utf8();
        if ch == '\r' {
            if self.peek_byte() == Some(b'\n') {
                self.pos += 1;
            }
            self.line += 1;
            self.col = 1;
        } else if ch == '\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(ch)
    }

    fn push_error(&mut self, span: Span, message: impl Into<String>) {
        self.errors.push(LangDiagnostic {
            line: span.line,
            col: span.col,
            message: message.into(),
        });
    }

    fn push_token(&mut self, kind: TokenKind, span: Span) {
        self.tokens.push(Token { kind, span, range: self.token_start..self.pos });
    }

    fn lex_all(&mut self) {
        loop {
            self.skip_whitespace_and_comments();
            let span = self.span();
            self.token_start = self.pos;
            let Some(b) = self.peek_byte() else {
                self.push_token(TokenKind::Eof, span);
                break;
            };

            match b {
                b'#' => self.lex_color(span),
                b'"' => self.lex_string(span),
                b'0'..=b'9' => self.lex_number_or_duration(span),
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.lex_ident_or_keyword(span),
                b'=' => {
                    self.bump_char();
                    match self.peek_byte() {
                        Some(b'>') => {
                            self.bump_char();
                            self.push_token(TokenKind::FatArrow, span);
                        }
                        Some(b'=') => {
                            self.bump_char();
                            self.push_token(TokenKind::EqEq, span);
                        }
                        _ => self.push_token(TokenKind::Eq, span),
                    }
                }
                b'!' => {
                    self.bump_char();
                    if self.peek_byte() == Some(b'=') {
                        self.bump_char();
                        self.push_token(TokenKind::BangEq, span);
                    } else {
                        self.push_token(TokenKind::Bang, span);
                    }
                }
                b'<' => {
                    self.bump_char();
                    if self.peek_byte() == Some(b'=') {
                        self.bump_char();
                        self.push_token(TokenKind::LtEq, span);
                    } else {
                        self.push_token(TokenKind::Lt, span);
                    }
                }
                b'>' => {
                    self.bump_char();
                    if self.peek_byte() == Some(b'=') {
                        self.bump_char();
                        self.push_token(TokenKind::GtEq, span);
                    } else {
                        self.push_token(TokenKind::Gt, span);
                    }
                }
                b'+' => {
                    self.bump_char();
                    self.push_token(TokenKind::Plus, span);
                }
                b'.' => {
                    self.bump_char();
                    self.push_token(TokenKind::Dot, span);
                }
                b':' => {
                    self.bump_char();
                    self.push_token(TokenKind::Colon, span);
                }
                b',' => {
                    self.bump_char();
                    self.push_token(TokenKind::Comma, span);
                }
                b'(' => {
                    self.bump_char();
                    self.push_token(TokenKind::LParen, span);
                }
                b')' => {
                    self.bump_char();
                    self.push_token(TokenKind::RParen, span);
                }
                b'{' => {
                    self.bump_char();
                    self.push_token(TokenKind::LBrace, span);
                }
                b'}' => {
                    self.bump_char();
                    self.push_token(TokenKind::RBrace, span);
                }
                b'[' => {
                    self.bump_char();
                    self.push_token(TokenKind::LBracket, span);
                }
                b']' => {
                    self.bump_char();
                    self.push_token(TokenKind::RBracket, span);
                }
                _ => {
                    let ch = self.bump_char().unwrap_or('?');
                    self.push_error(span, format!("unexpected character `{ch}`"));
                }
            }
        }
    }

    fn skip_whitespace_and_comments(&mut self) {
        loop {
            while let Some(ch) = self.peek_char() {
                if ch.is_whitespace() {
                    self.bump_char();
                } else {
                    break;
                }
            }

            if self.peek_byte() == Some(b'/') && self.peek_next_byte() == Some(b'/') {
                while let Some(ch) = self.peek_char() {
                    if ch == '\n' || ch == '\r' {
                        break;
                    }
                    self.bump_char();
                }
                continue;
            }

            if self.peek_byte() == Some(b'/') && self.peek_next_byte() == Some(b'*') {
                let start_span = self.span();
                self.bump_char(); // /
                self.bump_char(); // *
                let mut closed = false;
                while self.pos < self.bytes.len() {
                    if self.peek_byte() == Some(b'*') && self.peek_next_byte() == Some(b'/') {
                        self.bump_char();
                        self.bump_char();
                        closed = true;
                        break;
                    }
                    self.bump_char();
                }
                if !closed {
                    self.push_error(start_span, "unterminated block comment");
                    break;
                }
                continue;
            }

            break;
        }
    }

    fn lex_color(&mut self, span: Span) {
        let start = self.pos;
        self.bump_char(); // consume '#'
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_alphanumeric() {
                self.bump_char();
            } else {
                break;
            }
        }
        let lexeme = &self.src[start..self.pos];
        match Color::from_hex(lexeme) {
            Some(color) => self.push_token(TokenKind::Color(color), span),
            None => self.push_error(
                span,
                format!("invalid hex color `{lexeme}` (expected `#rrggbb` or `#rrggbbaa`)"),
            ),
        }
    }

    /// `"""…"""`: any number of lines, taken as they are, so CSS and scripts need no escapes.
    fn lex_block_string(&mut self, span: Span) {
        const QUOTES: &str = "\"\"\"";
        self.pos += QUOTES.len();
        self.col += QUOTES.len();
        let start = self.pos;
        while !self.src[self.pos..].starts_with(QUOTES) {
            if self.bump_char().is_none() {
                self.push_error(span, "unterminated `\"\"\"` string");
                return;
            }
        }
        let text = self.src[start..self.pos].to_owned();
        self.pos += QUOTES.len();
        self.col += QUOTES.len();
        self.push_token(TokenKind::Str(text), span);
    }

    fn lex_string(&mut self, span: Span) {
        if self.src[self.pos..].starts_with("\"\"\"") {
            return self.lex_block_string(span);
        }
        self.bump_char(); // opening '"'
        let mut out = String::new();
        let mut closed = false;
        while let Some(ch) = self.bump_char() {
            match ch {
                '"' => {
                    closed = true;
                    break;
                }
                '\\' => {
                    let esc_span = self.span();
                    match self.bump_char() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('r') => out.push('\r'),
                        Some(other) => {
                            self.push_error(
                                esc_span,
                                format!("unknown string escape sequence `\\{other}`"),
                            );
                        }
                        None => break,
                    }
                }
                '\n' | '\r' => {
                    self.push_error(span, "unterminated string literal");
                    return;
                }
                other => out.push(other),
            }
        }
        if !closed {
            self.push_error(span, "unterminated string literal");
            return;
        }
        self.push_token(TokenKind::Str(out), span);
    }

    fn lex_number_or_duration(&mut self, span: Span) {
        let num_start = self.pos;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_digit() {
                self.bump_char();
            } else {
                break;
            }
        }

        let mut is_float = false;
        if self.peek_byte() == Some(b'.')
            && self.peek_next_byte().is_some_and(|b| b.is_ascii_digit())
        {
            is_float = true;
            self.bump_char(); // '.'
            while let Some(b) = self.peek_byte() {
                if b.is_ascii_digit() {
                    self.bump_char();
                } else {
                    break;
                }
            }
        }
        let num_end = self.pos;
        let num_str = &self.src[num_start..num_end];

        // Check for a trailing duration unit suffix (e.g., `ms`, `s`, `m`, `h`).
        if self
            .peek_byte()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        {
            let unit_start = self.pos;
            while let Some(b) = self.peek_byte() {
                if b.is_ascii_alphanumeric() || b == b'_' {
                    self.bump_char();
                } else {
                    break;
                }
            }
            let unit = &self.src[unit_start..self.pos];
            if matches!(unit, "mb" | "gb") {
                let scale = if unit == "gb" { 1024.0 } else { 1.0 };
                match num_str.parse::<f64>().map(|number| number * scale) {
                    Ok(mib) if mib >= 1.0 && mib < u64::MAX as f64 => {
                        self.push_token(TokenKind::MemoryMiB(mib.round() as u64), span);
                    }
                    _ => self.push_error(span, format!("invalid memory size `{num_str}{unit}`")),
                }
                return;
            }
            let multiplier = match unit {
                "ms" => 0.001,
                "s" => 1.0,
                "m" => 60.0,
                "h" => 3600.0,
                _ => {
                    self.push_error(
                        span,
                        format!(
                            "invalid unit `{unit}` on `{num_str}{unit}` (expected `ms`, `s`, `m`, `h`, `mb`, or `gb`)"
                        ),
                    );
                    return;
                }
            };
            match num_str.parse::<f64>().map(|v| v * multiplier) {
                Ok(secs) if secs.is_finite() => {
                    self.push_token(TokenKind::Duration(secs), span);
                }
                _ => {
                    self.push_error(span, format!("invalid duration literal `{num_str}{unit}`"));
                }
            }
            return;
        }

        if is_float {
            match num_str.parse::<f64>() {
                Ok(v) if v.is_finite() => self.push_token(TokenKind::Float(v), span),
                _ => self.push_error(span, format!("invalid float literal `{num_str}`")),
            }
        } else {
            match num_str.parse::<i64>() {
                Ok(v) => self.push_token(TokenKind::Int(v), span),
                Err(_) => self.push_error(span, format!("integer literal `{num_str}` out of range")),
            }
        }
    }

    fn lex_ident_or_keyword(&mut self, span: Span) {
        let start = self.pos;
        while let Some(b) = self.peek_byte() {
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.bump_char();
            } else {
                break;
            }
        }
        let ident = &self.src[start..self.pos];
        let kind = match ident {
            "theme" => TokenKind::Theme,
            "memory" => TokenKind::Memory,
            "status_bar" => TokenKind::StatusBar,
            "on" => TokenKind::On,
            "where" => TokenKind::Where,
            "bind" => TokenKind::Bind,
            "let" => TokenKind::Let,
            "import" => TokenKind::Import,
            "blocklist" => TokenKind::Blocklist,
            "and" => TokenKind::And,
            "or" => TokenKind::Or,
            "not" => TokenKind::Not,
            "true" => TokenKind::Bool(true),
            "false" => TokenKind::Bool(false),
            _ => TokenKind::Ident(ident.to_string()),
        };
        self.push_token(kind, span);
    }
}
