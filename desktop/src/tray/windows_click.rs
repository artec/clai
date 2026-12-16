//! Windows docks that forward a click without an icon rectangle drop the event inside
//! tray-icon. This subclass reports the cursor instead, then uses the same panel path.
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, Rect};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, S_OK, WPARAM};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, NOTIFYICONIDENTIFIER, SetWindowSubclass, Shell_NotifyIconGetRect,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, WM_CONTEXTMENU, WM_LBUTTONUP, WM_RBUTTONUP,
};

use super::panel;

/// tray-icon 0.25 callback. Pinned with the Tauri version in desktop/Cargo.toml.
const TRAY_CALLBACK: u32 = 6002;
const SUBCLASS_ID: usize = 0x434C_4154;
const RIGHT_CLICK_GAP: Duration = Duration::from_millis(300);

static APP: OnceLock<AppHandle> = OnceLock::new();
static LAST_RIGHT_CLICK: Mutex<Option<Instant>> = Mutex::new(None);

pub(crate) fn install(app: &AppHandle) {
    let Some(tray) = app.tray_by_id("clat") else {
        return;
    };
    let Ok(hwnd) = tray.with_inner_tray_icon(|icon| icon.window_handle() as isize) else {
        return;
    };
    let _ = APP.set(app.clone());
    let attached = unsafe { SetWindowSubclass(hwnd as HWND, Some(subclass), SUBCLASS_ID, 0) };
    if attached == 0 {
        eprintln!("[CLAT] Windows tray click hook was not installed");
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    match msg {
        TRAY_CALLBACK if matches!(lparam as u32, WM_LBUTTONUP | WM_RBUTTONUP) => {
            let right = lparam as u32 == WM_RBUTTONUP;
            if icon_rect(hwnd, wparam as u32) {
                if right {
                    claim_right_click();
                }
            } else {
                if !right || claim_right_click() {
                    post_click();
                }
                return 0;
            }
        }
        WM_CONTEXTMENU => {
            if claim_right_click() {
                post_click();
            }
            return 0;
        }
        _ => {}
    }
    let _ = (id, data);
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

fn icon_rect(hwnd: HWND, id: u32) -> bool {
    let query = NOTIFYICONIDENTIFIER {
        cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: id,
        ..unsafe { std::mem::zeroed() }
    };
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe { Shell_NotifyIconGetRect(&query, &mut rect) == S_OK }
}

fn claim_right_click() -> bool {
    let mut last = LAST_RIGHT_CLICK.lock().expect("tray click");
    let duplicate = last.is_some_and(|at| at.elapsed() < RIGHT_CLICK_GAP);
    *last = Some(Instant::now());
    !duplicate
}

fn post_click() {
    let Some(app) = APP.get().cloned() else {
        return;
    };
    let mut cursor = POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return;
    }
    let x = cursor.x;
    let y = cursor.y;
    // Tauri runs a main-thread callback immediately. Creating the panel there
    // re-enters this window procedure, so queue it from another thread.
    std::thread::spawn(move || {
        let app = app.clone();
        let _ = app.run_on_main_thread(move || {
            let rect = Rect {
                position: PhysicalPosition::new(x as f64, y as f64).into(),
                size: PhysicalSize::new(24.0, 24.0).into(),
            };
            panel::toggle(&app, &rect);
        });
    });
}
