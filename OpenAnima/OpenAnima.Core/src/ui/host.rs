//! Native `winit` + `softbuffer` host for `PixelApp` using `EguiSoftwareRender`.
//!
//! Replaces `egui_software_backend::run_app_with_software_backend` to fix:
//! 1. `CloseRequested` being swallowed before `egui` (breaking minimize-to-tray `[X]`).
//! 2. `request_repaint_after(delay)` spinning at 0ms / 100% CPU during `TextEdit` focus or MP4 conversion.
//! 3. Tray icon / menu / engine events failing to wake `ControlFlow::Wait`.
//! 4. Clearing/presenting `softbuffer` while the window is hidden in tray.
//! 5. Startup window flash when `start_minimized = true`.

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{Context, ViewportBuilder, ViewportCommand};
use egui_software_backend::{BufferMutRef, ColorFieldOrder, EguiSoftwareRender};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy, OwnedDisplayHandle};
use winit::window::{Window, WindowId};

use super::PixelApp;
use super::channel::EngineCommand;

const ONE_PIXEL: NonZeroU32 = NonZeroU32::new(1).unwrap();
const APP_ICON_48_RGBA: &[u8] = include_bytes!("../../assets/icon_48.rgba");

#[derive(Debug, Clone)]
pub enum UiWakeup {
    RequestRepaint {
        viewport_id: egui::ViewportId,
        when: Instant,
        cumulative_pass_nr: u64,
    },
    Wake,
    ShowWindow,
}

static GLOBAL_UI_PROXY: OnceLock<Mutex<Option<EventLoopProxy<UiWakeup>>>> = OnceLock::new();

fn proxy_slot() -> &'static Mutex<Option<EventLoopProxy<UiWakeup>>> {
    GLOBAL_UI_PROXY.get_or_init(|| Mutex::new(None))
}

/// Wakes the UI event loop from background threads (tray icon, engine events).
pub fn wake_ui() {
    if let Ok(guard) = proxy_slot().lock() {
        if let Some(ref proxy) = *guard {
            let _ = proxy.send_event(UiWakeup::Wake);
        }
    }
}

/// Requests the UI window to restore from tray/minimized state and come to foreground.
/// Returns `true` if a monolith GUI proxy is active, `false` otherwise (headless IPC mode).
pub fn request_show_ui_window() -> bool {
    if let Ok(guard) = proxy_slot().lock() {
        if let Some(ref proxy) = *guard {
            return proxy.send_event(UiWakeup::ShowWindow).is_ok();
        }
    }
    false
}

struct RunningState {
    egui_context: Context,
    surface: softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>,
    surface_size: Option<(NonZeroU32, NonZeroU32)>,
    egui_winit: egui_winit::State,
    window: Rc<Window>,
    renderer: EguiSoftwareRender,
    app: PixelApp,
    next_repaint: Option<Instant>,
    pending_show_window: bool,
    input_events: Vec<egui::Event>,
}

struct HostHandler {
    egui_context: Context,
    softbuffer_context: softbuffer::Context<OwnedDisplayHandle>,
    renderer: Option<EguiSoftwareRender>,
    pending_app: Option<PixelApp>,
    running: Option<RunningState>,
    error: Option<String>,
}

impl ApplicationHandler<UiWakeup> for HostHandler {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if el.exiting() || self.running.is_some() {
            return;
        }
        let Some(mut app) = self.pending_app.take() else {
            return;
        };
        let Some(renderer) = self.renderer.take() else {
            return;
        };

        // Ensure initial visibility and overlay restore run cleanly before window creation
        // so `start_minimized = true` never flashes a window frame.
        app.is_window_visible = !app.start_minimized;
        app.restore_overlays_if_needed();

        let title = if app.language == "ru" {
            "OpenAnima — Легковесный движок оверлеев"
        } else {
            "OpenAnima — Lightweight Desktop Overlay Engine"
        };

        let app_icon = std::sync::Arc::new(egui::IconData {
            rgba: APP_ICON_48_RGBA.to_vec(),
            width: 48,
            height: 48,
        });

        let vp = ViewportBuilder::default()
            .with_inner_size([760.0, 520.0])
            .with_title(title)
            .with_icon(app_icon)
            .with_visible(app.is_window_visible);

        let window = match egui_winit::create_window(&self.egui_context, el, &vp) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                self.error = Some(format!("create_window failed: {e}"));
                el.exit();
                return;
            }
        };

        let surface = match softbuffer::Surface::new(&self.softbuffer_context, window.clone()) {
            Ok(s) => s,
            Err(e) => {
                self.error = Some(format!("softbuffer::Surface::new failed: {e}"));
                el.exit();
                return;
            }
        };

        let egui_winit = egui_winit::State::new(
            self.egui_context.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );

        let initial_repaint = if app.is_window_visible {
            window.request_redraw();
            None
        } else {
            let _ = app.engine_tx.send(EngineCommand::SetUiActive(false));
            crate::app::trim_working_set();
            None
        };

        self.running = Some(RunningState {
            egui_context: self.egui_context.clone(),
            surface,
            surface_size: None,
            egui_winit,
            window,
            renderer,
            app,
            next_repaint: initial_repaint,
            pending_show_window: false,
            input_events: Vec::new(),
        });
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UiWakeup) {
        let Some(ref mut state) = self.running else {
            return;
        };

        match event {
            UiWakeup::RequestRepaint {
                viewport_id,
                when,
                cumulative_pass_nr,
            } => {
                if !state.app.is_window_visible {
                    return;
                }
                let current_pass_nr = state.egui_context.cumulative_pass_nr_for(viewport_id);
                if current_pass_nr == cumulative_pass_nr
                    || current_pass_nr == cumulative_pass_nr + 1
                {
                    let now = Instant::now();
                    if when <= now {
                        state.window.request_redraw();
                    } else {
                        state.next_repaint = Some(
                            state.next_repaint.map_or(when, |prev| prev.min(when)),
                        );
                    }
                }
            }
            UiWakeup::Wake => {
                // Handled in about_to_wait
            }
            UiWakeup::ShowWindow => {
                state.pending_show_window = true;
            }
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if event_loop.exiting() {
            return;
        }
        let Some(ref mut state) = self.running else {
            return;
        };
        if window_id != state.window.id() {
            return;
        }

        match event {
            WindowEvent::CloseRequested => {
                if state.app.minimize_to_tray_on_close && !state.app.is_quitting {
                    state.hide_to_tray();
                } else {
                    state.app.is_quitting = true;
                    state.app.save_config();
                    let _ = state.app.engine_tx.send(EngineCommand::Quit);
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(_) => {
                let response = state.egui_winit.on_window_event(&state.window, &event);
                if state.app.is_window_visible {
                    let _ = response;
                    state.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => {
                if !state.app.is_window_visible || state.app.is_quitting {
                    return;
                }
                if let Err(e) = state.render_frame(event_loop) {
                    self.error = Some(e);
                    event_loop.exit();
                }
            }
            _ => {
                let response = state.egui_winit.on_window_event(&state.window, &event);
                if response.repaint && state.app.is_window_visible {
                    state.window.request_redraw();
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            return;
        }
        let Some(ref mut state) = self.running else {
            event_loop.set_control_flow(ControlFlow::Wait);
            return;
        };

        if state.pending_show_window {
            state.pending_show_window = false;
            state.show_from_tray();
        }

        let was_visible = state.app.is_window_visible;
        let needs_redraw = state.app.tick_background(
            &state.egui_context,
            &state.window,
            &mut state.next_repaint,
        );
        if was_visible && !state.app.is_window_visible {
            state.hide_to_tray();
        }

        if state.app.is_quitting {
            state.app.save_config();
            let _ = state.app.engine_tx.send(EngineCommand::Quit);
            event_loop.exit();
            return;
        }

        if needs_redraw && state.app.is_window_visible {
            state.window.request_redraw();
        }

        let now = Instant::now();
        let mut wake_at = state.next_repaint;

        if !state.app.startup_trimmed {
            let trim_at = state.app.startup_time + Duration::from_millis(1500);
            wake_at = Some(wake_at.map_or(trim_at, |prev| prev.min(trim_at)));
        }
        if let Some(dirty_at) = state.app.config_dirty {
            let flush_at = dirty_at + Duration::from_millis(1000);
            wake_at = Some(wake_at.map_or(flush_at, |prev| prev.min(flush_at)));
        }
        if state.app.converter.is_converting && !state.app.is_window_visible {
            let poll_at = now + Duration::from_millis(60);
            wake_at = Some(wake_at.map_or(poll_at, |prev| prev.min(poll_at)));
        }

        if let Some(target) = wake_at {
            if now >= target {
                if state.next_repaint.is_some_and(|t| now >= t) {
                    state.next_repaint = None;
                    if state.app.is_window_visible {
                        state.window.request_redraw();
                    }
                }
                event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(16)));
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(target));
            }
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

impl RunningState {
    fn show_from_tray(&mut self) {
        self.app.is_window_visible = true;
        self.app.last_hide_time = None;
        self.window.set_visible(true);
        self.window.set_minimized(false);
        self.window.focus_window();
        let _ = self.app.engine_tx.send(EngineCommand::SetUiActive(true));
        self.window.request_redraw();
    }

    fn hide_to_tray(&mut self) {
        self.app.is_window_visible = false;
        self.next_repaint = None;
        self.window.set_visible(false);

        self.app.chroma_studio.close();
        self.app.purge_previews();

        // Release full-screen GDI DIB backing memory while the window is hidden in tray.
        let _ = self.surface.resize(ONE_PIXEL, ONE_PIXEL);
        self.surface_size = Some((ONE_PIXEL, ONE_PIXEL));

        if self.app.aggressive_memory_trimming {
            let _ = self.app.engine_tx.send(EngineCommand::SetUiActive(false));
            crate::app::trim_working_set();
        }
    }

    fn render_frame(&mut self, event_loop: &ActiveEventLoop) -> Result<(), String> {
        let size = self.window.inner_size();
        if size.width == 0 || size.height == 0 {
            return Ok(());
        }
        let width = NonZeroU32::new(size.width).unwrap_or(ONE_PIXEL);
        let height = NonZeroU32::new(size.height).unwrap_or(ONE_PIXEL);

        if self.surface_size != Some((width, height)) {
            self.surface
                .resize(width, height)
                .map_err(|e| format!("softbuffer::Surface::resize: {e}"))?;
            self.surface_size = Some((width, height));
        }

        let mut raw_input = self.egui_winit.take_egui_input(&self.window);
        raw_input.events.extend(self.input_events.drain(..));

        let mut want_hide = false;
        let mut want_quit = false;

        let full_output = self.egui_context.run_ui(raw_input, |ui| {
            self.app.render_ui(ui);

            self.egui_context.viewport(|r| {
                for command in &r.commands {
                    match command {
                        ViewportCommand::Close => want_quit = true,
                        ViewportCommand::CancelClose => want_quit = false,
                        ViewportCommand::Title(title) => self.window.set_title(title),
                        ViewportCommand::Visible(true) => {
                            self.app.is_window_visible = true;
                            self.window.set_visible(true);
                            self.window.set_minimized(false);
                        }
                        ViewportCommand::Visible(false) => {
                            want_hide = true;
                        }
                        ViewportCommand::Focus => self.window.focus_window(),
                        ViewportCommand::RequestCut => {
                            self.input_events.push(egui::Event::Cut);
                        }
                        ViewportCommand::RequestCopy => {
                            self.input_events.push(egui::Event::Copy);
                        }
                        ViewportCommand::RequestPaste => {
                            if let Some(content) = self.egui_winit.clipboard_text() {
                                self.input_events.push(egui::Event::Paste(content));
                            }
                        }
                        _ => {}
                    }
                }
            });
        });

        self.egui_winit
            .handle_platform_output(&self.window, full_output.platform_output);

        if want_quit {
            self.app.is_quitting = true;
            self.app.save_config();
            let _ = self.app.engine_tx.send(EngineCommand::Quit);
            event_loop.exit();
            return Ok(());
        }

        if want_hide {
            self.hide_to_tray();
            return Ok(());
        }

        let clipped_primitives = self
            .egui_context
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        let mut buffer = self
            .surface
            .buffer_mut()
            .map_err(|e| format!("softbuffer::Surface::buffer_mut: {e}"))?;
        buffer.fill(0);

        let buffer_ref = &mut BufferMutRef::new(
            bytemuck::cast_slice_mut(&mut buffer),
            width.get() as usize,
            height.get() as usize,
        );

        self.renderer.render(
            buffer_ref,
            &clipped_primitives,
            &full_output.textures_delta,
            full_output.pixels_per_point,
        );

        buffer
            .present()
            .map_err(|e| format!("softbuffer::Buffer::present: {e}"))?;

        Ok(())
    }
}

fn install_system_fonts(ctx: &Context) {
    let win_dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
    let fonts_dir = std::path::Path::new(&win_dir).join("Fonts");

    let mut defs = egui::FontDefinitions::empty();

    let prop_bytes = std::fs::read(fonts_dir.join("segoeui.ttf"))
        .or_else(|_| std::fs::read(fonts_dir.join("tahoma.ttf")))
        .or_else(|_| std::fs::read(fonts_dir.join("arial.ttf")));

    if let Ok(bytes) = prop_bytes {
        defs.font_data.insert(
            "system_ui".to_string(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .push("system_ui".to_string());
    }

    let mono_bytes = std::fs::read(fonts_dir.join("consola.ttf"))
        .or_else(|_| std::fs::read(fonts_dir.join("lucon.ttf")));

    if let Ok(bytes) = mono_bytes {
        defs.font_data.insert(
            "system_mono".to_string(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        defs.families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("system_mono".to_string());
    } else if defs.font_data.contains_key("system_ui") {
        defs.families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .push("system_ui".to_string());
    }

    if !defs.font_data.is_empty() {
        ctx.set_fonts(defs);
    }
}

pub fn run_ui_host(app: PixelApp) -> Result<(), Box<dyn std::error::Error>> {
    // Direct rasterization avoids allocating a second fullscreen RGBA canvas + cached primitive bitmaps (~15-25 MB saved).
    let renderer = EguiSoftwareRender::new(ColorFieldOrder::Bgra)
        .with_allow_raster_opt(true)
        .with_convert_tris_to_rects(true)
        .with_caching(false);

    let event_loop: EventLoop<UiWakeup> = EventLoop::with_user_event().build()?;
    let softbuffer_context = softbuffer::Context::new(event_loop.owned_display_handle())?;
    let egui_ctx = Context::default();
    install_system_fonts(&egui_ctx);

    let proxy = event_loop.create_proxy();
    if let Ok(mut guard) = proxy_slot().lock() {
        *guard = Some(proxy.clone());
    }

    egui_ctx.set_request_repaint_callback(move |info| {
        let when = Instant::now() + info.delay;
        let _ = proxy.send_event(UiWakeup::RequestRepaint {
            viewport_id: info.viewport_id,
            when,
            cumulative_pass_nr: info.current_cumulative_pass_nr,
        });
    });

    let mut handler = HostHandler {
        egui_context: egui_ctx,
        softbuffer_context,
        renderer: Some(renderer),
        pending_app: Some(app),
        running: None,
        error: None,
    };

    let run_res = event_loop.run_app(&mut handler);

    if let Ok(mut guard) = proxy_slot().lock() {
        *guard = None;
    }

    run_res?;
    if let Some(err) = handler.error {
        return Err(err.into());
    }
    Ok(())
}
