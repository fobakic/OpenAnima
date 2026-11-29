//! Universal `.opanim` archive reader/writer for Pet Packs.
//!
//! An `.opanim` file is a standard ZIP archive containing:
//!   * `manifest.json` — metadata, state-to-media map, physics & behavior config,
//!     and unique effects (`continuous_spring`, `shake`, `rust_expr`, etc.)
//!   * `anims/*` — images/animations/videos in PNG, APNG, GIF, WebP, JPG, MP4
//!   * optional `icon.png` thumbnail

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::media::decode::{decode_bytes, decode_first_frame_bytes, Frame, FrameSet};
use crate::pet::behavior::{BehaviorBinding, PetEventsConfig};
use crate::pet::blueprint::PetBlueprintGraph;
use crate::pet::traits::{PetStateKind, UniqueEffectSpec};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PetDefaultsConfig {
    pub scale: f64,
    pub alpha: f64,
    pub smooth: bool,
    pub physics: bool,
    pub bouncy: bool,
    pub chroma_enabled: bool,
    pub chroma_color: String,
    pub chroma_tolerance: u8,
    pub chroma_contiguous: bool,
    pub chroma_feather: u8,
}

impl Default for PetDefaultsConfig {
    fn default() -> Self {
        Self {
            scale: 0.16,
            alpha: 1.0,
            smooth: true,
            physics: true,
            bouncy: true,
            chroma_enabled: false,
            chroma_color: "#FFFFFF".into(),
            chroma_tolerance: 15,
            chroma_contiguous: true,
            chroma_feather: 4,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PetBehaviorConfig {
    pub walk_speed: f64,
    pub walk_min_secs: f64,
    pub walk_max_secs: f64,
    pub idle_min_secs: f64,
    pub idle_max_secs: f64,
    pub idle_to_sleep_secs: f64,
    pub sleep_duration_secs: f64,
    pub flip_duration_secs: f64,
    pub jump_impulse: f64,
    pub jump_chance_per_sec: f64,
    pub flip_sprite_when_left: bool,
}

impl Default for PetBehaviorConfig {
    fn default() -> Self {
        Self {
            walk_speed: 92.0,
            walk_min_secs: 2.0,
            walk_max_secs: 5.5,
            idle_min_secs: 1.5,
            idle_max_secs: 4.0,
            idle_to_sleep_secs: 8.0,
            sleep_duration_secs: 4.5,
            flip_duration_secs: 0.45,
            jump_impulse: 640.0,
            jump_chance_per_sec: 0.10,
            flip_sprite_when_left: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PetStateEntry {
    pub file: String,
    #[serde(default)]
    pub fps: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PetManifest {
    pub format: String,
    pub id: String,
    pub name: String,
    pub author: String,
    pub description: String,
    pub version: String,
    pub icon: Option<String>,
    pub defaults: PetDefaultsConfig,
    pub behavior: PetBehaviorConfig,
    pub events: PetEventsConfig,
    pub behavior_trees: Vec<BehaviorBinding>,
    pub blueprint: Option<PetBlueprintGraph>,
    pub states: HashMap<String, PetStateEntry>,
    pub unique_effects: Vec<UniqueEffectSpec>,
    pub custom_rust_code: Option<String>,
}

impl Default for PetManifest {
    fn default() -> Self {
        Self {
            format: "opanim-v1".into(),
            id: "custom_pet".into(),
            name: "Custom Pet".into(),
            author: "OpenAnima".into(),
            description: String::new(),
            version: "1.0.0".into(),
            icon: None,
            defaults: PetDefaultsConfig::default(),
            behavior: PetBehaviorConfig::default(),
            events: PetEventsConfig::default(),
            behavior_trees: Vec::new(),
            blueprint: None,
            states: HashMap::new(),
            unique_effects: Vec::new(),
            custom_rust_code: None,
        }
    }
}

/// Lightweight metadata + frame 0 preview for UI library cards (avoids decoding all states until played).
pub struct PetPreviewMeta {
    pub manifest: PetManifest,
    pub preview_frame: Option<Frame>,
    pub state_names: Vec<PetStateKind>,
}

/// Fully decoded `.opanim` pet pack ready to run inside `Overlay`.
pub struct PetPack {
    pub manifest: PetManifest,
    pub states: HashMap<PetStateKind, Arc<FrameSet>>,
    pub fps_overrides: HashMap<PetStateKind, i32>,
}

fn parse_state_key(key: &str) -> Option<PetStateKind> {
    match key.trim().to_ascii_lowercase().as_str() {
        "idle" => Some(PetStateKind::Idle),
        "walk" => Some(PetStateKind::Walk),
        "fall" => Some(PetStateKind::Fall),
        "sleep" => Some(PetStateKind::Sleep),
        "flip" => Some(PetStateKind::Flip),
        "jump" => Some(PetStateKind::Jump),
        "drag" => Some(PetStateKind::Drag),
        _ => None,
    }
}

fn ext_of(name: &str) -> &str {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png")
}

fn read_zip_member(archive: &mut ZipArchive<File>, member: &str) -> Result<Vec<u8>, String> {
    let clean = member.trim_start_matches("./").replace('\\', "/");
    let mut entry = archive
        .by_name(&clean)
        .map_err(|e| format!("missing archive entry '{clean}': {e}"))?;
    let mut buf = Vec::with_capacity(entry.size() as usize);
    entry
        .read_to_end(&mut buf)
        .map_err(|e| format!("read '{clean}': {e}"))?;
    Ok(buf)
}

impl PetPack {
    /// Inspects `.opanim` manifest and decodes only frame 0 for thumbnail display.
    pub fn inspect_metadata(path: &Path) -> Result<PetPreviewMeta, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut archive =
            ZipArchive::new(file).map_err(|e| format!("{} is not a valid .opanim archive: {e}", path.display()))?;

        let manifest_bytes = read_zip_member(&mut archive, "manifest.json")?;
        let manifest: PetManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("parse manifest.json in {}: {e}", path.display()))?;

        let mut state_names: Vec<PetStateKind> = PetStateKind::ALL
            .iter()
            .copied()
            .filter(|k| manifest.states.contains_key(k.as_str()))
            .collect();
        if state_names.is_empty() {
            for k in manifest.states.keys() {
                if let Some(sk) = parse_state_key(k) {
                    if !state_names.contains(&sk) {
                        state_names.push(sk);
                    }
                }
            }
        }

        let preview_entry = manifest
            .icon
            .as_deref()
            .or_else(|| manifest.states.get("idle").map(|e| e.file.as_str()))
            .or_else(|| manifest.states.values().next().map(|e| e.file.as_str()));

        let preview_frame = if let Some(member) = preview_entry {
            read_zip_member(&mut archive, member)
                .ok()
                .and_then(|bytes| decode_first_frame_bytes(ext_of(member), &bytes).ok())
        } else {
            None
        };

        Ok(PetPreviewMeta {
            manifest,
            preview_frame,
            state_names,
        })
    }

    /// Loads the `.opanim` manifest and decodes all referenced animation states into shared `FrameSet`s.
    pub fn load_from_opanim(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut archive =
            ZipArchive::new(file).map_err(|e| format!("{} is not a valid .opanim archive: {e}", path.display()))?;

        let manifest_bytes = read_zip_member(&mut archive, "manifest.json")?;
        let manifest: PetManifest = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| format!("parse manifest.json in {}: {e}", path.display()))?;

        let mut decoded_by_file: HashMap<String, Arc<FrameSet>> = HashMap::new();
        let mut states: HashMap<PetStateKind, Arc<FrameSet>> = HashMap::new();
        let mut fps_overrides: HashMap<PetStateKind, i32> = HashMap::new();

        for (raw_key, entry) in &manifest.states {
            let Some(state_kind) = parse_state_key(raw_key) else {
                continue;
            };
            let clean = entry.file.trim_start_matches("./").replace('\\', "/");
            let frames = if let Some(cached) = decoded_by_file.get(&clean) {
                cached.clone()
            } else {
                let bytes = read_zip_member(&mut archive, &clean)?;
                let source = format!("{}#{}", path.display(), clean);
                let fs = Arc::new(decode_bytes(ext_of(&clean), &bytes, &source)?);
                decoded_by_file.insert(clean.clone(), fs.clone());
                fs
            };
            states.insert(state_kind, frames);
            if let Some(fps) = entry.fps {
                fps_overrides.insert(state_kind, fps);
            }
        }

        if states.is_empty() {
            return Err(format!("{} contains no usable pet animation states", path.display()));
        }

        Ok(Self {
            manifest,
            states,
            fps_overrides,
        })
    }

    /// Writes a `.opanim` archive containing `manifest.json` + all provided embedded files.
    pub fn write_opanim<S: AsRef<str>>(
        path: &Path,
        manifest: &PetManifest,
        files: &[(S, Vec<u8>)],
    ) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = File::create(path).map_err(|e| format!("create {}: {e}", path.display()))?;
        let mut writer = ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let manifest_json = serde_json::to_vec_pretty(manifest)
            .map_err(|e| format!("serialize manifest: {e}"))?;
        writer
            .start_file("manifest.json", opts)
            .map_err(|e| format!("zip manifest: {e}"))?;
        writer
            .write_all(&manifest_json)
            .map_err(|e| format!("write manifest: {e}"))?;

        for (name, bytes) in files {
            let member = name.as_ref();
            writer
                .start_file(member, opts)
                .map_err(|e| format!("zip '{member}': {e}"))?;
            writer
                .write_all(bytes)
                .map_err(|e| format!("write '{member}': {e}"))?;
        }

        writer
            .finish()
            .map_err(|e| format!("finish {}: {e}", path.display()))?;
        Ok(())
    }

    /// Picks the animation for `state` with graceful fallback to `Idle` or any first state.
    pub fn frames_for(&self, state: PetStateKind) -> Arc<FrameSet> {
        if let Some(fs) = self.states.get(&state) {
            return fs.clone();
        }
        if let Some(fs) = self.states.get(&PetStateKind::Idle) {
            return fs.clone();
        }
        self.states
            .values()
            .next()
            .expect("PetPack verified non-empty on load")
            .clone()
    }
}
