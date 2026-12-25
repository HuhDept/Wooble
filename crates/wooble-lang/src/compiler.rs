//! Compiler from Wooble Lang AST to `ThemeConfig`, `MemoryPolicy`, `KeyBinding`s,
//! and compact bytecode [`Chunk`]s.

use std::collections::HashMap;

use wooble_types::{
    Action, Color, KeyBinding, LangDiagnostic, MemoryPolicy, PaletteCommand, SearchEngine, StatusBarConfig, TabLayout,
    ThemeConfig, TopbarStyle, WorkspaceConfig,
};

use crate::ast::{
    ActionCall, BinaryOp, BindDecl, Expr, ExprKind, FieldValue, HookDecl, HookEvent, Item, LetDecl,
    MemoryBlock, Program, SearchDecl, SiteBlock, Stmt, ThemeBlock, UnaryOp, WorkspaceDecl,
};
use crate::lexer::Span;
use crate::parse_redirect_url;
use crate::vm::{Chunk, Const, MAX_TEXT, OpCode, PropId};

/// Maximum recursion depth for expression and statement compilation.
const MAX_DEPTH: usize = 64;

/// Maximum elements allowed in a single compile-time list literal.
const MAX_LIST_LEN: usize = 4096;

/// Maximum nesting depth of compile-time lists.
const MAX_LIST_DEPTH: usize = 16;

/// Maximum nodes constructed in a single constant evaluation.
const MAX_CONST_NODES: usize = 16_384;

/// Maximum approximate heap bytes constructed in a single constant evaluation.
const MAX_CONST_BYTES: usize = 4 * 1024 * 1024;

/// Maximum total constant nodes stored across `let` bindings in a program.
const MAX_TOTAL_CONST_NODES: usize = 65_536;

/// Maximum total approximate heap bytes stored across `let` bindings in a program.
const MAX_TOTAL_CONST_BYTES: usize = 8 * 1024 * 1024;

/// A single compiled event hook ready for VM execution.
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledHook {
    pub chunk: Chunk,
}

/// Complete compiled representation of a `.wbl` program.
#[derive(Debug, Clone)]
pub struct CompiledProgram {
    pub theme: ThemeConfig,
    pub light_theme: Option<ThemeConfig>,
    pub dark_theme: Option<ThemeConfig>,
    pub workspaces: Vec<WorkspaceConfig>,
    pub memory: MemoryPolicy,
    pub status_bar: StatusBarConfig,
    pub bindings: Vec<KeyBinding>,
    pub commands: Vec<PaletteCommand>,
    pub search_engines: Vec<SearchEngine>,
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

    /// Text and numbers, for joining.
    fn as_text(&self) -> Option<String> {
        match self {
            Self::Str(text) => Some(text.clone()),
            Self::Int(i) => Some(i.to_string()),
            other => other.as_f64().map(|number| number.to_string()),
        }
    }

    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Float(f) | Self::Duration(f) => Some(*f),
            _ => None,
        }
    }

    /// Return `(node_count, approx_bytes, list_depth)` for budget accounting.
    fn metrics(&self) -> (usize, usize, usize) {
        match self {
            Self::Str(s) => (1, s.len().saturating_add(24), 0),
            Self::List(items) => {
                let mut nodes = 1usize;
                let mut bytes = 24usize;
                let mut max_child_depth = 0usize;
                for item in items {
                    let (n, b, d) = item.metrics();
                    nodes = nodes.saturating_add(n);
                    bytes = bytes.saturating_add(b);
                    if d > max_child_depth {
                        max_child_depth = d;
                    }
                }
                (nodes, bytes, max_child_depth + 1)
            }
            _ => (1, 16, 0),
        }
    }
}

#[derive(Debug, Clone)]
struct ConstEntry {
    val: ConstVal,
    nodes: usize,
    bytes: usize,
    list_depth: usize,
}

impl ConstEntry {
    fn from_val(val: ConstVal) -> Self {
        let (nodes, bytes, list_depth) = val.metrics();
        Self {
            val,
            nodes,
            bytes,
            list_depth,
        }
    }
}

/// Hashable key for O(1) constant-pool deduplication per compiled hook chunk.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ConstKey {
    Str(String),
    Int(i64),
    FloatBits(u64),
    Bool(bool),
    Color(u8, u8, u8, u8),
    List(Vec<String>),
}

impl ConstKey {
    fn from_const(c: &Const) -> Self {
        match c {
            Const::Str(s) => Self::Str(s.clone()),
            Const::Int(i) => Self::Int(*i),
            Const::Float(f) => Self::FloatBits(if *f == 0.0 { 0 } else { f.to_bits() }),
            Const::Bool(b) => Self::Bool(*b),
            Const::Color(col) => Self::Color(col.r, col.g, col.b, col.a),
            Const::List(items) => Self::List(items.clone()),
        }
    }
}

/// Explicitly set fields of a `theme ... dark/light` block, evaluated in declaration order
/// and later overlaid onto the final plain `theme`.
#[derive(Debug, Default)]
struct ThemePatch {
    name: Option<String>,
    bg: Option<Color>,
    surface: Option<Color>,
    fg: Option<Color>,
    muted: Option<Color>,
    accent: Option<Color>,
    border: Option<Color>,
    radius: Option<f32>,
    font_size: Option<f32>,
    tabs: Option<TabLayout>,
    topbar: Option<TopbarStyle>,
}

impl ThemePatch {
    fn apply_onto(&self, mut base: ThemeConfig) -> ThemeConfig {
        if let Some(ref name) = self.name {
            base.name = name.clone();
        }
        if let Some(bg) = self.bg {
            base.bg = bg;
        }
        if let Some(surface) = self.surface {
            base.surface = surface;
        }
        if let Some(fg) = self.fg {
            base.fg = fg;
        }
        if let Some(muted) = self.muted {
            base.muted = muted;
        }
        if let Some(accent) = self.accent {
            base.accent = accent;
        }
        if let Some(border) = self.border {
            base.border = border;
        }
        if let Some(radius) = self.radius {
            base.radius = radius;
        }
        if let Some(font_size) = self.font_size {
            base.font_size = font_size;
        }
        if let Some(ref tabs) = self.tabs {
            base.tabs = tabs.clone();
        }
        if let Some(topbar) = self.topbar {
            base.topbar = topbar;
        }
        base
    }
}

/// Compile a parsed [`Program`] into runtime config and bytecode chunks.
pub fn compile_program(program: &Program) -> Result<CompiledProgram, Vec<LangDiagnostic>> {
    let mut compiler = Compiler::new();
    compiler.compile(program);
    if compiler.errors.is_empty() {
        Ok(CompiledProgram {
            theme: compiler.theme,
            light_theme: compiler.light_theme,
            dark_theme: compiler.dark_theme,
            workspaces: compiler.workspaces,
            memory: compiler.memory,
            status_bar: compiler.status_bar,
            bindings: compiler.bindings,
            commands: compiler.commands,
            search_engines: compiler.search_engines,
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
    consts: HashMap<String, ConstEntry>,
    total_const_nodes: usize,
    total_const_bytes: usize,
    eval_nodes: usize,
    eval_bytes: usize,
    depth: usize,
    chunk_const_index: HashMap<ConstKey, u16>,
    theme: ThemeConfig,
    light_theme: Option<ThemeConfig>,
    dark_theme: Option<ThemeConfig>,
    system_theme_patches: Vec<(bool, ThemePatch)>,
    workspaces: Vec<WorkspaceConfig>,
    memory: MemoryPolicy,
    status_bar: StatusBarConfig,
    bindings: Vec<KeyBinding>,
    commands: Vec<PaletteCommand>,
    search_engines: Vec<SearchEngine>,
    /// Hosts of `site` blocks with `sleep: false`.
    awake: Vec<String>,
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
            total_const_nodes: 0,
            total_const_bytes: 0,
            eval_nodes: 0,
            eval_bytes: 0,
            depth: 0,
            chunk_const_index: HashMap::new(),
            theme: ThemeConfig::default(),
            light_theme: None,
            dark_theme: None,
            system_theme_patches: Vec::new(),
            workspaces: Vec::new(),
            memory: MemoryPolicy::default(),
            status_bar: StatusBarConfig::default(),
            bindings: Vec::new(),
            commands: Vec::new(),
            search_engines: Vec::new(),
            awake: Vec::new(),
            request_hooks: Vec::new(),
            tab_open_hooks: Vec::new(),
            tab_idle_hooks: Vec::new(),
            bytecode_bytes: 0,
            errors: Vec::new(),
        }
    }

    fn with_depth<T>(
        &mut self,
        span: Span,
        f: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        if self.depth >= MAX_DEPTH {
            self.error(span, "nesting depth limit exceeded");
            return None;
        }
        self.depth += 1;
        let result = f(self);
        self.depth -= 1;
        result
    }

    fn charge_eval_budget(&mut self, nodes: usize, bytes: usize, span: Span) -> bool {
        self.eval_nodes = self.eval_nodes.saturating_add(nodes);
        self.eval_bytes = self.eval_bytes.saturating_add(bytes);
        if self.eval_nodes > MAX_CONST_NODES || self.eval_bytes > MAX_CONST_BYTES {
            self.error(span, "constant expression exceeds size limit");
            return false;
        }
        true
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
                Item::Theme(block) if block.dark.is_none() => {
                    let patch = self.compile_theme_patch(block);
                    self.theme = patch.apply_onto(ThemeConfig::default());
                }
                // Evaluate constants in declaration order; apply onto the final plain theme below.
                Item::Theme(block) => {
                    if let Some(dark) = block.dark {
                        let patch = self.compile_theme_patch(block);
                        self.system_theme_patches.push((dark, patch));
                    }
                }
                Item::Workspace(decl) => self.compile_workspace(decl),
                Item::Memory(block) => self.compile_memory(block),
                Item::StatusBar(block) => self.compile_status_bar(block),
                Item::Bind(decl) => {
                    if let Some((chord, action)) = self.compile_bind(decl, "bind key chord") {
                        self.bindings.push(KeyBinding { chord, action });
                    }
                }
                Item::Command(decl) => {
                    if let Some((title, action)) = self.compile_bind(decl, "command title") {
                        self.commands.push(PaletteCommand { title, action });
                    }
                }
                Item::Search(decl) => self.compile_search(decl),
                Item::Site(block) => self.compile_site(block),
                Item::Hook(decl) => self.compile_hook(decl),
                Item::Import(file) | Item::Blocklist(file) => {
                    self.error(file.span, "file directives require a saved .wbl configuration");
                }
            }
        }
        for (dark, patch) in std::mem::take(&mut self.system_theme_patches) {
            let theme = patch.apply_onto(self.theme.clone());
            *(if dark { &mut self.dark_theme } else { &mut self.light_theme }) = Some(theme);
        }
        // At the end, because a later `memory` block replaces the whole policy.
        self.memory.keep_alive.append(&mut self.awake);
    }

    /// `site "example.com" { zoom: 115 }` is an `on tab.open` hook for that domain.
    fn compile_site(&mut self, block: &SiteBlock) {
        let Some(domains) = self.eval_domains(&block.domains) else { return };
        let mut body = Vec::new();
        for field in &block.fields {
            let context = format!("site.{}", field.key);
            let FieldValue::Expr(value) = &field.value else {
                self.error(field.key_span, format!("unexpected constructor call for `{context}`"));
                continue;
            };
            let method = match field.key.as_str() {
                "zoom" => "set_zoom",
                "js" => "set_js",
                "renderer" => "set_renderer",
                "user_agent" => "set_user_agent",
                "css" => "inject_css",
                "script" => "inject_js",
                "sleep" => {
                    if self.eval_const_bool(value, &context) == Some(false) {
                        for domain in &domains {
                            self.awake.push(domain.clone());
                            if !domain.contains('*') {
                                self.awake.push(format!("*.{domain}"));
                            }
                        }
                    }
                    continue;
                }
                other => {
                    self.error(
                        field.key_span,
                        format!("unknown `site` field `{other}` (expected `zoom`, `js`, `css`, `script`, `sleep`, `renderer`, or `user_agent`)"),
                    );
                    continue;
                }
            };
            body.push(Stmt::Call(ActionCall {
                target: Some("tab".into()),
                name: method.into(),
                args: vec![value.clone()],
                span: field.key_span,
            }));
        }
        if body.is_empty() {
            return;
        }
        let host = Expr { kind: ExprKind::Ident("host".into()), span: block.span };
        let condition = ExprKind::MethodCall { receiver: Box::new(host), method: "in_domain".into(), args: vec![block.domains.clone()] };
        self.compile_hook(&HookDecl {
            event: HookEvent::TabOpen,
            condition: Some(Expr { kind: condition, span: block.span }),
            body,
            span: block.span,
        });
    }

    fn compile_workspace(&mut self, decl: &WorkspaceDecl) {
        let Some(name) = self.eval_const_str(&decl.name, "workspace name") else { return };
        let name = name.trim().to_owned();
        if name.is_empty() {
            self.error(decl.name.span, "workspace name cannot be empty");
            return;
        }
        let mut color = None;
        for field in &decl.fields {
            match (&field.value, field.key.as_str()) {
                (FieldValue::Expr(value), "color") => match self.eval_const(value) {
                    Some(ConstVal::Color(value)) => color = Some(value),
                    Some(other) => self.error(value.span, format!("`workspace.color` expects a hex color, found {}", other.type_name())),
                    None => {}
                },
                _ => self.error(field.key_span, format!("unknown `workspace` field `{}` (expected `color`)", field.key)),
            }
        }
        // The last one of repeated workspaces sets the color, so a file can recolor an imported one.
        match self.workspaces.iter_mut().find(|other| other.name.to_lowercase() == name.to_lowercase()) {
            Some(other) => other.color = color.or(other.color),
            None => self.workspaces.push(WorkspaceConfig { name, color }),
        }
    }

    fn compile_search(&mut self, decl: &SearchDecl) {
        let keyword = match &decl.keyword {
            Some(expr) => {
                let Some(keyword) = self.eval_const_str(expr, "search keyword") else { return };
                if keyword.is_empty() || keyword.contains(char::is_whitespace) {
                    self.error(expr.span, "search keyword must be one word, without spaces");
                    return;
                }
                keyword
            }
            None => String::new(),
        };
        let Some(url) = self.eval_const_str(&decl.url, "search address") else { return };
        if !(url.starts_with("https://") || url.starts_with("http://")) || !url.contains("%s") {
            self.error(decl.url.span, "search address must start with `https://` and have `%s` in place of the query");
            return;
        }
        self.search_engines.push(SearchEngine { keyword, url });
    }

    /// A string or a list of strings.
    fn eval_const_strings(&mut self, expr: &Expr, label: &str) -> Option<Vec<String>> {
        let items = match self.eval_const(expr)? {
            ConstVal::List(items) => items,
            item => vec![item],
        };
        let mut strings = Vec::with_capacity(items.len());
        for item in items {
            let ConstVal::Str(text) = item else {
                self.error(expr.span, format!("{label} expects a string or a list of strings, found {}", item.type_name()));
                return None;
            };
            strings.push(text);
        }
        Some(strings)
    }

    fn eval_domains(&mut self, expr: &Expr) -> Option<Vec<String>> {
        let domains = self.eval_const_strings(expr, "domain")?;
        if domains.iter().any(|domain| domain.is_empty() || domain.contains(|c: char| c == '/' || c.is_whitespace())) {
            self.error(expr.span, "expected a domain like `example.com`, without `https://` and a path");
            return None;
        }
        Some(domains.iter().map(|domain| domain.to_lowercase()).collect())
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
        let Some(val) = self.eval_const(&decl.value) else {
            return;
        };
        let entry = ConstEntry::from_val(val);
        if entry.list_depth > MAX_LIST_DEPTH {
            self.error(decl.value.span, "constant list nesting is too deep");
            return;
        }
        let (prev_nodes, prev_bytes) = self
            .consts
            .get(&decl.name)
            .map_or((0, 0), |old| (old.nodes, old.bytes));
        let next_nodes = self
            .total_const_nodes
            .saturating_sub(prev_nodes)
            .saturating_add(entry.nodes);
        let next_bytes = self
            .total_const_bytes
            .saturating_sub(prev_bytes)
            .saturating_add(entry.bytes);
        if next_nodes > MAX_TOTAL_CONST_NODES || next_bytes > MAX_TOTAL_CONST_BYTES {
            self.error(decl.span, "constant definitions exceed memory limit");
            return;
        }
        self.total_const_nodes = next_nodes;
        self.total_const_bytes = next_bytes;
        self.consts.insert(decl.name.clone(), entry);
    }

    fn eval_const(&mut self, expr: &Expr) -> Option<ConstVal> {
        self.eval_nodes = 0;
        self.eval_bytes = 0;
        self.eval_const_inner(expr, 0)
    }

    fn eval_const_inner(&mut self, expr: &Expr, list_depth: usize) -> Option<ConstVal> {
        self.with_depth(expr.span, |this| match &expr.kind {
            ExprKind::Int(v) => {
                this.charge_eval_budget(1, 16, expr.span).then_some(ConstVal::Int(*v))
            }
            ExprKind::Float(v) => {
                this.charge_eval_budget(1, 16, expr.span).then_some(ConstVal::Float(*v))
            }
            ExprKind::Duration(v) => {
                this.charge_eval_budget(1, 16, expr.span).then_some(ConstVal::Duration(*v))
            }
            ExprKind::MemoryMiB(v) => {
                this.charge_eval_budget(1, 16, expr.span).then_some(ConstVal::MemoryMiB(*v))
            }
            ExprKind::Str(s) => this
                .charge_eval_budget(1, s.len().saturating_add(24), expr.span)
                .then(|| ConstVal::Str(s.clone())),
            ExprKind::Bool(b) => {
                this.charge_eval_budget(1, 16, expr.span).then_some(ConstVal::Bool(*b))
            }
            ExprKind::Color(c) => {
                this.charge_eval_budget(1, 16, expr.span).then_some(ConstVal::Color(*c))
            }
            ExprKind::Ident(name) => {
                let Some((nodes, bytes, entry_list_depth)) = this
                    .consts
                    .get(name)
                    .map(|e| (e.nodes, e.bytes, e.list_depth))
                else {
                    this.error(expr.span, format!("undefined constant `{name}`"));
                    return None;
                };
                if list_depth.saturating_add(entry_list_depth) > MAX_LIST_DEPTH {
                    this.error(expr.span, "constant list nesting is too deep");
                    return None;
                }
                if !this.charge_eval_budget(nodes, bytes, expr.span) {
                    return None;
                }
                this.consts.get(name).map(|e| e.val.clone())
            }
            ExprKind::List(items) => {
                let next_list_depth = list_depth + 1;
                if next_list_depth > MAX_LIST_DEPTH {
                    this.error(expr.span, "constant list nesting is too deep");
                    return None;
                }
                if items.len() > MAX_LIST_LEN {
                    this.error(
                        expr.span,
                        format!("list literal exceeds maximum length of {MAX_LIST_LEN}"),
                    );
                    return None;
                }
                if !this.charge_eval_budget(1, 24, expr.span) {
                    return None;
                }
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(this.eval_const_inner(item, next_list_depth)?);
                }
                Some(ConstVal::List(out))
            }
            ExprKind::Unary {
                op: UnaryOp::Not,
                expr: inner,
            } => match this.eval_const_inner(inner, list_depth)? {
                ConstVal::Bool(b) => Some(ConstVal::Bool(!b)),
                other => {
                    this.error(
                        expr.span,
                        format!("logical negation expects boolean, found {}", other.type_name()),
                    );
                    None
                }
            },
            ExprKind::Binary { left, op, right } => {
                let l = this.eval_const_inner(left, list_depth)?;
                let r = this.eval_const_inner(right, list_depth)?;
                match op {
                    BinaryOp::And => match (l, r) {
                        (ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a && b)),
                        _ => {
                            this.error(expr.span, "`and` expects boolean operands");
                            None
                        }
                    },
                    BinaryOp::Or => match (l, r) {
                        (ConstVal::Bool(a), ConstVal::Bool(b)) => Some(ConstVal::Bool(a || b)),
                        _ => {
                            this.error(expr.span, "`or` expects boolean operands");
                            None
                        }
                    },
                    BinaryOp::Add => {
                        let joined = match (&l, &r) {
                            (ConstVal::Str(a), b) => b.as_text().map(|b| format!("{a}{b}")),
                            (a, ConstVal::Str(b)) => a.as_text().map(|a| format!("{a}{b}")),
                            _ => None,
                        };
                        match joined {
                            Some(text) if text.len() <= MAX_TEXT => this
                                .charge_eval_budget(1, text.len().saturating_add(24), expr.span)
                                .then_some(ConstVal::Str(text)),
                            Some(_) => {
                                this.error(expr.span, "text is too long");
                                None
                            }
                            None => {
                                this.error(
                                    expr.span,
                                    format!(
                                        "`+` joins text, found {} and {}",
                                        l.type_name(),
                                        r.type_name()
                                    ),
                                );
                                None
                            }
                        }
                    }
                    BinaryOp::Eq | BinaryOp::Ne => {
                        let eq = match (&l, &r) {
                            (ConstVal::Int(a), ConstVal::Int(b)) => a == b,
                            (ConstVal::Str(a), ConstVal::Str(b)) => a == b,
                            (ConstVal::Bool(a), ConstVal::Bool(b)) => a == b,
                            (ConstVal::Color(a), ConstVal::Color(b)) => a == b,
                            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                                a.as_f64() == b.as_f64()
                            }
                            _ => {
                                this.error(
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
                            (ConstVal::Int(a), ConstVal::Int(b)) => Some(a.cmp(b)),
                            (ConstVal::Str(a), ConstVal::Str(b)) => Some(a.cmp(b)),
                            (a, b) if a.as_f64().is_some() && b.as_f64().is_some() => {
                                a.as_f64()?.partial_cmp(&b.as_f64()?)
                            }
                            _ => {
                                this.error(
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
                this.error(
                    expr.span,
                    "property access and method calls are not allowed in compile-time constant expressions",
                );
                None
            }
        })
    }

    /// Best-effort pure evaluation of constant string expressions (without recording diagnostics)
    /// for compile-time validation of constant `redirect(...)` arguments.
    fn try_eval_const_str_pure(&self, expr: &Expr, depth: usize) -> Option<String> {
        if depth >= MAX_DEPTH {
            return None;
        }
        match &expr.kind {
            ExprKind::Str(s) => Some(s.clone()),
            ExprKind::Ident(name) => match self.consts.get(name).map(|e| &e.val) {
                Some(ConstVal::Str(s)) => Some(s.clone()),
                _ => None,
            },
            ExprKind::Binary {
                left,
                op: BinaryOp::Add,
                right,
            } => {
                let l = self.try_eval_const_str_pure(left, depth + 1)?;
                let r = self.try_eval_const_str_pure(right, depth + 1)?;
                if l.len().saturating_add(r.len()) > MAX_TEXT {
                    return None;
                }
                Some(format!("{l}{r}"))
            }
            _ => None,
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
            ConstVal::Int(i) => {
                let v = i as f32;
                if v.is_finite() {
                    Some(v)
                } else {
                    self.error(expr.span, format!("`{field}` must be a finite number"));
                    None
                }
            }
            ConstVal::Float(f) => {
                let v = f as f32;
                if v.is_finite() {
                    Some(v)
                } else {
                    self.error(expr.span, format!("`{field}` must be a finite number"));
                    None
                }
            }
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
            ConstVal::Duration(secs) if secs.is_finite() && secs >= 0.0 => Some(secs),
            ConstVal::Int(i) if i >= 0 => Some(i as f64),
            ConstVal::Float(f) if f.is_finite() && f >= 0.0 => Some(f),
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

    /// Evaluate the fields explicitly set in `block` into a [`ThemePatch`].
    fn compile_theme_patch(&mut self, block: &ThemeBlock) -> ThemePatch {
        let mut patch = ThemePatch::default();
        if let Some(name) = self.eval_const_str(&block.name, "theme name") {
            patch.name = Some(name);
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
                            "bg" => patch.bg = Some(color),
                            "surface" => patch.surface = Some(color),
                            "fg" => patch.fg = Some(color),
                            "muted" => patch.muted = Some(color),
                            "accent" => patch.accent = Some(color),
                            "border" => patch.border = Some(color),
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
                            patch.radius = Some(val);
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
                            patch.font_size = Some(val);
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
                            patch.tabs = Some(TabLayout::Vertical { width, autohide });
                        }
                        "horizontal" if args.is_empty() => {
                            patch.tabs = Some(TabLayout::Horizontal);
                        }
                        "folders" if args.is_empty() => {
                            patch.tabs = Some(TabLayout::Folders);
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
                                "horizontal" => patch.tabs = Some(TabLayout::Horizontal),
                                "folders" => patch.tabs = Some(TabLayout::Folders),
                                "vertical" => {
                                    patch.tabs = Some(TabLayout::Vertical {
                                        width: 224.0,
                                        autohide: false,
                                    })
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
                            "normal" => patch.topbar = Some(TopbarStyle::Normal),
                            "compact" => patch.topbar = Some(TopbarStyle::Compact),
                            "hidden" => patch.topbar = Some(TopbarStyle::Hidden),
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

        patch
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

    /// The chord or title of a `bind` or `command`, and what it does.
    fn compile_bind(&mut self, decl: &BindDecl, label: &str) -> Option<(String, Action)> {
        let trigger = self.eval_const_str(&decl.trigger, label)?;
        if trigger.is_empty() {
            self.error(decl.trigger.span, format!("{label} cannot be empty"));
            return None;
        }
        let mut actions: Vec<Action> = decl.actions.iter().filter_map(|call| self.compile_bind_action(call)).collect();
        let action = if actions.len() == 1 { actions.remove(0) } else { Action::Many(actions) };
        Some((trigger, action))
    }

    fn compile_bind_action(&mut self, call: &ActionCall) -> Option<Action> {
        let target = call.target.as_deref();
        let name = call.name.as_str();

        let full_name = match target {
            Some(t) => format!("{t}.{name}"),
            None => name.to_string(),
        };

        if let "notify" | "tabs.open" | "workspace.open" | "tab.set_zoom" | "tab.set_js" | "tab.inject_css" | "tab.inject_js" = full_name.as_str() {
            let [arg] = call.args.as_slice() else {
                self.error(call.span, format!("`{full_name}()` expects 1 argument, found {}", call.args.len()));
                return None;
            };
            let label = format!("{full_name}()");
            return match name {
                "set_zoom" => match self.eval_const(arg)? {
                    ConstVal::Int(percent @ 50..=300) => Some(Action::SetZoom(percent as u16)),
                    _ => {
                        self.error(arg.span, "`tab.set_zoom()` expects an integer percentage from 50 to 300");
                        None
                    }
                },
                "set_js" => self.eval_const_bool(arg, &label).map(Action::SetJs),
                _ => {
                    let text = self.eval_const_str(arg, &format!("`{label}`"))?;
                    if full_name == "tabs.open" && !is_allowed_open_url(&text) {
                        self.error(
                            arg.span,
                            "`tabs.open()` URL must use `http://`, `https://`, `wooble://`, `about:blank`, or a domain name",
                        );
                        return None;
                    }
                    Some(match full_name.as_str() {
                        "notify" => Action::Notify(text),
                        "tabs.open" => Action::OpenUrl(text),
                        "workspace.open" => Action::OpenWorkspace(text),
                        "tab.inject_css" => Action::InjectCss(text),
                        _ => Action::InjectJs(text),
                    })
                }
            };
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
            (Some("tabs"), "pin_toggle") => Some(Action::TogglePin),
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
                    format!("`{full_name}()` takes 0 arguments, found {}", call.args.len()),
                );
                return None;
            }
            return Some(action);
        }

        self.error(call.span, format!("unknown bind action `{full_name}()`"));
        None
    }

    fn compile_hook(&mut self, hook: &HookDecl) {
        let mut chunk = Chunk::new();
        self.chunk_const_index.clear();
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
            skip_jumps.extend(self.compile_condition(&mut chunk, cond, "where", hook_kind));
        }

        self.compile_body(&mut chunk, &hook.body, hook_kind);

        for jump in skip_jumps {
            self.patch_jump(&mut chunk, Some(jump), hook.span);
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

    /// Compile a condition and the jump taken when it is false.
    fn compile_condition(&mut self, chunk: &mut Chunk, cond: &Expr, word: &str, hook_kind: HookKind) -> Option<usize> {
        let ty = self.compile_expr(chunk, cond, hook_kind)?;
        if ty != ExprType::Bool {
            self.error(cond.span, format!("`{word}` condition must evaluate to a boolean, found {}", ty.name()));
            return None;
        }
        Some(chunk.emit_jump(OpCode::JumpIfFalse))
    }

    fn compile_body(&mut self, chunk: &mut Chunk, body: &[Stmt], hook_kind: HookKind) {
        let span = body
            .first()
            .map(|stmt| match stmt {
                Stmt::Call(call) => call.span,
                Stmt::If { condition, .. } => condition.span,
            })
            .unwrap_or(Span::new(1, 1));
        self.with_depth(span, |this| {
            for stmt in body {
                match stmt {
                    Stmt::Call(call) => this.compile_hook_stmt(chunk, call, hook_kind),
                    Stmt::If { condition, then, otherwise } => {
                        let to_else = this.compile_condition(chunk, condition, "if", hook_kind);
                        this.compile_body(chunk, then, hook_kind);
                        let to_end = (!otherwise.is_empty()).then(|| chunk.emit_jump(OpCode::Jump));
                        this.patch_jump(chunk, to_else, condition.span);
                        this.compile_body(chunk, otherwise, hook_kind);
                        this.patch_jump(chunk, to_end, condition.span);
                    }
                }
            }
            Some(())
        });
    }

    /// Point `jump` at the next instruction.
    fn patch_jump(&mut self, chunk: &mut Chunk, jump: Option<usize>, span: Span) {
        if let Some(Err(message)) = jump.map(|jump| chunk.patch_jump(jump)) {
            self.error(span, message);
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
                    } else if let Some(const_url) = self.try_eval_const_str_pure(&stmt.args[0], 0)
                        && !is_allowed_compile_time_redirect(&const_url)
                    {
                        self.error(
                            stmt.args[0].span,
                            "`redirect()` URL must use `http://` or `https://`",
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
        let key = ConstKey::from_const(&c);
        if let Some(&idx) = self.chunk_const_index.get(&key) {
            return Some(idx);
        }
        let idx = match u16::try_from(chunk.consts.len()) {
            Ok(idx) => idx,
            Err(_) => {
                self.error(span, "constant pool exceeds 65535 entries");
                return None;
            }
        };
        chunk.consts.push(c);
        self.chunk_const_index.insert(key, idx);
        Some(idx)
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
        self.with_depth(expr.span, |this| this.compile_expr_inner(chunk, expr, hook_kind))
    }

    fn compile_expr_inner(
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
                    if let Some(val) = self.consts.get(name).map(|e| e.val.clone()) {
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
                    "matches" | "contains" | "starts_with" | "ends_with" | "in_domain" => {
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
                        let is_list = match &args[0].kind {
                            ExprKind::List(_) => true,
                            ExprKind::Ident(name) => {
                                matches!(self.consts.get(name).map(|e| &e.val), Some(ConstVal::List(_)))
                            }
                            _ => false,
                        };
                        let arg_ty = if method == "in_domain" || is_list {
                            let patterns = if method == "in_domain" {
                                self.eval_domains(&args[0])?
                            } else {
                                self.eval_const_strings(&args[0], &format!("`.{method}()`"))?
                            };
                            let idx = self.add_const(chunk, Const::List(patterns), args[0].span)?;
                            chunk.emit_op(OpCode::LoadConst);
                            chunk.emit_u16(idx);
                            ExprType::Str
                        } else {
                            self.compile_expr(chunk, &args[0], hook_kind)?
                        };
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
                            "in_domain" => OpCode::InDomain,
                            _ => unreachable!(),
                        };
                        chunk.emit_op(op);
                        Some(ExprType::Bool)
                    }
                    "replace" => {
                        let mut types = vec![recv_ty];
                        for arg in args {
                            types.push(self.compile_expr(chunk, arg, hook_kind)?);
                        }
                        if types != [ExprType::Str; 3] {
                            self.error(expr.span, "`.replace()` is called on a string and expects 2 strings: what to replace and with what");
                            return None;
                        }
                        chunk.emit_op(OpCode::Replace);
                        Some(ExprType::Str)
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
                BinaryOp::Add => {
                    let lty = self.compile_expr(chunk, left, hook_kind)?;
                    let rty = self.compile_expr(chunk, right, hook_kind)?;
                    if !matches!((lty, rty), (ExprType::Str, ExprType::Str | ExprType::Number) | (ExprType::Number, ExprType::Str)) {
                        self.error(expr.span, format!("`+` joins text, found {} and {}", lty.name(), rty.name()));
                        return None;
                    }
                    chunk.emit_op(OpCode::Concat);
                    Some(ExprType::Str)
                }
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

/// Compile-time check for constant `redirect(...)` arguments: rejects control characters,
/// empty strings, protocol-relative URLs, and any explicit scheme other than `http://` / `https://`.
/// Runtime `request_decision` additionally requires a valid `http://` or `https://` URL.
fn is_allowed_compile_time_redirect(raw: &str) -> bool {
    if raw.chars().any(char::is_control) {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains(':') || trimmed.starts_with("//") {
        parse_redirect_url(trimmed).is_some()
    } else {
        true
    }
}

/// Validate a URL passed to `tabs.open(...)`: permits `http://`, `https://`, `wooble://`,
/// `about:blank`, or scheme-less address-bar inputs (domains / search terms), rejecting
/// dangerous schemes such as `javascript:`, `data:`, `file:`, and `about:srcdoc`.
fn is_allowed_open_url(raw: &str) -> bool {
    if raw.chars().any(char::is_control) {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("about:blank") {
        return true;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        return match parsed.scheme() {
            "http" | "https" => parsed.host_str().is_some(),
            "wooble" => true,
            _ => false,
        };
    }
    !trimmed.contains(':')
}
