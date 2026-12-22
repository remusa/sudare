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
