//! Extensible Rust trait system for Pet "Unique Effects" (уникальности).
//!
//! Developers can write native Rust `PetEffect` implementations here, OR packs
//! can attach declarative effects and lightweight `rust_expr` formulas inside
//! `.opanim` `manifest.json` that run safely without a local compiler.

use serde::{Deserialize, Serialize};

/// Behavior state of a desktop pet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PetStateKind {
    Idle,
    Walk,
    Fall,
    Sleep,
    Flip,
    Jump,
    Drag,
}

impl PetStateKind {
    pub const ALL: [PetStateKind; 7] = [
        PetStateKind::Idle,
        PetStateKind::Walk,
        PetStateKind::Fall,
        PetStateKind::Sleep,
        PetStateKind::Flip,
        PetStateKind::Jump,
        PetStateKind::Drag,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PetStateKind::Idle => "idle",
            PetStateKind::Walk => "walk",
            PetStateKind::Fall => "fall",
            PetStateKind::Sleep => "sleep",
            PetStateKind::Flip => "flip",
            PetStateKind::Jump => "jump",
            PetStateKind::Drag => "drag",
        }
    }

    pub fn display_upper(self) -> &'static str {
        match self {
            PetStateKind::Idle => "IDLE",
            PetStateKind::Walk => "WALK",
            PetStateKind::Fall => "FALL",
            PetStateKind::Sleep => "SLEEP",
            PetStateKind::Flip => "FLIP",
            PetStateKind::Jump => "JUMP",
            PetStateKind::Drag => "DRAG",
        }
    }
}

/// Declarative / scripted uniqueness entry stored inside `.opanim` `manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UniqueEffectSpec {
    pub kind: String,
    #[serde(default = "default_when")]
    pub when: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub amp: f64,
    #[serde(default)]
    pub amp_x: f64,
    #[serde(default)]
    pub amp_y: f64,
    #[serde(default = "default_freq")]
    pub freq: f64,
    #[serde(default = "default_interval")]
    pub interval_secs: f64,
    #[serde(default)]
    pub expr_dx: Option<String>,
    #[serde(default)]
    pub expr_dy: Option<String>,
    #[serde(default)]
    pub expr_alpha: Option<String>,
}

fn default_when() -> String {
    "always".into()
}
fn default_freq() -> f64 {
    6.0
}
fn default_interval() -> f64 {
    4.0
}

#[derive(Debug, Clone, Copy)]
pub struct PetEffectContext {
    #[allow(dead_code)]
    pub state: PetStateKind,
    pub elapsed_s: f64,
    pub state_elapsed_s: f64,
    pub vx: f64,
    pub vy: f64,
    pub is_grounded: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PetVisualDelta {
    pub offset_x: f64,
    pub offset_y: f64,
    pub alpha_mul: f32,
    pub request_jump: bool,
}

impl Default for PetVisualDelta {
    fn default() -> Self {
        Self {
            offset_x: 0.0,
            offset_y: 0.0,
            alpha_mul: 1.0,
            request_jump: false,
        }
    }
}

/// Core Rust trait for extending pet behavior & visual uniqueness.
pub trait PetEffect: Send + Sync {
    fn applies_to(&self, state: PetStateKind) -> bool;
    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta);
}

#[derive(Debug, Clone)]
enum StateFilter {
    Always,
    Only(Vec<PetStateKind>),
}

impl StateFilter {
    fn parse(when: &str) -> Self {
        let trimmed = when.trim().to_ascii_lowercase();
        if trimmed.is_empty() || trimmed == "always" || trimmed == "*" {
            return StateFilter::Always;
        }
        let body = trimmed.strip_prefix("state:").unwrap_or(&trimmed);
        let mut states = Vec::new();
        for tok in body.split([',', '|', '+']) {
            match tok.trim() {
                "idle" => states.push(PetStateKind::Idle),
                "walk" => states.push(PetStateKind::Walk),
                "fall" => states.push(PetStateKind::Fall),
                "sleep" => states.push(PetStateKind::Sleep),
                "flip" => states.push(PetStateKind::Flip),
                "jump" => states.push(PetStateKind::Jump),
                "drag" => states.push(PetStateKind::Drag),
                _ => {}
            }
        }
        if states.is_empty() {
            StateFilter::Always
        } else {
            StateFilter::Only(states)
        }
    }

    fn matches(&self, state: PetStateKind) -> bool {
        match self {
            StateFilter::Always => true,
            StateFilter::Only(list) => list.contains(&state),
        }
    }
}

/// Continuous spring bounce effect (always-on elastic bounce visual).
struct ContinuousSpringEffect {
    filter: StateFilter,
    amp: f64,
    freq: f64,
}

impl PetEffect for ContinuousSpringEffect {
    fn applies_to(&self, state: PetStateKind) -> bool {
        self.filter.matches(state)
    }

    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta) {
        let lift = (ctx.elapsed_s * self.freq).sin().abs() * self.amp;
        delta.offset_y -= lift;
    }
}

/// High-frequency jitter / shake effect (great for drag, jump, or excitement).
struct ShakeEffect {
    filter: StateFilter,
    amp_x: f64,
    amp_y: f64,
    freq: f64,
}

impl PetEffect for ShakeEffect {
    fn applies_to(&self, state: PetStateKind) -> bool {
        self.filter.matches(state)
    }

    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta) {
        let sx = (ctx.elapsed_s * self.freq).sin();
        let sy = (ctx.elapsed_s * self.freq * 1.37 + 1.1).cos();
        delta.offset_x += sx * self.amp_x;
        delta.offset_y += sy * self.amp_y;
    }
}

/// Smooth sinusoidal hover / breathing wave.
struct HoverWaveEffect {
    filter: StateFilter,
    amp_x: f64,
    amp_y: f64,
    freq: f64,
}

impl PetEffect for HoverWaveEffect {
    fn applies_to(&self, state: PetStateKind) -> bool {
        self.filter.matches(state)
    }

    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta) {
        let phase = ctx.state_elapsed_s * self.freq;
        delta.offset_x += phase.cos() * self.amp_x;
        delta.offset_y += phase.sin() * self.amp_y;
    }
}

/// Opacity modulation effect (e.g. shimmer/ghostly blink during flip or sleep).
struct AlphaPulseEffect {
    filter: StateFilter,
    amp: f64,
    freq: f64,
}

impl PetEffect for AlphaPulseEffect {
    fn applies_to(&self, state: PetStateKind) -> bool {
        self.filter.matches(state)
    }

    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta) {
        let wave = 0.5 + 0.5 * (ctx.elapsed_s * self.freq).sin();
        let factor = (1.0 - self.amp.clamp(0.0, 0.9) * wave) as f32;
        delta.alpha_mul = (delta.alpha_mul * factor).clamp(0.1, 1.0);
    }
}

/// Periodic autonomous micro-hop while grounded.
struct ImpulseHopEffect {
    filter: StateFilter,
    interval_secs: f64,
}

impl PetEffect for ImpulseHopEffect {
    fn applies_to(&self, state: PetStateKind) -> bool {
        self.filter.matches(state)
    }

    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta) {
        if !ctx.is_grounded || self.interval_secs <= 0.2 {
            return;
        }
        let phase = ctx.state_elapsed_s % self.interval_secs;
        if ctx.state_elapsed_s >= self.interval_secs && phase < 0.05 {
            delta.request_jump = true;
        }
    }
}

/// Compact, zero-allocation math AST so `.opanim` packs can embed custom behavior formulas.
#[derive(Debug, Clone)]
enum ExprNode {
    Const(f64),
    VarT,
    VarSt,
    VarVx,
    VarVy,
    VarGrounded,
    Neg(Box<ExprNode>),
    Add(Box<ExprNode>, Box<ExprNode>),
    Sub(Box<ExprNode>, Box<ExprNode>),
    Mul(Box<ExprNode>, Box<ExprNode>),
    Div(Box<ExprNode>, Box<ExprNode>),
    Sin(Box<ExprNode>),
    Cos(Box<ExprNode>),
    Abs(Box<ExprNode>),
}

impl ExprNode {
    fn parse(src: &str) -> Option<Self> {
        let tokens = tokenize_expr(src)?;
        let mut pos = 0;
        let node = parse_add_sub(&tokens, &mut pos)?;
        if pos == tokens.len() {
            Some(node)
        } else {
            None
        }
    }

    fn eval(&self, ctx: &PetEffectContext) -> f64 {
        match self {
            ExprNode::Const(v) => *v,
            ExprNode::VarT => ctx.elapsed_s,
            ExprNode::VarSt => ctx.state_elapsed_s,
            ExprNode::VarVx => ctx.vx,
            ExprNode::VarVy => ctx.vy,
            ExprNode::VarGrounded => if ctx.is_grounded { 1.0 } else { 0.0 },
            ExprNode::Neg(a) => -a.eval(ctx),
            ExprNode::Add(a, b) => a.eval(ctx) + b.eval(ctx),
            ExprNode::Sub(a, b) => a.eval(ctx) - b.eval(ctx),
            ExprNode::Mul(a, b) => a.eval(ctx) * b.eval(ctx),
            ExprNode::Div(a, b) => {
                let d = b.eval(ctx);
                if d.abs() < 1e-6 { 0.0 } else { a.eval(ctx) / d }
            }
            ExprNode::Sin(a) => a.eval(ctx).sin(),
            ExprNode::Cos(a) => a.eval(ctx).cos(),
            ExprNode::Abs(a) => a.eval(ctx).abs(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
}

fn tokenize_expr(s: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '+' => { out.push(Tok::Plus); i += 1; }
            '-' => { out.push(Tok::Minus); i += 1; }
            '*' => { out.push(Tok::Star); i += 1; }
            '/' => { out.push(Tok::Slash); i += 1; }
            '(' => { out.push(Tok::LParen); i += 1; }
            ')' => { out.push(Tok::RParen); i += 1; }
            '0'..='9' | '.' => {
                let start = i;
                while i < bytes.len() && ((bytes[i] as char).is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let val: f64 = s[start..i].parse().ok()?;
                out.push(Tok::Num(val));
            }
            'a'..='z' | 'A'..='Z' | '_' => {
                let start = i;
                while i < bytes.len() && ((bytes[i] as char).is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                out.push(Tok::Ident(s[start..i].to_ascii_lowercase()));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn parse_add_sub(toks: &[Tok], pos: &mut usize) -> Option<ExprNode> {
    let mut lhs = parse_mul_div(toks, pos)?;
    while *pos < toks.len() {
        match toks[*pos] {
            Tok::Plus => {
                *pos += 1;
                lhs = ExprNode::Add(Box::new(lhs), Box::new(parse_mul_div(toks, pos)?));
            }
            Tok::Minus => {
                *pos += 1;
                lhs = ExprNode::Sub(Box::new(lhs), Box::new(parse_mul_div(toks, pos)?));
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_mul_div(toks: &[Tok], pos: &mut usize) -> Option<ExprNode> {
    let mut lhs = parse_unary(toks, pos)?;
    while *pos < toks.len() {
        match toks[*pos] {
            Tok::Star => {
                *pos += 1;
                lhs = ExprNode::Mul(Box::new(lhs), Box::new(parse_unary(toks, pos)?));
            }
            Tok::Slash => {
                *pos += 1;
                lhs = ExprNode::Div(Box::new(lhs), Box::new(parse_unary(toks, pos)?));
            }
            _ => break,
        }
    }
    Some(lhs)
}

fn parse_unary(toks: &[Tok], pos: &mut usize) -> Option<ExprNode> {
    if *pos < toks.len() && toks[*pos] == Tok::Minus {
        *pos += 1;
        return Some(ExprNode::Neg(Box::new(parse_unary(toks, pos)?)));
    }
    parse_primary(toks, pos)
}

fn parse_primary(toks: &[Tok], pos: &mut usize) -> Option<ExprNode> {
    let tok = toks.get(*pos)?.clone();
    *pos += 1;
    match tok {
        Tok::Num(v) => Some(ExprNode::Const(v)),
        Tok::LParen => {
            let inner = parse_add_sub(toks, pos)?;
            if toks.get(*pos) == Some(&Tok::RParen) {
                *pos += 1;
                Some(inner)
            } else {
                None
            }
        }
        Tok::Ident(name) => {
            if toks.get(*pos) == Some(&Tok::LParen) {
                *pos += 1;
                let arg = parse_add_sub(toks, pos)?;
                if toks.get(*pos) != Some(&Tok::RParen) {
                    return None;
                }
                *pos += 1;
                match name.as_str() {
                    "sin" => Some(ExprNode::Sin(Box::new(arg))),
                    "cos" => Some(ExprNode::Cos(Box::new(arg))),
                    "abs" => Some(ExprNode::Abs(Box::new(arg))),
                    _ => None,
                }
            } else {
                match name.as_str() {
                    "t" => Some(ExprNode::VarT),
                    "st" => Some(ExprNode::VarSt),
                    "vx" => Some(ExprNode::VarVx),
                    "vy" => Some(ExprNode::VarVy),
                    "grounded" => Some(ExprNode::VarGrounded),
                    "pi" => Some(ExprNode::Const(std::f64::consts::PI)),
                    _ => None,
                }
            }
        }
        _ => None,
    }
}

pub fn eval_simple_rust_expr(src: &str, ctx: &PetEffectContext) -> Option<f64> {
    let toks = tokenize_expr(src)?;
    let mut pos = 0;
    let node = parse_add_sub(&toks, &mut pos)?;
    if pos == toks.len() {
        let v = node.eval(ctx);
        if v.is_finite() { Some(v) } else { None }
    } else {
        None
    }
}

struct RustExprEffect {
    filter: StateFilter,
    dx: Option<ExprNode>,
    dy: Option<ExprNode>,
    alpha: Option<ExprNode>,
}

impl PetEffect for RustExprEffect {
    fn applies_to(&self, state: PetStateKind) -> bool {
        self.filter.matches(state)
    }

    fn evaluate(&self, ctx: &PetEffectContext, delta: &mut PetVisualDelta) {
        if let Some(ref expr) = self.dx {
            let v = expr.eval(ctx);
            if v.is_finite() {
                delta.offset_x += v.clamp(-120.0, 120.0);
            }
        }
        if let Some(ref expr) = self.dy {
            let v = expr.eval(ctx);
            if v.is_finite() {
                delta.offset_y += v.clamp(-120.0, 120.0);
            }
        }
        if let Some(ref expr) = self.alpha {
            let v = expr.eval(ctx);
            if v.is_finite() {
                delta.alpha_mul = (delta.alpha_mul * v.clamp(0.05, 1.0) as f32).clamp(0.05, 1.0);
            }
        }
    }
}

/// Factory converting an `.opanim` `UniqueEffectSpec` into a concrete `PetEffect` trait object.
pub fn build_effect(spec: &UniqueEffectSpec) -> Option<Box<dyn PetEffect>> {
    let filter = StateFilter::parse(&spec.when);
    match spec.kind.trim().to_ascii_lowercase().as_str() {
        "continuous_spring" | "spring" => Some(Box::new(ContinuousSpringEffect {
            filter,
            amp: if spec.amp != 0.0 { spec.amp } else { 7.0 },
            freq: spec.freq.max(0.5),
        })),
        "shake" | "jitter" => Some(Box::new(ShakeEffect {
            filter,
            amp_x: if spec.amp_x != 0.0 { spec.amp_x } else { spec.amp.max(3.0) },
            amp_y: if spec.amp_y != 0.0 { spec.amp_y } else { spec.amp.max(3.0) },
            freq: spec.freq.max(5.0),
        })),
        "hover_wave" | "wave" => Some(Box::new(HoverWaveEffect {
            filter,
            amp_x: spec.amp_x,
            amp_y: if spec.amp_y != 0.0 { spec.amp_y } else { spec.amp.max(4.0) },
            freq: spec.freq.max(0.5),
        })),
        "alpha_pulse" | "pulse" => Some(Box::new(AlphaPulseEffect {
            filter,
            amp: if spec.amp > 0.0 { spec.amp } else { 0.3 },
            freq: spec.freq.max(0.5),
        })),
        "impulse_hop" | "hop" => Some(Box::new(ImpulseHopEffect {
            filter,
            interval_secs: spec.interval_secs.max(0.5),
        })),
        "rust_expr" | "expr" | "script" => Some(Box::new(RustExprEffect {
            filter,
            dx: spec.expr_dx.as_deref().and_then(ExprNode::parse),
            dy: spec.expr_dy.as_deref().and_then(ExprNode::parse),
            alpha: spec.expr_alpha.as_deref().and_then(ExprNode::parse),
        })),
        _ => None,
    }
}
