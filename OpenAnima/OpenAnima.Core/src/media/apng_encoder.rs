//! High-performance APNG encoder with 5-stage optimization pipeline:
//! 1. Frame coalescing & FPS downsampling
//! 2. Bilinear spatial downscaling
//! 3. Chroma key background removal (optional)
//! 4. Dirty-alpha zeroing for maximum DEFLATE compression
//! 5. Inter-frame difference bounding-box subframe encoding (fcTL / fdAT)

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use super::chroma::{apply_chroma_key_inplace, ChromaKeyConfig};
use super::resample::resample_bilinear_into;
use super::wmf::WmfVideoDecoder;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct ConversionOptions {
    pub target_fps: u32,          // e.g. 15, 20, 24, 30 (default 20)
    pub max_dimension: u32,       // e.g. 384, 512 (0 = keep original)
    pub chroma_key: ChromaKeyConfig,
    pub auto_chroma_color: bool,
    #[allow(dead_code)]
    pub quality_level: u8,        // Compression level 1..9 (default 6)
}

impl Default for ConversionOptions {
    fn default() -> Self {
        Self {
            target_fps: 20,
            max_dimension: 384,
            chroma_key: ChromaKeyConfig::default(),
            auto_chroma_color: false,
            quality_level: 6,
        }
    }
}

fn detect_corner_bg_rgb(bgra: &[u8], w: u32, h: u32) -> [u8; 3] {
    if w == 0 || h == 0 || bgra.len() < (w as usize) * (h as usize) * 4 {
        return [255, 255, 255];
    }
    let w_usize = w as usize;
    let max_x = w_usize - 1;
    let max_y = (h as usize) - 1;
    let ix = (w_usize / 25).min(max_x / 2);
    let iy = ((h as usize) / 25).min(max_y / 2);
    let pts = [
        (0, 0),
        (max_x, 0),
        (0, max_y),
        (max_x, max_y),
        (ix, iy),
        (max_x.saturating_sub(ix), iy),
        (ix, max_y.saturating_sub(iy)),
        (max_x.saturating_sub(ix), max_y.saturating_sub(iy)),
    ];
    let mut rs = Vec::with_capacity(pts.len());
    let mut gs = Vec::with_capacity(pts.len());
    let mut bs = Vec::with_capacity(pts.len());
    for (x, y) in pts {
        let off = (y * w_usize + x) * 4;
        bs.push(bgra[off]);
        gs.push(bgra[off + 1]);
        rs.push(bgra[off + 2]);
    }
    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    [rs[mid], gs[mid], bs[mid]]
}

pub struct ConversionProgress {
    pub current_frame: usize,
    pub total_frames: usize,
    pub percent: f32,
}

/// Zeroes RGB channels for any pixel where alpha is 0 (or below noise threshold)
/// so that transparent regions compress efficiently with DEFLATE.
pub fn clean_dirty_alpha(rgba: &mut [u8]) {
    for chunk in rgba.chunks_exact_mut(4) {
        if chunk[3] < 4 {
            chunk[0] = 0;
            chunk[1] = 0;
            chunk[2] = 0;
            chunk[3] = 0;
        }
    }
}

/// Calculates the minimal axis-aligned bounding box of differing pixels between two frames.
/// Returns None if frames are identical.
pub fn calculate_diff_box(prev: &[u8], curr: &[u8], width: u32, height: u32) -> Option<Rect> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|p| p.checked_mul(4))?;
    if prev.len() != curr.len() || prev.len() != expected {
        return Some(Rect { x: 0, y: 0, width, height });
    }

    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut changed = false;
    let row_bytes = (width as usize) * 4;

    for y in 0..height {
        let row_offset = (y as usize) * row_bytes;
        let prev_row = &prev[row_offset..row_offset + row_bytes];
        let curr_row = &curr[row_offset..row_offset + row_bytes];

        if prev_row == curr_row {
            continue;
        }

        changed = true;
        if y < min_y { min_y = y; }
        if y > max_y { max_y = y; }

        for x in 0..min_x {
            let px = (x as usize) * 4;
            if prev_row[px..px + 4] != curr_row[px..px + 4] {
                min_x = x;
                break;
            }
        }
        for x in (max_x..width).rev() {
            let px = (x as usize) * 4;
            if prev_row[px..px + 4] != curr_row[px..px + 4] {
                max_x = x;
                break;
            }
        }
    }

    if !changed {
        None
    } else {
        Some(Rect {
            x: min_x,
            y: min_y,
            width: max_x - min_x + 1,
            height: max_y - min_y + 1,
        })
    }
}

/// Extracts a rectangular subframe from full-sized RGBA pixel data into a reusable buffer.
pub fn extract_subframe_into(rgba: &[u8], full_width: u32, rect: &Rect, sub: &mut Vec<u8>) {
    sub.clear();
    let needed = (rect.width as usize) * (rect.height as usize) * 4;
    if sub.capacity() < needed {
        sub.reserve(needed - sub.capacity());
    }
    let row_bytes = (rect.width as usize) * 4;
    let full_stride = (full_width as usize) * 4;

    for y in 0..rect.height {
        let src_y = (rect.y + y) as usize;
        let src_offset = src_y * full_stride + (rect.x as usize) * 4;
        sub.extend_from_slice(&rgba[src_offset..src_offset + row_bytes]);
    }
}

/// Extracts a rectangular subframe from full-sized RGBA pixel data.
pub fn extract_subframe(rgba: &[u8], full_width: u32, rect: &Rect) -> Vec<u8> {
    let mut sub = Vec::new();
    extract_subframe_into(rgba, full_width, rect, &mut sub);
    sub
}

/// Converts a 32-bit BGRA buffer to standard straight RGBA in place.
/// When `unpremultiply` is true, divides RGB by alpha for semi-transparent pixels
/// so APNG encodes valid straight-alpha edges without dark premultiplication halos.
pub fn bgra_to_rgba_inplace(buf: &mut [u8], unpremultiply: bool) {
    for px in buf.chunks_exact_mut(4) {
        let b = px[0];
        let g = px[1];
        let r = px[2];
        let a = px[3];
        if !unpremultiply || a == 255 {
            px[0] = r;
            px[1] = g;
            px[2] = b;
        } else if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            let a_u32 = a as u32;
            let half = a_u32 / 2;
            px[0] = (((r as u32) * 255 + half) / a_u32).min(255) as u8;
            px[1] = (((g as u32) * 255 + half) / a_u32).min(255) as u8;
            px[2] = (((b as u32) * 255 + half) / a_u32).min(255) as u8;
        }
    }
}

/// Converts a 32-bit BGRA buffer to standard RGBA in place or into a new buffer.
#[allow(dead_code)]
pub fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    let mut rgba = bgra.to_vec();
    bgra_to_rgba_inplace(&mut rgba, false);
    rgba
}

#[allow(dead_code)]
pub struct FrameItem {
    pub rgba: Vec<u8>,
    pub delay_ms: u16,
}

/// Encodes a sequence of RGBA frames into an optimized APNG file.
#[allow(dead_code)]
pub fn encode_apng(
    frames: Vec<FrameItem>,
    width: u32,
    height: u32,
    out_path: &Path,
) -> Result<(), String> {
    if frames.is_empty() {
        return Err("No frames to encode".to_string());
    }

    let file = File::create(out_path)
        .map_err(|e| format!("Failed to create output file: {:?}", e))?;
    let ref mut w = BufWriter::new(file);

    let mut encoder = png::Encoder::new(w, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_animated(frames.len() as u32, 0)
        .map_err(|e| format!("set_animated failed: {:?}", e))?;

    let mut writer = encoder.write_header()
        .map_err(|e| format!("write_header failed: {:?}", e))?;

    let mut prev_frame: Option<Vec<u8>> = None;

    for (idx, frame) in frames.into_iter().enumerate() {
        let delay_ms = frame.delay_ms.max(10);
        let num = delay_ms;
        let den = 1000;

        if idx == 0 {
            // First frame: must be full canvas
            writer.reset_frame_position()
                .map_err(|e| format!("reset_frame_position failed: {:?}", e))?;
            writer.set_frame_dimension(width, height)
                .map_err(|e| format!("set_frame_dimension failed: {:?}", e))?;
            writer.set_frame_position(0, 0)
                .map_err(|e| format!("set_frame_position failed: {:?}", e))?;
            writer.set_frame_delay(num, den)
                .map_err(|e| format!("set_frame_delay failed: {:?}", e))?;
            writer.set_blend_op(png::BlendOp::Source)
                .map_err(|e| format!("set_blend_op failed: {:?}", e))?;
            writer.set_dispose_op(png::DisposeOp::None)
                .map_err(|e| format!("set_dispose_op failed: {:?}", e))?;

            writer.write_image_data(&frame.rgba)
                .map_err(|e| format!("write_image_data failed: {:?}", e))?;

            prev_frame = Some(frame.rgba);
        } else {
            let prev = prev_frame.as_ref().unwrap();
            let rect = calculate_diff_box(prev, &frame.rgba, width, height)
                .unwrap_or(Rect { x: 0, y: 0, width: 1, height: 1 });

            let sub_data = extract_subframe(&frame.rgba, width, &rect);

            writer.reset_frame_position()
                .map_err(|e| format!("reset_frame_position failed: {:?}", e))?;
            writer.set_frame_dimension(rect.width, rect.height)
                .map_err(|e| format!("set_frame_dimension failed: {:?}", e))?;
            writer.set_frame_position(rect.x, rect.y)
                .map_err(|e| format!("set_frame_position failed: {:?}", e))?;
            writer.set_frame_delay(num, den)
                .map_err(|e| format!("set_frame_delay failed: {:?}", e))?;
            writer.set_blend_op(png::BlendOp::Source)
                .map_err(|e| format!("set_blend_op failed: {:?}", e))?;
            writer.set_dispose_op(png::DisposeOp::None)
                .map_err(|e| format!("set_dispose_op failed: {:?}", e))?;

            writer.write_image_data(&sub_data)
                .map_err(|e| format!("write_image_data failed: {:?}", e))?;

            prev_frame = Some(frame.rgba);
        }
    }

    writer.finish()
        .map_err(|e| format!("writer finish failed: {:?}", e))?;

    Ok(())
}

struct OutputCleanupGuard<'a> {
    path: &'a Path,
    armed: bool,
}

impl<'a> Drop for OutputCleanupGuard<'a> {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

/// Converts an MP4 file to an optimized APNG using WMF decoder and APNG pipeline (streaming mode).
pub fn convert_mp4_to_apng<F>(
    in_path: &Path,
    out_path: &Path,
    options: &ConversionOptions,
    cancel_flag: &std::sync::atomic::AtomicBool,
    mut progress_cb: F,
) -> Result<(), String>
where
    F: FnMut(ConversionProgress),
{
    let mut decoder = WmfVideoDecoder::open(in_path)?;
    let meta = decoder.metadata.clone();

    if meta.width == 0 || meta.height == 0 {
        return Err("Invalid video dimensions (0x0)".to_string());
    }

    // Determine target dimensions
    let (target_w, target_h) = if options.max_dimension > 0 && (meta.width > options.max_dimension || meta.height > options.max_dimension) {
        if meta.width >= meta.height {
            let h = ((meta.height as f64 * options.max_dimension as f64) / meta.width as f64).round() as u32;
            (options.max_dimension, h.max(1))
        } else {
            let w = ((meta.width as f64 * options.max_dimension as f64) / meta.height as f64).round() as u32;
            (w.max(1), options.max_dimension)
        }
    } else {
        (meta.width, meta.height)
    };

    let target_fps = options.target_fps.clamp(5, 60);
    let frame_interval_secs = 1.0 / (target_fps as f64);
    let default_delay_ms = (frame_interval_secs * 1000.0).round().clamp(10.0, 5000.0) as u16;
    let total_est_frames = if meta.duration_secs > 0.0 {
        (meta.duration_secs * target_fps as f64).round() as usize
    } else {
        0
    };

    let mut cleanup_guard = OutputCleanupGuard { path: out_path, armed: true };
    let file = File::create(out_path)
        .map_err(|e| format!("Failed to create output file: {:?}", e))?;

    let mut encoder = png::Encoder::new(BufWriter::new(file), target_w, target_h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(match options.quality_level {
        0..=3 => png::Compression::Fast,
        4..=7 => png::Compression::Default,
        _ => png::Compression::Best,
    });
    // Use generous upper bound so png::Writer never fails with NotAnimated if duration estimation undercounts;
    // acTL.num_frames is patched to the exact written_count after finish().
    encoder.set_animated(500_000, 0)
        .map_err(|e| format!("set_animated failed: {:?}", e))?;

    let mut writer = Some(
        encoder.write_header()
            .map_err(|e| format!("write_header failed: {:?}", e))?,
    );

    let mut written_count = 0u32;
    let mut prev_frame: Vec<u8> = Vec::new();
    let mut sub_scratch: Vec<u8> = Vec::new();
    let mut read_buf: Vec<u8> = Vec::new();
    let target_bytes = (target_w as usize)
        .checked_mul(target_h as usize)
        .and_then(|p| p.checked_mul(4))
        .ok_or_else(|| "Target APNG dimensions overflow".to_string())?;

    let write_frame_to_apng = |frame_rgba: &[u8], delay_ms: u16, writer: &mut png::Writer<BufWriter<File>>, prev: &mut Vec<u8>, sub: &mut Vec<u8>, count: &mut u32| -> Result<(), String> {
        let delay_ms = delay_ms.max(10);
        let num = delay_ms;
        let den = 1000;

        if *count == 0 {
            writer.reset_frame_position()
                .map_err(|e| format!("reset_frame_position failed: {:?}", e))?;
            writer.set_frame_dimension(target_w, target_h)
                .map_err(|e| format!("set_frame_dimension failed: {:?}", e))?;
            writer.set_frame_position(0, 0)
                .map_err(|e| format!("set_frame_position failed: {:?}", e))?;
            writer.set_frame_delay(num, den)
                .map_err(|e| format!("set_frame_delay failed: {:?}", e))?;
            writer.set_blend_op(png::BlendOp::Source)
                .map_err(|e| format!("set_blend_op failed: {:?}", e))?;
            writer.set_dispose_op(png::DisposeOp::None)
                .map_err(|e| format!("set_dispose_op failed: {:?}", e))?;
            writer.write_image_data(frame_rgba)
                .map_err(|e| format!("write_image_data failed: {:?}", e))?;
        } else {
            let rect = calculate_diff_box(prev, frame_rgba, target_w, target_h)
                .unwrap_or(Rect { x: 0, y: 0, width: 1, height: 1 });

            extract_subframe_into(frame_rgba, target_w, &rect, sub);

            writer.reset_frame_position()
                .map_err(|e| format!("reset_frame_position failed: {:?}", e))?;
            writer.set_frame_dimension(rect.width, rect.height)
                .map_err(|e| format!("set_frame_dimension failed: {:?}", e))?;
            writer.set_frame_position(rect.x, rect.y)
                .map_err(|e| format!("set_frame_position failed: {:?}", e))?;
            writer.set_frame_delay(num, den)
                .map_err(|e| format!("set_frame_delay failed: {:?}", e))?;
            writer.set_blend_op(png::BlendOp::Source)
                .map_err(|e| format!("set_blend_op failed: {:?}", e))?;
            writer.set_dispose_op(png::DisposeOp::None)
                .map_err(|e| format!("set_dispose_op failed: {:?}", e))?;
            writer.write_image_data(sub)
                .map_err(|e| format!("write_image_data failed: {:?}", e))?;
        }

        prev.resize(frame_rgba.len(), 0);
        prev.copy_from_slice(frame_rgba);
        *count += 1;
        Ok(())
    };

    let mut next_timestamp_target = 0.0f64;
    let mut decoded_count = 0usize;
    let mut pending_frame: Option<(Vec<u8>, f64, u16)> = None;
    let mut free_buf: Vec<u8> = Vec::new();
    let mut effective_chroma = options.chroma_key.clone();
    let mut chroma_color_resolved = !options.auto_chroma_color;

    loop {
        if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
            drop(writer.take());
            return Err("Conversion cancelled by user".to_string());
        }

        let Some(ts) = decoder.read_next_frame_into(&mut read_buf, Some(next_timestamp_target))? else {
            break;
        };

        if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
            drop(writer.take());
            return Err("Conversion cancelled by user".to_string());
        }

        while next_timestamp_target <= ts + 0.002 {
            next_timestamp_target += frame_interval_secs;
        }
        decoded_count += 1;

        // Step 1: Ensure Alpha is 255 for opaque RGB32 WMF video
        for px in read_buf.chunks_exact_mut(4) {
            px[3] = 255;
        }

        let cur_w = decoder.metadata.width;
        let cur_h = decoder.metadata.height;

        // Step 2: Apply Chroma Key BEFORE spatial downscaling so bilinear filtering averages
        // clean premultiplied alpha edges rather than smearing solid background color onto sprites.
        if effective_chroma.enabled {
            if !chroma_color_resolved {
                effective_chroma.color_rgb = detect_corner_bg_rgb(&read_buf, cur_w, cur_h);
                chroma_color_resolved = true;
            }
            apply_chroma_key_inplace(
                &mut read_buf,
                cur_w as usize,
                cur_h as usize,
                &effective_chroma,
            );
        }

        // Step 3: Spatial downscaling (reusing buffer)
        let mut work_buf = std::mem::take(&mut free_buf);
        if target_w != cur_w || target_h != cur_h {
            work_buf.resize(target_bytes, 0);
            resample_bilinear_into(&read_buf, cur_w, cur_h, &mut work_buf, target_w, target_h);
        } else {
            work_buf.resize(read_buf.len(), 0);
            work_buf.copy_from_slice(&read_buf);
        }

        // Step 4: In-place BGRA -> straight RGBA (un-premultiplying chroma edges) & dirty-alpha cleanup
        bgra_to_rgba_inplace(&mut work_buf, effective_chroma.enabled);
        if effective_chroma.enabled {
            clean_dirty_alpha(&mut work_buf);
        }

        // Step 5: Accurate delay measurement + frame coalescing & streaming write
        if let Some((ref mut p_rgba, ref mut p_ts, ref mut p_delay)) = pending_frame {
            let actual_step_ms = ((ts - *p_ts) * 1000.0).round().clamp(10.0, 5000.0) as u16;
            if *p_rgba == work_buf {
                *p_delay = p_delay.saturating_add(actual_step_ms);
                *p_ts = ts;
                free_buf = work_buf;
            } else {
                let to_write_delay = (*p_delay).max(actual_step_ms);
                let to_write_rgba = std::mem::replace(p_rgba, work_buf);
                *p_ts = ts;
                *p_delay = default_delay_ms;
                write_frame_to_apng(
                    &to_write_rgba,
                    to_write_delay,
                    writer.as_mut().unwrap(),
                    &mut prev_frame,
                    &mut sub_scratch,
                    &mut written_count,
                )?;
                free_buf = to_write_rgba;
            }
        } else {
            pending_frame = Some((work_buf, ts, default_delay_ms));
        }

        let percent = if total_est_frames > 0 {
            ((decoded_count as f32) / (total_est_frames as f32) * 98.0).min(98.0)
        } else {
            50.0
        };

        progress_cb(ConversionProgress {
            current_frame: decoded_count,
            total_frames: total_est_frames,
            percent,
        });
    }

    if cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
        drop(writer.take());
        return Err("Conversion cancelled by user".to_string());
    }

    // Flush final pending frame
    if let Some((p_rgba, _, p_delay)) = pending_frame.take() {
        write_frame_to_apng(
            &p_rgba,
            p_delay,
            writer.as_mut().unwrap(),
            &mut prev_frame,
            &mut sub_scratch,
            &mut written_count,
        )?;
    }

    if written_count == 0 {
        drop(writer.take());
        return Err("No valid frames decoded from video".to_string());
    }

    writer
        .take()
        .unwrap()
        .finish()
        .map_err(|e| format!("writer finish failed: {:?}", e))?;

    // Step 6: Patch acTL chunk with exact written_count across full chunk stream
    patch_actl_num_frames(out_path, written_count)
        .map_err(|e| format!("Failed to finalize APNG acTL header: {e}"))?;

    cleanup_guard.armed = false;

    progress_cb(ConversionProgress {
        current_frame: decoded_count,
        total_frames: total_est_frames,
        percent: 100.0,
    });

    Ok(())
}

pub fn patch_actl_num_frames(file_path: &Path, actual_count: u32) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    use std::io::{Read, Seek, SeekFrom, Write};

    let mut file = OpenOptions::new().read(true).write(true).open(file_path)?;
    let mut sig = [0u8; 8];
    file.read_exact(&mut sig)?;
    if &sig != b"\x89PNG\r\n\x1a\n" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not a PNG file",
        ));
    }

    let mut chunk_hdr = [0u8; 8];
    while file.read_exact(&mut chunk_hdr).is_ok() {
        let len = u32::from_be_bytes([chunk_hdr[0], chunk_hdr[1], chunk_hdr[2], chunk_hdr[3]]);
        let chunk_type = [chunk_hdr[4], chunk_hdr[5], chunk_hdr[6], chunk_hdr[7]];

        if &chunk_type == b"acTL" && len == 8 {
            let data_pos = file.stream_position()?;
            let mut payload = [0u8; 12]; // b"acTL" + 4-byte num_frames + 4-byte num_plays
            payload[0..4].copy_from_slice(b"acTL");
            file.read_exact(&mut payload[4..12])?;
            payload[4..8].copy_from_slice(&actual_count.to_be_bytes());
            let crc = crc32(&payload);

            file.seek(SeekFrom::Start(data_pos))?;
            file.write_all(&payload[4..12])?;
            file.write_all(&crc.to_be_bytes())?;
            return Ok(());
        }

        if &chunk_type == b"IDAT" || &chunk_type == b"IEND" {
            break;
        }

        file.seek(SeekFrom::Current((len as i64) + 4))?;
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "acTL chunk not found",
    ))
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_dirty_alpha() {
        let mut px = vec![
            255, 100, 50, 0,    // Dirty transparent pixel
            200, 200, 200, 2,   // Noise transparent pixel
            128, 128, 128, 255, // Opaque pixel
        ];
        clean_dirty_alpha(&mut px);

        assert_eq!(&px[0..4], &[0, 0, 0, 0]);
        assert_eq!(&px[4..8], &[0, 0, 0, 0]);
        assert_eq!(&px[8..12], &[128, 128, 128, 255]);
    }

    #[test]
    fn test_calculate_diff_box() {
        let w = 4;
        let h = 4;
        let prev = vec![0u8; (w * h * 4) as usize];
        let mut curr = prev.clone();

        // Identical frames
        assert_eq!(calculate_diff_box(&prev, &curr, w, h), None);

        // Change single pixel at (2, 1)
        let idx = ((1 * w + 2) * 4) as usize;
        curr[idx] = 255;
        curr[idx + 3] = 255;

        let diff = calculate_diff_box(&prev, &curr, w, h).expect("Should detect change");
        assert_eq!(diff, Rect { x: 2, y: 1, width: 1, height: 1 });

        // Change another pixel at (3, 3)
        let idx2 = ((3 * w + 3) * 4) as usize;
        curr[idx2] = 255;
        curr[idx2 + 3] = 255;

        let diff2 = calculate_diff_box(&prev, &curr, w, h).expect("Should detect change");
        assert_eq!(diff2, Rect { x: 2, y: 1, width: 2, height: 3 });
    }

    #[test]
    fn test_extract_subframe() {
        let w = 3;
        let h = 3;
        // 3x3 grid with pixel colors = (x, y)
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 4) as usize;
                rgba[off] = x as u8;
                rgba[off + 1] = y as u8;
                rgba[off + 3] = 255;
            }
        }

        let rect = Rect { x: 1, y: 1, width: 2, height: 2 };
        let sub = extract_subframe(&rgba, w, &rect);
        assert_eq!(sub.len(), 2 * 2 * 4);

        // Subframe top-left should be (1, 1)
        assert_eq!(sub[0], 1);
        assert_eq!(sub[1], 1);

        // Subframe top-right should be (2, 1)
        assert_eq!(sub[4], 2);
        assert_eq!(sub[5], 1);
    }

    #[test]
    fn test_png_encoder_streaming_mismatch() {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, 10, 10);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_animated(100, 0).unwrap();
        let mut writer = encoder.write_header().unwrap();
        
        let frame_data = vec![255u8; 10 * 10 * 4];
        writer.set_frame_delay(100, 1000).unwrap();
        writer.write_image_data(&frame_data).unwrap();

        // Write 2nd frame
        writer.set_frame_dimension(10, 10).unwrap();
        writer.set_frame_position(0, 0).unwrap();
        writer.set_frame_delay(100, 1000).unwrap();
        writer.write_image_data(&frame_data).unwrap();

        let res = writer.finish();
        println!("writer.finish() result with 2 frames instead of 100: {:?}", res);
        assert!(res.is_ok());

        // Check acTL chunk at offset 33
        assert_eq!(&out[37..41], b"acTL");
        let initial_num_frames = u32::from_be_bytes([out[41], out[42], out[43], out[44]]);
        println!("initial acTL num_frames: {}", initial_num_frames);
        assert_eq!(initial_num_frames, 100);

        // Test decoder on this APNG
        let decoder = png::Decoder::new(&out[..]);
        let reader = decoder.read_info().unwrap();
        let info = reader.info();
        println!("Reader animation control: {:?}", info.animation_control);

        // Verify CRC computation
        let actl_data = &out[37..49]; // "acTL" + 4 bytes num_frames + 4 bytes num_plays
        let actl_crc = u32::from_be_bytes([out[49], out[50], out[51], out[52]]);
        assert_eq!(crc32(actl_data), actl_crc);
        println!("CRC32 match verified!");
    }
}
