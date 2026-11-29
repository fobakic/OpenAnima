//! Visual `.opanim` Pet Packer & Behavior Algorithm Tree Builder UI modal.

use std::collections::HashMap;
use std::path::PathBuf;

use egui::{pos2, vec2, Color32, Rect};

use crate::pet::behavior::{
    preset_flee_cursor_tree, preset_window_perch_tree, BehaviorAction, BehaviorBinding,
    BehaviorCondition, BehaviorNode, BehaviorTarget, ClickReaction, PetEventsConfig,
};
use crate::pet::blueprint::{preset_blueprint_reactive_pet, PetBlueprintGraph};
use crate::pet::{
    PetBehaviorConfig, PetDefaultsConfig, PetManifest, PetPack, PetStateEntry, PetStateKind,
    UniqueEffectSpec,
};

use super::blueprint_graph::{render_blueprint_editor, BlueprintEditorState};
use super::icons::{ICON_CLOSE, ICON_DELETE, ICON_EXTERNAL_LINK, ICON_FOLDER, ICON_PLUS, ICON_SPARKLE};
use super::theme::{draw_pixel_bevel, snap_rect, PixelPalette};
use super::widgets::{pixel_badge, pixel_button, pixel_checkbox, pixel_slider, pixel_tab_button};
use super::PixelApp;

const GITHUB_REPO_URL: &str = "https://github.com/fobakic/OpenAnima";

#[derive(Clone)]
pub struct PackerStateSlot {
    pub state: PetStateKind,
    pub path: Option<PathBuf>,
    pub fps: i32,
}

#[derive(Clone)]
pub struct PackerEffectToggle {
    pub kind: &'static str,
    pub label_en: &'static str,
    pub label_ru: &'static str,
    pub enabled: bool,
    pub target: BehaviorTarget,
    pub amp: f64,
    pub freq: f64,
    pub expr_dy: String,
}

pub struct PetPackerModalState {
    pub is_open: bool,
    pub active_subtab: usize,
    pub pet_id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub scale_pct: f64,
    pub alpha_pct: f64,
    pub walk_speed: f64,
    pub smooth: bool,
    pub bouncy: bool,
    pub flip_sprite_when_left: bool,
    pub slots: Vec<PackerStateSlot>,
    pub events: PetEventsConfig,
    pub effects: Vec<PackerEffectToggle>,
    pub trees: Vec<BehaviorBinding>,
    pub blueprint: PetBlueprintGraph,
    pub bp_editor: BlueprintEditorState,
    pub last_exported_path: Option<PathBuf>,
    pub status_msg: String,
    pub status_is_err: bool,
}

impl Default for PetPackerModalState {
    fn default() -> Self {
        let slots = PetStateKind::ALL
            .iter()
            .copied()
            .map(|state| PackerStateSlot {
                state,
                path: None,
                fps: 12,
            })
            .collect();

        let effects = vec![
            PackerEffectToggle {
                kind: "continuous_spring",
                label_en: "Continuous Spring",
                label_ru: "Постоянная пружина (Spring)",
                enabled: false,
                target: BehaviorTarget::AnyState,
                amp: 6.0,
                freq: 7.5,
                expr_dy: String::new(),
            },
            PackerEffectToggle {
                kind: "shake",
                label_en: "Shake / Tremble",
                label_ru: "Дрожание / Шейк (Shake)",
                enabled: false,
                target: BehaviorTarget::Drag,
                amp: 4.5,
                freq: 44.0,
                expr_dy: String::new(),
            },
            PackerEffectToggle {
                kind: "hover_wave",
                label_en: "Hover Wave",
                label_ru: "Волна парения (Hover)",
                enabled: false,
                target: BehaviorTarget::AnyState,
                amp: 5.0,
                freq: 3.5,
                expr_dy: String::new(),
            },
            PackerEffectToggle {
                kind: "alpha_pulse",
                label_en: "Alpha Pulse",
                label_ru: "Пульсация прозрачности",
                enabled: false,
                target: BehaviorTarget::Flip,
                amp: 0.30,
                freq: 14.0,
                expr_dy: String::new(),
            },
            PackerEffectToggle {
                kind: "impulse_hop",
                label_en: "Periodic Hop",
                label_ru: "Периодический подскок",
                enabled: false,
                target: BehaviorTarget::Walk,
                amp: 0.0,
                freq: 4.0,
                expr_dy: String::new(),
            },
            PackerEffectToggle {
                kind: "rust_expr",
                label_en: "Custom Math Formula (dy)",
                label_ru: "Своя формула движения (dy)",
                enabled: false,
                target: BehaviorTarget::Sleep,
                amp: 4.0,
                freq: 3.0,
                expr_dy: "sin(st * 3.0) * 4.0".into(),
            },
        ];

        Self {
            is_open: false,
            active_subtab: 0,
            pet_id: "my_custom_pet".into(),
            name: "My Custom Pet".into(),
            author: "".into(),
            version: "1.0.0".into(),
            description: String::new(),
            scale_pct: 18.0,
            alpha_pct: 100.0,
            walk_speed: 96.0,
            smooth: false,
            bouncy: true,
            flip_sprite_when_left: true,
            slots,
            events: PetEventsConfig::default(),
            effects,
            trees: vec![preset_flee_cursor_tree()],
            blueprint: preset_blueprint_reactive_pet(),
            bp_editor: BlueprintEditorState::default(),
            last_exported_path: None,
            status_msg: String::new(),
            status_is_err: false,
        }
    }
}

impl PetPackerModalState {
    pub fn assigned_count(&self) -> usize {
        self.slots.iter().filter(|s| s.path.is_some()).count()
    }

    pub fn export_opanim(&mut self, output_path: &PathBuf, is_ru: bool) -> Result<(), String> {
        let mut states_map: HashMap<String, PetStateEntry> = HashMap::new();
        let mut embedded: Vec<(String, Vec<u8>)> = Vec::new();
        let mut dedup_files: HashMap<PathBuf, String> = HashMap::new();
        let mut icon_member: Option<String> = None;

        for slot in &self.slots {
            let Some(ref src) = slot.path else {
                continue;
            };
            let rel_path = if let Some(existing) = dedup_files.get(src) {
                existing.clone()
            } else {
                let ext = src
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase())
                    .unwrap_or_else(|| "png".into());
                let bytes = std::fs::read(src)
                    .map_err(|e| format!("read {}: {e}", src.display()))?;
                let member = format!("anims/{}.{}", slot.state.as_str(), ext);
                dedup_files.insert(src.clone(), member.clone());
                embedded.push((member.clone(), bytes));
                member
            };

            if slot.state == PetStateKind::Idle || icon_member.is_none() {
                icon_member = Some(rel_path.clone());
            }
            states_map.insert(
                slot.state.as_str().to_string(),
                PetStateEntry {
                    file: rel_path,
                    fps: Some(slot.fps.clamp(1, 60)),
                },
            );
        }

        if states_map.is_empty() {
            return Err(if is_ru {
                "Выберите хотя бы 1 анимацию (рекомендуется 3–7 файлов).".into()
            } else {
                "Pick at least 1 animation file (3-7 recommended).".into()
            });
        }

        let clean_id: String = self
            .pet_id
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .collect();
        let pet_id = if clean_id.is_empty() {
            "custom_pet".to_string()
        } else {
            clean_id
        };

        let unique_effects: Vec<UniqueEffectSpec> = self
            .effects
            .iter()
            .filter(|fx| fx.enabled)
            .map(|fx| {
                let when = match fx.target {
                    BehaviorTarget::AnyState => "always".to_string(),
                    other => format!("state:{}", other.label(false).to_ascii_lowercase()),
                };
                UniqueEffectSpec {
                    kind: fx.kind.to_string(),
                    when,
                    label: fx.label_en.to_string(),
                    amp: fx.amp,
                    amp_x: fx.amp,
                    amp_y: (fx.amp * 0.8).max(1.0),
                    freq: fx.freq,
                    interval_secs: fx.freq.max(1.0),
                    expr_dx: None,
                    expr_dy: if fx.kind == "rust_expr" && !fx.expr_dy.trim().is_empty() {
                        Some(fx.expr_dy.trim().to_string())
                    } else {
                        None
                    },
                    expr_alpha: None,
                }
            })
            .collect();

        let manifest = PetManifest {
            format: "opanim-v1".into(),
            id: pet_id,
            name: if self.name.trim().is_empty() {
                "Custom Pet".into()
            } else {
                self.name.trim().to_string()
            },
            author: if self.author.trim().is_empty() {
                "Community".into()
            } else {
                self.author.trim().to_string()
            },
            description: self.description.trim().to_string(),
            version: if self.version.trim().is_empty() {
                "1.0.0".into()
            } else {
                self.version.trim().to_string()
            },
            icon: icon_member,
            defaults: PetDefaultsConfig {
                scale: (self.scale_pct / 100.0).clamp(0.05, 1.0),
                alpha: (self.alpha_pct / 100.0).clamp(0.1, 1.0),
                smooth: self.smooth,
                physics: true,
                bouncy: self.bouncy,
                ..Default::default()
            },
            behavior: PetBehaviorConfig {
                walk_speed: self.walk_speed.clamp(20.0, 400.0),
                flip_sprite_when_left: self.flip_sprite_when_left,
                ..Default::default()
            },
            events: self.events.clone(),
            behavior_trees: self.trees.clone(),
            blueprint: if self.blueprint.enabled && !self.blueprint.nodes.is_empty() {
                Some(self.blueprint.clone())
            } else {
                None
            },
            states: states_map,
            unique_effects,
            custom_rust_code: None,
        };

        PetPack::write_opanim(output_path, &manifest, &embedded)
    }
}

fn target_to_state(target: BehaviorTarget) -> Option<PetStateKind> {
    match target {
        BehaviorTarget::AnyState => None,
        BehaviorTarget::Idle => Some(PetStateKind::Idle),
        BehaviorTarget::Walk => Some(PetStateKind::Walk),
        BehaviorTarget::Fall => Some(PetStateKind::Fall),
        BehaviorTarget::Sleep => Some(PetStateKind::Sleep),
        BehaviorTarget::Flip => Some(PetStateKind::Flip),
        BehaviorTarget::Jump => Some(PetStateKind::Jump),
        BehaviorTarget::Drag => Some(PetStateKind::Drag),
    }
}

fn condition_kind_idx(c: &BehaviorCondition) -> usize {
    match c {
        BehaviorCondition::Always => 0,
        BehaviorCondition::CursorNear { .. } => 1,
        BehaviorCondition::CursorFar { .. } => 2,
        BehaviorCondition::ActiveWindowAvailable => 3,
        BehaviorCondition::OnActiveWindow => 4,
        BehaviorCondition::IsGrounded => 5,
        BehaviorCondition::InAir => 6,
        BehaviorCondition::HitWall => 7,
        BehaviorCondition::StateElapsedOver { .. } => 8,
        BehaviorCondition::RandomChance { .. } => 9,
    }
}

fn condition_from_idx(idx: usize) -> BehaviorCondition {
    match idx {
        0 => BehaviorCondition::Always,
        1 => BehaviorCondition::CursorNear { radius_px: 135.0 },
        2 => BehaviorCondition::CursorFar { radius_px: 260.0 },
        3 => BehaviorCondition::ActiveWindowAvailable,
        4 => BehaviorCondition::OnActiveWindow,
        5 => BehaviorCondition::IsGrounded,
        6 => BehaviorCondition::InAir,
        7 => BehaviorCondition::HitWall,
        8 => BehaviorCondition::StateElapsedOver { secs: 3.0 },
        _ => BehaviorCondition::RandomChance { per_sec: 0.25 },
    }
}

fn action_kind_idx(a: &BehaviorAction) -> usize {
    match a {
        BehaviorAction::FleeCursor { .. } => 0,
        BehaviorAction::FollowCursor { .. } => 1,
        BehaviorAction::PerchActiveWindow => 2,
        BehaviorAction::DropFromWindow => 3,
        BehaviorAction::SwitchState { .. } => 4,
        BehaviorAction::Jump { .. } => 5,
        BehaviorAction::TempEffect { .. } => 6,
    }
}

fn action_from_idx(idx: usize) -> BehaviorAction {
    match idx {
        0 => BehaviorAction::FleeCursor { speed_mul: 1.9, jump: false },
        1 => BehaviorAction::FollowCursor { speed_mul: 1.2 },
        2 => BehaviorAction::PerchActiveWindow,
        3 => BehaviorAction::DropFromWindow,
        4 => BehaviorAction::SwitchState { state: PetStateKind::Sleep, lock_secs: 2.5 },
        5 => BehaviorAction::Jump { impulse: 640.0 },
        _ => BehaviorAction::TempEffect { kind: "shake".into(), amp: 4.5, freq: 40.0 },
    }
}

fn render_node_editor(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    node: &mut BehaviorNode,
    depth: usize,
    id_salt: &str,
    is_ru: bool,
    allow_delete: bool,
) -> bool {
    let mut delete_self = false;
    let indent = (depth as f32) * 14.0;

    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.vertical(|ui| {
            match node {
                BehaviorNode::Selector { label, children } => {
                    ui.horizontal_wrapped(|ui| {
                        pixel_badge(ui, palette, "SELECTOR (OR)", palette.accent);
                        ui.add(egui::TextEdit::singleline(label).desired_width(115.0));
                        let add_if = if is_ru { "+ IF" } else { "+ IF" };
                        if pixel_button(ui, palette, None, Some(add_if), vec2(44.0, 20.0)).clicked() {
                            children.push(BehaviorNode::Condition {
                                condition: BehaviorCondition::CursorNear { radius_px: 130.0 },
                                child: Box::new(BehaviorNode::Action {
                                    action: BehaviorAction::FleeCursor { speed_mul: 1.9, jump: false },
                                }),
                            });
                        }
                        if pixel_button(ui, palette, None, Some("+ DO"), vec2(46.0, 20.0)).clicked() {
                            children.push(BehaviorNode::Action {
                                action: BehaviorAction::Jump { impulse: 620.0 },
                            });
                        }
                        if pixel_button(ui, palette, None, Some("+ SEQ"), vec2(52.0, 20.0)).clicked() {
                            children.push(BehaviorNode::Sequence {
                                label: "Step".into(),
                                children: vec![BehaviorNode::Action {
                                    action: BehaviorAction::PerchActiveWindow,
                                }],
                            });
                        }
                        if allow_delete && pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                            delete_self = true;
                        }
                    });
                    let mut rm_idx: Option<usize> = None;
                    for (ci, child) in children.iter_mut().enumerate() {
                        let c_salt = format!("{id_salt}_sel_{ci}");
                        if render_node_editor(ui, palette, child, depth + 1, &c_salt, is_ru, true) {
                            rm_idx = Some(ci);
                        }
                    }
                    if let Some(i) = rm_idx {
                        children.remove(i);
                    }
                }
                BehaviorNode::Sequence { label, children } => {
                    ui.horizontal_wrapped(|ui| {
                        pixel_badge(ui, palette, "SEQUENCE (AND)", palette.text_primary);
                        ui.add(egui::TextEdit::singleline(label).desired_width(115.0));
                        if pixel_button(ui, palette, None, Some("+ IF"), vec2(44.0, 20.0)).clicked() {
                            children.push(BehaviorNode::Condition {
                                condition: BehaviorCondition::ActiveWindowAvailable,
                                child: Box::new(BehaviorNode::Action {
                                    action: BehaviorAction::PerchActiveWindow,
                                }),
                            });
                        }
                        if pixel_button(ui, palette, None, Some("+ DO"), vec2(46.0, 20.0)).clicked() {
                            children.push(BehaviorNode::Action {
                                action: BehaviorAction::TempEffect {
                                    kind: "shake".into(),
                                    amp: 4.0,
                                    freq: 38.0,
                                },
                            });
                        }
                        if allow_delete && pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                            delete_self = true;
                        }
                    });
                    let mut rm_idx: Option<usize> = None;
                    for (ci, child) in children.iter_mut().enumerate() {
                        let c_salt = format!("{id_salt}_seq_{ci}");
                        if render_node_editor(ui, palette, child, depth + 1, &c_salt, is_ru, true) {
                            rm_idx = Some(ci);
                        }
                    }
                    if let Some(i) = rm_idx {
                        children.remove(i);
                    }
                }
                BehaviorNode::Condition { condition, child } => {
                    ui.horizontal_wrapped(|ui| {
                        pixel_badge(ui, palette, "IF", palette.accent);
                        let cur_idx = condition_kind_idx(condition);
                        let cond_names_ru = [
                            "Всегда",
                            "Курсор ближе px",
                            "Курсор дальше px",
                            "Есть активное окно",
                            "Сидит на активном окне",
                            "На поверхности",
                            "В воздухе",
                            "У края экрана",
                            "Дольше N сек в анимке",
                            "Случайный шанс (/сек)",
                        ];
                        let cond_names_en = [
                            "Always",
                            "Cursor within px",
                            "Cursor beyond px",
                            "Active window open",
                            "On active window",
                            "Grounded",
                            "Airborne",
                            "Hit edge",
                            "Elapsed > secs",
                            "Random chance (/s)",
                        ];
                        let names = if is_ru { &cond_names_ru } else { &cond_names_en };
                        egui::ComboBox::from_id_salt(format!("{id_salt}_cond"))
                            .selected_text(names[cur_idx])
                            .width(155.0)
                            .show_ui(ui, |ui| {
                                for (idx, name) in names.iter().enumerate() {
                                    if ui.selectable_label(cur_idx == idx, *name).clicked() && idx != cur_idx {
                                        *condition = condition_from_idx(idx);
                                    }
                                }
                            });

                        match condition {
                            BehaviorCondition::CursorNear { radius_px }
                            | BehaviorCondition::CursorFar { radius_px } => {
                                ui.add(egui::DragValue::new(radius_px).range(30.0..=500.0).speed(2.0).suffix(" px"));
                            }
                            BehaviorCondition::StateElapsedOver { secs } => {
                                ui.add(egui::DragValue::new(secs).range(0.5..=60.0).speed(0.2).suffix(" s"));
                            }
                            BehaviorCondition::RandomChance { per_sec } => {
                                ui.add(egui::DragValue::new(per_sec).range(0.02..=2.0).speed(0.02).suffix("/s"));
                            }
                            _ => {}
                        }
                        if allow_delete && pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                            delete_self = true;
                        }
                    });
                    let child_salt = format!("{id_salt}_then");
                    let _ = render_node_editor(ui, palette, child, depth + 1, &child_salt, is_ru, false);
                }
                BehaviorNode::Action { action } => {
                    ui.horizontal_wrapped(|ui| {
                        pixel_badge(ui, palette, "DO", palette.text_secondary);
                        let cur_idx = action_kind_idx(action);
                        let act_names_ru = [
                            "Убегать от курсора",
                            "Идти к курсору",
                            "Сесть на активное окно",
                            "Спрыгнуть с окна",
                            "Включить анимацию",
                            "Прыгнуть",
                            "Включить эффект (FX)",
                        ];
                        let act_names_en = [
                            "Flee cursor",
                            "Follow cursor",
                            "Perch active window",
                            "Drop from window",
                            "Switch animation",
                            "Jump impulse",
                            "Boost unique FX",
                        ];
                        let names = if is_ru { &act_names_ru } else { &act_names_en };
                        egui::ComboBox::from_id_salt(format!("{id_salt}_act"))
                            .selected_text(names[cur_idx])
                            .width(155.0)
                            .show_ui(ui, |ui| {
                                for (idx, name) in names.iter().enumerate() {
                                    if ui.selectable_label(cur_idx == idx, *name).clicked() && idx != cur_idx {
                                        *action = action_from_idx(idx);
                                    }
                                }
                            });

                        match action {
                            BehaviorAction::FleeCursor { speed_mul, jump } => {
                                ui.add(egui::DragValue::new(speed_mul).range(1.0..=4.0).speed(0.1).prefix("x"));
                                let _ = pixel_checkbox(ui, palette, jump, if is_ru { "Прыг" } else { "Jump" });
                            }
                            BehaviorAction::FollowCursor { speed_mul } => {
                                ui.add(egui::DragValue::new(speed_mul).range(0.5..=3.0).speed(0.1).prefix("x"));
                            }
                            BehaviorAction::SwitchState { state, lock_secs } => {
                                egui::ComboBox::from_id_salt(format!("{id_salt}_act_st"))
                                    .selected_text(state.display_upper())
                                    .width(74.0)
                                    .show_ui(ui, |ui| {
                                        for st in PetStateKind::ALL {
                                            if ui.selectable_label(*state == st, st.display_upper()).clicked() {
                                                *state = st;
                                            }
                                        }
                                    });
                                ui.add(egui::DragValue::new(lock_secs).range(0.2..=15.0).speed(0.1).suffix("s"));
                            }
                            BehaviorAction::Jump { impulse } => {
                                ui.add(egui::DragValue::new(impulse).range(300.0..=1200.0).speed(10.0));
                            }
                            BehaviorAction::TempEffect { kind, amp, .. } => {
                                let fx_kinds = ["shake", "continuous_spring", "hover_wave", "alpha_pulse"];
                                egui::ComboBox::from_id_salt(format!("{id_salt}_act_fx"))
                                    .selected_text(kind.as_str())
                                    .width(120.0)
                                    .show_ui(ui, |ui| {
                                        for k in fx_kinds {
                                            if ui.selectable_label(kind == k, k).clicked() {
                                                *kind = k.to_string();
                                            }
                                        }
                                    });
                                ui.add(egui::DragValue::new(amp).range(0.1..=20.0).speed(0.2));
                            }
                            _ => {}
                        }
                        if allow_delete && pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                            delete_self = true;
                        }
                    });
                }
            }
        });
    });

    delete_self
}

pub fn render_pet_packer_modal(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let screen = ui.ctx().viewport_rect();
    let _ = ui.allocate_rect(screen, egui::Sense::click());
    ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(195));

    let modal_w = if app.pet_packer.active_subtab == 1 {
        (screen.width() - 24.0).clamp(380.0, 1120.0)
    } else {
        (screen.width() - 28.0).clamp(360.0, 840.0)
    };
    let modal_h = if app.pet_packer.active_subtab == 1 {
        (screen.height() - 24.0).clamp(400.0, 720.0)
    } else {
        (screen.height() - 28.0).clamp(380.0, 620.0)
    };
    let modal_rect = snap_rect(Rect::from_center_size(screen.center(), vec2(modal_w, modal_h)));

    {
        let p = ui.painter();
        p.rect_filled(modal_rect, 0.0, palette.bg_surface);
        draw_pixel_bevel(&p, modal_rect, palette.bevel_highlight, palette.bevel_shadow, false);
    }

    let is_ru = app.language == "ru";
    let mut close_modal = false;
    let mut do_export = false;
    let mut pick_slot_idx: Option<usize> = None;

    ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect.shrink(14.0)), |ui| {
        // Header
        ui.horizontal(|ui| {
            ICON_SPARKLE.draw(ui.painter(), pos2(ui.cursor().min.x, ui.cursor().min.y + 2.0), palette.accent, 1.0);
            ui.add_space(20.0);
            let title = if is_ru {
                "Упаковщик питомца (.opanim) и конструктор алгоритмов"
            } else {
                ".opanim Pet Packer & Algorithm Tree Builder"
            };
            ui.label(egui::RichText::new(title).color(palette.text_primary).size(14.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pixel_button(ui, palette, Some(&ICON_CLOSE), None, vec2(18.0, 18.0)).clicked() {
                    close_modal = true;
                }
            });
        });
        ui.add_space(2.0);
        let sub = if is_ru {
            "Выберите 3–7 файлов анимаций, включите галочки эффектов/реакций и соберите дерево поведения для публикации на GitHub."
        } else {
            "Pick 3-7 animation files, check visual effects & screen events, build behavior trees, and export .opanim for GitHub."
        };
        ui.label(egui::RichText::new(sub).color(palette.text_secondary).size(11.0));
        ui.add_space(6.0);

        ui.horizontal(|ui| {
            let t0 = if is_ru { "1. Анимации (3–7) и настройки" } else { "1. Animations (3-7) & Options" };
            let t1 = if is_ru { "2. Blueprint-граф (Эффекты и Реакции)" } else { "2. Blueprint Graph (Effects & Reactions)" };
            if pixel_tab_button(ui, palette, t0, app.pet_packer.active_subtab == 0).clicked() {
                app.pet_packer.active_subtab = 0;
            }
            ui.add_space(6.0);
            if pixel_tab_button(ui, palette, t1, app.pet_packer.active_subtab == 1).clicked() {
                app.pet_packer.active_subtab = 1;
            }
            ui.add_space(8.0);
            let bp_status = if app.pet_packer.blueprint.enabled {
                format!("BP: {} nodes / {} wires", app.pet_packer.blueprint.nodes.len(), app.pet_packer.blueprint.links.len())
            } else {
                "BP: OFF".into()
            };
            pixel_badge(ui, palette, &bp_status, if app.pet_packer.blueprint.enabled { palette.accent } else { palette.text_secondary });
        });
        ui.add_space(6.0);

        let body_h = (ui.available_height() - 42.0).max(160.0);
        if app.pet_packer.active_subtab == 1 {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), body_h),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    let pkr = &mut app.pet_packer;
                    render_blueprint_editor(ui, palette, &mut pkr.blueprint, &mut pkr.bp_editor, is_ru);
                },
            );
        } else {
        egui::ScrollArea::vertical()
            .id_salt("pet_packer_main_scroll")
            .max_height(body_h)
            .auto_shrink(false)
            .show(ui, |ui| {
                let pkr = &mut app.pet_packer;

                // Section 1: Metadata & Physics Defaults
                let s1 = if is_ru { "1. Основные данные пака" } else { "1. Pack Metadata" };
                ui.label(egui::RichText::new(s1).color(palette.accent).size(12.0).strong());
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(if is_ru { "Имя:" } else { "Name:" });
                    ui.add(egui::TextEdit::singleline(&mut pkr.name).desired_width(140.0));
                    ui.label("ID:");
                    ui.add(egui::TextEdit::singleline(&mut pkr.pet_id).desired_width(120.0));
                    ui.label(if is_ru { "Автор (GitHub):" } else { "Author:" });
                    ui.add(egui::TextEdit::singleline(&mut pkr.author).desired_width(115.0));
                    ui.label("Ver:");
                    ui.add(egui::TextEdit::singleline(&mut pkr.version).desired_width(55.0));
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(if is_ru { "Описание:" } else { "Desc:" });
                    ui.add(
                        egui::TextEdit::singleline(&mut pkr.description)
                            .desired_width(ui.available_width() - 10.0)
                            .hint_text(if is_ru { "Короткое описание для каталога GitHub..." } else { "Short description for GitHub catalog..." }),
                    );
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let _ = pixel_slider(ui, palette, &mut pkr.scale_pct, 6.0, 60.0, if is_ru { "Масштаб" } else { "Scale" }, "%");
                    let _ = pixel_slider(ui, palette, &mut pkr.alpha_pct, 20.0, 100.0, if is_ru { "Прозрачность" } else { "Alpha" }, "%");
                    let _ = pixel_slider(ui, palette, &mut pkr.walk_speed, 30.0, 260.0, if is_ru { "Скорость" } else { "Speed" }, "px/s");
                    let _ = pixel_checkbox(ui, palette, &mut pkr.bouncy, if is_ru { "Отскок" } else { "Bouncy" });
                    let _ = pixel_checkbox(ui, palette, &mut pkr.flip_sprite_when_left, if is_ru { "Отражать влево" } else { "Flip left" });
                    let _ = pixel_checkbox(ui, palette, &mut pkr.smooth, if is_ru { "Сглаживание" } else { "Smooth" });
                });

                ui.add_space(10.0);

                // Section 2: 3-7 Animations
                let assigned = pkr.assigned_count();
                ui.horizontal(|ui| {
                    let s2 = if is_ru {
                        "2. Анимации состояний (выберите 3–7 файлов)"
                    } else {
                        "2. State Animations (pick 3-7 files)"
                    };
                    ui.label(egui::RichText::new(s2).color(palette.accent).size(12.0).strong());
                    let badge_col = if (3..=7).contains(&assigned) {
                        palette.accent
                    } else {
                        palette.text_secondary
                    };
                    pixel_badge(ui, palette, &format!("{assigned}/7"), badge_col);
                });
                ui.add_space(4.0);

                for (slot_idx, slot) in pkr.slots.iter_mut().enumerate() {
                    let st_name = slot.state.display_upper();
                    let hint = match slot.state {
                        PetStateKind::Idle | PetStateKind::Walk | PetStateKind::Fall => {
                            if is_ru { "(базовая)" } else { "(core)" }
                        }
                        _ => if is_ru { "(опц.)" } else { "(opt)" },
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{st_name:<6} {hint}"))
                                .font(egui::FontId::monospace(11.0))
                                .color(palette.text_primary),
                        );
                        let file_str = slot
                            .path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or(if is_ru { "<не выбран>" } else { "<not selected>" });
                        ui.label(
                            egui::RichText::new(file_str)
                                .font(egui::FontId::monospace(11.0))
                                .color(if slot.path.is_some() { palette.text_primary } else { palette.text_secondary }),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if slot.path.is_some()
                                && pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked()
                            {
                                slot.path = None;
                            }
                            let pick_lbl = if is_ru { "Выбрать..." } else { "Pick..." };
                            if pixel_button(ui, palette, None, Some(pick_lbl), vec2(74.0, 20.0)).clicked() {
                                pick_slot_idx = Some(slot_idx);
                            }
                            ui.add(egui::DragValue::new(&mut slot.fps).range(1..=60).suffix(" fps"));
                        });
                    });
                }

                ui.add_space(10.0);

                // Section 3: Reactions & Effect Checkboxes
                let s3 = if is_ru {
                    "3. Реакции на окно/экран и галочки уникальных эффектов"
                } else {
                    "3. Window/Screen Reactions & Effect Checkboxes"
                };
                ui.label(egui::RichText::new(s3).color(palette.accent).size(12.0).strong());
                ui.add_space(4.0);

                ui.horizontal_wrapped(|ui| {
                    let _ = pixel_checkbox(
                        ui,
                        palette,
                        &mut pkr.events.flee_cursor,
                        if is_ru { "Убегать от курсора" } else { "Flee cursor" },
                    );
                    if pkr.events.flee_cursor {
                        ui.add(egui::DragValue::new(&mut pkr.events.flee_radius_px).range(50.0..=350.0).speed(2.0).suffix("px"));
                        let _ = pixel_checkbox(
                            ui,
                            palette,
                            &mut pkr.events.flee_jump,
                            if is_ru { "+Подпрыгивать" } else { "+Jump startled" },
                        );
                    }
                    ui.add_space(8.0);
                    let _ = pixel_checkbox(
                        ui,
                        palette,
                        &mut pkr.events.perch_active_window,
                        if is_ru { "Сидеть поверх активного окна" } else { "Perch on active window" },
                    );
                    ui.add_space(8.0);
                    ui.label(if is_ru { "Клик:" } else { "Click:" });
                    egui::ComboBox::from_id_salt("packer_click_react")
                        .selected_text(pkr.events.click_reaction.label(is_ru))
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for opt in [ClickReaction::Jump, ClickReaction::Flip, ClickReaction::SleepToggle, ClickReaction::None] {
                                if ui.selectable_label(pkr.events.click_reaction == opt, opt.label(is_ru)).clicked() {
                                    pkr.events.click_reaction = opt;
                                }
                            }
                        });
                });

                ui.add_space(6.0);
                for (fi, fx) in pkr.effects.iter_mut().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        let lbl = if is_ru { fx.label_ru } else { fx.label_en };
                        let _ = pixel_checkbox(ui, palette, &mut fx.enabled, lbl);
                        if fx.enabled {
                            egui::ComboBox::from_id_salt(format!("packer_fx_target_{fi}"))
                                .selected_text(fx.target.label(is_ru))
                                .width(125.0)
                                .show_ui(ui, |ui| {
                                    for t in BehaviorTarget::ALL {
                                        if ui.selectable_label(fx.target == t, t.label(is_ru)).clicked() {
                                            fx.target = t;
                                        }
                                    }
                                });
                            if fx.kind == "rust_expr" {
                                ui.add(egui::TextEdit::singleline(&mut fx.expr_dy).desired_width(175.0));
                            } else {
                                ui.add(egui::DragValue::new(&mut fx.amp).range(0.1..=24.0).speed(0.2).prefix("amp:"));
                                ui.add(egui::DragValue::new(&mut fx.freq).range(1.0..=60.0).speed(0.5).prefix("freq:"));
                            }
                        }
                    });
                }

                ui.add_space(10.0);

                // Section 4: Behavior Algorithm Trees
                ui.horizontal_wrapped(|ui| {
                    let s4 = if is_ru {
                        "4. Деревья алгоритмов (под анимацию или всё поведение)"
                    } else {
                        "4. Behavior Algorithm Trees (per-animation or global)"
                    };
                    ui.label(egui::RichText::new(s4).color(palette.accent).size(12.0).strong());
                    if pixel_button(ui, palette, Some(&ICON_PLUS), Some(if is_ru { "Пресет: от курсора" } else { "+Flee tree" }), vec2(128.0, 20.0)).clicked() {
                        pkr.trees.push(preset_flee_cursor_tree());
                    }
                    if pixel_button(ui, palette, Some(&ICON_PLUS), Some(if is_ru { "Пресет: на окно" } else { "+Window tree" }), vec2(122.0, 20.0)).clicked() {
                        pkr.trees.push(preset_window_perch_tree());
                    }
                    if pixel_button(ui, palette, Some(&ICON_PLUS), Some(if is_ru { "Пустое дерево" } else { "+Blank tree" }), vec2(114.0, 20.0)).clicked() {
                        pkr.trees.push(BehaviorBinding {
                            name: format!("Tree #{}", pkr.trees.len() + 1),
                            enabled: true,
                            target: BehaviorTarget::Idle,
                            root: BehaviorNode::Selector {
                                label: "Root".into(),
                                children: vec![BehaviorNode::Condition {
                                    condition: BehaviorCondition::RandomChance { per_sec: 0.2 },
                                    child: Box::new(BehaviorNode::Action {
                                        action: BehaviorAction::Jump { impulse: 580.0 },
                                    }),
                                }],
                            },
                        });
                    }
                });
                ui.add_space(4.0);

                let mut del_tree: Option<usize> = None;
                for (ti, tree) in pkr.trees.iter_mut().enumerate() {
                    let frame_rect = ui.available_rect_before_wrap();
                    let _ = frame_rect;
                    ui.group(|ui| {
                        ui.horizontal_wrapped(|ui| {
                            let _ = pixel_checkbox(ui, palette, &mut tree.enabled, "");
                            ui.add(egui::TextEdit::singleline(&mut tree.name).desired_width(145.0));
                            ui.label(if is_ru { "Под анимацию:" } else { "Target:" });
                            egui::ComboBox::from_id_salt(format!("tree_target_{ti}"))
                                .selected_text(tree.target.label(is_ru))
                                .width(135.0)
                                .show_ui(ui, |ui| {
                                    for t in BehaviorTarget::ALL {
                                        if ui.selectable_label(tree.target == t, t.label(is_ru)).clicked() {
                                            tree.target = t;
                                        }
                                    }
                                });
                            if target_to_state(tree.target).is_some() {
                                pixel_badge(ui, palette, tree.target.label(is_ru), palette.accent);
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                                    del_tree = Some(ti);
                                }
                            });
                        });
                        let salt = format!("tree_{ti}");
                        let _ = render_node_editor(ui, palette, &mut tree.root, 0, &salt, is_ru, false);
                    });
                    ui.add_space(4.0);
                }
                if let Some(ti) = del_tree {
                    pkr.trees.remove(ti);
                }
            });
        }

        ui.add_space(8.0);

        // Footer Actions & Export status
        ui.horizontal(|ui| {
            let export_txt = if is_ru {
                "Экспортировать .opanim"
            } else {
                "Export .opanim"
            };
            if pixel_button(ui, palette, Some(&ICON_PLUS), Some(export_txt), vec2(175.0, 26.0)).clicked() {
                do_export = true;
            }

            if let Some(ref exported) = app.pet_packer.last_exported_path {
                ui.add_space(6.0);
                let rev_txt = if is_ru { "Папка файла" } else { "Reveal file" };
                if pixel_button(ui, palette, Some(&ICON_FOLDER), Some(rev_txt), vec2(106.0, 26.0)).clicked() {
                    super::reveal_in_explorer(exported);
                }
            }

            ui.add_space(6.0);
            let gh_txt = if is_ru { "Открыть GitHub" } else { "Open GitHub" };
            if pixel_button(ui, palette, Some(&ICON_EXTERNAL_LINK), Some(gh_txt), vec2(124.0, 26.0)).clicked() {
                let _ = std::process::Command::new("explorer")
                    .arg(GITHUB_REPO_URL)
                    .spawn();
            }

            if !app.pet_packer.status_msg.is_empty() {
                ui.add_space(8.0);
                let col = if app.pet_packer.status_is_err {
                    Color32::from_rgb(240, 105, 105)
                } else {
                    palette.accent
                };
                ui.label(egui::RichText::new(&app.pet_packer.status_msg).color(col).size(11.0));
            }
        });
    });

    if let Some(slot_idx) = pick_slot_idx {
        app.open_dialog(super::DialogKind::PetPackerSlot(slot_idx), || {
            rfd::FileDialog::new()
                .add_filter("Pet Media", &["png", "apng", "gif", "webp", "jpg", "jpeg", "mp4", "mov", "webm"])
                .pick_file()
        });
    }

    if do_export {
        let default_name = if app.pet_packer.pet_id.trim().is_empty() {
            "custom_pet.opanim".to_string()
        } else {
            format!("{}.opanim", app.pet_packer.pet_id.trim())
        };
        let pets_dir = super::default_pets_dir();
        let _ = std::fs::create_dir_all(&pets_dir);
        app.open_dialog(super::DialogKind::PetPackerSave, move || {
            rfd::FileDialog::new()
                .set_directory(&pets_dir)
                .set_file_name(&default_name)
                .add_filter("OpenAnima Pet Pack", &["opanim"])
                .save_file()
        });
    }

    if close_modal {
        app.pet_packer.is_open = false;
    }
}
