//! Screen Trigger Pack manager UI (`aHash` / `dHash` game & UI event watcher).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;
use egui::{pos2, vec2, Color32, Rect};

use super::channel::{EngineChannelSender, EngineCommand};
use super::icons::{ICON_CLOSE, ICON_DELETE, ICON_FOLDER, ICON_PLAY, ICON_PLUS, ICON_SPARKLE, ICON_STOP};
use super::theme::{draw_pixel_bevel, snap_rect, PixelPalette};
use super::widgets::{pixel_badge, pixel_button, pixel_checkbox};
use super::PixelApp;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct PersistedTriggerBinding {
    pub trigger_id: String,
    pub pack_dir: String,
    #[serde(default)]
    pub target_path: String,
    #[serde(default)]
    pub auto_start: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TriggerLiveRow {
    pub id: String,
    pub running: bool,
    pub active: bool,
    pub score: f32,
}

pub struct TriggersModalState {
    pub is_open: bool,
    pub bindings: Vec<PersistedTriggerBinding>,
    pub live_states: Vec<TriggerLiveRow>,
    pub pending_load: Option<(PathBuf, Receiver<Result<String, String>>)>,
    pub last_poll: Option<Instant>,
    pub startup_synced: bool,
    pub status: String,
    pub is_error: bool,
    pub recent_fires: Vec<String>,
}

impl Default for TriggersModalState {
    fn default() -> Self {
        Self {
            is_open: false,
            bindings: Vec::new(),
            live_states: Vec::new(),
            pending_load: None,
            last_poll: None,
            startup_synced: false,
            status: String::new(),
            is_error: false,
            recent_fires: Vec::new(),
        }
    }
}

impl TriggersModalState {
    pub fn ensure_startup_triggers(&mut self, tx: &EngineChannelSender) {
        if self.startup_synced {
            return;
        }
        self.startup_synced = true;
        for b in &self.bindings {
            let dir = PathBuf::from(&b.pack_dir);
            if !dir.is_dir() {
                continue;
            }
            let (ltx, lrx) = crossbeam_channel::bounded(1);
            if tx.send(EngineCommand::TriggerLoad { dir, reply: ltx }).is_ok() {
                if let Ok(Ok(id)) = lrx.recv_timeout(Duration::from_millis(400)) {
                    if b.auto_start {
                        let (stx, _srx) = crossbeam_channel::bounded(1);
                        let _ = tx.send(EngineCommand::TriggerStart { id, reply: stx });
                    }
                }
            }
        }
    }

    pub fn load_pack_dir(&mut self, dir: PathBuf, tx: &EngineChannelSender, is_ru: bool) {
        if self.pending_load.is_some() {
            return;
        }
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if tx
            .send(EngineCommand::TriggerLoad {
                dir: dir.clone(),
                reply: reply_tx,
            })
            .is_ok()
        {
            self.pending_load = Some((dir, reply_rx));
            self.is_error = false;
            self.status = if is_ru {
                "Загрузка пака триггеров...".into()
            } else {
                "Loading trigger pack...".into()
            };
        }
    }

    pub fn poll(&mut self, tx: &EngineChannelSender, is_ru: bool) -> bool {
        let mut changed = false;

        if let Some((dir, rx)) = self.pending_load.take() {
            match rx.try_recv() {
                Ok(Ok(id)) => {
                    changed = true;
                    self.is_error = false;
                    self.status = if is_ru {
                        format!("Пак загружен: {id}")
                    } else {
                        format!("Trigger pack loaded: {id}")
                    };
                    let dir_str = dir.to_string_lossy().to_string();
                    if let Some(existing) = self.bindings.iter_mut().find(|b| b.trigger_id == id) {
                        existing.pack_dir = dir_str;
                    } else {
                        self.bindings.push(PersistedTriggerBinding {
                            trigger_id: id,
                            pack_dir: dir_str,
                            target_path: String::new(),
                            auto_start: false,
                        });
                    }
                    self.last_poll = None;
                }
                Ok(Err(err)) => {
                    changed = true;
                    self.is_error = true;
                    self.status = if is_ru {
                        format!("Ошибка загрузки пака: {err}")
                    } else {
                        format!("Failed to load pack: {err}")
                    };
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    self.pending_load = Some((dir, rx));
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {}
            }
        }

        let should_poll = self.is_open
            && self
                .last_poll
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
        if should_poll {
            self.last_poll = Some(Instant::now());
            let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
            if tx.send(EngineCommand::TriggerPollStates { reply: reply_tx }).is_ok() {
                if let Ok(list) = reply_rx.recv_timeout(Duration::from_millis(60)) {
                    let rows: Vec<TriggerLiveRow> = list
                        .into_iter()
                        .map(|(id, running, active, score)| TriggerLiveRow {
                            id,
                            running,
                            active,
                            score,
                        })
                        .collect();
                    if rows != self.live_states {
                        self.live_states = rows;
                        changed = true;
                    }
                }
            }
        }

        changed
    }

    pub fn on_trigger_fired(&mut self, id: &str, score: f32) -> Option<PathBuf> {
        let entry = format!("{id} (score {:.2})", score);
        self.recent_fires.insert(0, entry);
        if self.recent_fires.len() > 6 {
            self.recent_fires.truncate(6);
        }
        self.bindings
            .iter()
            .find(|b| b.trigger_id == id && !b.target_path.is_empty())
            .map(|b| PathBuf::from(&b.target_path))
    }

    pub fn running_count(&self) -> usize {
        self.live_states.iter().filter(|r| r.running).count()
    }
}

pub fn render_triggers_modal(ui: &mut egui::Ui, palette: &PixelPalette, app: &mut PixelApp) {
    let screen = ui.ctx().viewport_rect();
    let _ = ui.allocate_rect(screen, egui::Sense::click());
    let painter = ui.painter();
    painter.rect_filled(screen, 0.0, Color32::from_black_alpha(190));

    let modal_w = (screen.width() - 28.0).clamp(440.0, 660.0);
    let modal_h = (screen.height() - 28.0).clamp(360.0, 500.0);
    let modal_rect = snap_rect(Rect::from_center_size(screen.center(), vec2(modal_w, modal_h)));
    painter.rect_filled(modal_rect, 0.0, palette.bg_surface);
    draw_pixel_bevel(&painter, modal_rect, palette.bevel_highlight, palette.bevel_shadow, false);

    let is_ru = app.language == "ru";
    let mut close_modal = false;
    let mut save_cfg = false;

    // Snapshot candidate overlay/pet paths for binding dropdown
    let mut targets: Vec<(String, String)> = Vec::new();
    for a in &app.animations {
        targets.push((
            a.file_path.to_string_lossy().to_string(),
            format!("[Overlay] {}", a.name),
        ));
    }
    for p in &app.pets {
        targets.push((
            p.file_path.to_string_lossy().to_string(),
            format!("[Pet] {}", p.name),
        ));
    }

    ui.scope_builder(egui::UiBuilder::new().max_rect(modal_rect.shrink(14.0)), |ui| {
        // Header
        ui.horizontal(|ui| {
            ICON_SPARKLE.draw(ui.painter(), pos2(ui.cursor().min.x, ui.cursor().min.y + 2.0), palette.accent, 1.0);
            ui.add_space(20.0);
            let title = if is_ru {
                "Триггеры экрана (aHash / dHash + Привязка к оверлеям)"
            } else {
                "Screen Triggers (aHash / dHash + Overlay Binding)"
            };
            ui.label(egui::RichText::new(title).color(palette.text_primary).size(14.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if pixel_button(ui, palette, Some(&ICON_CLOSE), None, vec2(22.0, 22.0)).clicked() {
                    close_modal = true;
                }
            });
        });

        ui.add_space(6.0);
        let sub = if is_ru {
            "Загрузите папку Trigger Pack (manifest.json + эталонные шаблоны), запустите мониторинг и привяжите автозапуск нужного оверлея/питомца."
        } else {
            "Load a Trigger Pack directory (manifest.json + reference templates), start watching, and bind an overlay or pet to launch on match."
        };
        ui.label(egui::RichText::new(sub).color(palette.text_secondary).size(10.5));

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let add_txt = if is_ru { "Добавить Trigger Pack (папка)..." } else { "Add Trigger Pack (folder)..." };
            if pixel_button(ui, palette, Some(&ICON_FOLDER), Some(add_txt), vec2(225.0, 24.0)).clicked() {
                app.open_dialog(super::DialogKind::TriggerFolder, || {
                    rfd::FileDialog::new().pick_folder()
                });
            }
            ui.add_space(8.0);
            if !app.triggers_ui.status.is_empty() {
                let col = if app.triggers_ui.is_error {
                    palette.danger
                } else {
                    palette.accent
                };
                ui.label(egui::RichText::new(&app.triggers_ui.status).color(col).size(11.0));
            }
        });

        ui.add_space(8.0);

        let list_h = (ui.available_height() - 88.0).max(150.0);
        egui::ScrollArea::vertical()
            .id_salt("triggers_modal_list")
            .max_height(list_h)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let live_snapshot = app.triggers_ui.live_states.clone();
                if live_snapshot.is_empty() && app.triggers_ui.bindings.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        let empty_txt = if is_ru {
                            "Нет загруженных триггеров. Выберите папку Trigger Pack выше (с manifest.json)."
                        } else {
                            "No triggers loaded yet. Choose a Trigger Pack folder above (with manifest.json)."
                        };
                        ui.label(egui::RichText::new(empty_txt).color(palette.text_secondary).size(11.5));
                    });
                }

                // Merge ids from live engine and saved bindings
                let mut all_ids: Vec<String> = live_snapshot.iter().map(|r| r.id.clone()).collect();
                for b in &app.triggers_ui.bindings {
                    if !all_ids.contains(&b.trigger_id) {
                        all_ids.push(b.trigger_id.clone());
                    }
                }

                let mut toggle_action: Option<(String, bool)> = None;
                let mut reload_action: Option<PathBuf> = None;
                let mut remove_id: Option<String> = None;

                for tid in all_ids {
                    let live = live_snapshot.iter().find(|r| r.id == tid);
                    let is_loaded = live.is_some();
                    let is_running = live.is_some_and(|r| r.running);
                    let is_active = live.is_some_and(|r| r.active);
                    let score = live.map(|r| r.score).unwrap_or(0.0);

                    if !app.triggers_ui.bindings.iter().any(|b| b.trigger_id == tid) {
                        app.triggers_ui.bindings.push(PersistedTriggerBinding {
                            trigger_id: tid.clone(),
                            pack_dir: String::new(),
                            target_path: String::new(),
                            auto_start: false,
                        });
                    }
                    let binding_idx = app
                        .triggers_ui
                        .bindings
                        .iter()
                        .position(|b| b.trigger_id == tid)
                        .unwrap();

                    let row_w = ui.available_width() - 6.0;
                    let (row_rect, _) = ui.allocate_exact_size(vec2(row_w, 72.0), egui::Sense::hover());
                    let rsnap = snap_rect(row_rect);
                    {
                        let p = ui.painter();
                        p.rect_filled(rsnap, 0.0, palette.bg_base);
                        draw_pixel_bevel(&p, rsnap, palette.bevel_highlight, palette.bevel_shadow, true);
                    }

                    ui.scope_builder(egui::UiBuilder::new().max_rect(rsnap.shrink(8.0)), |ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&tid).color(palette.text_primary).size(12.5).strong());
                            ui.add_space(6.0);
                            if is_active {
                                pixel_badge(ui, palette, "MATCH", palette.led_active);
                            } else if is_running {
                                pixel_badge(ui, palette, "WATCHING", palette.accent);
                            } else if is_loaded {
                                pixel_badge(ui, palette, "IDLE", palette.text_secondary);
                            } else {
                                pixel_badge(ui, palette, "OFFLINE", palette.danger);
                            }
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(format!("score: {:.2}", score))
                                    .font(egui::FontId::monospace(10.5))
                                    .color(palette.text_secondary),
                            );

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if pixel_button(ui, palette, Some(&ICON_DELETE), None, vec2(22.0, 22.0)).clicked() {
                                    remove_id = Some(tid.clone());
                                }
                                ui.add_space(4.0);
                                if is_loaded {
                                    let btn_lbl = if is_running {
                                        if is_ru { "Стоп" } else { "Stop" }
                                    } else if is_ru {
                                        "Старт"
                                    } else {
                                        "Start"
                                    };
                                    let ico = if is_running { &ICON_STOP } else { &ICON_PLAY };
                                    if pixel_button(ui, palette, Some(ico), Some(btn_lbl), vec2(74.0, 22.0)).clicked() {
                                        toggle_action = Some((tid.clone(), is_running));
                                    }
                                } else if !app.triggers_ui.bindings[binding_idx].pack_dir.is_empty() {
                                    let rel_lbl = if is_ru { "Загрузить" } else { "Load" };
                                    if pixel_button(ui, palette, Some(&ICON_PLUS), Some(rel_lbl), vec2(84.0, 22.0)).clicked() {
                                        reload_action = Some(PathBuf::from(&app.triggers_ui.bindings[binding_idx].pack_dir));
                                    }
                                }
                            });
                        });

                        ui.add_space(5.0);

                        ui.horizontal(|ui| {
                            let bind_lbl = if is_ru { "Действие при срабатывании:" } else { "On match launch:" };
                            ui.label(egui::RichText::new(bind_lbl).color(palette.text_secondary).size(10.5));

                            let current_target = app.triggers_ui.bindings[binding_idx].target_path.clone();
                            let selected_label = targets
                                .iter()
                                .find(|(p, _)| p == &current_target)
                                .map(|(_, lbl)| lbl.as_str())
                                .unwrap_or(if is_ru { "(только событие / без запуска)" } else { "(none — log only)" });

                            egui::ComboBox::from_id_salt(format!("trig_bind_{tid}"))
                                .width(220.0)
                                .selected_text(selected_label)
                                .show_ui(ui, |ui| {
                                    let none_lbl = if is_ru { "(без запуска)" } else { "(none)" };
                                    if ui.selectable_label(current_target.is_empty(), none_lbl).clicked() {
                                        app.triggers_ui.bindings[binding_idx].target_path.clear();
                                        save_cfg = true;
                                    }
                                    for (path_str, disp) in &targets {
                                        let sel = &current_target == path_str;
                                        if ui.selectable_label(sel, disp).clicked() {
                                            app.triggers_ui.bindings[binding_idx].target_path = path_str.clone();
                                            save_cfg = true;
                                        }
                                    }
                                });

                            ui.add_space(8.0);
                            let auto_lbl = if is_ru { "Автостарт" } else { "Auto-watch" };
                            if pixel_checkbox(
                                ui,
                                palette,
                                &mut app.triggers_ui.bindings[binding_idx].auto_start,
                                auto_lbl,
                            ) {
                                save_cfg = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                }

                if let Some((tid, was_running)) = toggle_action {
                    if was_running {
                        let _ = app.engine_tx.send(EngineCommand::TriggerStop { id: tid });
                    } else {
                        let (stx, srx) = crossbeam_channel::bounded(1);
                        if app.engine_tx.send(EngineCommand::TriggerStart { id: tid, reply: stx }).is_ok() {
                            if let Ok(Err(e)) = srx.recv_timeout(Duration::from_millis(120)) {
                                app.triggers_ui.is_error = true;
                                app.triggers_ui.status = e;
                            }
                        }
                    }
                    app.triggers_ui.last_poll = None;
                }
                if let Some(dir) = reload_action {
                    app.triggers_ui.load_pack_dir(dir, &app.engine_tx, is_ru);
                }
                if let Some(rid) = remove_id {
                    let _ = app.engine_tx.send(EngineCommand::TriggerRemove { id: rid.clone() });
                    app.triggers_ui.bindings.retain(|b| b.trigger_id != rid);
                    app.triggers_ui.last_poll = None;
                    save_cfg = true;
                }
            });

        // Recent match log strip
        ui.add_space(6.0);
        let log_hdr = if is_ru { "Последние срабатывания:" } else { "Recent matches:" };
        let log_line = if app.triggers_ui.recent_fires.is_empty() {
            if is_ru { "пока пусто".into() } else { "none yet".into() }
        } else {
            app.triggers_ui.recent_fires.join("  •  ")
        };
        ui.label(
            egui::RichText::new(format!("{log_hdr} {log_line}"))
                .color(palette.text_secondary)
                .size(10.5),
        );
    });

    if save_cfg {
        app.save_config();
    }
    if close_modal {
        app.triggers_ui.is_open = false;
    }
}
