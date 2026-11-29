//! Procedural generator for `.opanim` test pet packs with crisp bitmap text
//! labels (`IDLE`, `WALK`, `FALL`, `SLEEP`, `FLIP`, `JUMP`, `DRAG`).
//!
//! Creates two ready-to-test `.opanim` archives:
//!   1. `test_pet_basic.opanim`  — standard pet state machine, zero unique effects
//!   2. `test_pet_unique.opanim` — same states + continuous spring, shake & rust_expr uniqueness

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::pet::pack::{PetBehaviorConfig, PetDefaultsConfig, PetManifest, PetPack, PetStateEntry};
use crate::pet::traits::{PetStateKind, UniqueEffectSpec};

const W: u32 = 176;
const H: u32 = 128;

fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '>' => [0b10000, 0b01000, 0b00100, 0b00010, 0b00100, 0b01000, 0b10000],
        '<' => [0b00001, 0b00010, 0b00100, 0b01000, 0b00100, 0b00010, 0b00001],
        '^' => [0b00100, 0b01010, 0b10001, 0b00000, 0b00000, 0b00000, 0b00000],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00110, 0b00110],
        _ => [0; 7],
    }
}

fn fill_rect(buf: &mut [u8], x: i32, y: i32, rw: i32, rh: i32, rgba: [u8; 4]) {
    let x0 = x.max(0);
    let y0 = y.max(0);
    let x1 = (x + rw).min(W as i32);
    let y1 = (y + rh).min(H as i32);
    for py in y0..y1 {
        for px in x0..x1 {
            let idx = ((py as u32 * W + px as u32) * 4) as usize;
            buf[idx..idx + 4].copy_from_slice(&rgba);
        }
    }
}

fn stroke_rect(buf: &mut [u8], x: i32, y: i32, rw: i32, rh: i32, t: i32, rgba: [u8; 4]) {
    fill_rect(buf, x, y, rw, t, rgba);
    fill_rect(buf, x, y + rh - t, rw, t, rgba);
    fill_rect(buf, x, y, t, rh, rgba);
    fill_rect(buf, x + rw - t, y, t, rh, rgba);
}

fn draw_text_5x7(buf: &mut [u8], cx: i32, y: i32, text: &str, scale: i32, rgba: [u8; 4]) {
    let len = text.chars().count() as i32;
    if len == 0 {
        return;
    }
    let char_w = 5 * scale;
    let gap = scale;
    let total_w = len * char_w + (len - 1) * gap;
    let mut cursor_x = cx - total_w / 2;

    for ch in text.chars() {
        let rows = glyph_5x7(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..5 {
                if (bits & (1 << (4 - rx))) != 0 {
                    fill_rect(
                        buf,
                        cursor_x + rx * scale,
                        y + (ry as i32) * scale,
                        scale,
                        scale,
                        rgba,
                    );
                }
            }
        }
        cursor_x += char_w + gap;
    }
}

fn state_accent(state: PetStateKind, unique: bool) -> [u8; 4] {
    match (state, unique) {
        (PetStateKind::Idle, false) => [70, 145, 245, 255],
        (PetStateKind::Walk, false) => [48, 200, 115, 255],
        (PetStateKind::Fall, false) => [245, 145, 50, 255],
        (PetStateKind::Sleep, false) => [155, 110, 245, 255],
        (PetStateKind::Flip, false) => [45, 205, 210, 255],
        (PetStateKind::Jump, false) => [245, 215, 55, 255],
        (PetStateKind::Drag, false) => [240, 75, 105, 255],
        (_, true) => [255, 110, 220, 255],
    }
}

fn build_state_apng(state: PetStateKind, unique: bool) -> Result<Vec<u8>, String> {
    let accent = state_accent(state, unique);
    let bg = if unique {
        [30, 20, 44, 240]
    } else {
        [20, 24, 34, 240]
    };
    let white = [245, 248, 255, 255];

    let frame_count = 4u32;
    let mut apng_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut apng_bytes, W, H);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .set_animated(frame_count, 0)
            .map_err(|e| format!("apng header: {e}"))?;
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("apng write header: {e}"))?;

        for f in 0..frame_count {
            let mut rgba = vec![0u8; (W * H * 4) as usize];
            // Rounded-corner card look with transparent outside margin (4px padding)
            let bounce_y = match state {
                PetStateKind::Walk | PetStateKind::Jump => if f % 2 == 0 { -3 } else { 2 },
                _ => 0,
            };
            let box_y = 14 + bounce_y;
            fill_rect(&mut rgba, 10, box_y, W as i32 - 20, H as i32 - 28, bg);
            stroke_rect(&mut rgba, 10, box_y, W as i32 - 20, H as i32 - 28, 3, accent);

            // Top badge ("BASIC" or "UNIQUE+")
            let header = if unique { "UNIQUE+" } else { "PET" };
            draw_text_5x7(&mut rgba, (W / 2) as i32, box_y + 10, header, 2, accent);

            // Main state word ("IDLE", "WALK", "FALL", "SLEEP", "FLIP", "JUMP", "DRAG")
            draw_text_5x7(
                &mut rgba,
                (W / 2) as i32,
                box_y + 36,
                state.display_upper(),
                4,
                white,
            );

            // Visual cue dots / indicator per state & frame
            let cue = match state {
                PetStateKind::Walk => match f % 4 {
                    0 => ">",
                    1 => ">>",
                    2 => ">>>",
                    _ => ">>>>",
                },
                PetStateKind::Flip => if f % 2 == 0 { "<>" } else { "><" },
                PetStateKind::Jump => if f % 2 == 0 { "^" } else { "^^" },
                PetStateKind::Fall => if f % 2 == 0 { "V" } else { "VV" },
                PetStateKind::Sleep => match f % 3 {
                    0 => "Z",
                    1 => "ZZ",
                    _ => "ZZZ",
                },
                PetStateKind::Drag => if f % 2 == 0 { "! !" } else { "+++" },
                PetStateKind::Idle => if f % 2 == 0 { "..." } else { ". ." },
            };
            draw_text_5x7(&mut rgba, (W / 2) as i32, box_y + 74, cue, 2, accent);

            writer
                .set_frame_delay(1, 6)
                .map_err(|e| format!("apng delay: {e}"))?;
            writer
                .write_image_data(&rgba)
                .map_err(|e| format!("apng write frame: {e}"))?;
        }
        writer.finish().map_err(|e| format!("apng finish: {e}"))?;
    }
    Ok(apng_bytes)
}

fn generate_pack(dest: &Path, unique: bool) -> Result<(), String> {
    let mut states_map = HashMap::new();
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();

    for state in PetStateKind::ALL {
        let rel = format!("anims/{}.apng", state.as_str());
        let apng = build_state_apng(state, unique)?;
        states_map.insert(
            state.as_str().to_string(),
            PetStateEntry {
                file: rel.clone(),
                fps: Some(8),
            },
        );
        files.push((rel, apng));
    }

    let unique_effects = if unique {
        vec![
            UniqueEffectSpec {
                kind: "continuous_spring".into(),
                when: "always".into(),
                label: "Постоянная пружина (Always Spring)".into(),
                amp: 8.0,
                amp_x: 0.0,
                amp_y: 0.0,
                freq: 8.5,
                interval_secs: 4.0,
                expr_dx: None,
                expr_dy: None,
                expr_alpha: None,
            },
            UniqueEffectSpec {
                kind: "shake".into(),
                when: "state:drag,fall,jump".into(),
                label: "Дрожание в прыжке/полёте/захвате".into(),
                amp: 0.0,
                amp_x: 5.0,
                amp_y: 4.0,
                freq: 48.0,
                interval_secs: 4.0,
                expr_dx: None,
                expr_dy: None,
                expr_alpha: None,
            },
            UniqueEffectSpec {
                kind: "rust_expr".into(),
                when: "state:sleep".into(),
                label: "Плавное дыхание во сне (script)".into(),
                amp: 0.0,
                amp_x: 0.0,
                amp_y: 0.0,
                freq: 3.0,
                interval_secs: 4.0,
                expr_dx: None,
                expr_dy: Some("sin(st * 3.2) * 4.0".into()),
                expr_alpha: None,
            },
            UniqueEffectSpec {
                kind: "alpha_pulse".into(),
                when: "state:flip".into(),
                label: "Пульсация при развороте".into(),
                amp: 0.30,
                amp_x: 0.0,
                amp_y: 0.0,
                freq: 18.0,
                interval_secs: 4.0,
                expr_dx: None,
                expr_dy: None,
                expr_alpha: None,
            },
        ]
    } else {
        Vec::new()
    };

    let manifest = PetManifest {
        format: "opanim-v1".into(),
        id: if unique { "test_pet_unique".into() } else { "test_pet_basic".into() },
        name: if unique { "Test Pet (Unique FX)".into() } else { "Test Pet (Basic)".into() },
        author: "OpenAnima".into(),
        description: if unique {
            "Test pet pack with all 7 states + continuous spring, shake & scripted sleep wave."
                .into()
        } else {
            "Clean test pet pack with all 7 labeled states (idle/walk/fall/sleep/flip/jump/drag)."
                .into()
        },
        version: "1.0.0".into(),
        icon: Some("anims/idle.apng".into()),
        defaults: PetDefaultsConfig {
            scale: 0.16,
            alpha: 1.0,
            smooth: false,
            physics: true,
            bouncy: true,
            chroma_enabled: false,
            ..Default::default()
        },
        behavior: PetBehaviorConfig {
            flip_sprite_when_left: false,
            ..PetBehaviorConfig::default()
        },
        events: if unique {
            crate::pet::behavior::PetEventsConfig {
                flee_cursor: true,
                flee_radius_px: 135.0,
                flee_speed_mul: 1.9,
                flee_jump: true,
                perch_active_window: true,
                click_reaction: crate::pet::behavior::ClickReaction::Jump,
            }
        } else {
            crate::pet::behavior::PetEventsConfig::default()
        },
        behavior_trees: if unique {
            vec![
                crate::pet::behavior::preset_flee_cursor_tree(),
                crate::pet::behavior::preset_window_perch_tree(),
            ]
        } else {
            Vec::new()
        },
        blueprint: if unique {
            Some(crate::pet::blueprint::preset_blueprint_reactive_pet())
        } else {
            None
        },
        states: states_map,
        unique_effects,
        custom_rust_code: if unique {
            Some("// Active traits: ContinuousSpringEffect, ShakeEffect(drag|fall|jump), RustExprEffect(sleep), AlphaPulseEffect(flip), BehaviorTrees(flee_cursor, perch_active_window)".into())
        } else {
            None
        },
    };

    PetPack::write_opanim(dest, &manifest, &files)
}

/// Ensures both test `.opanim` packs exist inside `pets_dir`.
pub fn ensure_test_pets_exist(pets_dir: &Path, force_overwrite: bool) -> Result<Vec<PathBuf>, String> {
    let _ = std::fs::create_dir_all(pets_dir);
    let basic_path = pets_dir.join("test_pet_basic.opanim");
    let unique_path = pets_dir.join("test_pet_unique.opanim");

    if force_overwrite || !basic_path.exists() {
        generate_pack(&basic_path, false)?;
    }
    if force_overwrite || !unique_path.exists() {
        generate_pack(&unique_path, true)?;
    }

    Ok(vec![basic_path, unique_path])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_and_loads_both_opanim_test_packs() {
        let dir = std::env::temp_dir().join(format!("openanima_pet_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = ensure_test_pets_exist(&dir, true).unwrap();
        assert_eq!(paths.len(), 2);

        let basic = PetPack::load_from_opanim(&paths[0]).unwrap();
        assert_eq!(basic.manifest.unique_effects.len(), 0);
        assert_eq!(basic.states.len(), 7);

        let unique = PetPack::load_from_opanim(&paths[1]).unwrap();
        assert_eq!(unique.manifest.unique_effects.len(), 4);
        assert_eq!(unique.states.len(), 7);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
