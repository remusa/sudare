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
    pub primary: bool,
    pub current: Option<Mode>,
    /// All unique modes the driver reports for this display.
    pub modes: Vec<Mode>,
}

/// The platform display backend. Object-safe; query-only in Phase 1 —
/// apply operations land with the parity screens.
pub trait DisplayBackend: Send + Sync {
    fn monitors(&self) -> Vec<MonitorInfo>;
}

/// Backend for platforms without an implementation yet (Linux/macOS phases).
pub struct StubBackend;

impl DisplayBackend for StubBackend {
    fn monitors(&self) -> Vec<MonitorInfo> {
        Vec::new()
    }
}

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

/// One-line summary of the primary display's current mode, for status text.
pub fn current_mode_summary() -> String {
    let monitors = backend().monitors();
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

    #[test]
    fn mode_display_format() {
        let m = Mode { width: 3840, height: 2160, refresh_hz: 240 };
        assert_eq!(m.to_string(), "3840x2160@240");
    }
}
