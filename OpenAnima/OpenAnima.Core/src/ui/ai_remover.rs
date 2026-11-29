//! Real external AI Background Removal (`rembg` / ONNX) runner and UI modal.
//!
//! Keeps `openanima-core.exe` under ~7 MB by running ONNX inference inside the optional
//! `Packages/ai-bg-remover/` module downloaded on demand from `OpenAnima-Hub`.

use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crossbeam_channel::Receiver;
use egui::{pos2, vec2, Color32, Rect};

use super::hub::{default_packages_dir, is_package_installed, HubCategory};
use super::icons::{ICON_CLOSE, ICON_FOLDER, ICON_SPARKLE, ICON_VIDEO};
use super::theme::{draw_pixel_bevel, snap_rect, PixelPalette};
use super::widgets::{pixel_badge, pixel_button, pixel_checkbox};
use super::{reveal_in_explorer, PixelApp, UiTab};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const AI_PKG_ID: &str = "ai-bg-remover";

pub enum AiWorkerMsg {
    Progress(f32, String),
    SetupDone,
    CutoutDone(PathBuf),
    Error(String),
}

#[derive(Default)]
pub struct AiRemoverModalState {
    pub is_open: bool,
    pub source_path: String,
    pub output_path: String,
    pub output_path_manual: bool,
    pub model_idx: usize,
    pub alpha_matting: bool,
    pub is_busy: bool,
    pub progress: f32,
    pub status: String,
    pub is_error: bool,
    pub rx: Option<Receiver<AiWorkerMsg>>,
}

const MODELS: [(&str, &str, &str); 3] = [
    ("isnet-anime", "Anime / Characters (isnet-anime)", "Персонажи / Аниме (isnet-anime)"),
    ("u2net", "General Objects (u2net)", "Универсальная (u2net)"),
    ("u2netp", "Fast / Light (u2netp)", "Быстрая / лёгкая (u2netp)"),
];

pub fn ai_model_count() -> usize {
    MODELS.len()
}

pub fn ai_model_name(idx: usize) -> &'static str {
    MODELS[idx.min(MODELS.len() - 1)].0
}

pub fn ai_model_label(idx: usize, is_ru: bool) -> &'static str {
    let row = MODELS[idx.min(MODELS.len() - 1)];
    if is_ru { row.2 } else { row.1 }
}

/// Runs `Packages/ai-bg-remover/.venv/Scripts/python.exe ai_cutout.py` synchronously with progress callbacks.
/// Uses an intermediate `.png` output when target has `.apng` extension so Pillow always recognizes APNG encoding.
pub fn run_ai_cutout_blocking<F>(
    src: &Path,
    dst: &Path,
    model_name: &str,
    alpha_matting: bool,
    cancel_flag: Option<&std::sync::atomic::AtomicBool>,
    mut progress_cb: F,
) -> Result<(), String>
where
    F: FnMut(f32, &str),
{
    let dir = ai_pkg_dir();
    let py = dir.join(".venv").join("Scripts").join("python.exe");
    let script = dir.join("ai_cutout.py");
    if !py.is_file() || !script.is_file() {
        return Err("AI runtime not installed (install ai-bg-remover + runtime first).".into());
    }
    let abs_src = abs_path(src);
    let abs_dst = abs_path(dst);
    if !abs_src.is_file() {
        return Err("Source file does not exist.".into());
    }

    let is_apng_ext = abs_dst
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("apng"));
    let script_dst = if is_apng_ext {
        abs_dst.with_extension("ai_tmp_out.png")
    } else {
        abs_dst.clone()
    };

    let mut cmd = Command::new(&py);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .current_dir(&dir)
        .arg(&script)
        .arg(&abs_src)
        .arg(&script_dst)
        .arg("--model")
        .arg(model_name);
    if alpha_matting {
        cmd.arg("--alpha-matting");
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().map_err(|e| format!("Spawn python failed: {e}"))?;

    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if cancel_flag.is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed)) {
                let _ = child.kill();
                let _ = child.wait();
                if is_apng_ext {
                    let _ = std::fs::remove_file(&script_dst);
                }
                return Err("Cancelled by user".into());
            }
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("PROGRESS ") {
                let mut parts = rest.splitn(2, ' ');
                let pct = parts
                    .next()
                    .and_then(|s| s.parse::<f32>().ok())
                    .unwrap_or(10.0);
                let detail = parts.next().unwrap_or(trimmed);
                progress_cb(pct, detail);
            }
        }
    }

    let stderr_msg = child
        .stderr
        .take()
        .map(|s| std::io::read_to_string(s).unwrap_or_default())
        .unwrap_or_default();

    let status = child.wait().map_err(|e| format!("AI wait failed: {e}"))?;
    if !status.success() || !script_dst.is_file() {
        if is_apng_ext {
            let _ = std::fs::remove_file(&script_dst);
        }
        let msg = if stderr_msg.trim().is_empty() {
            format!("AI exited with {status}")
        } else {
            stderr_msg.lines().last().unwrap_or("AI inference failed").to_string()
        };
        return Err(msg);
    }

    if is_apng_ext {
        if abs_dst.exists() {
            let _ = std::fs::remove_file(&abs_dst);
        }
        std::fs::rename(&script_dst, &abs_dst)
            .map_err(|e| format!("Failed to finalize APNG output: {e}"))?;
    }

    Ok(())
}

fn abs_path(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(p)
    } else {
        p.to_path_buf()
    }
}

pub fn ai_pkg_dir() -> PathBuf {
    abs_path(&default_packages_dir().join(AI_PKG_ID))
}

pub fn is_ai_env_ready() -> bool {
    let dir = ai_pkg_dir();
    dir.join(".venv").join("Scripts").join("python.exe").is_file()
        && dir.join("ai_cutout.py").is_file()
        && dir.join(".env_ready").is_file()
}

pub fn auto_output_for(src: &Path) -> PathBuf {
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "png".into());
    let out_ext = match ext.as_str() {
        "gif" => "gif",
        "apng" | "webp" => "png",
        _ => "png",
    };
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("cutout");
    let parent = src.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!("{stem}_ai_nobg.{out_ext}"))
}

impl AiRemoverModalState {
    pub fn open_for_file(&mut self, src: &Path) {
        self.is_open = true;
        self.source_path = src.to_string_lossy().to_string();
        self.output_path = auto_output_for(src).to_string_lossy().to_string();
        self.output_path_manual = false;
        self.is_error = false;
        if !self.is_busy {
            self.progress = 0.0;
            self.status.clear();
        }
    }

    pub fn poll(&mut self) -> Option<PathBuf> {
        let mut completed_out = None;
        let mut clear_rx = false;
        if let Some(ref rx) = self.rx {
            loop {
                match rx.try_recv() {
                    Ok(AiWorkerMsg::Progress(pct, msg)) => {
                        self.progress = pct.clamp(0.0, 100.0);
                        self.status = msg;
                        self.is_error = false;
                    }
                    Ok(AiWorkerMsg::SetupDone) => {
                        self.is_busy = false;
                        self.progress = 100.0;
                        self.is_error = false;
                        self.status = "AI environment & ONNX ready!".into();
                        clear_rx = true;
                    }
                    Ok(AiWorkerMsg::CutoutDone(out)) => {
                        self.is_busy = false;
                        self.progress = 100.0;
                        self.is_error = false;
                        self.status = format!(
                            "Saved: {}",
                            out.file_name().unwrap_or_default().to_string_lossy()
                        );
                        completed_out = Some(out);
                        clear_rx = true;
                    }
                    Ok(AiWorkerMsg::Error(err)) => {
                        self.is_busy = false;
                        self.is_error = true;
                        self.status = err;
                        clear_rx = true;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        if self.is_busy {
                            self.is_busy = false;
                        }
                        clear_rx = true;
                        break;
                    }
                }
            }
        }
        if clear_rx {
            self.rx = None;
        }
        completed_out
    }

    pub fn start_setup(&mut self, is_ru: bool) {
        if self.is_busy {
            return;
        }
        let dir = ai_pkg_dir();
        let script = dir.join("setup_ai.ps1");
        if !script.is_file() {
            self.is_error = true;
            self.status = if is_ru {
                "Файл setup_ai.ps1 не найден — переустановите модуль в Хабе.".into()
            } else {
                "setup_ai.ps1 missing — reinstall package in Hub.".into()
            };
            return;
        }
        let script_arg = script
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "setup_ai.ps1".into());

        let (tx, rx) = crossbeam_channel::unbounded();
        self.rx = Some(rx);
        self.is_busy = true;
        self.is_error = false;
        self.progress = 5.0;
        self.status = if is_ru {
            "Загрузка Python / Rembg / ONNX (~180 МБ)..."
        } else {
            "Downloading Python / Rembg / ONNX (~180 MB)..."
        }
        .into();

        std::thread::Builder::new()
            .name("ai-setup".into())
            .spawn(move || {
                let cmd = Command::new("powershell")
                    .creation_flags(CREATE_NO_WINDOW)
                    .current_dir(&dir)
                    .args([
                        "-NoProfile",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                        script_arg.as_str(),
                    ])
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn();

                match cmd {
                    Ok(mut child) => {
                        if let Some(stdout) = child.stdout.take() {
                            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                                let trimmed = line.trim();
                                if let Some(rest) = trimmed.strip_prefix("PROGRESS ") {
                                    let mut parts = rest.splitn(2, ' ');
                                    let pct = parts
                                        .next()
                                        .and_then(|s| s.parse::<f32>().ok())
                                        .unwrap_or(20.0);
                                    let detail = parts.next().unwrap_or(trimmed).to_string();
                                    let _ = tx.send(AiWorkerMsg::Progress(pct, detail));
                                    super::wake_ui();
                                } else if !trimmed.is_empty() {
                                    let _ = tx.send(AiWorkerMsg::Progress(25.0, trimmed.to_string()));
                                    super::wake_ui();
                                }
                            }
                        }
                        let stderr_msg = child
                            .stderr
                            .take()
                            .map(|s| std::io::read_to_string(s).unwrap_or_default())
                            .unwrap_or_default();
                        match child.wait() {
                            Ok(st) if st.success() => {
                                let _ = tx.send(AiWorkerMsg::SetupDone);
                            }
                            Ok(st) => {
                                let msg = if stderr_msg.trim().is_empty() {
                                    format!("Setup exited with {}", st)
                                } else {
                                    stderr_msg.lines().last().unwrap_or("Setup failed").to_string()
                                };
                                let _ = tx.send(AiWorkerMsg::Error(msg));
                            }
                            Err(e) => {
                                let _ = tx.send(AiWorkerMsg::Error(format!("Wait failed: {e}")));
                            }
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(AiWorkerMsg::Error(format!("Launch setup failed: {e}")));
                    }
                }
                super::wake_ui();
            })
            .ok();
    }

    pub fn start_cutout(&mut self, is_ru: bool) {
        if self.is_busy {
            return;
        }
        let dir = ai_pkg_dir();
        let py = dir.join(".venv").join("Scripts").join("python.exe");
        let script = dir.join("ai_cutout.py");
        if !py.is_file() || !script.is_file() {
            self.is_error = true;
            self.status = if is_ru {
                "Сначала нажмите «Установить AI окружение».".into()
            } else {
                "Click «Install AI Runtime» first.".into()
            };
            return;
        }
        let src = abs_path(Path::new(self.source_path.trim()));
        let dst = abs_path(Path::new(self.output_path.trim()));
        if !src.is_file() {
            self.is_error = true;
            self.status = if is_ru {
                "Исходный файл не найден.".into()
            } else {
                "Source file does not exist.".into()
            };
            return;
        }

        let model_name = MODELS[self.model_idx.min(MODELS.len() - 1)].0.to_string();
        let alpha_mat = self.alpha_matting;
        let (tx, rx) = crossbeam_channel::unbounded();
        self.rx = Some(rx);
        self.is_busy = true;
        self.is_error = false;
        self.progress = 3.0;
        self.status = if is_ru {
            format!("Запуск AI ({model_name})...")
        } else {
            format!("Running AI ({model_name})...")
        };

        std::thread::Builder::new()
            .name("ai-cutout".into())
            .spawn(move || {
                match run_ai_cutout_blocking(&src, &dst, &model_name, alpha_mat, None, |pct, detail| {
                    let _ = tx.send(AiWorkerMsg::Progress(pct, detail.to_string()));
                    super::wake_ui();
                }) {
                    Ok(()) => {
                        let _ = tx.send(AiWorkerMsg::CutoutDone(dst));
                    }
                    Err(e) => {
                        let _ = tx.send(AiWorkerMsg::Error(e));
                    }
                }
                super::wake_ui();
            })
            .ok();
    }
}

pub fn render_ai_remover_modal(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    if app.ai_remover.is_busy {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(80));
    }

    let screen = ui.ctx().viewport_rect();
    let _ = ui.allocate_rect(screen, egui::Sense::click());
    ui.painter().rect_filled(screen, 0.0, Color32::from_black_alpha(190));

    let modal_w = (screen.width() - 28.0).clamp(340.0, 560.0);
    let modal_h = (screen.height() - 28.0).clamp(340.0, 440.0);
    let modal_rect = snap_rect(Rect::from_center_size(screen.center(), vec2(modal_w, modal_h)));
    {
        let p = ui.painter();
        p.rect_filled(modal_rect, 0.0, palette.bg_surface);
        draw_pixel_bevel(&p, modal_rect, palette.bevel_highlight, palette.bevel_shadow, false);
    }

    let is_ru = app.language == "ru";
    let pkg_installed = is_package_installed(AI_PKG_ID);
    let env_ready = pkg_installed && is_ai_env_ready();
    let mut close_modal = false;
    let mut go_hub = false;

    ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect.shrink(14.0)), |ui| {
        ui.horizontal(|ui| {
            ICON_SPARKLE.draw(ui.painter(), pos2(ui.cursor().min.x, ui.cursor().min.y + 2.0), palette.accent, 1.0);
            ui.add_space(20.0);
            let title = if is_ru {
                "Удаление фона на базе ИИ (Rembg / ONNX)"
            } else {
                "AI Background Removal (Rembg / ONNX)"
            };
            ui.label(egui::RichText::new(title).color(palette.text_primary).size(14.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pixel_button(ui, palette, Some(&ICON_CLOSE), None, vec2(18.0, 18.0)).clicked() {
                    close_modal = true;
                }
            });
        });

        ui.add_space(6.0);

        // Runtime status card
        ui.horizontal_wrapped(|ui| {
            let status_badge = if !pkg_installed {
                if is_ru { "Модуль не скачан" } else { "Module not downloaded" }
            } else if env_ready {
                if is_ru { "ONNX + Rembg готов" } else { "ONNX + Rembg ready" }
            } else {
                if is_ru { "Нужна докачка движка (~180 МБ)" } else { "Needs runtime setup (~180 MB)" }
            };
            pixel_badge(
                ui,
                palette,
                status_badge,
                if env_ready { palette.accent } else { palette.text_secondary },
            );

            if !pkg_installed {
                if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(if is_ru { "Скачать в Хабе" } else { "Open Hub" }), vec2(130.0, 22.0)).clicked() {
                    go_hub = true;
                }
            } else if !env_ready && !app.ai_remover.is_busy {
                let setup_lbl = if is_ru { "Докачать AI движок и модель" } else { "Install AI Runtime & Model" };
                if pixel_button(ui, palette, Some(&ICON_SPARKLE), Some(setup_lbl), vec2(205.0, 22.0)).clicked() {
                    app.ai_remover.start_setup(is_ru);
                }
            } else if pkg_installed {
                if pixel_button(ui, palette, Some(&ICON_FOLDER), None, vec2(22.0, 22.0)).clicked() {
                    reveal_in_explorer(&ai_pkg_dir());
                }
            }
        });

        ui.add_space(12.0);

        // Source file
        ui.label(egui::RichText::new(if is_ru { "Исходное изображение / анимация:" } else { "Source Image / Animation:" }).color(palette.text_primary).size(12.0).strong());
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let field_w = ui.available_width() - 84.0;
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.ai_remover.source_path)
                    .desired_width(field_w)
                    .hint_text(r"C:\Images\character.png"),
            );
            if resp.changed() && !app.ai_remover.output_path_manual {
                let p = PathBuf::from(app.ai_remover.source_path.trim());
                if !app.ai_remover.source_path.trim().is_empty() {
                    app.ai_remover.output_path = auto_output_for(&p).to_string_lossy().to_string();
                }
            }
            if pixel_button(ui, palette, None, Some(if is_ru { "Обзор..." } else { "Browse..." }), vec2(76.0, 22.0)).clicked() {
                app.open_dialog(super::DialogKind::AiSrc, || {
                    rfd::FileDialog::new()
                        .add_filter("Images & Animations", &["png", "jpg", "jpeg", "webp", "gif", "apng"])
                        .pick_file()
                });
            }
        });

        ui.add_space(10.0);

        // Output file
        ui.label(egui::RichText::new(if is_ru { "Сохранить результат (прозрачный PNG/GIF):" } else { "Output File (Transparent PNG/GIF):" }).color(palette.text_primary).size(12.0).strong());
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let field_w = ui.available_width() - 84.0;
            if ui.add(egui::TextEdit::singleline(&mut app.ai_remover.output_path).desired_width(field_w)).changed() {
                app.ai_remover.output_path_manual = true;
            }
            if pixel_button(ui, palette, None, Some(if is_ru { "Куда..." } else { "Save..." }), vec2(76.0, 22.0)).clicked() {
                app.open_dialog(super::DialogKind::AiOut, || {
                    rfd::FileDialog::new()
                        .add_filter("Transparent PNG / GIF", &["png", "gif"])
                        .save_file()
                });
            }
        });

        ui.add_space(10.0);

        // Model & matting options
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(if is_ru { "Модель:" } else { "Model:" }).size(12.0));
            let cur = MODELS[app.ai_remover.model_idx.min(MODELS.len() - 1)];
            egui::ComboBox::from_id_salt("ai_model_select")
                .selected_text(if is_ru { cur.2 } else { cur.1 })
                .width(245.0)
                .show_ui(ui, |ui| {
                    for (idx, (_, en, ru)) in MODELS.iter().enumerate() {
                        if ui.selectable_label(app.ai_remover.model_idx == idx, if is_ru { *ru } else { *en }).clicked() {
                            app.ai_remover.model_idx = idx;
                        }
                    }
                });
            ui.add_space(6.0);
            let _ = pixel_checkbox(
                ui,
                palette,
                &mut app.ai_remover.alpha_matting,
                if is_ru { "Мягкие края (Alpha matting)" } else { "Alpha matting" },
            );
        });

        ui.add_space(12.0);

        // Progress bar
        let bar_w = ui.available_width();
        let (bar_rect, _) = ui.allocate_exact_size(vec2(bar_w, 16.0), egui::Sense::hover());
        let r = snap_rect(bar_rect);
        {
            let p = ui.painter();
            p.rect_filled(r, 0.0, palette.bg_sunken);
            draw_pixel_bevel(&p, r, palette.bevel_shadow, palette.bevel_highlight, true);
            let frac = (app.ai_remover.progress / 100.0).clamp(0.0, 1.0);
            if frac > 0.0 {
                let fill = Rect::from_min_size(pos2(r.min.x + 2.0, r.min.y + 2.0), vec2((r.width() - 4.0) * frac, r.height() - 4.0));
                p.rect_filled(fill, 0.0, palette.accent);
            }
        }

        ui.add_space(4.0);
        if !app.ai_remover.status.is_empty() {
            let col = if app.ai_remover.is_error { palette.danger } else { palette.text_secondary };
            ui.label(egui::RichText::new(&app.ai_remover.status).color(col).size(11.0));
        }

        ui.add_space(10.0);

        ui.horizontal(|ui| {
            let run_lbl = if app.ai_remover.is_busy {
                if is_ru { "Выполняется..." } else { "Processing..." }
            } else if is_ru {
                "Удалить фон (AI)"
            } else {
                "Remove Background (AI)"
            };
            ui.add_enabled_ui(env_ready && !app.ai_remover.is_busy, |ui| {
                if pixel_button(ui, palette, Some(&ICON_VIDEO), Some(run_lbl), vec2(175.0, 26.0)).clicked() {
                    app.ai_remover.start_cutout(is_ru);
                }
            });
            if !env_ready && pkg_installed && !app.ai_remover.is_busy {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(if is_ru {
                        "Сначала нажмите «Докачать AI движок и модель» выше"
                    } else {
                        "Install runtime above first"
                    })
                    .color(palette.text_secondary)
                    .size(11.0),
                );
            }
        });
    });

    if go_hub {
        app.ai_remover.is_open = false;
        app.hub.filter_category = Some(HubCategory::Packages);
        app.active_tab = UiTab::CommunityHub;
        app.hub.refresh_catalog();
    } else if close_modal {
        app.ai_remover.is_open = false;
    }
}
