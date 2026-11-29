//! Unreal-Blueprints-style visual node graph for `.opanim` pet effects, events, and reactions.

use std::collections::HashMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use crate::pet::behavior::{BehaviorEvalOutput, EvalContext};
use crate::pet::traits::{PetEffectContext, PetStateKind, PetVisualDelta, eval_simple_rust_expr};

/// Pin data/execution type for Blueprint wiring compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinType {
    Exec,
    Bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PinDesc {
    pub pin_id: u8,
    pub pin_type: PinType,
    pub label_en: &'static str,
    pub label_ru: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeCategory {
    Event,
    Flow,
    Condition,
    Action,
    Effect,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BlueprintNodeKind {
    // --- Events (Red header) ---
    EventTick,
    EventClick,
    EventWallHit,
    EventStateMatch {
        state: PetStateKind,
    },

    // --- Flow Control (Slate header) ---
    Branch,
    Sequence,
    Cooldown {
        #[serde(default = "default_cooldown")]
        secs: f64,
    },

    // --- Pure Boolean Conditions (Green header) ---
    CondCursorNear {
        #[serde(default = "default_radius")]
        radius_px: f64,
    },
    CondActiveWindowOpen,
    CondOnActiveWindow,
    CondIsGrounded,
    CondElapsedOver {
        #[serde(default = "default_elapsed")]
        secs: f64,
    },
    CondRandomChance {
        #[serde(default = "default_chance")]
        per_sec: f64,
    },

    // --- Actions / Reactions (Blue header) ---
    ActFleeCursor {
        #[serde(default = "default_flee_speed")]
        speed_mul: f64,
        #[serde(default)]
        jump: bool,
    },
    ActFollowCursor {
        #[serde(default = "default_follow_speed")]
        speed_mul: f64,
    },
    ActPerchWindow,
    ActDropWindow,
    ActSwitchState {
        state: PetStateKind,
        #[serde(default = "default_lock")]
        lock_secs: f64,
    },
    ActJump {
        #[serde(default = "default_impulse")]
        impulse: f64,
    },

    // --- Visual Effects (Purple header) ---
    FxShake {
        #[serde(default = "default_shake_amp")]
        amp: f64,
        #[serde(default = "default_shake_freq")]
        freq: f64,
    },
    FxSpring {
        #[serde(default = "default_spring_amp")]
        amp: f64,
        #[serde(default = "default_spring_freq")]
        freq: f64,
    },
    FxHoverWave {
        #[serde(default = "default_spring_amp")]
        amp: f64,
        #[serde(default = "default_hover_freq")]
        freq: f64,
    },
    FxAlphaPulse {
        #[serde(default = "default_pulse_amp")]
        amp: f64,
        #[serde(default = "default_pulse_freq")]
        freq: f64,
    },
    FxRustExpr {
        #[serde(default = "default_expr")]
        expr_dy: String,
    },
}

fn default_cooldown() -> f64 { 2.0 }
fn default_radius() -> f64 { 135.0 }
fn default_elapsed() -> f64 { 5.0 }
fn default_chance() -> f64 { 0.25 }
fn default_flee_speed() -> f64 { 1.9 }
fn default_follow_speed() -> f64 { 1.15 }
fn default_lock() -> f64 { 2.5 }
fn default_impulse() -> f64 { 640.0 }
fn default_shake_amp() -> f64 { 4.5 }
fn default_shake_freq() -> f64 { 44.0 }
fn default_spring_amp() -> f64 { 7.0 }
fn default_spring_freq() -> f64 { 8.0 }
fn default_hover_freq() -> f64 { 3.5 }
fn default_pulse_amp() -> f64 { 0.35 }
fn default_pulse_freq() -> f64 { 14.0 }
fn default_expr() -> String { "sin(t * 4.0) * 6.0".into() }

impl BlueprintNodeKind {
    pub fn category(&self) -> NodeCategory {
        match self {
            Self::EventTick | Self::EventClick | Self::EventWallHit | Self::EventStateMatch { .. } => {
                NodeCategory::Event
            }
            Self::Branch | Self::Sequence | Self::Cooldown { .. } => NodeCategory::Flow,
            Self::CondCursorNear { .. }
            | Self::CondActiveWindowOpen
            | Self::CondOnActiveWindow
            | Self::CondIsGrounded
            | Self::CondElapsedOver { .. }
            | Self::CondRandomChance { .. } => NodeCategory::Condition,
            Self::ActFleeCursor { .. }
            | Self::ActFollowCursor { .. }
            | Self::ActPerchWindow
            | Self::ActDropWindow
            | Self::ActSwitchState { .. }
            | Self::ActJump { .. } => NodeCategory::Action,
            Self::FxShake { .. }
            | Self::FxSpring { .. }
            | Self::FxHoverWave { .. }
            | Self::FxAlphaPulse { .. }
            | Self::FxRustExpr { .. } => NodeCategory::Effect,
        }
    }

    pub fn title(&self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (Self::EventTick, true) => "Событие: Каждый кадр",
            (Self::EventTick, false) => "Event Tick",
            (Self::EventClick, true) => "Событие: Клик",
            (Self::EventClick, false) => "Event Click",
            (Self::EventWallHit, true) => "Событие: Удар о край",
            (Self::EventWallHit, false) => "Event Wall Hit",
            (Self::EventStateMatch { .. }, true) => "Событие: Анимация",
            (Self::EventStateMatch { .. }, false) => "Event Animation",

            (Self::Branch, true) => "Ветвление (Branch)",
            (Self::Branch, false) => "Branch (If)",
            (Self::Sequence, true) => "Последовательность",
            (Self::Sequence, false) => "Sequence",
            (Self::Cooldown { .. }, true) => "Задержка (Cooldown)",
            (Self::Cooldown { .. }, false) => "Cooldown Gate",

            (Self::CondCursorNear { .. }, true) => "Курсор рядом?",
            (Self::CondCursorNear { .. }, false) => "Cursor Near?",
            (Self::CondActiveWindowOpen, true) => "Есть активное окно?",
            (Self::CondActiveWindowOpen, false) => "Active Window Open?",
            (Self::CondOnActiveWindow, true) => "Сидит на окне?",
            (Self::CondOnActiveWindow, false) => "On Active Window?",
            (Self::CondIsGrounded, true) => "На земле / окне?",
            (Self::CondIsGrounded, false) => "Is Grounded?",
            (Self::CondElapsedOver { .. }, true) => "Дольше N сек?",
            (Self::CondElapsedOver { .. }, false) => "Elapsed > Secs?",
            (Self::CondRandomChance { .. }, true) => "Случайный шанс?",
            (Self::CondRandomChance { .. }, false) => "Random Chance?",

            (Self::ActFleeCursor { .. }, true) => "Убегать от курсора",
            (Self::ActFleeCursor { .. }, false) => "Flee Cursor",
            (Self::ActFollowCursor { .. }, true) => "Идти к курсору",
            (Self::ActFollowCursor { .. }, false) => "Follow Cursor",
            (Self::ActPerchWindow, true) => "Сесть на окно",
            (Self::ActPerchWindow, false) => "Perch Window",
            (Self::ActDropWindow, true) => "Спрыгнуть с окна",
            (Self::ActDropWindow, false) => "Drop Window",
            (Self::ActSwitchState { .. }, true) => "Вкл. анимацию",
            (Self::ActSwitchState { .. }, false) => "Play Animation",
            (Self::ActJump { .. }, true) => "Прыжок",
            (Self::ActJump { .. }, false) => "Jump",

            (Self::FxShake { .. }, true) => "FX: Дрожание",
            (Self::FxShake { .. }, false) => "FX: Shake",
            (Self::FxSpring { .. }, true) => "FX: Пружина",
            (Self::FxSpring { .. }, false) => "FX: Spring",
            (Self::FxHoverWave { .. }, true) => "FX: Парение",
            (Self::FxHoverWave { .. }, false) => "FX: Hover Wave",
            (Self::FxAlphaPulse { .. }, true) => "FX: Мигание",
            (Self::FxAlphaPulse { .. }, false) => "FX: Alpha Pulse",
            (Self::FxRustExpr { .. }, true) => "FX: Формула",
            (Self::FxRustExpr { .. }, false) => "FX: Math Expr",
        }
    }

    pub fn input_pins(&self) -> &'static [PinDesc] {
        const NONE: &[PinDesc] = &[];
        const EXEC_IN: &[PinDesc] = &[PinDesc {
            pin_id: 0,
            pin_type: PinType::Exec,
            label_en: "Exec",
            label_ru: "Вход",
        }];
        const BRANCH_IN: &[PinDesc] = &[
            PinDesc {
                pin_id: 0,
                pin_type: PinType::Exec,
                label_en: "Exec",
                label_ru: "Вход",
            },
            PinDesc {
                pin_id: 1,
                pin_type: PinType::Bool,
                label_en: "Cond",
                label_ru: "Усл.",
            },
        ];
        match self.category() {
            NodeCategory::Event | NodeCategory::Condition => NONE,
            NodeCategory::Flow => match self {
                Self::Branch => BRANCH_IN,
                _ => EXEC_IN,
            },
            NodeCategory::Action | NodeCategory::Effect => EXEC_IN,
        }
    }

    pub fn output_pins(&self) -> &'static [PinDesc] {
        const EXEC_OUT: &[PinDesc] = &[PinDesc {
            pin_id: 0,
            pin_type: PinType::Exec,
            label_en: "Next",
            label_ru: "Далее",
        }];
        const BOOL_OUT: &[PinDesc] = &[PinDesc {
            pin_id: 0,
            pin_type: PinType::Bool,
            label_en: "Value",
            label_ru: "Да/Нет",
        }];
        const BRANCH_OUT: &[PinDesc] = &[
            PinDesc {
                pin_id: 0,
                pin_type: PinType::Exec,
                label_en: "True",
                label_ru: "Да",
            },
            PinDesc {
                pin_id: 1,
                pin_type: PinType::Exec,
                label_en: "False",
                label_ru: "Нет",
            },
        ];
        const SEQ_OUT: &[PinDesc] = &[
            PinDesc {
                pin_id: 0,
                pin_type: PinType::Exec,
                label_en: "Then 0",
                label_ru: "Шаг 0",
            },
            PinDesc {
                pin_id: 1,
                pin_type: PinType::Exec,
                label_en: "Then 1",
                label_ru: "Шаг 1",
            },
            PinDesc {
                pin_id: 2,
                pin_type: PinType::Exec,
                label_en: "Then 2",
                label_ru: "Шаг 2",
            },
        ];

        match self {
            Self::Branch => BRANCH_OUT,
            Self::Sequence => SEQ_OUT,
            _ => match self.category() {
                NodeCategory::Condition => BOOL_OUT,
                _ => EXEC_OUT,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlueprintNode {
    pub id: u64,
    pub pos: [f32; 2],
    pub kind: BlueprintNodeKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlueprintLink {
    pub from_node: u64,
    pub from_pin: u8,
    pub to_node: u64,
    pub to_pin: u8,
    #[serde(default)]
    pub is_data: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PetBlueprintGraph {
    pub enabled: bool,
    pub nodes: Vec<BlueprintNode>,
    pub links: Vec<BlueprintLink>,
}

impl PetBlueprintGraph {
    pub fn next_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    pub fn uses_active_window(&self) -> bool {
        self.enabled
            && self.nodes.iter().any(|n| {
                matches!(
                    n.kind,
                    BlueprintNodeKind::CondActiveWindowOpen
                        | BlueprintNodeKind::CondOnActiveWindow
                        | BlueprintNodeKind::ActPerchWindow
                        | BlueprintNodeKind::ActDropWindow
                )
            })
    }

    pub fn add_node(&mut self, pos: [f32; 2], kind: BlueprintNodeKind) -> u64 {
        let id = self.next_id();
        self.nodes.push(BlueprintNode { id, pos, kind });
        id
    }

    pub fn remove_node(&mut self, id: u64) {
        self.nodes.retain(|n| n.id != id);
        self.links.retain(|l| l.from_node != id && l.to_node != id);
    }

    pub fn connect(&mut self, from_node: u64, from_pin: u8, to_node: u64, to_pin: u8, is_data: bool) {
        if from_node == to_node {
            return;
        }
        if is_data {
            // One bool source per condition input pin
            self.links.retain(|l| !(l.to_node == to_node && l.to_pin == to_pin));
        } else {
            // One outgoing Exec link per output Exec pin
            self.links.retain(|l| !(l.from_node == from_node && l.from_pin == from_pin && !l.is_data));
        }
        self.links.push(BlueprintLink {
            from_node,
            from_pin,
            to_node,
            to_pin,
            is_data,
        });
    }
}

/// Runtime state for Blueprint cooldown gates.
#[derive(Default)]
pub struct BlueprintRuntimeState {
    pub last_fired: HashMap<u64, Instant>,
}

fn eval_bool_node(
    node_id: u64,
    nodes_by_id: &HashMap<u64, &BlueprintNode>,
    current_state: PetStateKind,
    ctx: &EvalContext<'_>,
) -> bool {
    let Some(node) = nodes_by_id.get(&node_id) else {
        return false;
    };
    match &node.kind {
        BlueprintNodeKind::CondCursorNear { radius_px } => {
            ctx.env.has_cursor && ctx.env.cursor_dist <= *radius_px
        }
        BlueprintNodeKind::CondActiveWindowOpen => ctx.env.active_window_available,
        BlueprintNodeKind::CondOnActiveWindow => ctx.env.on_active_window,
        BlueprintNodeKind::CondIsGrounded => ctx.is_grounded,
        BlueprintNodeKind::CondElapsedOver { secs } => ctx.state_elapsed_s >= *secs,
        BlueprintNodeKind::CondRandomChance { per_sec } => ctx.rand_val < (*per_sec * ctx.dt),
        BlueprintNodeKind::EventStateMatch { state } => *state == current_state,
        _ => false,
    }
}

fn step_exec(
    node_id: u64,
    nodes_by_id: &HashMap<u64, &BlueprintNode>,
    links: &[BlueprintLink],
    current_state: PetStateKind,
    ctx: &EvalContext<'_>,
    vx: f64,
    vy: f64,
    now: Instant,
    bp_state: &mut BlueprintRuntimeState,
    out: &mut BehaviorEvalOutput,
    hops: &mut usize,
) {
    if *hops >= 64 {
        return;
    }
    *hops += 1;

    let Some(node) = nodes_by_id.get(&node_id) else {
        return;
    };

    let follow_pin = |pin: u8,
                      nodes_by_id: &HashMap<u64, &BlueprintNode>,
                      bp_state: &mut BlueprintRuntimeState,
                      out: &mut BehaviorEvalOutput,
                      hops: &mut usize| {
        for link in links {
            if !link.is_data && link.from_node == node_id && link.from_pin == pin {
                step_exec(
                    link.to_node,
                    nodes_by_id,
                    links,
                    current_state,
                    ctx,
                    vx,
                    vy,
                    now,
                    bp_state,
                    out,
                    hops,
                );
            }
        }
    };

    match &node.kind {
        BlueprintNodeKind::EventTick
        | BlueprintNodeKind::EventClick
        | BlueprintNodeKind::EventWallHit
        | BlueprintNodeKind::EventStateMatch { .. } => {
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::Branch => {
            let cond_val = links
                .iter()
                .find(|l| l.is_data && l.to_node == node_id && l.to_pin == 1)
                .map(|l| eval_bool_node(l.from_node, nodes_by_id, current_state, ctx))
                .unwrap_or(false);
            let out_pin = if cond_val { 0 } else { 1 };
            follow_pin(out_pin, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::Sequence => {
            for p in 0..=2 {
                follow_pin(p, nodes_by_id, bp_state, out, hops);
            }
        }
        BlueprintNodeKind::Cooldown { secs } => {
            let ready = bp_state
                .last_fired
                .get(&node_id)
                .map(|t| now.duration_since(*t).as_secs_f64() >= (*secs).max(0.05))
                .unwrap_or(true);
            if ready {
                bp_state.last_fired.insert(node_id, now);
                follow_pin(0, nodes_by_id, bp_state, out, hops);
            }
        }
        BlueprintNodeKind::ActFleeCursor { speed_mul, jump } => {
            if ctx.env.has_cursor {
                let away = if ctx.env.cursor_dx >= 0.0 { -1.0 } else { 1.0 };
                out.override_walk_dir = Some(away);
                out.walk_speed_mul = out.walk_speed_mul.max(*speed_mul);
                out.switch_state = Some((PetStateKind::Walk, 0.25));
                if *jump && ctx.is_grounded && out.request_jump_vy.is_none() {
                    out.request_jump_vy = Some(-540.0);
                }
            }
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::ActFollowCursor { speed_mul } => {
            if ctx.env.has_cursor && ctx.env.cursor_dx.abs() >= 18.0 {
                let toward = if ctx.env.cursor_dx >= 0.0 { 1.0 } else { -1.0 };
                out.override_walk_dir = Some(toward);
                out.walk_speed_mul = out.walk_speed_mul.max(*speed_mul);
                out.switch_state = Some((PetStateKind::Walk, 0.25));
            }
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::ActPerchWindow => {
            out.request_perch_window = true;
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::ActDropWindow => {
            out.request_drop_window = true;
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::ActSwitchState { state, lock_secs } => {
            out.switch_state = Some((*state, *lock_secs));
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::ActJump { impulse } => {
            if ctx.is_grounded && out.request_jump_vy.is_none() {
                out.request_jump_vy = Some(-impulse.abs().max(250.0));
            }
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::FxShake { amp, freq } => {
            out.extra_dx += (ctx.elapsed_s * *freq).sin() * *amp;
            out.extra_dy += (ctx.elapsed_s * (*freq * 1.37)).cos() * (*amp * 0.75);
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::FxSpring { amp, freq } => {
            out.extra_dy -= (ctx.elapsed_s * *freq).sin().abs() * *amp;
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::FxHoverWave { amp, freq } => {
            out.extra_dy += (ctx.elapsed_s * *freq).sin() * *amp;
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::FxAlphaPulse { amp, freq } => {
            let factor = 1.0 - amp.clamp(0.05, 0.85) * 0.5 * (1.0 + (ctx.elapsed_s * *freq).sin());
            out.extra_alpha_mul = (out.extra_alpha_mul * factor as f32).clamp(0.1, 1.0);
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        BlueprintNodeKind::FxRustExpr { expr_dy } => {
            let ectx = PetEffectContext {
                state: current_state,
                elapsed_s: ctx.elapsed_s,
                state_elapsed_s: ctx.state_elapsed_s,
                vx,
                vy,
                is_grounded: ctx.is_grounded,
            };
            let mut delta = PetVisualDelta::default();
            if let Some(v) = eval_simple_rust_expr(expr_dy, &ectx) {
                delta.offset_y = v.clamp(-120.0, 120.0);
            }
            out.extra_dy += delta.offset_y;
            follow_pin(0, nodes_by_id, bp_state, out, hops);
        }
        _ => {}
    }
}

pub fn evaluate_blueprint_graph(
    graph: &PetBlueprintGraph,
    current_state: PetStateKind,
    clicked_this_tick: bool,
    ctx: &EvalContext<'_>,
    vx: f64,
    vy: f64,
    bp_state: &mut BlueprintRuntimeState,
    out: &mut BehaviorEvalOutput,
) {
    if !graph.enabled || graph.nodes.is_empty() {
        return;
    }

    let nodes_by_id: HashMap<u64, &BlueprintNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
    let now = Instant::now();
    let mut hops = 0usize;

    for node in &graph.nodes {
        let should_fire = match &node.kind {
            BlueprintNodeKind::EventTick => true,
            BlueprintNodeKind::EventClick => clicked_this_tick,
            BlueprintNodeKind::EventWallHit => ctx.hit_wall,
            BlueprintNodeKind::EventStateMatch { state } => *state == current_state,
            _ => false,
        };
        if should_fire {
            step_exec(
                node.id,
                &nodes_by_id,
                &graph.links,
                current_state,
                ctx,
                vx,
                vy,
                now,
                bp_state,
                out,
                &mut hops,
            );
        }
    }
}

/// Blueprint preset 1: Panic Shake + Flee when cursor comes near, plus Window Perch when calm.
pub fn preset_blueprint_reactive_pet() -> PetBlueprintGraph {
    let mut g = PetBlueprintGraph {
        enabled: true,
        nodes: Vec::new(),
        links: Vec::new(),
    };
    let ev_tick = g.add_node([24.0, 70.0], BlueprintNodeKind::EventTick);
    let cond_near = g.add_node([24.0, 210.0], BlueprintNodeKind::CondCursorNear { radius_px: 135.0 });
    let branch_near = g.add_node([230.0, 95.0], BlueprintNodeKind::Branch);
    let fx_shake = g.add_node([430.0, 40.0], BlueprintNodeKind::FxShake { amp: 4.5, freq: 44.0 });
    let act_flee = g.add_node([620.0, 40.0], BlueprintNodeKind::ActFleeCursor { speed_mul: 1.9, jump: false });

    let cond_win = g.add_node([230.0, 250.0], BlueprintNodeKind::CondActiveWindowOpen);
    let branch_win = g.add_node([430.0, 175.0], BlueprintNodeKind::Branch);
    let act_perch = g.add_node([620.0, 175.0], BlueprintNodeKind::ActPerchWindow);

    g.connect(ev_tick, 0, branch_near, 0, false);
    g.connect(cond_near, 0, branch_near, 1, true);
    g.connect(branch_near, 0, fx_shake, 0, false);
    g.connect(fx_shake, 0, act_flee, 0, false);

    g.connect(branch_near, 1, branch_win, 0, false);
    g.connect(cond_win, 0, branch_win, 1, true);
    g.connect(branch_win, 0, act_perch, 0, false);
    g
}

/// Blueprint preset 2: Animation-specific effects (Spring on Walk, Hover wave on Sleep, Jump on Click).
pub fn preset_blueprint_state_fx() -> PetBlueprintGraph {
    let mut g = PetBlueprintGraph {
        enabled: true,
        nodes: Vec::new(),
        links: Vec::new(),
    };
    let ev_walk = g.add_node([24.0, 35.0], BlueprintNodeKind::EventStateMatch { state: PetStateKind::Walk });
    let fx_spring = g.add_node([240.0, 35.0], BlueprintNodeKind::FxSpring { amp: 6.5, freq: 9.0 });

    let ev_sleep = g.add_node([24.0, 145.0], BlueprintNodeKind::EventStateMatch { state: PetStateKind::Sleep });
    let fx_hover = g.add_node([240.0, 145.0], BlueprintNodeKind::FxHoverWave { amp: 4.0, freq: 3.0 });

    let ev_click = g.add_node([24.0, 255.0], BlueprintNodeKind::EventClick);
    let fx_pulse = g.add_node([240.0, 255.0], BlueprintNodeKind::FxAlphaPulse { amp: 0.35, freq: 16.0 });
    let act_jump = g.add_node([445.0, 255.0], BlueprintNodeKind::ActJump { impulse: 660.0 });

    g.connect(ev_walk, 0, fx_spring, 0, false);
    g.connect(ev_sleep, 0, fx_hover, 0, false);
    g.connect(ev_click, 0, fx_pulse, 0, false);
    g.connect(fx_pulse, 0, act_jump, 0, false);
    g
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pet::behavior::PetEnvInput;

    #[test]
    fn blueprint_branch_wire_and_cycle_safety() {
        let mut bp = preset_blueprint_reactive_pet();
        let mut rt_state = BlueprintRuntimeState::default();

        let env_near = PetEnvInput {
            cursor_dx: 40.0,
            cursor_dy: 0.0,
            cursor_dist: 40.0,
            has_cursor: true,
            active_window_available: true,
            on_active_window: false,
        };
        let ctx_near = EvalContext {
            dt: 0.016,
            elapsed_s: 0.1,
            state_elapsed_s: 0.5,
            is_grounded: true,
            hit_wall: false,
            env: &env_near,
            rand_val: 0.5,
        };
        let mut out = BehaviorEvalOutput::new();
        evaluate_blueprint_graph(&bp, PetStateKind::Idle, false, &ctx_near, 0.0, 0.0, &mut rt_state, &mut out);
        assert_eq!(out.override_walk_dir, Some(-1.0));
        assert!(!out.request_perch_window);

        // Far cursor + open window takes Branch False -> Branch Win True -> ActPerchWindow
        let env_far = PetEnvInput {
            cursor_dx: 300.0,
            cursor_dy: 0.0,
            cursor_dist: 300.0,
            has_cursor: true,
            active_window_available: true,
            on_active_window: false,
        };
        let ctx_far = EvalContext { env: &env_far, ..ctx_near };
        let mut out2 = BehaviorEvalOutput::new();
        evaluate_blueprint_graph(&bp, PetStateKind::Idle, false, &ctx_far, 0.0, 0.0, &mut rt_state, &mut out2);
        assert!(out2.request_perch_window);
        assert!(out2.override_walk_dir.is_none());

        // Intentional cycle must terminate cleanly within hop budget
        bp.connect(5, 0, 3, 0, false);
        let mut out3 = BehaviorEvalOutput::new();
        evaluate_blueprint_graph(&bp, PetStateKind::Idle, false, &ctx_near, 0.0, 0.0, &mut rt_state, &mut out3);
    }
}
