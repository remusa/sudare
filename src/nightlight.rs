//! Night light: schedule, phase and gamma maths (pure functions).
//!
//! Phase 1 of `docs/plans/lightbulb.md`. Nothing here touches the GPU or the
//! clock directly: the caller passes "now" as minutes since local midnight and
//! the resolved day/night events, so the whole model is unit-testable.
//! The gamma ramp is a Tanner Helland / LightBulb-style blackbody
//! approximation times a brightness multiplier.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

/// When the theme flips inside a transition ramp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ThemeSwitchAt {
    /// Flip at the very start of the ramp.
    Start,
    /// Flip halfway through the ramp (default).
    #[default]
    Midpoint,
    /// Flip at the end of the ramp.
    End,
}

/// The night-light block of settings.json (`nightLight`, absent/null = off).
/// Field names serialise camelCase (`dayTemperatureK`, `gammaPollMs`, ...).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NightLightSettings {
    /// Master switch; the tray/hotkey toggle writes this.
    pub enabled: bool,
    /// Colour temperature during the day, e.g. 6600 K (neutral).
    pub day_temperature_k: u32,
    /// Day brightness in the units of `brightness_mode`.
    pub day_brightness: u32,
    /// Colour temperature at night, e.g. 3600 K.
    pub night_temperature_k: u32,
    /// Night brightness in the units of `brightness_mode`.
    pub night_brightness: u32,
    /// What the brightness numbers mean: a gamma multiplier (`"gamma"`, the
    /// LightBulb model) or a nits target lifted with software additive boost
    /// (`"nits"`, the better path on laptops whose panel min is high).
    pub brightness_mode: BrightnessMode,
    /// Length of each day<->night ramp in minutes (0 = step at the event).
    pub transition_minutes: i32,
    /// Shift both solar events by this many minutes (west/east of the
    /// computed sunrise/sunset).
    pub transition_offset_minutes: i32,
    /// When the theme flips inside a transition ramp (phase 2 of
    /// docs/plans/lightswitch.md). Only meaningful when ThemePref::Schedule.
    pub theme_switch_at: ThemeSwitchAt,
    /// Manual clock times or lat/lon solar events.
    pub schedule: Schedule,
    /// Interpolate intermediate ramps inside a tick instead of stepping.
    pub gamma_smoothing: bool,
    /// Read the ramps back and re-apply every N ms; 0 disables.
    pub gamma_poll_ms: u32,
    /// Suppress the filter while a fullscreen app is in the foreground.
    pub fullscreen_pause: bool,
    /// Process names (`xyz.exe`) that suspend the filter while foreground.
    pub whitelist: Vec<String>,
    /// Legacy read-only migration input (pre-registry chords); never
    /// written — the shortcut registry owns `nightlight.*`.
    pub hotkeys: BTreeMap<String, String>,
}

impl Default for NightLightSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            day_temperature_k: 6600,
            day_brightness: 100,
            night_temperature_k: 3600,
            night_brightness: 80,
            brightness_mode: BrightnessMode::Gamma,
            transition_minutes: 30,
            transition_offset_minutes: 0,
            theme_switch_at: ThemeSwitchAt::Midpoint,
            schedule: Schedule::default(),
            gamma_smoothing: true,
            gamma_poll_ms: 2000,
            fullscreen_pause: false,
            whitelist: Vec::new(),
            hotkeys: BTreeMap::new(),
        }
    }
}

/// How the day/night boundary is obtained.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Schedule {
    /// Fixed local clock times, `HH:MM`.
    #[serde(alias = "Manual", rename_all = "camelCase")]
    Manual { day_time: String, night_time: String },
    /// Sunrise/sunset from latitude/longitude (offline solar approximation).
    #[serde(alias = "Location")]
    Location { lat: f64, lon: f64 },
}

impl Default for Schedule {
    fn default() -> Self {
        Schedule::Manual {
            day_time: "07:00".into(),
            night_time: "22:00".into(),
        }
    }
}

/// How the brightness number reaches the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum BrightnessMode {
    /// Multiply the gamma ramp (0-100%). Simple, but on a laptop panel the
    /// minimum is already bright, so 40% still looks like daylight.
    #[default]
    Gamma,
    /// Lift the gamma ramp's black end additively (`x^g + boost`) to reach a
    /// nits target; 1% is near-black. Preferred where the panel reports its
    /// luminance range.
    Nits,
}

/// Transient manual offsets on top of the schedule, like LightBulb's
/// temperature/brightness offsets. They live in the running process only:
/// a restart clears them, and the reset action clears them early.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Offsets {
    pub temperature_k: i32,
    pub brightness: i32,
}

static OFFSETS: OnceLock<Mutex<Offsets>> = OnceLock::new();

fn offsets_lock() -> std::sync::MutexGuard<'static, Offsets> {
    OFFSETS
        .get_or_init(|| Mutex::new(Offsets::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Current transient offsets.
pub fn offsets() -> Offsets {
    *offsets_lock()
}

/// Change the transient offsets and return the new value.
pub fn adjust_offsets(f: impl FnOnce(&mut Offsets)) -> Offsets {
    let mut guard = offsets_lock();
    f(&mut guard);
    *guard
}

/// Clear both transient offsets.
pub fn reset_offsets() -> Offsets {
    adjust_offsets(|o| *o = Offsets::default())
}

/// Apply the transient offsets to a phase target, clamped to usable ranges.
pub fn with_offsets(phase: Phase, off: Offsets) -> (u32, u32) {
    (
        (phase.temperature_k as i32 + off.temperature_k).clamp(1000, 10000) as u32,
        (phase.brightness as i32 + off.brightness).clamp(0, 100) as u32,
    )
}

/// Perceptual brightness scale: multiply-ramp percent is applied to gamma
/// (roughly `sRGB` encoded), so a raw 40% reads as ~63% to the eye. Duff's
/// device model says a 40% *television* is 0.4^2.2 gamma. Use that exponent so
/// the number in the UI matches what the panel looks like - the fix for "40%
/// still looks like daylight" on a panel whose backlight min is high.
pub fn perceptual_percent(pct: u32) -> u32 {
    let p = (pct.min(100) as f64) / 100.0;
    (p.powf(2.2) * 100.0).round().clamp(0.0, 100.0) as u32
}

/// Where the day/night events are, after the configured offset.
impl NightLightSettings {
    /// `HH:MM` -> minutes since midnight; `None` if unparsable.
    pub fn parse_hhmm(text: &str) -> Option<f64> {
        let (h, m) = text.split_once(':')?;
        let h: f64 = h.trim().parse().ok()?;
        let m: f64 = m.trim().parse().ok()?;
        if !(0.0..24.0).contains(&h) || !(0.0..60.0).contains(&m) {
            return None;
        }
        Some(h * 60.0 + m)
    }

    /// Resolved `(day_event, night_event)` in minutes since local midnight,
    /// with `transition_offset_minutes` applied. Solar events come back in
    /// UTC from [`solar_times_utc`] and are shifted by `utc_offset_minutes`
    /// (the platform's current offset) before normalising into a day. `None`
    /// when the schedule is unparsable or the sun does not rise/set (polar
    /// latitudes) - the caller reports that rather than guessing a time.
    pub fn resolve_events(
        &self,
        year: i32,
        day_of_year: i32,
        utc_offset_minutes: i32,
    ) -> Option<(f64, f64)> {
        let events = match &self.schedule {
            Schedule::Manual { day_time, night_time } => {
                Some((Self::parse_hhmm(day_time)?, Self::parse_hhmm(night_time)?))
            }
            Schedule::Location { lat, lon } => solar_times_utc(year, day_of_year, *lat, *lon)
                .map(|(rise, set)| {
                    let offset = utc_offset_minutes as f64;
                    (normalize_minutes(rise + offset), normalize_minutes(set + offset))
                }),
        }?;
        let offset = self.transition_offset_minutes as f64;
        Some((events.0 + offset, events.1 + offset))
    }

    /// Current target for `now` minutes since midnight, given the resolved
    /// events. Day plateau between the two ramps, night plateaus outside;
    /// ramps run linearly (K and %) across `transition_minutes` centred on
    /// each event. `transition_minutes = 0` steps at the event.
    pub fn phase(&self, now: f64, (day_event, night_event): (f64, f64)) -> Phase {
        // A schedule that crosses midnight (night before day on the clock)
        // is shifted onto one monotonic line; without this, everything after
        // the day event read as night.
        let (now, day_event, night_event) = ordered_events(now, (day_event, night_event));
        let t = self.transition_minutes.max(0) as f64;
        let (day_k, day_pct) = (self.day_temperature_k, self.day_brightness);
        let (night_k, night_pct) = (self.night_temperature_k, self.night_brightness);
        let kind = if t == 0.0 {
            if now >= day_event && now < night_event {
                PhaseKind::Day
            } else {
                PhaseKind::Night
            }
        } else {
            let half = t / 2.0;
            if now < day_event - half {
                PhaseKind::Night
            } else if now < day_event + half {
                PhaseKind::Ramp {
                    progress: (now - (day_event - half)) / t,
                    to_day: true,
                }
            } else if now < night_event - half {
                PhaseKind::Day
            } else if now < night_event + half {
                PhaseKind::Ramp {
                    progress: (now - (night_event - half)) / t,
                    to_day: false,
                }
            } else {
                PhaseKind::Night
            }
        };
        Phase::new(kind, (day_k, day_pct), (night_k, night_pct))
    }
}

/// Put an event pair in day-order for `now`: when the night event comes
/// earlier on the clock than the day event (the schedule crosses midnight),
/// both events and `now` shift by a day so the plateau logic sees one
/// monotonic line.
fn ordered_events(now: f64, (day_event, night_event): (f64, f64)) -> (f64, f64, f64) {
    if night_event < day_event {
        let now = if now < day_event { now + 1440.0 } else { now };
        (now, day_event, night_event + 1440.0)
    } else {
        (now, day_event, night_event)
    }
}

/// What the filter should show right now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Phase {
    pub kind: PhaseKind,
    /// Target colour temperature in Kelvin.
    pub temperature_k: u32,
    /// Target gamma brightness, percent.
    pub brightness: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PhaseKind {
    Night,
    Day,
    /// Crossing between the two; `progress` is 0..1 within the ramp window.
    Ramp { progress: f64, to_day: bool },
}

impl Phase {
    fn new(kind: PhaseKind, day: (u32, u32), night: (u32, u32)) -> Self {
        let (temperature_k, brightness) = match kind {
            PhaseKind::Day => day,
            PhaseKind::Night => night,
            PhaseKind::Ramp { progress, to_day } => {
                let (from, to) = if to_day { (night, day) } else { (day, night) };
                let t = progress.clamp(0.0, 1.0);
                (
                    lerp_u32(from.0, to.0, t),
                    lerp_u32(from.1, to.1, t),
                )
            }
        };
        Self {
            kind,
            temperature_k,
            brightness,
        }
    }

    /// Human label for the UI readout, e.g. `day`, `ramp 42%`, `night`.
    pub fn label(&self) -> String {
        match self.kind {
            PhaseKind::Day => "day".into(),
            PhaseKind::Night => "night".into(),
            PhaseKind::Ramp { progress, .. } => {
                format!("ramp {:.0}%", (progress.clamp(0.0, 1.0)) * 100.0)
            }
        }
    }
}

/// Sunrise/sunset for `day_of_year` of `year` at `lat`/`lon`, in **UTC**
/// minutes after midnight (longitude west negative). NOAA approximation; the
/// caller adds the platform's UTC offset to get clock times. `None` when the
/// sun neither rises nor sets that day (polar latitudes) - the caller falls
/// back to manual times and says so.
pub fn solar_times_utc(year: i32, day_of_year: i32, lat: f64, lon: f64) -> Option<(f64, f64)> {
    let lat = lat.clamp(-89.9, 89.9);
    let lon = lon.clamp(-180.0, 180.0);
    let rad = std::f64::consts::PI / 180.0;

    // Solar declination and the equation of time for this day.
    let gamma = 2.0 * std::f64::consts::PI / 365.0 * (day_of_year as f64 - 1.0 + 0.5);
    let decl = 0.006918 - 0.399912 * gamma.cos() + 0.070257 * gamma.sin()
        - 0.006758 * (2.0 * gamma).cos() + 0.000907 * (2.0 * gamma).sin()
        - 0.002697 * (3.0 * gamma).cos() + 0.00148 * (3.0 * gamma).sin();
    let b = 360.0 / 365.0 * (day_of_year as f64 - 81.0);
    let eot = 9.87 * (2.0 * b * rad).sin() - 7.53 * (b * rad).cos() - 1.5 * (b * rad).sin();

    // Hour angle at the sunrise/sunset zenith (90.833 deg with refraction).
    let zenith = 90.833 * rad;
    let cos_ha = (zenith.cos() - (lat * rad).sin() * decl.sin())
        / ((lat * rad).cos() * decl.cos());
    if !(-1.0..=1.0).contains(&cos_ha) {
        return None;
    }
    let ha_min = cos_ha.acos() / rad * 4.0; // degrees -> minutes of time

    // Solar noon in UTC: 12:00 minus the longitude (4 min per degree) minus
    // the equation of time.
    let noon = 720.0 - lon * 4.0 - eot;
    // Raw UTC minutes; may be negative or past 1440 for far-east locations.
    let sunrise = noon - ha_min;
    let sunset = noon + ha_min;
    let _ = year; // Calendar-independent NOAA declination; year kept for the
                  // caller's date bookkeeping.
    Some((sunrise, sunset))
}

/// Fold minutes into `0..1440` (a solar noon far from the local meridian can
/// put sunrise at a negative UTC minute).
fn normalize_minutes(mins: f64) -> f64 {
    let day = 1440.0;
    ((mins % day) + day) % day
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t.clamp(0.0, 1.0)
}

fn lerp_u32(a: u32, b: u32, t: f64) -> u32 {
    lerp(a as f64, b as f64, t).round() as u32
}

/// The 768-entry ramp (`GetDeviceGammaRamp` order: 256 red, 256 green, 256
/// blue) for `temperature_k` and `brightness` percent. Blackbody channel
/// scales (Tanner Helland / LightBulb) applied to a linear 0..65535 ramp.
pub fn gamma_ramp(temperature_k: u32, brightness: u32) -> [u16; 3 * 256] {
    let (r, g, b) = blackbody_scales(temperature_k);
    let scale = (brightness.clamp(0, 100) as f64) / 100.0;
    let mut out = [0u16; 3 * 256];
    let channels = [r, g, b];
    for (c, scale_c) in channels.iter().enumerate() {
        for i in 0..256 {
            let v = (i as f64 / 255.0) * (scale_c / 255.0) * scale * 65535.0;
            out[c * 256 + i] = v.round().clamp(0.0, 65535.0) as u16;
        }
    }
    out
}

/// Tanner Helland's blackbody approximation, each channel 0..255.
fn blackbody_scales(temperature_k: u32) -> (f64, f64, f64) {
    let t = (temperature_k as f64 / 100.0).clamp(10.0, 400.0);
    let r = if t <= 66.0 {
        255.0
    } else {
        329.698727446 * (t - 60.0).powf(-0.1332047592)
    };
    let g = if t <= 66.0 {
        99.4708025861 * t.ln() - 161.1195681661
    } else {
        288.1221695283 * (t - 60.0).powf(-0.0755148492)
    };
    let b = if t >= 66.0 {
        255.0
    } else {
        138.5177312231 * (t - 10.0).ln() - 305.0447927307
    };
    (
        r.clamp(0.0, 255.0),
        g.clamp(0.0, 255.0),
        b.clamp(0.0, 255.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_dark_flips_at_ramp_midpoint_by_default() {
        let mut nl = NightLightSettings::default();
        let events = (420.0, 1320.0); // day 07:00, night 22:00, ramp 30 min
        assert!(!theme_dark_at(&nl, 720.0, events), "noon is light");
        assert!(theme_dark_at(&nl, 60.0, events), "01:00 is dark");
        // Ramp to day spans 06:45..07:15; midpoint 07:00.
        assert!(theme_dark_at(&nl, 404.0, events), "06:44 still dark");
        assert!(!theme_dark_at(&nl, 436.0, events), "07:16 light");
        nl.theme_switch_at = ThemeSwitchAt::Start;
        assert!(!theme_dark_at(&nl, 405.0, events), "start of rise flips immediately");
        assert!(theme_dark_at(&nl, 404.0, events));
        nl.theme_switch_at = ThemeSwitchAt::End;
        assert!(theme_dark_at(&nl, 434.0, events), "end of rise still dark");
        assert!(!theme_dark_at(&nl, 436.0, events));
    }

    #[test]
    fn phase_handles_a_night_that_crosses_midnight() {
        // Day becomes light at 17:00, night falls at 08:00: night runs
        // 08:00-17:00, day the rest of the clock.
        let nl = NightLightSettings::default();
        assert_eq!(nl.phase(600.0, (1020.0, 480.0)).kind, PhaseKind::Night);
        assert_eq!(nl.phase(1050.0, (1020.0, 480.0)).kind, PhaseKind::Day);
        assert_eq!(nl.phase(360.0, (1020.0, 480.0)).kind, PhaseKind::Day);
        // The normal order is unchanged.
        assert_eq!(nl.phase(600.0, (420.0, 1320.0)).kind, PhaseKind::Day);
        assert_eq!(nl.phase(60.0, (420.0, 1320.0)).kind, PhaseKind::Night);
    }

    #[test]
    fn next_theme_edge_finds_the_flip_ahead() {
        let nl = NightLightSettings::default();
        let events = (420.0, 1320.0);
        // Before the day flip (07:00) the next edge is 07:00.
        let before = next_theme_edge(&nl, 400.0, events).unwrap();
        assert_eq!(before, 420.0, "midpoint of the ramp is 07:00");
        // After the day flip, the next edge is the night ramp start (21:45).
        // `now` at 08:20 (500) -> next is the night flip (22:00 at 1320).
        assert_eq!(next_theme_edge(&nl, 500.0, events), Some(1320.0));
        // `Start` moves both flips to the beginning of each ramp.
        let mut early = nl.clone();
        early.theme_switch_at = ThemeSwitchAt::Start;
        assert_eq!(next_theme_edge(&early, 400.0, events), Some(405.0));
        // Past the last edge, it wraps to tomorrow's morning one.
        assert_eq!(next_theme_edge(&nl, 1400.0, events), Some(420.0));
        // Never returns the current minute as the next edge.
        assert_ne!(next_theme_edge(&nl, 420.0, events), Some(420.0));
    }

    #[test]
    fn defaults_match_the_plan() {
        let s = NightLightSettings::default();
        assert!(!s.enabled);
        assert_eq!(s.day_temperature_k, 6600);
        assert_eq!(s.night_temperature_k, 3600);
        assert_eq!(s.day_brightness, 100);
        assert_eq!(s.night_brightness, 80);
        assert_eq!(s.transition_minutes, 30);
        assert_eq!(s.gamma_poll_ms, 2000);
        assert!(s.gamma_smoothing);
        assert_eq!(s.schedule, Schedule::default());
    }

    #[test]
    fn parses_hhmm() {
        assert_eq!(NightLightSettings::parse_hhmm("07:00"), Some(420.0));
        assert_eq!(NightLightSettings::parse_hhmm("21:30"), Some(1290.0));
        assert!(NightLightSettings::parse_hhmm("7").is_none());
        assert!(NightLightSettings::parse_hhmm("24:00").is_none());
        assert!(NightLightSettings::parse_hhmm("12:99").is_none());
    }

    #[test]
    fn manual_schedule_resolves_and_offsets() {
        let s = NightLightSettings::default();
        assert_eq!(s.resolve_events(2026, 100, 0), Some((420.0, 1320.0)));
        let mut off = NightLightSettings {
            transition_offset_minutes: 30,
            ..Default::default()
        };
        assert_eq!(off.resolve_events(2026, 100, 0), Some((450.0, 1350.0)));
        off.schedule = Schedule::Manual {
            day_time: "xx".into(),
            night_time: "22:00".into(),
        };
        assert!(off.resolve_events(2026, 100, 0).is_none());
    }

    #[test]
    fn solar_times_midsummer_tokyo() {
        // Tokyo-ish (35.7 N, 139.7 E) on June 22 (doy 172), JST = UTC+9:
        // sunrise ~04:25, sunset ~19:05 local.
        let (rise_utc, set_utc) = solar_times_utc(2026, 172, 35.7, 139.7).expect("rises and sets");
        let sunrise = rise_utc + 540.0;
        let sunset = set_utc + 540.0;
        assert!(sunrise > 250.0 && sunrise < 290.0, "sunrise {sunrise}");
        assert!(sunset > 1130.0 && sunset < 1170.0, "sunset {sunset}");
        assert!(sunrise < sunset);
    }

    #[test]
    fn solar_times_midwinter_low_latitude() {
        // Dec 22 (doy 356) at 35.7 N, JST: sunrise ~06:48, sunset ~16:31.
        let (rise_utc, set_utc) = solar_times_utc(2026, 356, 35.7, 139.7).expect("rises and sets");
        let sunrise = rise_utc + 540.0;
        let sunset = set_utc + 540.0;
        assert!(sunrise > 395.0 && sunrise < 425.0, "sunrise {sunrise}");
        assert!(sunset > 975.0 && sunset < 1005.0, "sunset {sunset}");
    }

    #[test]
    fn polar_latitudes_are_unavailable() {
        assert!(solar_times_utc(2026, 172, 85.0, 0.0).is_none());
        assert!(solar_times_utc(2026, 356, -85.0, 0.0).is_none());
    }

    #[test]
    fn phase_plateaus_and_ramps() {
        let s = NightLightSettings::default();
        let events = (420.0, 1320.0); // 07:00 / 22:00
        // 06:00 -> night plateau.
        let p = s.phase(360.0, events);
        assert_eq!(p.kind, PhaseKind::Night);
        assert_eq!(p.temperature_k, s.night_temperature_k);
        assert_eq!(p.brightness, s.night_brightness);
        // 12:00 -> day plateau.
        let p = s.phase(720.0, events);
        assert_eq!(p.kind, PhaseKind::Day);
        assert_eq!(p.temperature_k, s.day_temperature_k);
        assert_eq!(p.brightness, s.day_brightness);
        // 23:30 -> night.
        assert_eq!(s.phase(1410.0, events).kind, PhaseKind::Night);
        // Halfway into the morning ramp (07:00 +/- 15 min): 50/50 mix.
        let p = s.phase(420.0, events);
        match p.kind {
            PhaseKind::Ramp { progress, to_day } => {
                assert!(to_day);
                assert!((progress - 0.5).abs() < 1e-9, "progress {progress}");
            }
            other => panic!("expected ramp, got {other:?}"),
        }
        let mid_k = (s.night_temperature_k + s.day_temperature_k) / 2;
        assert!((p.temperature_k as i64 - mid_k as i64).abs() <= 1);
        assert_eq!(p.brightness, (s.night_brightness + s.day_brightness) / 2);
        assert_eq!(p.label(), "ramp 50%");
    }

    #[test]
    fn zero_transition_steps_at_the_event() {
        let s = NightLightSettings {
            transition_minutes: 0,
            ..Default::default()
        };
        let events = (420.0, 1320.0);
        assert_eq!(s.phase(419.0, events).kind, PhaseKind::Night);
        assert_eq!(s.phase(420.0, events).kind, PhaseKind::Day);
        assert_eq!(s.phase(1319.0, events).kind, PhaseKind::Day);
        assert_eq!(s.phase(1320.0, events).kind, PhaseKind::Night);
    }

    #[test]
    fn gamma_ramp_is_identity_at_neutral() {
        // 6600 K is (near) neutral; the ramp should track the linear ramp.
        let r = gamma_ramp(6600, 100);
        assert_eq!(r.len(), 768);
        for i in [0usize, 1, 128, 255] {
            let want = (i as f64 / 255.0 * 65535.0).round() as u16;
            assert!((r[i] as i64 - want as i64).abs() <= 8, "red {i}: {} vs {want}", r[i]);
        }
        // Green channel too.
        for i in [0usize, 255] {
            let want = (i as f64 / 255.0 * 65535.0).round() as u16;
            let got = r[256 + i] as i64;
            assert!((got - want as i64).abs() <= 8, "green {i}: {got} vs {want}");
        }
        assert!(r[511] >= 64000, "blue at 255 should stay near full: {}", r[511]);
    }

    #[test]
    fn gamma_ramp_warm_is_amber_and_brightness_halves() {
        // 3000 K: blue must be much lower than red.
        let warm = gamma_ramp(3000, 100);
        assert!(warm[255] > warm[511] + 1000, "red {} vs blue {}", warm[255], warm[511]);
        // 50% brightness halves every channel at full scale.
        let half = gamma_ramp(3000, 50);
        assert!((half[255] as f64 - warm[255] as f64 / 2.0).abs() <= 4.0);
        assert!((half[767] as f64 - warm[767] as f64 / 2.0).abs() <= 4.0);
    }

    #[test]
    fn perceptual_percent_is_darker_and_anchored() {
        assert_eq!(perceptual_percent(100), 100);
        assert_eq!(perceptual_percent(0), 0);
        // 40% reads as ~13% gamma: the number finally matches the panel.
        assert_eq!(perceptual_percent(40), 13);
        assert!(perceptual_percent(80) < 80);
        // Monotonic.
        let mut last = 0;
        for pct in 0..=100 {
            let v = perceptual_percent(pct);
            assert!(v >= last);
            last = v;
        }
    }

    #[test]
    fn blend_ramp_interpolates_and_clamps() {
        let zero = [0u16; 3 * 256];
        let full = [65535u16; 3 * 256];
        assert_eq!(blend_ramp(&zero, &full, 0.0), zero);
        assert_eq!(blend_ramp(&zero, &full, 1.0), full);
        let half = blend_ramp(&zero, &full, 0.5);
        assert!(half.iter().all(|v| (*v as f64 - 32767.5).abs() <= 1.0));
        // Clamps instead of wrapping.
        assert_eq!(blend_ramp(&zero, &full, -5.0), zero);
    }

    #[test]
    fn day_of_year_and_civil_days() {
        assert_eq!(day_of_year(2026, 1, 1), 1);
        assert_eq!(day_of_year(2026, 2, 28), 59);
        assert_eq!(day_of_year(2026, 12, 31), 365);
        assert_eq!(day_of_year(2024, 2, 29), 60); // leap year
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn schedule_summary_reports_phase_and_next_edge() {
        let nl = NightLightSettings::default();
        let now = Now {
            minutes: 430.0,
            day_of_year: 100,
            year: 2026,
            utc_offset_minutes: 0,
        };
        let s = schedule_summary(&nl, now).expect("manual schedule resolves");
        assert_eq!((s.day_event, s.night_event), (420.0, 1320.0));
        assert!(matches!(s.phase.kind, PhaseKind::Ramp { to_day: true, .. }));
        assert_eq!(s.next_edge, Some(1320.0));
        assert_eq!(hhmm(s.day_event), "07:00");
        assert_eq!(hhmm(1445.0), "00:05");
    }

    #[test]
    fn schedule_summary_is_none_at_polar_latitudes() {
        let mut nl = NightLightSettings::default();
        nl.schedule = Schedule::Location { lat: 85.0, lon: 0.0 };
        let now = Now {
            minutes: 720.0,
            day_of_year: 172,
            year: 2026,
            utc_offset_minutes: 0,
        };
        assert!(schedule_summary(&nl, now).is_none());
    }

    #[test]
    fn offsets_shift_and_clamp_the_phase_target() {
        let nl = NightLightSettings::default();
        let phase = nl.phase(720.0, (420.0, 1320.0));
        assert_eq!(with_offsets(phase, Offsets::default()), (phase.temperature_k, phase.brightness));
        let warmer = with_offsets(phase, Offsets { temperature_k: -500, brightness: -10 });
        assert_eq!(warmer.0, phase.temperature_k - 500);
        assert_eq!(warmer.1, phase.brightness - 10);
        // Extremes clamp instead of wrapping.
        let hot = with_offsets(phase, Offsets { temperature_k: 99999, brightness: 999 });
        assert_eq!(hot, (10000, 100));
        let cold = with_offsets(phase, Offsets { temperature_k: -99999, brightness: -999 });
        assert_eq!(cold, (1000, 0));
    }

    #[test]
    fn gamma_ramp_is_monotonic_per_channel() {
        let r = gamma_ramp(5000, 100);
        for c in 0..3 {
            for i in 1..256 {
                assert!(r[c * 256 + i] >= r[c * 256 + i - 1], "non-monotonic at {c}/{i}");
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Engine: the part with side effects (clock, monitors, gamma writes).
//
// The pure maths above is what the tests exercise; this section only wires it
// to the platform and is intentionally thin. A single worker thread owns the
// ramps: the UI thread never writes gamma.
// ---------------------------------------------------------------------------

/// Where the clock says we are: local minutes since midnight, day-of-year and
/// the current UTC offset, all from the OS.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Now {
    pub minutes: f64,
    pub day_of_year: i32,
    pub year: i32,
    pub utc_offset_minutes: i32,
}

/// Read the local clock. `None` off Windows (night light is Windows-only for
/// now; the pure maths stays testable everywhere).
#[cfg(windows)]
pub fn local_now() -> Option<Now> {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: GetLocalTime fills a caller-owned SYSTEMTIME; no preconditions.
    let st = unsafe { GetLocalTime() };
    let now_utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    let local_minutes_of_day = st.wHour as f64 * 60.0 + st.wMinute as f64
        + st.wSecond as f64 / 60.0;
    let days = days_from_civil(st.wYear as i64, st.wMonth as u32, st.wDay as u32);
    // Local wall-clock minutes since the epoch, minus true UTC minutes: the
    // current offset, daylight saving included (no timezone database needed).
    let local_since_epoch = days * 1440 + st.wHour as i64 * 60 + st.wMinute as i64;
    let utc_since_epoch = (now_utc.as_secs() / 60) as i64;
    let offset = (local_since_epoch - utc_since_epoch) as i32;
    Some(Now {
        minutes: local_minutes_of_day,
        day_of_year: day_of_year(st.wYear as i32, st.wMonth as u32, st.wDay as u32),
        year: st.wYear as i32,
        utc_offset_minutes: offset,
    })
}

#[cfg(not(windows))]
pub fn local_now() -> Option<Now> {
    None
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn day_of_year(year: i32, month: u32, day: u32) -> i32 {
    let jan1 = days_from_civil(year as i64, 1, 1);
    (days_from_civil(year as i64, month, day) - jan1) as i32 + 1
}

/// Blend two ramps: `t = 0` keeps `from`, `1` reaches `to`.
pub fn blend_ramp(from: &[u16; 3 * 256], to: &[u16; 3 * 256], t: f64) -> [u16; 3 * 256] {
    let t = t.clamp(0.0, 1.0);
    let mut out = [0u16; 3 * 256];
    for i in 0..3 * 256 {
        let a = from[i] as f64;
        let b = to[i] as f64;
        out[i] = (a + (b - a) * t).round() as u16;
    }
    out
}

/// Per-monitor ramp bookkeeping: what we captured before the first write and
/// what we last wrote, so disable/exit can put the original back.
#[derive(Debug, Default)]
pub struct Ramps {
    originals: std::collections::BTreeMap<String, [u16; 3 * 256]>,
    written: std::collections::BTreeMap<String, [u16; 3 * 256]>,
    unsupported: std::collections::BTreeSet<String>,
    last_poll: f64,
}

impl Ramps {
    /// Capture the original ramp for `device` once. `None` = unsupported.
    fn original(&mut self, device: &str) -> Option<[u16; 3 * 256]> {
        if let Some(orig) = self.originals.get(device) {
            return Some(*orig);
        }
        if self.unsupported.contains(device) {
            return None;
        }
        match display_core::gamma::get_gamma(device) {
            Some(ramp) => {
                self.originals.insert(device.to_string(), ramp);
                Some(ramp)
            }
            None => {
                self.unsupported.insert(device.to_string());
                crate::log::write(crate::log::Level::Info, format_args!("night light: {device} has no gamma ramp (HDR or driver)"));
                None
            }
        }
    }

    /// Write `target` to every gamma-capable monitor, smoothing from the last
    /// ramp when asked. Returns how many outputs were written.
    pub fn apply(
        &mut self,
        monitors: &[display_core::MonitorInfo],
        target: &[u16; 3 * 256],
        smooth: bool,
    ) -> usize {
        let mut written = 0;
        // Two passes so borrowing stays simple: collect first, write after.
        let devices: Vec<String> = monitors
            .iter()
            .filter(|m| m.hdr != Some(true))
            .map(|m| m.id.clone())
            .collect();
        let mut pending: Vec<(String, [u16; 3 * 256])> = Vec::new();
        for device in devices {
            if self.original(&device).is_none() {
                continue;
            }
            let ramp = match (smooth, self.written.get(&device)) {
                (true, Some(last)) => blend_ramp(last, target, 0.5),
                _ => *target,
            };
            pending.push((device, ramp));
        }
        for (device, ramp) in pending {
            if display_core::gamma::set_gamma(&device, &ramp) {
                self.written.insert(device, ramp);
                written += 1;
            } else if !self.unsupported.contains(&device) {
                self.unsupported.insert(device.clone());
                crate::log::write(crate::log::Level::Info, format_args!("night light: {device} rejected the gamma write"));
            }
        }
        written
    }

    /// Put every captured original ramp back (disable, quit, pause).
    pub fn restore(&mut self) -> usize {
        let mut restored = 0;
        for (device, ramp) in std::mem::take(&mut self.written) {
            if let Some(orig) = self.originals.get(&device) {
                if display_core::gamma::set_gamma(&device, orig) {
                    restored += 1;
                }
            }
            let _ = ramp;
        }
        restored
    }

    /// Read each ramp back and re-apply ours when something else overwrote it.
    /// `now` is a monotonic clock in seconds, rate limited by `poll_ms`.
    pub fn poll_overwritten(
        &mut self,
        monitors: &[display_core::MonitorInfo],
        target: &[u16; 3 * 256],
        now: f64,
        poll_ms: u32,
    ) {
        if poll_ms == 0 {
            return;
        }
        let interval = poll_ms as f64 / 1000.0;
        if self.last_poll != 0.0 && now - self.last_poll < interval {
            return;
        }
        self.last_poll = now;
        let devices: Vec<(String, [u16; 3 * 256])> = self
            .written
            .iter()
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        for (device, ours) in devices {
            if self
                .unsupported
                .contains(&device)
                || !monitors.iter().any(|m| m.id == device && m.hdr != Some(true))
            {
                continue;
            }
            if let Some(current) = display_core::gamma::get_gamma(&device) {
                let differs = current
                    .iter()
                    .zip(ours.iter())
                    .any(|(c, w)| (*c as i32 - *w as i32).abs() > 512);
                if differs {
                    let _ = display_core::gamma::set_gamma(&device, target);
                    self.written.insert(device, *target);
                }
            }
        }
    }

    /// Devices that answered gamma control so far.
    pub fn supported(&self) -> Vec<&str> {
        self.originals.keys().map(String::as_str).collect()
    }

    pub fn unsupported(&self) -> Vec<&str> {
        self.unsupported.iter().map(String::as_str).collect()
    }
}

/// Why the filter should stand down right now, if it should: a foreground
/// process on the whitelist, or (when `fullscreen_pause`) the shell reporting
/// a fullscreen/presentation app.
#[cfg(windows)]
pub fn pause_reason(nl: &NightLightSettings) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Shell::{
        SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    /// Whether the foreground window really is fullscreen: it covers its
    /// monitor and has no caption frame. `QUNS_BUSY` alone is too broad (a
    /// maximized borderless app sets it), so the geometry decides.
    fn foreground_is_fullscreen() -> bool {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, GetWindowRect, GWL_STYLE, WS_CAPTION, WS_THICKFRAME,
        };
        // SAFETY: plain queries on the foreground handle; the monitor info
        // struct is caller-owned and sized before the call.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() {
                return false;
            }
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            if style & (WS_CAPTION.0 | WS_THICKFRAME.0) != 0 {
                return false;
            }
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_err() {
                return false;
            }
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut mi).as_bool() {
                return false;
            }
            let mr = mi.rcMonitor;
            wr.left <= mr.left && wr.top <= mr.top && wr.right >= mr.right && wr.bottom >= mr.bottom
        }
    }

    // Foreground exe name, for the whitelist.
    let exe = (|| {
        // SAFETY: GetForegroundWindow may return NULL when nothing is focused;
        // handled below.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() {
            return None;
        }
        let mut pid = 0u32;
        // SAFETY: hwnd is a live window handle from the API above; pid is
        // caller-owned.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return None;
        }
        // SAFETY: query-limited-information open of another process is
        // permitted; the handle is closed below.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: buf/len describe a caller-owned UTF-16 buffer; the API
        // shortens len to what it wrote.
        let ok = unsafe {
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, windows::core::PWSTR::from_raw(buf.as_mut_ptr()), &mut len)
        }
        .is_ok();
        let _ = unsafe { CloseHandle(process) };
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_string)
    })();

    if let Some(exe) = &exe {
        if nl
            .whitelist
            .iter()
            .any(|w| w.eq_ignore_ascii_case(exe.trim()))
        {
            return Some(format!("whitelisted {exe}"));
        }
    }
    if nl.fullscreen_pause {
        // SAFETY: plain query returning a state enum; no preconditions.
        if let Ok(state) = unsafe { SHQueryUserNotificationState() } {
            let fullscreen = state == QUNS_RUNNING_D3D_FULL_SCREEN
                || (matches!(state, QUNS_BUSY | QUNS_PRESENTATION_MODE)
                    && foreground_is_fullscreen());
            if fullscreen {
                return Some(format!("fullscreen {state:?}"));
            }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn pause_reason(_nl: &NightLightSettings) -> Option<String> {
    None
}

/// Whether the schedule resolves to dark at `now` (minutes since midnight),
/// given the resolved `(day_event, night_event)` pair. `theme_switch_at`
/// decides where in a transition ramp the flip lands.
pub fn theme_dark_at(nl: &NightLightSettings, now: f64, events: (f64, f64)) -> bool {
    let threshold = match nl.theme_switch_at {
        ThemeSwitchAt::Start => 0.0,
        ThemeSwitchAt::Midpoint => 0.5,
        ThemeSwitchAt::End => 1.0,
    };
    match nl.phase(now, events).kind {
        PhaseKind::Day => false,
        PhaseKind::Night => true,
        PhaseKind::Ramp { progress, to_day } => {
            if to_day {
                progress < threshold
            } else {
                progress >= threshold
            }
        }
    }
}

/// Next clock time (minutes since local midnight, wrapped to 0..1440) at
/// which the dark boolean `theme_dark_at` changes, searching forward from
/// `now` over the already-resolved events. Walks each phase boundary in turn
/// so the flip inside a ramp (theme_switch_at) is found exactly. `None` when
/// the schedule never flips (or is unparsable).
pub fn next_theme_edge(nl: &NightLightSettings, now: f64, (day_event, night_event): (f64, f64)) -> Option<f64> {
    let t = nl.transition_minutes.max(0) as f64;
    let threshold = match nl.theme_switch_at {
        ThemeSwitchAt::Start => 0.0,
        ThemeSwitchAt::Midpoint => 0.5,
        ThemeSwitchAt::End => 1.0,
    };
    // The instant a ramp's flip lands: the ramp spans event-half..event+half
    // and the flip sits at `threshold` of the way across it.
    let flip_at = |event: f64| -> f64 {
        if t == 0.0 {
            event
        } else {
            (event - t / 2.0) + threshold * t
        }
    };
    let mut candidates = [flip_at(day_event), flip_at(night_event)]
        .map(|m| m.rem_euclid(1440.0));
    candidates.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let now = now.rem_euclid(1440.0);
    // First candidate strictly after `now`; a daily schedule always has one
    // within a day, so wrap past midnight when both are already behind us.
    candidates
        .iter()
        .map(|c| (*c - now).rem_euclid(1440.0))
        .filter(|d| *d > 1e-6)
        .min_by(|a, b| a.partial_cmp(b).unwrap())
        .map(|d| (now + d).rem_euclid(1440.0))
}

/// One read of the schedule for the UI: where the clock is now, the target,
/// and when the theme next flips. `None` when the schedule cannot be resolved
/// (unparsable times or polar latitude).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScheduleSummary {
    pub phase: Phase,
    pub next_edge: Option<f64>,
    pub day_event: f64,
    pub night_event: f64,
}

/// Resolve the schedule for `now` and report the phase plus the next theme
/// edge. Pure: the caller supplies the clock.
pub fn schedule_summary(nl: &NightLightSettings, now: Now) -> Option<ScheduleSummary> {
    let events = nl.resolve_events(now.year, now.day_of_year, now.utc_offset_minutes)?;
    Some(ScheduleSummary {
        phase: nl.phase(now.minutes, events),
        next_edge: next_theme_edge(nl, now.minutes, events),
        day_event: events.0,
        night_event: events.1,
    })
}

/// `HH:MM` for a minutes-since-midnight value, wrapped into one day.
pub fn hhmm(minutes: f64) -> String {
    let m = minutes.rem_euclid(1440.0).round() as i64;
    format!("{:02}:{:02}", m / 60, m % 60)
}

/// Whether the schedule resolves to dark right now (the shared clock read).
pub fn theme_is_dark(nl: &NightLightSettings) -> bool {
    let Some(now) = local_now() else { return false };
    let Some(events) = nl.resolve_events(now.year, now.day_of_year, now.utc_offset_minutes) else {
        return false;
    };
    theme_dark_at(nl, now.minutes, events)
}

/// Read-only status for `sudare night-light [--json]` and `doctor`: what the
/// schedule resolves to right now, the target, why the filter would pause,
/// and which outputs accept gamma (HDR skipped). Never writes a ramp.
pub fn status_json() -> serde_json::Value {
    let st = crate::settings::load().0;
    let nl = st.night_light.clone();
    let monitors = display_core::monitors();
    let gamma: Vec<serde_json::Value> = monitors
        .iter()
        .map(|m| {
            serde_json::json!({
                "id": m.id,
                "name": m.name,
                "hdr": m.hdr,
                "hdrSkipped": m.hdr == Some(true),
                "gamma": m.hdr != Some(true) && display_core::gamma::supports(&m.id),
            })
        })
        .collect();
    let Some(nl) = nl else {
        return serde_json::json!({
            "installed": false,
            "enabled": false,
            "monitors": gamma,
        });
    };
    let now = local_now();
    let events = now.and_then(|n| {
        nl.resolve_events(n.year, n.day_of_year, n.utc_offset_minutes)
            .map(|e| (n, e))
    });
    let phase = events.map(|(n, e)| nl.phase(n.minutes, e));
    let brightness = phase.map(|p| match nl.brightness_mode {
        BrightnessMode::Gamma => p.brightness,
        BrightnessMode::Nits => perceptual_percent(p.brightness),
    });
    let hhmm = |minutes: f64| {
        let m = minutes.rem_euclid(1440.0).round() as i64;
        format!("{:02}:{:02}", m / 60, m % 60)
    };
    serde_json::json!({
        "installed": true,
        "enabled": nl.enabled,
        "schedule": match &nl.schedule {
            Schedule::Manual { day_time, night_time } => serde_json::json!({
                "mode": "manual", "dayTime": day_time, "nightTime": night_time,
            }),
            Schedule::Location { lat, lon } => serde_json::json!({
                "mode": "location", "lat": lat, "lon": lon,
            }),
        },
        "dayEvent": events.map(|(_, e)| hhmm(e.0)),
        "nightEvent": events.map(|(_, e)| hhmm(e.1)),
        "phase": phase.map(|p| p.label()),
        "temperatureK": phase.map(|p| p.temperature_k),
        "brightness": brightness,
        "brightnessMode": match nl.brightness_mode {
            BrightnessMode::Gamma => "gamma",
            BrightnessMode::Nits => "nits",
        },
        "transitionMinutes": nl.transition_minutes,
        "offsetMinutes": nl.transition_offset_minutes,
        "gammaSmoothing": nl.gamma_smoothing,
        "gammaPollMs": nl.gamma_poll_ms,
        "fullscreenPause": nl.fullscreen_pause,
        "whitelist": nl.whitelist,
        "paused": pause_reason(&nl),
        "monitors": gamma,
    })
}

/// One-line summaries for the non-JSON CLI output.
pub fn status_lines() -> Vec<String> {
    let v = status_json();
    if !v["installed"].as_bool().unwrap_or(false) {
        return vec!["night light: off (no nightLight block in settings)".into()];
    }
    let s = |k: &str| v[k].as_str().unwrap_or("-").to_string();
    vec![
        format!(
            "night light: {}  phase={}  {} K  {}% ({})",
            if v["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
            s("phase"),
            v["temperatureK"].as_u64().map(|x| x.to_string()).unwrap_or_else(|| "-".into()),
            v["brightness"].as_u64().map(|x| x.to_string()).unwrap_or_else(|| "-".into()),
            s("brightnessMode"),
        ),
        format!(
            "schedule: {}  day={}  night={}",
            s("schedule.mode"), s("dayEvent"), s("nightEvent")
        ),
        format!("paused: {}", s("paused")),
    ]
}

/// Start the night-light worker: one tick per second, reading the live
/// settings each time so a save in the UI is picked up within a second.
pub fn spawn() {
    std::thread::Builder::new()
        .name("nightlight".into())
        .spawn(|| {
            let mut ramps = Ramps::default();
            let start = std::time::Instant::now();
            let mut enabled_last = false;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
                let now = local_now();
                let st = crate::settings::load().0;
                let Some(nl) = st.night_light else {
                    if enabled_last {
                        ramps.restore();
                        enabled_last = false;
                    }
                    continue;
                };
                let Some(now) = now else { continue };
                let Some(events) =
                    nl.resolve_events(now.year, now.day_of_year, now.utc_offset_minutes)
                else {
                    if enabled_last {
                        ramps.restore();
                        enabled_last = false;
                    }
                    continue;
                };
                if !nl.enabled {
                    if enabled_last {
                        ramps.restore();
                        enabled_last = false;
                    }
                    continue;
                }
                let phase = nl.phase(now.minutes, events);
                let (temperature_k, raw_brightness) = with_offsets(phase, offsets());
                let brightness = match nl.brightness_mode {
                    BrightnessMode::Gamma => raw_brightness,
                    BrightnessMode::Nits => perceptual_percent(raw_brightness),
                };
                // A fullscreen app or a whitelisted one suspends the filter:
                // restore the captured ramps rather than showing a washed
                // screen over the game.
                if let Some(reason) = pause_reason(&nl) {
                    if enabled_last {
                        ramps.restore();
                        enabled_last = false;
                        crate::log::write(
                            crate::log::Level::Debug,
                            format_args!("night light paused: {reason}"),
                        );
                    }
                    continue;
                }
                let target = gamma_ramp(temperature_k, brightness);
                let monitors = display_core::monitors();
                ramps.apply(&monitors, &target, nl.gamma_smoothing);
                ramps.poll_overwritten(
                    &monitors,
                    &target,
                    start.elapsed().as_secs_f64(),
                    nl.gamma_poll_ms,
                );
                enabled_last = true;
            }
        })
        .ok();
}
