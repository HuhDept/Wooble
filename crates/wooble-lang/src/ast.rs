//! Abstract Syntax Tree definitions for Wooble Lang (`.wbl`).

use wooble_types::Color;

use crate::lexer::Span;

/// Top-level parsed `.wbl` program.
#[derive(Debug, Clone, PartialEq)]
pub struct Program {
    pub items: Vec<Item>,
}

/// Top-level declarations in a `.wbl` file.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Let(LetDecl),
    Theme(ThemeBlock),
    Memory(MemoryBlock),
    StatusBar(MemoryBlock),
    Bind(BindDecl),
    Command(BindDecl),
    Search(SearchDecl),
    Site(SiteBlock),
    Workspace(WorkspaceDecl),
    Hook(HookDecl),
    Import(FileDecl),
    Blocklist(FileDecl),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileDecl {
    pub path: String,
    pub span: Span,
}

/// `let <name> = <value>`
#[derive(Debug, Clone, PartialEq)]
pub struct LetDecl {
    pub name: String,
    pub name_span: Span,
    pub value: Expr,
    pub span: Span,
}

/// `theme "<name>" { key: value ... }`, or `theme "<name>" dark { ... }` for a dark Windows theme.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeBlock {
    pub name: Expr,
    /// `Some(true)` for `dark`, `Some(false)` for `light`.
    pub dark: Option<bool>,
    pub fields: Vec<FieldEntry>,
    pub span: Span,
}

/// `memory { key: value ... }`
#[derive(Debug, Clone, PartialEq)]
pub struct MemoryBlock {
    pub fields: Vec<FieldEntry>,
    pub span: Span,
}

/// A `key: value` entry inside a `theme` or `memory` block.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldEntry {
    pub key: String,
    pub key_span: Span,
    pub value: FieldValue,
}

/// Value on the right-hand side of `key: value`.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Expr(Expr),
    /// Named-argument constructor like `vertical(width: 224, autohide: false)`.
    NamedCall {
        name: String,
        args: Vec<NamedArg>,
        span: Span,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct NamedArg {
    pub name: String,
    pub name_span: Span,
    pub value: Expr,
}

/// `bind "<chord>" => <action_call>` or `command "<title>" => <action_call>`.
/// Several actions go in braces: `=> { <action_call> <action_call> }`.
#[derive(Debug, Clone, PartialEq)]
pub struct BindDecl {
    /// Key chord of a `bind`, title of a `command`.
    pub trigger: Expr,
    pub actions: Vec<ActionCall>,
    pub span: Span,
}

/// `search "<url with %s>"` or `search "<keyword>" => "<url with %s>"`
#[derive(Debug, Clone, PartialEq)]
pub struct SearchDecl {
    pub keyword: Option<Expr>,
    pub url: Expr,
}

/// `site "<domain>" { key: value ... }`, also with a list of domains.
#[derive(Debug, Clone, PartialEq)]
pub struct SiteBlock {
    pub domains: Expr,
    pub fields: Vec<FieldEntry>,
    pub span: Span,
}

/// `workspace "<name>"`, also with `{ color: #rrggbb }`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceDecl {
    pub name: Expr,
    pub fields: Vec<FieldEntry>,
}

/// Call form used in `bind` actions and hook body statements:
/// either `name(args...)` or `target.method(args...)`.
#[derive(Debug, Clone, PartialEq)]
pub struct ActionCall {
    pub target: Option<String>,
    pub name: String,
    pub args: Vec<Expr>,
    pub span: Span,
}

/// Event kind in an `on <event>` hook.
#[derive(Debug, Clone, PartialEq)]
pub enum HookEvent {
    Request,
    TabOpen,
    TabIdle {
        /// Optional duration threshold expression; defaults to `0s` when omitted.
        duration: Option<Expr>,
    },
}

/// `on <event> [where <expr>] { <stmts> }`
#[derive(Debug, Clone, PartialEq)]
pub struct HookDecl {
    pub event: HookEvent,
    pub condition: Option<Expr>,
    pub body: Vec<Stmt>,
    pub span: Span,
}

/// Statement of a hook body.
#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Call(ActionCall),
    /// `if <expr> { ... } else if <expr> { ... } else { ... }`
    If {
        condition: Expr,
        then: Vec<Stmt>,
        otherwise: Vec<Stmt>,
    },
}

/// Unary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
}

/// Binary operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryOp {
    And,
    Or,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// Joins text.
    Add,
}

/// Expression AST node with source span.
#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Duration(f64),
    MemoryMiB(u64),
    Str(String),
    Bool(bool),
    Color(Color),
    List(Vec<Expr>),
    Ident(String),
    Member {
        object: Box<Expr>,
        property: String,
    },
    MethodCall {
        receiver: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        left: Box<Expr>,
        op: BinaryOp,
        right: Box<Expr>,
    },
}
