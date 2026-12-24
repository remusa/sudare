//! Windows backend: GDI enumeration (`EnumDisplayMonitors`,
//! `GetMonitorInfoW`, `EnumDisplaySettingsExW`) plus a message-only
//! `WM_DISPLAYCHANGE` watcher window. Written from Win32 docs.

use super::{
    AudioEndpoint, ChangeCallback, Chord, DisplayBackend, HotkeyResults, KnownMonitor, Mode,
    MonitorInfo, dedupe_sort_modes,
};
use std::ffi::c_void;
use std::os::windows::io::IntoRawHandle;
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
    PHYSICAL_MONITOR, QueryDisplayConfig, QDC_ALL_PATHS, QDC_ONLY_ACTIVE_PATHS,
    SDC_ALLOW_CHANGES, SDC_APPLY, SDC_NO_OPTIMIZATION, SDC_SAVE_TO_DATABASE,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG, SDC_VALIDATE, SetDisplayConfig,
    SetMonitorBrightness, SetVCPFeature,
};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, LUID};
use windows::Win32::Media::Audio::{
    DEVICE_STATE, DEVICE_STATE_ACTIVE, DEVICE_STATEMASK_ALL, IMMDeviceEnumerator,
    MMDeviceEnumerator, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoInitializeEx, STGM_READ,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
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
use windows::Win32::Storage::FileSystem::{
    FILE_TYPE, FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType,
};
use windows::Win32::System::Console::{
    AttachConsole, FreeConsole, GetConsoleMode, GetConsoleProcessList, GetStdHandle, SetStdHandle,
    ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_DWORD, REG_SAM_FLAGS,
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};


// -- Audio ------------------------------------------------------------------
// Core Audio (documented) enumerates endpoints and reads the default one.
// Changing the default has no documented API: IPolicyConfig is the
// long-stable COM interface every tool uses, reached through its raw vtable.

/// `CoInitializeEx` for this thread; STA, and already-initialized is fine.
fn com_init() -> Result<(), String> {
    // SAFETY: no pointers; RPC_E_CHANGED_MODE means COM is up in another mode,
    // which is still usable for these calls.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_ok() || hr == windows::Win32::Foundation::RPC_E_CHANGED_MODE {
        Ok(())
    } else {
        Err(format!("CoInitializeEx failed: {}", hr.0))
    }
}

fn device_enumerator() -> Result<IMMDeviceEnumerator, String> {
    com_init()?;
    // SAFETY: MMDeviceEnumerator is a documented COM class of this interface.
    unsafe { windows::Win32::System::Com::CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|e| format!("audio device enumerator: {e}"))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Endpoint id + friendly name of one device, or nothing if it has no id.
fn endpoint_of(dev: &windows::Win32::Media::Audio::IMMDevice) -> Option<(String, String)> {
    // SAFETY: both calls return owned buffers on a valid device.
    let id = unsafe { dev.GetId() }.ok()?;
    let id = unsafe { id.to_string() }.unwrap_or_default();
    let store: IPropertyStore = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
    // SAFETY: the key exists on every endpoint; the variant is freed below.
    let name = unsafe {
        let v = store.GetValue(&PKEY_Device_FriendlyName).ok()?;
        let s = PropVariantToStringAlloc(&v).ok()?;
        let out = s.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(s.0 as *const _));
        out
    };
    Some((id, name))
}

fn enumerate_audio_endpoints() -> Vec<AudioEndpoint> {
    let Ok(en) = device_enumerator() else {
        return Vec::new();
    };
    // All states: a profile may reference a TV's HDMI output while it is off.
    // SAFETY: valid enumerator; COM pointers released by Drop.
    let Ok(coll) = (unsafe { en.EnumAudioEndpoints(eRender, DEVICE_STATE(DEVICE_STATEMASK_ALL)) }) else {
        return Vec::new();
    };
    let count = unsafe { coll.GetCount() }.unwrap_or(0);
    let mut out = Vec::new();
    for i in 0..count {
        // SAFETY: index in range of the collection.
        let Ok(dev) = (unsafe { coll.Item(i) }) else { continue };
        let available = unsafe { dev.GetState() }
            .map(|s| s.0 & DEVICE_STATE_ACTIVE.0 != 0)
            .unwrap_or(false);
        if let Some((id, name)) = endpoint_of(&dev) {
            out.push(AudioEndpoint { id, name, available });
        }
    }
    out
}

fn read_default_audio_endpoint() -> Option<String> {
    let en = device_enumerator().ok()?;
    // SAFETY: console role only - the communications device is never touched.
    let dev = unsafe { en.GetDefaultAudioEndpoint(eRender, eConsole) }.ok()?;
    let id = unsafe { dev.GetId() }.ok()?;
    unsafe { id.to_string() }.ok()
}

// Changing the default endpoint has no documented API. IPolicyConfig is the
// COM interface every tool uses for it: undocumented, but unchanged since
// Vista. Only its SetDefaultEndpoint slot is called, so the vtable is laid
// out by position, per the published PolicyConfig.h.
const CLSID_POLICY_CONFIG_CLIENT: windows::core::GUID =
    windows::core::GUID::from_u128(0x870AF99C_171D_4F9E_AF0D_E63DF40C2BC9);
const IID_IPOLICYCONFIG: windows::core::GUID =
    windows::core::GUID::from_u128(0xF8679F50_850A_41CF_9C72_430F290290C8);

#[repr(C)]
struct PolicyConfigVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const windows::core::GUID, *mut *mut c_void) -> windows::core::HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // GetMixFormat, GetDeviceFormat, ResetDeviceFormat, SetDeviceFormat,
    // GetProcessingPeriod, SetProcessingPeriod, GetShareMode, SetShareMode,
    // GetPropertyValue, SetPropertyValue: never called, only their slots matter.
    skipped: [usize; 10],
    set_default_endpoint: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> windows::core::HRESULT,
    set_endpoint_visibility: usize,
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoCreateInstance(
        rclsid: *const windows::core::GUID,
        punkouter: *mut c_void,
        dwclscontext: u32,
        riid: *const windows::core::GUID,
        ppv: *mut *mut c_void,
    ) -> windows::core::HRESULT;
}

/// Make one endpoint the default playback device for the console role.
/// Volume and the communications device are untouched.
fn switch_default_audio_endpoint(endpoint_id: &str) -> Result<(), String> {
    com_init()?;
    let mut obj: *mut c_void = std::ptr::null_mut();
    // SAFETY: valid class/interface ids; obj is an owned COM pointer released
    // below. The vtable layout is asserted by the call succeeding.
    let hr = unsafe {
        CoCreateInstance(
            &CLSID_POLICY_CONFIG_CLIENT,
            std::ptr::null_mut(),
            CLSCTX_ALL.0,
            &IID_IPOLICYCONFIG,
            &mut obj,
        )
    };
    if hr.is_err() || obj.is_null() {
        return Err(format!("IPolicyConfig unavailable: {}", hr.0));
    }
    // SAFETY: a COM object's first word is its vtable pointer.
    let vtbl = unsafe { &*(*(obj as *mut *const PolicyConfigVtbl)) };
    let id = wide(endpoint_id);
    // eConsole = 0: the default device for normal playback.
    let hr = unsafe { (vtbl.set_default_endpoint)(obj, id.as_ptr(), 0) };
    unsafe { (vtbl.release)(obj) };
    if hr.is_err() {
        return Err(format!("setting default endpoint failed: {}", hr.0));
    }
    Ok(())
}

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

    /// Move active display sources to new desktop origins, all in one
    /// `SetDisplayConfig` call (the only way: it takes the whole layout, so
    /// moving one source onto another's space only works when the whole set
    /// is supplied). `positions` are `(GDI device name, x, y)`; each must
    /// name an active source. `SDC_SAVE_TO_DATABASE` persists across reboots.
    fn set_positions(&self, positions: &[(String, i32, i32)]) -> Result<(), String> {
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

            // Map every supplied name to a source mode index; a name that is
            // not an active source is an error (the caller saw a stale list).
            let mut wanted: Vec<(u32, (i32, i32))> = Vec::new();
            for (name, x, y) in positions {
                let mi = paths
                    .iter()
                    .filter_map(|p| {
                        source_name(p).filter(|n| n == name).map(|_| unsafe {
                            // SAFETY: active paths always carry a valid source mode index.
                            p.sourceInfo.Anonymous.modeInfoIdx
                        })
                    })
                    .next();
                match mi {
                    Some(mi) => wanted.push((mi, (*x, *y))),
                    None => return Err(format!("{name} not found in DisplayConfig")),
                }
            }
            // Mirrored paths share one source mode; conflicting positions for
            // the same source cannot both win.
            for (i, (mi, pos)) in wanted.iter().enumerate() {
                if wanted[..i]
                    .iter()
                    .any(|(other, p)| other == mi && p != pos)
                {
                    return Err("two monitors share one source with different positions".to_string());
                }
            }
            for (mi, (x, y)) in &wanted {
                if let Some(m) = modes.get_mut(*mi as usize) {
                    // SAFETY: the union access is valid for a source mode index.
                    unsafe {
                        m.Anonymous.sourceMode.position.x = *x;
                        m.Anonymous.sourceMode.position.y = *y;
                    }
                }
            }
            let flags = SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE;
            // SAFETY: arrays are the full active configuration with positions
            // changed; SDC_APPLY validates before applying.
            let rc = unsafe { SetDisplayConfig(Some(&paths), Some(&modes), flags) };
            return if rc == 0 {
                Ok(())
            } else {
                Err(format!("SetDisplayConfig failed with code {rc}"))
            };
        }
        Err("display configuration kept changing; try again".to_string())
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

    /// Every display the system knows about, attached or detached, from
    /// `QDC_ALL_PATHS` so a software-detached TV is still listed (and can be
    /// re-attached).
    fn known_monitors(&self) -> Vec<KnownMonitor> {
        let Some((all_paths, _)) = query_display_config(QDC_ALL_PATHS) else {
            return Vec::new();
        };
        let mut out: Vec<KnownMonitor> = Vec::new();
        for p in &all_paths {
            if !p.targetInfo.targetAvailable.as_bool() {
                continue;
            }
            let Some((device_path, friendly)) = target_name(p) else { continue };
            if device_path.is_empty() {
                continue;
            }
            if out
                .iter()
                .any(|k| k.stable_id.eq_ignore_ascii_case(&device_path))
            {
                continue;
            }
            out.push(KnownMonitor {
                stable_id: device_path,
                name: friendly,
                active: p.flags & PATH_ACTIVE != 0,
            });
        }
        out
    }

    /// Attach/detach displays by stable id in one `SetDisplayConfig` call.
    /// Active targets are reused from the active topology (keeping their
    /// source/target modes); a re-attached target supplies its path from
    /// `QDC_ALL_PATHS` with no explicit mode so Windows picks the default,
    /// then the caller sets the mode. `SDC_VALIDATE` runs first; a plan with
    /// a mode-less attached path may retry with `SDC_ALLOW_CHANGES`.
    fn set_enabled(&self, changes: &[(String, bool)]) -> Result<(), String> {
        let Some((act_paths, act_modes)) = query_display_config(QDC_ONLY_ACTIVE_PATHS) else {
            return Err("QueryDisplayConfig(active) failed".to_string());
        };
        let Some((all_paths, _)) = query_display_config(QDC_ALL_PATHS) else {
            return Err("QueryDisplayConfig(all) failed".to_string());
        };
        let key_of = |p: &DISPLAYCONFIG_PATH_INFO| -> Option<String> {
            target_name(p).map(|(d, _)| d.to_ascii_lowercase())
        };
        let mut desired: Vec<String> = act_paths.iter().filter_map(key_of).collect();
        for (sid, enable) in changes {
            let key = sid.to_ascii_lowercase();
            let known = all_paths.iter().any(|p| {
                p.targetInfo.targetAvailable.as_bool()
                    && key_of(p).as_deref() == Some(key.as_str())
            });
            if !known {
                return Err(format!("{sid} is not a known display"));
            }
            if *enable {
                if !desired.contains(&key) {
                    desired.push(key);
                }
            } else {
                desired.retain(|d| d != &key);
            }
        }
        if desired.is_empty() {
            return Err("cannot detach the last display".to_string());
        }
        let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = Vec::new();
        for key in &desired {
            if let Some(p) = act_paths
                .iter()
                .find(|p| key_of(p).as_deref() == Some(key.as_str()))
            {
                paths.push(*p);
                continue;
            }
            // Re-attach: take an available path for the target, preferring a
            // source no other desired display is using.
            let mut cands: Vec<&DISPLAYCONFIG_PATH_INFO> = all_paths
                .iter()
                .filter(|p| {
                    p.targetInfo.targetAvailable.as_bool()
                        && key_of(p).as_deref() == Some(key.as_str())
                })
                .collect();
            let used_sources: Vec<(u32, u32)> = paths
                .iter()
                .map(|q| (q.sourceInfo.adapterId.LowPart, q.sourceInfo.id))
                .collect();
            cands.sort_by_key(|p| {
                used_sources.contains(&(p.sourceInfo.adapterId.LowPart, p.sourceInfo.id))
            });
            let Some(&mut_p) = cands.first() else {
                return Err(format!("no available path for {key}"));
            };
            let mut np = *mut_p;
            np.flags |= PATH_ACTIVE;
            // SAFETY: union access on a path copy; modeInfoIdx is the active member.
            unsafe {
                np.sourceInfo.Anonymous.modeInfoIdx = MODE_INDEX_INVALID;
                np.targetInfo.Anonymous.modeInfoIdx = MODE_INDEX_INVALID;
            }
            np.targetInfo.refreshRate.Numerator = 0;
            np.targetInfo.refreshRate.Denominator = 0;
            np.targetInfo.scanLineOrdering =
                windows::Win32::Devices::Display::DISPLAYCONFIG_SCANLINE_ORDERING_UNSPECIFIED;
            if np.targetInfo.rotation.0 == 0 {
                np.targetInfo.rotation =
                    windows::Win32::Devices::Display::DISPLAYCONFIG_ROTATION_IDENTITY;
            }
            if np.targetInfo.scaling.0 == 0 {
                np.targetInfo.scaling =
                    windows::Win32::Devices::Display::DISPLAYCONFIG_SCALING_PREFERRED;
            }
            paths.push(np);
        }
        let modes = act_modes;
        let mode_less = paths.iter().any(|p| {
            // SAFETY: union access; modeInfoIdx is the active member.
            let mi = unsafe { p.targetInfo.Anonymous.modeInfoIdx };
            mi == MODE_INDEX_INVALID
        });
        let base = SDC_USE_SUPPLIED_DISPLAY_CONFIG;
        // SAFETY: arrays are a complete display configuration; SDC_VALIDATE
        // checks without applying.
        let mut flags = base;
        let mut rc = unsafe { SetDisplayConfig(Some(&paths), Some(&modes), SDC_VALIDATE | base) };
        if rc != 0 && mode_less {
            flags = base | SDC_ALLOW_CHANGES;
            // SAFETY: same, allowing Windows to resolve the mode-less path.
            rc = unsafe { SetDisplayConfig(Some(&paths), Some(&modes), SDC_VALIDATE | flags) };
        }
        if rc != 0 {
            return Err(format!("SetDisplayConfig validation failed with code {rc}"));
        }
        // SAFETY: validated configuration; apply and persist.
        let rc = unsafe {
            SetDisplayConfig(
                Some(&paths),
                Some(&modes),
                SDC_APPLY | flags | SDC_SAVE_TO_DATABASE | SDC_NO_OPTIMIZATION,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(format!("SetDisplayConfig failed with code {rc}"))
        }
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

    fn scale_choices(&self, monitor_id: &str) -> Result<Option<Vec<u32>>, String> {
        let info = dpi_scale_info(monitor_id)?;
        Ok(Some(scale_choices_from_reply(&info)))
    }

    fn set_scale_live(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        set_scale_live_windows(monitor_id, percent)
    }

    fn set_rotation(&self, monitor_id: &str, rotation: crate::Rotation) -> Result<(), String> {
        set_rotation_windows(monitor_id, rotation)
    }

    fn audio_endpoints(&self) -> Vec<AudioEndpoint> {
        enumerate_audio_endpoints()
    }

    fn default_audio_endpoint(&self) -> Option<String> {
        read_default_audio_endpoint()
    }

    fn set_default_audio_endpoint(&self, endpoint_id: &str) -> Result<(), String> {
        switch_default_audio_endpoint(endpoint_id)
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
    /// `DISPLAYCONFIG_PATH_TARGET_INFO.rotation` (MSDN: 2=90, 3=180, 4=270;
    /// 0/1 = identity). The GDI DEVMODE `dmDisplayOrientation` is the same
    /// 0..3 scale (DMDO_DEFAULT/90/180/270), so the path value is mapped
    /// straight across on read.
    rotation: Option<crate::Rotation>,
}

/// Bit 0 of `DISPLAYCONFIG_PATH_INFO.flags` (MSDN DISPLAYCONFIG_PATH_ACTIVE).
const PATH_ACTIVE: u32 = 1;
/// `DISPLAYCONFIG_PATH_*_INFO.modeInfoIdx` "not supplied" sentinel (MSDN).
const MODE_INDEX_INVALID: u32 = u32::MAX;

/// `QueryDisplayConfig` with the buffer-size retry loop, for the given
/// query flags. `None` on failure.
fn query_display_config(
    flags: windows::Win32::Devices::Display::QUERY_DISPLAY_CONFIG_FLAGS,
) -> Option<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>)> {
    for _ in 0..5 {
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        // SAFETY: out-params are valid locals.
        let rc = unsafe { GetDisplayConfigBufferSizes(flags, &mut num_paths, &mut num_modes) };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
        // SAFETY: buffers sized from the call above; counts are in/out.
        let rc = unsafe {
            QueryDisplayConfig(
                flags,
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
            return None;
        }
        paths.truncate(num_paths as usize);
        modes.truncate(num_modes as usize);
        return Some((paths, modes));
    }
    None
}

/// Target device path + friendly name of any path (active or not).
fn target_name(path: &DISPLAYCONFIG_PATH_INFO) -> Option<(String, String)> {
    let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
    tgt.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
    tgt.header.size = std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
    tgt.header.adapterId = path.targetInfo.adapterId;
    tgt.header.id = path.targetInfo.id;
    // SAFETY: valid request packet for this path's target.
    if unsafe { DisplayConfigGetDeviceInfo(&mut tgt.header) } != 0 {
        return None;
    }
    Some((wide_str(&tgt.monitorDevicePath), wide_str(&tgt.monitorFriendlyDeviceName)))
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

    // DISPLAYCONFIG_ROTATION: 0 = identity (older), 1 = IDENTITY, 2 = ROTATE90,
    // 3 = ROTATE180, 4 = ROTATE270. Anything else (0 or out of range) reads as
    // unknown; the GDI DEVMODE read is the fallback for the reported value
    // in `monitor_info`.
    let rotation = match path.targetInfo.rotation.0 {
        1 => Some(crate::Rotation::Landscape),
        2 => Some(crate::Rotation::Portrait),
        3 => Some(crate::Rotation::LandscapeFlipped),
        4 => Some(crate::Rotation::PortraitFlipped),
        _ => None,
    };
    Some(TargetEntry {
        gdi_name: wide_str(&src.viewGdiDeviceName),
        monitor_device_path: wide_str(&tgt.monitorDevicePath),
        friendly_name: wide_str(&tgt.monitorFriendlyDeviceName),
        hdr_supported,
        hdr_enabled,
        adapter_id,
        target_id,
        rotation,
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
    // rcMonitor is the full monitor rectangle in physical desktop pixels
    // (virtual screen coordinates); it is what the arrangement view draws.
    let rc = info.monitorInfo.rcMonitor;
    let rect = Some(crate::Rect {
        x: rc.left,
        y: rc.top,
        width: (rc.right - rc.left).max(0) as u32,
        height: (rc.bottom - rc.top).max(0) as u32,
    });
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
    // Orientation from the DEVMODE the current mode was read with (the
    // DisplayConfig path value is only a cross-check and can lag on a
    // rotation that has not re-enumerated yet).
    let rotation = current_rotation(&device_name).or_else(|| target.and_then(|t| t.rotation));
    Some(MonitorInfo { id: device_name, stable_id, name, primary, current, scale_percent, rotation, hdr, rect, modes })
}

/// Per-monitor DPI awareness, so GetDpiForMonitor reports the monitor's real
/// scale instead of the virtualized system one.
/// Processes currently attached to our console (0 = none at all).
fn console_processes() -> usize {
    let mut pids = [0u32; 2];
    // SAFETY: valid array and length; the call only writes pids.
    unsafe { GetConsoleProcessList(&mut pids) as usize }
}

/// stdin is a terminal (as opposed to a pipe or a file).
fn stdin_is_terminal() -> bool {
    let mut mode = windows::Win32::System::Console::CONSOLE_MODE(0);
    // SAFETY: no arguments; an invalid handle is handled by the call below.
    let Ok(handle) = (unsafe { GetStdHandle(STD_INPUT_HANDLE) }) else {
        return false;
    };
    // SAFETY: valid handle and out-param; it only fails when stdin is not a
    // console, which is exactly the answer we want.
    unsafe { GetConsoleMode(handle, &mut mode).is_ok() }
}

/// What kind of object a standard handle refers to (0 when it is invalid).
fn handle_type(handle: HANDLE) -> FILE_TYPE {
    // SAFETY: GetFileType only inspects the handle; an invalid one reports
    // FILE_TYPE_UNKNOWN instead of failing.
    unsafe { GetFileType(handle) }
}

/// Reattach to the parent process's console, if any: the window subsystem
/// starts with none, but a terminal that launched us still has one.
pub fn attach_parent_console() {
    // SAFETY: no arguments or pointers; failure only means there is no parent
    // console (Explorer, logon), which is fine.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_err() {
        return;
    }
    // AttachConsole sets no standard handles, and an inherited one may not be
    // usable for output (PowerShell hands a GUI process a pipe it stops
    // reading once it returns to the prompt). Point the process at the console
    // devices, except where a handle is a real stream: a file or pipe someone
    // redirected us into.
    for (std, name) in [
        (STD_OUTPUT_HANDLE, "CONOUT$"),
        (STD_ERROR_HANDLE, "CONOUT$"),
        (STD_INPUT_HANDLE, "CONIN$"),
    ] {
        // SAFETY: no arguments; an invalid handle comes back as an error.
        let current = unsafe { GetStdHandle(std) }.unwrap_or_default();
        let kind = handle_type(current);
        if kind == FILE_TYPE_DISK || kind == FILE_TYPE_PIPE {
            continue;
        }
        // std keeps the handle for the life of the process, so the file is
        // leaked on purpose rather than closed while still in use.
        if let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(name) {
            // SAFETY: the handle stays open for the process lifetime.
            let _ = unsafe { SetStdHandle(std, HANDLE(file.into_raw_handle())) };
        }
    }
}

/// Free the console window when it was created for us at logon.
pub fn detach_logon_console() {
    if crate::should_detach_console(false, stdin_is_terminal(), console_processes()) {
        // SAFETY: detaching from a console we own; failure is harmless.
        let _ = unsafe { FreeConsole() };
    }
}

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

/// Wake message for the listener loop: posted by `HotkeyHandle::replace`
/// so a blocked `GetMessageW` returns and drains the command channel.
const WM_HOTKEY_CMD: u32 = 0x8000 + 0x4711;

/// A command to the listener thread. `Replace` swaps the binding set live
/// and answers on its channel; `Shutdown` unregisters everything and ends
/// the loop.
pub enum HotkeyCmd {
    Replace(Vec<(String, Chord)>, std::sync::mpsc::Sender<HotkeyResults>),
    Shutdown,
}

/// Caller-side handle: send a command, then wake the loop with a posted
/// message (registering/unregistering must happen on the thread that owns
/// the message queue).
pub struct HotkeyHandle {
    tx: std::sync::mpsc::Sender<HotkeyCmd>,
    thread_id: u32,
}

impl HotkeyHandle {
    fn wake(&self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
        // Best effort: if the post fails the thread is gone and the reply
        // channel will report it.
        let _ = unsafe {
            PostThreadMessageW(
                self.thread_id,
                WM_HOTKEY_CMD,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }

    pub fn replace(&self, bindings: Vec<(String, Chord)>) -> HotkeyResults {
        let (reply_tx, reply_rx) = std::sync::mpsc::channel();
        if self.tx.send(HotkeyCmd::Replace(bindings.clone(), reply_tx)).is_err() {
            return bindings
                .into_iter()
                .map(|(name, _)| (name, Err("hotkey listener is not running".to_string())))
                .collect();
        }
        self.wake();
        reply_rx.recv().unwrap_or_else(|_| {
            bindings
                .into_iter()
                .map(|(name, _)| (name, Err("hotkey listener stopped".to_string())))
                .collect()
        })
    }
}

pub fn spawn_hotkeys(
    bindings: Vec<(String, Chord)>,
    on_hotkey: std::sync::Arc<dyn Fn(&str) + Send + Sync + 'static>,
) -> (HotkeyHandle, HotkeyResults) {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel::<HotkeyCmd>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<(u32, HotkeyResults)>();
    std::thread::spawn(move || {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
            UnregisterHotKey,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            DispatchMessageW, GetMessageW, MSG, TranslateMessage, WM_HOTKEY,
        };
        // (id, name, chord) per live registration; ids start at 1 (0 is
        // reserved by RegisterHotKey for "swap with hwnd").
        let mut registered: Vec<(i32, String, Chord)> = Vec::new();
        let mut next_id: i32 = 1;
        let mut register_set = |want: &[(String, Chord)],
                                registered: &mut Vec<(i32, String, Chord)>,
                                next_id: &mut i32|
         -> HotkeyResults {
            let plan = crate::plan_replace(registered, want, *next_id);
            *next_id = plan.next_id;
            for id in &plan.unregister {
                // SAFETY: None hwnd matches how the id was registered.
                let _ = unsafe { UnregisterHotKey(None, *id) };
                registered.retain(|(r, _, _)| r != id);
            }
            let mut results: HotkeyResults = Vec::new();
            let mut fresh: std::collections::HashMap<i32, Result<(), String>> =
                std::collections::HashMap::new();
            for (id, name, chord) in &plan.register {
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
                if chord.win {
                    mods |= MOD_WIN;
                }
                // SAFETY: None hwnd = post WM_HOTKEY to this thread's queue.
                match unsafe { RegisterHotKey(None, *id, mods, chord.key.vk()) } {
                    Ok(()) => {
                        registered.push((*id, name.clone(), *chord));
                        fresh.insert(*id, Ok(()));
                    }
                    Err(e) => {
                        fresh.insert(
                            *id,
                            Err(format!(
                                "{chord} could not be registered ({e}) — another app may hold it"
                            )),
                        );
                    }
                }
            }
            for (name, chord) in want {
                if registered.iter().any(|(_, n, c)| n == name && c == chord) {
                    results.push((name.clone(), Ok(())));
                } else {
                    let res = plan
                        .register
                        .iter()
                        .find(|(_, n, _)| n == name)
                        .and_then(|(id, _, _)| fresh.get(id).cloned())
                        .unwrap_or_else(|| Err("hotkey not registered".to_string()));
                    results.push((name.clone(), res));
                }
            }
            results
        };
        let initial = register_set(&bindings, &mut registered, &mut next_id);
        // The caller blocks on this: registration is done, results are final.
        let _ = ready_tx.send((unsafe { GetCurrentThreadId() }, initial));
        let mut msg = MSG::default();
        // SAFETY: message loop owns the registrations for this thread.
        unsafe {
            let mut running = true;
            while running && GetMessageW(&mut msg, None, 0, 0).as_bool() {
                if msg.message == WM_HOTKEY {
                    let id = msg.wParam.0 as i32;
                    if let Some((_, name, _)) = registered.iter().find(|(r, _, _)| *r == id) {
                        on_hotkey(name);
                    }
                } else if msg.message == WM_HOTKEY_CMD {
                    // Drain every queued command before the next wait.
                    loop {
                        match cmd_rx.try_recv() {
                            Ok(HotkeyCmd::Replace(want, reply)) => {
                                let results = register_set(&want, &mut registered, &mut next_id);
                                let _ = reply.send(results);
                            }
                            Ok(HotkeyCmd::Shutdown) => {
                                running = false;
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                }
                let _ = TranslateMessage(&msg);
                let _ = DispatchMessageW(&msg);
            }
            for (id, _, _) in &registered {
                let _ = UnregisterHotKey(None, *id);
            }
        }
    });
    let (thread_id, results) = ready_rx.recv().unwrap_or((0, Vec::new()));
    (HotkeyHandle { tx: cmd_tx, thread_id }, results)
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


// -- Orientation --------------------------------------------------------------

/// Current `dmDisplayOrientation` from the monitor's live DEVMODE.
fn current_rotation(device_name: &str) -> Option<crate::Rotation> {
    let dev = device_arg(device_name);
    let mut dm = DEVMODEW::default();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    // SAFETY: dm is valid with dmSize set; fills with the current mode.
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
    // SAFETY: DEVMODEW_0_1 is the display-oriented union member (MSDN: the
    // positional member is valid for display devmodes, not print).
    let deg = unsafe { dm.Anonymous1.Anonymous2.dmDisplayOrientation.0 };
    crate::Rotation::from_degrees(deg * 90)
}

/// Rotate one monitor through the DEVMODE orientation field only, keeping
/// every other field of the current mode (the same field-mask discipline as
/// `apply_mode`). `CDS_UPDATEREGISTRY` persists it; on a failed apply the
/// previous DEVMODE is written back.
fn set_rotation_windows(device_name: &str, rotation: crate::Rotation) -> Result<(), String> {
    use windows::Win32::Graphics::Gdi::DM_DISPLAYORIENTATION;
    let dev = device_arg(device_name);
    let mut dm = DEVMODEW::default();
    dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
    // SAFETY: dm valid with dmSize; fills with current settings.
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
        return Err(format!("could not read current mode of {device_name}"));
    }
    let previous = dm;
    let want = match rotation {
        crate::Rotation::Landscape => 0,
        crate::Rotation::Portrait => 1,
        crate::Rotation::LandscapeFlipped => 2,
        crate::Rotation::PortraitFlipped => 3,
    };
    // Portrait (90/270) swaps the pixel width and height; Windows rejects a
    // rotation whose resolution is not what that orientation allows with
    // DISP_CHANGE_BADMODE (-2). The current DEVMODE read above already has the
    // right width/height for an already-portrait panel, so only swap when the
    // current orientation is the other axis pair.
    let cur_deg = unsafe { dm.Anonymous1.Anonymous2.dmDisplayOrientation.0 };
    let cur_portrait = cur_deg == 1 || cur_deg == 3;
    let want_portrait = want == 1 || want == 3;
    if cur_portrait != want_portrait {
        std::mem::swap(&mut dm.dmPelsWidth, &mut dm.dmPelsHeight);
        dm.dmFields |= DM_PELSWIDTH | DM_PELSHEIGHT;
    }
    // SAFETY: union member for display devmodes (see current_rotation).
    unsafe {
        dm.Anonymous1.Anonymous2.dmDisplayOrientation =
            windows::Win32::Graphics::Gdi::DEVMODE_DISPLAY_ORIENTATION(want);
    }
    dm.dmFields |= DM_DISPLAYORIENTATION;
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
        return Ok(());
    }
    // Failed apply: put the old mode back so a half-applied rotation cannot
    // stick. Best-effort; the error below is the one to report.
    // SAFETY: previous is a full DEVMODEW read from the same device.
    let _ = unsafe {
        ChangeDisplaySettingsExW(
            windows::core::PCWSTR(dev.as_ptr()),
            Some(&previous as *const _),
            None,
            CDS_UPDATEREGISTRY,
            None,
        )
    };
    Err(format!(
        "ChangeDisplaySettingsExW({device_name}, rotation={}) failed with code {}",
        rotation.degrees(),
        rc.0
    ))
}

// -- Live scale (WinDisplay parity) ------------------------------------------
// GET_DPI_SCALE / SET_DPI_SCALE are the long-stable undocumented DisplayConfig
// packets (-3 / -4): GET returns the step bounds RELATIVE to the display's
// recommended scale, SET takes the relative step. Same wire format WinDisplay
// uses; parsing is kept in a pure function so the math is testable without
// Windows.

/// `DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE` (undocumented, -3).
const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE =
    windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE(-3);
/// `DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE` (undocumented, -4).
const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE =
    windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_TYPE(-4);

#[repr(C)]
struct DpiScaleGetPkt {
    header: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min_scale_rel: i32,
    cur_scale_rel: i32,
    max_scale_rel: i32,
}

#[repr(C)]
struct DpiScaleSetPkt {
    header: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    scale_rel: i32,
}

use crate::{scale_choices_for, DpiScaleReply};

/// `GET_DPI_SCALE` against the live active source for `monitor_id`.
fn dpi_scale_info(monitor_id: &str) -> Result<DpiScaleReply, String> {
    use std::mem::size_of;
    for _ in 0..5 {
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        // SAFETY: out-params valid; buffer sizes from the API.
        let rc = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("GetDisplayConfigBufferSizes failed with code {}", rc.0));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
        // SAFETY: buffers sized from the call above.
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
        let Some(p) = paths.iter().find(|p| source_name(p).as_deref() == Some(monitor_id)) else {
            return Err(format!("{monitor_id} not found in DisplayConfig"));
        };
        let mut pkt = DpiScaleGetPkt {
            header: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE,
                size: size_of::<DpiScaleGetPkt>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            },
            min_scale_rel: 0,
            cur_scale_rel: 0,
            max_scale_rel: 0,
        };
        // SAFETY: fully initialised request packet for a live source.
        let rc = unsafe { DisplayConfigGetDeviceInfo(&mut pkt.header) };
        if rc != 0 {
            return Err(format!(
                "DisplayConfigGetDeviceInfo(GET_DPI_SCALE) for {monitor_id} failed with code {rc}"
            ));
        }
        return Ok(DpiScaleReply {
            min_scale_rel: pkt.min_scale_rel,
            cur_scale_rel: pkt.cur_scale_rel,
            max_scale_rel: pkt.max_scale_rel,
        });
    }
    Err("display configuration kept changing; try again".to_string())
}

fn scale_choices_from_reply(reply: &DpiScaleReply) -> Vec<u32> {
    scale_choices_for(*reply)
}

/// Live scale change + persistence, WinDisplay's flow: map the percent to a
/// ladder index, compute the relative step against the display's recommended
/// scale, `SET_DPI_SCALE` (takes effect immediately), then write the same
/// relative step to `DpiValue` so a reboot keeps it. The registry write
/// reuses the existing `write_scale_step` backup discipline.
fn set_scale_live_windows(monitor_id: &str, percent: u32) -> Result<(), String> {
    use std::mem::size_of;
    let Some(target_idx) = crate::scale_index(percent) else {
        return Err(format!(
            "{percent}% is not a standard step ({:?})",
            crate::SCALE_STEPS
        ));
    };
    let reply = dpi_scale_info(monitor_id)?;
    let recommended_idx = (-reply.min_scale_rel) as i64;
    let rel_i64 = target_idx as i64 - recommended_idx;
    let len = crate::SCALE_STEPS.len() as i64;
    let lo = (recommended_idx + reply.min_scale_rel as i64).max(0);
    let hi = (recommended_idx + reply.max_scale_rel as i64).min(len - 1);
    if rel_i64 < reply.min_scale_rel as i64 || rel_i64 > reply.max_scale_rel as i64 || lo > hi {
        return Err(format!(
            "{percent}% is outside this display's supported range ({}..={})",
            crate::SCALE_STEPS[lo.max(0) as usize], crate::SCALE_STEPS[hi.max(0) as usize]
        ));
    }
    let rel = rel_i64 as i32;

    // Resolve the live source again for the SET packet (GET and SET are two
    // calls; the source can only be stable for the same display).
    let mut set_done = false;
    for _ in 0..5 {
        let mut num_paths: u32 = 0;
        let mut num_modes: u32 = 0;
        // SAFETY: out-params valid.
        let rc = unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut num_paths, &mut num_modes)
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("GetDisplayConfigBufferSizes failed with code {}", rc.0));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); num_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); num_modes as usize];
        // SAFETY: buffers from the call above.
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
        let Some(p) = paths.iter().find(|p| source_name(p).as_deref() == Some(monitor_id)) else {
            return Err(format!("{monitor_id} not found in DisplayConfig"));
        };
        let pkt = DpiScaleSetPkt {
            header: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE,
                size: size_of::<DpiScaleSetPkt>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            },
            scale_rel: rel,
        };
        // SAFETY: fully initialised SET packet for a live source.
        let rc = unsafe {
            DisplayConfigSetDeviceInfo(&pkt.header as *const _)
        };
        if rc != 0 {
            return Err(format!(
                "DisplayConfigSetDeviceInfo(SET_DPI_SCALE) for {monitor_id} failed with code {rc}"
            ));
        }
        set_done = true;
        break;
    }
    if !set_done {
        return Err("display configuration kept changing; try again".to_string());
    }

    // Persist the relative step in PerMonitorSettings, same as the
    // sign-in-only path. A registry problem does not undo the live change;
    // report it as the error so the caller can log, like WinDisplay warns.
    let stable = stable_id_of(monitor_id)?;
    let backup = scale_backup_file();
    let line = write_scale_step(&stable, rel, &backup)?;
    let _ = line;
    Ok(())
}

/// Where the live-scale path writes its `DpiValue` backup: next to the
/// app's settings file, same place the app's sign-in-only path uses.
fn scale_backup_file() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .map(|d| d.join("dev.remusa.sudare").join("permonitor-backup.reg"))
        .unwrap_or_else(|| std::path::PathBuf::from("permonitor-backup.reg"));
    base
}
