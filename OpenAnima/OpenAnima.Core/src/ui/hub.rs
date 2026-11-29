//! Community Hub client powered by native Windows WinHTTP (zero external HTTP/TLS crates).
//!
//! Connects to `https://github.com/fobakic/OpenAnima-Hub` to browse and install:
//! - Overlays: PNG, JPG/JPEG, GIF, APNG -> saved into `Animations/`
//! - Desktop Pets: `.opanim` -> saved into `Pets/`
//! - Official Modular Packages (e.g. AI Background Removal) -> extracted into `Packages/`

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

use serde::{Deserialize, Serialize};
use windows::core::PCWSTR;
use windows::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
};
use zip::ZipArchive;

use crate::media::decode::decode_first_frame_bytes;

use super::{default_pets_dir, upload_thumb_texture, PreviewState};

pub const HUB_INDEX_URL: &str =
    "https://raw.githubusercontent.com/fobakic/OpenAnima-Hub/main/index.json";
pub const HUB_REPO_URL: &str = "https://github.com/fobakic/OpenAnima-Hub";
pub const HUB_PUBLISH_URL: &str =
    "https://github.com/fobakic/OpenAnima-Hub/issues/new/choose";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HubCategory {
    #[default]
    Png,
    Jpg,
    Gif,
    Apng,
    Pets,
    Packages,
}

impl HubCategory {
    pub const FILTERS: [Option<HubCategory>; 7] = [
        None,
        Some(HubCategory::Png),
        Some(HubCategory::Jpg),
        Some(HubCategory::Gif),
        Some(HubCategory::Apng),
        Some(HubCategory::Pets),
        Some(HubCategory::Packages),
    ];

    pub fn label(opt: Option<HubCategory>, is_ru: bool) -> &'static str {
        match (opt, is_ru) {
            (None, true) => "Все",
            (None, false) => "All",
            (Some(HubCategory::Png), _) => "PNG",
            (Some(HubCategory::Jpg), _) => "JPG",
            (Some(HubCategory::Gif), _) => "GIF",
            (Some(HubCategory::Apng), _) => "APNG",
            (Some(HubCategory::Pets), true) => "Питомцы",
            (Some(HubCategory::Pets), false) => "Pets",
            (Some(HubCategory::Packages), true) => "Пакеты (Модули)",
            (Some(HubCategory::Packages), false) => "Packages",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            HubCategory::Png => "PNG",
            HubCategory::Jpg => "JPG",
            HubCategory::Gif => "GIF",
            HubCategory::Apng => "APNG",
            HubCategory::Pets => "PET .OPANIM",
            HubCategory::Packages => "PACKAGE",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    pub category: HubCategory,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub file_name: String,
    pub file_url: String,
    #[serde(default)]
    pub preview_url: Option<String>,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub has_unique: bool,
    #[serde(default)]
    pub official_only: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct HubCatalog {
    pub version: u32,
    pub updated_at: String,
    pub items: Vec<HubEntry>,
}

pub struct HubUiItem {
    pub entry: HubEntry,
    pub preview: PreviewState,
    pub preview_requested: bool,
}

pub enum HubInstallOutcome {
    Animation(PathBuf),
    Pet(PathBuf),
    Package { id: String, dir: PathBuf },
}

enum HubWorkerMsg {
    CatalogOk(HubCatalog),
    CatalogErr(String),
    PreviewReady { id: String, ext: String, bytes: Vec<u8> },
    PreviewFailed { id: String },
    InstallOk { id: String, outcome: HubInstallOutcome },
    InstallErr { id: String, err: String },
}

pub fn default_animations_dir() -> PathBuf {
    let local = PathBuf::from("Animations");
    if local.is_dir() {
        return local;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("Animations");
        }
    }
    local
}

pub fn default_packages_dir() -> PathBuf {
    let local = PathBuf::from("Packages");
    if local.is_dir() {
        return local;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("Packages");
        }
    }
    local
}

pub fn is_package_installed(id: &str) -> bool {
    let pkg_dir = default_packages_dir().join(sanitize_single_name(id));
    pkg_dir.join("package.json").is_file() || pkg_dir.join(".installed").is_file()
}

fn sanitize_single_name(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' })
        .collect();
    let trimmed = clean.trim_matches('.');
    if trimmed.is_empty() {
        "item".into()
    } else {
        trimmed.to_string()
    }
}

pub fn is_hub_entry_installed(entry: &HubEntry) -> Option<PathBuf> {
    let file_name = Path::new(&entry.file_name)
        .file_name()
        .and_then(|n| n.to_str())
        .map(sanitize_single_name)
        .unwrap_or_else(|| sanitize_single_name(&entry.id));

    match entry.category {
        HubCategory::Pets => {
            let p = default_pets_dir().join(&file_name);
            if p.is_file() { Some(p) } else { None }
        }
        HubCategory::Packages => {
            let dir = default_packages_dir().join(sanitize_single_name(&entry.id));
            if is_package_installed(&entry.id) { Some(dir) } else { None }
        }
        _ => {
            let p = default_animations_dir().join(&file_name);
            if p.is_file() { Some(p) } else { None }
        }
    }
}

/// Performs a native WinHTTP GET request (system TLS + system proxy, zero external crates).
pub fn http_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let (is_https, rest) = if let Some(s) = url.strip_prefix("https://") {
        (true, s)
    } else if let Some(s) = url.strip_prefix("http://") {
        (false, s)
    } else {
        return Err("URL must start with https:// or http://".into());
    };

    let (host_port, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().unwrap_or(if is_https { 443 } else { 80 })),
        None => (host_port, if is_https { 443 } else { 80 }),
    };

    let ua_w: Vec<u16> = "OpenAnima/0.2\0".encode_utf16().collect();
    let host_w: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
    let path_w: Vec<u16> = path_part.encode_utf16().chain(std::iter::once(0)).collect();
    let method_w: Vec<u16> = "GET\0".encode_utf16().collect();
    let headers_w: Vec<u16> = "Cache-Control: no-cache\r\n\0".encode_utf16().collect();

    struct HandleGuard(*mut core::ffi::c_void);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let h_session = WinHttpOpen(
            PCWSTR(ua_w.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        );
        if h_session.is_null() {
            return Err("WinHttpOpen failed".into());
        }
        let _g_sess = HandleGuard(h_session);

        let h_connect = WinHttpConnect(h_session, PCWSTR(host_w.as_ptr()), port, 0);
        if h_connect.is_null() {
            return Err(format!("WinHttpConnect failed for {host}"));
        }
        let _g_conn = HandleGuard(h_connect);

        let flags = if is_https { WINHTTP_FLAG_SECURE } else { Default::default() };
        let h_request = WinHttpOpenRequest(
            h_connect,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            None,
            None,
            std::ptr::null(),
            flags,
        );
        if h_request.is_null() {
            return Err("WinHttpOpenRequest failed".into());
        }
        let _g_req = HandleGuard(h_request);

        let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        let _ = WinHttpSetOption(
            Some(h_request),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&policy.to_ne_bytes()),
        );
        let _ = WinHttpAddRequestHeaders(h_request, &headers_w[..headers_w.len() - 1], WINHTTP_ADDREQ_FLAG_ADD);

        WinHttpSendRequest(h_request, None, None, 0, 0, 0)
            .map_err(|e| format!("HTTP send failed: {e}"))?;
        WinHttpReceiveResponse(h_request, std::ptr::null_mut())
            .map_err(|e| format!("HTTP response failed: {e}"))?;

        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            h_request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            None,
            Some(&mut status as *mut u32 as *mut core::ffi::c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .is_ok()
            && status >= 400
        {
            return Err(format!("HTTP {status} for {url}"));
        }

        let mut out = Vec::new();
        let mut buf = [0u8; 32 * 1024];
        loop {
            let mut avail: u32 = 0;
            if WinHttpQueryDataAvailable(h_request, &mut avail).is_err() || avail == 0 {
                break;
            }
            let to_read = (avail as usize).min(buf.len());
            let mut read: u32 = 0;
            WinHttpReadData(
                h_request,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                to_read as u32,
                &mut read,
            )
            .map_err(|e| format!("HTTP read failed: {e}"))?;
            if read == 0 {
                break;
            }
            if out.len() + (read as usize) > max_bytes {
                return Err(format!("Download exceeds limit ({max_bytes} bytes)"));
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        Ok(out)
    }
}

/// Safely extracts a ZIP package archive into `dest_dir`, blocking path traversal (`..`).
pub fn extract_package_zip(bytes: &[u8], dest_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir {}: {e}", dest_dir.display()))?;
    let mut archive = ZipArchive::new(Cursor::new(bytes))
        .map_err(|e| format!("invalid package zip: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("zip entry: {e}"))?;
        let Some(rel_path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            return Err("package contains unsafe path traversal".into());
        };
        let target = dest_dir.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&target).map_err(|e| format!("mkdir: {e}"))?;
        } else {
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut buf = Vec::with_capacity(entry.size() as usize);
            entry.read_to_end(&mut buf).map_err(|e| format!("read zip file: {e}"))?;
            fs::write(&target, &buf).map_err(|e| format!("write {}: {e}", target.display()))?;
        }
    }
    let _ = fs::write(dest_dir.join(".installed"), b"ok");
    Ok(())
}

pub struct HubState {
    pub items: Vec<HubUiItem>,
    pub filter_category: Option<HubCategory>,
    pub search_query: String,
    pub is_loading: bool,
    pub loaded_once: bool,
    pub error: Option<String>,
    pub status_msg: String,
    pub downloading: HashSet<String>,
    pub installed_cache: HashMap<String, PathBuf>,
    tx: mpsc::Sender<HubWorkerMsg>,
    rx: Receiver<HubWorkerMsg>,
}

impl Default for HubState {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            items: Vec::new(),
            filter_category: None,
            search_query: String::new(),
            is_loading: false,
            loaded_once: false,
            error: None,
            status_msg: String::new(),
            downloading: HashSet::new(),
            installed_cache: HashMap::new(),
            tx,
            rx,
        }
    }
}

impl HubState {
    pub fn purge_previews(&mut self) {
        for item in &mut self.items {
            if matches!(item.preview, PreviewState::Ready(_)) {
                item.preview = PreviewState::None;
                item.preview_requested = false;
            }
        }
    }

    pub fn refresh_installed_flags(&mut self) {
        self.installed_cache.clear();
        for item in &self.items {
            if let Some(path) = is_hub_entry_installed(&item.entry) {
                self.installed_cache.insert(item.entry.id.clone(), path);
            }
        }
    }

    pub fn refresh_catalog(&mut self) {
        if self.is_loading {
            return;
        }
        self.is_loading = true;
        self.loaded_once = true;
        self.error = None;
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("hub-index".into())
            .spawn(move || {
                match http_get_bytes(HUB_INDEX_URL, 4 * 1024 * 1024)
                    .and_then(|bytes| serde_json::from_slice::<HubCatalog>(&bytes).map_err(|e| format!("parse index.json: {e}")))
                {
                    Ok(cat) => {
                        let _ = tx.send(HubWorkerMsg::CatalogOk(cat));
                    }
                    Err(e) => {
                        let _ = tx.send(HubWorkerMsg::CatalogErr(e));
                    }
                }
                super::wake_ui();
            })
            .ok();
    }

    pub fn request_preview(&mut self, idx: usize) {
        let Some(item) = self.items.get_mut(idx) else {
            return;
        };
        if item.preview_requested || !matches!(item.preview, PreviewState::None) {
            return;
        }
        let Some(url) = item.entry.preview_url.clone() else {
            item.preview = PreviewState::Failed;
            return;
        };
        item.preview_requested = true;
        let id = item.entry.id.clone();
        let ext = Path::new(&url)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png")
            .to_string();
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("hub-thumb".into())
            .spawn(move || {
                match http_get_bytes(&url, 3 * 1024 * 1024) {
                    Ok(bytes) => {
                        let _ = tx.send(HubWorkerMsg::PreviewReady { id, ext, bytes });
                    }
                    Err(_) => {
                        let _ = tx.send(HubWorkerMsg::PreviewFailed { id });
                    }
                }
                super::wake_ui();
            })
            .ok();
    }

    pub fn install_entry(&mut self, entry: HubEntry) {
        if self.downloading.contains(&entry.id) {
            return;
        }
        self.downloading.insert(entry.id.clone());
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("hub-dl".into())
            .spawn(move || {
                let res = (|| -> Result<HubInstallOutcome, String> {
                    // Allow up to 120 MB for packages/video pets, 25 MB for community assets
                    let cap = if entry.category == HubCategory::Packages {
                        150 * 1024 * 1024
                    } else {
                        30 * 1024 * 1024
                    };
                    let bytes = http_get_bytes(&entry.file_url, cap)?;
                    let safe_name = Path::new(&entry.file_name)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(sanitize_single_name)
                        .unwrap_or_else(|| sanitize_single_name(&entry.id));

                    match entry.category {
                        HubCategory::Pets => {
                            let dir = default_pets_dir();
                            fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
                            let dest = dir.join(&safe_name);
                            fs::write(&dest, &bytes).map_err(|e| format!("write {}: {e}", dest.display()))?;
                            Ok(HubInstallOutcome::Pet(dest))
                        }
                        HubCategory::Packages => {
                            let pkg_dir = default_packages_dir().join(sanitize_single_name(&entry.id));
                            if safe_name.to_ascii_lowercase().ends_with(".zip") {
                                extract_package_zip(&bytes, &pkg_dir)?;
                            } else {
                                fs::create_dir_all(&pkg_dir).map_err(|e| format!("mkdir: {e}"))?;
                                fs::write(pkg_dir.join(&safe_name), &bytes)
                                    .map_err(|e| format!("write package: {e}"))?;
                                let _ = fs::write(pkg_dir.join(".installed"), b"ok");
                            }
                            Ok(HubInstallOutcome::Package { id: entry.id.clone(), dir: pkg_dir })
                        }
                        _ => {
                            let dir = default_animations_dir();
                            fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
                            let dest = dir.join(&safe_name);
                            fs::write(&dest, &bytes).map_err(|e| format!("write {}: {e}", dest.display()))?;
                            Ok(HubInstallOutcome::Animation(dest))
                        }
                    }
                })();

                match res {
                    Ok(outcome) => {
                        let _ = tx.send(HubWorkerMsg::InstallOk { id: entry.id, outcome });
                    }
                    Err(err) => {
                        let _ = tx.send(HubWorkerMsg::InstallErr { id: entry.id, err });
                    }
                }
                super::wake_ui();
            })
            .ok();
    }

    /// Drains completed HTTP responses and returns newly installed local assets (`(animations, pets)`).
    pub fn poll(&mut self, ctx: &egui::Context, is_ru: bool) -> (bool, Vec<PathBuf>, Vec<PathBuf>) {
        let mut changed = false;
        let mut new_anims = Vec::new();
        let mut new_pets = Vec::new();

        while let Ok(msg) = self.rx.try_recv() {
            changed = true;
            match msg {
                HubWorkerMsg::CatalogOk(cat) => {
                    self.is_loading = false;
                    self.error = None;
                    self.items = cat
                        .items
                        .into_iter()
                        .map(|entry| HubUiItem {
                            entry,
                            preview: PreviewState::None,
                            preview_requested: false,
                        })
                        .collect();
                    self.refresh_installed_flags();
                }
                HubWorkerMsg::CatalogErr(err) => {
                    self.is_loading = false;
                    self.error = Some(err);
                }
                HubWorkerMsg::PreviewReady { id, ext, bytes } => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.entry.id == id) {
                        if let Ok(frame) = decode_first_frame_bytes(&ext, &bytes) {
                            let key = PathBuf::from(format!("hub_{id}"));
                            if let Some(handle) = upload_thumb_texture(ctx, &key, frame, "hub") {
                                item.preview = PreviewState::Ready(handle);
                            } else {
                                item.preview = PreviewState::Failed;
                            }
                        } else {
                            item.preview = PreviewState::Failed;
                        }
                    }
                }
                HubWorkerMsg::PreviewFailed { id } => {
                    if let Some(item) = self.items.iter_mut().find(|i| i.entry.id == id) {
                        item.preview = PreviewState::Failed;
                    }
                }
                HubWorkerMsg::InstallOk { id, outcome } => {
                    self.downloading.remove(&id);
                    match outcome {
                        HubInstallOutcome::Animation(p) => {
                            self.installed_cache.insert(id, p.clone());
                            self.status_msg = if is_ru {
                                format!("Установлено в Оверлеи: {}", p.file_name().unwrap_or_default().to_string_lossy())
                            } else {
                                format!("Installed to Overlays: {}", p.file_name().unwrap_or_default().to_string_lossy())
                            };
                            new_anims.push(p);
                        }
                        HubInstallOutcome::Pet(p) => {
                            self.installed_cache.insert(id, p.clone());
                            self.status_msg = if is_ru {
                                format!("Питомец установлен: {}", p.file_name().unwrap_or_default().to_string_lossy())
                            } else {
                                format!("Pet installed: {}", p.file_name().unwrap_or_default().to_string_lossy())
                            };
                            new_pets.push(p);
                        }
                        HubInstallOutcome::Package { id: pid, dir } => {
                            self.installed_cache.insert(id, dir);
                            self.status_msg = if is_ru {
                                format!("Пакет '{pid}' установлен в Packages/{pid}")
                            } else {
                                format!("Package '{pid}' installed in Packages/{pid}")
                            };
                        }
                    }
                }
                HubWorkerMsg::InstallErr { id, err } => {
                    self.downloading.remove(&id);
                    self.status_msg = format!("Error ({id}): {err}");
                }
            }
        }
        (changed, new_anims, new_pets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hub_index_with_all_categories_and_blocks_zip_traversal() {
        let json = r#"{
            "version": 1,
            "updated_at": "2026-11-28",
            "items": [
                {
                    "id": "test_pet_unique",
                    "name": "Test Pet (Unique FX)",
                    "author": "fobakic",
                    "category": "pets",
                    "version": "1.0.0",
                    "file_name": "test_pet_unique.opanim",
                    "file_url": "https://raw.githubusercontent.com/fobakic/OpenAnima-Hub/main/packs/pets/test_pet_unique.opanim",
                    "has_unique": true
                },
                {
                    "id": "ai-bg-remover",
                    "name": "AI Background Removal Module",
                    "author": "fobakic",
                    "category": "packages",
                    "version": "0.2.0",
                    "file_name": "ai-bg-remover.zip",
                    "file_url": "https://raw.githubusercontent.com/fobakic/OpenAnima-Hub/main/packs/packages/ai-bg-remover.zip",
                    "official_only": true
                }
            ]
        }"#;
        let cat: HubCatalog = serde_json::from_str(json).unwrap();
        assert_eq!(cat.items.len(), 2);
        assert_eq!(cat.items[0].category, HubCategory::Pets);
        assert_eq!(cat.items[1].category, HubCategory::Packages);
        assert!(cat.items[1].official_only);

        // Verify safe ZIP extraction rejects traversal paths
        let mut bad_zip = Vec::new();
        {
            let mut w = zip::ZipWriter::new(Cursor::new(&mut bad_zip));
            let opts = zip::write::SimpleFileOptions::default();
            w.start_file("../escape.txt", opts).unwrap();
            std::io::Write::write_all(&mut w, b"bad").unwrap();
            w.finish().unwrap();
        }
        let tmp = std::env::temp_dir().join(format!("openanima_hub_zip_test_{}", std::process::id()));
        let res = extract_package_zip(&bad_zip, &tmp);
        assert!(res.is_err());
        let _ = fs::remove_dir_all(&tmp);
    }
}
