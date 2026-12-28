//! Sudare — Rune tray app (Phase 1).
//!
//! Checklist implementation (see README scorecard):
//! - windowless tray app (`keep_running`), tray click opens/focuses via activation token
//! - parked main window; display-change reveal uses `show()` only — never `focus()`/`open()` —
//!   the foreground invariant the Tauri fork learned from Vanquish (2026-12-14)
//! - `WM_DISPLAYCHANGE` watcher thread (windows) feeding the same handler as the Simulate button
//! - legacy settings fallback read (`settings.rs`)
//! - single-instance guard, login-item autostart toggle (off UI thread)
//! - stdin commands for scripted driving: status | displaychange | open | show | hide | focus | quit
//! - named display profiles + RegisterHotkey chords: `profile <name>`, `profile save <name>`,
//!   `primary`; external scripts call the CLI
//! - a profile can carry an audio priority list: `audio` lists endpoints,
//!   `profile audio <name> <endpoint|add|remove|list|clear>` edits it

// No console window at launch (Windows GUI subsystem); main reattaches to a
// parent terminal when one started us, so the CLI paths can still print.
#![cfg_attr(windows, windows_subsystem = "windows")]

// Platform display calls go through display-core (crates/display-core); unsafe stays there.

#[cfg(test)]
mod design_tokens;
mod icon;
mod log;
mod nightlight;
mod power;
mod settings;
mod shortcuts;
mod theme;
mod ui;

// File log lines: the tray app has no console, so failures must be written
// down. Levels are filtered by SUDARE_LOG (see src/log.rs).
macro_rules! log_error {
    ($($arg:tt)*) => {
        log::write(log::Level::Error, format_args!($($arg)*))
    };
}
macro_rules! log_warn {
    ($($arg:tt)*) => {
        log::write(log::Level::Warn, format_args!($($arg)*))
    };
}
macro_rules! log_info {
    ($($arg:tt)*) => {
        log::write(log::Level::Info, format_args!($($arg)*))
    };
}
macro_rules! log_debug {
    ($($arg:tt)*) => {
        log::write(log::Level::Debug, format_args!($($arg)*))
    };
}

// Trait methods on the backends (brightness on the fixture, for instance).
use display_core::DisplayBackend;

use std::io::BufRead;
use std::sync::{Arc, Mutex};

use rune::tok::{self, space, type_};
use ui::paint::Paint;
use ui::pane::Pane;
use rune::{
    App, Cx, El, Key, KeyEvent, Tray, TrayEvent, TrayIcon, TrayItem, TraySpec, Tx, col, el, row, text,
};

const APP_ID: &str = "dev.remusa.sudare";

/// The main window's handle, captured in `on_window`. `on_focus` is a plain
/// fn pointer, so the only way to act on the window from it is through here.
static WINDOW: Mutex<Option<rune::WindowHandle>> = Mutex::new(None);

/// Running app handle, so a worker thread (the async profile apply) can post
/// its result back to the UI thread without threading a handle through every
/// call site. Set once before `app.run()`; unset in headless/fixture modes.
static APP: std::sync::OnceLock<rune::AppHandle<State>> = std::sync::OnceLock::new();

/// The live hotkey listener (set once at startup), so chord edits can
/// re-register without a restart.
static HOTKEY_LISTENER: Mutex<Option<display_core::HotkeyListener>> = Mutex::new(None);

fn window_handle() -> Option<rune::WindowHandle> {
    WINDOW.lock().ok().and_then(|g| g.clone())
}

/// Pin = always-on-top floating window. Unpinned the window still stays open
/// when it loses focus - only the tray toggle (or Esc / cmd+w) hides it.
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
    /// System / Light / Dark, and the accent swatch index.
    theme: theme::ThemePref,
    accent: usize,
    /// Snap animations instead of moving them.
    reduce_motion: bool,
    /// Endpoint ids, most preferred first (drives the audio list and its sort).
    audio_order: Vec<String>,
    /// Drag state of the audio preference list.
    audio_sort: rune_kit::SortableState,
    /// The audio priority order modal (`Customize…` on the Audio pane).
    audio_priority_open: bool,
    /// Whether unavailable endpoints appear in audio lists (view filter).
    show_unavailable_audio: bool,
    /// The audio references cleanup dialog (Audio pane `Clean up…`).
    audio_cleanup_open: bool,
    /// In the cleanup dialog: also purge known-but-unavailable devices.
    /// Default off — a TV that's off is a legitimate saved reference.
    audio_cleanup_include_unavailable: bool,
    /// Selected sidebar pane (remembered while the window hides, not persisted).
    pane: Pane,
    monitors: Vec<display_core::MonitorInfo>,
    /// Known displays that were detached (not attached ones).
    detached: Vec<display_core::KnownMonitor>,
    /// Ticks left to re-read the monitor list after an attach/detach. Windows
    /// can report the new topology a moment after SetDisplayConfig returns,
    /// so one immediate reload is not enough.
    pending_display_refresh: u8,
    /// Night light block from settings (None = feature untouched/off).
    night_light: Option<nightlight::NightLightSettings>,
    /// Last resolved darkness applied for a Schedule theme, for catch-up.
    theme_resolved_dark: Option<bool>,
    /// Held flip while a fullscreen/whitelisted app is foreground.
    pending_theme_dark: Option<bool>,
    /// Manual override set by the tray "Switch now": applied until the next
    /// scheduled flip (cleared when the schedule's own resolution changes).
    theme_override: Option<bool>,
    /// Opt-in: write the resolved day/night to the Windows app+system theme.
    windows_theme: bool,
    /// Previous registry values captured when the switch was turned on.
    windows_theme_prev: Option<(u32, u32)>,
    selected: usize,
    mode_idx: usize,
    /// DDC/CI brightness (percent) of the selected monitor; None = no control.
    brightness: Option<u32>,
    /// DDC/CI contrast (percent) of the selected monitor; None = no control.
    contrast: Option<u32>,
    /// VCP volume (current, max) of the selected monitor.
    volume: Option<(u32, u32)>,
    /// VCP readouts of the selected monitor, settable from stdin only:
    /// input source, colour temperature, power state.
    input_src: Option<(u32, u32)>,
    color_temp: Option<(u32, u32)>,
    power_state: Option<(u32, u32)>,
    /// A background DDC read for the selected monitor is in flight.
    controls_loading: bool,
    apply_msg: String,
    /// RegisterHotKey results ("gaming=ok office=FAIL(...)"), empty when off.
    hotkey_status: String,
    /// The single shortcut registry: actions, defaults and explicit bindings.
    shortcuts: shortcuts::Registry,
    /// Which shortcut groups are expanded in Settings.
    shortcut_groups_open: std::collections::HashMap<shortcuts::Group, bool>,
    /// Editable rows: (binding name, shortcut recorder state).
    chord_recorders: std::collections::BTreeMap<String, rune_kit::ShortcutRecorderState>,
    hotkey_msg: String,
    /// AC sleep/display-off timeouts (None when unreadable).
    sleep: Option<power::SleepSettings>,
    /// Standby value at startup: the Restore target.
    sleep_original: Option<u32>,
    /// Armed change waiting for Confirm; nothing is written while this is set.
    pending_sleep: Option<u32>,
    sleep_msg: String,
    /// Saved profiles shown in the window (settings entries as profiles).
    profiles: Vec<display_core::Profile>,
    /// Selected profile on the Profiles screen (index into `profiles`).
    profile_sel: usize,
    /// Drag state of the selected profile's audio priority list.
    profile_audio_sort: rune_kit::SortableState,
    /// Open state of the "add output" select in the profile editor.
    profile_audio_select: rune_kit::SelectState,
    /// Name being typed for "save current setup".
    new_profile: rune::TextEdit,
    /// Playback endpoints (available or not) and the current default.
    audio_endpoints: Vec<display_core::AudioEndpoint>,
    audio_default: Option<String>,
    /// A profile apply waiting to be kept; it reverts when the timer expires.
    confirm: Option<Confirm>,
    /// A slider gesture in flight: its value shows until the release commits it.
    drag: Option<DragState>,
    /// Transient feedback for the last action, shown above the content.
    toast: Option<Toast>,
    /// Risky action awaiting a dialog's confirmation.
    pending_action: Option<PendingAction>,
    /// Open state of the mode select popup.
    mode_select: rune_kit::SelectState,
    /// Open state of the per-monitor scale select popup.
    scale_select: rune_kit::SelectState,
    /// Open state of the Displays-screen scale select.
    main_scale_select: rune_kit::SelectState,
    /// Scale percentage picked in the Displays screen's Scale section (staged
    /// until Apply). Cleared when the selected monitor changes.
    main_scale: Option<u32>,
    /// Monitor the staged `main_scale` belongs to.
    main_scale_monitor: Option<String>,
    /// Scale percentage picked in the monitor settings dialog, staged until
    /// Apply (like `mode_idx` for the mode select). `None` = the live value.
    dlg_scale: Option<u32>,
    /// Monitor id the dialog's staged scale belongs to, so opening the dialog
    /// on a different monitor resets the pick to that monitor's live scale.
    dlg_scale_monitor: Option<String>,
    /// Drag/reorder state of the display list.
    display_sort: rune_kit::SortableState,
    /// Arrangement draft: monitor id -> target desktop origin (x, y), only
    /// for monitors the user moved in the preview. Empty = live layout.
    draft_pos: std::collections::HashMap<String, (i32, i32)>,
    /// A monitor being dragged in the preview: id, the origin the gesture
    /// started from, and the desktop-pixels-per-canvas-point scale.
    arrange_drag: Option<ArrangeDrag>,
    /// Feedback line for the arrangement editor.
    arrange_msg: String,
    /// Diagnostics block expanded (hidden by default).
    details_open: bool,
    /// Borderless settings mirrored from disk (`None` = feature off).
    borderless: Option<settings::BorderlessSettings>,
    /// Strip attempts per HWND, so a window that re-frames itself cannot spin.
    border_retry: std::collections::HashMap<isize, u32>,
    /// Per-app display assignment settings.
    app_display: Option<settings::AppDisplaySettings>,
    /// Desktop chrome settings (desktop double-click icons, auto-hide taskbar).
    desktop_chrome: Option<settings::DesktopChromeSettings>,
    /// Double-click detector for the desktop icons toggle.
    dc_tracker: Option<display_core::desktop_chrome::ClickTracker>,
    /// Last left-button state for the desktop double-click edge detector.
    dc_prev_down: bool,
    /// Status line of the Desktop settings block.
    dc_msg: String,
    /// Live OS state read by the poll (icons hidden, taskbar auto-hide), so
    /// the UI mirrors external changes (desktop context menu, Windows
    /// Settings) instead of showing stale persisted values.
    dc_live_icons: Option<bool>,
    dc_live_taskbar: Option<bool>,
    /// A profile apply is running on a worker thread (UI stays responsive).
    profile_busy: bool,
    /// (hwnd, monitor stable id) pairs already placed by a rule.
    app_display_placed: std::collections::HashSet<(isize, String)>,
    /// HWNDs belonging to this process, skipped by the watcher.
    own_process_hwnds: std::collections::HashSet<isize>,
    /// Windows whose frame was stripped by a rule (not by the toggle), so a
    /// removed rule can restore exactly those and nothing else.
    border_rule_ids: std::collections::HashSet<isize>,
    /// Top-level windows from the last refresh, for the rule picker.
    border_windows: Vec<display_core::window_style::WindowRef>,
    /// Open state of the add-rule window picker.
    border_window_select: rune_kit::SelectState,
    /// Feedback line for the Borderless settings block.
    border_msg: String,
    /// Night light schedule editor memory: the manual times and the location
    /// survive switching modes, so flipping Manual <-> Location keeps them.
    nl_manual: (String, String),
    nl_location: (f64, f64),
    /// Text inputs for the night-light schedule editor (lat/lon, manual
    /// times) and the whitelist add field. Kept as strings so a half-typed
    /// value does not clobber the applied setting.
    nl_day_time_input: rune::TextEdit,
    nl_night_time_input: rune::TextEdit,
    nl_lat_input: rune::TextEdit,
    nl_lon_input: rune::TextEdit,
    nl_whitelist_input: rune::TextEdit,
}

/// Something that can hurt (blank the screen, quit with a revert pending)
/// and so asks in a dialog first.
#[derive(Clone, PartialEq, Eq)]
enum PendingAction {
    /// Turn HDR on/off on this monitor id.
    Hdr { id: String, enable: bool },
    /// Quit while a profile apply is still waiting to be kept.
    QuitWithConfirm,
    /// Delete this saved profile.
    DeleteProfile { name: String },
    /// The per-monitor settings dialog for the monitor at this index.
    MonitorSettings { index: usize },
}

/// A profile apply waiting for the user to keep it.
struct Confirm {
    name: String,
    /// What a revert does: restoring a captured profile, or undoing a
    /// rotation that can leave the cursor stranded on a turned panel.
    kind: ConfirmKind,
    /// Rune clock seconds (Tx::clock) when the revert happens.
    deadline: f64,
    /// Whole seconds left, refreshed by `poll` for the countdown.
    left: u32,
}

/// The inverse operation behind a pending confirmation.
#[derive(Clone)]
enum ConfirmKind {
    /// Profile apply: the whole captured profile is the revert target.
    Profile(display_core::Profile),
    /// Rotation: put the monitor back to the orientation it had.
    Rotation { monitor_id: String, previous: display_core::Rotation },
}

/// Transient feedback for one action: it fades after `life` seconds, errors
/// stay up longer than confirmations.
struct Toast {
    msg: String,
    error: bool,
    /// Rune clock seconds when it goes away; armed by the first poll.
    until: Option<f64>,
    life: f64,
}

/// A slider gesture in flight. The shown value follows the pointer; live
/// writes are throttled and each runs on a worker thread, so the knob never
/// waits for DDC.
/// One preview drag in flight: which monitor, where its origin started
/// (desktop px), and the canvas-to-desktop scale factor so pointer travel
/// in window points can be converted the same way the picture was.
struct ArrangeDrag {
    id: String,
    start: (i32, i32),
    scale: f32,
}

#[derive(Clone, Copy)]
struct DragState {
    knob: Knob,
    value: u32,
    /// `Tx::clock()` seconds of the last queued live write.
    last: f64,
}

/// DDC/CI values of one monitor, read off the UI thread.
#[derive(Clone, Default)]
struct Controls {
    brightness: Option<u32>,
    contrast: Option<u32>,
    volume: Option<(u32, u32)>,
    input_src: Option<(u32, u32)>,
    color_temp: Option<(u32, u32)>,
    power_state: Option<(u32, u32)>,
}

/// Shortest gap between two live writes of one drag. Same order as the old
/// app's 100 ms slider throttle; the write itself runs off the UI thread.
const LIVE_WRITE_SECS: f64 = 0.1;

/// How long the window has to sit still before its placement is written.
const PLACEMENT_SETTLE_SECS: f64 = 1.0;

/// Latest window placement heard from `on_placement`, and when to write it.
/// A static because the hook is a plain fn pointer with no captures.
static PLACEMENT: std::sync::Mutex<Option<(settings::WindowGeometry, f64)>> =
    std::sync::Mutex::new(None);

/// Which control a slider drives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Knob {
    Brightness,
    Contrast,
    Volume,
    Standby,
}

impl Knob {
    /// Accessible name for the slider; the visible label sits beside it.
    fn label(self) -> &'static str {
        match self {
            Knob::Brightness => "Brightness",
            Knob::Contrast => "Contrast",
            Knob::Volume => "Volume",
            Knob::Standby => "Screen standby minutes",
        }
    }
}

/// Seconds a profile apply waits for Keep before reverting.
const CONFIRM_SECS: u32 = 15;

/// Dev/test fixture mode: canned two-monitor topology instead of hardware,
/// so the UI can be exercised without a monitor attached.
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

/// Monitors in the user's saved order: the rows they arranged first, then
/// whatever the OS reports that the order does not name (new displays).
fn ordered_monitors() -> Vec<display_core::MonitorInfo> {
    let order = settings::load().0.display_order;
    let mut ms = monitors();
    ms.sort_by_key(|m| {
        order
            .iter()
            .position(|id| id == &m.stable_id)
            .unwrap_or(usize::MAX)
    });
    ms
}

fn monitors() -> Vec<display_core::MonitorInfo> {
    if fixture_enabled() {
        display_core::fixture_monitors()
    } else {
        display_core::monitors()
    }
}

/// Every display the system knows about, attached or detached.
fn known_monitors() -> Vec<display_core::KnownMonitor> {
    if fixture_enabled() {
        display_core::sample_fixture().known_monitors()
    } else {
        display_core::known_monitors()
    }
}

/// Detach or attach one display by stable id, refreshing the window's lists.
fn set_monitor_enabled(s: &mut State, stable_id: &str, enable: bool) {
    if locked_by_confirm(s) {
        return;
    }
    if fixture_enabled() {
        // No hardware: move the monitor between the attached and detached
        // lists so the UI flow is exercisable headless.
        let sid = stable_id.to_string();
        if enable {
            s.detached.retain(|k| k.stable_id != sid);
            s.apply_msg = format!("attached {stable_id}");
        } else if let Some(pos) = s.monitors.iter().position(|m| m.stable_id == sid) {
            if s.monitors.len() < 2 {
                s.apply_msg = "cannot detach the last display".to_string();
                return;
            }
            let m = s.monitors.remove(pos);
            s.detached.push(display_core::KnownMonitor {
                stable_id: m.stable_id.clone(),
                name: m.name.clone(),
                active: false,
            });
            s.selected = s.selected.min(s.monitors.len() - 1);
            s.draft_pos.clear();
            refresh_selected_monitor(s);
            s.apply_msg = format!("detached {stable_id}");
        }
        return;
    }
    match display_core::set_enabled(&[(stable_id.to_string(), enable)]) {
        Ok(()) => {
            s.draft_pos.clear();
            reload_monitors_keep_selection(s);
            // The display may not be enumerated yet; retry on the next ticks.
            s.pending_display_refresh = 6;
            s.apply_msg = format!(
                "{} {}",
                if enable { "attached" } else { "detached" },
                stable_id
            );
        }
        Err(e) => s.apply_msg = e,
    }
}

/// One line per monitor, shared by the stdin command and `sudare monitors`.
fn monitor_lines() -> Vec<String> {
    monitors()
        .into_iter()
        .map(|m| {
            // cur_in_modes=false means the UI selector cannot start on the
            // live mode: the driver did not list it.
            let cur_in_modes = m.current.map(|c| m.modes.contains(&c));
            let rect = m
                .rect
                .map(|r| format!("{}x{}+{}+{}", r.width, r.height, r.x, r.y))
                .unwrap_or_else(|| "-".into());
            format!(
                "{} stable={} name={:?} primary={} current={:?} cur_in_modes={:?} scale={:?} rotation={:?} hdr={:?} rect={} modes={}",
                m.id,
                m.stable_id,
                m.name,
                m.primary,
                m.current,
                cur_in_modes,
                m.scale_percent,
                m.rotation.map(|r| r.degrees()),
                m.hdr,
                rect,
                m.modes.len()
            )
        })
        .collect()
}

/// The same data as JSON, with the full mode list rather than a count.
fn monitors_json() -> serde_json::Value {
    serde_json::Value::Array(
        monitors()
            .into_iter()
            .map(|m| {
                serde_json::json!({
                    "id": m.id,
                    "stableId": m.stable_id,
                    "name": m.name,
                    "primary": m.primary,
                    "current": m.current.map(|c| c.to_string()),
                    "curInModes": m.current.map(|c| m.modes.contains(&c)),
                    "scale": m.scale_percent,
                    "rotation": m.rotation.map(|r| r.label()),
                    "rotationDegrees": m.rotation.map(|r| r.degrees()),
                    "scaleChoices": scale_choices_of(&m.id).ok(),
                    "hdr": m.hdr,
                    "rect": m.rect.map(|r| serde_json::json!({
                        "x": r.x,
                        "y": r.y,
                        "width": r.width,
                        "height": r.height,
                    })),
                    "modes": m.modes.iter().map(|c| c.to_string()).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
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

fn audio_endpoints() -> Vec<display_core::AudioEndpoint> {
    if fixture_enabled() {
        display_core::sample_fixture().audio_endpoints()
    } else {
        display_core::backend().audio_endpoints()
    }
}

fn default_audio() -> Option<String> {
    if fixture_enabled() {
        display_core::sample_fixture().default_audio_endpoint()
    } else {
        display_core::backend().default_audio_endpoint()
    }
}

fn set_default_audio(id: &str) -> Result<(), String> {
    if fixture_enabled() {
        display_core::sample_fixture().set_default_audio_endpoint(id)
    } else {
        display_core::backend().set_default_audio_endpoint(id)
    }
}

/// Endpoint label: friendly name, falling back to the id.
fn endpoint_name(list: &[display_core::AudioEndpoint], id: &str) -> String {
    list.iter()
        .find(|e| e.id == id)
        .map(|e| e.name.clone())
        .unwrap_or_else(|| id.to_string())
}

/// Endpoints in the saved preference order; anything not named there follows,
/// available first then by name. Same order in the UI, the CLI and JSON.
fn ordered_audio_endpoints() -> Vec<display_core::AudioEndpoint> {
    let mut list = audio_endpoints();
    sort_audio_by_preference(&mut list, &settings::load().0.audio_order);
    list
}

/// Saved ids first, in their saved order; the rest follow available-first by
/// name. Pure so the fallback can be tested without hardware or settings.
fn sort_audio_by_preference(
    list: &mut [display_core::AudioEndpoint],
    order: &[String],
) {
    list.sort_by_key(|e| {
        (
            order.iter().position(|id| id == &e.id).unwrap_or(usize::MAX),
            !e.available,
            e.name.to_lowercase(),
        )
    });
}

/// Drop unavailable endpoints from a list when the user hid them. Pure
/// view filter: saved references (order, profiles) are never touched here —
/// forgetting them is the cleanup dialog's job.
fn visible_audio(
    list: Vec<display_core::AudioEndpoint>,
    show_unavailable: bool,
) -> Vec<display_core::AudioEndpoint> {
    if show_unavailable {
        list
    } else {
        list.into_iter().filter(|e| e.available).collect()
    }
}

/// Endpoints in preference order with unavailable ones filtered per the
/// saved setting. Used by the lists a human reads; `--json`, `doctor` and
/// endpoint resolution keep the full enumeration.
fn ordered_visible_audio_endpoints() -> Vec<display_core::AudioEndpoint> {
    let show = settings::load().0.show_unavailable_audio;
    visible_audio(ordered_audio_endpoints(), show)
}

/// Merge a reorder of the visible ids back into the full saved order:
/// hidden ids keep their slots, visible ids fill the visible slots in
/// their new order, anything unplaced appends (visible first). Without
/// this, saving a reorder while a TV is hidden would silently drop its
/// priority slot and any profile-independent ordering.
fn merge_audio_order(
    old_full: &[String],
    visible_new: &[String],
    hidden: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let push_once = |out: &mut Vec<String>, id: &str| {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    };
    let mut visible = visible_new.iter().peekable();
    for id in old_full {
        if hidden.iter().any(|h| h == id) {
            push_once(&mut out, id);
        } else {
            while let Some(v) = visible.peek() {
                if out.iter().any(|o| o == *v) {
                    visible.next();
                } else {
                    break;
                }
            }
            if let Some(v) = visible.next() {
                push_once(&mut out, v);
            }
        }
    }
    for id in visible_new.iter().chain(hidden.iter()) {
        push_once(&mut out, id);
    }
    out
}

/// What a cleanup would purge: saved endpoint references (priority order
/// and profile assignments) that Windows no longer knows (`orphans`), plus
/// references to devices Windows knows but that are currently unavailable
/// (`unavailable`, the Audient/TV-off class — purged only on explicit
/// opt-in). Cleanup edits Sudare's references only; the OS entries stay.
#[derive(Debug, Default)]
struct AudioCleanup {
    orphans: Vec<String>,
    unavailable: Vec<display_core::AudioEndpoint>,
}

/// Endpoint ids referenced by the saved order or any profile, deduped in
/// first-reference order (order first, then profiles by name).
fn referenced_audio_ids(st: &settings::Settings) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |id: &str| {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_string());
        }
    };
    for id in &st.audio_order {
        push(id);
    }
    for profile in st.profiles.values() {
        for id in profile.audio.clone().map(settings::AudioSetting::into_vec).unwrap_or_default() {
            push(&id);
        }
    }
    out
}

fn audio_cleanup_catalog(
    st: &settings::Settings,
    list: &[display_core::AudioEndpoint],
) -> AudioCleanup {
    let mut catalog = AudioCleanup::default();
    for id in referenced_audio_ids(st) {
        match list.iter().find(|e| e.id == id) {
            None => catalog.orphans.push(id),
            Some(ep) if !ep.available => catalog.unavailable.push(ep.clone()),
            Some(_) => {}
        }
    }
    catalog
}

/// Where an endpoint id is referenced, for the cleanup catalog and CLI:
/// `priority order`, `profile 'tv'`, …
fn audio_ref_labels(st: &settings::Settings, id: &str) -> Vec<String> {
    let mut labels = Vec::new();
    if st.audio_order.iter().any(|i| i == id) {
        labels.push("priority order".to_string());
    }
    for (name, profile) in &st.profiles {
        let ids = profile.audio.clone().map(settings::AudioSetting::into_vec).unwrap_or_default();
        if ids.iter().any(|i| i == id) {
            labels.push(format!("profile '{name}'"));
        }
    }
    labels
}

/// Remove endpoint ids from the saved order and every profile's audio
/// list. Returns how many references were removed.
fn profile_audio_ids(p: &settings::ProfileEntry) -> Vec<String> {
    p.audio.clone().map(settings::AudioSetting::into_vec).unwrap_or_default()
}

fn purge_audio_refs(st: &mut settings::Settings, ids: &[String]) -> usize {
    let count = |st: &settings::Settings| -> usize {
        st.audio_order.len()
            + st.profiles.values().map(|p| profile_audio_ids(p).len()).sum::<usize>()
    };
    let before = count(st);
    st.audio_order.retain(|id| !ids.contains(id));
    for profile in st.profiles.values_mut() {
        let kept: Vec<String> = profile_audio_ids(profile)
            .into_iter()
            .filter(|id| !ids.contains(id))
            .collect();
        profile.audio = settings::AudioSetting::from_slice(&kept);
    }
    before - count(st)
}

/// One line per endpoint, in preference order, the default marked. A profile
/// may still reference an unavailable endpoint (a TV that is off).
fn audio_lines() -> Vec<String> {
    let cur = default_audio();
    ordered_visible_audio_endpoints()
        .iter()
        .map(|e| {
            format!(
                "{}{}{}  [{}]",
                e.name,
                if e.id == cur.as_deref().unwrap_or_default() { "  (default)" } else { "" },
                if e.available { "" } else { "  (unavailable)" },
                e.id
            )
        })
        .collect()
}

/// The endpoint list as JSON for agents: the same sort as `audio_lines`,
/// with the default marked instead of embedded in the label.
fn audio_json() -> serde_json::Value {
    let cur = default_audio();
    let cur_id = cur.clone();
    let sorted = ordered_audio_endpoints();
    serde_json::json!({
        "default": cur,
        "endpoints": sorted
            .into_iter()
            .map(|e| {
                let is_default = cur_id.as_deref() == Some(e.id.as_str());
                serde_json::json!({
                    "id": e.id,
                    "name": e.name,
                    "available": e.available,
                    "default": is_default,
                })
            })
            .collect::<Vec<_>>(),
    })
}

/// Switch the default playback endpoint now, resolving `query` against the
/// live list. Refuses an endpoint the OS reports as unavailable.
fn set_audio_now(query: &str) -> Result<String, String> {
    let list = audio_endpoints();
    let ep = display_core::resolve_endpoint(&list, query)?;
    if !ep.available {
        return Err(format!("{} is not available", ep.name));
    }
    set_default_audio(&ep.id)?;
    let now = default_audio();
    if now.as_deref() != Some(ep.id.as_str()) {
        return Err(format!(
            "default endpoint did not change (still {})",
            now.unwrap_or_else(|| "unknown".into())
        ));
    }
    Ok(format!("default audio -> {} [{}]", ep.name, ep.id))
}

fn brightness_of(id: &str) -> Option<u32> {
    let r = if fixture_enabled() {
        display_core::sample_fixture().brightness(id)
    } else {
        display_core::brightness(id)
    };
    match r {
        Ok(v) => v,
        Err(e) => {
            eprintln!("sudare: brightness {e}");
            None
        }
    }
}

fn set_brightness(id: &str, pct: u32) -> Result<(), String> {
    if fixture_enabled() {
        display_core::sample_fixture().set_brightness(id, pct)
    } else {
        display_core::set_brightness(id, pct)
    }
}

/// Stored per-monitor scale step + its registry key (0 = recommended).
fn scale_setting_of(id: &str) -> Result<Option<(String, i32)>, String> {
    if fixture_enabled() {
        display_core::sample_fixture().scale_setting(id)
    } else {
        display_core::backend().scale_setting(id)
    }
}

fn set_scale_step_of(id: &str, step: i32, backup: &std::path::Path) -> Result<String, String> {
    if fixture_enabled() {
        display_core::sample_fixture().set_scale_step(id, step, backup)
    } else {
        display_core::backend().set_scale_step(id, step, backup)
    }
}

fn restore_scale_step_of(id: &str, backup: &std::path::Path) -> Result<String, String> {
    if fixture_enabled() {
        display_core::sample_fixture().restore_scale_step(id, backup)
    } else {
        display_core::backend().restore_scale_step(id, backup)
    }
}

/// Scale choices for one monitor: the backend's ladder range, or the full
/// [`display_core::SCALE_STEPS`] when the platform cannot tell.
fn scale_choices_of(id: &str) -> Result<Vec<u32>, String> {
    let got = if fixture_enabled() {
        display_core::sample_fixture().scale_choices(id)
    } else {
        display_core::backend().scale_choices(id)
    };
    Ok(got?.unwrap_or_else(|| display_core::SCALE_STEPS.to_vec()))
}

/// Live scale change (no sign-in): WinDisplay's SET_DPI_SCALE path plus the
/// DpiValue registry write.
fn set_scale_live_of(id: &str, percent: u32) -> Result<(), String> {
    if fixture_enabled() {
        display_core::sample_fixture().set_scale_live(id, percent)
    } else {
        display_core::backend().set_scale_live(id, percent)
    }
}

fn set_rotation_of(id: &str, rotation: display_core::Rotation) -> Result<(), String> {
    if fixture_enabled() {
        display_core::sample_fixture().set_rotation(id, rotation)
    } else {
        display_core::backend().set_rotation(id, rotation)
    }
}

/// Resolve a monitor argument: a live GDI name (`\\.\DISPLAY1`), a stable id
/// (or its unique prefix), the 1-based monitor number shown everywhere in the
/// UI, or a unique substring of the friendly name. Never guesses.
fn find_monitor(query: &str) -> Result<display_core::MonitorInfo, String> {
    let ms = monitors();
    let q = query.trim();
    if q.is_empty() {
        return Err("empty monitor query".to_string());
    }
    if let Some(m) = ms.iter().find(|m| m.id == q) {
        return Ok(m.clone());
    }
    if let Some(m) = ms.iter().find(|m| m.stable_id == q) {
        return Ok(m.clone());
    }
    if let Ok(n) = q.parse::<usize>() {
        if n >= 1 && n <= ms.len() {
            return Ok(ms[n - 1].clone());
        }
        return Err(format!("monitor {n} is out of range (1..={})", ms.len()));
    }
    let lower = q.to_ascii_lowercase();
    let mut hits: Vec<&display_core::MonitorInfo> = ms
        .iter()
        .filter(|m| {
            m.stable_id.to_ascii_lowercase().starts_with(&lower)
                || m.name.to_ascii_lowercase().contains(&lower)
        })
        .collect();
    hits.dedup_by_key(|m| m.stable_id.clone());
    match hits.len() {
        1 => Ok(hits[0].clone()),
        0 => Err(format!("no monitor matches {q:?}")),
        n => Err(format!(
            "{q:?} is ambiguous ({n} matches: {})",
            hits.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// `sudare scale` CLI: [--monitor <q>] [--json | <pct> | --live <pct> | choices | restore].
fn run_scale_cli(args: &[String]) -> Result<(), String> {
    let mut query: Option<String> = None;
    let mut rest: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--monitor" | "-m" => {
                let v = args.get(i + 1).ok_or("--monitor needs a value")?;
                query = Some(v.clone());
                i += 2;
            }
            a => {
                rest.push(a);
                i += 1;
            }
        }
    }
    let target = match query.as_deref() {
        Some(q) => Some(find_monitor(q)?),
        None => None,
    };
    match rest.as_slice() {
        [] => {
            print_scale_for(target.as_ref());
            Ok(())
        }
        ["--json"] => {
            let v = match target.as_ref() {
                Some(m) => scale_json_one(m),
                None => scale_json(),
            };
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            Ok(())
        }
        ["choices"] => {
            let list: Vec<serde_json::Value> = match target.as_ref() {
                Some(m) => vec![serde_json::json!({"id": m.id, "scale": m.scale_percent, "choices": scale_choices_of(&m.id)?})],
                None => monitors()
                    .iter()
                    .map(|m| {
                        serde_json::json!({"id": m.id, "scale": m.scale_percent, "choices": scale_choices_of(&m.id).unwrap_or_default()})
                    })
                    .collect(),
            };
            println!("{}", serde_json::to_string_pretty(&list).unwrap_or_default());
            Ok(())
        }
        ["--live", pct] => {
            let m = target.or_else(|| monitors().into_iter().find(|m| m.primary)).ok_or("no primary monitor")?;
            let pct: u32 = pct.parse().map_err(|_| format!("bad scale {pct:?}"))?;
            set_scale_live_of(&m.id, pct)?;
            eprintln!("sudare: {} scale {}% applied live", m.id, pct);
            Ok(())
        }
        [pct] => {
            let m = target.or_else(|| monitors().into_iter().find(|m| m.primary)).ok_or("no primary monitor")?;
            apply_scale_for(&m, pct)
        }
        other => Err(format!(
            "usage: sudare scale [--monitor <id|index|name>] [--json|--live <pct>|<pct>|choices|restore] (got {other:?})"
        )),
    }
}

/// `sudare rotate` CLI: [--monitor <q>] [--json] or [<q>] <0|90|180|270|name>.
fn run_rotate_cli(args: &[String]) -> Result<(), String> {
    let mut query: Option<String> = None;
    let mut rest: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--monitor" | "-m" => {
                let v = args.get(i + 1).ok_or("--monitor needs a value")?;
                query = Some(v.clone());
                i += 2;
            }
            a => {
                rest.push(a);
                i += 1;
            }
        }
    }
    match rest.as_slice() {
        [] | ["--json"] => {
            let ms: Vec<display_core::MonitorInfo> = match query.as_deref() {
                Some(q) => vec![find_monitor(q)?],
                None => monitors(),
            };
            if rest == ["--json"] {
                let v: Vec<serde_json::Value> = ms
                    .iter()
                    .map(|m| {
                        serde_json::json!({
                            "id": m.id,
                            "name": m.name,
                            "primary": m.primary,
                            "rotation": m.rotation.map(|r| r.label()),
                            "degrees": m.rotation.map(|r| r.degrees()),
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                for m in &ms {
                    eprintln!(
                        "sudare: {} rotation={}",
                        m.id,
                        m.rotation.map(|r| format!("{}({}deg)", r.label(), r.degrees())).unwrap_or_else(|| "-".into())
                    );
                }
            }
            Ok(())
        }
        [only] => {
            // `sudare rotate 90` acts on the primary; `sudare rotate DISPLAY2 90` on that one.
            match display_core::Rotation::parse(only) {
                Some(rot) => {
                    let m = query
                        .as_deref()
                        .map(find_monitor)
                        .transpose()?
                        .or_else(|| monitors().into_iter().find(|m| m.primary))
                        .ok_or("no primary monitor")?;
                    set_rotation_of(&m.id, rot)?;
                    eprintln!("sudare: {} rotated to {} ({}deg)", m.id, rot.label(), rot.degrees());
                    Ok(())
                }
                None => Err(format!("bad rotation {only:?} (want 0|90|180|270 or landscape|portrait|... )")),
            }
        }
        [q, rot] => {
            let m = find_monitor(q)?;
            let rot = display_core::Rotation::parse(rot)
                .ok_or_else(|| format!("bad rotation {rot:?} (want 0|90|180|270 or landscape|portrait|... )"))?;
            set_rotation_of(&m.id, rot)?;
            eprintln!("sudare: {} rotated to {} ({}deg)", m.id, rot.label(), rot.degrees());
            Ok(())
        }
        other => Err(format!("usage: sudare rotate [--monitor <q>] [<q>] <rotation> (got {other:?})")),
    }
}

/// Where the pre-write PerMonitorSettings backup lands: next to settings.
fn scale_backup_path() -> std::path::PathBuf {
    settings::new_settings_path()
        .and_then(|p| p.parent().map(|d| d.join("permonitor-backup.reg")))
        .unwrap_or_else(|| std::path::PathBuf::from("permonitor-backup.reg"))
}

fn contrast_of(id: &str) -> Option<u32> {
    let r = if fixture_enabled() {
        display_core::sample_fixture().contrast(id)
    } else {
        display_core::contrast(id)
    };
    match r {
        Ok(v) => v,
        Err(e) => {
            eprintln!("sudare: contrast {e}");
            None
        }
    }
}

fn set_contrast(id: &str, pct: u32) -> Result<(), String> {
    if fixture_enabled() {
        display_core::sample_fixture().set_contrast(id, pct)
    } else {
        display_core::set_contrast(id, pct)
    }
}

/// Step the selected monitor's brightness; applies immediately (a brightness
/// change is expected to be live, unlike a mode switch which re-detects).
fn adjust_brightness(s: &mut State, delta: i32) {
    let now = s.brightness.unwrap_or(50) as i32;
    set_brightness_now(s, (now + delta).clamp(0, 100) as u32);
}

/// Write one brightness value (the slider's commit).
fn set_brightness_now(s: &mut State, next: u32) {
    let Some(m) = s.monitors.get(s.selected) else { return };
    let id = m.id.clone();
    match set_brightness(&id, next) {
        Ok(()) => {
            s.brightness = Some(next);
            s.apply_msg = format!("brightness {next}% on {id}");
        }
        Err(e) => s.apply_msg = e,
    }
}

fn adjust_contrast(s: &mut State, delta: i32) {
    let now = s.contrast.unwrap_or(50) as i32;
    set_contrast_now(s, (now + delta).clamp(0, 100) as u32);
}

/// Write one contrast value (the slider's commit).
fn set_contrast_now(s: &mut State, next: u32) {
    let Some(m) = s.monitors.get(s.selected) else { return };
    let id = m.id.clone();
    match set_contrast(&id, next) {
        Ok(()) => {
            s.contrast = Some(next);
            s.apply_msg = format!("contrast {next}% on {id}");
        }
        Err(e) => s.apply_msg = e,
    }
}

fn vcp_of(id: &str, code: u8) -> Option<(u32, u32)> {
    let r = if fixture_enabled() {
        display_core::sample_fixture().vcp(id, code)
    } else {
        display_core::vcp(id, code)
    };
    match r {
        Ok(v) => v,
        Err(e) => {
            eprintln!("sudare: vcp 0x{code:02x} {e}");
            None
        }
    }
}

fn caps_of(id: &str) -> Option<String> {
    let r = if fixture_enabled() {
        display_core::sample_fixture().capabilities(id)
    } else {
        display_core::capabilities(id)
    };
    r.ok().flatten()
}

/// Write a VCP control after probing the panel's own capability list: a code
/// the monitor does not advertise is refused, never written blind. A panel
/// that answers no capabilities at all is written anyway, with a warning.
fn write_vcp(id: &str, code: u8, raw: u32) -> Result<(), String> {
    match caps_of(id) {
        Some(caps) => {
            if !display_core::supported_vcp(&caps).contains(&code) {
                return Err(format!("VCP 0x{code:02x} is not in {id}'s capabilities"));
            }
        }
        None => eprintln!("sudare: {id} reports no capabilities; writing VCP 0x{code:02x} anyway"),
    }
    if fixture_enabled() {
        display_core::sample_fixture().set_vcp(id, code, raw)
    } else {
        display_core::set_vcp(id, code, raw)
    }
}

/// Step the selected monitor's volume; discrete +10 steps, so no debounce is
/// needed (a slider would need one).
fn adjust_volume(s: &mut State, delta: i32) {
    let Some((cur, max)) = s.volume else {
        s.apply_msg = "volume: no DDC control".to_string();
        return;
    };
    set_volume_now(s, (display_core::vcp_percent(cur, max) as i32 + delta).clamp(0, 100) as u32);
}

/// Write one volume percentage (the slider's commit).
fn set_volume_now(s: &mut State, next: u32) {
    let Some(m) = s.monitors.get(s.selected) else { return };
    let id = m.id.clone();
    let Some((_, max)) = s.volume else {
        s.apply_msg = "volume: no DDC control".to_string();
        return;
    };
    let raw = display_core::vcp_raw(next, max);
    match write_vcp(&id, display_core::vcp::VOLUME, raw) {
        Ok(()) => {
            s.volume = Some((raw, max));
            s.apply_msg = format!("volume {next}% on {id}");
        }
        Err(e) => s.apply_msg = e,
    }
}

fn make_primary(id: &str) -> Result<(), String> {
    if fixture_enabled() {
        display_core::fixture_make_primary(id)
    } else {
        display_core::make_primary(id)
    }
}

/// Attach/detach one display by stable id (fixture-aware).
fn set_enabled_one(stable_id: &str, enable: bool) -> Result<(), String> {
    if fixture_enabled() {
        return display_core::sample_fixture().set_enabled(&[(stable_id.to_string(), enable)]);
    }
    display_core::set_enabled(&[(stable_id.to_string(), enable)])
}

/// Move active display sources: all at once, since `SetDisplayConfig` takes
/// the whole layout (see `DisplayBackend::set_positions`). Before applying,
/// capture the current positions and put them back if the apply fails.
fn set_positions(positions: &[(String, i32, i32)]) -> Result<(), String> {
    if fixture_enabled() {
        return display_core::fixture_set_positions(positions);
    }
    let previous: Vec<(String, i32, i32)> = monitors()
        .into_iter()
        .filter_map(|m| m.rect.map(|r| (m.id, r.x, r.y)))
        .collect();
    match display_core::set_positions(positions) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Best-effort rollback to the layout the caller was looking at.
            if !previous.is_empty() && previous != positions {
                let _ = display_core::set_positions(&previous);
            }
            Err(e)
        }
    }
}

fn sleep_settings() -> Result<power::SleepSettings, String> {
    if fixture_enabled() {
        // Canned: 15 min standby, 10 min screen off.
        return Ok(power::SleepSettings { standby_min: 15, display_off_min: 10 });
    }
    power::read()
}

fn set_standby(min: u32) -> Result<(), String> {
    if fixture_enabled() {
        return Ok(());
    }
    power::write_standby(min)
}

/// Arm a standby change. Nothing is written until Confirm.
fn arm_sleep(s: &mut State, delta: i32) {
    let Some(sl) = s.sleep else { return };
    let next = (sl.standby_min as i64 + delta as i64).clamp(0, 24 * 60) as u32;
    s.pending_sleep = Some(next);
    s.sleep_msg = format!(
        "set standby to {next} min? (now {} min) — press Confirm",
        sl.standby_min
    );
}

fn confirm_sleep(s: &mut State) {
    let Some(next) = s.pending_sleep.take() else { return };
    match set_standby(next) {
        Ok(()) => {
            if let Some(sl) = &mut s.sleep {
                sl.standby_min = next;
            }
            s.sleep_msg = format!("standby set to {next} min (AC)");
        }
        Err(e) => s.sleep_msg = e,
    }
}

/// Show one action's result as a toast and schedule its expiry.
fn notify(s: &mut State, tx: &mut Tx, msg: impl Into<String>, error: bool) {
    let life = if error { 8.0 } else { 4.0 };
    s.toast = Some(Toast { msg: msg.into(), error, until: None, life });
    tx.wake_after(std::time::Duration::from_secs_f64(life));
}

/// Apply a slider's value once the drag is released.
/// Result of a background DDC write, drained by `poll`.
static DDC_RESULT: Mutex<Option<(u64, Knob, u32, Result<(), String>)>> = Mutex::new(None);
/// Writes still running; `poll` keeps waking while this is non-zero.
static DDC_IN_FLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Latest queued write; older results are ignored when they land late.
static DDC_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Serializes the hardware writes: two DDC writes to one bus at once is how
/// a monitor gets stuck reporting a stale value.
static DDC_LOCK: Mutex<()> = Mutex::new(());

/// Saved frame per `HWND` for borderless windows, shared between the poll
/// loop (rules) and the hotkey thread (chords run off the UI thread).
static BORDER_STYLES: std::sync::OnceLock<Mutex<display_core::window_style::Styles>> =
    std::sync::OnceLock::new();

fn border_styles() -> &'static Mutex<display_core::window_style::Styles> {
    BORDER_STYLES.get_or_init(|| Mutex::new(display_core::window_style::Styles::new()))
}

/// A background read of the selected monitor's DDC controls, drained by
/// `poll`: (generation, monitor id, values).
static CONTROLS_RESULT: Mutex<Option<(u64, String, Controls)>> = Mutex::new(None);
/// Reads still running; `poll` keeps waking while this is non-zero.
static CONTROLS_IN_FLIGHT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Latest queued read; older results are ignored when they land late.
static CONTROLS_GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn commit_knob(s: &mut State, knob: Knob, value: u32, tx: &mut Tx) {
    use std::sync::atomic::Ordering;
    if knob == Knob::Standby {
        // Sleep is only armed here: Confirm still does the one real write.
        s.pending_sleep = Some(value);
        s.sleep_msg = format!(
            "set standby to {value} min? (now {} min) - press Confirm",
            s.sleep.map(|sl| sl.standby_min).unwrap_or(0)
        );
        return;
    }
    let Some(m) = s.monitors.get(s.selected) else { return };
    let id = m.id.clone();
    let volume_max = s.volume.map(|(_, max)| max);
    if knob == Knob::Volume && volume_max.is_none() {
        s.apply_msg = "volume: no DDC control".to_string();
        return;
    }
    // Show the value at once; the slow part happens on a worker thread.
    match knob {
        Knob::Brightness => s.brightness = Some(value),
        Knob::Contrast => s.contrast = Some(value),
        Knob::Volume => {
            let max = volume_max.unwrap_or(100);
            s.volume = Some((display_core::vcp_raw(value, max), max));
        }
        Knob::Standby => unreachable!("handled above"),
    }
    let seq = DDC_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    DDC_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        // One DDC write at a time (it is a slow shared bus), and a write that
        // a newer drag already superseded is dropped instead of landing late.
        let _guard = DDC_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if seq != DDC_GEN.load(Ordering::SeqCst) {
            DDC_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let result = match knob {
            Knob::Brightness => set_brightness(&id, value),
            Knob::Contrast => set_contrast(&id, value),
            Knob::Volume => match volume_max {
                Some(max) => write_vcp(
                    &id,
                    display_core::vcp::VOLUME,
                    display_core::vcp_raw(value, max),
                ),
                None => Err("volume: no DDC control".to_string()),
            },
            Knob::Standby => Ok(()),
        };
        if let Ok(mut slot) = DDC_RESULT.lock() {
            *slot = Some((seq, knob, value, result));
        }
        DDC_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    });
    // poll() runs on the next wake: check back until the write is done.
    tx.wake_after(std::time::Duration::from_millis(50));
}

fn restore_sleep(s: &mut State) {
    let Some(orig) = s.sleep_original else { return };
    match set_standby(orig) {
        Ok(()) => {
            if let Some(sl) = &mut s.sleep {
                sl.standby_min = orig;
            }
            s.sleep_msg = format!("standby restored to {orig} min (AC)");
        }
        Err(e) => s.sleep_msg = e,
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
    s.parse().ok()
}

/// Map monitor desktop rectangles into a fixed preview canvas
/// (`canvas_w` x `canvas_h`), preserving aspect and centring the layout.
/// Returns one `(left, top, width, height)` per monitor, in the same order;
/// monitors without a rectangle are skipped.
/// Breathing room between the frame of the arrangement canvas and the boxes.
const PREVIEW_PAD: f32 = 14.0;

#[cfg(test)]
fn preview_boxes(
    rects: &[(i32, i32, u32, u32)],
    canvas_w: f32,
    canvas_h: f32,
) -> Vec<(f32, f32, f32, f32)> {
    preview_layout(rects, canvas_w, canvas_h).0
}

/// [`preview_boxes`] plus the scale the picture was drawn at (desktop pixels
/// per canvas point), so pointer travel converts to desktop pixels.
fn preview_layout(
    rects: &[(i32, i32, u32, u32)],
    canvas_w: f32,
    canvas_h: f32,
) -> (Vec<(f32, f32, f32, f32)>, f32) {
    let Some(first) = rects.first() else { return (Vec::new(), 1.0) };
    let mut min_x = first.0;
    let mut min_y = first.1;
    let mut max_x = first.0 + first.2 as i32;
    let mut max_y = first.1 + first.3 as i32;
    for &(x, y, w, h) in rects {
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x + w as i32);
        max_y = max_y.max(y + h as i32);
    }
    let span_w = (max_x - min_x).max(1) as f32;
    let span_h = (max_y - min_y).max(1) as f32;
    let inner_w = (canvas_w - 2.0 * PREVIEW_PAD).max(1.0);
    let inner_h = (canvas_h - 2.0 * PREVIEW_PAD).max(1.0);
    let scale = (inner_w / span_w).min(inner_h / span_h);
    let off_x = PREVIEW_PAD + (inner_w - span_w * scale) / 2.0;
    let off_y = PREVIEW_PAD + (inner_h - span_h * scale) / 2.0;
    (
        rects
            .iter()
            .map(|&(x, y, w, h)| {
                (
                    off_x + (x - min_x) as f32 * scale,
                    off_y + (y - min_y) as f32 * scale,
                    w as f32 * scale,
                    h as f32 * scale,
                )
            })
            .collect(),
        scale,
    )
}


/// Parse `positions <id> <x> <y> [<id> <x> <y> ...]`, validating each id
/// against the live monitor list (so a typo is refused, not applied).
/// Only the moved sources are returned; `SetDisplayConfig` takes the full
/// layout, and the backend sets only those entries' positions.
fn parse_positions(text: &str, ms: &[display_core::MonitorInfo]) -> Result<Vec<(String, i32, i32)>, String> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.is_empty() || parts.len() % 3 != 0 {
        return Err("positions wants <id> <x> <y> triples".to_string());
    }
    let mut out = Vec::new();
    for triple in parts.chunks(3) {
        let id = triple[0].to_string();
        if !ms.iter().any(|m| m.id == id) {
            return Err(format!("unknown monitor {id:?}"));
        }
        let x: i32 = triple[1].parse().map_err(|_| format!("bad x {:?}", triple[1]))?;
        let y: i32 = triple[2].parse().map_err(|_| format!("bad y {:?}", triple[2]))?;
        out.push((id, x, y));
    }
    Ok(out)
}

/// Persist the settings the app currently owns. Load-modify-write so fields
/// this UI does not edit (profiles, hotkeys) are never dropped.
/// Fresh recorder states from a registry: each row starts from the
/// effective binding so the UI never shows a chord that is not in force.
fn recorder_states(
    reg: &shortcuts::Registry,
) -> std::collections::BTreeMap<String, rune_kit::ShortcutRecorderState> {
    reg.actions
        .iter()
        .map(|action| {
            let shortcut = reg.chord(&action.id).and_then(|c| rune_shortcut(&c));
            (
                action.id.clone(),
                rune_kit::ShortcutRecorderState::new(shortcut),
            )
        })
        .collect()
}

/// Re-register every chord from the saved settings, live. Returns the
/// per-binding results and refreshes the status line; failures are logged
/// like startup's. A no-op before the listener exists (fixture/headless).
fn reregister_hotkeys(s: &mut State) -> display_core::HotkeyResults {
    let bindings = registered_hotkey_bindings(&settings::load().0);
    let chords: std::collections::HashMap<String, String> = bindings
        .iter()
        .map(|(name, chord)| (name.clone(), chord.to_string()))
        .collect();
    let results = {
        let guard = HOTKEY_LISTENER.lock().ok();
        match guard.as_ref().and_then(|o| o.as_ref()) {
            Some(listener) => listener.replace(bindings),
            None => Vec::new(),
        }
    };
    for (name, r) in &results {
        if let Err(e) = r {
            log_warn!("hotkey {name}: {e}");
            eprintln!("sudare: hotkey {name}: {e}");
        }
    }
    s.hotkey_status = results
        .iter()
        .map(|(name, r)| match r {
            Ok(()) => format!("{name}={}=ok", chords[name]),
            Err(e) => format!("{name}=FAIL({e})"),
        })
        .collect::<Vec<_>>()
        .join(" ");
    results
}

/// Adopt the on-disk shortcut registry into the window (CLI edits, hand
/// edits): refresh the registry and recorder states, then re-register.
/// Returns true when anything changed.
fn adopt_disk_shortcuts(s: &mut State) -> bool {
    let reg = shortcuts::Registry::from_settings(&settings::load().0);
    if reg.settings() == s.shortcuts.settings() {
        return false;
    }
    s.shortcuts = reg;
    s.chord_recorders = recorder_states(&s.shortcuts);
    reregister_hotkeys(s);
    true
}

fn save_settings(s: &State) {
    let mut cur = settings::load().0;
    cur.show_ui_on_monitor_change = s.show_on_change;
    cur.keyboard_brightness_shortcut = s.shortcut.clone();
    cur.pinned_window = s.pinned;
    s.shortcuts.apply_to_settings(&mut cur);
    cur.theme = s.theme;
    cur.windows_theme = s.windows_theme;
    cur.windows_theme_prev = s.windows_theme_prev;
    cur.accent = s.accent;
    cur.reduce_motion = s.reduce_motion;
    cur.audio_order = s.audio_order.clone();
    cur.show_unavailable_audio = s.show_unavailable_audio;
    if let Err(e) = settings::save(&cur) {
        log_error!("saving settings: {e}");
        eprintln!("sudare: saving settings: {e}");
    }
}

/// Effective chords: a saved chord text overrides the default per profile;
/// junk falls back to the default instead of disabling the binding.
fn hotkey_bindings(st: &settings::Settings) -> Vec<(String, display_core::Chord)> {
    display_core::default_hotkeys()
        .into_iter()
        .map(|(name, def)| {
            let chord = st
                .hotkeys
                .get(&name)
                .and_then(|text| display_core::parse_chord(text))
                .unwrap_or(def);
            (name, chord)
        })
        // The borderless chord is reserved, not a profile: only register it
        // while the feature is enabled, so an off switch really is off.
        .filter(|(name, _)| {
            name != "borderless"
                || st.borderless
                    .as_ref()
                    .map(|b| b.enabled)
                    .unwrap_or(false)
        })
        .collect()
}

/// Every hotkey that should actually be registered with the OS, from the
/// one registry (reserved actions, night-light actions and profiles).
fn registered_hotkey_bindings(st: &settings::Settings) -> Vec<(String, display_core::Chord)> {
    shortcuts::Registry::from_settings(st).registrations()
}

/// Our chord as Rune's `Shortcut`, for the recorder's initial value. None when
/// the chord uses a modifier Rune names differently (super/cmd on macOS).
fn rune_shortcut(chord: &display_core::Chord) -> Option<rune::Shortcut> {
    use display_core::ChordKey;
    let key = match chord.key {
        ChordKey::PageUp => "pageup".to_string(),
        ChordKey::PageDown => "pagedown".to_string(),
        ChordKey::Home => "home".to_string(),
        ChordKey::End => "end".to_string(),
        ChordKey::Insert => "insert".to_string(),
        ChordKey::Delete => "delete".to_string(),
        ChordKey::F14 => "f14".to_string(),
        ChordKey::F15 => "f15".to_string(),
        ChordKey::Letter(b) => (b as char).to_ascii_lowercase().to_string(),
        ChordKey::Digit(b) => (b as char).to_string(),
        ChordKey::Function(n) => format!("f{n}"),
    };
    let mut text = String::new();
    for (set, name) in [
        (chord.ctrl, "ctrl"),
        (chord.shift, "shift"),
        (chord.alt, "alt"),
        (chord.win, "win"),
    ] {
        if set {
            text.push_str(name);
            text.push('+');
        }
    }
    text.push_str(&key);
    text.parse().ok()
}

/// Apply a named profile (or the reserved `primary` toggle). Shared by the
/// CLI, the stdin commands and the hotkey thread so all three behave alike.
/// Reads settings fresh every time: another process may have saved one.
fn apply_named_profile(name: &str) -> Result<Vec<(String, Result<(), String>)>, String> {
    if name == "primary" {
        let ms = monitors();
        let Some(id) = display_core::next_primary(&ms) else {
            return Err("primary switching needs at least two monitors".to_string());
        };
        return Ok(vec![(format!("primary -> {id}"), make_primary(&id))]);
    }
    let (st, _) = settings::load();
    let Some(entry) = st.profiles.get(name) else {
        return Err(format!(
            "no profile named {name:?} (saved: {:?})",
            st.profiles.keys().collect::<Vec<_>>()
        ));
    };
    let profile = settings::entry_to_profile(name, entry);
    Ok(apply_profile_to(&monitors(), &profile))
}

/// Apply a profile through the fixture backend under `SUDARE_FIXTURE`, else
/// the real one.
fn apply_profile_to(
    ms: &[display_core::MonitorInfo],
    p: &display_core::Profile,
) -> Vec<(String, Result<(), String>)> {
    if fixture_enabled() {
        display_core::apply_profile(&display_core::sample_fixture(), ms, p)
    } else {
        display_core::apply_profile(&*display_core::backend(), ms, p)
    }
}

/// One-line result of an apply ("2 ok, 1 failed: <id>: <error>").
fn profile_summary(out: &[(String, Result<(), String>)]) -> String {
    let ok = out.iter().filter(|(_, r)| r.is_ok()).count();
    let errs: Vec<String> = out
        .iter()
        .filter_map(|(k, r)| r.as_ref().err().map(|e| format!("{k}: {e}")))
        .collect();
    if errs.is_empty() {
        format!("{ok} ok")
    } else {
        format!("{ok} ok, {} failed: {}", errs.len(), errs.join("; "))
    }
}


/// Apply a saved profile from the window and arm the revert timer. Scripted
/// applies (CLI, stdin) stay auto-confirmed: a prompt would hang a pipeline.
/// A pending revert owns the window: another profile edit would overwrite the
/// revert target, so it is refused until the change is kept or reverted.
/// Returns true when the caller must stop.
fn locked_by_confirm(s: &mut State) -> bool {
    if s.confirm.is_some() {
        s.apply_msg = "a profile change is waiting: keep or revert it first".to_string();
        true
    } else if s.profile_busy {
        s.apply_msg = "a profile change is still applying".to_string();
        true
    } else {
        false
    }
}

fn apply_profile_ui(s: &mut State, tx: &mut Tx, idx: usize) {
    if s.profile_busy {
        s.apply_msg = "a profile change is already applying".to_string();
        return;
    }
    if locked_by_confirm(s) {
        return;
    }
    let Some(p) = s.profiles.get(idx).cloned() else { return };
    let detached: Vec<String> = s.detached.iter().map(|k| k.stable_id.clone()).collect();
    let before = display_core::capture_profile_with_known(
        &s.monitors,
        &detached,
        "before",
        s.audio_default.iter().cloned().collect(),
    );
    // DisplayConfig + DDC writes block for seconds on some panels, so the
    // apply runs on a worker and the frame returns at once. UI state is only
    // touched here and in the completion update.
    let monitors = s.monitors.clone();
    let Some(handle) = APP.get().cloned() else {
        // No running app (headless/tests): keep it synchronous.
        let out = apply_profile_to(&monitors, &p);
        finish_profile_apply(s, tx, p.name, before, out);
        return;
    };
    s.profile_busy = true;
    s.apply_msg = format!("profile {}: applying...", p.name);
    let name = p.name.clone();
    let p_worker = p.clone();
    std::thread::spawn(move || {
        let out = apply_profile_to(&monitors, &p_worker);
        handle.update(move |s, tx| {
            s.profile_busy = false;
            finish_profile_apply(s, tx, name, before, out);
        });
    });
    // Keep polling while the worker runs; completion schedules its own wake.
    tx.wake_after(std::time::Duration::from_secs(1));
}

/// Apply completion on the UI thread: report, refresh the topology and arm the
/// revert timer unless every monitor failed.
fn finish_profile_apply(
    s: &mut State,
    tx: &mut Tx,
    name: String,
    before: display_core::Profile,
    out: Vec<(String, Result<(), String>)>,
) {
    s.apply_msg = format!("profile {name}: {}", profile_summary(&out));
    // Every monitor failed: nothing changed, so nothing to revert.
    if out.iter().all(|(_, r)| r.is_err()) {
        return;
    }
    // Attach/detach changed the topology: refresh the lists.
    reload_monitors_keep_selection(s);
    s.confirm = Some(Confirm {
        name,
        kind: ConfirmKind::Profile(before),
        deadline: tx.clock() + CONFIRM_SECS as f64,
        left: CONFIRM_SECS,
    });
    // A pending revert is unsaved work: mark the window edited until it is
    // kept or reverted (visible as the taskbar dot on Windows).
    tx.set_document_edited(true);
    tx.wake_after(std::time::Duration::from_secs(1));
}

fn keep_profile(s: &mut State, tx: &mut Tx) {
    if let Some(c) = s.confirm.take() {
        // The revert is settled: drop the taskbar "edited" dot.
        tx.set_document_edited(false);
        notify(s, tx, format!("profile {} kept", c.name), false);
    }
}

fn revert_profile(s: &mut State, tx: &mut Tx) {
    let Some(c) = s.confirm.take() else { return };
    tx.set_document_edited(false);
    match c.kind {
        ConfirmKind::Profile(before) => {
            let out = apply_profile_to(&s.monitors, &before);
            reload_monitors_keep_selection(s);
            notify(s, tx, format!("profile {} reverted: {}", c.name, profile_summary(&out)), false);
        }
        ConfirmKind::Rotation { monitor_id, previous } => {
            match set_rotation_of(&monitor_id, previous) {
                Ok(()) => {
                    if fixture_enabled() {
                        if let Some(m) = s.monitors.iter_mut().find(|m| m.id == monitor_id) {
                            m.rotation = Some(previous);
                        }
                    } else {
                        reload_monitors_keep_selection(s);
                    }
                    notify(s, tx, format!("rotation of {monitor_id} reverted to {}", previous.label()), false);
                }
                Err(e) => notify(s, tx, format!("reverting rotation of {monitor_id} failed: {e}"), true),
            }
        }
    }
}

/// Reverts an unkept profile apply when its deadline passes. Wakes once a
/// second only while a confirmation is pending (zero idle wakeups otherwise).
/// The window moved, resized or changed screen state: remember it, and write
/// it once it has settled (a drag fires this many times).
fn on_placement(_: &mut State, p: rune::WindowPlacement, tx: &mut Tx) -> bool {
    let due = tx.clock() + PLACEMENT_SETTLE_SECS;
    let geo = settings::WindowGeometry {
        position: p.position,
        content_size: p.content_size,
        scale: p.scale,
        maximized: p.maximized,
        full_screen: p.full_screen,
        restore: p.restore,
    };
    if let Ok(mut slot) = PLACEMENT.lock() {
        *slot = Some((geo, due));
    }
    tx.wake_after(std::time::Duration::from_secs_f64(PLACEMENT_SETTLE_SECS + 0.1));
    // Nothing the view reads changed - the write happens from `poll`.
    false
}

/// Saved geometry -> the placement rune reopens the window at. The fields
/// rune derives from the live desktop are left empty on purpose.
fn placement_of(g: &settings::WindowGeometry) -> rune::WindowPlacement {
    rune::WindowPlacement {
        position: g.position,
        content_position: g.position,
        content_size: g.content_size,
        scale: g.scale,
        maximized: g.maximized,
        minimized: false,
        full_screen: g.full_screen,
        restore: g.restore,
        display: None,
        work_area: None,
    }
}

/// Write the settled placement, if any. Called from `poll`.
fn save_settled_placement(t: f64) {
    let Ok(mut slot) = PLACEMENT.lock() else { return };
    let Some((geo, due)) = *slot else { return };
    if t < due {
        return;
    }
    *slot = None;
    drop(slot);
    let mut st = settings::load().0;
    if st.window == Some(geo) {
        return;
    }
    st.window = Some(geo);
    let _ = settings::save(&st);
}

fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    use std::sync::atomic::Ordering;
    save_settled_placement(t);
    // A background DDC write: keep waking while it runs, then show its result
    // (a superseded write's result is dropped - a newer drag owns the value).
    let mut ddc_redraw = false;
    if DDC_IN_FLIGHT.load(Ordering::SeqCst) > 0 {
        tx.wake_after(std::time::Duration::from_millis(50));
        ddc_redraw = true;
    }
    let done = DDC_RESULT.lock().ok().and_then(|mut g| g.take());
    if let Some((seq, knob, value, result)) = done {
        if seq == DDC_GEN.load(Ordering::SeqCst) {
            match result {
                Ok(()) => s.apply_msg = format!("{} {value} applied", knob.label()),
                Err(e) => s.apply_msg = e,
            }
        }
        ddc_redraw = true;
    }
    // A background read of the selected monitor's DDC controls.
    if CONTROLS_IN_FLIGHT.load(Ordering::SeqCst) > 0 {
        tx.wake_after(std::time::Duration::from_millis(50));
        ddc_redraw = true;
    }
    let controls = CONTROLS_RESULT.lock().ok().and_then(|mut g| g.take());
    if let Some((seq, id, c)) = controls {
        if seq == CONTROLS_GEN.load(Ordering::SeqCst)
            && s.monitors.get(s.selected).map(|m| m.id == id).unwrap_or(false)
        {
            s.brightness = c.brightness;
            s.contrast = c.contrast;
            s.volume = c.volume;
            s.input_src = c.input_src;
            s.color_temp = c.color_temp;
            s.power_state = c.power_state;
            s.controls_loading = false;
        }
        ddc_redraw = true;
    }
    // Borderless: the rules apply while enabled, and the Settings block's
    // picker needs a fresh window list, so both keep a 1 s tick (the poll loop
    // is otherwise idle between events). The block is re-read from disk here,
    // so the Settings UI and hand edits both take effect without a restart.
    // A 1 s tick always runs off fixture mode: the borderless / app-display /
    // desktop-chrome blocks are re-read from disk, so enabling one from the
    // CLI or by hand takes effect without restarting the tray app, and each
    // watcher keeps running while enabled (the poll loop is otherwise idle
    // between events). Fixture scenes set the blocks themselves and are left
    // alone.
    let live_poll = !fixture_enabled();
    let mut shortcuts_adopted = false;
    if live_poll || matches!(s.pane, Pane::Rules | Pane::General) {
        if live_poll {
            let disk = settings::load().0;
            s.borderless = disk.borderless;
            s.desktop_chrome = disk.desktop_chrome;
            s.app_display = disk.app_display;
            // CLI / hand edits to the shortcut registry land on disk; adopt
            // and re-register live so they take effect without a restart.
            shortcuts_adopted = adopt_disk_shortcuts(s);
            // Read the real shell/taskbar state every tick (read-only): the
            // Settings toggles, doctor and CLI status mirror external changes
            // (desktop context menu, Windows Settings), and the persisted
            // cache follows when it drifts.
            let live_icons = display_core::desktop_chrome::icons_hidden();
            let live_taskbar = Some(display_core::desktop_chrome::taskbar_autohide());
            s.dc_live_icons = live_icons;
            s.dc_live_taskbar = live_taskbar;
            if let (Some(ic), Some(tb)) = (live_icons, live_taskbar)
                && let Some(dc) = s.desktop_chrome.as_mut()
                && (dc.icons_hidden != ic || dc.taskbar_autohide != tb)
            {
                dc.icons_hidden = ic;
                dc.taskbar_autohide = tb;
                let mut st = settings::load().0;
                if let Some(d) = st.desktop_chrome.as_mut() {
                    d.icons_hidden = ic;
                    d.taskbar_autohide = tb;
                    let _ = settings::save(&st);
                }
            }
        }
        if s.borderless.as_ref().map(|b| b.enabled).unwrap_or(false) {
            borderless_apply_rules(s);
        }
        if s.app_display.as_ref().map(|a| a.enabled).unwrap_or(false) {
            app_display_apply_rules(s);
        }
        if live_poll {
            s.border_windows = display_core::window_style::enumerate_windows();
        }
        tx.wake_after(std::time::Duration::from_secs(1));
    }
    // Toast expiry first: it runs whether or not a profile apply is pending.
    let mut redraw = ddc_redraw || shortcuts_adopted;
    if s.pending_display_refresh > 0 {
        s.pending_display_refresh -= 1;
        // One delayed reload, not one per tick: Windows needs a few seconds
        // before the calling process's display enumeration sees its own
        // SetDisplayConfig change.
        if s.pending_display_refresh == 0 {
            reload_monitors_keep_selection(s);
            redraw = true;
        }
    }
    // Desktop chrome: double-click on the desktop toggles the icons. A 100 ms
    // tick while enabled catches a click edge quickly enough to feel native;
    // otherwise the poll loop is idle.
    if !fixture_enabled()
        && s.desktop_chrome
            .as_ref()
            .map(|d| d.double_click_icons)
            .unwrap_or(false)
    {
        let probe = display_core::desktop_chrome::probe();
        let tracker = s.dc_tracker.get_or_insert_with(|| {
            display_core::desktop_chrome::ClickTracker::new(
                display_core::desktop_chrome::double_click_secs(),
                4,
            )
        });
        if display_core::desktop_chrome::tick_double_click(tracker, &probe, &mut s.dc_prev_down, t)
        {
            // Linked semantics: one double-click flips the pair together -
            // hide the icons AND auto-hide the taskbar (Windows reveals it
            // on hover), and the next one restores both. The two toggles
            // stay independently controllable from Settings/CLI.
            let want = !(s.dc_live_icons.unwrap_or(false) && s.dc_live_taskbar.unwrap_or(false));
            log_info!("desktop-chrome: double-click on desktop, flipping pair to {want}");
            match dc_set_icons(Some(want)) {
                Ok(hidden) => match display_core::desktop_chrome::set_taskbar_autohide(want) {
                    Ok(now) => {
                        log_info!(
                            "desktop-chrome: icons hidden={hidden}, taskbar autohide={now}"
                        );
                        let mut st = settings::load().0;
                        let mut dc = st.desktop_chrome.take().unwrap_or_default();
                        dc.enabled = true;
                        dc.icons_hidden = hidden;
                        dc.taskbar_autohide = now;
                        st.desktop_chrome = Some(dc.clone());
                        let _ = settings::save(&st);
                        s.desktop_chrome = Some(dc);
                        s.dc_live_icons = Some(hidden);
                        s.dc_live_taskbar = Some(now);
                        s.dc_msg = format!(
                            "icons {} + taskbar auto-hide {}",
                            if hidden { "hidden" } else { "shown" },
                            if now { "on" } else { "off" }
                        );
                        s.apply_msg = s.dc_msg.clone();
                        redraw = true;
                    }
                    Err(e) => s.dc_msg = format!("taskbar: {e}"),
                },
                Err(e) => s.dc_msg = format!("toggle icons: {e}"),
            }
        }
        tx.wake_after(std::time::Duration::from_millis(100));
    }
    if let Some(toast) = &mut s.toast {
        match toast.until {
            // Armed lazily: the creator scheduled the wake, not the clock.
            None => {
                toast.until = Some(t + toast.life);
                tx.wake_after(std::time::Duration::from_secs_f64(toast.life));
            }
            Some(until) if t >= until => {
                s.toast = None;
                redraw = true;
            }
            Some(_) => {}
        }
    }
    // Theme schedule catch-up: when the preference is Schedule, recompute the
    // resolved darkness on the shared tick and push it to the window/chrome
    // whenever it flips (startup and after sleep). A fullscreen/whitelisted
    // app holds the flip until it exits.
    if s.theme == theme::ThemePref::Schedule {
        // Pick up on-disk edits to the night-light block (settings UI saves
        // through nl_update into `s`, but an external edit or a rebuilt file
        // is only visible by re-reading).
        let disk = settings::load().0;
        if let Some(nl) = &disk.night_light {
            match &nl.schedule {
                nightlight::Schedule::Manual { day_time, night_time } => {
                    s.nl_manual = (day_time.clone(), night_time.clone())
                }
                nightlight::Schedule::Location { lat, lon } => s.nl_location = (*lat, *lon),
            }
        }
        s.night_light = disk.night_light;
        s.windows_theme = disk.windows_theme;
        log_debug!("theme poll: theme={:?} win={} resolved={:?}", s.theme, s.windows_theme, s.theme_resolved_dark);
        let desired = s
            .night_light
            .as_ref()
            .map(nightlight::theme_is_dark)
            .unwrap_or(false);
        let paused = s
            .night_light
            .as_ref()
            .and_then(|nl| nightlight::pause_reason(nl))
            .is_some();
        // A manual override holds until the schedule's own resolved flip
        // disagrees with it (i.e. at the next edge), so expiry is exact.
        // While paused the override is not consulted: the flip waits.
        let desired = if paused {
            desired
        } else {
            match s.theme_override {
                Some(d) if d != desired => {
                    s.theme_override = None;
                    desired
                }
                Some(d) => d,
                None => desired,
            }
        };
        // Wake at the next edge so the flip is not up to a tick late. Falls
        // back to a 30 s tick while paused or if the schedule does not parse.
        let mut wait = 30.0f64;
        if s.pending_theme_dark.is_none() {
            if let (Some(nl), Some(n)) = (s.night_light.as_ref(), nightlight::local_now()) {
                if let Some(events) = nl.resolve_events(n.year, n.day_of_year, n.utc_offset_minutes) {
                    if let Some(edge) = nightlight::next_theme_edge(nl, n.minutes, events) {
                        let delta = (edge - n.minutes).rem_euclid(1440.0) * 60.0;
                        wait = wait.min(delta.max(0.05) + 0.5);
                    }
                }
            }
        }
        if paused {
            if s.theme_resolved_dark != Some(desired) {
                s.pending_theme_dark = Some(desired);
            }
        } else {
            let to_apply = s.pending_theme_dark.take().unwrap_or(desired);
            if s.theme_resolved_dark != Some(to_apply) {
                s.theme_resolved_dark = Some(to_apply);
                let scheme = if to_apply {
                    rune::ColorScheme::Dark
                } else {
                    rune::ColorScheme::Light
                };
                tx.set_color_scheme(scheme);
                if let Some(window) = window_handle() {
                    window.set_color_scheme(scheme);
                }
                if s.windows_theme {
                    match display_core::gamma::set_windows_theme(!to_apply) {
                        Ok(()) => log_info!("theme flip: dark={to_apply} wrote windows theme"),
                        Err(e) => log_warn!("theme flip: dark={to_apply} set_windows_theme failed: {e}"),
                    }
                }
                redraw = true;
            }
        }
        tx.wake_after(std::time::Duration::from_secs_f64(wait));
    }

    let Some((deadline, name, kind, shown)) = s
        .confirm
        .as_ref()
        .map(|c| (c.deadline, c.name.clone(), c.kind.clone(), c.left))
    else {
        return redraw;
    };
    let (wake, redraw, revert) = confirm_step(deadline, t, shown);
    if revert {
        s.confirm = None;
        tx.set_document_edited(false);
        match kind {
            ConfirmKind::Profile(before) => {
                let out = apply_profile_to(&monitors(), &before);
                notify(s, tx, format!("profile {name} not kept, reverted: {}", profile_summary(&out)), false);
            }
            ConfirmKind::Rotation { monitor_id, previous } => {
                match set_rotation_of(&monitor_id, previous) {
                    Ok(()) => {
                        if fixture_enabled() {
                            if let Some(m) = s.monitors.iter_mut().find(|m| m.id == monitor_id) {
                                m.rotation = Some(previous);
                            }
                        } else {
                            reload_monitors_keep_selection(s);
                        }
                        notify(s, tx, format!("rotation of {monitor_id} not kept, reverted to {}", previous.label()), false);
                    }
                    Err(e) => notify(s, tx, format!("reverting rotation of {monitor_id} failed: {e}"), true),
                }
            }
        }
        return true;
    }
    if let Some(w) = wake {
        tx.wake_after(std::time::Duration::from_secs_f64(w));
    }
    if redraw {
        if let Some(c) = &mut s.confirm {
            c.left = (deadline - t).max(0.0).ceil() as u32;
        }
    }
    redraw
}

/// What `poll` does next: (seconds to wake, countdown changed, revert now).
fn confirm_step(deadline: f64, t: f64, shown: u32) -> (Option<f64>, bool, bool) {
    let left = (deadline - t).max(0.0);
    if left <= 0.0 {
        return (None, true, true);
    }
    (Some(left.min(1.0)), left.ceil() as u32 != shown, false)
}

/// Toggle a profile's ignore-missing option (applies despite detached monitors).
/// Rebuild the window's profile list from settings after an edit or delete,
/// keeping the selection on a valid row.
fn reload_profiles(s: &mut State) {
    let st = settings::load().0;
    s.profiles = st
        .profiles
        .iter()
        .map(|(k, e)| settings::entry_to_profile(k, e))
        .collect();
    s.profile_sel = s.profile_sel.min(s.profiles.len().saturating_sub(1));
}

fn set_ignore_missing(name: &str, on: bool) -> Result<(), String> {
    let mut st = settings::load().0;
    let entry = st
        .profiles
        .get_mut(name)
        .ok_or_else(|| format!("no profile named {name:?}"))?;
    entry.ignore_missing = on;
    settings::save(&st).map_err(|e| e.to_string())
}

/// Edit a saved profile's audio priority list:
/// `<endpoint>` replaces it, `add <endpoint>` appends, `remove <endpoint>`
/// drops one, `clear` empties it (leave the audio device alone) and `list`
/// prints it. An endpoint may be unavailable - a TV that is off is exactly
/// why the list exists - but it must resolve unambiguously.
fn set_profile_audio(name: &str, op: &str, query: Option<&str>) -> Result<String, String> {
    let mut st = settings::load().0;
    let entry = st
        .profiles
        .get_mut(name)
        .ok_or_else(|| format!("no profile named {name:?}"))?;
    let mut ids: Vec<String> = entry
        .audio
        .clone()
        .map(settings::AudioSetting::into_vec)
        .unwrap_or_default();
    let resolve = |q: &str| -> Result<(String, String), String> {
        let list = audio_endpoints();
        let ep = display_core::resolve_endpoint(&list, q)?;
        Ok((ep.id.clone(), ep.name.clone()))
    };
    let msg = match (op, query) {
        ("list", _) => return Ok(format!("profile {name} audio: [{}]", ids.join(" > "))),
        ("clear", _) | ("none", _) | ("unchanged", _) => {
            ids.clear();
            format!("profile {name} audio: leave unchanged")
        }
        ("remove", Some(q)) => {
            let (id, label) = resolve(q)?;
            let before = ids.len();
            ids.retain(|x| x != &id);
            if ids.len() == before {
                return Err(format!("{label} is not in profile {name}'s audio list"));
            }
            format!("profile {name} audio: removed {label} [{}]", ids.join(" > "))
        }
        ("add", Some(q)) => {
            let (id, label) = resolve(q)?;
            if ids.contains(&id) {
                return Err(format!("{label} is already in profile {name}'s audio list"));
            }
            ids.push(id);
            format!("profile {name} audio: added {label} [{}]", ids.join(" > "))
        }
        // Bare endpoint: replace the list with just this one.
        (_, Some(q)) => {
            let (id, label) = resolve(q)?;
            ids = vec![id];
            format!("profile {name} audio -> {label}")
        }
        (_, None) => return Err("profile audio <name> <endpoint|add|remove|list|clear>".into()),
    };
    entry.audio = settings::AudioSetting::from_slice(&ids);
    settings::save(&st).map_err(|e| e.to_string())?;
    Ok(msg)
}

/// Capture the live state as a named profile.
fn save_named_profile(name: &str) -> Result<(), String> {
    if name == "primary" {
        return Err("\"primary\" is reserved for the primary-toggle action".to_string());
    }
    let audio: Vec<String> = default_audio().into_iter().collect();
    let detached: Vec<String> = known_monitors()
        .into_iter()
        .filter(|k| !k.active)
        .map(|k| k.stable_id)
        .collect();
    let profile = display_core::capture_profile_with_known(&monitors(), &detached, name, audio);
    if profile.monitors.is_empty() {
        return Err("no monitors to capture".to_string());
    }
    let mut st = settings::load().0;
    st.profiles.insert(name.to_string(), settings::profile_to_entry(&profile));
    settings::save(&st).map_err(|e| format!("saving settings: {e}"))
}

/// Print one profile application; returns false when anything failed.
fn report_profile(res: Result<Vec<(String, Result<(), String>)>, String>, name: &str) -> bool {
    match res {
        Ok(results) if results.is_empty() => {
            log_info!("profile {name}: already matches");
            println!("sudare: profile {name} already matches");
            true
        }
        Ok(results) => {
            log_info!("profile {name}: {}", profile_summary(&results));
            let mut ok = true;
            for (what, r) in results {
                match r {
                    Ok(()) => println!("ok   {what}"),
                    Err(e) => {
                        ok = false;
                        println!("FAIL {what}: {e}");
                    }
                }
            }
            ok
        }
        Err(e) => {
            log_error!("profile {name}: {e}");
            eprintln!("sudare: {e}");
            false
        }
    }
}

/// `sudare profile <name> | profile save <name> | profile list`. Runs without
/// a window, so the AHK chords can call it while the tray instance is up.
fn run_profile_cli(args: &[String]) -> bool {
    match args {
        [one] if one == "list" => {
            for (k, e) in &settings::load().0.profiles {
                println!(
                    "{k}{}{}",
                    if e.ignore_missing { " (ignore missing)" } else { "" },
                    match &e.audio {
                        Some(a) => format!(
                            " audio={}",
                            a.clone().into_vec().join(" > ")
                        ),
                        None => String::new(),
                    }
                );
            }
            true
        }
        [one, flag] if one == "list" && flag == "--json" => {
            match serde_json::to_string_pretty(&settings::load().0.profiles) {
                Ok(json) => {
                    println!("{json}");
                    true
                }
                Err(e) => {
                    eprintln!("sudare: {e}");
                    false
                }
            }
        }
        [one] => report_profile(apply_named_profile(one), one),
        [cmd, name, op, query] if cmd == "audio" && matches!(op.as_str(), "add" | "remove") => {
            match set_profile_audio(name, op, Some(query)) {
                Ok(msg) => {
                    println!("sudare: {msg}");
                    true
                }
                Err(e) => {
                    eprintln!("sudare: {e}");
                    false
                }
            }
        }
        [cmd, name, one] if cmd == "audio" => {
            // Bare endpoint: replace the list; keywords edit it.
            let (op, query) = if matches!(one.as_str(), "list" | "clear" | "none" | "unchanged") {
                (one.as_str(), None)
            } else {
                ("set", Some(one.as_str()))
            };
            match set_profile_audio(name, op, query) {
                Ok(msg) => {
                    println!("sudare: {msg}");
                    true
                }
                Err(e) => {
                    eprintln!("sudare: {e}");
                    false
                }
            }
        }
        [cmd, old, new] if cmd == "rename" => {
            let mut st = settings::load().0;
            if old == "primary" || new == "primary" {
                eprintln!("sudare: \"primary\" is reserved for the primary-toggle action");
                return false;
            }
            let Some(entry) = st.profiles.remove(old) else {
                eprintln!("sudare: no profile named {old:?}");
                return false;
            };
            if st.profiles.contains_key(new) {
                st.profiles.insert(old.clone(), entry);
                eprintln!("sudare: a profile named {new:?} already exists");
                return false;
            }
            st.profiles.insert(new.clone(), entry);
            let mut reg = shortcuts::Registry::from_settings(&st);
            reg.rename_profile(old, new);
            reg.apply_to_settings(&mut st);
            match settings::save(&st) {
                Ok(()) => {
                    println!("sudare: profile {old} renamed to {new}");
                    true
                }
                Err(e) => {
                    eprintln!("sudare: {e}");
                    false
                }
            }
        }
        [cmd, name, flag] if cmd == "ignore-missing" => {
            let on = match flag.as_str() {
                "on" => true,
                "off" => false,
                other => {
                    eprintln!("sudare: want on|off, got {other:?}");
                    return false;
                }
            };
            match set_ignore_missing(name, on) {
                Ok(()) => {
                    println!("sudare: profile {name} ignore-missing {}", if on { "on" } else { "off" });
                    true
                }
                Err(e) => {
                    eprintln!("sudare: {e}");
                    false
                }
            }
        }
        [cmd, name] if cmd == "save" => match save_named_profile(name) {
            Ok(()) => {
                println!("sudare: saved profile {name}");
                true
            }
            Err(e) => {
                eprintln!("sudare: {e}");
                false
            }
        },
        _ => {
            eprintln!("sudare: profile <name> | profile save <name> | profile list | profile ignore-missing <name> on|off");
            false
        }
    }
}

fn init() -> State {
    let (mut settings, source) = settings::load();
    // Fixture scenes are deterministic: the user's saved appearance must not
    // leak into a headless render, so `--theme light|dark` drives the look
    // through the System preference instead.
    if fixture_enabled() {
        settings.theme = theme::ThemePref::System;
        settings.accent = 0;
        settings.reduce_motion = false;
    }
    let monitors = ordered_monitors();
    // Start the mode selector on the monitor's current mode when possible.
    let mode_idx = monitors
        .first()
        .and_then(|m| {
            let cur = m.current?;
            m.modes.iter().position(|x| *x == cur)
        })
        .unwrap_or(0);
    let sleep = sleep_settings().ok();
    let night_light = settings.night_light.clone();
    let theme_resolved_dark = if settings.theme == theme::ThemePref::Schedule {
        night_light.as_ref().map(nightlight::theme_is_dark)
    } else {
        None
    };
    let pending_theme_dark = None;
    let windows_theme = settings.windows_theme;
    let windows_theme_prev = settings.windows_theme_prev;
    let brightness = monitors.first().and_then(|m| brightness_of(&m.id));
    let contrast = monitors.first().and_then(|m| contrast_of(&m.id));
    let first = monitors.first().map(|m| m.id.clone());
    let vcp_first = |code: u8| first.as_deref().and_then(|id| vcp_of(id, code));
    let volume = vcp_first(display_core::vcp::VOLUME);
    let input_src = vcp_first(display_core::vcp::INPUT_SOURCE);
    let color_temp = vcp_first(display_core::vcp::COLOR_TEMPERATURE);
    let power_state = vcp_first(display_core::vcp::POWER_STATE);
    let audio_endpoints = audio_endpoints();
    let audio_default = default_audio();
    let profiles: Vec<display_core::Profile> = settings
        .profiles
        .iter()
        .map(|(k, e)| settings::entry_to_profile(k, e))
        .collect();
    // Chord rows start from the effective binding (saved text if it parses,
    // else the default) so the UI never shows a chord that is not in force.
    let shortcut_registry = shortcuts::Registry::from_settings(&settings);
    let chord_recorders = recorder_states(&shortcut_registry);
    // Schedule editor memory: whichever mode is active supplies its side,
    // the other keeps its defaults until it is edited.
    let (nl_manual, nl_location) = match settings.night_light.as_ref().map(|nl| &nl.schedule) {
        Some(nightlight::Schedule::Manual { day_time, night_time }) => (
            (day_time.clone(), night_time.clone()),
            (35.68, 139.69),
        ),
        Some(nightlight::Schedule::Location { lat, lon }) => (
            ("07:00".into(), "22:00".into()),
            (*lat, *lon),
        ),
        None => (("07:00".into(), "22:00".into()), (35.68, 139.69)),
    };
    State {
        mode: mode_summary(),
        changes: 0,
        revealed: 0,
        show_on_change: settings.show_ui_on_monitor_change,
        shortcut: settings.keyboard_brightness_shortcut,
        source: source.label(),
        login_on: rune::login_item_status().is_enabled(),
        pinned: settings.pinned_window,
        theme: settings.theme,
        accent: settings.accent,
        reduce_motion: settings.reduce_motion,
        audio_order: settings.audio_order,
        audio_sort: rune_kit::SortableState::default(),
        audio_priority_open: false,
        show_unavailable_audio: settings.show_unavailable_audio,
        audio_cleanup_open: false,
        audio_cleanup_include_unavailable: false,
        pane: Pane::Displays,
        detached: known_monitors().into_iter().filter(|k| !k.active).collect(),
        pending_display_refresh: 0,
        night_light,
        theme_resolved_dark,
        pending_theme_dark,
        theme_override: None,
        windows_theme,
        windows_theme_prev,
        monitors,
        selected: 0,
        mode_idx,
        brightness,
        contrast,
        volume,
        input_src,
        color_temp,
        power_state,
        controls_loading: false,
        apply_msg: String::new(),
        hotkey_status: String::new(),
        shortcuts: shortcut_registry,
        shortcut_groups_open: std::collections::HashMap::new(),
        chord_recorders,
        hotkey_msg: String::new(),
        sleep,
        sleep_original: sleep.map(|s| s.standby_min),
        pending_sleep: None,
        sleep_msg: String::new(),
        profiles,
        profile_sel: 0,
        profile_audio_sort: rune_kit::SortableState::default(),
        profile_audio_select: rune_kit::SelectState::default(),
        new_profile: rune::TextEdit::new(""),
        drag: None,
        toast: None,
        pending_action: None,
        mode_select: rune_kit::SelectState::default(),
        scale_select: rune_kit::SelectState::default(),
        main_scale_select: rune_kit::SelectState::default(),
        main_scale: None,
        main_scale_monitor: None,
        dlg_scale: None,
        dlg_scale_monitor: None,
        display_sort: rune_kit::SortableState::default(),
        draft_pos: std::collections::HashMap::new(),
        arrange_drag: None,
        arrange_msg: String::new(),
        details_open: false,
        borderless: settings.borderless.clone(),
        app_display: settings.app_display.clone(),
        desktop_chrome: settings.desktop_chrome.clone(),
        dc_tracker: None,
        dc_prev_down: false,
        dc_msg: String::new(),
        dc_live_icons: None,
        dc_live_taskbar: None,
        profile_busy: false,
        app_display_placed: std::collections::HashSet::new(),
        own_process_hwnds: std::collections::HashSet::new(),
        border_retry: std::collections::HashMap::new(),
        border_rule_ids: std::collections::HashSet::new(),
        nl_manual: nl_manual.clone(),
        nl_location,
        nl_day_time_input: rune::TextEdit::new(&nl_manual.0),
        nl_night_time_input: rune::TextEdit::new(&nl_manual.1),
        nl_lat_input: rune::TextEdit::new(format!("{:.2}", nl_location.0)),
        nl_lon_input: rune::TextEdit::new(format!("{:.2}", nl_location.1)),
        nl_whitelist_input: rune::TextEdit::new(""),
        border_windows: display_core::window_style::enumerate_windows(),
        border_window_select: rune_kit::SelectState::default(),
        border_msg: String::new(),
        audio_endpoints,
        audio_default,
        confirm: None,
    }
}

/// The rectangle a monitor has in the arrangement draft: the moved origin
/// when the user dragged it, else the live desktop rectangle.
fn effective_rect(s: &State, m: &display_core::MonitorInfo) -> Option<display_core::Rect> {
    let r = m.rect?;
    match s.draft_pos.get(&m.id) {
        Some(&(x, y)) => Some(display_core::Rect { x, y, ..r }),
        None => Some(r),
    }
}

/// Every monitor's rectangle as the draft would leave it (order preserved).
fn draft_rects(s: &State) -> Vec<(String, display_core::Rect)> {
    s.monitors
        .iter()
        .filter_map(|m| effective_rect(s, m).map(|r| (m.id.clone(), r)))
        .collect()
}

/// Check the draft before applying: no overlaps and one connected desktop
/// (`display-core` rules). `Err` explains the first thing wrong.
fn draft_error(rects: &[(String, display_core::Rect)]) -> Result<(), String> {
    if rects.is_empty() {
        return Err("no monitors to arrange".to_string());
    }
    let plain: Vec<display_core::Rect> = rects.iter().map(|(_, r)| *r).collect();
    for (i, r) in plain.iter().enumerate() {
        if r.x.abs() > 1_000_000 || r.y.abs() > 1_000_000 {
            return Err("move monitors closer to the desktop origin".to_string());
        }
        if plain.iter().skip(i + 1).any(|o| display_core::arrangement::rectangles_overlap(r, o)) {
            return Err("monitors overlap; drag them apart before saving".to_string());
        }
    }
    if !display_core::arrangement::desktop_connected(&plain) {
        return Err("display edges must touch; drag the monitors together first".to_string());
    }
    Ok(())
}

/// Drop the draft (the preview returns to the live layout).
fn discard_arrangement(s: &mut State) {
    s.draft_pos.clear();
    s.arrange_drag = None;
    s.arrange_msg = "layout draft discarded".to_string();
}

/// Apply the draft: one `set_positions` call with every moved monitor's new
/// origin, after the overlap/connected checks. On failure the backend rolls
/// back and the draft stays so the user can fix it.
fn save_arrangement(s: &mut State) {
    if s.confirm.is_some() {
        s.arrange_msg = "a profile change is waiting: keep or revert it first".to_string();
        return;
    }
    if s.draft_pos.is_empty() {
        s.arrange_msg = "no changes to save".to_string();
        return;
    }
    let rects = draft_rects(s);
    if let Err(e) = draft_error(&rects) {
        s.arrange_msg = e;
        return;
    }
    let all: Vec<(String, i32, i32)> = rects.iter().map(|(id, r)| (id.clone(), r.x, r.y)).collect();
    match set_positions(&all) {
        Ok(()) => {
            s.draft_pos.clear();
            s.arrange_drag = None;
            if fixture_enabled() {
                // No hardware: show the effect by updating our copy.
                for m in &mut s.monitors {
                    if let Some((_, x, y)) = all.iter().find(|(id, _, _)| *id == m.id) {
                        if let Some(r) = m.rect.as_mut() {
                            r.x = *x;
                            r.y = *y;
                        }
                    }
                }
            } else {
                s.monitors = ordered_monitors();
            }
            s.arrange_msg = "layout applied".to_string();
            s.apply_msg = "display layout applied".to_string();
        }
        Err(e) => s.arrange_msg = e,
    }
}

/// Shared display-change bookkeeping. Returns true when the caller should
/// reveal the window (setting on). Reveal itself is `show()` only — the
/// spike's core invariant under test.
/// Re-read everything that depends on the selected monitor: its current mode
/// index and its DDC controls. Used when the selection moves and when the
/// display topology changes.
/// Apply the mode picked in the mode selector to the selected monitor.
fn apply_selected_mode(s: &mut State) {
    if locked_by_confirm(s) {
        return;
    }
    // Win32 ChangeDisplaySettingsExW is synchronous; it can stall briefly
    // during the switch. Move off-thread when the UI grows a spinner.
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
}

/// Make the selected monitor primary (swap its desktop origin with the
/// current primary's).
fn make_selected_primary(s: &mut State) {
    if locked_by_confirm(s) {
        return;
    }
    let Some(m) = s.monitors.get(s.selected) else { return };
    if m.primary {
        s.apply_msg = "already primary".to_string();
        return;
    }
    let id = m.id.clone();
    match make_primary(&id) {
        Ok(()) => {
            if fixture_enabled() {
                // No hardware: show the effect by moving the marker.
                for (i, mm) in s.monitors.iter_mut().enumerate() {
                    mm.primary = i == s.selected;
                }
            } else {
                reload_monitors_keep_selection(s);
            }
            s.draft_pos.clear();
            s.apply_msg = format!("{id} is now primary");
        }
        Err(e) => s.apply_msg = e,
    }
}

/// Apply the scale picked in the Displays screen's Scale section (live, no
/// sign-in). Same path as the dialog's Apply scale, just a different control.
fn apply_main_scale(s: &mut State) {
    if locked_by_confirm(s) {
        return;
    }
    let Some(m) = s.monitors.get(s.selected).cloned() else { return };
    let Some(pct) = s.main_scale else {
        s.apply_msg = "pick a scale first".to_string();
        return;
    };
    match set_scale_live_of(&m.id, pct) {
        Ok(()) => {
            s.apply_msg = format!("scale {pct}% applied on {}", m.id);
            if fixture_enabled() {
                if let Some(mm) = s.monitors.get_mut(s.selected) {
                    mm.scale_percent = Some(pct);
                }
            } else {
                reload_monitors_keep_selection(s);
            }
        }
        Err(e) => s.apply_msg = format!("scale: {e}"),
    }
}

/// Read-modify-write the borderless block: disk first, then the UI mirror.
/// Every control in the Settings block goes through this, so a failed save is
/// visible instead of silently reverting on the next poll.
fn borderless_update(s: &mut State, f: impl FnOnce(&mut settings::BorderlessSettings)) {
    let mut st = settings::load().0;
    let mut b = st.borderless.clone().unwrap_or_default();
    f(&mut b);
    st.borderless = Some(b.clone());
    if let Err(e) = settings::save(&st) {
        log_error!("saving borderless settings: {e}");
        s.border_msg = format!("saving settings: {e}");
        return;
    }
    s.borderless = Some(b);
}

/// Turn the displays off and describe it for the status line / log.
fn sleep_display_msg() -> String {
    match display_core::gamma::sleep_display() {
        Ok(()) => "displays off".to_string(),
        Err(e) => format!("sleep display: {e}"),
    }
}

/// Rectangle of the monitor a borderless fill should target: `wanted` may be
/// a stable id, the GDI device name or the friendly name. `None` when the
/// monitor (or its rectangle) is not known - the caller then keeps the size.
fn border_target_rect(
    monitors: &[display_core::MonitorInfo],
    wanted: &str,
) -> Option<(i32, i32, i32, i32)> {
    let m = monitors.iter().find(|m| {
        m.stable_id.eq_ignore_ascii_case(wanted)
            || m.id.eq_ignore_ascii_case(wanted)
            || m.name.eq_ignore_ascii_case(wanted)
    })?;
    let r = m.rect?;
    Some((r.x, r.y, r.width as i32, r.height as i32))
}

/// Fill rectangle for a borderless target: the requested monitor when it
/// resolves, else the monitor under the window, else the primary one. A rule
/// or toggle that asked for a resize must not silently fall back to
/// strip-only because a display name did not match.
fn border_fill_target(
    monitors: &[display_core::MonitorInfo],
    wanted: &str,
    hwnd: isize,
) -> Option<(i32, i32, i32, i32)> {
    if let Some(r) = border_target_rect(monitors, wanted) {
        return Some(r);
    }
    let under = display_core::window_style::window_rect(hwnd).and_then(|(x, y, w, h)| {
        let (cx, cy) = (x + w / 2, y + h / 2);
        monitors.iter().find(|m| {
            m.rect
                .map(|r| {
                    cx >= r.x
                        && cx < r.x + r.width as i32
                        && cy >= r.y
                        && cy < r.y + r.height as i32
                })
                .unwrap_or(false)
        })
    });
    let m = under
        .or_else(|| monitors.iter().find(|m| m.primary))
        .or(monitors.first())?;
    let r = m.rect?;
    Some((r.x, r.y, r.width as i32, r.height as i32))
}

/// Toggle the active window's frame. The hotkey thread, the CLI and the tray
/// all call this; Win32 style calls are process-external, so the only shared
/// state is the saved-frame map.
fn borderless_toggle(settings: &settings::Settings) -> String {
    let Some(b) = settings.borderless.as_ref() else {
        return "borderless is off".to_string();
    };
    let Some(w) = display_core::window_style::active_window() else {
        return "no active window".to_string();
    };
    let name = w
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| w.title.clone());
    let rules = b.rules();
    if display_core::window_style::active_rule_index(&rules, &w).is_some() {
        return format!("{name} is handled by a rule");
    }
    let mut styles = border_styles().lock().unwrap_or_else(|e| e.into_inner());
    let msg = if w.borderless {
        match styles.remove(&w.hwnd) {
            Some(before) => display_core::window_style::restore(w.hwnd, before)
                .map(|()| format!("framed {name}"))
                .unwrap_or_else(|e| format!("restore {name}: {e}")),
            // Already borderless without our help (custom chrome, a game in
            // fullscreen): filling is what the toggle is for, framing would
            // only add a title bar nobody asked for.
            None => match border_fill_target(&monitors(), &w.display, w.hwnd) {
                Some(rect) => display_core::window_style::fill(w.hwnd, rect)
                    .map(|()| format!("filled {name}"))
                    .unwrap_or_else(|e| format!("fill {name}: {e}")),
                None => format!("{name} is already borderless"),
            },
        }
    } else {
        let target = border_fill_target(&monitors(), &w.display, w.hwnd);
        match display_core::window_style::strip(w.hwnd, target) {
            Ok(before) => {
                styles.insert(w.hwnd, before);
                format!("borderless {name}")
            }
            Err(e) => format!("borderless {name}: {e}"),
        }
    };
    log_info!("borderless: {msg}");
    msg
}

/// Move matching windows onto their assigned monitor (per-app display
/// assignment). One-shot per (hwnd, monitor): once a window is placed it is
/// left alone until it closes, so a user drag is never fought. Windows that
/// are already on the target monitor are recorded without a move.
fn app_display_apply_rules(s: &mut State) {
    let Some(ad) = s.app_display.clone() else { return };
    if !ad.enabled {
        return;
    }
    let rules = ad.rules();
    if rules.is_empty() {
        return;
    }
    let windows = display_core::window_style::enumerate_windows();
    let live: std::collections::HashSet<isize> = windows.iter().map(|w| w.hwnd).collect();
    for w in windows {
        if display_core::window_style::is_minimized(w.hwnd) {
            continue;
        }
        let Some(exe) = display_core::window_place::process_name(w.hwnd) else {
            continue;
        };
        let Some(rule) = display_core::window_place::active_rule(&rules, &exe, &w.title) else {
            continue;
        };
        let key = (w.hwnd, rule.monitor.clone());
        if s.app_display_placed.contains(&key) {
            continue;
        }
        // A detached target (or one the rules do not know) leaves the window
        // where Windows put it; the rule becomes live when it reattaches.
        let Some(target) = display_core::resolve_monitor(&s.monitors, &rule.monitor) else {
            continue;
        };
        let current = display_core::window_place::gdi_name_under(w.hwnd)
            .and_then(|gdi| s.monitors.iter().find(|m| m.id == gdi).map(|m| m.stable_id.clone()));
        if current.as_deref() == Some(rule.monitor.as_str()) {
            // Already on its monitor: Keep is a no-op, but Fill/Maximize still
            // have to apply once (the app may not have opened at that size).
            if rule.placement == display_core::window_place::Placement::Keep {
                s.app_display_placed.insert(key);
                continue;
            }
        }
        let work = display_core::window_place::work_rect_of_device(&target.id)
            .or_else(|| target.rect.map(|r| (r.x, r.y, r.width as i32, r.height as i32)));
        let Some(work) = work else { continue };
        let rect = display_core::window_place::rect(w.hwnd).unwrap_or(work);
        let Some(dest) =
            display_core::window_place::target_rect(work, rect, rule.placement)
        else {
            continue;
        };
        match display_core::window_place::move_window(w.hwnd, dest, rule.placement) {
            Ok(()) => {
                let label = if rule.monitor_name.is_empty() {
                    rule.monitor.clone()
                } else {
                    rule.monitor_name.clone()
                };
                log_info!("app-display: moved {exe} ({:?}) to {label}", w.title);
                s.apply_msg = format!("moved {exe} to {label}");
                s.app_display_placed.insert(key);
            }
            Err(e) => log_warn!("app-display {exe}: {e}"),
        }
    }
    s.app_display_placed.retain(|(h, _)| live.contains(h));
}

/// Undo every frame the rules stripped: restore the saved style and rect and
/// forget the window. Used when a rule is removed, or the feature is turned
/// off, so a window does not stay borderless with nothing left to explain it.
fn borderless_restore_rules(s: &mut State, keep: &std::collections::HashSet<isize>) {
    let gone: Vec<isize> = s
        .border_rule_ids
        .iter()
        .filter(|h| !keep.contains(h))
        .copied()
        .collect();
    if gone.is_empty() {
        s.border_rule_ids = keep.clone();
        return;
    }
    let mut styles = border_styles().lock().unwrap_or_else(|e| e.into_inner());
    for hwnd in &gone {
        if let Some(before) = styles.remove(hwnd) {
            match display_core::window_style::restore(*hwnd, before) {
                Ok(()) => log_info!("borderless rule gone: restored 0x{hwnd:x}"),
                Err(e) => log_warn!("borderless restore 0x{hwnd:x}: {e}"),
            }
        }
        s.border_retry.remove(hwnd);
    }
    s.border_rule_ids = keep.clone();
}

/// Apply the borderless rules from `poll`: strip windows that match and are
/// not borderless yet, capped per window so an app that re-frames itself
/// cannot spin the loop.
fn borderless_apply_rules(s: &mut State) {
    let Some(b) = s.borderless.as_ref() else { return };
    let windows = display_core::window_style::enumerate_windows();
    let live: std::collections::HashSet<isize> = windows.iter().map(|w| w.hwnd).collect();
    if !b.enabled {
        borderless_restore_rules(s, &std::collections::HashSet::new());
        return;
    }
    let rules = b.rules();
    if rules.is_empty() {
        borderless_restore_rules(s, &std::collections::HashSet::new());
        return;
    }
    let mut matched: std::collections::HashSet<isize> = std::collections::HashSet::new();
    for w in windows {
        if display_core::window_style::is_minimized(w.hwnd) {
            continue;
        }
        let Some(idx) = display_core::window_style::active_rule_index(&rules, &w) else {
            continue;
        };
        matched.insert(w.hwnd);
        let rule = &rules[idx];
        let target = border_fill_target(
            &s.monitors,
            rule.display.as_deref().unwrap_or(&w.display),
            w.hwnd,
        );
        // Custom-chrome windows (Playnite, games) are borderless already:
        // there is no frame to strip, but the fill still has to happen.
        if w.borderless {
            if let Some(rect) = target
                && let Err(e) = display_core::window_style::fill(w.hwnd, rect)
            {
                log_warn!("borderless fill {:?}: {e}", w.title);
            }
            continue;
        }
        let attempts = s.border_retry.entry(w.hwnd).or_insert(0u32);
        *attempts = attempts.saturating_add(1);
        // Every tick for the first tries, then every tenth: an app that
        // re-adds its frame (Steam, Playnite) keeps being handled instead of
        // being dropped after three attempts.
        if *attempts > 3 && *attempts % 10 != 0 {
            continue;
        }
        match display_core::window_style::strip(w.hwnd, target) {
            Ok(before) => {
                log_info!("borderless rule: {:?}", w.title);
                border_styles()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(w.hwnd, before);
            }
            Err(e) => {
                log_warn!("borderless rule {:?}: {e}", w.title);
                s.apply_msg = format!("borderless {}: {e}", w.title);
            }
        }
    }
    // A window that stopped matching (rule removed, app renamed) gets its
    // frame back; `matched` is what the rules still own.
    borderless_restore_rules(s, &matched);
    // Forget windows that closed; a reused HWND must not inherit a frame.
    let mut styles = border_styles().lock().unwrap_or_else(|e| e.into_inner());
    styles.retain(|hwnd, _| live.contains(hwnd));
    s.border_retry.retain(|hwnd, _| live.contains(hwnd));
    s.border_rule_ids.retain(|hwnd| live.contains(hwnd));
}

/// Borderless windows by exe name, full path or window title: strip (`on`)
/// or restore (`off`). Shared by the CLI and the stdin command.
fn borderless_by_query(query: &str, want: bool) -> Result<String, String> {
    let windows = display_core::window_style::enumerate_windows();
    let w = windows
        .into_iter()
        .find(|w| {
            w.title.eq_ignore_ascii_case(query)
                || w.path.to_string_lossy().eq_ignore_ascii_case(query)
                || w.path
                    .file_name()
                    .map(|n| n.to_string_lossy().eq_ignore_ascii_case(query))
                    .unwrap_or(false)
        })
        .ok_or_else(|| format!("no window matching {query:?}"))?;
    let mut styles = border_styles().lock().unwrap_or_else(|e| e.into_inner());
    let msg = if want && !w.borderless {
        let target = border_fill_target(&monitors(), &w.display, w.hwnd);
        let before = display_core::window_style::strip(w.hwnd, target)?;
        styles.insert(w.hwnd, before);
        format!("borderless {}", w.title)
    } else if !want && w.borderless {
        match styles.remove(&w.hwnd) {
            Some(before) => display_core::window_style::restore(w.hwnd, before)?,
            // Another process (or an earlier run) stripped it: we have no
            // saved frame, so put a plain caption frame back.
            None => display_core::window_style::reframe(w.hwnd)?,
        }
        format!("framed {}", w.title)
    } else {
        format!("{} already {}", w.title, if want { "borderless" } else { "framed" })
    };
    log_info!("borderless: {msg}");
    Ok(msg)
}

/// Update the desktop-chrome block on disk and mirror it into the UI.
fn desktop_chrome_update(
    s: &mut State,
    f: impl FnOnce(&mut settings::DesktopChromeSettings),
) {
    let mut st = settings::load().0;
    let mut dc = st.desktop_chrome.take().unwrap_or_default();
    f(&mut dc);
    st.desktop_chrome = Some(dc.clone());
    if let Err(e) = settings::save(&st) {
        log_error!("saving desktop chrome: {e}");
        s.dc_msg = format!("saving: {e}");
        return;
    }
    s.desktop_chrome = Some(dc);
}

/// Force desktop icons to `want` by toggling when the live state differs
/// (the shell has only a toggle command). Returns the resulting hidden state.
fn dc_set_icons(want: Option<bool>) -> Result<bool, String> {
    let live = display_core::desktop_chrome::icons_hidden().unwrap_or(false);
    display_core::desktop_chrome::set_desktop_icons(want.unwrap_or(!live))
}

/// Parse an on/off/toggle argument against the current state.
fn dc_parse_switch(arg: Option<&str>, current: bool) -> Result<bool, String> {
    match arg.map(|a| a.to_ascii_lowercase()).as_deref() {
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        Some("toggle") => Ok(!current),
        _ => Err("expected on|off|toggle".into()),
    }
}

/// `sudare desktop-chrome ...`. The watcher runs only inside the tray process;
/// the CLI applies the shell state itself and persists the same settings.
fn run_desktop_chrome_cli(args: &[String]) -> Result<(), String> {
    let mut st = settings::load().0;
    let cmd = args.first().map(String::as_str).unwrap_or("status");
    if cmd == "status" || cmd == "--json" {
        let dc = st.desktop_chrome.clone().unwrap_or_default();
        let icons_live = display_core::desktop_chrome::icons_hidden();
        let autohide_live = display_core::desktop_chrome::taskbar_autohide();
        if args.iter().any(|a| a == "--json") {
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "enabled": dc.enabled,
                    "doubleClickIcons": dc.double_click_icons,
                    "iconsHidden": icons_live.or(Some(dc.icons_hidden)),
                    "taskbarAutohide": autohide_live || dc.taskbar_autohide,
                }))
                .unwrap_or_default()
            );
        } else {
            println!("enabled: {}", dc.enabled);
            println!("double-click icons: {}", dc.double_click_icons);
            println!(
                "desktop icons: {}",
                match icons_live {
                    Some(true) => "hidden",
                    Some(false) => "shown",
                    None => "unknown",
                }
            );
            println!("taskbar auto-hide: {}", autohide_live);
        }
        return Ok(());
    }
    let dc = st.desktop_chrome.take().unwrap_or_default();
    let mut dc = dc;
    match cmd {
        "icons" => {
            let want = dc_parse_switch(args.get(1).map(String::as_str), dc.icons_hidden)?;
            let hidden = dc_set_icons(Some(want))?;
            dc.icons_hidden = hidden;
            dc.enabled = true;
            st.desktop_chrome = Some(dc);
            settings::save(&st).map_err(|e| e.to_string())?;
            println!("desktop icons {}", if hidden { "hidden" } else { "shown" });
        }
        "taskbar-autohide" => {
            let want = dc_parse_switch(args.get(1).map(String::as_str), dc.taskbar_autohide)?;
            let now = display_core::desktop_chrome::set_taskbar_autohide(want)?;
            dc.taskbar_autohide = now;
            dc.enabled = true;
            st.desktop_chrome = Some(dc);
            settings::save(&st).map_err(|e| e.to_string())?;
            println!("taskbar auto-hide {}", if now { "on" } else { "off" });
        }
        // Linked action: hide icons + auto-hide taskbar (or show both) in one
        // call. The two toggles stay independent; this is the convenience.
        "both" => {
            let current = dc.icons_hidden && dc.taskbar_autohide;
            let want = dc_parse_switch(args.get(1).map(String::as_str), current)?;
            let hidden = dc_set_icons(Some(want))?;
            let now = display_core::desktop_chrome::set_taskbar_autohide(want)?;
            dc.icons_hidden = hidden;
            dc.taskbar_autohide = now;
            dc.enabled = true;
            st.desktop_chrome = Some(dc);
            settings::save(&st).map_err(|e| e.to_string())?;
            println!(
                "desktop icons {} + taskbar auto-hide {}",
                if hidden { "hidden" } else { "shown" },
                if now { "on" } else { "off" }
            );
        }
        other => return Err(format!("unknown desktop-chrome command {other:?}")),
    }
    Ok(())
}

/// `sudare assign ...`.
fn run_assign_cli(args: &[String]) -> Result<(), String> {
        if args.is_empty() || args[0] == "list" {
        let (st, _) = settings::load();
        let ad = st.app_display.unwrap_or_default();
        println!("enabled: {}", ad.enabled);
        if ad.rules.is_empty() {
            println!("no rules");
        }
        for r in &ad.rules {
            println!(
                "  {}{} -> {} ({}){}",
                r.exe,
                if r.title_contains.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", r.title_contains)
                },
                r.monitor_name,
                r.placement,
                if r.ignore { " (ignore when detached)" } else { "" }
            );
        }
        return Ok(());
    }
    if args[0] == "remove" {
        let q = args.get(1).ok_or("usage: sudare assign remove <exe>")?;
        let mut st = settings::load().0;
        let mut ad = st.app_display.take().unwrap_or_default();
        ad.rules.retain(|r| !r.exe.eq_ignore_ascii_case(q));
        st.app_display = Some(ad);
        settings::save(&st).map_err(|e| e.to_string())?;
        println!("removed {q}");
        return Ok(());
    }
    // assign <exe> <monitor> [--placement ...]
    let exe = args[0].clone();
    let mon_q = args.get(1).ok_or("usage: sudare assign <exe> <monitor-index|stable-id>")?;
    let mut placement = "keep".to_string();
    let mut i = 2;
    while i < args.len() {
        if args[i] == "--placement" {
            placement = args.get(i + 1).cloned().unwrap_or_default();
            i += 2;
        } else {
            i += 1;
        }
    }
    if display_core::window_place::Placement::parse(&placement).is_none() {
        return Err(format!("bad placement {placement:?}"));
    }
    let ms = display_core::monitors();
    let m = if let Ok(idx) = mon_q.parse::<usize>() {
        ms.get(idx.saturating_sub(1))
            .ok_or_else(|| format!("no monitor {idx}"))?
    } else {
        ms.iter()
            .find(|m| m.stable_id.eq_ignore_ascii_case(mon_q) || m.id.eq_ignore_ascii_case(mon_q) || m.name.eq_ignore_ascii_case(mon_q))
            .ok_or_else(|| format!("no monitor {mon_q:?}"))?
    };
    let mut st = settings::load().0;
    let mut ad = st.app_display.take().unwrap_or_default();
    ad.enabled = true;
    ad.rules.retain(|r| !r.exe.eq_ignore_ascii_case(&exe));
    ad.rules.push(settings::AppDisplayRuleEntry {
        exe: exe.clone(),
        title_contains: String::new(),
        monitor: m.stable_id.clone(),
        monitor_name: if m.name.is_empty() { m.id.clone() } else { m.name.clone() },
        placement,
        ignore: true,
    });
    st.app_display = Some(ad);
    settings::save(&st).map_err(|e| e.to_string())?;
    println!("assigned {} to {}", exe, m.stable_id);
    Ok(())
}

/// `sudare borderless [toggle|status|--json|on <exe>|off <exe>]`.
fn run_borderless_cli(args: &[String]) -> Result<(), String> {
    let st = settings::load().0;
    let bl = st.borderless.clone().unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("toggle") | None => {
            println!("{}", borderless_toggle(&st));
            Ok(())
        }
        Some("status") | Some("--json") => {
            let windows: Vec<_> = display_core::window_style::enumerate_windows()
                .into_iter()
                .filter(|w| w.borderless)
                .collect();
            if args.first().map(String::as_str) == Some("--json") {
                let chord = hotkey_bindings(&st)
                    .into_iter()
                    .find(|(n, _)| n == "borderless")
                    .map(|(_, c)| c.to_string());
                let v = serde_json::json!({
                    "enabled": bl.enabled,
                    "shortcut": chord,
                    "rules": bl.rules.iter().map(|r| serde_json::json!({
                        "path": r.path, "title": r.title, "kind": r.kind,
                        "display": r.display,
                    })).collect::<Vec<_>>(),
                    "windows": windows.iter().map(|w| serde_json::json!({
                        "hwnd": w.hwnd, "title": w.title,
                        "path": w.path.to_string_lossy(), "display": w.display,
                    })).collect::<Vec<_>>(),
                });
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                println!("borderless: {}", if bl.enabled { "on" } else { "off" });
                    println!("rules ({}):", bl.rules.len());
                for r in &bl.rules {
                    println!(
                        "  [{}] {}{}",
                        r.kind,
                        r.path,
                        if r.title.is_empty() { String::new() } else { format!(" title={:?}", r.title) }
                    );
                }
                println!("borderless windows ({}):", windows.len());
                for w in &windows {
                    println!("  0x{:x} {} ({})", w.hwnd, w.title, w.display);
                }
            }
            Ok(())
        }
        Some(kind @ ("on" | "off")) => {
            let want = kind == "on";
            let q = args
                .get(1)
                .ok_or("borderless on|off needs an exe name, path or window title")?;
            println!("{}", borderless_by_query(q, want)?);
            Ok(())
        }
        Some(other) => Err(format!(
            "borderless: want toggle|status|--json|on <exe>|off <exe>, got {other:?}"
        )),
    }
}

/// Apply the scale picked in the monitor settings dialog (live, no sign-in).
/// The select stages a percentage in `dlg_scale`; Apply writes it, then the
/// refreshed monitors read back the new live value.
fn apply_dialog_scale(s: &mut State) {
    if locked_by_confirm(s) {
        return;
    }
    let Some(m) = s.monitors.get(s.selected).cloned() else { return };
    let Some(pct) = s.dlg_scale else {
        s.apply_msg = "pick a scale first".to_string();
        return;
    };
    match set_scale_live_of(&m.id, pct) {
        Ok(()) => {
            s.dlg_scale = Some(pct);
            s.apply_msg = format!("scale {pct}% applied on {}", m.id);
            if fixture_enabled() {
                if let Some(mm) = s.monitors.get_mut(s.selected) {
                    mm.scale_percent = Some(pct);
                }
            } else {
                reload_monitors_keep_selection(s);
            }
        }
        Err(e) => s.apply_msg = format!("scale: {e}"),
    }
}

/// Apply one of the four orientations from the dialog's segmented control.
/// A rotation can turn the panel away from the pointer, so it arms the same
/// keep/revert countdown as a profile apply: unkept, it goes back to the
/// orientation the display had. The previous orientation is captured from the
/// live list, not from a cached dialog value.
fn apply_dialog_rotation(s: &mut State, index: usize, tx: &mut Tx) {
    if locked_by_confirm(s) {
        return;
    }
    let Some(m) = s.monitors.get(s.selected).cloned() else { return };
    let Some(rot) = display_core::Rotation::from_degrees(index as u32 * 90) else {
        return;
    };
    if m.rotation == Some(rot) {
        return;
    }
    let previous = m.rotation.unwrap_or(display_core::Rotation::Landscape);
    match set_rotation_of(&m.id, rot) {
        Ok(()) => {
            s.apply_msg = format!("{} rotated to {}", m.id, rot.label());
            if fixture_enabled() {
                if let Some(mm) = s.monitors.get_mut(s.selected) {
                    mm.rotation = Some(rot);
                }
            } else {
                reload_monitors_keep_selection(s);
            }
            s.confirm = Some(Confirm {
                name: format!("rotation of {}", m.id),
                kind: ConfirmKind::Rotation { monitor_id: m.id.clone(), previous },
                deadline: tx.clock() + CONFIRM_SECS as f64,
                left: CONFIRM_SECS,
            });
            tx.set_document_edited(true);
            tx.wake_after(std::time::Duration::from_secs(1));
        }
        Err(e) => s.apply_msg = format!("rotation: {e}"),
    }
}

fn refresh_selected_monitor(s: &mut State) {
    use std::sync::atomic::Ordering;
    let id = s.monitors.get(s.selected).map(|m| m.id.clone());
    s.mode_idx = s
        .monitors
        .get(s.selected)
        .and_then(|m| {
            let cur = m.current?;
            m.modes.iter().position(|x| *x == cur)
        })
        .unwrap_or(0);
    // The DDC reads take seconds on some panels and run on a worker thread so
    // picking a monitor updates the window at once; `poll` fills the values in.
    s.brightness = None;
    s.contrast = None;
    s.volume = None;
    s.input_src = None;
    s.color_temp = None;
    s.power_state = None;
    let Some(id) = id else {
        s.controls_loading = false;
        return;
    };
    s.controls_loading = true;
    let seq = CONTROLS_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    CONTROLS_IN_FLIGHT.fetch_add(1, Ordering::SeqCst);
    let worker_id = id.clone();
    std::thread::spawn(move || {
        let c = Controls {
            brightness: brightness_of(&worker_id),
            contrast: contrast_of(&worker_id),
            volume: vcp_of(&worker_id, display_core::vcp::VOLUME),
            input_src: vcp_of(&worker_id, display_core::vcp::INPUT_SOURCE),
            color_temp: vcp_of(&worker_id, display_core::vcp::COLOR_TEMPERATURE),
            power_state: vcp_of(&worker_id, display_core::vcp::POWER_STATE),
        };
        if let Ok(mut g) = CONTROLS_RESULT.lock() {
            *g = Some((seq, worker_id, c));
        }
        CONTROLS_IN_FLIGHT.fetch_sub(1, Ordering::SeqCst);
    });
}

/// A display-change event (a monitor turned on or off, resolution changed):
/// the topology in `State` is stale from whenever the app last looked, so
/// re-enumerate and re-read the selected monitor's controls before counting.
/// Re-enumerate the topology, keeping the selected monitor (by stable id) and
/// re-reading its controls. Used after any action that changes the topology.
fn reload_monitors_keep_selection(s: &mut State) {
    let prev_id = s.monitors.get(s.selected).map(|m| m.stable_id.clone());
    s.detached = known_monitors().into_iter().filter(|k| !k.active).collect();
    s.monitors = ordered_monitors();
    s.selected = prev_id
        .and_then(|id| s.monitors.iter().position(|m| m.stable_id == id))
        .unwrap_or_else(|| s.selected.min(s.monitors.len().saturating_sub(1)));
    refresh_selected_monitor(s);
}

fn note_display_change(s: &mut State) -> bool {
    // A topology change invalidates any draft: its coordinates were relative
    // to a layout that no longer exists.
    s.draft_pos.clear();
    s.arrange_drag = None;
    reload_monitors_keep_selection(s);
    s.changes += 1;
    s.mode = mode_summary();
    if s.show_on_change {
        s.revealed += 1;
        true
    } else {
        false
    }
}

fn button(
    key: impl Into<String>,
    label: &str,
    p: Paint<'_>,
    f: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    let key = key.into();
    ui::controls::button(p, &key, label, ui::controls::ButtonKind::Secondary, f)
}

/// A staged pick (scale, in the dialog and on the Displays screen) counts
/// only for the monitor it was made on: a control showing another monitor
/// shows that monitor's live value instead.
fn staged_for(staged: Option<u32>, staged_monitor: Option<&str>, monitor_id: &str) -> Option<u32> {
    if staged_monitor == Some(monitor_id) {
        staged
    } else {
        None
    }
}

/// A [`button`] that reads as disabled: `.disabled(true)` alone only marks
/// it for assistive technology (and drops presses/focus) - it does not dim
/// the paint. Kit's own action buttons multiply the layer by 0.5 when
/// disabled (`disabled_dim_alpha`); our hand-rolled button has to ask for
/// the look itself.
fn button_disabled(el: El, disabled: bool) -> El {
    if disabled {
        el.disabled(true).opacity(0.35)
    } else {
        el
    }
}

/// One titled card of rows on the Spaceman rails: a level-2 section label
/// above a raised card of rows, separated by hairlines.
fn section(key: &str, title: &str, p: Paint<'_>, rows: Vec<El>) -> El {
    ui::controls::section(p, &format!("section-{key}"), title, rows)
}

/// A card row holding arbitrary content (a preview, a list, a note) on the
/// card's text rail.
fn pad_row(child: El) -> El {
    col()
        .w_full()
        .px(ui::tokens::METRICS.row_px)
        .py(8.0)
        .child(child)
}

/// A card row holding one action (a button) at the text rail; `col()` would
/// stretch the button to the card's width.
fn action_row(child: El) -> El {
    row()
        .w_full()
        .px(ui::tokens::METRICS.row_px)
        .py(8.0)
        .child(child)
}

/// A Picture row: the control's title and live value on the left, its slider
/// and steppers at the trailing rail (a described `setting_row` with a custom
/// value element).
fn ddc_row(p: Paint<'_>, key: &str, title: &str, value: El, dec: El, slider: El, inc: El) -> El {
    col()
        .key(key)
        .label(title)
        .w_full()
        .px(ui::tokens::METRICS.row_px)
        .py(8.0)
        .gap(6.0)
        .child(
            row()
                .key("copy")
                .gap(8.0)
                .center_y()
                .child(
                    text(title)
                        .font(p.row_title())
                        .color(p.text())
                        .grow(1.0)
                        .shrink(),
                )
                .child(value),
        )
        .child(row().gap(8.0).center_y().child(dec).child(slider).child(inc))
}

/// A row whose label sits in a fixed-width column, so controls line up down
/// the page instead of drifting with the label's length.
/// Store a whole night-light block, save, and refresh the window's copy.
fn nl_save(s: &mut State, nl: nightlight::NightLightSettings) {
    s.night_light = Some(nl.clone());
    let mut st = settings::load().0;
    st.night_light = Some(nl);
    if let Err(e) = settings::save(&st) {
        log_error!("saving night light: {e}");
    }
}

/// Change the night-light block, save, and refresh the window's copy.
fn nl_update(s: &mut State, f: impl FnOnce(&mut nightlight::NightLightSettings)) {
    let mut nl = s
        .night_light
        .clone()
        .unwrap_or_else(nightlight::NightLightSettings::default);
    f(&mut nl);
    // Remember both sides of the schedule editor, so switching between
    // Manual and Location does not throw the other mode's values away.
    match &nl.schedule {
        nightlight::Schedule::Manual { day_time, night_time } => {
            s.nl_manual = (day_time.clone(), night_time.clone())
        }
        nightlight::Schedule::Location { lat, lon } => s.nl_location = (*lat, *lon),
    }
    nl_save(s, nl);
}

/// Step the manual day/night times. The edited pair is kept in the schedule
/// editor's memory and selected as the active schedule, so a press always
/// applies (stepping while Location was selected used to do nothing).
fn nl_step_manual(s: &mut State, key: &str, sign: i32) {
    let (mut day_time, mut night_time) = s.nl_manual.clone();
    let field = if key == "day-time" {
        &mut day_time
    } else {
        &mut night_time
    };
    let fallback = if key == "day-time" { 420.0 } else { 1320.0 };
    let mins = nightlight::NightLightSettings::parse_hhmm(field).unwrap_or(fallback) as i64;
    let next = (mins + sign as i64 * 15).rem_euclid(1440);
    *field = format!("{:02}:{:02}", next / 60, next % 60);
    s.nl_manual = (day_time.clone(), night_time.clone());
    s.nl_day_time_input.text = day_time.clone();
    s.nl_night_time_input.text = night_time.clone();
    nl_update(s, |nl| {
        nl.schedule = nightlight::Schedule::Manual { day_time, night_time }
    });
}

/// Keep the night-light text inputs in sync with the remembered schedule
/// editor state (used after a stepper press or an apply).
fn nl_sync_text_inputs(s: &mut State) {
    s.nl_day_time_input.text = s.nl_manual.0.clone();
    s.nl_night_time_input.text = s.nl_manual.1.clone();
    s.nl_lat_input.text = format!("{:.2}", s.nl_location.0);
    s.nl_lon_input.text = format!("{:.2}", s.nl_location.1);
}

fn nl_apply_manual_text(s: &mut State) {
    let day = s.nl_day_time_input.text.trim().to_string();
    let night = s.nl_night_time_input.text.trim().to_string();
    if nightlight::NightLightSettings::parse_hhmm(&day).is_none()
        || nightlight::NightLightSettings::parse_hhmm(&night).is_none()
    {
        s.apply_msg = "bad time (use HH:MM)".into();
        return;
    }
    s.nl_manual = (day.clone(), night.clone());
    nl_update(s, |nl| {
        nl.schedule = nightlight::Schedule::Manual {
            day_time: day,
            night_time: night,
        }
    });
    s.apply_msg = "manual schedule applied".into();
}

fn nl_apply_location_text(s: &mut State) {
    let lat: f64 = match s.nl_lat_input.text.trim().parse() {
        Ok(v) => v,
        Err(_) => {
            s.apply_msg = "bad latitude".into();
            return;
        }
    };
    let lon: f64 = match s.nl_lon_input.text.trim().parse() {
        Ok(v) => v,
        Err(_) => {
            s.apply_msg = "bad longitude".into();
            return;
        }
    };
    if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        s.apply_msg = "lat/lon out of range".into();
        return;
    }
    s.nl_location = (lat, lon);
    nl_sync_text_inputs(s);
    nl_update(s, |nl| {
        nl.schedule = nightlight::Schedule::Location { lat, lon }
    });
    s.apply_msg = "location schedule applied".into();
}

fn nl_add_whitelist(s: &mut State) {
    let name = s.nl_whitelist_input.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    nl_update(s, |nl| {
        if !nl.whitelist.iter().any(|w| w.eq_ignore_ascii_case(&name)) {
            nl.whitelist.push(name.clone());
        }
    });
    s.nl_whitelist_input = rune::TextEdit::new("");
    s.apply_msg = "whitelist updated".into();
}

fn nl_remove_whitelist(s: &mut State, idx: usize) {
    nl_update(s, |nl| {
        if idx < nl.whitelist.len() {
            nl.whitelist.remove(idx);
        }
    });
    s.apply_msg = "whitelist updated".into();
}

/// One stepper press (sign +/-1) on a night-light field: temperatures step
/// 100 K, brightness 5%, transition 5 min, offset 15 min, times 15 min (wrapped
/// around midnight), poll interval 500 ms. Values clamp to usable ranges.
fn nl_step(nl: &mut nightlight::NightLightSettings, key: &str, sign: i32) {
    let clamp = |v: i64, lo: i64, hi: i64| v.clamp(lo, hi);
    match key {
        "day-k" => nl.day_temperature_k = clamp(nl.day_temperature_k as i64 + sign as i64 * 100, 2000, 6600) as u32,
        "night-k" => nl.night_temperature_k = clamp(nl.night_temperature_k as i64 + sign as i64 * 100, 2000, 6600) as u32,
        "day-pct" => nl.day_brightness = clamp(nl.day_brightness as i64 + sign as i64 * 5, 0, 100) as u32,
        "night-pct" => nl.night_brightness = clamp(nl.night_brightness as i64 + sign as i64 * 5, 0, 100) as u32,
        "transition" => nl.transition_minutes = clamp(nl.transition_minutes as i64 + sign as i64 * 5, 0, 120) as i32,
        "offset" => nl.transition_offset_minutes = clamp(nl.transition_offset_minutes as i64 + sign as i64 * 15, -60, 60) as i32,
        "poll" => nl.gamma_poll_ms = clamp(nl.gamma_poll_ms as i64 + sign as i64 * 500, 0, 10000) as u32,
        _ => {}
    }
}

fn field(p: Paint<'_>, label: &str, control: El) -> El {
    ui::controls::setting_row(p, &format!("field-{label}"), label, None, control)
}

/// An on/off switch: the whole row is the hit target, the track shows state.
fn toggle(
    key: &str,
    label: &str,
    on: bool,
    _t: tok::Theme,
    k: &rune_kit::Kit,
    f: impl Fn(&mut State, &mut Tx) + 'static,
) -> El {
    // Whole-row switch: the row presses and carries role="toggle", the kit
    // Switch inside shows the state (the Spaceman toggle_row).
    ui::controls::toggle_row(ui::paint::Paint::new(k), key, label, None, on, f)
}

/// Move `from` to `to` in place; false when `from` is out of range.
fn reorder(ids: &mut Vec<String>, from: usize, to: usize) -> bool {
    if from >= ids.len() {
        return false;
    }
    let id = ids.remove(from);
    let to = to.min(ids.len());
    ids.insert(to, id);
    true
}

/// Persist one profile's audio priority list (`[]` clears it: leave the
/// audio device alone).
fn save_profile_audio_ids(name: &str, ids: &[String]) -> Result<(), String> {
    let mut st = settings::load().0;
    let entry = st
        .profiles
        .get_mut(name)
        .ok_or_else(|| format!("no profile named {name:?}"))?;
    entry.audio = if ids.is_empty() {
        None
    } else {
        Some(settings::AudioSetting::Many(ids.to_vec()))
    };
    settings::save(&st).map_err(|e| format!("saving settings: {e}"))
}

/// The selected profile's audio priority list: reorder on the grip, remove a
/// row, add any endpoint that is not listed yet, or clear it. The order is the
/// order `apply_profile_to` tries the endpoints in.
fn profile_audio_editor(
    name: &str,
    ids: &[String],
    endpoints: &[display_core::AudioEndpoint],
    sort: &rune_kit::SortableState,
    select: &rune_kit::SelectState,
    _t: tok::Theme,
    k: &rune_kit::Kit,
    overlays: &mut Vec<El>,
) -> El {
    let p = Paint::new(k);
    let muted = p.muted();
    let text_color = p.text();
    let items: Vec<rune_kit::SortableItem> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let label = endpoint_name(endpoints, id);
            let remove_name = name.to_string();
            let remove_id = id.clone();
            let remove = button(
                format!("profile-audio-remove-{i}"),
                "Remove", p,
                move |s, _| {
                    if locked_by_confirm(s) {
                        return;
                    }
                    let mut ids: Vec<String> = s
                        .profiles
                        .iter()
                        .find(|p| p.name == remove_name)
                        .map(|p| p.audio.clone())
                        .unwrap_or_default();
                    ids.retain(|x| x != &remove_id);
                    match save_profile_audio_ids(&remove_name, &ids) {
                        Ok(()) => {
                            reload_profiles(s);
                            s.apply_msg = format!("profile {remove_name} audio: updated");
                        }
                        Err(e) => s.apply_msg = e,
                    }
                },
            );
            rune_kit::SortableItem::with_handle(id.clone(), label.clone(), move |handle| {
                row()
                    .gap(space::S1)
                    .center_y()
                    .child(handle.bind(
                        text("\u{283f}")
                            .font(type_::LABEL)
                            .color(muted)
                            .px(space::S1),
                    ))
                    .child(text(label.clone()).font(type_::BODY).color(text_color).grow(1.0))
                    .child(remove)
            })
        })
        .collect();
    let move_name = name.to_string();
    let list = rune_kit::SortableList::new("profile-audio-list")
        .items(items)
        .scrollable(false)
        .state(sort, |s: &mut State| &mut s.profile_audio_sort)
        .on_move(move |s: &mut State, mv: rune_kit::SortableMove| {
            if mv.is_noop() || locked_by_confirm(s) {
                return;
            }
            let mut ids: Vec<String> = s
                .profiles
                .iter()
                .find(|p| p.name == move_name)
                .map(|p| p.audio.clone())
                .unwrap_or_default();
            if !reorder(&mut ids, mv.from_index, mv.to_index) {
                return;
            }
            match save_profile_audio_ids(&move_name, &ids) {
                Ok(()) => reload_profiles(s),
                Err(e) => s.apply_msg = e,
            }
        })
        .build(k);

    // Endpoints not in the list yet, by name; choosing one appends it.
    let addable: Vec<String> = ordered_visible_audio_endpoints()
        .into_iter()
        .filter(|e| !ids.contains(&e.id))
        .map(|e| e.name)
        .collect();
    let add_name = name.to_string();
    let add = if addable.is_empty() {
        el().h(0.0)
    } else {
        rune_kit::Select::new("profile-audio-add", &addable)
            .placeholder("Add output")
            .width(220.0)
            .open_state(select, |s: &mut State| &mut s.profile_audio_select)
            .on_choose(move |s: &mut State, label: &str, _tx: &mut Tx| {
                if locked_by_confirm(s) {
                    return;
                }
                let Some(id) = s
                    .audio_endpoints
                    .iter()
                    .find(|e| e.name == label)
                    .map(|e| e.id.clone())
                else {
                    return;
                };
                let mut ids: Vec<String> = s
                    .profiles
                    .iter()
                    .find(|p| p.name == add_name)
                    .map(|p| p.audio.clone())
                    .unwrap_or_default();
                ids.push(id);
                match save_profile_audio_ids(&add_name, &ids) {
                    Ok(()) => reload_profiles(s),
                    Err(e) => s.apply_msg = e,
                }
            })
            .build(k, overlays)
    };
    let clear_name = name.to_string();
    let clear = button("profile-audio-clear", "Clear", p, move |s, _| {
        if locked_by_confirm(s) {
            return;
        }
        match save_profile_audio_ids(&clear_name, &[]) {
            Ok(()) => {
                reload_profiles(s);
                s.apply_msg = format!("profile {clear_name} audio: leave unchanged");
            }
            Err(e) => s.apply_msg = e,
        }
    });

    col()
        .key("profile-audio")
        .gap(space::S2)
        .child(
            text("Audio priority (top wins)")
                .key("profile-audio-title")
                .font(type_::LABEL)
                .color(p.muted()),
        )
        .child(list)
        .child(
            row()
                .key("profile-audio-actions")
                .gap(space::S2)
                .center_y()
                .child(add)
                .child(clear),
        )
}

/// A horizontal 0..=max slider on the kit's accessible slider. The shown value
/// follows the pointer on every move; hardware writes are throttled during the
/// drag and always happen once on release, each off the UI thread.
fn slider(key: &str, knob: Knob, value: Option<u32>, max: u32, k: &rune_kit::Kit) -> El {
    slider_w(key, knob, value, max, k, 200.0)
}

/// [`slider`] at an explicit width, for rows that share space with buttons.
fn slider_w(key: &str, knob: Knob, value: Option<u32>, max: u32, k: &rune_kit::Kit, w: f32) -> El {
    let slider = rune_kit::Slider::new(format!("{key}-track"), value.unwrap_or(0) as f32)
        .range(0.0..=max as f32)
        .step(1.0)
        .knobless()
        .width(w)
        .label(knob.label())
        .hide_label()
        .value_text(
            value
                .map(|v| format!("{v}/{max}"))
                .unwrap_or_else(|| "unavailable".into()),
        )
        .on_change_tx(move |s: &mut State, v: f32, done: bool, tx: &mut Tx| {
            let v = v.round() as u32;
            if done {
                s.drag = None;
                commit_knob(s, knob, v, tx);
                return;
            }
            // Live apply, like the pointer: at most one queued write per
            // LIVE_WRITE_SECS. The write is on a worker thread, so this never
            // holds up the knob.
            let now = tx.clock();
            let last = s.drag.map_or(now, |ds| ds.last);
            let due = now - last >= LIVE_WRITE_SECS;
            s.drag = Some(DragState { knob, value: v, last: if due { now } else { last } });
            if due {
                commit_knob(s, knob, v, tx);
            }
        })
        // A cancelled drag (Escape, lost pointer) restores the old value; it
        // must not write that restored value to the hardware.
        .on_cancel(|s: &mut State| s.drag = None)
        .build(k);
    if value.is_none() {
        // A tooltip says why it does nothing; the row still shows the slider
        // so the layout does not jump between monitors.
        return slider.help("This monitor reports no DDC/CI control for this setting");
    }
    slider
}

/// Display label for a shortcut action id (for conflict messages).
fn action_label(actions: &[shortcuts::Action], id: &str) -> String {
    actions
        .iter()
        .find(|a| a.id == id)
        .map(|a| a.label.clone())
        .unwrap_or_else(|| id.to_string())
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    // The user's preference, on top of the OS setting Rune already reads.
    cx.reduced_motion(s.reduce_motion);
    let dark = match s.theme {
        theme::ThemePref::Schedule => {
            s.theme_resolved_dark
                .unwrap_or_else(|| s.night_light.as_ref().map(nightlight::theme_is_dark).unwrap_or(cx.system_dark()))
        }
        other => other.dark(cx.system_dark()),
    };
    let t = tok::theme(dark);
    let k = theme::kit(dark, s.accent);
    let p = Paint::new(&k);
    // Kit overlays (select popups, dialogs, toasts) mount here.
    let mut overlays: Vec<El> = Vec::new();
    // A slider shows the in-flight drag value, else the live one.
    let shown = |knob: Knob, current: Option<u32>| match &s.drag {
        Some(d) if d.knob == knob => Some(d.value),
        _ => current,
    };
    // Modes of the selected monitor, cloned so the row closures can be 'static.
    let modes: Vec<display_core::Mode> = s
        .monitors
        .get(s.selected)
        .map(|m| m.modes.clone())
        .unwrap_or_default();

    // Displays: one sortable list row each, the selected one highlighted, with
    // an HDR marker. Drag (or keyboard reorder) on the grip persists the order;
    // the rest of the row selects the monitor.
    let display_items: Vec<rune_kit::SortableItem> = s
        .monitors
        .iter()
        .enumerate()
        .map(|(i, m)| {
            // Number and primary marker are always shown, not only on the
            // selected row: "1 ● Primary ..." / "2 ○ Second ...".
            let label = format!("{} {}", i + 1, monitor_label(m));
            let active = i == s.selected;
            // The label already carries the HDR/SDR marker (monitor_label).
            let list_row = rune_kit::ListRow::new(label.clone())
                .key(format!("mon-{i}"))
                .selected(active)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    s.selected = i;
                    s.apply_msg.clear();
                    refresh_selected_monitor(s);
                })
                .build(&k);
            let handle_color = p.muted();
            let settings = button(format!("mon-settings-{i}"), "Settings", p, move |s, _| {
                s.selected = i;
                s.apply_msg.clear();
                refresh_selected_monitor(s);
                s.pending_action = Some(PendingAction::MonitorSettings { index: i });
            });
            rune_kit::SortableItem::with_handle(m.stable_id.clone(), label, move |handle| {
                row().w_full().gap(space::S1).center_y()
                    .child(handle.bind(
                        text("\u{283f}").font(type_::LABEL).color(handle_color).px(space::S1),
                    ))
                    .child(col().key("mon-row-label").grow(1.0).min_w(0.0).child(list_row))
                    .child(settings)
            })
        })
        .collect();
    let display_list = rune_kit::SortableList::new("displays")
        .items(display_items)
        .scrollable(false)
        .state(&s.display_sort, |s: &mut State| &mut s.display_sort)
        .on_move(|s: &mut State, mv: rune_kit::SortableMove| {
            if mv.is_noop() {
                return;
            }
            let selected_id = s.monitors.get(s.selected).map(|m| m.stable_id.clone());
            let item = s.monitors.remove(mv.from_index);
            let to = mv.to_index.min(s.monitors.len());
            s.monitors.insert(to, item);
            if let Some(id) = selected_id
                && let Some(i) = s.monitors.iter().position(|m| m.stable_id == id)
            {
                s.selected = i;
            }
            let order: Vec<String> = s.monitors.iter().map(|m| m.stable_id.clone()).collect();
            let mut st = settings::load().0;
            st.display_order = order;
            if let Err(e) = settings::save(&st) {
                log_error!("saving display order: {e}");
            }
        })
        .build(&k);

    let mut shortcut_view = s.shortcuts.clone();
    shortcut_view.refresh(
        s.profiles.iter().map(|p| p.name.clone()),
        s.night_light.is_some(),
        s.borderless.as_ref().map(|b| b.enabled).unwrap_or(false),
    );
    let taken: Vec<(String, display_core::Chord)> = shortcut_view.registrations();
    let conflicts = shortcut_view.conflicts();
    let mut chord_rows: Vec<El> = vec![
        toggle(
            "shortcuts-defaults",
            "Use defaults",
            shortcut_view.defaults,
            t,
            &k,
            |s, _| {
                s.shortcuts.defaults = !s.shortcuts.defaults;
                save_settings(s);
                reregister_hotkeys(s);
                s.hotkey_msg = format!(
                    "defaults {}",
                    if s.shortcuts.defaults { "on" } else { "off" }
                );
            },
        ),
        pad_row(
            text("Click a recorder, then press a chord. Backspace clears it; Esc cancels.")
                .key("shortcuts-hint")
                .font(p.description())
                .color(p.muted())
                .wrap(),
        ),
        pad_row(
            text(format!(
                "{} shortcut(s){}",
                shortcut_view.registrations().len(),
                if conflicts.is_empty() {
                    String::new()
                } else {
                    format!(
                        " - {} conflict(s): {}",
                        conflicts.len(),
                        conflicts
                            .iter()
                            .map(|c| format!("{} on {}", c.actions.join(" + "), c.chord))
                            .collect::<Vec<_>>()
                            .join("; ")
                    )
                }
            ))
            .key("shortcuts-summary")
            .font(type_::LABEL)
            .color(if conflicts.is_empty() { p.muted() } else { p.text() })
            .wrap(),
        ),
    ];
    // One collapsible per group: Window/Displays open (they are the reserved
    // chords people actually use), Night light and Profiles closed until
    // asked for, so the settings page stays scannable.
    let mut group_rows: std::collections::BTreeMap<shortcuts::Group, Vec<El>> =
        std::collections::BTreeMap::new();
    for (i, action) in shortcut_view.actions.iter().enumerate() {
        let explicit = shortcut_view.bindings.contains_key(&action.id);
        // An unbound, inactive night-light action has nothing to show: its
        // rows appear once the feature is on or a chord is saved.
        if action.group == shortcuts::Group::NightLight && !action.enabled && !explicit {
            continue;
        }
        let change_name = action.id.clone();
        let reset_name = action.id.clone();
        let change_label = action.label.clone();
        let msg_label = change_label.clone();
        let reset_label = change_label.clone();
        let fallback = rune_kit::ShortcutRecorderState::new(
            shortcut_view.chord(&action.id).and_then(|c| rune_shortcut(&c)),
        );
        let recorder = s.chord_recorders.get(&action.id).unwrap_or(&fallback);
        let access_name = action.id.clone();
        let taken = taken.clone();
        let conflict_here = conflicts
            .iter()
            .any(|c| c.actions.iter().any(|id| id == &action.id));
        let action_labels: std::collections::HashMap<String, String> = shortcut_view
            .actions
            .iter()
            .map(|a| (a.id.clone(), a.label.clone()))
            .collect();
        // The row's control: the recorder, a quiet Reset (only when the
        // binding differs from the built-in default — its presence is the
        // "custom" cue, so no state word sits beside the row), and a danger
        // note naming the action a chord conflicts with.
        let mut control = row()
            .gap(space::S2)
            .center_y()
            .child(
                rune_kit::ShortcutRecorder::new(
                    format!("chord-edit-{i}"),
                    recorder,
                    move |s: &mut State| {
                        s.chord_recorders.entry(access_name.clone()).or_default()
                    },
                )
                .label(format!("{change_label} shortcut"))
                .width(220.0)
                .disabled(!action.enabled)
                .on_change(
                    move |s: &mut State, shortcut: Option<&rune::Shortcut>, _tx: &mut Tx| {
                        let Some(shortcut) = shortcut else {
                            // Backspace means "no shortcut", not "fall back to the
                            // default": an explicit null survives the defaults toggle.
                            s.shortcuts.clear(&change_name);
                            save_settings(s);
                            reregister_hotkeys(s);
                            s.hotkey_msg = format!("{msg_label}: cleared");
                            return Ok(());
                        };
                        let text = shortcut.to_string();
                        match display_core::parse_chord(&text) {
                            Some(chord) => {
                                if let Some((other, _)) = taken
                                    .iter()
                                    .find(|(id, c)| id != &change_name && *c == chord)
                                {
                                    let other_label = action_labels
                                        .get(other)
                                        .cloned()
                                        .unwrap_or_else(|| other.clone());
                                    return Err(rune::ShortcutError::InvalidAccelerator(
                                        format!("{chord} is already bound to {other_label}"),
                                    ));
                                }
                                s.shortcuts.set(&change_name, Some(chord));
                                save_settings(s);
                                reregister_hotkeys(s);
                                s.hotkey_msg = format!("{msg_label}: {chord} saved");
                                Ok(())
                            }
                            None => Err(rune::ShortcutError::InvalidAccelerator(format!(
                                "{text}: use a modifier + key, e.g. ctrl+alt+l"
                            ))),
                        }
                    },
                )
                .build(&k),
            );
        if explicit {
            control = control.child(ui::controls::quiet_button(
                p,
                &format!("chord-reset-{i}"),
                "Reset",
                move |s: &mut State, _| {
                    s.shortcuts.reset(&reset_name);
                    save_settings(s);
                    reregister_hotkeys(s);
                    s.hotkey_msg = format!("{reset_label}: back to its default");
                },
            ));
        }
        if conflict_here {
            let others: Vec<String> = conflicts
                .iter()
                .flat_map(|c| c.actions.iter())
                .filter(|id| *id != &action.id)
                .map(|id| action_label(&shortcut_view.actions, id))
                .collect();
            control = control.child(
                text(if others.is_empty() {
                    "conflict".to_string()
                } else {
                    format!("conflicts with {}", others.join(", "))
                })
                .key(format!("chord-conflict-{i}"))
                .font(p.description())
                .color(p.danger())
                .wrap(),
            );
        }
        group_rows.entry(action.group).or_default().push(field(p, &change_label, control));
    }
    let group_order = [
        shortcuts::Group::Window,
        shortcuts::Group::Displays,
        shortcuts::Group::NightLight,
        shortcuts::Group::Profiles,
    ];
    for group in group_order {
        let Some(rows) = group_rows.remove(&group) else {
            continue;
        };
        let open = *s.shortcut_groups_open.get(&group).unwrap_or(&matches!(
            group,
            shortcuts::Group::Window | shortcuts::Group::Displays
        ));
        let count = rows.len();
        chord_rows.push(pad_row(
            rune_kit::Collapsible::new(format!("{} ({count})", group.label()), open)
                .key(format!("shortcuts-group-{}", group.label()))
                .arrow_always()
                .on_toggle(move |s: &mut State| {
                    let entry = s.shortcut_groups_open.entry(group).or_insert(matches!(
                        group,
                        shortcuts::Group::Window | shortcuts::Group::Displays
                    ));
                    *entry = !*entry;
                })
                .child(col().gap(space::S2).children(rows))
                .build(&k),
        ));
    }

    // Profiles: a selectable list on top, the selected one's actions and
    // editors below (one profile at a time, so one editor state is enough).
    let profile_sel = s.profile_sel.min(s.profiles.len().saturating_sub(1));
    // While a revert is pending, profile edits are refused (see
    // `locked_by_confirm`); the buttons read as disabled to match.
    let locked = s.confirm.is_some() || s.profile_busy;
    let profile_list: Vec<El> = if s.profiles.is_empty() {
        vec![
            text("No saved profiles yet — arrange the displays, then save the setup below")
                .key("profiles-empty")
                .font(type_::LABEL)
                .color(p.muted())
                .wrap(),
        ]
    } else {
        s.profiles
            .iter()
            .enumerate()
            .map(|(i, p)| {
                rune_kit::ListRow::new(p.name.clone())
                    .key(format!("profile-{i}"))
                    .selected(i == profile_sel)
                    .on_press(move |s: &mut State, _tx: &mut Tx| s.profile_sel = i)
                    .build(&k)
            })
            .collect()
    };
    let profile_detail: Vec<El> = match s.profiles.get(profile_sel) {
        None => Vec::new(),
        Some(prof) => {
            let name = prof.name.clone();
            let ignore = prof.ignore_missing;
            let apply_name = name.clone();
            let delete_name = name.clone();
            let ignore_name = name.clone();
            vec![
                ui::controls::row_frame("profile-detail", false)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(name.clone())
                            .key("profile-name")
                            .font(type_::BODY)
                            .color(p.text()),
                    )
                    .child(rune::spacer())
                    .child(button_disabled(
                        button("profile-apply", "Apply", p, move |s, tx| {
                            if locked_by_confirm(s) {
                                return;
                            }
                            match s.profiles.iter().position(|p| p.name == apply_name) {
                                Some(i) => apply_profile_ui(s, tx, i),
                                None => s.apply_msg = format!("no profile named {apply_name:?}"),
                            }
                        }),
                        locked,
                    ))
                    .child(button_disabled(
                        button("profile-delete", "Delete", p, move |s, _| {
                            if locked_by_confirm(s) {
                                return;
                            }
                            s.pending_action = Some(PendingAction::DeleteProfile {
                                name: delete_name.clone(),
                            });
                        }),
                        locked,
                    )),
                toggle("profile-ignore", "Ignore missing", ignore, t, &k, move |s, _| {
                    if locked_by_confirm(s) {
                        return;
                    }
                    match set_ignore_missing(&ignore_name, !ignore) {
                        Ok(()) => {
                            reload_profiles(s);
                            s.apply_msg = format!(
                                "profile {ignore_name}: ignore-missing {}",
                                if !ignore { "on" } else { "off" }
                            );
                        }
                        Err(e) => s.apply_msg = e,
                    }
                }),
                pad_row(profile_audio_editor(
                    &name,
                    &prof.audio,
                    &s.audio_endpoints,
                    &s.profile_audio_sort,
                    &s.profile_audio_select,
                    t,
                    &k,
                    &mut overlays,
                )),
                pad_row(
                    text(format!(
                        "Shortcut: profile.{} - edit it in Shortcuts.",
                        name
                    ))
                    .key("profile-shortcut-link")
                    .font(type_::LABEL)
                    .color(p.muted())
                    .wrap(),
                ),
            ]
        }
    };
    let mut profile_rows: Vec<El> = Vec::new();
    profile_rows.push(pad_row(
        text(format!("{} saved", s.profiles.len()))
            .key("profiles-count")
            .font(p.description())
            .color(p.muted()),
    ));
    profile_rows.extend(profile_list.into_iter().map(pad_row));
    profile_rows.extend(profile_detail);
    profile_rows.push(ui::controls::setting_row(
        p,
        "profile-save-row",
        "New profile name",
        None,
        row()
            .gap(8.0)
            .center_y()
            .child(
                rune_kit::TextInput::new(&s.new_profile)
                    .label("New profile name")
                    .placeholder("New profile name")
                    .on_edit(|s: &mut State| &mut s.new_profile)
                    .build(&k),
            )
            .child(button("profile-save", "Save current setup", p, |s, _| {
                if locked_by_confirm(s) {
                    return;
                }
                let name = s.new_profile.text.trim().to_string();
                if name.is_empty() {
                    s.apply_msg = "type a profile name first".to_string();
                    return;
                }
                match save_named_profile(&name) {
                    Ok(()) => {
                        s.new_profile = rune::TextEdit::new("");
                        reload_profiles(s);
                        s.apply_msg = format!("saved profile {name}");
                    }
                    Err(e) => s.apply_msg = e,
                }
            })),
    ));
    // The countdown itself lives in the confirm toast.
    if let Some(c) = &s.confirm {
        profile_rows.push(pad_row(
            text(format!("keeping {}? see the countdown below", c.name))
                .key("profiles")
                .font(p.description())
                .color(p.muted()),
        ));
    }

    // Diagnostics: hidden unless asked for.
    let detail_rows: Vec<El> = if s.details_open {
        vec![
            text(format!("mode: {}", s.mode))
                .key("mode")
                .font(type_::BODY)
                .color(p.muted())
                .wrap(),
            text(format!(
                "display changes: {} (revealed without focus: {})",
                s.changes, s.revealed
            ))
            .key("changes")
            .font(type_::BODY)
            .color(p.muted())
            .wrap(),
            text(format!(
                "settings: source={} showUIOnMonitorChange={} shortcut={} autostart={} pinned={}",
                s.source, s.show_on_change, s.shortcut, s.login_on, s.pinned
            ))
            .key("settings")
            .font(type_::BODY)
            .color(p.muted())
            .wrap(),
            text(if s.hotkey_status.is_empty() {
                "hotkeys: off (fixture/headless) or none registered".to_string()
            } else {
                format!("hotkeys: {}", s.hotkey_status)
            })
            .key("hotkeys")
            .font(type_::BODY)
            .color(p.muted())
            .wrap(),
        ]
    } else {
        Vec::new()
    };

    // Everything that scrolls.
    // Disclosure instead of a boolean toggle row: the header is the control,
    // the rows are its content (empty while closed, rebuilt on open).
    let details = detail_rows
        .into_iter()
        .fold(
            rune_kit::Collapsible::new("Details", s.details_open)
                .key("details")
                .on_toggle(|s: &mut State| s.details_open = !s.details_open),
            |list, row| list.child(row),
        )
        .build(&k);
    // Appearance: the preference drives both the content and the native
    // chrome; the accent row only tints the tokens we own.
    let theme_row = ui::controls::setting_row(
        p,
        "theme-row",
        "Theme",
        None,
        rune_kit::SegmentedControl::new(
            &theme::APPEARANCES.map(theme::ThemePref::label),
            Some(s.theme.index()),
        )
        .key("theme-seg")
        .label("Theme")
        .fit()
        .on_pick(|s: &mut State, index: usize, tx: &mut Tx| {
            s.theme = theme::ThemePref::from_index(index);
            save_settings(s);
            let scheme = s.theme.color_scheme_resolved(false, s.night_light.as_ref());
            tx.set_color_scheme(scheme);
            if let Some(window) = window_handle() {
                window.set_color_scheme(scheme);
            }
        })
        .build(&k),
    );
    let motion_row = toggle(
        "reduce-motion",
        "Reduce motion",
        s.reduce_motion,
        t,
        &k,
        |s, _| {
            s.reduce_motion = !s.reduce_motion;
            save_settings(s);
        },
    );
    let accent_row = ui::controls::row_frame("accent-row", false)
        .role("radiogroup")
        .label("Accent colour")
        .gap(8.0)
        .center_y()
        .child(text("Accent").font(p.row_title()).color(p.text()).grow(1.0))
        .children((0..theme::ACCENTS).map(|i| {
            el()
                .key(format!("accent-{i}"))
                .role("radio")
                .label(tok::ACCENT_NAMES[i])
                .checked(i == s.accent)
                .size(18.0, 18.0)
                .radius(9.0)
                .fill(tok::accent(i, dark))
                .border(if i == s.accent { 2.0 } else { 0.0 }, p.text())
                .focusable(true)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    s.accent = i;
                    save_settings(s);
                })
        }));

    // Arrangement preview: the desktop topology drawn to scale. Drag a
    // monitor to move it (snapping to its neighbours' edges), or focus one
    // and use the arrows. Moves go into `draft_pos` until Save applies the
    // whole layout in one `set_positions` call; Discard or a display change
    // drops the draft.
    const ARR_CANVAS_W: f32 = 260.0;
    const ARR_CANVAS_H: f32 = 132.0;
    let (arr_boxes, arr_scale) = {
        let eff: Vec<(i32, i32, u32, u32)> = s
            .monitors
            .iter()
            .filter_map(|m| effective_rect(s, m).map(|r| (r.x, r.y, r.width, r.height)))
            .collect();
        preview_layout(&eff, ARR_CANVAS_W, ARR_CANVAS_H)
    };
    let arrangement_preview = {
        let mut kids: Vec<El> = Vec::new();
        let mut bi = 0;
        for (i, m) in s.monitors.iter().enumerate() {
            if m.rect.is_none() {
                continue;
            }
            let (left, top, w, h) = arr_boxes[bi];
            bi += 1;
            let active = i == s.selected;
            let drag_id = m.id.clone();
            let key_id = m.id.clone();
            kids.push(
                col()
                    .key(format!("arrange-mon-{i}"))
                    .role("button")
                    .label(format!("monitor {} {}", m.id, monitor_label(m)))
                    .absolute(left, top)
                    .size(w, h)
                    .items_center()
                    .justify_center()
                    .gap(2.0)
                    .radius(3.0)
                    .fill(if active { p.k.c.layer_03 } else { p.k.c.bg_base })
                    .border(
                        if active { 1.5 } else { p.hair },
                        if active { p.k.c.border_strong } else { p.k.c.border_weak },
                    )
                    .hover(p.k.c.hover)
                    .press(p.k.c.pressed)
                    .focusable(true)
                    .on_press({
                        let i = i;
                        move |s: &mut State, _tx: &mut Tx| {
                            s.selected = i;
                            s.apply_msg.clear();
                            refresh_selected_monitor(s);
                        }
                    })
                    .on_drag({
                        let id = drag_id;
                        move |s: &mut State, drag: &mut rune::Drag, _tx: &mut Tx| {
                            // A pending revert describes the layout the
                            // desktop should return to; moving monitors now
                            // would corrupt it. Same lock as `locked_by_confirm`
                            // but reported in this panel's own message line.
                            if s.confirm.is_some() {
                                s.arrange_msg =
                                    "a profile change is waiting: keep or revert it first".to_string();
                                return;
                            }
                            // Base origin: the drag's start, or the live
                            // rectangle for a gesture that did not press.
                            let Some(base) = s
                                .monitors
                                .iter()
                                .find(|m| m.id == id)
                                .and_then(|m| effective_rect(s, m))
                            else {
                                return;
                            };
                            match drag.phase {
                                rune::Phase::Down => {
                                    s.selected = s.monitors.iter().position(|m| m.id == id).unwrap_or(0);
                                    s.arrange_drag = Some(ArrangeDrag {
                                        id: id.clone(),
                                        start: (base.x, base.y),
                                        scale: arr_scale.max(0.0001),
                                    });
                                    s.arrange_msg.clear();
                                }
                                rune::Phase::Move | rune::Phase::Up => {
                                    let Some(g) = &s.arrange_drag else { return };
                                    if g.id != id {
                                        return;
                                    }
                                    let (sx, sy, scale) = (g.start.0, g.start.1, g.scale);
                                    if drag.cancelled() {
                                        s.draft_pos.remove(&id);
                                        s.arrange_drag = None;
                                        return;
                                    }
                                    let raw = (
                                        sx + (drag.dx / scale).round() as i32,
                                        sy + (drag.dy / scale).round() as i32,
                                    );
                                    let others: Vec<display_core::Rect> = s
                                        .monitors
                                        .iter()
                                        .filter(|m| m.id != id)
                                        .filter_map(|m| effective_rect(s, m))
                                        .collect();
                                    // Snap while moving; commit to a
                                    // touching spot on release.
                                    let pos = if drag.phase == rune::Phase::Up {
                                        display_core::arrangement::connected_position(
                                            (base.width, base.height),
                                            &others,
                                            raw,
                                        )
                                    } else {
                                        display_core::arrangement::snap_position(
                                            (base.width, base.height),
                                            &others,
                                            raw,
                                            10.0 / scale as f64,
                                        )
                                    };
                                    // A drag that ends where the monitor already
                                    // is leaves no draft entry: nothing to save.
                                    let live = s
                                        .monitors
                                        .iter()
                                        .find(|m| m.id == id)
                                        .and_then(|m| m.rect)
                                        .map(|r| (r.x, r.y));
                                    if live == Some(pos) {
                                        s.draft_pos.remove(&id);
                                    } else {
                                        s.draft_pos.insert(id.clone(), pos);
                                    }
                                    if drag.phase == rune::Phase::Up {
                                        s.arrange_drag = None;
                                        s.arrange_msg = format!(
                                            "moved to {},{} - save to apply",
                                            pos.0, pos.1
                                        );
                                    }
                                }
                            }
                        }
                    })
                    .on_key({
                        let id = key_id;
                        move |s: &mut State, ev: &KeyEvent, _tx: &mut Tx| -> bool {
                            let step: i32 = if ev.mods.shift { 100 } else { 10 };
                            let (dx, dy) = match ev.key {
                                Key::Left => (-step, 0),
                                Key::Right => (step, 0),
                                Key::Up => (0, -step),
                                Key::Down => (0, step),
                                _ => return false,
                            };
                            if s.confirm.is_some() {
                                s.arrange_msg =
                                    "a profile change is waiting: keep or revert it first".to_string();
                                return true;
                            }
                            let Some(m) = s.monitors.iter().find(|m| m.id == id) else {
                                return true;
                            };
                            let Some(r) = effective_rect(s, m) else { return true };
                            s.draft_pos.insert(id.clone(), (r.x + dx, r.y + dy));
                            s.arrange_msg = format!(
                                "moved to {},{} - save to apply",
                                r.x + dx,
                                r.y + dy
                            );
                            true
                        }
                    })
                    .child(
                        text(if m.primary { format!("{}*", i + 1) } else { format!("{}", i + 1) })
                            .font(type_::LABEL)
                            .color(if active { p.text() } else { p.muted() }),
                    )
                    .child(
                        text(m.id.clone())
                            .key(format!("arrange-mon-{i}-id"))
                            .font(type_::LABEL)
                            .color(if active { p.text() } else { p.muted() })
                            .wrap(),
                    ),
            );
        }
        if kids.is_empty() {
            kids.push(
                text("No monitor geometry")
                    .key("arrange-empty")
                    .font(type_::LABEL)
                    .color(p.muted()),
            );
        }
        col()
            .key("arrangement-panel")
            .gap(space::S2)
            .child(
                el()
                    .key("arrangement")
                    .label("Display arrangement")
                    .role("group")
                    // Fixed canvas: the boxes are laid out in these pixels,
                    // and a width query does not exist in Rune, so matching
                    // the container to the canvas is what keeps the aspect
                    // ratio honest.
                    .size(ARR_CANVAS_W, ARR_CANVAS_H)
                    .radius(p.k.radius.md)
                    .fill(p.k.c.layer_01)
                    .border(p.hair, p.k.c.border_muted)
                    .children(kids),
            )
            .child(
                row()
                    .key("arrangement-actions")
                    .gap(space::S2)
                    .center_y()
                    .child(ui::controls::button(
                        p,
                        "arrange-save",
                        "Save layout",
                        ui::controls::ButtonKind::Primary,
                        |s: &mut State, _| save_arrangement(s),
                    ))
                    .child(button("arrange-discard", "Discard", p, |s, _| {
                        if s.confirm.is_some() {
                            s.arrange_msg =
                                "a profile change is waiting: keep or revert it first".to_string();
                            return;
                        }
                        discard_arrangement(s);
                    }))
                    .child(
                        text(if s.draft_pos.is_empty() {
                            s.arrange_msg.clone()
                        } else {
                            format!("unsaved layout - {}", s.arrange_msg)
                        })
                        .key("arrange-msg")
                        .font(type_::LABEL)
                        .color(p.muted())
                        .role("status")
                        .live_region(rune::LiveRegion::Polite)
                        .wrap(),
                    ),
            )
    };

    // Displays that were detached (software-disabled): listed below the
    // attached ones with the way back, so a detach is never a one-way door.
    let detached_panel = if s.detached.is_empty() {
        el().h(0.0)
    } else {
        let mut rows: Vec<El> = vec![
            text("Detached displays")
                .key("detached-title")
                .font(type_::LABEL)
                .color(p.muted()),
        ];
        for (i, k) in s.detached.iter().enumerate() {
            let sid = k.stable_id.clone();
            let label = if k.name.is_empty() { k.stable_id.clone() } else { k.name.clone() };
            rows.push(
                row()
                    .key(format!("detached-{i}"))
                    .gap(space::S2)
                    .center_y()
                    .child(
                        text(label)
                            .key(format!("detached-name-{i}"))
                            .font(type_::BODY)
                            .color(p.text())
                            .grow(1.0),
                    )
                    .child(button(format!("attach-{i}"), "Attach", p, move |s, _| {
                        set_monitor_enabled(s, &sid, true)
                    })),
            );
        }
        col().key("detached-panel").gap(space::S1).children(rows)
    };
    // Arrangement on its own card, the monitor list (and any detached
    // displays, with the way back) on a second one.
    let displays_section = col()
        .key("displays-sections")
        .gap(ui::tokens::METRICS.section_gap)
        .child(ui::controls::section_with(
            p,
            "section-arrangement",
            "Arrangement",
            ui::controls::quiet_button(p, "sim-displaychange", "Simulate display change", |s: &mut State, _| {
                // Same bookkeeping as the watcher path. No show() here: this
                // button already holds focus by being clicked.
                note_display_change(s);
            }),
            vec![pad_row(arrangement_preview)],
        ))
        .child(section(
            "monitors",
            "Monitors",
            p,
            std::iter::once(pad_row(display_list))
                .chain((!s.detached.is_empty()).then(|| pad_row(detached_panel)))
                .collect(),
        ));
    let mode_section = section(
            "mode",
            "Mode", p,
            vec![
                ui::controls::row_frame("mode-row", false)
                    .gap(space::S2)
                    .center_y()
                    .flex_wrap()
                    .child({
                        let options: Vec<String> = modes.iter().map(|m| m.to_string()).collect();
                        let current = selected_mode(s).map(|m| m.to_string());
                        rune_kit::Select::new("mode-select", &options)
                            .current(current.as_deref())
                            .placeholder("Choose a mode")
                            .width(220.0)
                            .open_state(&s.mode_select, |s: &mut State| &mut s.mode_select)
                            .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                                if let Some(i) = s
                                    .monitors
                                    .get(s.selected)
                                    .and_then(|m| m.modes.iter().position(|x| x.to_string() == label))
                                {
                                    s.mode_idx = i;
                                }
                            })
                            .build(&k, &mut overlays)
                    })
                    .child(button("apply-mode", "Apply", p, |s, _| apply_selected_mode(s)))
                    // HDR can blank the screen on some panels: ask in a dialog.
                    .child(button("toggle-hdr", "HDR", p, |s, _| {
                        if locked_by_confirm(s) {
                            return;
                        }
                        let Some(m) = s.monitors.get(s.selected) else { return };
                        s.pending_action = Some(PendingAction::Hdr {
                            id: m.id.clone(),
                            enable: !m.hdr.unwrap_or(false),
                        });
                    }))
                    .child(
                        // Already primary: nothing to switch to.
                        button_disabled(
                            button("make-primary", "Make primary", p, |s, _| {
                                make_selected_primary(s)
                            }),
                            locked || s.monitors.get(s.selected).map(|m| m.primary).unwrap_or(true),
                        ),
                    )
                    // Detach the selected display (software disconnect) and
                    // bring it back from the detached list below the monitors.
                    // The last attached display cannot be detached.
                    .child(button_disabled(
                        button("detach", "Detach", p, |s, _| {
                            if locked_by_confirm(s) {
                                return;
                            }
                            let Some(m) = s.monitors.get(s.selected) else { return };
                            let sid = m.stable_id.clone();
                            set_monitor_enabled(s, &sid, false);
                        }),
                        locked || s.monitors.len() < 2,
                    )),
            ]
            .into_iter()
            .chain([pad_row(
                text(s.apply_msg.clone())
                    .key("apply-msg")
                    .font(type_::LABEL)
                    .color(p.muted())
                    // Announced when it changes: it is the only feedback for
                    // many actions (errors included).
                    .role("status")
                    .live_region(rune::LiveRegion::Polite)
                    .wrap(),
            )])
            .collect(),
        );
    // Scale: what the selected monitor currently runs at, a dropdown of the
    // percentages the display accepts (recommended range, not the whole
    // ladder), and Apply. Staged until Apply; applies live.
    let scale_section = {
        let (scale_opts, live_scale, scale_monitor_id) = match s.monitors.get(s.selected) {
            Some(m) => {
                let opts = scale_choices_of(&m.id)
                    .unwrap_or_else(|_| display_core::SCALE_STEPS.to_vec())
                    .into_iter()
                    .map(|p| format!("{p}%"))
                    .collect::<Vec<_>>();
                (opts, m.scale_percent, m.id.clone())
            }
            None => (Vec::new(), None, String::new()),
        };
        let staged = staged_for(s.main_scale, s.main_scale_monitor.as_deref(), &scale_monitor_id);
        let current = staged.or(live_scale).map(|p| format!("{p}%"));
        let live_txt = live_scale
            .map(|p| format!("{p}% now"))
            .unwrap_or_else(|| "no scale reported".into());
        section(
            "scale",
            "Scale", p,
            vec![
                ui::controls::row_frame("scale-row", false)
                    .gap(space::S2)
                    .center_y()
                    .child(
                        rune_kit::Select::new("scale-select", &scale_opts)
                            .current(current.as_deref())
                            .placeholder("Choose a scale")
                            .width(120.0)
                            .open_state(&s.main_scale_select, |s: &mut State| &mut s.main_scale_select)
                            .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                                if let Ok(p) = label.trim_end_matches('%').parse::<u32>() {
                                    s.main_scale = Some(p);
                                    s.main_scale_monitor = s.monitors.get(s.selected).map(|m| m.id.clone());
                                }
                            })
                            .build(&k, &mut overlays),
                    )
                    .child(button("apply-scale", "Apply", p, |s, _| apply_main_scale(s)))
                    .child(
                        text(live_txt)
                            .key("scale-now")
                            .font(type_::LABEL)
                            .color(p.muted()),
                    ),
            ],
        )
    };
    // A monitor with none of the three controls gets one explanation instead
    // of three bare sliders.
    let no_ddc = s.brightness.is_none() && s.contrast.is_none() && s.volume.is_none();
    let picture_section = {
        let mut rows: Vec<El> = Vec::new();
        if s.controls_loading {
            rows.push(pad_row(
                text("Reading monitor controls…")
                    .key("controls-loading")
                    .font(type_::LABEL)
                    .color(p.muted()),
            ));
        } else if no_ddc {
            rows.push(pad_row(
                rune_kit::Callout::warning()
                    .title("No DDC/CI controls")
                    .description(
                        "This monitor reports none of brightness, contrast or volume. \
                         Some panels need DDC/CI enabled in their own menu.",
                    )
                    .build(&k),
            ));
        }
        // RollingText: a changed number rolls to its new value. The value sits
        // under the row's title, the slider and its steppers at the trailing
        // rail.
        let value = |key: &str, text: String| {
            rune_kit::RollingText::new(key, text)
                .font(type_::LABEL)
                .color(p.muted())
                .reduced_motion(s.reduce_motion)
                .build(&k)
        };
        rows.push(ddc_row(
            p,
            "brightness",
            "Brightness",
            value(
                "brightness",
                match s.brightness {
                    Some(b) => format!("{b}%"),
                    None => "No DDC control".to_string(),
                },
            ),
            button("brightness-dec", "-10", p, |s, _| adjust_brightness(s, -10)),
            slider("brightness", Knob::Brightness, shown(Knob::Brightness, s.brightness), 100, &k),
            button("brightness-inc", "+10", p, |s, _| adjust_brightness(s, 10)),
        ));
        rows.push(ddc_row(
            p,
            "contrast",
            "Contrast",
            value(
                "contrast",
                match s.contrast {
                    Some(c) => format!("{c}%"),
                    None => "No DDC control".to_string(),
                },
            ),
            button("contrast-dec", "-10", p, |s, _| adjust_contrast(s, -10)),
            slider("contrast", Knob::Contrast, shown(Knob::Contrast, s.contrast), 100, &k),
            button("contrast-inc", "+10", p, |s, _| adjust_contrast(s, 10)),
        ));
        rows.push(ddc_row(
            p,
            "volume",
            "Volume",
            value(
                "volume",
                match s.volume {
                    Some((cur, max)) => format!("{}%", display_core::vcp_percent(cur, max)),
                    None => "No DDC control".to_string(),
                },
            ),
            button("volume-dec", "-10", p, |s, _| adjust_volume(s, -10)),
            slider("volume", Knob::Volume, shown(Knob::Volume, s.volume.map(|(c, m)| display_core::vcp_percent(c, m))), 100, &k),
            button("volume-inc", "+10", p, |s, _| adjust_volume(s, 10)),
        ));
        // Read-only here: an input switch can blank the screen, so those
        // writes stay behind the stdin confirmation (`vcp <code> <raw> now`).
        rows.push(pad_row(
            text(format!(
                "Input: {}  color temp: {}  power: {}",
                s.input_src.map(|(c, _)| format!("0x{c:02x}")).unwrap_or_else(|| "n/a".into()),
                s.color_temp.map(|(c, _)| format!("0x{c:02x}")).unwrap_or_else(|| "n/a".into()),
                s.power_state.map(|(c, _)| format!("0x{c:02x}")).unwrap_or_else(|| "n/a".into()),
            ))
            .key("vcp-readouts")
            .font(type_::LABEL)
            .color(p.muted())
            .wrap(),
        ));
        section("picture", "Picture (DDC/CI)", p, rows)
    };
    // Every playback endpoint, in the user's preference order: drag (or
    // keyboard reorder) on the grip persists it, pressing a row switches to it.
    let audio_default = s.audio_default.clone();
    let audio_muted = p.muted();
    let audio_items: Vec<rune_kit::SortableItem> = ordered_visible_audio_endpoints()
        .into_iter()
        .enumerate()
        .map(|(i, endpoint)| {
            let is_default = Some(&endpoint.id) == audio_default.as_ref();
            let label = format!(
                "{}{}{}",
                endpoint.name,
                if is_default { "  (default)" } else { "" },
                if endpoint.available { "" } else { "  (unavailable)" }
            );
            let id = endpoint.id.clone();
            let available = endpoint.available;
            let list_row = rune_kit::ListRow::new(label.clone())
                .key(format!("audio-{i}"))
                .selected(is_default)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    if !available {
                        s.apply_msg = format!("{} is not available", endpoint_name(&s.audio_endpoints, &id));
                        return;
                    }
                    match set_audio_now(&id) {
                        Ok(msg) => {
                            s.apply_msg = msg;
                            s.audio_default = default_audio();
                            s.audio_endpoints = audio_endpoints();
                        }
                        Err(e) => s.apply_msg = e,
                    }
                })
                .build(&k);
            rune_kit::SortableItem::with_handle(endpoint.id, label, move |handle| {
                row().gap(space::S1).center_y()
                    .child(handle.bind(
                        text("\u{283f}").font(type_::LABEL).color(audio_muted).px(space::S1),
                    ))
                    .child(list_row)
            })
        })
        .collect();
    let audio_list = rune_kit::SortableList::new("audio-order")
        .items(audio_items)
        .scrollable(false)
        .state(&s.audio_sort, |s: &mut State| &mut s.audio_sort)
        .on_move(|s: &mut State, mv: rune_kit::SortableMove| {
            if mv.is_noop() {
                return;
            }
            // The modal lists only visible endpoints; merge the reorder
            // back into the full order so hidden saved ids keep their
            // slots instead of being dropped by the save.
            let full: Vec<String> = ordered_audio_endpoints().into_iter().map(|e| e.id).collect();
            let mut visible: Vec<String> =
                ordered_visible_audio_endpoints().into_iter().map(|e| e.id).collect();
            if mv.from_index >= visible.len() {
                return;
            }
            let hidden: Vec<String> =
                full.iter().filter(|id| !visible.contains(id)).cloned().collect();
            let id = visible.remove(mv.from_index);
            let to = mv.to_index.min(visible.len());
            visible.insert(to, id);
            let merged = merge_audio_order(&full, &visible, &hidden);
            s.audio_order = merged.clone();
            let mut st = settings::load().0;
            st.audio_order = merged;
            if let Err(e) = settings::save(&st) {
                log_error!("saving audio order: {e}");
            }
        })
        .build(&k);
    let nl = s.night_light.clone();
    let nightlight_section = match nl {
        None => section(
            "nightlight",
            "Night light", p,
            vec![
                pad_row(
                    text("Gamma colour-temperature filter with a day/night schedule. Not set up yet.")
                        .key("nightlight-none")
                        .font(p.description())
                        .color(p.muted())
                        .wrap(),
                ),
                action_row(button("nightlight-init", "Enable night light", p, |s, _| {
                    let mut d = nightlight::NightLightSettings::default();
                    d.enabled = true;
                    nl_save(s, d);
                })),
            ],
        ),
        Some(nl) => {
            let step = |key: &'static str, label: &'static str, shown: String, dec: &'static str, inc: &'static str| {
                field(p, 
                    label,
                    row()
                        .gap(space::S2)
                        .center_y()
                        .child(button(format!("nightlight-{key}-dec"), dec, p, move |s, _| {
                            if key == "day-time" || key == "night-time" {
                                nl_step_manual(s, key, -1)
                            } else {
                                nl_update(s, |nl| nl_step(nl, key, -1))
                            }
                        }))
                        .child(text(shown).key(format!("nightlight-{key}")).font(type_::BODY).color(p.text()))
                        .child(button(format!("nightlight-{key}-inc"), inc, p, move |s, _| {
                            if key == "day-time" || key == "night-time" {
                                nl_step_manual(s, key, 1)
                            } else {
                                nl_update(s, |nl| nl_step(nl, key, 1))
                            }
                        })),
                )
            };
            // The time rows are the manual schedule's editor: they show the
            // remembered pair even while Location is active, and a step
            // selects Manual so the edit always applies.
            let mode_row = field(p, 
                "Schedule",
                row()
                    .gap(space::S2)
                    .child(button("nightlight-sched-manual", "Manual", p, |s, _| {
                        nl_apply_manual_text(s)
                    }))
                    .child(button("nightlight-sched-location", "Location", p, |s, _| {
                        nl_apply_location_text(s)
                    })),
            );
            let mode_bits = field(p, 
                "Brightness mode",
                row()
                    .gap(space::S2)
                    .child(button("nightlight-mode-gamma", "Gamma %", p, |s, _| {
                        nl_update(s, |nl| nl.brightness_mode = nightlight::BrightnessMode::Gamma)
                    }))
                    .child(button("nightlight-mode-nits", "Perceptual %", p, |s, _| {
                        nl_update(s, |nl| nl.brightness_mode = nightlight::BrightnessMode::Nits)
                    })),
            );
            let whitelist_rows: Vec<El> = nl
                .whitelist
                .iter()
                .enumerate()
                .map(|(i, name)| {
                    ui::controls::row_frame(&format!("nightlight-whitelist-{i}"), false)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(name.clone())
                                .font(type_::BODY)
                                .color(p.text())
                                .grow(1.0),
                        )
                        .child(button(
                            format!("nightlight-whitelist-remove-{i}"),
                            "×", p,
                            move |s, _| nl_remove_whitelist(s, i),
                        ))
                })
                .collect();
            let summary = nightlight::local_now()
                .and_then(|n| nightlight::schedule_summary(&nl, n));
            let phase_label = summary
                .map(|x| x.phase.label())
                .unwrap_or_else(|| "-".into());
            let next_flip = summary
                .and_then(|x| x.next_edge)
                .map(nightlight::hhmm)
                .unwrap_or_else(|| "-".into());
            let theme_follows = s.theme == theme::ThemePref::Schedule;
            let theme_link = if theme_follows {
                // The schedule's theme controls live with the schedule: the
                // readout, the light/dark times and where in the transition
                // the theme flips. One editor — Appearance only picks the
                // preference.
                let (day_time, night_time) = s.nl_manual.clone();
                col()
                    .key("nightlight-theme-link")
                    .child(pad_row(
                        text(format!(
                            "Theme: Schedule · next flip {next_flip} · now {phase_label}. Light from {day_time}, dark from {night_time}."
                        ))
                        .key("theme-schedule-note")
                        .font(p.description())
                        .color(p.muted())
                        .wrap(),
                    ))
                    .child(field(p, 
                        "Switch at",
                        row()
                            .gap(space::S2)
                            .child(button("theme-switch-start", "Start", p, |s, _| {
                                nl_update(s, |nl| nl.theme_switch_at = nightlight::ThemeSwitchAt::Start)
                            }))
                            .child(button("theme-switch-midpoint", "Midpoint", p, |s, _| {
                                nl_update(s, |nl| nl.theme_switch_at = nightlight::ThemeSwitchAt::Midpoint)
                            }))
                            .child(button("theme-switch-end", "End", p, |s, _| {
                                nl_update(s, |nl| nl.theme_switch_at = nightlight::ThemeSwitchAt::End)
                            })),
                    ))
            } else {
                ui::controls::row_frame("nightlight-theme-link", false)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text("Theme: not following this schedule")
                            .font(p.description())
                            .color(p.muted())
                            .grow(1.0),
                    )
                    .child(button(
                        "nightlight-follow-theme",
                        "Follow this schedule", p,
                        |s, tx| {
                            s.theme = theme::ThemePref::Schedule;
                            s.theme_resolved_dark = None;
                            save_settings(s);
                            s.apply_msg = "theme now follows the night-light schedule".into();
                            tx.wake_after(std::time::Duration::from_millis(100));
                        },
                    ))
            };
            let status = nightlight::status_lines().join("\n");
            section(
                "nightlight",
                "Night light", p,
                vec![
                    toggle("nightlight-enabled", "Enable", nl.enabled, t, &k, |s, _| {
                        nl_update(s, |nl| nl.enabled = !nl.enabled)
                    }),
                    mode_bits,
                    pad_row(
                        text("Hotkeys: edit nightlight.* in Shortcuts.")
                            .key("nightlight-shortcut-link")
                            .font(p.description())
                            .color(p.muted())
                            .wrap(),
                    ),
                    step("day-k", "Day temp", format!("{} K", nl.day_temperature_k), "-", "+"),
                    step("night-k", "Night temp", format!("{} K", nl.night_temperature_k), "-", "+"),
                    step("day-pct", "Day bright", format!("{}%", nl.day_brightness), "-", "+"),
                    step("night-pct", "Night bright", format!("{}%", nl.night_brightness), "-", "+"),
                    step("transition", "Transition", format!("{} min", nl.transition_minutes), "-5", "+5"),
                    step("offset", "Offset", format!("{} min", nl.transition_offset_minutes), "-15", "+15"),
                    mode_row,
                    theme_link,
                    field(p, 
                        "Location",
                        row()
                            .gap(space::S2)
                            .child(
                                rune_kit::TextInput::new(&s.nl_lat_input)
                                    .placeholder("Latitude")
                                    .on_edit(|s: &mut State| &mut s.nl_lat_input)
                                    .width(Some(90.0))
                                    .build(&k),
                            )
                            .child(
                                rune_kit::TextInput::new(&s.nl_lon_input)
                                    .placeholder("Longitude")
                                    .on_edit(|s: &mut State| &mut s.nl_lon_input)
                                    .width(Some(90.0))
                                    .build(&k),
                            )
                            .child(button("nightlight-location-apply", "Apply", p, |s, _| {
                                nl_apply_location_text(s)
                            })),
                    ),
                    field(p, 
                        "Light from",
                        row()
                            .gap(space::S2)
                            .child(
                                rune_kit::TextInput::new(&s.nl_day_time_input)
                                    .placeholder("07:00")
                                    .on_edit(|s: &mut State| &mut s.nl_day_time_input)
                                    .width(Some(90.0))
                                    .build(&k),
                            )
                            .child(button("nightlight-day-time-apply", "Apply", p, |s, _| {
                                nl_apply_manual_text(s)
                            })),
                    ),
                    field(p, 
                        "Dark from",
                        row()
                            .gap(space::S2)
                            .child(
                                rune_kit::TextInput::new(&s.nl_night_time_input)
                                    .placeholder("22:00")
                                    .on_edit(|s: &mut State| &mut s.nl_night_time_input)
                                    .width(Some(90.0))
                                    .build(&k),
                            )
                            .child(button("nightlight-night-time-apply", "Apply", p, |s, _| {
                                nl_apply_manual_text(s)
                            })),
                    ),
                    pad_row(
                        text(format!(
                            "Theme flips at the midpoint of the {}-minute transition unless changed in Appearance.",
                            nl.transition_minutes
                        ))
                        .key("nightlight-flip-note")
                        .font(p.description())
                        .color(p.muted())
                        .wrap(),
                    ),
                    ui::controls::row_frame("nightlight-offsets", false)
                        .gap(8.0)
                        .center_y()
                        .child(
                            text(format!(
                                "Hotkey offset: {:+} K, {:+}%",
                                nightlight::offsets().temperature_k,
                                nightlight::offsets().brightness
                            ))
                            .font(type_::LABEL)
                            .color(p.muted()),
                        )
                        .child(button(
                            "nightlight-reset-offsets",
                            "Reset offset", p,
                            |s, _| {
                                nightlight::reset_offsets();
                                s.apply_msg = "night light offsets reset".into();
                            },
                        )),
                    toggle("nightlight-smoothing", "Smooth", nl.gamma_smoothing, t, &k, |s, _| {
                        nl_update(s, |nl| nl.gamma_smoothing = !nl.gamma_smoothing)
                    }),
                    toggle("nightlight-fullscreen", "Pause fullscreen", nl.fullscreen_pause, t, &k, |s, _| {
                        nl_update(s, |nl| nl.fullscreen_pause = !nl.fullscreen_pause)
                    }),
                    step("poll", "Poll", format!("{} ms", nl.gamma_poll_ms), "-500", "+500"),
                    field(p, 
                        "Add app",
                        row()
                            .gap(space::S2)
                            .child(
                                rune_kit::TextInput::new(&s.nl_whitelist_input)
                                    .placeholder("app.exe")
                                    .on_edit(|s: &mut State| &mut s.nl_whitelist_input)
                                    .width(Some(180.0))
                                    .build(&k),
                            )
                            .child(button("nightlight-whitelist-add", "Add", p, |s, _| {
                                nl_add_whitelist(s)
                            })),
                    ),
                ],
            )
            .children(whitelist_rows)
            .child(
                text(status)
                    .key("nightlight-status")
                    .font(p.description())
                    .color(p.muted())
                    .role("status")
                    .live_region(rune::LiveRegion::Polite)
                    .wrap(),
            )
        }
    };

    // The priority list itself lives in the `Priority order…` modal: the
    // pane stays two rows no matter how many endpoints the machine reports.
    let mut audio_rows: Vec<El> = vec![field(p, 
        "Default output",
        text(match &s.audio_default {
            Some(id) => endpoint_name(&s.audio_endpoints, id),
            None => "unknown".to_string(),
        })
        .key("audio")
        .font(type_::BODY)
        .color(p.muted()),
    )];
    if ordered_audio_endpoints().len() >= 2 {
        audio_rows.push(
            ui::controls::setting_row(
                p,
                "audio-priority-row",
                "Priority order",
                Some((
                    "Used to pick an output when devices change".into(),
                    p.muted(),
                )),
                ui::controls::quiet_button(p, "audio-priority-edit", "Customize…", |s: &mut State, _| {
                    s.audio_priority_open = true;
                }),
            ),
        );
    }
    if !s.audio_endpoints.is_empty() {
        audio_rows.push(toggle(
            "audio-show-unavailable",
            "Show unavailable outputs",
            s.show_unavailable_audio,
            t,
            &k,
            |s, _| {
                s.show_unavailable_audio = !s.show_unavailable_audio;
                save_settings(s);
            },
        ));
        audio_rows.push(
            ui::controls::setting_row(
                p,
                "audio-cleanup-row",
                "Saved references",
                Some((
                    "Forget outputs Windows no longer knows".into(),
                    p.muted(),
                )),
                ui::controls::quiet_button(p, "audio-cleanup-edit", "Clean up…", |s: &mut State, _| {
                    s.audio_cleanup_open = true;
                    s.audio_cleanup_include_unavailable = false;
                }),
            ),
        );
    }
    let audio_section = section("audio", "Audio", p, audio_rows);
    let profiles_section = section("profiles", "Profiles", p, profile_rows);
    // Per-app display assignment block, under Settings.
    let app_display_section = {
        let ad = s.app_display.clone().unwrap_or_default();
        let rule_rows: Vec<El> = ad
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let name = if r.monitor_name.is_empty() {
                    r.monitor.clone()
                } else {
                    r.monitor_name.clone()
                };
                ui::controls::row_frame(&format!("assign-rule-{i}"), false)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(format!("{}{}", r.exe, if r.title_contains.is_empty() { String::new() } else { format!(" [{}]", r.title_contains) }))
                            .key(format!("assign-rule-{i}-name"))
                            .font(type_::BODY)
                            .color(p.text())
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(text(name).key(format!("assign-rule-{i}-mon")).font(type_::LABEL).color(p.muted()))
                    .child(text(r.placement.clone()).key(format!("assign-rule-{i}-place")).font(type_::LABEL).color(p.muted()))
                    .child(button(format!("assign-rule-{i}-remove"), "Remove", p, move |s, _| {
                        let mut st = settings::load().0;
                        let mut ad = st.app_display.take().unwrap_or_default();
                        if i < ad.rules.len() {
                            ad.rules.remove(i);
                        }
                        st.app_display = Some(ad);
                        let _ = settings::save(&st);
                        s.app_display = settings::load().0.app_display;
                    }))
            })
            .collect();
        let monitors = s.monitors.clone();
        let picker_options: Vec<String> = s
            .border_windows
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let exe = w
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!("{}. {}", i + 1, if exe.is_empty() { "?" } else { exe.as_str() })
            })
            .collect();
        let mon_options: Vec<String> = monitors
            .iter()
            .enumerate()
            .map(|(i, m)| {
                format!(
                    "{}. {}",
                    i + 1,
                    if m.name.is_empty() { m.id.clone() } else { m.name.clone() }
                )
            })
            .collect();
        section(
            "app-display",
            "Per-app displays", p,
            vec![
                toggle("app-display-enabled", "Keep assigned apps on their displays", ad.enabled, t, &k, |s, _| {
                    let mut st = settings::load().0;
                    let mut ad = st.app_display.take().unwrap_or_default();
                    ad.enabled = !ad.enabled;
                    st.app_display = Some(ad);
                    let _ = settings::save(&st);
                    s.app_display = settings::load().0.app_display;
                }),
                pad_row(
                    text("Windows has no native app-to-monitor assignment; Sudare moves the window when the app opens.")
                        .key("app-display-note")
                        .font(p.description())
                        .color(p.muted())
                        .wrap(),
                ),
                field(p, 
                    "Assign from window",
                    rune_kit::Select::new("assign-add-select", &picker_options)
                        .placeholder("Add a rule from a window…")
                        .width(280.0)
                        .open_state(&s.border_window_select, |s: &mut State| &mut s.border_window_select)
                        .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                            let Some(idx) = label.split('.').next().and_then(|n| n.trim().parse::<usize>().ok()).and_then(|n| n.checked_sub(1)) else { return; };
                            let Some(w) = s.border_windows.get(idx) else { return; };
                            let exe = w.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            // pick the first monitor as the default target
                            let mon = s.monitors.first();
                            let Some(mon) = mon else { return; };
                            let mut st = settings::load().0;
                            let mut ad = st.app_display.take().unwrap_or_default();
                            ad.enabled = true;
                            ad.rules.retain(|r| !r.exe.eq_ignore_ascii_case(&exe));
                            ad.rules.push(settings::AppDisplayRuleEntry {
                                exe: exe.clone(),
                                title_contains: String::new(),
                                monitor: mon.stable_id.clone(),
                                monitor_name: if mon.name.is_empty() { mon.id.clone() } else { mon.name.clone() },
                                placement: "keep".into(),
                                ignore: true,
                            });
                            st.app_display = Some(ad);
                            let _ = settings::save(&st);
                            s.app_display = settings::load().0.app_display;
                            s.border_msg = format!("assigned {exe}");
                        })
                        .build(&k, &mut overlays),
                ),
                field(p, 
                    "Monitors",
                    text(if mon_options.is_empty() { "no monitors".into() } else { mon_options.join(", ") })
                        .key("assign-monitors")
                        .font(type_::BODY)
                        .color(p.muted())
                        .wrap(),
                ),
            ]
            .into_iter()
            .chain(rule_rows)
            .chain([pad_row(
                text(s.border_msg.clone())
                    .key("assign-msg")
                    .font(p.description())
                    .color(p.muted())
                    .role("status")
                    .live_region(rune::LiveRegion::Polite)
                    .wrap(),
            )])
            .collect(),
        )
    };
    // Desktop chrome: double-click on the desktop toggles the icons, and the
    // taskbar can be put into auto-hide (Windows then reveals it on hover).
    let desktop_section = {
        let dc = s.desktop_chrome.clone().unwrap_or_default();
        // Live values when the poll has read them; scene/settings fallback
        // otherwise (fixture snapshots and non-Windows).
        let icons_hidden = s.dc_live_icons.unwrap_or(dc.icons_hidden);
        let taskbar_now = s.dc_live_taskbar.unwrap_or(dc.taskbar_autohide);
        section(
            "desktop-chrome",
            "Desktop", p,
            vec![
                toggle(
                    "dc-doubleclick",
                    "Double-click desktop: hide icons + auto-hide taskbar",
                    dc.double_click_icons,
                    t,
                    &k,
                    |s, tx| {
                        desktop_chrome_update(s, |dc| {
                            dc.double_click_icons = !dc.double_click_icons;
                            if dc.double_click_icons {
                                dc.enabled = true;
                            }
                        });
                        tx.wake_after(std::time::Duration::from_millis(100));
                        s.dc_msg = if s
                            .desktop_chrome
                            .as_ref()
                            .map(|d| d.double_click_icons)
                            .unwrap_or(false)
                        {
                            "desktop double-click enabled".into()
                        } else {
                            "desktop double-click disabled".into()
                        };
                    },
                ),
                toggle(
                    "dc-autohide",
                    "Auto-hide taskbar",
                    taskbar_now,
                    t,
                    &k,
                    |s, _| {
                        let want = !s.dc_live_taskbar.unwrap_or(
                            s.desktop_chrome
                                .as_ref()
                                .map(|d| d.taskbar_autohide)
                                .unwrap_or(false),
                        );
                        if fixture_enabled() {
                            desktop_chrome_update(s, |dc| {
                                dc.taskbar_autohide = want;
                                dc.enabled = true;
                            });
                            s.dc_msg = format!("taskbar auto-hide {}", if want { "on" } else { "off" });
                            return;
                        }
                        match display_core::desktop_chrome::set_taskbar_autohide(want) {
                            Ok(now) => {
                                desktop_chrome_update(s, |dc| {
                                    dc.taskbar_autohide = now;
                                    dc.enabled = true;
                                });
                                s.dc_live_taskbar = Some(now);
                                s.dc_msg = format!(
                                    "taskbar auto-hide {}",
                                    if now { "on" } else { "off" }
                                );
                            }
                            Err(e) => s.dc_msg = format!("taskbar: {e}"),
                        }
                    },
                ),
                action_row(button(
                    "dc-both",
                    if icons_hidden && taskbar_now {
                        "Show icons + restore taskbar"
                    } else {
                        "Hide icons + auto-hide taskbar"
                    }, p,
                    move |s, _| {
                        // Flip the pair from the state the button label shows.
                        let want = !(icons_hidden && taskbar_now);
                        if fixture_enabled() {
                            desktop_chrome_update(s, |dc| {
                                dc.enabled = true;
                                dc.icons_hidden = want;
                                dc.taskbar_autohide = want;
                            });
                            s.dc_msg = format!(
                                "both {} (icons {}, taskbar auto-hide {})",
                                if want { "on" } else { "off" },
                                if want { "hidden" } else { "shown" },
                                if want { "on" } else { "off" }
                            );
                            return;
                        }
                        match dc_set_icons(Some(want)) {
                            Ok(hidden) => {
                                match display_core::desktop_chrome::set_taskbar_autohide(want) {
                                    Ok(now) => {
                                        desktop_chrome_update(s, |dc| {
                                            dc.enabled = true;
                                            dc.icons_hidden = hidden;
                                            dc.taskbar_autohide = now;
                                        });
                                        s.dc_live_icons = Some(hidden);
                                        s.dc_live_taskbar = Some(now);
                                        s.dc_msg = format!(
                                            "icons {} + taskbar auto-hide {}",
                                            if hidden { "hidden" } else { "shown" },
                                            if now { "on" } else { "off" }
                                        );
                                    }
                                    Err(e) => s.dc_msg = format!("taskbar: {e}"),
                                }
                            }
                            Err(e) => s.dc_msg = format!("icons: {e}"),
                        }
                    },
                )),
                pad_row(
                    text(format!(
                        "Desktop icons: {}",
                        if icons_hidden { "hidden" } else { "shown" }
                    ))
                    .key("dc-icons-state")
                    .font(p.description())
                    .color(p.muted()),
                ),
                pad_row(
                    text(format!(
                        "Taskbar: {}",
                        if taskbar_now { "auto-hide" } else { "always visible" }
                    ))
                    .key("dc-taskbar-state")
                    .font(p.description())
                    .color(p.muted()),
                ),
                pad_row(
                    text(s.dc_msg.clone())
                        .key("dc-msg")
                        .font(p.description())
                        .color(p.muted())
                        .role("status")
                        .live_region(rune::LiveRegion::Polite)
                        .wrap(),
                ),
            ],
        )
    };
    let hotkeys_section = section("shortcuts", "Shortcuts", p, chord_rows).child(
        text(s.hotkey_msg.clone())
            .key("hotkey-msg")
            .font(p.description())
            .color(p.muted())
            .role("status")
            .live_region(rune::LiveRegion::Polite)
            .wrap(),
    );
    let borderless_section = {
        let bl = s.borderless.clone().unwrap_or_default();
        let rule_rows: Vec<El> = bl
            .rules
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let label = if r.path.trim().is_empty() {
                    r.title.clone()
                } else {
                    r.path.clone()
                };
                let remove_key = format!("border-rule-{i}-remove");
                ui::controls::row_frame(&format!("border-rule-{i}"), false)
                    .gap(8.0)
                    .center_y()
                    .child(
                        text(format!("[{}] {label}", r.kind))
                            .key(format!("border-rule-{i}-name"))
                            .font(type_::BODY)
                            .color(p.text())
                            .wrap()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(button(remove_key, "Remove", p, move |s, _| {
                        borderless_update(s, |b| {
                            if i < b.rules.len() {
                                b.rules.remove(i);
                            }
                        });
                    }))
            })
            .collect();
        // Adding a rule: pick a window from the live list. The label carries
        // its 1-based index, because a Select only hands back the chosen text.
        let picker_options: Vec<String> = s
            .border_windows
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let exe = w
                    .path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                format!(
                    "{}. {} - {}",
                    i + 1,
                    if exe.is_empty() { "?" } else { exe.as_str() },
                    w.title
                )
            })
            .collect();
        section(
            "borderless",
            "Borderless", p,
            vec![
                toggle("borderless-enabled", "Enabled", bl.enabled, t, &k, |s, _| {
                    borderless_update(s, |b| b.enabled = !b.enabled);
                    let results = reregister_hotkeys(s);
                    s.border_msg = match results.iter().find(|(n, _)| n == "display.borderless") {
                        Some((_, Err(e))) => format!("borderless hotkey: {e}"),
                        _ => format!(
                            "borderless rules {}",
                            if s.borderless.as_ref().map(|b| b.enabled).unwrap_or(false) {
                                "on"
                            } else {
                                "off"
                            }
                        ),
                    };
                }),
                field(p, 
                    "Add from window",
                    rune_kit::Select::new("borderless-add-select", &picker_options)
                        .placeholder("Add a rule from a window…")
                        .width(280.0)
                        .open_state(&s.border_window_select, |s: &mut State| {
                            &mut s.border_window_select
                        })
                        .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                            let Some(idx) = label
                                .split('.')
                                .next()
                                .and_then(|n| n.trim().parse::<usize>().ok())
                                .and_then(|n| n.checked_sub(1))
                            else {
                                return;
                            };
                            let Some(w) = s.border_windows.get(idx) else { return };
                            let rule =
                                display_core::window_style::BorderRule::for_window(w);
                            let name = label.to_string();
                            borderless_update(s, |b| {
                                b.rules.push(settings::BorderRuleEntry::from_rule(&rule))
                            });
                            if s.border_msg.is_empty() {
                                s.border_msg = format!("rule added for {name}");
                            }
                        })
                        .build(&k, &mut overlays),
                ),
            ]
            .into_iter()
            .chain(rule_rows)
            .chain([pad_row(
                text(s.border_msg.clone())
                    .key("borderless-msg")
                    .font(p.description())
                    .color(p.muted())
                    .role("status")
                    .live_region(rune::LiveRegion::Polite)
                    .wrap(),
            )])
            .collect(),
        )
    };
    let sleep_section = section(
            "sleep",
            "Sleep (AC)", p,
            vec![
                // Current values first; a change is armed then confirmed, and
                // the startup value stays one Restore away (#893).
                // Two lines: the readout, then the controls - a slider plus
                // four buttons does not fit beside a long value text.
                field(p, 
                    "Standby timeout",
                    col()
                        .gap(space::S1)
                        .child(
                            text(match s.sleep {
                                Some(sl) => format!(
                                    "Standby {} min, screen off {} min",
                                    sl.standby_min, sl.display_off_min
                                ),
                                None => "Unavailable".to_string(),
                            })
                            .key("sleep")
                            .font(type_::BODY)
                            .color(p.muted()),
                        )
                        .child(
                            row()
                                .flex_wrap()
                                .gap(space::S2)
                                .child(button("sleep-dec", "-15", p, |s, _| arm_sleep(s, -15)))
                                .child(slider_w(
                                    "sleep",
                                    Knob::Standby,
                                    shown(
                                        Knob::Standby,
                                        s.pending_sleep.or_else(|| s.sleep.map(|sl| sl.standby_min)),
                                    ),
                                    120,
                                    &k,
                                    120.0,
                                ))
                                .child(button("sleep-inc", "+15", p, |s, _| arm_sleep(s, 15)))
                                .child(button("sleep-apply", "Confirm", p, |s, _| confirm_sleep(s)))
                                .child(button("sleep-restore", "Restore", p, |s, _| restore_sleep(s))),
                        ),
                ),
                pad_row(
                    text(s.sleep_msg.clone())
                        .key("sleep-msg")
                        .font(p.description())
                        .color(p.muted())
                        .role("status")
                        .live_region(rune::LiveRegion::Polite)
                        .wrap(),
                ),
            ],
        );
    let appearance_section = section(
            "appearance",
            "Appearance", p,
            vec![
                theme_row,
                accent_row,
                motion_row,
            ]
            .into_iter()
            .chain(if cfg!(target_os = "windows") {
                vec![toggle(
                    "windows-theme",
                    "Windows theme (opt-in)",
                    s.windows_theme,
                    t,
                    &k,
                    |s, _| {
                        if !s.windows_theme {
                            s.windows_theme_prev = display_core::gamma::get_windows_theme();
                            s.windows_theme = true;
                            if s.theme == theme::ThemePref::Schedule {
                                if let Some(dark) = s.theme_resolved_dark {
                                    let _ = display_core::gamma::set_windows_theme(!dark);
                                }
                            }
                        } else {
                            if let Some(prev) = s.windows_theme_prev {
                                let _ = display_core::gamma::restore_windows_theme(prev);
                            }
                            s.windows_theme = false;
                            s.windows_theme_prev = None;
                        }
                        save_settings(s);
                    },
                )]
            } else {
                vec![]
            })
            .collect(),
        );
    let app_section = section(
            "app",
            "App", p,
            vec![
                toggle("autostart", "Start at login", s.login_on, t, &k, |s, _| {
                    let next = !s.login_on;
                    s.login_on = next;
                    std::thread::spawn(move || match rune::set_login_item(next) {
                        Ok(status) => eprintln!("sudare: login item -> {:?}", status),
                        Err(e) => eprintln!("sudare: login item failed: {e}"),
                    });
                }),
                toggle("pin", "Pin on top", s.pinned, t, &k, |s, _| {
                    s.pinned = !s.pinned;
                    set_pinned(s.pinned);
                    save_settings(s);
                }),
                toggle("show-on-change", "Show on change", s.show_on_change, t, &k, |s, _| {
                    s.show_on_change = !s.show_on_change;
                    save_settings(s);
                }),
                details,
            ]
            .into_iter()
            .collect(),
        );
    // About: what a bug report needs first - the version, where the files
    // live, and the one command that dumps the rest.
    let about_section = section(
        "about",
        "About", p,
        vec![
            field(p, 
                "Version",
                text(format!("{VERSION} ({}-{})", std::env::consts::OS, std::env::consts::ARCH))
                    .key("about-version")
                    .font(type_::BODY)
                    .color(p.muted()),
            ),
            field(p, 
                "Settings file",
                text(format!(
                    "{} (from {})",
                    settings::new_settings_path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "unknown".to_string()),
                    s.source
                ))
                .key("about-settings")
                .font(type_::LABEL)
                .color(p.muted())
                .wrap(),
            ),
            field(p, 
                "Log file",
                text(
                    log::path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "no log (no home directory)".to_string()),
                )
                .key("about-log")
                .font(type_::LABEL)
                .color(p.muted())
                .wrap(),
            ),
            pad_row(
                text("Run `sudare doctor` in a terminal for a full dump; `sudare --json` readouts are on `audio`, `monitors`, `scale` and `profile list`.")
                    .key("about-hint")
                    .font(p.description())
                    .color(p.muted())
                    .wrap(),
            ),
        ],
    );
    let detail_title = s
        .monitors
        .get(s.selected)
        .map(|m| {
            let name = if m.name.is_empty() { m.id.as_str() } else { m.name.as_str() };
            format!(
                "Monitor {} - {name}{}",
                s.selected + 1,
                if m.primary { " (Primary)" } else { "" }
            )
        })
        .unwrap_or_default();
    // Only the selected pane's content is mounted; the rest keep their state
    // in `State` and rebuild when the pane comes back.
    let mut shown: Vec<El> = Vec::new();
    let mut accessory: Option<El> = None;
    match s.pane {
        Pane::Displays => {
            // The display count now rides on the pane header as its accessory.
            accessory = Some(ui::controls::caption(
                p,
                &format!(
                    "{} display{}",
                    s.monitors.len(),
                    if s.monitors.len() == 1 { "" } else { "s" }
                ),
            ));
            // Displays: the monitor list beside everything that acts on the
            // selected monitor - mode and picture controls. The row wraps, so a
            // narrow window stacks them exactly as before and a wide one splits
            // them into two columns, with no width query needed.
            shown.push(
                row()
                    .key("displays-split")
                    .gap(space::S3)
                    .flex_wrap()
                    .child(
                        col()
                            .key("displays-column")
                            .gap(space::S3)
                            .flex_basis(300.0)
                            .min_w(260.0)
                            .grow(1.0)
                            .child(displays_section),
                    )
                    .child(
                        col()
                            .key("monitor-detail")
                            .gap(space::S3)
                            .flex_basis(320.0)
                            .min_w(280.0)
                            .grow(1.0)
                            .child(
                                text(detail_title)
                                    .key("monitor-detail-title")
                                    .font(type_::BODY)
                                    .color(p.text()),
                            )
                            .children([mode_section, scale_section, picture_section]),
                    ),
            );
        }
        Pane::Profiles => shown.push(profiles_section),
        Pane::Rules => shown.extend([app_display_section, borderless_section]),
        Pane::Shortcuts => shown.push(hotkeys_section),
        Pane::NightLight => shown.push(nightlight_section),
        Pane::Audio => shown.push(audio_section),
        Pane::Appearance => shown.push(appearance_section),
        Pane::General => shown.extend([app_section, desktop_section, sleep_section, about_section]),
    }
    let content = ui::controls::page("pane-content", shown);
    let body = ui::shell::scroll_body("pane-body", content);
    let panel = ui::shell::panel(p, s.pane.title(), accessory, body);
    let foot = vec![
        text(format!("v{VERSION}"))
            .key("version")
            .font(p.tabular(p.meta()))
            .color(p.faint())
            .pl(8.0),
        // A pending revert is lost by quitting: ask before dropping it.
        ui::controls::quiet_button(p, "quit", "Quit", |s: &mut State, tx| {
            if s.confirm.is_some() {
                s.pending_action = Some(PendingAction::QuitWithConfirm);
            } else {
                tx.quit();
            }
        }),
    ];
    let sidebar = ui::shell::sidebar(
        p,
        s.pane,
        |s: &mut State, pane: Pane| s.pane = pane,
        foot,
    );
    let window = row()
        .key("window")
        .role("window")
        .fill(p.k.c.bg_deep)
        .w_full()
        .h_full()
        .child(sidebar)
        .child(panel);

    // The revert countdown rides in a toast (progress bar = fraction left),
    // with keep/revert right there; a plain message toast sits under it.
    let mut toasts: Vec<El> = Vec::new();
    if let Some(c) = &s.confirm {
        // `left` is refreshed by poll once a second (the same tick that
        // drives the countdown text), so the bar steps, it does not glide.
        toasts.push(
            rune_kit::Toast::new("confirm-toast", format!("Keep {}?", c.name))
                .description(format!("reverts in {}s", c.left))
                .progress(1.0 - (c.left as f64 / CONFIRM_SECS as f64) as f32)
                .progress_color(p.k.c.bg_accent)
                .action(&k, "keep", true, |s, tx| keep_profile(s, tx))
                .action(&k, "revert", false, |s, tx| revert_profile(s, tx))
                .build(&k),
        );
    }
    if let Some(toast) = &s.toast {
        toasts.push(
            rune_kit::Toast::new("toast", toast.msg.clone())
                .description(if toast.error { "failed" } else { "" })
                .closable()
                .on_close(|s: &mut State| s.toast = None)
                .build(&k),
        );
    }
    if !toasts.is_empty() {
        overlays.push(
            toasts
                .into_iter()
                .fold(rune_kit::ToastRegion::new(), |region, toast| region.toast(toast))
                .build(&k),
        );
    }
    // Audio priority order: the sortable endpoint list in a Medium modal, so
    // the Audio pane never grows with the device count. Reorders and presses
    // write live exactly as the inline list did.
    if s.audio_priority_open {
        let body = col()
            .key("audio-priority-body")
            .px(20.0)
            .gap(space::S2)
            .child(
                text("Drag to reorder. Press an output to switch to it now; the order is used when devices appear or disappear.")
                    .key("audio-priority-note")
                    .font(p.description())
                    .color(p.muted())
                    .wrap(),
            )
            .child(
                col()
                    .key("audio-priority-list")
                    .max_h(340.0)
                    .scroll(rune::ScrollSpec::default())
                    .child(audio_list),
            )
            .child(
                text(s.apply_msg.clone())
                    .key("audio-priority-msg")
                    .font(p.description())
                    .color(p.muted())
                    .role("status")
                    .live_region(rune::LiveRegion::Polite)
                    .wrap(),
            );
        rune_kit::Dialog::new("audio-priority-dialog", "Priority order")
            .open(true)
            .width(ui::tokens::ModalWidth::Medium.px())
            .fit()
            .child(body)
            .child(
                row()
                    .key("audio-priority-footer")
                    .px(20.0)
                    .gap(space::S2)
                    .justify_end()
                    .w_full()
                    .child(ui::controls::button(
                        p,
                        "audio-priority-done",
                        "Done",
                        ui::controls::ButtonKind::Primary,
                        |s: &mut State, _| s.audio_priority_open = false,
                    )),
            )
            .on_close(|s: &mut State| s.audio_priority_open = false)
            .build(&k, &mut overlays);
    }
    // Audio cleanup: forget saved references to devices Windows no longer
    // knows (orphans, always offered) and, on explicit opt-in, references
    // to known-but-unavailable devices. Cleaning edits Sudare's saved
    // lists only — the OS entries stay, so a forgotten device that returns
    // reappears as available at the tail of the order.
    if s.audio_cleanup_open {
        let st_now = settings::load().0;
        let catalog = audio_cleanup_catalog(&st_now, &audio_endpoints());
        let mut rows: Vec<El> = vec![
            pad_row(
                text("Removes saved references to these outputs from the priority order and profiles. Windows device entries are not deleted.")
                    .key("audio-cleanup-note")
                    .font(p.description())
                    .color(p.muted())
                    .wrap(),
            ),
        ];
        if catalog.orphans.is_empty() && catalog.unavailable.is_empty() {
            rows.push(pad_row(
                text("No stale saved references — everything saved matches a device Windows knows.")
                    .key("audio-cleanup-empty")
                    .font(p.description())
                    .color(p.muted())
                    .wrap(),
            ));
        }
        if !catalog.orphans.is_empty() {
            rows.push(pad_row(
                text("No longer known to Windows")
                    .key("audio-cleanup-orphans-title")
                    .font(p.description())
                    .color(p.text())
                    .wrap(),
            ));
            for (i, id) in catalog.orphans.iter().enumerate() {
                rows.push(pad_row(
                    text(format!("{id} — {}", audio_ref_labels(&st_now, id).join(", ")))
                        .key(format!("audio-cleanup-orphan-{i}"))
                        .font(p.description())
                        .color(p.muted())
                        .wrap(),
                ));
            }
        }
        if !catalog.unavailable.is_empty() {
            rows.push(pad_row(
                text("Known to Windows but unavailable right now (off, unplugged or disabled)")
                    .key("audio-cleanup-unavailable-title")
                    .font(p.description())
                    .color(p.text())
                    .wrap(),
            ));
            for (i, ep) in catalog.unavailable.iter().enumerate() {
                rows.push(pad_row(
                    text(format!("{} — {}", ep.name, audio_ref_labels(&st_now, &ep.id).join(", ")))
                        .key(format!("audio-cleanup-unavailable-{i}"))
                        .font(p.description())
                        .color(p.muted())
                        .wrap(),
                ));
            }
            rows.push(toggle(
                "audio-cleanup-include",
                "Also remove unavailable devices",
                s.audio_cleanup_include_unavailable,
                t,
                &k,
                |s, _| {
                    s.audio_cleanup_include_unavailable = !s.audio_cleanup_include_unavailable;
                },
            ));
        }
        let body = col()
            .key("audio-cleanup-body")
            .px(20.0)
            .gap(space::S2)
            .children(rows);
        rune_kit::Dialog::new("audio-cleanup-dialog", "Clean up audio references")
            .open(true)
            .width(ui::tokens::ModalWidth::Medium.px())
            .fit()
            .child(body)
            .child(
                row()
                    .key("audio-cleanup-footer")
                    .px(20.0)
                    .gap(space::S2)
                    .justify_end()
                    .w_full()
                    .child(ui::controls::quiet_button(p, "audio-cleanup-cancel", "Cancel", |s: &mut State, _| {
                        s.audio_cleanup_open = false;
                    }))
                    .child(ui::controls::button(
                        p,
                        "audio-cleanup-apply",
                        "Remove references",
                        ui::controls::ButtonKind::Primary,
                        |s: &mut State, _| {
                            let mut st = settings::load().0;
                            let catalog = audio_cleanup_catalog(&st, &audio_endpoints());
                            let mut ids = catalog.orphans.clone();
                            if s.audio_cleanup_include_unavailable {
                                ids.extend(catalog.unavailable.iter().map(|e| e.id.clone()));
                            }
                            let removed = purge_audio_refs(&mut st, &ids);
                            match settings::save(&st) {
                                Ok(()) => {
                                    s.audio_order = st.audio_order.clone();
                                    s.audio_endpoints = audio_endpoints();
                                    s.apply_msg = format!("Removed {removed} saved audio reference(s)");
                                }
                                Err(e) => s.apply_msg = format!("cleanup failed: {e}"),
                            }
                            s.audio_cleanup_open = false;
                        },
                    )),
            )
            .on_close(|s: &mut State| s.audio_cleanup_open = false)
            .build(&k, &mut overlays);
    }
    if let Some(action) = s.pending_action.clone() {
        if let PendingAction::MonitorSettings { index } = action {
            let idx = index.min(s.monitors.len().saturating_sub(1));
            let m = s.monitors.get(idx).cloned();
            let name = m
                .as_ref()
                .map(|m| if m.name.is_empty() { m.id.clone() } else { m.name.clone() })
                .unwrap_or_default();
            let title = match &m {
                Some(m) if m.primary => format!("Monitor {} - {name} (Primary)", idx + 1),
                _ => format!("Monitor {} - {name}", idx + 1),
            };
            let sid = m.as_ref().map(|m| m.stable_id.clone()).unwrap_or_default();
            let monitor_id = m.as_ref().map(|m| m.id.clone()).unwrap_or_default();
            let mode_opts: Vec<String> = m
                .as_ref()
                .map(|m| m.modes.iter().map(|x| x.to_string()).collect())
                .unwrap_or_default();
            let cur = selected_mode(s).map(|x| x.to_string());
            // Staged pick only counts for the monitor it was made on; a
            // dialog opened on another monitor shows that monitor's live scale.
            let staged_scale = staged_for(s.dlg_scale, s.dlg_scale_monitor.as_deref(), &monitor_id);
            let live_scale = m.as_ref().and_then(|m| m.scale_percent);
            let scale_opts: Vec<String> = m
                .as_ref()
                .map(|m| {
                    scale_choices_of(&m.id)
                        .unwrap_or_else(|_| display_core::SCALE_STEPS.to_vec())
                        .into_iter()
                        .map(|p| format!("{p}%"))
                        .collect()
                })
                .unwrap_or_default();
            let scale_cur = staged_scale
                .or(live_scale)
                .map(|p| format!("{p}%"));
            let rotation_idx = m
                .as_ref()
                .and_then(|m| m.rotation)
                .map(|r| (r.degrees() / 90) as usize);
            let trigger = rune_kit::Select::new("dlg-mode-select", &mode_opts)
                .current(cur.as_deref())
                .placeholder("Choose a mode")
                .width(240.0)
                .open_state(&s.mode_select, |s: &mut State| &mut s.mode_select)
                .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                    if let Some(i) = s
                        .monitors
                        .get(s.selected)
                        .and_then(|m| m.modes.iter().position(|x| x.to_string() == label))
                    {
                        s.mode_idx = i;
                    }
                })
                .build_trigger(&k);
            let scale_trigger = rune_kit::Select::new("dlg-scale-select", &scale_opts)
                .current(scale_cur.as_deref())
                .placeholder("Choose a scale")
                .width(120.0)
                .open_state(&s.scale_select, |s: &mut State| &mut s.scale_select)
                .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                    if let Ok(p) = label.trim_end_matches('%').parse::<u32>() {
                        s.dlg_scale = Some(p);
                        // Remember which monitor this pick belongs to.
                        if let Some(mm) = s.monitors.get(s.selected) {
                            s.dlg_scale_monitor = Some(mm.id.clone());
                        }
                    }
                })
                .build_trigger(&k);
            let rotation_ctl = rune_kit::SegmentedControl::new(
                &[
                    display_core::Rotation::Landscape.label(),
                    display_core::Rotation::Portrait.label(),
                    display_core::Rotation::LandscapeFlipped.label(),
                    display_core::Rotation::PortraitFlipped.label(),
                ],
                rotation_idx,
            )
            .key("dlg-rotation-seg")
            .label("Orientation")
            .fit()
            .on_pick(|s: &mut State, index: usize, tx: &mut Tx| {
                apply_dialog_rotation(s, index, tx);
            })
            .build(&k);
            let body = col()
                .key("monitor-settings-body")
                .px(20.0)
                .gap(space::S2)
                .child(
                    text(format!(
                        "{} - {}",
                        m.as_ref().map(monitor_label).unwrap_or_default(),
                        if s.controls_loading {
                            "Reading controls…".to_string()
                        } else {
                            format!(
                                "brightness {} - contrast {} - volume {}",
                                s.brightness
                                    .map(|v| format!("{v}%"))
                                    .unwrap_or_else(|| "n/a".into()),
                                s.contrast
                                    .map(|v| format!("{v}%"))
                                    .unwrap_or_else(|| "n/a".into()),
                                s.volume
                                    .map(|(v, max)| format!("{v}/{max}"))
                                    .unwrap_or_else(|| "n/a".into()),
                            )
                        }
                    ))
                    .key("monitor-settings-summary")
                    .font(p.description())
                    .color(p.muted())
                    .wrap(),
                )
                .child(ui::controls::card(
                    p,
                    "monitor-settings-card",
                    vec![
                        ui::controls::setting_row(
                            p,
                            "monitor-settings-mode",
                            "Mode",
                            None,
                            row()
                                .gap(space::S2)
                                .center_y()
                                .child(trigger)
                                .child(button("dlg-apply-mode", "Apply", p, |s, _| {
                                    apply_selected_mode(s)
                                })),
                        ),
                        ui::controls::setting_row(
                            p,
                            "monitor-settings-scale",
                            "Scale",
                            None,
                            row()
                                .gap(space::S2)
                                .center_y()
                                .child(scale_trigger)
                                .child(button("dlg-apply-scale", "Apply scale", p, |s, _| {
                                    apply_dialog_scale(s)
                                })),
                        ),
                        col()
                            .key("monitor-settings-rotation")
                            .w_full()
                            .px(ui::tokens::METRICS.row_px)
                            .py(8.0)
                            .gap(6.0)
                            .child(
                                text("Orientation")
                                    .key("dlg-rotation-label")
                                    .font(p.row_title())
                                    .color(p.text()),
                            )
                            .child(rotation_ctl),
                        ui::controls::row_frame("monitor-settings-actions", false)
                            .gap(space::S2)
                            .center_y()
                            .child(button("dlg-toggle-hdr", "HDR", p, move |s, _| {
                                if locked_by_confirm(s) {
                                    return;
                                }
                                let Some(m) = s.monitors.get(s.selected) else { return };
                                s.pending_action = Some(PendingAction::Hdr {
                                    id: m.id.clone(),
                                    enable: !m.hdr.unwrap_or(false),
                                });
                            }))
                            .child(button("dlg-make-primary", "Make primary", p, |s, _| {
                                make_selected_primary(s)
                            }))
                            .child(button("dlg-detach", "Detach", p, move |s, _| {
                                if locked_by_confirm(s) {
                                    return;
                                }
                                set_monitor_enabled(s, &sid, false);
                                s.pending_action = None;
                            })),
                        pad_row(
                            text(s.apply_msg.clone())
                                .key("dlg-msg")
                                .font(p.description())
                                .color(p.muted())
                                .role("status")
                                .live_region(rune::LiveRegion::Polite)
                                .wrap(),
                        ),
                    ],
                ));
            rune_kit::Dialog::new("monitor-settings-dialog", title)
                .open(true)
                .width(ui::tokens::ModalWidth::Medium.px())
                .child(body)
                .child(
                    row()
                        .key("monitor-settings-footer")
                        .px(20.0)
                        .gap(space::S2)
                        .justify_end()
                        .w_full()
                        .child(button("dlg-close", "Close", p, |s, _| s.pending_action = None)),
                )
                .on_close(|s: &mut State| s.pending_action = None)
                .fit()
                .build(&k, &mut overlays);
            // The mode listbox must paint above the dialog: mount its overlay
            // after the dialog itself.
            rune_kit::Select::new("dlg-mode-select", &mode_opts)
                .current(cur.as_deref())
                .placeholder("Choose a mode")
                .width(240.0)
                .open_state(&s.mode_select, |s: &mut State| &mut s.mode_select)
                .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                    if let Some(i) = s
                        .monitors
                        .get(s.selected)
                        .and_then(|m| m.modes.iter().position(|x| x.to_string() == label))
                    {
                        s.mode_idx = i;
                    }
                })
                .build_overlay(&k, &mut overlays);
            rune_kit::Select::new("dlg-scale-select", &scale_opts)
                .current(scale_cur.as_deref())
                .placeholder("Choose a scale")
                .width(120.0)
                .open_state(&s.scale_select, |s: &mut State| &mut s.scale_select)
                .on_choose(|s: &mut State, label: &str, _tx: &mut Tx| {
                    if let Ok(p) = label.trim_end_matches('%').parse::<u32>() {
                        s.dlg_scale = Some(p);
                        // The overlay's pick must record its monitor too, or
                        // the staged value is discarded as "other monitor".
                        if let Some(mm) = s.monitors.get(s.selected) {
                            s.dlg_scale_monitor = Some(mm.id.clone());
                        }
                    }
                })
                .build_overlay(&k, &mut overlays);
        } else {
        let (title, body, done) = match &action {
            PendingAction::Hdr { id, enable } => (
                format!("Turn HDR {}?", if *enable { "on" } else { "off" }),
                format!("{id} may blank for a moment while it switches."),
                "Turn it ".to_string() + if *enable { "on" } else { "off" },
            ),
            PendingAction::QuitWithConfirm => (
                "Quit?".to_string(),
                "A profile change is waiting to be kept; quitting drops the revert."
                    .to_string(),
                "Quit anyway".to_string(),
            ),
            PendingAction::DeleteProfile { name } => (
                format!("Delete {name}?"),
                "The saved profile goes away; your displays are not changed.".to_string(),
                "Delete".to_string(),
            ),
            // Handled above; unreachable in this branch.
            PendingAction::MonitorSettings { .. } => (
                String::new(),
                String::new(),
                String::new(),
            ),
        };
        let confirm_action = action.clone();
        rune_kit::Dialog::new("confirm-dialog", title)
            .open(true)
            .description(body)
            .child(
                row()
                    .gap(space::S2)
                    .justify_end()
                    .w_full()
                    .child(button("confirm-cancel", "Cancel", p, |s, _| s.pending_action = None))
                    .child(ui::controls::button(
                        p,
                        "confirm-go",
                        &done,
                        ui::controls::ButtonKind::Primary,
                        move |s: &mut State, tx| {
                        s.pending_action = None;
                        match confirm_action.clone() {
                            PendingAction::Hdr { id, enable } => match set_hdr(&id, enable) {
                                Ok(()) => {
                                    s.apply_msg = format!(
                                        "HDR {} on {id}",
                                        if enable { "on" } else { "off" }
                                    );
                                    if fixture_enabled() {
                                        if let Some(m) =
                                            s.monitors.iter_mut().find(|m| m.id == id)
                                        {
                                            m.hdr = Some(enable);
                                        }
                                    } else {
                                        s.monitors = monitors();
                                    }
                                }
                                Err(e) => s.apply_msg = e,
                            },
                            PendingAction::QuitWithConfirm => tx.quit(),
                            PendingAction::MonitorSettings { .. } => {}
                            PendingAction::DeleteProfile { name } => {
                                let mut st = settings::load().0;
                                if st.profiles.remove(&name).is_some() {
                                    match settings::save(&st) {
                                        Ok(()) => {
                                            reload_profiles(s);
                                            s.apply_msg = format!("profile {name} deleted");
                                        }
                                        Err(e) => s.apply_msg = format!("saving settings: {e}"),
                                    }
                                } else {
                                    s.apply_msg = format!("no profile named {name:?}");
                                }
                            }
                        }
                        },
                    )),
            )
            .on_close(|s: &mut State| s.pending_action = None)
            // Hug the content instead of filling the window.
            .fit()
            .build(&k, &mut overlays);
        }
    }

    rune_kit::root(window, overlays)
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
    // The same mark the executable icon carries (src/icon.rs).
    const SIZE: u32 = 44;
    TrayIcon::rgba(SIZE, SIZE, icon::mark_rgba(SIZE))
}

/// The tray menu for the current state. `pending` is the profile name of a
/// revert waiting to be kept, which adds its own Keep/Revert entries.
/// The tray menu for the current state. `pending` is the profile name of a
/// revert waiting to be kept, which adds its own Keep/Revert entries.
/// `theme` is (pref label, resolved darkness, whether Schedule is active);
/// `night_light_on` is the master night-light switch. The theme submenu gets
/// the schedule readout and a "Switch now" action when Schedule is active.
fn tray_menu(
    profiles_names: &[String],
    show_on_change: bool,
    login_on: bool,
    pinned: bool,
    pending: Option<&str>,
    theme: (&str, bool, bool),
    night_light_on: bool,
    borderless_on: bool,
) -> Vec<TrayItem> {
    let mut profiles: Vec<TrayItem> = profiles_names
        .iter()
        .map(|name| TrayItem::action(format!("profile:{name}"), name.clone()))
        .collect();
    if profiles.is_empty() {
        profiles.push(TrayItem::action("profile:none", "No saved profiles"));
    }
    let mut menu = vec![
        TrayItem::action("open", "Open Window"),
        TrayItem::submenu("Profiles", profiles),
    ];
    if let Some(name) = pending {
        menu.push(TrayItem::Separator);
        menu.push(TrayItem::action("keep", format!("Keep {name}")));
        menu.push(TrayItem::action("revert", format!("Revert {name}")));
    }
    let (theme_label, theme_dark, theme_schedule) = theme;
    let mut items: Vec<TrayItem> = vec![
        TrayItem::check("theme:system", "System", theme_label == "System"),
        TrayItem::check("theme:light", "Light", theme_label == "Light"),
        TrayItem::check("theme:dark", "Dark", theme_label == "Dark"),
        TrayItem::check("theme:schedule", "Schedule", theme_label == "Schedule"),
    ];
    if theme_schedule {
        items.push(TrayItem::Separator);
        items.push(TrayItem::action(
            "theme:switch-now",
            format!(
                "Switch now ({})",
                if theme_dark { "dark -> light" } else { "light -> dark" }
            ),
        ));
        items.push(TrayItem::action(
            "theme:readout",
            format!("Phase: {}", if theme_dark { "night" } else { "day" }),
        ));
    }
    items.push(TrayItem::Separator);
    items.push(TrayItem::check(
        "night-light",
        "Night light",
        night_light_on,
    ));
    menu.extend([
        TrayItem::Separator,
        TrayItem::submenu("Theme", items),
        TrayItem::Separator,
        TrayItem::check("borderless", "Borderless rules", borderless_on),
        TrayItem::action("borderless:toggle", "Toggle borderless"),
        TrayItem::action("sleep-display", "Sleep display"),
        TrayItem::check("displaychange", "Show UI on display change", show_on_change),
        TrayItem::check("pin", "Pin window on top", pinned),
        TrayItem::check("autostart", "Start at login", login_on),
        TrayItem::Separator,
        TrayItem::action("quit", "Quit"),
    ]);
    menu
}

/// The tooltip doubles as a status line: a pending revert is the state that
/// matters when the window is hidden.
fn tray_tooltip(pending: Option<&str>) -> String {
    match pending {
        Some(name) => format!("Sudare - {name} applied, waiting to be kept"),
        None => "Sudare - click to open".to_string(),
    }
}

/// Shown in the window header and by `--version`, from the one place a
/// release number lives (Cargo.toml; the release workflow refuses a tag that
/// disagrees).
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// A scene parks the app in one state for a headless render. `--snap-all`
/// walks this list, so a new scene is added here once and works everywhere.
const SCENES: &[(&str, fn(&mut State))] = &[
    ("main", scene_main),
    ("profiles", |s| {
        s.pane = Pane::Profiles;
        // Two saved profiles so the list and the detail panel both render.
        s.profiles = ["gaming", "office"]
            .iter()
            .map(|name| display_core::Profile {
                name: (*name).into(),
                ignore_missing: *name == "office",
                audio: if *name == "gaming" {
                    vec!["hdmi-tv".into(), "speakers".into()]
                } else {
                    Vec::new()
                },
                monitors: Vec::new(),
            })
            .collect();
    }),
    ("rules", |s| s.pane = Pane::Rules),
    ("shortcuts", |s| s.pane = Pane::Shortcuts),
    ("shortcuts-custom", |s| {
        s.pane = Pane::Shortcuts;
        let chord = display_core::parse_chord("ctrl+alt+shift+pgup");
        s.shortcuts.set("window.primary", chord);
        s.chord_recorders.insert(
            "window.primary".into(),
            rune_kit::ShortcutRecorderState::new(chord.and_then(|c| rune_shortcut(&c))),
        );
        s.shortcuts.clear("display.sleep");
        s.chord_recorders.insert(
            "display.sleep".into(),
            rune_kit::ShortcutRecorderState::new(None),
        );
    }),
    ("shortcuts-recording", |s| {
        s.pane = Pane::Shortcuts;
        let mut state = rune_kit::ShortcutRecorderState::new(
            display_core::parse_chord("ctrl+alt+shift+home").and_then(|c| rune_shortcut(&c)),
        );
        state.begin();
        s.chord_recorders.insert("window.primary".into(), state);
    }),
    ("shortcuts-conflict", |s| {
        s.pane = Pane::Shortcuts;
        let chord = display_core::parse_chord("ctrl+alt+shift+home");
        s.shortcuts.set("window.primary", chord);
        s.shortcuts.set("display.sleep", chord);
        let state = || rune_kit::ShortcutRecorderState::new(chord.and_then(|c| rune_shortcut(&c)));
        s.chord_recorders.insert("window.primary".into(), state());
        s.chord_recorders.insert("display.sleep".into(), state());
    }),
    ("night-light", |s| {
        s.pane = Pane::NightLight;
        let mut nl = nightlight::NightLightSettings::default();
        nl.enabled = true;
        nl.whitelist = vec!["photoshop.exe".into(), "davinci resolve.exe".into()];
        s.night_light = Some(nl);
    }),
    ("audio", |s| s.pane = Pane::Audio),
    ("appearance", |s| s.pane = Pane::Appearance),
    ("general", |s| s.pane = Pane::General),
    ("borderless", |s| {
        s.pane = Pane::Rules;
        s.borderless = Some(settings::BorderlessSettings {
            enabled: true,
            shortcut: None,
            rules: vec![
                settings::BorderRuleEntry {
                    path: "hades.exe".into(),
                    title: String::new(),
                    kind: "name".into(),
                    display: None,
                },
                settings::BorderRuleEntry {
                    path: r"C:\Games\Celeste\Celeste.exe".into(),
                    title: "Celeste".into(),
                    kind: "title".into(),
                    display: Some(r"\.\DISPLAY1".into()),
                },
            ],
        });
        s.border_msg = "rule added for hades.exe".into();
        s.border_windows = vec![display_core::window_style::WindowRef {
            hwnd: 1,
            title: "Hades".into(),
            path: "C:\\Games\\Hades\\Hades.exe".into(),
            display: r"\.\DISPLAY1".into(),
            borderless: false,
        }];
    }),
    ("app-display", |s| {
        s.pane = Pane::Rules;
        s.app_display = Some(settings::AppDisplaySettings {
            enabled: true,
            rules: vec![
                settings::AppDisplayRuleEntry {
                    exe: "chrome.exe".into(),
                    title_contains: "YouTube".into(),
                    monitor: r"\\.\DISPLAY2".into(),
                    monitor_name: "Odyssey G81SF".into(),
                    placement: "fill".into(),
                    ignore: true,
                },
                settings::AppDisplayRuleEntry {
                    exe: "playnite.desktopapp.exe".into(),
                    title_contains: String::new(),
                    monitor: r"\\.\DISPLAY1".into(),
                    monitor_name: "S90F".into(),
                    placement: "keep".into(),
                    ignore: true,
                },
            ],
        });
        s.border_windows = vec![display_core::window_style::WindowRef {
            hwnd: 1,
            title: "YouTube - Brave".into(),
            path: "C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application\\brave.exe".into(),
            display: r"\\.\DISPLAY1".into(),
            borderless: false,
        }];
    }),
    ("desktop-chrome", |s| {
        s.pane = Pane::General;
        s.desktop_chrome = Some(settings::DesktopChromeSettings {
            enabled: true,
            double_click_icons: true,
            icons_hidden: true,
            taskbar_autohide: true,
        });
        s.dc_msg = "desktop icons hidden".into();
    }),
    ("audio-priority", |s| {
        s.pane = Pane::Audio;
        s.audio_priority_open = true;
    }),
    ("audio-cleanup", |s| {
        s.pane = Pane::Audio;
        s.audio_cleanup_open = true;
    }),
    ("theme-schedule", |s| {
        s.pane = Pane::NightLight;
        s.theme = theme::ThemePref::Schedule;
        let mut nl = nightlight::NightLightSettings::default();
        nl.enabled = true;
        s.night_light = Some(nl);
    }),
    // Feedback states: a revert countdown, a message toast, a risky-action dialog.
    ("confirm", |s| {
        s.pane = Pane::Profiles;
        // One saved profile so the locked buttons show next to the countdown.
        s.profiles = vec![display_core::Profile {
            name: "gaming".into(),
            ignore_missing: false,
            audio: Vec::new(),
            monitors: Vec::new(),
        }];
        s.confirm = Some(Confirm {
            name: "gaming".into(),
            kind: ConfirmKind::Profile(display_core::Profile {
                name: "before".into(),
                ignore_missing: false,
                audio: Vec::new(),
                monitors: Vec::new(),
            }),
            deadline: CONFIRM_SECS as f64,
            left: CONFIRM_SECS,
        });
    }),
    ("toast", |s| {
        s.toast = Some(Toast {
            msg: "profile gaming: 2 ok".into(),
            error: false,
            until: None,
            life: 4.0,
        });
    }),
    ("dialog", |s| {
        s.pane = Pane::Displays;
        s.pending_action = Some(PendingAction::Hdr { id: "\\.\\DISPLAY1".into(), enable: true });
    }),
    ("monitor-settings", |s| {
        s.pane = Pane::Displays;
        s.pending_action = Some(PendingAction::MonitorSettings { index: 0 });
    }),
    // Scale + orientation rows in the per-monitor dialog, staged on a rotated
    // 175% pick so both new controls show a non-default state.
    ("monitor-settings-scale", |s| {
        s.pane = Pane::Displays;
        if let Some(m) = s.monitors.get_mut(0) {
            m.rotation = Some(display_core::Rotation::Portrait);
        }
        s.dlg_scale = Some(175);
        s.dlg_scale_monitor = s.monitors.get(0).map(|m| m.id.clone());
        s.pending_action = Some(PendingAction::MonitorSettings { index: 0 });
    }),
];

fn scene_main(s: &mut State) {
    s.mode = mode_summary();
}

/// `sudare doctor`: the state a bug report or an agent would otherwise
/// collect by hand, as plain text lines. Read-only: DDC reads and settings
/// loads, no writes.
fn run_doctor() {
    use std::io::IsTerminal;

    println!(
        "sudare {VERSION} ({} {} {})",
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) { "debug" } else { "release" }
    );
    match std::env::current_exe() {
        Ok(exe) => println!("exe: {}", exe.display()),
        Err(e) => println!("exe: unknown ({e})"),
    }
    println!("fixture backend: {}", if fixture_enabled() { "on" } else { "off" });
    if let Ok(session) = std::env::var("SESSIONNAME") {
        println!("session: {session}");
    }
    println!(
        "terminal: stdin={} stdout={}",
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal()
    );

    let (st, source) = settings::load();
    match settings::new_settings_path() {
        Some(p) => println!("settings: {} (source: {})", p.display(), source.label()),
        None => println!("settings: no appdata path (source: {})", source.label()),
    }
    if let Some(p) = settings::legacy_settings_path() {
        println!(
            "legacy settings: {} ({})",
            p.display(),
            if p.exists() { "present" } else { "absent" }
        );
    }
    if let Some(p) = log::path() {
        println!(
            "log: {} ({})",
            p.display(),
            if p.exists() { "present" } else { "not written yet" }
        );
    }

    println!(
        "autostart: {}",
        if rune::login_item_status().is_enabled() { "on" } else { "off" }
    );
    println!("pinned window: {}", st.pinned_window);
    match &st.borderless {
        Some(b) => {
            println!("borderless: on rules={}", b.rules.len());
    match &st.desktop_chrome {
        Some(dc) if dc.double_click_icons || dc.taskbar_autohide => {
            println!(
                "desktop chrome: on (doubleClickIcons={}, taskbarAutohide={})",
                dc.double_click_icons, dc.taskbar_autohide
            );
            if let Some(hidden) = display_core::desktop_chrome::icons_hidden() {
                println!("desktop icons: {}", if hidden { "hidden" } else { "shown" });
            }
            println!(
                "taskbar auto-hide (live): {}",
                display_core::desktop_chrome::taskbar_autohide()
            );
        }
        _ => println!("desktop chrome: off"),
    }
    match &st.app_display {
        Some(ad) if ad.enabled => {
            println!("app-display: on rules={}", ad.rules.len());
            for r in &ad.rules {
                let attached = display_core::resolve_monitor(&display_core::monitors(), &r.monitor).is_some();
                println!(
                    "  {} -> {} ({}){}",
                    r.exe,
                    r.monitor_name,
                    r.placement,
                    if attached { "" } else { " [detached]" }
                );
            }
        }
        _ => println!("app-display: off"),
    }
            for r in &b.rules {
                println!(
                    "  rule [{}] {} {}",
                    r.kind,
                    r.path,
                    if r.title.is_empty() { String::new() } else { format!("title={:?}", r.title) }
                );
            }
        }
        None => println!("borderless: off"),
    }
    for w in display_core::window_style::enumerate_windows()
        .into_iter()
        .filter(|w| w.borderless)
    {
        println!("  borderless window: 0x{:x} {:?} ({})", w.hwnd, w.title, w.display);
    }
    for line in nightlight::status_lines() {
        println!("{line}");
    }
    let nl_status = nightlight::status_json();
    if let Some(list) = nl_status["monitors"].as_array() {
        for m in list {
            println!(
                "gamma: {} ({}): gamma={}{}",
                m["id"].as_str().unwrap_or("?"),
                m["name"].as_str().unwrap_or("?"),
                m["gamma"].as_bool().unwrap_or(false),
                if m["hdrSkipped"].as_bool().unwrap_or(false) { " HDR-skipped" } else { "" }
            );
        }
    }
    println!("theme: {} accent={} ({:?}) windowsTheme={}", st.theme, st.accent, tok::ACCENT_NAMES[st.accent % theme::ACCENTS], st.windows_theme);
    if st.theme == theme::ThemePref::Schedule {
        println!("theme phase: {} (dark={})", nightlight::status_json().get("phase").and_then(|v| v.as_str()).unwrap_or("-"), nightlight::theme_is_dark(st.night_light.as_ref().unwrap_or(&nightlight::NightLightSettings::default())));
    }
    println!("show UI on display change: {}", st.show_ui_on_monitor_change);
    if !st.keyboard_brightness_shortcut.is_empty() {
        println!("keyboard brightness shortcut: {}", st.keyboard_brightness_shortcut);
    }

    println!("profiles ({}):", st.profiles.len());
    for (name, entry) in &st.profiles {
        println!(
            "  {name}: monitors={} audio={:?} ignore-missing={}",
            entry.monitors.len(),
            entry.audio.as_ref().map(|a| a.clone().into_vec()),
            entry.ignore_missing
        );
    }
    println!("hotkeys:");
    for (name, chord) in registered_hotkey_bindings(&st) {
        println!("  {name}: {chord}");
    }

    println!("audio:");
    for line in audio_lines() {
        println!("  {line}");
    }

    let ms = ordered_monitors();
    println!("monitors ({}):", ms.len());
    for m in &ms {
        let current = m.current.map(|c| c.to_string()).unwrap_or_else(|| "-".into());
        let cur_in_modes = m.current.map(|c| m.modes.contains(&c));
        let scale = m
            .scale_percent
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "-".into());
        let hdr = match m.hdr {
            Some(true) => "on",
            Some(false) => "off",
            None => "unknown",
        };
        let rect = m
            .rect
            .map(|r| format!("{}x{}+{}+{}", r.width, r.height, r.x, r.y))
            .unwrap_or_else(|| "-".into());
        let rotation = m
            .rotation
            .map(|r| format!("{}({}deg)", r.label(), r.degrees()))
            .unwrap_or_else(|| "-".into());
        println!(
            "  {} stable={} name={:?} primary={} current={} cur_in_modes={:?} scale={} rotation={} hdr={} rect={} modes={} caps={:?}",
            m.id,
            m.stable_id,
            m.name,
            m.primary,
            current,
            cur_in_modes,
            scale,
            rotation,
            hdr,
            rect,
            m.modes.len(),
            caps_of(&m.id)
        );
    }
    if !st.display_order.is_empty() {
        println!("display order: {:?}", st.display_order);
    }
    if let Some(w) = st.window {
        println!(
            "window: pos={:?} size={:?} scale={} maximized={} fullscreen={}",
            w.position, w.content_size, w.scale, w.maximized, w.full_screen
        );
    }
}

/// Render every scene in light and dark to `<dir>/<scene>-<theme>.png` by
/// re-running this binary through the normal `--snap` path (a debug-build
/// feature, like `--snap` itself). Fixture mode is forced so the images do
/// not depend on the hardware attached.
fn run_snap_all(dir: &str) -> bool {
    if !cfg!(debug_assertions) {
        eprintln!("sudare: --snap-all needs a debug build (like --snap)");
        return false;
    }
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("sudare: locating the executable: {e}");
            return false;
        }
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("sudare: creating {dir}: {e}");
        return false;
    }
    let mut ok = true;
    for (scene, _) in SCENES {
        for theme in ["light", "dark"] {
            let out = format!("{dir}/{scene}-{theme}.png");
            let status = std::process::Command::new(&exe)
                .args(["--snap", &out, "--scene", scene, "--theme", theme, "--scale", "1"])
                .env("SUDARE_FIXTURE", "1")
                .status();
            match status {
                Ok(status) if status.success() => log_info!("snap {out}"),
                Ok(status) => {
                    eprintln!("sudare: snap {out} failed: {status}");
                    ok = false;
                }
                Err(e) => {
                    eprintln!("sudare: snap {out}: {e}");
                    ok = false;
                }
            }
        }
    }
    ok
}

/// Is this CLI token a help request (`-h`, `--help`, `help`)?
fn is_help_token(s: &str) -> bool {
    matches!(s, "-h" | "--help" | "help")
}

/// Help text for `sudare`, or one topic (`shortcuts`, `profile`,
/// `night-light`, `audio`, `assign`, `scale`, `rotate`). Unknown topics
/// fall back to the top-level text.
fn cli_help(topic: Option<&str>) -> String {
    match topic {
        Some("shortcuts") => format!(
            "sudare shortcuts — the one shortcut registry ({VERSION})

usage:
  sudare shortcuts list [--json]
  sudare shortcuts set <action> <chord>
  sudare shortcuts clear <action>
  sudare shortcuts reset <action>
  sudare shortcuts defaults on|off

actions: window.primary, display.borderless, display.sleep,
  nightlight.toggle|temp-up|temp-down|bright-up|bright-down|reset,
  profile.<name>   (see `sudare shortcuts list`)

chords: a modifier plus a key, e.g. ctrl+alt+l, ctrl+shift+pgup, alt+f5.
  modifiers: ctrl, shift, alt, win. keys: a-z, 0-9, f1-f24, pgup, pgdn,
  home, end, insert, delete. One key and at least one modifier, always.

set binds (refused when another action owns the chord), clear stores an
explicit unbind, reset drops the override so the built-in default returns.
Edits apply live in the running tray app; no restart needed."
        ),
        Some("profile") => format!(
            "sudare profile — named display setups ({VERSION})

usage:
  sudare profile <name>            apply a saved profile
  sudare profile save <name>       save the current setup
  sudare profile list [--json]
  sudare profile rename <old> <new>
  sudare profile ignore-missing <name> on|off
  sudare profile audio <name> <endpoint|add|remove|list|clear>

Bind a profile to a chord with `sudare shortcuts set profile.<name> <chord>`."
        ),
        Some("night-light") => format!(
            "sudare night-light — schedule, phase and gamma status ({VERSION})

usage:
  sudare night-light [--json]
  sudare night-light hotkey <action> <chord|clear>   (deprecated)

Bind night-light actions with `sudare shortcuts set nightlight.<action> <chord>`;
actions: toggle, temp-up, temp-down, bright-up, bright-down, reset.
The temp/brightness actions nudge transient offsets (the running schedule
is unchanged); reset clears them."
        ),
        Some("audio") => format!(
            "sudare audio — playback endpoints ({VERSION})

usage:
  sudare audio                       list endpoints in preference order
  sudare audio <endpoint>            switch the default output now
  sudare audio --json                endpoints as JSON (all of them)
  sudare audio cleanup [--apply] [--include-unavailable]

<endpoint> is an id fragment or name fragment; unavailable endpoints
cannot become the default. The preference order lives in Settings →
Audio → Priority order…; when \"Show unavailable outputs\" is off, the
plain list hides off/unplugged devices (`--json` never hides).

cleanup lists saved references (priority order, profile audio) to
devices Windows no longer knows (orphans). Dry run by default; --apply
removes them. --include-unavailable also purges references to devices
Windows knows but that are currently unavailable (off/unplugged/
disabled — e.g. a sold interface). Cleanup edits Sudare's saved lists
only; the Windows device entry stays, so a returning device reappears
as available at the tail of the order, without its old assignments."
        ),
        Some("assign") => format!(
            "sudare assign — keep apps on their displays ({VERSION})

usage:
  sudare assign <exe> <monitor> [--placement keep|fill|maximize]
  sudare assign list
  sudare assign remove <exe>

<monitor> is a 1-based index, stable id, GDI id or name fragment.
Rules apply when a matching window appears (matched by exe, case
insensitive); the master switch is Settings → Rules."
        ),
        Some("scale") => format!(
            "sudare scale — DPI scaling per display ({VERSION})

usage:
  sudare scale [--monitor <id|index|name>] [--json]
  sudare scale [--monitor <q>] <pct>        apply and keep (revert prompt)
  sudare scale [--monitor <q>] --live <pct> apply without keeping
  sudare scale [--monitor <q>] choices      allowed percentages as JSON
  sudare scale [--monitor <q>] restore      back to the recommended scale

With no monitor, the primary display is the target. <pct> is a percent
like 125 or 150; `choices` lists what the display actually allows."
        ),
        Some("rotate") => format!(
            "sudare rotate — orientation per display ({VERSION})

usage:
  sudare rotate [--monitor <id|index|name>] [--json]
  sudare rotate [<id|index>] <0|90|180|270|landscape|portrait|...>

With no arguments, prints every display's rotation (to stderr; --json
to stdout). `sudare rotate 90` acts on the primary display;
`sudare rotate DISPLAY2 90` on that one. Changes ask to keep or revert."
        ),
        _ => format!(
            "sudare {VERSION} — tray display utility (resolution, refresh, scale, HDR, DDC/CI)

usage: sudare [command] [options]
       sudare --help | sudare <command> --help

commands:
  profile <name>|save <name>|list [--json]|rename <old> <new>
  shortcuts list [--json]|set|clear|reset|defaults on|off
  audio [endpoint|--json|cleanup [--apply] [--include-unavailable]]
  monitors [--json]                displays, modes, scale, HDR
  known [--json]                   every known display incl. detached
  positions [<id> <x> <y> ...]     read or set desktop positions
  detach <stable-id> | attach <stable-id>
  scale [pct|--step n|restore|live <pct>|<mon> <pct>|choices] [--json]
  rotate [<id|index>] <0|90|180|270|landscape|portrait|…> [--json]
  apply WxH@Hz                     set the primary display mode
  theme [--json]|<system|light|dark|schedule>|windows-theme on|off
  night-light [--json]             schedule/phase/gamma status (+ hotkey, deprecated)
  desktop-chrome [status|--json|icons on|off|toggle|taskbar-autohide on|off|toggle]
  borderless [toggle|status|--json|on <exe>|off <exe>]
  assign <exe> <monitor> [--placement keep|fill|maximize] | assign list | assign remove <exe>
  sleep-display                    turn the displays off (any input wakes)
  doctor                           full state dump for bug reports
  --version                        print the version

With no command, sudare runs as the tray app (window hidden unless
--open). While it runs, these stdin commands also work: status, monitors,
positions, brightness, contrast, volume, caps, vcp, scale, rotate, audio,
apply, hdr, shortcuts, profile, primary, pin, show, hide, open, close,
quit, help."
        ),
    }
}

fn main() {
    // The window subsystem owns no console; when a terminal started us,
    // reattach so the CLI paths can print. Must run before any I/O: std
    // caches the stdio handles on first use.
    #[cfg(windows)]
    display_core::attach_parent_console();

    // Before any DPI query: the CLI paths never create a window, so nothing
    // else would make the process per-monitor aware.
    display_core::init_dpi_awareness();

    // `--version` used to fall through to the GUI and hang a script waiting on
    // it; answer it before anything can open a window.
    let first = std::env::args().nth(1);
    if matches!(first.as_deref(), Some("--version" | "-V")) {
        println!("sudare {VERSION}");
        return;
    }
    // `sudare --help`, `sudare <command> --help`: answer before anything
    // can open a window (an unhandled `--help` used to fall through to
    // Rune's tooling help, and a bare unknown word launched the tray).
    {
        let peek: Vec<String> = std::env::args().skip(1).take(2).collect();
        if peek.first().is_some_and(|a| is_help_token(a)) {
            println!("{}", cli_help(None));
            return;
        }
        if peek.get(1).is_some_and(|a| is_help_token(a)) {
            println!("{}", cli_help(peek.first().map(String::as_str)));
            return;
        }
    }

    // CLI paths never open a window: `profile` runs while the tray instance
    // is up (the AHK chords call it), so it comes before the single-instance
    // guard.
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::init();
    log_info!("start {VERSION} args={args:?} fixture={}", fixture_enabled());

    // Headless modes never create a window or a tray icon, so they are also
    // exempt from the single-instance guard below: an agent can snapshot the UI
    // while the tray app is running.
    let headless = args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--snap" | "--tree" | "--script" | "--list-scenes" | "--list-windows" | "--snap-all"
        )
    });

    if args.first().map(String::as_str) == Some("profile") {
        if !run_profile_cli(&args[1..]) {
            std::process::exit(1);
        }
        return;
    }

    // `sudare shortcuts`: the one registry, read or edited without the UI.
    if args.first().map(String::as_str) == Some("shortcuts") {
        if !run_shortcuts_cli(&args[1..]) {
            std::process::exit(1);
        }
        return;
    }

    // `sudare audio` lists endpoints, `sudare audio <query>` switches now.
    if args.first().map(String::as_str) == Some("audio") {
        match args.get(1) {
            None => {
                for line in audio_lines() {
                    println!("{line}");
                }
            }
            Some(query) if query == "--json" => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&audio_json()).unwrap_or_default()
                );
            }
            Some(query) if query == "cleanup" => {
                let apply = args.iter().any(|a| a == "--apply");
                let include_unavailable = args.iter().any(|a| a == "--include-unavailable");
                let mut st = settings::load().0;
                let catalog = audio_cleanup_catalog(&st, &audio_endpoints());
                let mut ids: Vec<String> = Vec::new();
                for id in &catalog.orphans {
                    println!("orphan        {id} — {}", audio_ref_labels(&st, id).join(", "));
                    ids.push(id.clone());
                }
                for ep in &catalog.unavailable {
                    println!("unavailable   {} — {}", ep.name, audio_ref_labels(&st, &ep.id).join(", "));
                    if include_unavailable {
                        ids.push(ep.id.clone());
                    }
                }
                if ids.is_empty() && !catalog.unavailable.is_empty() && !include_unavailable {
                    println!(
                        "no orphans; {} unavailable reference(s) above — pass --include-unavailable to purge them too",
                        catalog.unavailable.len()
                    );
                } else if ids.is_empty() {
                    println!("no stale saved audio references");
                } else if apply {
                    let removed = purge_audio_refs(&mut st, &ids);
                    match settings::save(&st) {
                        Ok(()) => println!("removed {removed} saved audio reference(s)"),
                        Err(e) => {
                            eprintln!("sudare: {e}");
                            std::process::exit(1);
                        }
                    }
                } else {
                    println!("dry run — pass --apply to remove (add --include-unavailable to also purge unavailable-but-known devices)");
                }
            }
            Some(query) => match set_audio_now(query) {
                Ok(msg) => println!("sudare: {msg}"),
                Err(e) => {
                    eprintln!("sudare: {e}");
                    std::process::exit(1);
                }
            },
        }
        return;
    }

    // `sudare positions` reads rects, `sudare positions <id> <x> <y> ...` moves
    // them (same guards as the stdin command).
    if args.first().map(String::as_str) == Some("positions") {
        let rest = args[1..].join(" ");
        if rest.trim().is_empty() {
            for m in monitors() {
                match m.rect {
                    Some(r) => println!("{} x={} y={} w={} h={}", m.id, r.x, r.y, r.width, r.height),
                    None => println!("{} no rectangle", m.id),
                }
            }
        } else {
            match parse_positions(&rest, &monitors()) {
                Ok(pairs) => match set_positions(&pairs) {
                    Ok(()) => println!("sudare: moved {} display(s)", pairs.len()),
                    Err(e) => {
                        eprintln!("sudare: positions failed: {e}");
                        std::process::exit(1);
                    }
                },
                Err(e) => {
                    eprintln!("sudare: {e}");
                    std::process::exit(1);
                }
            }
        }
        return;
    }

    // `sudare known [--json]`: every display the system knows about, attached
    // or detached (software-disabled). Read-only.
    if args.first().map(String::as_str) == Some("known") {
        let known = known_monitors();
        if args.iter().any(|a| a == "--json") {
            let json: Vec<serde_json::Value> = known
                .iter()
                .map(|k| {
                    serde_json::json!({
                        "stableId": k.stable_id,
                        "name": k.name,
                        "active": k.active,
                    })
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&json).unwrap_or_default());
        } else {
            for k in &known {
                println!(
                    "{} stable={} name={:?}",
                    if k.active { "attached" } else { "detached" },
                    k.stable_id,
                    k.name
                );
            }
        }
        return;
    }

    // `sudare detach <stable-id>` / `sudare attach <stable-id>`: one display.
    if let Some(first) = args.first().map(String::as_str)
        && matches!(first, "detach" | "attach")
    {
        let enable = first == "attach";
        let Some(sid) = args.get(1) else {
            eprintln!("sudare: {first} needs a monitor stable id (see `sudare known`)");
            std::process::exit(1);
        };
        match set_enabled_one(sid, enable) {
            Ok(()) => println!(
                "sudare: {} {sid}",
                if enable { "attached" } else { "detached" }
            ),
            Err(e) => {
                eprintln!("sudare: {first} failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // `sudare night-light [--json]`: read-only schedule/phase/gamma status.
    if args.first().map(String::as_str) == Some("night-light") {
        if args.get(1).map(String::as_str) == Some("hotkey") {
            eprintln!("sudare: deprecated: `night-light hotkey` — use `shortcuts set nightlight.<action> <chord>`");
            let action = args.get(2).map(String::as_str).unwrap_or("");
            let value = args.get(3).map(String::as_str).unwrap_or("");
            if action.is_empty() || value.is_empty() {
                eprintln!("sudare: night-light hotkey <action> <chord|clear>");
                std::process::exit(1);
            }
            // Routed through the registry: the canonical block is the only
            // place chords are written now.
            let mut st = settings::load().0;
            let mut reg = shortcuts::Registry::from_settings(&st);
            let id = format!("nightlight.{action}");
            if value.eq_ignore_ascii_case("clear") {
                reg.clear(&id);
            } else {
                match display_core::parse_chord(value) {
                    Some(chord) => reg.set(&id, Some(chord)),
                    None => {
                        eprintln!(
                            "sudare: bad chord {value:?} (modifier + key, e.g. ctrl+alt+l)"
                        );
                        std::process::exit(1);
                    }
                }
            }
            reg.apply_to_settings(&mut st);
            if let Err(e) = settings::save(&st) {
                eprintln!("sudare: saving settings: {e}");
                std::process::exit(1);
            }
            println!("night-light {action}: {value} saved");
            return;
        }
        if args.iter().any(|a| a == "--json") {
            println!(
                "{}",
                serde_json::to_string_pretty(&nightlight::status_json()).unwrap_or_default()
            );
        } else {
            for line in nightlight::status_lines() {
                println!("{line}");
            }
        }
        return;
    }

    // `sudare scale [--monitor <id|index>] [--json|<pct>|--live <pct>|restore]`:
    // read the per-monitor scale store, or write it (sign-in step path by
    // default, live DisplayConfig path with --live). `sudare scale choices`
    // lists the percentages the display accepts.
    if args.first().map(String::as_str) == Some("scale") {
        if let Err(e) = run_scale_cli(&args[1..]) {
            eprintln!("sudare: {e}");
            std::process::exit(1);
        }
        return;
    }

    // `sudare rotate [<id|index>] <0|90|180|270|landscape|portrait|...|--json>`:
    // read or change one monitor's orientation.
    if args.first().map(String::as_str) == Some("rotate") {
        if let Err(e) = run_rotate_cli(&args[1..]) {
            eprintln!("sudare: {e}");
            std::process::exit(1);
        }
        return;
    }

    // `sudare desktop-chrome [status|--json|icons on|off|toggle|taskbar-autohide on|off|toggle]`.
    if args.first().map(String::as_str) == Some("desktop-chrome") {
        if let Err(e) = run_desktop_chrome_cli(&args[1..]) {
            eprintln!("sudare: {e}");
            std::process::exit(1);
        }
        return;
    }

    // `sudare sleep-display`: turn the displays off (any input wakes them).
    if args.first().map(String::as_str) == Some("sleep-display") {
        match display_core::gamma::sleep_display() {
            Ok(()) => println!("displays off"),
            Err(e) => {
                eprintln!("sudare: {e}");
                std::process::exit(1);
            }
        }
        return;
    }

    // `sudare assign <exe> <monitor-index|stable-id> [--placement keep|fill|maximize]`
    // `sudare assign list` / `sudare assign remove <exe>`.
    if args.first().map(String::as_str) == Some("assign") {
        if let Err(e) = run_assign_cli(&args[1..]) {
            eprintln!("sudare: {e}");
            std::process::exit(1);
        }
        return;
    }

    // `sudare borderless [toggle|status|--json|on <exe>|off <exe>]`: strip or
    // restore the active (or named) window's frame.
    if args.first().map(String::as_str) == Some("borderless") {
        if let Err(e) = run_borderless_cli(&args[1..]) {
            eprintln!("sudare: {e}");
            std::process::exit(1);
        }
        return;
    }

    // `sudare monitors [--json]`: the stdin command's data, on stdout.
    if args.first().map(String::as_str) == Some("monitors") {
        if args.iter().any(|a| a == "--json") {
            println!(
                "{}",
                serde_json::to_string_pretty(&monitors_json()).unwrap_or_default()
            );
        } else {
            for line in monitor_lines() {
                println!("{line}");
            }
        }
        return;
    }

    // `sudare theme [--json]` and `sudare theme <system|light|dark|schedule|windows-theme on|off>`:
    // inspect or change the theme preference (phase 5 of lightswitch.md).
    if args.first().map(String::as_str) == Some("theme") {
        if args.iter().any(|a| a == "--json") {
            let st = settings::load().0;
            let resolved_dark = if st.theme == theme::ThemePref::Schedule {
                st.night_light.as_ref().map(nightlight::theme_is_dark).unwrap_or(false)
            } else {
                st.theme.dark(false)
            };
            let phase = nightlight::status_json().get("phase").cloned().unwrap_or(serde_json::Value::Null);
            let windows = display_core::gamma::get_windows_theme();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "pref": st.theme.to_string(),
                    "resolvedDark": resolved_dark,
                    "phase": phase,
                    "windowsTheme": st.windows_theme,
                    "windowsThemeValues": windows,
                }))
                .unwrap_or_default()
            );
            return;
        }
        let mut cur = settings::load().0;
        match args.get(1).map(String::as_str) {
            Some("system") => cur.theme = theme::ThemePref::System,
            Some("light") => cur.theme = theme::ThemePref::Light,
            Some("dark") => cur.theme = theme::ThemePref::Dark,
            Some("schedule") => cur.theme = theme::ThemePref::Schedule,
            Some("windows-theme") => match args.get(2).map(String::as_str) {
                Some("on") => {
                    cur.windows_theme_prev = display_core::gamma::get_windows_theme();
                    cur.windows_theme = true;
                }
                Some("off") => {
                    if let Some(prev) = cur.windows_theme_prev {
                        let _ = display_core::gamma::restore_windows_theme(prev);
                    }
                    cur.windows_theme = false;
                    cur.windows_theme_prev = None;
                }
                _ => eprintln!("sudare: usage: sudare theme windows-theme on|off"),
            },
            None => {
                println!("theme: {} (resolved dark: {})", cur.theme, cur.theme.dark(false));
            }
            Some(other) => eprintln!("sudare: unknown theme command {other:?}"),
        }
        if let Err(e) = settings::save(&cur) {
            eprintln!("sudare: saving settings: {e}");
        }
        return;
    }

    // `sudare doctor`: everything a bug report or an agent would gather by
    // hand, in one dump.
    if args.first().map(String::as_str) == Some("doctor") {
        run_doctor();
        return;
    }

    // `sudare --snap-all <dir>`: every scene in both appearances.
    if let Some(i) = args.iter().position(|a| a == "--snap-all") {
        let dir = args.get(i + 1).map(String::as_str).unwrap_or("target/ui");
        if !run_snap_all(dir) {
            std::process::exit(1);
        }
        return;
    }

    // A bare word that no command claimed would fall through to the tray
    // app and hang a script; refuse it instead. Flags (Rune tooling,
    // --open) and the stdin verbs people pass as the first argument
    // (`sudare show`) still launch/activate as before.
    if let Some(word) = args.first().filter(|a| !a.starts_with('-'))
        && !matches!(
            word.as_str(),
            "show" | "open" | "hide" | "focus" | "close" | "quit" | "displaychange" | "status"
        )
    {
        eprintln!("sudare: unknown command {word:?} (try `sudare --help`)");
        std::process::exit(1);
    }

    // At logon Windows gives a console-subsystem app its own terminal window;
    // let it go before becoming a tray app (the CLI paths above keep theirs).
    display_core::detach_logon_console();

    if !headless && !rune::single_instance(APP_ID) {
        eprintln!("sudare: another instance is already running");
        return;
    }

    let open_at_start = std::env::args().any(|a| a == "--open");
    let saved = settings::load().0;
    let initial_pinned = saved.pinned_window;
    let mut app = App::new(rune::AppSpec::<State> {
        scenes: SCENES,
        on_key: Some(on_key),
        poll: Some(poll),
        // Inter for UI text and IBM Plex Mono for the mono slot, both shipped
        // by the OpenCode theme crate (the Spaceman design system's fonts).
        fonts: rune_theme_opencode::FONTS,
        families: rune_theme_opencode::FAMILIES,
        // The Spaceman window: wide enough for a 220 pt sidebar and a card
        // column; the shell never wraps below its minimum.
        min_size: Some(ui::tokens::WINDOW.min),
        ..rune::AppSpec::new("Sudare", ui::tokens::WINDOW.size, init, view)
    })
    // Tabular figures: numbers in readouts and sliders keep their width, so a
    // changing value does not shift the text around it.
    .family_features("Inter", "'tnum' 1")
    // Native chrome starts on the saved preference; the in-app control keeps it
    // in sync afterwards.
    .color_scheme(saved.theme.color_scheme_resolved(false, saved.night_light.as_ref()))
    .keep_running()
    .on_placement(on_placement)
    .on_window(move |w| {
        w.set_always_on_top(initial_pinned);
        if let Ok(mut g) = WINDOW.lock() {
            *g = Some(w.clone());
        }
    });
    if let Some(g) = saved.window.filter(|_| !fixture_enabled()) {
        let mut g = g;
        // A placement saved before the shell grew to WINDOW.min keeps its
        // position but opens at the new minimum, in the same physical unit.
        let scale = if g.scale > 0.0 { g.scale } else { 1.0 } as f32;
        let (w, h) = (g.content_size.0 as f32 / scale, g.content_size.1 as f32 / scale);
        if w < ui::tokens::WINDOW.min.0 || h < ui::tokens::WINDOW.min.1 {
            g.content_size = (
                (ui::tokens::WINDOW.min.0 * scale).round().max(1.0) as u32,
                (ui::tokens::WINDOW.min.1 * scale).round().max(1.0) as u32,
            );
        }
        app = app.window_placement(placement_of(&g));
    }
    if !open_at_start {
        app = app.windowless();
    }

    // Night light: one worker owns the gamma ramps (phase 2 of
    // docs/plans/lightbulb.md). Skipped in fixture mode (no hardware).
    if !fixture_enabled() {
        nightlight::spawn();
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
    let tray_slot: Arc<std::sync::Mutex<Option<Tray>>> = Arc::new(std::sync::Mutex::new(None));
    if !headless {
        let tray_app = app.handle();
        let slot = tray_slot.clone();
        let (init_show, init_login) = {
            let (st, _) = settings::load();
            (st.show_ui_on_monitor_change, rune::login_item_status().is_enabled())
        };
        let init_pinned = settings::load().0.pinned_window;
        let init_borderless = settings::load().0.borderless.as_ref().map(|b| b.enabled).unwrap_or(false);
        let init_profiles: Vec<String> = settings::load().0.profiles.keys().cloned().collect();
        let init_theme = {
            let st = settings::load().0;
            let dark = if st.theme == theme::ThemePref::Schedule {
                nightlight::theme_is_dark(st.night_light.as_ref().unwrap_or(&nightlight::NightLightSettings::default()))
            } else {
                st.theme.dark(false)
            };
            (st.theme.to_string(), dark, st.theme == theme::ThemePref::Schedule, st.night_light.as_ref().map(|nl| nl.enabled).unwrap_or(false))
        };
        // The profile of a pending revert, mirrored for the tray. Only tray
        // events update it; a keep done in the window leaves it stale until
        // the next event, and the stale Keep/Revert entries are then no-ops.
        let pending: Arc<std::sync::Mutex<Option<String>>> =
            Arc::new(std::sync::Mutex::new(None));
        let pending_now = {
            let pending = pending.clone();
            move || pending.lock().unwrap_or_else(|e| e.into_inner()).clone()
        };
        let refresh = {
            let slot = slot.clone();
            let pending_now = pending_now.clone();
            move || {
                let login = rune::login_item_status().is_enabled();
                let (st, _) = settings::load();
                let pending = pending_now();
                if let Ok(guard) = slot.lock() {
                    if let Some(tray) = guard.as_ref() {
                        let names: Vec<String> = st.profiles.keys().cloned().collect();
                        let _ = tray.set_menu(tray_menu(
                            &names,
                            st.show_ui_on_monitor_change,
                            login,
                            st.pinned_window,
                            pending.as_deref(),
                            (&st.theme.to_string(), nightlight::theme_is_dark(st.night_light.as_ref().unwrap_or(&nightlight::NightLightSettings::default())), st.theme == theme::ThemePref::Schedule),
                            st.night_light.as_ref().map(|nl| nl.enabled).unwrap_or(false),
                            st.borderless.as_ref().map(|b| b.enabled).unwrap_or(false),
                        ));
                        tray.set_tooltip(tray_tooltip(pending.as_deref()));
                    }
                }
            }
        };
        let spec = TraySpec::new(APP_ID, "Sudare", tray_icon())
            .tooltip(tray_tooltip(None))
            .menu(tray_menu(
                &init_profiles,
                init_show,
                init_login,
                init_pinned,
                None,
                (&init_theme.0, init_theme.1, init_theme.2),
                init_theme.3,
                init_borderless,
            ));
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
                // Theme submenu: persist the choice, remember it in the
                // window state, and let poll push the new colour scheme.
                id if id.starts_with("theme:") => {
                    let key = id["theme:".len()..].to_string();
                    match key.as_str() {
                        "system" | "light" | "dark" | "schedule" => {
                            let pref: theme::ThemePref = key.parse().unwrap_or_default();
                            let mut cur = settings::load().0;
                            cur.theme = pref;
                            let _ = settings::save(&cur);
                            tray_app.update(move |s, _| {
                                s.theme = pref;
                                // A switch resets any override and lets poll
                                // catch up on the next tick.
                                s.theme_override = None;
                                s.theme_resolved_dark = None;
                            });
                            refresh();
                        }
                        "switch-now" => {
                            // Flip the current resolved appearance and hold it
                            // until the schedule itself flips.
                            tray_app.update(|s, _| {
                                let current = s.theme_resolved_dark.unwrap_or(false);
                                s.theme_override = Some(!current);
                                s.theme_resolved_dark = Some(!current);
                            });
                            refresh();
                        }
                        "readout" => {}
                        _ => {}
                    }
                }
                "night-light" => {
                    let mut cur = settings::load().0;
                    if let Some(nl) = cur.night_light.as_mut() {
                        nl.enabled = !nl.enabled;
                    } else {
                        let mut nl = nightlight::NightLightSettings::default();
                        nl.enabled = true;
                        cur.night_light = Some(nl);
                    }
                    let enabled = cur.night_light.as_ref().map(|nl| nl.enabled).unwrap_or(false);
                    let _ = settings::save(&cur);
                    tray_app.update(move |s, _| {
                        if let Some(nl) = s.night_light.as_mut() {
                            nl.enabled = enabled;
                        } else {
                            let mut nl = nightlight::NightLightSettings::default();
                            nl.enabled = enabled;
                            s.night_light = Some(nl);
                        }
                    });
                    refresh();
                }
                "sleep-display" | "sleep display" => {
                    eprintln!("sudare: {}", sleep_display_msg());
                }
                other if other == "desktop-chrome" => {
                    if let Err(e) = run_desktop_chrome_cli(&[]) {
                        eprintln!("sudare: {e}");
                    }
                }
                other if other.starts_with("desktop-chrome ") => {
                    let parts: Vec<String> = other
                        .strip_prefix("desktop-chrome ")
                        .unwrap_or("")
                        .split_whitespace()
                        .map(str::to_string)
                        .collect();
                    if let Err(e) = run_desktop_chrome_cli(&parts) {
                        eprintln!("sudare: {e}");
                    }
                }
                "assign" => {
                    eprintln!("sudare: assign is CLI-only; use `sudare assign ...`");
                }
                "borderless" => {
                    let mut cur = settings::load().0;
                    let mut b = cur.borderless.clone().unwrap_or_default();
                    b.enabled = !b.enabled;
                    cur.borderless = Some(b);
                    let _ = settings::save(&cur);
                    tray_app.update(|s, _| s.borderless = settings::load().0.borderless);
                    refresh();
                }
                "sleep-display" => {
                    let msg = sleep_display_msg();
                    tray_app.update(move |s, _| s.apply_msg = msg.clone());
                    refresh();
                }
                "borderless:toggle" => {
                    let msg = borderless_toggle(&settings::load().0);
                    tray_app.update(move |s, _| s.apply_msg = msg.clone());
                    tray_app.show();
                    refresh();
                }
                // Applying from the tray goes through the window's own path so
                // the revert timer is armed in state: update, then show it.
                name if name.starts_with("profile:") => {
                    let name = name["profile:".len()..].to_string();
                    if name == "none" {
                        return;
                    }
                    let idx = settings::load()
                        .0
                        .profiles
                        .keys()
                        .position(|k| *k == name);
                    if let Some(idx) = idx {
                        tray_app.update(move |s, tx| apply_profile_ui(s, tx, idx));
                        if let Ok(mut g) = pending.lock() {
                            *g = Some(name);
                        }
                        tray_app.show();
                        refresh();
                    }
                }
                "keep" => {
                    tray_app.update(|s, tx| keep_profile(s, tx));
                    if let Ok(mut g) = pending.lock() {
                        *g = None;
                    }
                    refresh();
                }
                "revert" => {
                    tray_app.update(|s, tx| revert_profile(s, tx));
                    if let Ok(mut g) = pending.lock() {
                        *g = None;
                    }
                    refresh();
                }
                "displaychange" => {
                    tray_app.update(|s, _| {
                        s.show_on_change = !s.show_on_change;
                        // Persist to the new settings location only (legacy is read-fallback).
                        save_settings(s);
                    });
                    refresh();
                }
                "pin" => {
                    let next_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let next_in = next_flag.clone();
                    tray_app.update(move |s, _| {
                        s.pinned = !s.pinned;
                        next_in.store(s.pinned, std::sync::atomic::Ordering::Relaxed);
                        save_settings(s);
                    });
                    let next = next_flag.load(std::sync::atomic::Ordering::Relaxed);
                    set_pinned(next);
                    refresh();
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
            Err(err) => {
                log_warn!("tray unavailable: {err}");
                eprintln!("sudare: tray unavailable: {err}")
            }
        }
    }

    // Global hotkeys (RegisterHotKey, Windows only). Conflicts with other
    // apps holding the same chord are surfaced, never silently dropped.
    if cfg!(windows) && !headless && !fixture_enabled() {
        let reveal = app.handle();
        let on_hotkey: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |name: &str| {
            // Sleeping the display must not then reveal the window: that
            // would wake the screen straight back up.
            if name == "display.sleep" || name == "sleep-display" {
                let msg = sleep_display_msg();
                log_info!("{msg}");
                let update = reveal.clone();
                update.update(move |s, _| s.apply_msg = msg.clone());
                return;
            }
            // Night-light actions: toggle and nudge the night temperature /
            // brightness. Action ids are `nightlight.<action>`; the legacy
            // `night-light-<action>` spelling stays accepted until restart.
            if let Some(action) = name
                .strip_prefix("nightlight.")
                .or_else(|| name.strip_prefix("night-light-"))
            {
                let action = if action.is_empty() { "toggle" } else { action };
                let msg = match action {
                    // LightBulb's ToggleHotKey flips the master switch; the
                    // schedule keeps running underneath.
                    "toggle" => {
                        let mut cur = settings::load().0;
                        let enabled = match cur.night_light.as_mut() {
                            Some(nl) => {
                                nl.enabled = !nl.enabled;
                                Some(nl.enabled)
                            }
                            None => None,
                        };
                        match enabled {
                            Some(enabled) => match settings::save(&cur) {
                                Ok(()) => format!("night light: enabled={enabled}"),
                                Err(e) => format!("night light: save failed: {e}"),
                            },
                            None => "night light: not set up".into(),
                        }
                    }
                    // Temperature/brightness are transient offsets on top of
                    // the schedule (LightBulb's model), not edits to the
                    // day/night configuration.
                    "temp-up" | "temp-down" | "bright-up" | "bright-down" => {
                        let step = match action {
                            "temp-up" => (100, 0),
                            "temp-down" => (-100, 0),
                            "bright-up" => (0, 5),
                            _ => (0, -5),
                        };
                        let o = nightlight::adjust_offsets(|o| {
                            o.temperature_k += step.0;
                            o.brightness += step.1;
                        });
                        format!(
                            "night light offset: {:+} K, {:+}%",
                            o.temperature_k, o.brightness
                        )
                    }
                    "reset" => {
                        nightlight::reset_offsets();
                        "night light offsets reset".into()
                    }
                    other => {
                        log_warn!("unknown night-light hotkey action {other:?}");
                        return;
                    }
                };
                log_info!("{msg}");
                let update = reveal.clone();
                update.update(move |s, _| s.apply_msg = msg.clone());
                reveal.show();
                return;
            }
            if let Some(profile) = name.strip_prefix("profile.") {
                let owned = profile.to_string();
                let update = reveal.clone();
                update.update(move |s, tx| {
                    match s.profiles.iter().position(|p| p.name == owned) {
                        Some(idx) => apply_profile_ui(s, tx, idx),
                        None => s.apply_msg = format!("no profile named {owned:?}"),
                    }
                });
                reveal.show();
                return;
            }
            if name == "window.primary" || name == "primary" {
                if let Ok(out) = apply_named_profile("primary") {
                    let msg = format!("primary: {}", profile_summary(&out));
                    let update = reveal.clone();
                    update.update(move |s, _| s.apply_msg = msg.clone());
                }
                reveal.show();
                return;
            }
            if name == "display.borderless" || name == "borderless" {
                let msg = borderless_toggle(&settings::load().0);
                let update = reveal.clone();
                update.update(move |s, _| s.apply_msg = msg.clone());
                reveal.show();
                return;
            }
            // Unknown names fall back to the old profile dispatch, for a
            // registration that predates the registry migration.
            let owned = name.to_string();
            let update = reveal.clone();
            update.update(move |s, tx| {
                match s.profiles.iter().position(|p| p.name == owned) {
                    Some(idx) => apply_profile_ui(s, tx, idx),
                    None => s.apply_msg = format!("no profile named {owned:?}"),
                }
            });
            // Reveal without activating: the same invariant as the watcher.
            reveal.show();
        });
        let bindings = registered_hotkey_bindings(&settings::load().0);
        // Chord text in the status line, so a rebind can be confirmed by eye.
        let chords: std::collections::HashMap<String, String> = bindings
            .iter()
            .map(|(name, chord)| (name.clone(), chord.to_string()))
            .collect();
        let (listener, results) = display_core::spawn_hotkey_listener(bindings, on_hotkey);
        if let Ok(mut g) = HOTKEY_LISTENER.lock() {
            *g = Some(listener);
        }
        let status = results
            .iter()
            .map(|(name, r)| match r {
                Ok(()) => format!("{name}={}=ok", chords[name]),
                Err(e) => format!("{name}=FAIL({e})"),
            })
            .collect::<Vec<_>>()
            .join(" ");
        for (name, r) in &results {
            if let Err(e) = r {
                log_warn!("hotkey {name}: {e}");
                eprintln!("sudare: hotkey {name}: {e}");
            }
        }
        if !status.is_empty() {
            let h = app.handle();
            h.update(move |s, _| s.hotkey_status = status.clone());
        }
    }

    // Stdin commands for scripted driving.
    let commands = app.handle();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let line = line.trim().to_string();
            log_debug!("stdin: {line}");
            match line.as_str() {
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
                    for line in monitor_lines() {
                        eprintln!("sudare: {line}");
                    }
                }
                "brightness" => {
                    for m in monitors() {
                        eprintln!("sudare: {} brightness={:?}", m.id, brightness_of(&m.id));
                    }
                }
                other if other.starts_with("brightness ") => {
                    match other[11..].trim().parse::<u32>() {
                        Ok(pct) => match monitors().into_iter().find(|m| m.primary).map(|m| m.id) {
                            Some(id) => match set_brightness(&id, pct) {
                                Ok(()) => eprintln!("sudare: brightness {}% on {id}", pct.min(100)),
                                Err(e) => eprintln!("sudare: brightness failed: {e}"),
                            },
                            None => eprintln!("sudare: no primary monitor"),
                        },
                        Err(_) => eprintln!("sudare: bad brightness {:?} (want 0-100)", &other[11..]),
                    }
                }
                "help" => {
                    eprintln!("{}", cli_help(None));
                }
                other if other.starts_with("shortcuts") => {
                    let words: Vec<String> =
                        other.split_whitespace().map(str::to_string).collect();
                    let mut st = settings::load().0;
                    match run_shortcuts_words(&words[1..], &mut st) {
                        Ok(lines) => {
                            for line in lines {
                                eprintln!("sudare: {line}");
                            }
                            commands.update(|s, _| {
                                adopt_disk_shortcuts(s);
                            });
                        }
                        Err(e) => eprintln!("sudare: {e}"),
                    }
                }
                other if other.starts_with("hotkey ") => {
                    eprintln!("sudare: deprecated: `hotkey` — use `shortcuts set <action> <chord>`");
                    // `hotkey <name> <chord>`: same validation as the UI Save.
                    // The legacy name maps to its registry id, so the canonical
                    // block is the thing that changes.
                    let rest = other["hotkey ".len()..].trim();
                    let (name, chord_text) = rest.split_once(' ').unwrap_or((rest, ""));
                    match display_core::parse_chord(chord_text) {
                        Some(chord) => {
                            let mut cur = settings::load().0;
                            let mut reg = shortcuts::Registry::from_settings(&cur);
                            reg.set(&shortcuts::legacy_id(name), Some(chord));
                            reg.apply_to_settings(&mut cur);
                            match settings::save(&cur) {
                                Ok(()) => {
                                    eprintln!("sudare: hotkey {name}={chord} saved");
                                    commands.update(|s, _| {
                                        adopt_disk_shortcuts(s);
                                    });
                                }
                                Err(e) => eprintln!("sudare: saving settings: {e}"),
                            }
                        }
                        None => eprintln!(
                            "sudare: bad chord {chord_text:?} (modifier + key, e.g. ctrl+alt+l)"
                        ),
                    }
                }
                "contrast" => {
                    for m in monitors() {
                        eprintln!("sudare: {} contrast={:?}", m.id, contrast_of(&m.id));
                    }
                }
                "audio" => {
                    for line in audio_lines() {
                        eprintln!("sudare: {line}");
                    }
                }
                other if other.starts_with("audio ") => match set_audio_now(other[6..].trim()) {
                    Ok(msg) => eprintln!("sudare: {msg}"),
                    Err(e) => eprintln!("sudare: {e}"),
                },
                "borderless" => {
                    let msg = borderless_toggle(&settings::load().0);
                    eprintln!("sudare: {msg}");
                }
                other if other.starts_with("borderless ") => {
                    // `borderless list`, `borderless on|off <exe|title>`.
                    let rest = other["borderless ".len()..].trim();
                    let (cmd, q) = rest.split_once(' ').unwrap_or((rest, ""));
                    match cmd {
                        "list" => {
                            for w in display_core::window_style::enumerate_windows() {
                                eprintln!(
                                    "sudare: 0x{:x} {} [{}] {}{}",
                                    w.hwnd,
                                    w.display,
                                    w.path.display(),
                                    w.title,
                                    if w.borderless { " (borderless)" } else { "" }
                                );
                            }
                        }
                        "on" | "off" if !q.trim().is_empty() => {
                            match borderless_by_query(q.trim(), cmd == "on") {
                                Ok(msg) => eprintln!("sudare: {msg}"),
                                Err(e) => eprintln!("sudare: {e}"),
                            }
                        }
                        _ => eprintln!("sudare: borderless [list|on <exe>|off <exe>]"),
                    }
                }
                "scale" => print_scale_for(None),
                other if other.starts_with("scale ") => {
                    // `scale <pct>` (primary), `scale <monitor> <pct>`,
                    // `scale live <pct>` (apply now, no sign-in).
                    let rest = other[6..].trim();
                    let mut parts = rest.split_whitespace();
                    let cmd = match (parts.next(), parts.next(), parts.next()) {
                        (Some(a), None, None) => apply_scale_stdin(a).map(|_| ()),
                        (Some("live"), Some(pct), None) => monitors()
                            .into_iter()
                            .find(|m| m.primary)
                            .ok_or_else(|| "no primary monitor".to_string())
                            .and_then(|m| {
                                let p: u32 = pct
                                    .parse()
                                    .map_err(|_| format!("bad scale {pct:?}"))?;
                                set_scale_live_of(&m.id, p).map(|_| {
                                    eprintln!("sudare: {} scale {}% applied live", m.id, p);
                                })
                            }),
                        (Some(mon), Some(pct), None) => {
                            find_monitor(mon).and_then(|m| apply_scale_for(&m, pct).map(|_| ()))
                        }
                        (Some("live"), Some(mon), Some(pct)) => {
                            find_monitor(mon).and_then(|m| {
                                let p: u32 = pct
                                    .parse()
                                    .map_err(|_| format!("bad scale {pct:?}"))?;
                                set_scale_live_of(&m.id, p).map(|_| {
                                    eprintln!("sudare: {} scale {}% applied live", m.id, p);
                                })
                            })
                        }
                        _ => Err("usage: scale [<pct> | live <pct> | <monitor> <pct>]".to_string()),
                    };
                    if let Err(e) = cmd {
                        eprintln!("sudare: {e}");
                    }
                }
                other if other.starts_with("rotate ") => {
                    let rest = other[7..].trim();
                    if let Err(e) = run_rotate_cli(&rest.split_whitespace().map(String::from).collect::<Vec<_>>()) {
                        eprintln!("sudare: {e}");
                    }
                }
                other if other.starts_with("contrast ") => {
                    match other[9..].trim().parse::<u32>() {
                        Ok(pct) => match monitors().into_iter().find(|m| m.primary).map(|m| m.id) {
                            Some(id) => match set_contrast(&id, pct) {
                                Ok(()) => eprintln!("sudare: contrast {}% on {id}", pct.min(100)),
                                Err(e) => eprintln!("sudare: contrast failed: {e}"),
                            },
                            None => eprintln!("sudare: no primary monitor"),
                        },
                        Err(_) => eprintln!("sudare: bad contrast {:?} (want 0-100)", &other[9..]),
                    }
                }
                "caps" => {
                    for m in monitors() {
                        eprintln!("sudare: {} caps={:?}", m.id, caps_of(&m.id));
                    }
                }
                "vcp" => {
                    for m in monitors() {
                        for code in [
                            display_core::vcp::VOLUME,
                            display_core::vcp::INPUT_SOURCE,
                            display_core::vcp::COLOR_TEMPERATURE,
                            display_core::vcp::POWER_STATE,
                        ] {
                            eprintln!("sudare: {} vcp 0x{code:02x}={:?}", m.id, vcp_of(&m.id, code));
                        }
                    }
                }
                other if other.starts_with("vcp ") => {
                    let mut it = other[4..].split_whitespace();
                    let code = it
                        .next()
                        .and_then(|t| u8::from_str_radix(t.trim_start_matches("0x"), 16).ok());
                    let raw = it.next().and_then(|t| t.parse::<u32>().ok());
                    let confirmed = it.next() == Some("now");
                    match code {
                        Some(code) => match monitors().into_iter().find(|m| m.primary).map(|m| m.id) {
                            Some(id) => match raw {
                                None => eprintln!("sudare: {id} vcp 0x{code:02x}={:?}", vcp_of(&id, code)),
                                Some(_) if display_core::write_needs_confirmation(code) && !confirmed => eprintln!(
                                    "sudare: VCP 0x{code:02x} can blank the screen; append 'now' to confirm"
                                ),
                                Some(raw) => match write_vcp(&id, code, raw) {
                                    Ok(()) => eprintln!("sudare: vcp 0x{code:02x}={raw} on {id}"),
                                    Err(e) => eprintln!("sudare: vcp failed: {e}"),
                                },
                            },
                            None => eprintln!("sudare: no primary monitor"),
                        },
                        None => eprintln!("sudare: bad code {:?} (hex, like 0x62)", &other[4..]),
                    }
                }
                "volume" => {
                    for m in monitors() {
                        eprintln!("sudare: {} volume={:?}", m.id, vcp_of(&m.id, display_core::vcp::VOLUME));
                    }
                }
                other if other.starts_with("volume ") => {
                    match other[7..].trim().parse::<u32>() {
                        Ok(pct) => match monitors().into_iter().find(|m| m.primary).map(|m| m.id) {
                            Some(id) => match vcp_of(&id, display_core::vcp::VOLUME) {
                                Some((_, max)) => match write_vcp(
                                    &id,
                                    display_core::vcp::VOLUME,
                                    display_core::vcp_raw(pct, max),
                                ) {
                                    Ok(()) => eprintln!("sudare: volume {}% on {id}", pct.min(100)),
                                    Err(e) => eprintln!("sudare: volume failed: {e}"),
                                },
                                None => eprintln!("sudare: {id} has no DDC volume control"),
                            },
                            None => eprintln!("sudare: no primary monitor"),
                        },
                        Err(_) => eprintln!("sudare: bad volume {:?} (want 0-100)", &other[7..]),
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
                other if other == "theme" || other == "theme status" => {
                    let st = settings::load().0;
                    let dark = if st.theme == theme::ThemePref::Schedule {
                        st.night_light
                            .as_ref()
                            .map(nightlight::theme_is_dark)
                            .unwrap_or(false)
                    } else {
                        st.theme.dark(false)
                    };
                    eprintln!("sudare: theme={} dark={dark} schedule={}", st.theme, st.theme == theme::ThemePref::Schedule);
                }
                other if other.starts_with("theme ") => {
                    let arg = other["theme ".len()..].trim();
                    if let Ok(pref) = arg.parse::<theme::ThemePref>() {
                        let mut cur = settings::load().0;
                        cur.theme = pref;
                        match settings::save(&cur) {
                            Ok(()) => eprintln!("sudare: theme={pref}"),
                            Err(e) => eprintln!("sudare: saving settings: {e}"),
                        }
                        commands.update(move |s, _| {
                            s.theme = pref;
                            s.theme_override = None;
                            s.theme_resolved_dark = None;
                        });
                    } else {
                        eprintln!("sudare: unknown theme {arg:?} (system|light|dark|schedule)");
                    }
                }
                "night-light" | "night-light status" => {
                    for line in nightlight::status_lines() {
                        eprintln!("sudare: {line}");
                    }
                }
                other if other == "night-light on" || other == "night-light off" => {
                    let want = other == "night-light on";
                    let mut cur = settings::load().0;
                    let Some(mut nl) = cur.night_light.clone() else {
                        eprintln!("sudare: night light is not configured (see the Settings tab)");
                        continue;
                    };
                    nl.enabled = want;
                    cur.night_light = Some(nl);
                    match settings::save(&cur) {
                        Ok(()) => {
                            eprintln!(
                                "sudare: night light {} (gamma worker picks it up within a second)",
                                if want { "on" } else { "off" }
                            );
                        }
                        Err(e) => eprintln!("sudare: saving settings: {e}"),
                    }
                }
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
                        save_settings(s);
                    });
                    let p = next.load(std::sync::atomic::Ordering::Relaxed);
                    set_pinned(p);
                    eprintln!("sudare: pinned={p}");
                }
                "status" => eprintln!("sudare: visible={}", commands.is_visible()),
                "hotkeys" => {
                    eprintln!("sudare: deprecated: `hotkeys` — use `shortcuts list`");
                    // Round-trip the app-thread status back out (same Arc pattern
                    // as the pin command).
                    let out = Arc::new(Mutex::new(String::new()));
                    let out_in = out.clone();
                    commands.update(move |s, _| *out_in.lock().unwrap() = s.hotkey_status.clone());
                    // update() is queued on the app thread; wait briefly for it.
                    let mut msg = String::new();
                    for _ in 0..50 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        msg = out.lock().unwrap().clone();
                        if !msg.is_empty() {
                            break;
                        }
                    }
                    eprintln!("sudare: hotkeys {msg}");
                }
                other if other.starts_with("profile save ") => {
                    let name = other["profile save ".len()..].trim();
                    match save_named_profile(name) {
                        Ok(()) => eprintln!("sudare: saved profile {name}"),
                        Err(e) => eprintln!("sudare: {e}"),
                    }
                }
                other if other.starts_with("profile ") => {
                    let rest = other["profile ".len()..].trim();
                    let words: Vec<String> = rest.split_whitespace().map(str::to_string).collect();
                    // Editing subcommands share the CLI parser; a bare name applies.
                    if matches!(
                        words.first().map(String::as_str),
                        Some("save" | "list" | "ignore-missing" | "audio" | "rename")
                    ) {
                        run_profile_cli(&words);
                    } else {
                        report_profile(apply_named_profile(rest), rest);
                        commands.show();
                    }
                }
                "positions" => {
                    for m in monitors() {
                        match m.rect {
                            Some(r) => eprintln!(
                                "sudare: {} x={} y={} w={} h={}",
                                m.id, r.x, r.y, r.width, r.height
                            ),
                            None => eprintln!("sudare: {} no rectangle", m.id),
                        }
                    }
                }
                other if other.starts_with("positions ") => {
                    // `positions <id> <x> <y> [<id> <x> <y> ...]`: move every
                    // named source in one apply; the rest keep their spots.
                    match parse_positions(&other["positions ".len()..], &monitors()) {
                        Ok(pairs) => match set_positions(&pairs) {
                            Ok(()) => eprintln!("sudare: moved {} display(s)", pairs.len()),
                            Err(e) => eprintln!("sudare: positions failed: {e}"),
                        },
                        Err(e) => eprintln!("sudare: {e}"),
                    }
                }
                "primary" => {
                    report_profile(apply_named_profile("primary"), "primary");
                    commands.show();
                }
                other => eprintln!(
                    "sudare: unknown command {other:?} (status | monitors | positions [<id> <x> <y> ...] | brightness [pct] | contrast [pct] | volume [pct] | vcp <code> [raw now] | caps | scale [pct|--step n|restore|live <pct>|<mon> <pct>] | rotate [<mon>] <0|90|180|270|name> | audio [endpoint] | apply WxH@Hz | hdr on|off | hotkey <name> <chord> | hotkeys | shortcuts [list [--json]|set <action> <chord>|clear <action>|reset <action>|defaults on|off] | profile <name> | profile save <name> | profile ignore-missing <name> on|off | profile audio <name> <endpoint|none> | profile list | primary | pin [on|off] | displaychange | open | show | hide | focus | close | quit | help)"
                ),
            }
        }
    });

    // Kick the poll loop once: `poll` is otherwise only reached through
    // window/tray events, and the borderless rules and the theme schedule
    // need a first tick to arm their own wake timers.
    let _ = APP.set(app.handle());
    app.handle()
        .update(|_, tx| tx.wake_after(std::time::Duration::from_secs(1)));
    app.run();
    drop(tray_slot.lock().unwrap_or_else(|e| e.into_inner()).take());
}

/// `shortcuts <words>` against one settings value: edit, mirror and save.
/// Returns the lines to print. Shared by the CLI and the stdin command.
fn run_shortcuts_words(
    words: &[String],
    st: &mut settings::Settings,
) -> Result<Vec<String>, String> {
    let mut reg = shortcuts::Registry::from_settings(st);
    let word = |i: usize| words.get(i).map(String::as_str);
    match word(0) {
        Some(w) if is_help_token(w) => Ok(vec![cli_help(Some("shortcuts"))]),
        Some("list") | None => {
            let mut out = vec![format!("defaults: {}", if reg.defaults { "on" } else { "off" })];
            for action in &reg.actions {
                let chord = reg
                    .chord(&action.id)
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "-".into());
                let explicit = match reg.bindings.get(&action.id) {
                    Some(Some(_)) => " (set)",
                    Some(None) => " (cleared)",
                    None => "",
                };
                let flag = if action.enabled { "" } else { " [inactive]" };
                out.push(format!("{:<24} {:<7} {chord}{explicit}{flag}", action.id, action.group.label()));
            }
            let conflicts = reg.conflicts();
            for c in conflicts {
                out.push(format!("conflict: {} is bound to {}", c.chord, c.actions.join(", ")));
            }
            Ok(out)
        }
        Some("set") => {
            let (Some(id), Some(text)) = (word(1), word(2)) else {
                return Err("shortcuts set <action> <chord>".into());
            };
            if reg.action(id).is_none() {
                return Err(format!("unknown action {id:?} (see `sudare shortcuts list`)"));
            }
            let chord = display_core::parse_chord(text)
                .ok_or_else(|| format!("bad chord {text:?} (modifier + key, e.g. ctrl+alt+l)"))?;
            if let Some((other, _)) = reg
                .registrations()
                .into_iter()
                .find(|(other, c)| other != id && *c == chord)
            {
                return Err(format!("{chord} is already bound to {other}"));
            }
            reg.set(id, Some(chord));
            reg.apply_to_settings(st);
            settings::save(st).map_err(|e| format!("saving settings: {e}"))?;
            Ok(vec![format!("{id}: {chord} saved")])
        }
        Some("clear") => {
            let Some(id) = word(1) else {
                return Err("shortcuts clear <action>".into());
            };
            if reg.action(id).is_none() {
                return Err(format!("unknown action {id:?} (see `sudare shortcuts list`)"));
            }
            reg.clear(id);
            reg.apply_to_settings(st);
            settings::save(st).map_err(|e| format!("saving settings: {e}"))?;
            Ok(vec![format!("{id}: cleared")])
        }
        Some("reset") => {
            let Some(id) = word(1) else {
                return Err("shortcuts reset <action>".into());
            };
            if reg.action(id).is_none() {
                return Err(format!("unknown action {id:?} (see `sudare shortcuts list`)"));
            }
            reg.reset(id);
            reg.apply_to_settings(st);
            settings::save(st).map_err(|e| format!("saving settings: {e}"))?;
            Ok(vec![format!("{id}: back to its default")])
        }
        Some("defaults") => {
            let on = match word(1) {
                Some("on") => true,
                Some("off") => false,
                _ => return Err("shortcuts defaults on|off".into()),
            };
            reg.defaults = on;
            reg.apply_to_settings(st);
            settings::save(st).map_err(|e| format!("saving settings: {e}"))?;
            Ok(vec![format!("defaults: {}", if on { "on" } else { "off" })])
        }
        Some(other) => Err(format!(
            "unknown shortcuts command {other:?} (list | set <action> <chord> | clear <action> | reset <action> | defaults on|off)"
        )),
    }
}

fn run_shortcuts_cli(args: &[String]) -> bool {
    if args.iter().any(|a| is_help_token(a)) {
        println!("{}", cli_help(Some("shortcuts")));
        return true;
    }
    if args.first().map(String::as_str) == Some("list")
        && args.get(1).map(String::as_str) == Some("--json")
    {
        let reg = shortcuts::Registry::from_settings(&settings::load().0);
        let actions: Vec<_> = reg
            .actions
            .iter()
            .map(|a| {
                serde_json::json!({
                    "id": a.id,
                    "group": a.group.label(),
                    "label": a.label,
                    "enabled": a.enabled,
                    "chord": reg.chord(&a.id).map(|c| c.to_string()),
                    "explicit": reg.bindings.get(&a.id).map(|v| v.clone()),
                })
            })
            .collect();
        let v = serde_json::json!({
            "defaults": reg.defaults,
            "actions": actions,
            "conflicts": reg.conflicts().iter().map(|c| serde_json::json!({
                "chord": c.chord.to_string(),
                "actions": c.actions,
            })).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return true;
    }
    let mut st = settings::load().0;
    match run_shortcuts_words(args, &mut st) {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            true
        }
        Err(e) => {
            eprintln!("sudare: {e}");
            false
        }
    }
}

/// The step to store so `target` percent shows, given the live scale and the
/// stored step. The step is relative to the recommended scale, which the two
/// imply; a state that implies a recommended scale off the ladder is refused.
fn scale_step_for(target: u32, current: u32, stored: i32) -> Result<i32, String> {
    let Some(t) = display_core::scale_index(target) else {
        return Err(format!("{target}% is not a standard step"));
    };
    let Some(c) = display_core::scale_index(current) else {
        return Err(format!("current scale {current}% is not a standard step; refusing to guess"));
    };
    let rec = c as i32 - stored;
    if !(0..display_core::SCALE_STEPS.len() as i32).contains(&rec) {
        return Err(format!(
            "inconsistent state: {current}% at step {stored} implies recommended index {rec}"
        ));
    }
    Ok(t as i32 - rec)
}

/// One line per monitor (or one when `only` is given): live scale, the
/// stored step and its registry key.
fn print_scale_for(only: Option<&display_core::MonitorInfo>) {
    let list: Vec<display_core::MonitorInfo> = match only {
        Some(m) => vec![m.clone()],
        None => monitors(),
    };
    for m in list {
        let eff = m.scale_percent.map(|p| format!("{p}%")).unwrap_or_else(|| "-".into());
        match scale_setting_of(&m.id) {
            Ok(Some((key, step))) => {
                eprintln!("sudare: {} scale={eff} step={step} key={key}", m.id)
            }
            Ok(None) => eprintln!("sudare: {} scale={eff} no stored step", m.id),
            Err(e) => eprintln!("sudare: {} scale={eff} stored step unreadable: {e}", m.id),
        }
    }
}

fn scale_json_one(m: &display_core::MonitorInfo) -> serde_json::Value {
    let setting = scale_setting_of(&m.id);
    let mut out = serde_json::json!({
        "id": m.id,
        "scale": m.scale_percent,
        "choices": scale_choices_of(&m.id).ok(),
        "rotation": m.rotation.map(|r| r.label()),
    });
    match setting {
        Ok(Some((key, step))) => {
            out["step"] = step.into();
            out["key"] = key.into();
        }
        Ok(None) => {}
        Err(e) => out["error"] = e.into(),
    }
    out
}

/// The scale readout as JSON: per monitor the effective scale, plus the
/// stored step and registry key (or why they could not be read).
fn scale_json() -> serde_json::Value {
    serde_json::Value::Array(monitors().iter().map(scale_json_one).collect())
}

/// `scale <pct>`/`scale restore` on the primary, from the stdin command
/// surface (same guards as the CLI, prints the same lines).
fn apply_scale_stdin(arg: &str) -> Result<String, String> {
    let m = monitors()
        .into_iter()
        .find(|m| m.primary)
        .ok_or("no primary monitor")?;
    apply_scale_for(&m, arg).map(|_| String::new())
}

/// Set one monitor's scale to a standard step. Guarded: only standard
/// percentages, a readable stored step, a self-consistent current state, and
/// the old value backed up before the write. Applies at the next sign-in
/// (the `--live` path applies immediately instead).
fn apply_scale_for(m: &display_core::MonitorInfo, arg: &str) -> Result<(), String> {
    let cur = m.scale_percent.ok_or("the OS reports no current scale")?;
    let (key, old) = scale_setting_of(&m.id)?
        .ok_or("no stored scale step; refusing to write blind")?;
    eprintln!("sudare: {} scale now {cur}% step={old} key={key}", m.id);

    // `restore` puts back the backed-up value: the only way back before the
    // sign-in that makes a written step take effect.
    if arg == "restore" {
        let line = restore_scale_step_of(&m.id, &scale_backup_path())?;
        eprintln!("sudare: {line}");
        eprintln!("sudare: sign out and back in to apply it");
        return Ok(());
    }

    // `--step <n>` writes a step as-is (for the pending state a sign-in has
    // not resolved yet); a percentage goes through the ladder.
    let (step, want) = match arg.strip_prefix("--step ") {
        Some(n) => {
            let step: i32 = n.trim().parse().map_err(|_| format!("bad step {n:?}"))?;
            (step, format!("step {step}"))
        }
        None => {
            let pct: u32 = arg
                .parse()
                .map_err(|_| format!("bad scale {arg:?} (want a percent, --step <n> or restore)"))?;
            if display_core::scale_index(pct).is_none() {
                return Err(format!("{pct}% is not a standard step ({:?})", display_core::SCALE_STEPS));
            }
            match scale_step_for(pct, cur, old) {
                Ok(step) => (step, format!("{pct}%")),
                Err(e) => {
                    return Err(format!("{e}; a pending write can be undone with `scale restore`"))
                }
            }
        }
    };
    if step == old {
        eprintln!("sudare: already at step {old}");
        return Ok(());
    }
    let line = set_scale_step_of(&m.id, step, &scale_backup_path())?;
    eprintln!("sudare: {line}");
    eprintln!("sudare: sign out and back in to apply {want}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        settings, Pane, confirm_step, discard_arrangement, draft_error, effective_rect, hotkey_bindings,
        registered_hotkey_bindings, parse_mode,
        staged_for,
        parse_positions, preview_boxes, reorder, scale_step_for, sort_audio_by_preference, tray_menu,
        merge_audio_order, visible_audio, audio_cleanup_catalog, audio_ref_labels, purge_audio_refs,
        tray_tooltip, State, PREVIEW_PAD,
    };

    #[test]
    fn reorder_moves_and_ignores_a_stale_index() {
        let mut ids: Vec<String> = ["a", "b", "c"].iter().map(|x| x.to_string()).collect();
        assert!(reorder(&mut ids, 0, 2));
        assert_eq!(ids, ["b", "c", "a"]);
        assert!(reorder(&mut ids, 2, 0));
        assert_eq!(ids, ["a", "b", "c"]);
        // A drag index past the end changes nothing.
        assert!(!reorder(&mut ids, 3, 0));
        assert_eq!(ids, ["a", "b", "c"]);
    }

    /// Bare State for draft/geometry tests: fixture monitors, nothing else.
    fn test_state() -> State {
        State {
            mode: String::new(),
            changes: 0,
            revealed: 0,
            show_on_change: false,
            shortcut: String::new(),
            source: "test",
            login_on: false,
            pinned: false,
            theme: crate::theme::ThemePref::System,
            accent: 0,
            reduce_motion: false,
            audio_order: Vec::new(),
            audio_sort: rune_kit::SortableState::default(),
            audio_priority_open: false,
            show_unavailable_audio: true,
            audio_cleanup_open: false,
            audio_cleanup_include_unavailable: false,
            pane: Pane::Displays,
            detached: Vec::new(),
            pending_display_refresh: 0,
            night_light: None,
            theme_resolved_dark: None,
            pending_theme_dark: None,
            theme_override: None,
            windows_theme: false,
            windows_theme_prev: None,
            monitors: display_core::fixture_monitors(),
            selected: 0,
            mode_idx: 0,
            brightness: None,
            contrast: None,
            volume: None,
            input_src: None,
            color_temp: None,
            power_state: None,
            controls_loading: false,
            apply_msg: String::new(),
            hotkey_status: String::new(),
            shortcuts: crate::shortcuts::Registry::default(),
            shortcut_groups_open: std::collections::HashMap::new(),
            chord_recorders: std::collections::BTreeMap::new(),
            hotkey_msg: String::new(),
            sleep: None,
            sleep_original: None,
            pending_sleep: None,
            sleep_msg: String::new(),
            profiles: Vec::new(),
            profile_sel: 0,
            profile_audio_sort: rune_kit::SortableState::default(),
            profile_audio_select: rune_kit::SelectState::default(),
            new_profile: rune::TextEdit::new(""),
            drag: None,
            toast: None,
            pending_action: None,
            mode_select: rune_kit::SelectState::default(),
        scale_select: rune_kit::SelectState::default(),
        main_scale_select: rune_kit::SelectState::default(),
        main_scale: None,
        main_scale_monitor: None,
        dlg_scale: None,
        dlg_scale_monitor: None,
            display_sort: rune_kit::SortableState::default(),
            draft_pos: std::collections::HashMap::new(),
            arrange_drag: None,
            arrange_msg: String::new(),
            details_open: false,
            borderless: None,
            app_display: None,
            desktop_chrome: None,
            dc_tracker: None,
            dc_prev_down: false,
            dc_msg: String::new(),
            dc_live_icons: None,
            dc_live_taskbar: None,
            profile_busy: false,
            border_retry: std::collections::HashMap::new(),
            border_rule_ids: std::collections::HashSet::new(),
            app_display_placed: std::collections::HashSet::new(),
            own_process_hwnds: std::collections::HashSet::new(),
            border_windows: Vec::new(),
            border_window_select: rune_kit::SelectState::default(),
            border_msg: String::new(),
            nl_manual: ("07:00".into(), "22:00".into()),
            nl_location: (35.68, 139.69),
            nl_day_time_input: rune::TextEdit::new("07:00"),
            nl_night_time_input: rune::TextEdit::new("22:00"),
            nl_lat_input: rune::TextEdit::new("35.68"),
            nl_lon_input: rune::TextEdit::new("139.69"),
            nl_whitelist_input: rune::TextEdit::new(""),
            audio_endpoints: Vec::new(),
            audio_default: None,
            confirm: None,
        }
    }

    #[test]
    fn audio_preference_orders_saved_ids_then_available_then_name() {
        let ep = |id: &str, name: &str, available: bool| display_core::AudioEndpoint {
            id: id.into(),
            name: name.into(),
            available,
        };
        let mut list = vec![
            ep("c", "Zeta", true),
            ep("a", "Alpha", true),
            ep("b", "Beta", false),
        ];
        // Saved order wins over availability and name.
        sort_audio_by_preference(&mut list, &["b".into(), "c".into()]);
        let ids: Vec<&str> = list.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["b", "c", "a"]);

        // Nothing saved: available first, then by name.
        sort_audio_by_preference(&mut list, &[]);
        let ids: Vec<&str> = list.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["a", "c", "b"]);
    }

    #[test]
    fn audio_merge_keeps_hidden_ids_in_their_slots() {
        let v = |ids: &[&str]| ids.iter().map(|i| i.to_string()).collect::<Vec<_>>();
        // Hidden TV at the front keeps slot 0; visible reorder fills the rest.
        let merged = merge_audio_order(&v(&["tv", "spk", "hp"]), &v(&["hp", "spk"]), &v(&["tv"]));
        assert_eq!(merged, v(&["tv", "hp", "spk"]));
        // Hidden in the middle.
        let merged = merge_audio_order(&v(&["spk", "tv", "hp"]), &v(&["hp", "spk"]), &v(&["tv"]));
        assert_eq!(merged, v(&["hp", "tv", "spk"]));
        // Nothing hidden: plain reorder.
        let merged = merge_audio_order(&v(&["a", "b"]), &v(&["b", "a"]), &[]);
        assert_eq!(merged, v(&["b", "a"]));
        // A visible id missing from the old order appends in visible order.
        let merged = merge_audio_order(&v(&["a"]), &v(&["a", "b"]), &[]);
        assert_eq!(merged, v(&["a", "b"]));
    }

    #[test]
    fn audio_filter_and_cleanup_catalogue() {
        let ep = |id: &str, name: &str, available: bool| display_core::AudioEndpoint {
            id: id.into(),
            name: name.into(),
            available,
        };
        let list = vec![
            ep("tv", "TV (HDMI)", false),
            ep("spk", "Speakers", true),
            ep("audient-old", "USB Audio", false),
        ];
        // View filter: hidden drops unavailable, shown keeps all.
        assert_eq!(visible_audio(list.clone(), false).len(), 1);
        assert_eq!(visible_audio(list.clone(), true).len(), 3);

        let mut st = settings::Settings::default();
        st.audio_order = vec!["tv".into(), "ghost".into(), "spk".into()];
        let mut tv = settings::ProfileEntry::default();
        tv.audio = settings::AudioSetting::from_slice(&["audient-old".into(), "ghost".into()]);
        st.profiles.insert("tv-night".into(), tv);

        let catalog = audio_cleanup_catalog(&st, &list);
        // `ghost` is referenced twice but is one orphan — Windows knows nothing of it.
        assert_eq!(catalog.orphans, vec!["ghost".to_string()]);
        let unav: Vec<&str> = catalog.unavailable.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(unav, ["tv", "audient-old"]);
        assert_eq!(audio_ref_labels(&st, "ghost"), ["priority order", "profile 'tv-night'"]);

        // Purging orphans only: the TV (off) keeps its saved references.
        assert_eq!(purge_audio_refs(&mut st, &["ghost".to_string()]), 2);
        assert_eq!(st.audio_order, vec!["tv".to_string(), "spk".to_string()]);
        let kept = st.profiles["tv-night"].audio.clone().map(settings::AudioSetting::into_vec).unwrap_or_default();
        assert_eq!(kept, vec!["audient-old".to_string()]);

        // Opt-in unavailable purge drops the rest.
        assert_eq!(purge_audio_refs(&mut st, &["tv".to_string(), "audient-old".to_string()]), 2);
        assert!(st.profiles["tv-night"].audio.is_none());
    }

    #[test]
    fn staged_pick_only_counts_for_its_own_monitor() {
        // The bug: a pick made in the dropdown was shown for another monitor
        // (or dropped entirely) because the staged value was read without
        // checking which monitor it belonged to.
        assert_eq!(staged_for(Some(175), Some("DISPLAY1"), "DISPLAY1"), Some(175));
        assert_eq!(staged_for(Some(175), Some("DISPLAY1"), "DISPLAY2"), None);
        assert_eq!(staged_for(Some(175), None, "DISPLAY1"), None);
        assert_eq!(staged_for(None, Some("DISPLAY1"), "DISPLAY1"), None);
    }

    #[test]
    fn tray_menu_lists_profiles_and_only_offers_keep_when_pending() {
        use rune::TrayItem;
        let names = vec!["work".to_string(), "gaming".to_string()];
        // Flattens the menu, descending into submenus: profile entries live
        // inside the Profiles submenu.
        fn ids(items: Vec<TrayItem>) -> Vec<String> {
            let mut out = Vec::new();
            for item in items {
                match item {
                    TrayItem::Action { id, .. } => out.push(id),
                    TrayItem::Submenu { items, .. } => out.extend(ids(items)),
                    _ => {}
                }
            }
            out
        }
        let idle = ids(tray_menu(&names, false, false, false, None, ("System", false, false), false, false));
        assert!(idle.contains(&"profile:work".to_string()));
        assert!(!idle.contains(&"keep".to_string()));

        let pending = ids(tray_menu(&names, false, false, false, Some("gaming"), ("Schedule", false, true), true, true));
        assert!(pending.contains(&"keep".to_string()));
        assert!(pending.contains(&"revert".to_string()));

        // No profiles: the submenu still exists, with a placeholder entry.
        let empty = ids(tray_menu(&[], false, false, false, None, ("System", false, false), false, false));
        assert!(empty.contains(&"profile:none".to_string()));
        assert_eq!(tray_tooltip(Some("gaming")), "Sudare - gaming applied, waiting to be kept");
        assert_eq!(tray_tooltip(None), "Sudare - click to open");
    }

    #[test]
    fn parse_mode_accepts_wxh_hz_and_rejects_junk() {
        let m = parse_mode("2560x1440@60").expect("valid mode");
        assert_eq!((m.width, m.height, m.refresh_hz), (2560, 1440, 60));
        assert!(parse_mode("2560x1440").is_none());
        assert!(parse_mode("2560@60").is_none());
        assert!(parse_mode("axb@c").is_none());
    }

    #[test]
    fn draft_error_refuses_overlap_and_gaps() {
        use display_core::Rect;
        let r = |x, y, w, h| ("m".to_string(), Rect { x, y, width: w, height: h });
        // Side by side, touching: valid.
        assert!(draft_error(&[r(0, 0, 1920, 1080), r(1920, 0, 1920, 1080)]).is_ok());
        // Overlap.
        assert!(draft_error(&[r(0, 0, 1920, 1080), r(1000, 0, 1920, 1080)]).is_err());
        // Gap: connected check refuses.
        assert!(draft_error(&[r(0, 0, 1920, 1080), r(3000, 0, 1920, 1080)]).is_err());
        // Off the coordinate range.
        assert!(draft_error(&[r(0, 0, 1920, 1080), r(2_000_000, 0, 1920, 1080)]).is_err());
        assert!(draft_error(&[]).is_err());
    }

    #[test]
    fn effective_rect_uses_the_draft_origin_and_falls_back_to_live() {
        use display_core::Rect;
        let ms = display_core::fixture_monitors();
        let mut s = test_state();
        // The fixture's second monitor sits at 3840,0.
        assert_eq!(effective_rect(&s, &ms[1]).map(|r| (r.x, r.y)), Some((3840, 0)));
        s.draft_pos.insert(ms[1].id.clone(), (4000, 100));
        assert_eq!(
            effective_rect(&s, &ms[1]),
            Some(Rect { x: 4000, y: 100, width: 1920, height: 1080 })
        );
        // The untouched monitor keeps its live rect.
        assert_eq!(effective_rect(&s, &ms[0]).map(|r| (r.x, r.y)), Some((0, 0)));
        // Discard clears it.
        discard_arrangement(&mut s);
        assert!(s.draft_pos.is_empty());
        assert_eq!(effective_rect(&s, &ms[1]).map(|r| (r.x, r.y)), Some((3840, 0)));
    }

    #[test]
    fn preview_boxes_preserve_aspect_and_place_side_by_side() {
        let rects = [(0, 0, 3840u32, 2160u32), (3840, 0, 1920, 1080)];
        let bx = preview_boxes(&rects, 260.0, 132.0);
        assert_eq!(bx.len(), 2);
        let (l0, t0, w0, h0) = bx[0];
        let (l1, t1, w1, h1) = bx[1];
        // Same aspect as the source rectangles.
        assert!((w0 / h0 - 3840.0 / 2160.0).abs() < 0.01);
        assert!((w1 / h1 - 1920.0 / 1080.0).abs() < 0.01);
        // Second monitor touches the first one's right edge, top-aligned.
        assert!((l1 - (l0 + w0)).abs() < 0.01);
        assert!((t0 - t1).abs() < 0.01);
        // The whole layout scales to the padded canvas width (5760x2160 ->
        // 260 - 2 * PREVIEW_PAD wide) and sits inside the padding.
        assert!((l0 - PREVIEW_PAD).abs() < 0.01, "{l0}");
        assert!((w0 + w1 - (260.0 - 2.0 * PREVIEW_PAD)).abs() < 0.01);
        // Height is also inside the padded canvas.
        assert!(t0 >= PREVIEW_PAD && t0 + h0 <= 132.0 - PREVIEW_PAD + 0.01);
        // Negative coordinates and gaps are honoured.
        let gap = [(0, 0, 1000, 500), (-1000, 200, 500, 500)];
        let g = preview_boxes(&gap, 200.0, 200.0);
        assert!(g[1].0 < g[0].0);
        assert!(g[1].1 > g[0].1);
        assert!(preview_boxes(&[], 260.0, 132.0).is_empty());
    }

    #[test]
    fn parse_positions_takes_triples_and_refuses_unknown_ids() {
        let ms = display_core::fixture_monitors();
        let id = ms[1].id.clone();
        let parsed = parse_positions(&format!("{id} 100 -50"), &ms).expect("valid triples");
        assert_eq!(parsed, vec![(id.clone(), 100, -50)]);
        assert!(parse_positions("", &ms).is_err());
        assert!(parse_positions("a 1", &ms).is_err());
        assert!(parse_positions("nope 1 2",&ms).is_err());
        assert!(parse_positions(&format!("{id} x 2"), &ms).is_err());
    }

    #[test]
    fn hotkey_overrides_apply_and_junk_falls_back() {
        // Profiles are user-defined; the reserved bindings are primary,
        // borderless and sleep-display. A saved chord overrides the default
        // for its name; junk falls back instead of disabling it.
        let mut st = crate::settings::Settings::default();
        st.hotkeys.insert("primary".into(), "ctrl+shift+alt+f14".into());
        st.hotkeys.insert("gaming".into(), "not a chord".into());
        let b = hotkey_bindings(&st);
        assert_eq!(b[0].1.key, display_core::ChordKey::F14);
        // The junk entry is dropped, so the working default stays in place.
        assert!(b.iter().all(|(n, _)| n != "gaming"));
    }

    #[test]
    fn registered_hotkeys_include_user_and_night_light_bindings() {
        // A legacy file has no `shortcuts` block: the registry migrates the
        // two old maps at load, and every name gets its namespaced id.
        let mut st = crate::settings::Settings::default();
        st.hotkeys.insert("primary".into(), "ctrl+shift+alt+f14".into());
        st.hotkeys.insert("gaming".into(), "ctrl+shift+alt+pgup".into());
        st.hotkeys.insert("night-light-toggle".into(), "ctrl+shift+alt+pgdn".into());
        let mut nl = crate::nightlight::NightLightSettings::default();
        nl.hotkeys.insert("temp-up".into(), "ctrl+shift+alt+home".into());
        st.night_light = Some(nl);
        st.shortcuts = crate::shortcuts::migrate_legacy(&st.hotkeys, st.night_light.as_ref());
        let b = registered_hotkey_bindings(&st);
        assert!(
            b.iter()
                .any(|(n, c)| n == "window.primary" && c.key == display_core::ChordKey::F14)
        );
        assert!(b.iter().any(|(n, _)| n == "profile.gaming"));
        assert!(b.iter().any(|(n, _)| n == "nightlight.toggle"));
        assert!(b.iter().any(|(n, _)| n == "nightlight.temp-up"));
    }

    fn relative_luminance(c: rune::Color) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    fn contrast_ratio(a: rune::Color, b: rune::Color) -> f32 {
        let (a, b) = (relative_luminance(a), relative_luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn arrangement_text_meets_wcag_contrast() {
        for dark in [false, true] {
            // The arrangement boxes draw with the Spaceman roles (view()): the
            // selected one is `layer_03` with body text, the others `bg_base`
            // with muted text.
            let kit = crate::theme::kit(dark, 0);
            let p = crate::ui::paint::Paint::new(&kit);
            let active = contrast_ratio(p.text(), p.k.c.layer_03);
            let inactive = contrast_ratio(p.muted(), p.k.c.bg_base);
            println!("dark={dark} active={active:.2} inactive={inactive:.2}");
            assert!(
                active >= 4.5,
                "active monitor text contrast {active:.2} (dark={dark})"
            );
            assert!(
                inactive >= 4.5,
                "inactive monitor text contrast {inactive:.2} (dark={dark})"
            );
        }
    }

    #[test]
    fn confirm_timer_counts_down_then_reverts() {
        // Deadline 15 s out: wake every second, redraw only when the shown second changes.
        assert_eq!(confirm_step(15.0, 0.0, 15), (Some(1.0), false, false));
        assert_eq!(confirm_step(15.0, 0.6, 15), (Some(1.0), false, false));
        // ceil() only steps down once a whole second has elapsed.
        assert_eq!(confirm_step(15.0, 1.2, 15), (Some(1.0), true, false));
        // Last second: wake exactly the remainder instead of a full second.
        let (wake, redraw, revert) = confirm_step(15.0, 14.4, 1);
        assert!(!redraw && !revert);
        assert!((wake.unwrap() - 0.6).abs() < 1e-9);
        // Expiry reverts, and stays reverted if poll runs late.
        assert_eq!(confirm_step(15.0, 15.0, 1), (None, true, true));
        assert_eq!(confirm_step(15.0, 16.0, 0), (None, true, true));
    }


    #[test]
    fn scale_step_is_relative_to_the_implied_recommended_scale() {
        // 150% at step 0 means 150% is recommended: one step up is +1.
        assert_eq!(scale_step_for(175, 150, 0), Ok(1));
        assert_eq!(scale_step_for(125, 150, 0), Ok(-1));
        // Already there.
        assert_eq!(scale_step_for(150, 150, 0), Ok(0));
        // 100% at step -3 implies recommended index 3 (175%): no change.
        assert_eq!(scale_step_for(100, 100, -3), Ok(-3));
        // A state implying a recommended scale below the ladder is refused.
        assert!(scale_step_for(175, 100, 1).is_err());
        // Non-standard inputs are refused, never clamped.
        assert!(scale_step_for(333, 150, 0).is_err());
        assert!(scale_step_for(175, 151, 0).is_err());
    }

}
