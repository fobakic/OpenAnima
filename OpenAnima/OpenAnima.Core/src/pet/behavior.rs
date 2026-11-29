//! Window/screen event reactions and composable Behavior Trees for `.opanim` pets.

use serde::{Deserialize, Serialize};

use crate::pet::traits::PetStateKind;

/// What happens when the user clicks the pet (short click without drag).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClickReaction {
    #[default]
    Jump,
    Flip,
    SleepToggle,
    None,
}

impl ClickReaction {
    pub fn label(self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (ClickReaction::Jump, true) => "Прыгнуть",
            (ClickReaction::Jump, false) => "Jump",
            (ClickReaction::Flip, true) => "Развернуться",
            (ClickReaction::Flip, false) => "Flip",
            (ClickReaction::SleepToggle, true) => "Сон / Проснуться",
            (ClickReaction::SleepToggle, false) => "Toggle Sleep",
            (ClickReaction::None, true) => "Ничего",
            (ClickReaction::None, false) => "None",
        }
    }
}

/// High-level screen & window event reactions stored in `.opanim` `manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PetEventsConfig {
    pub flee_cursor: bool,
    pub flee_radius_px: f64,
    pub flee_speed_mul: f64,
    pub flee_jump: bool,
    pub perch_active_window: bool,
    pub click_reaction: ClickReaction,
}

impl Default for PetEventsConfig {
    fn default() -> Self {
        Self {
            flee_cursor: false,
            flee_radius_px: 130.0,
            flee_speed_mul: 1.8,
            flee_jump: false,
            perch_active_window: false,
            click_reaction: ClickReaction::Jump,
        }
    }
}

/// Which animation / state context a behavior tree binds to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BehaviorTarget {
    #[default]
    AnyState,
    Idle,
    Walk,
    Fall,
    Sleep,
    Flip,
    Jump,
    Drag,
}

impl BehaviorTarget {
    pub const ALL: [BehaviorTarget; 8] = [
        BehaviorTarget::AnyState,
        BehaviorTarget::Idle,
        BehaviorTarget::Walk,
        BehaviorTarget::Fall,
        BehaviorTarget::Sleep,
        BehaviorTarget::Flip,
        BehaviorTarget::Jump,
        BehaviorTarget::Drag,
    ];

    pub fn matches(self, state: PetStateKind) -> bool {
        match self {
            BehaviorTarget::AnyState => true,
            BehaviorTarget::Idle => state == PetStateKind::Idle,
            BehaviorTarget::Walk => state == PetStateKind::Walk,
            BehaviorTarget::Fall => state == PetStateKind::Fall,
            BehaviorTarget::Sleep => state == PetStateKind::Sleep,
            BehaviorTarget::Flip => state == PetStateKind::Flip,
            BehaviorTarget::Jump => state == PetStateKind::Jump,
            BehaviorTarget::Drag => state == PetStateKind::Drag,
        }
    }

    pub fn label(self, is_ru: bool) -> &'static str {
        match (self, is_ru) {
            (BehaviorTarget::AnyState, true) => "Любое состояние",
            (BehaviorTarget::AnyState, false) => "Any State",
            (BehaviorTarget::Idle, _) => "IDLE",
            (BehaviorTarget::Walk, _) => "WALK",
            (BehaviorTarget::Fall, _) => "FALL",
            (BehaviorTarget::Sleep, _) => "SLEEP",
            (BehaviorTarget::Flip, _) => "FLIP",
            (BehaviorTarget::Jump, _) => "JUMP",
            (BehaviorTarget::Drag, _) => "DRAG",
        }
    }
}

/// Condition evaluated inside a Behavior Tree branch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BehaviorCondition {
    Always,
    CursorNear {
        #[serde(default = "default_radius")]
        radius_px: f64,
    },
    CursorFar {
        #[serde(default = "default_far_radius")]
        radius_px: f64,
    },
    ActiveWindowAvailable,
    OnActiveWindow,
    IsGrounded,
    InAir,
    HitWall,
    StateElapsedOver {
        #[serde(default = "default_secs")]
        secs: f64,
    },
    RandomChance {
        #[serde(default = "default_chance")]
        per_sec: f64,
    },
}

fn default_radius() -> f64 {
    130.0
}
fn default_far_radius() -> f64 {
    260.0
}
fn default_secs() -> f64 {
    3.0
}
fn default_chance() -> f64 {
    0.25
}

impl BehaviorCondition {
    pub fn short_label(&self, is_ru: bool) -> String {
        match self {
            BehaviorCondition::Always => {
                if is_ru { "Всегда".into() } else { "Always".into() }
            }
            BehaviorCondition::CursorNear { radius_px } => {
                if is_ru {
                    format!("Курсор ближе {:.0}px", radius_px)
                } else {
                    format!("Cursor < {:.0}px", radius_px)
                }
            }
            BehaviorCondition::CursorFar { radius_px } => {
                if is_ru {
                    format!("Курсор дальше {:.0}px", radius_px)
                } else {
                    format!("Cursor > {:.0}px", radius_px)
                }
            }
            BehaviorCondition::ActiveWindowAvailable => {
                if is_ru { "Есть активное окно".into() } else { "Active window open".into() }
            }
            BehaviorCondition::OnActiveWindow => {
                if is_ru { "Сидит на окне".into() } else { "On active window".into() }
            }
            BehaviorCondition::IsGrounded => {
                if is_ru { "На поверхности".into() } else { "Grounded".into() }
            }
            BehaviorCondition::InAir => {
                if is_ru { "В воздухе".into() } else { "Airborne".into() }
            }
            BehaviorCondition::HitWall => {
                if is_ru { "У края экрана".into() } else { "Hit edge".into() }
            }
            BehaviorCondition::StateElapsedOver { secs } => {
                if is_ru {
                    format!("В анимке > {:.1}с", secs)
                } else {
                    format!("Elapsed > {:.1}s", secs)
                }
            }
            BehaviorCondition::RandomChance { per_sec } => {
                if is_ru {
                    format!("Шанс {:.2}/с", per_sec)
                } else {
                    format!("Chance {:.2}/s", per_sec)
                }
            }
        }
    }
}

/// Leaf action executed when a Behavior Tree branch succeeds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BehaviorAction {
    FleeCursor {
        #[serde(default = "default_speed_mul")]
        speed_mul: f64,
        #[serde(default)]
        jump: bool,
    },
    FollowCursor {
        #[serde(default = "default_follow_mul")]
        speed_mul: f64,
    },
    PerchActiveWindow,
    DropFromWindow,
    SwitchState {
        state: PetStateKind,
        #[serde(default = "default_lock_secs")]
        lock_secs: f64,
    },
    Jump {
        #[serde(default = "default_jump")]
        impulse: f64,
    },
    TempEffect {
        kind: String,
        #[serde(default = "default_fx_amp")]
        amp: f64,
        #[serde(default = "default_fx_freq")]
        freq: f64,
    },
}

fn default_speed_mul() -> f64 {
    1.9
}
fn default_follow_mul() -> f64 {
    1.1
}
fn default_lock_secs() -> f64 {
    1.5
}
fn default_jump() -> f64 {
    640.0
}
fn default_fx_amp() -> f64 {
    5.0
}
fn default_fx_freq() -> f64 {
    32.0
}

impl BehaviorAction {
    pub fn short_label(&self, is_ru: bool) -> String {
        match self {
            BehaviorAction::FleeCursor { speed_mul, jump } => {
                if is_ru {
                    format!("Убегать x{:.1}{}", speed_mul, if *jump { " +прыг" } else { "" })
                } else {
                    format!("Flee x{:.1}{}", speed_mul, if *jump { " +jump" } else { "" })
                }
            }
            BehaviorAction::FollowCursor { speed_mul } => {
                if is_ru {
                    format!("Идти к курсору x{:.1}", speed_mul)
                } else {
                    format!("Follow cursor x{:.1}", speed_mul)
                }
            }
            BehaviorAction::PerchActiveWindow => {
                if is_ru { "Запрыгнуть/сидеть на окне".into() } else { "Perch active window".into() }
            }
            BehaviorAction::DropFromWindow => {
                if is_ru { "Спрыгнуть с окна".into() } else { "Drop from window".into() }
            }
            BehaviorAction::SwitchState { state, lock_secs } => {
                if is_ru {
                    format!("Анимация {} ({:.1}с)", state.display_upper(), lock_secs)
                } else {
                    format!("State {} ({:.1}s)", state.display_upper(), lock_secs)
                }
            }
            BehaviorAction::Jump { impulse } => {
                if is_ru {
                    format!("Прыжок ({:.0})", impulse)
                } else {
                    format!("Jump ({:.0})", impulse)
                }
            }
            BehaviorAction::TempEffect { kind, amp, .. } => {
                format!("FX {} ({:.1})", kind, amp)
            }
        }
    }
}

/// Composable Behavior Tree node stored inside `.opanim`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum BehaviorNode {
    Selector {
        label: String,
        #[serde(default)]
        children: Vec<BehaviorNode>,
    },
    Sequence {
        label: String,
        #[serde(default)]
        children: Vec<BehaviorNode>,
    },
    Condition {
        condition: BehaviorCondition,
        child: Box<BehaviorNode>,
    },
    Action {
        action: BehaviorAction,
    },
}

impl BehaviorNode {
    pub fn uses_active_window(&self) -> bool {
        match self {
            BehaviorNode::Selector { children, .. } | BehaviorNode::Sequence { children, .. } => {
                children.iter().any(|c| c.uses_active_window())
            }
            BehaviorNode::Condition { condition, child } => {
                matches!(
                    condition,
                    BehaviorCondition::ActiveWindowAvailable | BehaviorCondition::OnActiveWindow
                ) || child.uses_active_window()
            }
            BehaviorNode::Action { action } => {
                matches!(
                    action,
                    BehaviorAction::PerchActiveWindow | BehaviorAction::DropFromWindow
                )
            }
        }
    }
}

/// A Behavior Tree bound to a specific animation state or any state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorBinding {
    pub name: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub target: BehaviorTarget,
    pub root: BehaviorNode,
}

fn default_enabled() -> bool {
    true
}

/// Frame-local environment inputs passed from Win32 overlay loop to `PetRuntime`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PetEnvInput {
    pub cursor_dx: f64,
    #[allow(dead_code)]
    pub cursor_dy: f64,
    pub cursor_dist: f64,
    pub has_cursor: bool,
    pub active_window_available: bool,
    pub on_active_window: bool,
}

/// Accumulated commands emitted by evaluating active Behavior Trees this frame.
#[derive(Debug, Clone, Default)]
pub struct BehaviorEvalOutput {
    pub override_walk_dir: Option<f64>,
    pub walk_speed_mul: f64,
    pub request_jump_vy: Option<f64>,
    pub request_perch_window: bool,
    pub request_drop_window: bool,
    pub switch_state: Option<(PetStateKind, f64)>,
    pub extra_dx: f64,
    pub extra_dy: f64,
    pub extra_alpha_mul: f32,
}

impl BehaviorEvalOutput {
    pub fn new() -> Self {
        Self {
            override_walk_dir: None,
            walk_speed_mul: 1.0,
            request_jump_vy: None,
            request_perch_window: false,
            request_drop_window: false,
            switch_state: None,
            extra_dx: 0.0,
            extra_dy: 0.0,
            extra_alpha_mul: 1.0,
        }
    }
}

pub struct EvalContext<'a> {
    pub dt: f64,
    pub elapsed_s: f64,
    pub state_elapsed_s: f64,
    pub is_grounded: bool,
    pub hit_wall: bool,
    pub env: &'a PetEnvInput,
    pub rand_val: f64,
}

fn eval_condition(cond: &BehaviorCondition, ctx: &EvalContext<'_>) -> bool {
    match cond {
        BehaviorCondition::Always => true,
        BehaviorCondition::CursorNear { radius_px } => {
            ctx.env.has_cursor && ctx.env.cursor_dist <= *radius_px
        }
        BehaviorCondition::CursorFar { radius_px } => {
            !ctx.env.has_cursor || ctx.env.cursor_dist >= *radius_px
        }
        BehaviorCondition::ActiveWindowAvailable => ctx.env.active_window_available,
        BehaviorCondition::OnActiveWindow => ctx.env.on_active_window,
        BehaviorCondition::IsGrounded => ctx.is_grounded,
        BehaviorCondition::InAir => !ctx.is_grounded,
        BehaviorCondition::HitWall => ctx.hit_wall,
        BehaviorCondition::StateElapsedOver { secs } => ctx.state_elapsed_s >= *secs,
        BehaviorCondition::RandomChance { per_sec } => ctx.rand_val < (*per_sec * ctx.dt),
    }
}

fn eval_node(node: &BehaviorNode, ctx: &EvalContext<'_>, out: &mut BehaviorEvalOutput) -> bool {
    match node {
        BehaviorNode::Selector { children, .. } => {
            for child in children {
                if eval_node(child, ctx, out) {
                    return true;
                }
            }
            false
        }
        BehaviorNode::Sequence { children, .. } => {
            if children.is_empty() {
                return false;
            }
            for child in children {
                if !eval_node(child, ctx, out) {
                    return false;
                }
            }
            true
        }
        BehaviorNode::Condition { condition, child } => {
            if eval_condition(condition, ctx) {
                eval_node(child, ctx, out)
            } else {
                false
            }
        }
        BehaviorNode::Action { action } => {
            match action {
                BehaviorAction::FleeCursor { speed_mul, jump } => {
                    if !ctx.env.has_cursor {
                        return false;
                    }
                    // cursor_dx = cursor_x - pet_center_x; run opposite side
                    let away = if ctx.env.cursor_dx >= 0.0 { -1.0 } else { 1.0 };
                    out.override_walk_dir = Some(away);
                    out.walk_speed_mul = out.walk_speed_mul.max(*speed_mul);
                    out.switch_state = Some((PetStateKind::Walk, 0.25));
                    if *jump && ctx.is_grounded && out.request_jump_vy.is_none() {
                        out.request_jump_vy = Some(-540.0);
                    }
                    true
                }
                BehaviorAction::FollowCursor { speed_mul } => {
                    if !ctx.env.has_cursor || ctx.env.cursor_dx.abs() < 18.0 {
                        return false;
                    }
                    let toward = if ctx.env.cursor_dx >= 0.0 { 1.0 } else { -1.0 };
                    out.override_walk_dir = Some(toward);
                    out.walk_speed_mul = out.walk_speed_mul.max(*speed_mul);
                    out.switch_state = Some((PetStateKind::Walk, 0.25));
                    true
                }
                BehaviorAction::PerchActiveWindow => {
                    out.request_perch_window = true;
                    true
                }
                BehaviorAction::DropFromWindow => {
                    out.request_drop_window = true;
                    true
                }
                BehaviorAction::SwitchState { state, lock_secs } => {
                    out.switch_state = Some((*state, *lock_secs));
                    true
                }
                BehaviorAction::Jump { impulse } => {
                    if ctx.is_grounded {
                        out.request_jump_vy = Some(-impulse.abs().max(250.0));
                        true
                    } else {
                        false
                    }
                }
                BehaviorAction::TempEffect { kind, amp, freq } => {
                    match kind.trim().to_ascii_lowercase().as_str() {
                        "shake" => {
                            let s1 = (ctx.elapsed_s * *freq).sin();
                            let s2 = (ctx.elapsed_s * (*freq * 1.37)).cos();
                            out.extra_dx += s1 * *amp;
                            out.extra_dy += s2 * (*amp * 0.75);
                        }
                        "continuous_spring" | "spring" => {
                            let wave = (ctx.elapsed_s * *freq).sin().abs();
                            out.extra_dy -= wave * *amp;
                        }
                        "hover_wave" | "hover" => {
                            out.extra_dy += (ctx.elapsed_s * *freq).sin() * *amp;
                        }
                        "alpha_pulse" | "pulse" => {
                            let factor = 1.0 - amp.clamp(0.05, 0.85) * 0.5 * (1.0 + (ctx.elapsed_s * *freq).sin());
                            out.extra_alpha_mul = (out.extra_alpha_mul * factor as f32).clamp(0.1, 1.0);
                        }
                        _ => {}
                    }
                    true
                }
            }
        }
    }
}

pub fn evaluate_behavior_trees(
    bindings: &[BehaviorBinding],
    current_state: PetStateKind,
    ctx: &EvalContext<'_>,
) -> BehaviorEvalOutput {
    let mut out = BehaviorEvalOutput::new();
    for b in bindings {
        if b.enabled && b.target.matches(current_state) {
            let _ = eval_node(&b.root, ctx, &mut out);
        }
    }
    out
}

/// Ready-to-use behavior tree preset for "Scared by cursor -> Shake + Flee".
pub fn preset_flee_cursor_tree() -> BehaviorBinding {
    BehaviorBinding {
        name: "Flee Cursor Tree".into(),
        enabled: true,
        target: BehaviorTarget::AnyState,
        root: BehaviorNode::Condition {
            condition: BehaviorCondition::CursorNear { radius_px: 135.0 },
            child: Box::new(BehaviorNode::Sequence {
                label: "Panic & Flee".into(),
                children: vec![
                    BehaviorNode::Action {
                        action: BehaviorAction::TempEffect {
                            kind: "shake".into(),
                            amp: 4.5,
                            freq: 44.0,
                        },
                    },
                    BehaviorNode::Action {
                        action: BehaviorAction::FleeCursor {
                            speed_mul: 2.0,
                            jump: false,
                        },
                    },
                ],
            }),
        },
    }
}

/// Ready-to-use behavior tree preset for "Perch on active window -> Sleep if idle long".
pub fn preset_window_perch_tree() -> BehaviorBinding {
    BehaviorBinding {
        name: "Active Window Perch".into(),
        enabled: true,
        target: BehaviorTarget::AnyState,
        root: BehaviorNode::Condition {
            condition: BehaviorCondition::ActiveWindowAvailable,
            child: Box::new(BehaviorNode::Selector {
                label: "Window Logic".into(),
                children: vec![
                    BehaviorNode::Condition {
                        condition: BehaviorCondition::OnActiveWindow,
                        child: Box::new(BehaviorNode::Condition {
                            condition: BehaviorCondition::StateElapsedOver { secs: 7.0 },
                            child: Box::new(BehaviorNode::Action {
                                action: BehaviorAction::SwitchState {
                                    state: PetStateKind::Sleep,
                                    lock_secs: 3.5,
                                },
                            }),
                        }),
                    },
                    BehaviorNode::Action {
                        action: BehaviorAction::PerchActiveWindow,
                    },
                ],
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn behavior_tree_selector_sequence_and_target_matching() {
        let perch_tree = preset_window_perch_tree();
        let trees = vec![perch_tree, preset_flee_cursor_tree()];

        let env_win = PetEnvInput {
            cursor_dx: 300.0,
            cursor_dy: 0.0,
            cursor_dist: 300.0,
            has_cursor: true,
            active_window_available: true,
            on_active_window: false,
        };
        let ctx_win = EvalContext {
            dt: 0.016,
            elapsed_s: 1.0,
            state_elapsed_s: 1.0,
            is_grounded: true,
            hit_wall: false,
            env: &env_win,
            rand_val: 0.5,
        };
        let out_win = evaluate_behavior_trees(&trees, PetStateKind::Idle, &ctx_win);
        assert!(out_win.request_perch_window);
        assert!(out_win.override_walk_dir.is_none());

        let env_perched_sleep = PetEnvInput {
            on_active_window: true,
            ..env_win
        };
        let ctx_sleep = EvalContext {
            state_elapsed_s: 8.0,
            env: &env_perched_sleep,
            ..ctx_win
        };
        let out_sleep = evaluate_behavior_trees(&trees, PetStateKind::Idle, &ctx_sleep);
        assert_eq!(out_sleep.switch_state, Some((PetStateKind::Sleep, 3.5)));

        // Cursor within 135px triggers Panic & Flee Sequence (walk opposite direction)
        let env_scared = PetEnvInput {
            cursor_dx: -40.0,
            cursor_dy: 10.0,
            cursor_dist: 41.2,
            has_cursor: true,
            active_window_available: false,
            on_active_window: false,
        };
        let ctx_scared = EvalContext {
            elapsed_s: 0.04,
            env: &env_scared,
            ..ctx_win
        };
        let out_scared = evaluate_behavior_trees(&trees, PetStateKind::Walk, &ctx_scared);
        assert_eq!(out_scared.override_walk_dir, Some(1.0));
        assert!(out_scared.walk_speed_mul >= 2.0);
    }
}
