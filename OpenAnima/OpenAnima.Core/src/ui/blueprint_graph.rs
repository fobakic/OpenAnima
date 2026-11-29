//! Unreal Engine Blueprints-style visual node graph editor for `.opanim` pet packs.

use std::collections::{HashMap, HashSet};

use egui::epaint::CubicBezierShape;
use egui::{pos2, vec2, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2};

use crate::pet::blueprint::{
    preset_blueprint_reactive_pet, preset_blueprint_state_fx, BlueprintNodeKind, NodeCategory,
    PetBlueprintGraph, PinType,
};
use crate::pet::traits::PetStateKind;

use super::icons::{ICON_CLOSE, ICON_PLUS, ICON_SPARKLE};
use super::theme::{snap_rect, PixelPalette};
use super::widgets::{pixel_badge, pixel_button, pixel_checkbox};

#[derive(Default)]
pub struct BlueprintEditorState {
    pub pan: Vec2,
    pub dragging_node: Option<u64>,
    pub connecting_from: Option<(u64, u8, PinType)>,
    pub context_spawn_pos: Option<[f32; 2]>,
    pub open_menu_pos: Option<Pos2>,
}

fn category_color(cat: NodeCategory) -> Color32 {
    match cat {
        NodeCategory::Event => Color32::from_rgb(166, 40, 52),
        NodeCategory::Flow => Color32::from_rgb(56, 74, 98),
        NodeCategory::Condition => Color32::from_rgb(42, 128, 78),
        NodeCategory::Action => Color32::from_rgb(32, 108, 158),
        NodeCategory::Effect => Color32::from_rgb(112, 60, 148),
    }
}

fn pin_color(pin_type: PinType) -> Color32 {
    match pin_type {
        PinType::Exec => Color32::from_rgb(240, 244, 250),
        PinType::Bool => Color32::from_rgb(92, 224, 130),
    }
}

fn draw_pin_glyph(painter: &egui::Painter, center: Pos2, pin_type: PinType, connected: bool, hovered: bool) {
    let col = if hovered {
        Color32::from_rgb(255, 224, 102)
    } else {
        pin_color(pin_type)
    };
    match pin_type {
        PinType::Exec => {
            let pts = vec![
                pos2(center.x - 4.5, center.y - 5.0),
                pos2(center.x + 5.5, center.y),
                pos2(center.x - 4.5, center.y + 5.0),
            ];
            if connected || hovered {
                painter.add(Shape::convex_polygon(pts, col, Stroke::new(1.0_f32, col)));
            } else {
                painter.add(Shape::closed_line(pts, Stroke::new(1.5_f32, col)));
            }
        }
        PinType::Bool => {
            if connected || hovered {
                painter.circle_filled(center, 4.5, col);
            } else {
                painter.circle_stroke(center, 4.5, Stroke::new(1.6_f32, col));
            }
        }
    }
}

fn bezier_points(p0: Pos2, p3: Pos2) -> [Pos2; 4] {
    let dist = ((p3.x - p0.x).abs() * 0.55).clamp(36.0, 170.0);
    [p0, pos2(p0.x + dist, p0.y), pos2(p3.x - dist, p3.y), p3]
}

fn dist_to_bezier_sq(pts: [Pos2; 4], q: Pos2) -> f32 {
    let mut best = f32::MAX;
    for i in 0..=16 {
        let t = i as f32 / 16.0;
        let u = 1.0 - t;
        let bx = u * u * u * pts[0].x
            + 3.0 * u * u * t * pts[1].x
            + 3.0 * u * t * t * pts[2].x
            + t * t * t * pts[3].x;
        let by = u * u * u * pts[0].y
            + 3.0 * u * u * t * pts[1].y
            + 3.0 * u * t * t * pts[2].y
            + t * t * t * pts[3].y;
        let d2 = (bx - q.x).powi(2) + (by - q.y).powi(2);
        if d2 < best {
            best = d2;
        }
    }
    best
}

fn node_spawn_catalog(is_ru: bool) -> Vec<(&'static str, Vec<(&'static str, BlueprintNodeKind)>)> {
    if is_ru {
        vec![
            (
                "События",
                vec![
                    ("Каждый кадр (Tick)", BlueprintNodeKind::EventTick),
                    ("При клике (Click)", BlueprintNodeKind::EventClick),
                    ("Удар о край (Wall Hit)", BlueprintNodeKind::EventWallHit),
                    ("Когда анимация...", BlueprintNodeKind::EventStateMatch { state: PetStateKind::Walk }),
                ],
            ),
            (
                "Поток (Flow)",
                vec![
                    ("Ветвление (Branch If/Else)", BlueprintNodeKind::Branch),
                    ("Последовательность (Sequence)", BlueprintNodeKind::Sequence),
                    ("Задержка (Cooldown)", BlueprintNodeKind::Cooldown { secs: 2.0 }),
                ],
            ),
            (
                "Условия (Bool)",
                vec![
                    ("Курсор рядом?", BlueprintNodeKind::CondCursorNear { radius_px: 135.0 }),
                    ("Есть активное окно?", BlueprintNodeKind::CondActiveWindowOpen),
                    ("Сидит на окне?", BlueprintNodeKind::CondOnActiveWindow),
                    ("На поверхности?", BlueprintNodeKind::CondIsGrounded),
                    ("Дольше N сек?", BlueprintNodeKind::CondElapsedOver { secs: 4.0 }),
                    ("Случайный шанс?", BlueprintNodeKind::CondRandomChance { per_sec: 0.25 }),
                ],
            ),
            (
                "Реакции (Action)",
                vec![
                    ("Убегать от курсора", BlueprintNodeKind::ActFleeCursor { speed_mul: 1.9, jump: false }),
                    ("Идти к курсору", BlueprintNodeKind::ActFollowCursor { speed_mul: 1.15 }),
                    ("Сесть на активное окно", BlueprintNodeKind::ActPerchWindow),
                    ("Спрыгнуть с окна", BlueprintNodeKind::ActDropWindow),
                    ("Включить анимацию", BlueprintNodeKind::ActSwitchState { state: PetStateKind::Sleep, lock_secs: 2.5 }),
                    ("Прыжок", BlueprintNodeKind::ActJump { impulse: 640.0 }),
                ],
            ),
            (
                "Эффекты (FX)",
                vec![
                    ("FX: Дрожание (Shake)", BlueprintNodeKind::FxShake { amp: 4.5, freq: 44.0 }),
                    ("FX: Пружина (Spring)", BlueprintNodeKind::FxSpring { amp: 7.0, freq: 8.0 }),
                    ("FX: Парение (Hover)", BlueprintNodeKind::FxHoverWave { amp: 5.0, freq: 3.5 }),
                    ("FX: Мигание (Pulse)", BlueprintNodeKind::FxAlphaPulse { amp: 0.35, freq: 14.0 }),
                    ("FX: Своя формула", BlueprintNodeKind::FxRustExpr { expr_dy: "sin(t * 4.0) * 6.0".into() }),
                ],
            ),
        ]
    } else {
        vec![
            (
                "Events",
                vec![
                    ("Event Tick", BlueprintNodeKind::EventTick),
                    ("Event Click", BlueprintNodeKind::EventClick),
                    ("Event Wall Hit", BlueprintNodeKind::EventWallHit),
                    ("Event Animation", BlueprintNodeKind::EventStateMatch { state: PetStateKind::Walk }),
                ],
            ),
            (
                "Flow",
                vec![
                    ("Branch (If/Else)", BlueprintNodeKind::Branch),
                    ("Sequence", BlueprintNodeKind::Sequence),
                    ("Cooldown Gate", BlueprintNodeKind::Cooldown { secs: 2.0 }),
                ],
            ),
            (
                "Conditions",
                vec![
                    ("Cursor Near?", BlueprintNodeKind::CondCursorNear { radius_px: 135.0 }),
                    ("Active Window Open?", BlueprintNodeKind::CondActiveWindowOpen),
                    ("On Active Window?", BlueprintNodeKind::CondOnActiveWindow),
                    ("Is Grounded?", BlueprintNodeKind::CondIsGrounded),
                    ("Elapsed > Secs?", BlueprintNodeKind::CondElapsedOver { secs: 4.0 }),
                    ("Random Chance?", BlueprintNodeKind::CondRandomChance { per_sec: 0.25 }),
                ],
            ),
            (
                "Actions",
                vec![
                    ("Flee Cursor", BlueprintNodeKind::ActFleeCursor { speed_mul: 1.9, jump: false }),
                    ("Follow Cursor", BlueprintNodeKind::ActFollowCursor { speed_mul: 1.15 }),
                    ("Perch Active Window", BlueprintNodeKind::ActPerchWindow),
                    ("Drop Window", BlueprintNodeKind::ActDropWindow),
                    ("Play Animation", BlueprintNodeKind::ActSwitchState { state: PetStateKind::Sleep, lock_secs: 2.5 }),
                    ("Jump", BlueprintNodeKind::ActJump { impulse: 640.0 }),
                ],
            ),
            (
                "Effects (FX)",
                vec![
                    ("FX: Shake", BlueprintNodeKind::FxShake { amp: 4.5, freq: 44.0 }),
                    ("FX: Spring", BlueprintNodeKind::FxSpring { amp: 7.0, freq: 8.0 }),
                    ("FX: Hover Wave", BlueprintNodeKind::FxHoverWave { amp: 5.0, freq: 3.5 }),
                    ("FX: Alpha Pulse", BlueprintNodeKind::FxAlphaPulse { amp: 0.35, freq: 14.0 }),
                    ("FX: Math Expr", BlueprintNodeKind::FxRustExpr { expr_dy: "sin(t * 4.0) * 6.0".into() }),
                ],
            ),
        ]
    }
}

fn default_graph_pos(graph: &PetBlueprintGraph, editor: &BlueprintEditorState) -> [f32; 2] {
    let offset = ((graph.nodes.len() % 6) as f32) * 26.0;
    [160.0 - editor.pan.x + offset, 90.0 - editor.pan.y + offset]
}

fn render_node_inline_controls(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    id: u64,
    kind: &mut BlueprintNodeKind,
    is_ru: bool,
) {
    match kind {
        BlueprintNodeKind::EventStateMatch { state } => {
            egui::ComboBox::from_id_salt(format!("bp_ev_st_{id}"))
                .selected_text(state.display_upper())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for s in PetStateKind::ALL {
                        if ui.selectable_label(*state == s, s.display_upper()).clicked() {
                            *state = s;
                        }
                    }
                });
        }
        BlueprintNodeKind::Cooldown { secs } => {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("CD:").size(10.0).color(palette.text_secondary));
                ui.add(egui::DragValue::new(secs).range(0.1..=30.0).speed(0.1).suffix("s"));
            });
        }
        BlueprintNodeKind::CondCursorNear { radius_px } => {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("R:").size(10.0).color(palette.text_secondary));
                ui.add(egui::DragValue::new(radius_px).range(40.0..=450.0).speed(2.0).suffix("px"));
            });
        }
        BlueprintNodeKind::CondElapsedOver { secs } => {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("T>:").size(10.0).color(palette.text_secondary));
                ui.add(egui::DragValue::new(secs).range(0.5..=60.0).speed(0.2).suffix("s"));
            });
        }
        BlueprintNodeKind::CondRandomChance { per_sec } => {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("P:").size(10.0).color(palette.text_secondary));
                ui.add(egui::DragValue::new(per_sec).range(0.02..=2.0).speed(0.02).suffix("/s"));
            });
        }
        BlueprintNodeKind::ActFleeCursor { speed_mul, jump } => {
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(speed_mul).range(1.0..=4.0).speed(0.1).prefix("x"));
                let _ = pixel_checkbox(ui, palette, jump, if is_ru { "Прыг" } else { "Jump" });
            });
        }
        BlueprintNodeKind::ActFollowCursor { speed_mul } => {
            ui.add(egui::DragValue::new(speed_mul).range(0.5..=3.5).speed(0.1).prefix("x"));
        }
        BlueprintNodeKind::ActSwitchState { state, lock_secs } => {
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt(format!("bp_act_st_{id}"))
                    .selected_text(state.display_upper())
                    .width(72.0)
                    .show_ui(ui, |ui| {
                        for s in PetStateKind::ALL {
                            if ui.selectable_label(*state == s, s.display_upper()).clicked() {
                                *state = s;
                            }
                        }
                    });
                ui.add(egui::DragValue::new(lock_secs).range(0.2..=15.0).speed(0.1).suffix("s"));
            });
        }
        BlueprintNodeKind::ActJump { impulse } => {
            ui.add(egui::DragValue::new(impulse).range(300.0..=1200.0).speed(10.0).prefix("vy:"));
        }
        BlueprintNodeKind::FxShake { amp, freq }
        | BlueprintNodeKind::FxSpring { amp, freq }
        | BlueprintNodeKind::FxHoverWave { amp, freq }
        | BlueprintNodeKind::FxAlphaPulse { amp, freq } => {
            ui.horizontal(|ui| {
                ui.add(egui::DragValue::new(amp).range(0.1..=25.0).speed(0.2).prefix("a:"));
                ui.add(egui::DragValue::new(freq).range(1.0..=60.0).speed(0.5).prefix("f:"));
            });
        }
        BlueprintNodeKind::FxRustExpr { expr_dy } => {
            ui.add(egui::TextEdit::singleline(expr_dy).desired_width(150.0));
        }
        _ => {}
    }
}

pub fn render_blueprint_editor(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    graph: &mut PetBlueprintGraph,
    editor: &mut BlueprintEditorState,
    is_ru: bool,
) {
    // 1. Blueprint Top Palette & Preset Toolbar
    ui.horizontal_wrapped(|ui| {
        let _ = pixel_checkbox(
            ui,
            palette,
            &mut graph.enabled,
            if is_ru { "Вкл. Blueprint-граф" } else { "Enable Blueprint Graph" },
        );
        ui.add_space(6.0);

        for (cat_name, items) in node_spawn_catalog(is_ru) {
            egui::ComboBox::from_id_salt(format!("bp_add_{cat_name}"))
                .selected_text(format!("+ {cat_name}"))
                .width(102.0)
                .show_ui(ui, |ui| {
                    for (label, kind) in items {
                        if ui.selectable_label(false, label).clicked() {
                            let pos = default_graph_pos(graph, editor);
                            graph.enabled = true;
                            graph.add_node(pos, kind);
                        }
                    }
                });
        }

        ui.add_space(4.0);
        let p1 = if is_ru { "Пресет: Реакции" } else { "Preset: Reactive" };
        if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(p1), vec2(124.0, 22.0)).clicked() {
            *graph = preset_blueprint_reactive_pet();
            editor.pan = Vec2::ZERO;
            editor.connecting_from = None;
        }
        let p2 = if is_ru { "Пресет: Эффекты" } else { "Preset: State FX" };
        if pixel_button(ui, palette, Some(&ICON_PLUS), Some(p2), vec2(124.0, 22.0)).clicked() {
            *graph = preset_blueprint_state_fx();
            editor.pan = Vec2::ZERO;
            editor.connecting_from = None;
        }
        let reset_lbl = if is_ru { "Центр" } else { "Reset View" };
        if pixel_button(ui, palette, None, Some(reset_lbl), vec2(68.0, 22.0)).clicked() {
            editor.pan = Vec2::ZERO;
        }
    });

    ui.add_space(6.0);

    // 2. Blueprint Grid Canvas
    let avail = ui.available_size();
    let canvas_w = avail.x.max(300.0);
    let canvas_h = avail.y.max(240.0);
    let (canvas_rect, canvas_resp) = ui.allocate_exact_size(vec2(canvas_w, canvas_h), Sense::click_and_drag());
    let canvas_rect = snap_rect(canvas_rect);

    // Middle-drag or background left/right drag to pan
    if canvas_resp.dragged_by(egui::PointerButton::Middle)
        || (canvas_resp.dragged_by(egui::PointerButton::Primary) && editor.dragging_node.is_none() && editor.connecting_from.is_none())
    {
        editor.pan += canvas_resp.drag_delta();
    }
    if canvas_resp.secondary_clicked() {
        if let Some(pointer) = ui.ctx().pointer_latest_pos() {
            if canvas_rect.contains(pointer) {
                editor.open_menu_pos = Some(pointer);
                editor.context_spawn_pos = Some([
                    (pointer.x - canvas_rect.min.x - editor.pan.x).round(),
                    (pointer.y - canvas_rect.min.y - editor.pan.y).round(),
                ]);
            }
        }
    }

    let origin = canvas_rect.min + editor.pan;

    // Draw dark Unreal Blueprint grid
    {
        let p = ui.painter().with_clip_rect(canvas_rect);
        p.rect_filled(canvas_rect, 0.0, Color32::from_rgb(16, 20, 28));

        let minor = 20.0;
        let major = 100.0;
        let start_x = canvas_rect.min.x + (editor.pan.x.rem_euclid(minor));
        let start_y = canvas_rect.min.y + (editor.pan.y.rem_euclid(minor));
        let mut x = start_x;
        while x < canvas_rect.max.x {
            p.line_segment([pos2(x, canvas_rect.min.y), pos2(x, canvas_rect.max.y)], Stroke::new(1.0_f32, Color32::from_rgb(23, 29, 40)));
            x += minor;
        }
        let mut y = start_y;
        while y < canvas_rect.max.y {
            p.line_segment([pos2(canvas_rect.min.x, y), pos2(canvas_rect.max.x, y)], Stroke::new(1.0_f32, Color32::from_rgb(23, 29, 40)));
            y += minor;
        }

        let start_mx = canvas_rect.min.x + (editor.pan.x.rem_euclid(major));
        let start_my = canvas_rect.min.y + (editor.pan.y.rem_euclid(major));
        let mut mx = start_mx;
        while mx < canvas_rect.max.x {
            p.line_segment([pos2(mx, canvas_rect.min.y), pos2(mx, canvas_rect.max.y)], Stroke::new(1.0_f32, Color32::from_rgb(33, 42, 58)));
            mx += major;
        }
        let mut my = start_my;
        while my < canvas_rect.max.y {
            p.line_segment([pos2(canvas_rect.min.x, my), pos2(canvas_rect.max.x, my)], Stroke::new(1.0_f32, Color32::from_rgb(33, 42, 58)));
            my += major;
        }
        p.rect_stroke(canvas_rect, 0.0, Stroke::new(1.0_f32, palette.bevel_shadow), egui::StrokeKind::Inside);
    }

    // Track pin positions & connected pins for wire rendering and click hit-testing
    let mut out_pin_pos: HashMap<(u64, u8), (Pos2, PinType)> = HashMap::new();
    let mut in_pin_pos: HashMap<(u64, u8), (Pos2, PinType)> = HashMap::new();
    let mut connected_in: HashSet<(u64, u8)> = HashSet::new();
    let mut connected_out: HashSet<(u64, u8)> = HashSet::new();
    for link in &graph.links {
        connected_out.insert((link.from_node, link.from_pin));
        connected_in.insert((link.to_node, link.to_pin));
    }

    let mut canvas_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(canvas_rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    canvas_ui.shrink_clip_rect(canvas_rect);

    let mut delete_node: Option<u64> = None;
    let pointer_pos = ui.ctx().pointer_latest_pos();
    let pointer_down = ui.ctx().input(|i| i.pointer.primary_down());
    let pointer_released = ui.ctx().input(|i| i.pointer.primary_released());

    for node in &mut graph.nodes {
        let in_pins = node.kind.input_pins();
        let out_pins = node.kind.output_pins();
        let pin_rows = in_pins.len().max(out_pins.len()).max(1);
        let has_inline = !matches!(
            node.kind,
            BlueprintNodeKind::EventTick
                | BlueprintNodeKind::EventClick
                | BlueprintNodeKind::EventWallHit
                | BlueprintNodeKind::Branch
                | BlueprintNodeKind::Sequence
                | BlueprintNodeKind::CondActiveWindowOpen
                | BlueprintNodeKind::CondOnActiveWindow
                | BlueprintNodeKind::CondIsGrounded
                | BlueprintNodeKind::ActPerchWindow
                | BlueprintNodeKind::ActDropWindow
        );

        let node_w = 180.0;
        let header_h = 22.0;
        let row_h = 20.0;
        let inline_h = if has_inline { 26.0 } else { 4.0 };
        let node_h = header_h + 6.0 + (pin_rows as f32) * row_h + inline_h + 6.0;

        let n_pos = pos2(origin.x + node.pos[0], origin.y + node.pos[1]);
        let node_rect = snap_rect(Rect::from_min_size(n_pos, vec2(node_w, node_h)));
        let header_rect = snap_rect(Rect::from_min_size(n_pos, vec2(node_w, header_h)));

        // Node drag by header bar
        let header_resp = canvas_ui.interact(
            Rect::from_min_size(header_rect.min, vec2(node_w - 22.0, header_h)),
            egui::Id::new(("bp_hdr", node.id)),
            Sense::drag(),
        );
        if header_resp.drag_started() {
            editor.dragging_node = Some(node.id);
        }
        if editor.dragging_node == Some(node.id) && header_resp.dragged() {
            let delta = header_resp.drag_delta();
            node.pos[0] += delta.x;
            node.pos[1] += delta.y;
        }
        if header_resp.drag_stopped() && editor.dragging_node == Some(node.id) {
            editor.dragging_node = None;
        }

        // Draw Node box & header
        {
            let p = canvas_ui.painter();
            p.rect_filled(node_rect, 0.0, Color32::from_rgba_unmultiplied(27, 33, 45, 240));
            let hdr_col = category_color(node.kind.category());
            p.rect_filled(header_rect, 0.0, hdr_col);
            let border_col = if header_resp.hovered() || editor.dragging_node == Some(node.id) {
                Color32::from_rgb(245, 200, 90)
            } else {
                Color32::from_rgb(56, 68, 92)
            };
            p.rect_stroke(node_rect, 0.0, Stroke::new(1.0_f32, border_col), egui::StrokeKind::Inside);
            p.text(
                pos2(header_rect.min.x + 6.0, header_rect.center().y),
                egui::Align2::LEFT_CENTER,
                node.kind.title(is_ru),
                egui::FontId::proportional(11.0),
                Color32::WHITE,
            );
        }

        // Delete button on header right
        let del_rect = Rect::from_min_size(pos2(header_rect.max.x - 19.0, header_rect.min.y + 2.0), vec2(16.0, 18.0));
        let mut del_ui = canvas_ui.new_child(egui::UiBuilder::new().max_rect(del_rect));
        if pixel_button(&mut del_ui, palette, Some(&ICON_CLOSE), None, vec2(16.0, 16.0)).clicked() {
            delete_node = Some(node.id);
        }

        // Pins
        let pins_top = header_rect.max.y + 6.0;
        for row in 0..pin_rows {
            let py = pins_top + (row as f32) * row_h + row_h * 0.5;
            if let Some(pin) = in_pins.get(row) {
                let pc = pos2(node_rect.min.x + 10.0, py);
                in_pin_pos.insert((node.id, pin.pin_id), (pc, pin.pin_type));
                let hit = Rect::from_center_size(pc, vec2(18.0, 18.0));
                let resp = canvas_ui.interact(hit, egui::Id::new(("bp_in", node.id, pin.pin_id)), Sense::click());
                draw_pin_glyph(canvas_ui.painter(), pc, pin.pin_type, connected_in.contains(&(node.id, pin.pin_id)), resp.hovered());
                let lbl = if is_ru { pin.label_ru } else { pin.label_en };
                canvas_ui.painter().text(
                    pos2(pc.x + 9.0, py),
                    egui::Align2::LEFT_CENTER,
                    lbl,
                    egui::FontId::proportional(10.0),
                    palette.text_secondary,
                );
                // Right-click input pin unplugs wire cleanly
                if resp.secondary_clicked() {
                    graph.links.retain(|l| !(l.to_node == node.id && l.to_pin == pin.pin_id));
                }
            }

            if let Some(pin) = out_pins.get(row) {
                let pc = pos2(node_rect.max.x - 10.0, py);
                out_pin_pos.insert((node.id, pin.pin_id), (pc, pin.pin_type));
                let hit = Rect::from_center_size(pc, vec2(20.0, 18.0));
                let resp = canvas_ui.interact(hit, egui::Id::new(("bp_out", node.id, pin.pin_id)), Sense::click_and_drag());
                draw_pin_glyph(canvas_ui.painter(), pc, pin.pin_type, connected_out.contains(&(node.id, pin.pin_id)), resp.hovered());
                let lbl = if is_ru { pin.label_ru } else { pin.label_en };
                let lbl_col = if matches!(node.kind, BlueprintNodeKind::Branch) {
                    if pin.pin_id == 0 { Color32::from_rgb(130, 230, 160) } else { Color32::from_rgb(240, 140, 140) }
                } else {
                    palette.text_secondary
                };
                canvas_ui.painter().text(
                    pos2(pc.x - 9.0, py),
                    egui::Align2::RIGHT_CENTER,
                    lbl,
                    egui::FontId::proportional(10.0),
                    lbl_col,
                );
                if resp.drag_started() || resp.is_pointer_button_down_on() {
                    if editor.connecting_from.is_none() && pointer_down {
                        editor.connecting_from = Some((node.id, pin.pin_id, pin.pin_type));
                    }
                }
                if resp.secondary_clicked() {
                    graph.links.retain(|l| !(l.from_node == node.id && l.from_pin == pin.pin_id));
                }
            }
        }

        // Inline editable properties inside node
        if has_inline {
            let inline_rect = Rect::from_min_size(
                pos2(node_rect.min.x + 8.0, pins_top + (pin_rows as f32) * row_h + 2.0),
                vec2(node_w - 16.0, inline_h),
            );
            let mut in_ui = canvas_ui.new_child(egui::UiBuilder::new().max_rect(inline_rect));
            render_node_inline_controls(&mut in_ui, palette, node.id, &mut node.kind, is_ru);
        }
    }

    if let Some(id) = delete_node {
        graph.remove_node(id);
    }

    // Complete wire drop if dragging from an output pin
    if let Some((from_node, from_pin, from_type)) = editor.connecting_from {
        if let Some(cursor) = pointer_pos {
            if let Some(&(start_pt, _)) = out_pin_pos.get(&(from_node, from_pin)) {
                let pts = bezier_points(start_pt, cursor);
                canvas_ui.painter().add(CubicBezierShape::from_points_stroke(
                    pts,
                    false,
                    Color32::TRANSPARENT,
                    Stroke::new(2.4_f32, pin_color(from_type)),
                ));
            }
            if pointer_released {
                let mut best_target: Option<(u64, u8)> = None;
                let mut best_d2 = 16.0_f32 * 16.0_f32;
                for (&(to_node, to_pin), &(pt, to_type)) in &in_pin_pos {
                    if to_type == from_type && to_node != from_node {
                        let d2 = (pt.x - cursor.x).powi(2) + (pt.y - cursor.y).powi(2);
                        if d2 < best_d2 {
                            best_d2 = d2;
                            best_target = Some((to_node, to_pin));
                        }
                    }
                }
                if let Some((to_node, to_pin)) = best_target {
                    graph.connect(from_node, from_pin, to_node, to_pin, from_type == PinType::Bool);
                }
                editor.connecting_from = None;
            }
        } else if pointer_released {
            editor.connecting_from = None;
        }
    }

    // Render all saved Bezier links & allow click/right-click on wire to disconnect
    let mut remove_link_idx: Option<usize> = None;
    let clicked_canvas = canvas_resp.clicked() || canvas_resp.secondary_clicked();
    for (li, link) in graph.links.iter().enumerate() {
        let Some(&(p0, ptype)) = out_pin_pos.get(&(link.from_node, link.from_pin)) else {
            continue;
        };
        let Some(&(p3, _)) = in_pin_pos.get(&(link.to_node, link.to_pin)) else {
            continue;
        };
        let pts = bezier_points(p0, p3);
        let hovered = pointer_pos
            .is_some_and(|m| canvas_rect.contains(m) && dist_to_bezier_sq(pts, m) <= 8.5_f32.powi(2));
        let col = if hovered {
            Color32::from_rgb(255, 195, 70)
        } else {
            pin_color(ptype)
        };
        canvas_ui.painter().add(CubicBezierShape::from_points_stroke(
            pts,
            false,
            Color32::TRANSPARENT,
            Stroke::new(if hovered { 3.2_f32 } else { 2.2_f32 }, col),
        ));
        if hovered && clicked_canvas {
            remove_link_idx = Some(li);
        }
    }
    if let Some(li) = remove_link_idx {
        graph.links.remove(li);
        editor.open_menu_pos = None;
    }

    // Right-click canvas spawn popup
    if let (Some(menu_pos), Some(spawn_local)) = (editor.open_menu_pos, editor.context_spawn_pos) {
        let mut close_menu = false;
        egui::Area::new(egui::Id::new("bp_context_spawn_area"))
            .fixed_pos(menu_pos)
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(185.0);
                    ui.horizontal(|ui| {
                        pixel_badge(ui, palette, if is_ru { "Добавить узел" } else { "Add Node" }, palette.accent);
                        if ui.small_button("x").clicked() {
                            close_menu = true;
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                        for (cat_name, items) in node_spawn_catalog(is_ru) {
                            ui.label(egui::RichText::new(cat_name).size(10.0).color(palette.accent).strong());
                            for (label, kind) in items {
                                if ui.selectable_label(false, label).clicked() {
                                    graph.enabled = true;
                                    graph.add_node(spawn_local, kind);
                                    close_menu = true;
                                }
                            }
                        }
                    });
                });
            });
        if close_menu || (ui.ctx().input(|i| i.pointer.primary_clicked()) && !canvas_resp.hovered()) {
            editor.open_menu_pos = None;
        }
    }

    // Footer tip overlay inside canvas bottom-left
    let tip = if is_ru {
        "Перетащить узел: за шапку  |  Соединить: тянуть пин ▶ / ●  |  Удалить провод: клик по линии  |  ПКМ по сетке: новый узел"
    } else {
        "Move node: drag header  |  Connect: drag pin ▶ / ●  |  Delete wire: click wire  |  Right-click grid: Add Node"
    };
    canvas_ui.painter().text(
        pos2(canvas_rect.min.x + 8.0, canvas_rect.max.y - 8.0),
        egui::Align2::LEFT_BOTTOM,
        tip,
        egui::FontId::proportional(10.0),
        Color32::from_rgb(138, 152, 176),
    );
}
