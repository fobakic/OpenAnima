//! Native pure-GDI pixel-art popup menu matching the active OpenAnima `PixelPalette`.
//!
//! Replaces default white Win32 `TrackPopupMenu` / `muda` popups for both desktop
//! overlay/pet right-click menus and the system tray icon menu. Zero extra RAM
//! when closed and zero external dependencies.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use egui::Color32;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetDC, GetMonitorInfoW, GetTextExtentPoint32W, InvalidateRect, LineTo,
    MonitorFromPoint, MoveToEx, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT,
    DT_LEFT, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, FW_BOLD, FW_NORMAL, HDC, HFONT,
    MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetWindowLongPtrW, GetWindowRect, KillTimer, LoadCursorW, PeekMessageW, RegisterClassW,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA,
    HWND_TOPMOST, IDC_ARROW, MSG, PM_REMOVE, SET_WINDOW_POS_FLAGS, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SW_SHOWNOACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WNDCLASS_STYLES,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use super::theme::{PixelPalette, ThemeKind};

static ACTIVE_THEME_IDX: AtomicU8 = AtomicU8::new(0);
static MENU_CLASS_REGISTERED: AtomicBool = AtomicBool::new(false);

pub fn set_active_theme(theme: ThemeKind) {
    let idx = ThemeKind::ALL
        .iter()
        .position(|t| *t == theme)
        .unwrap_or(0) as u8;
    ACTIVE_THEME_IDX.store(idx, Ordering::Relaxed);
}

pub fn active_palette() -> PixelPalette {
    let idx = ACTIVE_THEME_IDX.load(Ordering::Relaxed) as usize;
    ThemeKind::ALL
        .get(idx)
        .copied()
        .unwrap_or(ThemeKind::DarkRetro)
        .palette()
}

#[derive(Clone)]
pub enum PixelMenuItem {
    Header {
        text: String,
    },
    Separator,
    Action {
        id: usize,
        text: String,
        checked: Option<bool>,
        radio: Option<bool>,
    },
    Submenu {
        text: String,
        children: Vec<PixelMenuItem>,
    },
}

const ROW_ACTION_H: i32 = 24;
const ROW_HEADER_H: i32 = 24;
const ROW_SEP_H: i32 = 7;
const PAD_X: i32 = 8;
const PAD_Y: i32 = 5;
const GUTTER_L: i32 = 22;
const GUTTER_R: i32 = 20;

#[inline]
fn colorref(c: Color32) -> COLORREF {
    COLORREF((c.r() as u32) | ((c.g() as u32) << 8) | ((c.b() as u32) << 16))
}

#[inline]
fn fill_solid(hdc: HDC, r: RECT, col: Color32) {
    unsafe {
        let brush = CreateSolidBrush(colorref(col));
        FillRect(hdc, &r, brush);
        let _ = DeleteObject(brush);
    }
}

unsafe fn draw_line(hdc: HDC, x1: i32, y1: i32, x2: i32, y2: i32, col: Color32) {
    let pen = CreatePen(PS_SOLID, 1, colorref(col));
    let old = SelectObject(hdc, pen);
    let _ = MoveToEx(hdc, x1, y1, None);
    let _ = LineTo(hdc, x2, y2);
    SelectObject(hdc, old);
    let _ = DeleteObject(pen);
}

unsafe fn draw_pixel_bevel_rect(hdc: HDC, r: RECT, hi: Color32, sh: Color32) {
    draw_line(hdc, r.left, r.top, r.right - 1, r.top, hi);
    draw_line(hdc, r.left, r.top, r.left, r.bottom - 1, hi);
    draw_line(hdc, r.left, r.bottom - 1, r.right, r.bottom - 1, sh);
    draw_line(hdc, r.right - 1, r.top, r.right - 1, r.bottom, sh);
}

unsafe fn make_menu_font(bold: bool) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    CreateFontW(
        -13,
        0,
        0,
        0,
        if bold { FW_BOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
        PCWSTR(face.as_ptr()),
    )
}

struct MenuRowLayout {
    top: i32,
    bottom: i32,
}

struct MenuWindowData {
    items: Vec<PixelMenuItem>,
    rows: Vec<MenuRowLayout>,
    width: i32,
    height: i32,
    hovered_idx: Option<usize>,
    palette: PixelPalette,
    font_regular: HFONT,
    font_bold: HFONT,
}

impl Drop for MenuWindowData {
    fn drop(&mut self) {
        unsafe {
            if !self.font_regular.0.is_null() {
                let _ = DeleteObject(self.font_regular);
            }
            if !self.font_bold.0.is_null() {
                let _ = DeleteObject(self.font_bold);
            }
        }
    }
}

fn measure_menu(items: &[PixelMenuItem], font_reg: HFONT, font_bold: HFONT) -> (i32, i32, Vec<MenuRowLayout>) {
    let mut rows = Vec::with_capacity(items.len());
    let mut y = PAD_Y;
    let mut max_text_w = 130i32;

    unsafe {
        let hdc = GetDC(HWND::default());
        for item in items {
            let (h, text_opt, is_bold) = match item {
                PixelMenuItem::Header { text } => (ROW_HEADER_H, Some(text.as_str()), true),
                PixelMenuItem::Separator => (ROW_SEP_H, None, false),
                PixelMenuItem::Action { text, .. } | PixelMenuItem::Submenu { text, .. } => {
                    (ROW_ACTION_H, Some(text.as_str()), false)
                }
            };
            if let Some(txt) = text_opt {
                let old = SelectObject(hdc, if is_bold { font_bold } else { font_reg });
                let wide: Vec<u16> = txt.encode_utf16().collect();
                let mut sz = SIZE::default();
                if !wide.is_empty() && GetTextExtentPoint32W(hdc, &wide, &mut sz).as_bool() {
                    max_text_w = max_text_w.max(sz.cx);
                }
                SelectObject(hdc, old);
            }
            rows.push(MenuRowLayout { top: y, bottom: y + h });
            y += h;
        }
        let _ = ReleaseDC(HWND::default(), hdc);
    }

    let width = (PAD_X * 2 + GUTTER_L + max_text_w + GUTTER_R).clamp(210, 380);
    let height = y + PAD_Y;
    (width, height, rows)
}

unsafe fn paint_menu(hwnd: HWND, data: &MenuWindowData) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let pal = data.palette;

    let full = RECT {
        left: 0,
        top: 0,
        right: data.width,
        bottom: data.height,
    };
    fill_solid(hdc, full, pal.bg_surface);
    // Outer 1px dark border + inner 1px raised retro pixel bevel
    draw_pixel_bevel_rect(hdc, full, pal.border_dark, pal.border_dark);
    let inner = RECT {
        left: 1,
        top: 1,
        right: data.width - 1,
        bottom: data.height - 1,
    };
    draw_pixel_bevel_rect(hdc, inner, pal.bevel_highlight, pal.bevel_shadow);

    let _ = SetBkMode(hdc, TRANSPARENT);

    for (idx, (item, row)) in data.items.iter().zip(data.rows.iter()).enumerate() {
        let is_hovered = data.hovered_idx == Some(idx);
        match item {
            PixelMenuItem::Header { text } => {
                let hr = RECT {
                    left: 3,
                    top: row.top,
                    right: data.width - 3,
                    bottom: row.bottom,
                };
                fill_solid(hdc, hr, pal.bg_sunken);
                let _ = SetTextColor(hdc, colorref(pal.accent));
                let old = SelectObject(hdc, data.font_bold);
                let mut tr = RECT {
                    left: PAD_X + 2,
                    top: row.top,
                    right: data.width - PAD_X,
                    bottom: row.bottom,
                };
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut tr,
                    DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOCLIP.0),
                );
                SelectObject(hdc, old);
            }
            PixelMenuItem::Separator => {
                let sy = (row.top + row.bottom) / 2;
                draw_line(hdc, 6, sy, data.width - 6, sy, pal.bevel_shadow);
                draw_line(hdc, 6, sy + 1, data.width - 6, sy + 1, pal.bevel_highlight);
            }
            PixelMenuItem::Action { text, checked, radio, .. } => {
                let row_r = RECT {
                    left: 3,
                    top: row.top,
                    right: data.width - 3,
                    bottom: row.bottom,
                };
                if is_hovered {
                    fill_solid(hdc, row_r, pal.bg_sunken);
                    let bar = RECT {
                        left: 3,
                        top: row.top,
                        right: 6,
                        bottom: row.bottom,
                    };
                    fill_solid(hdc, bar, pal.accent);
                    draw_pixel_bevel_rect(hdc, row_r, pal.bevel_highlight, pal.bevel_shadow);
                }

                // Pixel Checkbox or Radio glyph
                let cy = (row.top + row.bottom) / 2;
                let bx = PAD_X + 2;
                if let Some(is_on) = checked {
                    let cbox = RECT {
                        left: bx,
                        top: cy - 6,
                        right: bx + 12,
                        bottom: cy + 6,
                    };
                    fill_solid(hdc, cbox, pal.bg_sunken);
                    draw_pixel_bevel_rect(hdc, cbox, pal.bevel_shadow, pal.bevel_highlight);
                    if *is_on {
                        // Crisp 2px pixel checkmark inside box
                        draw_line(hdc, bx + 2, cy, bx + 4, cy + 3, pal.accent);
                        draw_line(hdc, bx + 4, cy + 3, bx + 9, cy - 3, pal.accent);
                        draw_line(hdc, bx + 2, cy - 1, bx + 4, cy + 2, pal.accent);
                        draw_line(hdc, bx + 4, cy + 2, bx + 9, cy - 4, pal.accent);
                    }
                } else if let Some(is_on) = radio {
                    let rbox = RECT {
                        left: bx + 1,
                        top: cy - 5,
                        right: bx + 11,
                        bottom: cy + 5,
                    };
                    fill_solid(hdc, rbox, pal.bg_sunken);
                    draw_pixel_bevel_rect(hdc, rbox, pal.bevel_shadow, pal.bevel_highlight);
                    if *is_on {
                        let dot = RECT {
                            left: bx + 4,
                            top: cy - 2,
                            right: bx + 8,
                            bottom: cy + 2,
                        };
                        fill_solid(hdc, dot, pal.accent);
                    }
                }

                let text_col = if is_hovered { pal.accent } else { pal.text_primary };
                let _ = SetTextColor(hdc, colorref(text_col));
                let old = SelectObject(hdc, data.font_regular);
                let mut tr = RECT {
                    left: PAD_X + GUTTER_L,
                    top: row.top,
                    right: data.width - PAD_X,
                    bottom: row.bottom,
                };
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut tr,
                    DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOCLIP.0),
                );
                SelectObject(hdc, old);
            }
            PixelMenuItem::Submenu { text, .. } => {
                let row_r = RECT {
                    left: 3,
                    top: row.top,
                    right: data.width - 3,
                    bottom: row.bottom,
                };
                if is_hovered {
                    fill_solid(hdc, row_r, pal.bg_sunken);
                    let bar = RECT {
                        left: 3,
                        top: row.top,
                        right: 6,
                        bottom: row.bottom,
                    };
                    fill_solid(hdc, bar, pal.accent);
                    draw_pixel_bevel_rect(hdc, row_r, pal.bevel_highlight, pal.bevel_shadow);
                }

                let text_col = if is_hovered { pal.accent } else { pal.text_primary };
                let _ = SetTextColor(hdc, colorref(text_col));
                let old = SelectObject(hdc, data.font_regular);
                let mut tr = RECT {
                    left: PAD_X + GUTTER_L,
                    top: row.top,
                    right: data.width - GUTTER_R,
                    bottom: row.bottom,
                };
                let mut wide: Vec<u16> = text.encode_utf16().collect();
                let _ = DrawTextW(
                    hdc,
                    &mut wide,
                    &mut tr,
                    DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOCLIP.0),
                );
                SelectObject(hdc, old);

                // Crisp pixel '>' arrow on right side
                let cy = (row.top + row.bottom) / 2;
                let ax = data.width - 14;
                let arrow_col = if is_hovered { pal.accent } else { pal.text_secondary };
                for step in 0..4 {
                    draw_line(hdc, ax + step, cy - 3 + step, ax + step + 1, cy - 3 + step, arrow_col);
                    draw_line(hdc, ax + step, cy + 3 - step, ax + step + 1, cy + 3 - step, arrow_col);
                }
            }
        }
    }

    let _ = EndPaint(hwnd, &ps);
}

unsafe extern "system" fn pixel_menu_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const MenuWindowData;
            if !ptr.is_null() {
                paint_menu(hwnd, &*ptr);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn ensure_menu_class(hinstance: HINSTANCE) -> Result<(), String> {
    if MENU_CLASS_REGISTERED.load(Ordering::Acquire) {
        return Ok(());
    }
    let class_name = w!("OpenAnimaPixelMenu");
    let wc = WNDCLASSW {
        style: WNDCLASS_STYLES(0),
        lpfnWndProc: Some(pixel_menu_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: Default::default(),
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() },
        hbrBackground: Default::default(),
        lpszMenuName: PCWSTR::null(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
    };
    let atom = unsafe { RegisterClassW(&wc) };
    if atom == 0 {
        // Class may already be registered in same process
        MENU_CLASS_REGISTERED.store(true, Ordering::Release);
        return Ok(());
    }
    MENU_CLASS_REGISTERED.store(true, Ordering::Release);
    Ok(())
}

fn monitor_workarea_for(x: i32, y: i32) -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !hmon.0.is_null() && GetMonitorInfoW(hmon, &mut mi).as_bool() {
            mi.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1040,
            }
        }
    }
}

fn spawn_menu_window(
    hinstance: HINSTANCE,
    items: Vec<PixelMenuItem>,
    palette: PixelPalette,
    desired_x: i32,
    desired_y: i32,
    parent_rect: Option<RECT>,
    activate: bool,
) -> Option<(HWND, Box<MenuWindowData>)> {
    let font_regular = unsafe { make_menu_font(false) };
    let font_bold = unsafe { make_menu_font(true) };
    let (width, height, rows) = measure_menu(&items, font_regular, font_bold);
    let work = monitor_workarea_for(desired_x, desired_y);

    let mut x = desired_x;
    let mut y = desired_y;
    if x + width > work.right {
        x = if let Some(pr) = parent_rect {
            (pr.left - width + 2).max(work.left)
        } else {
            (work.right - width - 2).max(work.left)
        };
    }
    if x < work.left {
        x = work.left;
    }
    if y + height > work.bottom {
        y = (desired_y - height).max(work.top);
        if y + height > work.bottom {
            y = (work.bottom - height - 2).max(work.top);
        }
    }
    if y < work.top {
        y = work.top;
    }

    let data = Box::new(MenuWindowData {
        items,
        rows,
        width,
        height,
        hovered_idx: None,
        palette,
        font_regular,
        font_bold,
    });
    let data_ptr: *const MenuWindowData = &*data;

    let ex_style = if activate {
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW
    } else {
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
    };
    let class_name = w!("OpenAnimaPixelMenu");
    let title = w!("Menu");
    let hwnd = unsafe {
        CreateWindowExW(
            ex_style,
            class_name,
            title,
            WS_POPUP,
            x,
            y,
            width,
            height,
            None,
            None,
            hinstance,
            None,
        )
        .ok()?
    };

    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(
            hwnd,
            GWLP_USERDATA,
            data_ptr as isize,
        );
        let _ = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            x,
            y,
            width,
            height,
            SWP_SHOWWINDOW | if activate { SET_WINDOW_POS_FLAGS(0) } else { SWP_NOACTIVATE },
        );
        if activate {
            let _ = SetForegroundWindow(hwnd);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    Some((hwnd, data))
}

fn hit_row(hwnd: HWND, data: &MenuWindowData, screen_pt: POINT) -> Option<usize> {
    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
        return None;
    }
    if screen_pt.x < wr.left || screen_pt.x >= wr.right || screen_pt.y < wr.top || screen_pt.y >= wr.bottom {
        return None;
    }
    let local_y = screen_pt.y - wr.top;
    for (idx, (item, row)) in data.items.iter().zip(data.rows.iter()).enumerate() {
        if matches!(item, PixelMenuItem::Action { .. } | PixelMenuItem::Submenu { .. })
            && local_y >= row.top
            && local_y < row.bottom
        {
            return Some(idx);
        }
    }
    None
}

fn point_in_hwnd(hwnd: HWND, pt: POINT) -> bool {
    let mut r = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() {
        return false;
    }
    pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom
}

/// Shows a crisp, theme-matched pixel-art popup menu at screen coordinates `(x, y)`
/// and blocks inside a modal Win32 loop until an item is selected or dismissed.
pub fn show_pixel_popup_menu(items: &[PixelMenuItem], x: i32, y: i32) -> Option<usize> {
    if items.is_empty() {
        return None;
    }
    let hinstance: HINSTANCE = unsafe { GetModuleHandleW(None).ok()?.into() };
    ensure_menu_class(hinstance).ok()?;

    let palette = active_palette();
    let (root_hwnd, mut root_data) =
        spawn_menu_window(hinstance, items.to_vec(), palette, x, y, None, true)?;

    // Timer checks external mouse clicks (e.g. taskbar / other windows) at 25ms
    let timer_id: usize = 0x504D;
    unsafe {
        let _ = SetTimer(root_hwnd, timer_id, 25, None);
    }

    let mut sub_win: Option<(HWND, Box<MenuWindowData>, usize)> = None;
    let mut result: Option<usize> = None;
    let mut prev_l_down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
    let mut prev_r_down = unsafe { (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0 };

    let mut msg = MSG::default();
    'menu_loop: loop {
        while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
            if msg.message == windows::Win32::UI::WindowsAndMessaging::WM_QUIT {
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::PostQuitMessage(msg.wParam.0 as i32);
                }
                break 'menu_loop;
            }
            if msg.message == WM_KEYDOWN && msg.wParam.0 as u16 == VK_ESCAPE.0 {
                break 'menu_loop;
            }
            if msg.message == WM_KILLFOCUS {
                let mut cur = POINT::default();
                let _ = unsafe { GetCursorPos(&mut cur) };
                let inside = point_in_hwnd(root_hwnd, cur)
                    || sub_win.as_ref().is_some_and(|(sh, _, _)| point_in_hwnd(*sh, cur));
                if !inside {
                    break 'menu_loop;
                }
            }

            if msg.message == WM_MOUSEMOVE || msg.message == WM_TIMER {
                let mut pt = POINT::default();
                let _ = unsafe { GetCursorPos(&mut pt) };

                // Update submenu hover first if open
                if let Some((sub_hwnd, ref mut sub_data, _)) = sub_win {
                    let sub_hit = hit_row(sub_hwnd, sub_data, pt);
                    if sub_data.hovered_idx != sub_hit {
                        sub_data.hovered_idx = sub_hit;
                        unsafe {
                            let _ = InvalidateRect(sub_hwnd, None, false);
                        }
                    }
                }

                let root_hit = hit_row(root_hwnd, &root_data, pt);
                let in_sub = sub_win.as_ref().is_some_and(|(sh, _, _)| point_in_hwnd(*sh, pt));
                if !in_sub {
                    if root_data.hovered_idx != root_hit {
                        root_data.hovered_idx = root_hit;
                        unsafe {
                            let _ = InvalidateRect(root_hwnd, None, false);
                        }
                    }
                    // Open or close submenu if hovered row changed (only on real move or new hover)
                    let want_sub_idx = root_hit.and_then(|idx| {
                        if matches!(root_data.items.get(idx), Some(PixelMenuItem::Submenu { .. })) {
                            Some(idx)
                        } else {
                            None
                        }
                    });
                    if sub_win.as_ref().map(|(_, _, i)| *i) != want_sub_idx {
                        if let Some((old_sh, old_data, _)) = sub_win.take() {
                            unsafe {
                                let _ = DestroyWindow(old_sh);
                            }
                            drop(old_data);
                        }
                        if let Some(idx) = want_sub_idx {
                            if let PixelMenuItem::Submenu { children, .. } = &root_data.items[idx] {
                                let mut wr = RECT::default();
                                if unsafe { GetWindowRect(root_hwnd, &mut wr) }.is_ok() {
                                    let row_y = wr.top + root_data.rows[idx].top - PAD_Y;
                                    if let Some((sh, sd)) = spawn_menu_window(
                                        hinstance,
                                        children.clone(),
                                        palette,
                                        wr.right - 2,
                                        row_y,
                                        Some(wr),
                                        false,
                                    ) {
                                        sub_win = Some((sh, sd, idx));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if matches!(msg.message, WM_LBUTTONUP | WM_RBUTTONUP | WM_LBUTTONDOWN) {
                let mut pt = POINT::default();
                let _ = unsafe { GetCursorPos(&mut pt) };

                let in_sub = sub_win.as_ref().is_some_and(|(sh, _, _)| point_in_hwnd(*sh, pt));
                let in_root = point_in_hwnd(root_hwnd, pt);

                if msg.message == WM_LBUTTONDOWN && !in_sub && !in_root {
                    break 'menu_loop;
                }
                if msg.message == WM_LBUTTONUP || msg.message == WM_RBUTTONUP {
                    if let Some((sub_hwnd, ref sub_data, _)) = sub_win {
                        if let Some(si) = hit_row(sub_hwnd, sub_data, pt) {
                            if let PixelMenuItem::Action { id, .. } = sub_data.items[si] {
                                result = Some(id);
                                break 'menu_loop;
                            }
                        }
                    }
                    if let Some(ri) = hit_row(root_hwnd, &root_data, pt) {
                        if let PixelMenuItem::Action { id, .. } = root_data.items[ri] {
                            result = Some(id);
                            break 'menu_loop;
                        }
                    } else if !in_sub && !in_root && msg.message == WM_RBUTTONUP {
                        break 'menu_loop;
                    }
                }
            }

            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Poll mouse clicks even if user clicked on another process/taskbar
        let l_down = unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
        let r_down = unsafe { (GetAsyncKeyState(VK_RBUTTON.0 as i32) as u16 & 0x8000) != 0 };
        if (l_down && !prev_l_down) || (r_down && !prev_r_down) {
            let mut pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut pt) };
            let inside = point_in_hwnd(root_hwnd, pt)
                || sub_win.as_ref().is_some_and(|(sh, _, _)| point_in_hwnd(*sh, pt));
            if !inside {
                break 'menu_loop;
            }
        }
        prev_l_down = l_down;
        prev_r_down = r_down;

        std::thread::sleep(std::time::Duration::from_millis(8));
    }

    unsafe {
        let _ = KillTimer(root_hwnd, timer_id);
        if let Some((sh, sd, _)) = sub_win.take() {
            windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(sh, GWLP_USERDATA, 0);
            let _ = DestroyWindow(sh);
            drop(sd);
        }
        windows::Win32::UI::WindowsAndMessaging::SetWindowLongPtrW(root_hwnd, GWLP_USERDATA, 0);
        let _ = DestroyWindow(root_hwnd);
    }
    drop(root_data);

    result
}
