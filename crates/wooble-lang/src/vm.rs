//! Compact stack-based bytecode VM with strict fuel budgeting for Wooble Lang hooks.

use std::borrow::Cow;
use std::cmp::Ordering;

use wooble_types::{
    Action, Color, RendererMode, RequestInfo, TabSnapshot, extract_host,
};

use crate::trackers;

/// Default instruction step budget per hook evaluation so user scripts can never hang the browser.
pub const DEFAULT_FUEL: usize = 1024;

/// Number of character/byte comparisons billed as one unit of VM fuel in string matching ops.
const WORK_PER_FUEL: usize = 64;

/// Maximum operand stack height permitted during execution.
const MAX_STACK_DEPTH: usize = 256;

/// Longest text a script can build, in bytes.
pub(crate) const MAX_TEXT: usize = 1 << 20;

/// Bytecode instruction opcodes.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpCode {
    LoadConst = 0x01,
    LoadTrue = 0x02,
    LoadFalse = 0x03,
    LoadProp = 0x04,

    Not = 0x10,
    Eq = 0x11,
    Ne = 0x12,
    Lt = 0x13,
    Le = 0x14,
    Gt = 0x15,
    Ge = 0x16,

    Matches = 0x20,
    Contains = 0x21,
    StartsWith = 0x22,
    EndsWith = 0x23,
    IsTracker = 0x24,
    InDomain = 0x25,
    Concat = 0x26,
    Replace = 0x27,

    Jump = 0x30,
    JumpIfFalse = 0x31,
    JumpIfFalsePeek = 0x32,
    JumpIfTruePeek = 0x33,

    EmitBlock = 0x40,
    EmitAllow = 0x41,
    EmitRedirect = 0x42,
    EmitSetJs = 0x43,
    EmitHibernate = 0x44,
    EmitNotify = 0x45,
    EmitStripTracking = 0x46,
    EmitSetZoom = 0x47,
    EmitInjectCss = 0x48,
    EmitInjectJs = 0x49,
    EmitSetUserAgent = 0x4A,
    EmitSetRenderer = 0x4B,

    Halt = 0xFF,
}

impl OpCode {
    pub fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0x01 => Some(Self::LoadConst),
            0x02 => Some(Self::LoadTrue),
            0x03 => Some(Self::LoadFalse),
            0x04 => Some(Self::LoadProp),
            0x10 => Some(Self::Not),
            0x11 => Some(Self::Eq),
            0x12 => Some(Self::Ne),
            0x13 => Some(Self::Lt),
            0x14 => Some(Self::Le),
            0x15 => Some(Self::Gt),
            0x16 => Some(Self::Ge),
            0x20 => Some(Self::Matches),
            0x21 => Some(Self::Contains),
            0x22 => Some(Self::StartsWith),
            0x23 => Some(Self::EndsWith),
            0x24 => Some(Self::IsTracker),
            0x25 => Some(Self::InDomain),
            0x26 => Some(Self::Concat),
            0x27 => Some(Self::Replace),
            0x30 => Some(Self::Jump),
            0x31 => Some(Self::JumpIfFalse),
            0x32 => Some(Self::JumpIfFalsePeek),
            0x33 => Some(Self::JumpIfTruePeek),
            0x40 => Some(Self::EmitBlock),
            0x41 => Some(Self::EmitAllow),
            0x42 => Some(Self::EmitRedirect),
            0x43 => Some(Self::EmitSetJs),
            0x44 => Some(Self::EmitHibernate),
            0x45 => Some(Self::EmitNotify),
            0x46 => Some(Self::EmitStripTracking),
            0x47 => Some(Self::EmitSetZoom),
            0x48 => Some(Self::EmitInjectCss),
            0x49 => Some(Self::EmitInjectJs),
            0x4A => Some(Self::EmitSetUserAgent),
            0x4B => Some(Self::EmitSetRenderer),
            0xFF => Some(Self::Halt),
            _ => None,
        }
    }
}

/// Property IDs loaded by [`OpCode::LoadProp`].
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropId {
    Host = 0,
    Url = 1,
    UrlHost = 2,
    Path = 3,
    ResourceType = 4,
    IsThirdParty = 5,
    TabHost = 6,
    TabUrl = 7,
    TabTitle = 8,
    TabAudio = 9,
    TabPinned = 10,
    TabJs = 11,
    TabIdleSecs = 12,
    TabId = 13,
}

impl PropId {
    pub fn from_u8(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Host),
            1 => Some(Self::Url),
            2 => Some(Self::UrlHost),
            3 => Some(Self::Path),
            4 => Some(Self::ResourceType),
            5 => Some(Self::IsThirdParty),
            6 => Some(Self::TabHost),
            7 => Some(Self::TabUrl),
            8 => Some(Self::TabTitle),
            9 => Some(Self::TabAudio),
            10 => Some(Self::TabPinned),
            11 => Some(Self::TabJs),
            12 => Some(Self::TabIdleSecs),
            13 => Some(Self::TabId),
            _ => None,
        }
    }
}

/// Constant pool entry stored alongside a bytecode chunk.
#[derive(Debug, Clone, PartialEq)]
pub enum Const {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Color(Color),
    List(Vec<String>),
}

/// Compiled bytecode chunk for a single event hook.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chunk {
    pub code: Vec<u8>,
    pub consts: Vec<Const>,
}

impl Chunk {
    pub fn new() -> Self {
        Self::default()
    }

    /// Exact instruction byte length of this chunk.
    pub fn bytecode_bytes(&self) -> usize {
        self.code.len()
    }

    pub fn emit_op(&mut self, op: OpCode) {
        self.code.push(op as u8);
    }

    pub fn emit_u8(&mut self, val: u8) {
        self.code.push(val);
    }

    pub fn emit_u16(&mut self, val: u16) {
        self.code.extend_from_slice(&val.to_le_bytes());
    }

    /// Emit a jump opcode with a placeholder `u16` target and return the byte offset to patch.
    pub fn emit_jump(&mut self, op: OpCode) -> usize {
        self.emit_op(op);
        let patch_offset = self.code.len();
        self.emit_u16(0);
        patch_offset
    }

    /// Patch a previously emitted jump placeholder to point at the current end of `code`.
    pub fn patch_jump(&mut self, patch_offset: usize) -> Result<(), &'static str> {
        let target = u16::try_from(self.code.len()).map_err(|_| "hook bytecode exceeds 64 KiB")?;
        let bytes = target.to_le_bytes();
        self.code[patch_offset] = bytes[0];
        self.code[patch_offset + 1] = bytes[1];
        Ok(())
    }

    /// Intern a constant in the chunk's constant pool and return its `u16` index.
    pub fn add_const(&mut self, value: Const) -> Result<u16, &'static str> {
        if let Some(pos) = self.consts.iter().position(|c| c == &value) {
            return u16::try_from(pos).map_err(|_| "constant pool exceeds 65535 entries");
        }
        let idx = u16::try_from(self.consts.len())
            .map_err(|_| "constant pool exceeds 65535 entries")?;
        self.consts.push(value);
        Ok(idx)
    }
}

/// Evaluation context passed into the VM for a single hook invocation.
#[derive(Debug, Clone, Copy)]
pub enum EvalContext<'a> {
    Request(&'a RequestInfo),
    Tab(&'a TabSnapshot),
}

/// Result of executing a compiled hook chunk in the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmOutcome {
    Completed {
        actions: Vec<Action>,
        steps: usize,
    },
    FuelExhausted {
        actions: Vec<Action>,
    },
    Fault {
        actions: Vec<Action>,
        reason: &'static str,
    },
}

impl VmOutcome {
    pub fn into_actions(self) -> Vec<Action> {
        match self {
            Self::Completed { actions, .. }
            | Self::FuelExhausted { actions }
            | Self::Fault { actions, .. } => actions,
        }
    }
}

#[derive(Debug, Clone)]
enum Value<'a> {
    Str(Cow<'a, str>),
    Int(i64),
    Float(f64),
    Bool(bool),
    Color(Color),
    List(&'a [String]),
}

impl<'a> Value<'a> {
    fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s.as_ref()),
            _ => None,
        }
    }

    /// Text and numbers, for joining.
    fn into_text(self) -> Option<Cow<'a, str>> {
        match self {
            Value::Str(s) => Some(s),
            Value::Int(i) => Some(i.to_string().into()),
            Value::Float(f) => Some(f.to_string().into()),
            _ => None,
        }
    }

    fn into_string(self) -> Option<String> {
        match self {
            Value::Str(s) => Some(s.into_owned()),
            _ => None,
        }
    }

    fn eq_val(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Int(a), Value::Float(b)) => (*a as f64) == *b,
            (Value::Float(a), Value::Int(b)) => *a == (*b as f64),
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Color(a), Value::Color(b)) => a == b,
            _ => false,
        }
    }

    fn cmp_val(&self, other: &Self) -> Option<Ordering> {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
            (Value::Int(a), Value::Float(b)) => (*a as f64).partial_cmp(b),
            (Value::Float(a), Value::Int(b)) => a.partial_cmp(&(*b as f64)),
            (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
            _ => None,
        }
    }
}

/// Execute `chunk` under `ctx` with [`DEFAULT_FUEL`].
pub fn execute(chunk: &Chunk, ctx: &EvalContext<'_>) -> VmOutcome {
    execute_with_fuel(chunk, ctx, DEFAULT_FUEL)
}

/// Execute `chunk` under `ctx` with an explicit step budget `max_fuel`.
pub fn execute_with_fuel(chunk: &Chunk, ctx: &EvalContext<'_>, max_fuel: usize) -> VmOutcome {
    let mut stack: Vec<Value<'_>> = Vec::with_capacity(16);
    let mut actions: Vec<Action> = Vec::new();
    let mut ip: usize = 0;
    let mut steps: usize = 0;
    let code = &chunk.code;

    macro_rules! fault {
        ($reason:expr) => {
            return VmOutcome::Fault {
                actions,
                reason: $reason,
            }
        };
    }

    macro_rules! push_val {
        ($val:expr) => {{
            if stack.len() >= MAX_STACK_DEPTH {
                fault!("stack overflow");
            }
            stack.push($val);
        }};
    }

    macro_rules! pop_val {
        () => {
            match stack.pop() {
                Some(v) => v,
                None => fault!("stack underflow"),
            }
        };
    }

    while ip < code.len() {
        if steps >= max_fuel {
            return VmOutcome::FuelExhausted { actions };
        }
        steps += 1;

        let Some(op) = OpCode::from_u8(code[ip]) else {
            fault!("unknown opcode");
        };
        ip += 1;

        match op {
            OpCode::LoadConst => {
                let Some(idx) = read_u16(code, &mut ip) else {
                    fault!("truncated LoadConst operand");
                };
                let Some(c) = chunk.consts.get(idx as usize) else {
                    fault!("constant index out of bounds");
                };
                let val = match c {
                    Const::Str(s) => Value::Str(Cow::Borrowed(s.as_str())),
                    Const::Int(i) => Value::Int(*i),
                    Const::Float(f) => Value::Float(*f),
                    Const::Bool(b) => Value::Bool(*b),
                    Const::Color(col) => Value::Color(*col),
                    Const::List(items) => Value::List(items),
                };
                push_val!(val);
            }
            OpCode::LoadTrue => push_val!(Value::Bool(true)),
            OpCode::LoadFalse => push_val!(Value::Bool(false)),
            OpCode::LoadProp => {
                let Some(&prop_byte) = code.get(ip) else {
                    fault!("truncated LoadProp operand");
                };
                ip += 1;
                let Some(prop) = PropId::from_u8(prop_byte) else {
                    fault!("unknown property id");
                };
                let Some(val) = load_prop(prop, ctx) else {
                    fault!("property unavailable in current hook context");
                };
                push_val!(val);
            }
            OpCode::Not => {
                let Some(b) = pop_val!().as_bool() else {
                    fault!("expected bool for Not");
                };
                push_val!(Value::Bool(!b));
            }
            OpCode::Eq => {
                let right = pop_val!();
                let left = pop_val!();
                push_val!(Value::Bool(left.eq_val(&right)));
            }
            OpCode::Ne => {
                let right = pop_val!();
                let left = pop_val!();
                push_val!(Value::Bool(!left.eq_val(&right)));
            }
            OpCode::Lt => {
                let right = pop_val!();
                let left = pop_val!();
                let res = matches!(left.cmp_val(&right), Some(Ordering::Less));
                push_val!(Value::Bool(res));
            }
            OpCode::Le => {
                let right = pop_val!();
                let left = pop_val!();
                let res = matches!(
                    left.cmp_val(&right),
                    Some(Ordering::Less | Ordering::Equal)
                );
                push_val!(Value::Bool(res));
            }
            OpCode::Gt => {
                let right = pop_val!();
                let left = pop_val!();
                let res = matches!(left.cmp_val(&right), Some(Ordering::Greater));
                push_val!(Value::Bool(res));
            }
            OpCode::Ge => {
                let right = pop_val!();
                let left = pop_val!();
                let res = matches!(
                    left.cmp_val(&right),
                    Some(Ordering::Greater | Ordering::Equal)
                );
                push_val!(Value::Bool(res));
            }
            OpCode::Matches | OpCode::Contains | OpCode::StartsWith | OpCode::EndsWith | OpCode::InDomain => {
                let pattern = pop_val!();
                let target = pop_val!();
                let Some(text) = target.as_str() else {
                    fault!("expected a string to compare");
                };
                let matched = match &pattern {
                    Value::Str(pat) => {
                        let Some(hit) = eval_string_match(op, text, pat, &mut steps, max_fuel) else {
                            return VmOutcome::FuelExhausted { actions };
                        };
                        hit
                    }
                    Value::List(patterns) => {
                        let mut hit = false;
                        for (idx, pat) in patterns.iter().enumerate() {
                            if idx > 0 {
                                steps = steps.saturating_add(1);
                                if steps > max_fuel {
                                    return VmOutcome::FuelExhausted { actions };
                                }
                            }
                            let Some(ok) = eval_string_match(op, text, pat, &mut steps, max_fuel) else {
                                return VmOutcome::FuelExhausted { actions };
                            };
                            if ok {
                                hit = true;
                                break;
                            }
                        }
                        hit
                    }
                    _ => fault!("expected a string or a list of strings"),
                };
                push_val!(Value::Bool(matched));
            }
            OpCode::Concat => {
                let right = pop_val!();
                let left = pop_val!();
                let (Some(left), Some(right)) = (left.into_text(), right.into_text()) else {
                    fault!("expected text to join");
                };
                if left.len() + right.len() > MAX_TEXT {
                    fault!("text is too long");
                }
                push_val!(Value::Str(left + right));
            }
            OpCode::Replace => {
                let to = pop_val!();
                let from = pop_val!();
                let target = pop_val!();
                let (Some(text), Some(from), Some(to)) = (target.as_str(), from.as_str(), to.as_str()) else {
                    fault!("expected strings for replace()");
                };
                let count = text.matches(from).count();
                let removed = count.saturating_mul(from.len());
                let added = count.saturating_mul(to.len());
                let Some(result_len) = text
                    .len()
                    .checked_sub(removed)
                    .and_then(|base| base.checked_add(added))
                else {
                    fault!("text is too long");
                };
                if result_len > MAX_TEXT {
                    fault!("text is too long");
                }
                push_val!(Value::Str(text.replace(from, to).into()));
            }
            OpCode::IsTracker => {
                let target = pop_val!();
                let Some(host) = target.as_str() else {
                    fault!("expected string for is_tracker()");
                };
                // A page the user opens is not a tracker, even at ads.google.com or analytics.google.com.
                let page = matches!(ctx, EvalContext::Request(req) if req.resource_type == "document");
                push_val!(Value::Bool(!page && trackers::is_tracker(host)));
            }
            OpCode::Jump => {
                let Some(target) = read_u16(code, &mut ip) else {
                    fault!("truncated Jump operand");
                };
                ip = target as usize;
            }
            OpCode::JumpIfFalse => {
                let Some(target) = read_u16(code, &mut ip) else {
                    fault!("truncated JumpIfFalse operand");
                };
                let Some(cond) = pop_val!().as_bool() else {
                    fault!("expected bool for JumpIfFalse");
                };
                if !cond {
                    ip = target as usize;
                }
            }
            OpCode::JumpIfFalsePeek => {
                let Some(target) = read_u16(code, &mut ip) else {
                    fault!("truncated JumpIfFalsePeek operand");
                };
                let Some(cond) = stack.last().and_then(Value::as_bool) else {
                    fault!("expected bool for JumpIfFalsePeek");
                };
                if !cond {
                    ip = target as usize;
                } else {
                    stack.pop();
                }
            }
            OpCode::JumpIfTruePeek => {
                let Some(target) = read_u16(code, &mut ip) else {
                    fault!("truncated JumpIfTruePeek operand");
                };
                let Some(cond) = stack.last().and_then(Value::as_bool) else {
                    fault!("expected bool for JumpIfTruePeek");
                };
                if cond {
                    ip = target as usize;
                } else {
                    stack.pop();
                }
            }
            OpCode::EmitBlock => actions.push(Action::BlockRequest),
            OpCode::EmitAllow => actions.push(Action::AllowRequest),
            OpCode::EmitStripTracking => actions.push(Action::StripTracking),
            OpCode::EmitSetZoom => {
                let Value::Int(percent @ 50..=300) = pop_val!() else {
                    fault!("expected zoom percentage from 50 to 300");
                };
                actions.push(Action::SetZoom(percent as u16));
            }
            OpCode::EmitInjectCss | OpCode::EmitInjectJs => {
                let Some(source) = pop_val!().into_string() else {
                    fault!("expected page customization source");
                };
                actions.push(if op == OpCode::EmitInjectCss {
                    Action::InjectCss(source)
                } else {
                    Action::InjectJs(source)
                });
            }
            OpCode::EmitSetUserAgent => {
                let Some(ua) = pop_val!().into_string() else {
                    fault!("expected string for tab.set_user_agent()");
                };
                actions.push(Action::SetUserAgent(ua));
            }
            OpCode::EmitSetRenderer => {
                let Some(use_gpu) = pop_val!().as_bool() else {
                    fault!("expected renderer flag for tab.set_renderer()");
                };
                actions.push(Action::SetRenderer(if use_gpu {
                    RendererMode::Gpu
                } else {
                    RendererMode::Software
                }));
            }
            OpCode::EmitRedirect => {
                let Some(url) = pop_val!().into_string() else {
                    fault!("expected string for redirect()");
                };
                actions.push(Action::Redirect(url));
            }
            OpCode::EmitSetJs => {
                let Some(enabled) = pop_val!().as_bool() else {
                    fault!("expected bool for tab.set_js()");
                };
                actions.push(Action::SetJs(enabled));
            }
            OpCode::EmitHibernate => actions.push(Action::HibernateTab),
            OpCode::EmitNotify => {
                let Some(msg) = pop_val!().into_string() else {
                    fault!("expected string for notify()");
                };
                actions.push(Action::Notify(msg));
            }
            OpCode::Halt => {
                return VmOutcome::Completed { actions, steps };
            }
        }
    }

    VmOutcome::Completed { actions, steps }
}

#[inline]
fn read_u16(code: &[u8], ip: &mut usize) -> Option<u16> {
    if *ip + 2 > code.len() {
        return None;
    }
    let val = u16::from_le_bytes([code[*ip], code[*ip + 1]]);
    *ip += 2;
    Some(val)
}

fn load_prop<'a>(prop: PropId, ctx: &EvalContext<'a>) -> Option<Value<'a>> {
    match ctx {
        EvalContext::Request(req) => match prop {
            PropId::Host => Some(Value::Str(if !req.host.is_empty() {
                Cow::Borrowed(req.host.as_str())
            } else {
                Cow::Owned(extract_host(&req.url))
            })),
            PropId::UrlHost => Some(Value::Str(if !req.url.is_empty() {
                Cow::Owned(extract_host(&req.url))
            } else {
                Cow::Borrowed(req.host.as_str())
            })),
            PropId::Url => Some(Value::Str(Cow::Borrowed(req.url.as_str()))),
            PropId::Path => Some(Value::Str(Cow::Borrowed(req.path.as_str()))),
            PropId::ResourceType => Some(Value::Str(Cow::Borrowed(req.resource_type.as_str()))),
            PropId::IsThirdParty => Some(Value::Bool(req.is_third_party)),
            _ => None,
        },
        EvalContext::Tab(tab) => match prop {
            PropId::Host | PropId::TabHost => Some(Value::Str(if !tab.host.is_empty() {
                Cow::Borrowed(tab.host.as_str())
            } else {
                Cow::Owned(extract_host(&tab.url))
            })),
            PropId::UrlHost => Some(Value::Str(if !tab.url.is_empty() {
                Cow::Owned(extract_host(&tab.url))
            } else {
                Cow::Borrowed(tab.host.as_str())
            })),
            PropId::Url | PropId::TabUrl => Some(Value::Str(Cow::Borrowed(tab.url.as_str()))),
            PropId::Path => Some(Value::Str(Cow::Borrowed(extract_path(&tab.url)))),
            PropId::TabTitle => Some(Value::Str(Cow::Borrowed(tab.title.as_str()))),
            PropId::TabAudio => Some(Value::Bool(tab.has_audio)),
            PropId::TabPinned => Some(Value::Bool(tab.pinned)),
            PropId::TabJs => Some(Value::Bool(tab.js_enabled)),
            PropId::TabIdleSecs => Some(Value::Int(tab.idle_secs as i64)),
            PropId::TabId => Some(Value::Int(tab.id as i64)),
            _ => None,
        },
    }
}

/// Fuel-metered evaluation for string matching opcodes. Returns `None` if fuel is exhausted.
fn eval_string_match(
    op: OpCode,
    text: &str,
    pattern: &str,
    steps: &mut usize,
    max_fuel: usize,
) -> Option<bool> {
    match op {
        OpCode::Matches => glob_match_bounded(pattern, text, steps, max_fuel),
        OpCode::Contains => {
            let cost = text.len().saturating_add(pattern.len()) / WORK_PER_FUEL;
            *steps = steps.saturating_add(cost);
            if *steps > max_fuel {
                return None;
            }
            Some(text.contains(pattern))
        }
        OpCode::StartsWith => {
            let cost = pattern.len().min(text.len()) / WORK_PER_FUEL;
            *steps = steps.saturating_add(cost);
            if *steps > max_fuel {
                return None;
            }
            Some(text.starts_with(pattern))
        }
        OpCode::EndsWith => {
            let cost = pattern.len().min(text.len()) / WORK_PER_FUEL;
            *steps = steps.saturating_add(cost);
            if *steps > max_fuel {
                return None;
            }
            Some(text.ends_with(pattern))
        }
        OpCode::InDomain => in_domain_bounded(text, pattern, steps, max_fuel),
        _ => unreachable!(),
    }
}

/// Fuel-bounded case-insensitive wildcard/glob matcher (`*` matches any sequence, `?` matches
/// one character). Returns `None` when the VM fuel budget is exceeded.
fn glob_match_bounded(
    pattern: &str,
    text: &str,
    steps: &mut usize,
    max_fuel: usize,
) -> Option<bool> {
    let setup_fuel = pattern.len().saturating_add(text.len()) / WORK_PER_FUEL;
    *steps = steps.saturating_add(setup_fuel);
    if *steps > max_fuel {
        return None;
    }

    let mut p: Vec<char> = Vec::with_capacity(pattern.len());
    for ch in pattern.chars().flat_map(char::to_lowercase) {
        if ch == '*' && p.last() == Some(&'*') {
            continue;
        }
        p.push(ch);
    }
    let t: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();

    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);
    let mut ops = 0usize;

    while ti < t.len() {
        ops += 1;
        if ops >= WORK_PER_FUEL {
            ops = 0;
            *steps = steps.saturating_add(1);
            if *steps > max_fuel {
                return None;
            }
        }
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return Some(false);
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    Some(pi == p.len())
}

/// `domain` itself or a subdomain of it (ASCII case-insensitive, ignoring trailing `.`).
/// With `*` it is a pattern for the whole host.
fn in_domain_bounded(
    host: &str,
    domain: &str,
    steps: &mut usize,
    max_fuel: usize,
) -> Option<bool> {
    let host = host.trim().trim_end_matches('.');
    let domain = domain.trim().trim_end_matches('.');
    if domain.is_empty() {
        return Some(false);
    }
    if domain.contains('*') {
        return glob_match_bounded(domain, host, steps, max_fuel);
    }
    let cost = host.len().saturating_add(domain.len()) / WORK_PER_FUEL;
    *steps = steps.saturating_add(cost);
    if *steps > max_fuel {
        return None;
    }
    let matched = if host.len() == domain.len() {
        host.eq_ignore_ascii_case(domain)
    } else if host.len() > domain.len() {
        let split = host.len() - domain.len();
        host.is_char_boundary(split)
            && host.as_bytes()[split - 1] == b'.'
            && host[split..].eq_ignore_ascii_case(domain)
    } else {
        false
    };
    Some(matched)
}

fn extract_path(url: &str) -> &str {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    let before_query = without_scheme.split(['?', '#']).next().unwrap_or("");
    match before_query.find('/') {
        Some(idx) => &before_query[idx..],
        None => "/",
    }
}
