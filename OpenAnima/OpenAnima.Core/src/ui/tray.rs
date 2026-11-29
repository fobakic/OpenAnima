//! System tray icon and custom theme-matched pixel-art tray menu.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::pixel_menu::{show_pixel_popup_menu, PixelMenuItem};

pub static TRAY_CLICKED: AtomicBool = AtomicBool::new(false);
pub static TRAY_RIGHT_CLICKED: AtomicBool = AtomicBool::new(false);
pub static TRAY_RIGHT_X: AtomicI32 = AtomicI32::new(0);
pub static TRAY_RIGHT_Y: AtomicI32 = AtomicI32::new(0);
pub static TRAY_IS_RU: AtomicBool = AtomicBool::new(false);

pub static MENU_OPEN_CLICKED: AtomicBool = AtomicBool::new(false);
pub static MENU_TOGGLE_CLICKED: AtomicBool = AtomicBool::new(false);
pub static MENU_QUIT_CLICKED: AtomicBool = AtomicBool::new(false);

pub struct SysTray {
    _tray_icon: TrayIcon,
}

impl SysTray {
    pub fn init(language: &str) -> Result<Self, String> {
        let is_ru = language.eq_ignore_ascii_case("ru");
        TRAY_IS_RU.store(is_ru, Ordering::Relaxed);

        // 16x16 RGBA Pixel Icon (Anima Mascot in Retro Gold/Orange)
        let mut icon_rgba = vec![0u8; 16 * 16 * 4];
        for y in 0..16 {
            for x in 0..16 {
                let idx = (y * 16 + x) * 4;
                let dx = (x as i32 - 8).abs();
                let dy = (y as i32 - 8).abs();
                if dx + dy <= 6 {
                    icon_rgba[idx] = 255;     // R
                    icon_rgba[idx + 1] = 176; // G
                    icon_rgba[idx + 2] = 0;   // B
                    icon_rgba[idx + 3] = 255; // A
                } else if dx + dy == 7 {
                    icon_rgba[idx] = 20;
                    icon_rgba[idx + 1] = 24;
                    icon_rgba[idx + 2] = 30;
                    icon_rgba[idx + 3] = 255;
                }
            }
        }

        let icon = Icon::from_rgba(icon_rgba, 16, 16).map_err(|e| format!("tray icon: {e}"))?;

        let tray_icon = TrayIconBuilder::new()
            .with_tooltip(if is_ru { "OpenAnima — Движок оверлеев" } else { "OpenAnima - Pixel Overlay Engine" })
            .with_icon(icon)
            .build()
            .map_err(|e| format!("build tray icon: {e}"))?;

        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click { button, button_state, position, .. } = event {
                if button == MouseButton::Left && button_state == MouseButtonState::Up {
                    TRAY_CLICKED.store(true, Ordering::Release);
                    super::wake_ui();
                } else if button == MouseButton::Right && button_state == MouseButtonState::Up {
                    let (mut px, mut py) = (position.x.round() as i32, position.y.round() as i32);
                    let mut cur = windows::Win32::Foundation::POINT::default();
                    if unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cur) }.is_ok() {
                        px = cur.x;
                        py = cur.y;
                    }
                    TRAY_RIGHT_X.store(px, Ordering::Relaxed);
                    TRAY_RIGHT_Y.store(py, Ordering::Relaxed);
                    TRAY_RIGHT_CLICKED.store(true, Ordering::Release);
                    super::wake_ui();
                }
            }
        }));

        Ok(Self { _tray_icon: tray_icon })
    }

    pub fn set_language(language: &str) {
        TRAY_IS_RU.store(language.eq_ignore_ascii_case("ru"), Ordering::Relaxed);
    }

    pub fn poll_events() -> (bool, bool, bool, bool) {
        let tray = TRAY_CLICKED.swap(false, Ordering::Acquire);
        let mut open = MENU_OPEN_CLICKED.swap(false, Ordering::Acquire);
        let mut toggle = MENU_TOGGLE_CLICKED.swap(false, Ordering::Acquire);
        let mut quit = MENU_QUIT_CLICKED.swap(false, Ordering::Acquire);

        if TRAY_RIGHT_CLICKED.swap(false, Ordering::Acquire) {
            let x = TRAY_RIGHT_X.load(Ordering::Relaxed);
            let y = TRAY_RIGHT_Y.load(Ordering::Relaxed);
            let is_ru = TRAY_IS_RU.load(Ordering::Relaxed);
            let items = vec![
                PixelMenuItem::Header {
                    text: "OpenAnima".into(),
                },
                PixelMenuItem::Separator,
                PixelMenuItem::Action {
                    id: 1,
                    text: if is_ru { "Открыть окно" } else { "Open Window" }.into(),
                    checked: None,
                    radio: None,
                },
                PixelMenuItem::Action {
                    id: 2,
                    text: if is_ru { "Показать / скрыть все оверлеи" } else { "Toggle All Overlays" }.into(),
                    checked: None,
                    radio: None,
                },
                PixelMenuItem::Separator,
                PixelMenuItem::Action {
                    id: 3,
                    text: if is_ru { "Выйти из OpenAnima" } else { "Exit OpenAnima" }.into(),
                    checked: None,
                    radio: None,
                },
            ];
            match show_pixel_popup_menu(&items, x, y) {
                Some(1) => open = true,
                Some(2) => toggle = true,
                Some(3) => quit = true,
                _ => {}
            }
        }

        (tray, open, toggle, quit)
    }
}
