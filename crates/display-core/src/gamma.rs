//! Per-monitor gamma ramp read/write (GDI `GetDeviceGammaRamp` /
//! `SetDeviceGammaRamp` on each monitor's `CreateDCW` device).
//!
//! Windows implementation only; other platforms return `None`/`false` so the
//! night-light engine degrades to "no gamma support" and says so.

use crate::MonitorInfo;

const RAMP_LEN: usize = 3 * 256;

#[cfg(windows)]
mod imp {
    use super::RAMP_LEN;
    use windows::Win32::Graphics::Gdi::{CreateDCW, DeleteDC};
    use windows::Win32::UI::ColorSystem::{GetDeviceGammaRamp, SetDeviceGammaRamp};
    use windows::core::PCWSTR;

    /// Get the device gamma ramp (256 red, 256 green, 256 blue, `0..65535`).
    /// `None` when the output rejects gamma control (HDR outputs, some
    /// drivers) or the device cannot open.
    pub fn get_gamma(device_name: &str) -> Option<[u16; RAMP_LEN]> {
        let device: Vec<u16> = device_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: the device string is a NUL-terminated buffer owned here and
        // outlives the call; `CreateDCW(NULL, device, NULL, NULL)` opens the
        // display's DC (the MSDN pattern for per-monitor gamma).
        let hdc = unsafe {
            CreateDCW(
                PCWSTR::null(),
                PCWSTR::from_raw(device.as_ptr()),
                PCWSTR::null(),
                None,
            )
        };
        if hdc.is_invalid() {
            return None;
        }
        let mut ramp = [0u16; RAMP_LEN];
        // SAFETY: `ramp` is 768 u16s, exactly what the API fills; hdc is a
        // live DC from CreateDCW and is closed below either way.
        let ok = unsafe { GetDeviceGammaRamp(hdc, ramp.as_mut_ptr().cast()) }.as_bool();
        // SAFETY: hdc came from CreateDCW and is still open.
        let _ = unsafe { DeleteDC(hdc) };
        ok.then_some(ramp)
    }

    /// Write a gamma ramp (768 values: R, G, B). `false` when the output
    /// does not accept gamma control or the write is rejected.
    pub fn set_gamma(device_name: &str, ramp: &[u16; RAMP_LEN]) -> bool {
        let device: Vec<u16> = device_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: same device-buffer pattern as `get_gamma`.
        let hdc = unsafe {
            CreateDCW(
                PCWSTR::null(),
                PCWSTR::from_raw(device.as_ptr()),
                PCWSTR::null(),
                None,
            )
        };
        if hdc.is_invalid() {
            return false;
        }
        // SAFETY: `ramp` is the full 768-entry buffer the API reads; hdc is
        // live for the call and closed below either way.
        let ok = unsafe { SetDeviceGammaRamp(hdc, ramp.as_ptr().cast()) }.as_bool();
        // SAFETY: hdc came from CreateDCW and is still open.
        let _ = unsafe { DeleteDC(hdc) };
        ok
    }
}

#[cfg(not(windows))]
mod imp {
    use super::RAMP_LEN;

    pub fn get_gamma(_device_name: &str) -> Option<[u16; RAMP_LEN]> {
        None
    }

    pub fn set_gamma(_device_name: &str, _ramp: &[u16; RAMP_LEN]) -> bool {
        false
    }
}

/// Get the device gamma ramp (256 red, 256 green, 256 blue, `0..65535`) for
/// the GDI display name (`\\.\DISPLAY1`).
pub fn get_gamma(device_name: &str) -> Option<[u16; RAMP_LEN]> {
    imp::get_gamma(device_name)
}

/// Write a gamma ramp (768 values: R, G, B). `false` when the output does
/// not accept gamma control or the write is rejected by the driver.
pub fn set_gamma(device_name: &str, ramp: &[u16; RAMP_LEN]) -> bool {
    imp::set_gamma(device_name, ramp)
}

/// Whether this output accepts gamma control at all (cheap `Get` probe).
pub fn supports(device_name: &str) -> bool {
    get_gamma(device_name).is_some()
}

/// Monitors whose gamma ramps the OS reports as controllable.
pub fn gamma_monitors(monitors: &[MonitorInfo]) -> Vec<String> {
    monitors
        .iter()
        .filter(|m| supports(&m.id))
        .map(|m| m.id.clone())
        .collect()
}

/// Windows app/system theme (LightSwitch-style). Returns the current
/// `(AppsUseLightTheme, SystemUsesLightTheme)` DWORDs (default 1 when the
/// key or value is missing). Non-Windows returns `None`.
#[cfg(windows)]
pub fn get_windows_theme() -> Option<(u32, u32)> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RegOpenKeyExW, RegQueryValueExW,
    };
    use windows::core::PCWSTR;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    let ok = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    }
    .is_ok();
    if !ok {
        return Some((1, 1));
    }
    let read = |name: &str| -> u32 {
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut ty = windows::Win32::System::Registry::REG_VALUE_TYPE::default();
        let mut data = [0u8; 4];
        let mut len = data.len() as u32;
        let r = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR::from_raw(name.as_ptr()),
                None,
                Some(&mut ty),
                Some(data.as_mut_ptr()),
                Some(&mut len),
            )
        };
        if r.is_ok() && ty == REG_DWORD && len >= 4 {
            u32::from_le_bytes(data)
        } else {
            1
        }
    };
    let apps = read("AppsUseLightTheme");
    let system = read("SystemUsesLightTheme");
    unsafe { windows::Win32::System::Registry::RegCloseKey(hkey) }.ok();
    Some((apps, system))
}

#[cfg(not(windows))]
pub fn get_windows_theme() -> Option<(u32, u32)> {
    None
}

/// Write both theme DWORDs and broadcast `WM_SETTINGCHANGE("ImmersiveColorSet")`.
/// `light=true` => light (1), `false` => dark (0). Returns Ok on success.
#[cfg(windows)]
pub fn set_windows_theme(light: bool) -> Result<(), String> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    use windows::core::PCWSTR;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if res.is_err() { return Err(format!("RegOpenKeyExW: {res:?}")); }
    let val: u32 = if light { 1 } else { 0 };
    let bytes = val.to_le_bytes();
    for name in ["AppsUseLightTheme", "SystemUsesLightTheme"] {
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let r = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR::from_raw(name.as_ptr()),
                None,
                REG_DWORD,
                Some(&bytes),
            )
        };
        if r.is_err() { return Err(format!("RegSetValueExW: {r:?}")); }
    }
    unsafe { windows::Win32::System::Registry::RegCloseKey(hkey) }.ok();
    // Broadcast so explorer/apps reload.
    let msg: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(msg.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            5000,
            None,
        )
    };
    Ok(())
}

/// Restore previously captured registry values (exact DWORDs).
#[cfg(windows)]
pub fn restore_windows_theme(prev: (u32, u32)) -> Result<(), String> {
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, RegOpenKeyExW, RegSetValueExW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
    };
    use windows::core::PCWSTR;
    let subkey: Vec<u16> = r#"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"#
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut hkey = windows::Win32::System::Registry::HKEY::default();
    let res = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR::from_raw(subkey.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if res.is_err() { return Err(format!("RegOpenKeyExW: {res:?}")); }
    for (name, val) in [("AppsUseLightTheme", prev.0), ("SystemUsesLightTheme", prev.1)] {
        let name: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = val.to_le_bytes();
        let r = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR::from_raw(name.as_ptr()),
                None,
                REG_DWORD,
                Some(&bytes),
            )
        };
        if r.is_err() { return Err(format!("RegSetValueExW: {r:?}")); }
    }
    unsafe { windows::Win32::System::Registry::RegCloseKey(hkey) }.ok();
    let msg: Vec<u16> = "ImmersiveColorSet\0".encode_utf16().collect();
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            windows::Win32::Foundation::WPARAM(0),
            windows::Win32::Foundation::LPARAM(msg.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            5000,
            None,
        )
    };
    Ok(())
}

#[cfg(not(windows))]
pub fn restore_windows_theme(_prev: (u32, u32)) -> Result<(), String> {
    Err("windows theme switching is Windows-only".into())
}

#[cfg(not(windows))]
pub fn set_windows_theme(_light: bool) -> Result<(), String> {
    Err("windows theme switching is Windows-only".into())
}

/// Turn the displays off now: the same broadcast the classic "Turn off
/// display" shortcut sends. Any input wakes them again, so this is not a
/// power setting and nothing is persisted.
#[cfg(windows)]
pub fn sleep_display() -> Result<(), String> {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        HWND_BROADCAST, SC_MONITORPOWER, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SYSCOMMAND,
    };
    // SAFETY: broadcast with a documented system command; the result value
    // is unused and a hung window is abandoned after the timeout.
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SYSCOMMAND,
            WPARAM(SC_MONITORPOWER as usize),
            LPARAM(2), // 2 = display off, -1 = on, 1 = low power
            SMTO_ABORTIFHUNG,
            1000,
            None,
        );
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn sleep_display() -> Result<(), String> {
    Err("sleeping the display is Windows-only".into())
}
