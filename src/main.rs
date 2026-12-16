//! Sudare — Rune tray app (Phase 1).
//!
//! Checklist implementation (see README scorecard):
//! - windowless tray app (`keep_running`), tray click opens/focuses via activation token
//! - parked main window; display-change reveal uses `show()` only — never `focus()`/`open()` —
//!   the foreground invariant the Tauri fork learned from Vanquish (2026-12-14)
//! - `WM_DISPLAYCHANGE` watcher thread (windows) feeding the same handler as the Simulate button
//! - legacy settings fallback read (`settings.rs`)
//! - single-instance guard, login-item autostart toggle (off UI thread)
//! - stdin commands for session-1 driving: status | displaychange | open | show | hide | focus | quit

// Platform display calls go through display-core (crates/display-core); unsafe stays there.

mod settings;

use std::io::BufRead;
use std::sync::{Arc, Mutex};

use rune::tok::{self, radius, space, type_};
use rune::{
    App, Cx, El, Key, KeyEvent, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx, col, row, text,
};

const APP_ID: &str = "dev.remusa.sudare";

/// The main window's handle, captured in `on_window`. `on_focus` is a plain
/// fn pointer, so the only way to act on the window from it is through here.
static WINDOW: Mutex<Option<rune::WindowHandle>> = Mutex::new(None);

fn window_handle() -> Option<rune::WindowHandle> {
    WINDOW.lock().ok().and_then(|g| g.clone())
}

/// Pin = always-on-top floating window; unpinned = parked tray popup that
/// dismisses on focus loss.
fn set_pinned(pinned: bool) {
    match window_handle() {
        Some(w) => w.set_always_on_top(pinned),
        // Before the native window exists (windowless start) there is
        // nothing to pin yet; on_window re-applies the persisted value.
        None => eprintln!("sudare: pin {pinned} has no window handle yet"),
    }
}

struct State {
    mode: String,
    changes: u64,
    revealed: u64,
    show_on_change: bool,
    shortcut: String,
    source: &'static str,
    login_on: bool,
    pinned: bool,
    /// Popup dismiss only fires after the window has actually had focus once.
    had_focus: bool,
    monitors: Vec<display_core::MonitorInfo>,
    selected: usize,
    mode_idx: usize,
    apply_msg: String,
}

/// Dev/test fixture mode: canned Apollo topology instead of hardware, so
/// the UI can be exercised with Apollo asleep or the monitor off.
fn fixture_enabled() -> bool {
    std::env::var_os("SUDARE_FIXTURE").is_some()
}

fn mode_summary() -> String {
    if fixture_enabled() {
        display_core::fixture_mode_summary()
    } else {
        display_core::current_mode_summary()
    }
}

fn monitors() -> Vec<display_core::MonitorInfo> {
    if fixture_enabled() {
        display_core::fixture_monitors()
    } else {
        display_core::monitors()
    }
}

fn apply_mode(id: &str, mode: display_core::Mode) -> Result<(), String> {
    if fixture_enabled() {
        display_core::fixture_apply_mode(id, mode)
    } else {
        display_core::apply_mode(id, mode)
    }
}

fn set_hdr(id: &str, enable: bool) -> Result<(), String> {
    if fixture_enabled() {
        display_core::fixture_set_hdr(id, enable)
    } else {
        display_core::set_hdr(id, enable)
    }
}

/// Human label for one monitor row: identity, mode, HDR state.
fn monitor_label(m: &display_core::MonitorInfo) -> String {
    let name = if m.name.is_empty() { &m.id } else { &m.name };
    let hdr = match m.hdr {
        Some(true) => " HDR",
        Some(false) => " SDR",
        None => "",
    };
    let scale = m
        .scale_percent
        .map(|p| format!(" {p}%"))
        .unwrap_or_default();
    let cur = m
        .current
        .map(|c| c.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    format!(
        "{} {name} {cur}{scale}{hdr}",
        if m.primary { "●" } else { "○" }
    )
}

/// The mode currently highlighted in the display list UI.
fn selected_mode(s: &State) -> Option<display_core::Mode> {
    s.monitors.get(s.selected)?.modes.get(s.mode_idx).copied()
}

/// Parse `WxH@Hz` (stdin `apply` command; scripted hardware checks).
fn parse_mode(s: &str) -> Option<display_core::Mode> {
    let (res, hz) = s.split_once('@')?;
    let (w, h) = res.split_once('x')?;
    Some(display_core::Mode {
        width: w.trim().parse().ok()?,
        height: h.trim().parse().ok()?,
        refresh_hz: hz.trim().parse().ok()?,
    })
}

fn init() -> State {
    let (settings, source) = settings::load();
    let monitors = monitors();
    // Start the mode selector on the monitor's current mode when possible.
    let mode_idx = monitors
        .first()
        .and_then(|m| {
            let cur = m.current?;
            m.modes.iter().position(|x| *x == cur)
        })
        .unwrap_or(0);
    State {
        mode: mode_summary(),
        changes: 0,
        revealed: 0,
        show_on_change: settings.show_ui_on_monitor_change,
        shortcut: settings.keyboard_brightness_shortcut,
        source: source.label(),
        login_on: rune::login_item_status().is_enabled(),
        pinned: settings.pinned_window,
        had_focus: false,
        monitors,
        selected: 0,
        mode_idx,
        apply_msg: String::new(),
    }
}

/// Shared display-change bookkeeping. Returns true when the caller should
/// reveal the window (setting on). Reveal itself is `show()` only — the
/// spike's core invariant under test.
fn note_display_change(s: &mut State) -> bool {
    s.changes += 1;
    s.mode = mode_summary();
    if s.show_on_change {
        s.revealed += 1;
        true
    } else {
        false
    }
}

/// Parked popup dismisses when it loses focus (after having had it); a
/// pinned window stays. Hiding never activates anything.
fn on_focus(s: &mut State, focused: bool, _tx: &mut Tx) {
    if focused {
        s.had_focus = true;
    } else if s.had_focus {
        s.had_focus = false;
        if !s.pinned {
            if let Some(w) = window_handle() {
                w.hide();
            }
        }
    }
}

fn button(
    key: &'static str,
    label: &str,
    t: tok::Theme,
    f: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.to_string())
        .h(28.0)
        .px(space::S3)
        .center()
        .radius(radius::MD)
        .fill(t.card)
        .border(1.0, t.card_border)
        .on_press(f)
        .child(text(label).font(type_::LABEL).color(t.text))
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(cx.system_dark());
    col()
        .key("window")
        .fill(t.bg)
        .px(space::S6)
        .py(space::S6)
        .gap(space::S3)
        .child(
            text("Sudare")
                .key("title")
                .font(type_::TITLE)
                .color(t.text),
        )
        .child(
            text(format!("mode: {}", s.mode))
                .key("mode")
                .font(type_::BODY)
                .color(t.text_secondary),
        )
        .child(
            text(format!(
                "display changes: {} (revealed without focus: {})",
                s.changes, s.revealed
            ))
            .key("changes")
            .font(type_::BODY)
            .color(t.text_secondary),
        )
        .child(
            text(format!(
                "settings: source={} showUIOnMonitorChange={} shortcut={} autostart={} pinned={}",
                s.source, s.show_on_change, s.shortcut, s.login_on, s.pinned
            ))
            .key("settings")
            .font(type_::BODY)
            .color(t.text_secondary),
        )
        .child(
            col()
                .key("displays")
                .gap(space::S1)
                .children(s.monitors.iter().enumerate().map(|(i, m)| {
                    let label = monitor_label(m);
                    let active = i == s.selected;
                    row()
                        .key(format!("mon-{i}"))
                        .role("button")
                        .label(label.clone())
                        .h(24.0)
                        .px(space::S2)
                        .center()
                        .radius(radius::SM)
                        .fill(if active { t.indicator } else { t.card })
                        .on_press(move |s: &mut State, _tx: &mut Tx| {
                            s.selected = i;
                            s.mode_idx = 0;
                            s.apply_msg.clear();
                        })
                        .child(text(label).font(type_::LABEL).color(t.text))
                })),
        )
        .child(
            row()
                .key("apply-row")
                .gap(space::S2)
                .child(
                    text(format!(
                        "mode: {}",
                        selected_mode(s)
                            .map(|m| m.to_string())
                            .unwrap_or_else(|| "-".to_string())
                    ))
                    .key("mode-sel")
                    .font(type_::BODY)
                    .color(t.text_secondary),
                )
                .child(button("mode-prev", "◀", t, |s, _| {
                    let n = s.monitors.get(s.selected).map(|m| m.modes.len()).unwrap_or(0);
                    if n > 0 {
                        s.mode_idx = (s.mode_idx + n - 1) % n;
                    }
                }))
                .child(button("mode-next", "▶", t, |s, _| {
                    let n = s.monitors.get(s.selected).map(|m| m.modes.len()).unwrap_or(0);
                    if n > 0 {
                        s.mode_idx = (s.mode_idx + 1) % n;
                    }
                }))
                .child(button("apply-mode", "Apply", t, |s, _| {
                    // Win32 ChangeDisplaySettingsExW is synchronous; it can
                    // stall briefly during the switch. Move off-thread when
                    // the UI grows a spinner.
                    let Some(m) = s.monitors.get(s.selected) else { return };
                    let Some(mode) = m.modes.get(s.mode_idx).copied() else { return };
                    let id = m.id.clone();
                    match apply_mode(&id, mode) {
                        Ok(()) => {
                            s.apply_msg = format!("applied {mode} on {id}");
                            if fixture_enabled() {
                                // No hardware: show the effect by updating our copy.
                                if let Some(m) = s.monitors.get_mut(s.selected) {
                                    m.current = Some(mode);
                                }
                            } else {
                                s.monitors = monitors();
                            }
                        }
                        Err(e) => s.apply_msg = e,
                    }
                }))
                .child(button("toggle-hdr", "HDR", t, |s, _| {
                    let Some(m) = s.monitors.get(s.selected) else { return };
                    let id = m.id.clone();
                    let enable = !m.hdr.unwrap_or(false);
                    match set_hdr(&id, enable) {
                        Ok(()) => {
                            s.apply_msg = format!("HDR {} on {id}", if enable { "on" } else { "off" });
                            if fixture_enabled() {
                                if let Some(m) = s.monitors.get_mut(s.selected) {
                                    m.hdr = Some(enable);
                                }
                            } else {
                                s.monitors = monitors();
                            }
                        }
                        Err(e) => s.apply_msg = e,
                    }
                }))
                .child(
                    text(s.apply_msg.clone())
                        .key("apply-msg")
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                ),
        )
        .child(
            row()
                .key("actions")
                .gap(space::S2)
                .child(button("sim-displaychange", "Simulate display change", t, |s, _| {
                    // Same bookkeeping as the watcher path. No show() here:
                    // this button already holds focus by being clicked.
                    note_display_change(s);
                }))
                .child(button("autostart", "Toggle autostart", t, |s, _| {
                    let next = !s.login_on;
                    s.login_on = next;
                    std::thread::spawn(move || {
                        match rune::set_login_item(next) {
                            Ok(status) => eprintln!("sudare: login item -> {:?}", status),
                            Err(e) => eprintln!("sudare: login item failed: {e}"),
                        }
                    });
                }))
                .child(button("pin", "Pin on top", t, |s, _| {
                    s.pinned = !s.pinned;
                    set_pinned(s.pinned);
                    let _ = settings::save(&settings::Settings {
                        show_ui_on_monitor_change: s.show_on_change,
                        keyboard_brightness_shortcut: s.shortcut.clone(),
                        pinned_window: s.pinned,
                    });
                }))
                .child(button("quit", "Quit", t, |_, tx| tx.quit())),
        )
}

/// Cmd/Ctrl-W closes the window, Cmd/Ctrl-Q quits.
fn on_key(_: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Command('w') => tx.close_window(),
        Key::Command('q') => tx.quit(),
        _ => return false,
    }
    true
}

fn tray_icon() -> TrayIcon {
    const SIZE: u32 = 44;
    let center = (SIZE as f32 - 1.0) * 0.5;
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let ring = (1.5 - (dist - 12.5).abs()).clamp(0.0, 1.0);
            let dot = (4.5 - dist).clamp(0.0, 1.0);
            let alpha = (ring.max(dot) * 255.0).round() as u8;
            let idx = ((y * SIZE + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&[120, 180, 255, alpha]);
        }
    }
    TrayIcon::rgba(SIZE, SIZE, pixels)
}

fn tray_menu(show_on_change: bool, login_on: bool, pinned: bool) -> Vec<TrayItem> {
    vec![
        TrayItem::action("open", "Open Window"),
        TrayItem::check("displaychange", "Show UI on display change", show_on_change),
        TrayItem::check("pin", "Pin window on top", pinned),
        TrayItem::check("autostart", "Start at login", login_on),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit"),
    ]
}

fn main() {
    if !rune::single_instance(APP_ID) {
        eprintln!("sudare: another instance is already running");
        return;
    }

    let open_at_start = std::env::args().any(|a| a == "--open");
    let initial_pinned = settings::load().0.pinned_window;
    let mut app = App::new(rune::AppSpec::<State> {
        scenes: &[("main", |s| s.mode = mode_summary())],
        on_key: Some(on_key),
        ..rune::AppSpec::new("Sudare", (560.0, 520.0), init, view)
    })
    .keep_running()
    .on_focus(on_focus)
    .on_window(move |w| {
        w.set_always_on_top(initial_pinned);
        if let Ok(mut g) = WINDOW.lock() {
            *g = Some(w.clone());
        }
    });
    if !open_at_start {
        app = app.windowless();
    }

    // Display-change watcher → shared handler. Reveal = show() only.
    // Skipped in fixture mode (there is no hardware to change).
    let watcher_handle = app.handle();
    if !fixture_enabled() {
    display_core::spawn_display_watcher(Arc::new(move || {
        let reveal = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reveal_in = reveal.clone();
        watcher_handle.update(move |s, _| {
            if note_display_change(s) {
                reveal_in.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
        if reveal.load(std::sync::atomic::Ordering::Relaxed) {
            watcher_handle.show();
        }
    }));
    }

    // Tray (skipped in headless snap/tree/script modes, like the reference example).
    let headless = std::env::args().any(|a| {
        matches!(a.as_str(), "--snap" | "--tree" | "--script" | "--list-scenes" | "--list-windows")
    });
    let tray_slot: Arc<std::sync::Mutex<Option<Tray>>> = Arc::new(std::sync::Mutex::new(None));
    if !headless {
        let tray_app = app.handle();
        let slot = tray_slot.clone();
        let (init_show, init_login) = {
            let (st, _) = settings::load();
            (st.show_ui_on_monitor_change, rune::login_item_status().is_enabled())
        };
        let init_pinned = settings::load().0.pinned_window;
        let spec = TraySpec::new(APP_ID, "Sudare", tray_icon())
            .tooltip("Sudare — click to open")
            .menu(tray_menu(init_show, init_login, init_pinned));
        match Tray::new(spec, move |event| match event {
            TrayEvent::Activate { token } => {
                if let Some(token) = token {
                    tray_app.activate(token);
                } else {
                    tray_app.open();
                }
            }
            TrayEvent::Menu(id) => match id.as_str() {
                "open" => tray_app.open(),
                "displaychange" => {
                    let next_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let next_in = next_flag.clone();
                    tray_app.update(move |s, _| {
                        s.show_on_change = !s.show_on_change;
                        next_in.store(s.show_on_change, std::sync::atomic::Ordering::Relaxed);
                        // Persist to the new settings location only (legacy is read-fallback).
                        let _ = settings::save(&settings::Settings {
                            show_ui_on_monitor_change: s.show_on_change,
                            keyboard_brightness_shortcut: s.shortcut.clone(),
                            pinned_window: s.pinned,
                        });
                    });
                    let next = next_flag.load(std::sync::atomic::Ordering::Relaxed);
                    if let Ok(guard) = slot.lock() {
                        if let Some(tray) = guard.as_ref() {
                            let login = rune::login_item_status().is_enabled();
                            let pinned = settings::load().0.pinned_window;
                            let _ = tray.set_menu(tray_menu(next, login, pinned));
                        }
                    }
                }
                "pin" => {
                    let next_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let next_in = next_flag.clone();
                    tray_app.update(move |s, _| {
                        s.pinned = !s.pinned;
                        next_in.store(s.pinned, std::sync::atomic::Ordering::Relaxed);
                        let _ = settings::save(&settings::Settings {
                            show_ui_on_monitor_change: s.show_on_change,
                            keyboard_brightness_shortcut: s.shortcut.clone(),
                            pinned_window: s.pinned,
                        });
                    });
                    let next = next_flag.load(std::sync::atomic::Ordering::Relaxed);
                    set_pinned(next);
                    if let Ok(guard) = slot.lock() {
                        if let Some(tray) = guard.as_ref() {
                            let login = rune::login_item_status().is_enabled();
                            let show = settings::load().0.show_ui_on_monitor_change;
                            let _ = tray.set_menu(tray_menu(show, login, next));
                        }
                    }
                }
                "autostart" => {
                    let on = rune::login_item_status().is_enabled();
                    std::thread::spawn(move || {
                        let _ = rune::set_login_item(!on);
                    });
                    tray_app.update(move |s, _| s.login_on = !on);
                }
                "quit" => tray_app.quit(),
                _ => {}
            },
            _ => {}
        }) {
            Ok(tray) => {
                *tray_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tray);
            }
            Err(err) => eprintln!("sudare: tray unavailable: {err}"),
        }
    }

    // Stdin commands for session-1 / scripted driving.
    let commands = app.handle();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match line.trim() {
                "open" => commands.open(),
                "show" => commands.show(),
                "hide" => commands.hide(),
                "focus" => commands.focus(),
                "close" => commands.close(),
                "quit" => commands.quit(),
                "displaychange" => {
                    let reveal = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let reveal_in = reveal.clone();
                    commands.update(move |s, _| {
                        if note_display_change(s) {
                            reveal_in.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                    });
                    if reveal.load(std::sync::atomic::Ordering::Relaxed) {
                        commands.show();
                    }
                }
                "monitors" => {
                    for m in monitors() {
                        eprintln!(
                            "sudare: {} stable={} name={:?} primary={} current={:?} scale={:?} hdr={:?} modes={}",
                            m.id,
                            m.stable_id,
                            m.name,
                            m.primary,
                            m.current,
                            m.scale_percent,
                            m.hdr,
                            m.modes.len()
                        );
                    }
                }
                other if other.starts_with("hdr ") => {
                    let enable = matches!(&other[4..], "on" | "1" | "true");
                    let target = monitors().into_iter().find(|m| m.primary).map(|m| m.id);
                    match target {
                        Some(id) => match set_hdr(&id, enable) {
                            Ok(()) => eprintln!("sudare: HDR {} on {id}", if enable { "on" } else { "off" }),
                            Err(e) => eprintln!("sudare: HDR failed: {e}"),
                        },
                        None => eprintln!("sudare: no monitor for HDR"),
                    }
                }
                other if other.starts_with("apply ") => match parse_mode(&other[6..]) {
                    Some(mode) => {
                        let target = monitors().into_iter().find(|m| m.primary).map(|m| m.id);
                        match target {
                            Some(id) => match apply_mode(&id, mode) {
                                Ok(()) => eprintln!("sudare: applied {mode} on {id}"),
                                Err(e) => eprintln!("sudare: apply failed: {e}"),
                            },
                            None => eprintln!("sudare: no monitor to apply to"),
                        }
                    }
                    None => eprintln!("sudare: bad mode {:?} (want WxH@Hz)", &other[6..]),
                },
                other if other.starts_with("pin") => {
                    let want = match other.trim() {
                        "pin on" => Some(true),
                        "pin off" => Some(false),
                        _ => None,
                    };
                    let next = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let next_in = next.clone();
                    commands.update(move |s, _| {
                        s.pinned = want.unwrap_or(!s.pinned);
                        next_in.store(s.pinned, std::sync::atomic::Ordering::Relaxed);
                        let _ = settings::save(&settings::Settings {
                            show_ui_on_monitor_change: s.show_on_change,
                            keyboard_brightness_shortcut: s.shortcut.clone(),
                            pinned_window: s.pinned,
                        });
                    });
                    let p = next.load(std::sync::atomic::Ordering::Relaxed);
                    set_pinned(p);
                    eprintln!("sudare: pinned={p}");
                }
                "status" => eprintln!("sudare: visible={}", commands.is_visible()),
                other => eprintln!(
                    "sudare: unknown command {other:?} (status | monitors | apply WxH@Hz | displaychange | open | show | hide | focus | close | quit)"
                ),
            }
        }
    });

    app.run();
    drop(tray_slot.lock().unwrap_or_else(|e| e.into_inner()).take());
}

#[cfg(test)]
mod tests {
    use super::parse_mode;

    #[test]
    fn parse_mode_accepts_wxh_hz_and_rejects_junk() {
        let m = parse_mode("2560x1440@60").expect("valid mode");
        assert_eq!((m.width, m.height, m.refresh_hz), (2560, 1440, 60));
        assert!(parse_mode("2560x1440").is_none());
        assert!(parse_mode("2560@60").is_none());
        assert!(parse_mode("axb@c").is_none());
    }
}
