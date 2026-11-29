//! Custom procedural retro widgets: 3D-bevel buttons, cards, sliders, and tooltips.

use egui::{pos2, vec2, Color32, Rect};

use super::icons::PixelIcon;
use super::theme::{draw_pixel_bevel, snap_rect, PixelPalette};

/// A tactile 3D-bevel button with press-in (+1, +1) offset.
pub fn pixel_button(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    icon: Option<&PixelIcon>,
    text: Option<&str>,
    min_size: egui::Vec2,
) -> egui::Response {
    let required_w = match (icon, text) {
        (Some(_), Some(txt)) => {
            let galley = ui.painter().layout_no_wrap(
                txt.to_string(),
                egui::FontId::proportional(13.0),
                palette.text_primary,
            );
            galley.rect.width() + 16.0 + 6.0 + 16.0
        }
        (None, Some(txt)) => {
            let galley = ui.painter().layout_no_wrap(
                txt.to_string(),
                egui::FontId::proportional(13.0),
                palette.text_primary,
            );
            galley.rect.width() + 16.0
        }
        (Some(_), None) => 20.0,
        _ => min_size.x,
    };
    let final_size = vec2(min_size.x.max(required_w), min_size.y);
    let (rect, response) = ui.allocate_exact_size(final_size, egui::Sense::click());

    if ui.is_rect_visible(rect) {
        let is_pressed = response.is_pointer_button_down_on();
        let is_hovered = response.hovered();

        let bg = if !ui.is_enabled() {
            palette.bg_base
        } else if is_pressed {
            palette.bg_sunken
        } else if is_hovered {
            Color32::from_rgb(
                palette.bg_surface.r().saturating_add(12),
                palette.bg_surface.g().saturating_add(12),
                palette.bg_surface.b().saturating_add(14),
            )
        } else {
            palette.bg_surface
        };

        let highlight = if !ui.is_enabled() {
            palette.border_dark
        } else if is_hovered && !is_pressed {
            palette.accent_hover
        } else {
            palette.bevel_highlight
        };

        let painter = ui.painter();
        let r = snap_rect(rect);

        // Fill background
        painter.rect_filled(r, 0.0, bg);

        // Draw 3D Bevel
        draw_pixel_bevel(painter, r, highlight, palette.bevel_shadow, is_pressed);

        // Content offset when pressed (+1, +1)
        let offset = if is_pressed { vec2(1.0, 1.0) } else { vec2(0.0, 0.0) };

        match (icon, text) {
            (Some(ic), Some(txt)) => {
                let galley = painter.layout_no_wrap(
                    txt.to_string(),
                    egui::FontId::proportional(13.0),
                    if is_hovered { palette.text_primary } else { palette.text_secondary },
                );
                let spacing = 6.0;
                let total_content_w = 16.0 + spacing + galley.rect.width();
                let start_x = r.min.x + (r.width() - total_content_w) / 2.0 + offset.x;
                let icon_pos = pos2(start_x, r.min.y + (r.height() - 16.0) / 2.0 + offset.y);
                let icon_color = if is_pressed {
                    palette.accent
                } else if is_hovered {
                    palette.text_primary
                } else {
                    palette.text_secondary
                };
                ic.draw(painter, icon_pos, icon_color, 1.0);

                let text_pos = pos2(
                    start_x + 16.0 + spacing,
                    r.min.y + (r.height() - galley.rect.height()) / 2.0 + offset.y,
                );
                painter.galley_with_override_text_color(
                    text_pos,
                    galley,
                    if is_hovered { palette.text_primary } else { palette.text_secondary },
                );
            }
            (Some(ic), None) => {
                let icon_pos = pos2(
                    r.min.x + (r.width() - 16.0) / 2.0 + offset.x,
                    r.min.y + (r.height() - 16.0) / 2.0 + offset.y,
                );
                let icon_color = if is_pressed {
                    palette.accent
                } else if is_hovered {
                    palette.text_primary
                } else {
                    palette.text_secondary
                };
                ic.draw(painter, icon_pos, icon_color, 1.0);
            }
            (None, Some(txt)) => {
                let text_color = if is_hovered {
                    palette.text_primary
                } else {
                    palette.text_secondary
                };
                let text_pos = pos2(r.center().x + offset.x, r.center().y + offset.y);
                painter.text(
                    text_pos,
                    egui::Align2::CENTER_CENTER,
                    txt,
                    egui::FontId::proportional(13.0),
                    text_color,
                );
            }
            (None, None) => {}
        }
    }

    response
}

/// Draws an authentic 6x6 pixel hardware LED indicator with a specular lens highlight.
pub fn draw_pixel_led(painter: &egui::Painter, center: egui::Pos2, is_on: bool, palette: &PixelPalette) {
    let x = center.x.round() - 3.0;
    let y = center.y.round() - 3.0;

    // Dark sunken bezel (socket)
    painter.rect_filled(Rect::from_min_size(pos2(x - 1.0, y - 1.0), vec2(8.0, 8.0)), 0.0, palette.border_dark);

    // Subtle ambient glow when on
    if is_on {
        painter.rect_stroke(
            Rect::from_min_size(pos2(x - 2.0, y - 2.0), vec2(10.0, 10.0)),
            0.0,
            (1.0, Color32::from_rgba_unmultiplied(palette.led_active.r(), palette.led_active.g(), palette.led_active.b(), 60)),
            egui::StrokeKind::Middle,
        );
    }

    // Body
    let (body_color, highlight_color, shadow_color) = if is_on {
        let r = palette.led_active.r();
        let g = palette.led_active.g();
        let b = palette.led_active.b();
        (
            palette.led_active,
            Color32::from_rgb(
                r.saturating_add(60),
                g.saturating_add(60),
                b.saturating_add(60),
            ),
            Color32::from_rgb(
                (r as f32 * 0.4) as u8,
                (g as f32 * 0.4) as u8,
                (b as f32 * 0.4) as u8,
            ),
        )
    } else {
        let r = palette.led_inactive.r();
        let g = palette.led_inactive.g();
        let b = palette.led_inactive.b();
        (
            palette.led_inactive,
            Color32::from_rgb(
                r.saturating_add(30),
                g.saturating_add(30),
                b.saturating_add(30),
            ),
            Color32::from_rgb(
                (r as f32 * 0.4) as u8,
                (g as f32 * 0.4) as u8,
                (b as f32 * 0.4) as u8,
            ),
        )
    };

    painter.rect_filled(Rect::from_min_size(pos2(x, y), vec2(6.0, 6.0)), 0.0, body_color);

    // Specular highlight (top-left 2x2)
    painter.rect_filled(Rect::from_min_size(pos2(x + 1.0, y + 1.0), vec2(2.0, 2.0)), 0.0, highlight_color);

    // Bottom-right shadow
    painter.rect_filled(Rect::from_min_size(pos2(x + 4.0, y + 4.0), vec2(2.0, 2.0)), 0.0, shadow_color);
}

/// A retro 2-tier full-width trackbar: Line 1 has Label left & Value right; Line 2 has full-width sunken track.
pub fn pixel_slider(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    value: &mut f64,
    min: f64,
    max: f64,
    label: &str,
    unit: &str,
) -> bool {
    let mut changed = false;
    let total_width = ui.available_width().max(120.0);
    let height = 34.0;
    let (rect, response) = ui.allocate_exact_size(vec2(total_width, height), egui::Sense::click_and_drag());

    let painter = ui.painter();
    let r = snap_rect(rect);

    // Track is positioned on row 2 (spans full card width with 4px margin)
    let track_x = r.min.x + 4.0;
    let track_w = (r.width() - 8.0).max(40.0);
    let track_y = r.min.y + 20.0;
    let track_rect = Rect::from_min_size(pos2(track_x, track_y), vec2(track_w, 4.0));

    let span = max - min;
    // Handle drag/click interaction
    if span.abs() > f64::EPSILON && (response.dragged() || response.clicked()) {
        if let Some(mouse_pos) = response.interact_pointer_pos() {
            let normalized = ((mouse_pos.x - track_x) / track_w).clamp(0.0, 1.0) as f64;
            let new_val = min + normalized * span;
            if (*value - new_val).abs() > 0.001 {
                *value = new_val;
                changed = true;
            }
        }
    }

    // Scroll wheel support only when Shift is held so scrolling the card grid never mutates sliders
    if span.abs() > f64::EPSILON && response.hovered() && ui.input(|i| i.modifiers.shift) {
        let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y);
        if scroll_delta != 0.0 {
            let step = span * 0.05;
            let new_val = (*value + (scroll_delta.signum() as f64) * step).clamp(min, max);
            if (*value - new_val).abs() > 0.001 {
                *value = new_val;
                changed = true;
            }
        }
    }

    if ui.is_rect_visible(r) {
        // Row 1: Label left
        painter.text(
            pos2(r.min.x, r.min.y + 1.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(12.0),
            palette.text_secondary,
        );

        // Row 1: Value right
        let val_str = format!("{:.0}{}", *value, unit);
        painter.text(
            pos2(r.max.x, r.min.y + 1.0),
            egui::Align2::RIGHT_TOP,
            val_str,
            egui::FontId::proportional(12.0),
            palette.text_primary,
        );

        // Row 2: Sunken track groove
        painter.rect_filled(track_rect, 0.0, palette.bg_sunken);
        draw_pixel_bevel(painter, track_rect, palette.bevel_highlight, palette.bevel_shadow, true);

        // Thumb position (clamped inside track bounds so thumb never overhangs rect)
        let norm = if span.abs() > f64::EPSILON {
            ((*value - min) / span).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let thumb_center_x = (track_x + norm * track_w).clamp(track_x + 5.0, track_x + track_w - 5.0);
        let thumb_rect = Rect::from_center_size(pos2(thumb_center_x, track_y + 2.0), vec2(10.0, 14.0));
        let thumb_snap = snap_rect(thumb_rect);

        // Draw chunky thumb
        painter.rect_filled(thumb_snap, 0.0, palette.bg_surface);
        draw_pixel_bevel(painter, thumb_snap, palette.bevel_highlight, palette.bevel_shadow, false);

        // Center grip line (1px)
        painter.vline(
            thumb_snap.center().x,
            thumb_snap.min.y + 2.0..=thumb_snap.max.y - 2.0,
            (1.0, palette.bevel_shadow),
        );
    }

    changed
}

/// A retro popup tooltip with a 1px border and hard drop shadow (+2, +2 px) without gaussian blur.
pub fn draw_pixel_tooltip(painter: &egui::Painter, rect: Rect, palette: &PixelPalette) {
    let r = snap_rect(rect);

    // Hard drop shadow
    let shadow_rect = Rect::from_min_max(pos2(r.min.x + 2.0, r.min.y + 2.0), pos2(r.max.x + 2.0, r.max.y + 2.0));
    painter.rect_filled(shadow_rect, 0.0, Color32::from_black_alpha(180));

    // Card background
    painter.rect_filled(r, 0.0, palette.bg_surface);

    // Border
    draw_pixel_bevel(painter, r, palette.bevel_highlight, palette.bevel_shadow, false);
}

/// A crisp pixel-art checkbox with tactile 3D bevel and checkmark.
pub fn pixel_checkbox(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    checked: &mut bool,
    label: &str,
) -> bool {
    let mut changed = false;
    let box_size = vec2(14.0, 14.0);
    let spacing = 6.0;
    let galley = if ui.layout().main_dir() == egui::Direction::TopDown {
        let max_text_w = (ui.available_width() - box_size.x - spacing).max(120.0);
        ui.painter().layout(
            label.to_string(),
            egui::FontId::proportional(13.0),
            palette.text_primary,
            max_text_w,
        )
    } else {
        ui.painter().layout_no_wrap(
            label.to_string(),
            egui::FontId::proportional(13.0),
            palette.text_primary,
        )
    };
    let total_w = box_size.x + spacing + galley.rect.width();
    let total_h = box_size.y.max(galley.rect.height());

    let (rect, response) = ui.allocate_exact_size(vec2(total_w, total_h), egui::Sense::click());
    if response.clicked() {
        *checked = !*checked;
        changed = true;
    }

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let box_rect = Rect::from_min_size(
            pos2(rect.min.x, rect.min.y + (total_h - box_size.y) / 2.0),
            box_size,
        );
        let b = snap_rect(box_rect);

        // Sunken box background
        painter.rect_filled(b, 0.0, palette.bg_sunken);
        draw_pixel_bevel(painter, b, palette.bevel_highlight, palette.bevel_shadow, true);

        // Checkmark
        if *checked {
            let tick_color = palette.accent;
            let origin = b.min;
            painter.rect_filled(Rect::from_min_size(pos2(origin.x + 3.0, origin.y + 6.0), vec2(2.0, 3.0)), 0.0, tick_color);
            painter.rect_filled(Rect::from_min_size(pos2(origin.x + 5.0, origin.y + 8.0), vec2(2.0, 3.0)), 0.0, tick_color);
            painter.rect_filled(Rect::from_min_size(pos2(origin.x + 7.0, origin.y + 5.0), vec2(2.0, 3.0)), 0.0, tick_color);
            painter.rect_filled(Rect::from_min_size(pos2(origin.x + 9.0, origin.y + 3.0), vec2(2.0, 3.0)), 0.0, tick_color);
        }

        // Label text
        let text_color = if response.hovered() {
            palette.text_primary
        } else {
            palette.text_secondary
        };
        let text_pos = pos2(rect.min.x + box_size.x + spacing, rect.min.y + (total_h - galley.rect.height()) / 2.0);
        painter.galley_with_override_text_color(text_pos, galley, text_color);
    }

    changed
}

/// A retro tab selector button with underline and highlight.
pub fn pixel_tab_button(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    text: &str,
    is_active: bool,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::proportional(13.0),
        if is_active { palette.text_primary } else { palette.text_secondary },
    );
    let size = vec2(galley.rect.width() + 16.0, 26.0);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let r = snap_rect(rect);

        if is_active {
            // Flat active tab with crisp accent underline
            painter.rect_filled(
                Rect::from_min_size(pos2(r.min.x + 2.0, r.max.y - 2.0), vec2(r.width() - 4.0, 2.0)),
                0.0,
                palette.accent,
            );
        } else if response.hovered() {
            painter.rect_filled(r, 0.0, palette.bg_sunken);
        }

        let text_pos = pos2(r.center().x, r.center().y - 1.0);
        painter.text(
            text_pos,
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::proportional(13.0),
            if is_active { palette.text_primary } else { palette.text_secondary },
        );
    }

    response
}

/// A sunken badge (e.g. format tag or counter pill).
pub fn pixel_badge(
    ui: &mut egui::Ui,
    palette: &PixelPalette,
    text: &str,
    color: Color32,
) {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::monospace(10.0),
        color,
    );
    let size = vec2(galley.rect.width() + 8.0, 16.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let r = snap_rect(rect);
        painter.rect_filled(r, 0.0, palette.bg_sunken);
        draw_pixel_bevel(painter, r, palette.bevel_highlight, palette.bevel_shadow, true);

        let text_pos = pos2(r.center().x, r.center().y);
        painter.text(
            text_pos,
            egui::Align2::CENTER_CENTER,
            text,
            egui::FontId::monospace(10.0),
            color,
        );
    }
}
