//! Platform display plumbing for the spike.
//!
//! Windows: current mode via `EnumDisplaySettingsW`, plus a message-only
//! window watching `WM_DISPLAYCHANGE` (same pattern the Tauri fork used).
//! Other platforms: stubs — Linux/macOS backends are later phases.

use std::sync::Arc;

pub fn current_mode() -> String {
    #[cfg(windows)]
    {
        windows_mode()
    }
    #[cfg(not(windows))]
    {
        "n/a (non-windows spike stub)".to_string()
    }
}

pub type ChangeCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// Spawn the display-change watcher. `on_change` runs on the watcher thread;
/// it must marshal back to the app itself (e.g. `AppHandle::update`).
pub fn spawn_display_watcher(on_change: ChangeCallback) {
    #[cfg(windows)]
    win32_impl::spawn_watcher(on_change);
    #[cfg(not(windows))]
    {
        let _ = on_change;
        eprintln!("wd-spike: display watcher unavailable on this platform (stub)");
    }
}

#[cfg(windows)]
fn windows_mode() -> String {
    use windows::Win32::Graphics::Gdi::{ENUMDISPLAYSETTINGS_FLAGS, EnumDisplaySettingsW, DEVMODEW};
    let mut dm = DEVMODEW::default();
    // SAFETY: dm is a valid zeroed struct; EnumDisplaySettingsW fills it.
    unsafe {
        // ENUM_CURRENT_SETTINGS == -1
        if EnumDisplaySettingsW(None, ENUMDISPLAYSETTINGS_FLAGS(0xFFFF_FFFF), &mut dm as *mut _).as_bool() {
            format!("{}x{}@{}", dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency)
        } else {
            "enumfail".to_string()
        }
    }
}

#[cfg(windows)]
mod win32_impl {
    use super::ChangeCallback;
    use std::sync::Mutex;
    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HMENU, RegisterClassW,
            TranslateMessage, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DISPLAYCHANGE, WNDCLASSW,
            WS_OVERLAPPEDWINDOW,
        },
    };

    static CALLBACK: Mutex<Option<ChangeCallback>> = Mutex::new(None);

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_DISPLAYCHANGE {
            if let Ok(guard) = CALLBACK.lock() {
                if let Some(cb) = guard.as_ref() {
                    cb();
                }
            }
            return LRESULT(0);
        }
        // SAFETY: standard DefWindowProcW passthrough.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub fn spawn_watcher(on_change: ChangeCallback) {
        if let Ok(mut guard) = CALLBACK.lock() {
            *guard = Some(on_change);
        }
        std::thread::spawn(move || {
            // SAFETY: window creation/message loop on this dedicated thread.
            unsafe {
                let class_name = windows::core::w!("WdRewriteMonitorClass");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    lpszClassName: class_name,
                    hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
                    ..Default::default()
                };
                if RegisterClassW(&wc) == 0 {
                    eprintln!("wd-spike: RegisterClassW failed");
                    return;
                }
                let hwnd = match CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    windows::core::w!("WdRewrite Monitor"),
                    WS_OVERLAPPEDWINDOW,
                    0, 0, 0, 0,
                    None,
                    HMENU::default(),
                    Some(GetModuleHandleW(None).unwrap_or_default().into()),
                    None,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        eprintln!("wd-spike: CreateWindowExW failed: {e}");
                        return;
                    }
                };
                if hwnd.0 == 0 {
                    eprintln!("wd-spike: CreateWindowExW returned null");
                    return;
                }
                let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
                while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
    }
}
