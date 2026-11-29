//! Runtime state machine for an active desktop pet overlay.

use std::time::Instant;

use crate::pet::behavior::{
    evaluate_behavior_trees, BehaviorEvalOutput, ClickReaction, EvalContext, PetEnvInput,
};
use crate::pet::blueprint::{evaluate_blueprint_graph, BlueprintRuntimeState};
use crate::pet::pack::PetPack;
use crate::pet::traits::{
    build_effect, PetEffect, PetEffectContext, PetStateKind, PetVisualDelta,
};

pub struct PetRuntime {
    pub pack: PetPack,
    pub state: PetStateKind,
    pub walk_dir: f64,
    pub pending_dir: f64,
    pub unique_enabled: bool,
    pub effects: Vec<Box<dyn PetEffect>>,
    pub started_at: Instant,
    pub state_entered_at: Instant,
    pub state_duration_secs: f64,
    pub cumulative_idle_secs: f64,
    pub behavior_lock_until: Option<Instant>,
    pub last_flee_jump_at: Option<Instant>,
    pub blueprint_state: BlueprintRuntimeState,
    pub pending_click_event: bool,
    pub drag_start_pos: (i32, i32),
    pub fx_dx: i32,
    pub fx_dy: i32,
    pub fx_alpha_mul: f32,
    rng_state: u64,
}

pub struct PetStepResult {
    pub new_state: Option<PetStateKind>,
    pub move_x_delta: f64,
    pub trigger_jump_vy: Option<f64>,
    pub desired_flip_x: Option<bool>,
    pub request_perch_window: bool,
    pub request_drop_window: bool,
}

impl PetRuntime {
    pub fn new(pack: PetPack, unique_enabled: bool) -> Self {
        let effects: Vec<Box<dyn PetEffect>> = pack
            .manifest
            .unique_effects
            .iter()
            .filter_map(build_effect)
            .collect();
        let now = Instant::now();
        let seed = (now.elapsed().as_nanos() as u64) ^ 0x9E37_79B9_7F4A_7C15;
        let mut rt = Self {
            pack,
            state: PetStateKind::Idle,
            walk_dir: 1.0,
            pending_dir: 1.0,
            unique_enabled,
            effects,
            started_at: now,
            state_entered_at: now,
            state_duration_secs: 2.0,
            cumulative_idle_secs: 0.0,
            behavior_lock_until: None,
            last_flee_jump_at: None,
            blueprint_state: BlueprintRuntimeState::default(),
            pending_click_event: false,
            drag_start_pos: (0, 0),
            fx_dx: 0,
            fx_dy: 0,
            fx_alpha_mul: 1.0,
            rng_state: seed.max(1),
        };
        rt.state_duration_secs = rt.rand_range(
            rt.pack.manifest.behavior.idle_min_secs,
            rt.pack.manifest.behavior.idle_max_secs,
        );
        rt
    }

    pub fn needs_active_window_tracking(&self) -> bool {
        self.unique_enabled
            && (self.pack.manifest.events.perch_active_window
                || self
                    .pack
                    .manifest
                    .behavior_trees
                    .iter()
                    .any(|b| b.enabled && b.root.uses_active_window())
                || self
                    .pack
                    .manifest
                    .blueprint
                    .as_ref()
                    .is_some_and(|bp| bp.uses_active_window()))
    }

    fn next_rand_f64(&mut self) -> f64 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng_state = x.max(1);
        ((x >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn rand_range(&mut self, min_v: f64, max_v: f64) -> f64 {
        let lo = min_v.min(max_v).max(0.2);
        let hi = min_v.max(max_v).max(lo);
        lo + (hi - lo) * self.next_rand_f64()
    }

    fn enter_state(&mut self, next: PetStateKind, now: Instant) -> Option<PetStateKind> {
        if self.state == next {
            return None;
        }
        self.state = next;
        self.state_entered_at = now;
        let cfg = &self.pack.manifest.behavior;
        self.state_duration_secs = match next {
            PetStateKind::Idle => self.rand_range(cfg.idle_min_secs, cfg.idle_max_secs),
            PetStateKind::Walk => self.rand_range(cfg.walk_min_secs, cfg.walk_max_secs),
            PetStateKind::Sleep => cfg.sleep_duration_secs.max(1.5),
            PetStateKind::Flip => cfg.flip_duration_secs.max(0.15),
            PetStateKind::Fall | PetStateKind::Jump | PetStateKind::Drag => 0.0,
        };
        if !matches!(next, PetStateKind::Idle) {
            self.cumulative_idle_secs = 0.0;
        }
        Some(next)
    }

    pub fn notify_hit_wall(&mut self, dir_away_from_wall: f64, now: Instant) -> Option<PetStateKind> {
        if self.state == PetStateKind::Walk {
            self.pending_dir = dir_away_from_wall.signum();
            return self.enter_state(PetStateKind::Flip, now);
        }
        None
    }

    pub fn force_state(&mut self, next: PetStateKind, lock_secs: f64, now: Instant) -> Option<PetStateKind> {
        self.behavior_lock_until = Some(now + std::time::Duration::from_secs_f64(lock_secs.max(0.2)));
        if next == PetStateKind::Flip {
            self.pending_dir = -self.walk_dir;
        }
        self.enter_state(next, now)
    }

    /// Handles a short click (no drag) based on the `.opanim` pack's `click_reaction`.
    pub fn on_click_reaction(&mut self, now: Instant) -> (Option<f64>, Option<PetStateKind>) {
        self.pending_click_event = true;
        match self.pack.manifest.events.click_reaction {
            ClickReaction::Jump => {
                let vy = -self.pack.manifest.behavior.jump_impulse.max(300.0);
                self.cumulative_idle_secs = 0.0;
                self.behavior_lock_until = None;
                let st = self.enter_state(PetStateKind::Jump, now);
                (Some(vy), st)
            }
            ClickReaction::Flip => {
                self.pending_dir = -self.walk_dir;
                self.behavior_lock_until = None;
                (None, self.enter_state(PetStateKind::Flip, now))
            }
            ClickReaction::SleepToggle => {
                self.behavior_lock_until = None;
                let next = if self.state == PetStateKind::Sleep {
                    PetStateKind::Idle
                } else {
                    PetStateKind::Sleep
                };
                (None, self.enter_state(next, now))
            }
            ClickReaction::None => (None, None),
        }
    }

    #[allow(dead_code)]
    pub fn on_click_jump(&mut self, now: Instant) -> Option<f64> {
        let (vy, _) = self.on_click_reaction(now);
        vy
    }

    /// Advances the pet state machine, evaluates screen/window behavior trees, and computes unique effects.
    #[allow(clippy::too_many_arguments)]
    pub fn step(
        &mut self,
        dt: f64,
        is_dragging: bool,
        is_grounded: bool,
        vx: f64,
        vy: f64,
        hit_left_wall: bool,
        hit_right_wall: bool,
        env: &PetEnvInput,
    ) -> PetStepResult {
        let now = Instant::now();
        let state_elapsed = now.duration_since(self.state_entered_at).as_secs_f64();
        let elapsed = now.duration_since(self.started_at).as_secs_f64();

        let mut new_state = None;
        let mut move_x_delta = 0.0;
        let mut trigger_jump_vy = None;
        let mut desired_flip_x = None;
        let mut request_perch_window = false;
        let mut request_drop_window = false;
        let mut delta = PetVisualDelta::default();

        // 1. High-level screen & window event reactions + custom Behavior Trees
        let mut speed_mul = 1.0_f64;
        let mut forced_dir: Option<f64> = None;

        if self.unique_enabled && !is_dragging {
            let events = &self.pack.manifest.events;
            if events.perch_active_window {
                request_perch_window = true;
            }
            if events.flee_cursor
                && is_grounded
                && env.has_cursor
                && env.cursor_dist <= events.flee_radius_px
            {
                let away = if env.cursor_dx >= 0.0 { -1.0 } else { 1.0 };
                forced_dir = Some(away);
                speed_mul = speed_mul.max(events.flee_speed_mul.max(1.0));
                if events.flee_jump {
                    let can_jump = self
                        .last_flee_jump_at
                        .map(|t| now.duration_since(t).as_secs_f64() >= 1.2)
                        .unwrap_or(true);
                    if can_jump && !(away < 0.0 && hit_left_wall) && !(away > 0.0 && hit_right_wall) {
                        self.last_flee_jump_at = Some(now);
                        trigger_jump_vy = Some(-self.pack.manifest.behavior.jump_impulse.max(420.0) * 0.78);
                    }
                }
            }

            let has_bp = self
                .pack
                .manifest
                .blueprint
                .as_ref()
                .is_some_and(|bp| bp.enabled && !bp.nodes.is_empty());

            if !self.pack.manifest.behavior_trees.is_empty() || has_bp {
                let rand_val = self.next_rand_f64();
                let clicked_now = std::mem::take(&mut self.pending_click_event);
                let eval_ctx = EvalContext {
                    dt,
                    elapsed_s: elapsed,
                    state_elapsed_s: state_elapsed,
                    is_grounded,
                    hit_wall: hit_left_wall || hit_right_wall,
                    env,
                    rand_val,
                };
                let mut bt = if !self.pack.manifest.behavior_trees.is_empty() {
                    evaluate_behavior_trees(
                        &self.pack.manifest.behavior_trees,
                        self.state,
                        &eval_ctx,
                    )
                } else {
                    BehaviorEvalOutput::new()
                };
                if let Some(ref bp) = self.pack.manifest.blueprint {
                    evaluate_blueprint_graph(
                        bp,
                        self.state,
                        clicked_now,
                        &eval_ctx,
                        vx,
                        vy,
                        &mut self.blueprint_state,
                        &mut bt,
                    );
                }
                if bt.override_walk_dir.is_some() {
                    forced_dir = bt.override_walk_dir;
                }
                speed_mul = speed_mul.max(bt.walk_speed_mul);
                if bt.request_perch_window {
                    request_perch_window = true;
                }
                if bt.request_drop_window {
                    request_drop_window = true;
                }
                if trigger_jump_vy.is_none() && bt.request_jump_vy.is_some() && is_grounded {
                    trigger_jump_vy = bt.request_jump_vy;
                }
                if let Some((req_state, lock_s)) = bt.switch_state {
                    if self.behavior_lock_until.map(|t| now >= t).unwrap_or(true) || req_state != self.state {
                        if let Some(entered) = self.enter_state(req_state, now) {
                            new_state = Some(entered);
                        }
                        self.behavior_lock_until =
                            Some(now + std::time::Duration::from_secs_f64(lock_s.max(0.05)));
                    }
                }
                delta.offset_x += bt.extra_dx;
                delta.offset_y += bt.extra_dy;
                delta.alpha_mul = (delta.alpha_mul * bt.extra_alpha_mul).clamp(0.05, 1.0);
            }
        }

        // 2. Core physics-driven state transitions
        if is_dragging {
            self.behavior_lock_until = None;
            new_state = self.enter_state(PetStateKind::Drag, now).or(new_state);
        } else if !is_grounded || trigger_jump_vy.is_some() {
            if let Some(away_dir) = forced_dir {
                let blocked = (away_dir < 0.0 && hit_left_wall) || (away_dir > 0.0 && hit_right_wall);
                if !blocked {
                    self.walk_dir = away_dir;
                    if self.pack.manifest.behavior.flip_sprite_when_left {
                        desired_flip_x = Some(self.walk_dir < 0.0);
                    }
                    move_x_delta = self.walk_dir * self.pack.manifest.behavior.walk_speed * speed_mul * dt;
                }
            }
            let effective_vy = trigger_jump_vy.unwrap_or(vy);
            let airborne_state = if effective_vy < -25.0 {
                PetStateKind::Jump
            } else {
                PetStateKind::Fall
            };
            new_state = self.enter_state(airborne_state, now).or(new_state);
        } else if let Some(away_dir) = forced_dir {
            // Active flee/follow override: move smoothly away from cursor unless blocked by screen wall
            let blocked = (away_dir < 0.0 && hit_left_wall) || (away_dir > 0.0 && hit_right_wall);
            if !blocked {
                self.walk_dir = away_dir;
                if self.pack.manifest.behavior.flip_sprite_when_left {
                    desired_flip_x = Some(self.walk_dir < 0.0);
                }
                new_state = self.enter_state(PetStateKind::Walk, now).or(new_state);
                move_x_delta = self.walk_dir * self.pack.manifest.behavior.walk_speed * speed_mul * dt;
            } else {
                new_state = self.enter_state(PetStateKind::Idle, now).or(new_state);
            }
        } else {
            let locked = self.behavior_lock_until.map(|t| now < t).unwrap_or(false);
            match self.state {
                PetStateKind::Drag | PetStateKind::Fall | PetStateKind::Jump => {
                    new_state = self.enter_state(PetStateKind::Idle, now).or(new_state);
                }
                PetStateKind::Idle => {
                    if !locked {
                        self.cumulative_idle_secs += dt;
                        if state_elapsed >= self.state_duration_secs {
                            let sleep_thresh = self.pack.manifest.behavior.idle_to_sleep_secs.max(4.0);
                            if self.cumulative_idle_secs >= sleep_thresh && self.next_rand_f64() < 0.65 {
                                new_state = self.enter_state(PetStateKind::Sleep, now).or(new_state);
                            } else {
                                let choose_dir = if self.next_rand_f64() < 0.35 {
                                    -self.walk_dir
                                } else {
                                    self.walk_dir
                                };
                                if (choose_dir - self.walk_dir).abs() > 0.5
                                    && self.pack.states.contains_key(&PetStateKind::Flip)
                                {
                                    self.pending_dir = choose_dir;
                                    new_state = self.enter_state(PetStateKind::Flip, now).or(new_state);
                                } else {
                                    self.walk_dir = choose_dir;
                                    if self.pack.manifest.behavior.flip_sprite_when_left {
                                        desired_flip_x = Some(self.walk_dir < 0.0);
                                    }
                                    new_state = self.enter_state(PetStateKind::Walk, now).or(new_state);
                                }
                            }
                        }
                    }
                }
                PetStateKind::Flip => {
                    if state_elapsed >= self.state_duration_secs {
                        self.walk_dir = self.pending_dir;
                        if self.pack.manifest.behavior.flip_sprite_when_left {
                            desired_flip_x = Some(self.walk_dir < 0.0);
                        }
                        new_state = self.enter_state(PetStateKind::Walk, now).or(new_state);
                    }
                }
                PetStateKind::Walk => {
                    if hit_left_wall && self.walk_dir < 0.0 {
                        new_state = self.notify_hit_wall(1.0, now).or(new_state);
                    } else if hit_right_wall && self.walk_dir > 0.0 {
                        new_state = self.notify_hit_wall(-1.0, now).or(new_state);
                    } else {
                        move_x_delta = self.walk_dir * self.pack.manifest.behavior.walk_speed * speed_mul * dt;
                        let chance = self.pack.manifest.behavior.jump_chance_per_sec * dt;
                        if chance > 0.0 && self.next_rand_f64() < chance {
                            let (vy_j, st_j) = self.on_click_reaction(now);
                            if vy_j.is_some() {
                                trigger_jump_vy = vy_j;
                                new_state = st_j.or(Some(PetStateKind::Jump));
                            }
                        } else if !locked && state_elapsed >= self.state_duration_secs {
                            new_state = self.enter_state(PetStateKind::Idle, now).or(new_state);
                        }
                    }
                }
                PetStateKind::Sleep => {
                    if !locked && state_elapsed >= self.state_duration_secs {
                        self.cumulative_idle_secs = 0.0;
                        new_state = self.enter_state(PetStateKind::Idle, now).or(new_state);
                    }
                }
            }
        }

        // 3. Evaluate unique effects (Rust traits & expressions)
        if self.unique_enabled && !self.effects.is_empty() {
            let ctx = PetEffectContext {
                state: self.state,
                elapsed_s: elapsed,
                state_elapsed_s: state_elapsed,
                vx,
                vy,
                is_grounded,
            };
            for fx in &self.effects {
                if fx.applies_to(self.state) {
                    fx.evaluate(&ctx, &mut delta);
                }
            }
            if delta.request_jump && is_grounded && !is_dragging && trigger_jump_vy.is_none() {
                let (vy_j, st_j) = self.on_click_reaction(now);
                trigger_jump_vy = vy_j;
                new_state = st_j.or(new_state);
            }
        }

        self.fx_dx = delta.offset_x.round() as i32;
        self.fx_dy = delta.offset_y.round() as i32;
        self.fx_alpha_mul = delta.alpha_mul;

        PetStepResult {
            new_state,
            move_x_delta,
            trigger_jump_vy,
            desired_flip_x,
            request_perch_window,
            request_drop_window,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pet::generator::ensure_test_pets_exist;

    #[test]
    fn unique_pet_evaluates_spring_and_state_transitions() {
        let dir = std::env::temp_dir().join(format!("openanima_rt_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = ensure_test_pets_exist(&dir, true).unwrap();
        let pack = PetPack::load_from_opanim(&paths[1]).unwrap();
        assert!(pack.manifest.events.flee_cursor);
        assert!(pack.manifest.events.perch_active_window);
        assert!(!pack.manifest.behavior_trees.is_empty());

        let mut rt = PetRuntime::new(pack, true);
        let idle_env = PetEnvInput::default();

        // Air fall triggers Fall state + shake uniqueness
        let res = rt.step(0.016, false, false, 0.0, 200.0, false, false, &idle_env);
        assert_eq!(res.new_state, Some(PetStateKind::Fall));
        assert_eq!(rt.state, PetStateKind::Fall);
        assert!(res.request_perch_window);

        // Cursor close to the right makes unique pet flee left
        let near_cursor = PetEnvInput {
            cursor_dx: 50.0,
            cursor_dy: 0.0,
            cursor_dist: 50.0,
            has_cursor: true,
            active_window_available: false,
            on_active_window: false,
        };
        let res_flee = rt.step(0.016, false, true, 0.0, 0.0, false, false, &near_cursor);
        assert!(res_flee.move_x_delta < 0.0, "pet should flee left away from cursor at +50px");

        // Drag triggers Drag state
        let res2 = rt.step(0.016, true, false, 0.0, 0.0, false, false, &idle_env);
        assert_eq!(res2.new_state, Some(PetStateKind::Drag));
        assert_eq!(rt.state, PetStateKind::Drag);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
