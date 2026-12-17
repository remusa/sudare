//! Windows backend: GDI enumeration (`EnumDisplayMonitors`,
//! `GetMonitorInfoW`, `EnumDisplaySettingsExW`) plus a message-only
//! `WM_DISPLAYCHANGE` watcher window. Written from Win32 docs.

use super::{ChangeCallback, Chord, DisplayBackend, HotkeyResults, Mode, MonitorInfo, dedupe_sort_modes};
use std::sync::Mutex;
use windows::Win32::Devices::Display::{
    DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
    DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
    DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE,
    DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
    DestroyPhysicalMonitor, DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo,
    GetDisplayConfigBufferSizes, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    CapabilitiesRequestAndCapabilitiesReply, GetCapabilitiesStringLength,
    GetPhysicalMonitorsFromHMONITOR, GetVCPFeatureAndVCPFeatureReply, MC_VCP_CODE_TYPE,
    PHYSICAL_MONITOR, QueryDisplayConfig, QDC_ONLY_ACTIVE_PATHS, SetMonitorBrightness, SetVCPFeature,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, LUID};
use windows::Win32::Graphics::Gdi::{
    CDS_UPDATEREGISTRY, ChangeDisplaySettingsExW, DEVMODEW,
    DISP_CHANGE_BADMODE, DISP_CHANGE_FAILED, DISP_CHANGE_RESTART, DISP_CHANGE_SUCCESSFUL,
    DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    EnumDisplayMonitors, EnumDisplaySettingsExW, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};

use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SAM_FLAGS,
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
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
        // One DisplayConfig query for the whole enumeration (identity, EDID
        // name, HDR state) rather than one per monitor.
        let targets = query_active_targets();
        handles
            .iter()
            .filter_map(|&h| monitor_info(h, &targets))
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

    /// HDR = advanced-color state (the Win10 mechanism; DISPLAYCONFIG
    /// GET/SET_ADVANCED_COLOR_INFO/STATE). The GDI name is resolved to the
    /// DisplayConfig target live — never persisted.
    fn set_hdr(&self, monitor_id: &str, enable: bool) -> Result<(), String> {
        let targets = query_active_targets();
        let t = targets
            .iter()
            .find(|t| t.gdi_name == monitor_id)
            .ok_or_else(|| format!("{monitor_id} not found in DisplayConfig"))?;
        if !t.hdr_supported {
            return Err(format!("{} does not support HDR", t.friendly_name));
        }
        let mut set = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE::default();
        set.header.r#type = DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE;
        set.header.size = std::mem::size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>() as u32;
        set.header.adapterId = t.adapter_id;
        set.header.id = t.target_id;
        // Bit 0 = enableAdvancedColor (MSDN). The wrapper is a union, so the
        // field write is unsafe; the value is fully initialised just below.
        unsafe { set.Anonymous.Anonymous._bitfield = u32::from(enable) };
        // SAFETY: fully initialised request packet for a known active target.
        let rc = unsafe { DisplayConfigSetDeviceInfo(&set.header) };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("DisplayConfigSetDeviceInfo(HDR) failed with code {rc}"))
        }
    }

    /// Make one display the primary by moving the desktop origin to it
    /// (MSDN: the primary is the source whose position is (0,0)). The old
    /// primary takes the target's previous position, so no two sources
    /// overlap. `SDC_SAVE_TO_DATABASE` persists it across reboots.
    fn make_primary(&self, monitor_id: &str) -> Result<(), String> {
        use windows::Win32::Devices::Display::{
            SDC_APPLY, SDC_SAVE_TO_DATABASE, SDC_USE_SUPPLIED_DISPLAY_CONFIG, SetDisplayConfig,
        };
        for _ in 0..5 {
            let mut num_paths: u32 = 0;
            let mut num_modes: u32 = 0;
            // SAFETY: out-params are valid locals.
            let rc = unsafe {
                GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
            };
            if rc != ERROR_SUCCESS {
                return Err(format!("GetDisplayConfigBufferSizes failed with code {}", rc.0));
            }
            let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
            let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
            // SAFETY: buffers sized from the call above; counts are in/out.
            let rc = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut num_paths,
                    paths.as_mut_ptr(),
                    &mut num_modes,
                    modes.as_mut_ptr(),
                    None,
                )
            };
            if rc == ERROR_INSUFFICIENT_BUFFER {
                continue;
            }
            if rc != ERROR_SUCCESS {
                return Err(format!("QueryDisplayConfig failed with code {}", rc.0));
            }
            paths.truncate(num_paths as usize);
            modes.truncate(num_modes as usize);

            let mut target_mode: Option<u32> = None;
            let mut origin_mode: Option<u32> = None;
            for p in &paths {
                let Some(name) = source_name(p) else { continue };
                // The union access is unsafe; active paths always carry a valid source mode index.
                let mi = unsafe { p.sourceInfo.Anonymous.modeInfoIdx };
                if name == monitor_id {
                    target_mode = Some(mi);
                }
                if let Some(m) = modes.get(mi as usize) {
                    // infoType is source for a source mode index; read the position.
                    let pos = unsafe { m.Anonymous.sourceMode.position };
                    if pos.x == 0 && pos.y == 0 {
                        origin_mode = Some(mi);
                    }
                }
            }
            let Some(t_mode) = target_mode else {
                return Err(format!("{monitor_id} not found in DisplayConfig"));
            };
            let Some(o_mode) = origin_mode else {
                return Err("no source at the desktop origin".to_string());
            };
            if t_mode == o_mode {
                // Already primary (or mirrored: both paths share one source).
                return Ok(());
            }
            // SAFETY: distinct source mode indices; swap the two desktop positions.
            unsafe {
                let t_pos = modes[t_mode as usize].Anonymous.sourceMode.position;
                let o_pos = modes[o_mode as usize].Anonymous.sourceMode.position;
                modes[t_mode as usize].Anonymous.sourceMode.position = o_pos;
                modes[o_mode as usize].Anonymous.sourceMode.position = t_pos;
            }
            let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE;
            // SAFETY: the arrays are the full active configuration with one
            // position pair swapped; SDC_APPLY validates before applying.
            let rc = unsafe { SetDisplayConfig(Some(&paths), Some(&modes), flags) };
            return if rc == 0 {
                Ok(())
            } else {
                Err(format!("SetDisplayConfig failed with code {rc}"))
            };
        }
        Err("display configuration kept changing; try again".to_string())
    }

    fn scale_setting(&self, monitor_id: &str) -> Result<Option<(String, i32)>, String> {
        let stable = stable_id_of(monitor_id)?;
        read_scale_step(&stable).map(Some)
    }

    fn set_scale_step(
        &self,
        monitor_id: &str,
        step: i32,
        backup: &std::path::Path,
    ) -> Result<String, String> {
        let stable = stable_id_of(monitor_id)?;
        write_scale_step(&stable, step, backup)
    }

    fn restore_scale_step(
        &self,
        monitor_id: &str,
        backup: &std::path::Path,
    ) -> Result<String, String> {
        let stable = stable_id_of(monitor_id)?;
        restore_scale_step(&stable, backup)
    }

    fn brightness(&self, monitor_id: &str) -> Result<Option<u32>, String> {
        with_physical_monitor(monitor_id, |h| {
            // DDC reads intermittently fail on real panels (a successful set
            // can be followed by a FALSE read); retry before concluding the
            // panel has no control.
            for _ in 0..3 {
                if let Some((min, cur, max)) = read_brightness_raw(h) {
                    return Ok(Some(super::brightness_percent(cur, min, max)));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None)
        })
    }

    fn set_brightness(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        with_physical_monitor(monitor_id, |h| {
            let (min, _, max) = read_brightness_raw(h)
                .ok_or_else(|| format!("{monitor_id} has no DDC brightness control"))?;
            let raw = super::brightness_raw(percent, min, max);
            if write_brightness_raw(h, raw) {
                Ok(())
            } else {
                Err(format!("writing brightness failed on {monitor_id}"))
            }
        })
    }

    fn contrast(&self, monitor_id: &str) -> Result<Option<u32>, String> {
        with_physical_monitor(monitor_id, |h| {
            for _ in 0..3 {
                if let Some((min, cur, max)) = read_vcp_raw(h, VCP_CONTRAST) {
                    return Ok(Some(super::brightness_percent(cur, min, max)));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None)
        })
    }

    fn set_contrast(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        with_physical_monitor(monitor_id, |h| {
            let (min, _, max) = read_vcp_raw(h, VCP_CONTRAST)
                .ok_or_else(|| format!("{monitor_id} has no DDC contrast control"))?;
            let raw = super::brightness_raw(percent, min, max);
            if write_vcp_raw(h, VCP_CONTRAST, raw) {
                Ok(())
            } else {
                Err(format!("writing contrast failed on {monitor_id}"))
            }
        })
    }

    fn vcp(&self, monitor_id: &str, code: u8) -> Result<Option<(u32, u32)>, String> {
        with_physical_monitor(monitor_id, |h| {
            for _ in 0..3 {
                if let Some((_, cur, max)) = read_vcp_raw(h, code) {
                    return Ok(Some((cur, max)));
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None)
        })
    }

    fn set_vcp(&self, monitor_id: &str, code: u8, raw: u32) -> Result<(), String> {
        with_physical_monitor(monitor_id, |h| {
            if write_vcp_raw(h, code, raw) {
                Ok(())
            } else {
                Err(format!("writing VCP 0x{code:02x} failed on {monitor_id}"))
            }
        })
    }

    fn capabilities(&self, monitor_id: &str) -> Result<Option<String>, String> {
        with_physical_monitor(monitor_id, |h| {
            let mut len = 0u32;
            // SAFETY: h is a live physical monitor handle; len is a valid out-param.
            if unsafe { GetCapabilitiesStringLength(h, &mut len) } == 0 || len == 0 {
                return Ok(None);
            }
            let mut buf = vec![0u8; len as usize];
            // SAFETY: buf is exactly the length the API just reported.
            if unsafe { CapabilitiesRequestAndCapabilitiesReply(h, &mut buf) } == 0 {
                return Ok(None);
            }
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            Ok(Some(String::from_utf8_lossy(&buf[..end]).into_owned()))
        })
    }
}

/// MCCS VCP codes for the panel controls we drive.
const VCP_BRIGHTNESS: u8 = 0x10;
const VCP_CONTRAST: u8 = 0x12;

/// Raw (min, current, max) brightness; `GetMonitorBrightness` first, then the
/// generic VCP query because some panels answer one but not the other.
fn read_brightness_raw(h: windows::Win32::Foundation::HANDLE) -> Option<(u32, u32, u32)> {
    let (mut min, mut cur, mut max) = (0u32, 0u32, 0u32);
    // SAFETY: h is a live physical monitor handle; out-params are valid.
    if unsafe { GetMonitorBrightness(h, &mut min, &mut cur, &mut max) } != 0 {
        return Some((min, cur, max));
    }
    read_vcp_raw(h, VCP_BRIGHTNESS)
}

/// Write raw brightness; same two-step fallback as the read.
fn write_brightness_raw(h: windows::Win32::Foundation::HANDLE, raw: u32) -> bool {
    // SAFETY: h is a live physical monitor handle; raw is inside the panel's range.
    if unsafe { SetMonitorBrightness(h, raw) } != 0 {
        return true;
    }
    write_vcp_raw(h, VCP_BRIGHTNESS, raw)
}

/// Generic MCCS VCP read: (0, current, max) or None when the panel refuses.
fn read_vcp_raw(h: windows::Win32::Foundation::HANDLE, code: u8) -> Option<(u32, u32, u32)> {
    let mut code_type = MC_VCP_CODE_TYPE(0);
    let (mut cur, mut max) = (0u32, 0u32);
    // SAFETY: h is a live handle; out-params valid. VCP values are absolute, min is 0.
    if unsafe {
        GetVCPFeatureAndVCPFeatureReply(h, code, Some(&mut code_type), &mut cur, Some(&mut max))
    } != 0
    {
        return Some((0, cur, max));
    }
    None
}

fn write_vcp_raw(h: windows::Win32::Foundation::HANDLE, code: u8, raw: u32) -> bool {
    // SAFETY: h is a live handle; raw is inside the panel's range for this code.
    (unsafe { SetVCPFeature(h, code, raw) }) != 0
}

/// HMONITOR of the monitor whose GDI name is `id`.
fn hmonitor_for(id: &str) -> Option<HMONITOR> {
    struct Ctx<'a> {
        target: &'a str,
        found: Option<HMONITOR>,
    }
    unsafe extern "system" fn cb(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut windows::Win32::Foundation::RECT,
        lparam: windows::Win32::Foundation::LPARAM,
    ) -> windows::core::BOOL {
        // SAFETY: lparam is the Ctx pointer passed below; the call is synchronous.
        let ctx = unsafe { &mut *(lparam.0 as *mut Ctx) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: info is sized and valid for the call.
        if unsafe { GetMonitorInfoW(hmon, &mut info.monitorInfo) }.as_bool()
            && wide_str(&info.szDevice) == ctx.target
        {
            ctx.found = Some(hmon);
            return false.into();
        }
        true.into()
    }
    let mut ctx = Ctx { target: id, found: None };
    // SAFETY: ctx outlives the synchronous enumeration; cb matches MONITORENUMPROC.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            windows::Win32::Foundation::LPARAM(&mut ctx as *mut _ as isize),
        );
    }
    ctx.found
}

/// Run `f` on the first physical monitor behind the GDI name, destroying the
/// handle afterwards. DDC calls are slow (tens of ms) and can fail on cables
/// without a DDC line; that is reported, never silent.
fn with_physical_monitor<T>(
    id: &str,
    f: impl FnOnce(windows::Win32::Foundation::HANDLE) -> Result<T, String>,
) -> Result<T, String> {
    let hmon = hmonitor_for(id).ok_or_else(|| format!("no HMONITOR for {id}"))?;
    let mut n = 0u32;
    // SAFETY: hmon is live; n is an out-param.
    unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut n) }
        .map_err(|e| format!("no physical monitors for {id}: {e}"))?;
    if n == 0 {
        return Err(format!("no physical monitors for {id}"));
    }
    let mut pms = vec![PHYSICAL_MONITOR::default(); n as usize];
    // SAFETY: pms has exactly n entries, as the API requires.
    unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, &mut pms) }.map_err(|e| e.to_string())?;
    let result = f(pms[0].hPhysicalMonitor);
    for pm in &pms {
        // SAFETY: handles came from the call above and are destroyed once.
        let _ = unsafe { DestroyPhysicalMonitor(pm.hPhysicalMonitor) };
    }
    result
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

fn wide_str(buf: &[u16]) -> String {
    buf.iter()
        .take_while(|&&c| c != 0)
        .map(|&c| char::from_u32(c as u32).unwrap_or('?'))
        .collect()
}

/// GDI device name (`\\.\DISPLAY1`) of a path's source.
fn source_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<String> {
    let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
    src.header.adapterId = path.sourceInfo.adapterId;
    src.header.id = path.sourceInfo.id;
    // SAFETY: valid request packet for this path's source.
    if unsafe { DisplayConfigGetDeviceInfo(&mut src.header) } != 0 {
        return None;
    }
    Some(wide_str(&src.viewGdiDeviceName))
}

// -- DisplayConfig identity + HDR --------------------------------------------
// Live identity per active path: GDI name (apply handle) -> EDID monitor
// device path (persisted identity), friendly name, HDR support/state.

struct TargetEntry {
    gdi_name: String,
    monitor_device_path: String,
    friendly_name: String,
    hdr_supported: bool,
    hdr_enabled: bool,
    adapter_id: LUID,
    target_id: u32,
}

fn query_active_targets() -> Vec<TargetEntry> {
    // GetDisplayConfigBufferSizes then QueryDisplayConfig can race with a
    // hotplug; on ERROR_INSUFFICIENT_BUFFER re-read the sizes (MSDN).
    for _ in 0..5 {
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        // SAFETY: out-params are valid locals.
        let rc = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes) };
        if rc != ERROR_SUCCESS {
            return Vec::new();
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
        // SAFETY: buffers sized from the call above; counts are in/out.
        let rc = unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut num_paths,
                paths.as_mut_ptr(),
                &mut num_modes,
                modes.as_mut_ptr(),
                None,
            )
        };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if rc != ERROR_SUCCESS {
            return Vec::new();
        }
        paths.truncate(num_paths as usize);
        return paths.iter().filter_map(target_entry).collect();
    }
    Vec::new()
}

fn target_entry(path: &DISPLAYCONFIG_PATH_INFO) -> Option<TargetEntry> {
    let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
    src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
    src.header.size = std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
    src.header.adapterId = path.sourceInfo.adapterId;
    src.header.id = path.sourceInfo.id;
    // SAFETY: valid request packet for this path's source.
    if unsafe { DisplayConfigGetDeviceInfo(&mut src.header) } != 0 {
        return None;
    }

    let adapter_id = path.targetInfo.adapterId;
    let target_id = path.targetInfo.id;
    let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    tgt.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
    tgt.header.adapterId = adapter_id;
    tgt.header.id = target_id;
    // SAFETY: valid request packet for this path's target.
    if unsafe { DisplayConfigGetDeviceInfo(&mut tgt.header) } != 0 {
        return None;
    }

    let mut aci = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
    aci.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO;
    aci.header.size = std::mem::size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32;
    aci.header.adapterId = adapter_id;
    aci.header.id = target_id;
    // SAFETY: valid request packet for this target.
    let (mut hdr_supported, mut hdr_enabled) = (false, false);
    if unsafe { DisplayConfigGetDeviceInfo(&mut aci.header) } == 0 {
        // SAFETY: the call above succeeded, so the union field was filled by
        // DisplayConfigGetDeviceInfo. Bits (MSDN): 0 supported, 1 enabled.
        let bits = unsafe { aci.Anonymous.Anonymous._bitfield };
        hdr_supported = bits & 0x1 != 0; // advancedColorSupported
        hdr_enabled = bits & 0x2 != 0; // advancedColorEnabled
    }

    Some(TargetEntry {
        gdi_name: wide_str(&src.viewGdiDeviceName),
        monitor_device_path: wide_str(&tgt.monitorDevicePath),
        friendly_name: wide_str(&tgt.monitorFriendlyDeviceName),
        hdr_supported,
        hdr_enabled,
        adapter_id,
        target_id,
    })
}

fn monitor_info(h: HMONITOR, targets: &[TargetEntry]) -> Option<MonitorInfo> {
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
    let device_name = wide_str(&info.szDevice);
    // MONITORINFOF_PRIMARY (dwFlags bit 0)
    let primary = info.monitorInfo.dwFlags & 0x1 != 0;
    let modes = enumerate_modes(&device_name);
    let current = current_mode(&device_name);
    let scale_percent = scale_dpi(h);
    // Identity from DisplayConfig when the path is active; GDI name only as
    // a last-resort fallback (e.g. during 640x480 fallback enumeration).
    let target = targets.iter().find(|t| t.gdi_name == device_name);
    let stable_id = target
        .map(|t| t.monitor_device_path.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| device_name.clone());
    let name = target.map(|t| t.friendly_name.clone()).unwrap_or_default();
    let hdr = target.and_then(|t| t.hdr_supported.then_some(t.hdr_enabled));
    Some(MonitorInfo { id: device_name, stable_id, name, primary, current, scale_percent, hdr, modes })
}

/// Per-monitor DPI awareness, so GetDpiForMonitor reports the monitor's real
/// scale instead of the virtualized system one.
pub fn init_dpi_awareness() {
    // SAFETY: no arguments, no pointers; a failure only means awareness was
    // already set (by the manifest or the window layer), which is fine.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Live effective scale from the OS (per-monitor DPI / 96).
fn scale_dpi(h: HMONITOR) -> Option<u32> {
    let mut x: u32 = 0;
    let mut y: u32 = 0;
    // SAFETY: valid monitor handle and out-params; shcore is always present
    // on Win8.1+. Fails only for an invalid handle, which we map to None.
    unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y).ok()? };
    Some((x * 100 + 48) / 96)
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

// -- RegisterHotKey listener --------------------------------------------------
// Same message-loop pattern as the watcher, but the thread's queue receives
// WM_HOTKEY (RegisterHotKey with a NULL window posts to the thread).

pub fn spawn_hotkeys(
    bindings: Vec<(String, Chord)>,
    on_hotkey: std::sync::Arc<dyn Fn(&str) + Send + Sync + 'static>,
) -> HotkeyResults {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey,
            UnregisterHotKey,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, TranslateMessage, WM_HOTKEY,
        };
        let mut by_id: std::collections::HashMap<i32, String> = std::collections::HashMap::new();
        let mut results: HotkeyResults = Vec::new();
        for (i, (name, chord)) in bindings.iter().enumerate() {
            // Ids start at 1: 0 is reserved by RegisterHotKey for "swap with hwnd".
            let id = i as i32 + 1;
            let mut mods: HOT_KEY_MODIFIERS = MOD_NOREPEAT;
            if chord.ctrl {
                mods |= MOD_CONTROL;
            }
            if chord.shift {
                mods |= MOD_SHIFT;
            }
            if chord.alt {
                mods |= MOD_ALT;
            }
            // SAFETY: None hwnd = post WM_HOTKEY to this thread's queue.
            let res = unsafe { RegisterHotKey(None, id, mods, chord.key.vk()) };
            match res {
                Ok(()) => {
                    by_id.insert(id, name.clone());
                    results.push((name.clone(), Ok(())));
                }
                Err(e) => results.push((
                    name.clone(),
                    Err(format!("{chord} could not be registered ({e}) — another app may hold it")),
                )),
            }
        }
        // The caller blocks on this: registration is done, results are final.
        let _ = tx.send(results);
        let mut msg = MSG::default();
        // SAFETY: message loop owns the registrations for this thread.
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_HOTKEY {
                    let id = msg.wParam.0 as i32;
                    if let Some(name) = by_id.get(&id) {
                        on_hotkey(name);
                    }
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            for id in by_id.keys() {
                let _ = UnregisterHotKey(None, *id);
            }
        }
    });
    rx.recv().unwrap_or_default()
}
// Message-only pattern: a dedicated thread with its own window + message
// loop. The callback must marshal back to the app thread itself.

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

// -- Per-monitor scale (registry) -------------------------------------------
// Windows keeps per-monitor scale in HKCU\Control Panel\Desktop\
// PerMonitorSettings\<monitor key>\DpiValue, a step RELATIVE to the display's
// recommended scale (0 = recommended). The key name is the EDID identity
// (manufacturer + product hex + serial string) plus instance suffixes and a
// path hash, so a live monitor is matched to it by its EDID prefix.

/// Where Windows stores the per-monitor scale steps.
const PER_MONITOR: &str = r"Control Panel\Desktop\PerMonitorSettings";

/// An open registry key, closed on drop.
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful RegOpenKeyExW.
        unsafe { let _ = RegCloseKey(self.0); }
    }
}

fn reg_open(root: HKEY, path: &str, access: REG_SAM_FLAGS) -> Result<RegKey, String> {
    let p = device_arg(path);
    let mut key = HKEY::default();
    // SAFETY: NUL-terminated path, valid out-param.
    let rc = unsafe { RegOpenKeyExW(root, windows::core::PCWSTR(p.as_ptr()), None, access, &mut key) };
    if rc.is_err() {
        return Err(format!("cannot open registry key {path}: {}", rc.0));
    }
    Ok(RegKey(key))
}

/// One registry value: (type, bytes). `None` when the value does not exist.
fn reg_get(key: HKEY, name: &str) -> Result<Option<(u32, Vec<u8>)>, String> {
    let n = device_arg(name);
    let mut ty = REG_VALUE_TYPE_default();
    let mut len = 0u32;
    // SAFETY: valid key and NUL-terminated name; a NULL buffer asks the size.
    let rc = unsafe {
        RegQueryValueExW(key, windows::core::PCWSTR(n.as_ptr()), None, Some(&mut ty), None, Some(&mut len))
    };
    if rc.is_err() {
        return Ok(None);
    }
    let mut buf = vec![0u8; len as usize];
    // SAFETY: buf is `len` bytes, len is the same in/out count.
    let rc = unsafe {
        RegQueryValueExW(
            key,
            windows::core::PCWSTR(n.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut len),
        )
    };
    if rc.is_err() {
        return Err(format!("cannot read registry value {name}: {}", rc.0));
    }
    buf.truncate(len as usize);
    Ok(Some((ty.0, buf)))
}

fn REG_VALUE_TYPE_default() -> windows::Win32::System::Registry::REG_VALUE_TYPE {
    windows::Win32::System::Registry::REG_VALUE_TYPE(0)
}

/// All subkey names of one key, in registry order.
fn reg_subkeys(path: &str) -> Result<Vec<String>, String> {
    let key = reg_open(HKEY_CURRENT_USER, path, KEY_READ)?;
    let mut out = Vec::new();
    for i in 0u32.. {
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: fixed buffer with its length; unused out-params are NULL.
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                i,
                Some(windows::core::PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if rc == ERROR_NO_MORE_ITEMS {
            break;
        }
        if rc.is_err() {
            return Err(format!("cannot enumerate {path}: {}", rc.0));
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    Ok(out)
}

/// EDID identity prefix used inside PerMonitorSettings key names, e.g.
/// `SAM7753HNBY400244` (manufacturer + product hex + serial string).
pub fn edid_identity(edid: &[u8]) -> Result<String, String> {
    if edid.len() < 128 {
        return Err("EDID shorter than a base block".to_string());
    }
    let word = u16::from_be_bytes([edid[8], edid[9]]);
    let letters = [(word >> 10) & 0x1f, (word >> 5) & 0x1f, word & 0x1f];
    if letters.iter().any(|c| *c == 0) {
        return Err("EDID has no manufacturer id".to_string());
    }
    let mfg: String = letters.iter().map(|c| char::from(b'A' + (*c as u8) - 1)).collect();
    let product = u16::from_le_bytes([edid[10], edid[11]]);
    // Serial number is the 0xFF text descriptor; absent on many panels.
    let serial = (54..126)
        .step_by(18)
        .find_map(|d| {
            let desc = edid.get(d..d + 18)?;
            (desc[..4] == [0, 0, 0, 0xFF]).then(|| {
                let raw = &desc[5..18];
                let end = raw.iter().position(|b| *b == 0x0A || *b == 0).unwrap_or(raw.len());
                String::from_utf8_lossy(&raw[..end]).trim().to_string()
            })
        })
        .unwrap_or_default();
    Ok(format!("{mfg}{product:04X}{serial}"))
}

/// `<id>\<instance>` out of `\\?\DISPLAY#<id>#<instance>#{guid}`.
fn display_enum_parts(stable_id: &str) -> Option<(String, String)> {
    let rest = stable_id.strip_prefix(r"\\?\DISPLAY#")?;
    let mut parts = rest.split('#');
    Some((parts.next()?.to_string(), parts.next()?.to_string()))
}

/// The live stable_id for a GDI device name.
fn stable_id_of(monitor_id: &str) -> Result<String, String> {
    WindowsBackend
        .monitors()
        .into_iter()
        .find(|m| m.id == monitor_id)
        .map(|m| m.stable_id)
        .ok_or_else(|| format!("no monitor named {monitor_id}"))
}

/// The PerMonitorSettings subkey holding this monitor's scale step. Refuses
/// when the EDID prefix matches zero or several keys instead of guessing.
fn per_monitor_key(stable_id: &str) -> Result<String, String> {
    let (id, instance) =
        display_enum_parts(stable_id).ok_or_else(|| format!("not a display device path: {stable_id}"))?;
    let params = format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{id}\{instance}\Device Parameters");
    let key = reg_open(HKEY_LOCAL_MACHINE, &params, KEY_READ)?;
    let (_, edid) = reg_get(key.0, "EDID")?
        .ok_or_else(|| format!("{stable_id} has no EDID in the registry"))?;
    let prefix = edid_identity(&edid)?;
    let hits: Vec<String> = reg_subkeys(PER_MONITOR)?
        .into_iter()
        .filter(|k| k.starts_with(&prefix))
        .collect();
    match hits.len() {
        1 => Ok(hits.into_iter().next().unwrap()),
        0 => Err(format!("no per-monitor settings key starts with {prefix}")),
        n => Err(format!(
            "{n} per-monitor settings keys start with {prefix}; refusing to guess: {}",
            hits.join(", ")
        )),
    }
}

/// Stored scale step (0 = recommended) and its registry key name.
fn read_scale_step(stable_id: &str) -> Result<(String, i32), String> {
    let name = per_monitor_key(stable_id)?;
    let key = reg_open(HKEY_CURRENT_USER, &format!(r"{PER_MONITOR}\{name}"), KEY_READ)?;
    let (ty, data) = reg_get(key.0, "DpiValue")?
        .ok_or_else(|| format!("{name} has no DpiValue"))?;
    if ty != REG_DWORD.0 || data.len() < 4 {
        return Err(format!("{name}\\DpiValue is not a DWORD"));
    }
    Ok((name, i32::from_le_bytes([data[0], data[1], data[2], data[3]])))
}

/// Write a scale step, backing the old value up to `backup` (a .reg file)
/// first. Returns a before/after line for the log.
fn write_scale_step(stable_id: &str, step: i32, backup: &std::path::Path) -> Result<String, String> {
    let (name, old) = read_scale_step(stable_id)?;
    // One backup file per monitor key, so a second display cannot overwrite it.
    let backup = &crate::backup_path_for(backup, &name);
    let reg = format!(
        "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\{PER_MONITOR}\\{name}]\r\n\"DpiValue\"=dword:{:08x}\r\n",
        old as u32
    );
    if let Some(dir) = backup.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("backup dir {}: {e}", dir.display()))?;
    }
    std::fs::write(backup, reg).map_err(|e| format!("backup {}: {e}", backup.display()))?;
    let key = reg_open(HKEY_CURRENT_USER, &format!(r"{PER_MONITOR}\{name}"), KEY_SET_VALUE)?;
    let value = device_arg("DpiValue");
    let data = step.to_le_bytes();
    // SAFETY: valid key, NUL-terminated name, 4-byte DWORD buffer.
    let rc = unsafe {
        RegSetValueExW(key.0, windows::core::PCWSTR(value.as_ptr()), None, REG_DWORD, Some(&data))
    };
    if rc.is_err() {
        return Err(format!("cannot write {name}\\DpiValue: {}", rc.0));
    }
    Ok(format!("{name}: DpiValue {old} -> {step} (backup {})", backup.display()))
}

fn restore_scale_step(stable_id: &str, backup: &std::path::Path) -> Result<String, String> {
    let (name, cur) = read_scale_step(stable_id)?;
    let path = crate::backup_path_for(backup, &name);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("backup {}: {e}", path.display()))?;
    let (key, step) = crate::parse_scale_backup(&text)
        .ok_or_else(|| format!("{} is not a sudare backup", path.display()))?;
    if key != name {
        return Err(format!("backup is for {key}, not {name}"));
    }
    let hkey = reg_open(HKEY_CURRENT_USER, &format!(r"{PER_MONITOR}\{name}"), KEY_SET_VALUE)?;
    let value = device_arg("DpiValue");
    let data = step.to_le_bytes();
    // SAFETY: valid key, NUL-terminated name, 4-byte DWORD buffer.
    let rc = unsafe {
        RegSetValueExW(hkey.0, windows::core::PCWSTR(value.as_ptr()), None, REG_DWORD, Some(&data))
    };
    if rc.is_err() {
        return Err(format!(r"cannot write {name}\DpiValue: {}", rc.0));
    }
    Ok(format!("{name}: DpiValue {cur} -> {step} restored from {}", path.display()))
}
