//! Recursive-descent parser for Wooble Lang (`.wbl`) with diagnostic recovery.

use wooble_types::LangDiagnostic;

use crate::ast::{
    ActionCall, BinaryOp, BindDecl, Expr, ExprKind, FieldEntry, FieldValue, FileDecl, HookDecl, HookEvent,
    Item, LetDecl, MemoryBlock, NamedArg, Program, SearchDecl, SiteBlock, Stmt, ThemeBlock, UnaryOp, WorkspaceDecl,
};
use crate::lexer::{Span, Token, TokenKind, tokenize};

/// Lex and parse a `.wbl` source string into a `Program` AST.
pub fn parse(source: &str) -> Result<Program, Vec<LangDiagnostic>> {
    let tokens = tokenize(source)?;
    parse_tokens(tokens)
}

/// Parse a token stream produced by [`crate::lexer::tokenize`].
pub fn parse_tokens(tokens: Vec<Token>) -> Result<Program, Vec<LangDiagnostic>> {
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program();
    if parser.errors.is_empty() {
        Ok(program)
    } else {
        Err(parser.errors)
    }
}

/// Maximum nesting depth for expressions, groups, lists, and blocks so malicious input
/// cannot overflow the native call stack.
const MAX_DEPTH: usize = 64;

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    depth: usize,
    errors: Vec<LangDiagnostic>,
}

impl Parser {
    fn new(mut tokens: Vec<Token>) -> Self {
        if !matches!(tokens.last().map(|t| &t.kind), Some(TokenKind::Eof)) {
            let (span, end) = tokens
                .last()
                .map_or((Span::new(1, 1), 0), |t| (t.span, t.range.end));
            tokens.push(Token {
                kind: TokenKind::Eof,
                span,
                range: end..end,
            });
        }
        Self {
            tokens,
            pos: 0,
            depth: 0,
            errors: Vec::new(),
        }
    }

    fn with_depth<T>(
        &mut self,
        span: Span,
        f: impl FnOnce(&mut Self) -> Result<T, ()>,
    ) -> Result<T, ()> {
        if self.depth >= MAX_DEPTH {
            self.error(span, "nesting depth limit exceeded");
            return Err(());
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn current(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("token stream must end with Eof"))
    }

    fn peek(&self, offset: usize) -> &Token {
        self.tokens
            .get(self.pos + offset)
            .unwrap_or_else(|| self.tokens.last().expect("token stream must end with Eof"))
    }

    fn span(&self) -> Span {
        self.current().span
    }

    fn at_eof(&self) -> bool {
        matches!(self.current().kind, TokenKind::Eof)
    }

    fn bump(&mut self) -> Token {
        if self.pos < self.tokens.len() {
            let tok = self.tokens[self.pos].clone();
            if !matches!(tok.kind, TokenKind::Eof) {
                self.pos += 1;
            }
            tok
        } else {
            self.current().clone()
        }
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.errors.push(LangDiagnostic {
            line: span.line,
            col: span.col,
            message: message.into(),
        });
    }

    fn expect(&mut self, expected: &TokenKind) -> Result<Token, ()> {
        if &self.current().kind == expected {
            Ok(self.bump())
        } else {
            let found = self.current().kind.describe();
            let span = self.span();
            self.error(
                span,
                format!("expected {}, found {found}", expected.describe()),
            );
            Err(())
        }
    }

    fn expect_ident(&mut self, context: &str) -> Result<(String, Span), ()> {
        let span = self.span();
        match &self.current().kind {
            TokenKind::Ident(_) => {
                let tok = self.bump();
                if let TokenKind::Ident(s) = tok.kind {
                    Ok((s, tok.span))
                } else {
                    unreachable!()
                }
            }
            other => {
                let desc = other.describe();
                self.error(span, format!("expected {context}, found {desc}"));
                Err(())
            }
        }
    }

    /// `site`, `workspace`, `command`, `search`, `if` and `else` are words only where they fit, so a constant
    /// may still have such a name.
    fn at_word(&self, word: &str) -> bool {
        matches!(&self.current().kind, TokenKind::Ident(name) if name == word)
    }

    fn at_declaration(&self, word: &str) -> bool {
        self.at_word(word) && matches!(self.peek(1).kind, TokenKind::Str(_) | TokenKind::Ident(_) | TokenKind::LBracket)
    }

    fn is_top_level_start(&self) -> bool {
        ["site", "workspace", "command", "search"].iter().any(|word| self.at_declaration(word)) || matches!(
            self.current().kind,
            TokenKind::Let
                | TokenKind::Theme
                | TokenKind::Memory
                | TokenKind::StatusBar
                | TokenKind::On
                | TokenKind::Bind
                | TokenKind::Import
                | TokenKind::Blocklist
                | TokenKind::Eof
        )
    }

    fn sync_top_level(&mut self, start_pos: usize) {
        if self.pos == start_pos && !self.at_eof() {
            self.bump();
        }
        while !self.is_top_level_start() {
            if matches!(self.current().kind, TokenKind::RBrace) {
                self.bump();
                break;
            }
            self.bump();
        }
    }

    fn sync_block_entry(&mut self) {
        while !self.at_eof() {
            match self.current().kind {
                TokenKind::RBrace => break,
                TokenKind::Comma => {
                    self.bump();
                    break;
                }
                TokenKind::Ident(_) if matches!(self.peek(1).kind, TokenKind::Colon) => break,
                _ if self.is_top_level_start() => break,
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn sync_hook_stmt(&mut self) {
        while !self.at_eof() {
            match self.current().kind {
                TokenKind::RBrace => break,
                TokenKind::Comma => {
                    self.bump();
                    break;
                }
                TokenKind::Ident(_)
                    if matches!(self.peek(1).kind, TokenKind::LParen | TokenKind::Dot) =>
                {
                    break;
                }
                _ if self.is_top_level_start() => break,
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn parse_program(&mut self) -> Program {
        let mut items = Vec::new();
        while !self.at_eof() {
            let start_pos = self.pos;
            let item_res = match self.current().kind {
                TokenKind::Let => self.parse_let().map(Item::Let),
                TokenKind::Theme => self.parse_theme().map(Item::Theme),
                TokenKind::Memory => self.parse_config_block().map(Item::Memory),
                TokenKind::StatusBar => self.parse_config_block().map(Item::StatusBar),
                TokenKind::Bind => self.parse_bind().map(Item::Bind),
                TokenKind::On => self.parse_hook().map(Item::Hook),
                TokenKind::Import => self.parse_file_decl().map(Item::Import),
                TokenKind::Blocklist => self.parse_file_decl().map(Item::Blocklist),
                _ if self.at_declaration("command") => self.parse_bind().map(Item::Command),
                _ if self.at_declaration("search") => self.parse_search().map(Item::Search),
                _ if self.at_declaration("site") => self.parse_site().map(Item::Site),
                _ if self.at_declaration("workspace") => self.parse_workspace().map(Item::Workspace),
                _ => {
                    let span = self.span();
                    let found = self.current().kind.describe();
                    self.error(
                        span,
                        format!(
                            "unexpected {found} at top level (expected `let`, `theme`, `memory`, `site`, `workspace`, `on`, `bind`, `command`, or `search`)"
                        ),
                    );
                    Err(())
                }
            };

            match item_res {
                Ok(item) => items.push(item),
                Err(()) => self.sync_top_level(start_pos),
            }
        }
        Program { items }
    }

    fn parse_file_decl(&mut self) -> Result<FileDecl, ()> {
        let directive = self.bump();
        if let TokenKind::Str(path) = &self.current().kind {
            let path = path.clone();
            self.bump();
            Ok(FileDecl { path, span: directive.span })
        } else {
            self.error(self.span(), "expected a quoted file path");
            Err(())
        }
    }

    fn parse_let(&mut self) -> Result<LetDecl, ()> {
        let span = self.bump().span; // `let`
        let (name, name_span) = self.expect_ident("constant name after `let`")?;
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        Ok(LetDecl {
            name,
            name_span,
            value,
            span,
        })
    }

    fn parse_theme(&mut self) -> Result<ThemeBlock, ()> {
        let span = self.bump().span; // `theme`
        let name_span = self.span();
        let name = match &self.current().kind {
            TokenKind::Str(_) => {
                let tok = self.bump();
                let TokenKind::Str(s) = tok.kind else {
                    unreachable!()
                };
                Expr {
                    kind: ExprKind::Str(s),
                    span: name_span,
                }
            }
            TokenKind::Ident(_) => {
                let tok = self.bump();
                let TokenKind::Ident(s) = tok.kind else {
                    unreachable!()
                };
                Expr {
                    kind: ExprKind::Ident(s),
                    span: name_span,
                }
            }
            other => {
                let desc = other.describe();
                self.error(name_span, format!("expected theme name string, found {desc}"));
                return Err(());
            }
        };
        let dark = match &self.current().kind {
            TokenKind::Ident(word) if word == "dark" => Some(true),
            TokenKind::Ident(word) if word == "light" => Some(false),
            _ => None,
        };
        if dark.is_some() {
            self.bump();
        }
        self.expect(&TokenKind::LBrace)?;
        let fields = self.parse_fields_block();
        self.expect(&TokenKind::RBrace)?;
        Ok(ThemeBlock { name, dark, fields, span })
    }

    fn parse_config_block(&mut self) -> Result<MemoryBlock, ()> {
        let span = self.bump().span;
        self.expect(&TokenKind::LBrace)?;
        let fields = self.parse_fields_block();
        self.expect(&TokenKind::RBrace)?;
        Ok(MemoryBlock { fields, span })
    }

    fn parse_fields_block(&mut self) -> Vec<FieldEntry> {
        let mut fields = Vec::new();
        while !self.at_eof() && !matches!(self.current().kind, TokenKind::RBrace) {
            // `memory` starts a block, but is also a field of `status_bar`.
            if self.is_top_level_start() && self.peek(1).kind != TokenKind::Colon {
                break;
            }
            let start_pos = self.pos;
            match self.parse_field_entry() {
                Ok(entry) => {
                    fields.push(entry);
                    if matches!(self.current().kind, TokenKind::Comma) {
                        self.bump();
                    }
                }
                Err(()) => {
                    if self.pos == start_pos && !self.at_eof() {
                        self.bump();
                    }
                    self.sync_block_entry();
                }
            }
        }
        fields
    }

    fn parse_field_entry(&mut self) -> Result<FieldEntry, ()> {
        let (key, key_span) = if self.current().kind == TokenKind::Memory {
            ("memory".to_string(), self.bump().span)
        } else {
            self.expect_ident("field name")?
        };
        self.expect(&TokenKind::Colon)?;

        let value = if matches!(self.current().kind, TokenKind::Ident(_))
            && matches!(self.peek(1).kind, TokenKind::LParen)
        {
            let (name, span) = self.expect_ident("constructor name")?;
            self.expect(&TokenKind::LParen)?;
            let mut args = Vec::new();
            while !self.at_eof() && !matches!(self.current().kind, TokenKind::RParen) {
                let (arg_name, arg_span) = self.expect_ident("named argument")?;
                self.expect(&TokenKind::Colon)?;
                let arg_val = self.parse_expr()?;
                args.push(NamedArg {
                    name: arg_name,
                    name_span: arg_span,
                    value: arg_val,
                });
                if matches!(self.current().kind, TokenKind::Comma) {
                    self.bump();
                } else {
                    break;
                }
            }
            self.expect(&TokenKind::RParen)?;
            FieldValue::NamedCall { name, args, span }
        } else {
            let expr = self.parse_expr()?;
            FieldValue::Expr(expr)
        };

        Ok(FieldEntry {
            key,
            key_span,
            value,
        })
    }

    fn parse_bind(&mut self) -> Result<BindDecl, ()> {
        let word = self.bump(); // `bind` or `command`
        let span = word.span;
        let expected = if word.kind == TokenKind::Bind { "key chord string" } else { "command title" };
        let chord_span = self.span();
        let trigger = match &self.current().kind {
            TokenKind::Str(_) => {
                let tok = self.bump();
                let TokenKind::Str(s) = tok.kind else {
                    unreachable!()
                };
                Expr {
                    kind: ExprKind::Str(s),
                    span: chord_span,
                }
            }
            TokenKind::Ident(_) => {
                let tok = self.bump();
                let TokenKind::Ident(s) = tok.kind else {
                    unreachable!()
                };
                Expr {
                    kind: ExprKind::Ident(s),
                    span: chord_span,
                }
            }
            other => {
                let desc = other.describe();
                self.error(chord_span, format!("expected {expected}, found {desc}"));
                return Err(());
            }
        };
        self.expect(&TokenKind::FatArrow)?;
        let mut actions = Vec::new();
        if self.current().kind == TokenKind::LBrace {
            self.bump();
            while self.current().kind != TokenKind::RBrace || actions.is_empty() {
                actions.push(self.parse_action_call()?);
                if self.current().kind == TokenKind::Comma {
                    self.bump();
                }
            }
            self.bump(); // `}`
        } else {
            actions.push(self.parse_action_call()?);
        }
        Ok(BindDecl { trigger, actions, span })
    }

    fn parse_search(&mut self) -> Result<SearchDecl, ()> {
        self.bump(); // `search`
        let first = self.parse_expr()?;
        if self.current().kind != TokenKind::FatArrow {
            return Ok(SearchDecl { keyword: None, url: first });
        }
        self.bump();
        Ok(SearchDecl { keyword: Some(first), url: self.parse_expr()? })
    }

    fn parse_site(&mut self) -> Result<SiteBlock, ()> {
        let span = self.bump().span; // `site`
        let domains = self.parse_expr()?;
        self.expect(&TokenKind::LBrace)?;
        let fields = self.parse_fields_block();
        self.expect(&TokenKind::RBrace)?;
        Ok(SiteBlock { domains, fields, span })
    }

    fn parse_workspace(&mut self) -> Result<WorkspaceDecl, ()> {
        self.bump(); // `workspace`
        let name = self.parse_expr()?;
        let mut fields = Vec::new();
        if self.current().kind == TokenKind::LBrace {
            self.bump();
            fields = self.parse_fields_block();
            self.expect(&TokenKind::RBrace)?;
        }
        Ok(WorkspaceDecl { name, fields })
    }

    fn parse_hook(&mut self) -> Result<HookDecl, ()> {
        let span = self.bump().span; // `on`
        let (first, first_span) = self.expect_ident("hook event name")?;

        let event = match first.as_str() {
            "request" => HookEvent::Request,
            "tab" => {
                self.expect(&TokenKind::Dot)?;
                let (sub, sub_span) = self.expect_ident("tab event (`open` or `idle`)")?;
                match sub.as_str() {
                    "open" => HookEvent::TabOpen,
                    "idle" => {
                        let duration = if matches!(self.current().kind, TokenKind::LParen) {
                            self.bump();
                            let expr = self.parse_expr()?;
                            self.expect(&TokenKind::RParen)?;
                            Some(expr)
                        } else {
                            None
                        };
                        HookEvent::TabIdle { duration }
                    }
                    _ => {
                        self.error(
                            sub_span,
                            format!("unknown tab event `tab.{sub}` (expected `tab.open` or `tab.idle`)"),
                        );
                        return Err(());
                    }
                }
            }
            _ => {
                self.error(
                    first_span,
                    format!(
                        "unknown hook event `{first}` (expected `request`, `tab.open`, or `tab.idle`)"
                    ),
                );
                return Err(());
            }
        };

        let condition = if matches!(self.current().kind, TokenKind::Where) {
            self.bump();
            Some(self.parse_expr()?)
        } else {
            None
        };

        Ok(HookDecl {
            event,
            condition,
            body: self.parse_body()?,
            span,
        })
    }

    /// `{ <statements> }`
    fn parse_body(&mut self) -> Result<Vec<Stmt>, ()> {
        let span = self.span();
        self.with_depth(span, |this| {
            this.expect(&TokenKind::LBrace)?;
            let mut body = Vec::new();
            while !this.at_eof() && !matches!(this.current().kind, TokenKind::RBrace) {
                if this.is_top_level_start() {
                    break;
                }
                let start_pos = this.pos;
                match this.parse_stmt() {
                    Ok(stmt) => {
                        body.push(stmt);
                        if matches!(this.current().kind, TokenKind::Comma) {
                            this.bump();
                        }
                    }
                    Err(()) => {
                        if this.pos == start_pos && !this.at_eof() {
                            this.bump();
                        }
                        this.sync_hook_stmt();
                    }
                }
            }
            this.expect(&TokenKind::RBrace)?;
            Ok(body)
        })
    }

    fn parse_stmt(&mut self) -> Result<Stmt, ()> {
        if !self.at_word("if") {
            return self.parse_action_call().map(Stmt::Call);
        }
        let span = self.span();
        self.with_depth(span, |this| {
            this.bump();
            let condition = this.parse_expr()?;
            let then = this.parse_body()?;
            let mut otherwise = Vec::new();
            if this.at_word("else") {
                this.bump();
                if this.at_word("if") {
                    otherwise.push(this.parse_stmt()?);
                } else {
                    otherwise = this.parse_body()?;
                }
            }
            Ok(Stmt::If { condition, then, otherwise })
        })
    }

    fn parse_action_call(&mut self) -> Result<ActionCall, ()> {
        let (first, span) = self.expect_ident("action name")?;
        let (target, name) = if matches!(self.current().kind, TokenKind::Dot) {
            self.bump();
            let (method, _) = self.expect_ident("action method name")?;
            (Some(first), method)
        } else {
            (None, first)
        };

        self.expect(&TokenKind::LParen)?;
        let args = self.parse_arg_list()?;
        self.expect(&TokenKind::RParen)?;

        Ok(ActionCall {
            target,
            name,
            args,
            span,
        })
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Expr>, ()> {
        let span = self.span();
        self.with_depth(span, |this| {
            let mut args = Vec::new();
            while !this.at_eof() && !matches!(this.current().kind, TokenKind::RParen) {
                args.push(this.parse_expr()?);
                if matches!(this.current().kind, TokenKind::Comma) {
                    this.bump();
                } else {
                    break;
                }
            }
            Ok(args)
        })
    }

    fn parse_expr(&mut self) -> Result<Expr, ()> {
        self.parse_or()
    }

    fn parse_or(&mut self) -> Result<Expr, ()> {
        let mut left = self.parse_and()?;
        while matches!(self.current().kind, TokenKind::Or) {
            let span = self.bump().span;
            let right = self.parse_and()?;
            left = Expr {
                kind: ExprKind::Binary {
                    left: Box::new(left),
                    op: BinaryOp::Or,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<Expr, ()> {
        let mut left = self.parse_not()?;
        while matches!(self.current().kind, TokenKind::And) {
            let span = self.bump().span;
            let right = self.parse_not()?;
            left = Expr {
                kind: ExprKind::Binary {
                    left: Box::new(left),
                    op: BinaryOp::And,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_not(&mut self) -> Result<Expr, ()> {
        if matches!(self.current().kind, TokenKind::Not) {
            let span = self.bump().span;
            return self.with_depth(span, |this| {
                let inner = this.parse_not()?;
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(inner),
                    },
                    span,
                })
            });
        }
        self.parse_comparison()
    }

    fn parse_comparison(&mut self) -> Result<Expr, ()> {
        let mut left = self.parse_sum()?;
        loop {
            let op = match self.current().kind {
                TokenKind::EqEq => BinaryOp::Eq,
                TokenKind::BangEq => BinaryOp::Ne,
                TokenKind::Lt => BinaryOp::Lt,
                TokenKind::LtEq => BinaryOp::Le,
                TokenKind::Gt => BinaryOp::Gt,
                TokenKind::GtEq => BinaryOp::Ge,
                _ => break,
            };
            let span = self.bump().span;
            let right = self.parse_sum()?;
            left = Expr {
                kind: ExprKind::Binary {
                    left: Box::new(left),
                    op,
                    right: Box::new(right),
                },
                span,
            };
        }
        Ok(left)
    }

    fn parse_sum(&mut self) -> Result<Expr, ()> {
        let mut left = self.parse_unary()?;
        while self.current().kind == TokenKind::Plus {
            let span = self.bump().span;
            let right = self.parse_unary()?;
            left = Expr {
                kind: ExprKind::Binary { left: Box::new(left), op: BinaryOp::Add, right: Box::new(right) },
                span,
            };
        }
        Ok(left)
    }

    fn parse_unary(&mut self) -> Result<Expr, ()> {
        if matches!(self.current().kind, TokenKind::Bang) {
            let span = self.bump().span;
            return self.with_depth(span, |this| {
                let inner = this.parse_unary()?;
                Ok(Expr {
                    kind: ExprKind::Unary {
                        op: UnaryOp::Not,
                        expr: Box::new(inner),
                    },
                    span,
                })
            });
        }
        self.parse_postfix()
    }

    fn parse_postfix(&mut self) -> Result<Expr, ()> {
        let mut expr = self.parse_primary()?;
        while matches!(self.current().kind, TokenKind::Dot) {
            self.bump(); // `.`
            let (member, member_span) = self.expect_ident("property or method name after `.`")?;
            if matches!(self.current().kind, TokenKind::LParen) {
                self.bump();
                let args = self.parse_arg_list()?;
                self.expect(&TokenKind::RParen)?;
                expr = Expr {
                    kind: ExprKind::MethodCall {
                        receiver: Box::new(expr),
                        method: member,
                        args,
                    },
                    span: member_span,
                };
            } else {
                expr = Expr {
                    kind: ExprKind::Member {
                        object: Box::new(expr),
                        property: member,
                    },
                    span: member_span,
                };
            }
        }
        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<Expr, ()> {
        let span = self.span();
        match &self.current().kind {
            TokenKind::Int(_) => {
                let TokenKind::Int(v) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Int(v),
                    span,
                })
            }
            TokenKind::Float(_) => {
                let TokenKind::Float(v) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Float(v),
                    span,
                })
            }
            TokenKind::MemoryMiB(_) => {
                let token = self.bump();
                let TokenKind::MemoryMiB(mib) = token.kind else { unreachable!() };
                Ok(Expr { kind: ExprKind::MemoryMiB(mib), span: token.span })
            }
            TokenKind::Duration(_) => {
                let TokenKind::Duration(v) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Duration(v),
                    span,
                })
            }
            TokenKind::Str(_) => {
                let TokenKind::Str(s) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Str(s),
                    span,
                })
            }
            TokenKind::Bool(_) => {
                let TokenKind::Bool(b) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Bool(b),
                    span,
                })
            }
            TokenKind::Color(_) => {
                let TokenKind::Color(c) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Color(c),
                    span,
                })
            }
            TokenKind::Ident(_) => {
                let TokenKind::Ident(s) = self.bump().kind else {
                    unreachable!()
                };
                Ok(Expr {
                    kind: ExprKind::Ident(s),
                    span,
                })
            }
            TokenKind::LBracket => {
                self.with_depth(span, |this| {
                    this.bump();
                    let mut elements = Vec::new();
                    while !this.at_eof() && !matches!(this.current().kind, TokenKind::RBracket) {
                        elements.push(this.parse_expr()?);
                        if matches!(this.current().kind, TokenKind::Comma) {
                            this.bump();
                        } else {
                            break;
                        }
                    }
                    this.expect(&TokenKind::RBracket)?;
                    Ok(Expr {
                        kind: ExprKind::List(elements),
                        span,
                    })
                })
            }
            TokenKind::LParen => {
                self.with_depth(span, |this| {
                    this.bump();
                    let inner = this.parse_expr()?;
                    this.expect(&TokenKind::RParen)?;
                    Ok(inner)
                })
            }
            other => {
                let desc = other.describe();
                self.error(span, format!("expected expression, found {desc}"));
                Err(())
            }
        }
    }
}
