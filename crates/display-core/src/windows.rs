//! Windows backend: GDI enumeration (`EnumDisplayMonitors`,
//! `GetMonitorInfoW`, `EnumDisplaySettingsExW`) plus a message-only
//! `WM_DISPLAYCHANGE` watcher window. Written from Win32 docs.

use super::{ChangeCallback, DisplayBackend, Mode, MonitorInfo, dedupe_sort_modes};
use std::sync::Mutex;
use windows::Win32::Graphics::Gdi::{
    CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODE_FIELD_FLAGS, DEVMODEW,
    DISP_CHANGE_BADMODE, DISP_CHANGE_FAILED, DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    EnumDisplayMonitors, EnumDisplaySettingsExW, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};

pub struct WindowsBackend;

fn devmode_to_mode(dm: &DEVMODEW) -> Mode {
    Mode {
        width: dm.dmPelsWidth,
        height: dm.dmPelsHeight,
        refresh_hz: dm.dmDisplayFrequency,
    }
}

impl DisplayBackend for WindowsBackend {
    fn monitors(&self) -> Vec<MonitorInfo> {
        let mut handles: Vec<HMONITOR> = Vec::new();
        // SAFETY: callback appends each HMONITOR the system enumerates; the
        // Vec outlives the call. Standard EnumDisplayMonitors pattern.
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(enum_proc),
                windows::Win32::Foundation::LPARAM(&mut handles as *mut _ as isize),
            );
        }
        handles
            .iter()
            .filter_map(|&h| monitor_info(h))
            .collect()
    }

    /// Resolution + refresh only: `ChangeDisplaySettingsExW` with
    /// CDS_UPDATEREGISTRY so the mode survives reboot. Field-mask approach
    /// (MSDN): read the current DEVMODE first, then override only the three
    /// fields we change, so orientation/position/colour depth are preserved.
    fn apply_mode(&self, monitor_id: &str, mode: Mode) -> Result<(), String> {
        let dev = device_arg(monitor_id);
        let mut dm = DEVMODEW::default();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        // SAFETY: dm is valid with dmSize set; fills with current settings.
        let ok = unsafe {
            EnumDisplaySettingsExW(
                windows::core::PCWSTR(dev.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut dm as *mut _,
                Default::default(),
            )
            .as_bool()
        };
        if !ok {
            return Err(format!("could not read current mode of {monitor_id}"));
        }
        dm.dmPelsWidth = mode.width;
        dm.dmPelsHeight = mode.height;
        dm.dmDisplayFrequency = mode.refresh_hz;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        // SAFETY: valid device name and DEVMODEW; synchronous apply.
        let rc = unsafe {
            ChangeDisplaySettingsExW(
                windows::core::PCWSTR(dev.as_ptr()),
                Some(&dm as *const _),
                None,
                CDS_UPDATEREGISTRY,
                None,
            )
        };
        if rc == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else if rc == DISP_CHANGE_BADMODE {
            Err(format!("{mode} is not supported by the driver"))
        } else if rc == DISP_CHANGE_RESTART {
            Err(format!("{mode} requires a restart"))
        } else if rc == DISP_CHANGE_FAILED {
            Err(format!("the driver refused {mode}"))
        } else {
            Err(format!("ChangeDisplaySettingsExW returned {}", rc.0))
        }
    }
}

unsafe extern "system" fn enum_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut windows::Win32::Foundation::RECT,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::core::BOOL {
    let handles = unsafe { &mut *(lparam.0 as *mut Vec<HMONITOR>) };
    handles.push(hmonitor);
    true.into()
}

fn monitor_info(h: HMONITOR) -> Option<MonitorInfo> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: info is a valid zeroed MONITORINFOEXW with cbSize set;
    // GetMonitorInfoW fills it through the MONITORINFO base prefix.
    let ok = unsafe {
        GetMonitorInfoW(
            h,
            &mut info as *mut _ as *mut windows::Win32::Graphics::Gdi::MONITORINFO,
        )
    };
    if !ok.as_bool() {
        return None;
    };
    let device_name = info
        .szDevice
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| char::from_u32(c as u32).unwrap_or('?'))
        .collect::<String>();
    // MONITORINFOF_PRIMARY (dwFlags bit 0)
    let primary = info.monitorInfo.dwFlags & 0x1 != 0;
    let modes = enumerate_modes(&device_name);
    let current = current_mode(&device_name);
    Some(MonitorInfo { id: device_name, primary, current, modes })
}

fn device_arg(name: &str) -> Vec<u16> {
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

fn current_mode(device: &str) -> Option<Mode> {
    let dev = device_arg(device);
    let mut dm = DEVMODEW::default();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    // SAFETY: dm is a valid zeroed struct with dmSize set; EnumDisplaySettingsExW fills it.
    let ok = unsafe {
        EnumDisplaySettingsExW(
            windows::core::PCWSTR(dev.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut dm as *mut _,
            Default::default(),
        )
        .as_bool()
    };
    if !ok {
        return None;
    }
    Some(devmode_to_mode(&dm))
}

fn enumerate_modes(device: &str) -> Vec<Mode> {
    let dev = device_arg(device);
    let mut modes: Vec<Mode> = Vec::new();
    let mut i: u32 = 0;
    loop {
        let mut dm = DEVMODEW::default();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        // SAFETY: dm is a valid zeroed struct with dmSize set; EnumDisplaySettingsExW
        // fills it or returns FALSE when the mode index is out of range.
        let ok = unsafe {
            EnumDisplaySettingsExW(
                windows::core::PCWSTR(dev.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(i),
                &mut dm as *mut _,
                Default::default(),
            )
            .as_bool()
        };
        if !ok {
            break;
        }
        modes.push(devmode_to_mode(&dm));
        i += 1;
        if i > 1024 {
            break; // sane cap; real drivers report far fewer
        }
    }
    dedupe_sort_modes(modes)
}

// -- WM_DISPLAYCHANGE watcher -------------------------------------------------
// Message-only pattern: a dedicated thread with its own window + message
// loop. The callback must marshal back to the app thread itself.

static CALLBACK: Mutex<Option<ChangeCallback>> = Mutex::new(None);

unsafe extern "system" fn wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_DISPLAYCHANGE};
    if msg == WM_DISPLAYCHANGE {
        if let Ok(guard) = CALLBACK.lock() {
            if let Some(cb) = guard.as_ref() {
                cb();
            }
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    // SAFETY: standard DefWindowProcW passthrough.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub fn spawn_watcher(on_change: ChangeCallback) {
    if let Ok(mut guard) = CALLBACK.lock() {
        *guard = Some(on_change);
    }
    std::thread::spawn(move || {
        use windows::Win32::{
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::{
                CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassW, TranslateMessage,
                WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
            },
        };
        // SAFETY: window creation/message loop on this dedicated thread.
        unsafe {
            let class_name = windows::core::w!("SudareMonitorClass");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                lpszClassName: class_name,
                hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                eprintln!("sudare: RegisterClassW failed");
                return;
            }
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                windows::core::w!("Sudare Monitor"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(GetModuleHandleW(None).unwrap_or_default().into()),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("sudare: CreateWindowExW failed: {e}");
                    return;
                }
            };
            if hwnd.0.is_null() {
                eprintln!("sudare: CreateWindowExW returned null");
                return;
            }
            let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}
