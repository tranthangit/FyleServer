//! Biểu tượng FyleServer ở khay hệ thống: xem nhanh trạng thái, mở cửa sổ, bật hoặc dừng
//! máy chủ, thoát ứng dụng. Máy chủ chạy trong service nên vẫn hoạt động khi ứng dụng thoát.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, Wry};

use crate::lang::{self, tr};

/// Sự kiện gửi cho giao diện khi người dùng chọn bật hoặc dừng máy chủ từ khay.
const EVENT_TRAY: &str = "fyle://tray";
const TRAY_ID: &str = "fyleserver";

pub struct Tray {
    open: MenuItem<Wry>,
    toggle: MenuItem<Wry>,
    quit: MenuItem<Wry>,
    /// Đóng cửa sổ thì thu về khay thay vì thoát; do giao diện đặt theo tùy chọn của người dùng.
    close_to_tray: AtomicBool,
}

impl Tray {
    pub fn closes_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::Relaxed)
    }
}

pub fn show_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

pub fn install(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Mở FyleServer", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "Bật máy chủ", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Thoát", true, None::<&str>)?;
    let separator = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&open, &toggle, &separator, &quit])?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("FyleServer")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "toggle" => {
                // Giao diện thực hiện thao tác để dùng chung quy tắc và hộp thoại xác nhận.
                show_window(app);
                let _ = app.emit(EVENT_TRAY, "toggle");
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    app.manage(Tray {
        open,
        toggle,
        quit,
        close_to_tray: AtomicBool::new(false),
    });
    Ok(())
}

/// Giao diện báo trạng thái máy chủ và tùy chọn của người dùng để khay hiển thị đúng.
#[tauri::command]
pub fn set_tray_state(
    app: AppHandle,
    tray: State<'_, Tray>,
    running: bool,
    tooltip: String,
    close_to_tray: bool,
    english: bool,
) -> Result<(), String> {
    tray.close_to_tray.store(close_to_tray, Ordering::Relaxed);
    lang::set_english(english);
    let toggle = if running {
        tr("Dừng máy chủ", "Stop server")
    } else {
        tr("Bật máy chủ", "Start server")
    };
    for (item, label) in [
        (&tray.open, tr("Mở FyleServer", "Open FyleServer")),
        (&tray.toggle, toggle),
        (&tray.quit, tr("Thoát", "Quit")),
    ] {
        item.set_text(label).map_err(|err| err.to_string())?;
    }
    if let Some(icon) = app.tray_by_id(TRAY_ID) {
        icon.set_tooltip(Some(tooltip))
            .map_err(|err| err.to_string())?;
    }
    Ok(())
}
