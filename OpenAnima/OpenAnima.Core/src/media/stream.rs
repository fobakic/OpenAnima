//! Ultra-low-memory streaming animation player with memory-mapped I/O.
//!
//! Maintains a 2-frame ring buffer (double buffered) in RAM (~1.8 MB total),
//! streaming frames on demand from memory-mapped APNG, GIF, or WebP files.
//! After the first pass faults pages into the Windows Standby List, looping
//! executes with 0 MB/s disk I/O, 0 syscalls on rewind, and 0 private commit bloat.

use std::collections::HashMap;
#[cfg(not(windows))]
use std::fs::File;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use image_webp::{DecodingError, WebPDecoder};

use super::decode::{
    clear_rect, png_to_rgba_into, rgba_to_premul_bgra, webp_raw_to_premul_bgra, Frame, FrameSet,
};

/// Owning wrapper around `Arc<memmap2::Mmap>` implementing `AsRef<[u8]>` so
/// `std::io::Cursor<MmapRef>` satisfies `'static + Read + Seek` without lifetimes or `unsafe`.
#[derive(Clone)]
pub struct MmapRef(pub Arc<memmap2::Mmap>);

impl AsRef<[u8]> for MmapRef {
    #[inline(always)]
    fn as_ref(&self) -> &[u8] {
        &self.0[..]
    }
}

static MMAP_CACHE: OnceLock<Mutex<HashMap<PathBuf, Weak<memmap2::Mmap>>>> = OnceLock::new();

/// Opens and memory-maps `path`, deduplicating active mappings via weak references.
/// Uses Windows cooperative sharing flags (`FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`)
/// and sequential scan hint (`FILE_FLAG_SEQUENTIAL_SCAN`).
fn open_mmap_cached(path: &Path) -> Result<MmapRef, String> {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let cache = MMAP_CACHE.get_or_init(|| Mutex::new(HashMap::new()));

    if let Ok(mut map) = cache.lock() {
        if let Some(weak) = map.get(&canon) {
            if let Some(arc) = weak.upgrade() {
                return Ok(MmapRef(arc));
            }
        }
        // Lazily prune stale weak entries
        map.retain(|_, v| v.strong_count() > 0);
    }

    #[cfg(windows)]
    let file = {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_ALL: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0004;
        const FILE_FLAG_SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_ALL)
            .custom_flags(FILE_FLAG_SEQUENTIAL_SCAN)
            .open(&canon)
            .map_err(|e| format!("open {}: {e}", path.display()))?
    };
    #[cfg(not(windows))]
    let file = File::open(&canon).map_err(|e| format!("open {}: {e}", path.display()))?;

    let len = file
        .metadata()
        .map_err(|e| format!("metadata {}: {e}", path.display()))?
        .len();
    if len == 0 {
        return Err(format!("file {} is empty", path.display()));
    }

    let mmap = unsafe { memmap2::MmapOptions::new().map(&file) }
        .map_err(|e| format!("mmap {}: {e}", path.display()))?;
    let arc = Arc::new(mmap);

    if let Ok(mut map) = cache.lock() {
        map.insert(canon, Arc::downgrade(&arc));
    }

    Ok(MmapRef(arc))
}

/// Streaming frame decoder trait.
pub trait StreamingDecoder: Send {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn total_frames(&self) -> usize;
    /// Decodes the next frame. Returns `Ok(Some(Frame))` or `Ok(None)` when EOF is reached.
    fn decode_next_frame(&mut self) -> Result<Option<Frame>, String>;
    /// Rewinds the source to the beginning for seamless looping.
    fn rewind(&mut self) -> Result<(), String>;
}

/// APNG Streaming Decoder: decodes frames incrementally from memory-mapped pages,
/// keeping only 1 compositing canvas in private RAM.
pub struct ApngStreamDecoder {
    source: MmapRef,
    reader: png::Reader<Cursor<MmapRef>>,
    width: u32,
    height: u32,
    num_frames: usize,
    canvas: Vec<u8>,
    scratch: Vec<u8>,
    rgba_scratch: Vec<u8>,
    seen_any: bool,
    is_animated: bool,
}

impl ApngStreamDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        let source = open_mmap_cached(path)?;
        let mut decoder = png::Decoder::new(Cursor::new(source.clone()));
        decoder.set_transformations(
            png::Transformations::EXPAND
                | png::Transformations::STRIP_16
                | png::Transformations::ALPHA,
        );
        let reader = decoder
            .read_info()
            .map_err(|e| format!("png header: {e}"))?;

        let (width, height) = reader.info().size();
        if width == 0 || height == 0 {
            return Err("png has zero size".into());
        }

        let canvas_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "png dimensions overflow".to_string())?;

        let num_frames = reader
            .info()
            .animation_control
            .as_ref()
            .map(|ac| ac.num_frames as usize)
            .unwrap_or(1);

        let is_animated = reader.info().is_animated();
        let scratch_size = reader.output_buffer_size().max(canvas_bytes);

        Ok(Self {
            source,
            reader,
            width,
            height,
            num_frames,
            canvas: vec![0u8; canvas_bytes],
            scratch: vec![0u8; scratch_size],
            rgba_scratch: vec![0u8; canvas_bytes],
            seen_any: false,
            is_animated,
        })
    }
}

impl StreamingDecoder for ApngStreamDecoder {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn total_frames(&self) -> usize {
        self.num_frames
    }

    fn decode_next_frame(&mut self) -> Result<Option<Frame>, String> {
        let needed_size = self.reader.output_buffer_size();
        if self.scratch.len() < needed_size {
            self.scratch.resize(needed_size, 0);
        }

        let out = match self.reader.next_frame(&mut self.scratch[..needed_size]) {
            Ok(info) => info,
            Err(_) => return Ok(None),
        };

        let control = self.reader.info().frame_control.clone();

        match control {
            None => {
                if self.seen_any {
                    return Ok(None);
                }
                if !self.is_animated {
                    png_to_rgba_into(
                        &self.scratch[..needed_size],
                        out.width,
                        out.height,
                        out.color_type,
                        &mut self.canvas,
                    );
                    return Ok(Some(Frame {
                        width: self.width,
                        height: self.height,
                        delay_ms: 100,
                        bgra: rgba_to_premul_bgra(&self.canvas),
                    }));
                }
                // Animated APNG: IDAT without fcTL is the non-animated fallback image.
                // Do not pollute `self.canvas`; advance to animation frame 0.
                self.decode_next_frame()
            }
            Some(fc) => {
                self.seen_any = true;
                let fw = fc.width.min(self.width);
                let fh = fc.height.min(self.height);

                let saved = if fc.dispose_op == png::DisposeOp::Previous {
                    Some(self.canvas.clone())
                } else {
                    None
                };

                // Decode using the actual frame output dimensions so row stride never skews.
                png_to_rgba_into(
                    &self.scratch[..needed_size],
                    out.width,
                    out.height,
                    out.color_type,
                    &mut self.rgba_scratch,
                );
                let src = &self.rgba_scratch[..];
                let src_stride = (out.width as usize).saturating_mul(4);
                let dst_stride = (self.width as usize).saturating_mul(4);

                if fc.x_offset < self.width && fc.y_offset < self.height {
                    let copy_w_px = fw.min(out.width).min(self.width - fc.x_offset) as usize;
                    let copy_bytes = copy_w_px * 4;
                    let rows = fh.min(out.height).min(self.height - fc.y_offset) as usize;
                    let x_bytes = (fc.x_offset as usize) * 4;

                    if copy_bytes > 0 {
                        for y in 0..rows {
                            let dy = (fc.y_offset as usize) + y;
                            let src_start = y * src_stride;
                            let dst_start = dy * dst_stride + x_bytes;
                            if src_start + copy_bytes > src.len()
                                || dst_start + copy_bytes > self.canvas.len()
                            {
                                break;
                            }
                            if fc.blend_op == png::BlendOp::Over {
                                alpha_over_slice(
                                    &mut self.canvas[dst_start..dst_start + copy_bytes],
                                    &src[src_start..src_start + copy_bytes],
                                );
                            } else {
                                self.canvas[dst_start..dst_start + copy_bytes]
                                    .copy_from_slice(&src[src_start..src_start + copy_bytes]);
                            }
                        }
                    }
                }

                let den = if fc.delay_den == 0 { 100 } else { fc.delay_den as u32 };
                let delay_ms = ((fc.delay_num as u32 * 1000) / den).max(10);

                let frame = Frame {
                    width: self.width,
                    height: self.height,
                    delay_ms,
                    bgra: rgba_to_premul_bgra(&self.canvas),
                };

                match fc.dispose_op {
                    png::DisposeOp::Background => {
                        clear_rect(
                            &mut self.canvas,
                            self.width,
                            self.height,
                            fc.x_offset,
                            fc.y_offset,
                            fw,
                            fh,
                        );
                    }
                    png::DisposeOp::Previous => {
                        if let Some(saved) = saved {
                            self.canvas = saved;
                        }
                    }
                    _ => {}
                }

                Ok(Some(frame))
            }
        }
    }

    fn rewind(&mut self) -> Result<(), String> {
        let mut decoder = png::Decoder::new(Cursor::new(self.source.clone()));
        decoder.set_transformations(
            png::Transformations::EXPAND
                | png::Transformations::STRIP_16
                | png::Transformations::ALPHA,
        );
        self.reader = decoder
            .read_info()
            .map_err(|e| format!("png header rewind: {e}"))?;

        self.canvas.fill(0);
        self.seen_any = false;
        Ok(())
    }
}

/// GIF Streaming Decoder backed by memory-mapped pages.
pub struct GifStreamDecoder {
    source: MmapRef,
    reader: gif::Decoder<Cursor<MmapRef>>,
    width: u32,
    height: u32,
    canvas: Vec<u8>,
    num_frames: usize,
    total_detected: Option<usize>,
}

impl GifStreamDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        let source = open_mmap_cached(path)?;
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let reader = options
            .read_info(Cursor::new(source.clone()))
            .map_err(|e| format!("gif header: {e}"))?;

        let width = reader.width() as u32;
        let height = reader.height() as u32;
        if width == 0 || height == 0 {
            return Err("gif has zero size".into());
        }

        let canvas_bytes = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "gif dimensions overflow".to_string())?;

        Ok(Self {
            source,
            reader,
            width,
            height,
            canvas: vec![0u8; canvas_bytes],
            num_frames: 0,
            total_detected: None,
        })
    }
}

impl StreamingDecoder for GifStreamDecoder {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn total_frames(&self) -> usize {
        self.total_detected.unwrap_or(self.num_frames).max(1)
    }

    fn decode_next_frame(&mut self) -> Result<Option<Frame>, String> {
        let frame = match self.reader.read_next_frame() {
            Ok(Some(f)) => f,
            Ok(None) => return Ok(None),
            Err(_) => return Ok(None),
        };

        let fw = frame.width as u32;
        let fh = frame.height as u32;
        let left = frame.left as u32;
        let top = frame.top as u32;

        let saved = if frame.dispose == gif::DisposalMethod::Previous {
            Some(self.canvas.clone())
        } else {
            None
        };

        let copy_cols = fw.min(self.width.saturating_sub(left)) as usize;
        let src: &[u8] = frame.buffer.as_ref();

        for y in 0..fh {
            let dy = top + y;
            if dy >= self.height {
                break;
            }
            let src_row_start = (y as usize) * (fw as usize) * 4;
            let dst_row_start = ((dy as usize) * (self.width as usize) + (left as usize)) * 4;
            let src_row_end = src_row_start + copy_cols * 4;
            let dst_row_end = dst_row_start + copy_cols * 4;

            if src_row_end <= src.len() && dst_row_end <= self.canvas.len() {
                let src_slice = &src[src_row_start..src_row_end];
                let dst_slice = &mut self.canvas[dst_row_start..dst_row_end];
                for (s, d) in src_slice.chunks_exact(4).zip(dst_slice.chunks_exact_mut(4)) {
                    if s[3] != 0 {
                        d.copy_from_slice(s);
                    }
                }
            }
        }

        let delay_ms = (frame.delay as u32).saturating_mul(10).max(10);
        let result_frame = Frame {
            width: self.width,
            height: self.height,
            delay_ms,
            bgra: rgba_to_premul_bgra(&self.canvas),
        };

        match frame.dispose {
            gif::DisposalMethod::Background => {
                clear_rect(&mut self.canvas, self.width, self.height, left, top, fw, fh);
            }
            gif::DisposalMethod::Previous => {
                if let Some(saved) = saved {
                    self.canvas = saved;
                }
            }
            _ => {}
        }

        self.num_frames += 1;
        Ok(Some(result_frame))
    }

    fn rewind(&mut self) -> Result<(), String> {
        if self.num_frames > 0 {
            self.total_detected = Some(self.num_frames);
        }
        self.num_frames = 0;
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        self.reader = options
            .read_info(Cursor::new(self.source.clone()))
            .map_err(|e| format!("gif header rewind: {e}"))?;

        self.canvas.fill(0);
        Ok(())
    }
}

/// Lazy WebP Streaming Decoder backed by memory-mapped pages (0 eager multi-frame heap buffer).
pub struct WebpStreamDecoder {
    decoder: WebPDecoder<Cursor<MmapRef>>,
    width: u32,
    height: u32,
    has_alpha: bool,
    is_animated: bool,
    num_frames: usize,
    scratch: Vec<u8>,
    static_emitted: bool,
}

impl WebpStreamDecoder {
    pub fn open(path: &Path) -> Result<Self, String> {
        let source = open_mmap_cached(path)?;
        let decoder = WebPDecoder::new(Cursor::new(source))
            .map_err(|e| format!("webp header: {e}"))?;

        let (width, height) = decoder.dimensions();
        if width == 0 || height == 0 {
            return Err("webp has zero size".into());
        }

        let has_alpha = decoder.has_alpha();
        let is_animated = decoder.is_animated();
        let num_frames = if is_animated {
            (decoder.num_frames() as usize).max(1)
        } else {
            1
        };
        let buf_size = decoder
            .output_buffer_size()
            .ok_or_else(|| "webp dimensions overflow".to_string())?;

        Ok(Self {
            decoder,
            width,
            height,
            has_alpha,
            is_animated,
            num_frames,
            scratch: vec![0u8; buf_size],
            static_emitted: false,
        })
    }
}

impl StreamingDecoder for WebpStreamDecoder {
    fn width(&self) -> u32 {
        self.width
    }

    fn height(&self) -> u32 {
        self.height
    }

    fn total_frames(&self) -> usize {
        self.num_frames
    }

    fn decode_next_frame(&mut self) -> Result<Option<Frame>, String> {
        if !self.is_animated {
            if self.static_emitted {
                return Ok(None);
            }
            self.decoder
                .read_image(&mut self.scratch)
                .map_err(|e| format!("webp static decode: {e}"))?;
            self.static_emitted = true;
            return Ok(Some(Frame {
                width: self.width,
                height: self.height,
                delay_ms: 100,
                bgra: webp_raw_to_premul_bgra(&self.scratch, self.has_alpha),
            }));
        }

        match self.decoder.read_frame(&mut self.scratch) {
            Ok(delay) => Ok(Some(Frame {
                width: self.width,
                height: self.height,
                delay_ms: delay.max(10),
                bgra: webp_raw_to_premul_bgra(&self.scratch, self.has_alpha),
            })),
            Err(DecodingError::NoMoreFrames) => Ok(None),
            Err(_) => Ok(None),
        }
    }

    fn rewind(&mut self) -> Result<(), String> {
        if self.is_animated {
            self.decoder.reset_animation();
        } else {
            self.static_emitted = false;
        }
        Ok(())
    }
}

/// Double-buffered streaming player maintaining 2 frames in RAM.
pub struct StreamingPlayer {
    decoder: Box<dyn StreamingDecoder>,
    ring: [Option<Frame>; 2],
    active_slot: usize,
    frame_index: usize,
    total_frames: usize,
    is_animated: bool,
    source: String,
}

impl StreamingPlayer {
    pub fn open(path: &Path) -> Result<Self, String> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        let mut decoder: Box<dyn StreamingDecoder> = match ext.as_str() {
            "png" | "apng" => Box::new(ApngStreamDecoder::open(path)?),
            "gif" => Box::new(GifStreamDecoder::open(path)?),
            "webp" => Box::new(WebpStreamDecoder::open(path)?),
            other => return Err(format!("unsupported streaming format '{other}'")),
        };

        let f0 = decoder
            .decode_next_frame()?
            .ok_or_else(|| "animation has no frames".to_string())?;

        // Probe frame 1 directly WITHOUT calling rewind(), so single-frame static
        // files are detected cleanly with zero extra disk/decode work.
        let f1 = decoder.decode_next_frame()?;
        let is_animated = f1.is_some();
        let total_frames = if is_animated {
            decoder.total_frames().max(2)
        } else {
            1
        };

        Ok(Self {
            decoder,
            ring: [Some(f0), f1],
            active_slot: 0,
            frame_index: 0,
            total_frames,
            is_animated,
            source: path.display().to_string(),
        })
    }

    #[inline(always)]
    pub fn current_frame(&self) -> &Frame {
        self.ring[self.active_slot]
            .as_ref()
            .expect("active frame must be present")
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub fn frame_index(&self) -> usize {
        self.frame_index
    }

    #[inline(always)]
    pub fn total_frames(&self) -> usize {
        self.decoder.total_frames().max(self.total_frames).max(1)
    }

    #[inline(always)]
    pub fn is_animated(&self) -> bool {
        self.is_animated
    }

    #[inline(always)]
    pub fn width(&self) -> u32 {
        self.decoder.width()
    }

    #[inline(always)]
    pub fn height(&self) -> u32 {
        self.decoder.height()
    }

    #[inline(always)]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Consumes a non-animated player to extract its single decoded frame without re-reading disk.
    fn into_single_frame_set(mut self) -> FrameSet {
        let width = self.width();
        let height = self.height();
        let frame = self.ring[self.active_slot]
            .take()
            .expect("active frame must be present");
        FrameSet {
            frames: vec![frame],
            width,
            height,
            source: self.source,
        }
    }

    /// Advances playback: swaps active slot to prefetched standby slot,
    /// then decodes the next frame into the freed standby slot.
    pub fn advance(&mut self) -> u32 {
        if !self.is_animated {
            return self.current_frame().delay_ms;
        }

        let standby_slot = 1 - self.active_slot;
        if self.ring[standby_slot].is_none() {
            let _ = self.prefetch_standby();
        }

        if self.ring[standby_slot].is_some() {
            self.active_slot = standby_slot;
            let total = self.total_frames();
            self.total_frames = total;
            self.frame_index = (self.frame_index + 1) % total.max(1);
        }

        let delay_ms = self.current_frame().delay_ms;
        let _ = self.prefetch_standby();
        delay_ms
    }

    fn prefetch_standby(&mut self) -> Result<(), String> {
        let standby_slot = 1 - self.active_slot;
        let mut next = self.decoder.decode_next_frame()?;
        if next.is_none() {
            // Reached EOF: rewind cursor in memory to start seamlessly (0 syscalls)
            self.decoder.rewind()?;
            self.total_frames = self.decoder.total_frames().max(self.total_frames);
            next = self.decoder.decode_next_frame()?;
        }
        if let Some(frame) = next {
            self.ring[standby_slot] = Some(frame);
        }
        Ok(())
    }
}

/// Unified Frame Provider: abstracts in-memory FrameSet vs on-demand StreamingPlayer.
pub enum FrameProvider {
    Static {
        frames: Arc<FrameSet>,
        index: usize,
    },
    Streaming(StreamingPlayer),
}

impl FrameProvider {
    /// Opens media: static single-frame images stay in `Static` (dropping the mmap);
    /// animated media streams via double-buffered `StreamingPlayer` (< 2 MB private RAM).
    pub fn open(path: &Path) -> Result<Self, String> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        if ext == "jpg" || ext == "jpeg" {
            let frames = Arc::new(super::decode::decode_file(path)?);
            return Ok(FrameProvider::Static { frames, index: 0 });
        }
        match StreamingPlayer::open(path) {
            Ok(player) => {
                if player.is_animated() {
                    Ok(FrameProvider::Streaming(player))
                } else {
                    let frames = Arc::new(player.into_single_frame_set());
                    Ok(FrameProvider::Static { frames, index: 0 })
                }
            }
            Err(_) => {
                let frames = Arc::new(super::decode::decode_file(path)?);
                Ok(FrameProvider::Static { frames, index: 0 })
            }
        }
    }

    pub fn from_frames(frames: Arc<FrameSet>) -> Self {
        if frames.frames.len() > 30 && !frames.source.is_empty() && Path::new(&frames.source).exists() {
            if let Ok(player) = StreamingPlayer::open(Path::new(&frames.source)) {
                if player.is_animated() {
                    return FrameProvider::Streaming(player);
                }
            }
        }
        FrameProvider::Static { frames, index: 0 }
    }

    #[inline(always)]
    pub fn is_animated(&self) -> bool {
        match self {
            FrameProvider::Static { frames, .. } => frames.frames.len() > 1,
            FrameProvider::Streaming(player) => player.is_animated(),
        }
    }

    #[inline(always)]
    pub fn current_frame(&self) -> &Frame {
        match self {
            FrameProvider::Static { frames, index } => {
                let idx = *index % frames.frames.len().max(1);
                &frames.frames[idx]
            }
            FrameProvider::Streaming(player) => player.current_frame(),
        }
    }

    #[inline(always)]
    pub fn advance(&mut self) -> u32 {
        match self {
            FrameProvider::Static { frames, index } => {
                if frames.frames.is_empty() {
                    return 100;
                }
                *index = (*index + 1) % frames.frames.len();
                frames.frames[*index].delay_ms
            }
            FrameProvider::Streaming(player) => player.advance(),
        }
    }

    #[inline(always)]
    pub fn width(&self) -> u32 {
        match self {
            FrameProvider::Static { frames, .. } => frames.width,
            FrameProvider::Streaming(player) => player.width(),
        }
    }

    #[inline(always)]
    pub fn height(&self) -> u32 {
        match self {
            FrameProvider::Static { frames, .. } => frames.height,
            FrameProvider::Streaming(player) => player.height(),
        }
    }

    #[inline(always)]
    pub fn total_frames(&self) -> usize {
        match self {
            FrameProvider::Static { frames, .. } => frames.frames.len(),
            FrameProvider::Streaming(player) => player.total_frames(),
        }
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub fn frame_index(&self) -> usize {
        match self {
            FrameProvider::Static { index, .. } => *index,
            FrameProvider::Streaming(player) => player.frame_index(),
        }
    }

    #[inline(always)]
    pub fn source(&self) -> &str {
        match self {
            FrameProvider::Static { frames, .. } => &frames.source,
            FrameProvider::Streaming(player) => player.source(),
        }
    }
}

/// Helper: Source-over alpha blend of `src` onto `dst` (both straight RGBA).
fn alpha_over_slice(dst: &mut [u8], src: &[u8]) {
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
