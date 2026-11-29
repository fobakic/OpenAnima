//! Community Hub submission packager (`PNG | JPG | GIF | APNG | Pets .opanim`).

use std::fs;
use std::path::{Path, PathBuf};

use egui::{pos2, vec2, Color32, Rect};

use super::hub::HUB_PUBLISH_URL;
use super::icons::{ICON_CHECK, ICON_CLOSE, ICON_EXTERNAL_LINK, ICON_FOLDER, ICON_SPARKLE};
use super::theme::{draw_pixel_bevel, snap_rect, PixelPalette};
use super::widgets::{pixel_badge, pixel_button};
use super::{reveal_in_explorer, PixelApp};

const MAX_COMMUNITY_BYTES: u64 = 25 * 1024 * 1024;

pub struct HubPublishModalState {
    pub is_open: bool,
    pub source_path: String,
    pub item_id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub status: String,
    pub is_error: bool,
    pub prepared_dir: Option<PathBuf>,
    pub detected_category: Option<&'static str>,
}

impl Default for HubPublishModalState {
    fn default() -> Self {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "author".into());
        Self {
            is_open: false,
            source_path: String::new(),
            item_id: String::new(),
            name: String::new(),
            author: user,
            version: "1.0.0".into(),
            description: String::new(),
            status: String::new(),
            is_error: false,
            prepared_dir: None,
            detected_category: None,
        }
    }
}

fn sanitize_id(raw: &str) -> String {
    let mut out: String = raw
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    while out.contains("__") {
        out = out.replace("__", "_");
    }
    let trimmed = out.trim_matches(|c| c == '_' || c == '-').to_string();
    if trimmed.is_empty() {
        "my_pack".into()
    } else {
        trimmed
    }
}

fn detect_category_for_path(path: &Path) -> Option<(&'static str, &'static str)> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    match ext.as_str() {
        "png" => {
            // Distinguish APNG vs static PNG via acTL frame count if readable
            let is_anim = crate::media::decode_file(path)
                .map(|fs| fs.frames.len() > 1)
                .unwrap_or(false);
            if is_anim {
                Some(("apng", "apng"))
            } else {
                Some(("png", "png"))
            }
        }
        "apng" => Some(("apng", "apng")),
        "jpg" | "jpeg" => Some(("jpg", "jpg")),
        "gif" => Some(("gif", "gif")),
        "opanim" => Some(("pets", "opanim")),
        _ => None,
    }
}

fn hub_submit_root() -> PathBuf {
    if let Ok(appdata) = std::env::var("APPDATA") {
        return PathBuf::from(appdata).join("OpenAnima").join("HubSubmit");
    }
    PathBuf::from("HubSubmit")
}

impl HubPublishModalState {
    pub fn set_source(&mut self, path: &Path) {
        self.source_path = path.to_string_lossy().to_string();
        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("my_pack");
        self.item_id = sanitize_id(stem);
        self.name = stem.replace(['_', '-'], " ");
        self.detected_category = detect_category_for_path(path).map(|(c, _)| c);
        self.prepared_dir = None;
        self.status.clear();
        self.is_error = false;
    }

    pub fn build_bundle(&mut self, is_ru: bool) {
        let src = PathBuf::from(self.source_path.trim());
        if !src.is_file() {
            self.is_error = true;
            self.status = if is_ru {
                "Выберите существующий файл (PNG / JPG / GIF / APNG / .opanim).".into()
            } else {
                "Choose an existing PNG / JPG / GIF / APNG / .opanim file.".into()
            };
            return;
        }
        let Some((category, norm_ext)) = detect_category_for_path(&src) else {
            self.is_error = true;
            self.status = if is_ru {
                "Допустимы только PNG, JPG, GIF, APNG или Питомцы (.opanim). Пакеты (Packages/.zip) публикует только владелец.".into()
            } else {
                "Only PNG, JPG, GIF, APNG or Pets (.opanim) are allowed for community upload.".into()
            };
            return;
        };
        if let Ok(meta) = fs::metadata(&src) {
            if meta.len() > MAX_COMMUNITY_BYTES {
                self.is_error = true;
                self.status = if is_ru {
                    "Файл больше 25 МБ (ограничение Хаба).".into()
                } else {
                    "File exceeds the 25 MB Hub upload limit.".into()
                };
                return;
            }
        }

        let clean_id = sanitize_id(&self.item_id);
        let title = if self.name.trim().is_empty() {
            clean_id.clone()
        } else {
            self.name.trim().to_string()
        };
        let author = if self.author.trim().is_empty() {
            "Community".into()
        } else {
            self.author.trim().to_string()
        };
        let version = if self.version.trim().is_empty() {
            "1.0.0".into()
        } else {
            self.version.trim().to_string()
        };

        let out_dir = hub_submit_root().join("packs").join(category);
        if let Err(e) = fs::create_dir_all(&out_dir) {
            self.is_error = true;
            self.status = format!("Failed to create folder: {e}");
            return;
        }

        let media_dst = out_dir.join(format!("{clean_id}.{norm_ext}"));
        if let Err(e) = fs::copy(&src, &media_dst) {
            self.is_error = true;
            self.status = format!("Copy failed: {e}");
            return;
        }

        let meta_dst = out_dir.join(format!("{clean_id}.meta.json"));
        let meta_json = serde_json::json!({
            "id": clean_id,
            "name": title,
            "author": author,
            "version": version,
            "description": self.description.trim(),
        });
        if let Err(e) = fs::write(&meta_dst, serde_json::to_string_pretty(&meta_json).unwrap_or_default()) {
            self.is_error = true;
            self.status = format!("Meta write failed: {e}");
            return;
        }

        // Extract idle preview image for .opanim pet packs if available
        if category == "pets" {
            let preview_dir = out_dir.join("previews");
            let _ = fs::create_dir_all(&preview_dir);
            if let Ok(file) = fs::File::open(&src) {
                if let Ok(mut zip) = zip::ZipArchive::new(file) {
                    for candidate in ["anims/idle.png", "anims/idle.apng", "anims/idle.gif"] {
                        if let Ok(mut zf) = zip.by_name(candidate) {
                            let mut buf = Vec::new();
                            if std::io::Read::read_to_end(&mut zf, &mut buf).is_ok() {
                                let ext_p = Path::new(candidate).extension().and_then(|e| e.to_str()).unwrap_or("png");
                                let _ = fs::write(preview_dir.join(format!("{clean_id}.{ext_p}")), &buf);
                                break;
                            }
                        }
                    }
                }
            }
        }

        self.detected_category = Some(category);
        self.prepared_dir = Some(out_dir.clone());
        self.is_error = false;
        self.status = if is_ru {
            format!("Готово! Залейте файлы из packs/{category}/ в форк/PR на GitHub.")
        } else {
            format!("Bundle ready! Upload files from packs/{category}/ via GitHub PR.")
        };
    }
}

pub fn render_hub_publish_modal(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let screen = ui.ctx().viewport_rect();
    let _ = ui.allocate_rect(screen, egui::Sense::click());
    let painter = ui.painter();
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(190));

    let modal_w = (screen.width() - 28.0).clamp(430.0, 580.0);
    let modal_h = (screen.height() - 28.0).clamp(360.0, 445.0);
    let modal_rect = snap_rect(Rect::from_center_size(screen.center(), vec2(modal_w, modal_h)));
    painter.rect_filled(modal_rect, 0.0, palette.bg_surface);
    draw_pixel_bevel(&painter, modal_rect, palette.bevel_highlight, palette.bevel_shadow, false);

    let is_ru = app.language == "ru";
    let mut close_modal = false;

    let mut library_choices: Vec<(PathBuf, String)> = Vec::new();
    for a in &app.animations {
        library_choices.push((a.file_path.clone(), format!("[Overlay] {}", a.name)));
    }
    for p in &app.pets {
        library_choices.push((p.file_path.clone(), format!("[Pet] {}", p.name)));
    }

    ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect.shrink(14.0)), |ui| {
        ui.horizontal(|ui| {
            ICON_SPARKLE.draw(ui.painter(), pos2(ui.cursor().min.x, ui.cursor().min.y + 2.0), palette.accent, 1.0);
            ui.add_space(20.0);
            let title = if is_ru {
                "Подготовка публикации в OpenAnima-Hub"
            } else {
                "Prepare Pack for OpenAnima-Hub"
            };
            ui.label(egui::RichText::new(title).color(palette.text_primary).size(14.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pixel_button(ui, palette, Some(&ICON_CLOSE), None, vec2(22.0, 22.0)).clicked() {
                    close_modal = true;
                }
            });
        });

        ui.add_space(6.0);
        let note = if is_ru {
            "Сообщество может публиковать PNG, JPG, GIF, APNG и Питомцев (.opanim) до 25 МБ. Мастер подготовит файл и .meta.json для PR."
        } else {
            "Community uploads support PNG, JPG, GIF, APNG & Pets (.opanim) up to 25 MB. Generates file + .meta.json for PR."
        };
        ui.label(egui::RichText::new(note).color(palette.text_secondary).size(10.5));
        ui.add_space(8.0);

        // Quick pick from library + Browse file
        ui.horizontal(|ui| {
            let pick_lbl = if is_ru { "Из библиотеки:" } else { "From library:" };
            ui.label(egui::RichText::new(pick_lbl).color(palette.text_secondary).size(11.0));
            egui::ComboBox::from_id_salt("hub_pub_lib_pick")
                .width(235.0)
                .selected_text(if is_ru { "Выбрать оверлей/питомца..." } else { "Pick overlay/pet..." })
                .show_ui(ui, |ui| {
                    for (path, label) in &library_choices {
                        if ui.selectable_label(false, label).clicked() {
                            app.hub_publish.set_source(path);
                        }
                    }
                });
            ui.add_space(6.0);
            let browse = if is_ru { "Обзор файла..." } else { "Browse..." };
            if pixel_button(ui, palette, Some(&ICON_FOLDER), Some(browse), vec2(120.0, 24.0)).clicked() {
                app.open_dialog(super::DialogKind::HubPublishFile, || {
                    rfd::FileDialog::new()
                        .add_filter("OpenAnima Packs", &["png", "jpg", "jpeg", "gif", "apng", "opanim"])
                        .pick_file()
                });
            }
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let file_lbl = if is_ru { "Файл:" } else { "File:" };
            ui.label(egui::RichText::new(file_lbl).color(palette.text_secondary).size(11.0));
            ui.add(egui::TextEdit::singleline(&mut app.hub_publish.source_path).desired_width(370.0));
            if let Some(cat) = app.hub_publish.detected_category {
                pixel_badge(ui, palette, &cat.to_ascii_uppercase(), palette.accent);
            }
        });

        ui.add_space(6.0);
        egui::Grid::new("hub_pub_fields")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                ui.label(egui::RichText::new("ID (slug):").color(palette.text_secondary).size(11.0));
                ui.add(egui::TextEdit::singleline(&mut app.hub_publish.item_id).desired_width(360.0));
                ui.end_row();

                ui.label(egui::RichText::new(if is_ru { "Название:" } else { "Title:" }).color(palette.text_secondary).size(11.0));
                ui.add(egui::TextEdit::singleline(&mut app.hub_publish.name).desired_width(360.0));
                ui.end_row();

                ui.label(egui::RichText::new(if is_ru { "Автор:" } else { "Author:" }).color(palette.text_secondary).size(11.0));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut app.hub_publish.author).desired_width(210.0));
                    ui.label(egui::RichText::new("v:").color(palette.text_secondary).size(11.0));
                    ui.add(egui::TextEdit::singleline(&mut app.hub_publish.version).desired_width(110.0));
                });
                ui.end_row();

                ui.label(egui::RichText::new(if is_ru { "Описание:" } else { "Description:" }).color(palette.text_secondary).size(11.0));
                ui.add(egui::TextEdit::singleline(&mut app.hub_publish.description).desired_width(360.0));
                ui.end_row();
            });

        ui.add_space(10.0);

        if !app.hub_publish.status.is_empty() {
            let col = if app.hub_publish.is_error {
                palette.danger
            } else {
                palette.led_active
            };
            ui.label(egui::RichText::new(&app.hub_publish.status).color(col).size(11.0));
            ui.add_space(6.0);
        }

        ui.horizontal(|ui| {
            let build_lbl = if is_ru { "Собрать пакет для PR" } else { "Build PR Bundle" };
            if pixel_button(ui, palette, Some(&ICON_CHECK), Some(build_lbl), vec2(175.0, 26.0)).clicked() {
                app.hub_publish.build_bundle(is_ru);
            }

            if let Some(ref dir) = app.hub_publish.prepared_dir {
                ui.add_space(8.0);
                let open_lbl = if is_ru { "Открыть папку" } else { "Open Folder" };
                if pixel_button(ui, palette, Some(&ICON_FOLDER), Some(open_lbl), vec2(126.0, 26.0)).clicked() {
                    reveal_in_explorer(dir);
                }
            }

            ui.add_space(8.0);
            let gh_lbl = if is_ru { "Открыть GitHub (PR)" } else { "Open GitHub (PR)" };
            if pixel_button(ui, palette, Some(&ICON_EXTERNAL_LINK), Some(gh_lbl), vec2(155.0, 26.0)).clicked() {
                let _ = std::process::Command::new("explorer")
                    .arg(HUB_PUBLISH_URL)
                    .spawn();
            }
        });
    });

    if close_modal {
        app.hub_publish.is_open = false;
    }
}
