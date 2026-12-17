//! System sleep / display-off timeouts.
//!
//! Reads the active power scheme's AC values through PowrProf (locale-free,
//! unlike parsing `powercfg /query` output) and writes one value back.
//! Guardrails live in the UI: current value is always shown first, a change
//! needs an explicit Confirm, and the original stays one Restore away.

/// AC timeouts in minutes; 0 means "never".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SleepSettings {
    /// System standby.
    pub standby_min: u32,
    /// Display off.
    pub display_off_min: u32,
}

/// Firmware/OS values are in seconds; the UI talks minutes.
#[cfg_attr(not(windows), allow(dead_code))] // used by the Windows backend and tests
pub fn secs_to_min(secs: u32) -> u32 {
    secs / 60
}

#[cfg_attr(not(windows), allow(dead_code))]
pub fn min_to_secs(min: u32) -> u32 {
    min.saturating_mul(60)
}

#[cfg(windows)]
pub use win::{read, write_standby};

#[cfg(not(windows))]
pub fn read() -> Result<SleepSettings, String> {
    Err("sleep settings are Windows-only for now".to_string())
}

#[cfg(not(windows))]
pub fn write_standby(_min: u32) -> Result<(), String> {
    Err("sleep settings are Windows-only for now".to_string())
}

#[cfg(windows)]
mod win {
    use super::{SleepSettings, secs_to_min};
    use windows::Win32::Foundation::{ERROR_SUCCESS, HLOCAL, LocalFree};
    use windows::Win32::System::Power::{
        PowerGetActiveScheme, PowerReadACValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
    };
    use windows::core::GUID;

    // powersetting.h values, defined here because the windows crate does not
    // export the power-setting GUIDs.
    const SLEEP_SUBGROUP: GUID = GUID::from_u128(0x238c9fa8_0aad_41ed_83f4_97be242c8f20);
    const STANDBY_TIMEOUT: GUID = GUID::from_u128(0x29f6c1db_86da_48c5_9fdb_f2b67b1f44da);
    const VIDEO_SUBGROUP: GUID = GUID::from_u128(0x7516b95f_f776_4464_8c53_06167f40cc99);
    const VIDEO_POWERDOWN: GUID = GUID::from_u128(0x3c0bc021_c8a8_4e07_a973_6b14cbcb2b7e);

    /// The active scheme GUID; the LocalAlloc buffer is released here.
    fn active_scheme() -> Result<GUID, String> {
        let mut ptr: *mut GUID = std::ptr::null_mut();
        // SAFETY: out-param; on success the buffer is LocalAlloc'd by the API.
        let rc = unsafe { PowerGetActiveScheme(None, &mut ptr) };
        if rc != ERROR_SUCCESS || ptr.is_null() {
            return Err(format!("PowerGetActiveScheme failed with code {}", rc.0));
        }
        // SAFETY: non-null and filled by the call above.
        let scheme = unsafe { *ptr };
        // SAFETY: MSDN says the buffer must be freed with LocalFree.
        unsafe { LocalFree(Some(HLOCAL(ptr as _))) };
        Ok(scheme)
    }

    fn read_ac(scheme: &GUID, sub: &GUID, setting: &GUID) -> Result<u32, String> {
        let mut secs: u32 = 0;
        // SAFETY: all pointers are valid for the duration of the call.
        let rc = unsafe {
            PowerReadACValueIndex(None, Some(scheme), Some(sub), Some(setting), &mut secs)
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("PowerReadACValueIndex failed with code {}", rc.0));
        }
        Ok(secs_to_min(secs))
    }

    pub fn read() -> Result<SleepSettings, String> {
        let scheme = active_scheme()?;
        Ok(SleepSettings {
            standby_min: read_ac(&scheme, &SLEEP_SUBGROUP, &STANDBY_TIMEOUT)?,
            display_off_min: read_ac(&scheme, &VIDEO_SUBGROUP, &VIDEO_POWERDOWN)?,
        })
    }

    /// Write AC standby only: DC/battery is never touched.
    pub fn write_standby(min: u32) -> Result<(), String> {
        let scheme = active_scheme()?;
        // SAFETY: valid scheme/setting GUIDs; the value is seconds.
        let rc = unsafe {
            PowerWriteACValueIndex(
                None,
                &scheme,
                Some(&SLEEP_SUBGROUP),
                Some(&STANDBY_TIMEOUT),
                super::min_to_secs(min),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("PowerWriteACValueIndex failed with code {}", rc.0));
        }
        // MSDN: re-activate the scheme so the write takes effect immediately.
        // SAFETY: same valid scheme GUID.
        let rc = unsafe { PowerSetActiveScheme(None, Some(&scheme)) };
        if rc != ERROR_SUCCESS {
            return Err(format!("PowerSetActiveScheme failed with code {}", rc.0));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minutes_and_seconds_roundtrip() {
        // A common standby value: 15 min = 0x384 seconds.
        assert_eq!(min_to_secs(15), 0x384);
        assert_eq!(secs_to_min(0x384), 15);
        // "never" is 0 in both units.
        assert_eq!(min_to_secs(0), 0);
        assert_eq!(secs_to_min(0), 0);
        // Sub-minute seconds are not a thing the UI can express; floor.
        assert_eq!(secs_to_min(59), 0);
        // No overflow at absurd values.
        assert_eq!(min_to_secs(u32::MAX), u32::MAX);
    }
}
