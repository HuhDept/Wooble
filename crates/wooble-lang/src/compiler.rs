//! Compiler from Wooble Lang AST to `ThemeConfig`, `MemoryPolicy`, `KeyBinding`s,
//! and compact bytecode [`Chunk`]s.

use std::collections::HashMap;

use wooble_types::{Action, Color, KeyBinding, LangDiagnostic, MemoryPolicy, StatusBarConfig, TabLayout, ThemeConfig, TopbarStyle};

use crate::ast::{
    ActionCall, BinaryOp, BindDecl, Expr, ExprKind, FieldValue, HookDecl, HookEvent, Item, LetDecl,
    MemoryBlock, Program, ThemeBlock, UnaryOp,
};
use crate::lexer::Span;
use crate::vm::{Chunk, Const, OpCode, PropId};

/// A single compiled event hook ready for VM execution.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledHook {
    pub chunk: Chunk,
}

/// Complete compiled representation of a `.wbl` program.
#[derive(Debug, Clone)]
pub struct CompiledProgram {
    pub theme: ThemeConfig,
    pub memory: MemoryPolicy,
    pub status_bar: StatusBarConfig,
    pub bindings: Vec<KeyBinding>,
    pub request_hooks: Vec<CompiledHook>,
    pub tab_open_hooks: Vec<CompiledHook>,
    pub tab_idle_hooks: Vec<CompiledHook>,
    pub bytecode_bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookKind {
    Request,
    TabOpen,
    TabIdle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExprType {
    Number,
    Str,
    Bool,
    Color,
}

impl ExprType {
    fn name(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Str => "string",
            Self::Bool => "boolean",
            Self::Color => "color",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum ConstVal {
    Int(i64),
    Float(f64),
    Duration(f64),
    MemoryMiB(u64),
    Str(String),
    Bool(bool),
    Color(Color),
    List(Vec<ConstVal>),
}

impl ConstVal {
    fn type_name(&self) -> &'static str {
        match self {
            Self::Int(_) => "integer",
            Self::Float(_) => "float",
            Self::Duration(_) => "duration",
            Self::MemoryMiB(_) => "memory size",
            Self::Str(_) => "string",
            Self::Bool(_) => "boolean",
            Self::Color(_) => "color",
            Self::List(_) => "list",
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Float(f) | Self::Duration(f) => Some(*f),
            _ => None,
        }
    }
}

/// Compile a parsed [`Program`] into runtime config and bytecode chunks.
pub fn compile_program(program: &Program) -> Result<CompiledProgram, Vec<LangDiagnostic>> {
    let mut compiler = Compiler::new();
    compiler.compile(program);
    if compiler.errors.is_empty() {
        Ok(CompiledProgram {
            theme: compiler.theme,
            memory: compiler.memory,
            status_bar: compiler.status_bar,
            bindings: compiler.bindings,
            request_hooks: compiler.request_hooks,
            tab_open_hooks: compiler.tab_open_hooks,
            tab_idle_hooks: compiler.tab_idle_hooks,
            bytecode_bytes: compiler.bytecode_bytes,
        })
    } else {
        Err(compiler.errors)
    }
}

struct Compiler {
    consts: HashMap<String, ConstVal>,
    theme: ThemeConfig,
    memory: MemoryPolicy,
    status_bar: StatusBarConfig,
    bindings: Vec<KeyBinding>,
    request_hooks: Vec<CompiledHook>,
    tab_open_hooks: Vec<CompiledHook>,
    tab_idle_hooks: Vec<CompiledHook>,
    bytecode_bytes: usize,
    errors: Vec<LangDiagnostic>,
}

impl Compiler {
    fn new() -> Self {
        Self {
            consts: HashMap::new(),
            theme: ThemeConfig::default(),
            memory: MemoryPolicy::default(),
            status_bar: StatusBarConfig::default(),
            bindings: Vec::new(),
            request_hooks: Vec::new(),
            tab_open_hooks: Vec::new(),
            tab_idle_hooks: Vec::new(),
            bytecode_bytes: 0,
            errors: Vec::new(),
        }
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.errors.push(LangDiagnostic {
            line: span.line,
            col: span.col,
            message: message.into(),
        });
    }

    fn compile(&mut self, program: &Program) {
        for item in &program.items {
            match item {
                Item::Let(decl) => self.compile_let(decl),
                Item::Theme(block) => self.compile_theme(block),
                Item::Memory(block) => self.compile_memory(block),
                Item::StatusBar(block) => self.compile_status_bar(block),
                Item::Bind(decl) => self.compile_bind(decl),
                Item::Hook(decl) => self.compile_hook(decl),
                Item::Import(file) | Item::Blocklist(file) => {
                    self.error(file.span, "file directives require a saved .wbl configuration");
                }
            }
        }
    }

    fn compile_status_bar(&mut self, block: &MemoryBlock) {
        for field in &block.fields {
            let context = format!("status_bar.{}", field.key);
            let FieldValue::Expr(expr) = &field.value else {
                self.error(field.key_span, format!("`{context}` expects a boolean"));
                continue;
            };
            let Some(value) = self.eval_const_bool(expr, &context) else { continue; };
            match field.key.as_str() {
                "memory" => self.status_bar.memory = value,
                "downloads" => self.status_bar.downloads = value,
                "shield" => self.status_bar.shield = value,
                _ => self.error(field.key_span, format!("unknown status bar option `{context}`")),
            }
        }
    }

    fn compile_let(&mut self, decl: &LetDecl) {
        if let Some(val) = self.eval_const(&decl.value) {
            self.consts.insert(decl.name.clone(), val);
        }
    }

    fn eval_const(&mut self, expr: &Expr) -> Option<ConstVal> {
        match &expr.kind {
            ExprKind::Int(v) => Some(ConstVal::Int(*v)),
            ExprKind::Float(v) => Some(ConstVal::Float(*v)),
            ExprKind::Duration(v) => Some(ConstVal::Duration(*v)),
            ExprKind::MemoryMiB(v) => Some(ConstVal::MemoryMiB(*v)),
            ExprKind::Str(s) => Some(ConstVal::Str(s.clone())),
            ExprKind::Bool(b) => Some(ConstVal::Bool(*b)),
            ExprKind::Color(c) => Some(ConstVal::Color(*c)),
            ExprKind::Ident(name) => match self.consts.get(name) {
                Some(v) => Some(v.clone()),
                None => {
                    self.error(expr.span, format!("undefined constant `{name}`"));
                    None
                }
            },
            ExprKind::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(self.eval_const(item)?);
                }
                Some(ConstVal::List(out))
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => match self.eval_const(inner)? {
                ConstVal::Bool(b) => Some(ConstVal::Bool(!b)),
                other => {
                    self.error(
                        expr.span,
                        format!("logical negation expects boolean, found {}", other.type_name()),
                    );
                    None
                }
            },
            ExprKind::Binary { left, op, right } => {
                let l = self.eval_const(left)?;
                let r = self.eval_const(right)?;
                match op {
                    BinaryOp::And => match (l, r) {
                        (ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a && b)),
                        _ => {
                            self.error(expr.span, "`and` expects boolean operands");
                            None
                        }
                    },
                    BinaryOp::Or => match (l, r) {
                        (ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a || b)),
                        _ => {
                            self.error(expr.span, "`or` expects boolean operands");
                            None
                        }
                    },
                    BinaryOp::Eq | BinaryOp::Ne => {
                        let eq = match (&l, &r) {
                            (ConstVal::Str(a), ConstVal::Str(b)) => a == b,
                            (ConstVal::Bool(a), ConstVal::Bool(b)) => a == b,
                            (ConstVal::Color(a), ConstVal::Color(b)) => a == b,
                            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                                a.as_f64() == b.as_f64()
                            }
                            _ => {
                                self.error(
                                    expr.span,
                                    format!(
                                        "cannot compare {} with {}",
                                        l.type_name(),
                                        r.type_name()
                                    ),
                                );
                                return None;
                            }
                        };
                        Some(ConstVal::Bool(if matches!(op, BinaryOp::Eq) {
                            eq
                        } else {
                            !eq
                        }))
                    }
                    BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                        let cmp = match (&l, &r) {
                            (ConstVal::Str(a), ConstVal::Str(b)) => Some(a.cmp(b)),
                            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                                a.as_f64()?.partial_cmp(&b.as_f64()?)
                            }
                            _ => {
                                self.error(
                                    expr.span,
                                    format!(
                                        "cannot order {} with {}",
                                        l.type_name(),
                                        r.type_name()
                                    ),
                                );
                                return None;
                            }
                        };
                        let res = match (op, cmp) {
                            (BinaryOp::Lt, Some(std::cmp::Ordering::Less)) => true,
                            (
                                BinaryOp::Le,
                                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal),
                            ) => true,
                            (BinaryOp::Gt, Some(std::cmp::Ordering::Greater)) => true,
                            (
                                BinaryOp::Ge,
                                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal),
                            ) => true,
                            _ => false,
                        };
                        Some(ConstVal::Bool(res))
                    }
                }
            }
            ExprKind::Member { .. } | ExprKind::MethodCall { .. } => {
                self.error(
                    expr.span,
                    "property access and method calls are not allowed in compile-time constant expressions",
                );
                None
            }
        }
    }

    fn eval_const_str(&mut self, expr: &Expr, label: &str) -> Option<String> {
        match self.eval_const(expr)? {
            ConstVal::Str(s) => Some(s),
            other => {
                self.error(
                    expr.span,
                    format!("{label} expects a string, found {}", other.type_name()),
                );
                None
            }
        }
    }

    fn eval_const_color(&mut self, expr: &Expr, field: &str) -> Option<Color> {
        match self.eval_const(expr)? {
            ConstVal::Color(c) => Some(c),
            other => {
                self.error(
                    expr.span,
                    format!(
                        "`theme.{field}` expects a hex color, found {}",
                        other.type_name()
                    ),
                );
                None
            }
        }
    }

    fn eval_const_f32(&mut self, expr: &Expr, field: &str) -> Option<f32> {
        match self.eval_const(expr)? {
            ConstVal::Int(i) => Some(i as f32),
            ConstVal::Float(f) => Some(f as f32),
            other => {
                self.error(
                    expr.span,
                    format!("`{field}` expects a number, found {}", other.type_name()),
                );
                None
            }
        }
    }

    fn eval_const_bool(&mut self, expr: &Expr, field: &str) -> Option<bool> {
        match self.eval_const(expr)? {
            ConstVal::Bool(b) => Some(b),
            other => {
                self.error(
                    expr.span,
                    format!("`{field}` expects a boolean, found {}", other.type_name()),
                );
                None
            }
        }
    }

    fn eval_const_duration_secs(&mut self, expr: &Expr, field: &str) -> Option<f64> {
        match self.eval_const(expr)? {
            ConstVal::Duration(secs) => Some(secs),
            ConstVal::Int(i) if i >= 0 => Some(i as f64),
            ConstVal::Float(f) if f >= 0.0 => Some(f),
            other => {
                self.error(
                    expr.span,
                    format!(
                        "`{field}` expects a duration (e.g. `3m`, `30s`, `500ms`), found {}",
                        other.type_name()
                    ),
                );
                None
            }
        }
    }

    fn compile_theme(&mut self, block: &ThemeBlock) {
        let mut theme = ThemeConfig::default();
        if let Some(name) = self.eval_const_str(&block.name, "theme name") {
            theme.name = name;
        }

        for field in &block.fields {
            match field.key.as_str() {
                "bg" | "surface" | "fg" | "muted" | "accent" | "border" => {
                    let FieldValue::Expr(expr) = &field.value else {
                        self.error(
                            field.key_span,
                            format!("`theme.{}` expects a hex color", field.key),
                        );
                        continue;
                    };
                    if let Some(color) = self.eval_const_color(expr, &field.key) {
                        match field.key.as_str() {
                            "bg" => theme.bg = color,
                            "surface" => theme.surface = color,
                            "fg" => theme.fg = color,
                            "muted" => theme.muted = color,
                            "accent" => theme.accent = color,
                            "border" => theme.border = color,
                            _ => unreachable!(),
                        }
                    }
                }
                "radius" => {
                    let FieldValue::Expr(expr) = &field.value else {
                        self.error(field.key_span, "`theme.radius` expects a number");
                        continue;
                    };
                    if let Some(val) = self.eval_const_f32(expr, "theme.radius") {
                        if val < 0.0 {
                            self.error(expr.span, "`theme.radius` cannot be negative");
                        } else {
                            theme.radius = val;
                        }
                    }
                }
                "font_size" => {
                    let FieldValue::Expr(expr) = &field.value else {
                        self.error(field.key_span, "`theme.font_size` expects a number");
                        continue;
                    };
                    if let Some(val) = self.eval_const_f32(expr, "theme.font_size") {
                        if val <= 0.0 {
                            self.error(expr.span, "`theme.font_size` must be greater than 0");
                        } else {
                            theme.font_size = val;
                        }
                    }
                }
                "tabs" => match &field.value {
                    FieldValue::NamedCall { name, args, span } => match name.as_str() {
                        "vertical" => {
                            let mut width = 224.0_f32;
                            let mut autohide = false;
                            for arg in args {
                                match arg.name.as_str() {
                                    "width" => {
                                        if let Some(w) =
                                            self.eval_const_f32(&arg.value, "tabs.width")
                                        {
                                            if w <= 0.0 {
                                                self.error(
                                                    arg.value.span,
                                                    "`tabs.width` must be greater than 0",
                                                );
                                            } else {
                                                width = w;
                                            }
                                        }
                                    }
                                    "autohide" => {
                                        if let Some(ah) =
                                            self.eval_const_bool(&arg.value, "tabs.autohide")
                                        {
                                            autohide = ah;
                                        }
                                    }
                                    other => {
                                        self.error(
                                            arg.name_span,
                                            format!(
                                                "unknown argument `{other}` for `vertical(...)` (expected `width` or `autohide`)"
                                            ),
                                        );
                                    }
                                }
                            }
                            theme.tabs = TabLayout::Vertical { width, autohide };
                        }
                        "horizontal" if args.is_empty() => {
                            theme.tabs = TabLayout::Horizontal;
                        }
                        "folders" if args.is_empty() => {
                            theme.tabs = TabLayout::Folders;
                        }
                        other => {
                            self.error(
                                *span,
                                format!(
                                    "invalid `tabs` layout `{other}(...)` (expected `vertical(width: N, autohide: bool)`, `horizontal`, or `folders`)"
                                ),
                            );
                        }
                    },
                    FieldValue::Expr(expr) => {
                        let layout_name = match &expr.kind {
                            ExprKind::Ident(s) if matches!(s.as_str(), "horizontal" | "vertical" | "folders") => {
                                Some(s.clone())
                            }
                            _ => self.eval_const_str(expr, "theme.tabs"),
                        };
                        if let Some(s) = layout_name {
                            match s.as_str() {
                                "horizontal" => theme.tabs = TabLayout::Horizontal,
                                "folders" => theme.tabs = TabLayout::Folders,
                                "vertical" => {
                                    theme.tabs = TabLayout::Vertical {
                                        width: 224.0,
                                        autohide: false,
                                    }
                                }
                                other => self.error(
                                    expr.span,
                                    format!(
                                        "unknown `theme.tabs` layout `{other}` (expected `vertical(width: N, autohide: bool)`, `horizontal`, or `folders`)"
                                    ),
                                ),
                            }
                        }
                    }
                },
                "topbar" => {
                    let FieldValue::Expr(expr) = &field.value else {
                        self.error(
                            field.key_span,
                            "`theme.topbar` expects `normal`, `compact`, or `hidden`",
                        );
                        continue;
                    };
                    let style_str = match &expr.kind {
                        ExprKind::Ident(s) if matches!(s.as_str(), "normal" | "compact" | "hidden") => {
                            Some(s.clone())
                        }
                        _ => self.eval_const_str(expr, "theme.topbar"),
                    };
                    if let Some(s) = style_str {
                        match s.as_str() {
                            "normal" => theme.topbar = TopbarStyle::Normal,
                            "compact" => theme.topbar = TopbarStyle::Compact,
                            "hidden" => theme.topbar = TopbarStyle::Hidden,
                            other => self.error(
                                expr.span,
                                format!(
                                    "unknown `topbar` style `{other}` (expected `normal`, `compact`, or `hidden`)"
                                ),
                            ),
                        }
                    }
                }
                other => {
                    self.error(
                        field.key_span,
                        format!("unknown `theme` field `{other}`"),
                    );
                }
            }
        }

        self.theme = theme;
    }

    fn compile_memory(&mut self, block: &MemoryBlock) {
        let mut policy = MemoryPolicy::default();

        for field in &block.fields {
            let FieldValue::Expr(expr) = &field.value else {
                self.error(
                    field.key_span,
                    format!("unexpected constructor call for `memory.{}`", field.key),
                );
                continue;
            };

            match field.key.as_str() {
                "ram_budget" => match self.eval_const(expr) {
                    Some(ConstVal::MemoryMiB(mib)) => policy.ram_budget_mib = Some(mib),
                    Some(ConstVal::Bool(false)) => policy.ram_budget_mib = None,
                    Some(_) => self.error(expr.span, "`memory.ram_budget` expects a memory size or false"),
                    None => {}
                },
                "hibernate_after" => {
                    if let Some(secs) =
                        self.eval_const_duration_secs(expr, "memory.hibernate_after")
                    {
                        policy.hibernate_after_secs = secs.max(0.0).round() as u64;
                    }
                }
                "max_active_tabs" => match self.eval_const(expr) {
                    Some(ConstVal::Int(n)) if n >= 0 => {
                        policy.max_active_tabs = n as usize;
                    }
                    Some(ConstVal::Int(_)) => {
                        self.error(expr.span, "`memory.max_active_tabs` cannot be negative");
                    }
                    Some(other) => {
                        self.error(
                            expr.span,
                            format!(
                                "`memory.max_active_tabs` expects an integer, found {}",
                                other.type_name()
                            ),
                        );
                    }
                    None => {}
                },
                "keep_alive" => match self.eval_const(expr) {
                    Some(ConstVal::List(items)) => {
                        let mut patterns = Vec::with_capacity(items.len());
                        for item in items {
                            match item {
                                ConstVal::Str(s) => patterns.push(s),
                                other => {
                                    self.error(
                                        expr.span,
                                        format!(
                                            "`memory.keep_alive` list items must be strings, found {}",
                                            other.type_name()
                                        ),
                                    );
                                }
                            }
                        }
                        policy.keep_alive = patterns;
                    }
                    Some(other) => {
                        self.error(
                            expr.span,
                            format!(
                                "`memory.keep_alive` expects a list of strings, found {}",
                                other.type_name()
                            ),
                        );
                    }
                    None => {}
                },
                "suspend_media_in_bg" => {
                    if let Some(flag) = self.eval_const_bool(expr, "memory.suspend_media_in_bg") {
                        policy.suspend_media_in_bg = flag;
                    }
                }
                other => {
                    self.error(
                        field.key_span,
                        format!("unknown `memory` field `{other}`"),
                    );
                }
            }
        }

        self.memory = policy;
    }

    fn compile_bind(&mut self, decl: &BindDecl) {
        let Some(chord) = self.eval_const_str(&decl.chord, "bind key chord") else {
            return;
        };
        if chord.is_empty() {
            self.error(decl.chord.span, "bind key chord cannot be empty");
            return;
        }

        let Some(action) = self.compile_bind_action(&decl.action) else {
            return;
        };

        self.bindings.push(KeyBinding { chord, action });
    }

    fn compile_bind_action(&mut self, call: &ActionCall) -> Option<Action> {
        let target = call.target.as_deref();
        let name = call.name.as_str();

        if target.is_none() && name == "notify" {
            if call.args.len() != 1 {
                self.error(
                    call.span,
                    format!("`notify` expects 1 string argument, found {}", call.args.len()),
                );
                return None;
            }
            let msg = self.eval_const_str(&call.args[0], "`notify` message")?;
            return Some(Action::Notify(msg));
        }

        let zero_arg_action = match (target, name) {
            (Some("palette"), "toggle") => Some(Action::TogglePalette),
            (Some("tabs"), "hibernate_others") => Some(Action::HibernateOthers),
            (Some("tabs"), "hibernate") => Some(Action::HibernateCurrent),
            (Some("tabs"), "new") => Some(Action::NewTab),
            (Some("tabs"), "close") => Some(Action::CloseTab),
            (Some("tabs"), "reopen") => Some(Action::ReopenClosedTab),
            (Some("tabs"), "next") => Some(Action::NextTab),
            (Some("tabs"), "prev") => Some(Action::PrevTab),
            (Some("view"), "split_toggle") => Some(Action::ToggleSplitView),
            (Some("view"), "sidebar_toggle") => Some(Action::ToggleSidebar),
            (Some("view"), "zen_toggle") => Some(Action::ToggleZenMode),
            (Some("view"), "task_manager") => Some(Action::ToggleTaskManager),
            (Some("view"), "reader_toggle") => Some(Action::ToggleReaderMode),
            (Some("config"), "toggle") => Some(Action::ToggleConfigEditor),
            (Some("workspace"), "private_toggle") => Some(Action::TogglePrivateWorkspace),
            (Some("nav"), "reload") => Some(Action::Reload),
            (Some("nav"), "back") => Some(Action::Back),
            (Some("nav"), "forward") => Some(Action::Forward),
            (Some("nav"), "focus_url") => Some(Action::FocusAddressBar),
            (Some("nav"), "history") => Some(Action::OpenHistory),
            (Some("nav"), "bookmarks") => Some(Action::OpenBookmarks),
            _ => None,
        };

        if let Some(action) = zero_arg_action {
            if !call.args.is_empty() {
                self.error(
                    call.span,
                    format!(
                        "`{}.{name}()` takes 0 arguments, found {}",
                        target.unwrap_or(""),
                        call.args.len()
                    ),
                );
                return None;
            }
            return Some(action);
        }

        let full_name = match target {
            Some(t) => format!("{t}.{name}"),
            None => name.to_string(),
        };
        self.error(call.span, format!("unknown bind action `{full_name}()`"));
        None
    }

    fn compile_hook(&mut self, hook: &HookDecl) {
        let mut chunk = Chunk::new();
        let mut skip_jumps: Vec<usize> = Vec::new();

        let hook_kind = match &hook.event {
            HookEvent::Request => HookKind::Request,
            HookEvent::TabOpen => HookKind::TabOpen,
            HookEvent::TabIdle { duration } => {
                if let Some(dur_expr) = duration {
                    if let Some(secs) = self.eval_const_duration_secs(dur_expr, "tab.idle") {
                        if secs > 0.0 {
                            chunk.emit_op(OpCode::LoadProp);
                            chunk.emit_u8(PropId::TabIdleSecs as u8);
                            let threshold = if secs.fract() == 0.0 && secs <= i64::MAX as f64 {
                                Const::Int(secs as i64)
                            } else {
                                Const::Float(secs)
                            };
                            if let Some(idx) = self.add_const(&mut chunk, threshold, dur_expr.span) {
                                chunk.emit_op(OpCode::LoadConst);
                                chunk.emit_u16(idx);
                                chunk.emit_op(OpCode::Ge);
                                skip_jumps.push(chunk.emit_jump(OpCode::JumpIfFalse));
                            }
                        }
                    }
                }
                HookKind::TabIdle
            }
        };

        if let Some(cond) = &hook.condition {
            if let Some(ty) = self.compile_expr(&mut chunk, cond, hook_kind) {
                if ty != ExprType::Bool {
                    self.error(
                        cond.span,
                        format!(
                            "`where` condition must evaluate to a boolean, found {}",
                            ty.name()
                        ),
                    );
                } else {
                    skip_jumps.push(chunk.emit_jump(OpCode::JumpIfFalse));
                }
            }
        }

        for stmt in &hook.body {
            self.compile_hook_stmt(&mut chunk, stmt, hook_kind);
        }

        for jump in skip_jumps {
            if let Err(msg) = chunk.patch_jump(jump) {
                self.error(hook.span, msg);
            }
        }
        chunk.emit_op(OpCode::Halt);

        self.bytecode_bytes += chunk.bytecode_bytes();
        let compiled = CompiledHook { chunk };
        match hook_kind {
            HookKind::Request => self.request_hooks.push(compiled),
            HookKind::TabOpen => self.tab_open_hooks.push(compiled),
            HookKind::TabIdle => self.tab_idle_hooks.push(compiled),
        }
    }

    fn compile_hook_stmt(&mut self, chunk: &mut Chunk, stmt: &ActionCall, hook_kind: HookKind) {
        let target = stmt.target.as_deref();
        let name = stmt.name.as_str();

        match (target, name) {
            (Some("url"), "strip_tracking") => {
                if hook_kind != HookKind::Request || !stmt.args.is_empty() {
                    self.error(stmt.span, "`url.strip_tracking()` takes no arguments and belongs in `on request`");
                    return;
                }
                chunk.emit_op(OpCode::EmitStripTracking);
            }
            (None, "block") => {
                if hook_kind != HookKind::Request {
                    self.error(stmt.span, "`block()` is only valid inside `on request` hooks");
                    return;
                }
                if !stmt.args.is_empty() {
                    self.error(stmt.span, "`block()` takes 0 arguments");
                    return;
                }
                chunk.emit_op(OpCode::EmitBlock);
            }
            (None, "allow") => {
                if hook_kind != HookKind::Request {
                    self.error(stmt.span, "`allow()` is only valid inside `on request` hooks");
                    return;
                }
                if !stmt.args.is_empty() {
                    self.error(stmt.span, "`allow()` takes 0 arguments");
                    return;
                }
                chunk.emit_op(OpCode::EmitAllow);
            }
            (None, "redirect") => {
                if hook_kind != HookKind::Request {
                    self.error(
                        stmt.span,
                        "`redirect()` is only valid inside `on request` hooks",
                    );
                    return;
                }
                if stmt.args.len() != 1 {
                    self.error(stmt.span, "`redirect()` expects 1 string URL argument");
                    return;
                }
                if let Some(ty) = self.compile_expr(chunk, &stmt.args[0], hook_kind) {
                    if ty != ExprType::Str {
                        self.error(
                            stmt.args[0].span,
                            format!("`redirect()` expects a string argument, found {}", ty.name()),
                        );
                    } else {
                        chunk.emit_op(OpCode::EmitRedirect);
                    }
                }
            }
            (Some("tab"), "set_js") => {
                if hook_kind == HookKind::Request {
                    self.error(
                        stmt.span,
                        "`tab.set_js()` is only valid inside `on tab.open` or `on tab.idle` hooks",
                    );
                    return;
                }
                if stmt.args.len() != 1 {
                    self.error(stmt.span, "`tab.set_js()` expects 1 boolean argument");
                    return;
                }
                if let Some(ty) = self.compile_expr(chunk, &stmt.args[0], hook_kind) {
                    if ty != ExprType::Bool {
                        self.error(
                            stmt.args[0].span,
                            format!(
                                "`tab.set_js()` expects a boolean argument, found {}",
                                ty.name()
                            ),
                        );
                    } else {
                        chunk.emit_op(OpCode::EmitSetJs);
                    }
                }
            }
            (Some("tab"), "set_zoom") => {
                if hook_kind != HookKind::TabOpen || stmt.args.len() != 1 {
                    self.error(stmt.span, "`tab.set_zoom()` expects one percentage in an `on tab.open` hook");
                    return;
                }
                let Some(ConstVal::Int(percent @ 50..=300)) = self.eval_const(&stmt.args[0]) else {
                    self.error(stmt.span, "`tab.set_zoom()` expects an integer percentage from 50 to 300");
                    return;
                };
                if self.emit_const_val(chunk, &ConstVal::Int(percent), stmt.span).is_some() {
                    chunk.emit_op(OpCode::EmitSetZoom);
                }
            }
            (Some("tab"), "set_user_agent") => {
                if hook_kind != HookKind::TabOpen || stmt.args.len() != 1 {
                    self.error(
                        stmt.span,
                        "`tab.set_user_agent()` expects one string argument in an `on tab.open` hook",
                    );
                    return;
                }
                match self.compile_expr(chunk, &stmt.args[0], hook_kind) {
                    Some(ExprType::Str) => chunk.emit_op(OpCode::EmitSetUserAgent),
                    Some(ty) => self.error(
                        stmt.args[0].span,
                        format!("`tab.set_user_agent()` expects a string, found {}", ty.name()),
                    ),
                    None => {}
                }
            }
            (Some("tab"), "set_renderer") => {
                if hook_kind != HookKind::TabOpen || stmt.args.len() != 1 {
                    self.error(
                        stmt.span,
                        "`tab.set_renderer()` expects `gpu` or `software` in an `on tab.open` hook",
                    );
                    return;
                }
                let mode_str = match &stmt.args[0].kind {
                    ExprKind::Ident(s) if matches!(s.as_str(), "gpu" | "software") => {
                        Some(s.clone())
                    }
                    _ => self.eval_const_str(&stmt.args[0], "`tab.set_renderer()`"),
                };
                if let Some(mode) = mode_str {
                    match mode.as_str() {
                        "gpu" => {
                            chunk.emit_op(OpCode::LoadTrue);
                            chunk.emit_op(OpCode::EmitSetRenderer);
                        }
                        "software" => {
                            chunk.emit_op(OpCode::LoadFalse);
                            chunk.emit_op(OpCode::EmitSetRenderer);
                        }
                        other => self.error(
                            stmt.args[0].span,
                            format!(
                                "unknown renderer `{other}` for `tab.set_renderer()` (expected `gpu` or `software`)"
                            ),
                        ),
                    }
                }
            }
            (Some("tab"), "inject_css" | "inject_js") => {
                if hook_kind != HookKind::TabOpen || stmt.args.len() != 1 {
                    self.error(stmt.span, format!("`tab.{name}()` expects one string in an `on tab.open` hook"));
                    return;
                }
                match self.compile_expr(chunk, &stmt.args[0], hook_kind) {
                    Some(ExprType::Str) => chunk.emit_op(if name == "inject_css" {
                        OpCode::EmitInjectCss
                    } else {
                        OpCode::EmitInjectJs
                    }),
                    Some(_) => self.error(stmt.span, format!("`tab.{name}()` expects a string")),
                    None => {}
                }
            }
            (Some("tab"), "hibernate") => {
                if hook_kind == HookKind::Request {
                    self.error(
                        stmt.span,
                        "`tab.hibernate()` is only valid inside `on tab.open` or `on tab.idle` hooks",
                    );
                    return;
                }
                if !stmt.args.is_empty() {
                    self.error(stmt.span, "`tab.hibernate()` takes 0 arguments");
                    return;
                }
                chunk.emit_op(OpCode::EmitHibernate);
            }
            (None, "notify") => {
                if stmt.args.len() != 1 {
                    self.error(stmt.span, "`notify()` expects 1 string argument");
                    return;
                }
                if let Some(ty) = self.compile_expr(chunk, &stmt.args[0], hook_kind) {
                    if ty != ExprType::Str {
                        self.error(
                            stmt.args[0].span,
                            format!("`notify()` expects a string argument, found {}", ty.name()),
                        );
                    } else {
                        chunk.emit_op(OpCode::EmitNotify);
                    }
                }
            }
            _ => {
                let full_name = match target {
                    Some(t) => format!("{t}.{name}"),
                    None => name.to_string(),
                };
                self.error(stmt.span, format!("unknown hook statement `{full_name}()`"));
            }
        }
    }

    fn add_const(&mut self, chunk: &mut Chunk, c: Const, span: Span) -> Option<u16> {
        match chunk.add_const(c) {
            Ok(idx) => Some(idx),
            Err(msg) => {
                self.error(span, msg);
                None
            }
        }
    }

    fn emit_const_val(&mut self, chunk: &mut Chunk, val: &ConstVal, span: Span) -> Option<ExprType> {
        match val {
            ConstVal::Int(i) => {
                let idx = self.add_const(chunk, Const::Int(*i), span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Number)
            }
            ConstVal::MemoryMiB(_) => {
                self.error(span, "memory sizes are only supported in memory settings");
                None
            }
            ConstVal::Float(f) | ConstVal::Duration(f) => {
                let idx = self.add_const(chunk, Const::Float(*f), span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Number)
            }
            ConstVal::Str(s) => {
                let idx = self.add_const(chunk, Const::Str(s.clone()), span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Str)
            }
            ConstVal::Bool(b) => {
                chunk.emit_op(if *b {
                    OpCode::LoadTrue
                } else {
                    OpCode::LoadFalse
                });
                Some(ExprType::Bool)
            }
            ConstVal::Color(c) => {
                let idx = self.add_const(chunk, Const::Color(*c), span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Color)
            }
            ConstVal::List(_) => {
                self.error(span, "list values cannot be used directly in runtime hook expressions");
                None
            }
        }
    }

    fn compile_expr(
        &mut self,
        chunk: &mut Chunk,
        expr: &Expr,
        hook_kind: HookKind,
    ) -> Option<ExprType> {
        match &expr.kind {
            ExprKind::Int(v) => {
                let idx = self.add_const(chunk, Const::Int(*v), expr.span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Number)
            }
            ExprKind::MemoryMiB(_) => {
                self.error(expr.span, "memory sizes are only supported in memory settings");
                None
            }
            ExprKind::Float(v) | ExprKind::Duration(v) => {
                let idx = self.add_const(chunk, Const::Float(*v), expr.span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Number)
            }
            ExprKind::Str(s) => {
                let idx = self.add_const(chunk, Const::Str(s.clone()), expr.span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Str)
            }
            ExprKind::Bool(b) => {
                chunk.emit_op(if *b {
                    OpCode::LoadTrue
                } else {
                    OpCode::LoadFalse
                });
                Some(ExprType::Bool)
            }
            ExprKind::Color(c) => {
                let idx = self.add_const(chunk, Const::Color(*c), expr.span)?;
                chunk.emit_op(OpCode::LoadConst);
                chunk.emit_u16(idx);
                Some(ExprType::Color)
            }
            ExprKind::List(_) => {
                self.error(
                    expr.span,
                    "list literals are not supported in runtime hook expressions",
                );
                None
            }
            ExprKind::Ident(name) => match name.as_str() {
                "host" => {
                    chunk.emit_op(OpCode::LoadProp);
                    chunk.emit_u8(PropId::Host as u8);
                    Some(ExprType::Str)
                }
                "url" => {
                    chunk.emit_op(OpCode::LoadProp);
                    chunk.emit_u8(PropId::Url as u8);
                    Some(ExprType::Str)
                }
                "path" => {
                    chunk.emit_op(OpCode::LoadProp);
                    chunk.emit_u8(PropId::Path as u8);
                    Some(ExprType::Str)
                }
                "resource_type" => {
                    if hook_kind != HookKind::Request {
                        self.error(
                            expr.span,
                            "`resource_type` is only available in `on request` hooks",
                        );
                        return None;
                    }
                    chunk.emit_op(OpCode::LoadProp);
                    chunk.emit_u8(PropId::ResourceType as u8);
                    Some(ExprType::Str)
                }
                "is_third_party" => {
                    if hook_kind != HookKind::Request {
                        self.error(
                            expr.span,
                            "`is_third_party` is only available in `on request` hooks",
                        );
                        return None;
                    }
                    chunk.emit_op(OpCode::LoadProp);
                    chunk.emit_u8(PropId::IsThirdParty as u8);
                    Some(ExprType::Bool)
                }
                "tab" => {
                    self.error(
                        expr.span,
                        "`tab` requires a property access (e.g. `tab.audio`, `tab.pinned`, `tab.host`)",
                    );
                    None
                }
                _ => {
                    if let Some(val) = self.consts.get(name).cloned() {
                        self.emit_const_val(chunk, &val, expr.span)
                    } else {
                        self.error(expr.span, format!("unknown identifier `{name}`"));
                        None
                    }
                }
            },
            ExprKind::Member { object, property } => {
                match (&object.kind, property.as_str()) {
                    (ExprKind::Ident(obj), "host") if obj == "url" => {
                        chunk.emit_op(OpCode::LoadProp);
                        chunk.emit_u8(PropId::UrlHost as u8);
                        Some(ExprType::Str)
                    }
                    (ExprKind::Ident(obj), prop) if obj == "tab" => {
                        if hook_kind == HookKind::Request {
                            self.error(
                                expr.span,
                                format!(
                                    "`tab.{prop}` is not available in `on request` hooks"
                                ),
                            );
                            return None;
                        }
                        let (prop_id, ty) = match prop {
                            "host" => (PropId::TabHost, ExprType::Str),
                            "url" => (PropId::TabUrl, ExprType::Str),
                            "title" => (PropId::TabTitle, ExprType::Str),
                            "audio" => (PropId::TabAudio, ExprType::Bool),
                            "pinned" => (PropId::TabPinned, ExprType::Bool),
                            "js" => (PropId::TabJs, ExprType::Bool),
                            "idle_secs" => (PropId::TabIdleSecs, ExprType::Number),
                            "id" => (PropId::TabId, ExprType::Number),
                            other => {
                                self.error(
                                    expr.span,
                                    format!("unknown `tab` property `tab.{other}`"),
                                );
                                return None;
                            }
                        };
                        chunk.emit_op(OpCode::LoadProp);
                        chunk.emit_u8(prop_id as u8);
                        Some(ty)
                    }
                    (
                        ExprKind::Member {
                            object: inner,
                            property: inner_prop,
                        },
                        "host",
                    ) if matches!(&inner.kind, ExprKind::Ident(o) if o == "tab")
                        && inner_prop == "url" =>
                    {
                        if hook_kind == HookKind::Request {
                            self.error(
                                expr.span,
                                "`tab.url.host` is not available in `on request` hooks",
                            );
                            return None;
                        }
                        chunk.emit_op(OpCode::LoadProp);
                        chunk.emit_u8(PropId::TabHost as u8);
                        Some(ExprType::Str)
                    }
                    _ => {
                        self.error(expr.span, format!("unknown property `.{property}`"));
                        None
                    }
                }
            }
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => {
                let recv_ty = self.compile_expr(chunk, receiver, hook_kind)?;
                match method.as_str() {
                    "matches" | "contains" | "starts_with" | "ends_with" => {
                        if recv_ty != ExprType::Str {
                            self.error(
                                expr.span,
                                format!(
                                    "`.{method}()` can only be called on strings, found {}",
                                    recv_ty.name()
                                ),
                            );
                            return None;
                        }
                        if args.len() != 1 {
                            self.error(
                                expr.span,
                                format!(
                                    "`.{method}()` expects 1 string argument, found {}",
                                    args.len()
                                ),
                            );
                            return None;
                        }
                        let arg_ty = self.compile_expr(chunk, &args[0], hook_kind)?;
                        if arg_ty != ExprType::Str {
                            self.error(
                                args[0].span,
                                format!(
                                    "`.{method}()` expects a string argument, found {}",
                                    arg_ty.name()
                                ),
                            );
                            return None;
                        }
                        let op = match method.as_str() {
                            "matches" => OpCode::Matches,
                            "contains" => OpCode::Contains,
                            "starts_with" => OpCode::StartsWith,
                            "ends_with" => OpCode::EndsWith,
                            _ => unreachable!(),
                        };
                        chunk.emit_op(op);
                        Some(ExprType::Bool)
                    }
                    "is_tracker" => {
                        if recv_ty != ExprType::Str {
                            self.error(
                                expr.span,
                                format!(
                                    "`.is_tracker()` can only be called on strings, found {}",
                                    recv_ty.name()
                                ),
                            );
                            return None;
                        }
                        if !args.is_empty() {
                            self.error(
                                expr.span,
                                format!("`.is_tracker()` takes 0 arguments, found {}", args.len()),
                            );
                            return None;
                        }
                        chunk.emit_op(OpCode::IsTracker);
                        Some(ExprType::Bool)
                    }
                    other => {
                        self.error(expr.span, format!("unknown method `.{other}()`"));
                        None
                    }
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => {
                let ty = self.compile_expr(chunk, inner, hook_kind)?;
                if ty != ExprType::Bool {
                    self.error(
                        expr.span,
                        format!("logical negation expects a boolean, found {}", ty.name()),
                    );
                    return None;
                }
                chunk.emit_op(OpCode::Not);
                Some(ExprType::Bool)
            }
            ExprKind::Binary { left, op, right } => match op {
                BinaryOp::And => {
                    let lty = self.compile_expr(chunk, left, hook_kind)?;
                    if lty != ExprType::Bool {
                        self.error(
                            left.span,
                            format!("`and` expects boolean operands, found {}", lty.name()),
                        );
                        return None;
                    }
                    let short_circuit = chunk.emit_jump(OpCode::JumpIfFalsePeek);
                    let rty = self.compile_expr(chunk, right, hook_kind)?;
                    if rty != ExprType::Bool {
                        self.error(
                            right.span,
                            format!("`and` expects boolean operands, found {}", rty.name()),
                        );
                        return None;
                    }
                    if let Err(msg) = chunk.patch_jump(short_circuit) {
                        self.error(expr.span, msg);
                    }
                    Some(ExprType::Bool)
                }
                BinaryOp::Or => {
                    let lty = self.compile_expr(chunk, left, hook_kind)?;
                    if lty != ExprType::Bool {
                        self.error(
                            left.span,
                            format!("`or` expects boolean operands, found {}", lty.name()),
                        );
                        return None;
                    }
                    let short_circuit = chunk.emit_jump(OpCode::JumpIfTruePeek);
                    let rty = self.compile_expr(chunk, right, hook_kind)?;
                    if rty != ExprType::Bool {
                        self.error(
                            right.span,
                            format!("`or` expects boolean operands, found {}", rty.name()),
                        );
                        return None;
                    }
                    if let Err(msg) = chunk.patch_jump(short_circuit) {
                        self.error(expr.span, msg);
                    }
                    Some(ExprType::Bool)
                }
                BinaryOp::Eq | BinaryOp::Ne => {
                    let lty = self.compile_expr(chunk, left, hook_kind)?;
                    let rty = self.compile_expr(chunk, right, hook_kind)?;
                    if lty != rty {
                        self.error(
                            expr.span,
                            format!("cannot compare {} with {}", lty.name(), rty.name()),
                        );
                        return None;
                    }
                    chunk.emit_op(if matches!(op, BinaryOp::Eq) {
                        OpCode::Eq
                    } else {
                        OpCode::Ne
                    });
                    Some(ExprType::Bool)
                }
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                    let lty = self.compile_expr(chunk, left, hook_kind)?;
                    let rty = self.compile_expr(chunk, right, hook_kind)?;
                    if lty != rty || !matches!(lty, ExprType::Number | ExprType::Str) {
                        self.error(
                            expr.span,
                            format!("cannot order {} with {}", lty.name(), rty.name()),
                        );
                        return None;
                    }
                    let opcode = match op {
                        BinaryOp::Lt => OpCode::Lt,
                        BinaryOp::Le => OpCode::Le,
                        BinaryOp::Gt => OpCode::Gt,
                        BinaryOp::Ge => OpCode::Ge,
                        _ => unreachable!(),
                    };
                    chunk.emit_op(opcode);
                    Some(ExprType::Bool)
                }
            },
        }
    }
}
