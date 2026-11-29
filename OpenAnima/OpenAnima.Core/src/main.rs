//! OpenAnima Core — the native high-performance runtime for OpenAnima.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//!
//! One process hosts every overlay window, decodes animations with zero-copy,
//! and renders them with per-pixel alpha over games and desktop via Win32.
//! The C# WPF-UI drives it over a local secure named pipe.
//!
//! Usage:
//!   openanima-core                  start the service
//!   openanima-core --version        print the version
//!   openanima-core --selftest FILE  decode FILE and print its properties

mod app;
mod ipc;
mod media;
mod pet;
mod proto;
#[cfg(feature = "triggers")]
mod trigger;
mod win;
pub mod ui;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::sync::Arc;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, WAIT_FAILED,
    WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, ResetEvent, INFINITE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW,
    KillTimer, MsgWaitForMultipleObjects, PeekMessageW, RegisterClassExW,
    SetTimer, SetWindowLongPtrW, TranslateMessage, GWLP_USERDATA, HMENU, HWND_MESSAGE,
    MSG, PM_REMOVE, QS_ALLINPUT, WINDOW_EX_STYLE, WM_HOTKEY, WM_QUIT, WM_TIMER, WNDCLASSEXW,
    WS_OVERLAPPED,
};

use app::Core;
use win::overlay::OverlayManager;

/// Timer ids (timers set on the hidden message-only window).
const TIMER_COMMAND: usize = 1;
#[cfg(feature = "triggers")]
const TIMER_TRIGGER: usize = 2;
const TIMER_TOPMOST: usize = 3;

struct MsgLoopContext {
    core: *mut Core,
    server: Arc<ipc::IpcServer>,
    cmd_rx: crossbeam_channel::Receiver<ui::channel::EngineCommand>,
    evt_tx: crossbeam_channel::Sender<ui::channel::EngineEvent>,
    msg_hwnd: HWND,
    registered_hotkeys: std::collections::HashMap<i32, String>,
    #[cfg(feature = "triggers")]
    last_trigger_tick: std::sync::atomic::AtomicU64,
}

unsafe extern "system" fn msg_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_HOTKEY {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MsgLoopContext;
        if !ptr.is_null() {
            let ctx = &mut *ptr;
            let hk_id = wparam.0 as i32;
            if let Some(profile_id) = ctx.registered_hotkeys.get(&hk_id).cloned() {
                if ctx
                    .evt_tx
                    .send(ui::channel::EngineEvent::ProfileHotkeyPressed { profile_id })
                    .is_ok()
                {
                    ui::wake_ui();
                }
            }
        }
        return LRESULT(0);
    }
    if message == WM_TIMER {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MsgLoopContext;
        if !ptr.is_null() {
            let ctx = &mut *ptr;
            match wparam.0 {
                TIMER_COMMAND => {
                    drain_commands(&mut (*ctx.core), &ctx.server);
                    drain_engine_commands(&mut (*ctx.core), &ctx.cmd_rx, &ctx.evt_tx, ctx.msg_hwnd, &mut ctx.registered_hotkeys);
                    (*ctx.core).prune_unused_media();
                    (*ctx.core).overlays.tick_all();
                }
                #[cfg(feature = "triggers")]
                TIMER_TRIGGER => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);
                    let last = ctx.last_trigger_tick.load(std::sync::atomic::Ordering::Relaxed);
                    if now.saturating_sub(last) >= 60 {
                        ctx.last_trigger_tick.store(now, std::sync::atomic::Ordering::Relaxed);
                        tick_triggers(&mut (*ctx.core), &ctx.server);
                    }
                }
                TIMER_TOPMOST => {
                    (*ctx.core).overlays.enforce_topmost();
                }
                _ => {}
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, message, wparam, lparam)
}

fn create_message_window(ctx_ptr: *mut MsgLoopContext) -> Result<HWND, String> {
    unsafe {
        let hinstance: HINSTANCE = GetModuleHandleW(None)
            .map_err(|e| format!("GetModuleHandleW failed: {e}"))?
            .into();

        let class_name = w!("OpenAnimaMsgWindowClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: Default::default(),
            lpfnWndProc: Some(msg_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: Default::default(),
            hCursor: Default::default(),
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: class_name,
            hIconSm: Default::default(),
        };

        let atom = RegisterClassExW(&wc);
        if atom == 0 {
            let err = windows::Win32::Foundation::GetLastError();
            if err.0 != 1410 {
                return Err(format!("RegisterClassExW failed: {err:?}"));
            }
        }

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("OpenAnimaMsgWindow"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            HMENU::default(),
            hinstance,
            None,
        )
        .map_err(|e| format!("CreateWindowExW (HWND_MESSAGE) failed: {e}"))?;

        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);
        Ok(hwnd)
    }
}

fn main() {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }

    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("openanima-core {}", env!("CARGO_PKG_VERSION"));
        return;
    }

    if let Some(index) = args.iter().position(|a| a == "--selftest") {
        let Some(path) = args.get(index + 1) else {
            eprintln!("--selftest needs a file path");
            std::process::exit(2);
        };
        match selftest_file(std::path::Path::new(path)) {
            Ok(json) => println!("{json}"),
            Err(e) => {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    if let Some(index) = args.iter().position(|a| a == "--selftest-dir") {
        let Some(dir) = args.get(index + 1) else {
            eprintln!("--selftest-dir needs a directory");
            std::process::exit(2);
        };
        let mut results = Vec::new();
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if !matches!(ext.as_str(), "gif" | "png" | "apng" | "webp" | "jpg" | "jpeg") {
                    continue;
                }
                let line = match selftest_file(&path) {
                    Ok(json) => json,
                    Err(e) => format!("{{\"file\":\"{}\",\"error\":\"{}\"}}", path.display(), e),
                };
                results.push(line);
            }
        }
        for line in results {
            println!("{line}");
        }
        return;
    }

    let is_headless = args.iter().any(|a| a == "--headless" || a == "--server");
    let start_minimized_arg = args.iter().any(|a| a == "--minimized");
    if is_headless {
        if let Err(e) = run_headless() {
            eprintln!("anima-core failed to start: {e}");
            std::process::exit(1);
        }
    } else {
        if let Err(e) = run_monolith(start_minimized_arg) {
            eprintln!("OpenAnima failed to start: {e}");
            std::process::exit(1);
        }
    }
}

/// Decodes a file and prints a JSON description of it.
fn selftest_file(path: &std::path::Path) -> Result<String, String> {
    let started = std::time::Instant::now();
    let frames = media::decode_file(path)?;
    let elapsed = started.elapsed();
    let delays: Vec<u32> = frames.frames.iter().map(|f| f.delay_ms).collect();
    Ok(serde_json::json!({
        "file": path.display().to_string(),
        "width": frames.width,
        "height": frames.height,
        "frames": frames.frames.len(),
        "bytes": frames.bytes(),
        "decode_ms": elapsed.as_millis() as u64,
        "delays_ms": delays,
    })
    .to_string())
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(uPeriod: u32) -> u32;
    fn timeEndPeriod(uPeriod: u32) -> u32;
}

struct EngineCleanupGuard {
    msg_hwnd: HWND,
    high_res_active: bool,
    topmost_timer_active: bool,
    #[cfg(feature = "triggers")]
    trigger_timer_active: bool,
}

impl EngineCleanupGuard {
    fn new(msg_hwnd: HWND) -> Self {
        Self {
            msg_hwnd,
            high_res_active: false,
            topmost_timer_active: false,
            #[cfg(feature = "triggers")]
            trigger_timer_active: false,
        }
    }

    fn sync(
        &mut self,
        need_anim_or_physics: bool,
        need_topmost: bool,
        #[cfg(feature = "triggers")] need_triggers: bool,
    ) {
        unsafe {
            if need_anim_or_physics != self.high_res_active {
                if need_anim_or_physics {
                    let _ = timeBeginPeriod(1);
                    SetTimer(self.msg_hwnd, TIMER_COMMAND, 10, None);
                } else {
                    let _ = KillTimer(self.msg_hwnd, TIMER_COMMAND);
                    let _ = timeEndPeriod(1);
                }
                self.high_res_active = need_anim_or_physics;
            }
            if need_topmost != self.topmost_timer_active {
                if need_topmost {
                    SetTimer(self.msg_hwnd, TIMER_TOPMOST, 500, None);
                } else {
                    let _ = KillTimer(self.msg_hwnd, TIMER_TOPMOST);
                }
                self.topmost_timer_active = need_topmost;
            }
            #[cfg(feature = "triggers")]
            if need_triggers != self.trigger_timer_active {
                if need_triggers {
                    SetTimer(self.msg_hwnd, TIMER_TRIGGER, 60, None);
                } else {
                    let _ = KillTimer(self.msg_hwnd, TIMER_TRIGGER);
                }
                self.trigger_timer_active = need_triggers;
            }
        }
    }
}

impl Drop for EngineCleanupGuard {
    fn drop(&mut self) {
        unsafe {
            if self.high_res_active {
                let _ = KillTimer(self.msg_hwnd, TIMER_COMMAND);
                let _ = timeEndPeriod(1);
                self.high_res_active = false;
            }
            if self.topmost_timer_active {
                let _ = KillTimer(self.msg_hwnd, TIMER_TOPMOST);
                self.topmost_timer_active = false;
            }
            #[cfg(feature = "triggers")]
            if self.trigger_timer_active {
                let _ = KillTimer(self.msg_hwnd, TIMER_TRIGGER);
                self.trigger_timer_active = false;
            }
            if !self.msg_hwnd.0.is_null() {
                let _ = DestroyWindow(self.msg_hwnd);
            }
            win::overlay::set_manager(std::ptr::null_mut());
        }
    }
}

fn run_engine_inner(
    cmd_rx: crossbeam_channel::Receiver<ui::channel::EngineCommand>,
    evt_tx: crossbeam_channel::Sender<ui::channel::EngineEvent>,
    engine_wakeup_raw: usize,
) -> Result<(), String> {
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }

    let engine_wakeup = HANDLE(engine_wakeup_raw as *mut _);

    // The overlay manager must outlive every window, and its address has to
    // stay stable because the window proc looks it up through a raw pointer.
    let mut core = Box::new(Core::new()?);
    let overlays_ptr: *mut OverlayManager = &mut core.overlays;
    unsafe { win::overlay::set_manager(overlays_ptr) };

    let server = ipc::IpcServer::start().map_err(|e| format!("ipc server: {e}"))?;
    let broadcaster = server.broadcaster();
    broadcaster.set_engine_events(evt_tx.clone());
    core.broadcaster = Some(broadcaster.clone());
    core.overlays.set_broadcaster(broadcaster);
    println!(
        "anima-core {} listening on {} (pid {})",
        env!("CARGO_PKG_VERSION"),
        proto::PIPE_NAME,
        std::process::id()
    );

    let mut ctx = Box::new(MsgLoopContext {
        core: &mut *core,
        server: server.clone(),
        cmd_rx,
        evt_tx,
        msg_hwnd: HWND::default(),
        registered_hotkeys: std::collections::HashMap::new(),
        #[cfg(feature = "triggers")]
        last_trigger_tick: std::sync::atomic::AtomicU64::new(0),
    });

    let msg_hwnd = create_message_window(&mut *ctx)?;
    ctx.msg_hwnd = msg_hwnd;
    let mut guard = EngineCleanupGuard::new(msg_hwnd);

    let mut msg = MSG::default();

    loop {
        let need_anim_or_physics = core.overlays.has_active_animation_or_physics();
        let need_topmost = core.overlays.has_visible_topmost();
        #[cfg(feature = "triggers")]
        let need_triggers = core.triggers.has_running();
        guard.sync(
            need_anim_or_physics,
            need_topmost,
            #[cfg(feature = "triggers")]
            need_triggers,
        );

        let wait_ms = if guard.high_res_active {
            15
        } else {
            #[cfg(feature = "triggers")]
            {
                if guard.trigger_timer_active {
                    60
                } else {
                    INFINITE
                }
            }
            #[cfg(not(feature = "triggers"))]
            {
                INFINITE
            }
        };

        // Sleep until a window message arrives or IPC / UI commands were queued.
        let handles: [HANDLE; 2] = [server.wakeup_handle(), engine_wakeup];
        let result = unsafe {
            MsgWaitForMultipleObjects(Some(&handles), false, wait_ms, QS_ALLINPUT)
        };
        if result.0 == WAIT_OBJECT_0.0 {
            server.reset();
            drain_commands(&mut core, &server);
            drain_engine_commands(&mut core, &ctx.cmd_rx, &ctx.evt_tx, ctx.msg_hwnd, &mut ctx.registered_hotkeys);
        } else if result.0 == WAIT_OBJECT_0.0 + 1 {
            unsafe {
                let _ = ResetEvent(engine_wakeup);
            }
            drain_engine_commands(&mut core, &ctx.cmd_rx, &ctx.evt_tx, ctx.msg_hwnd, &mut ctx.registered_hotkeys);
        } else if result.0 == WAIT_FAILED.0 {
            // A failure here is not fatal; fall back to a short sleep.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // Pump window messages (dispatches WM_TIMER to msg_wnd_proc and window messages to overlay_wnd_proc).
        loop {
            let has_message = unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) };
            if !has_message.as_bool() {
                break;
            }
            if msg.message == WM_QUIT {
                core.quit = true;
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if core.quit {
            break;
        }
    }

    // Destroy overlays and global hotkeys before EngineCleanupGuard clears MANAGER and destroys msg_hwnd.
    unregister_all_hotkeys(ctx.msg_hwnd, &mut ctx.registered_hotkeys);
    core.overlays.destroy_all();
    drop(guard);
    Ok(())
}

fn unregister_all_hotkeys(
    msg_hwnd: HWND,
    registered_hotkeys: &mut std::collections::HashMap<i32, String>,
) {
    for hk_id in registered_hotkeys.keys().copied() {
        unsafe {
            let _ = UnregisterHotKey(msg_hwnd, hk_id);
        }
    }
    registered_hotkeys.clear();
}

fn sync_global_hotkeys(
    msg_hwnd: HWND,
    registered_hotkeys: &mut std::collections::HashMap<i32, String>,
    enabled: bool,
    bindings: Vec<ui::channel::HotkeyBinding>,
) -> Vec<(String, String, bool)> {
    unregister_all_hotkeys(msg_hwnd, registered_hotkeys);
    let mut statuses = Vec::with_capacity(bindings.len());
    if !enabled {
        for b in bindings {
            statuses.push((b.profile_id, b.display_text, false));
        }
        return statuses;
    }
    for (idx, b) in bindings.into_iter().enumerate() {
        let hk_id = (idx as i32) + 1;
        let mods = HOT_KEY_MODIFIERS(b.modifiers | MOD_NOREPEAT.0);
        let ok = unsafe { RegisterHotKey(msg_hwnd, hk_id, mods, b.virtual_key) }.is_ok();
        if ok {
            registered_hotkeys.insert(hk_id, b.profile_id.clone());
        }
        statuses.push((b.profile_id, b.display_text, ok));
    }
    statuses
}

fn run_headless() -> Result<(), String> {
    let wakeup = unsafe {
        windows::Win32::System::Threading::CreateEventW(None, true, false, None)
            .map_err(|e| format!("CreateEventW failed: {e}"))?
    };
    let (_sender, cmd_rx, evt_tx, _evt_rx) = ui::channel::create_engine_channels(wakeup);
    let res = run_engine_inner(cmd_rx, evt_tx, wakeup.0 as usize);
    if !wakeup.0.is_null() {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(wakeup);
        }
    }
    res
}

fn run_monolith(start_minimized: bool) -> Result<(), String> {
    let instance_mutex = unsafe {
        CreateMutexW(None, false, w!("Local\\OpenAnimaCoreSingleInstance"))
    };
    if let Ok(mutex_handle) = &instance_mutex {
        let err = unsafe { windows::Win32::Foundation::GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            if let Some(mut client) = ipc::connect_client(500) {
                let req = proto::Request {
                    id: 1,
                    cmd: "ui.show".to_string(),
                    params: serde_json::Value::Null,
                };
                let _ = client.request(&req);
            }
            unsafe {
                let _ = CloseHandle(*mutex_handle);
            }
            return Ok(());
        }
    }

    let wakeup = unsafe {
        windows::Win32::System::Threading::CreateEventW(None, true, false, None)
            .map_err(|e| format!("CreateEventW failed: {e}"))?
    };
    let wakeup_raw = wakeup.0 as usize;
    let (gui_tx, cmd_rx, evt_tx, evt_rx) = ui::channel::create_engine_channels(wakeup);

    let engine_thread = std::thread::Builder::new()
        .name("openanima-engine".to_string())
        .spawn(move || {
            if let Err(e) = run_engine_inner(cmd_rx, evt_tx, wakeup_raw) {
                eprintln!("Engine thread error: {e}");
            }
        })
        .map_err(|e| format!("Failed to spawn engine thread: {e}"))?;

    let gui_res = ui::run_monolith_gui(gui_tx.clone(), evt_rx, start_minimized);
    let _ = gui_tx.send(ui::channel::EngineCommand::Quit);
    if let Err(e) = gui_res {
        eprintln!("OpenAnima GUI error: {e}");
    }

    let _ = engine_thread.join();
    if !wakeup.0.is_null() {
        unsafe {
            let _ = CloseHandle(wakeup);
        }
    }
    if let Ok(mutex_handle) = instance_mutex {
        if !mutex_handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(mutex_handle);
            }
        }
    }
    Ok(())
}

fn drain_engine_commands(
    core: &mut Core,
    rx: &crossbeam_channel::Receiver<ui::channel::EngineCommand>,
    _evt_tx: &crossbeam_channel::Sender<ui::channel::EngineEvent>,
    msg_hwnd: HWND,
    registered_hotkeys: &mut std::collections::HashMap<i32, String>,
) {
    loop {
        let cmd = match rx.try_recv() {
            Ok(cmd) => cmd,
            Err(crossbeam_channel::TryRecvError::Empty) => break,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                core.quit = true;
                break;
            }
        };
        match cmd {
            ui::channel::EngineCommand::Play { params, reply } => {
                let hex_color = format!(
                    "#{:02X}{:02X}{:02X}",
                    params.chroma_color[0], params.chroma_color[1], params.chroma_color[2]
                );
                let tolerance_f = (params.chroma_tolerance as f64) / 100.0;
                let req = proto::Request {
                    id: 1,
                    cmd: "overlay.play".to_string(),
                    params: serde_json::json!({
                        "path": params.file_path.to_string_lossy(),
                        "x": params.x,
                        "y": params.y,
                        "fps": params.fps,
                        "alpha": params.alpha,
                        "scale": params.scale,
                        "smooth": params.smooth,
                        "always_on_top": params.always_on_top,
                        "click_through": params.click_through,
                        "physics": params.physics,
                        "bouncy": params.bouncy,
                        "chroma_key": params.chroma_enabled,
                        "chroma_color": hex_color,
                        "chroma_tolerance": tolerance_f,
                        "chroma_contiguous": params.chroma_contiguous,
                        "chroma_feather": (params.chroma_feather as f64) / 100.0,
                        "label": params.label,
                    }),
                };
                let resp = core.dispatch(&req);
                let result = if resp.ok {
                    resp.result
                        .and_then(|v| v.get("overlay_id").and_then(|id| id.as_u64()))
                        .ok_or_else(|| "Failed to get overlay id".to_string())
                } else {
                    Err(resp.error.unwrap_or_else(|| "Unknown error".to_string()))
                };
                let _ = reply.send(result);
            }
            ui::channel::EngineCommand::PlayPet { params, reply } => {
                let hex_color = format!(
                    "#{:02X}{:02X}{:02X}",
                    params.chroma_color[0], params.chroma_color[1], params.chroma_color[2]
                );
                let tolerance_f = (params.chroma_tolerance as f64) / 100.0;
                let req = proto::Request {
                    id: 1,
                    cmd: "pet.play".to_string(),
                    params: serde_json::json!({
                        "path": params.file_path.to_string_lossy(),
                        "x": params.x,
                        "y": params.y,
                        "alpha": params.alpha,
                        "scale": params.scale,
                        "smooth": params.smooth,
                        "always_on_top": params.always_on_top,
                        "click_through": params.click_through,
                        "bouncy": params.bouncy,
                        "unique_enabled": params.unique_enabled,
                        "chroma_key": params.chroma_enabled,
                        "chroma_color": hex_color,
                        "chroma_tolerance": tolerance_f,
                        "chroma_contiguous": params.chroma_contiguous,
                        "chroma_feather": (params.chroma_feather as f64) / 100.0,
                        "label": params.label,
                    }),
                };
                let resp = core.dispatch(&req);
                let result = if resp.ok {
                    resp.result
                        .and_then(|v| v.get("overlay_id").and_then(|id| id.as_u64()))
                        .ok_or_else(|| "Failed to get pet overlay id".to_string())
                } else {
                    Err(resp.error.unwrap_or_else(|| "Unknown error".to_string()))
                };
                let _ = reply.send(result);
            }
            ui::channel::EngineCommand::SetPetUnique { overlay_id, enabled } => {
                let req = proto::Request {
                    id: 15,
                    cmd: "pet.set_unique".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "enabled": enabled }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::ListPetStates { reply } => {
                let states: Vec<(u64, String)> = core
                    .overlays
                    .ids()
                    .into_iter()
                    .filter_map(|id| {
                        let o = core.overlays.get(id)?;
                        let st = o.pet.as_ref()?.state.display_upper().to_string();
                        Some((id, st))
                    })
                    .collect();
                let _ = reply.send(states);
            }
            ui::channel::EngineCommand::Stop { overlay_id } => {
                let req = proto::Request {
                    id: 2,
                    cmd: "overlay.stop".to_string(),
                    params: serde_json::json!({ "id": overlay_id }),
                };
                core.dispatch(&req);
                core.prune_unused_media();
                crate::app::trim_working_set();
            }
            ui::channel::EngineCommand::SetPosition { overlay_id, x, y } => {
                let req = proto::Request {
                    id: 3,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "x": x, "y": y }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetScale { overlay_id, scale } => {
                let req = proto::Request {
                    id: 4,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "scale": scale }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetFps { overlay_id, fps } => {
                let req = proto::Request {
                    id: 5,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "fps": fps }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetSmooth { overlay_id, smooth } => {
                let req = proto::Request {
                    id: 6,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "smooth": smooth }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetAlpha { overlay_id, alpha } => {
                let req = proto::Request {
                    id: 7,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "alpha": alpha }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetTopmost { overlay_id, always_on_top } => {
                let req = proto::Request {
                    id: 8,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "always_on_top": always_on_top }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetClickThrough { overlay_id, click_through } => {
                let req = proto::Request {
                    id: 9,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "click_through": click_through }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetPhysics { overlay_id, physics } => {
                let req = proto::Request {
                    id: 10,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "physics": physics }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetBouncy { overlay_id, bouncy } => {
                let req = proto::Request {
                    id: 11,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({ "id": overlay_id, "bouncy": bouncy }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::SetChroma { overlay_id, enabled, color, tolerance, contiguous, feather } => {
                let hex_color = format!("#{:02X}{:02X}{:02X}", color[0], color[1], color[2]);
                let tolerance_f = (tolerance as f64) / 100.0;
                let feather_f = (feather as f64) / 100.0;
                let req = proto::Request {
                    id: 12,
                    cmd: "overlay.set".to_string(),
                    params: serde_json::json!({
                        "id": overlay_id,
                        "chroma_key": enabled,
                        "chroma_color": hex_color,
                        "chroma_tolerance": tolerance_f,
                        "chroma_contiguous": contiguous,
                        "chroma_feather": feather_f,
                    }),
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::HideAll => {
                let req = proto::Request {
                    id: 13,
                    cmd: "overlay.hide_all".to_string(),
                    params: serde_json::Value::Null,
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::ShowAll => {
                let req = proto::Request {
                    id: 14,
                    cmd: "overlay.show_all".to_string(),
                    params: serde_json::Value::Null,
                };
                core.dispatch(&req);
            }
            ui::channel::EngineCommand::ListOverlays { reply } => {
                let ids = core.overlays.ids();
                let _ = reply.send(ids);
            }
            ui::channel::EngineCommand::SyncHotkeys { enabled, bindings, reply } => {
                let statuses = sync_global_hotkeys(msg_hwnd, registered_hotkeys, enabled, bindings);
                let _ = reply.send(statuses);
            }
            ui::channel::EngineCommand::TriggerLoad { dir, reply } => {
                #[cfg(feature = "triggers")]
                let res = core.triggers.load_pack(&dir);
                #[cfg(not(feature = "triggers"))]
                let res: Result<String, String> = {
                    let _ = dir;
                    Err("Triggers feature is disabled".into())
                };
                let _ = reply.send(res);
            }
            ui::channel::EngineCommand::TriggerStart { id, reply } => {
                #[cfg(feature = "triggers")]
                let res = core.triggers.start(&id);
                #[cfg(not(feature = "triggers"))]
                let res: Result<(), String> = {
                    let _ = id;
                    Err("Triggers feature is disabled".into())
                };
                let _ = reply.send(res);
            }
            ui::channel::EngineCommand::TriggerStop { id } => {
                #[cfg(feature = "triggers")]
                core.triggers.stop(&id);
                #[cfg(not(feature = "triggers"))]
                let _ = id;
            }
            ui::channel::EngineCommand::TriggerRemove { id } => {
                #[cfg(feature = "triggers")]
                core.triggers.remove_pack(&id);
                #[cfg(not(feature = "triggers"))]
                let _ = id;
            }
            ui::channel::EngineCommand::TriggerPollStates { reply } => {
                #[cfg(feature = "triggers")]
                let list: Vec<(String, bool, bool, f32)> = core
                    .triggers
                    .pack_ids()
                    .into_iter()
                    .map(|id| {
                        let running = core.triggers.is_running(&id);
                        let active = core.triggers.is_active(&id);
                        let score = core.triggers.score(&id);
                        (id, running, active, score)
                    })
                    .collect();
                #[cfg(not(feature = "triggers"))]
                let list: Vec<(String, bool, bool, f32)> = Vec::new();
                let _ = reply.send(list);
            }
            ui::channel::EngineCommand::SetUiActive(active) => {
                if !active {
                    core.prune_unused_media();
                    crate::app::trim_working_set();
                }
            }
            ui::channel::EngineCommand::Quit => {
                core.quit = true;
            }
        }
    }
}

/// Answers every pending IPC request on the message-loop thread.
fn drain_commands(core: &mut Core, server: &Arc<ipc::IpcServer>) {
    while let Ok(command) = server.commands.try_recv() {
        match command {
            ipc::Command::Request { req, reply } => {
                let response = core.dispatch(&req);
                let _ = reply.send(response);
            }
            ipc::Command::Broadcast(event) => {
                server.broadcast(event);
            }
        }
    }
}

/// Advances the trigger engine and notifies clients about fired triggers.
#[cfg(feature = "triggers")]
fn tick_triggers(core: &mut Core, server: &Arc<ipc::IpcServer>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let outcomes = core.triggers.tick(now);
    for outcome in outcomes {
        if outcome.fired {
            server.broadcast(proto::Event::new(
                "trigger.fired",
                serde_json::json!({
                    "id": outcome.trigger_id,
                    "score": outcome.score,
                }),
            ));
        }
    }
}
