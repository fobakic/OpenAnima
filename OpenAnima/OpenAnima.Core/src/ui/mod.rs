//! The native Rust Pixel-Art GUI module for OpenAnima.
//!
//! Powered by a pure CPU Software 2D backend (softbuffer + winit) that completely
//! eliminates all GPU vendor ICD dependencies (zero atio6axx.dll / nvoglv64.dll in RAM).
//! Reaches strictly 10–14 MB active working set and ~2–3 MB in system tray.

pub mod ai_remover;
pub mod blueprint_graph;
pub mod channel;
pub mod host;
pub mod hub;
pub mod hub_publish;
pub mod icons;
pub mod pet_packer;
pub mod pixel_menu;
pub mod theme;
pub mod tray;
pub mod triggers_ui;
pub mod widgets;

pub use host::{request_show_ui_window, wake_ui};

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use crossbeam_channel::Receiver;
use egui::{pos2, vec2, Color32, Rect};

use crate::media::decode::Frame;
use crate::media::decode_first_frame;
use crate::pet::{self, PetPack};
use channel::{EngineChannelSender, EngineCommand, EngineEvent, HotkeyBinding, OverlayLaunchParams, PetLaunchParams};
use ai_remover::{render_ai_remover_modal, AiRemoverModalState};
use icons::*;
use hub::{HubCategory, HubState, HUB_REPO_URL};
use hub_publish::{render_hub_publish_modal, HubPublishModalState};
use pet_packer::{render_pet_packer_modal, PetPackerModalState};
use triggers_ui::{render_triggers_modal, PersistedTriggerBinding, TriggersModalState};
use theme::{apply_pixel_style, draw_pixel_bevel, snap_rect, PixelPalette, ThemeKind};
use tray::SysTray;
use widgets::*;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub enum ConversionMsg {
    Progress(f32),
    Status(String),
    Completed(PathBuf),
    Error(String),
}

#[derive(Default)]
pub struct ConverterModalState {
    pub is_open: bool,
    pub source_path: String,
    pub output_path: String,
    pub output_path_manual: bool,
    pub target_fps: f64,
    pub max_size_idx: usize,
    /// Background removal mode: 0 = None, 1 = Chroma Key, 2 = AI (Rembg / ONNX)
    pub bg_mode: usize,
    pub chroma_auto: bool,
    pub chroma_color: [u8; 3],
    pub chroma_tolerance: u8,
    pub chroma_contiguous: bool,
    pub ai_model_idx: usize,
    pub ai_alpha_matting: bool,
    pub is_converting: bool,
    pub progress: f32,
    pub status: String,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub channel_rx: Option<crossbeam_channel::Receiver<ConversionMsg>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DialogKind {
    PickOverlay,
    PickPet,
    ConverterSrc,
    ConverterOut,
    AiSrc,
    AiOut,
    HubPublishFile,
    PetPackerSlot(usize),
    PetPackerSave,
    TriggerFolder,
}

#[derive(Default)]
pub struct ChromaStudioState {
    pub is_open: bool,
    pub item_idx: Option<usize>,
    pub raw_bgra: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub scratch_bgra: Vec<u8>,
    pub preview_texture: Option<egui::TextureHandle>,
    pub hex_input: String,
    pub show_original: bool,
    pub hovered_rgb: Option<[u8; 3]>,
    pub error: Option<String>,
    pub needs_reprocess: bool,
}

impl ChromaStudioState {
    pub fn close(&mut self) {
        self.is_open = false;
        self.item_idx = None;
        self.raw_bgra.clear();
        self.raw_bgra.shrink_to_fit();
        self.scratch_bgra.clear();
        self.scratch_bgra.shrink_to_fit();
        self.preview_texture = None;
        self.hovered_rgb = None;
        self.error = None;
        self.needs_reprocess = false;
        self.show_original = false;
    }

    pub fn open(&mut self, idx: usize, item: &UiAnimationItem, ctx: &egui::Context) {
        self.close();
        self.is_open = true;
        self.item_idx = Some(idx);
        self.hex_input = format!(
            "#{:02X}{:02X}{:02X}",
            item.chroma_color[0], item.chroma_color[1], item.chroma_color[2]
        );

        match decode_first_frame(&item.file_path) {
            Ok(frame) if frame.width > 0 && frame.height > 0 => {
                const MAX_STUDIO_PREVIEW: u32 = 256;
                let (w, h, bgra) =
                    if frame.width > MAX_STUDIO_PREVIEW || frame.height > MAX_STUDIO_PREVIEW {
                        let scale = (MAX_STUDIO_PREVIEW as f32 / frame.width as f32)
                            .min(MAX_STUDIO_PREVIEW as f32 / frame.height as f32);
                        let tw = ((frame.width as f32 * scale).round() as u32).max(1);
                        let th = ((frame.height as f32 * scale).round() as u32).max(1);
                        let mut down = vec![0u8; (tw * th * 4) as usize];
                        crate::media::resample_nearest_into(
                            &frame.bgra,
                            frame.width,
                            frame.height,
                            &mut down,
                            tw,
                            th,
                        );
                        (tw, th, down)
                    } else {
                        (frame.width, frame.height, frame.bgra)
                    };
                self.width = w;
                self.height = h;
                self.raw_bgra = bgra;
                self.reprocess(item, ctx);
            }
            Ok(_) => {
                self.error = Some("Zero image dimensions".into());
            }
            Err(e) => {
                self.error = Some(e);
            }
        }
    }

    pub fn reprocess(&mut self, item: &UiAnimationItem, ctx: &egui::Context) {
        self.needs_reprocess = false;
        if self.width == 0 || self.height == 0 || self.raw_bgra.is_empty() {
            return;
        }
        self.scratch_bgra.clear();
        self.scratch_bgra.extend_from_slice(&self.raw_bgra);

        if !self.show_original && item.chroma_enabled {
            let cfg = crate::media::chroma::ChromaKeyConfig {
                enabled: true,
                color_rgb: item.chroma_color,
                tolerance: (item.chroma_tolerance as f32 / 100.0).clamp(0.001, 1.0),
                contiguous: item.chroma_contiguous,
                feather: (item.chroma_feather as f32 / 100.0).clamp(0.0, 0.25),
            };
            crate::media::chroma::apply_chroma_key_inplace(
                &mut self.scratch_bgra,
                self.width as usize,
                self.height as usize,
                &cfg,
            );
        }

        for px in self.scratch_bgra.chunks_exact_mut(4) {
            px.swap(0, 2);
        }

        let color_img = egui::ColorImage::from_rgba_premultiplied(
            [self.width as usize, self.height as usize],
            &self.scratch_bgra,
        );
        if let Some(tex) = &mut self.preview_texture {
            tex.set(color_img, egui::TextureOptions::NEAREST);
        } else {
            self.preview_texture = Some(ctx.load_texture(
                "chroma_studio_preview",
                color_img,
                egui::TextureOptions::NEAREST,
            ));
        }
    }

    fn sample_unpremul_rgb(&self, px: u32, py: u32) -> Option<[u8; 3]> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let x = px.min(self.width - 1) as usize;
        let y = py.min(self.height - 1) as usize;
        let idx = (y * self.width as usize + x) * 4;
        if idx + 3 >= self.raw_bgra.len() {
            return None;
        }
        let b = self.raw_bgra[idx];
        let g = self.raw_bgra[idx + 1];
        let r = self.raw_bgra[idx + 2];
        let a = self.raw_bgra[idx + 3];
        if a == 0 {
            return None;
        }
        if a == 255 {
            return Some([r, g, b]);
        }
        let a_f = a as f32;
        Some([
            ((r as f32 * 255.0 / a_f).round().clamp(0.0, 255.0)) as u8,
            ((g as f32 * 255.0 / a_f).round().clamp(0.0, 255.0)) as u8,
            ((b as f32 * 255.0 / a_f).round().clamp(0.0, 255.0)) as u8,
        ])
    }

    fn auto_detect_corner_color(&self) -> Option<[u8; 3]> {
        if self.width == 0 || self.height == 0 {
            return None;
        }
        let coords = [
            (0, 0),
            (self.width - 1, 0),
            (0, self.height - 1),
            (self.width - 1, self.height - 1),
        ];
        let samples: Vec<[u8; 3]> = coords
            .into_iter()
            .filter_map(|(x, y)| self.sample_unpremul_rgb(x, y))
            .collect();
        if samples.is_empty() {
            return None;
        }
        // Pick the sample closest to the others (robust median even if 1 corner touches subject)
        let mut best_idx = 0;
        let mut best_dist = i64::MAX;
        for (i, a) in samples.iter().enumerate() {
            let mut sum = 0i64;
            for b in &samples {
                let dr = a[0] as i64 - b[0] as i64;
                let dg = a[1] as i64 - b[1] as i64;
                let db = a[2] as i64 - b[2] as i64;
                sum += dr * dr + dg * dg + db * db;
            }
            if sum < best_dist {
                best_dist = sum;
                best_idx = i;
            }
        }
        Some(samples[best_idx])
    }
}

pub fn set_autostart(enable: bool) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;

        if let Ok(exe_path) = std::env::current_exe() {
            if enable {
                let _ = std::process::Command::new("reg")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "add",
                        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                        "/v",
                        "OpenAnima",
                        "/t",
                        "REG_SZ",
                        "/d",
                        &format!("\"{}\" --minimized", exe_path.display()),
                        "/f",
                    ])
                    .spawn();
            } else {
                let _ = std::process::Command::new("reg")
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "delete",
                        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                        "/v",
                        "OpenAnima",
                        "/f",
                    ])
                    .spawn();
            }
        }
    }
}


// ============================================================================
// Config Models (Syncs 1-to-1 with %APPDATA%\OpenAnima\config.json)
// ============================================================================

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistedConfig {
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default)]
    pub theme: ThemeKind,
    #[serde(default = "default_true")]
    pub minimize_to_tray_on_close: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default)]
    pub auto_start_with_windows: bool,
    #[serde(default = "default_true")]
    pub restore_overlays_on_startup: bool,
    #[serde(default = "default_true")]
    pub aggressive_memory_trimming: bool,
    #[serde(default = "default_profile")]
    pub active_profile_id: String,
    #[serde(default = "default_true")]
    pub global_hotkeys_enabled: bool,
    #[serde(default)]
    pub profiles: Vec<PersistedProfile>,
    #[serde(default)]
    pub animations: Vec<PersistedAnimation>,
    #[serde(default)]
    pub pets: Vec<PersistedPet>,
    #[serde(default)]
    pub trigger_bindings: Vec<PersistedTriggerBinding>,
}

fn default_lang() -> String { "en".to_string() }
fn default_true() -> bool { true }
fn default_profile() -> String { "gaming".to_string() }

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistedProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub is_built_in: bool,
    #[serde(default)]
    pub hotkey: Option<PersistedHotkey>,
    #[serde(default)]
    pub global_hide_all: bool,
    #[serde(default)]
    pub force_click_through: Option<bool>,
    #[serde(default)]
    pub disable_physics: Option<bool>,
    #[serde(default)]
    pub target_alpha: Option<f64>,
    #[serde(default)]
    pub target_scale: Option<f64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistedHotkey {
    pub modifiers: u32,
    pub virtual_key: u32,
    pub display_text: String,
    pub is_enabled: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistedAnimation {
    pub file_path: String,
    #[serde(default = "default_pos_x")]
    pub x: i32,
    #[serde(default = "default_pos_y")]
    pub y: i32,
    #[serde(default = "default_alpha")]
    pub alpha: f64,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default = "default_true")]
    pub smooth: bool,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    #[serde(default)]
    pub click_through: bool,
    #[serde(default)]
    pub physics: bool,
    #[serde(default = "default_true")]
    pub bouncy: bool,
    #[serde(default)]
    pub chroma_key: bool,
    #[serde(default = "default_chroma_color")]
    pub chroma_color: String,
    #[serde(default = "default_chroma_tolerance", deserialize_with = "deserialize_tolerance_u8")]
    pub chroma_tolerance: u8,
    #[serde(default = "default_true")]
    pub chroma_contiguous: bool,
    #[serde(default = "default_chroma_feather")]
    pub chroma_feather: u8,
    #[serde(default)]
    pub is_playing: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistedPet {
    pub file_path: String,
    #[serde(default = "default_pos_x")]
    pub x: i32,
    #[serde(default = "default_pos_y")]
    pub y: i32,
    #[serde(default = "default_alpha")]
    pub alpha: f64,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default = "default_true")]
    pub smooth: bool,
    #[serde(default = "default_true")]
    pub always_on_top: bool,
    #[serde(default)]
    pub click_through: bool,
    #[serde(default = "default_true")]
    pub bouncy: bool,
    #[serde(default = "default_true")]
    pub unique_enabled: bool,
    #[serde(default)]
    pub is_playing: bool,
}

fn deserialize_tolerance_u8<'de, D>(deserializer: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
    if let Some(u) = val.as_u64() {
        Ok(u.min(255) as u8)
    } else if let Some(f) = val.as_f64() {
        Ok(f.round().clamp(0.0, 255.0) as u8)
    } else {
        Ok(15)
    }
}

fn default_pos_x() -> i32 { 200 }
fn default_pos_y() -> i32 { 200 }
fn default_alpha() -> f64 { 1.0 }
fn default_scale() -> f64 { 20.0 }
fn default_chroma_color() -> String { "#FFFFFF".into() }
fn default_chroma_tolerance() -> u8 { 15 }
fn default_chroma_feather() -> u8 { 4 }

fn get_config_path() -> Option<PathBuf> {
    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("OpenAnima");
        let _ = fs::create_dir_all(&dir);
        return Some(dir.join("config.json"));
    }
    None
}

// ============================================================================
// UI State & Models
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiTab {
    Library,
    Pets,
    CommunityHub,
    Tools,
    Settings,
}

#[derive(Clone, Default)]
pub enum PreviewState {
    #[default]
    None,
    Ready(egui::TextureHandle),
    Failed,
}

#[derive(Clone)]
pub struct UiAnimationItem {
    pub file_path: PathBuf,
    pub name: String,
    pub format: String,
    pub is_playing: bool,
    pub overlay_id: Option<u64>,
    pub scale: f64, // 5..100%
    pub fps: i32,
    pub alpha: f64, // 0..100%
    pub smooth: bool,
    pub always_on_top: bool,
    pub click_through: bool,
    pub physics: bool,
    pub bouncy: bool,
    pub chroma_enabled: bool,
    pub chroma_color: [u8; 3],
    pub chroma_tolerance: u8,
    pub chroma_contiguous: bool,
    pub chroma_feather: u8,
    pub preview_state: PreviewState,
    pub is_missing: bool,
    pub x: i32,
    pub y: i32,
}

impl UiAnimationItem {
    pub fn from_path(path: PathBuf) -> Self {
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Animation")
            .to_string();
        let format = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "IMG".into());

        Self {
            file_path: path,
            name,
            format,
            is_playing: false,
            overlay_id: None,
            scale: 20.0,
            fps: 60,
            alpha: 100.0,
            smooth: true,
            always_on_top: true,
            click_through: false,
            physics: false,
            bouncy: true,
            chroma_enabled: false,
            chroma_color: [255, 255, 255],
            chroma_tolerance: 15,
            chroma_contiguous: true,
            chroma_feather: 4,
            preview_state: PreviewState::None,
            is_missing: false,
            x: 200,
            y: 200,
        }
    }

    pub fn from_persisted(p: &PersistedAnimation) -> Self {
        let path = PathBuf::from(&p.file_path);
        let exists = path.exists();
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Animation")
            .to_string();
        let format = path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "IMG".into());

        let alpha_percent = (p.alpha * 100.0).clamp(0.0, 100.0);
        let scale_percent = if p.scale <= 1.0 && p.scale > 0.05 { p.scale * 100.0 } else { p.scale };

        Self {
            file_path: path,
            name,
            format,
            is_playing: p.is_playing,
            overlay_id: None,
            scale: scale_percent,
            fps: 60,
            alpha: alpha_percent,
            smooth: p.smooth,
            always_on_top: p.always_on_top,
            click_through: p.click_through,
            physics: p.physics,
            bouncy: p.bouncy,
            chroma_enabled: p.chroma_key,
            chroma_color: parse_hex_color(&p.chroma_color),
            chroma_tolerance: p.chroma_tolerance,
            chroma_contiguous: p.chroma_contiguous,
            chroma_feather: p.chroma_feather.min(25),
            preview_state: PreviewState::None,
            is_missing: !exists,
            x: p.x,
            y: p.y,
        }
    }

    /// Pre-decodes frame 0 to generate a crisp nearest-neighbor RGBA thumbnail.
    /// Caches state (Ready or Failed) so non-image/missing files don't re-read disk at 60 FPS.
    pub fn ensure_preview(&mut self, ctx: &egui::Context) {
        if !matches!(self.preview_state, PreviewState::None) {
            return;
        }
        if !self.file_path.exists() {
            self.preview_state = PreviewState::Failed;
            self.is_missing = true;
            return;
        }
        match decode_first_frame(&self.file_path) {
            Ok(first_frame) => {
                match upload_thumb_texture(ctx, &self.file_path, first_frame, "thumb") {
                    Some(handle) => self.preview_state = PreviewState::Ready(handle),
                    None => self.preview_state = PreviewState::Failed,
                }
            }
            Err(_) => {
                self.preview_state = PreviewState::Failed;
            }
        }
    }
}

fn try_parse_hex_color(hex: &str) -> Option<[u8; 3]> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&clean[0..2], 16),
            u8::from_str_radix(&clean[2..4], 16),
            u8::from_str_radix(&clean[4..6], 16),
        ) {
            return Some([r, g, b]);
        }
    }
    None
}

fn parse_hex_color(hex: &str) -> [u8; 3] {
    try_parse_hex_color(hex).unwrap_or([255, 255, 255])
}

fn get_process_telemetry() -> (f64, f64, u32) {
    let pid = unsafe { windows::Win32::System::Threading::GetCurrentProcessId() };
    let ws_mb = crate::app::working_set_mb();
    let priv_mb = crate::app::private_usage_mb();
    (ws_mb, priv_mb, pid)
}

pub fn upload_thumb_texture(
    ctx: &egui::Context,
    file_path: &Path,
    first_frame: Frame,
    prefix: &str,
) -> Option<egui::TextureHandle> {
    let orig_w = first_frame.width;
    let orig_h = first_frame.height;
    if orig_w == 0 || orig_h == 0 {
        return None;
    }

    // Downscale thumbnail to max 72x72 to eliminate multi-megabyte egui textures
    const MAX_THUMB: u32 = 72;
    let (w, h, bgra) = if orig_w > MAX_THUMB || orig_h > MAX_THUMB {
        let scale = (MAX_THUMB as f32 / orig_w as f32)
            .min(MAX_THUMB as f32 / orig_h as f32);
        let target_w = ((orig_w as f32 * scale).round() as u32).max(1);
        let target_h = ((orig_h as f32 * scale).round() as u32).max(1);
        let mut downsampled = vec![0u8; (target_w * target_h * 4) as usize];
        crate::media::resample_nearest_into(
            &first_frame.bgra,
            orig_w,
            orig_h,
            &mut downsampled,
            target_w,
            target_h,
        );
        (target_w as usize, target_h as usize, downsampled)
    } else {
        (orig_w as usize, orig_h as usize, first_frame.bgra)
    };

    let mut rgba = vec![0u8; w * h * 4];
    for i in 0..(w * h) {
        let s = i * 4;
        if s + 3 < bgra.len() {
            rgba[s] = bgra[s + 2];
            rgba[s + 1] = bgra[s + 1];
            rgba[s + 2] = bgra[s];
            rgba[s + 3] = bgra[s + 3];
        }
    }

    let color_img = egui::ColorImage::from_rgba_premultiplied([w, h], &rgba);
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    file_path.hash(&mut hasher);
    let tex_id = format!("{prefix}_{:x}", hasher.finish());

    Some(ctx.load_texture(tex_id, color_img, egui::TextureOptions::NEAREST))
}

#[derive(Clone)]
pub struct UiPetItem {
    pub file_path: PathBuf,
    pub name: String,
    pub description: String,
    pub author: String,
    pub state_summary: String,
    pub unique_summary: String,
    pub has_unique: bool,
    pub meta_loaded: bool,
    pub is_playing: bool,
    pub overlay_id: Option<u64>,
    pub scale: f64, // 5..100%
    pub alpha: f64, // 0..100%
    pub smooth: bool,
    pub always_on_top: bool,
    pub click_through: bool,
    pub bouncy: bool,
    pub unique_enabled: bool,
    pub preview_state: PreviewState,
    pub is_missing: bool,
    pub x: i32,
    pub y: i32,
}

impl UiPetItem {
    pub fn from_path(path: PathBuf) -> Self {
        let fallback_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Pet")
            .to_string();
        let mut item = Self {
            file_path: path,
            name: fallback_name,
            description: String::new(),
            author: String::new(),
            state_summary: String::new(),
            unique_summary: String::new(),
            has_unique: false,
            meta_loaded: false,
            is_playing: false,
            overlay_id: None,
            scale: 20.0,
            alpha: 100.0,
            smooth: true,
            always_on_top: true,
            click_through: false,
            bouncy: true,
            unique_enabled: true,
            preview_state: PreviewState::None,
            is_missing: false,
            x: 240,
            y: 220,
        };
        if let Ok(meta) = PetPack::inspect_metadata(&item.file_path) {
            item.apply_metadata(&meta.manifest, &meta.state_names);
            item.alpha = (meta.manifest.defaults.alpha * 100.0).clamp(5.0, 100.0);
            item.scale = (meta.manifest.defaults.scale * 100.0).clamp(5.0, 100.0);
            item.smooth = meta.manifest.defaults.smooth;
            item.bouncy = meta.manifest.defaults.bouncy;
            item.unique_enabled = !meta.manifest.unique_effects.is_empty()
                || meta.manifest.events.flee_cursor
                || meta.manifest.events.perch_active_window
                || !meta.manifest.behavior_trees.is_empty();
        }
        item
    }

    pub fn from_persisted(p: &PersistedPet) -> Self {
        let path = PathBuf::from(&p.file_path);
        let exists = path.exists();
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Pet")
            .to_string();
        Self {
            file_path: path,
            name,
            description: String::new(),
            author: String::new(),
            state_summary: String::new(),
            unique_summary: String::new(),
            has_unique: false,
            meta_loaded: false,
            is_playing: p.is_playing,
            overlay_id: None,
            scale: if p.scale > 1.0 && p.scale <= 100.0 {
                p.scale
            } else {
                (p.scale * 100.0).clamp(5.0, 100.0)
            },
            alpha: (p.alpha * 100.0).clamp(5.0, 100.0),
            smooth: p.smooth,
            always_on_top: p.always_on_top,
            click_through: p.click_through,
            bouncy: p.bouncy,
            unique_enabled: p.unique_enabled,
            preview_state: PreviewState::None,
            is_missing: !exists,
            x: p.x,
            y: p.y,
        }
    }

    fn apply_metadata(&mut self, manifest: &pet::PetManifest, states: &[pet::PetStateKind]) {
        if !manifest.name.trim().is_empty() {
            self.name = manifest.name.clone();
        }
        self.description = manifest.description.clone();
        self.author = manifest.author.clone();
        self.state_summary = states
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let mut parts: Vec<String> = manifest
            .unique_effects
            .iter()
            .map(|fx| fx.kind.clone())
            .collect();
        if manifest.events.flee_cursor {
            parts.push("flee_cursor".into());
        }
        if manifest.events.perch_active_window {
            parts.push("perch_win".into());
        }
        if !manifest.behavior_trees.is_empty() {
            parts.push(format!("trees({})", manifest.behavior_trees.len()));
        }
        if manifest.blueprint.as_ref().is_some_and(|bp| bp.enabled && !bp.nodes.is_empty()) {
            parts.push("blueprint".into());
        }
        self.has_unique = !parts.is_empty();
        self.unique_summary = if parts.is_empty() {
            "none".to_string()
        } else {
            parts.join(", ")
        };
        self.meta_loaded = true;
    }

    pub fn ensure_preview(&mut self, ctx: &egui::Context) {
        if !matches!(self.preview_state, PreviewState::None) && self.meta_loaded {
            return;
        }
        if !self.file_path.exists() {
            self.preview_state = PreviewState::Failed;
            self.is_missing = true;
            self.meta_loaded = true;
            return;
        }
        self.is_missing = false;
        match PetPack::inspect_metadata(&self.file_path) {
            Ok(meta) => {
                self.apply_metadata(&meta.manifest, &meta.state_names);
                if matches!(self.preview_state, PreviewState::None) {
                    if let Some(frame) = meta.preview_frame {
                        match upload_thumb_texture(ctx, &self.file_path, frame, "pet") {
                            Some(handle) => self.preview_state = PreviewState::Ready(handle),
                            None => self.preview_state = PreviewState::Failed,
                        }
                    } else {
                        self.preview_state = PreviewState::Failed;
                    }
                }
            }
            Err(_) => {
                self.meta_loaded = true;
                self.preview_state = PreviewState::Failed;
            }
        }
    }
}

pub fn default_pets_dir() -> PathBuf {
    let local = PathBuf::from("Pets");
    if local.is_dir() {
        return local;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("Pets");
        }
    }
    local
}

pub fn reveal_in_explorer(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}

// ============================================================================
// Main Application State
// ============================================================================

pub struct PixelApp {
    pub engine_tx: EngineChannelSender,
    pub engine_rx: Receiver<EngineEvent>,
    pub animations: Vec<UiAnimationItem>,
    pub pets: Vec<UiPetItem>,
    pub theme: ThemeKind,
    pub applied_theme: Option<ThemeKind>,
    pub language: String,
    pub active_tab: UiTab,
    pub search_query: String,
    pub active_profile_id: String,
    pub profiles: Vec<PersistedProfile>,
    pub is_window_visible: bool,
    pub all_hidden: bool,
    pub minimize_to_tray_on_close: bool,
    pub start_minimized: bool,
    pub aggressive_memory_trimming: bool,
    pub global_hotkeys_enabled: bool,
    pub restore_overlays_on_startup: bool,
    pub auto_start_with_windows: bool,
    pub converter: ConverterModalState,
    pub chroma_studio: ChromaStudioState,
    pub ai_remover: AiRemoverModalState,
    pub pet_packer: PetPackerModalState,
    pub triggers_ui: TriggersModalState,
    pub hub: HubState,
    pub hub_publish: HubPublishModalState,
    pub hotkey_status: Vec<(String, String, bool)>,
    pub pending_dialog: Option<(DialogKind, Receiver<Option<PathBuf>>)>,
    pub config_dirty: Option<std::time::Instant>,
    pub first_frame_handled: bool,
    pub pending_launches: Vec<(PathBuf, Receiver<Result<u64, String>>)>,
    pub pending_pet_launches: Vec<(PathBuf, Receiver<Result<u64, String>>)>,
    pub pet_states: HashMap<u64, String>,
    pub last_pet_poll: std::time::Instant,
    pub _tray: Option<SysTray>,
    pub last_hide_time: Option<std::time::Instant>,
    pub is_quitting: bool,
    pub startup_trimmed: bool,
    pub startup_time: std::time::Instant,
    pub telemetry_cache: (f64, f64, u32),
    pub last_telemetry_time: std::time::Instant,
}

impl PixelApp {
    pub fn new(
        engine_tx: EngineChannelSender,
        engine_rx: Receiver<EngineEvent>,
        start_minimized_arg: bool,
    ) -> Self {
        let mut app = Self {
            engine_tx,
            engine_rx,
            animations: Vec::new(),
            pets: Vec::new(),
            theme: ThemeKind::DarkRetro,
            applied_theme: None,
            language: "en".to_string(),
            active_tab: UiTab::Library,
            search_query: String::new(),
            active_profile_id: "gaming".to_string(),
            profiles: Vec::new(),
            is_window_visible: true,
            all_hidden: false,
            minimize_to_tray_on_close: true,
            start_minimized: false,
            aggressive_memory_trimming: true,
            global_hotkeys_enabled: true,
            restore_overlays_on_startup: true,
            auto_start_with_windows: false,
            converter: ConverterModalState {
                target_fps: 20.0,
                max_size_idx: 0,
                bg_mode: 0,
                chroma_auto: true,
                chroma_color: [0, 255, 0],
                chroma_tolerance: 18,
                chroma_contiguous: false,
                ai_model_idx: 0,
                ai_alpha_matting: false,
                status: "Ready".into(),
                ..Default::default()
            },
            chroma_studio: ChromaStudioState::default(),
            ai_remover: AiRemoverModalState::default(),
            pet_packer: PetPackerModalState::default(),
            triggers_ui: TriggersModalState::default(),
            hub: HubState::default(),
            hub_publish: HubPublishModalState::default(),
            hotkey_status: Vec::new(),
            pending_dialog: None,
            config_dirty: None,
            first_frame_handled: false,
            pending_launches: Vec::new(),
            pending_pet_launches: Vec::new(),
            pet_states: HashMap::new(),
            last_pet_poll: std::time::Instant::now(),
            _tray: None,
            last_hide_time: None,
            is_quitting: false,
            startup_trimmed: false,
            startup_time: std::time::Instant::now(),
            telemetry_cache: get_process_telemetry(),
            last_telemetry_time: std::time::Instant::now(),
        };

        // 1. Load persisted config from %APPDATA%\OpenAnima\config.json
        app.load_config();
        if start_minimized_arg {
            app.start_minimized = true;
            app.is_window_visible = false;
        }
        crate::win::overlay::set_core_language(&app.language);
        SysTray::set_language(&app.language);
        pixel_menu::set_active_theme(app.theme);
        app._tray = SysTray::init(&app.language).ok();

        // 2. If no animations exist, scan local Animations/ directory
        if app.animations.is_empty() {
            app.scan_local_folder();
        }

        // 3. If no pets exist, generate the basic/unique test .opanim packs and scan Pets/
        if app.pets.is_empty() {
            app.ensure_default_test_pets(false);
            app.scan_pets_folder();
        }

        app.sync_global_hotkeys();
        app
    }

    pub fn load_config(&mut self) {
        if let Some(cfg_path) = get_config_path() {
            let mut loaded_cfg = None;
            if cfg_path.exists() {
                if let Ok(content) = fs::read_to_string(&cfg_path) {
                    if let Ok(cfg) = serde_json::from_str::<PersistedConfig>(&content) {
                        loaded_cfg = Some(cfg);
                    }
                }
            }
            // Fallback to .bak if config was corrupted
            if loaded_cfg.is_none() {
                let bak_path = cfg_path.with_extension("json.bak");
                if bak_path.exists() {
                    if let Ok(content) = fs::read_to_string(&bak_path) {
                        if let Ok(cfg) = serde_json::from_str::<PersistedConfig>(&content) {
                            loaded_cfg = Some(cfg);
                        }
                    }
                }
            }

            if let Some(cfg) = loaded_cfg {
                self.language = cfg.language;
                self.theme = cfg.theme;
                self.active_profile_id = cfg.active_profile_id;
                self.profiles = cfg.profiles;
                self.minimize_to_tray_on_close = cfg.minimize_to_tray_on_close;
                self.start_minimized = cfg.start_minimized;
                self.aggressive_memory_trimming = cfg.aggressive_memory_trimming;
                self.global_hotkeys_enabled = cfg.global_hotkeys_enabled;
                self.restore_overlays_on_startup = cfg.restore_overlays_on_startup;
                self.auto_start_with_windows = cfg.auto_start_with_windows;
                // Preserve active runtime state (overlay_id, is_playing) across reloads
                let mut active_map: std::collections::HashMap<PathBuf, (Option<u64>, bool)> = self
                    .animations
                    .iter()
                    .map(|a| (a.file_path.clone(), (a.overlay_id, a.is_playing)))
                    .collect();

                self.animations = cfg
                    .animations
                    .iter()
                    .map(|p| {
                        let mut item = UiAnimationItem::from_persisted(p);
                        if let Some((overlay_id, is_playing)) = active_map.remove(&item.file_path) {
                            item.overlay_id = overlay_id;
                            item.is_playing = is_playing;
                        }
                        item
                    })
                    .collect();

                // Stop any previously active overlays that were removed from config.json
                for (_, (overlay_id, _)) in active_map {
                    if let Some(id) = overlay_id {
                        let _ = self.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                    }
                }

                // Preserve active pet runtime state across config reloads
                let mut active_pets: HashMap<PathBuf, (Option<u64>, bool)> = self
                    .pets
                    .iter()
                    .map(|p| (p.file_path.clone(), (p.overlay_id, p.is_playing)))
                    .collect();

                self.pets = cfg
                    .pets
                    .iter()
                    .map(|p| {
                        let mut item = UiPetItem::from_persisted(p);
                        if let Some((overlay_id, is_playing)) = active_pets.remove(&item.file_path) {
                            item.overlay_id = overlay_id;
                            item.is_playing = is_playing;
                        }
                        item
                    })
                    .collect();

                for (_, (overlay_id, _)) in active_pets {
                    if let Some(id) = overlay_id {
                        let _ = self.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                    }
                }
                crate::win::overlay::set_core_language(&self.language);
                SysTray::set_language(&self.language);
                pixel_menu::set_active_theme(self.theme);
                self.triggers_ui.bindings = cfg.trigger_bindings;
            }
        }

        // Ensure default profiles if none were loaded
        if self.profiles.is_empty() {
            self.profiles = vec![
                PersistedProfile {
                    id: "gaming".into(),
                    name: "Gaming".into(),
                    icon: "Games24".into(),
                    is_built_in: true,
                    hotkey: Some(PersistedHotkey {
                        modifiers: 6,
                        virtual_key: 71,
                        display_text: "Ctrl+Shift+G".into(),
                        is_enabled: true,
                    }),
                    global_hide_all: false,
                    force_click_through: Some(true),
                    disable_physics: Some(true),
                    target_alpha: Some(0.35),
                    target_scale: None,
                },
                PersistedProfile {
                    id: "work".into(),
                    name: "Work".into(),
                    icon: "Briefcase24".into(),
                    is_built_in: true,
                    hotkey: Some(PersistedHotkey {
                        modifiers: 6,
                        virtual_key: 87,
                        display_text: "Ctrl+Shift+W".into(),
                        is_enabled: true,
                    }),
                    global_hide_all: false,
                    force_click_through: Some(true),
                    disable_physics: Some(true),
                    target_alpha: Some(0.6),
                    target_scale: Some(12.0),
                },
                PersistedProfile {
                    id: "chill".into(),
                    name: "Chill".into(),
                    icon: "DrinkCoffee24".into(),
                    is_built_in: true,
                    hotkey: Some(PersistedHotkey {
                        modifiers: 6,
                        virtual_key: 67,
                        display_text: "Ctrl+Shift+C".into(),
                        is_enabled: true,
                    }),
                    global_hide_all: false,
                    force_click_through: Some(false),
                    disable_physics: Some(false),
                    target_alpha: Some(1.0),
                    target_scale: Some(20.0),
                },
                PersistedProfile {
                    id: "default".into(),
                    name: "Default".into(),
                    icon: "Sparkle24".into(),
                    is_built_in: true,
                    hotkey: Some(PersistedHotkey {
                        modifiers: 6,
                        virtual_key: 68,
                        display_text: "Ctrl+Shift+D".into(),
                        is_enabled: true,
                    }),
                    global_hide_all: false,
                    force_click_through: None,
                    disable_physics: None,
                    target_alpha: None,
                    target_scale: None,
                },
            ];
        }
    }

    pub fn save_config(&self) {
        if let Some(cfg_path) = get_config_path() {
            let persisted_anims = self
                .animations
                .iter()
                .map(|a| PersistedAnimation {
                    file_path: a.file_path.to_string_lossy().to_string(),
                    x: a.x,
                    y: a.y,
                    alpha: a.alpha / 100.0,
                    scale: a.scale,
                    smooth: a.smooth,
                    always_on_top: a.always_on_top,
                    click_through: a.click_through,
                    physics: a.physics,
                    bouncy: a.bouncy,
                    chroma_key: a.chroma_enabled,
                    chroma_color: format!(
                        "#{:02X}{:02X}{:02X}",
                        a.chroma_color[0], a.chroma_color[1], a.chroma_color[2]
                    ),
                    chroma_tolerance: a.chroma_tolerance,
                    chroma_contiguous: a.chroma_contiguous,
                    chroma_feather: a.chroma_feather,
                    is_playing: a.is_playing,
                })
                .collect();

            let persisted_pets = self
                .pets
                .iter()
                .map(|p| PersistedPet {
                    file_path: p.file_path.to_string_lossy().to_string(),
                    x: p.x,
                    y: p.y,
                    alpha: p.alpha / 100.0,
                    scale: p.scale,
                    smooth: p.smooth,
                    always_on_top: p.always_on_top,
                    click_through: p.click_through,
                    bouncy: p.bouncy,
                    unique_enabled: p.unique_enabled,
                    is_playing: p.is_playing,
                })
                .collect();

            let cfg = PersistedConfig {
                language: self.language.clone(),
                theme: self.theme,
                minimize_to_tray_on_close: self.minimize_to_tray_on_close,
                start_minimized: self.start_minimized,
                auto_start_with_windows: self.auto_start_with_windows,
                restore_overlays_on_startup: self.restore_overlays_on_startup,
                aggressive_memory_trimming: self.aggressive_memory_trimming,
                active_profile_id: self.active_profile_id.clone(),
                global_hotkeys_enabled: self.global_hotkeys_enabled,
                profiles: self.profiles.clone(),
                animations: persisted_anims,
                pets: persisted_pets,
                trigger_bindings: self.triggers_ui.bindings.clone(),
            };

            if let Ok(json) = serde_json::to_string_pretty(&cfg) {
                let tmp_path = cfg_path.with_extension("tmp");
                let bak_path = cfg_path.with_extension("json.bak");
                if fs::write(&tmp_path, &json).is_ok() {
                    if cfg_path.metadata().map(|m| m.len() > 0).unwrap_or(false) {
                        let _ = fs::copy(&cfg_path, &bak_path);
                    }
                    if fs::rename(&tmp_path, &cfg_path).is_err() {
                        let _ = fs::write(&cfg_path, &json);
                        let _ = fs::remove_file(&tmp_path);
                    }
                }
            }
        }
    }

    pub fn apply_profile(&mut self, profile_id: &str) {
        let Some(profile) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return;
        };
        self.active_profile_id = profile.id.clone();

        if self.all_hidden != profile.global_hide_all {
            self.all_hidden = profile.global_hide_all;
            if self.all_hidden {
                let _ = self.engine_tx.send(EngineCommand::HideAll);
            } else {
                let _ = self.engine_tx.send(EngineCommand::ShowAll);
            }
        }

        for item in &mut self.animations {
            if let Some(ct) = profile.force_click_through {
                item.click_through = ct;
                if let Some(id) = item.overlay_id {
                    let _ = self.engine_tx.send(EngineCommand::SetClickThrough {
                        overlay_id: id,
                        click_through: ct,
                    });
                }
            }
            if let Some(dp) = profile.disable_physics {
                item.physics = !dp;
                if let Some(id) = item.overlay_id {
                    let _ = self.engine_tx.send(EngineCommand::SetPhysics {
                        overlay_id: id,
                        physics: item.physics,
                    });
                }
            }
            if let Some(alpha) = profile.target_alpha {
                item.alpha = (alpha * 100.0).clamp(0.0, 100.0);
                if let Some(id) = item.overlay_id {
                    let _ = self.engine_tx.send(EngineCommand::SetAlpha {
                        overlay_id: id,
                        alpha: (item.alpha / 100.0) as f32,
                    });
                }
            }
            if let Some(scale) = profile.target_scale {
                item.scale = scale.clamp(5.0, 100.0);
                if let Some(id) = item.overlay_id {
                    let _ = self.engine_tx.send(EngineCommand::SetScale {
                        overlay_id: id,
                        scale: item.scale / 100.0,
                    });
                }
            }
        }

        self.save_config();
    }

    pub fn sync_global_hotkeys(&mut self) {
        let bindings: Vec<HotkeyBinding> = self
            .profiles
            .iter()
            .filter_map(|p| {
                let hk = p.hotkey.as_ref()?;
                if !hk.is_enabled {
                    return None;
                }
                Some(HotkeyBinding {
                    profile_id: p.id.clone(),
                    modifiers: hk.modifiers,
                    virtual_key: hk.virtual_key,
                    display_text: hk.display_text.clone(),
                })
            })
            .collect();
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if self
            .engine_tx
            .send(EngineCommand::SyncHotkeys {
                enabled: self.global_hotkeys_enabled,
                bindings,
                reply: reply_tx,
            })
            .is_ok()
        {
            if let Ok(status) = reply_rx.recv_timeout(std::time::Duration::from_millis(250)) {
                self.hotkey_status = status;
            }
        }
    }

    pub fn scan_local_folder(&mut self) {
        let anim_dir = PathBuf::from("Animations");
        if anim_dir.is_dir() {
            let mut added = false;
            if let Ok(entries) = std::fs::read_dir(anim_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_file() {
                        let ext = path
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|s| s.to_ascii_lowercase())
                            .unwrap_or_default();
                        if matches!(ext.as_str(), "gif" | "png" | "apng" | "webp" | "jpg" | "jpeg") {
                            let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
                            let exists = self.animations.iter().any(|a| {
                                let a_canon = a.file_path.canonicalize().unwrap_or_else(|_| a.file_path.clone());
                                a_canon == canon || a.file_path == path
                            });
                            if !exists {
                                self.animations.push(UiAnimationItem::from_path(path));
                                added = true;
                            }
                        }
                    }
                }
            }
            if added {
                self.save_config();
            }
        }
    }

    pub fn purge_previews(&mut self) {
        for item in &mut self.animations {
            if matches!(item.preview_state, PreviewState::Ready(_)) {
                item.preview_state = PreviewState::None;
            }
        }
        for item in &mut self.pets {
            if matches!(item.preview_state, PreviewState::Ready(_)) {
                item.preview_state = PreviewState::None;
            }
        }
        self.hub.purge_previews();
    }

    pub fn ensure_default_test_pets(&mut self, force_overwrite: bool) {
        let dir = default_pets_dir();
        if let Err(e) = pet::generator::ensure_test_pets_exist(&dir, force_overwrite) {
            eprintln!("Failed to generate test pet packs in {}: {e}", dir.display());
        }
        if force_overwrite {
            for pet in &mut self.pets {
                pet.preview_state = PreviewState::None;
                pet.meta_loaded = false;
            }
        }
    }

    pub fn scan_pets_folder(&mut self) {
        let mut dirs = vec![default_pets_dir()];
        let cwd_pets = PathBuf::from("Pets");
        if dirs[0] != cwd_pets && cwd_pets.is_dir() {
            dirs.push(cwd_pets);
        }

        let mut added = false;
        for pets_dir in dirs {
            if !pets_dir.is_dir() {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(pets_dir) {
                let mut paths: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.is_file()
                            && p.extension()
                                .and_then(|e| e.to_str())
                                .map(|s| s.eq_ignore_ascii_case("opanim"))
                                .unwrap_or(false)
                    })
                    .collect();
                paths.sort();

                for path in paths {
                    let canon = path.canonicalize().unwrap_or_else(|_| path.clone());
                    let exists = self.pets.iter().any(|p| {
                        let p_canon = p.file_path.canonicalize().unwrap_or_else(|_| p.file_path.clone());
                        p_canon == canon || p.file_path == path
                    });
                    if !exists {
                        self.pets.push(UiPetItem::from_path(path));
                        added = true;
                    }
                }
            }
        }
        if added {
            self.save_config();
        }
    }

    pub fn import_pet_file(&mut self, path: PathBuf) {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !self.pets.iter().any(|p| {
            let p_canon = p.file_path.canonicalize().unwrap_or_else(|_| p.file_path.clone());
            p_canon == canonical || p.file_path == path
        }) {
            self.pets.push(UiPetItem::from_path(path));
            self.save_config();
        }
    }

    pub fn launch_pet(&mut self, idx: usize) {
        if let Some(item) = self.pets.get_mut(idx) {
            if let Some(old_id) = item.overlay_id.take() {
                let _ = self.engine_tx.send(EngineCommand::Stop { overlay_id: old_id });
                item.is_playing = false;
            }
            if self.pending_pet_launches.iter().any(|(p, _)| p == &item.file_path) {
                return;
            }

            let file_path = item.file_path.clone();
            let params = PetLaunchParams {
                file_path: file_path.clone(),
                x: item.x,
                y: item.y,
                alpha: item.alpha / 100.0,
                scale: item.scale / 100.0,
                smooth: item.smooth,
                always_on_top: item.always_on_top,
                click_through: item.click_through,
                bouncy: item.bouncy,
                unique_enabled: item.unique_enabled,
                chroma_enabled: false,
                chroma_color: [255, 255, 255],
                chroma_tolerance: 15,
                chroma_contiguous: true,
                chroma_feather: 4,
                label: item.name.clone(),
            };
            let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
            if let Ok(()) = self.engine_tx.send(EngineCommand::PlayPet { params, reply: reply_tx }) {
                self.pending_pet_launches.push((file_path, reply_rx));
            }
        }
    }

    pub fn trim_ui_memory_now(&mut self) {
        if self.aggressive_memory_trimming {
            crate::app::trim_working_set();
            self.telemetry_cache = get_process_telemetry();
            self.last_telemetry_time = std::time::Instant::now();
        }
    }

    pub fn open_dialog<F>(&mut self, kind: DialogKind, picker: F)
    where
        F: FnOnce() -> Option<PathBuf> + Send + 'static,
    {
        if self.pending_dialog.is_some() {
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.pending_dialog = Some((kind, rx));
        std::thread::Builder::new()
            .name("openanima-file-dialog".into())
            .spawn(move || {
                let chosen = picker();
                let _ = tx.send(chosen);
                wake_ui();
            })
            .ok();
    }

    pub fn poll_pending_dialog(&mut self) -> bool {
        let Some((kind, rx)) = self.pending_dialog.take() else {
            return false;
        };
        match rx.try_recv() {
            Ok(Some(path)) => {
                let is_ru = self.language == "ru";
                match kind {
                    DialogKind::PickOverlay => {
                        self.import_file(path);
                        self.trim_ui_memory_now();
                    }
                    DialogKind::PickPet => {
                        self.import_pet_file(path);
                        self.trim_ui_memory_now();
                    }
                    DialogKind::ConverterSrc => {
                        self.converter.source_path = path.to_string_lossy().to_string();
                        if self.converter.output_path.is_empty() || !self.converter.output_path_manual {
                            self.converter.output_path =
                                path.with_extension("apng").to_string_lossy().to_string();
                        }
                        self.trim_ui_memory_now();
                    }
                    DialogKind::ConverterOut => {
                        self.converter.output_path = path.to_string_lossy().to_string();
                        self.converter.output_path_manual = true;
                        self.trim_ui_memory_now();
                    }
                    DialogKind::AiSrc => {
                        self.ai_remover.open_for_file(&path);
                    }
                    DialogKind::AiOut => {
                        self.ai_remover.output_path = path.to_string_lossy().to_string();
                        self.ai_remover.output_path_manual = true;
                    }
                    DialogKind::HubPublishFile => {
                        self.hub_publish.set_source(&path);
                    }
                    DialogKind::PetPackerSlot(idx) => {
                        if let Some(slot) = self.pet_packer.slots.get_mut(idx) {
                            slot.path = Some(path);
                        }
                    }
                    DialogKind::PetPackerSave => {
                        match self.pet_packer.export_opanim(&path, is_ru) {
                            Ok(()) => {
                                self.pet_packer.last_exported_path = Some(path.clone());
                                self.pet_packer.status_is_err = false;
                                self.pet_packer.status_msg = if is_ru {
                                    format!(
                                        "Сохранено: {} (готово к GitHub!)",
                                        path.file_name().unwrap_or_default().to_string_lossy()
                                    )
                                } else {
                                    format!(
                                        "Exported: {} (GitHub ready!)",
                                        path.file_name().unwrap_or_default().to_string_lossy()
                                    )
                                };
                                self.import_pet_file(path);
                            }
                            Err(e) => {
                                self.pet_packer.status_is_err = true;
                                self.pet_packer.status_msg = e;
                            }
                        }
                    }
                    DialogKind::TriggerFolder => {
                        self.triggers_ui.load_pack_dir(path, &self.engine_tx, is_ru);
                        self.save_config();
                    }
                }
                true
            }
            Ok(None) => {
                self.trim_ui_memory_now();
                true
            }
            Err(crossbeam_channel::TryRecvError::Empty) => {
                self.pending_dialog = Some((kind, rx));
                false
            }
            Err(crossbeam_channel::TryRecvError::Disconnected) => true,
        }
    }

    pub fn import_file(&mut self, path: PathBuf) {
        let canonical = path.canonicalize().unwrap_or(path.clone());
        if !self.animations.iter().any(|a| a.file_path == canonical || a.file_path == path) {
            let offset_i = self.animations.len() as i32;
            let mut item = UiAnimationItem::from_path(path);
            item.x += (offset_i % 5) * 42;
            item.y += (offset_i % 5) * 30;
            self.animations.push(item);
            self.save_config();
        }
    }

    pub fn launch_overlay(&mut self, idx: usize) {
        if let Some(item) = self.animations.get_mut(idx) {
            // 1. If an overlay is already running for this item, stop it first
            if let Some(old_id) = item.overlay_id.take() {
                let _ = self.engine_tx.send(EngineCommand::Stop { overlay_id: old_id });
                item.is_playing = false;
            }

            // 2. Prevent duplicate launch requests if already pending
            if self.pending_launches.iter().any(|(p, _)| p == &item.file_path) {
                return;
            }

            let file_path = item.file_path.clone();
            let params = OverlayLaunchParams {
                file_path: file_path.clone(),
                x: item.x,
                y: item.y,
                fps: item.fps,
                alpha: item.alpha / 100.0,
                scale: item.scale / 100.0,
                smooth: item.smooth,
                always_on_top: item.always_on_top,
                click_through: item.click_through,
                physics: item.physics,
                bouncy: item.bouncy,
                chroma_enabled: item.chroma_enabled,
                chroma_color: item.chroma_color,
                chroma_tolerance: item.chroma_tolerance,
                chroma_contiguous: item.chroma_contiguous,
                chroma_feather: item.chroma_feather,
                label: item.name.clone(),
            };
            let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
            if let Ok(()) = self.engine_tx.send(EngineCommand::Play { params, reply: reply_tx }) {
                self.pending_launches.push((file_path, reply_rx));
            }
        }
    }

    pub fn active_count(&self) -> usize {
        self.animations.iter().filter(|a| a.is_playing).count()
            + self.pets.iter().filter(|p| p.is_playing).count()
    }
}

// ============================================================================
// Software Backend Application Implementation
// ============================================================================

impl PixelApp {
    pub fn restore_overlays_if_needed(&mut self) {
        if self.first_frame_handled {
            return;
        }
        self.first_frame_handled = true;
        if self.restore_overlays_on_startup {
            for i in 0..self.animations.len() {
                if self.animations[i].is_playing && self.animations[i].overlay_id.is_none() {
                    self.animations[i].is_playing = false;
                    self.launch_overlay(i);
                }
            }
            for i in 0..self.pets.len() {
                if self.pets[i].is_playing && self.pets[i].overlay_id.is_none() {
                    self.pets[i].is_playing = false;
                    self.launch_pet(i);
                }
            }
        }
        self.triggers_ui.ensure_startup_triggers(&self.engine_tx);
    }

    pub fn tick_background(
        &mut self,
        _ctx: &egui::Context,
        window: &winit::window::Window,
        next_repaint: &mut Option<std::time::Instant>,
    ) -> bool {
        let mut needs_redraw = false;

        if !self.startup_trimmed
            && self.startup_time.elapsed() >= std::time::Duration::from_millis(1500)
        {
            self.startup_trimmed = true;
            if self.aggressive_memory_trimming {
                crate::app::trim_working_set();
                if self.is_window_visible {
                    self.telemetry_cache = get_process_telemetry();
                    needs_redraw = true;
                }
            }
        }

        if self.is_window_visible
            && self.last_telemetry_time.elapsed() >= std::time::Duration::from_millis(1500)
        {
            self.telemetry_cache = get_process_telemetry();
            self.last_telemetry_time = std::time::Instant::now();
            needs_redraw = true;
        }

        let (tray_clicked, menu_open, menu_toggle, menu_quit) = SysTray::poll_events();

        if menu_quit {
            self.is_quitting = true;
            return false;
        }

        if tray_clicked || menu_open {
            let show = menu_open || !self.is_window_visible;
            if show {
                self.is_window_visible = true;
                self.last_hide_time = None;
                window.set_visible(true);
                window.set_minimized(false);
                window.focus_window();
                let _ = self.engine_tx.send(EngineCommand::SetUiActive(true));
                needs_redraw = true;
            } else {
                self.is_window_visible = false;
                *next_repaint = None;
                window.set_visible(false);
                self.purge_previews();
                if self.aggressive_memory_trimming {
                    let _ = self.engine_tx.send(EngineCommand::SetUiActive(false));
                    crate::app::trim_working_set();
                }
            }
        }

        if menu_toggle {
            self.all_hidden = !self.all_hidden;
            if self.all_hidden {
                let _ = self.engine_tx.send(EngineCommand::HideAll);
            } else {
                let _ = self.engine_tx.send(EngineCommand::ShowAll);
            }
            if self.is_window_visible {
                needs_redraw = true;
            }
        }

        let engine_tx = self.engine_tx.clone();
        let mut play_changed = false;
        self.pending_launches.retain(|(path, rx)| {
            match rx.try_recv() {
                Ok(Ok(new_id)) => {
                    if let Some(item) = self.animations.iter_mut().find(|a| &a.file_path == path) {
                        item.is_playing = true;
                        item.overlay_id = Some(new_id);
                        play_changed = true;
                    } else {
                        let _ = engine_tx.send(EngineCommand::Stop { overlay_id: new_id });
                    }
                    needs_redraw = true;
                    false
                }
                Ok(Err(err)) => {
                    eprintln!("Overlay launch failed: {err}");
                    needs_redraw = true;
                    false
                }
                Err(crossbeam_channel::TryRecvError::Empty) => true,
                Err(crossbeam_channel::TryRecvError::Disconnected) => false,
            }
        });
        self.pending_pet_launches.retain(|(path, rx)| {
            match rx.try_recv() {
                Ok(Ok(new_id)) => {
                    if let Some(pet) = self.pets.iter_mut().find(|p| &p.file_path == path) {
                        pet.is_playing = true;
                        pet.overlay_id = Some(new_id);
                        play_changed = true;
                    } else {
                        let _ = engine_tx.send(EngineCommand::Stop { overlay_id: new_id });
                    }
                    needs_redraw = true;
                    false
                }
                Ok(Err(err)) => {
                    eprintln!("Pet launch failed: {err}");
                    needs_redraw = true;
                    false
                }
                Err(crossbeam_channel::TryRecvError::Empty) => true,
                Err(crossbeam_channel::TryRecvError::Disconnected) => false,
            }
        });
        if play_changed {
            self.config_dirty = Some(std::time::Instant::now());
        }

        if self.is_window_visible
            && self.active_tab == UiTab::Pets
            && self.pets.iter().any(|p| p.is_playing && p.overlay_id.is_some())
            && self.last_pet_poll.elapsed() >= std::time::Duration::from_millis(250)
        {
            self.last_pet_poll = std::time::Instant::now();
            let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
            if self.engine_tx.send(EngineCommand::ListPetStates { reply: reply_tx }).is_ok() {
                if let Ok(list) = reply_rx.recv_timeout(std::time::Duration::from_millis(50)) {
                    let next_map: HashMap<u64, String> = list.into_iter().collect();
                    if next_map != self.pet_states {
                        self.pet_states = next_map;
                        needs_redraw = true;
                    }
                }
            }
        }

        let mut completed_imports = Vec::new();
        if let Some(ref rx) = self.converter.channel_rx {
            loop {
                match rx.try_recv() {
                    Ok(msg) => {
                        needs_redraw = true;
                        match msg {
                            ConversionMsg::Progress(p) => {
                                self.converter.progress = p;
                                self.converter.status = if self.language == "ru" {
                                    format!("Конвертация: {:.0}%", p)
                                } else {
                                    format!("Converting: {:.0}%", p)
                                };
                            }
                            ConversionMsg::Status(msg) => {
                                self.converter.status = msg;
                            }
                            ConversionMsg::Completed(out_p) => {
                                self.converter.is_converting = false;
                                self.converter.progress = 100.0;
                                self.converter.status = if self.language == "ru" {
                                    "Готово!".to_string()
                                } else {
                                    "Completed!".to_string()
                                };
                                completed_imports.push(out_p);
                            }
                            ConversionMsg::Error(err) => {
                                self.converter.is_converting = false;
                                self.converter.status = if self.language == "ru" {
                                    format!("Ошибка: {err}")
                                } else {
                                    format!("Error: {err}")
                                };
                            }
                        }
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        if self.converter.is_converting {
                            self.converter.is_converting = false;
                            self.converter.status = if self.language == "ru" {
                                "Конвертация завершена".to_string()
                            } else {
                                "Conversion finished".to_string()
                            };
                            needs_redraw = true;
                        }
                        break;
                    }
                }
            }
        }
        for out_p in completed_imports {
            self.import_file(out_p);
        }

        if self.poll_pending_dialog() {
            needs_redraw = true;
        }
        if self.triggers_ui.poll(&self.engine_tx, self.language == "ru") {
            needs_redraw = true;
        }

        let mut config_changed = false;
        while let Ok(event) = self.engine_rx.try_recv() {
            match event {
                EngineEvent::OverlayDestroyed { overlay_id } => {
                    self.pet_states.remove(&overlay_id);
                    for item in &mut self.animations {
                        if item.overlay_id == Some(overlay_id) {
                            item.is_playing = false;
                            item.overlay_id = None;
                            config_changed = true;
                            needs_redraw = true;
                        }
                    }
                    for pet in &mut self.pets {
                        if pet.overlay_id == Some(overlay_id) {
                            pet.is_playing = false;
                            pet.overlay_id = None;
                            config_changed = true;
                            needs_redraw = true;
                        }
                    }
                }
                EngineEvent::OverlayMoved { overlay_id, x, y } => {
                    for item in &mut self.animations {
                        if item.overlay_id == Some(overlay_id) {
                            item.x = x;
                            item.y = y;
                            config_changed = true;
                            needs_redraw = true;
                        }
                    }
                    for pet in &mut self.pets {
                        if pet.overlay_id == Some(overlay_id) {
                            pet.x = x;
                            pet.y = y;
                            config_changed = true;
                            needs_redraw = true;
                        }
                    }
                }
                EngineEvent::TriggerFired { id, score } => {
                    needs_redraw = true;
                    if let Some(target_path) = self.triggers_ui.on_trigger_fired(&id, score) {
                        if let Some(idx) = self.animations.iter().position(|a| a.file_path == target_path) {
                            if !self.animations[idx].is_playing {
                                self.launch_overlay(idx);
                            }
                        } else if let Some(idx) = self.pets.iter().position(|p| p.file_path == target_path) {
                            if !self.pets[idx].is_playing {
                                self.launch_pet(idx);
                            }
                        }
                    }
                }
                EngineEvent::ProfileHotkeyPressed { profile_id } => {
                    self.apply_profile(&profile_id);
                    needs_redraw = true;
                }
            }
        }
        if config_changed {
            self.config_dirty = Some(std::time::Instant::now());
        }

        if let Some(dirty_time) = self.config_dirty {
            if dirty_time.elapsed().as_millis() >= 1000 {
                self.save_config();
                self.config_dirty = None;
            }
        }

        needs_redraw
    }

    pub fn render_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();

        if self.converter.is_converting {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }

        // Handle Native Drag & Drop
        let dropped_files = ctx.input(|i| i.raw.dropped_files.clone());
        for dropped in dropped_files {
            if let Some(path) = dropped.path {
                let is_opanim = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.eq_ignore_ascii_case("opanim"))
                    .unwrap_or(false);
                if is_opanim {
                    self.import_pet_file(path);
                    self.active_tab = UiTab::Pets;
                } else {
                    self.import_file(path);
                }
            }
        }

        // Poll background AI cutout completions & Hub catalog / preview / package downloads
        if let Some(ai_out) = self.ai_remover.poll() {
            self.import_file(ai_out);
        }
        let (_, new_hub_anims, new_hub_pets) = self.hub.poll(&ctx, self.language == "ru");
        for p in new_hub_anims {
            self.import_file(p);
        }
        for p in new_hub_pets {
            self.import_pet_file(p);
        }

        if !self.is_window_visible {
            return;
        }

        // Apply Retro Theme Styles only when theme changes
        let palette = self.theme.palette();
        if self.applied_theme != Some(self.theme) {
            apply_pixel_style(&ctx, &palette);
            pixel_menu::set_active_theme(self.theme);
            self.applied_theme = Some(self.theme);
        }

        // Render Full UI Layout
        let total_rect = ui.available_rect_before_wrap();
        let painter = ui.painter();
        painter.rect_filled(total_rect, 0.0, palette.bg_base);

        ui.vertical(|ui| {
            // A. Top Action & Title Header Bar
            render_top_header_bar(ui, &palette, self);

            ui.add_space(6.0);

            // B. Navigation Tabs Bar (Library, Community Hub, Tools, Settings)
            render_tabs_bar(ui, &palette, self);

            ui.add_space(8.0);

            // C. Main Content Switcher (reserve 24px for status footer so ScrollArea never overlaps it)
            let footer_h = 24.0;
            let content_h = (ui.available_height() - footer_h).max(100.0);
            let content_w = ui.available_width();
            let (content_rect, _) =
                ui.allocate_exact_size(vec2(content_w, content_h), egui::Sense::hover());
            let mut content_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(content_rect)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            content_ui.shrink_clip_rect(content_rect);
            match self.active_tab {
                UiTab::Library => {
                    render_library_tab(&mut content_ui, &ctx, &palette, self);
                }
                UiTab::Pets => {
                    render_pets_tab(&mut content_ui, &ctx, &palette, self);
                }
                UiTab::CommunityHub => {
                    render_community_hub_tab(&mut content_ui, &palette, self);
                }
                UiTab::Tools => {
                    render_tools_tab(&mut content_ui, &palette, self);
                }
                UiTab::Settings => {
                    render_settings_tab(&mut content_ui, &palette, self);
                }
            }

            // D. Telemetry Footer Status Bar
            render_status_footer(ui, &palette, self);
        });

        // E. Modal Dialogs (Overlays)
        if self.converter.is_open {
            render_mp4_converter_modal(ui, &palette, self);
        }
        if self.chroma_studio.is_open {
            render_chroma_studio_modal(ui, &palette, self);
        }
        if self.ai_remover.is_open {
            render_ai_remover_modal(ui, &palette, self);
        }
        if self.pet_packer.is_open {
            render_pet_packer_modal(ui, &palette, self);
        }
        if self.triggers_ui.is_open {
            render_triggers_modal(ui, &palette, self);
        }
        if self.hub_publish.is_open {
            render_hub_publish_modal(ui, &palette, self);
        }
    }
}

// ============================================================================
// Layout Sections
// ============================================================================

fn render_top_header_bar(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let header_rect = ui.available_rect_before_wrap();
    let header_h = 38.0;
    let r = snap_rect(Rect::from_min_size(header_rect.min, vec2(header_rect.width(), header_h)));
    let painter = ui.painter();

    // Background & Bevel
    painter.rect_filled(r, 0.0, palette.bg_surface);
    draw_pixel_bevel(painter, r, palette.bevel_highlight, palette.bevel_shadow, false);

    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
        ui.horizontal_centered(|ui| {
            ui.add_space(8.0);

            // Flame / Orb Pixel Logo
            ICON_FLAME.draw(ui.painter(), pos2(ui.cursor().min.x, ui.cursor().min.y + 10.0), palette.accent, 1.0);
            ui.add_space(20.0);

            // App Title
            ui.label(
                egui::RichText::new("OpenAnima")
                    .color(palette.text_primary)
                    .size(15.0)
                    .strong(),
            );

            // Version Badge
            let badge_text = format!("v{}", env!("CARGO_PKG_VERSION"));
            pixel_badge(ui, palette, &badge_text, palette.text_secondary);

            ui.add_space(4.0);

            // Subtitle (only shown on wide windows to avoid crowding header controls at 760px)
            if r.width() >= 880.0 {
                let subtitle = if app.language == "ru" {
                    "• Легковесный движок оверлеев"
                } else {
                    "• Free lightweight desktop overlay engine"
                };
                ui.label(
                    egui::RichText::new(subtitle)
                        .color(palette.text_secondary)
                        .size(11.0),
                );
            }

            // Right-aligned Controls
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);

                // Language Toggle (RU / EN)
                let lang_label = if app.language == "ru" { "RU" } else { "EN" };
                if pixel_button(ui, palette, None, Some(lang_label), vec2(30.0, 22.0)).clicked() {
                    app.language = if app.language == "ru" { "en".into() } else { "ru".into() };
                    crate::win::overlay::set_core_language(&app.language);
        SysTray::set_language(&app.language);
        pixel_menu::set_active_theme(app.theme);
                    app.save_config();
                }

                ui.add_space(4.0);

                // Theme Dropdown Selector
                let theme_name = if app.language == "ru" {
                    app.theme.name_ru()
                } else {
                    app.theme.name_en()
                };

                egui::ComboBox::from_id_salt("theme_selector")
                    .selected_text(theme_name)
                    .show_ui(ui, |ui| {
                        for t in ThemeKind::ALL {
                            let label = if app.language == "ru" { t.name_ru() } else { t.name_en() };
                            if ui.selectable_value(&mut app.theme, t, label).clicked() {
                                app.save_config();
                            }
                        }
                    });

                ui.add_space(6.0);

                // Hide All Button
                let hide_icon = if app.all_hidden { &ICON_EYE_SLASH } else { &ICON_EYE };
                let hide_text = if app.all_hidden {
                    if app.language == "ru" { "Показать все" } else { "Show all" }
                } else {
                    if app.language == "ru" { "Скрыть все" } else { "Hide all" }
                };
                if pixel_button(ui, palette, Some(hide_icon), Some(hide_text), vec2(84.0, 22.0)).clicked() {
                    app.all_hidden = !app.all_hidden;
                    if app.all_hidden {
                        let _ = app.engine_tx.send(EngineCommand::HideAll);
                    } else {
                        let _ = app.engine_tx.send(EngineCommand::ShowAll);
                    }
                }

                ui.add_space(6.0);

                // Active Counter Pill
                let active_count = app.active_count();
                let active_str = if app.language == "ru" {
                    format!("{} актив.", active_count)
                } else {
                    format!("{} active", active_count)
                };
                pixel_badge(
                    ui,
                    palette,
                    &active_str,
                    if active_count > 0 { palette.accent } else { palette.text_secondary },
                );

                ui.add_space(6.0);

                // Profile Selector Dropdown
                let current_profile_name = app
                    .profiles
                    .iter()
                    .find(|p| p.id == app.active_profile_id)
                    .map(|p| {
                        let hotkey_text = p.hotkey.as_ref().map(|h| format!(" ({})", h.display_text)).unwrap_or_default();
                        format!("{}{}", p.name, hotkey_text)
                    })
                    .unwrap_or_else(|| "Default".into());

                let mut chosen_profile: Option<String> = None;
                egui::ComboBox::from_id_salt("profile_selector")
                    .selected_text(current_profile_name)
                    .show_ui(ui, |ui| {
                        for p in &app.profiles {
                            let hotkey_text = p.hotkey.as_ref().map(|h| format!(" ({})", h.display_text)).unwrap_or_default();
                            let display = format!("{}{}", p.name, hotkey_text);
                            if ui.selectable_label(p.id == app.active_profile_id, display).clicked() {
                                chosen_profile = Some(p.id.clone());
                            }
                        }
                    });
                if let Some(pid) = chosen_profile {
                    app.apply_profile(&pid);
                }
            });
        });
    });
}

fn render_tabs_bar(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let prev_tab = app.active_tab;
    ui.horizontal(|ui| {
        ui.add_space(10.0);

        let lib_title = if app.language == "ru" { "Оверлеи" } else { "Overlays" };
        let pets_title = if app.language == "ru" { "Питомцы" } else { "Pets" };
        let comm_title = if app.language == "ru" { "Хаб сообщества" } else { "Community Hub" };
        let tools_title = if app.language == "ru" { "Инструменты" } else { "Tools" };
        let settings_title = if app.language == "ru" { "Настройки" } else { "Settings" };

        if pixel_tab_button(ui, palette, lib_title, app.active_tab == UiTab::Library).clicked() {
            app.active_tab = UiTab::Library;
        }
        ui.add_space(4.0);

        if pixel_tab_button(ui, palette, pets_title, app.active_tab == UiTab::Pets).clicked() {
            app.active_tab = UiTab::Pets;
        }
        ui.add_space(4.0);

        if pixel_tab_button(ui, palette, comm_title, app.active_tab == UiTab::CommunityHub).clicked() {
            app.active_tab = UiTab::CommunityHub;
        }
        ui.add_space(4.0);

        if pixel_tab_button(ui, palette, tools_title, app.active_tab == UiTab::Tools).clicked() {
            app.active_tab = UiTab::Tools;
        }
        ui.add_space(4.0);

        if pixel_tab_button(ui, palette, settings_title, app.active_tab == UiTab::Settings).clicked() {
            app.active_tab = UiTab::Settings;
        }
    });
    if app.active_tab != prev_tab {
        app.trim_ui_memory_now();
    }
}

fn render_library_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    palette: &PixelPalette,
    app: &mut PixelApp,
) {
    // 1. Controls Row (Add Animation, Stop All, Samples, Search)
    ui.horizontal(|ui| {
        ui.add_space(10.0);

        // Add Animation Button
        let add_label = if app.language == "ru" { "Добавить анимацию" } else { "Add animation" };
        if pixel_button(ui, palette, Some(&ICON_PLUS), Some(add_label), vec2(138.0, 26.0)).clicked() {
            app.open_dialog(DialogKind::PickOverlay, || {
                rfd::FileDialog::new()
                    .add_filter("Animations & Images", &["gif", "png", "apng", "webp", "jpg", "jpeg"])
                    .pick_file()
            });
        }

        ui.add_space(6.0);

        // Stop All Button
        let stop_label = if app.language == "ru" { "Остановить все" } else { "Stop all" };
        if pixel_button(ui, palette, Some(&ICON_STOP), Some(stop_label), vec2(114.0, 26.0)).clicked() {
            app.pending_launches.clear();
            for item in &mut app.animations {
                if let Some(id) = item.overlay_id {
                    let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                }
                item.is_playing = false;
                item.overlay_id = None;
            }
            app.save_config();
        }

        ui.add_space(6.0);

        // Samples Button
        let samples_label = if app.language == "ru" { "Образцы" } else { "Samples (from models)" };
        if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(samples_label), vec2(154.0, 26.0)).clicked() {
            app.scan_local_folder();
        }

        // Search Bar (Right aligned)
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(10.0);
            let search_hint = if app.language == "ru" { "Поиск анимаций..." } else { "Search animations..." };
            let search_resp = ui.add(
                egui::TextEdit::singleline(&mut app.search_query)
                    .hint_text(search_hint)
                    .desired_width(170.0),
            );
            ICON_SEARCH.draw(
                ui.painter(),
                pos2(search_resp.rect.min.x - 20.0, search_resp.rect.center().y - 8.0),
                palette.text_secondary,
                1.0,
            );
            ui.add_space(22.0);
        });
    });

    ui.add_space(10.0);

    // 2. Main Responsive Cards Area
    egui::ScrollArea::vertical()
        .id_salt("library_cards_scroll")
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(4.0);

            // Filter animations by search query
            let query = app.search_query.to_lowercase();
            let visible_indices: Vec<usize> = app
                .animations
                .iter()
                .enumerate()
                .filter(|(_, item)| query.is_empty() || item.name.to_lowercase().contains(&query))
                .map(|(i, _)| i)
                .collect();

            if visible_indices.is_empty() {
                // Empty state card
                let empty_rect = ui.available_rect_before_wrap();
                let r = snap_rect(Rect::from_min_size(pos2(empty_rect.min.x + 10.0, empty_rect.min.y + 10.0), vec2(empty_rect.width() - 20.0, 180.0)));
                let p = ui.painter();
                p.rect_filled(r, 0.0, palette.bg_surface);
                draw_pixel_bevel(&p, r, palette.bevel_highlight, palette.bevel_shadow, false);

                let center = r.center();
                ICON_SPARKLE.draw(&p, pos2(center.x - 8.0, center.y - 40.0), palette.accent, 1.0);
                let empty_title = if app.language == "ru" {
                    "Библиотека анимаций пуста"
                } else {
                    "No animations in library yet"
                };
                p.text(
                    pos2(center.x, center.y - 10.0),
                    egui::Align2::CENTER_CENTER,
                    empty_title,
                    egui::FontId::proportional(15.0),
                    palette.text_primary,
                );

                let empty_sub = if app.language == "ru" {
                    "Нажмите «Добавить анимацию» или перетащите файлы .APNG / .GIF в окно"
                } else {
                    "Click «Add animation» or drag and drop .APNG / .GIF files directly into this window"
                };
                p.text(
                    pos2(center.x, center.y + 16.0),
                    egui::Align2::CENTER_CENTER,
                    empty_sub,
                    egui::FontId::proportional(12.0),
                    palette.text_secondary,
                );
                return;
            }

            let avail_w = (ui.available_width() - 24.0).max(300.0);
            let cols = if avail_w > 640.0 { 2 } else { 1 };
            let card_w = if cols == 2 {
                ((avail_w - 12.0) / 2.0).floor()
            } else {
                avail_w.floor()
            };
            let card_h = 252.0;

            let is_ru = app.language == "ru";
            let mut launch_item: Option<(usize, OverlayLaunchParams)> = None;
            let mut stop_item: Option<usize> = None;
            let mut delete_item: Option<usize> = None;
            let mut open_chroma_item: Option<usize> = None;
            let mut open_ai_item: Option<PathBuf> = None;
            let mut config_dirty = false;
            let mut commands_to_send: Vec<EngineCommand> = Vec::new();

            for row in visible_indices.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    for (col_pos, &idx) in row.iter().enumerate() {
                        if col_pos > 0 {
                            ui.add_space(12.0);
                        }
                        let item = &mut app.animations[idx];
                        item.ensure_preview(ctx);

                        let (card_rect, _) =
                            ui.allocate_exact_size(vec2(card_w, card_h), egui::Sense::hover());
                        let r = snap_rect(card_rect);

                        // Card Surface & 3D Bevel
                        {
                            let painter = ui.painter();
                            painter.rect_filled(r, 0.0, palette.bg_surface);
                            draw_pixel_bevel(
                                &painter,
                                r,
                                palette.bevel_highlight,
                                palette.bevel_shadow,
                                false,
                            );
                        }

                        // Inner Card Padding (new_child never advances row cursor & preserves scroll clip)
                        let content_rect = r.shrink(8.0);
                        let mut card_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(content_rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        card_ui.shrink_clip_rect(content_rect.expand(1.0));
                        {
                            let ui = &mut card_ui;
                            ui.horizontal(|ui| {
                                // 1. Left Thumbnail Column
                                let preview_size = 72.0;
                                let preview_rect = snap_rect(Rect::from_min_size(ui.cursor().min, vec2(preview_size, preview_size)));
                                {
                                    let p = ui.painter();
                                    p.rect_filled(preview_rect, 0.0, palette.bg_sunken);
                                    draw_pixel_bevel(&p, preview_rect, palette.bevel_highlight, palette.bevel_shadow, true);

                                    match &item.preview_state {
                                        PreviewState::Ready(tex) => {
                                            let box_rect = preview_rect.shrink(2.0);
                                            let tex_size = tex.size_vec2();
                                            let scale = (box_rect.width() / tex_size.x)
                                                .min(box_rect.height() / tex_size.y)
                                                .min(1.0);
                                            let dest_size = vec2((tex_size.x * scale).round(), (tex_size.y * scale).round());
                                            let dest_rect = Rect::from_center_size(box_rect.center(), dest_size);
                                            p.image(
                                                tex.id(),
                                                dest_rect,
                                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                                Color32::WHITE,
                                            );
                                        }
                                        _ => {
                                            let missing_txt = if is_ru { "НЕТ ФАЙЛА" } else { "MISSING" };
                                            let fallback_txt = if item.is_missing { missing_txt } else { &item.format };
                                            p.text(
                                                preview_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                fallback_txt,
                                                egui::FontId::monospace(11.0),
                                                palette.text_secondary,
                                            );
                                        }
                                    }
                                }

                                ui.add_space(preview_size + 8.0);

                                // 2. Right Info Column
                                ui.vertical(|ui| {
                                    // Row 1: Name + Format + Folder + Delete
                                    ui.horizontal(|ui| {
                                        let max_chars = if cols == 2 { 18 } else { 32 };
                                        let char_count = item.name.chars().count();
                                        let truncated_name = if char_count > max_chars {
                                            format!("{}…", item.name.chars().take(max_chars.saturating_sub(2)).collect::<String>())
                                        } else {
                                            item.name.clone()
                                        };

                                        ui.label(
                                            egui::RichText::new(truncated_name)
                                                .color(palette.text_primary)
                                                .size(13.0)
                                                .strong(),
                                        );

                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            // Delete Button
                                            if pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                                                delete_item = Some(idx);
                                            }

                                            ui.add_space(2.0);

                                            // Reveal in Explorer Folder Button
                                            if pixel_button(ui, palette, Some(&ICON_FOLDER), None, vec2(18.0, 18.0)).clicked() {
                                                reveal_in_explorer(&item.file_path);
                                            }

                                            ui.add_space(2.0);

                                            // Format Tag Badge (clean neutral secondary text)
                                            pixel_badge(ui, palette, &format!(".{}", item.format), palette.text_secondary);
                                        });
                                    });

                                    ui.add_space(2.0);

                                    // Row 2: Status LED + Stopped/Running label
                                    ui.horizontal(|ui| {
                                        let led_pos = pos2(ui.cursor().min.x + 3.0, ui.cursor().min.y + 6.0);
                                        draw_pixel_led(ui.painter(), led_pos, item.is_playing, palette);
                                        ui.add_space(10.0);

                                        let status_text = if item.is_playing {
                                            if is_ru { "Запущено" } else { "Running" }
                                        } else {
                                            if is_ru { "Остановлено" } else { "Stopped" }
                                        };
                                        ui.label(
                                            egui::RichText::new(status_text)
                                                .color(if item.is_playing { palette.accent } else { palette.text_secondary })
                                                .size(11.0),
                                        );
                                    });

                                    ui.add_space(4.0);

                                    // Row 3: Opacity Slider (Live dispatch)
                                    let op_label = if is_ru { "Прозрачность" } else { "Opacity" };
                                    if pixel_slider(ui, palette, &mut item.alpha, 0.0, 100.0, op_label, "%") {
                                        if let Some(id) = item.overlay_id {
                                            commands_to_send.push(EngineCommand::SetAlpha {
                                                overlay_id: id,
                                                alpha: (item.alpha / 100.0) as f32,
                                            });
                                        }
                                        config_dirty = true;
                                    }

                                    // Row 4: Scale Slider (Live dispatch)
                                    let sc_label = if is_ru { "Масштаб" } else { "Scale (of screen)" };
                                    if pixel_slider(ui, palette, &mut item.scale, 5.0, 100.0, sc_label, "%") {
                                        if let Some(id) = item.overlay_id {
                                            commands_to_send.push(EngineCommand::SetScale {
                                                overlay_id: id,
                                                scale: item.scale / 100.0,
                                            });
                                        }
                                        config_dirty = true;
                                    }
                                });
                            });

                            ui.add_space(6.0);

                            // Checkbox Rows (Live dispatch, wrap whole checkboxes cleanly on narrow widths)
                            ui.horizontal_wrapped(|ui| {
                                let top_label = if is_ru { "Поверх всех" } else { "Always on top" };
                                if pixel_checkbox(ui, palette, &mut item.always_on_top, top_label) {
                                    if let Some(id) = item.overlay_id {
                                        commands_to_send.push(EngineCommand::SetTopmost {
                                            overlay_id: id,
                                            always_on_top: item.always_on_top,
                                        });
                                    }
                                    config_dirty = true;
                                }
                                ui.add_space(4.0);

                                let click_label = if is_ru { "Клик насквозь" } else { "Click-through" };
                                if pixel_checkbox(ui, palette, &mut item.click_through, click_label) {
                                    if let Some(id) = item.overlay_id {
                                        commands_to_send.push(EngineCommand::SetClickThrough {
                                            overlay_id: id,
                                            click_through: item.click_through,
                                        });
                                    }
                                    config_dirty = true;
                                }
                                ui.add_space(4.0);

                                let smooth_label = if is_ru { "Сглаживание" } else { "Smoothing" };
                                if pixel_checkbox(ui, palette, &mut item.smooth, smooth_label) {
                                    if let Some(id) = item.overlay_id {
                                        commands_to_send.push(EngineCommand::SetSmooth {
                                            overlay_id: id,
                                            smooth: item.smooth,
                                        });
                                    }
                                    config_dirty = true;
                                }
                            });

                            ui.add_space(4.0);

                            ui.horizontal_wrapped(|ui| {
                                let phys_label = if is_ru { "Физика" } else { "Physics" };
                                if pixel_checkbox(ui, palette, &mut item.physics, phys_label) {
                                    if let Some(id) = item.overlay_id {
                                        commands_to_send.push(EngineCommand::SetPhysics {
                                            overlay_id: id,
                                            physics: item.physics,
                                        });
                                    }
                                    config_dirty = true;
                                }
                                ui.add_space(4.0);

                                if item.physics {
                                    let bounce_label = if is_ru { "Пружина" } else { "Bounce" };
                                    if pixel_checkbox(ui, palette, &mut item.bouncy, bounce_label) {
                                        if let Some(id) = item.overlay_id {
                                            commands_to_send.push(EngineCommand::SetBouncy {
                                                overlay_id: id,
                                                bouncy: item.bouncy,
                                            });
                                        }
                                        config_dirty = true;
                                    }
                                    ui.add_space(4.0);
                                }

                                let chroma_label = if is_ru { "Хромакей (фон)" } else { "Chroma key (bg)" };
                                if pixel_checkbox(ui, palette, &mut item.chroma_enabled, chroma_label) {
                                    if let Some(id) = item.overlay_id {
                                        commands_to_send.push(EngineCommand::SetChroma {
                                            overlay_id: id,
                                            enabled: item.chroma_enabled,
                                            color: item.chroma_color,
                                            tolerance: item.chroma_tolerance,
                                            contiguous: item.chroma_contiguous,
                                            feather: item.chroma_feather,
                                        });
                                    }
                                    config_dirty = true;
                                }
                                ui.add_space(4.0);

                                // Clickable color swatch showing current chroma key color
                                let (swatch_rect, swatch_resp) =
                                    ui.allocate_exact_size(vec2(16.0, 16.0), egui::Sense::click());
                                if ui.is_rect_visible(swatch_rect) {
                                    let sr = snap_rect(swatch_rect);
                                    let c = Color32::from_rgb(
                                        item.chroma_color[0],
                                        item.chroma_color[1],
                                        item.chroma_color[2],
                                    );
                                    ui.painter().rect_filled(sr, 0.0, c);
                                    draw_pixel_bevel(
                                        ui.painter(),
                                        sr,
                                        if swatch_resp.hovered() { palette.accent } else { palette.bevel_highlight },
                                        palette.bevel_shadow,
                                        false,
                                    );
                                }
                                if swatch_resp.clicked() {
                                    open_chroma_item = Some(idx);
                                }

                                ui.add_space(2.0);
                                let studio_btn_lbl = if is_ru { "Студия" } else { "Studio" };
                                if pixel_button(
                                    ui,
                                    palette,
                                    Some(&ICON_EYEDROPPER),
                                    Some(studio_btn_lbl),
                                    vec2(74.0, 18.0),
                                )
                                .clicked()
                                {
                                    open_chroma_item = Some(idx);
                                }
                                ui.add_space(2.0);
                                if pixel_button(
                                    ui,
                                    palette,
                                    Some(&ICON_SPARKLE),
                                    Some("AI"),
                                    vec2(40.0, 18.0),
                                )
                                .clicked()
                                {
                                    open_ai_item = Some(item.file_path.clone());
                                }
                            });

                            ui.add_space(6.0);

                            // Wide Launch / Stop Button
                            let action_w = ui.available_width();
                            let is_launching = app.pending_launches.iter().any(|(p, _)| p == &item.file_path);
                            let (btn_icon, btn_text) = if item.is_playing {
                                (&ICON_STOP, if is_ru { "Остановить" } else { "Stop overlay" })
                            } else if is_launching {
                                (&ICON_PLAY, if is_ru { "Запуск..." } else { "Launching..." })
                            } else {
                                (&ICON_PLAY, if is_ru { "Запустить оверлей" } else { "Launch overlay" })
                            };

                            let btn_response = ui.add_enabled_ui(!is_launching, |ui| {
                                pixel_button(ui, palette, Some(btn_icon), Some(btn_text), vec2(action_w, 24.0))
                            }).inner;

                            if btn_response.clicked() {
                                if item.is_playing {
                                    stop_item = Some(idx);
                                } else {
                                    let params = OverlayLaunchParams {
                                        file_path: item.file_path.clone(),
                                        x: item.x,
                                        y: item.y,
                                        fps: item.fps,
                                        alpha: item.alpha / 100.0,
                                        scale: item.scale / 100.0,
                                        smooth: item.smooth,
                                        always_on_top: item.always_on_top,
                                        click_through: item.click_through,
                                        physics: item.physics,
                                        bouncy: item.bouncy,
                                        chroma_enabled: item.chroma_enabled,
                                        chroma_color: item.chroma_color,
                                        chroma_tolerance: item.chroma_tolerance,
                                        chroma_contiguous: item.chroma_contiguous,
                                        chroma_feather: item.chroma_feather,
                                        label: item.name.clone(),
                                    };
                                    launch_item = Some((idx, params));
                                }
                            }
                        }
                    }
                });
                ui.add_space(10.0);
            }

            for cmd in commands_to_send {
                let _ = app.engine_tx.send(cmd);
            }
            if config_dirty {
                app.config_dirty = Some(std::time::Instant::now());
            }

            // Action resolutions
            if let Some(idx) = open_chroma_item {
                if let Some(item) = app.animations.get(idx) {
                    app.chroma_studio.open(idx, item, ctx);
                }
            }
            if let Some(path) = open_ai_item {
                app.ai_remover.open_for_file(&path);
            }

            if let Some(idx) = delete_item {
                if app.chroma_studio.item_idx == Some(idx) {
                    app.chroma_studio.close();
                } else if let Some(open_idx) = app.chroma_studio.item_idx {
                    if open_idx > idx {
                        app.chroma_studio.item_idx = Some(open_idx - 1);
                    }
                }
                if let Some(item) = app.animations.get(idx) {
                    if let Some(id) = item.overlay_id {
                        let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                    }
                }
                app.animations.remove(idx);
                app.save_config();
            }

            if let Some(idx) = stop_item {
                if let Some(item) = app.animations.get_mut(idx) {
                    app.pending_launches.retain(|(p, _)| p != &item.file_path);
                    if let Some(id) = item.overlay_id {
                        let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                    }
                    item.is_playing = false;
                    item.overlay_id = None;
                    app.save_config();
                }
            }

            if let Some((idx, params)) = launch_item {
                if let Some(item) = app.animations.get_mut(idx) {
                    if let Some(old_id) = item.overlay_id.take() {
                        let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: old_id });
                    }
                    let file_path = item.file_path.clone();
                    let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
                    if let Ok(()) = app.engine_tx.send(EngineCommand::Play { params, reply: reply_tx }) {
                        app.pending_launches.push((file_path, reply_rx));
                    }
                }
            }
        });
}

fn render_pets_tab(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    palette: &PixelPalette,
    app: &mut PixelApp,
) {
    let is_ru = app.language == "ru";

    // 1. Controls Row
    ui.horizontal(|ui| {
        ui.add_space(10.0);

        let add_label = if is_ru { "Добавить .opanim" } else { "Add .opanim" };
        if pixel_button(ui, palette, Some(&ICON_PLUS), Some(add_label), vec2(138.0, 26.0)).clicked() {
            app.open_dialog(DialogKind::PickPet, || {
                rfd::FileDialog::new()
                    .add_filter("OpenAnima Pet Pack", &["opanim"])
                    .pick_file()
            });
        }

        ui.add_space(6.0);

        let stop_label = if is_ru { "Остановить всех" } else { "Stop all pets" };
        if pixel_button(ui, palette, Some(&ICON_STOP), Some(stop_label), vec2(124.0, 26.0)).clicked() {
            app.pending_pet_launches.clear();
            for pet in &mut app.pets {
                if let Some(id) = pet.overlay_id {
                    let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                    app.pet_states.remove(&id);
                }
                pet.is_playing = false;
                pet.overlay_id = None;
            }
            app.save_config();
        }

        ui.add_space(6.0);

        let gen_label = if is_ru { "Тест-паки (.opanim)" } else { "Test packs (.opanim)" };
        if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(gen_label), vec2(148.0, 26.0)).clicked() {
            app.ensure_default_test_pets(true);
            app.scan_pets_folder();
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(10.0);
            let search_hint = if is_ru { "Поиск питомцев..." } else { "Search pets..." };
            let search_resp = ui.add(
                egui::TextEdit::singleline(&mut app.search_query)
                    .hint_text(search_hint)
                    .desired_width(170.0),
            );
            ICON_SEARCH.draw(
                ui.painter(),
                pos2(search_resp.rect.min.x - 20.0, search_resp.rect.center().y - 8.0),
                palette.text_secondary,
                1.0,
            );
            ui.add_space(22.0);
        });
    });

    ui.add_space(10.0);

    // 2. Responsive Pet Pack Grid
    egui::ScrollArea::vertical()
        .id_salt("pets_cards_scroll")
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(4.0);

            let query = app.search_query.to_lowercase();
            let visible_indices: Vec<usize> = app
                .pets
                .iter()
                .enumerate()
                .filter(|(_, pet)| query.is_empty() || pet.name.to_lowercase().contains(&query))
                .map(|(i, _)| i)
                .collect();

            if visible_indices.is_empty() {
                ui.add_space(60.0);
                ui.vertical_centered(|ui| {
                    let empty_title = if is_ru { "Нет наборов питомцев" } else { "No pet packs found" };
                    let empty_sub = if is_ru {
                        "Нажмите \"Тест-паки (.opanim)\" или перетащите .opanim архив сюда."
                    } else {
                        "Click \"Test packs (.opanim)\" or drag and drop a .opanim archive here."
                    };
                    ui.label(egui::RichText::new(empty_title).color(palette.text_primary).size(15.0));
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(empty_sub).color(palette.text_secondary).size(12.0));
                });
                return;
            }

            let avail_w = (ui.available_width() - 28.0).max(300.0);
            let cols = if avail_w > 640.0 { 2 } else { 1 };
            let card_w = if cols == 2 {
                ((avail_w - 12.0) / 2.0).floor()
            } else {
                avail_w.floor()
            };
            let card_h = 252.0;

            let mut delete_pet: Option<usize> = None;
            let mut launch_pet_idx: Option<usize> = None;
            let mut stop_pet_idx: Option<usize> = None;
            let mut commands_to_send: Vec<EngineCommand> = Vec::new();
            let mut config_dirty = false;

            for row in visible_indices.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    for (col_pos, &idx) in row.iter().enumerate() {
                        if col_pos > 0 {
                            ui.add_space(12.0);
                        }
                        let pet = &mut app.pets[idx];
                        pet.ensure_preview(ctx);

                        let (card_rect, _) =
                            ui.allocate_exact_size(vec2(card_w, card_h), egui::Sense::hover());
                        let r = snap_rect(card_rect);

                        {
                            let painter = ui.painter();
                            painter.rect_filled(r, 0.0, palette.bg_surface);
                            draw_pixel_bevel(
                                &painter,
                                r,
                                palette.bevel_highlight,
                                palette.bevel_shadow,
                                false,
                            );
                        }

                        let content_rect = r.shrink(8.0);
                        let mut card_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(content_rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        card_ui.shrink_clip_rect(content_rect.expand(1.0));
                        {
                            let ui = &mut card_ui;
                            ui.horizontal(|ui| {
                                        let preview_size = 72.0;
                                        let preview_rect = snap_rect(Rect::from_min_size(ui.cursor().min, vec2(preview_size, preview_size)));
                                        {
                                            let p = ui.painter();
                                            p.rect_filled(preview_rect, 0.0, palette.bg_sunken);
                                            draw_pixel_bevel(&p, preview_rect, palette.bevel_highlight, palette.bevel_shadow, true);

                                            match &pet.preview_state {
                                                PreviewState::Ready(tex) => {
                                                    let box_rect = preview_rect.shrink(2.0);
                                                    let tex_size = tex.size_vec2();
                                                    let scale = (box_rect.width() / tex_size.x)
                                                        .min(box_rect.height() / tex_size.y)
                                                        .min(1.0);
                                                    let dest_size = vec2((tex_size.x * scale).round(), (tex_size.y * scale).round());
                                                    let dest_rect = Rect::from_center_size(box_rect.center(), dest_size);
                                                    p.image(
                                                        tex.id(),
                                                        dest_rect,
                                                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                                        Color32::WHITE,
                                                    );
                                                }
                                                _ => {
                                                    let fallback = if pet.is_missing { "MISSING" } else { ".OPANIM" };
                                                    p.text(
                                                        preview_rect.center(),
                                                        egui::Align2::CENTER_CENTER,
                                                        fallback,
                                                        egui::FontId::monospace(10.0),
                                                        palette.text_secondary,
                                                    );
                                                }
                                            }
                                        }

                                        ui.add_space(preview_size + 8.0);

                                        ui.vertical(|ui| {
                                            ui.horizontal(|ui| {
                                                let max_chars = if cols == 2 { 16 } else { 28 };
                                                let char_count = pet.name.chars().count();
                                                let truncated_name = if char_count > max_chars {
                                                    format!("{}...", pet.name.chars().take(max_chars.saturating_sub(3)).collect::<String>())
                                                } else {
                                                    pet.name.clone()
                                                };

                                                ui.label(
                                                    egui::RichText::new(truncated_name)
                                                        .color(palette.text_primary)
                                                        .size(13.0)
                                                        .strong(),
                                                );

                                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                    if pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(18.0, 18.0)).clicked() {
                                                        delete_pet = Some(idx);
                                                    }
                                                    ui.add_space(2.0);
                                                    if pixel_button(ui, palette, Some(&ICON_FOLDER), None, vec2(18.0, 18.0)).clicked() {
                                                        reveal_in_explorer(&pet.file_path);
                                                    }
                                                    ui.add_space(2.0);
                                                    let mode_tag = if pet.has_unique { "UNIQUE" } else { "BASIC" };
                                                    let tag_color = if pet.has_unique { palette.accent } else { palette.text_secondary };
                                                    pixel_badge(ui, palette, mode_tag, tag_color);
                                                });
                                            });

                                            ui.add_space(2.0);

                                            ui.horizontal(|ui| {
                                                let led_pos = pos2(ui.cursor().min.x + 3.0, ui.cursor().min.y + 6.0);
                                                draw_pixel_led(ui.painter(), led_pos, pet.is_playing, palette);
                                                ui.add_space(10.0);

                                                let status_text = if pet.is_playing {
                                                    let state_label = pet
                                                        .overlay_id
                                                        .and_then(|id| app.pet_states.get(&id))
                                                        .map(|s| s.to_ascii_uppercase())
                                                        .unwrap_or_else(|| "IDLE".to_string());
                                                    if is_ru {
                                                        format!("Активен ({state_label})")
                                                    } else {
                                                        format!("Running ({state_label})")
                                                    }
                                                } else if is_ru {
                                                    "Остановлен".to_string()
                                                } else {
                                                    "Stopped".to_string()
                                                };
                                                ui.label(
                                                    egui::RichText::new(status_text)
                                                        .color(if pet.is_playing { palette.accent } else { palette.text_secondary })
                                                        .size(11.0),
                                                );
                                            });

                                            ui.add_space(3.0);

                                            let op_label = if is_ru { "Прозрачность" } else { "Opacity" };
                                            if pixel_slider(ui, palette, &mut pet.alpha, 5.0, 100.0, op_label, "%") {
                                                if let Some(id) = pet.overlay_id {
                                                    commands_to_send.push(EngineCommand::SetAlpha {
                                                        overlay_id: id,
                                                        alpha: (pet.alpha / 100.0) as f32,
                                                    });
                                                }
                                                config_dirty = true;
                                            }

                                            let sc_label = if is_ru { "Масштаб" } else { "Scale (of screen)" };
                                            if pixel_slider(ui, palette, &mut pet.scale, 5.0, 100.0, sc_label, "%") {
                                                if let Some(id) = pet.overlay_id {
                                                    commands_to_send.push(EngineCommand::SetScale {
                                                        overlay_id: id,
                                                        scale: pet.scale / 100.0,
                                                    });
                                                }
                                                config_dirty = true;
                                            }
                                        });
                                    });

                                    ui.add_space(4.0);

                                    // State & Uniqueness summary strip
                                    let states_line = if pet.state_summary.is_empty() {
                                        "States: -".to_string()
                                    } else {
                                        format!("States: {}", pet.state_summary)
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&states_line)
                                                .font(egui::FontId::monospace(10.0))
                                                .color(palette.text_secondary),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&states_line);
                                    let fx_line = if is_ru {
                                        format!("Эффекты: {}", pet.unique_summary)
                                    } else {
                                        format!("Unique FX: {}", pet.unique_summary)
                                    };
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&fx_line)
                                                .font(egui::FontId::monospace(10.0))
                                                .color(if pet.has_unique { palette.accent } else { palette.text_secondary }),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&fx_line);

                                    ui.add_space(4.0);

                                    ui.horizontal_wrapped(|ui| {
                                        let top_label = if is_ru { "Поверх всех" } else { "Always on top" };
                                        if pixel_checkbox(ui, palette, &mut pet.always_on_top, top_label) {
                                            if let Some(id) = pet.overlay_id {
                                                commands_to_send.push(EngineCommand::SetTopmost {
                                                    overlay_id: id,
                                                    always_on_top: pet.always_on_top,
                                                });
                                            }
                                            config_dirty = true;
                                        }
                                        ui.add_space(4.0);

                                        let click_label = if is_ru { "Клик насквозь" } else { "Click-through" };
                                        if pixel_checkbox(ui, palette, &mut pet.click_through, click_label) {
                                            if let Some(id) = pet.overlay_id {
                                                commands_to_send.push(EngineCommand::SetClickThrough {
                                                    overlay_id: id,
                                                    click_through: pet.click_through,
                                                });
                                            }
                                            config_dirty = true;
                                        }
                                        ui.add_space(4.0);

                                        let bounce_label = if is_ru { "Отскок" } else { "Bouncy" };
                                        if pixel_checkbox(ui, palette, &mut pet.bouncy, bounce_label) {
                                            if let Some(id) = pet.overlay_id {
                                                commands_to_send.push(EngineCommand::SetBouncy {
                                                    overlay_id: id,
                                                    bouncy: pet.bouncy,
                                                });
                                            }
                                            config_dirty = true;
                                        }
                                        ui.add_space(4.0);

                                        if pet.has_unique {
                                            let fx_label = if is_ru { "Уникальность" } else { "Unique FX" };
                                            if pixel_checkbox(ui, palette, &mut pet.unique_enabled, fx_label) {
                                                if let Some(id) = pet.overlay_id {
                                                    commands_to_send.push(EngineCommand::SetPetUnique {
                                                        overlay_id: id,
                                                        enabled: pet.unique_enabled,
                                                    });
                                                }
                                                config_dirty = true;
                                            }
                                        }
                                    });

                                    ui.add_space(6.0);

                                    let btn_w = content_rect.width();
                                    let btn_txt = if pet.is_playing {
                                        if is_ru { "Остановить питомца" } else { "Stop pet" }
                                    } else if is_ru {
                                        "Запустить питомца"
                                    } else {
                                        "Launch pet"
                                    };
                                    let icon = if pet.is_playing { Some(&ICON_STOP) } else { Some(&ICON_PLAY) };
                                    if pixel_button(ui, palette, icon, Some(btn_txt), vec2(btn_w, 26.0)).clicked() {
                                        if pet.is_playing {
                                            stop_pet_idx = Some(idx);
                                        } else {
                                            launch_pet_idx = Some(idx);
                                        }
                                    }
                        }
                    }
                });
                ui.add_space(10.0);
            }

            for cmd in commands_to_send {
                let _ = app.engine_tx.send(cmd);
            }
            if config_dirty {
                app.config_dirty = Some(std::time::Instant::now());
            }

            if let Some(idx) = delete_pet {
                if let Some(pet) = app.pets.get(idx) {
                    if let Some(id) = pet.overlay_id {
                        let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                        app.pet_states.remove(&id);
                    }
                }
                app.pets.remove(idx);
                app.save_config();
            }

            if let Some(idx) = stop_pet_idx {
                if let Some(pet) = app.pets.get_mut(idx) {
                    app.pending_pet_launches.retain(|(p, _)| p != &pet.file_path);
                    if let Some(id) = pet.overlay_id {
                        let _ = app.engine_tx.send(EngineCommand::Stop { overlay_id: id });
                        app.pet_states.remove(&id);
                    }
                    pet.is_playing = false;
                    pet.overlay_id = None;
                    app.save_config();
                }
            }

            if let Some(idx) = launch_pet_idx {
                app.launch_pet(idx);
            }
        });
}

fn render_community_hub_tab(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let is_ru = app.language == "ru";
    if !app.hub.loaded_once && !app.hub.is_loading {
        app.hub.refresh_catalog();
    }

    // 1. Top Controls Toolbar
    ui.horizontal(|ui| {
        ui.add_space(10.0);

        let refresh_txt = if app.hub.is_loading {
            if is_ru { "Загрузка..." } else { "Loading..." }
        } else if is_ru {
            "Обновить"
        } else {
            "Refresh"
        };
        if pixel_button(ui, palette, Some(&ICON_REFRESH), Some(refresh_txt), vec2(106.0, 26.0)).clicked()
            && !app.hub.is_loading
        {
            app.hub.refresh_catalog();
        }

        ui.add_space(6.0);

        let pub_txt = if is_ru {
            "Опубликовать (PNG/JPG/GIF/APNG/Pets)"
        } else {
            "Publish (PNG/JPG/GIF/APNG/Pets)"
        };
        if pixel_button(ui, palette, Some(&ICON_PLUS), Some(pub_txt), vec2(236.0, 26.0)).clicked() {
            app.hub_publish.is_open = true;
        }

        ui.add_space(6.0);

        let repo_txt = if is_ru { "GitHub Хаб" } else { "Hub Repo" };
        if pixel_button(ui, palette, Some(&ICON_EXTERNAL_LINK), Some(repo_txt), vec2(106.0, 26.0)).clicked() {
            let _ = std::process::Command::new("explorer")
                .arg(HUB_REPO_URL)
                .spawn();
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_space(10.0);
            let hint = if is_ru { "Поиск в хабе..." } else { "Search hub..." };
            let search_resp = ui.add(
                egui::TextEdit::singleline(&mut app.hub.search_query)
                    .hint_text(hint)
                    .desired_width(155.0),
            );
            ICON_SEARCH.draw(
                ui.painter(),
                pos2(search_resp.rect.min.x - 20.0, search_resp.rect.center().y - 8.0),
                palette.text_secondary,
                1.0,
            );
            ui.add_space(22.0);
        });
    });

    ui.add_space(6.0);

    // 2. Category Filter Bar (All | PNG | JPG | GIF | APNG | Pets | Packages)
    ui.horizontal_wrapped(|ui| {
        ui.add_space(10.0);
        for cat_opt in HubCategory::FILTERS {
            let selected = app.hub.filter_category == cat_opt;
            let lbl = HubCategory::label(cat_opt, is_ru);
            if pixel_tab_button(ui, palette, lbl, selected).clicked() {
                app.hub.filter_category = cat_opt;
            }
            ui.add_space(3.0);
        }
    });

    ui.add_space(4.0);

    // 3. Policy + Status Strip
    ui.horizontal_wrapped(|ui| {
        ui.add_space(10.0);
        let note = if is_ru {
            "Сообщество публикует: PNG, JPG, GIF, APNG, Питомцы (.opanim). Модули (Packages) публикует только владелец."
        } else {
            "Community uploads: PNG, JPG, GIF, APNG, Pets (.opanim). Official Packages are published by maintainer only."
        };
        ui.label(egui::RichText::new(note).color(palette.text_secondary).size(10.5));
    });

    if let Some(ref err) = app.hub.error {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(format!("Hub error: {err}"))
                    .color(palette.danger)
                    .size(11.0),
            );
        });
    } else if !app.hub.status_msg.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(
                egui::RichText::new(&app.hub.status_msg)
                    .color(palette.accent)
                    .size(11.0),
            );
        });
    }

    ui.add_space(6.0);

    // 4. Scrollable Catalog Cards
    egui::ScrollArea::vertical()
        .id_salt("community_hub_scroll")
        .auto_shrink(false)
        .show(ui, |ui| {
            ui.add_space(4.0);

            if app.hub.is_loading && app.hub.items.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    let msg = if is_ru {
                        "Загрузка каталога из OpenAnima-Hub..."
                    } else {
                        "Loading catalog from OpenAnima-Hub..."
                    };
                    ui.label(egui::RichText::new(msg).color(palette.text_secondary).size(13.0));
                });
                return;
            }

            let q = app.hub.search_query.to_lowercase();
            let visible_indices: Vec<usize> = app
                .hub
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    let cat_ok = app
                        .hub
                        .filter_category
                        .is_none_or(|c| item.entry.category == c);
                    let q_ok = q.is_empty()
                        || item.entry.name.to_lowercase().contains(&q)
                        || item.entry.author.to_lowercase().contains(&q)
                        || item.entry.description.to_lowercase().contains(&q);
                    cat_ok && q_ok
                })
                .map(|(i, _)| i)
                .collect();

            if visible_indices.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    let msg = if is_ru {
                        "Ничего не найдено в выбранной категории"
                    } else {
                        "No entries in this category yet"
                    };
                    ui.label(egui::RichText::new(msg).color(palette.text_secondary).size(13.0));
                });
                return;
            }

            let avail_w = (ui.available_width() - 28.0).max(300.0);
            let cols = if avail_w > 640.0 { 2 } else { 1 };
            let card_w = if cols == 2 {
                ((avail_w - 12.0) / 2.0).floor()
            } else {
                avail_w.floor()
            };
            let card_h = 128.0;

            let mut to_install: Option<hub::HubEntry> = None;
            let mut open_tab_after: Option<(UiTab, Option<PathBuf>)> = None;
            let mut preview_requests: Vec<usize> = Vec::new();

            for row in visible_indices.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    for (col_pos, &idx) in row.iter().enumerate() {
                        if col_pos > 0 {
                            ui.add_space(12.0);
                        }
                        let item = &app.hub.items[idx];
                        if !item.preview_requested && matches!(item.preview, PreviewState::None) {
                            preview_requests.push(idx);
                        }
                        let is_downloading = app.hub.downloading.contains(&item.entry.id);
                        let installed_path = app.hub.installed_cache.get(&item.entry.id).cloned();

                        let (card_rect, _) =
                            ui.allocate_exact_size(vec2(card_w, card_h), egui::Sense::hover());
                        let r = snap_rect(card_rect);
                        {
                            let p = ui.painter();
                            p.rect_filled(r, 0.0, palette.bg_surface);
                            draw_pixel_bevel(&p, r, palette.bevel_highlight, palette.bevel_shadow, false);
                        }

                        let content_rect = r.shrink(8.0);
                        let mut card_ui = ui.new_child(
                            egui::UiBuilder::new()
                                .max_rect(content_rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        card_ui.shrink_clip_rect(content_rect.expand(1.0));
                        {
                            let ui = &mut card_ui;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                // Left 72x72 Preview (allocated cleanly so vertical cursor clears full 72px!)
                                let preview_size = 72.0;
                                let (preview_alloc, _) = ui.allocate_exact_size(
                                    vec2(preview_size, preview_size),
                                    egui::Sense::hover(),
                                );
                                let preview_rect = snap_rect(preview_alloc);
                                {
                                    let p = ui.painter();
                                    p.rect_filled(preview_rect, 0.0, palette.bg_sunken);
                                    draw_pixel_bevel(&p, preview_rect, palette.bevel_highlight, palette.bevel_shadow, true);

                                    match &item.preview {
                                        PreviewState::Ready(tex) => {
                                            let box_rect = preview_rect.shrink(2.0);
                                            let tex_size = tex.size_vec2();
                                            let sc = (box_rect.width() / tex_size.x)
                                                .min(box_rect.height() / tex_size.y)
                                                .min(1.0);
                                            let dsize = vec2((tex_size.x * sc).round(), (tex_size.y * sc).round());
                                            let drect = Rect::from_center_size(box_rect.center(), dsize);
                                            p.image(
                                                tex.id(),
                                                drect,
                                                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                                Color32::WHITE,
                                            );
                                        }
                                        _ => {
                                            p.text(
                                                preview_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                item.entry.category.badge(),
                                                egui::FontId::monospace(10.0),
                                                palette.text_secondary,
                                            );
                                        }
                                    }
                                }

                                // Right Details
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&item.entry.name)
                                                    .color(palette.text_primary)
                                                    .size(13.0)
                                                    .strong(),
                                            )
                                            .truncate(),
                                        );
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            let badge_col = if item.entry.category == HubCategory::Packages
                                                || item.entry.has_unique
                                            {
                                                palette.accent
                                            } else {
                                                palette.text_secondary
                                            };
                                            pixel_badge(ui, palette, item.entry.category.badge(), badge_col);
                                        });
                                    });

                                    ui.add_space(2.0);

                                    let size_str = if item.entry.size_bytes >= 1024 * 1024 {
                                        format!("{:.1} MB", item.entry.size_bytes as f64 / (1024.0 * 1024.0))
                                    } else if item.entry.size_bytes > 0 {
                                        format!("{} KB", (item.entry.size_bytes / 1024).max(1))
                                    } else {
                                        "-".into()
                                    };
                                    let author_line = format!(
                                        "by {}  •  v{}  •  {}",
                                        if item.entry.author.is_empty() { "Community" } else { &item.entry.author },
                                        if item.entry.version.is_empty() { "1.0" } else { &item.entry.version },
                                        size_str
                                    );
                                    ui.label(
                                        egui::RichText::new(author_line)
                                            .font(egui::FontId::monospace(10.0))
                                            .color(palette.text_secondary),
                                    );

                                    ui.add_space(3.0);

                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&item.entry.description)
                                                .color(palette.text_secondary)
                                                .size(11.0),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(&item.entry.description);
                                });
                            });

                            ui.add_space(8.0);

                            // Bottom Action Bar
                            let btn_w = content_rect.width();
                            if is_downloading {
                                let dl_txt = if is_ru { "Скачивание..." } else { "Downloading..." };
                                ui.add_enabled_ui(false, |ui| {
                                    let _ = pixel_button(ui, palette, None, Some(dl_txt), vec2(btn_w, 26.0));
                                });
                            } else if let Some(inst_path) = installed_path {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    let half_w = ((btn_w - 6.0) * 0.65).floor();
                                    let rest_w = (btn_w - half_w - 6.0).floor();
                                    let open_lbl = match item.entry.category {
                                        HubCategory::Pets => if is_ru { "Установлен • В Питомцы" } else { "Installed • Open Pets" },
                                        HubCategory::Packages => if is_ru { "Установлен • Папка" } else { "Installed • Open Folder" },
                                        _ => if is_ru { "Установлен • В Оверлеи" } else { "Installed • Open Overlays" },
                                    };
                                    if pixel_button(ui, palette, Some(&ICON_FOLDER), Some(open_lbl), vec2(half_w, 26.0)).clicked() {
                                        let dest_tab = match item.entry.category {
                                            HubCategory::Pets => UiTab::Pets,
                                            HubCategory::Packages => UiTab::Tools,
                                            _ => UiTab::Library,
                                        };
                                        open_tab_after = Some((dest_tab, Some(inst_path)));
                                    }
                                    let upd_lbl = if is_ru { "Обновить" } else { "Reinstall" };
                                    if pixel_button(ui, palette, Some(&ICON_REFRESH), Some(upd_lbl), vec2(rest_w, 26.0)).clicked() {
                                        to_install = Some(item.entry.clone());
                                    }
                                });
                            } else {
                                let dl_lbl = if is_ru { "Скачать и установить" } else { "Download & Install" };
                                if pixel_button(ui, palette, Some(&ICON_PLUS), Some(dl_lbl), vec2(btn_w, 26.0)).clicked() {
                                    to_install = Some(item.entry.clone());
                                }
                            }
                        }
                    }
                });
                ui.add_space(10.0);
            }

            for idx in preview_requests {
                app.hub.request_preview(idx);
            }
            if let Some(entry) = to_install {
                app.hub.install_entry(entry);
            }
            if let Some((tab, path_opt)) = open_tab_after {
                if tab == UiTab::Tools {
                    if let Some(p) = path_opt {
                        reveal_in_explorer(&p);
                    }
                } else {
                    app.active_tab = tab;
                }
            }
        });
}

fn render_tools_tab(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let is_ru = app.language == "ru";
    egui::ScrollArea::vertical().id_salt("tools_tab_scroll").auto_shrink(false).show(ui, |ui| {
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.add_space(8.0);

            let tools_title = if is_ru { "Инструменты создателя" } else { "Creator Tools" };
            ui.label(
                egui::RichText::new(tools_title)
                    .color(palette.text_primary)
                    .size(15.0)
                    .strong(),
            );

            ui.add_space(3.0);

            let tools_sub = if is_ru {
                "Подготовка медиа, упаковка питомцев .opanim и настройка деревьев поведения перед публикацией на GitHub."
            } else {
                "Media preparation, .opanim pet packaging, and behavior tree editing before publishing to GitHub."
            };
            ui.label(
                egui::RichText::new(tools_sub)
                    .color(palette.text_secondary)
                    .size(12.0),
            );

            ui.add_space(16.0);

            let card_w = (ui.available_width() - 12.0).max(300.0);

            // Card 0: .opanim Pet Packer & Algorithm Tree Builder
            let (r0, _) = ui.allocate_exact_size(vec2(card_w, 74.0), egui::Sense::hover());
            let r0_snap = snap_rect(r0);
            {
                let p = ui.painter();
                p.rect_filled(r0_snap, 0.0, palette.bg_surface);
                draw_pixel_bevel(&p, r0_snap, palette.bevel_highlight, palette.bevel_shadow, false);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(r0_snap.shrink(10.0)), |ui| {
                ui.horizontal_centered(|ui| {
                    let text_w = (ui.available_width() - 315.0).max(160.0);
                    ui.allocate_ui_with_layout(vec2(text_w, ui.available_height()), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        let c0_title = if is_ru {
                            "Упаковщик питомцев .opanim + Blueprint-граф (UE Style)"
                        } else {
                            ".opanim Pet Packer + Blueprint Graph (UE Style)"
                        };
                        ui.label(egui::RichText::new(c0_title).color(palette.text_primary).size(13.0).strong());
                        ui.add_space(2.0);
                        let c0_sub = if is_ru {
                            "Выберите 3–7 файлов анимации, соедините узлы реакций/эффектов как в UE Blueprints и экспортируйте .opanim."
                        } else {
                            "Pick 3-7 animation files, wire effects & reactions like Unreal Blueprints, and export .opanim for GitHub."
                        };
                        ui.add(egui::Label::new(egui::RichText::new(c0_sub).color(palette.text_secondary).size(11.0)).wrap());
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let btn_txt = if is_ru { "Упаковщик..." } else { "Pet Packer..." };
                        if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(btn_txt), vec2(126.0, 24.0)).clicked() {
                            app.pet_packer.active_subtab = 0;
                            app.pet_packer.is_open = true;
                        }
                        ui.add_space(6.0);
                        let bp_txt = if is_ru { "Blueprints-граф" } else { "Blueprints Graph" };
                        if pixel_button(ui, palette, Some(&ICON_PLUS), Some(bp_txt), vec2(142.0, 24.0)).clicked() {
                            app.pet_packer.active_subtab = 1;
                            app.pet_packer.is_open = true;
                        }
                    });
                });
            });

            ui.add_space(8.0);

            // Card 1: Solid Background Removal
            let (r1, _) = ui.allocate_exact_size(vec2(card_w, 70.0), egui::Sense::hover());
            let r1_snap = snap_rect(r1);
            {
                let p = ui.painter();
                p.rect_filled(r1_snap, 0.0, palette.bg_surface);
                draw_pixel_bevel(&p, r1_snap, palette.bevel_highlight, palette.bevel_shadow, false);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(r1_snap.shrink(10.0)), |ui| {
                ui.horizontal_centered(|ui| {
                    let text_w = (ui.available_width() - 140.0).max(180.0);
                    ui.allocate_ui_with_layout(vec2(text_w, ui.available_height()), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        let c1_title = if is_ru {
                            "Удаление сплошного фона (Хромакей в реальном времени)"
                        } else {
                            "Solid Background Removal (Real-time Chroma Key)"
                        };
                        ui.label(egui::RichText::new(c1_title).color(palette.text_primary).size(13.0).strong());
                        ui.add_space(2.0);
                        let c1_sub = if is_ru {
                            "Встроено в каждую карточку: удаление белого, зелёного или любого фона с защитой внутреннего текста и пипеткой."
                        } else {
                            "Built into each library card: remove white, green, or any background with inner text protection and eyedropper."
                        };
                        ui.add(egui::Label::new(egui::RichText::new(c1_sub).color(palette.text_secondary).size(11.0)).wrap());
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let btn_txt = if is_ru { "В библиотеку" } else { "Go to library" };
                        if pixel_button(ui, palette, Some(&ICON_ARROW_RIGHT), Some(btn_txt), vec2(115.0, 24.0)).clicked() {
                            app.active_tab = UiTab::Library;
                        }
                    });
                });
            });

            ui.add_space(8.0);

            // Card 2: MP4 -> Overlay Converter
            let (r2, _) = ui.allocate_exact_size(vec2(card_w, 70.0), egui::Sense::hover());
            let r2_snap = snap_rect(r2);
            {
                let p = ui.painter();
                p.rect_filled(r2_snap, 0.0, palette.bg_surface);
                draw_pixel_bevel(&p, r2_snap, palette.bevel_highlight, palette.bevel_shadow, false);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(r2_snap.shrink(10.0)), |ui| {
                ui.horizontal_centered(|ui| {
                    let text_w = (ui.available_width() - 170.0).max(180.0);
                    ui.allocate_ui_with_layout(vec2(text_w, ui.available_height()), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        let c2_title = if is_ru {
                            "Конвертер MP4 -> Оверлей"
                        } else {
                            "MP4 -> Overlay Converter"
                        };
                        ui.label(egui::RichText::new(c2_title).color(palette.text_primary).size(13.0).strong());
                        ui.add_space(2.0);
                        let c2_sub = if is_ru {
                            "Конвертируйте любой короткий видеоролик в оптимизированный APNG / GIF."
                        } else {
                            "Convert any short video clip into optimized APNG / GIF."
                        };
                        ui.add(egui::Label::new(egui::RichText::new(c2_sub).color(palette.text_secondary).size(11.0)).wrap());
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let btn_txt = if is_ru { "Конвертировать MP4..." } else { "Convert MP4..." };
                        if pixel_button(ui, palette, Some(&ICON_VIDEO), Some(btn_txt), vec2(130.0, 24.0)).clicked() {
                            app.converter.is_open = true;
                        }
                    });
                });
            });

            ui.add_space(8.0);

            // Card 3: AI Background Removal Plugin
            let (r3, _) = ui.allocate_exact_size(vec2(card_w, 70.0), egui::Sense::hover());
            let r3_snap = snap_rect(r3);
            {
                let p = ui.painter();
                p.rect_filled(r3_snap, 0.0, palette.bg_surface);
                draw_pixel_bevel(&p, r3_snap, palette.bevel_highlight, palette.bevel_shadow, false);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(r3_snap.shrink(10.0)), |ui| {
                ui.horizontal_centered(|ui| {
                    let text_w = (ui.available_width() - 295.0).max(160.0);
                    ui.allocate_ui_with_layout(vec2(text_w, ui.available_height()), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        let c3_title = if is_ru {
                            "Плагин удаления фона на базе ИИ"
                        } else {
                            "AI Background Removal Plugin"
                        };
                        ui.label(egui::RichText::new(c3_title).color(palette.text_primary).size(13.0).strong());
                        ui.add_space(2.0);
                        let c3_sub = if is_ru {
                            "Модульный плагин на базе ONNX / Rembg (докачивается из Хаба, чтобы ядро оставалось ~7 МБ)."
                        } else {
                            "Modular plugin based on ONNX / Rembg (downloaded from Hub so core stays ~7 MB)."
                        };
                        ui.add(egui::Label::new(egui::RichText::new(c3_sub).color(palette.text_secondary).size(11.0)).wrap());
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if hub::is_package_installed("ai-bg-remover") {
                            let run_ai = if is_ru { "Запустить AI..." } else { "Run AI Cutout..." };
                            if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(run_ai), vec2(132.0, 24.0)).clicked() {
                                app.ai_remover.is_open = true;
                            }
                            ui.add_space(6.0);
                            if pixel_button(ui, palette, Some(&ICON_FOLDER), None, vec2(24.0, 24.0)).clicked() {
                                reveal_in_explorer(&hub::default_packages_dir().join("ai-bg-remover"));
                            }
                            ui.add_space(6.0);
                            pixel_badge(ui, palette, if is_ru { "Установлен" } else { "Installed" }, palette.accent);
                        } else {
                            let dl_txt = if is_ru { "Скачать в Хабе..." } else { "Download in Hub..." };
                            if pixel_button(ui, palette, Some(&ICON_EXTERNAL_LINK), Some(dl_txt), vec2(142.0, 24.0)).clicked() {
                                app.hub.filter_category = Some(HubCategory::Packages);
                                app.active_tab = UiTab::CommunityHub;
                                app.hub.refresh_catalog();
                            }
                        }
                    });
                });
            });

            ui.add_space(8.0);

            // Card 4: Screen Triggers (aHash / dHash)
            let (r4, _) = ui.allocate_exact_size(vec2(card_w, 70.0), egui::Sense::hover());
            let r4_snap = snap_rect(r4);
            {
                let p = ui.painter();
                p.rect_filled(r4_snap, 0.0, palette.bg_surface);
                draw_pixel_bevel(&p, r4_snap, palette.bevel_highlight, palette.bevel_shadow, false);
            }
            ui.scope_builder(egui::UiBuilder::new().max_rect(r4_snap.shrink(10.0)), |ui| {
                ui.horizontal_centered(|ui| {
                    let text_w = (ui.available_width() - 250.0).max(160.0);
                    ui.allocate_ui_with_layout(vec2(text_w, ui.available_height()), egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        let c4_title = if is_ru {
                            "Триггеры экрана (aHash / dHash)"
                        } else {
                            "Screen Triggers (aHash / dHash)"
                        };
                        ui.label(egui::RichText::new(c4_title).color(palette.text_primary).size(13.0).strong());
                        ui.add_space(2.0);
                        let c4_sub = if is_ru {
                            "Автозапуск оверлея или питомца при совпадении области экрана с шаблоном (Trigger Pack)."
                        } else {
                            "Auto-launch an overlay or pet when a screen region matches a Trigger Pack template."
                        };
                        ui.add(egui::Label::new(egui::RichText::new(c4_sub).color(palette.text_secondary).size(11.0)).wrap());
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let btn_txt = if is_ru { "Триггеры..." } else { "Triggers..." };
                        if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(btn_txt), vec2(128.0, 24.0)).clicked() {
                            app.triggers_ui.last_poll = None;
                            app.triggers_ui.is_open = true;
                        }
                        let active_tr = app.triggers_ui.running_count();
                        if active_tr > 0 {
                            ui.add_space(6.0);
                            let badge = if is_ru {
                                format!("Актив: {active_tr}")
                            } else {
                                format!("Active: {active_tr}")
                            };
                            pixel_badge(ui, palette, &badge, palette.led_active);
                        }
                    });
                });
            });
        });
    });
    });
}

fn render_settings_tab(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let is_ru = app.language == "ru";
    egui::ScrollArea::vertical().id_salt("settings_tab_scroll").auto_shrink(false).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(14.0);
            ui.vertical(|ui| {
                ui.add_space(8.0);

                let s_title = if is_ru { "Настройки OpenAnima" } else { "OpenAnima Preferences" };
                ui.label(
                    egui::RichText::new(s_title)
                        .color(palette.text_primary)
                        .size(15.0)
                        .strong(),
                );

                ui.add_space(14.0);

                // Section 1: Interface Language
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let lang_h = if is_ru { "Язык интерфейса" } else { "Interface Language" };
                        ui.label(egui::RichText::new(lang_h).color(palette.text_primary).size(13.0).strong());
                        ui.add_space(2.0);
                        let lang_sub = if is_ru {
                            "Выберите предпочитаемый язык отображения (изменения вступают в силу мгновенно)"
                        } else {
                            "Select your preferred display language (changes take effect immediately)"
                        };
                        ui.label(egui::RichText::new(lang_sub).color(palette.text_secondary).size(11.0));
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let curr_lang_display = if app.language == "ru" { "Русский" } else { "English (US)" };
                        egui::ComboBox::from_id_salt("settings_lang_select")
                            .selected_text(curr_lang_display)
                            .show_ui(ui, |ui| {
                                if ui.selectable_label(app.language == "en", "English (US)").clicked() {
                                    app.language = "en".into();
                                    crate::win::overlay::set_core_language(&app.language);
        SysTray::set_language(&app.language);
        pixel_menu::set_active_theme(app.theme);
                                    app.save_config();
                                }
                                if ui.selectable_label(app.language == "ru", "Русский").clicked() {
                                    app.language = "ru".into();
                                    crate::win::overlay::set_core_language(&app.language);
        SysTray::set_language(&app.language);
        pixel_menu::set_active_theme(app.theme);
                                    app.save_config();
                                }
                            });
                    });
                });

                ui.add_space(12.0);
                let div1 = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width() - 14.0, 1.0));
                ui.painter().rect_filled(div1, 0.0, palette.bevel_shadow);
                ui.add_space(12.0);

                // Section 2: System Tray and Startup
                let sec2_title = if is_ru { "Системный трей и автозапуск" } else { "System Tray and Startup" };
                ui.label(egui::RichText::new(sec2_title).color(palette.text_primary).size(13.0).strong());
                ui.add_space(8.0);

                let t1 = if is_ru {
                    "Сворачивать в трей при закрытии на [X] (оставлять оверлеи на экране)"
                } else {
                    "Minimize to tray on [X] close (keep overlays visible on screen)"
                };
                if pixel_checkbox(ui, palette, &mut app.minimize_to_tray_on_close, t1) {
                    app.save_config();
                }
                ui.add_space(6.0);

                let t2 = if is_ru { "Запускать приложение свёрнутым в трей" } else { "Start application minimized to tray" };
                if pixel_checkbox(ui, palette, &mut app.start_minimized, t2) {
                    app.save_config();
                }
                ui.add_space(6.0);

                let t3 = if is_ru { "Запускать автоматически вместе с Windows" } else { "Start automatically with Windows" };
                if pixel_checkbox(ui, palette, &mut app.auto_start_with_windows, t3) {
                    set_autostart(app.auto_start_with_windows);
                    app.save_config();
                }
                ui.add_space(6.0);

                let t4 = if is_ru { "Восстанавливать активные оверлеи при запуске" } else { "Restore active overlays on startup" };
                if pixel_checkbox(ui, palette, &mut app.restore_overlays_on_startup, t4) {
                    app.save_config();
                }
                ui.add_space(6.0);

                let t5 = if is_ru { "Агрессивный тримминг памяти (сброс до ~15 МБ при сворачивании)" } else { "Aggressive RAM trimming (drop to ~15 MB on minimize)" };
                if pixel_checkbox(ui, palette, &mut app.aggressive_memory_trimming, t5) {
                    app.save_config();
                }

                ui.add_space(12.0);
                let div2 = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width() - 14.0, 1.0));
                ui.painter().rect_filled(div2, 0.0, palette.bevel_shadow);
                ui.add_space(12.0);

                // Section 3: Profiles & Global Hotkeys
                let sec3_title = if is_ru { "Профили и глобальные горячие клавиши" } else { "Profiles & Global Hotkeys" };
                ui.label(egui::RichText::new(sec3_title).color(palette.text_primary).size(13.0).strong());
                ui.add_space(2.0);
                let sec3_sub = if is_ru {
                    "Мгновенное переключение профилей без задержек через глобальные хоткеи Win32"
                } else {
                    "Instant zero-delay profile switching with Win32 global hotkeys"
                };
                ui.label(egui::RichText::new(sec3_sub).color(palette.text_secondary).size(11.0));
                ui.add_space(8.0);

                let hk_enable_txt = if is_ru { "Включить глобальные горячие клавиши" } else { "Enable global hotkeys" };
                if pixel_checkbox(ui, palette, &mut app.global_hotkeys_enabled, hk_enable_txt) {
                    app.sync_global_hotkeys();
                    app.save_config();
                }
                ui.add_space(4.0);
                let hk_note = if !app.global_hotkeys_enabled {
                    if is_ru {
                        "Глобальные хоткеи отключены."
                    } else {
                        "Global hotkeys disabled."
                    }
                    .to_string()
                } else if app.hotkey_status.is_empty() {
                    if is_ru {
                        "Нет активных привязок хоткеев."
                    } else {
                        "No hotkey bindings active."
                    }
                    .to_string()
                } else {
                    let parts: Vec<String> = app
                        .hotkey_status
                        .iter()
                        .map(|(pid, disp, ok)| {
                            if *ok {
                                format!("{pid} ({disp})")
                            } else {
                                format!("{pid} ({disp} — CONFLICT)")
                            }
                        })
                        .collect();
                    if is_ru {
                        format!("Win32 хоткеи: {}", parts.join(", "))
                    } else {
                        format!("Win32 hotkeys: {}", parts.join(", "))
                    }
                };
                let hk_col = if app.global_hotkeys_enabled && app.hotkey_status.iter().any(|(_, _, ok)| !ok) {
                    palette.danger
                } else {
                    palette.text_secondary
                };
                ui.label(egui::RichText::new(hk_note).color(hk_col).size(11.0));

                ui.add_space(12.0);
                let div3 = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width() - 14.0, 1.0));
                ui.painter().rect_filled(div3, 0.0, palette.bevel_shadow);
                ui.add_space(12.0);

                // Section 4: Profile and Storage
                let sec4_title = if is_ru { "Профиль и хранилище" } else { "Profile and Storage" };
                ui.label(egui::RichText::new(sec4_title).color(palette.text_primary).size(13.0).strong());
                ui.add_space(2.0);
                let sec4_sub = if is_ru {
                    r"Позиции (X, Y), прозрачность и настройки синхронизируются с %APPDATA%\OpenAnima\config.json."
                } else {
                    r"Positions (X, Y), transparency and settings are synced to %APPDATA%\OpenAnima\config.json."
                };
                ui.label(egui::RichText::new(sec4_sub).color(palette.text_secondary).size(11.0));
                ui.add_space(8.0);

                let save_prof_txt = if is_ru { "Сохранить профиль" } else { "Save Profile" };
                if pixel_button(ui, palette, None, Some(save_prof_txt), vec2(120.0, 24.0)).clicked() {
                    app.save_config();
                }

                ui.add_space(12.0);
                let div4 = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width() - 14.0, 1.0));
                ui.painter().rect_filled(div4, 0.0, palette.bevel_shadow);
                ui.add_space(12.0);

                // Section 5: Core Status
                let sec5_title = if is_ru { "Статус монолитного ядра (Rust Core)" } else { "Core Status (Rust Monolith)" };
                ui.label(egui::RichText::new(sec5_title).color(palette.text_primary).size(13.0).strong());
                ui.add_space(2.0);
                let (ws_mb, priv_mb, pid) = app.telemetry_cache;
                let sec5_sub = if is_ru {
                    format!("Монолит активен (Rust PID: {}, RAM: {:.1} МБ / Private: {:.1} МБ, Канал: openanima-core-v1)", pid, ws_mb, priv_mb)
                } else {
                    format!("Monolith active (Rust PID: {}, RAM: {:.1} MB / Private: {:.1} MB, Channel: openanima-core-v1)", pid, ws_mb, priv_mb)
                };
                ui.label(egui::RichText::new(sec5_sub).color(palette.text_secondary).size(11.0));
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    let reload_txt = if is_ru { "Перезагрузить конфиг" } else { "Reload Config" };
                    if pixel_button(ui, palette, None, Some(reload_txt), vec2(130.0, 24.0)).clicked() {
                        app.load_config();
                        app.sync_global_hotkeys();
                    }

                    ui.add_space(8.0);

                    let trim_txt = if is_ru { "Очистить память (Trim RAM)" } else { "Trim Memory (Trim RAM)" };
                    if pixel_button(ui, palette, None, Some(trim_txt), vec2(160.0, 24.0)).clicked() {
                        crate::app::trim_working_set();
                        app.telemetry_cache = get_process_telemetry();
                    }
                });

                ui.add_space(12.0);
                let div5 = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width() - 14.0, 1.0));
                ui.painter().rect_filled(div5, 0.0, palette.bevel_shadow);
                ui.add_space(12.0);

                // Section 6: About OpenAnima
                let sec6_title = if is_ru { "О программе OpenAnima" } else { "About OpenAnima" };
                ui.label(egui::RichText::new(sec6_title).color(palette.text_primary).size(13.0).strong());
                ui.add_space(2.0);
                let about_txt = if is_ru {
                    "OpenAnima — это бесплатная высокопроизводительная альтернатива коммерческим оверлеям с открытым исходным кодом. Разработано на чистом Rust (монолитная архитектура)."
                } else {
                    "OpenAnima is a free, high-performance, open-source alternative to commercial overlay engines. Built with pure Rust (Monolith Architecture)."
                };
                ui.label(egui::RichText::new(about_txt).color(palette.text_secondary).size(11.0));
                ui.add_space(2.0);
                let lic_txt = if is_ru { "Лицензия: MIT (Open Source)" } else { "License: MIT (Open Source)" };
                ui.label(egui::RichText::new(lic_txt).color(palette.accent).size(11.0));

                ui.add_space(24.0);
            });
        });
    });
}

fn render_chroma_studio_modal(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let Some(idx) = app.chroma_studio.item_idx else {
        app.chroma_studio.close();
        return;
    };
    if idx >= app.animations.len() {
        app.chroma_studio.close();
        return;
    }

    if app.chroma_studio.needs_reprocess {
        let item_snapshot = app.animations[idx].clone();
        let ctx_clone = ui.ctx().clone();
        app.chroma_studio.reprocess(&item_snapshot, &ctx_clone);
    }

    let screen = ui.ctx().viewport_rect();
    let _ = ui.allocate_rect(screen, egui::Sense::click());

    let painter = ui.painter();
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(195));

    let modal_w = (screen.width() - 24.0).clamp(360.0, 690.0);
    let modal_h = (screen.height() - 24.0).clamp(340.0, 470.0);
    let modal_rect = snap_rect(Rect::from_center_size(screen.center(), vec2(modal_w, modal_h)));

    painter.rect_filled(modal_rect, 0.0, palette.bg_surface);
    draw_pixel_bevel(&painter, modal_rect, palette.bevel_highlight, palette.bevel_shadow, false);

    let is_ru = app.language == "ru";
    let mut close_modal = ui.input(|i| i.key_pressed(egui::Key::Escape));
    let mut changed = false;

    let item_name = app.animations[idx].name.clone();

    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(modal_rect.shrink(14.0))
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            // 1. Header bar
            ui.horizontal(|ui| {
                ICON_EYEDROPPER.draw(
                    ui.painter(),
                    pos2(ui.cursor().min.x, ui.cursor().min.y + 2.0),
                    palette.accent,
                    1.0,
                );
                ui.add_space(20.0);

                let title = if is_ru {
                    format!("Студия хромакея — {}", item_name)
                } else {
                    format!("Chroma Key Studio — {}", item_name)
                };
                ui.label(
                    egui::RichText::new(title)
                        .color(palette.text_primary)
                        .size(14.0)
                        .strong(),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pixel_button(ui, palette, Some(&ICON_CLOSE), None, vec2(18.0, 18.0)).clicked() {
                        close_modal = true;
                    }
                });
            });

            ui.add_space(4.0);
            let hint = if is_ru {
                "Кликните пипеткой по фону на предпросмотре или нажмите «Авто (по углам)». Прозрачные зоны видны на шахматке."
            } else {
                "Click the background on the preview to pick color, or press «Auto (corners)». Checkerboard marks transparent areas."
            };
            ui.label(
                egui::RichText::new(hint)
                    .color(palette.text_secondary)
                    .size(11.0),
            );
            ui.add_space(10.0);

            let body_h = (ui.available_height() - 36.0).max(220.0);
            let left_w = (ui.available_width() * 0.44).clamp(180.0, 270.0);

            ui.horizontal(|ui| {
                // LEFT COLUMN: Interactive Checkerboard Preview + Eyedropper
                ui.allocate_ui_with_layout(
                    vec2(left_w, body_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let box_side = (left_w - 4.0).min(body_h - 46.0).max(140.0);
                        let (preview_rect, preview_resp) =
                            ui.allocate_exact_size(vec2(box_side, box_side), egui::Sense::click_and_drag());
                        let pr = snap_rect(preview_rect);

                        // Checkerboard background + bevel
                        {
                            let p = ui.painter().with_clip_rect(pr);
                            let c_light = Color32::from_rgb(56, 61, 74);
                            let c_dark = Color32::from_rgb(34, 38, 46);
                            p.rect_filled(pr, 0.0, c_light);
                            let cell = 12.0;
                            let cols = (pr.width() / cell).ceil() as usize;
                            let rows = (pr.height() / cell).ceil() as usize;
                            for gy in 0..rows {
                                for gx in 0..cols {
                                    if (gx + gy) % 2 == 1 {
                                        let r_cell = Rect::from_min_size(
                                            pos2(pr.min.x + gx as f32 * cell, pr.min.y + gy as f32 * cell),
                                            vec2(cell, cell),
                                        );
                                        p.rect_filled(r_cell, 0.0, c_dark);
                                    }
                                }
                            }

                            if let Some(tex) = &app.chroma_studio.preview_texture {
                                let box_inner = pr.shrink(4.0);
                                let tex_size = tex.size_vec2();
                                let scale = (box_inner.width() / tex_size.x)
                                    .min(box_inner.height() / tex_size.y);
                                let dest_size = vec2(
                                    (tex_size.x * scale).round().max(1.0),
                                    (tex_size.y * scale).round().max(1.0),
                                );
                                let dest_rect = Rect::from_center_size(box_inner.center(), dest_size);
                                p.image(
                                    tex.id(),
                                    dest_rect,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE,
                                );

                                // Eyedropper hover + click/drag sampling on original pixels
                                if let Some(ptr) = ui.input(|i| i.pointer.hover_pos()) {
                                    if dest_rect.contains(ptr) && app.chroma_studio.width > 0 && app.chroma_studio.height > 0 {
                                        let nx = ((ptr.x - dest_rect.min.x) / dest_rect.width()).clamp(0.0, 0.9999);
                                        let ny = ((ptr.y - dest_rect.min.y) / dest_rect.height()).clamp(0.0, 0.9999);
                                        let sx = (nx * app.chroma_studio.width as f32) as u32;
                                        let sy = (ny * app.chroma_studio.height as f32) as u32;
                                        app.chroma_studio.hovered_rgb = app.chroma_studio.sample_unpremul_rgb(sx, sy);
                                    } else if preview_resp.hovered() {
                                        app.chroma_studio.hovered_rgb = None;
                                    }
                                } else if !preview_resp.hovered() {
                                    app.chroma_studio.hovered_rgb = None;
                                }

                                if (preview_resp.clicked() || preview_resp.dragged()) && app.chroma_studio.width > 0 {
                                    if let Some(pos) = preview_resp.interact_pointer_pos() {
                                        if dest_rect.contains(pos) {
                                            let nx = ((pos.x - dest_rect.min.x) / dest_rect.width()).clamp(0.0, 0.9999);
                                            let ny = ((pos.y - dest_rect.min.y) / dest_rect.height()).clamp(0.0, 0.9999);
                                            let sx = (nx * app.chroma_studio.width as f32) as u32;
                                            let sy = (ny * app.chroma_studio.height as f32) as u32;
                                            if let Some(rgb) = app.chroma_studio.sample_unpremul_rgb(sx, sy) {
                                                app.animations[idx].chroma_color = rgb;
                                                app.animations[idx].chroma_enabled = true;
                                                app.chroma_studio.hex_input = format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]);
                                                changed = true;
                                            }
                                        }
                                    }
                                }
                            } else if let Some(err) = &app.chroma_studio.error {
                                p.text(
                                    pr.center(),
                                    egui::Align2::CENTER_CENTER,
                                    err,
                                    egui::FontId::proportional(11.0),
                                    palette.text_secondary,
                                );
                            }
                        }
                        draw_pixel_bevel(ui.painter(), pr, palette.bevel_highlight, palette.bevel_shadow, true);

                        ui.add_space(6.0);
                        // Hovered pixel readout + "Show original" toggle
                        ui.horizontal(|ui| {
                            let rgb = app.chroma_studio.hovered_rgb.unwrap_or(app.animations[idx].chroma_color);
                            let prefix = if app.chroma_studio.hovered_rgb.is_some() {
                                if is_ru { "Пипетка:" } else { "Pick:" }
                            } else if is_ru {
                                "Ключ:"
                            } else {
                                "Key:"
                            };
                            let (sr, _) = ui.allocate_exact_size(vec2(14.0, 14.0), egui::Sense::hover());
                            let sr = snap_rect(sr);
                            ui.painter().rect_filled(sr, 0.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                            draw_pixel_bevel(ui.painter(), sr, palette.bevel_highlight, palette.bevel_shadow, false);

                            ui.label(
                                egui::RichText::new(format!("{prefix} #{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]))
                                    .color(palette.text_secondary)
                                    .monospace()
                                    .size(11.0),
                            );
                        });

                        let orig_lbl = if is_ru { "Показать оригинал" } else { "Show original" };
                        if pixel_checkbox(ui, palette, &mut app.chroma_studio.show_original, orig_lbl) {
                            app.chroma_studio.needs_reprocess = true;
                        }
                    },
                );

                ui.add_space(12.0);

                // RIGHT COLUMN: Tools & Sliders
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), body_h),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        let enable_lbl = if is_ru { "Включить хромакей для этого оверлея" } else { "Enable chroma key for this overlay" };
                        if pixel_checkbox(ui, palette, &mut app.animations[idx].chroma_enabled, enable_lbl) {
                            changed = true;
                        }

                        ui.add_space(8.0);

                        // Key color swatch + HEX input + Auto button
                        let col_lbl = if is_ru { "Цвет фона (ключ):" } else { "Key color (background):" };
                        ui.label(egui::RichText::new(col_lbl).color(palette.text_primary).size(12.0).strong());
                        ui.add_space(4.0);

                        ui.horizontal(|ui| {
                            let rgb = app.animations[idx].chroma_color;
                            let (swatch_r, _) = ui.allocate_exact_size(vec2(26.0, 22.0), egui::Sense::hover());
                            let swatch_r = snap_rect(swatch_r);
                            ui.painter().rect_filled(swatch_r, 0.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
                            draw_pixel_bevel(ui.painter(), swatch_r, palette.bevel_highlight, palette.bevel_shadow, true);

                            ui.add_space(4.0);
                            let hex_resp = ui.add(
                                egui::TextEdit::singleline(&mut app.chroma_studio.hex_input)
                                    .desired_width(78.0)
                                    .font(egui::FontId::monospace(12.0)),
                            );
                            if hex_resp.changed() {
                                if let Some(parsed) = try_parse_hex_color(&app.chroma_studio.hex_input) {
                                    app.animations[idx].chroma_color = parsed;
                                    app.animations[idx].chroma_enabled = true;
                                    changed = true;
                                }
                            }

                            ui.add_space(4.0);
                            let auto_lbl = if is_ru { "Авто (по углам)" } else { "Auto (corners)" };
                            if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(auto_lbl), vec2(124.0, 22.0)).clicked() {
                                if let Some(auto_rgb) = app.chroma_studio.auto_detect_corner_color() {
                                    app.animations[idx].chroma_color = auto_rgb;
                                    app.animations[idx].chroma_enabled = true;
                                    app.chroma_studio.hex_input =
                                        format!("#{:02X}{:02X}{:02X}", auto_rgb[0], auto_rgb[1], auto_rgb[2]);
                                    changed = true;
                                }
                            }
                        });

                        ui.add_space(6.0);

                        // Preset swatches
                        ui.horizontal(|ui| {
                            let preset_lbl = if is_ru { "Пресеты:" } else { "Presets:" };
                            ui.label(egui::RichText::new(preset_lbl).color(palette.text_secondary).size(11.0));
                            let presets: [([u8; 3], &str); 5] = [
                                ([255, 255, 255], "#FFFFFF"),
                                ([0, 0, 0], "#000000"),
                                ([0, 255, 0], "#00FF00"),
                                ([0, 0, 255], "#0000FF"),
                                ([255, 0, 255], "#FF00FF"),
                            ];
                            for (p_rgb, p_hex) in presets {
                                let (pr_rect, pr_resp) =
                                    ui.allocate_exact_size(vec2(20.0, 18.0), egui::Sense::click());
                                let pr_snap = snap_rect(pr_rect);
                                ui.painter().rect_filled(
                                    pr_snap,
                                    0.0,
                                    Color32::from_rgb(p_rgb[0], p_rgb[1], p_rgb[2]),
                                );
                                let is_sel = app.animations[idx].chroma_color == p_rgb;
                                draw_pixel_bevel(
                                    ui.painter(),
                                    pr_snap,
                                    if is_sel || pr_resp.hovered() { palette.accent } else { palette.bevel_highlight },
                                    palette.bevel_shadow,
                                    false,
                                );
                                if pr_resp.clicked() {
                                    app.animations[idx].chroma_color = p_rgb;
                                    app.animations[idx].chroma_enabled = true;
                                    app.chroma_studio.hex_input = p_hex.to_string();
                                    changed = true;
                                }
                                ui.add_space(2.0);
                            }
                        });

                        ui.add_space(10.0);

                        // Tolerance slider
                        let mut tol_val = app.animations[idx].chroma_tolerance as f64;
                        let tol_lbl = if is_ru { "Допуск цвета (Tolerance)" } else { "Color Tolerance" };
                        if pixel_slider(ui, palette, &mut tol_val, 1.0, 100.0, tol_lbl, "%") {
                            app.animations[idx].chroma_tolerance = tol_val.round().clamp(1.0, 100.0) as u8;
                            changed = true;
                        }

                        ui.add_space(4.0);

                        // Feather slider
                        let mut feat_val = app.animations[idx].chroma_feather as f64;
                        let feat_lbl = if is_ru { "Мягкость краёв (Feather)" } else { "Edge Feathering" };
                        if pixel_slider(ui, palette, &mut feat_val, 0.0, 25.0, feat_lbl, "%") {
                            app.animations[idx].chroma_feather = feat_val.round().clamp(0.0, 25.0) as u8;
                            changed = true;
                        }

                        ui.add_space(8.0);

                        // Flood fill toggle
                        let flood_lbl = if is_ru {
                            "Только внешний фон (Flood Fill от краёв)"
                        } else {
                            "Outer background only (Flood Fill from borders)"
                        };
                        if pixel_checkbox(ui, palette, &mut app.animations[idx].chroma_contiguous, flood_lbl) {
                            changed = true;
                        }
                    },
                );
            });

            ui.add_space(8.0);
            let div_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 1.0));
            ui.painter().rect_filled(div_rect, 0.0, palette.bevel_shadow);
            ui.add_space(8.0);

            // Bottom buttons: Reset & Done
            ui.horizontal(|ui| {
                let reset_lbl = if is_ru { "Сбросить" } else { "Reset" };
                if pixel_button(ui, palette, Some(&ICON_REFRESH), Some(reset_lbl), vec2(100.0, 24.0)).clicked() {
                    app.animations[idx].chroma_color = [255, 255, 255];
                    app.animations[idx].chroma_tolerance = 15;
                    app.animations[idx].chroma_feather = 4;
                    app.animations[idx].chroma_contiguous = true;
                    app.chroma_studio.hex_input = "#FFFFFF".to_string();
                    app.chroma_studio.show_original = false;
                    changed = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let done_lbl = if is_ru { "Готово" } else { "Done" };
                    if pixel_button(ui, palette, Some(&ICON_CHECK), Some(done_lbl), vec2(100.0, 24.0)).clicked() {
                        close_modal = true;
                    }
                });
            });
        },
    );

    if changed {
        app.chroma_studio.needs_reprocess = true;
        let item = &app.animations[idx];
        if let Some(id) = item.overlay_id {
            let _ = app.engine_tx.send(EngineCommand::SetChroma {
                overlay_id: id,
                enabled: item.chroma_enabled,
                color: item.chroma_color,
                tolerance: item.chroma_tolerance,
                contiguous: item.chroma_contiguous,
                feather: item.chroma_feather,
            });
        }
        app.config_dirty = Some(std::time::Instant::now());
    }

    if app.chroma_studio.needs_reprocess && !close_modal {
        let item_snapshot = app.animations[idx].clone();
        let ctx_clone = ui.ctx().clone();
        app.chroma_studio.reprocess(&item_snapshot, &ctx_clone);
    }

    if close_modal {
        app.chroma_studio.close();
        app.save_config();
        app.trim_ui_memory_now();
    }
}

fn render_mp4_converter_modal(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let screen = ui.ctx().viewport_rect();

    // Absorb clicks on backdrop so controls underneath cannot be triggered
    let _ = ui.allocate_rect(screen, egui::Sense::click());

    let painter = ui.painter();

    // Semi-transparent dark backdrop
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(190));

    let modal_w = (screen.width() - 24.0).clamp(340.0, 540.0);
    let modal_h = (screen.height() - 24.0).clamp(360.0, 515.0);
    let modal_rect = snap_rect(Rect::from_center_size(screen.center(), vec2(modal_w, modal_h)));

    // Modal surface & 3D Bevel
    painter.rect_filled(modal_rect, 0.0, palette.bg_surface);
    draw_pixel_bevel(&painter, modal_rect, palette.bevel_highlight, palette.bevel_shadow, false);

    let is_ru = app.language == "ru";
    let mut close_modal = false;
    let mut start_conv = false;

    ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect.shrink(14.0)), |ui| {
        // 1. Header Bar: Title + Close Button
        ui.horizontal(|ui| {
            ICON_VIDEO.draw(ui.painter(), pos2(ui.cursor().min.x, ui.cursor().min.y + 2.0), palette.accent, 1.0);
            ui.add_space(20.0);

            let title = if is_ru { "Конвертер MP4 в оптимизированный APNG" } else { "Convert MP4 to Optimized APNG" };
            ui.label(egui::RichText::new(title).color(palette.text_primary).size(14.0).strong());

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pixel_button(ui, palette, Some(&ICON_CLOSE), None, vec2(18.0, 18.0)).clicked() {
                    close_modal = true;
                }
            });
        });

        ui.add_space(4.0);

        let desc = if is_ru {
            "Аппаратное декодирование WMF и сжатие APNG без сторонних зависимостей."
        } else {
            "Hardware-accelerated WMF decoding & APNG compression with zero external dependencies."
        };
        ui.label(egui::RichText::new(desc).color(palette.text_secondary).size(11.0));

        ui.add_space(14.0);

        // 2. Field 1: Source MP4 Video
        let src_label = if is_ru { "Исходное видео MP4:" } else { "Source MP4 Video:" };
        ui.label(egui::RichText::new(src_label).color(palette.text_primary).size(12.0).strong());
        ui.add_space(2.0);

        ui.horizontal(|ui| {
            let field_w = ui.available_width() - 84.0;
            ui.add(
                egui::TextEdit::singleline(&mut app.converter.source_path)
                    .desired_width(field_w)
                    .hint_text(r"C:\Videos\clip.mp4")
            );

            let browse_txt = if is_ru { "Обзор..." } else { "Browse..." };
            if pixel_button(ui, palette, None, Some(browse_txt), vec2(76.0, 22.0)).clicked() {
                app.open_dialog(DialogKind::ConverterSrc, || {
                    rfd::FileDialog::new()
                        .add_filter("MP4 Video", &["mp4"])
                        .pick_file()
                });
            }
        });

        ui.add_space(10.0);

        // 3. Field 2: Output APNG File
        let out_label = if is_ru { "Выходной файл APNG:" } else { "Output APNG File:" };
        ui.label(egui::RichText::new(out_label).color(palette.text_primary).size(12.0).strong());
        ui.add_space(2.0);

        ui.horizontal(|ui| {
            let field_w = ui.available_width() - 84.0;
            if ui.add(
                egui::TextEdit::singleline(&mut app.converter.output_path)
                    .desired_width(field_w)
                    .hint_text(r"C:\Animations\clip.apng")
            ).changed() {
                app.converter.output_path_manual = !app.converter.output_path.is_empty();
            }

            let browse_txt = if is_ru { "Обзор..." } else { "Browse..." };
            if pixel_button(ui, palette, None, Some(browse_txt), vec2(76.0, 22.0)).clicked() {
                app.open_dialog(DialogKind::ConverterOut, || {
                    rfd::FileDialog::new()
                        .add_filter("APNG Animation", &["apng"])
                        .save_file()
                });
            }
        });

        ui.add_space(10.0);

        // 4. Slider: Frame Rate (FPS)
        let fps_label = if is_ru { "Частота кадров (FPS)" } else { "Frame Rate (FPS)" };
        pixel_slider(ui, palette, &mut app.converter.target_fps, 10.0, 60.0, fps_label, " FPS");

        ui.add_space(10.0);

        // 5. Dropdown: Max Size (px)
        let size_label = if is_ru { "Макс. размер (px):" } else { "Max Size (px):" };
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(size_label).color(palette.text_primary).size(12.0));

            let size_options_en = ["384 px (Standard)", "256 px (Small)", "512 px (Large)", "Original"];
            let size_options_ru = ["384 px (Стандарт)", "256 px (Малый)", "512 px (Большой)", "Оригинал"];
            let current_text = if is_ru {
                size_options_ru[app.converter.max_size_idx.min(3)]
            } else {
                size_options_en[app.converter.max_size_idx.min(3)]
            };

            egui::ComboBox::from_id_salt("converter_size_dropdown")
                .selected_text(current_text)
                .show_ui(ui, |ui| {
                    for (i, (&en_opt, &ru_opt)) in size_options_en.iter().zip(size_options_ru.iter()).enumerate() {
                        let label = if is_ru { ru_opt } else { en_opt };
                        ui.selectable_value(&mut app.converter.max_size_idx, i, label);
                    }
                });
        });

        ui.add_space(8.0);

        // 6. Background removal mode: None | Chroma Key | AI (Rembg / ONNX)
        let bg_lbl = if is_ru { "Удаление фона:" } else { "Background:" };
        let ai_ready = ai_remover::is_ai_env_ready();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(bg_lbl).color(palette.text_primary).size(12.0));
            ui.add_space(6.0);
            let modes = if is_ru {
                ["Нет", "Хромакей", "AI (ONNX)"]
            } else {
                ["None", "Chroma Key", "AI (ONNX)"]
            };
            for (idx, lbl) in modes.iter().enumerate() {
                if pixel_tab_button(ui, palette, lbl, app.converter.bg_mode == idx).clicked() {
                    app.converter.bg_mode = idx;
                }
                ui.add_space(4.0);
            }
        });

        ui.add_space(6.0);

        if app.converter.bg_mode == 1 {
            ui.horizontal(|ui| {
                let auto_lbl = if is_ru { "Авто-цвет по углам видео" } else { "Auto-detect corner color" };
                pixel_checkbox(ui, palette, &mut app.converter.chroma_auto, auto_lbl);
                if !app.converter.chroma_auto {
                    ui.add_space(8.0);
                    let presets: [(&str, [u8; 3]); 3] = if is_ru {
                        [("Зел.", [0, 255, 0]), ("Бел.", [255, 255, 255]), ("Чёрн.", [0, 0, 0])]
                    } else {
                        [("Green", [0, 255, 0]), ("White", [255, 255, 255]), ("Black", [0, 0, 0])]
                    };
                    for (pname, rgb) in presets {
                        if pixel_button(ui, palette, None, Some(pname), vec2(44.0, 20.0)).clicked() {
                            app.converter.chroma_color = rgb;
                        }
                    }
                    let [r, g, b] = app.converter.chroma_color;
                    let (sw, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
                    ui.painter().rect_filled(snap_rect(sw), 0.0, Color32::from_rgb(r, g, b));
                }
            });
            ui.add_space(4.0);
            let mut tol_f = app.converter.chroma_tolerance as f64;
            let tol_lbl = if is_ru { "Допуск фона" } else { "Chroma Tolerance" };
            pixel_slider(ui, palette, &mut tol_f, 4.0, 45.0, tol_lbl, "%");
            app.converter.chroma_tolerance = tol_f.round().clamp(4.0, 45.0) as u8;
            ui.add_space(4.0);
            let cont_lbl = if is_ru { "Только снаружи (защитить цвета внутри объекта)" } else { "Contiguous only (protect inner details)" };
            pixel_checkbox(ui, palette, &mut app.converter.chroma_contiguous, cont_lbl);
        } else if app.converter.bg_mode == 2 {
            if !ai_ready {
                ui.horizontal(|ui| {
                    let msg = if is_ru {
                        "Модуль AI (Rembg/ONNX) не настроен."
                    } else {
                        "AI (Rembg/ONNX) runtime not set up."
                    };
                    ui.label(egui::RichText::new(msg).color(palette.danger).size(11.0));
                    ui.add_space(6.0);
                    let setup_lbl = if hub::is_package_installed("ai-bg-remover") {
                        if is_ru { "Настроить AI..." } else { "Setup AI..." }
                    } else if is_ru {
                        "Скачать в Хабе..."
                    } else {
                        "Get in Hub..."
                    };
                    if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(setup_lbl), vec2(126.0, 22.0)).clicked() {
                        app.converter.is_open = false;
                        if hub::is_package_installed("ai-bg-remover") {
                            app.ai_remover.is_open = true;
                        } else {
                            app.hub.filter_category = Some(HubCategory::Packages);
                            app.active_tab = UiTab::CommunityHub;
                            app.hub.refresh_catalog();
                        }
                    }
                });
            } else {
                ui.horizontal(|ui| {
                    let mod_lbl = if is_ru { "Модель AI:" } else { "AI Model:" };
                    ui.label(egui::RichText::new(mod_lbl).color(palette.text_secondary).size(11.0));
                    let cur = ai_remover::ai_model_label(app.converter.ai_model_idx, is_ru);
                    egui::ComboBox::from_id_salt("conv_ai_model")
                        .width(215.0)
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            for i in 0..ai_remover::ai_model_count() {
                                ui.selectable_value(
                                    &mut app.converter.ai_model_idx,
                                    i,
                                    ai_remover::ai_model_label(i, is_ru),
                                );
                            }
                        });
                    ui.add_space(6.0);
                    pixel_checkbox(ui, palette, &mut app.converter.ai_alpha_matting, "Alpha matting");
                });
            }
        }

        ui.add_space(10.0);

        // 7. Divider Line
        let div_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 1.0));
        ui.painter().rect_filled(div_rect, 0.0, palette.bevel_shadow);
        ui.add_space(10.0);

        // 8. Bottom Row: Status / Progress + Action Buttons
        ui.horizontal_centered(|ui| {
            let status_max_w = (ui.available_width() - 230.0).max(80.0);
            ui.allocate_ui(vec2(status_max_w, 24.0), |ui| {
                let status_str = if app.converter.status == "Ready" && is_ru {
                    "Готов к конвертации"
                } else {
                    &app.converter.status
                };
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(status_str)
                            .color(if app.converter.is_converting { palette.accent } else { palette.text_secondary })
                            .size(12.0),
                    )
                    .truncate(),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let cancel_txt = if is_ru { "Отмена" } else { "Cancel" };
                if pixel_button(ui, palette, None, Some(cancel_txt), vec2(70.0, 24.0)).clicked() {
                    close_modal = true;
                }

                ui.add_space(6.0);

                let start_txt = if app.converter.is_converting {
                    if is_ru { "Конвертация..." } else { "Converting..." }
                } else {
                    if is_ru { "Начать конвертацию" } else { "Start Conversion" }
                };

                let resp = pixel_button(ui, palette, None, Some(start_txt), vec2(145.0, 24.0));
                let can_start = !app.converter.is_converting
                    && (app.converter.bg_mode != 2 || ai_remover::is_ai_env_ready());
                if can_start && resp.clicked() {
                    start_conv = true;
                }
            });
        });

        if app.converter.is_converting {
            ui.add_space(6.0);
            let bar_rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 6.0));
            ui.painter().rect_filled(bar_rect, 0.0, palette.bg_sunken);
            let fill_w = bar_rect.width() * (app.converter.progress / 100.0).clamp(0.0, 1.0);
            ui.painter().rect_filled(Rect::from_min_size(bar_rect.min, vec2(fill_w, 6.0)), 0.0, palette.accent);
        }
    });

    if close_modal {
        if app.converter.is_converting {
            if let Some(ref flag) = app.converter.cancel_flag {
                flag.store(true, Ordering::Relaxed);
            }
            app.converter.is_converting = false;
            app.converter.channel_rx = None;
            app.converter.status = if is_ru { "Отменено".into() } else { "Cancelled".into() };
        }
        app.converter.is_open = false;
        app.trim_ui_memory_now();
    }

    if start_conv {
        let src = PathBuf::from(&app.converter.source_path);
        let out = if app.converter.output_path.is_empty() {
            src.with_extension("apng")
        } else {
            PathBuf::from(&app.converter.output_path)
        };

        if !src.is_file() {
            app.converter.status = if is_ru { "Файл не найден!".into() } else { "File not found!".into() };
        } else {
            app.converter.is_converting = true;
            app.converter.progress = 0.0;
            app.converter.status = if is_ru { "Конвертация...".into() } else { "Converting...".into() };

            let cancel = Arc::new(AtomicBool::new(false));
            app.converter.cancel_flag = Some(cancel.clone());

            let (tx, rx) = crossbeam_channel::unbounded();
            app.converter.channel_rx = Some(rx);

            let max_dim = match app.converter.max_size_idx {
                0 => 384,
                1 => 256,
                2 => 512,
                _ => 0,
            };
            let fps = app.converter.target_fps.round().clamp(5.0, 60.0) as u32;
            let bg_mode = app.converter.bg_mode;
            let chroma_auto = app.converter.chroma_auto;
            let chroma_color = app.converter.chroma_color;
            let chroma_tolerance = (app.converter.chroma_tolerance as f32) / 100.0;
            let chroma_contiguous = app.converter.chroma_contiguous;
            let ai_model = ai_remover::ai_model_name(app.converter.ai_model_idx).to_string();
            let ai_alpha = app.converter.ai_alpha_matting;

            std::thread::Builder::new()
                .name("anima-converter-bg".into())
                .spawn(move || {
                    if bg_mode == 2 {
                        let tmp_raw = out.with_extension("raw_tmp.apng");
                        let opts = crate::media::apng_encoder::ConversionOptions {
                            target_fps: fps,
                            max_dimension: max_dim,
                            chroma_key: crate::media::chroma::ChromaKeyConfig::default(),
                            auto_chroma_color: false,
                            quality_level: 5,
                        };
                        let res_encode = crate::media::apng_encoder::convert_mp4_to_apng(
                            &src,
                            &tmp_raw,
                            &opts,
                            &cancel,
                            |p| {
                                let _ = tx.send(ConversionMsg::Progress(p.percent * 0.40));
                                wake_ui();
                            },
                        );
                        if let Err(e) = res_encode {
                            let _ = std::fs::remove_file(&tmp_raw);
                            let _ = tx.send(ConversionMsg::Error(e));
                            wake_ui();
                            return;
                        }
                        let _ = tx.send(ConversionMsg::Status(if is_ru {
                            format!("AI обработка кадров ({ai_model})...")
                        } else {
                            format!("AI cutting frames ({ai_model})...")
                        }));
                        wake_ui();
                        let res_ai = ai_remover::run_ai_cutout_blocking(
                            &tmp_raw,
                            &out,
                            &ai_model,
                            ai_alpha,
                            Some(&cancel),
                            |pct, detail| {
                                let scaled = 40.0 + pct * 0.60;
                                let _ = tx.send(ConversionMsg::Progress(scaled));
                                let _ = tx.send(ConversionMsg::Status(detail.to_string()));
                                wake_ui();
                            },
                        );
                        let _ = std::fs::remove_file(&tmp_raw);
                        match res_ai {
                            Ok(()) => {
                                let _ = tx.send(ConversionMsg::Completed(out));
                            }
                            Err(e) => {
                                let _ = tx.send(ConversionMsg::Error(e));
                            }
                        }
                        wake_ui();
                    } else {
                        let opts = crate::media::apng_encoder::ConversionOptions {
                            target_fps: fps,
                            max_dimension: max_dim,
                            chroma_key: crate::media::chroma::ChromaKeyConfig {
                                enabled: bg_mode == 1,
                                color_rgb: chroma_color,
                                tolerance: chroma_tolerance.clamp(0.01, 1.0),
                                contiguous: chroma_contiguous,
                                feather: 0.05,
                            },
                            auto_chroma_color: bg_mode == 1 && chroma_auto,
                            quality_level: 6,
                        };
                        let res = crate::media::apng_encoder::convert_mp4_to_apng(
                            &src,
                            &out,
                            &opts,
                            &cancel,
                            |p| {
                                let _ = tx.send(ConversionMsg::Progress(p.percent));
                                wake_ui();
                            },
                        );
                        match res {
                            Ok(()) => {
                                let _ = tx.send(ConversionMsg::Completed(out));
                            }
                            Err(e) => {
                                let _ = tx.send(ConversionMsg::Error(e));
                            }
                        }
                        wake_ui();
                    }
                })
                .ok();
        }
    }
}

fn render_status_footer(ui: &mut egui::Ui, palette: &PixelPalette, app: &PixelApp) {
    let footer_h = 24.0;
    let avail_rect = ui.available_rect_before_wrap();
    let (r_alloc, _) = ui.allocate_exact_size(vec2(avail_rect.width(), footer_h), egui::Sense::hover());
    let r = snap_rect(r_alloc);

    let p = ui.painter();
    p.rect_filled(r, 0.0, palette.bg_surface);
    draw_pixel_bevel(&p, r, palette.bevel_highlight, palette.bevel_shadow, false);

    let (ws_mb, priv_mb, pid) = app.telemetry_cache;

    let telemetry_str = if app.language == "ru" {
        format!(
            "ОЗУ: {:.1} МБ (Частн.: {:.1} МБ) • PID: {} • Канал: openanima-core-v1",
            ws_mb, priv_mb, pid
        )
    } else {
        format!(
            "RAM: {:.1} MB (Private: {:.1} MB) • PID: {} • Channel: openanima-core-v1",
            ws_mb, priv_mb, pid
        )
    };

    p.text(
        pos2(r.min.x + 8.0, r.center().y),
        egui::Align2::LEFT_CENTER,
        telemetry_str,
        egui::FontId::monospace(11.0),
        palette.text_secondary,
    );

    let ver_str = format!("OpenAnima v{}", env!("CARGO_PKG_VERSION"));
    p.text(
        pos2(r.max.x - 8.0, r.center().y),
        egui::Align2::RIGHT_CENTER,
        ver_str,
        egui::FontId::monospace(11.0),
        palette.text_secondary,
    );
}

// ============================================================================
// Monolith GUI Entrypoint (Pure CPU Software 2D Backend)
// ============================================================================

/// Runs the native pixel GUI on the main thread via custom winit + softbuffer host
/// powered by `EguiSoftwareRender`.
///
/// Completely eliminates hardware OpenGL (glow) and Direct3D GPU driver ICDs,
/// keeping working set memory strictly at 10–14 MB (and ~1–2 MB in tray) with
/// 0% CPU spin in tray or during `TextEdit` focus.
pub fn run_monolith_gui(
    engine_tx: EngineChannelSender,
    engine_rx: Receiver<EngineEvent>,
    start_minimized_arg: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let app = PixelApp::new(engine_tx, engine_rx, start_minimized_arg);
    host::run_ui_host(app)
}
