//! Cross-platform display backend for Sudare.
//!
//! Trait on day one, backends in platform order: Windows first, then Linux,
//! then macOS (see homelab `docs/plans/windisplay-rewrite-plan.md`).
//!
//! Clean-room: implemented from Win32 documentation/headers and our own
//! measured findings (`hosts/apollo/findings/display-dpi-350.md` in the
//! homelab repo). No code from the Tauri fork is reproduced here; see
//! `PROVENANCE.md` at the repo root.

use std::sync::Arc;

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
    /// Friendly name from the monitor's EDID, e.g. "Odyssey G81SF".
    pub name: String,
    pub primary: bool,
    pub current: Option<Mode>,
    /// Live effective scale in percent (150 = 150%), from the OS.
    pub scale_percent: Option<u32>,
    /// HDR: `None` = not supported/unknown, `Some(enabled)` = supported.
    pub hdr: Option<bool>,
    /// All unique modes the driver reports for this display.
    pub modes: Vec<Mode>,
}

/// Windows per-monitor scale steps, in order (the list Settings cycles).
pub const SCALE_STEPS: &[u32] = &[100, 125, 150, 175, 200, 225, 250, 300, 350];

/// Index of `percent` in [`SCALE_STEPS`], if it is a standard step.
pub fn scale_index(percent: u32) -> Option<usize> {
    SCALE_STEPS.iter().position(|&p| p == percent)
}

/// The value Windows stores in `PerMonitorSettings\<monitor>\DpiValue` is a
/// step RELATIVE to the display's recommended scale (0 = recommended). This
/// is the encoding whose absolute-DPI confusion caused the 350% clamp bug
/// (homelab `hosts/apollo/findings/display-dpi-350.md`).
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

/// Resolve a persisted identity back to the currently attached monitor.
/// Re-detect cycles reorder GDI names (ghost/virtual displays come and go),
/// so `stable_id` is the only safe join key.
pub fn resolve_monitor<'a>(monitors: &'a [MonitorInfo], stable_id: &str) -> Option<&'a MonitorInfo> {
    monitors.iter().find(|m| m.stable_id == stable_id)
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

/// Canned backend for development/testing without hardware (Apollo asleep,
/// monitor off, CI runners). Also the fixture the UI renders in tests.
pub struct FixtureBackend(pub Vec<MonitorInfo>);

impl DisplayBackend for FixtureBackend {
    fn monitors(&self) -> Vec<MonitorInfo> {
        self.0.clone()
    }

    /// Fixture applies always succeed; the app updates its own copy so the
    /// UI shows the effect without hardware.
    fn apply_mode(&self, _monitor_id: &str, _mode: Mode) -> Result<(), String> {
        Ok(())
    }

    fn set_hdr(&self, _monitor_id: &str, _enable: bool) -> Result<(), String> {
        Ok(())
    }
}

/// Apollo-shaped fixture: primary 4K240 + secondary 1080p60 (iGPU).
pub fn apollo_fixture() -> FixtureBackend {
    let m = |id: &str, primary: bool, cur: Mode, modes: Vec<Mode>| MonitorInfo {
        id: id.to_string(),
        stable_id: format!("{id}#stable"),
        name: if primary { "Odyssey G81SF" } else { "Second screen" }.to_string(),
        primary,
        current: Some(cur),
        scale_percent: Some(if primary { 150 } else { 100 }),
        hdr: if primary { Some(true) } else { None },
        modes: dedupe_sort_modes(modes),
    };
    FixtureBackend(vec![
        m(
            r"\\.\DISPLAY1",
            true,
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

/// Apollo-shaped fixture when writing tests is overkill; env-gated in the app.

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

/// All monitors from the canned Apollo fixture (SUDARE_FIXTURE=1).
pub fn fixture_monitors() -> Vec<MonitorInfo> {
    apollo_fixture().monitors()
}

/// Apply a mode on the real backend (resolution + refresh).
pub fn apply_mode(monitor_id: &str, mode: Mode) -> Result<(), String> {
    backend().apply_mode(monitor_id, mode)
}

/// Apply a mode against the fixture backend (always Ok; no hardware).
pub fn fixture_apply_mode(monitor_id: &str, mode: Mode) -> Result<(), String> {
    apollo_fixture().apply_mode(monitor_id, mode)
}

/// Toggle HDR on the real backend.
pub fn set_hdr(monitor_id: &str, enable: bool) -> Result<(), String> {
    backend().set_hdr(monitor_id, enable)
}

/// Toggle HDR against the fixture backend (always Ok; no hardware).
pub fn fixture_set_hdr(monitor_id: &str, enable: bool) -> Result<(), String> {
    apollo_fixture().set_hdr(monitor_id, enable)
}

/// One-line summary of the primary display's current mode, for status text.
pub fn current_mode_summary() -> String {
    summarize(&monitors())
}

/// Summary from the canned Apollo fixture (SUDARE_FIXTURE=1 dev/test mode).
pub fn fixture_mode_summary() -> String {
    summarize(&apollo_fixture().monitors())
}

#[cfg(test)]
mod tests {
    use super::*;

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
            hdr: None,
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
    fn fixture_mirrors_apollo_topology() {
        let f = apollo_fixture();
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
        // 4K on the Odyssey recommends 150%; numbers from
        // hosts/apollo/findings/display-dpi-350.md.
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
}
