//! Night light: schedule, phase and gamma maths (pure functions).
//!
//! Phase 1 of `docs/plans/lightbulb.md`. Nothing here touches the GPU or the
//! clock directly: the caller passes "now" as minutes since local midnight and
//! the resolved day/night events, so the whole model is unit-testable.
//! The gamma ramp is a Tanner Helland / LightBulb-style blackbody
//! approximation times a brightness multiplier.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The night-light block of settings.json (`nightLight`, absent/null = off).
/// Field names serialise camelCase (`dayTemperatureK`, `gammaPollMs`, ...).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NightLightSettings {
    /// Master switch; the tray/hotkey toggle writes this.
    pub enabled: bool,
    /// Colour temperature during the day, e.g. 6600 K (neutral).
    pub day_temperature_k: u32,
    /// Gamma brightness during the day, percent (100 = untouched).
    pub day_brightness: u32,
    /// Colour temperature at night, e.g. 3600 K.
    pub night_temperature_k: u32,
    /// Gamma brightness at night, percent.
    pub night_brightness: u32,
    /// Length of each day<->night ramp in minutes (0 = step at the event).
    pub transition_minutes: i32,
    /// Shift both solar events by this many minutes (west/east of the
    /// computed sunrise/sunset).
    pub transition_offset_minutes: i32,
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
    /// Optional global hotkeys (toggle, brightness/temperature up/down).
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
            transition_minutes: 30,
            transition_offset_minutes: 0,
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
    Manual { day_time: String, night_time: String },
    /// Sunrise/sunset from latitude/longitude (offline solar approximation).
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
    fn gamma_ramp_is_monotonic_per_channel() {
        let r = gamma_ramp(5000, 100);
        for c in 0..3 {
            for i in 1..256 {
                assert!(r[c * 256 + i] >= r[c * 256 + i - 1], "non-monotonic at {c}/{i}");
            }
        }
    }
}
