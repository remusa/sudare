//! Per-app display assignment: the pure half of
//! `docs/plans/app-display-assignment.md`.
//!
//! Windows has no native "this app belongs on that monitor" API, so Sudare
//! watches top-level windows and moves the ones that match a rule. Everything
//! here is platform-neutral and unit-tested; the Win32 half (resolving a
//! window's monitor to a stable id, reading the work area, moving the window)
//! lives behind `#[cfg(windows)]` in the same module and is a no-op elsewhere.

/// Where a matched window should end up on its assigned display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Placement {
    /// Move to the display, keeping the window's size (clamped so the
    /// titlebar stays reachable).
    #[default]
    Keep,
    /// Cover the display's work area exactly.
    Fill,
    /// Move to the display, then maximize there.
    Maximize,
}

impl Placement {
    pub fn label(self) -> &'static str {
        match self {
            Placement::Keep => "keep",
            Placement::Fill => "fill",
            Placement::Maximize => "maximize",
        }
    }

    /// Parse the settings/CLI spelling; `None` for anything unknown so the
    /// caller can report it instead of silently picking a default.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "keep" | "position" | "move" => Some(Placement::Keep),
            "fill" | "fullscreen" | "resize" => Some(Placement::Fill),
            "maximize" | "max" | "maximised" | "maximized" => Some(Placement::Maximize),
            _ => None,
        }
    }
}

/// One "this app belongs on that display" rule. `monitor` is the monitor's
/// stable id (EDID device path), never an index or a GDI name: a profile swap
/// changes which display is primary, and a replug can rename `\\.\DISPLAY1`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AssignRule {
    /// Process image name, e.g. `chrome.exe` (case-insensitive).
    pub exe: String,
    /// Optional finer match: lowercase substring of the window title
    /// (`""` = any title of that exe).
    pub title_contains: String,
    /// Target monitor stable id.
    pub monitor: String,
    /// Display label, kept so the UI can name a detached monitor.
    pub monitor_name: String,
    pub placement: Placement,
    /// When the monitor is detached: leave the window where Windows put it.
    pub ignore: bool,
}

impl AssignRule {
    /// A rule for `exe` on `monitor`, matching any title.
    pub fn new(exe: &str, monitor: &str, monitor_name: &str) -> Self {
        AssignRule {
            exe: exe.trim().to_string(),
            title_contains: String::new(),
            monitor: monitor.to_string(),
            monitor_name: monitor_name.to_string(),
            placement: Placement::Keep,
            ignore: true,
        }
    }
}

/// Does `rule` describe this window? Exe names compare case-insensitively
/// (Windows paths are), the title hint is a case-insensitive substring.
pub fn rule_matches(rule: &AssignRule, exe: &str, title: &str) -> bool {
    let want = rule.exe.trim();
    if want.is_empty() || !want.eq_ignore_ascii_case(exe.trim()) {
        return false;
    }
    if rule.title_contains.trim().is_empty() {
        return true;
    }
    title
        .to_lowercase()
        .contains(&rule.title_contains.trim().to_lowercase())
}

/// First matching rule wins (the list order is the priority, same as
/// borderless rules).
pub fn active_rule<'a>(rules: &'a [AssignRule], exe: &str, title: &str) -> Option<&'a AssignRule> {
    rules.iter().find(|r| rule_matches(r, exe, title))
}

/// Target outer rectangle for a window being placed.
///
/// `work` is the monitor's work area and `window` the window's current outer
/// rect, both `(x, y, width, height)` in physical pixels. `Fill` and
/// `Maximize` return the work area; `Keep` keeps the size and slides the rect
/// inside the work area so a titlebar is never left off-screen. `None` when
/// the sizes are degenerate.
pub fn target_rect(
    work: (i32, i32, i32, i32),
    window: (i32, i32, i32, i32),
    placement: Placement,
) -> Option<(i32, i32, i32, i32)> {
    let (wx, wy, ww, wh) = work;
    if ww <= 0 || wh <= 0 {
        return None;
    }
    match placement {
        Placement::Fill | Placement::Maximize => Some(work),
        Placement::Keep => {
            let (x, y, width, height) = window;
            if width <= 0 || height <= 0 {
                return None;
            }
            let width = width.min(ww);
            let height = height.min(wh);
            // Keep the position where the app put it, slid inside the target
            // work area so the titlebar stays reachable.
            let x = x.clamp(wx, wx + ww - width);
            let y = y.clamp(wy, wy + wh - height);
            Some((x, y, width, height))
        }
    }
}

#[cfg(windows)]
mod win {
    //! Phase 2 of the plan: resolve a window's monitor stable id, its work
    //! area and move the window. Kept in one place so the watcher in
    //! `src/main.rs` only ever calls these three.
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITORINFOEXW,
        MONITOR_DEFAULTTONEAREST,
    };

    use crate::window_style::window_rect;

    /// Work area of the monitor under `hwnd`, `(x, y, width, height)`.
    pub fn work_rect_under(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        unsafe {
            let mon = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(mon, &mut info).as_bool() {
                return None;
            }
            let r = info.rcWork;
            Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
        }
    }

    /// GDI device name of the monitor under `hwnd` (`\\.\DISPLAY1`), the
    /// bridge the existing monitor identity mapping already understands.
    pub fn gdi_name_under(hwnd: isize) -> Option<String> {
        unsafe {
            let mon = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
            // The device name lives on the EX struct; the plain one only
            // carries the rects.
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if !GetMonitorInfoW(mon, &mut info.monitorInfo as *mut _ as *mut MONITORINFO).as_bool() {
                return None;
            }
            let name = String::from_utf16_lossy(&info.szDevice);
            Some(name.trim_end_matches('\0').to_string())
        }
    }

    /// Image name of the process owning `hwnd` (e.g. `playnite.desktopapp.exe`),
    /// or `None` for an elevated window we cannot query.
    pub fn process_name(hwnd: isize) -> Option<String> {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
        if pid == 0 {
            return None;
        }
        let process =
            unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR::from_raw(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok();
        let _ = unsafe { CloseHandle(process) };
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().map(str::to_string)
    }

    /// Work area of a specific monitor by its GDI device name (`\\.\DISPLAY2`),
    /// so the watcher can place onto a monitor the window is not currently on.
    pub fn work_rect_of_device(device: &str) -> Option<(i32, i32, i32, i32)> {
        use windows::Win32::Foundation::{LPARAM, RECT};
        use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
        use windows::core::BOOL;
        struct Search<'a> {
            device: &'a str,
            found: Option<(i32, i32, i32, i32)>,
        }
        unsafe extern "system" fn cb(
            mon: HMONITOR,
            _hdc: HDC,
            _clip: *mut RECT,
            lparam: LPARAM,
        ) -> windows::core::BOOL {
            let search = &mut *(lparam.0 as *mut Search);
            let mut info = MONITORINFOEXW::default();
            info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(mon, &mut info.monitorInfo as *mut _ as *mut MONITORINFO).as_bool() {
                let name = String::from_utf16_lossy(&info.szDevice);
                let name = name.trim_end_matches('\0');
                if name.eq_ignore_ascii_case(search.device) {
                    let r = info.monitorInfo.rcWork;
                    search.found = Some((r.left, r.top, r.right - r.left, r.bottom - r.top));
                }
            }
            windows::core::BOOL(1)
        }
        let mut search = Search { device, found: None };
        unsafe {
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(cb),
                LPARAM(&mut search as *mut Search as isize),
            );
        }
        search.found
    }

    /// Move/resize `hwnd` to `rect` without activating it, then maximize it
    /// for `Placement::Maximize`.
    pub fn move_window(
        hwnd: isize,
        rect: (i32, i32, i32, i32),
        placement: super::Placement,
    ) -> Result<(), String> {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE,
        };
        let (x, y, w, h) = rect;
        unsafe {
            SetWindowPos(
                HWND(hwnd as *mut _),
                None,
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
            .map_err(|e| format!("move: {e}"))?;
            if placement == super::Placement::Maximize {
                ShowWindow(HWND(hwnd as *mut _), SW_MAXIMIZE);
            }
        }
        Ok(())
    }

    /// Current outer rect, re-exported so the watcher does not import
    /// `window_style` for one call.
    pub fn rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        window_rect(hwnd)
    }
}

#[cfg(windows)]
pub use win::{
    gdi_name_under, move_window, process_name, rect, work_rect_of_device, work_rect_under,
};

#[cfg(not(windows))]
pub fn work_rect_under(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(not(windows))]
pub fn gdi_name_under(_hwnd: isize) -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn rect(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(not(windows))]
pub fn move_window(
    _hwnd: isize,
    _rect: (i32, i32, i32, i32),
    _placement: Placement,
) -> Result<(), String> {
    Err("windows only".into())
}

#[cfg(not(windows))]
pub fn process_name(_hwnd: isize) -> Option<String> {
    None
}

#[cfg(not(windows))]
pub fn work_rect_of_device(_device: &str) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(exe: &str, title: &str) -> AssignRule {
        AssignRule {
            exe: exe.into(),
            title_contains: title.into(),
            monitor: r"\\?\DISPLAY#SAM7753#5&abc".into(),
            monitor_name: "Odyssey G81SF".into(),
            placement: Placement::Keep,
            ignore: true,
        }
    }

    #[test]
    fn matches_exe_case_insensitively_and_any_title() {
        let r = rule("Chrome.exe", "");
        assert!(rule_matches(&r, "chrome.exe", "anything"));
        assert!(rule_matches(&r, "CHROME.EXE", ""));
        assert!(!rule_matches(&r, "chromedriver.exe", "x"));
    }

    #[test]
    fn title_hint_narrows_and_is_a_substring() {
        let r = rule("chrome.exe", "YouTube");
        assert!(rule_matches(&r, "chrome.exe", "YouTube - Brave"));
        assert!(rule_matches(&r, "chrome.exe", "youtube music"));
        assert!(!rule_matches(&r, "chrome.exe", "New Tab"));
    }

    #[test]
    fn first_matching_rule_wins() {
        let rules = [rule("chrome.exe", "youtube"), rule("chrome.exe", "")];
        assert_eq!(
            active_rule(&rules, "chrome.exe", "YouTube").map(|r| r.title_contains.as_str()),
            Some("youtube")
        );
        assert_eq!(
            active_rule(&rules, "chrome.exe", "other").map(|r| r.title_contains.as_str()),
            Some("")
        );
        assert!(active_rule(&rules, "notepad.exe", "x").is_none());
    }

    #[test]
    fn placement_labels_round_trip() {
        for p in [Placement::Keep, Placement::Fill, Placement::Maximize] {
            assert_eq!(Placement::parse(p.label()), Some(p));
        }
        assert_eq!(Placement::parse("fullscreen"), Some(Placement::Fill));
        assert_eq!(Placement::parse("nonsense"), None);
    }

    #[test]
    fn target_rect_fills_or_clamps_inside_the_work_area() {
        let work = (0, 0, 2560, 1400);
        // Fill and maximize take the work area as-is.
        assert_eq!(target_rect(work, (100, 100, 800, 600), Placement::Fill), Some(work));
        assert_eq!(target_rect(work, (100, 100, 800, 600), Placement::Maximize), Some(work));
        // Keep preserves the size and slides the window inside the work area.
        assert_eq!(
            target_rect(work, (5000, -200, 800, 600), Placement::Keep),
            Some((1760, 0, 800, 600))
        );
        // An in-bounds window keeps its exact position.
        assert_eq!(
            target_rect(work, (300, 200, 800, 600), Placement::Keep),
            Some((300, 200, 800, 600))
        );
        // A window larger than the display shrinks to it.
        assert_eq!(
            target_rect(work, (0, 0, 4000, 3000), Placement::Keep),
            Some((0, 0, 2560, 1400))
        );
        // Degenerate sizes are refused instead of placing a zero window.
        assert_eq!(target_rect((0, 0, 0, 0), (0, 0, 10, 10), Placement::Keep), None);
        assert_eq!(target_rect(work, (0, 0, 0, 0), Placement::Keep), None);
    }
}
