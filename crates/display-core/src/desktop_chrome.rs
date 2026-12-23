//! Desktop chrome: double-click the desktop to hide/show its icons, and an
//! auto-hide taskbar that reveals on hover (`docs/plans/desktop-doubleclick-taskbar.md`).
//!
//! Windows has no documented "toggle desktop icons" API and no setting for a
//! "double-click the desktop" gesture. The shell's own context-menu command
//! (the "Show desktop icons" id) is posted to the `Progman` window, and the
//! desktop hit-test is a plain `WindowFromPoint` class check. The taskbar's
//! auto-hide is the documented AppBar state, so the reveal-on-hover animation
//! stays Windows' own.
//!
//! Everything platform-neutral (class predicates, the double-click state
//! machine, taskbar edge geometry) is here and unit-tested on any host; the
//! Win32 calls live behind `#[cfg(windows)]` with no-op stubs elsewhere.

/// Class names that belong to the desktop layer (the icon host is a
/// `SysListView32` inside `SHELLDLL_DefView` under `Progman` or a `WorkerW`).
pub fn is_desktop_class(class: &str) -> bool {
    matches!(
        class.to_ascii_lowercase().as_str(),
        // The desktop icon list is a SysListView32 inside SHELLDLL_DefView
        // under Progman/WorkerW; WindowFromPoint returns the list itself.
        "progman" | "workerw" | "shelldll_defview" | "syslistview32"
    )
}

/// Class names of the taskbar windows (primary + one per secondary monitor).
pub fn is_taskbar_class(class: &str) -> bool {
    matches!(
        class.to_ascii_lowercase().as_str(),
        "shell_traywnd" | "shell_secondarytraywnd"
    )
}

/// Double-click detector: a left-button press on the desktop only counts as a
/// double-click when the second one lands within `window_secs` and within
/// `distance_px` of the first (Windows' own `GetDoubleClickTime` /
/// `SM_CXDOUBLECLK` semantics, passed in so this file stays platform-free).
#[derive(Debug, Clone)]
pub struct ClickTracker {
    window_secs: f64,
    distance_px: i32,
    last: Option<(f64, i32, i32)>,
}

impl ClickTracker {
    pub fn new(window_secs: f64, distance_px: i32) -> Self {
        Self {
            window_secs,
            distance_px,
            last: None,
        }
    }

    /// Register a press at `(x, y)` `now_secs` seconds since any epoch.
    /// Returns `true` when this press completes a double-click (and resets,
    /// so a triple-click does not toggle twice).
    pub fn press(&mut self, now_secs: f64, x: i32, y: i32) -> bool {
        let hit = match self.last {
            Some((t0, x0, y0)) => {
                let dt = now_secs - t0;
                let dx = (x - x0).abs();
                let dy = (y - y0).abs();
                dt >= 0.0 && dt <= self.window_secs && dx <= self.distance_px && dy <= self.distance_px
            }
            None => false,
        };
        self.last = if hit { None } else { Some((now_secs, x, y)) };
        hit
    }

    /// Forget a pending first click (e.g. the pointer left the desktop).
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Which screen edge the taskbar is docked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Top,
    Right,
    Bottom,
}

/// Infer the taskbar edge from its outer rect inside the monitor rect: the
/// side with the shortest gap to the monitor edge wins (a bottom taskbar on
/// a 2560x1440 screen is 48 px tall and full width, so the vertical gap is
/// far smaller than the horizontal one). Defaults to `Bottom` when the rect
/// covers the whole monitor (auto-hidden/unknown).
pub fn taskbar_edge(
    taskbar: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
) -> Edge {
    let (tx, ty, tw, th) = taskbar;
    let (mx, my, mw, mh) = monitor;
    if tw <= 0 || th <= 0 || mw <= 0 || mh <= 0 {
        return Edge::Bottom;
    }
    // A full-monitor rect says nothing about the docked side.
    if tw >= mw && th >= mh {
        return Edge::Bottom;
    }
    let left = (tx - mx).abs();
    let right = ((mx + mw) - (tx + tw)).abs();
    let top = (ty - my).abs();
    let bottom = ((my + mh) - (ty + th)).abs();
    // A wide, short rect docks to the top or bottom; a tall, narrow one to
    // the left or right. Within that pair the edge with the smaller gap wins.
    if tw >= th {
        if top <= bottom { Edge::Top } else { Edge::Bottom }
    } else if left <= right {
        Edge::Left
    } else {
        Edge::Right
    }
}

/// Is `cursor` inside the thin reveal strip at `edge` of `monitor`? Used if
/// Windows' own auto-hide reveal is bypassed (e.g. a secondary monitor's
/// `Shell_SecondaryTrayWnd` that does not reveal on hover after an AppBar
/// state change): the watcher shows the taskbar while the pointer is here.
pub fn in_reveal_strip(
    cursor: (i32, i32),
    monitor: (i32, i32, i32, i32),
    edge: Edge,
    thickness: i32,
) -> bool {
    let (cx, cy) = cursor;
    let (mx, my, mw, mh) = monitor;
    let t = thickness.max(1);
    let inside = cx >= mx && cx < mx + mw && cy >= my && cy < my + mh;
    if !inside {
        return false;
    }
    match edge {
        Edge::Left => cx < mx + t,
        Edge::Top => cy < my + t,
        Edge::Right => cx >= mx + mw - t,
        Edge::Bottom => cy >= my + mh - t,
    }
}

/// Everything the watcher needs from the OS, captured as one call so the
/// poll tick can decide with a small, testable struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DesktopProbe {
    /// Left mouse button held right now.
    pub left_down: bool,
    /// Cursor position in physical desktop pixels.
    pub cursor: (i32, i32),
    /// True when the window under the cursor is the desktop layer (not an
    /// app window and not the taskbar).
    pub on_desktop: bool,
}

/// Decide on a poll tick: feed the tracker on a fresh left-button press over
/// the desktop. `prev_down` is the button state from the previous tick (the
/// edge detector). Returns `true` when the icons should toggle now.
pub fn tick_double_click(
    tracker: &mut ClickTracker,
    probe: &DesktopProbe,
    prev_down: &mut bool,
    now_secs: f64,
) -> bool {
    let pressed = probe.left_down && !*prev_down;
    *prev_down = probe.left_down;
    if !pressed {
        // Leaving the desktop cancels a half-finished double-click.
        if !probe.on_desktop {
            tracker.reset();
        }
        return false;
    }
    if !probe.on_desktop {
        tracker.reset();
        return false;
    }
    tracker.press(now_secs, probe.cursor.0, probe.cursor.1)
}

#[cfg(windows)]
mod win {
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetDoubleClickTime, VK_LBUTTON,
    };
    use windows::Win32::UI::Shell::{
        ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetCursorPos, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_COMMAND,
        WindowFromPoint,
    };
    use windows::core::PCWSTR;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Class name of a window, `""` when it cannot be read.
    fn class_of(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    fn find_window(class: &str) -> Option<HWND> {
        let name = wide(class);
        let h = unsafe {
            windows::Win32::UI::WindowsAndMessaging::FindWindowW(
                PCWSTR::from_raw(name.as_ptr()),
                PCWSTR::null(),
            )
        };
        h.ok().filter(|h| !h.is_invalid())
    }

    /// The `Progman` desktop host (some Explorer versions reparent it under a
    /// `WorkerW`, so fall back to the top-level `WorkerW` when needed).
    fn desktop_host() -> Option<HWND> {
        find_window("Progman").or_else(|| find_window("WorkerW"))
    }

    /// `GetDoubleClickTime()` in seconds.
    pub fn double_click_secs() -> f64 {
        unsafe {
            GetDoubleClickTime() as f64 / 1000.0
        }
    }

    /// Probe mouse + cursor + desktop hit-test for the double-click watcher.
    pub fn probe() -> super::DesktopProbe {
        let left_down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let on_desktop = {
            let hwnd = unsafe { WindowFromPoint(pt) };
            if hwnd.is_invalid() {
                false
            } else {
                // WindowFromPoint may return the icon list child; the root
                // ancestor is the desktop host, so either class matches.
                let class = class_of(hwnd);
                if super::is_desktop_class(&class) {
                    true
                } else {
                    let root =
                        unsafe { windows::Win32::UI::WindowsAndMessaging::GetAncestor(
                            hwnd,
                            windows::Win32::UI::WindowsAndMessaging::GA_ROOT,
                        ) };
                    !root.is_invalid() && super::is_desktop_class(&class_of(root))
                }
            }
        };
        super::DesktopProbe {
            left_down,
            cursor: (pt.x, pt.y),
            on_desktop,
        }
    }

    /// Find the desktop icon list (`SysListView32` inside `SHELLDLL_DefView`
    /// under `Progman` or a `WorkerW`). Windows 11 moved the icons into a
    /// `WorkerW`, so both hosts are searched.
    fn find_icon_list() -> Option<HWND> {
        use windows::Win32::UI::WindowsAndMessaging::{
            EnumWindows, FindWindowExW,
        };
        use windows::core::BOOL;
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let class = class_of(hwnd);
            if class.eq_ignore_ascii_case("progman") || class.eq_ignore_ascii_case("workerw") {
                let def_class = wide("SHELLDLL_DefView");
                if let Ok(def) = unsafe {
                    FindWindowExW(
                        Some(hwnd),
                        None,
                        PCWSTR::from_raw(def_class.as_ptr()),
                        PCWSTR::null(),
                    )
                } && !def.is_invalid()
                {
                    let lv_class = wide("SysListView32");
                    if let Ok(lv) = unsafe {
                        FindWindowExW(
                            Some(def),
                            None,
                            PCWSTR::from_raw(lv_class.as_ptr()),
                            PCWSTR::null(),
                        )
                    } && !lv.is_invalid()
                    {
                        unsafe { *(lparam.0 as *mut isize) = lv.0 as isize };
                        return BOOL(0);
                    }
                }
            }
            BOOL(1)
        }
        let mut found: isize = 0;
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut found as *mut isize as isize));
        }
        if found == 0 {
            None
        } else {
            Some(HWND(found as *mut _))
        }
    }

    /// The shell's own `fHideIcons` bit (`SHGetSetSettings`, mask
    /// `SSF_HIDEICONS`): the documented setting behind the desktop
    /// context-menu "Show desktop icons" checkbox.
    fn shell_icons_hidden() -> Option<bool> {
        use windows::Win32::UI::Shell::{SHGetSetSettings, SHELLSTATEA, SSF_HIDEICONS};
        let mut ss = SHELLSTATEA::default();
        unsafe { SHGetSetSettings(Some(&mut ss), SSF_HIDEICONS, false) };
        let bit = SSF_HIDEICONS.0 as i32;
        Some(ss._bitfield1 & bit != 0)
    }

    /// Write `fHideIcons` through the documented API and also persist the
    /// `HideIcons` registry value: measured on Windows 11 24H2,
    /// SHGetSetSettings alone did not update it.
    fn set_shell_icons_hidden(hidden: bool) -> Result<(), String> {
        use windows::Win32::System::Registry::{
            HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, RegCloseKey, RegOpenKeyExW,
            RegSetValueExW,
        };
        use windows::Win32::UI::Shell::{SHGetSetSettings, SHELLSTATEA, SSF_HIDEICONS};
        let mut ss = SHELLSTATEA::default();
        let bit = SSF_HIDEICONS.0 as i32;
        if hidden {
            ss._bitfield1 |= bit;
        } else {
            ss._bitfield1 &= !bit;
        }
        unsafe { SHGetSetSettings(Some(&mut ss), SSF_HIDEICONS, true) };

        let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced");
        let mut hkey = windows::Win32::System::Registry::HKEY::default();
        if unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR::from_raw(subkey.as_ptr()),
                None,
                KEY_SET_VALUE,
                &mut hkey,
            )
        }
        .is_ok()
        {
            let name = wide("HideIcons");
            let data = (if hidden { 1u32 } else { 0u32 }).to_le_bytes();
            let _ = unsafe {
                RegSetValueExW(
                    hkey,
                    PCWSTR::from_raw(name.as_ptr()),
                    None,
                    REG_DWORD,
                    Some(&data),
                )
            };
            unsafe { RegCloseKey(hkey) }.ok();
        }
        Ok(())
    }

    /// Set the desktop icons hidden (`true`) or shown (`false`): flip the
    /// shell's `fHideIcons` through the documented API and show/hide the icon
    /// list so the change is immediate even if the shell broadcasts
    /// asynchronously. Returns the hidden state.
    pub fn set_desktop_icons(hidden: bool) -> Result<bool, String> {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOW, ShowWindow};
        set_shell_icons_hidden(hidden)?;
        if let Some(list) = find_icon_list() {
            unsafe {
                ShowWindow(list, if hidden { SW_HIDE } else { SW_SHOW });
            }
        }
        Ok(hidden)
    }

    /// Flip the icons from their live state.
    pub fn toggle_desktop_icons() -> Result<bool, String> {
        let current = icons_hidden().unwrap_or(false);
        set_desktop_icons(!current)
    }

    /// Effective desktop-icons state: the icon list's visibility when the
    /// desktop exists, else the shell's `fHideIcons` setting.
    pub fn icons_hidden() -> Option<bool> {
        use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
        if let Some(list) = find_icon_list() {
            let visible = unsafe { IsWindowVisible(list) }.as_bool();
            return Some(!visible);
        }
        shell_icons_hidden()
    }

    fn taskbar_window() -> Option<HWND> {
        find_window("Shell_TrayWnd")
    }

    /// Turn auto-hide on or off for the primary taskbar via the documented
    /// AppBar state (the reveal-on-hover animation is Windows' own). Reads
    /// `ABM_GETSTATE` back to report what actually stuck.
    pub fn set_taskbar_autohide(on: bool) -> Result<bool, String> {
        let hwnd = taskbar_window().ok_or("taskbar window not found")?;
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        let state = if on {
            ABS_AUTOHIDE | ABS_ALWAYSONTOP
        } else {
            ABS_ALWAYSONTOP
        };
        abd.lParam = LPARAM(state as isize);
        unsafe { SHAppBarMessage(ABM_SETSTATE, &mut abd) };
        let mut q = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        let now = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut q) } as u32;
        Ok(now & ABS_AUTOHIDE != 0)
    }

    /// Whether auto-hide is currently set on the primary taskbar.
    pub fn taskbar_autohide() -> bool {
        let Some(hwnd) = taskbar_window() else {
            return false;
        };
        let mut q = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        let now = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut q) } as u32;
        now & ABS_AUTOHIDE != 0
    }

}

#[cfg(windows)]
pub use win::{
    icons_hidden, probe, set_desktop_icons, set_taskbar_autohide, taskbar_autohide,
    toggle_desktop_icons,
};

/// System double-click window in seconds (`GetDoubleClickTime`, 500 ms by
/// default). The tracker takes it as a parameter so this file stays testable.
#[cfg(windows)]
pub fn double_click_secs() -> f64 { win::double_click_secs() }

#[cfg(not(windows))]
pub fn double_click_secs() -> f64 {
    0.5
}

#[cfg(not(windows))]
pub fn probe() -> DesktopProbe {
    DesktopProbe::default()
}

#[cfg(not(windows))]
pub fn toggle_desktop_icons() -> Result<bool, String> {
    Err("desktop chrome is Windows-only".into())
}

#[cfg(not(windows))]
pub fn set_desktop_icons(_hidden: bool) -> Result<bool, String> {
    Err("desktop chrome is Windows-only".into())
}

#[cfg(not(windows))]
pub fn icons_hidden() -> Option<bool> {
    None
}

#[cfg(not(windows))]
pub fn set_taskbar_autohide(_on: bool) -> Result<bool, String> {
    Err("desktop chrome is Windows-only".into())
}

#[cfg(not(windows))]
pub fn taskbar_autohide() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_classes_are_recognised_case_insensitively() {
        assert!(is_desktop_class("Progman"));
        assert!(is_desktop_class("WorkerW"));
        assert!(is_desktop_class("SHELLDLL_DefView"));
        assert!(is_desktop_class("SysListView32"));
        assert!(is_desktop_class("progman"));
        assert!(!is_desktop_class("Chrome_WidgetWin_1"));
        assert!(!is_desktop_class("Shell_TrayWnd"));
    }

    #[test]
    fn taskbar_classes_include_secondary_monitors() {
        assert!(is_taskbar_class("Shell_TrayWnd"));
        assert!(is_taskbar_class("Shell_SecondaryTrayWnd"));
        assert!(!is_taskbar_class("Progman"));
    }

    #[test]
    fn double_click_needs_two_presses_inside_window_and_distance() {
        let mut t = ClickTracker::new(0.5, 4);
        assert!(!t.press(10.0, 100, 100));
        // Second press 0.3 s later within 4 px: double click.
        assert!(t.press(10.3, 102, 101));
        // The pair is consumed: a third press is a new first click.
        assert!(!t.press(10.4, 102, 101));
        // Too slow / too far are not a double click.
        assert!(!t.press(12.0, 10, 10));
        assert!(!t.press(12.6, 10, 10));
        let mut t2 = ClickTracker::new(0.5, 4);
        assert!(!t2.press(0.0, 0, 0));
        assert!(!t2.press(0.1, 10, 0));
    }

    #[test]
    fn edge_math_finds_the_docked_side() {
        let mon = (0, 0, 2560, 1440);
        assert_eq!(taskbar_edge((0, 1392, 2560, 48), mon), Edge::Bottom);
        assert_eq!(taskbar_edge((0, 0, 2560, 48), mon), Edge::Top);
        assert_eq!(taskbar_edge((0, 0, 48, 1440), mon), Edge::Left);
        assert_eq!(taskbar_edge((2512, 0, 48, 1440), mon), Edge::Right);
        // Full-monitor or degenerate rects fall back to bottom.
        assert_eq!(taskbar_edge((0, 0, 2560, 1440), mon), Edge::Bottom);
        assert_eq!(taskbar_edge((0, 0, 0, 0), mon), Edge::Bottom);
    }

    #[test]
    fn reveal_strip_is_only_at_the_chosen_edge() {
        let mon = (0, 0, 2560, 1440);
        assert!(in_reveal_strip((100, 1439), mon, Edge::Bottom, 4));
        assert!(!in_reveal_strip((100, 1420), mon, Edge::Bottom, 4));
        assert!(in_reveal_strip((1, 100), mon, Edge::Left, 4));
        assert!(!in_reveal_strip((1, 100), mon, Edge::Bottom, 4));
        // Outside the monitor never counts.
        assert!(!in_reveal_strip((100, 1500), mon, Edge::Bottom, 4));
    }

    #[test]
    fn tick_toggles_only_on_a_fresh_press_over_the_desktop() {
        let mut tracker = ClickTracker::new(0.5, 4);
        let mut prev = false;
        let desk = DesktopProbe { left_down: true, cursor: (10, 10), on_desktop: true };
        // Press edge counts as the first click; holding does not count again.
        assert!(!tick_double_click(&mut tracker, &desk, &mut prev, 1.0));
        assert!(!tick_double_click(&mut tracker, &desk, &mut prev, 1.05));
        // Release then press again inside the window: toggles once.
        let up = DesktopProbe { left_down: false, cursor: (10, 10), on_desktop: true };
        assert!(!tick_double_click(&mut tracker, &up, &mut prev, 1.1));
        assert!(tick_double_click(&mut tracker, &desk, &mut prev, 1.3));
        // A press over an app window cancels the pending click.
        let app = DesktopProbe { left_down: true, cursor: (10, 10), on_desktop: false };
        let mut t2 = ClickTracker::new(0.5, 4);
        let mut p2 = false;
        assert!(!tick_double_click(&mut t2, &desk, &mut p2, 2.0));
        assert!(!tick_double_click(&mut t2, &up, &mut p2, 2.05));
        // A press on an app window in between cancels the pending click.
        assert!(!tick_double_click(&mut t2, &app, &mut p2, 2.1));
        assert!(!tick_double_click(&mut t2, &up, &mut p2, 2.15));
        assert!(!tick_double_click(&mut t2, &desk, &mut p2, 2.2));
        assert!(!tick_double_click(&mut t2, &up, &mut p2, 2.25));
        // 0.6 s later is outside the 0.5 s double-click window.
        assert!(!tick_double_click(&mut t2, &desk, &mut p2, 2.8));
    }

    impl DesktopProbe {
        fn clone_with(&self, left_down: bool, on_desktop: bool) -> Self {
            DesktopProbe { left_down, on_desktop, cursor: self.cursor }
        }
    }
}
