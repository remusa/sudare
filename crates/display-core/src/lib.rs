//! Cross-platform display backend for Sudare.
//!
//! Trait on day one, backends in platform order: Windows first, then Linux,
//! then macOS.
//!
//! Independent implementation: written from Win32 documentation/headers and
//! measured behaviour on Windows hardware. No code from the Tauri fork is
//! reproduced here; see `PROVENANCE.md` at the repo root.

use std::sync::Arc;

pub mod arrangement;
pub mod gamma;
pub mod desktop_chrome;
pub mod window_place;
pub mod window_style;

#[cfg(windows)]
mod windows;

pub type ChangeCallback = Arc<dyn Fn() + Send + Sync + 'static>;

/// One display mode (resolution + refresh). HDR/scale are separate concerns
/// layered on top in later phases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}@{}", self.width, self.height, self.refresh_hz)
    }
}

impl std::str::FromStr for Mode {
    type Err = ();

    /// `WxH@Hz` — the text the UI, CLI and persisted profiles all use.
    fn from_str(s: &str) -> Result<Self, ()> {
        let (res, hz) = s.split_once('@').ok_or(())?;
        let (w, h) = res.split_once('x').ok_or(())?;
        Ok(Mode {
            width: w.trim().parse().map_err(|_| ())?,
            height: h.trim().parse().map_err(|_| ())?,
            refresh_hz: hz.trim().parse().map_err(|_| ())?,
        })
    }
}

/// Display orientation. Angles are clockwise from landscape; the flipped
/// variants are Windows' `DMDO_*` 180/270 equivalents with a mirror, which
/// DEVMODE does not express as a separate field — Windows reports four
/// orientation values and portrait panels show up as `Portrait` (90) /
/// `LandscapeFlipped` (270), so the enum maps one-to-one to `DMDO_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rotation {
    /// 0 degrees, normal.
    Landscape,
    /// 90 degrees clockwise.
    Portrait,
    /// 180 degrees — landscape upside down.
    LandscapeFlipped,
    /// 270 degrees clockwise — portrait the other way.
    PortraitFlipped,
}

impl Rotation {
    pub fn degrees(self) -> u32 {
        match self {
            Rotation::Landscape => 0,
            Rotation::Portrait => 90,
            Rotation::LandscapeFlipped => 180,
            Rotation::PortraitFlipped => 270,
        }
    }

    /// Parses 0/90/180/270 or the names (case-insensitive).
    pub fn parse(text: &str) -> Option<Rotation> {
        let t = text.trim().to_ascii_lowercase();
        // "180" or "180 deg" / "180°".
        let num = t.trim_end_matches("degrees").trim_end_matches("degree").trim_end_matches("deg").trim_end_matches('°').trim();
        if let Ok(deg) = num.parse::<u32>() {
            return Rotation::from_degrees(deg);
        }
        match t.as_str() {
            "0" | "landscape" => Some(Rotation::Landscape),
            "90" | "portrait" => Some(Rotation::Portrait),
            "landscapeflipped" | "landscape-flipped" | "landscape flipped" | "landscape (flipped)" => {
                Some(Rotation::LandscapeFlipped)
            }
            "portraitflipped" | "portrait-flipped" | "portrait flipped" | "portrait (flipped)" => {
                Some(Rotation::PortraitFlipped)
            }
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Rotation::Landscape => "Landscape",
            Rotation::Portrait => "Portrait",
            Rotation::LandscapeFlipped => "Landscape (flipped)",
            Rotation::PortraitFlipped => "Portrait (flipped)",
        }
    }

    pub fn from_degrees(deg: u32) -> Option<Rotation> {
        match deg % 360 {
            0 => Some(Rotation::Landscape),
            90 => Some(Rotation::Portrait),
            180 => Some(Rotation::LandscapeFlipped),
            270 => Some(Rotation::PortraitFlipped),
            _ => None,
        }
    }
}

impl std::fmt::Display for Rotation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label())
    }
}

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    /// Stable-ish monitor identity. Windows: GDI device name (`\\.\DISPLAY1`)
    /// for now — findings-doc recipe upgrades this to DisplayConfig identity
    /// + EDID product/UID so re-detect cycles cannot mis-match.
    pub id: String,
    /// Identity that survives re-detect cycles: Windows uses the
    /// DisplayConfig monitor device path (EDID-derived), resolved live on
    /// every enumeration. Settings persist THIS, never the GDI name — the
    /// findings recipe (`display-dpi-350.md`). Falls back to `id`.
    pub stable_id: String,
    /// Friendly name from the monitor's EDID, e.g. "Example 4K panel".
    pub name: String,
    pub primary: bool,
    pub current: Option<Mode>,
    /// Live effective scale in percent (150 = 150%), from the OS.
    pub scale_percent: Option<u32>,
    /// Live display orientation. `None` when the platform does not report
    /// one (stub backend).
    pub rotation: Option<Rotation>,
    /// HDR: `None` = not supported/unknown, `Some(enabled)` = supported.
    pub hdr: Option<bool>,
    /// Desktop rectangle in physical pixels: `(x, y, width, height)`, same
    /// space as the Windows virtual desktop. `x,y` is the top-left of the
    /// monitor's desktop origin; the primary is at `(0, 0)`. `None` when the
    /// platform does not report one (stub backend).
    pub rect: Option<Rect>,
    /// All unique modes the driver reports for this display.
    pub modes: Vec<Mode>,
}

/// A rectangle in physical desktop pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Windows per-monitor scale steps, in order (the list Settings cycles).
pub const SCALE_STEPS: &[u32] = &[100, 125, 150, 175, 200, 225, 250, 300, 350];

/// Index of `percent` in [`SCALE_STEPS`], if it is a standard step.
pub fn scale_index(percent: u32) -> Option<usize> {
    SCALE_STEPS.iter().position(|&p| p == percent)
}

/// The value Windows stores in `PerMonitorSettings\<monitor>\DpiValue` is a
/// step RELATIVE to the display's recommended scale (0 = recommended). This
/// is the encoding whose absolute-DPI confusion caused the 350% clamp bug.
pub fn relative_step(target_percent: u32, recommended_percent: u32) -> Option<i32> {
    let t = scale_index(target_percent)? as i32;
    let r = scale_index(recommended_percent)? as i32;
    Some(t - r)
}

/// Inverse: the scale percent a stored step means for a display whose
/// recommended scale is `recommended_percent`. Out-of-range steps (the old
/// builds wrote raw DPI like 144/192) return `None` instead of clamping.
pub fn scale_from_relative(recommended_percent: u32, step: i32) -> Option<u32> {
    let r = scale_index(recommended_percent)? as i32;
    let idx = r + step;
    let idx = usize::try_from(idx).ok()?;
    SCALE_STEPS.get(idx).copied()
}

/// The display's scale bounds relative to its recommended scale, straight from
/// Windows' `DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE` reply (WinDisplay's
/// `min_scale_rel`, `cur_scale_rel`, `max_scale_rel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DpiScaleReply {
    pub min_scale_rel: i32,
    pub cur_scale_rel: i32,
    pub max_scale_rel: i32,
}

/// The ladder clipped to a display's supported range, from a raw GET reply.
/// Pure: `recommended_idx = -min_scale_rel`, supported indices
/// `[recommended + min_scale_rel, recommended + max_scale_rel]` clamped to
/// the ladder (WinDisplay's relative semantics).
pub fn scale_choices_for(reply: DpiScaleReply) -> Vec<u32> {
    let len = SCALE_STEPS.len() as i32;
    let recommended = (-reply.min_scale_rel).clamp(0, len - 1);
    let lo = (recommended + reply.min_scale_rel).clamp(0, len - 1);
    let hi = (recommended + reply.max_scale_rel).clamp(0, len - 1);
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    SCALE_STEPS[lo as usize..=hi as usize].to_vec()
}

/// Backup file for one monitor key: the base name plus a sanitized key, so a
/// second monitor's write cannot overwrite the first monitor's backup.
pub fn backup_path_for(base: &std::path::Path, key: &str) -> std::path::PathBuf {
    let safe: String = key
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .take(96)
        .collect();
    let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or("backup");
    let name = format!("{stem}-{safe}.reg");
    match base.parent() {
        Some(dir) => dir.join(name),
        None => std::path::PathBuf::from(name),
    }
}

/// Read the monitor key and DpiValue out of a backup `.reg` written by
/// [`DisplayBackend::set_scale_step`]. `None` when the file is not one of ours.
pub fn parse_scale_backup(text: &str) -> Option<(String, i32)> {
    let mut key = None;
    let mut step = None;
    for line in text.lines() {
        let line = line.trim();
        if key.is_none() {
            if let Some(rest) = line.strip_prefix('[') {
                let path = rest.strip_suffix(']')?;
                let idx = path.rfind("PerMonitorSettings\\")?;
                key = Some(path[idx + "PerMonitorSettings\\".len()..].to_string());
            }
        } else if let Some(v) = line.strip_prefix("\"DpiValue\"=dword:") {
            // DpiValue is signed; the .reg form is 8 hex digits (two's complement).
            step = Some(u32::from_str_radix(v.trim(), 16).ok()? as i32);
        }
    }
    Some((key?, step?))
}

/// Resolve a persisted identity back to the currently attached monitor.
/// Re-detect cycles reorder GDI names (ghost/virtual displays come and go),
/// so `stable_id` is the only safe join key.
pub fn resolve_monitor<'a>(monitors: &'a [MonitorInfo], stable_id: &str) -> Option<&'a MonitorInfo> {
    monitors.iter().find(|m| m.stable_id == stable_id)
}

/// The monitor that should become primary next: the one after the current
/// primary in enumeration order, wrapping. `None` with fewer than two
/// monitors (there is nothing to switch between). Pure; exercised by tests.
pub fn next_primary(monitors: &[MonitorInfo]) -> Option<String> {
    if monitors.len() < 2 {
        return None;
    }
    let i = monitors.iter().position(|m| m.primary).unwrap_or(0);
    Some(monitors[(i + 1) % monitors.len()].id.clone())
}

/// The platform display backend. Object-safe. Phase 1: query + apply the
/// resolution/refresh of one monitor. Scale and HDR are later units.
pub trait DisplayBackend: Send + Sync {
    fn monitors(&self) -> Vec<MonitorInfo>;

    /// Switch one monitor to `mode`. Default: unsupported platform.
    fn apply_mode(&self, monitor_id: &str, mode: Mode) -> Result<(), String> {
        let _ = (monitor_id, mode);
        Err("applying modes is not supported on this platform yet".to_string())
    }

    /// Turn HDR on/off for one monitor (`id` is the live GDI name; the
    /// backend resolves the DisplayConfig target itself). Default: unsupported.
    fn set_hdr(&self, monitor_id: &str, enable: bool) -> Result<(), String> {
        let _ = (monitor_id, enable);
        Err("HDR switching is not supported on this platform yet".to_string())
    }

    /// Move active display sources to new desktop origins, all at once.
    /// `positions` are `(monitor id, x, y)`. Default: unsupported.
    fn set_positions(&self, positions: &[(String, i32, i32)]) -> Result<(), String> {
        let _ = positions;
        Err("moving displays is not supported on this platform yet".to_string())
    }

    /// Make one monitor the primary (its desktop origin becomes (0,0)).
    /// Default: unsupported.
    fn make_primary(&self, monitor_id: &str) -> Result<(), String> {
        let _ = monitor_id;
        Err("primary switching is not supported on this platform yet".to_string())
    }

    /// Every display the system knows about, attached or detached. Default:
    /// only the attached ones (no detach on this platform).
    fn known_monitors(&self) -> Vec<KnownMonitor> {
        self.monitors()
            .into_iter()
            .map(|m| KnownMonitor { stable_id: m.stable_id, name: m.name, active: true })
            .collect()
    }

    /// Attach or detach displays by stable id in one layout change.
    /// Default: unsupported.
    fn set_enabled(&self, changes: &[(String, bool)]) -> Result<(), String> {
        let _ = changes;
        Err("detaching displays is not supported on this platform yet".to_string())
    }

    /// Stored per-monitor scale step and the platform key holding it
    /// (0 = the recommended scale). Default: unsupported.
    fn scale_setting(&self, monitor_id: &str) -> Result<Option<(String, i32)>, String> {
        let _ = monitor_id;
        Err("scale settings are not supported on this platform yet".to_string())
    }

    /// Store a per-monitor scale step, backing the old value up to `backup`
    /// first. Takes effect at the next sign-in. Default: unsupported.
    fn set_scale_step(&self, monitor_id: &str, step: i32, backup: &std::path::Path) -> Result<String, String> {
        let _ = (monitor_id, step, backup);
        Err("scale settings are not supported on this platform yet".to_string())
    }

    /// Put back the `DpiValue` recorded in `backup`. This is the only way back
    /// before the sign-in that makes a written step take effect. Default:
    /// unsupported.
    fn restore_scale_step(&self, monitor_id: &str, backup: &std::path::Path) -> Result<String, String> {
        let _ = (monitor_id, backup);
        Err("scale settings are not supported on this platform yet".to_string())
    }

    /// The scale percentages this display accepts, from the platform's
    /// recommended-step query (WinDisplay's `GET_DPI_SCALE`). `Ok(None)` when
    /// the platform cannot tell and the caller may fall back to
    /// [`SCALE_STEPS`]. Default: unknown.
    fn scale_choices(&self, monitor_id: &str) -> Result<Option<Vec<u32>>, String> {
        let _ = monitor_id;
        Ok(None)
    }

    /// Apply a scale percentage to one monitor live (no sign-in), and persist
    /// it so a reboot keeps it. `monitor_id` is the live id (`\.\DISPLAY1`).
    /// Default: unsupported.
    fn set_scale_live(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        let _ = (monitor_id, percent);
        Err("live scale changes are not supported on this platform yet".to_string())
    }

    /// Rotate one monitor (`monitor_id` is the live id). Default: unsupported.
    fn set_rotation(&self, monitor_id: &str, rotation: Rotation) -> Result<(), String> {
        let _ = (monitor_id, rotation);
        Err("rotation is not supported on this platform yet".to_string())
    }

    /// Playback endpoints the OS knows about (available or not). Default:
    /// none, on a platform without audio support.
    fn audio_endpoints(&self) -> Vec<AudioEndpoint> {
        Vec::new()
    }

    /// Id of the current default playback endpoint. Default: unknown.
    fn default_audio_endpoint(&self) -> Option<String> {
        None
    }

    /// Make one endpoint the default playback device. Never touches the
    /// communications device or the volume. Default: unsupported.
    fn set_default_audio_endpoint(&self, endpoint_id: &str) -> Result<(), String> {
        let _ = endpoint_id;
        Err("audio endpoints are not supported on this platform yet".to_string())
    }

    /// Monitor brightness in percent (DDC/CI); `None` when the panel exposes
    /// no brightness control (many TVs over HDMI). Default: unsupported.
    fn brightness(&self, monitor_id: &str) -> Result<Option<u32>, String> {
        let _ = monitor_id;
        Err("brightness control is not supported on this platform yet".to_string())
    }

    /// Set monitor brightness in percent, mapped onto the panel's own range.
    /// Default: unsupported.
    fn set_brightness(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        let _ = (monitor_id, percent);
        Err("brightness control is not supported on this platform yet".to_string())
    }

    /// Monitor contrast in percent (DDC/CI VCP 0x12); `None` when unsupported.
    /// Default: unsupported.
    fn contrast(&self, monitor_id: &str) -> Result<Option<u32>, String> {
        let _ = monitor_id;
        Err("contrast control is not supported on this platform yet".to_string())
    }

    /// Set monitor contrast in percent. Default: unsupported.
    fn set_contrast(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        let _ = (monitor_id, percent);
        Err("contrast control is not supported on this platform yet".to_string())
    }

    /// Raw (current, maximum) of one MCCS VCP control; `None` when the panel
    /// answers no such code. Default: unsupported.
    fn vcp(&self, monitor_id: &str, code: u8) -> Result<Option<(u32, u32)>, String> {
        let _ = (monitor_id, code);
        Err("VCP controls are not supported on this platform yet".to_string())
    }

    /// Write one MCCS VCP control raw. Callers are responsible for probing
    /// capabilities and confirming screen-blanking codes first. Default: unsupported.
    fn set_vcp(&self, monitor_id: &str, code: u8, raw: u32) -> Result<(), String> {
        let _ = (monitor_id, code, raw);
        Err("VCP controls are not supported on this platform yet".to_string())
    }

    /// The monitor's own MCCS capabilities string, when it answers one.
    /// Default: unsupported.
    fn capabilities(&self, monitor_id: &str) -> Result<Option<String>, String> {
        let _ = monitor_id;
        Ok(None)
    }
}

/// MCCS VCP codes the UI knows by name (`vcp()`/`set_vcp()` take any code).
pub mod vcp {
    pub const BRIGHTNESS: u8 = 0x10;
    pub const CONTRAST: u8 = 0x12;
    pub const COLOR_TEMPERATURE: u8 = 0x14;
    pub const INPUT_SOURCE: u8 = 0x60;
    pub const VOLUME: u8 = 0x62;
    pub const POWER_STATE: u8 = 0xD6;
}

/// Codes whose write can blank the screen (input switch, power) and so need an
/// explicit confirmation from the user before `set_vcp` is called.
pub fn write_needs_confirmation(code: u8) -> bool {
    code == vcp::INPUT_SOURCE || code == vcp::POWER_STATE
}

/// The VCP codes a capabilities string lists: `vcp(10 12 14(05 08) 60 62 d6)`
/// yields the outer codes only. An empty list for a string without a vcp block.
pub fn supported_vcp(caps: &str) -> Vec<u8> {
    let Some(start) = caps.find("vcp(") else { return Vec::new() };
    let mut depth = 0usize;
    let mut end = caps.len();
    for (i, c) in caps[start..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    end = start + i;
                    break;
                }
            }
            _ => {}
        }
    }
    let inner = &caps[start + "vcp(".len()..end];
    // Drop nested groups like `14(05 08)`: keep only the outer codes.
    let mut flat = String::new();
    let mut depth = 0usize;
    for c in inner.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => flat.push(c),
            _ => {}
        }
    }
    flat.split_whitespace()
        .filter_map(|tok| {
            let hex: String = tok.trim_start_matches("0x").chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            u8::from_str_radix(&hex, 16).ok()
        })
        .collect()
}

/// Raw value -> percent of the panel's own range (0 when max is 0).
pub fn vcp_percent(cur: u32, max: u32) -> u32 {
    if max == 0 {
        return 0;
    }
    (cur.min(max) * 100 + max / 2) / max
}

/// Percent -> raw value in the panel's own range.
pub fn vcp_raw(percent: u32, max: u32) -> u32 {
    (percent.min(100) * max + 50) / 100
}

// -- Audio -------------------------------------------------------------------
// A profile can carry a playback endpoint. Endpoints are joined by the OS's
// stable device id, never by display name, so a profile may reference a
// detached TV's HDMI output in advance and match it when it comes back.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioEndpoint {
    /// Stable device id (persisted in profiles).
    pub id: String,
    pub name: String,
    /// false when the device exists but is unplugged, disabled or absent.
    pub available: bool,
}

/// Resolve a user-supplied endpoint query against the endpoint list: an exact
/// id wins, then a unique id prefix, then a unique name (case-insensitive).
/// Anything ambiguous or unknown is an explicit error, never a guess.
pub fn resolve_endpoint<'a>(
    list: &'a [AudioEndpoint],
    query: &str,
) -> Result<&'a AudioEndpoint, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("empty endpoint query".to_string());
    }
    if let Some(exact) = list.iter().find(|e| e.id == q) {
        return Ok(exact);
    }
    let lower = q.to_ascii_lowercase();
    // Most specific first: id prefix, then exact name, then name substring.
    let matchers: [fn(&AudioEndpoint, &str) -> bool; 3] = [
        |e, l| e.id.to_ascii_lowercase().starts_with(l),
        |e, l| e.name.to_ascii_lowercase() == l,
        |e, l| e.name.to_ascii_lowercase().contains(l),
    ];
    for m in matchers {
        let hits: Vec<&AudioEndpoint> = list.iter().filter(|e| m(e, &lower)).collect();
        match hits.len() {
            0 => continue,
            1 => return Ok(hits[0]),
            n => {
                let names: Vec<&str> = hits.iter().map(|e| e.name.as_str()).collect();
                return Err(format!("{q:?} is ambiguous ({n} matches: {})", names.join(", ")));
            }
        }
    }
    Err(format!("no endpoint matches {q:?}"))
}

// -- Profiles ----------------------------------------------------------------
// A profile is a named set of per-monitor settings joined by stable_id
// (never the GDI name, which reorders across re-detect cycles). External
// scripts call `sudare profile <name>`.

/// One monitor's part of a profile. `None` leaves that aspect alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorSetting {
    pub stable_id: String,
    pub mode: Option<Mode>,
    pub hdr: Option<bool>,
    /// Desktop origin `(x, y)` in physical pixels when the profile was saved.
    /// `None` leaves the monitor where it is (pre-geometry profiles).
    pub position: Option<(i32, i32)>,
    /// `false` = the profile detaches this display (software disconnect).
    /// `true` = attached; also what profiles written before this field imply.
    pub enabled: bool,
}

/// A display the system knows about, attached or detached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownMonitor {
    pub stable_id: String,
    pub name: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Profile {
    pub name: String,
    /// Apply the rest of the profile when a saved monitor is detached
    /// (default off: a missing monitor is an explicit error).
    pub ignore_missing: bool,
    /// Playback endpoint ids in priority order: the first one that is
    /// available becomes the default. Empty leaves the audio device alone.
    pub audio: Vec<String>,
    pub monitors: Vec<MonitorSetting>,
}


/// The `set_positions` list a profile wants: every attached monitor's target
/// origin (saved position when the profile has one, else the live rect), with
/// gaps closed when a monitor in the saved layout is missing
/// ([`arrangement::close_disconnected_groups`]). `Ok(None)` when nothing moves;
/// `Err` when the result would overlap or cannot be joined.
fn profile_positions(
    profile: &Profile,
    monitors: &[MonitorInfo],
) -> Result<Option<Vec<(String, i32, i32)>>, String> {
    let mut rects: Vec<crate::Rect> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    let mut changed = false;
    // Primary first: `close_disconnected_groups` keeps the first rect's group
    // and moves the stragglers, so the primary must lead.
    let ordered: Vec<&MonitorInfo> = monitors
        .iter()
        .filter(|m| m.primary)
        .chain(monitors.iter().filter(|m| !m.primary))
        .collect();
    for m in ordered {
        let Some(live) = m.rect else { continue };
        let saved = profile
            .monitors
            .iter()
            .find(|s| s.stable_id == m.stable_id)
            .and_then(|s| s.position);
        let (x, y) = saved.unwrap_or((live.x, live.y));
        if (x, y) != (live.x, live.y) {
            changed = true;
        }
        rects.push(crate::Rect { x, y, ..live });
        ids.push(m.id.clone());
    }
    if !changed || rects.is_empty() {
        return Ok(None);
    }
    if rects.iter().enumerate().any(|(i, a)| {
        rects.iter().skip(i + 1).any(|b| arrangement::rectangles_overlap(a, b))
    }) {
        return Err("profile positions overlap".to_string());
    }
    let rects = if arrangement::desktop_connected(&rects) {
        rects
    } else {
        // A monitor in the saved layout is gone: close the gap the way the
        // editor would rather than leave a floating desktop.
        arrangement::close_disconnected_groups(&rects)?
    };
    Ok(Some(
        ids.into_iter()
            .zip(rects)
            .map(|(id, r)| (id, r.x, r.y))
            .collect(),
    ))
}

/// Capture the live state as a profile (`sudare profile save <name>`).
pub fn capture_profile(monitors: &[MonitorInfo], name: &str, audio: Vec<String>) -> Profile {
    capture_profile_with_known(monitors, &[], name, audio)
}

/// Like [`capture_profile`], also recording detached displays (`enabled:
/// false`, no mode/HDR/position) so applying the profile re-detaches them.
pub fn capture_profile_with_known(
    monitors: &[MonitorInfo],
    detached: &[String],
    name: &str,
    audio: Vec<String>,
) -> Profile {
    let mut out: Vec<MonitorSetting> = monitors
        .iter()
        .map(|m| MonitorSetting {
            stable_id: m.stable_id.clone(),
            mode: m.current,
            hdr: m.hdr,
            position: m.rect.map(|r| (r.x, r.y)),
            enabled: true,
        })
        .collect();
    for id in detached {
        if !out.iter().any(|m| m.stable_id == *id) {
            out.push(MonitorSetting {
                stable_id: id.clone(),
                mode: None,
                hdr: None,
                position: None,
                enabled: false,
            });
        }
    }
    Profile { name: name.to_string(), ignore_missing: false, audio, monitors: out }
}

/// Apply a profile: every entry is either a change with its result or an
/// explicit error (a monitor that is not attached is never a silent skip
/// unless the profile opts into `ignore_missing`).
/// Mode goes before HDR because the HDR state can depend on the mode.
pub fn apply_profile(
    backend: &dyn DisplayBackend,
    monitors: &[MonitorInfo],
    profile: &Profile,
) -> Vec<(String, Result<(), String>)> {
    // Nothing attached: a skip-everything "success" would be a lie.
    if monitors.is_empty() {
        return vec![("display".to_string(), Err("no monitor attached".into()))];
    }
    let mut out = Vec::new();
    // Attach/detach first: a display has to exist before its mode can be set.
    let known = backend.known_monitors();
    let mut changes: Vec<(String, bool)> = Vec::new();
    for want in &profile.monitors {
        let active = monitors.iter().any(|m| m.stable_id == want.stable_id);
        if want.enabled && !active {
            // Only a display the system still knows about can be re-attached;
            // a truly gone one keeps the old missing-monitor rule below.
            if known
                .iter()
                .any(|k| k.stable_id == want.stable_id && !k.active)
            {
                changes.push((want.stable_id.clone(), true));
            }
        } else if !want.enabled && active {
            changes.push((want.stable_id.clone(), false));
        }
    }
    let mut live: Vec<MonitorInfo> = monitors.to_vec();
    if !changes.is_empty() {
        let desc = changes
            .iter()
            .map(|(id, on)| format!("{} {id}", if *on { "attach" } else { "detach" }))
            .collect::<Vec<_>>()
            .join(", ");
        let res = backend.set_enabled(&changes);
        let ok = res.is_ok();
        out.push((desc, res));
        // Re-read the topology: attaching can assign new GDI names and modes.
        if ok {
            live = backend.monitors();
        }
    }
    for want in &profile.monitors {
        if !want.enabled {
            // Detached (or the detach failed and it is still there): nothing
            // else in this entry to apply.
            continue;
        }
        let mut hits = live.iter().filter(|m| m.stable_id == want.stable_id);
        let now = match (hits.next(), hits.next()) {
            (None, _) => {
                if profile.ignore_missing {
                    out.push((format!("{} skipped (not attached)", want.stable_id), Ok(())));
                } else {
                    out.push((want.stable_id.clone(), Err("monitor not attached".into())));
                }
                continue;
            }
            (Some(one), None) => one,
            // Two attached monitors claiming one identity: never guess.
            (Some(_), Some(_)) => {
                out.push((want.stable_id.clone(), Err("ambiguous monitor identity".into())));
                continue;
            }
        };
        let label = if now.name.is_empty() { now.id.clone() } else { now.name.clone() };
        if let Some(mode) = want.mode {
            if now.current != Some(mode) {
                out.push((format!("{label} mode {mode}"), backend.apply_mode(&now.id, mode)));
            }
        }
        if let Some(hdr) = want.hdr {
            if now.hdr != Some(hdr) {
                out.push((
                    format!("{label} HDR {}", if hdr { "on" } else { "off" }),
                    backend.set_hdr(&now.id, hdr),
                ));
            }
        }
    }
    // Positions: one `set_positions` call with every attached monitor whose
    // saved origin differs from the live one, validated against the same
    // rules the editor uses (no overlap, one connected desktop). Monitors the
    // profile does not mention keep their live position.
    match profile_positions(profile, &live) {
        Ok(Some(moves)) => out.push((format!("layout {}", moves.len()), backend.set_positions(&moves))),
        Ok(None) => {}
        Err(e) => out.push(("layout".to_string(), Err(e))),
    }
    // Displays first: an HDMI endpoint only appears after the display does.
    if !profile.audio.is_empty() {
        match apply_audio(backend, &profile.audio, AUDIO_WAIT) {
            Ok(name) => out.push((format!("audio {name}"), Ok(()))),
            Err(e) => out.push(("audio".to_string(), Err(e))),
        }
    }
    out
}

/// How long to wait for a just-attached endpoint to appear, and for the
/// default-device change to be visible afterwards.
pub const AUDIO_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Point the default playback device at `want`, then verify it. On failure the
/// previous default is put back, so a half-applied profile never leaves the
/// machine on the wrong output. Never touches volume or the communications
/// device.
pub fn apply_audio(
    backend: &dyn DisplayBackend,
    want: &[String],
    wait: std::time::Duration,
) -> Result<String, String> {
    if want.is_empty() {
        return Ok("left unchanged".to_string());
    }
    // First available endpoint in priority order: a TV that is off falls
    // through to the speakers. A just-attached HDMI endpoint may also only
    // appear seconds after its display, so this waits rather than gives up.
    let pick = || -> Option<AudioEndpoint> {
        let list = backend.audio_endpoints();
        want.iter()
            .find_map(|id| list.iter().find(|e| &e.id == id && e.available).cloned())
    };
    let deadline = std::time::Instant::now() + wait;
    let chosen = loop {
        if let Some(ep) = pick() {
            break ep;
        }
        if std::time::Instant::now() >= deadline {
            return Err(match want.len() {
                1 => format!("endpoint {} is not available", want[0]),
                n => format!("none of {n} audio endpoints is available"),
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    let want = chosen.id.as_str();
    let before = backend.default_audio_endpoint();
    if before.as_deref() == Some(want) {
        return Ok(chosen.name);
    }
    if let Err(e) = backend.set_default_audio_endpoint(want) {
        return Err(e);
    }
    let deadline = std::time::Instant::now() + wait;
    while backend.default_audio_endpoint().as_deref() != Some(want) {
        if std::time::Instant::now() >= deadline {
            let rollback = match &before {
                Some(b) => match backend.set_default_audio_endpoint(b) {
                    Ok(()) => format!("rolled back to {b}"),
                    Err(e) => format!("rollback to {b} failed: {e}"),
                },
                None => "no previous default to roll back to".to_string(),
            };
            return Err(format!("default endpoint did not change; {rollback}"));
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Ok(chosen.name)
}

// -- Hotkeys -----------------------------------------------------------------
// Chord defaults follow the previous AHK setup: ^+!PgUp gaming,
// ^+!PgDn office, ^+!Home primary. Registered with RegisterHotKey on Windows.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordKey {
    PageUp,
    PageDown,
    Home,
    End,
    Insert,
    Delete,
    F14,
    F15,
    /// Letter key, uppercase ASCII byte (`b'A'`..=`b'Z'`).
    Letter(u8),
    /// Digit key (`b'0'`..=`b'9'`).
    Digit(u8),
    /// Function key F1..=F24 except F14/F15 (their own variants, kept for
    /// the historic defaults).
    Function(u8),
}

impl ChordKey {
    /// Win32 virtual-key code (winuser.h VK_*). Plain numbers so the type
    /// stays platform-neutral; the Windows backend does the registration.
    pub fn vk(self) -> u32 {
        match self {
            ChordKey::PageUp => 0x21,   // VK_PRIOR
            ChordKey::PageDown => 0x22, // VK_NEXT
            ChordKey::Home => 0x24,    // VK_HOME
            ChordKey::End => 0x23,      // VK_END
            ChordKey::Insert => 0x2D,   // VK_INSERT
            ChordKey::Delete => 0x2E,   // VK_DELETE
            ChordKey::F14 => 0x7D,      // VK_F14
            ChordKey::F15 => 0x7E,      // VK_F15
            ChordKey::Letter(b) => u32::from(b),       // VK_A..VK_Z == 'A'..'Z'
            ChordKey::Digit(b) => u32::from(b),        // VK_0..VK_9 == '0'..'9'
            ChordKey::Function(n) => 0x70 + u32::from(n - 1), // VK_F1..VK_F24
        }
    }

    fn name(self) -> String {
        match self {
            ChordKey::PageUp => "pgup".to_string(),
            ChordKey::PageDown => "pgdn".to_string(),
            ChordKey::Home => "home".to_string(),
            ChordKey::End => "end".to_string(),
            ChordKey::Insert => "insert".to_string(),
            ChordKey::Delete => "delete".to_string(),
            ChordKey::F14 => "f14".to_string(),
            ChordKey::F15 => "f15".to_string(),
            ChordKey::Letter(b) => (b as char).to_ascii_lowercase().to_string(),
            ChordKey::Digit(b) => (b as char).to_string(),
            ChordKey::Function(n) => format!("f{n}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Windows key ("super"/"meta" in the chord text).
    pub win: bool,
    pub key: ChordKey,
}

impl std::fmt::Display for Chord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (set, name) in [
            (self.ctrl, "ctrl"),
            (self.shift, "shift"),
            (self.alt, "alt"),
            (self.win, "win"),
        ] {
            if set {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key.name())
    }
}

/// Parse `ctrl+shift+alt+pgup` or `ctrl+alt+l` (case-insensitive, any
/// modifier order). Requires exactly one key and at least one modifier, so
/// a chord can never be a bare printable key that would swallow typing.
pub fn parse_chord(s: &str) -> Option<Chord> {
    let mut chord = Chord { ctrl: false, shift: false, alt: false, win: false, key: ChordKey::F14 };
    let mut key = None;
    for part in s.trim().to_ascii_lowercase().split('+').map(str::trim) {
        let is_modifier = matches!(
            part,
            "ctrl" | "control" | "shift" | "alt" | "win" | "super" | "meta"
        );
        if !is_modifier && key.is_some() {
            return None;
        }
        match part {
            "ctrl" | "control" => chord.ctrl = true,
            "shift" => chord.shift = true,
            "alt" => chord.alt = true,
            "win" | "super" | "meta" => chord.win = true,
            "pgup" | "pageup" => key = Some(ChordKey::PageUp),
            "pgdn" | "pagedown" => key = Some(ChordKey::PageDown),
            "home" => key = Some(ChordKey::Home),
            "end" => key = Some(ChordKey::End),
            "insert" | "ins" => key = Some(ChordKey::Insert),
            "delete" | "del" => key = Some(ChordKey::Delete),
            "f14" => key = Some(ChordKey::F14),
            "f15" => key = Some(ChordKey::F15),
            _ => {
                let bytes = part.as_bytes();
                if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
                    key = Some(ChordKey::Letter(bytes[0].to_ascii_uppercase()));
                } else if bytes.len() == 1 && bytes[0].is_ascii_digit() {
                    key = Some(ChordKey::Digit(bytes[0]));
                } else if let Some(n) = part.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
                    && (1..=24).contains(&n)
                {
                    key = Some(match n {
                        14 => ChordKey::F14,
                        15 => ChordKey::F15,
                        _ => ChordKey::Function(n),
                    });
                } else {
                    return None;
                }
            }
        }
    }
    chord.key = key?;
    if !(chord.ctrl || chord.shift || chord.alt || chord.win) {
        return None;
    }
    Some(chord)
}

/// Default profile chords.
pub fn default_hotkeys() -> Vec<(String, Chord)> {
    let c = |key| Chord { ctrl: true, shift: true, alt: true, win: false, key };
    vec![
        // Reserved app-level bindings only; profiles are user-defined and
        // each carries its own chord (see Settings.hotkeys keyed by name).
        ("primary".to_string(), c(ChordKey::Home)),
        // Reserved for the borderless toggle (the app routes it, not a profile).
        ("borderless".to_string(), c(ChordKey::F15)),
        // Reserved for turning the displays off (app-routed, not a profile).
        ("sleep-display".to_string(), c(ChordKey::F14)),
    ]
}

/// Per-binding registration result: Err carries the reason to surface.
pub type HotkeyResults = Vec<(String, Result<(), String>)>;

/// Spawn the hotkey listener thread. Returns the listener handle and the
/// initial registration results (registration happens on the new thread, so
/// this blocks until it has answered). `on_hotkey` runs on the listener
/// thread. The handle re-registers live via [`HotkeyListener::replace`].
pub fn spawn_hotkey_listener(
    bindings: Vec<(String, Chord)>,
    on_hotkey: Arc<dyn Fn(&str) + Send + Sync + 'static>,
) -> (HotkeyListener, HotkeyResults) {
    #[cfg(windows)]
    {
        let (handle, results) = windows::spawn_hotkeys(bindings, on_hotkey);
        (HotkeyListener::from_windows(handle), results)
    }
    #[cfg(not(windows))]
    {
        let _ = on_hotkey;
        let results = bindings
            .iter()
            .map(|(name, _)| (name.clone(), Err("hotkeys are not supported on this platform yet".to_string())))
            .collect();
        (HotkeyListener::unsupported(), results)
    }
}

/// Handle to the listener thread: replace the whole binding set live, with
/// the same per-binding results startup reports. Unchanged bindings (same
/// name, same chord) keep their registration — see [`plan_replace`].
pub struct HotkeyListener {
    inner: HotkeyListenerInner,
}

enum HotkeyListenerInner {
    #[cfg(windows)]
    Win(windows::HotkeyHandle),
    Unsupported,
}

impl HotkeyListener {
    #[cfg(windows)]
    fn from_windows(handle: windows::HotkeyHandle) -> Self {
        Self { inner: HotkeyListenerInner::Win(handle) }
    }

    fn unsupported() -> Self {
        Self { inner: HotkeyListenerInner::Unsupported }
    }

    /// Replace the registered set and report each binding's result. Blocks
    /// until the listener thread has applied the change.
    pub fn replace(&self, bindings: Vec<(String, Chord)>) -> HotkeyResults {
        #[cfg(windows)]
        if let HotkeyListenerInner::Win(h) = &self.inner {
            return h.replace(bindings);
        }
        bindings
            .into_iter()
            .map(|(name, _)| (name, Err("hotkeys are not supported on this platform yet".to_string())))
            .collect()
    }
}

/// What a live replacement must do: unregister these ids, register these
/// (name, chord) pairs under fresh ids starting at `next_id`.
#[derive(Debug, PartialEq, Eq)]
pub struct ReplacePlan {
    pub unregister: Vec<i32>,
    pub register: Vec<(i32, String, Chord)>,
    pub next_id: i32,
}

/// Diff a live binding set against the registered one. A binding whose name
/// and chord are unchanged keeps its id and registration (no dead window
/// where the chord does nothing); changed or new bindings get fresh ids
/// from `next_id` upward; removed or changed ones are unregistered. Pure.
pub fn plan_replace(
    registered: &[(i32, String, Chord)],
    next: &[(String, Chord)],
    mut next_id: i32,
) -> ReplacePlan {
    let mut unregister = Vec::new();
    let mut register = Vec::new();
    let mut consumed: Vec<i32> = Vec::new();
    for (name, chord) in next {
        if let Some((id, _, _)) = registered.iter().find(|(_, n, c)| n == name && c == chord) {
            consumed.push(*id);
        } else {
            register.push((next_id, name.clone(), *chord));
            next_id += 1;
        }
    }
    for (id, name, chord) in registered {
        let kept = consumed.contains(id);
        let changed = next.iter().any(|(n, c)| n == name && c != chord);
        if !kept || changed {
            unregister.push(*id);
        }
    }
    ReplacePlan { unregister, register, next_id }
}

/// Dedupe + sort modes: largest first, then highest refresh. Pure; the
/// Windows enumeration and every test/fixture share this.
pub fn dedupe_sort_modes(mut modes: Vec<Mode>) -> Vec<Mode> {
    modes.retain(|m| m.width > 0 && m.height > 0);
    modes.sort();
    modes.dedup();
    modes.sort_by(|a, b| {
        (b.width * b.height, b.refresh_hz).cmp(&(a.width * a.height, a.refresh_hz))
    });
    modes
}

/// One-line summary of the primary (or first) monitor's current mode.
/// Pure; exercised by tests for the monitor-off and 640x480-fallback cases.
pub fn summarize(monitors: &[MonitorInfo]) -> String {
    let primary = monitors.iter().find(|m| m.primary).or_else(|| monitors.first());
    match primary {
        Some(m) => match m.current {
            Some(mode) => format!(
                "{} {mode} ({} monitor{})",
                m.id,
                monitors.len(),
                if monitors.len() == 1 { "" } else { "s" }
            ),
            None => format!("{} mode unknown", m.id),
        },
        None => "no displays".to_string(),
    }
}

/// Canned backend for development/testing without hardware (no monitor
/// attached, CI runners). Also the fixture the UI renders in tests.
/// `disabled` holds the stable ids this instance pretends are detached.
pub struct FixtureBackend {
    pub all: Vec<MonitorInfo>,
    disabled: std::sync::Mutex<Vec<String>>,
    /// Live rotation per monitor id, set by `set_rotation` so a readback in
    /// the same process shows it.
    rotation: std::sync::Mutex<Vec<(String, Rotation)>>,
    /// Live scale percent per monitor id, set by `set_scale_live`.
    live_scale: std::sync::Mutex<Vec<(String, Option<u32>)>>,
}

impl FixtureBackend {
    pub fn new(all: Vec<MonitorInfo>) -> Self {
        FixtureBackend {
            all,
            disabled: std::sync::Mutex::new(Vec::new()),
            rotation: std::sync::Mutex::new(Vec::new()),
            live_scale: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl DisplayBackend for FixtureBackend {
    fn monitors(&self) -> Vec<MonitorInfo> {
        let off = self.disabled.lock().map(|g| g.clone()).unwrap_or_default();
        let rot = self.rotation.lock().map(|g| g.clone()).unwrap_or_default();
        let scale = self.live_scale.lock().map(|g| g.clone()).unwrap_or_default();
        self.all
            .iter()
            .filter(|m| !off.contains(&m.stable_id))
            .map(|m| {
                let mut m = m.clone();
                if let Some((_, r)) = rot.iter().find(|(id, _)| id == &m.id) {
                    m.rotation = Some(*r);
                }
                if let Some((_, pct)) = scale.iter().find(|(id, _)| id == &m.id) {
                    m.scale_percent = *pct;
                }
                m
            })
            .collect()
    }

    fn known_monitors(&self) -> Vec<KnownMonitor> {
        let off = self.disabled.lock().map(|g| g.clone()).unwrap_or_default();
        self.all
            .iter()
            .map(|m| KnownMonitor {
                stable_id: m.stable_id.clone(),
                name: m.name.clone(),
                active: !off.contains(&m.stable_id),
            })
            .collect()
    }

    fn set_enabled(&self, changes: &[(String, bool)]) -> Result<(), String> {
        let mut off = self.disabled.lock().map_err(|e| e.to_string())?;
        let mut next = off.clone();
        for (id, enable) in changes {
            if !self.all.iter().any(|m| &m.stable_id == id) {
                return Err(format!("{id} not found"));
            }
            next.retain(|d| d != id);
            if !enable {
                next.push(id.clone());
            }
        }
        if next.len() >= self.all.len() {
            return Err("cannot detach the last display".to_string());
        }
        *off = next;
        Ok(())
    }

    /// Fixture applies always succeed; the app updates its own copy so the
    /// UI shows the effect without hardware.
    fn apply_mode(&self, _monitor_id: &str, _mode: Mode) -> Result<(), String> {
        Ok(())
    }

    fn set_hdr(&self, _monitor_id: &str, _enable: bool) -> Result<(), String> {
        Ok(())
    }

    fn make_primary(&self, _monitor_id: &str) -> Result<(), String> {
        Ok(())
    }

    /// Fixture move: every named id must be one of the canned monitors.
    fn set_positions(&self, positions: &[(String, i32, i32)]) -> Result<(), String> {
        for (id, _, _) in positions {
            if !self.all.iter().any(|m| &m.id == id) {
                return Err(format!("{id} not found"));
            }
        }
        Ok(())
    }

    /// Canned step 0 (= recommended) for every fixture monitor; writes are
    /// simulated so the guarded flow is exercisable headless.
    fn audio_endpoints(&self) -> Vec<AudioEndpoint> {
        fixture_audio_endpoints()
    }

    fn default_audio_endpoint(&self) -> Option<String> {
        let i = FIXTURE_AUDIO_DEFAULT.load(std::sync::atomic::Ordering::Relaxed);
        fixture_audio_endpoints().get(i).map(|e| e.id.clone())
    }

    fn set_default_audio_endpoint(&self, endpoint_id: &str) -> Result<(), String> {
        // An endpoint id starting with "fail" exercises the rollback path.
        if endpoint_id.starts_with("fail") {
            return Err("fixture refuses this endpoint".to_string());
        }
        let list = fixture_audio_endpoints();
        let i = list
            .iter()
            .position(|e| e.id == endpoint_id)
            .ok_or_else(|| format!("no endpoint {endpoint_id}"))?;
        if !list[i].available {
            return Err(format!("endpoint {} is not available", list[i].name));
        }
        FIXTURE_AUDIO_DEFAULT.store(i, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn scale_setting(&self, monitor_id: &str) -> Result<Option<(String, i32)>, String> {
        Ok(self.all.iter().find(|m| m.id == monitor_id).map(|m| {
            (
                format!("{}-key", m.stable_id),
                FIXTURE_SCALE_STEP.load(std::sync::atomic::Ordering::Relaxed),
            )
        }))
    }

    fn set_scale_step(&self, monitor_id: &str, step: i32, backup: &std::path::Path) -> Result<String, String> {
        let old = FIXTURE_SCALE_STEP.swap(step, std::sync::atomic::Ordering::Relaxed);
        Ok(format!(
            "{monitor_id}: fixture DpiValue {old} -> {step} (backup {})",
            backup.display()
        ))
    }

    fn restore_scale_step(&self, monitor_id: &str, backup: &std::path::Path) -> Result<String, String> {
        let old = FIXTURE_SCALE_STEP.swap(0, std::sync::atomic::Ordering::Relaxed);
        Ok(format!(
            "{monitor_id}: fixture DpiValue {old} -> 0 (restored from {})",
            backup.display()
        ))
    }

    /// Fixture: every monitor accepts the full ladder around its recommended
    /// scale (150% primary, 100% secondary) - the shape a real 4K panel and a
    /// 1080p panel report.
    fn scale_choices(&self, monitor_id: &str) -> Result<Option<Vec<u32>>, String> {
        let Some(m) = self.all.iter().find(|m| m.id == monitor_id) else {
            return Err(format!("{monitor_id} not found"));
        };
        let rec = m.scale_percent.unwrap_or(100);
        let Some(rec_idx) = scale_index(rec) else {
            return Err(format!("{monitor_id}: recommended scale {rec}% is not a standard step"));
        };
        let lo = rec_idx.saturating_sub(2);
        let hi = (rec_idx + 4).min(SCALE_STEPS.len() - 1);
        Ok(Some(SCALE_STEPS[lo..=hi].to_vec()))
    }

    /// Fixture: updates the monitor's reported scale so a follow-up read
    /// reflects the write within one process, like the real live change.
    fn set_scale_live(&self, monitor_id: &str, percent: u32) -> Result<(), String> {
        let Some(m) = self.all.iter().find(|m| m.id == monitor_id).cloned() else {
            return Err(format!("{monitor_id} not found"));
        };
        if scale_index(percent).is_none() {
            return Err(format!("{percent}% is not a standard step ({:?})", SCALE_STEPS));
        }
        let rec = m.scale_percent.unwrap_or(100);
        let Some(rec_idx) = scale_index(rec) else {
            return Err(format!("{monitor_id}: recommended scale {rec}% is not a standard step"));
        };
        let t = scale_index(percent).unwrap() as i32;
        let rel = t - rec_idx as i32;
        if rel < -2 || rel > 4 {
            return Err(format!("{percent}% is outside this display's supported range"));
        }
        let mut live = self.live_scale.lock().map_err(|e| e.to_string())?;
        live.retain(|(id, _)| id != monitor_id);
        live.push((monitor_id.to_string(), Some(percent)));
        let _ = FIXTURE_SCALE_STEP.swap(rel, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Fixture: record the orientation in the fixture monitor list.
    fn set_rotation(&self, monitor_id: &str, rotation: Rotation) -> Result<(), String> {
        if !self.all.iter().any(|m| m.id == monitor_id) {
            return Err(format!("{monitor_id} not found"));
        }
        let mut rot = self.rotation.lock().map_err(|e| e.to_string())?;
        rot.retain(|(id, _)| id != monitor_id);
        rot.push((monitor_id.to_string(), rotation));
        Ok(())
    }

    /// Canned brightness so the UI flow works headless; the value sticks
    /// across calls within a test so set/get roundtrips.
    fn brightness(&self, _monitor_id: &str) -> Result<Option<u32>, String> {
        Ok(Some(FIXTURE_BRIGHTNESS.load(std::sync::atomic::Ordering::Relaxed)))
    }

    fn set_brightness(&self, _monitor_id: &str, percent: u32) -> Result<(), String> {
        FIXTURE_BRIGHTNESS.store(percent.min(100), std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn contrast(&self, _monitor_id: &str) -> Result<Option<u32>, String> {
        Ok(Some(FIXTURE_CONTRAST.load(std::sync::atomic::Ordering::Relaxed)))
    }

    fn set_contrast(&self, _monitor_id: &str, percent: u32) -> Result<(), String> {
        FIXTURE_CONTRAST.store(percent.min(100), std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    fn vcp(&self, _monitor_id: &str, code: u8) -> Result<Option<(u32, u32)>, String> {
        Ok(fixture_vcp()
            .lock()
            .unwrap()
            .iter()
            .find(|(c, _, _)| *c == code)
            .map(|(_, cur, max)| (*cur, *max)))
    }

    fn set_vcp(&self, _monitor_id: &str, code: u8, raw: u32) -> Result<(), String> {
        let mut map = fixture_vcp().lock().unwrap();
        match map.iter_mut().find(|(c, _, _)| *c == code) {
            Some((_, cur, max)) => {
                *cur = raw.min(*max);
                Ok(())
            }
            None => Err(format!("VCP 0x{code:02x} is not supported")),
        }
    }

    fn capabilities(&self, _monitor_id: &str) -> Result<Option<String>, String> {
        Ok(Some("(prot(monitor) type(lcd) mccs_ver(2.2) vcp(10 12 14(05 08) 60 62 d6))".to_string()))
    }
}

/// Canned VCP values for the fixture, mutable so set/get roundtrips in tests.
fn fixture_vcp() -> &'static std::sync::Mutex<Vec<(u8, u32, u32)>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<Vec<(u8, u32, u32)>>> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        std::sync::Mutex::new(vec![
            (vcp::BRIGHTNESS, 60, 100),
            (vcp::CONTRAST, 50, 100),
            (vcp::COLOR_TEMPERATURE, 5, 255),
            (vcp::INPUT_SOURCE, 15, 255),
            (vcp::VOLUME, 40, 100),
            (vcp::POWER_STATE, 1, 1),
        ])
    })
}

static FIXTURE_BRIGHTNESS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(60);
/// Canned per-monitor scale step; `set_scale_step` stores here so the read
/// path reflects a write within one process, like a real sign-in would.
static FIXTURE_SCALE_STEP: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Canned playback endpoints: one HDMI output, one headset that is not
/// plugged in. Index of the current default is a static so a set is visible to
/// the next read within a test.
static FIXTURE_AUDIO_DEFAULT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn fixture_audio_endpoints() -> Vec<AudioEndpoint> {
    vec![
        AudioEndpoint { id: "hdmi-tv".into(), name: "TV (HDMI)".into(), available: true },
        AudioEndpoint { id: "speakers".into(), name: "Speakers".into(), available: true },
        AudioEndpoint { id: "headset".into(), name: "Headset".into(), available: false },
    ]
}
static FIXTURE_CONTRAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(50);

/// Two-monitor fixture: primary 4K240 + secondary 1080p60.
pub fn sample_fixture() -> FixtureBackend {
    let m = |id: &str, primary: bool, rect: Rect, cur: Mode, modes: Vec<Mode>| MonitorInfo {
        id: id.to_string(),
        stable_id: format!("{id}#stable"),
        name: if primary { "Primary display" } else { "Second screen" }.to_string(),
        primary,
        current: Some(cur),
        scale_percent: Some(if primary { 150 } else { 100 }),
        rotation: Some(Rotation::Landscape),
        hdr: if primary { Some(true) } else { None },
        rect: Some(rect),
        modes: dedupe_sort_modes(modes),
    };
    FixtureBackend::new(vec![
        m(
            r"\\.\DISPLAY1",
            true,
            // Desktop origin (0,0), 3840x2160; the 1080p sits to its right.
            Rect { x: 0, y: 0, width: 3840, height: 2160 },
            Mode { width: 3840, height: 2160, refresh_hz: 240 },
            vec![
                Mode { width: 3840, height: 2160, refresh_hz: 240 },
                Mode { width: 3840, height: 2160, refresh_hz: 60 },
                Mode { width: 2560, height: 1440, refresh_hz: 240 },
                Mode { width: 3840, height: 2160, refresh_hz: 240 },
            ],
        ),
        m(
            r"\\.\DISPLAY2",
            false,
            // Touches DISPLAY1's right edge, aligned at the top.
            Rect { x: 3840, y: 0, width: 1920, height: 1080 },
            Mode { width: 1920, height: 1080, refresh_hz: 60 },
            vec![Mode { width: 1920, height: 1080, refresh_hz: 60 }],
        ),
    ])
}

/// Backend for platforms without an implementation yet (Linux/macOS phases).
pub struct StubBackend;

impl DisplayBackend for StubBackend {
    fn monitors(&self) -> Vec<MonitorInfo> {
        Vec::new()
    }
}

/// Sample fixture for small checks; env-gated in the app.

pub fn backend() -> Box<dyn DisplayBackend> {
    #[cfg(windows)]
    {
        Box::new(windows::WindowsBackend)
    }
    #[cfg(not(windows))]
    {
        Box::new(StubBackend)
    }
}

/// Spawn the display-change watcher. `on_change` runs on the watcher thread;
/// it must marshal back to the app itself (e.g. `AppHandle::update`).
pub fn spawn_display_watcher(on_change: ChangeCallback) {
    #[cfg(windows)]
    windows::spawn_watcher(on_change);
    #[cfg(not(windows))]
    {
        let _ = on_change;
    }
}

/// All monitors reported by the real backend.
pub fn monitors() -> Vec<MonitorInfo> {
    backend().monitors()
}

/// Make the process per-monitor DPI aware. Call once at startup, before any
/// DPI query: an unaware process gets its DPI queries virtualized, so
/// GetDpiForMonitor reports the system scale for every monitor (on a 4K panel
/// at 175% that reads 100%, and a scale write computed from it lands on the
/// wrong step). A GUI toolkit that creates a window may do this itself, but
/// the CLI paths never create one. No-op off Windows, and harmless if called
/// twice (the first call wins).
pub fn init_dpi_awareness() {
    #[cfg(windows)]
    windows::init_dpi_awareness();
}

/// Should the tray path let go of the console Windows gave it at logon?
///
/// A console-subsystem binary started from the Run key or a shortcut gets a
/// console of its own - a terminal window that stays on screen for as long as
/// the tray app runs. Detaching closes that window, but only when the console
/// is ours: no CLI subcommand was given, stdin is an actual console (not a
/// pipe or a file someone is scripting us from), and no other process (the
/// user's terminal) is attached.
pub fn should_detach_console(cli_subcommand: bool, stdin_is_terminal: bool, console_processes: usize) -> bool {
    !cli_subcommand && stdin_is_terminal && console_processes <= 1
}

/// Close the logon console window when it belongs to us alone; no-op
/// elsewhere. See [`should_detach_console`].
pub fn detach_logon_console() {
    #[cfg(windows)]
    windows::detach_logon_console();
}

/// Reattach to the starting process's console when there is one, so a
/// window-subsystem binary started from a terminal can still print. No-op
/// when there is no parent console or stdio is redirected.
pub fn attach_parent_console() {
    #[cfg(windows)]
    windows::attach_parent_console();
}

/// All monitors from the canned fixture (SUDARE_FIXTURE=1).
pub fn fixture_monitors() -> Vec<MonitorInfo> {
    sample_fixture().monitors()
}

/// Apply a mode on the real backend (resolution + refresh).
pub fn apply_mode(monitor_id: &str, mode: Mode) -> Result<(), String> {
    backend().apply_mode(monitor_id, mode)
}

/// Apply a mode against the fixture backend (always Ok; no hardware).
pub fn fixture_apply_mode(monitor_id: &str, mode: Mode) -> Result<(), String> {
    sample_fixture().apply_mode(monitor_id, mode)
}

/// Make one monitor primary against the fixture backend (always Ok).
pub fn fixture_make_primary(monitor_id: &str) -> Result<(), String> {
    sample_fixture().make_primary(monitor_id)
}

/// Toggle HDR on the real backend.
pub fn set_hdr(monitor_id: &str, enable: bool) -> Result<(), String> {
    backend().set_hdr(monitor_id, enable)
}

/// Make one monitor primary on the real backend.
pub fn make_primary(monitor_id: &str) -> Result<(), String> {
    backend().make_primary(monitor_id)
}

/// Move active display sources on the real backend.
pub fn set_positions(positions: &[(String, i32, i32)]) -> Result<(), String> {
    backend().set_positions(positions)
}

/// Move displays against the fixture backend.
pub fn fixture_set_positions(positions: &[(String, i32, i32)]) -> Result<(), String> {
    sample_fixture().set_positions(positions)
}

/// Every display the system knows about, attached or detached.
pub fn known_monitors() -> Vec<KnownMonitor> {
    backend().known_monitors()
}

/// Attach/detach displays by stable id on the real backend.
pub fn set_enabled(changes: &[(String, bool)]) -> Result<(), String> {
    backend().set_enabled(changes)
}

/// Read a monitor's brightness (percent) on the real backend.
pub fn brightness(monitor_id: &str) -> Result<Option<u32>, String> {
    backend().brightness(monitor_id)
}

/// Set a monitor's brightness (percent) on the real backend.
pub fn set_brightness(monitor_id: &str, percent: u32) -> Result<(), String> {
    backend().set_brightness(monitor_id, percent)
}

/// Read a monitor's contrast (percent) on the real backend.
pub fn contrast(monitor_id: &str) -> Result<Option<u32>, String> {
    backend().contrast(monitor_id)
}

/// Set a monitor's contrast (percent) on the real backend.
pub fn set_contrast(monitor_id: &str, percent: u32) -> Result<(), String> {
    backend().set_contrast(monitor_id, percent)
}

/// Read a raw VCP control on the real backend.
pub fn vcp(monitor_id: &str, code: u8) -> Result<Option<(u32, u32)>, String> {
    backend().vcp(monitor_id, code)
}

/// Write a raw VCP control on the real backend.
pub fn set_vcp(monitor_id: &str, code: u8, raw: u32) -> Result<(), String> {
    backend().set_vcp(monitor_id, code, raw)
}

/// Read a monitor's MCCS capabilities string on the real backend.
pub fn capabilities(monitor_id: &str) -> Result<Option<String>, String> {
    backend().capabilities(monitor_id)
}

/// Brightness helpers; `min`/`max` are the panel's own raw range.
pub fn brightness_percent(current: u32, min: u32, max: u32) -> u32 {
    if max <= min {
        // Degenerate range: any value is the whole range.
        return 100;
    }
    ((current.saturating_sub(min)) as u64 * 100 / (max - min) as u64).min(100) as u32
}

pub fn brightness_raw(percent: u32, min: u32, max: u32) -> u32 {
    let p = percent.min(100) as u64;
    (min as u64 + p * max.saturating_sub(min) as u64 / 100) as u32
}

/// Toggle HDR against the fixture backend (always Ok; no hardware).
pub fn fixture_set_hdr(monitor_id: &str, enable: bool) -> Result<(), String> {
    sample_fixture().set_hdr(monitor_id, enable)
}

/// One-line summary of the primary display's current mode, for status text.
pub fn current_mode_summary() -> String {
    summarize(&monitors())
}

/// Summary from the canned fixture (SUDARE_FIXTURE=1 dev/test mode).
pub fn fixture_mode_summary() -> String {
    summarize(&sample_fixture().monitors())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_logon_console_is_detached() {
        // Ours alone, no subcommand: the logon/shortcut window goes.
        assert!(should_detach_console(false, true, 1));
        // No console at all (already a GUI-style launch): nothing to do, but
        // detaching is harmless.
        assert!(should_detach_console(false, true, 0));
        // A CLI subcommand keeps its console for output.
        assert!(!should_detach_console(true, true, 1));
        // A terminal the user is typing in is never closed.
        assert!(!should_detach_console(false, true, 2));
        assert!(!should_detach_console(false, true, 3));
        // Redirected stdin (piped or from a file) is scripted driving.
        assert!(!should_detach_console(false, false, 1));
        assert!(!should_detach_console(false, false, 2));
    }

    #[test]
    fn backend_queries_without_panicking() {
        // CI runners may have zero/virtual displays; the contract is just
        // that querying never panics and modes are internally consistent.
        for m in backend().monitors() {
            assert!(!m.id.is_empty());
            if let Some(cur) = m.current {
                assert!(cur.width > 0 && cur.height > 0);
            }
        }
    }

    fn mon(id: &str, primary: bool, cur: Option<Mode>) -> MonitorInfo {
        MonitorInfo {
            id: id.to_string(),
            stable_id: id.to_string(),
            name: String::new(),
            primary,
            current: cur,
            scale_percent: None,
            rotation: None,
            hdr: None,
            rect: None,
            modes: vec![],
        }
    }

    #[test]
    fn resolve_monitor_joins_on_stable_id_across_reorder() {
        // Two cycles of the same hardware with a ghost display inserted and
        // GDI names swapped: only stable_id finds the right monitor.
        let before = vec![mon(r"\\.\DISPLAY1", true, None), mon(r"\\.\DISPLAY2", false, None)];
        let mut after = vec![
            MonitorInfo { id: r"\\.\DISPLAY3".into(), stable_id: "ghost".into(), ..mon("x", false, None) },
            MonitorInfo { id: r"\\.\DISPLAY1".into(), stable_id: r"\\.\DISPLAY2".into(), ..mon("y", false, None) },
            MonitorInfo { id: r"\\.\DISPLAY2".into(), stable_id: r"\\.\DISPLAY1".into(), ..mon("z", true, None) },
        ];
        after.retain(|m| m.stable_id != "ghost");
        let target = resolve_monitor(&before, r"\\.\DISPLAY1").expect("found");
        let now = resolve_monitor(&after, &target.stable_id).expect("still found");
        assert!(now.primary);
        assert_eq!(now.id, r"\\.\DISPLAY2"); // GDI name moved; identity did not
    }

    #[test]
    fn dedupe_sort_modes_orders_largest_first() {
        let out = dedupe_sort_modes(vec![
            Mode { width: 1920, height: 1080, refresh_hz: 60 },
            Mode { width: 3840, height: 2160, refresh_hz: 60 },
            Mode { width: 3840, height: 2160, refresh_hz: 240 },
            Mode { width: 3840, height: 2160, refresh_hz: 240 },
            Mode { width: 0, height: 0, refresh_hz: 0 },
        ]);
        assert_eq!(
            out,
            vec![
                Mode { width: 3840, height: 2160, refresh_hz: 240 },
                Mode { width: 3840, height: 2160, refresh_hz: 60 },
                Mode { width: 1920, height: 1080, refresh_hz: 60 },
            ]
        );
    }

    #[test]
    fn summarize_handles_monitor_off_and_fallback() {
        // monitor off / nothing enumerated
        assert_eq!(summarize(&[]), "no displays");
        // 640x480 fallback enumeration (cold boot, display not yet up)
        let fb = vec![mon(
            r"\\.\DISPLAY1",
            true,
            Some(Mode { width: 640, height: 480, refresh_hz: 60 }),
        )];
        assert_eq!(summarize(&fb), r"\\.\DISPLAY1 640x480@60 (1 monitor)");
        // primary wins over first-listed
        let two = vec![
            mon(r"\\.\DISPLAY2", false, Some(Mode { width: 1920, height: 1080, refresh_hz: 60 })),
            mon(r"\\.\DISPLAY1", true, Some(Mode { width: 3840, height: 2160, refresh_hz: 240 })),
        ];
        assert_eq!(summarize(&two), r"\\.\DISPLAY1 3840x2160@240 (2 monitors)");
    }

    #[test]
    fn fixture_has_two_monitors() {
        let f = sample_fixture();
        let ms = f.monitors();
        assert_eq!(ms.len(), 2);
        let primary = ms.iter().find(|m| m.primary).expect("fixture has primary");
        let cur = primary.current.expect("fixture current");
        assert!(primary.modes.contains(&cur), "current mode must be offered");
        assert_eq!(fixture_mode_summary(), r"\\.\DISPLAY1 3840x2160@240 (2 monitors)");
    }

    #[test]
    fn fixture_apply_succeeds_and_stub_refuses() {
        assert_eq!(fixture_apply_mode(r"\\.\DISPLAY1", Mode { width: 800, height: 600, refresh_hz: 60 }), Ok(()));
        // Default trait impl: platforms without a backend refuse, never panic.
        let err = StubBackend
            .apply_mode(r"\\.\DISPLAY1", Mode { width: 800, height: 600, refresh_hz: 60 })
            .unwrap_err();
        assert!(err.contains("not supported"));
    }

    #[test]
    fn scale_step_is_recommended_relative() {
        // A 4K panel commonly recommends 150%.
        assert_eq!(relative_step(150, 150), Some(0));
        assert_eq!(relative_step(175, 150), Some(1)); // observed DpiValue = 0x1
        assert_eq!(relative_step(350, 150), Some(6)); // the clamp target (maxRel=+6)
        assert_eq!(relative_step(100, 150), Some(-2)); // minRel=-2
        assert_eq!(scale_from_relative(150, 0), Some(150));
        assert_eq!(scale_from_relative(150, 1), Some(175));
        assert_eq!(scale_from_relative(150, 6), Some(350));
        assert_eq!(scale_from_relative(150, -2), Some(100));
        // Raw DPI written by old builds is not a valid step: never clamp it
        // into a fake scale (that clamping is the 350% bug itself).
        assert_eq!(scale_from_relative(150, 144), None);
        assert_eq!(scale_from_relative(150, -5), None);
        // Non-standard percentages are refused rather than snapped silently.
        assert_eq!(relative_step(160, 150), None);
    }

    #[test]
    fn mode_display_format() {
        let m = Mode { width: 3840, height: 2160, refresh_hz: 240 };
        assert_eq!(m.to_string(), "3840x2160@240");
    }

    #[test]
    fn profile_positions_move_monitors_and_close_gaps() {
        let fixture = sample_fixture();
        let ms = fixture.monitors();
        let saved = capture_profile(&ms, "gaming", Vec::new());
        // Captured from live: no move.
        assert!(profile_positions(&saved, &ms).unwrap().is_none());
        // A profile that wants the second monitor below the first lands as
        // one set_positions call (with the primary at 0,0).
        let mut moved = saved.clone();
        moved.monitors[1].position = Some((0, 2160));
        let moves = profile_positions(&moved, &ms).unwrap().unwrap();
        assert_eq!(moves.len(), 2);
        assert!(moves.iter().any(|(_, x, y)| (*x, *y) == (0, 2160)));
        let out = apply_profile(&fixture, &ms, &moved);
        assert_eq!(out.len(), 1);
        assert!(out[0].0.starts_with("layout"), "{}", out[0].0);
        assert_eq!(out[0].1, Ok(()));
        // A saved position that would overlap the other is refused.
        let mut overlap = saved.clone();
        overlap.monitors[1].position = Some((1000, 0));
        let out = apply_profile(&fixture, &ms, &overlap);
        assert_eq!(out.len(), 1);
        assert!(out[0].1.is_err());
        // A monitor missing from the layout leaves a gap: positions still
        // come out connected (the stray is slid back against the primary).
        let mut gap = saved.clone();
        gap.monitors[1].position = Some((9000, 0));
        let moves = profile_positions(&gap, &ms).unwrap().unwrap();
        let rects: Vec<Rect> = moves
            .iter()
            .map(|(_, x, y)| Rect {
                x: *x,
                y: *y,
                width: if *y == 0 && *x == 0 { 3840 } else { 1920 },
                height: if *x == 0 && *y == 0 { 2160 } else { 1080 },
            })
            .collect();
        assert!(arrangement::desktop_connected(&rects), "{rects:?}");
    }

    #[test]
    fn profile_roundtrip_applies_only_differences() {
        let fixture = sample_fixture();
        let ms = fixture.monitors();
        let saved = capture_profile(&ms, "gaming", Vec::new());
        assert_eq!(saved.monitors.len(), ms.len());
        // Saved from the live state: applying it changes nothing.
        assert!(apply_profile(&fixture, &ms, &saved).is_empty());

        // A differing mode is the only action, and it succeeds on the fixture.
        let mut changed = saved.clone();
        changed.monitors[0].mode = Some(Mode { width: 1920, height: 1080, refresh_hz: 60 });
        let out = apply_profile(&fixture, &ms, &changed);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, Ok(()));

        // Mode goes before HDR for the same monitor.
        let mut both = saved.clone();
        both.monitors[0].mode = Some(Mode { width: 1920, height: 1080, refresh_hz: 60 });
        both.monitors[0].hdr = Some(false); // fixture primary is HDR on
        let out = apply_profile(&fixture, &ms, &both);
        assert_eq!(out.len(), 2);
        assert!(out[0].0.contains("mode"), "{} ", out[0].0);
        assert!(out[1].0.contains("HDR"));

        // A saved monitor that is no longer attached is an explicit error.
        let mut gone = saved.clone();
        gone.monitors.push(MonitorSetting {
            stable_id: "detached".into(),
            mode: Some(Mode { width: 800, height: 600, refresh_hz: 60 }),
            hdr: None,
            position: None,
            enabled: true,
        });
        let out = apply_profile(&fixture, &ms, &gone);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, Err("monitor not attached".into()));

        // Opting in skips it instead, keeping the rest of the profile.
        let mut lenient = gone.clone();
        lenient.ignore_missing = true;
        let out = apply_profile(&fixture, &ms, &lenient);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, Ok(()));
        assert!(out[0].0.contains("skipped"), "{}", out[0].0);
    }

    #[test]
    fn profiles_capture_and_apply_detach_state() {
        let fixture = sample_fixture();
        let all = fixture.monitors();
        let sid = all[1].stable_id.clone();
        assert_eq!(fixture.known_monitors().len(), 2);
        assert!(fixture.known_monitors().iter().all(|k| k.active));
        fixture.set_enabled(&[(sid.clone(), false)]).unwrap();
        let active = fixture.monitors();
        assert_eq!(active.len(), 1);
        assert!(!fixture.known_monitors().iter().find(|k| k.stable_id == sid).unwrap().active);

        // Captured while detached: the disabled entry has no mode/hdr/position.
        let saved = capture_profile_with_known(&active, &[sid.clone()], "tv only", Vec::new());
        let off = saved.monitors.iter().find(|m| m.stable_id == sid).unwrap();
        assert!(!off.enabled && off.mode.is_none() && off.position.is_none());

        // Applying with it already detached leaves it detached.
        let out = apply_profile(&fixture, &active, &saved);
        assert!(out.iter().all(|(_, r)| r.is_ok()), "{out:?}");
        assert_eq!(fixture.monitors().len(), 1);

        // Applying with both attached detaches the second.
        fixture.set_enabled(&[(sid.clone(), true)]).unwrap();
        assert_eq!(fixture.monitors().len(), 2);
        let both = fixture.monitors();
        let out = apply_profile(&fixture, &both, &saved);
        assert!(out.iter().any(|(what, r)| what.contains("detach") && r.is_ok()), "{out:?}");
        assert_eq!(fixture.monitors().len(), 1);

        // A profile with it enabled re-attaches it.
        let mut on = saved.clone();
        on.monitors.iter_mut().find(|m| m.stable_id == sid).unwrap().enabled = true;
        let out = apply_profile(&fixture, &fixture.monitors(), &on);
        assert!(out.iter().any(|(what, r)| what.contains("attach") && r.is_ok()), "{out:?}");
        assert_eq!(fixture.monitors().len(), 2);

        // Refuses to detach the last display.
        let first = fixture.monitors()[0].stable_id.clone();
        assert!(fixture.set_enabled(&[(first.clone(), false), (sid.clone(), false)]).is_err());
        assert_eq!(fixture.monitors().len(), 2);
    }

    #[test]
    fn profile_ignore_missing_still_fails_without_displays_or_on_ambiguity() {
        let fixture = sample_fixture();
        let ms = fixture.monitors();
        let mut saved = capture_profile(&ms, "gaming", Vec::new());
        saved.ignore_missing = true;

        // No connected display: an error even when missing ones are ignored.
        let out = apply_profile(&fixture, &[], &saved);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].1, Err("no monitor attached".into()));

        // Two monitors with one identity is ambiguity, not a missing monitor.
        let mut twin = ms.clone();
        twin[1].stable_id = twin[0].stable_id.clone();
        let out = apply_profile(&fixture, &twin, &saved);
        assert!(out.iter().any(|(_, r)| r == &Err("ambiguous monitor identity".into())));
    }

    #[test]
    fn capabilities_parse_outer_vcp_codes() {
        let caps = "(prot(monitor) mccs_ver(2.2) vcp(10 12 14(05 08) 60 62 6c d6))";
        assert_eq!(supported_vcp(caps), vec![0x10, 0x12, 0x14, 0x60, 0x62, 0x6c, 0xd6]);
        assert_eq!(supported_vcp("vcp(0x10 0x62)"), vec![0x10, 0x62]);
        assert!(supported_vcp("no vcp block here").is_empty());
        assert!(supported_vcp("vcp(10 12").contains(&0x10)); // truncated reply still parses
    }

    #[test]
    fn vcp_percent_and_raw_roundtrip() {
        assert_eq!(vcp_percent(50, 100), 50);
        assert_eq!(vcp_percent(128, 255), 50);
        assert_eq!(vcp_percent(0, 0), 0);
        assert_eq!(vcp_raw(50, 100), 50);
        assert_eq!(vcp_raw(100, 255), 255);
        assert_eq!(vcp_raw(50, 0), 0);
        for p in [0, 1, 33, 50, 99, 100] {
            assert!((vcp_percent(vcp_raw(p, 100), 100) as i32 - p as i32).abs() <= 1);
        }
    }

    #[test]
    fn fixture_vcp_roundtrips_and_capabilities_list_it() {
        let fb = sample_fixture();
        let caps = fb.capabilities("x").unwrap().unwrap();
        assert!(supported_vcp(&caps).contains(&vcp::VOLUME));
        let (cur, max) = fb.vcp("x", vcp::VOLUME).unwrap().unwrap();
        fb.set_vcp("x", vcp::VOLUME, max).unwrap();
        assert_eq!(fb.vcp("x", vcp::VOLUME).unwrap(), Some((max, max)));
        fb.set_vcp("x", vcp::VOLUME, cur).unwrap();
        assert_eq!(fb.vcp("x", 0x99).unwrap(), None);
        assert!(fb.set_vcp("x", 0x99, 1).is_err());
    }

    #[test]
    fn screen_blanking_codes_need_confirmation() {
        assert!(write_needs_confirmation(vcp::INPUT_SOURCE));
        assert!(write_needs_confirmation(vcp::POWER_STATE));
        assert!(!write_needs_confirmation(vcp::VOLUME));
        assert!(!write_needs_confirmation(vcp::COLOR_TEMPERATURE));
    }

    #[test]
    fn chord_parsing_and_defaults() {
        let c = parse_chord("Ctrl+Shift+Alt+PgUp").expect("valid chord");
        assert_eq!(c, Chord { ctrl: true, shift: true, alt: true, win: false, key: ChordKey::PageUp });
        assert_eq!(c.to_string(), "ctrl+shift+alt+pgup");
        let w = parse_chord("ctrl+alt+win+pgup").expect("win chord");
        assert!(w.win && w.ctrl && w.alt && !w.shift);
        assert_eq!(w.to_string(), "ctrl+alt+win+pgup");
        // Bare keys would swallow typing: a modifier is required.
        assert!(parse_chord("pgup").is_none());
        assert!(parse_chord("n").is_none());
        // Letters, digits and function keys register like the named keys.
        let l = parse_chord("ctrl+alt+l").expect("letter chord");
        assert_eq!(l.key, ChordKey::Letter(b'L'));
        assert_eq!(l.key.vk(), 0x4C);
        assert_eq!(l.to_string(), "ctrl+alt+l");
        let d = parse_chord("SHIFT+3").expect("digit chord");
        assert_eq!(d.key, ChordKey::Digit(b'3'));
        assert_eq!(d.to_string(), "shift+3");
        let f = parse_chord("alt+f5").expect("function chord");
        assert_eq!(f.key, ChordKey::Function(5));
        assert_eq!(f.key.vk(), 0x74);
        let e = parse_chord("ctrl+end").expect("end chord");
        assert_eq!(e.key, ChordKey::End);
        assert!(parse_chord("ctrl+f25").is_none());
        assert!(parse_chord("ctrl+shift+alt+pgup+pgdn").is_none());
        assert!(parse_chord("").is_none());
        // Defaults: ^+!Home primary, ^+!F15 borderless, ^+!F14 sleep-display.
        let d = default_hotkeys();
        assert_eq!((d[0].0.as_str(), d[0].1.key), ("primary", ChordKey::Home));
        assert_eq!((d[1].0.as_str(), d[1].1.key), ("borderless", ChordKey::F15));
        assert_eq!((d[2].0.as_str(), d[2].1.key), ("sleep-display", ChordKey::F14));
    }

    #[test]
    fn stub_refuses_primary_switch() {
        let err = StubBackend.make_primary(r"\\.\DISPLAY1").unwrap_err();
        assert!(err.contains("not supported"));
    }

    #[test]
    fn next_primary_walks_enumeration_and_wraps() {
        let two = |p: bool| vec![
            mon(r"\\.\DISPLAY1", p, None),
            mon(r"\\.\DISPLAY2", !p, None),
        ];
        assert_eq!(next_primary(&two(true)).as_deref(), Some(r"\\.\DISPLAY2"));
        assert_eq!(next_primary(&two(false)).as_deref(), Some(r"\\.\DISPLAY1"));
        // Nothing to switch with a single monitor (or none).
        assert_eq!(next_primary(&[mon(r"\\.\DISPLAY1", true, None)]), None);
        assert_eq!(next_primary(&[]), None);
    }

    #[test]
    fn mode_from_str_matches_display() {
        let m: Mode = "2560x1440@120".parse().expect("valid");
        assert_eq!(m, Mode { width: 2560, height: 1440, refresh_hz: 120 });
        assert_eq!(m.to_string(), "2560x1440@120");
        assert!("2560x1440".parse::<Mode>().is_err());
        assert!("axb@c".parse::<Mode>().is_err());
    }

    #[test]
    fn brightness_percent_and_raw_roundtrip() {
        // A typical panel: raw 0..100.
        assert_eq!(brightness_percent(60, 0, 100), 60);
        assert_eq!(brightness_raw(60, 0, 100), 60);
        // Panels often have a nonzero floor; percent is relative to min..max.
        assert_eq!(brightness_percent(30, 20, 120), 10);
        assert_eq!(brightness_raw(50, 20, 120), 70);
        // Clamped at both ends.
        assert_eq!(brightness_percent(0, 20, 120), 0);
        assert_eq!(brightness_raw(150, 0, 100), 100);
        // Degenerate range must not divide by zero.
        assert_eq!(brightness_percent(5, 5, 5), 100);
        assert_eq!(brightness_raw(5, 5, 5), 5);
    }

    #[test]
    fn fixture_contrast_roundtrips() {
        let fb = sample_fixture();
        fb.set_contrast("\\\\.\\DISPLAY1", 35).unwrap();
        assert_eq!(fb.contrast("\\\\.\\DISPLAY1").unwrap(), Some(35));
        fb.set_contrast("\\\\.\\DISPLAY1", 50).unwrap();
    }

    #[test]
    fn fixture_brightness_roundtrips() {
        let fb = sample_fixture();
        fb.set_brightness("\\\\.\\DISPLAY1", 42).unwrap();
        assert_eq!(fb.brightness("\\\\.\\DISPLAY1").unwrap(), Some(42));
        // Clamped to a percentage.
        fb.set_brightness("\\\\.\\DISPLAY1", 250).unwrap();
        assert_eq!(fb.brightness("\\\\.\\DISPLAY1").unwrap(), Some(100));
        // Back to the canned default so other tests see the documented value.
        fb.set_brightness("\\\\.\\DISPLAY1", 60).unwrap();
    }

    #[test]
    fn backup_path_is_per_monitor_key() {
        let base = std::path::Path::new("/tmp/permonitor-backup.reg");
        let a = super::backup_path_for(base, "AAA111_01_07E9_0F^1111");
        let b = super::backup_path_for(base, "BBB222_01_07E9_0F^2222");
        assert_ne!(a, b);
        assert_eq!(a.parent(), base.parent());
        assert!(a.to_string_lossy().ends_with(".reg"));
        // Separators and carets cannot leak into the file name.
        assert!(!a.to_string_lossy().contains('^'));
        assert!(!a.to_string_lossy().contains('/') || a.parent() == base.parent());
    }

    #[test]
    fn scale_backup_parses_key_and_step() {
        let text = "Windows Registry Editor Version 5.00\r\n\r\n[HKEY_CURRENT_USER\\Control Panel\\Desktop\\PerMonitorSettings\\SAM78B616780800_01_07E9_07^A3F4]\r\n\"DpiValue\"=dword:00000000\r\n";
        assert_eq!(
            super::parse_scale_backup(text),
            Some(("SAM78B616780800_01_07E9_07^A3F4".to_string(), 0))
        );
        // A negative step round-trips through the hex form.
        let neg = "[HKEY_CURRENT_USER\\Control Panel\\Desktop\\PerMonitorSettings\\K1]\r\n\"DpiValue\"=dword:fffffffd\r\n";
        assert_eq!(super::parse_scale_backup(neg), Some(("K1".to_string(), -3)));
        // Not one of ours.
        assert_eq!(super::parse_scale_backup("hello"), None);
        assert_eq!(super::parse_scale_backup("[HKEY_CURRENT_USER\\Other]\r\n\"DpiValue\"=dword:0\r\n"), None);
    }


    #[test]
    fn endpoint_query_resolves_only_unambiguous_matches() {
        let list = fixture_audio_endpoints();
        // Exact id, id prefix, exact name, name substring.
        assert_eq!(super::resolve_endpoint(&list, "hdmi-tv").unwrap().name, "TV (HDMI)");
        assert_eq!(super::resolve_endpoint(&list, "hdm").unwrap().id, "hdmi-tv");
        // A prefix shared by two ids is ambiguous, not "first wins".
        assert!(super::resolve_endpoint(&list, "h").is_err());
        assert_eq!(super::resolve_endpoint(&list, "speakers").unwrap().id, "speakers");
        assert_eq!(super::resolve_endpoint(&list, "head").unwrap().id, "headset");
        assert!(super::resolve_endpoint(&list, "nope").is_err());
        assert!(super::resolve_endpoint(&list, "").is_err());
        // Two endpoints sharing a name fragment: ambiguity is an error.
        let twin = vec![
            AudioEndpoint { id: "a1".into(), name: "Speakers".into(), available: true },
            AudioEndpoint { id: "a2".into(), name: "Speakers 2".into(), available: true },
        ];
        assert!(super::resolve_endpoint(&twin, "speaker").is_err());
    }

    #[test]
    fn apply_audio_sets_and_verifies_the_default() {
        let fixture = sample_fixture();
        FIXTURE_AUDIO_DEFAULT.store(0, std::sync::atomic::Ordering::Relaxed);
        let one = |id: &str| vec![id.to_string()];
        assert_eq!(super::apply_audio(&fixture, &one("speakers"), super::AUDIO_WAIT), Ok("Speakers".into()));
        assert_eq!(fixture.default_audio_endpoint().as_deref(), Some("speakers"));
        // Already the default: a no-op that still succeeds.
        assert_eq!(super::apply_audio(&fixture, &one("speakers"), super::AUDIO_WAIT), Ok("Speakers".into()));
        // Priority order: the first entry is unavailable, the second wins.
        let fallback = vec!["headset".to_string(), "hdmi-tv".to_string()];
        assert_eq!(super::apply_audio(&fixture, &fallback, super::AUDIO_WAIT), Ok("TV (HDMI)".into()));
        assert_eq!(fixture.default_audio_endpoint().as_deref(), Some("hdmi-tv"));
        assert_eq!(super::apply_audio(&fixture, &one("speakers"), super::AUDIO_WAIT), Ok("Speakers".into()));
        // Unavailable endpoint: refused without touching the default.
        let err = super::apply_audio(&fixture, &one("headset"), std::time::Duration::ZERO).unwrap_err();
        assert!(err.contains("not available"), "{err}");
        assert_eq!(fixture.default_audio_endpoint().as_deref(), Some("speakers"));
    }

    #[test]
    fn apply_audio_rolls_back_when_the_change_does_not_stick() {
        // A backend that accepts the call but never changes the default: the
        // verify step must time out and put the old endpoint back.
        struct Sticky(std::sync::atomic::AtomicUsize);
        impl DisplayBackend for Sticky {
            fn monitors(&self) -> Vec<MonitorInfo> {
                Vec::new()
            }
            fn audio_endpoints(&self) -> Vec<AudioEndpoint> {
                fixture_audio_endpoints()
            }
            fn default_audio_endpoint(&self) -> Option<String> {
                let i = self.0.load(std::sync::atomic::Ordering::Relaxed);
                fixture_audio_endpoints().get(i).map(|e| e.id.clone())
            }
            fn set_default_audio_endpoint(&self, id: &str) -> Result<(), String> {
                // "speakers" never sticks: pretend the OS ignored it.
                if id == "speakers" {
                    return Ok(());
                }
                let i = fixture_audio_endpoints().iter().position(|e| e.id == id).unwrap();
                self.0.store(i, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }
        }
        let backend = Sticky(std::sync::atomic::AtomicUsize::new(0));
        let short = std::time::Duration::from_millis(150);
        let err = super::apply_audio(&backend, &["speakers".to_string()], short).unwrap_err();
        assert!(err.contains("did not change"), "{err}");
        // Rolled back: still the TV endpoint.
        assert_eq!(backend.default_audio_endpoint().as_deref(), Some("hdmi-tv"));
    }

    #[test]
    fn profile_applies_audio_after_the_monitors() {
        let fixture = sample_fixture();
        FIXTURE_AUDIO_DEFAULT.store(0, std::sync::atomic::Ordering::Relaxed);
        let ms = fixture.monitors();
        let mut saved = capture_profile(&ms, "gaming", vec!["speakers".to_string()]);
        saved.monitors[0].mode = Some(Mode { width: 1920, height: 1080, refresh_hz: 60 });
        let out = apply_profile(&fixture, &ms, &saved);
        // The display change comes first, the audio switch last.
        assert_eq!(out.len(), 2);
        assert!(out[0].0.contains("mode"), "{}", out[0].0);
        assert!(out[1].0.starts_with("audio"), "{}", out[1].0);
        assert_eq!(out[1].1, Ok(()));
        assert_eq!(fixture.default_audio_endpoint().as_deref(), Some("speakers"));
        // No audio in the profile: nothing audio-shaped is reported.
        let plain = capture_profile(&ms, "plain", Vec::new());
        assert!(apply_profile(&fixture, &ms, &plain).is_empty());
    }


    #[test]
    fn rotation_degrees_and_parse_roundtrip() {
        for r in [
            Rotation::Landscape,
            Rotation::Portrait,
            Rotation::LandscapeFlipped,
            Rotation::PortraitFlipped,
        ] {
            assert_eq!(Rotation::from_degrees(r.degrees()), Some(r));
            assert_eq!(Rotation::parse(&r.degrees().to_string()), Some(r));
            assert_eq!(Rotation::parse(r.label()), Some(r));
            assert_eq!(Rotation::parse(&r.label().to_lowercase()), Some(r));
        }
        assert_eq!(Rotation::parse("sideways"), None);
        assert_eq!(Rotation::from_degrees(45), None);
        // 360 wraps to landscape; 450 wraps to portrait.
        assert_eq!(Rotation::from_degrees(360), Some(Rotation::Landscape));
        assert_eq!(Rotation::from_degrees(450), Some(Rotation::Portrait));
    }

    #[test]
    fn fixture_live_scale_and_rotation_roundtrip() {
        let fx = sample_fixture();
        let id = fx.monitors()[0].id.clone();
        // Primary recommends 150%, so the fixture range is 100..=225.
        let choices = fx.scale_choices(&id).unwrap().unwrap();
        assert!(choices.contains(&150));
        assert!(!choices.contains(&350), "250+ is outside rec+4 steps");
        assert!(fx.set_scale_live(&id, 175).is_ok());
        assert_eq!(fx.monitors()[0].scale_percent, Some(175));
        assert!(
            fx.set_scale_live(&id, 350).is_err(),
            "above the display's supported range must be refused"
        );
        assert!(fx.set_scale_live(&id, 133).is_err(), "off-ladder must be refused");
        assert!(fx.set_scale_live(&id, 150).is_ok());
        // Rotation roundtrip.
        assert_eq!(fx.monitors()[0].rotation, Some(Rotation::Landscape));
        fx.set_rotation(&id, Rotation::Portrait).unwrap();
        assert_eq!(fx.monitors()[0].rotation, Some(Rotation::Portrait));
        assert!(fx.set_rotation(r"\\.\DISPLAY9", Rotation::Portrait).is_err());
    }


    #[test]
    fn dpi_scale_reply_clips_the_ladder_around_the_recommended_step() {
        // 150% recommended: 2 steps down to 100%, 4 up to 225%.
        let reply = DpiScaleReply { min_scale_rel: -2, cur_scale_rel: 0, max_scale_rel: 4 };
        assert_eq!(scale_choices_for(reply), vec![100, 125, 150, 175, 200, 225, 250]);
        // 100% recommended (index 0): no room down, room up to 350%.
        let reply = DpiScaleReply { min_scale_rel: 0, cur_scale_rel: 0, max_scale_rel: 8 };
        assert_eq!(scale_choices_for(reply), SCALE_STEPS.to_vec());
        // Out-of-range relative bounds clamp instead of indexing past the ladder.
        let reply = DpiScaleReply { min_scale_rel: -20, cur_scale_rel: 0, max_scale_rel: 50 };
        assert_eq!(scale_choices_for(reply), SCALE_STEPS.to_vec());
        // Current scale can sit off the recommended step without changing the range.
        let reply = DpiScaleReply { min_scale_rel: -1, cur_scale_rel: 1, max_scale_rel: 2 };
        assert_eq!(scale_choices_for(reply), vec![100, 125, 150, 175]);
    }

    #[test]
    fn replace_plan_keeps_unchanged_and_replaces_changed() {
        let c = |key| Chord { ctrl: true, shift: true, alt: true, win: false, key };
        let registered = vec![
            (1, "keep".to_string(), c(ChordKey::F14)),
            (2, "change".to_string(), c(ChordKey::F15)),
            (3, "gone".to_string(), c(ChordKey::Home)),
        ];
        let next = vec![
            ("keep".to_string(), c(ChordKey::F14)),
            ("change".to_string(), c(ChordKey::Home)),
            ("new".to_string(), c(ChordKey::PageUp)),
        ];
        let plan = plan_replace(&registered, &next, 4);
        // "keep" untouched; "change" and "gone" unregistered; changed + new
        // registered under fresh ids.
        assert_eq!(plan.unregister, vec![2, 3]);
        assert_eq!(
            plan.register,
            vec![
                (4, "change".to_string(), c(ChordKey::Home)),
                (5, "new".to_string(), c(ChordKey::PageUp)),
            ]
        );
        assert_eq!(plan.next_id, 6);
        // Empty to some and some to empty.
        let plan = plan_replace(&[], &next, 1);
        assert!(plan.unregister.is_empty());
        assert_eq!(plan.register.len(), 3);
        let plan = plan_replace(&registered, &[], 4);
        assert_eq!(plan.unregister, vec![1, 2, 3]);
        assert!(plan.register.is_empty());
        // Identical set: nothing to do.
        let same: Vec<(String, Chord)> =
            registered.iter().map(|(_, n, c)| (n.clone(), *c)).collect();
        let plan = plan_replace(&registered, &same, 4);
        assert!(plan.unregister.is_empty() && plan.register.is_empty());
    }

}
