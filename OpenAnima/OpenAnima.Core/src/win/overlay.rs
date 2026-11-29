//! Win32 overlay windows.
//!
//! Every animation is a top-level layered window rendered with
//! `UpdateLayeredWindow` (32-bit premultiplied BGRA). That gives us:
//!   * true per-pixel alpha,
//!   * click-through via `WS_EX_TRANSPARENT`,
//!   * always-on-top without activating the window (`WS_EX_NOACTIVATE`),
//!   * and â€” most importantly â€” many overlays inside a *single* process,
//!     instead of one interpreter per animation.
//!
//! All window state lives on the thread that owns the message loop.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU8, AtomicU16, AtomicU64, Ordering};
use std::sync::Arc;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetMonitorInfoW, HBRUSH, HBITMAP,
    HDC, HGDIOBJ, MonitorFromPoint, MonitorFromWindow, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetForegroundWindow, GetSystemMetrics, GetWindowLongPtrW,
    GetWindowRect, RegisterClassW, SetWindowLongPtrW, SetWindowPos,
    UpdateLayeredWindow, HICON, HWND_NOTOPMOST, HWND_TOPMOST, SM_CXSCREEN, SM_CYSCREEN,
    SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SWP_HIDEWINDOW,
    SWP_NOREDRAW,
    ULW_ALPHA, WINDOW_EX_STYLE, WNDCLASS_STYLES, WM_DESTROY, WM_NCHITTEST, WM_MOVE,
    WM_ENTERSIZEMOVE, WM_EXITSIZEMOVE, WM_MOUSEWHEEL, LoadCursorW, IDC_ARROW, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOPMOST,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE, GWLP_USERDATA, GWL_EXSTYLE,
    GetCursorPos, PostMessageW, RegisterWindowMessageW, SetForegroundWindow, ShowWindow,
    FindWindowW, SW_HIDE, SW_RESTORE, SW_SHOWNOACTIVATE, WM_CONTEXTMENU,
    WM_NCRBUTTONDOWN, WM_NCRBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP,
    GetClassNameW, GetDesktopWindow, GetShellWindow, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, GWL_STYLE, WS_CAPTION,
};

use crate::media::{ChromaKeyConfig, FrameProvider, FrameSet};

/// Diagnostics: set `OPENANIMA_CORE_PRESENT=0` to skip the actual blit, or
/// `OPENANIMA_CORE_TOPMOST=0` to skip re-asserting the always-on-top flag.
/// Both exist so a memory regression can be attributed to a single stage.
fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|value| value != "0" && !value.eq_ignore_ascii_case("false"))
        .unwrap_or(true)
}

fn presenting_enabled() -> bool {
    use std::sync::OnceLock;
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| env_flag("OPENANIMA_CORE_PRESENT") && env_flag("ANIMA_CORE_PRESENT"))
}

fn topmost_enabled() -> bool {
    use std::sync::OnceLock;
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| env_flag("OPENANIMA_CORE_TOPMOST") && env_flag("ANIMA_CORE_TOPMOST"))
}

/// Row order of the DIB used as the `UpdateLayeredWindow` source.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DibOrientation {
    /// `biHeight` is negative, so the rows are stored top-down.
    TopDown,
    /// `biHeight` is positive, so the rows are stored bottom-up.
    BottomUp,
}

fn dib_orientation() -> DibOrientation {
    use std::sync::OnceLock;
    static ORIENTATION: OnceLock<DibOrientation> = OnceLock::new();
    *ORIENTATION.get_or_init(|| {
        match std::env::var("ANIMA_CORE_DIB").as_deref() {
            Ok("bottomup") | Ok("bottom-up") => DibOrientation::BottomUp,
            _ => DibOrientation::TopDown,
        }
    })
}

/// Computes target pixel dimensions from raw dimensions, screen height and scale percentage.
/// Scale is expressed as a fraction of screen height (e.g. 0.20 = 20% of screen height).
pub fn compute_dimensions(raw_w: u32, raw_h: u32, screen_h: i32, scale: f64) -> (i32, i32) {
    let screen_h = screen_h.max(480);
    let scale = scale.clamp(0.01, 10.0);
    let target_h = (screen_h as f64 * scale).round().clamp(16.0, 2560.0) as i32;
    let aspect = (raw_w as f64) / (raw_h.max(1) as f64);
    let target_w = (target_h as f64 * aspect).round().clamp(16.0, 2560.0) as i32;
    (target_w, target_h)
}

/// Diagnostics: `ANIMA_CORE_BLIT=0` skips the copy into the DIB,
/// `ANIMA_CORE_TICK=0` skips the whole presentation tick.
fn blit_enabled() -> bool {
    use std::sync::OnceLock;
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| env_flag("ANIMA_CORE_BLIT"))
}

fn tick_enabled() -> bool {
    use std::sync::OnceLock;
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| env_flag("ANIMA_CORE_TICK"))
}

/// Headless mode: no window is created at all. Used for decoding and
/// profiling on a live desktop without touching the compositor.
fn headless_enabled() -> bool {
    use std::sync::OnceLock;
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| {
        std::env::var("ANIMA_CORE_HEADLESS")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    })
}

static CONTEXT_MENU_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct ContextMenuGuard;
impl Drop for ContextMenuGuard {
    fn drop(&mut self) {
        CONTEXT_MENU_OPEN.store(false, Ordering::Release);
    }
}

/// Atom of the registered overlay window class.
static CLASS_ATOM: AtomicU16 = AtomicU16::new(0);

/// Number of frames pushed to the screen since start-up.
pub static FRAMES_PRESENTED: AtomicU64 = AtomicU64::new(0);

/// Identifier of an overlay, unique for the lifetime of the process.
pub type OverlayId = u64;

/// Registry that maps a window handle to its overlay id. The mapping is
/// mirrored into `GWLP_USERDATA` so the window proc can find the overlay
/// without taking a lock on every message.
/// Global handle to the overlay manager, so the window proc can reach it.
/// Set once during startup, before any window is created.
static MANAGER: AtomicPtr<OverlayManager> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static IN_PROGRAMMATIC_MOVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn with_programmatic_update<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    IN_PROGRAMMATIC_MOVE.with(|flag| {
        flag.set(true);
        let res = f();
        flag.set(false);
        res
    })
}

static LANG_OVERRIDE: AtomicU8 = AtomicU8::new(0);

extern "system" {
    fn GetUserDefaultUILanguage() -> u16;
}

pub fn set_core_language(lang: &str) {
    if lang.eq_ignore_ascii_case("ru") {
        LANG_OVERRIDE.store(2, Ordering::Release);
    } else {
        LANG_OVERRIDE.store(1, Ordering::Release);
    }
}

pub fn is_russian_locale() -> bool {
    let override_val = LANG_OVERRIDE.load(Ordering::Acquire);
    if override_val == 1 {
        return false;
    }
    if override_val == 2 {
        return true;
    }
    unsafe {
        let lang_id = GetUserDefaultUILanguage();
        (lang_id & 0x3FF) == 0x19
    }
}

/// Publishes the manager to the window proc.
///
/// # Safety
/// The manager must outlive every window created from it and must not be
/// moved while it is registered.
pub unsafe fn set_manager(manager: *mut OverlayManager) {
    MANAGER.store(manager, Ordering::Release);
}

pub fn get_desktop_workarea() -> RECT {
    let mut rc = RECT::default();
    unsafe {
        let ok = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut rc as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if ok.is_ok() && rc.right > rc.left && rc.bottom > rc.top {
            return rc;
        }
        RECT {
            left: 0,
            top: 0,
            right: GetSystemMetrics(SM_CXSCREEN),
            bottom: GetSystemMetrics(SM_CYSCREEN),
        }
    }
}

pub fn get_desktop_workarea_for_hwnd(hwnd: HWND) -> RECT {
    if !hwnd.0.is_null() {
        unsafe {
            let hmonitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if !hmonitor.0.is_null() {
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmonitor, &mut info).as_bool() {
                    let rc = info.rcWork;
                    if rc.right > rc.left && rc.bottom > rc.top {
                        return rc;
                    }
                }
            }
        }
    }
    get_desktop_workarea()
}

/// Dynamic pet physics state: gravity, mouse toss momentum, and springy bounce.
#[derive(Clone, Debug)]
pub struct PetPhysics {
    pub enabled: bool,
    pub bouncy: bool,
    pub vx: f64,
    pub vy: f64,
    pub exact_x: f64,
    pub exact_y: f64,
    pub is_dragging: bool,
    pub last_drag_x: i32,
    pub last_drag_y: i32,
    pub last_drag_time: std::time::Instant,
    pub is_grounded: bool,
    pub last_tick: std::time::Instant,
    pub spring_amp: f64,
    pub spring_phase: f64,
}

impl Default for PetPhysics {
    fn default() -> Self {
        Self {
            enabled: false, // OFF by default as requested!
            bouncy: true,  // When physics is turned on, spring bounce is enabled by default (toggleable)
            vx: 0.0,
            vy: 0.0,
            exact_x: 0.0,
            exact_y: 0.0,
            is_dragging: false,
            last_drag_x: 0,
            last_drag_y: 0,
            last_drag_time: std::time::Instant::now(),
            is_grounded: false,
            last_tick: std::time::Instant::now(),
            spring_amp: 0.0,
            spring_phase: 0.0,
        }
    }
}

/// A single on-screen animation.
pub struct Overlay {
    #[allow(dead_code)]
    pub id: OverlayId,
    pub hwnd: HWND,
    pub provider: FrameProvider,
    pub native_width: u32,
    pub native_height: u32,
    pub total_frames: usize,
    pub source: String,
    pub x: i32,
    pub y: i32,
    pub last_presented_x: i32,
    pub last_presented_y: i32,
    pub scale: f64,
    pub smooth: bool,
    pub flip_x: bool,
    pub physics: PetPhysics,
    pub pet: Option<crate::pet::PetRuntime>,
    pub fx_dx: i32,
    pub fx_dy: i32,
    pub fx_alpha_mul: f32,
    pub perched_on_window: bool,
    pub cached_fg_rect: Option<RECT>,
    pub last_env_probe: std::time::Instant,
    pub last_perch_hop: std::time::Instant,
    pub chroma: ChromaKeyConfig,
    pub screen_h: i32,
    pub alpha: f32,
    pub always_on_top: bool,
    pub click_through: bool,
    pub visible: bool,
    #[allow(dead_code)]
    pub timer: usize,
    pub base_interval_ms: u32,
    pub current_interval_ms: u32,
    pub label: String,
    pub next_due: std::time::Instant,

    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: i32,
    height: i32,
    row_bytes: usize,
    bottom_up: bool,
    /// True when no window was created (headless mode).
    virtual_only: bool,
}

impl Overlay {
    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    #[allow(dead_code)]
    pub fn index(&self) -> usize {
        self.provider.frame_index()
    }

    pub fn update_timer_speed(&mut self) {
        // Ticking is driven centrally by the high-resolution thread timer in the main message loop.
    }

    pub fn set_physics(&mut self, enabled: bool) {
        self.physics.enabled = enabled;
        if enabled {
            self.physics.is_grounded = false;
            self.physics.is_dragging = false;
            self.physics.vx = 0.0;
            self.physics.vy = 0.0;
            self.physics.exact_x = self.x as f64;
            self.physics.exact_y = self.y as f64;
            self.physics.spring_amp = 0.0;
            self.physics.spring_phase = 0.0;
            self.physics.last_tick = std::time::Instant::now();
        } else {
            self.physics.is_grounded = true;
            self.physics.spring_amp = 0.0;
        }
        self.update_timer_speed();
    }

    pub fn set_bouncy(&mut self, bouncy: bool) {
        self.physics.bouncy = bouncy;
        if !bouncy {
            self.physics.spring_amp = 0.0;
        }
    }

    pub fn set_chroma(&mut self, config: ChromaKeyConfig) {
        if self.chroma == config {
            return;
        }
        self.chroma = config;
        self.present();
    }

    pub fn apply_pet_state(&mut self, state: crate::pet::PetStateKind) {
        let Some(ref pet) = self.pet else { return };
        let frames = pet.pack.frames_for(state);
        let fps_ov = pet.pack.fps_overrides.get(&state).copied();
        let new_provider = FrameProvider::from_frames(frames);
        let new_native_w = new_provider.width();
        let new_native_h = new_provider.height();
        let new_total = new_provider.total_frames();
        if let Some(fps) = fps_ov {
            self.base_interval_ms = (1000 / fps.max(1)).max(1) as u32;
        }

        self.provider = new_provider;
        self.total_frames = new_total;
        self.native_width = new_native_w;
        self.native_height = new_native_h;
        let initial_delay = self.provider.current_frame().delay_ms.max(16) as u64;
        self.next_due = std::time::Instant::now() + std::time::Duration::from_millis(initial_delay);

        if !self.virtual_only {
            let (new_w, new_h) = compute_dimensions(new_native_w, new_native_h, self.screen_h, self.scale);
            if (new_w != self.width || new_h != self.height) && self.recreate_dib(new_w, new_h) {
                let dh = new_h - self.height;
                self.y -= dh;
                self.physics.exact_y = self.y as f64;
                self.width = new_w;
                self.height = new_h;
                self.row_bytes = (new_w as usize) * 4;
                with_programmatic_update(|| unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        self.x + self.fx_dx,
                        self.y + self.fx_dy,
                        self.width,
                        self.height,
                        SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                    );
                });
            }
        }
        self.present();
    }

    pub fn set_pet_unique(&mut self, enabled: bool) {
        if let Some(ref mut pet) = self.pet {
            pet.unique_enabled = enabled;
            if !enabled {
                self.fx_dx = 0;
                self.fx_dy = 0;
                self.fx_alpha_mul = 1.0;
                if !self.virtual_only {
                    with_programmatic_update(|| unsafe {
                        let _ = SetWindowPos(
                            self.hwnd,
                            None,
                            self.x,
                            self.y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    });
                }
            }
            self.present();
        }
    }

    fn has_adjacent_monitor(
        cur_mon: windows::Win32::Graphics::Gdi::HMONITOR,
        test_x: i32,
        test_y: i32,
    ) -> bool {
        unsafe {
            let pt = POINT { x: test_x, y: test_y };
            let mon = MonitorFromPoint(pt, windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONULL);
            !mon.0.is_null() && mon != cur_mon
        }
    }

    #[allow(dead_code)]
    #[inline(always)]
    pub fn rebuild_frames(&mut self) {
        // Zero-copy: Chroma Key is applied in-place during present()
    }

    fn sample_pet_env(&mut self, min_y: i32, max_y: i32) -> crate::pet::PetEnvInput {
        let mut cursor_dx = 0.0;
        let mut cursor_dy = 0.0;
        let mut cursor_dist = f64::MAX;
        let mut has_cursor = false;

        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            let cx = self.x + self.width / 2;
            let cy = self.y + self.height / 2;
            cursor_dx = (pt.x - cx) as f64;
            cursor_dy = (pt.y - cy) as f64;
            cursor_dist = cursor_dx.hypot(cursor_dy);
            has_cursor = true;
        }

        let track_win = self
            .pet
            .as_ref()
            .is_some_and(|p| p.needs_active_window_tracking());
        if track_win {
            if self.last_env_probe.elapsed() >= std::time::Duration::from_millis(80) {
                self.last_env_probe = std::time::Instant::now();
                self.cached_fg_rect = get_external_foreground_window_rect(self.hwnd)
                    .and_then(|(r, is_fs)| {
                        let w = r.right - r.left;
                        let target_y = r.top - self.height;
                        if !is_fs
                            && w >= self.width + 20
                            && target_y >= min_y + 4
                            && target_y < max_y - 8
                        {
                            Some(r)
                        } else {
                            None
                        }
                    });
            }
        } else {
            self.cached_fg_rect = None;
            self.perched_on_window = false;
        }

        crate::pet::PetEnvInput {
            cursor_dx,
            cursor_dy,
            cursor_dist,
            has_cursor,
            active_window_available: self.cached_fg_rect.is_some(),
            on_active_window: self.perched_on_window,
        }
    }

    pub fn tick_physics(&mut self, dt: f64) {
        if !self.visible || (!self.physics.enabled && self.pet.is_none()) || CONTEXT_MENU_OPEN.load(Ordering::Acquire) {
            return;
        }

        if self.physics.is_dragging {
            self.perched_on_window = false;
            if let Some(ref mut pet) = self.pet {
                let env = crate::pet::PetEnvInput::default();
                let res = pet.step(dt, true, false, 0.0, 0.0, false, false, &env);
                self.fx_alpha_mul = pet.fx_alpha_mul;
                if let Some(st) = res.new_state {
                    self.apply_pet_state(st);
                }
            }
            return;
        }

        let work = get_desktop_workarea_for_hwnd(self.hwnd);
        let min_x = work.left;
        let max_x = (work.right - self.width).max(min_x);
        let min_y = work.top;
        let max_y = (work.bottom - self.height).max(min_y);
        let test_y = (self.y + self.height / 2).clamp(work.top, (work.bottom - 1).max(work.top));
        let (cur_mon, cur_mon_rect) = unsafe {
            let cur = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let rect = if !cur.0.is_null() && GetMonitorInfoW(cur, &mut info).as_bool() {
                info.rcMonitor
            } else {
                work
            };
            (cur, rect)
        };

        let env = if self.pet.is_some() {
            self.sample_pet_env(min_y, max_y)
        } else {
            crate::pet::PetEnvInput::default()
        };

        // Determine active ground surface (foreground window top edge if perched, else taskbar)
        let mut surf_min_x = min_x;
        let mut surf_max_x = max_x;
        let mut surf_floor_y = max_y;
        if self.perched_on_window {
            if let Some(fg) = self.cached_fg_rect {
                let win_floor = (fg.top - self.height).clamp(min_y, max_y);
                let win_min_x = fg.left.max(min_x);
                let win_max_x = (fg.right - self.width).min(max_x);
                if win_max_x >= win_min_x
                    && self.x >= fg.left - self.width / 2
                    && self.x <= fg.right - self.width / 2
                    && (self.y - win_floor).abs() <= 24
                {
                    surf_min_x = win_min_x;
                    surf_max_x = win_max_x;
                    surf_floor_y = win_floor;
                } else {
                    self.perched_on_window = false;
                    self.physics.is_grounded = false;
                }
            } else {
                self.perched_on_window = false;
                self.physics.is_grounded = false;
            }
        }

        if self.physics.is_grounded {
            let mut target_y = surf_floor_y;
            let mut y_from_spring = false;

            if self.physics.bouncy && self.physics.spring_amp > 0.3 {
                self.physics.spring_phase += 28.0 * dt;
                self.physics.spring_amp *= (1.0 - 9.0 * dt).max(0.0);
                let bounce_lift = (self.physics.spring_phase.sin().abs()) * self.physics.spring_amp;
                target_y = (surf_floor_y as f64 - bounce_lift).round() as i32;
                self.physics.exact_y = target_y as f64;
                y_from_spring = true;
            } else {
                self.physics.spring_amp = 0.0;
                if self.y < surf_floor_y - 2 {
                    self.physics.is_grounded = false;
                    self.physics.vy = 0.0;
                } else if self.y != surf_floor_y {
                    self.y = surf_floor_y;
                    self.physics.exact_y = surf_floor_y as f64;
                }
                if self.current_interval_ms != self.base_interval_ms {
                    self.update_timer_speed();
                }
            }

            if self.pet.is_some() {
                let has_left = !self.perched_on_window
                    && Self::has_adjacent_monitor(cur_mon, cur_mon_rect.left - 10, test_y);
                let has_right = !self.perched_on_window
                    && Self::has_adjacent_monitor(cur_mon, cur_mon_rect.right + 10, test_y);
                let hit_left = self.physics.exact_x <= (surf_min_x as f64 + 1.0) && !has_left;
                let hit_right = self.physics.exact_x >= (surf_max_x as f64 - 1.0) && !has_right;

                let (res, fx_dx, fx_dy, fx_alpha) = {
                    let pet = self.pet.as_mut().unwrap();
                    let r = pet.step(dt, false, true, self.physics.vx, self.physics.vy, hit_left, hit_right, &env);
                    (r, pet.fx_dx, pet.fx_dy, pet.fx_alpha_mul)
                };

                self.physics.exact_x += res.move_x_delta;
                if !has_left && self.physics.exact_x < surf_min_x as f64 {
                    self.physics.exact_x = surf_min_x as f64;
                }
                if !has_right && self.physics.exact_x > surf_max_x as f64 {
                    self.physics.exact_x = surf_max_x as f64;
                }

                if res.request_drop_window && self.perched_on_window {
                    self.perched_on_window = false;
                    self.physics.is_grounded = false;
                    self.physics.vy = 40.0;
                } else if let Some(vy_jump) = res.trigger_jump_vy {
                    self.perched_on_window = false;
                    if res.move_x_delta.abs() > 0.01 && dt > 0.0001 {
                        self.physics.vx = (res.move_x_delta / dt).clamp(-500.0, 500.0);
                    }
                    self.physics.vy = vy_jump;
                    self.physics.is_grounded = false;
                } else if res.request_perch_window && !self.perched_on_window {
                    if let Some(fg) = self.cached_fg_rect {
                        let win_floor = (fg.top - self.height).clamp(min_y, max_y);
                        let dist_up = (self.y - win_floor) as f64;
                        let inside_x = self.x + self.width / 2 >= fg.left && self.x + self.width / 2 <= fg.right;
                        if inside_x && dist_up > 16.0 && self.last_perch_hop.elapsed() >= std::time::Duration::from_secs(4) {
                            self.last_perch_hop = std::time::Instant::now();
                            let hop_vy = -(2.0 * 2200.0 * (dist_up + 36.0)).sqrt().clamp(450.0, 1450.0);
                            self.physics.vy = hop_vy;
                            self.physics.is_grounded = false;
                        }
                    }
                }

                let mut need_present = false;
                if let Some(flip) = res.desired_flip_x {
                    if self.flip_x != flip {
                        self.flip_x = flip;
                        need_present = true;
                    }
                }
                if (self.fx_alpha_mul - fx_alpha).abs() > 0.015 {
                    self.fx_alpha_mul = fx_alpha;
                    need_present = true;
                }

                self.x = self.physics.exact_x.round() as i32;
                if y_from_spring {
                    self.y = target_y;
                }
                self.fx_dx = fx_dx;
                self.fx_dy = fx_dy;

                if let Some(st) = res.new_state {
                    self.apply_pet_state(st);
                } else if need_present {
                    self.present();
                }

                let draw_x = self.x + self.fx_dx;
                let draw_y = self.y + self.fx_dy;
                if draw_x != self.last_presented_x || draw_y != self.last_presented_y {
                    self.last_presented_x = draw_x;
                    self.last_presented_y = draw_y;
                    if !self.virtual_only {
                        with_programmatic_update(|| unsafe {
                            let _ = SetWindowPos(
                                self.hwnd,
                                None,
                                draw_x,
                                draw_y,
                                0,
                                0,
                                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                            );
                        });
                    }
                }
            } else if y_from_spring && target_y != self.y {
                self.y = target_y;
                self.last_presented_y = target_y;
                if !self.virtual_only {
                    with_programmatic_update(|| unsafe {
                        let _ = SetWindowPos(
                            self.hwnd,
                            None,
                            self.x,
                            target_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    });
                }
            } else if !y_from_spring && self.y != surf_floor_y && self.physics.is_grounded {
                self.move_to(self.x, surf_floor_y);
            }
            return;
        }

        let prev_y = self.physics.exact_y;

        // Apply gravity: 2200 px/s^2, clamp to 3500 px/s terminal velocity to prevent tunneling
        self.physics.vy = (self.physics.vy + 2200.0 * dt).min(3500.0);
        // Air resistance
        self.physics.vx *= (1.0 - 0.7 * dt).max(0.0);

        self.physics.exact_x += self.physics.vx * dt;
        self.physics.exact_y += self.physics.vy * dt;

        // Bounce on left/right screen edges with multi-monitor pass-through
        let wall_restitution = if self.physics.bouncy { 0.65 } else { 0.20 };
        if self.physics.exact_x < min_x as f64 {
            let has_left_monitor = Self::has_adjacent_monitor(cur_mon, cur_mon_rect.left - 10, test_y);
            if !has_left_monitor {
                self.physics.exact_x = min_x as f64;
                if self.physics.vx < 0.0 {
                    self.physics.vx = -self.physics.vx * wall_restitution;
                }
                if self.physics.vx > 10.0
                    && self
                        .pet
                        .as_ref()
                        .map_or(true, |p| p.pack.manifest.behavior.flip_sprite_when_left)
                {
                    self.flip_x = true;
                }
            }
        } else if self.physics.exact_x > max_x as f64 {
            let has_right_monitor = Self::has_adjacent_monitor(cur_mon, cur_mon_rect.right + 10, test_y);
            if !has_right_monitor {
                self.physics.exact_x = max_x as f64;
                if self.physics.vx > 0.0 {
                    self.physics.vx = -self.physics.vx * wall_restitution;
                }
                if self.physics.vx < -10.0
                    && self
                        .pet
                        .as_ref()
                        .map_or(true, |p| p.pack.manifest.behavior.flip_sprite_when_left)
                {
                    self.flip_x = false;
                }
            }
        }

        // Ceiling clamp
        if self.physics.exact_y < min_y as f64 {
            self.physics.exact_y = min_y as f64;
            let ceiling_restitution = if self.physics.bouncy { 0.45 } else { 0.10 };
            self.physics.vy = self.physics.vy.abs() * ceiling_restitution;
        }

        // Landing on foreground active window top edge while falling downward
        let allow_perch = self.pet.as_ref().is_some_and(|p| {
            p.unique_enabled
                && (p.pack.manifest.events.perch_active_window
                    || p.pack
                        .manifest
                        .behavior_trees
                        .iter()
                        .any(|b| b.enabled && b.root.uses_active_window()))
        });
        if allow_perch && self.physics.vy > 0.0 {
            if let Some(fg) = self.cached_fg_rect {
                let win_floor = (fg.top - self.height).clamp(min_y, max_y) as f64;
                let cx = self.physics.exact_x + (self.width as f64) * 0.5;
                if cx >= fg.left as f64
                    && cx <= fg.right as f64
                    && prev_y <= win_floor + 12.0
                    && self.physics.exact_y >= win_floor
                {
                    self.physics.exact_y = win_floor;
                    self.physics.vy = 0.0;
                    self.physics.vx *= 0.3;
                    self.physics.is_grounded = true;
                    self.perched_on_window = true;
                    self.physics.spring_amp = 4.0;
                    self.physics.spring_phase = 0.0;
                }
            }
        }

        // Landing on floor (taskbar top edge) - only when moving downward
        if !self.physics.is_grounded && self.physics.exact_y >= max_y as f64 && self.physics.vy > 0.0 {
            self.physics.exact_y = max_y as f64;
            let impact_speed = self.physics.vy;

            if self.physics.bouncy {
                if impact_speed > 160.0 {
                    // Elastic rebound like a rubber spring
                    self.physics.vy = -impact_speed * 0.60;
                    self.physics.vx *= 0.75;
                    self.physics.spring_amp = (impact_speed * 0.04).clamp(3.0, 20.0);
                    self.physics.spring_phase = 0.0;
                } else {
                    // Settle on taskbar
                    self.physics.vy = 0.0;
                    self.physics.vx = 0.0;
                    self.physics.is_grounded = true;
                    if impact_speed > 30.0 {
                        self.physics.spring_amp = (impact_speed * 0.03).clamp(2.0, 8.0);
                        self.physics.spring_phase = 0.0;
                    }
                }
            } else {
                // Inelastic (bouncy = false)
                if impact_speed > 250.0 {
                    self.physics.vy = -impact_speed * 0.15;
                    self.physics.vx *= 0.4;
                } else {
                    self.physics.vy = 0.0;
                    self.physics.vx = 0.0;
                    self.physics.is_grounded = true;
                    self.physics.spring_amp = 0.0;
                }
            }
        }

        if let Some(ref mut pet) = self.pet {
            let res = pet.step(
                dt,
                false,
                self.physics.is_grounded,
                self.physics.vx,
                self.physics.vy,
                false,
                false,
                &env,
            );
            let fx_dx = pet.fx_dx;
            let fx_dy = pet.fx_dy;
            let fx_alpha = pet.fx_alpha_mul;
            self.fx_dx = fx_dx;
            self.fx_dy = fx_dy;
            let mut need_present = false;
            if (self.fx_alpha_mul - fx_alpha).abs() > 0.015 {
                self.fx_alpha_mul = fx_alpha;
                need_present = true;
            }
            if let Some(st) = res.new_state {
                self.apply_pet_state(st);
            } else if need_present {
                self.present();
            }
        }

        let new_ix = self.physics.exact_x.round() as i32;
        let new_iy = self.physics.exact_y.round() as i32;
        self.x = new_ix;
        self.y = new_iy;
        let draw_x = new_ix + self.fx_dx;
        let draw_y = new_iy + self.fx_dy;
        if draw_x != self.last_presented_x || draw_y != self.last_presented_y {
            self.last_presented_x = draw_x;
            self.last_presented_y = draw_y;
            if !self.virtual_only {
                with_programmatic_update(|| unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        draw_x,
                        draw_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                });
            }
        }

        if self.physics.is_grounded && self.physics.spring_amp <= 0.3 {
            self.update_timer_speed();
        }
    }

    /// Advances to the next frame if its delay elapsed, then repaints.
    pub fn tick(&mut self) {
        if !self.visible {
            return;
        }
        if !tick_enabled() {
            return;
        }

        let now = std::time::Instant::now();

        // 1. Physics & Pet AI update tick
        if self.physics.enabled || self.pet.is_some() {
            let dt = (now.duration_since(self.physics.last_tick).as_secs_f64()).clamp(0.001, 0.050);
            self.physics.last_tick = now;
            self.tick_physics(dt);
        }

        // 2. Animation presentation tick
        if !self.provider.is_animated() {
            return;
        }
        if now < self.next_due {
            return;
        }
        let delay = self.provider.advance().max(16) as u64;
        self.total_frames = self.provider.total_frames();
        let delay_dur = std::time::Duration::from_millis(delay);
        if now.saturating_duration_since(self.next_due) > std::time::Duration::from_millis(500) {
            self.next_due = now + delay_dur;
        } else {
            self.next_due += delay_dur;
        }
        self.present();
    }

    /// Blits the current frame into the layered window.
    pub fn present(&mut self) {
        if self.virtual_only || self.bits.is_null() {
            return;
        }
        if self.total_frames == 0 {
            return;
        }
        let frame = self.provider.current_frame();

        let needed = self.row_bytes * self.height as usize;
        unsafe {
            let dst = std::slice::from_raw_parts_mut(self.bits, needed);
            if !blit_enabled() {
                // Skip the copy, but keep the slice alive for the optimiser.
                std::hint::black_box(&dst);
            } else if frame.width as i32 == self.width && frame.height as i32 == self.height {
                if self.bottom_up {
                    for y in 0..self.height as usize {
                        let src = y * self.row_bytes;
                        let out = (self.height as usize - 1 - y) * self.row_bytes;
                        dst[out..out + self.row_bytes]
                            .copy_from_slice(&frame.bgra[src..src + self.row_bytes]);
                    }
                } else {
                    let needed_src = needed.min(frame.bgra.len());
                    dst[..needed_src].copy_from_slice(&frame.bgra[..needed_src]);
                }
            } else {
                if self.smooth {
                    crate::media::resample_bilinear_into(
                        &frame.bgra,
                        frame.width,
                        frame.height,
                        dst,
                        self.width as u32,
                        self.height as u32,
                    );
                } else {
                    crate::media::resample_nearest_into(
                        &frame.bgra,
                        frame.width,
                        frame.height,
                        dst,
                        self.width as u32,
                        self.height as u32,
                    );
                }
                if self.bottom_up {
                    let h = self.height as usize;
                    let rb = self.row_bytes;
                    for y in 0..(h / 2) {
                        let top_start = y * rb;
                        let bot_start = (h - 1 - y) * rb;
                        let (top_half, bot_half) = dst.split_at_mut(bot_start);
                        top_half[top_start..top_start + rb].swap_with_slice(&mut bot_half[..rb]);
                    }
                }
            }

            // Zero-copy in-place Chroma Key on the single DIB section slice
            if self.chroma.enabled {
                crate::media::apply_chroma_key_inplace(
                    dst,
                    self.width as usize,
                    self.height as usize,
                    &self.chroma,
                );
            }
        }

        if self.flip_x {
            unsafe {
                let pixels = std::slice::from_raw_parts_mut(self.bits as *mut u32, (self.width * self.height) as usize);
                let w = self.width as usize;
                let mid = w / 2;
                for y in 0..self.height as usize {
                    let row = &mut pixels[y * w..(y + 1) * w];
                    for x in 0..mid {
                        row.swap(x, w - 1 - x);
                    }
                }
            }
        }

        let size = SIZE { cx: self.width, cy: self.height };
        let pt_src = POINT { x: 0, y: 0 };
        let draw_x = self.x + self.fx_dx;
        let draw_y = self.y + self.fx_dy;
        let position_changed = draw_x != self.last_presented_x || draw_y != self.last_presented_y;
        let pt_dst = POINT { x: draw_x, y: draw_y };
        let ppt_dst: Option<*const POINT> = if position_changed {
            self.last_presented_x = draw_x;
            self.last_presented_y = draw_y;
            Some(&pt_dst)
        } else {
            None
        };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: ((self.alpha * self.fx_alpha_mul).clamp(0.0, 1.0) * 255.0) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };

        unsafe {
            FRAMES_PRESENTED.fetch_add(1, Ordering::Relaxed);
            if !presenting_enabled() {
                return;
            }
            let _ = UpdateLayeredWindow(
                self.hwnd,
                HDC::default(),
                ppt_dst,
                Some(&size),
                self.mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    /// Moves the overlay to an absolute screen position.
    pub fn move_to(&mut self, x: i32, y: i32) {
        self.x = x;
        self.y = y;
        self.last_presented_x = x;
        self.last_presented_y = y;
        self.physics.exact_x = x as f64;
        self.physics.exact_y = y as f64;
        if self.virtual_only {
            return;
        }
        with_programmatic_update(|| unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        });
    }

    pub fn set_alpha(&mut self, alpha: f32) {
        self.alpha = alpha.clamp(0.0, 1.0);
        if self.visible {
            self.present();
        }
    }

    pub fn set_always_on_top(&mut self, value: bool) {
        self.always_on_top = value;
        self.apply_topmost();
    }

    pub fn apply_topmost(&self) {
        if self.virtual_only || !topmost_enabled() || CONTEXT_MENU_OPEN.load(Ordering::Acquire) {
            return;
        }
        with_programmatic_update(|| unsafe {
            let cur_style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let target_topmost = self.always_on_top;
            let has_topmost = (cur_style & WS_EX_TOPMOST.0) != 0;

            if target_topmost != has_topmost {
                let new_style = if target_topmost {
                    cur_style | WS_EX_TOPMOST.0
                } else {
                    cur_style & !WS_EX_TOPMOST.0
                };
                let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, new_style as isize);
            }

            let after = if target_topmost { HWND_TOPMOST } else { HWND_NOTOPMOST };
            let _ = SetWindowPos(
                self.hwnd,
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
            );
        });
    }

    pub fn set_click_through(&mut self, value: bool) {
        self.click_through = value;
        self.apply_click_through();
    }

    pub fn apply_click_through(&self) {
        if self.virtual_only {
            return;
        }
        with_programmatic_update(|| unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let mut style = style;
            style |= WS_EX_LAYERED.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            if self.always_on_top {
                style |= WS_EX_TOPMOST.0;
            }
            if self.click_through {
                style |= WS_EX_TRANSPARENT.0;
            } else {
                style &= !WS_EX_TRANSPARENT.0;
            }
            let _ = SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style as isize);
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        });
    }

    pub fn set_visible(&mut self, value: bool) {
        self.visible = value;
        if self.virtual_only {
            return;
        }
        with_programmatic_update(|| unsafe {
            if value {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            } else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_HIDEWINDOW,
                );
            }
        });
        if value {
            self.apply_topmost();
            self.present();
        }
    }

    pub fn rescale(&mut self, new_scale: f64) {
        let new_scale = new_scale.clamp(0.01, 10.0);
        if self.virtual_only {
            self.scale = new_scale;
            return;
        }
        let work = get_desktop_workarea_for_hwnd(self.hwnd);
        let screen_h = (work.bottom - work.top).max(480);
        self.screen_h = screen_h;
        let (new_w, new_h) = compute_dimensions(
            self.native_width,
            self.native_height,
            screen_h,
            new_scale,
        );

        if new_w == self.width && new_h == self.height {
            self.scale = new_scale;
            return;
        }

        // Recreate DIB section FIRST. If allocation fails, rollback and keep existing dimensions.
        if !self.recreate_dib(new_w, new_h) {
            return;
        }

        // Keep center in place
        let delta_w = new_w - self.width;
        let delta_h = new_h - self.height;
        self.x -= delta_w / 2;
        self.y -= delta_h / 2;
        self.physics.exact_x = self.x as f64;
        self.physics.exact_y = self.y as f64;
        self.last_presented_x = self.x;
        self.last_presented_y = self.y;

        self.scale = new_scale;
        self.width = new_w;
        self.height = new_h;
        self.row_bytes = (new_w as usize) * 4;

        with_programmatic_update(|| unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                self.x,
                self.y,
                self.width,
                self.height,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        });
        self.present();
    }

    pub fn set_smooth(&mut self, smooth: bool) {
        if self.smooth == smooth {
            return;
        }
        self.smooth = smooth;
        if self.virtual_only {
            return;
        }
        self.present();
    }

    fn recreate_dib(&mut self, target_w: i32, target_h: i32) -> bool {
        unsafe {
            let bottom_up = dib_orientation() == DibOrientation::BottomUp;
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: target_w,
                    biHeight: if bottom_up { target_h } else { -target_h },
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [windows::Win32::Graphics::Gdi::RGBQUAD::default()],
            };

            let mut bits: *mut c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(
                self.mem_dc,
                &mut bmi as *mut BITMAPINFO,
                DIB_RGB_COLORS,
                &mut bits as *mut *mut c_void,
                None,
                0,
            );
            match dib {
                Ok(new_dib) if !new_dib.0.is_null() => {
                    if !self.old_obj.0.is_null() && !self.mem_dc.is_invalid() {
                        let _ = SelectObject(self.mem_dc, self.old_obj);
                    }
                    if !self.dib.0.is_null() {
                        let _ = DeleteObject(self.dib);
                    }
                    self.dib = new_dib;
                    self.old_obj = SelectObject(self.mem_dc, new_dib);
                    self.bits = bits as *mut u8;
                    true
                }
                _ => false,
            }
        }
    }

    pub fn toggle_flip_x(&mut self) {
        self.flip_x = !self.flip_x;
        self.present();
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        if self.virtual_only {
            return;
        }
        unsafe {
            if !self.hwnd.0.is_null() {
                let _ = SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                let _ = DestroyWindow(self.hwnd);
                self.hwnd = HWND::default();
            }
            if !self.mem_dc.is_invalid() {
                if !self.old_obj.0.is_null() {
                    let _ = SelectObject(self.mem_dc, self.old_obj);
                    self.old_obj = HGDIOBJ(std::ptr::null_mut());
                }
                if !self.dib.is_invalid() {
                    let _ = DeleteObject(self.dib);
                    self.dib = HBITMAP(std::ptr::null_mut());
                }
                let _ = DeleteDC(self.mem_dc);
                self.mem_dc = HDC::default();
            }
        }
    }
}

/// Owns every overlay window. Lives on the message-loop thread.
pub struct OverlayManager {
    overlays: HashMap<OverlayId, Overlay>,
    next_id: OverlayId,
    hinstance: HINSTANCE,
    pub broadcaster: Option<crate::ipc::Broadcaster>,
}

impl OverlayManager {
    pub fn new() -> Self {
        let hinstance = unsafe {
            GetModuleHandleW(None)
                .map(|m| HINSTANCE(m.0))
                .unwrap_or(HINSTANCE(std::ptr::null_mut()))
        };
        OverlayManager {
            overlays: HashMap::new(),
            next_id: 1,
            hinstance,
            broadcaster: None,
        }
    }

    pub fn set_broadcaster(&mut self, broadcaster: crate::ipc::Broadcaster) {
        self.broadcaster = Some(broadcaster);
    }

    pub fn len(&self) -> usize {
        self.overlays.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.overlays.is_empty()
    }

    pub fn get(&self, id: OverlayId) -> Option<&Overlay> {
        self.overlays.get(&id)
    }

    pub fn get_mut(&mut self, id: OverlayId) -> Option<&mut Overlay> {
        self.overlays.get_mut(&id)
    }

    pub fn ids(&self) -> Vec<OverlayId> {
        self.overlays.keys().copied().collect()
    }

    /// Creates a new overlay window showing the given animation provider.
    pub fn create(
        &mut self,
        provider: FrameProvider,
        x: i32,
        y: i32,
        fps: i32,
        scale: f64,
        smooth: bool,
        always_on_top: bool,
        click_through: bool,
        physics: bool,
        bouncy: bool,
        chroma: ChromaKeyConfig,
        label: String,
    ) -> Result<OverlayId, String> {
        ensure_class(self.hinstance)?;
        if provider.total_frames() == 0 {
            return Err("animation has no frames".into());
        }

        let id = self.next_id;
        self.next_id += 1;

        let pt = POINT { x, y };
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let screen_h = if unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
            (mi.rcWork.bottom - mi.rcWork.top).max(480)
        } else {
            unsafe { GetSystemMetrics(SM_CYSCREEN) }
        };

        let native_width = provider.width();
        let native_height = provider.height();
        let total_frames = provider.total_frames();
        let source = provider.source().to_string();

        let (width, height) = compute_dimensions(
            native_width,
            native_height,
            screen_h,
            scale,
        );

        let base_interval = (1000 / fps.max(1)).max(1) as u32;

        if headless_enabled() {
            // No window, no DIB: the frames are only decoded and cached.
            let overlay = Overlay {
                id,
                hwnd: HWND::default(),
                provider,
                native_width,
                native_height,
                total_frames,
                source,
                x,
                y,
                last_presented_x: i32::MIN,
                last_presented_y: i32::MIN,
                scale,
                smooth,
                flip_x: false,
                physics: PetPhysics {
                    enabled: physics,
                    bouncy,
                    exact_x: x as f64,
                    exact_y: y as f64,
                    ..Default::default()
                },
                pet: None,
                fx_dx: 0,
                fx_dy: 0,
                fx_alpha_mul: 1.0,
                perched_on_window: false,
                cached_fg_rect: None,
                last_env_probe: std::time::Instant::now(),
                last_perch_hop: std::time::Instant::now(),
                chroma,
                screen_h,
                alpha: 1.0,
                always_on_top,
                click_through,
                visible: true,
                timer: 0,
                base_interval_ms: base_interval,
                current_interval_ms: base_interval,
                label,
                next_due: std::time::Instant::now(),
                mem_dc: HDC::default(),
                dib: HBITMAP(std::ptr::null_mut()),
                old_obj: HGDIOBJ(std::ptr::null_mut()),
                bits: std::ptr::null_mut(),
                width,
                height,
                row_bytes: (width as usize) * 4,
                bottom_up: false,
                virtual_only: true,
            };
            self.overlays.insert(id, overlay);
            return Ok(id);
        }

        let mut ex_style: WINDOW_EX_STYLE =
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        if always_on_top {
            ex_style |= WS_EX_TOPMOST;
        }
        if click_through {
            ex_style |= WS_EX_TRANSPARENT;
        }

        let class_name = w!("AnimaCoreOverlay");
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                self.hinstance,
                None,
            )
        }
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, id as isize);
        }

        // Create the DIB used as the UpdateLayeredWindow source.
        let row_bytes = (width as usize) * 4;
        let bottom_up = dib_orientation() == DibOrientation::BottomUp;
        let mem_dc = unsafe { CreateCompatibleDC(HDC::default()) };
        if mem_dc.is_invalid() {
            unsafe { let _ = DestroyWindow(hwnd); }
            return Err("CreateCompatibleDC failed".into());
        }

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // A negative height means top-down rows, matching our frame
                // layout; a positive height means the classic bottom-up order.
                biHeight: if bottom_up { height } else { -height },
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default(); 1],
        };

        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib_res = unsafe {
            CreateDIBSection(
                mem_dc,
                &mut bmi as *mut BITMAPINFO,
                DIB_RGB_COLORS,
                &mut bits as *mut *mut c_void,
                None,
                0,
            )
        };
        let dib = match dib_res {
            Ok(d) if !d.0.is_null() => d,
            Ok(_) | Err(_) => {
                unsafe {
                    let _ = DeleteDC(mem_dc);
                    let _ = DestroyWindow(hwnd);
                }
                return Err("CreateDIBSection failed".into());
            }
        };

        let old_obj = unsafe { SelectObject(mem_dc, dib) };

        let overlay = Overlay {
            id,
            hwnd,
            provider,
            native_width,
            native_height,
            total_frames,
            source,
            x,
            y,
            last_presented_x: i32::MIN,
            last_presented_y: i32::MIN,
            scale,
            smooth,
            flip_x: false,
            physics: PetPhysics {
                enabled: physics,
                bouncy,
                exact_x: x as f64,
                exact_y: y as f64,
                ..Default::default()
            },
            pet: None,
            fx_dx: 0,
            fx_dy: 0,
            fx_alpha_mul: 1.0,
            perched_on_window: false,
            cached_fg_rect: None,
            last_env_probe: std::time::Instant::now(),
            last_perch_hop: std::time::Instant::now(),
            chroma,
            screen_h,
            alpha: 1.0,
            always_on_top,
            click_through,
            visible: true,
            timer: 0,
            base_interval_ms: base_interval,
            current_interval_ms: base_interval,
            label,
            next_due: std::time::Instant::now(),
            mem_dc,
            dib,
            old_obj,
            bits: bits as *mut u8,
            width,
            height,
            row_bytes,
            bottom_up,
            virtual_only: false,
        };

        self.overlays.insert(id, overlay);
        if let Some(overlay) = self.overlays.get_mut(&id) {
            let initial_delay = overlay.provider.current_frame().delay_ms.max(16) as u64;
            overlay.next_due = std::time::Instant::now() + std::time::Duration::from_millis(initial_delay);
            overlay.present();
            overlay.set_visible(true);
            overlay.apply_topmost();
            if overlay.physics.enabled {
                overlay.update_timer_speed();
            }
        }
        Ok(id)
    }

    /// Convenience helper to create an overlay from an in-memory FrameSet.
    #[allow(dead_code)]
    pub fn create_from_frames(
        &mut self,
        raw_frames: Arc<FrameSet>,
        x: i32,
        y: i32,
        fps: i32,
        scale: f64,
        smooth: bool,
        always_on_top: bool,
        click_through: bool,
        physics: bool,
        bouncy: bool,
        chroma: ChromaKeyConfig,
        label: String,
    ) -> Result<OverlayId, String> {
        self.create(
            FrameProvider::from_frames(raw_frames),
            x,
            y,
            fps,
            scale,
            smooth,
            always_on_top,
            click_through,
            physics,
            bouncy,
            chroma,
            label,
        )
    }

    /// Creates a desktop Pet overlay backed by a `.opanim` `PetPack` and `PetRuntime`.
    pub fn create_pet(
        &mut self,
        pack: crate::pet::PetPack,
        x: i32,
        y: i32,
        scale: f64,
        smooth: bool,
        always_on_top: bool,
        click_through: bool,
        bouncy: bool,
        unique_enabled: bool,
        chroma: ChromaKeyConfig,
        label: String,
    ) -> Result<OverlayId, String> {
        let initial_frames = pack.frames_for(crate::pet::PetStateKind::Idle);
        let initial_fps = pack
            .fps_overrides
            .get(&crate::pet::PetStateKind::Idle)
            .copied()
            .unwrap_or(12);
        let provider = FrameProvider::from_frames(initial_frames);
        let id = self.create(
            provider,
            x,
            y,
            initial_fps,
            scale,
            smooth,
            always_on_top,
            click_through,
            true,
            bouncy,
            chroma,
            label,
        )?;
        if let Some(overlay) = self.overlays.get_mut(&id) {
            overlay.pet = Some(crate::pet::PetRuntime::new(pack, unique_enabled));
        }
        Ok(id)
    }

    /// Destroys an overlay window and releases its resources.
    pub fn destroy(&mut self, id: OverlayId) {
        if let Some(_overlay) = self.overlays.remove(&id) {
            // Drop automatically releases hwnd, mem_dc, dib, old_obj, and unregisters ID
            if let Some(ref bc) = self.broadcaster {
                bc.broadcast(crate::proto::Event::new(
                    "overlay.destroyed",
                    serde_json::json!({ "overlay_id": id }),
                ));
            }
        }
    }

    pub fn destroy_all(&mut self) {
        for id in self.ids() {
            self.destroy(id);
        }
    }

    /// Advances every overlay. Called from the message loop.
    pub fn tick_all(&mut self) {
        for overlay in self.overlays.values_mut() {
            overlay.tick();
        }
    }

    /// Returns true if any visible overlay needs per-frame animation, physics, or pet AI updates.
    pub fn has_active_animation_or_physics(&self) -> bool {
        self.overlays
            .values()
            .any(|o| o.visible && (o.provider.is_animated() || o.physics.enabled || o.pet.is_some()))
    }

    /// Returns true if any visible overlay has `always_on_top` enabled.
    pub fn has_visible_topmost(&self) -> bool {
        self.overlays.values().any(|o| o.visible && o.always_on_top)
    }

    /// Re-asserts the always-on-top flag; other windows can steal the
    /// top-most position, so this runs on a slow watchdog.
    /// Yields to context/popup menus (`#32768`, `OpenAnimaPixelMenu`),
    /// Windows Shell popups (Start / Taskbar JumpList), and external fullscreen games,
    /// while staying visible over OpenAnima's own control window when `always_on_top` is enabled.
    pub fn enforce_topmost(&mut self) {
        if CONTEXT_MENU_OPEN.load(Ordering::Acquire) || !self.has_visible_topmost() {
            return;
        }
        // Yield while any Win32 context/popup menu (#32768), custom pixel menu, or shell JumpList is active
        let popup_open = unsafe {
            FindWindowW(w!("#32768"), None)
                .map(|h| !h.0.is_null() && IsWindowVisible(h).as_bool())
                .unwrap_or(false)
                || is_shell_popup_foreground()
        };
        if popup_open {
            for overlay in self.overlays.values() {
                if overlay.visible && overlay.always_on_top && !overlay.virtual_only {
                    with_programmatic_update(|| unsafe {
                        let _ = SetWindowPos(
                            overlay.hwnd,
                            HWND_NOTOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                        );
                    });
                }
            }
            return;
        }

        if is_foreground_fullscreen_external(&self.overlays) {
            return;
        }
        for overlay in self.overlays.values() {
            if overlay.visible && overlay.always_on_top {
                overlay.apply_topmost();
            }
        }
    }
}

fn is_shell_popup_foreground() -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || !IsWindowVisible(fg).as_bool() {
            return false;
        }
        let mut class_buf = [0u16; 128];
        let len = GetClassNameW(fg, &mut class_buf);
        if len <= 0 {
            return false;
        }
        let class_str = String::from_utf16_lossy(&class_buf[..len as usize]);
        matches!(
            class_str.as_str(),
            "Windows.UI.Core.CoreWindow" | "OpenAnimaPixelMenu" | "NotifyIconOverflowWindow"
        )
    }
}

fn get_external_foreground_window_rect(ignore_hwnd: HWND) -> Option<(RECT, bool)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == ignore_hwnd {
            return None;
        }

        let shell = GetShellWindow();
        let desktop = GetDesktopWindow();
        if fg == shell || fg == desktop {
            return None;
        }

        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        if pid == std::process::id() {
            return None;
        }

        if !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return None;
        }

        let mut class_buf = [0u16; 256];
        let len = GetClassNameW(fg, &mut class_buf);
        if len > 0 {
            let class_str = String::from_utf16_lossy(&class_buf[..len as usize]);
            if matches!(
                class_str.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return None;
            }
        }

        let mut rect = RECT::default();
        if GetWindowRect(fg, &mut rect).is_err() {
            return None;
        }
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        let has_caption = (style & WS_CAPTION.0) == WS_CAPTION.0;
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let is_fullscreen = if !has_caption && GetMonitorInfoW(hmon, &mut mi).as_bool() {
            rect.left <= mi.rcMonitor.left
                && rect.top <= mi.rcMonitor.top
                && rect.right >= mi.rcMonitor.right
                && rect.bottom >= mi.rcMonitor.bottom
        } else {
            false
        };
        Some((rect, is_fullscreen))
    }
}

fn is_foreground_fullscreen_external(_overlays: &HashMap<OverlayId, Overlay>) -> bool {
    matches!(get_external_foreground_window_rect(HWND::default()), Some((_, true)))
}

impl Default for OverlayManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Registers the overlay window class once per process.
fn ensure_class(hinstance: HINSTANCE) -> Result<(), String> {
    if CLASS_ATOM.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    let class_name = w!("AnimaCoreOverlay");
    let wc = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(overlay_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: HICON::default(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: HBRUSH::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
    };
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        return Err("RegisterClassW failed".into());
    }
    CLASS_ATOM.store(atom, Ordering::Release);
    Ok(())
}

const IDM_SCALE_10: usize = 101;
const IDM_SCALE_15: usize = 102;
const IDM_SCALE_20: usize = 103;
const IDM_SCALE_30: usize = 104;
const IDM_SCALE_50: usize = 105;
const IDM_SCALE_100: usize = 106;

const IDM_ALPHA_100: usize = 201;
const IDM_ALPHA_85: usize = 202;
const IDM_ALPHA_70: usize = 203;
const IDM_ALPHA_50: usize = 204;

const IDM_TOGGLE_TOPMOST: usize = 301;
const IDM_TOGGLE_FLIP: usize = 302;
const IDM_TOGGLE_CLICKTHROUGH: usize = 303;
const IDM_TOGGLE_PHYSICS: usize = 304;
const IDM_TOGGLE_BOUNCY: usize = 305;

const IDM_PET_TOGGLE_UNIQUE: usize = 320;
const IDM_PET_TOGGLE_FLEE: usize = 321;
const IDM_PET_TOGGLE_PERCH: usize = 322;
const IDM_PET_ACT_JUMP: usize = 330;
const IDM_PET_ACT_WALK: usize = 331;
const IDM_PET_ACT_IDLE: usize = 332;
const IDM_PET_ACT_SLEEP: usize = 333;
const IDM_PET_ACT_FLIP: usize = 334;
const IDM_PET_CLICK_JUMP: usize = 340;
const IDM_PET_CLICK_FLIP: usize = 341;
const IDM_PET_CLICK_SLEEP: usize = 342;
const IDM_PET_CLICK_NONE: usize = 343;

const IDM_HIDE: usize = 401;
const IDM_CLOSE: usize = 402;

const IDM_OPEN_SETTINGS: usize = 501;

fn open_ui_settings_window() {
    if crate::ui::request_show_ui_window() {
        return;
    }
    unsafe {
        let msg_name = windows::core::w!("OpenAnima_ShowWindow");
        let msg = RegisterWindowMessageW(PCWSTR(msg_name.as_ptr()));
        if msg != 0 {
            let _ = PostMessageW(HWND(0xFFFF as _), msg, WPARAM(0), LPARAM(0));
        }

        let titles = [
            windows::core::w!("OpenAnima — Легковесный движок оверлеев"),
            windows::core::w!("OpenAnima — Lightweight Desktop Overlay Engine"),
        ];

        for title in &titles {
            if let Ok(wnd) = FindWindowW(None, PCWSTR(title.as_ptr())) {
                if (wnd.0 as usize) != 0 {
                    let _ = ShowWindow(wnd, SW_RESTORE);
                    let _ = SetForegroundWindow(wnd);
                    return;
                }
            }
        }
    }
}

#[inline(always)]
fn get_overlay_id_from_hwnd(hwnd: HWND) -> Option<OverlayId> {
    let id = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as u64;
    if id != 0 {
        Some(id)
    } else {
        None
    }
}

unsafe fn show_overlay_context_menu(hwnd: HWND, pt: POINT) {
    let id = match get_overlay_id_from_hwnd(hwnd) {
        Some(id) => id,
        None => return,
    };
    let manager = MANAGER.load(Ordering::Acquire);
    if manager.is_null() {
        return;
    }

    let (
        label,
        scale,
        alpha,
        always_on_top,
        click_through,
        flip_x,
        physics_enabled,
        bouncy_enabled,
        pet_info,
    ) = {
        let mgr = &mut *manager;
        let overlay = match mgr.overlays.get_mut(&id) {
            Some(o) => o,
            None => return,
        };
        let pet_info = overlay.pet.as_ref().map(|p| {
            (
                p.state,
                p.unique_enabled,
                p.pack.manifest.events.flee_cursor,
                p.pack.manifest.events.perch_active_window,
                p.pack.manifest.events.click_reaction,
            )
        });
        (
            overlay.label.clone(),
            overlay.scale,
            overlay.alpha,
            overlay.always_on_top,
            overlay.click_through,
            overlay.flip_x,
            overlay.physics.enabled,
            overlay.physics.bouncy,
            pet_info,
        )
    };

    let ru = is_russian_locale();
    let current_pct = (scale * 100.0).round() as i32;
    let current_alpha_pct = (alpha * 100.0).round() as i32;

    use crate::ui::pixel_menu::{show_pixel_popup_menu, PixelMenuItem};
    let mut items: Vec<PixelMenuItem> = Vec::new();

    // Header with animation / pet name + current state
    let filename = std::path::Path::new(&label)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&label);
    let header_text = if let Some((st, ..)) = pet_info {
        format!("{} [{}]", filename, st.display_upper())
    } else {
        filename.to_string()
    };
    items.push(PixelMenuItem::Header { text: header_text });
    items.push(PixelMenuItem::Separator);

    // Submenu: Scale
    items.push(PixelMenuItem::Submenu {
        text: if ru {
            format!("Масштаб (сейчас {}%)", current_pct)
        } else {
            format!("Scale (currently {}%)", current_pct)
        },
        children: vec![
            PixelMenuItem::Action { id: IDM_SCALE_10, text: if ru { "10% экрана (Мини)" } else { "10% screen (Mini)" }.into(), checked: None, radio: Some(current_pct == 10) },
            PixelMenuItem::Action { id: IDM_SCALE_15, text: if ru { "15% экрана" } else { "15% screen" }.into(), checked: None, radio: Some(current_pct == 15) },
            PixelMenuItem::Action { id: IDM_SCALE_20, text: if ru { "20% экрана (Стандарт)" } else { "20% screen (Standard)" }.into(), checked: None, radio: Some(current_pct == 20) },
            PixelMenuItem::Action { id: IDM_SCALE_30, text: if ru { "30% экрана" } else { "30% screen" }.into(), checked: None, radio: Some(current_pct == 30) },
            PixelMenuItem::Action { id: IDM_SCALE_50, text: if ru { "50% экрана (Большой)" } else { "50% screen (Large)" }.into(), checked: None, radio: Some(current_pct == 50) },
            PixelMenuItem::Action { id: IDM_SCALE_100, text: if ru { "100% экрана (Во весь экран)" } else { "100% screen (Full size)" }.into(), checked: None, radio: Some(current_pct == 100) },
        ],
    });

    // Submenu: Alpha
    items.push(PixelMenuItem::Submenu {
        text: if ru {
            format!("Прозрачность (сейчас {}%)", current_alpha_pct)
        } else {
            format!("Opacity (currently {}%)", current_alpha_pct)
        },
        children: vec![
            PixelMenuItem::Action { id: IDM_ALPHA_100, text: if ru { "100% (Непрозрачно)" } else { "100% (Opaque)" }.into(), checked: None, radio: Some(current_alpha_pct >= 95) },
            PixelMenuItem::Action { id: IDM_ALPHA_85, text: "85%".into(), checked: None, radio: Some((80..95).contains(&current_alpha_pct)) },
            PixelMenuItem::Action { id: IDM_ALPHA_70, text: "70%".into(), checked: None, radio: Some((60..80).contains(&current_alpha_pct)) },
            PixelMenuItem::Action { id: IDM_ALPHA_50, text: if ru { "50% (Полупрозрачно)" } else { "50% (Semi-transparent)" }.into(), checked: None, radio: Some(current_alpha_pct < 60) },
        ],
    });
    items.push(PixelMenuItem::Separator);

    // Pet-specific interactive menu items & submenus
    if let Some((cur_st, unique_on, flee_on, perch_on, click_mode)) = pet_info {
        use crate::pet::behavior::ClickReaction;
        use crate::pet::PetStateKind;

        items.push(PixelMenuItem::Action {
            id: IDM_PET_TOGGLE_UNIQUE,
            text: if ru { "Уникальные эффекты и Blueprint" } else { "Unique FX & Blueprint" }.into(),
            checked: Some(unique_on),
            radio: None,
        });
        items.push(PixelMenuItem::Action {
            id: IDM_PET_TOGGLE_FLEE,
            text: if ru { "Убегать от курсора" } else { "Flee from cursor" }.into(),
            checked: Some(flee_on),
            radio: None,
        });
        items.push(PixelMenuItem::Action {
            id: IDM_PET_TOGGLE_PERCH,
            text: if ru { "Сидеть поверх активного окна" } else { "Perch on active window" }.into(),
            checked: Some(perch_on),
            radio: None,
        });
        items.push(PixelMenuItem::Submenu {
            text: if ru { "Команда / Состояние" } else { "Pet Action / State" }.into(),
            children: vec![
                PixelMenuItem::Action { id: IDM_PET_ACT_JUMP, text: if ru { "Прыгнуть (Jump)" } else { "Jump" }.into(), checked: None, radio: Some(cur_st == PetStateKind::Jump) },
                PixelMenuItem::Action { id: IDM_PET_ACT_WALK, text: if ru { "Гулять (Walk)" } else { "Walk" }.into(), checked: None, radio: Some(cur_st == PetStateKind::Walk) },
                PixelMenuItem::Action { id: IDM_PET_ACT_IDLE, text: if ru { "Стоять (Idle)" } else { "Idle" }.into(), checked: None, radio: Some(cur_st == PetStateKind::Idle) },
                PixelMenuItem::Action { id: IDM_PET_ACT_SLEEP, text: if ru { "Спать (Sleep)" } else { "Sleep" }.into(), checked: None, radio: Some(cur_st == PetStateKind::Sleep) },
                PixelMenuItem::Action { id: IDM_PET_ACT_FLIP, text: if ru { "Развернуться (Flip)" } else { "Flip" }.into(), checked: None, radio: Some(cur_st == PetStateKind::Flip) },
            ],
        });
        items.push(PixelMenuItem::Submenu {
            text: if ru { "Реакция на клик" } else { "On Click Reaction" }.into(),
            children: vec![
                PixelMenuItem::Action { id: IDM_PET_CLICK_JUMP, text: if ru { "Прыжок" } else { "Jump" }.into(), checked: None, radio: Some(click_mode == ClickReaction::Jump) },
                PixelMenuItem::Action { id: IDM_PET_CLICK_FLIP, text: if ru { "Разворот" } else { "Flip" }.into(), checked: None, radio: Some(click_mode == ClickReaction::Flip) },
                PixelMenuItem::Action { id: IDM_PET_CLICK_SLEEP, text: if ru { "Сон / Проснуться" } else { "Toggle Sleep" }.into(), checked: None, radio: Some(click_mode == ClickReaction::SleepToggle) },
                PixelMenuItem::Action { id: IDM_PET_CLICK_NONE, text: if ru { "Ничего" } else { "None" }.into(), checked: None, radio: Some(click_mode == ClickReaction::None) },
            ],
        });
        items.push(PixelMenuItem::Separator);
    }

    // Toggles
    items.push(PixelMenuItem::Action {
        id: IDM_TOGGLE_TOPMOST,
        text: if ru { "Поверх всех окон" } else { "Always on top" }.into(),
        checked: Some(always_on_top),
        radio: None,
    });
    items.push(PixelMenuItem::Action {
        id: IDM_TOGGLE_FLIP,
        text: if ru { "Отразить зеркально (По горизонтали)" } else { "Flip horizontally" }.into(),
        checked: Some(flip_x),
        radio: None,
    });
    items.push(PixelMenuItem::Action {
        id: IDM_TOGGLE_CLICKTHROUGH,
        text: if ru { "Клик насквозь (Click-through)" } else { "Click-through" }.into(),
        checked: Some(click_through),
        radio: None,
    });
    if pet_info.is_some() {
        items.push(PixelMenuItem::Action {
            id: IDM_TOGGLE_BOUNCY,
            text: if ru { "Пружинящий отскок (Spring bounce)" } else { "Spring bounce" }.into(),
            checked: Some(bouncy_enabled),
            radio: None,
        });
    } else {
        items.push(PixelMenuItem::Action {
            id: IDM_TOGGLE_PHYSICS,
            text: if ru { "Физика и гравитация" } else { "Physics & gravity" }.into(),
            checked: Some(physics_enabled),
            radio: None,
        });
        if physics_enabled {
            items.push(PixelMenuItem::Action {
                id: IDM_TOGGLE_BOUNCY,
                text: if ru { "Пружинящий отскок (Spring bounce)" } else { "Spring bounce" }.into(),
                checked: Some(bouncy_enabled),
                radio: None,
            });
        }
    }
    items.push(PixelMenuItem::Separator);

    // Actions
    items.push(PixelMenuItem::Action {
        id: IDM_HIDE,
        text: if ru { "Скрыть персонажа" } else { "Hide character" }.into(),
        checked: None,
        radio: None,
    });
    items.push(PixelMenuItem::Action {
        id: IDM_CLOSE,
        text: if ru { "Закрыть персонажа" } else { "Close character" }.into(),
        checked: None,
        radio: None,
    });
    items.push(PixelMenuItem::Separator);

    // App Control
    items.push(PixelMenuItem::Action {
        id: IDM_OPEN_SETTINGS,
        text: if ru { "Панель управления OpenAnima" } else { "OpenAnima Control Panel" }.into(),
        checked: None,
        radio: None,
    });

    // Drop topmost Z-order temporarily so our pixel popup menu stays cleanly on top
    CONTEXT_MENU_OPEN.store(true, Ordering::Release);
    let _menu_guard = ContextMenuGuard;
    {
        let mgr = &*manager;
        for o in mgr.overlays.values() {
            if o.visible && o.always_on_top && !o.virtual_only {
                with_programmatic_update(|| {
                    let _ = SetWindowPos(
                        o.hwnd,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                    );
                });
            }
        }
    }

    let picked = show_pixel_popup_menu(&items, pt.x, pt.y);

    // Restore topmost Z-order (yielding automatically if user focused OpenAnima UI)
    CONTEXT_MENU_OPEN.store(false, Ordering::Release);
    (*manager).enforce_topmost();

    let Some(choice) = picked else {
        return;
    };

    let mgr = &mut *manager;
    match choice {
        IDM_SCALE_10 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.rescale(0.10); } }
        IDM_SCALE_15 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.rescale(0.15); } }
        IDM_SCALE_20 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.rescale(0.20); } }
        IDM_SCALE_30 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.rescale(0.30); } }
        IDM_SCALE_50 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.rescale(0.50); } }
        IDM_SCALE_100 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.rescale(1.00); } }
        IDM_ALPHA_100 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.set_alpha(1.0); } }
        IDM_ALPHA_85 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.set_alpha(0.85); } }
        IDM_ALPHA_70 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.set_alpha(0.70); } }
        IDM_ALPHA_50 => { if let Some(o) = mgr.overlays.get_mut(&id) { o.set_alpha(0.50); } }
        IDM_PET_TOGGLE_UNIQUE => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                let cur = o.pet.as_ref().is_some_and(|p| p.unique_enabled);
                o.set_pet_unique(!cur);
            }
        }
        IDM_PET_TOGGLE_FLEE => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    pet.pack.manifest.events.flee_cursor = !pet.pack.manifest.events.flee_cursor;
                }
            }
        }
        IDM_PET_TOGGLE_PERCH => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                let mut dropped = false;
                if let Some(ref mut pet) = o.pet {
                    pet.pack.manifest.events.perch_active_window = !pet.pack.manifest.events.perch_active_window;
                    if !pet.pack.manifest.events.perch_active_window {
                        dropped = true;
                    }
                }
                if dropped && o.perched_on_window {
                    o.perched_on_window = false;
                    o.physics.is_grounded = false;
                }
            }
        }
        IDM_PET_ACT_JUMP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    let vy = -pet.pack.manifest.behavior.jump_impulse.max(400.0);
                    pet.force_state(crate::pet::PetStateKind::Jump, 0.8, std::time::Instant::now());
                    o.perched_on_window = false;
                    o.physics.vy = vy;
                    o.physics.is_grounded = false;
                    o.apply_pet_state(crate::pet::PetStateKind::Jump);
                }
            }
        }
        IDM_PET_ACT_WALK => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    if pet.force_state(crate::pet::PetStateKind::Walk, 4.0, std::time::Instant::now()).is_some() {
                        o.apply_pet_state(crate::pet::PetStateKind::Walk);
                    }
                }
            }
        }
        IDM_PET_ACT_IDLE => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    if pet.force_state(crate::pet::PetStateKind::Idle, 4.0, std::time::Instant::now()).is_some() {
                        o.apply_pet_state(crate::pet::PetStateKind::Idle);
                    }
                }
            }
        }
        IDM_PET_ACT_SLEEP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    if pet.force_state(crate::pet::PetStateKind::Sleep, 5.0, std::time::Instant::now()).is_some() {
                        o.apply_pet_state(crate::pet::PetStateKind::Sleep);
                    }
                }
            }
        }
        IDM_PET_ACT_FLIP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    if pet.force_state(crate::pet::PetStateKind::Flip, 0.6, std::time::Instant::now()).is_some() {
                        o.apply_pet_state(crate::pet::PetStateKind::Flip);
                    }
                }
            }
        }
        IDM_PET_CLICK_JUMP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    pet.pack.manifest.events.click_reaction = crate::pet::behavior::ClickReaction::Jump;
                }
            }
        }
        IDM_PET_CLICK_FLIP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    pet.pack.manifest.events.click_reaction = crate::pet::behavior::ClickReaction::Flip;
                }
            }
        }
        IDM_PET_CLICK_SLEEP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    pet.pack.manifest.events.click_reaction = crate::pet::behavior::ClickReaction::SleepToggle;
                }
            }
        }
        IDM_PET_CLICK_NONE => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                if let Some(ref mut pet) = o.pet {
                    pet.pack.manifest.events.click_reaction = crate::pet::behavior::ClickReaction::None;
                }
            }
        }
        IDM_TOGGLE_TOPMOST => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                let cur = o.always_on_top;
                o.set_always_on_top(!cur);
            }
        }
        IDM_TOGGLE_FLIP => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                o.toggle_flip_x();
            }
        }
        IDM_TOGGLE_CLICKTHROUGH => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                let cur = o.click_through;
                o.set_click_through(!cur);
            }
        }
        IDM_TOGGLE_PHYSICS => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                let cur = o.physics.enabled;
                o.set_physics(!cur);
            }
        }
        IDM_TOGGLE_BOUNCY => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                let cur = o.physics.bouncy;
                o.set_bouncy(!cur);
            }
        }
        IDM_HIDE => {
            if let Some(o) = mgr.overlays.get_mut(&id) {
                o.set_visible(false);
            }
        }
        IDM_CLOSE => {
            mgr.destroy(id);
        }
        IDM_OPEN_SETTINGS => {
            open_ui_settings_window();
            for o in mgr.overlays.values() {
                if o.visible && o.always_on_top && !o.virtual_only {
                    with_programmatic_update(|| {
                        let _ = SetWindowPos(
                            o.hwnd,
                            HWND_NOTOPMOST,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOREDRAW,
                        );
                    });
                }
            }
        }
        _ => {}
    }
}

/// Window procedure for overlay windows.
unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCHITTEST {
        // Return HTCAPTION (2) so left-clicking anywhere on the visible
        // animation starts dragging it smoothly across the desktop.
        return LRESULT(2);
    }
    if message == WM_NCRBUTTONDOWN || message == WM_RBUTTONDOWN {
        return LRESULT(0);
    }
    if message == WM_NCRBUTTONUP || message == WM_RBUTTONUP || message == WM_CONTEXTMENU {
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        unsafe {
            show_overlay_context_menu(hwnd, pt);
        }
        return LRESULT(0);
    }
    if message == WM_ENTERSIZEMOVE {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
            let id = get_overlay_id_from_hwnd(hwnd);
            if let Some(id) = id {
                let manager = MANAGER.load(Ordering::Acquire);
                if !manager.is_null() {
                    if let Some(overlay) = (*manager).overlays.get_mut(&id) {
                        overlay.physics.is_dragging = true;
                        overlay.physics.is_grounded = false;
                        overlay.physics.last_drag_x = rect.left;
                        overlay.physics.last_drag_y = rect.top;
                        overlay.physics.last_drag_time = std::time::Instant::now();
                        overlay.physics.vx = 0.0;
                        overlay.physics.vy = 0.0;
                        overlay.physics.exact_x = rect.left as f64;
                        overlay.physics.exact_y = rect.top as f64;
                        overlay.physics.spring_amp = 0.0;
                        overlay.physics.spring_phase = 0.0;
                        if let Some(ref mut pet) = overlay.pet {
                            pet.drag_start_pos = (rect.left, rect.top);
                            let env = crate::pet::PetEnvInput::default();
                            let _ = pet.step(0.0, true, false, 0.0, 0.0, false, false, &env);
                            overlay.apply_pet_state(crate::pet::PetStateKind::Drag);
                        }
                        overlay.update_timer_speed();
                    }
                }
            }
        }
        return LRESULT(0);
    }
    if message == WM_MOVE {
        if IN_PROGRAMMATIC_MOVE.with(|flag| flag.get()) {
            return LRESULT(0);
        }
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
            let id = get_overlay_id_from_hwnd(hwnd);
            if let Some(id) = id {
                let manager = MANAGER.load(Ordering::Acquire);
                if !manager.is_null() {
                    if let Some(overlay) = (*manager).overlays.get_mut(&id) {
                        if overlay.physics.is_dragging {
                            let now = std::time::Instant::now();
                            let dt = now.duration_since(overlay.physics.last_drag_time).as_secs_f64();
                            // For high-polling mice (500Hz-1000Hz), accumulate if dt < 0.008s (~125Hz)
                            if dt >= 0.008 {
                                if dt < 0.25 {
                                    let inst_vx = (rect.left - overlay.physics.last_drag_x) as f64 / dt;
                                    let inst_vy = (rect.top - overlay.physics.last_drag_y) as f64 / dt;
                                    overlay.physics.vx = overlay.physics.vx * 0.35 + inst_vx * 0.65;
                                    overlay.physics.vy = overlay.physics.vy * 0.35 + inst_vy * 0.65;
                                } else {
                                    overlay.physics.vx = 0.0;
                                    overlay.physics.vy = 0.0;
                                }
                                overlay.physics.last_drag_x = rect.left;
                                overlay.physics.last_drag_y = rect.top;
                                overlay.physics.last_drag_time = now;
                            }
                            overlay.physics.is_grounded = false;
                        }

                        overlay.x = rect.left;
                        overlay.y = rect.top;
                        overlay.physics.exact_x = rect.left as f64;
                        overlay.physics.exact_y = rect.top as f64;
                        overlay.last_presented_x = rect.left;
                        overlay.last_presented_y = rect.top;
                    }
                }
            }
        }
        return LRESULT(0);
    }
    if message == WM_EXITSIZEMOVE {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
            let id = get_overlay_id_from_hwnd(hwnd);
            if let Some(id) = id {
                let manager = MANAGER.load(Ordering::Acquire);
                if !manager.is_null() {
                    if let Some(overlay) = (*manager).overlays.get_mut(&id) {
                        overlay.x = rect.left;
                        overlay.y = rect.top;
                        overlay.physics.exact_x = rect.left as f64;
                        overlay.physics.exact_y = rect.top as f64;
                        overlay.last_presented_x = rect.left;
                        overlay.last_presented_y = rect.top;
                        overlay.apply_topmost();

                        overlay.physics.is_dragging = false;
                        overlay.physics.last_tick = std::time::Instant::now();

                        let now = std::time::Instant::now();
                        let dt_since_last_move = now.duration_since(overlay.physics.last_drag_time).as_secs_f64();
                        if dt_since_last_move > 0.12 {
                            // User paused mouse before releasing -> gentle drop
                            overlay.physics.vx = 0.0;
                            overlay.physics.vy = 0.0;
                        } else {
                            if dt_since_last_move >= 0.002 {
                                let inst_vx = (rect.left - overlay.physics.last_drag_x) as f64 / dt_since_last_move;
                                let inst_vy = (rect.top - overlay.physics.last_drag_y) as f64 / dt_since_last_move;
                                overlay.physics.vx = overlay.physics.vx * 0.35 + inst_vx * 0.65;
                                overlay.physics.vy = overlay.physics.vy * 0.35 + inst_vy * 0.65;
                            }
                            // Toss velocity with dynamic impulse multiplier
                            overlay.physics.vx = (overlay.physics.vx * 1.25).clamp(-3200.0, 3200.0);
                            overlay.physics.vy = (overlay.physics.vy * 1.25).clamp(-3200.0, 3200.0);
                        }

                        if !overlay.physics.enabled && overlay.pet.is_none() {
                            overlay.physics.is_grounded = true;
                            overlay.physics.vx = 0.0;
                            overlay.physics.vy = 0.0;
                        } else {
                            let is_short_click = overlay.pet.as_ref().is_some_and(|p| {
                                (rect.left - p.drag_start_pos.0).abs() <= 4
                                    && (rect.top - p.drag_start_pos.1).abs() <= 4
                            });
                            if is_short_click {
                                if let Some(ref mut pet) = overlay.pet {
                                    let (vy_opt, st_opt) = pet.on_click_reaction(std::time::Instant::now());
                                    if let Some(vy_jump) = vy_opt {
                                        overlay.perched_on_window = false;
                                        overlay.physics.vy = vy_jump;
                                        overlay.physics.vx = 0.0;
                                        overlay.physics.is_grounded = false;
                                    }
                                    if let Some(st) = st_opt {
                                        overlay.apply_pet_state(st);
                                    }
                                }
                            } else {
                                let work = get_desktop_workarea_for_hwnd(overlay.hwnd);
                                let max_y = (work.bottom - overlay.height).max(work.top);
                                if overlay.y >= max_y && overlay.physics.vy.abs() < 100.0 {
                                    overlay.y = max_y;
                                    overlay.physics.exact_y = max_y as f64;
                                    overlay.physics.is_grounded = true;
                                    overlay.physics.vx = 0.0;
                                    overlay.physics.vy = 0.0;
                                    overlay.move_to(overlay.x, max_y);
                                } else {
                                    overlay.physics.is_grounded = false;
                                }
                            }
                        }
                        overlay.update_timer_speed();
                        if let Some(ref bc) = (*manager).broadcaster {
                            bc.broadcast(crate::proto::Event::new(
                                "overlay.moved",
                                serde_json::json!({
                                    "id": id,
                                    "x": rect.left,
                                    "y": rect.top,
                                }),
                            ));
                        }
                    }
                }
            }
        }
        return LRESULT(0);
    }
    if message == WM_MOUSEWHEEL {
        let keys = (wparam.0 & 0xFFFF) as u16;
        let delta = ((wparam.0 >> 16) as i16) as i32;
        // Check if Ctrl key is pressed (MK_CONTROL = 0x0008)
        if (keys & 0x0008) != 0 {
            let id = get_overlay_id_from_hwnd(hwnd);
            if let Some(id) = id {
                let manager = MANAGER.load(Ordering::Acquire);
                if !manager.is_null() {
                    if let Some(overlay) = (*manager).overlays.get_mut(&id) {
                        let step = if delta > 0 { 0.02 } else { -0.02 };
                        let new_scale = (overlay.scale + step).clamp(0.01, 10.0);
                        overlay.rescale(new_scale);
                    }
                }
            }
            return LRESULT(0);
        }
    }
    if message == WM_DESTROY {
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
