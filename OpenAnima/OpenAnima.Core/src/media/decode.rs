//! Decodes animated media into a list of premultiplied BGRA frames.
//!
//! Supported inputs: GIF, PNG, APNG, WEBP, JPG/JPEG. The output layout matches what
//! `UpdateLayeredWindow` expects for a 32-bit BI_RGB DIB: premultiplied
//! alpha, blue-first, top-down rows.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use image_webp::{DecodingError, WebPDecoder};

/// One decoded frame, ready to blit.
#[derive(Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub delay_ms: u32,
    /// Premultiplied BGRA, top-down, 4 bytes per pixel.
    pub bgra: Vec<u8>,
}

/// A decoded animation.
#[derive(Clone)]
pub struct FrameSet {
    pub frames: Vec<Frame>,
    pub width: u32,
    pub height: u32,
    pub source: String,
}

impl FrameSet {
    /// Total size of the decoded pixel data in bytes.
    pub fn bytes(&self) -> usize {
        self.frames.iter().map(|f| f.bgra.len()).sum()
    }

    /// Resamples all frames to target dimensions using bilinear or nearest neighbor.
    #[allow(dead_code)]
    pub fn resample(&self, target_w: u32, target_h: u32, smooth: bool) -> FrameSet {
        if target_w == self.width && target_h == self.height {
            return self.clone();
        }
        let frames: Vec<Frame> = self
            .frames
            .iter()
            .map(|f| {
                let bgra = if smooth {
                    super::resample::resample_bilinear(&f.bgra, self.width, self.height, target_w, target_h)
                } else {
                    super::resample::resample_nearest(&f.bgra, self.width, self.height, target_w, target_h)
                };
                Frame {
                    width: target_w,
                    height: target_h,
                    delay_ms: f.delay_ms,
                    bgra,
                }
            })
            .collect();

        FrameSet {
            frames,
            width: target_w,
            height: target_h,
            source: self.source.clone(),
        }
    }
}

/// Decodes an animation file, dispatching on the file extension.
pub fn decode_file(path: &Path) -> Result<FrameSet, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "gif" => decode_gif(path),
        "png" | "apng" => decode_png(path),
        "webp" => decode_webp(path),
        "jpg" | "jpeg" => decode_jpeg(path),
        "" => Err("file has no extension".into()),
        other => Err(format!("unsupported media type '{other}'")),
    }
}

/// Decodes media directly from an in-memory byte slice (used by `.opanim` pet archives).
pub fn decode_bytes(ext: &str, bytes: &[u8], source: &str) -> Result<FrameSet, String> {
    let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    match ext_lower.as_str() {
        "gif" => decode_gif_from_reader(std::io::Cursor::new(bytes), source.to_string()),
        "png" | "apng" => decode_png_from_reader(std::io::Cursor::new(bytes), source.to_string()),
        "webp" => decode_webp_from_reader(std::io::Cursor::new(bytes), source.to_string()),
        "jpg" | "jpeg" => decode_jpeg_from_bytes(bytes, source),
        "mp4" | "mov" | "webm" => decode_video_bytes(bytes, &ext_lower, source),
        other => Err(format!("unsupported embedded media type '{other}'")),
    }
}

/// Decodes only the first frame from an in-memory byte slice.
pub fn decode_first_frame_bytes(ext: &str, bytes: &[u8]) -> Result<Frame, String> {
    let ext_lower = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    match ext_lower.as_str() {
        "gif" => decode_first_frame_gif_from_reader(std::io::Cursor::new(bytes)),
        "png" | "apng" => decode_first_frame_png_from_reader(std::io::Cursor::new(bytes)),
        "webp" => decode_first_frame_webp_from_reader(std::io::Cursor::new(bytes)),
        "jpg" | "jpeg" => decode_first_frame_jpeg_bytes(bytes),
        "mp4" | "mov" | "webm" => {
            let mut fs = decode_video_bytes(bytes, &ext_lower, "memory")?;
            let first = fs
                .frames
                .drain(..)
                .next()
                .ok_or_else(|| "video contains no frames".to_string());
            first
        }
        other => Err(format!("unsupported embedded media type '{other}'")),
    }
}

/// Decodes only the first frame (frame 0) of an animation, stopping immediately
/// without reading or decoding any subsequent frames.
pub fn decode_first_frame(path: &Path) -> Result<Frame, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "gif" => decode_first_frame_gif(path),
        "png" | "apng" => {
            let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
            decode_first_frame_png_from_reader(BufReader::with_capacity(64 * 1024, file))
        }
        "webp" => decode_first_frame_webp(path),
        "jpg" | "jpeg" => decode_first_frame_jpeg(path),
        "" => Err("file has no extension".into()),
        other => Err(format!("unsupported media type '{other}'")),
    }
}

/// Decodes only the first frame of a PNG or APNG file.
pub fn decode_first_frame_png_from_reader<R: std::io::Read>(r: R) -> Result<Frame, String> {
    let mut decoder = png::Decoder::new(r);
    decoder.set_transformations(
        png::Transformations::EXPAND
            | png::Transformations::STRIP_16
            | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("png header: {e}"))?;

    let (width, height) = reader.info().size();
    if width == 0 || height == 0 {
        return Err("png has zero size".into());
    }

    let mut canvas = vec![0u8; (width * height * 4) as usize];
    let mut buffer = vec![0u8; reader.output_buffer_size()];

    loop {
        let needed_size = reader.output_buffer_size();
        if buffer.len() < needed_size {
            buffer.resize(needed_size, 0);
        }
        let out = reader
            .next_frame(&mut buffer[..needed_size])
            .map_err(|e| format!("png frame: {e}"))?;

        let control = reader.info().frame_control.clone();

        match control {
            None => {
                let rgba = png_to_rgba(&buffer[..needed_size], out.width, out.height, out.color_type);
                canvas = rgba;
                if !reader.info().is_animated() {
                    return Ok(Frame {
                        width,
                        height,
                        delay_ms: 100,
                        bgra: rgba_to_premul_bgra(&canvas),
                    });
                }
            }
            Some(fc) => {
                let fw = fc.width.min(width);
                let fh = fc.height.min(height);
                let rgba = png_to_rgba(&buffer[..needed_size], fw, fh, out.color_type);
                let src = &rgba[..];

                for y in 0..fh {
                    let dy = fc.y_offset + y;
                    if dy >= height {
                        break;
                    }
                    let src_start = (y * fw * 4) as usize;
                    let dst_start = ((dy * width + fc.x_offset) * 4) as usize;
                    let copy_w = fw.min(width.saturating_sub(fc.x_offset)) * 4;
                    if copy_w == 0 {
                        break;
                    }
                    let src_end = (src_start + copy_w as usize).min(src.len());
                    let dst_end = (dst_start + (src_end - src_start)).min(canvas.len());
                    if src_end > src_start && dst_end > dst_start {
                        let n = (src_end - src_start).min(dst_end - dst_start);
                        if fc.blend_op == png::BlendOp::Over {
                            alpha_over(
                                &mut canvas[dst_start..dst_start + n],
                                &src[src_start..src_start + n],
                            );
                        } else {
                            canvas[dst_start..dst_start + n]
                                .copy_from_slice(&src[src_start..src_start + n]);
                        }
                    }
                }

                let den = if fc.delay_den == 0 { 100 } else { fc.delay_den as u32 };
                let delay_ms = (fc.delay_num as u32 * 1000) / den;

                return Ok(Frame {
                    width,
                    height,
                    delay_ms: delay_ms.max(10),
                    bgra: rgba_to_premul_bgra(&canvas),
                });
            }
        }
    }
}

/// Decodes only the first frame of a GIF from a reader.
pub fn decode_first_frame_gif_from_reader<R: std::io::Read>(r: R) -> Result<Frame, String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options
        .read_info(r)
        .map_err(|e| format!("gif header: {e}"))?;

    let width = reader.width() as u32;
    let height = reader.height() as u32;
    if width == 0 || height == 0 {
        return Err("gif has zero size".into());
    }

    let mut canvas = vec![0u8; (width * height * 4) as usize];
    let frame = reader
        .read_next_frame()
        .map_err(|e| format!("gif frame: {e}"))?
        .ok_or_else(|| "gif contains no frames".to_string())?;

    let fw = frame.width as u32;
    let fh = frame.height as u32;
    let left = frame.left as u32;
    let top = frame.top as u32;

    let src: &[u8] = frame.buffer.as_ref();
    let copy_cols = fw.min(width.saturating_sub(left)) as usize;
    for y in 0..fh {
        let dy = top + y;
        if dy >= height {
            break;
        }
        let src_row_start = (y * fw * 4) as usize;
        let dst_row_start = ((dy * width + left) * 4) as usize;
        let src_row_end = src_row_start + copy_cols * 4;
        let dst_row_end = dst_row_start + copy_cols * 4;

        if src_row_end <= src.len() && dst_row_end <= canvas.len() {
            let src_slice = &src[src_row_start..src_row_end];
            let dst_slice = &mut canvas[dst_row_start..dst_row_end];
            for (s, d) in src_slice.chunks_exact(4).zip(dst_slice.chunks_exact_mut(4)) {
                if s[3] != 0 {
                    d.copy_from_slice(s);
                }
            }
        }
    }

    let delay_ms = (frame.delay as u32).saturating_mul(10);

    Ok(Frame {
        width,
        height,
        delay_ms: delay_ms.max(10),
        bgra: rgba_to_premul_bgra(&canvas),
    })
}

/// Decodes only the first frame of a GIF file.
fn decode_first_frame_gif(path: &Path) -> Result<Frame, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    decode_first_frame_gif_from_reader(BufReader::new(file))
}

fn with_wic_com<T, F: FnOnce(&windows::Win32::Graphics::Imaging::IWICImagingFactory) -> Result<T, String>>(
    f: F,
) -> Result<T, String> {
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::Graphics::Imaging::{CLSID_WICImagingFactory, IWICImagingFactory};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return Err(format!("CoInitializeEx failed: {hr:?}"));
    }
    let _com = ComGuard(hr.is_ok());

    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WIC factory: {e}"))?;
        f(&factory)
    }
}

fn decode_wic_decoder(
    factory: &windows::Win32::Graphics::Imaging::IWICImagingFactory,
    decoder: &windows::Win32::Graphics::Imaging::IWICBitmapDecoder,
) -> Result<Frame, String> {
    use windows::Win32::Graphics::Imaging::{
        GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
    };

    unsafe {
        let frame = decoder.GetFrame(0).map_err(|e| format!("jpeg frame 0: {e}"))?;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("WIC format converter: {e}"))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("WIC format convert: {e}"))?;

        let mut width = 0u32;
        let mut height = 0u32;
        converter
            .GetSize(&mut width, &mut height)
            .map_err(|e| format!("jpeg GetSize: {e}"))?;
        if width == 0 || height == 0 {
            return Err("jpeg has zero size".into());
        }

        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "jpeg stride overflow".to_string())?;
        let total_bytes = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "jpeg dimensions overflow".to_string())?;
        let mut bgra = vec![0u8; total_bytes];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut bgra)
            .map_err(|e| format!("jpeg CopyPixels: {e}"))?;

        Ok(Frame {
            width,
            height,
            delay_ms: 100,
            bgra,
        })
    }
}

/// Decodes a JPEG/JPG from memory bytes using WIC directly into premultiplied BGRA.
pub fn decode_first_frame_jpeg_bytes(bytes: &[u8]) -> Result<Frame, String> {
    use windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand;

    with_wic_com(|factory| unsafe {
        let stream = factory
            .CreateStream()
            .map_err(|e| format!("WIC stream: {e}"))?;
        stream
            .InitializeFromMemory(bytes)
            .map_err(|e| format!("WIC InitializeFromMemory: {e}"))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|e| format!("jpeg stream decode: {e}"))?;
        decode_wic_decoder(factory, &decoder)
    })
}

fn decode_jpeg_from_bytes(bytes: &[u8], source: &str) -> Result<FrameSet, String> {
    let frame = decode_first_frame_jpeg_bytes(bytes)?;
    Ok(FrameSet {
        width: frame.width,
        height: frame.height,
        frames: vec![frame],
        source: source.to_string(),
    })
}

/// Decodes a static JPEG/JPG image using Windows Imaging Component (WIC) directly into premultiplied BGRA.
fn decode_first_frame_jpeg(path: &Path) -> Result<Frame, String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::GENERIC_READ;
    use windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand;

    if !path.exists() {
        return Err(format!("open {}: not found", path.display()));
    }

    with_wic_com(|factory| unsafe {
        let wide_path = HSTRING::from(path.as_os_str());
        let decoder = factory
            .CreateDecoderFromFilename(
                &wide_path,
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        decode_wic_decoder(factory, &decoder)
    })
}

fn decode_jpeg(path: &Path) -> Result<FrameSet, String> {
    let frame = decode_first_frame_jpeg(path)?;
    Ok(FrameSet {
        width: frame.width,
        height: frame.height,
        frames: vec![frame],
        source: path.display().to_string(),
    })
}

/// Decodes short embedded MP4/MOV/WEBM bytes inside an `.opanim` pack via WMF.
fn decode_video_bytes(bytes: &[u8], ext: &str, source: &str) -> Result<FrameSet, String> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = std::env::temp_dir().join(format!(
        "openanima_opanim_{}_{}.{}",
        std::process::id(),
        nonce,
        ext
    ));
    std::fs::write(&tmp, bytes).map_err(|e| format!("write temp video: {e}"))?;

    struct TempCleanup(std::path::PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let _cleanup = TempCleanup(tmp.clone());

    let mut decoder = crate::media::wmf::WmfVideoDecoder::open(&tmp)?;
    let orig_w = decoder.metadata.width;
    let orig_h = decoder.metadata.height;
    if orig_w == 0 || orig_h == 0 {
        return Err("video has zero size".into());
    }

    const MAX_DIM: u32 = 256;
    let (tw, th) = if orig_w > MAX_DIM || orig_h > MAX_DIM {
        let s = (MAX_DIM as f32 / orig_w as f32).min(MAX_DIM as f32 / orig_h as f32);
        (((orig_w as f32 * s).round() as u32).max(1), ((orig_h as f32 * s).round() as u32).max(1))
    } else {
        (orig_w, orig_h)
    };

    let target_fps = 15.0_f64;
    let frame_step = 1.0 / target_fps;
    let delay_ms = (1000.0 / target_fps).round() as u32;
    let mut next_ts = 0.0_f64;
    let mut raw_buf = Vec::new();
    let mut frames = Vec::new();
    const MAX_VIDEO_FRAMES: usize = 180;

    while frames.len() < MAX_VIDEO_FRAMES {
        let Some(_ts) = decoder.read_next_frame_into(&mut raw_buf, Some(next_ts))? else {
            break;
        };
        let cur_w = decoder.metadata.width;
        let cur_h = decoder.metadata.height;
        for px in raw_buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let bgra = if cur_w == tw && cur_h == th {
            raw_buf.clone()
        } else {
            let mut out = vec![0u8; (tw * th * 4) as usize];
            crate::media::resample_nearest_into(&raw_buf, cur_w, cur_h, &mut out, tw, th);
            out
        };
        frames.push(Frame {
            width: tw,
            height: th,
            delay_ms,
            bgra,
        });
        next_ts += frame_step;
    }

    if frames.is_empty() {
        return Err("embedded video produced no frames".into());
    }

    Ok(FrameSet {
        width: tw,
        height: th,
        frames,
        source: source.to_string(),
    })
}

/// Converts a raw decoded WebP buffer (RGBA if `has_alpha`, RGB if `!has_alpha`) to premultiplied BGRA.
pub(crate) fn webp_raw_to_premul_bgra(buf: &[u8], has_alpha: bool) -> Vec<u8> {
    if has_alpha {
        rgba_to_premul_bgra(buf)
    } else {
        let mut out = vec![0u8; (buf.len() / 3) * 4];
        for (src, dst) in buf.chunks_exact(3).zip(out.chunks_exact_mut(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        out
    }
}

/// Decodes only the first frame of a WebP from a seekable reader.
pub fn decode_first_frame_webp_from_reader<R: std::io::BufRead + std::io::Seek>(
    reader: R,
) -> Result<Frame, String> {
    let mut decoder = WebPDecoder::new(reader).map_err(|e| format!("webp header: {e}"))?;

    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err("webp has zero size".into());
    }

    let has_alpha = decoder.has_alpha();
    let buf_size = decoder
        .output_buffer_size()
        .ok_or_else(|| "webp dimensions overflow".to_string())?;
    let mut buf = vec![0u8; buf_size];

    let delay_ms = if decoder.is_animated() {
        decoder
            .read_frame(&mut buf)
            .map_err(|e| format!("decode webp frame: {e}"))?
            .max(10)
    } else {
        decoder
            .read_image(&mut buf)
            .map_err(|e| format!("decode static webp: {e}"))?;
        100
    };

    Ok(Frame {
        width,
        height,
        delay_ms,
        bgra: webp_raw_to_premul_bgra(&buf, has_alpha),
    })
}

/// Decodes only the first frame of a WebP file.
fn decode_first_frame_webp(path: &Path) -> Result<Frame, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    decode_first_frame_webp_from_reader(BufReader::new(file))
}

/// Decodes a GIF, honouring the disposal methods so that frame deltas
/// composite correctly.
pub fn decode_gif_from_reader<R: std::io::Read>(r: R, source: String) -> Result<FrameSet, String> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options
        .read_info(r)
        .map_err(|e| format!("gif header: {e}"))?;

    let width = reader.width() as u32;
    let height = reader.height() as u32;
    if width == 0 || height == 0 {
        return Err("gif has zero size".into());
    }

    let mut canvas = vec![0u8; (width * height * 4) as usize];
    let _previous: Option<Vec<u8>> = None;
    let mut frames: Vec<Frame> = Vec::new();

    while let Some(frame) = reader
        .read_next_frame()
        .map_err(|e| format!("gif frame: {e}"))?
    {
        let fw = frame.width as u32;
        let fh = frame.height as u32;
        let left = frame.left as u32;
        let top = frame.top as u32;

        // Keep the canvas as it was before this frame for `Previous` disposal.
        let saved = if frame.dispose == gif::DisposalMethod::Previous {
            Some(canvas.clone())
        } else {
            None
        };

        // Paste the frame rectangle onto the canvas.
        // In GIF, sub-frames only overwrite pixels where alpha != 0.
        // Transparent pixels (alpha == 0) leave the previous canvas content intact.
        let src: &[u8] = frame.buffer.as_ref();
        let copy_cols = fw.min(width.saturating_sub(left)) as usize;
        for y in 0..fh {
            let dy = top + y;
            if dy >= height {
                break;
            }
            let src_row_start = (y * fw * 4) as usize;
            let dst_row_start = ((dy * width + left) * 4) as usize;
            let src_row_end = src_row_start + copy_cols * 4;
            let dst_row_end = dst_row_start + copy_cols * 4;

            if src_row_end <= src.len() && dst_row_end <= canvas.len() {
                let src_slice = &src[src_row_start..src_row_end];
                let dst_slice = &mut canvas[dst_row_start..dst_row_end];
                for (s, d) in src_slice.chunks_exact(4).zip(dst_slice.chunks_exact_mut(4)) {
                    if s[3] != 0 {
                        d.copy_from_slice(s);
                    }
                }
            }
        }

        // The GIF delay is expressed in units of 10 ms.
        let delay_ms = (frame.delay as u32).saturating_mul(10);

        frames.push(Frame {
            width,
            height,
            delay_ms,
            bgra: rgba_to_premul_bgra(&canvas),
        });

        // Apply the disposal method for the next frame.
        match frame.dispose {
            gif::DisposalMethod::Background => {
                clear_rect(&mut canvas, width, height, left, top, fw, fh);
            }
            gif::DisposalMethod::Previous => {
                if let Some(saved) = saved {
                    canvas = saved;
                }
            }
            _ => {}
        }
    }

    if frames.is_empty() {
        return Err("gif contains no frames".into());
    }

    Ok(FrameSet {
        width,
        height,
        frames,
        source,
    })
}

fn decode_gif(path: &Path) -> Result<FrameSet, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    decode_gif_from_reader(BufReader::new(file), path.display().to_string())
}

/// Decodes a PNG or APNG from a reader.
pub fn decode_png_from_reader<R: std::io::Read>(r: R, source: String) -> Result<FrameSet, String> {
    let mut decoder = png::Decoder::new(r);
    decoder.set_transformations(
        png::Transformations::EXPAND
            | png::Transformations::STRIP_16
            | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("png header: {e}"))?;

    let (width, height) = reader.info().size();
    if width == 0 || height == 0 {
        return Err("png has zero size".into());
    }

    let mut canvas = vec![0u8; (width * height * 4) as usize];
    let _previous: Option<Vec<u8>> = None;
    let capacity = reader
        .info()
        .animation_control
        .as_ref()
        .map(|ac| ac.num_frames as usize)
        .unwrap_or(1);
    let mut frames: Vec<Frame> = Vec::with_capacity(capacity);
    let mut seen_any = false;

    let mut buffer = vec![0u8; reader.output_buffer_size()];

    loop {
        let needed_size = reader.output_buffer_size();
        if buffer.len() < needed_size {
            buffer.resize(needed_size, 0);
        }
        let out = match reader.next_frame(&mut buffer[..needed_size]) {
            Ok(info) => info,
            Err(_) => break,
        };
        let control = reader.info().frame_control.clone();

        match control {
            // The default image. In an animated PNG this is either the first
            // animation frame (when an fcTL precedes the IDAT chunk) or a
            // separate fallback image that must be skipped.
            None => {
                if seen_any {
                    break;
                }
                let rgba = png_to_rgba(&buffer[..needed_size], out.width, out.height, out.color_type);
                canvas = rgba;
                let is_animated = reader.info().is_animated();
                if !is_animated {
                    frames.push(Frame {
                        width,
                        height,
                        delay_ms: 100,
                        bgra: rgba_to_premul_bgra(&canvas),
                    });
                    break;
                }
            }
            Some(fc) => {
                seen_any = true;
                let fw = fc.width.min(width);
                let fh = fc.height.min(height);

                let saved = if fc.dispose_op == png::DisposeOp::Previous {
                    Some(canvas.clone())
                } else {
                    None
                };

                // The decoded pixels are the sub-frame placed at the origin
                // of the output buffer.
                let rgba = png_to_rgba(&buffer[..needed_size], fw, fh, out.color_type);
                let src = &rgba[..];
                for y in 0..fh {
                    let dy = fc.y_offset + y;
                    if dy >= height {
                        break;
                    }
                    let src_start = (y * fw * 4) as usize;
                    let dst_start = ((dy * width + fc.x_offset) * 4) as usize;
                    let copy_w = fw.min(width.saturating_sub(fc.x_offset)) * 4;
                    if copy_w == 0 {
                        break;
                    }
                    let src_end = (src_start + copy_w as usize).min(src.len());
                    let dst_end = (dst_start + (src_end - src_start)).min(canvas.len());
                    if src_end > src_start && dst_end > dst_start {
                        let n = (src_end - src_start).min(dst_end - dst_start);
                        if fc.blend_op == png::BlendOp::Over {
                            alpha_over(
                                &mut canvas[dst_start..dst_start + n],
                                &src[src_start..src_start + n],
                            );
                        } else {
                            canvas[dst_start..dst_start + n]
                                .copy_from_slice(&src[src_start..src_start + n]);
                        }
                    }
                }

                let den = if fc.delay_den == 0 { 100 } else { fc.delay_den as u32 };
                let delay_ms = (fc.delay_num as u32 * 1000) / den;

                frames.push(Frame {
                    width,
                    height,
                    delay_ms: delay_ms.max(10),
                    bgra: rgba_to_premul_bgra(&canvas),
                });

                match fc.dispose_op {
                    png::DisposeOp::Background => {
                        clear_rect(
                            &mut canvas,
                            width,
                            height,
                            fc.x_offset,
                            fc.y_offset,
                            fw,
                            fh,
                        );
                    }
                    png::DisposeOp::Previous => {
                        if let Some(saved) = saved {
                            canvas = saved;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if frames.is_empty() {
        return Err("png contains no frames".into());
    }

    Ok(FrameSet {
        width,
        height,
        frames,
        source,
    })
}

/// Decodes a PNG or APNG from a file path.
fn decode_png(path: &Path) -> Result<FrameSet, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    decode_png_from_reader(BufReader::with_capacity(512 * 1024, file), path.display().to_string())
}

/// Decodes a static or animated WebP from a seekable reader.
pub fn decode_webp_from_reader<R: std::io::BufRead + std::io::Seek>(
    reader: R,
    source: String,
) -> Result<FrameSet, String> {
    let mut decoder = WebPDecoder::new(reader).map_err(|e| format!("webp header: {e}"))?;

    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err("webp has zero size".into());
    }

    let has_alpha = decoder.has_alpha();
    let buf_size = decoder
        .output_buffer_size()
        .ok_or_else(|| "webp dimensions overflow".to_string())?;
    let mut scratch = vec![0u8; buf_size];

    if decoder.is_animated() {
        let count = decoder.num_frames() as usize;
        let mut frames = Vec::with_capacity(count);
        loop {
            match decoder.read_frame(&mut scratch) {
                Ok(delay) => {
                    frames.push(Frame {
                        width,
                        height,
                        delay_ms: delay.max(10),
                        bgra: webp_raw_to_premul_bgra(&scratch, has_alpha),
                    });
                }
                Err(DecodingError::NoMoreFrames) => break,
                Err(e) => return Err(format!("decode webp animation: {e}")),
            }
        }

        if frames.is_empty() {
            return Err("animated webp contains no frames".into());
        }

        Ok(FrameSet {
            width,
            height,
            frames,
            source,
        })
    } else {
        decoder
            .read_image(&mut scratch)
            .map_err(|e| format!("decode static webp: {e}"))?;
        let bgra = webp_raw_to_premul_bgra(&scratch, has_alpha);

        Ok(FrameSet {
            width,
            height,
            frames: vec![Frame {
                width,
                height,
                delay_ms: 100,
                bgra,
            }],
            source,
        })
    }
}

/// Decodes a static or animated WebP file.
fn decode_webp(path: &Path) -> Result<FrameSet, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    decode_webp_from_reader(BufReader::new(file), path.display().to_string())
}

/// Converts the PNG crate output (grayscale / gray+alpha / RGB / RGBA at
/// 8 bits per sample) into straight-alpha RGBA, writing into `out` without allocating.
pub(crate) fn png_to_rgba_into(
    buffer: &[u8],
    width: u32,
    height: u32,
    color_type: png::ColorType,
    out: &mut Vec<u8>,
) {
    let px = (width * height) as usize;
    let target_len = px * 4;
    if out.len() != target_len {
        out.resize(target_len, 0);
    }
    if color_type == png::ColorType::Rgba {
        let len = target_len.min(buffer.len());
        out[..len].copy_from_slice(&buffer[..len]);
        return;
    }
    let samples = match color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Indexed => 1,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
    };

    for i in 0..px {
        let s = i * samples;
        let d = i * 4;
        if s + samples > buffer.len() || d + 4 > out.len() {
            break;
        }
        match color_type {
            png::ColorType::Grayscale => {
                let g = buffer[s];
                out[d] = g;
                out[d + 1] = g;
                out[d + 2] = g;
                out[d + 3] = 255;
            }
            png::ColorType::GrayscaleAlpha => {
                let g = buffer[s];
                out[d] = g;
                out[d + 1] = g;
                out[d + 2] = g;
                out[d + 3] = buffer[s + 1];
            }
            png::ColorType::Indexed => {
                let g = buffer[s];
                out[d] = g;
                out[d + 1] = g;
                out[d + 2] = g;
                out[d + 3] = 255;
            }
            png::ColorType::Rgb => {
                out[d] = buffer[s];
                out[d + 1] = buffer[s + 1];
                out[d + 2] = buffer[s + 2];
                out[d + 3] = 255;
            }
            png::ColorType::Rgba => unreachable!(),
        }
    }
}

/// Converts the PNG crate output into straight-alpha RGBA.
pub(crate) fn png_to_rgba(
    buffer: &[u8],
    width: u32,
    height: u32,
    color_type: png::ColorType,
) -> Vec<u8> {
    let mut out = Vec::new();
    png_to_rgba_into(buffer, width, height, color_type, &mut out);
    out
}

/// Straight RGBA -> premultiplied BGRA.
#[inline(always)]
fn premul_channel(c: u8, a: u32) -> u8 {
    let t = c as u32 * a + 128;
    ((t + (t >> 8)) >> 8).min(a) as u8
}

#[inline(always)]
pub(crate) fn rgba_to_premul_bgra_into(rgba: &[u8], out: &mut [u8]) {
    for (src, dst) in rgba.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        let a = src[3] as u32;
        if a == 255 {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        } else if a == 0 {
            dst[0] = 0;
            dst[1] = 0;
            dst[2] = 0;
            dst[3] = 0;
        } else {
            dst[0] = premul_channel(src[2], a);
            dst[1] = premul_channel(src[1], a);
            dst[2] = premul_channel(src[0], a);
            dst[3] = src[3];
        }
    }
}

pub(crate) fn rgba_to_premul_bgra(rgba: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; rgba.len()];
    rgba_to_premul_bgra_into(rgba, &mut out);
    out
}

/// Source-over alpha blend of `src` onto `dst` (both straight RGBA).
fn alpha_over(dst: &mut [u8], src: &[u8]) {
    for i in (0..dst.len().min(src.len())).step_by(4) {
        let sa = src[i + 3] as u32;
        if sa == 255 {
            dst[i..i + 4].copy_from_slice(&src[i..i + 4]);
            continue;
        }
        if sa == 0 {
            continue;
        }
        let da = dst[i + 3] as u32;
        let out_a = sa + da * (255 - sa) / 255;
        if out_a == 0 {
            dst[i] = 0;
            dst[i + 1] = 0;
            dst[i + 2] = 0;
            dst[i + 3] = 0;
            continue;
        }
        for c in 0..3 {
            let sc = src[i + c] as u32 * sa;
            let dc = dst[i + c] as u32 * da * (255 - sa) / 255;
            dst[i + c] = ((sc + dc) / out_a).min(255) as u8;
        }
        dst[i + 3] = out_a.min(255) as u8;
    }
}

/// Clears a rectangle of the canvas to fully transparent.
pub(crate) fn clear_rect(
    canvas: &mut [u8],
    width: u32,
    height: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) {
    for dy in y..(y + h).min(height) {
        let start = ((dy * width + x) * 4) as usize;
        let end = (start + (w.min(width.saturating_sub(x)) * 4) as usize).min(canvas.len());
        if start < end {
            canvas[start..end].iter_mut().for_each(|b| *b = 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiply_is_correct() {
        let rgba = [255u8, 128, 64, 128];
        let out = rgba_to_premul_bgra(&rgba);
        assert_eq!(out[0], 32); // blue * alpha: (64 * 128 + 127) / 255 = 32
        assert_eq!(out[1], 64);
        assert_eq!(out[2], 128);
        assert_eq!(out[3], 128);
    }

    #[test]
    fn clear_rect_zeroes_pixels() {
        let mut canvas = vec![255u8; 4 * 4 * 4];
        clear_rect(&mut canvas, 4, 4, 1, 1, 2, 2);
        // pixel (0,0) must be untouched, pixel (1,1) cleared
        assert_eq!(canvas[0], 255);
        assert_eq!(canvas[(1 * 4 + 1) * 4], 0);
    }

    #[test]
    fn gif_subframe_transparency_preserves_canvas() {
        let mut canvas = vec![100u8; 2 * 2 * 4];
        let subframe = [
            0u8, 0, 0, 0,      // transparent pixel (alpha == 0) -> must preserve canvas
            255, 200, 150, 255 // opaque pixel (alpha == 255) -> must overwrite canvas
        ];
        let copy_cols = 2usize;
        for (s, d) in subframe[..copy_cols * 4].chunks_exact(4).zip(canvas[..copy_cols * 4].chunks_exact_mut(4)) {
            if s[3] != 0 {
                d.copy_from_slice(s);
            }
        }
        // Pixel 0 must remain 100
        assert_eq!(canvas[0..4], [100, 100, 100, 100]);
        // Pixel 1 must be overwritten
        assert_eq!(canvas[4..8], [255, 200, 150, 255]);
    }

    #[test]
    fn spike_apng_subframe_roundtrip() {
        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, 10, 10);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(3, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();

            // Frame 0: full canvas 10x10 all black (0, 0, 0, 255)
            writer.set_frame_delay(1, 20).unwrap();
            let frame0 = vec![0u8, 0, 0, 255].repeat(10 * 10);
            writer.write_image_data(&frame0).unwrap();

            // Frame 1: sub-frame at (2, 2), size 4x4, all red (255, 0, 0, 255)
            writer.set_frame_dimension(4, 4).unwrap();
            writer.set_frame_position(2, 2).unwrap();
            writer.set_blend_op(png::BlendOp::Source).unwrap();
            writer.set_dispose_op(png::DisposeOp::None).unwrap();
            writer.set_frame_delay(1, 20).unwrap();
            let frame1 = vec![255u8, 0, 0, 255].repeat(4 * 4);
            writer.write_image_data(&frame1).unwrap();

            // Frame 2: sub-frame at (5, 5), size 3x3, all blue (0, 0, 255, 255)
            writer.set_frame_dimension(3, 3).unwrap();
            writer.set_frame_position(5, 5).unwrap();
            writer.set_blend_op(png::BlendOp::Source).unwrap();
            writer.set_dispose_op(png::DisposeOp::None).unwrap();
            writer.set_frame_delay(1, 20).unwrap();
            let frame2 = vec![0u8, 0, 255, 255].repeat(3 * 3);
            writer.write_image_data(&frame2).unwrap();
        }

        // Now decode with our own decoder
        let decoded = decode_png_from_reader(std::io::Cursor::new(&buf), "memory.apng".into()).unwrap();
        assert_eq!(decoded.width, 10);
        assert_eq!(decoded.height, 10);
        assert_eq!(decoded.frames.len(), 3);

        // Frame 0: (0,0) is black (BGRA: 0, 0, 0, 255)
        let f0 = &decoded.frames[0];
        assert_eq!(f0.bgra[0..4], [0, 0, 0, 255]);

        // Frame 1: (0,0) is black, but (2,2) is red (BGRA: 0, 0, 255, 255)
        let f1 = &decoded.frames[1];
        let idx_2_2 = ((2 * 10 + 2) * 4) as usize;
        assert_eq!(f1.bgra[0..4], [0, 0, 0, 255]);
        assert_eq!(f1.bgra[idx_2_2..idx_2_2 + 4], [0, 0, 255, 255]);

        // Frame 2: (2,2) is still red (DisposeOp::None preserved), and (5,5) is blue (BGRA: 255, 0, 0, 255)
        let f2 = &decoded.frames[2];
        let idx_5_5 = ((5 * 10 + 5) * 4) as usize;
        assert_eq!(f2.bgra[idx_2_2..idx_2_2 + 4], [0, 0, 255, 255]);
        assert_eq!(f2.bgra[idx_5_5..idx_5_5 + 4], [255, 0, 0, 255]);
    }

    #[test]
    fn decode_file_dispatches_webp() {
        let res = decode_file(Path::new("non_existent_test_file.webp"));
        assert!(res.is_err());
        let err = res.err().unwrap();
        assert!(!err.contains("unsupported media type"));
        assert!(err.contains("open non_existent_test_file.webp"));
    }

    #[test]
    fn test_decode_first_frame_apng() {
        let mut buf = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut buf, 8, 8);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(5, 0).unwrap();
            let mut writer = encoder.write_header().unwrap();

            // Frame 0: green
            writer.set_frame_delay(1, 20).unwrap();
            let frame0 = vec![0u8, 255, 0, 255].repeat(8 * 8);
            writer.write_image_data(&frame0).unwrap();

            // Frame 1: red
            writer.set_frame_delay(1, 20).unwrap();
            let frame1 = vec![255u8, 0, 0, 255].repeat(8 * 8);
            writer.write_image_data(&frame1).unwrap();
        }

        let first = decode_first_frame_png_from_reader(std::io::Cursor::new(&buf)).unwrap();
        assert_eq!(first.width, 8);
        assert_eq!(first.height, 8);
        // Green in premul BGRA: [0, 255, 0, 255]
        assert_eq!(first.bgra[0..4], [0, 255, 0, 255]);
    }

    #[test]
    fn decode_file_dispatches_jpeg() {
        let res = decode_file(Path::new("non_existent_test_file.jpg"));
        assert!(res.is_err());
        let err = res.err().unwrap();
        assert!(!err.contains("unsupported media type"));
        assert!(err.contains("non_existent_test_file.jpg"));

        // Valid 4x4 red RGB JPEG payload
        const RED_4X4_JPG: &[u8] = &[
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x01, 0x00, 0x60,
            0x00, 0x60, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08,
            0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C, 0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12,
            0x13, 0x0F, 0x14, 0x1D, 0x1A, 0x1F, 0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E, 0x27, 0x20,
            0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29, 0x2C, 0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27,
            0x39, 0x3D, 0x38, 0x32, 0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF, 0xDB, 0x00, 0x43, 0x01, 0x09, 0x09,
            0x09, 0x0C, 0x0B, 0x0C, 0x18, 0x0D, 0x0D, 0x18, 0x32, 0x21, 0x1C, 0x21, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
            0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xFF, 0xC0,
            0x00, 0x11, 0x08, 0x00, 0x04, 0x00, 0x04, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11,
            0x01, 0xFF, 0xC4, 0x00, 0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
            0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05,
            0x05, 0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
            0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23,
            0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17,
            0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A,
            0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A,
            0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A,
            0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
            0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7,
            0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5,
            0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1,
            0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9, 0xFA, 0xFF, 0xC4, 0x00, 0x1F, 0x01, 0x00, 0x03,
            0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01,
            0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0xFF, 0xC4, 0x00, 0xB5, 0x11, 0x00,
            0x02, 0x01, 0x02, 0x04, 0x04, 0x03, 0x04, 0x07, 0x05, 0x04, 0x04, 0x00, 0x01, 0x02, 0x77, 0x00,
            0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71, 0x13,
            0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0, 0x15,
            0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26, 0x27,
            0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
            0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
            0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88,
            0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6,
            0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4,
            0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE2,
            0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8, 0xF9,
            0xFA, 0xFF, 0xDA, 0x00, 0x0C, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3F, 0x00, 0xE2,
            0xE8, 0xA2, 0x8A, 0xF9, 0x93, 0xF7, 0x13, 0xFF, 0xD9,
        ];
        let tmp = std::env::temp_dir().join(format!("openanima_test_{}.jpg", std::process::id()));
        std::fs::write(&tmp, RED_4X4_JPG).unwrap();

        let decoded = decode_file(&tmp);
        let first = decode_first_frame(&tmp);
        let _ = std::fs::remove_file(&tmp);

        let fs = decoded.unwrap();
        assert_eq!(fs.width, 4);
        assert_eq!(fs.height, 4);
        assert_eq!(fs.frames.len(), 1);
        assert_eq!(fs.frames[0].bgra.len(), 4 * 4 * 4);
        // Bright red in premul BGRA (tolerating slight YCbCr chroma quantization)
        assert!(fs.frames[0].bgra[2] > 230 && fs.frames[0].bgra[0] < 30 && fs.frames[0].bgra[3] == 255);
        assert_eq!(first.unwrap().bgra, fs.frames[0].bgra);
    }
}
