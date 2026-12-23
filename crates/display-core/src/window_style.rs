//! Window frame stripping (borderless windows), the ihateborders idea.
//!
//! The model half is pure and cross-platform: rules match a [`WindowRef`] by
//! exe name, full path or path+title. The platform half (Windows only) saves a
//! window's frame styles and rectangle, clears them, and puts them back
//! exactly.
//!
//! Written from Win32 documentation and measured behaviour; see
//! `PROVENANCE.md` at the repo root.

use std::path::{Path, PathBuf};

/// How a [`BorderRule`] compares against a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MatchKind {
    /// Executable file name, case-insensitive (`game.exe`).
    Name,
    /// Full executable path, case-insensitive.
    Path,
    /// Full path plus the window title.
    Title,
}

impl MatchKind {
    /// Short lowercase label for the UI/CLI (`name`, `path`, `title`).
    pub const fn label(self) -> &'static str {
        match self {
            MatchKind::Name => "name",
            MatchKind::Path => "path",
            MatchKind::Title => "title",
        }
    }

    /// Parse the label back, accepting the old spellings case-insensitively.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "name" | "exe" | "filename" => Some(MatchKind::Name),
            "path" => Some(MatchKind::Path),
            "title" => Some(MatchKind::Title),
            _ => None,
        }
    }
}

/// One "always borderless" rule: which window, and how to size it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BorderRule {
    /// Exe path or name, or path when `kind` is [`MatchKind::Title`].
    pub path: String,
    /// Window title, only compared for [`MatchKind::Title`].
    pub title: String,
    pub kind: MatchKind,
    /// `true`: fill the display; `false`: keep the window's own size.
    pub resize: bool,
    /// Monitor to fill, by stable id or name; `None` = the window's monitor.
    pub display: Option<String>,
}

impl BorderRule {
    /// A rule matching `window`'s exe by name, keeping its size.
    pub fn for_window(window: &WindowRef) -> Self {
        BorderRule {
            path: file_name(&window.path),
            title: window.title.clone(),
            kind: MatchKind::Name,
            // Borderless means fullscreen borderless; the rule row can turn
            // the fill back off for a window that should keep its size.
            resize: true,
            display: None,
        }
    }
}

fn file_name(path: &Path) -> String {
    // Split on both separators: Windows paths are compared on every host
    // (tests and the UI run on macOS too, where `\` is not a separator).
    path.to_string_lossy()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_string()
}

/// One top-level window the enumerator found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowRef {
    /// Native window handle (`HWND` as isize, so the type stays portable).
    pub hwnd: isize,
    pub title: String,
    pub path: PathBuf,
    /// Monitor device name (`\\.\DISPLAY1`), when known.
    pub display: String,
    /// The frame is already gone (ours or someone else's doing).
    pub borderless: bool,
}

/// Does `rule` select `window`? Case-insensitive for every kind, matching
/// how ihateborders compares (Windows paths are case-insensitive).
pub fn rule_matches(rule: &BorderRule, window: &WindowRef) -> bool {
    let path = window.path.to_string_lossy();
    match rule.kind {
        MatchKind::Name => {
            let want = rule.path.trim();
            !want.is_empty() && file_name(&window.path).eq_ignore_ascii_case(want)
        }
        MatchKind::Path => {
            let want = rule.path.trim();
            !want.is_empty() && path.eq_ignore_ascii_case(want)
        }
        MatchKind::Title => {
            let want = rule.path.trim();
            !want.is_empty()
                && path.eq_ignore_ascii_case(want)
                && window.title.trim() == rule.title.trim()
        }
    }
}

/// Index of the first rule that selects `window`; rule order is priority.
pub fn active_rule_index(rules: &[BorderRule], window: &WindowRef) -> Option<usize> {
    rules.iter().position(|r| rule_matches(r, window))
}

/// What a window looked like before we stripped it, so restore is exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Before {
    pub style: isize,
    pub ex_style: isize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Saved [`Before`] per `HWND`. Owned by the caller (the poll loop), so a
/// dropped entry means "no restore owed" and process exit clears everything.
pub type Styles = std::collections::HashMap<isize, Before>;

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use super::{Before, MatchKind, WindowRef, file_name};
    use std::path::PathBuf;
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, RECT, TRUE};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };

    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, GW_OWNER, GetAncestor,
        GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_CAPTION, WS_EX_CLIENTEDGE,
        WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE, WS_EX_TOOLWINDOW, WS_EX_WINDOWEDGE, WS_THICKFRAME,
    };
    use windows::core::{BOOL, PWSTR};

    const FRAME_STYLE: i32 = (WS_CAPTION.0 | WS_THICKFRAME.0) as i32;
    const FRAME_EX: i32 =
        (WS_EX_DLGMODALFRAME.0 | WS_EX_CLIENTEDGE.0 | WS_EX_STATICEDGE.0 | WS_EX_WINDOWEDGE.0) as i32;

    fn wide_title(hwnd: HWND) -> String {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    /// `QueryFullProcessImageNameW` on the window's process, empty if refused.
    fn window_path(hwnd: HWND) -> PathBuf {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return PathBuf::new();
        }
        let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return PathBuf::new();
        };
        let mut buf = vec![0u16; MAX_PATH as usize * 2 + 1];
        let mut len = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
                .is_ok()
        };
        let _ = unsafe { CloseHandle(process) };
        if !ok {
            return PathBuf::new();
        }
        PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]))
    }

    fn is_cloaked(hwnd: HWND) -> bool {
        let mut cloaked = 0u32;
        let ok = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast(),
                size_of::<u32>() as u32,
            )
            .is_ok()
        };
        ok && cloaked != 0
    }

    fn monitor_name(hwnd: HWND) -> String {
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFOEXW, MonitorFromWindow,
        };
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(mon, (&mut info.monitorInfo) as *mut _) }.as_bool() {
            String::from_utf16_lossy(
                &info.szDevice[..info.szDevice.iter().position(|&c| c == 0).unwrap_or(0)],
            )
        } else {
            String::new()
        }
    }

    /// Is the frame already gone? Both bits cleared counts as borderless,
    /// matching what [`strip`] removes.
    pub fn is_borderless(hwnd: HWND) -> bool {
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as i32;
        let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as i32;
        style & FRAME_STYLE == 0 && ex & FRAME_EX == 0
    }

    fn make_ref(hwnd: HWND) -> Option<WindowRef> {
        if hwnd.is_invalid() {
            return None;
        }
        let title = wide_title(hwnd);
        Some(WindowRef {
            hwnd: hwnd.0 as isize,
            title,
            path: window_path(hwnd),
            display: monitor_name(hwnd),
            borderless: is_borderless(hwnd),
        })
    }

    /// Top-level windows worth touching: visible, not cloaked, not a tool
    /// window, titled, not the desktop shell, not ours.
    pub fn enumerate_windows() -> Vec<WindowRef> {
        let mut out: Vec<WindowRef> = Vec::new();
        unsafe {
            let _ = EnumWindows(
                Some(enum_proc),
                LPARAM((&mut out as *mut Vec<WindowRef>) as isize),
            );
        }
        out
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = unsafe { &mut *(lparam.0 as *mut Vec<WindowRef>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() || is_cloaked(hwnd) {
            return TRUE;
        }
        let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return TRUE;
        }
        // Owned windows and the desktop shell are not the user's app window.
        if !unsafe { GetWindow(hwnd, GW_OWNER) }
            .unwrap_or_default()
            .is_invalid()
        {
            return TRUE;
        }
        if wide_title(hwnd).trim().is_empty() {
            return TRUE;
        }
        if let Some(w) = make_ref(hwnd) {
            out.push(w);
        }
        TRUE
    }

    /// The window the user is looking at, as a [`WindowRef`].
    pub fn active_window() -> Option<WindowRef> {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.is_invalid() {
            return None;
        }
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        make_ref(root)
    }

    fn rect_of(hwnd: HWND) -> Option<RECT> {
        let mut r = RECT::default();
        unsafe { GetWindowRect(hwnd, &mut r) }.ok()?;
        Some(r)
    }

    /// Save the frame styles + rect, then clear the caption/thick frame.
    ///
    /// `target` is the rectangle to place the window at (the display's when
    /// filling); `None` keeps its own client area, centred where it was.
    /// Returns what [`restore`] needs. Access-denied (another user's window,
    /// or an elevated app) is a plain error string, never a panic.
    pub fn strip(hwnd: isize, target: Option<(i32, i32, i32, i32)>) -> Result<Before, String> {
        let hwnd = HWND(hwnd as *mut _);
        let rect = rect_of(hwnd).ok_or("window is gone")?;
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
        let before = Before {
            style,
            ex_style,
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        };
        let new_style = style & !(FRAME_STYLE as isize);
        let new_ex = ex_style & !(FRAME_EX as isize);
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, new_style);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, new_ex);
        }
        let (x, y, w, h) = target.unwrap_or((rect.left, rect.top, before.width, before.height));
        if let Err(e) = unsafe {
            SetWindowPos(
                hwnd,
                None,
                x,
                y,
                w,
                h,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        } {
            // Put the frame back: a half-stripped window is worse than none.
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, style);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style);
            }
            return Err(format!("resize refused: {e}"));
        }
        Ok(before)
    }

    /// Put a saved frame back exactly (styles then rect).
    pub fn restore(hwnd: isize, before: Before) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut _);
        if rect_of(hwnd).is_none() {
            return Err("window is gone".into());
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, before.style);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, before.ex_style);
            SetWindowPos(
                hwnd,
                None,
                before.x,
                before.y,
                before.width,
                before.height,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|e| format!("restore refused: {e}"))
    }

    /// Bring a frame back on a window we never stripped (someone else made
    /// it borderless): add the caption/thick-frame bits rather than guessing
    /// the original styles, which are not ours to know.
    pub fn reframe(hwnd: isize) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut _);
        let rect = rect_of(hwnd).ok_or("window is gone")?;
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, style | FRAME_STYLE as isize);
            SetWindowPos(
                hwnd,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|e| format!("reframe refused: {e}"))
    }

    /// Record the current frame of an already-borderless window we did not
    /// strip, so toggling off can still bring a frame back.
    pub fn record_style(hwnd: isize) -> Option<Before> {
        let hwnd = HWND(hwnd as *mut _);
        let rect = rect_of(hwnd)?;
        Some(Before {
            style: unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) },
            ex_style: unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) },
            x: rect.left,
            y: rect.top,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        })
    }

    /// Is this window minimized? A minimized window reports a bogus rect, so
    /// callers skip it rather than place it off-screen.
    pub fn is_minimized(hwnd: isize) -> bool {
        unsafe { IsIconic(HWND(hwnd as *mut _)) }.as_bool()
    }

    /// Outer rectangle of a window, `(x, y, width, height)`.
    pub fn window_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        let r = rect_of(HWND(hwnd as *mut _))?;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
    }

    /// Move/resize a window to `(x, y, width, height)` without touching its
    /// styles, and do nothing when it already matches. Windows with custom
    /// chrome (Playnite, games) are borderless from the start, so `strip`
    /// finds nothing to remove - the fill is the part the user asked for.
    pub fn fill(hwnd: isize, (x, y, w, h): (i32, i32, i32, i32)) -> Result<(), String> {
        let hwnd = HWND(hwnd as *mut _);
        let rect = rect_of(hwnd).ok_or("window is gone")?;
        if rect.left == x
            && rect.top == y
            && rect.right - rect.left == w
            && rect.bottom - rect.top == h
        {
            return Ok(());
        }
        unsafe { SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE) }
            .map_err(|e| format!("resize: {e}"))
    }

    /// Default rule text for a match kind (the value the picker fills in).
    pub fn default_text(kind: MatchKind, window: &WindowRef) -> String {
        match kind {
            MatchKind::Name => file_name(&window.path),
            MatchKind::Path => window.path.to_string_lossy().into_owned(),
            MatchKind::Title => window.title.clone(),
        }
    }
}

#[cfg(windows)]
pub use win::{
    active_window, default_text, enumerate_windows, fill, is_borderless, is_minimized,
    record_style, reframe, restore, strip, window_rect,
};

/// No window styles to manage off Windows: the workspace still compiles and
/// the UI says so.
#[cfg(not(windows))]
pub fn enumerate_windows() -> Vec<WindowRef> {
    Vec::new()
}

#[cfg(not(windows))]
pub fn active_window() -> Option<WindowRef> {
    None
}

#[cfg(not(windows))]
pub fn strip(_hwnd: isize, _target: Option<(i32, i32, i32, i32)>) -> Result<Before, String> {
    Err("windows only".into())
}

#[cfg(not(windows))]
pub fn restore(_hwnd: isize, _before: Before) -> Result<(), String> {
    Err("windows only".into())
}

#[cfg(not(windows))]
pub fn reframe(_hwnd: isize) -> Result<(), String> {
    Err("windows only".into())
}

#[cfg(not(windows))]
pub fn record_style(_hwnd: isize) -> Option<Before> {
    None
}

#[cfg(not(windows))]
pub fn is_borderless(_hwnd: isize) -> bool {
    false
}

#[cfg(not(windows))]
pub fn window_rect(_hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(not(windows))]
pub fn fill(_hwnd: isize, _target: (i32, i32, i32, i32)) -> Result<(), String> {
    Err("windows only".into())
}

#[cfg(not(windows))]
pub fn is_minimized(_hwnd: isize) -> bool {
    false
}

#[cfg(not(windows))]
pub fn default_text(kind: MatchKind, window: &WindowRef) -> String {
    match kind {
        MatchKind::Name => file_name(&window.path),
        MatchKind::Path => window.path.to_string_lossy().into_owned(),
        MatchKind::Title => window.title.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(path: &str, title: &str) -> WindowRef {
        WindowRef {
            hwnd: 1,
            title: title.to_string(),
            path: PathBuf::from(path),
            display: r"\\.\DISPLAY1".to_string(),
            borderless: false,
        }
    }

    fn rule(path: &str, title: &str, kind: MatchKind) -> BorderRule {
        BorderRule {
            path: path.to_string(),
            title: title.to_string(),
            kind,
            resize: false,
            display: None,
        }
    }

    #[test]
    fn name_rules_compare_the_file_name_case_insensitively() {
        let w = window(r"C:\Games\Hades\Hades.exe", "Hades");
        assert!(rule_matches(&rule("hades.exe", "", MatchKind::Name), &w));
        assert!(rule_matches(&rule("HADES.EXE", "", MatchKind::Name), &w));
        // A path in a name rule is not a name.
        assert!(!rule_matches(
            &rule(r"C:\Games\Hades\Hades.exe", "", MatchKind::Name),
            &w
        ));
        // Empty rules match nothing, not everything.
        assert!(!rule_matches(&rule("", "", MatchKind::Name), &w));
    }

    #[test]
    fn path_rules_compare_the_whole_path() {
        let w = window(r"C:\Games\Hades\Hades.exe", "Hades");
        assert!(rule_matches(
            &rule(r"c:\games\hades\hades.exe", "", MatchKind::Path),
            &w
        ));
        assert!(!rule_matches(&rule("Hades.exe", "", MatchKind::Path), &w));
    }

    #[test]
    fn title_rules_need_both_path_and_title() {
        let w = window(r"C:\Games\Hades\Hades.exe", "Hades");
        let r = rule(r"C:\Games\Hades\Hades.exe", "Hades", MatchKind::Title);
        assert!(rule_matches(&r, &w));
        assert!(!rule_matches(&rule(r.path.as_str(), "Hades II", MatchKind::Title), &w));
        assert!(!rule_matches(&rule("Hades.exe", "Hades", MatchKind::Title), &w));
    }

    #[test]
    fn first_matching_rule_wins() {
        let w = window(r"C:\Games\Hades\Hades.exe", "Hades");
        let rules = [
            rule("other.exe", "", MatchKind::Name),
            rule("hades.exe", "", MatchKind::Name),
            rule("Hades.exe", "", MatchKind::Name),
        ];
        assert_eq!(active_rule_index(&rules, &w), Some(1));
        assert_eq!(active_rule_index(&rules[..1], &w), None);
    }

    #[test]
    fn match_kind_labels_round_trip() {
        for kind in [MatchKind::Name, MatchKind::Path, MatchKind::Title] {
            assert_eq!(MatchKind::parse(kind.label()), Some(kind));
        }
        assert_eq!(MatchKind::parse("EXE"), Some(MatchKind::Name));
        assert_eq!(MatchKind::parse("nope"), None);
    }
}
