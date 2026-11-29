//! High-performance real-time Chroma Key (solid background removal).
//!
//! Supports:
//!   * Any custom RGB key color (e.g. White, Green, Black, Magenta)
//!   * Adjustable tolerance threshold (Euclidean RGB distance)
//!   * "Contiguous / Flood Fill from borders" mode to protect internal white/keyed details
//!     (e.g. white text "FISH", white teeth, specular highlights)
//!   * Smooth edge feathering with proper Win32 Premultiplied BGRA math

use super::decode::{Frame, FrameSet};
use std::collections::VecDeque;

#[derive(Clone, Debug, PartialEq)]
pub struct ChromaKeyConfig {
    pub enabled: bool,
    pub color_rgb: [u8; 3], // [R, G, B]
    pub tolerance: f32,     // 0.0 .. 1.0 (e.g. 0.15 = 15%)
    pub contiguous: bool,   // true = only flood-fill from border ("Только снаружи")
    pub feather: f32,       // 0.0 .. 0.1 (smooth edge transition)
}

impl Default for ChromaKeyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            color_rgb: [255, 255, 255], // default white
            tolerance: 0.15,
            contiguous: true,
            feather: 0.04,
        }
    }
}

const MAX_RGB_DIST: f32 = 441.67295;

/// Lookup table `255.0 / a` for semi-transparent premultiplied alpha un-premultiplication.
static INV_ALPHA_LUT: [f32; 256] = {
    let mut lut = [0.0f32; 256];
    let mut a = 1usize;
    while a < 256 {
        lut[a] = 255.0 / (a as f32);
        a += 1;
    }
    lut
};

/// Computes squared Euclidean color distance in un-premultiplied 0..255 RGB space.
#[inline(always)]
fn color_dist_sq(b: u8, g: u8, r: u8, a: u8, tr: i32, tg: i32, tb: i32) -> f32 {
    if a == 0 {
        return 0.0;
    }
    if a == 255 {
        let dr = (r as i32) - tr;
        let dg = (g as i32) - tg;
        let db = (b as i32) - tb;
        return (dr * dr + dg * dg + db * db) as f32;
    }
    let inv_a = INV_ALPHA_LUT[a as usize];
    let dr = ((r as f32) * inv_a).min(255.0) - (tr as f32);
    let dg = ((g as f32) * inv_a).min(255.0) - (tg as f32);
    let db = ((b as f32) * inv_a).min(255.0) - (tb as f32);
    dr * dr + dg * dg + db * db
}

/// Applies Chroma Key to all frames in the FrameSet, returning a new FrameSet.
#[allow(dead_code)]
pub fn apply_chroma_key(raw: &FrameSet, cfg: &ChromaKeyConfig) -> FrameSet {
    if !cfg.enabled {
        return raw.clone();
    }

    let frames: Vec<Frame> = raw
        .frames
        .iter()
        .map(|f| apply_to_frame(f, cfg))
        .collect();

    FrameSet {
        frames,
        width: raw.width,
        height: raw.height,
        source: raw.source.clone(),
    }
}

pub fn apply_to_frame(frame: &Frame, cfg: &ChromaKeyConfig) -> Frame {
    let mut out = frame.clone();
    apply_chroma_key_inplace(&mut out.bgra, frame.width as usize, frame.height as usize, cfg);
    out
}

/// Applies Chroma Key directly in-place into an existing BGRA buffer (e.g. GDI DIB section bits or frame buffer).
/// Reuses scratch memory to achieve zero heap allocations per frame during playback.
pub fn apply_chroma_key_inplace(
    bgra: &mut [u8],
    w: usize,
    h: usize,
    cfg: &ChromaKeyConfig,
) {
    let Some(expected_len) = w.checked_mul(h).and_then(|p| p.checked_mul(4)) else {
        return;
    };
    if !cfg.enabled || w == 0 || h == 0 || bgra.len() < expected_len {
        return;
    }

    let total = w * h;
    let tr = cfg.color_rgb[0] as i32;
    let tg = cfg.color_rgb[1] as i32;
    let tb = cfg.color_rgb[2] as i32;
    let tol = if cfg.tolerance.is_nan() { 0.15 } else { cfg.tolerance.clamp(0.001, 1.0) };
    let feather = if cfg.feather.is_nan() { 0.04 } else { cfg.feather.max(0.001) };
    let tol_px = tol * MAX_RGB_DIST;
    let tol_sq = tol_px * tol_px;
    let outer_px = (tol + feather) * MAX_RGB_DIST;
    let outer_sq = outer_px * outer_px;

    if !cfg.contiguous {
        // Global mode: remove all matching pixels across the whole image (no sqrt unless in feather band)
        for px in bgra[..expected_len].chunks_exact_mut(4) {
            let a = px[3];
            if a == 0 {
                continue;
            }
            let d_sq = color_dist_sq(px[0], px[1], px[2], a, tr, tg, tb);
            if d_sq <= tol_sq {
                px[0] = 0;
                px[1] = 0;
                px[2] = 0;
                px[3] = 0;
            } else if d_sq < outer_sq {
                let d = d_sq.sqrt() / MAX_RGB_DIST;
                let factor = ((d - tol) / feather).clamp(0.0, 1.0);
                let new_a = ((a as f32) * factor).round() as u8;
                px[0] = ((px[0] as f32) * factor).round() as u8;
                px[1] = ((px[1] as f32) * factor).round() as u8;
                px[2] = ((px[2] as f32) * factor).round() as u8;
                px[3] = new_a;
            }
        }
        return;
    }

    // Contiguous mode: Flood Fill (BFS) starting strictly from the outer borders.
    // Thread-local scratch buffers to avoid heap allocation churn on every frame.
    thread_local! {
        static SCRATCH: std::cell::RefCell<(Vec<u8>, VecDeque<u32>)> =
            const { std::cell::RefCell::new((Vec::new(), VecDeque::new())) };
    }

    SCRATCH.with(|scratch| {
        let (ref mut status, ref mut queue) = *scratch.borrow_mut();
        status.clear();
        status.resize(total, 0); // bit 0 = visited, bit 1 = is_bg
        queue.clear();

        let check_and_enqueue = |idx: usize,
                                 q: &mut VecDeque<u32>,
                                 st: &mut [u8]| {
            if (st[idx] & 1) != 0 {
                return;
            }
            st[idx] |= 1;
            let offset = idx * 4;
            let a = bgra[offset + 3];
            if a == 0 || color_dist_sq(bgra[offset], bgra[offset + 1], bgra[offset + 2], a, tr, tg, tb) <= tol_sq {
                st[idx] |= 2;
                q.push_back(idx as u32);
            }
        };

        // Border rows (top & bottom)
        for x in 0..w {
            check_and_enqueue(x, queue, status);
            check_and_enqueue((h - 1) * w + x, queue, status);
        }
        // Border columns (left & right)
        for y in 0..h {
            check_and_enqueue(y * w, queue, status);
            check_and_enqueue(y * w + (w - 1), queue, status);
        }

        // 4-way BFS expansion (without sqrt or modulo divisions per neighbor check)
        while let Some(idx_u32) = queue.pop_front() {
            let idx = idx_u32 as usize;
            let x = idx % w;
            let y = idx / w;

            if x > 0 {
                check_and_enqueue(idx - 1, queue, status);
            }
            if x + 1 < w {
                check_and_enqueue(idx + 1, queue, status);
            }
            if y > 0 {
                check_and_enqueue(idx - w, queue, status);
            }
            if y + 1 < h {
                check_and_enqueue(idx + w, queue, status);
            }
        }

        // Apply transparency to connected background and feather boundary pixels (zero divisions)
        for y in 0..h {
            let row_base = y * w;
            for x in 0..w {
                let idx = row_base + x;
                let offset = idx * 4;
                if (status[idx] & 2) != 0 {
                    bgra[offset] = 0;
                    bgra[offset + 1] = 0;
                    bgra[offset + 2] = 0;
                    bgra[offset + 3] = 0;
                } else {
                    let touches_bg = (x > 0 && (status[idx - 1] & 2) != 0)
                        || (x + 1 < w && (status[idx + 1] & 2) != 0)
                        || (y > 0 && (status[idx - w] & 2) != 0)
                        || (y + 1 < h && (status[idx + w] & 2) != 0);

                    if touches_bg {
                        let a = bgra[offset + 3];
                        if a > 0 {
                            let d_sq = color_dist_sq(bgra[offset], bgra[offset + 1], bgra[offset + 2], a, tr, tg, tb);
                            if d_sq < outer_sq {
                                let d = d_sq.sqrt() / MAX_RGB_DIST;
                                let factor = ((d - tol) / feather).clamp(0.0, 1.0);
                                let new_a = ((a as f32) * factor).round() as u8;
                                bgra[offset] = ((bgra[offset] as f32) * factor).round() as u8;
                                bgra[offset + 1] = ((bgra[offset + 1] as f32) * factor).round() as u8;
                                bgra[offset + 2] = ((bgra[offset + 2] as f32) * factor).round() as u8;
                                bgra[offset + 3] = new_a;
                            }
                        }
                    }
                }
            }
        }
    });
}
