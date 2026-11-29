//! Retro pixel-art theming, color palettes, and procedural 3D bevels.

use egui::{pos2, Color32, Rect};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeKind {
    #[default]
    DarkRetro,
    ClassicWin95,
    GameBoy,
    CyberpunkNeon,
    AmberTerminal,
    NordFrost,
}

impl ThemeKind {
    pub const ALL: [ThemeKind; 6] = [
        ThemeKind::DarkRetro,
        ThemeKind::ClassicWin95,
        ThemeKind::GameBoy,
        ThemeKind::CyberpunkNeon,
        ThemeKind::AmberTerminal,
        ThemeKind::NordFrost,
    ];

    pub fn name_en(&self) -> &'static str {
        match self {
            ThemeKind::DarkRetro => "Dark Retro",
            ThemeKind::ClassicWin95 => "Classic Win95",
            ThemeKind::GameBoy => "GameBoy 1989",
            ThemeKind::CyberpunkNeon => "Cyberpunk Neon",
            ThemeKind::AmberTerminal => "Amber Terminal",
            ThemeKind::NordFrost => "Nord Frost",
        }
    }

    pub fn name_ru(&self) -> &'static str {
        match self {
            ThemeKind::DarkRetro => "Тёмное ретро",
            ThemeKind::ClassicWin95 => "Классика Win95",
            ThemeKind::GameBoy => "Геймбой 1989",
            ThemeKind::CyberpunkNeon => "Киберпанк неон",
            ThemeKind::AmberTerminal => "Янтарный терминал",
            ThemeKind::NordFrost => "Норд фрост",
        }
    }

    pub fn palette(&self) -> PixelPalette {
        match self {
            ThemeKind::DarkRetro => PixelPalette {
                bg_base: Color32::from_rgb(22, 24, 31),
                bg_surface: Color32::from_rgb(35, 39, 51),
                bg_sunken: Color32::from_rgb(14, 16, 21),
                bevel_highlight: Color32::from_rgb(139, 155, 180),
                bevel_shadow: Color32::from_rgb(26, 28, 35),
                text_primary: Color32::from_rgb(240, 246, 252),
                text_secondary: Color32::from_rgb(142, 154, 175),
                accent: Color32::from_rgb(46, 213, 115),
                accent_hover: Color32::from_rgb(123, 237, 159),
                danger: Color32::from_rgb(255, 71, 87),
                led_active: Color32::from_rgb(46, 213, 115),
                led_inactive: Color32::from_rgb(128, 136, 152),
                border_dark: Color32::from_rgb(14, 16, 21),
            },
            ThemeKind::ClassicWin95 => PixelPalette {
                bg_base: Color32::from_rgb(192, 192, 192),
                bg_surface: Color32::from_rgb(212, 212, 212),
                bg_sunken: Color32::from_rgb(255, 255, 255),
                bevel_highlight: Color32::from_rgb(255, 255, 255),
                bevel_shadow: Color32::from_rgb(128, 128, 128),
                text_primary: Color32::from_rgb(0, 0, 0),
                text_secondary: Color32::from_rgb(64, 64, 64),
                accent: Color32::from_rgb(0, 0, 128),
                accent_hover: Color32::from_rgb(16, 54, 150),
                danger: Color32::from_rgb(180, 0, 0),
                led_active: Color32::from_rgb(0, 180, 0),
                led_inactive: Color32::from_rgb(128, 128, 128),
                border_dark: Color32::from_rgb(64, 64, 64),
            },
            ThemeKind::GameBoy => PixelPalette {
                bg_base: Color32::from_rgb(155, 188, 15),
                bg_surface: Color32::from_rgb(139, 172, 15),
                bg_sunken: Color32::from_rgb(48, 98, 48),
                bevel_highlight: Color32::from_rgb(175, 208, 30),
                bevel_shadow: Color32::from_rgb(48, 98, 48),
                text_primary: Color32::from_rgb(15, 56, 15),
                text_secondary: Color32::from_rgb(48, 98, 48),
                accent: Color32::from_rgb(15, 56, 15),
                accent_hover: Color32::from_rgb(30, 80, 30),
                danger: Color32::from_rgb(80, 20, 20),
                led_active: Color32::from_rgb(15, 56, 15),
                led_inactive: Color32::from_rgb(70, 110, 40),
                border_dark: Color32::from_rgb(15, 56, 15),
            },
            ThemeKind::CyberpunkNeon => PixelPalette {
                bg_base: Color32::from_rgb(24, 8, 38),
                bg_surface: Color32::from_rgb(45, 18, 69),
                bg_sunken: Color32::from_rgb(12, 4, 20),
                bevel_highlight: Color32::from_rgb(255, 42, 109),
                bevel_shadow: Color32::from_rgb(5, 217, 232),
                text_primary: Color32::from_rgb(255, 240, 255),
                text_secondary: Color32::from_rgb(180, 140, 210),
                accent: Color32::from_rgb(5, 217, 232),
                accent_hover: Color32::from_rgb(255, 42, 109),
                danger: Color32::from_rgb(255, 42, 109),
                led_active: Color32::from_rgb(5, 217, 232),
                led_inactive: Color32::from_rgb(60, 25, 90),
                border_dark: Color32::from_rgb(10, 2, 18),
            },
            ThemeKind::AmberTerminal => PixelPalette {
                bg_base: Color32::from_rgb(12, 8, 0),
                bg_surface: Color32::from_rgb(28, 18, 0),
                bg_sunken: Color32::from_rgb(4, 2, 0),
                bevel_highlight: Color32::from_rgb(255, 176, 0),
                bevel_shadow: Color32::from_rgb(120, 70, 0),
                text_primary: Color32::from_rgb(255, 204, 0),
                text_secondary: Color32::from_rgb(180, 120, 0),
                accent: Color32::from_rgb(255, 176, 0),
                accent_hover: Color32::from_rgb(255, 220, 60),
                danger: Color32::from_rgb(220, 80, 0),
                led_active: Color32::from_rgb(255, 204, 0),
                led_inactive: Color32::from_rgb(60, 40, 0),
                border_dark: Color32::from_rgb(255, 140, 0),
            },
            ThemeKind::NordFrost => PixelPalette {
                bg_base: Color32::from_rgb(36, 41, 51),
                bg_surface: Color32::from_rgb(46, 52, 64),
                bg_sunken: Color32::from_rgb(26, 30, 38),
                bevel_highlight: Color32::from_rgb(136, 192, 208),
                bevel_shadow: Color32::from_rgb(30, 34, 42),
                text_primary: Color32::from_rgb(236, 239, 244),
                text_secondary: Color32::from_rgb(140, 150, 170),
                accent: Color32::from_rgb(136, 192, 208),
                accent_hover: Color32::from_rgb(143, 188, 187),
                danger: Color32::from_rgb(191, 97, 106),
                led_active: Color32::from_rgb(163, 190, 140),
                led_inactive: Color32::from_rgb(76, 86, 106),
                border_dark: Color32::from_rgb(20, 24, 30),
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PixelPalette {
    pub bg_base: Color32,
    pub bg_surface: Color32,
    pub bg_sunken: Color32,
    pub bevel_highlight: Color32,
    pub bevel_shadow: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub danger: Color32,
    pub led_active: Color32,
    pub led_inactive: Color32,
    pub border_dark: Color32,
}

/// Snaps floating-point UI rects to exact integer screen boundaries.
#[inline]
pub fn snap_rect(rect: Rect) -> Rect {
    Rect::from_min_max(
        pos2(rect.min.x.round(), rect.min.y.round()),
        pos2(rect.max.x.round(), rect.max.y.round()),
    )
}

/// Draws an authentic retro 3D bevel frame (1 px border).
/// When `sunken` is true, the light and dark borders are inverted (concave/pressed state).
pub fn draw_pixel_bevel(
    painter: &egui::Painter,
    rect: Rect,
    highlight: Color32,
    shadow: Color32,
    sunken: bool,
) {
    let r = snap_rect(rect);
    let (top_left, bottom_right) = if sunken {
        (shadow, highlight)
    } else {
        (highlight, shadow)
    };

    // Top horizontal edge (including top-left pixel)
    painter.rect_filled(
        Rect::from_min_max(r.min, pos2(r.max.x - 1.0, r.min.y + 1.0)),
        0.0,
        top_left,
    );
    // Left vertical edge (below top-left, down to bottom-left)
    painter.rect_filled(
        Rect::from_min_max(pos2(r.min.x, r.min.y + 1.0), pos2(r.min.x + 1.0, r.max.y - 1.0)),
        0.0,
        top_left,
    );
    // Bottom horizontal edge (including bottom-right pixel)
    painter.rect_filled(
        Rect::from_min_max(pos2(r.min.x, r.max.y - 1.0), r.max),
        0.0,
        bottom_right,
    );
    // Right vertical edge (down to bottom-right)
    painter.rect_filled(
        Rect::from_min_max(pos2(r.max.x - 1.0, r.min.y), pos2(r.max.x, r.max.y - 1.0)),
        0.0,
        bottom_right,
    );
}

/// Configures egui context for crisp, non-blurred pixel rendering.
pub fn apply_pixel_style(ctx: &egui::Context, palette: &PixelPalette) {
    ctx.tessellation_options_mut(|opt| {
        opt.feathering = false;              // Disable edge anti-aliasing blur
        opt.round_text_to_pixels = true;    // Snap text glyphs to pixel boundaries
    });

    let is_dark = palette.bg_base.r() < 150 && palette.bg_base.g() < 150;
    let mut visuals = if is_dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.override_text_color = Some(palette.text_primary);
    visuals.dark_mode = is_dark;
    visuals.panel_fill = palette.bg_base;
    visuals.window_fill = palette.bg_surface;
    visuals.faint_bg_color = palette.bg_sunken;
    visuals.extreme_bg_color = palette.bg_sunken;

    // Hard corners
    visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::ZERO;
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
    visuals.widgets.active.corner_radius = egui::CornerRadius::ZERO;
    visuals.widgets.open.corner_radius = egui::CornerRadius::ZERO;
    visuals.window_corner_radius = egui::CornerRadius::ZERO;

    // Borders
    visuals.widgets.noninteractive.bg_fill = palette.bg_surface;
    visuals.widgets.inactive.bg_fill = palette.bg_surface;
    visuals.widgets.hovered.bg_fill = palette.bg_surface;
    visuals.widgets.active.bg_fill = palette.bg_sunken;

    ctx.set_visuals(visuals);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_six_themes_palette_validity() {
        let themes = [
            ThemeKind::DarkRetro,
            ThemeKind::ClassicWin95,
            ThemeKind::GameBoy,
            ThemeKind::CyberpunkNeon,
            ThemeKind::AmberTerminal,
            ThemeKind::NordFrost,
        ];

        for theme in themes {
            let p = theme.palette();
            // Verify colors are non-default and have non-zero alpha
            assert_eq!(p.bg_base.a(), 255);
            assert_eq!(p.bg_surface.a(), 255);
            assert_eq!(p.bg_sunken.a(), 255);
            assert_eq!(p.bevel_highlight.a(), 255);
            assert_eq!(p.bevel_shadow.a(), 255);
            assert_eq!(p.accent.a(), 255);
            assert_eq!(p.text_primary.a(), 255);
            assert_eq!(p.text_secondary.a(), 255);
            assert_eq!(p.led_active.a(), 255);
            assert_eq!(p.led_inactive.a(), 255);
        }
    }

    #[test]
    fn test_snap_rect_integer_boundaries() {
        let r = Rect::from_min_max(pos2(10.3, 15.7), pos2(100.8, 200.2));
        let snapped = snap_rect(r);
        assert_eq!(snapped.min.x, 10.0);
        assert_eq!(snapped.min.y, 16.0);
        assert_eq!(snapped.max.x, 101.0);
        assert_eq!(snapped.max.y, 200.0);
    }
}
