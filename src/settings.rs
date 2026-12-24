//! Settings load with legacy fallback.
//!
//! The Tauri fork stores settings at `<appdata>/com.zpix1.windisplay/settings.json`.
//! Read order new → legacy, write new only, so the replacement can take
//! over from the previous app without losing tuned settings.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::nightlight::NightLightSettings;
use crate::shortcuts::ShortcutsSettings;
use crate::theme::ThemePref;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    New,
    Legacy,
    #[default]
    Default,
}

impl Source {
    pub fn label(&self) -> &'static str {
        match self {
            Source::New => "new",
            Source::Legacy => "legacy (com.zpix1.windisplay)",
            Source::Default => "defaults",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Inner {
    pub keyboard_brightness_shortcut: Option<String>,
    // Legacy JSON spells these with an uppercase UI; serde camelCase would expect Ui.
    #[serde(rename = "shouldHideUIOnFocusOut")]
    pub should_hide_ui_on_focus_out: Option<bool>,
    pub show_startup_notification: Option<bool>,
    #[serde(rename = "showUIOnMonitorChange")]
    pub show_ui_on_monitor_change: Option<bool>,
    // Sudare-only: pin the window always-on-top instead of a dismissable popup.
    pub pinned_window: Option<bool>,
    // Sudare-only: named display profiles and their chords (see ProfileEntry).
    pub profiles: Option<BTreeMap<String, ProfileEntry>>,
    pub hotkeys: Option<BTreeMap<String, String>>,
    // Sudare-only: the one shortcut registry block.
    pub shortcuts: Option<ShortcutsSettings>,
    pub theme: Option<String>,
    // Sudare-only: opt-in Windows app+system theme switching.
    pub windows_theme: Option<bool>,
    pub windows_theme_prev: Option<[u32; 2]>,
    // Sudare-only: index into the accent row (tok::ACCENT_NAMES).
    pub accent: Option<usize>,
    // Sudare-only: snap animations instead of moving them.
    pub reduce_motion: Option<bool>,
    // Sudare-only: playback endpoints, most preferred first.
    pub audio_order: Option<Vec<String>>,
    // Sudare-only: list unavailable (off/unplugged) audio endpoints.
    // Absent on old files means shown (the historic behaviour).
    pub show_unavailable_audio: Option<bool>,
    // Sudare-only: display order for the window and profile applies.
    pub display_order: Option<Vec<String>>,
    // Sudare-only: where the window was last left (size and position).
    pub window: Option<WindowGeometry>,
    // Sudare-only: night light block; absent/null = feature off.
    pub night_light: Option<NightLightSettings>,
    // Sudare-only: borderless windows (rules, toggle chord); absent = off.
    pub borderless: Option<BorderlessSettings>,
    // Sudare-only: per-app display assignment; absent = off.
    pub app_display: Option<AppDisplaySettings>,
    // Sudare-only: desktop chrome (desktop double-click icons, auto-hide taskbar).
    pub desktop_chrome: Option<DesktopChromeSettings>,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct SettingsFile {
    pub settings: Inner,
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub show_ui_on_monitor_change: bool,
    pub keyboard_brightness_shortcut: String,
    /// Pinned floating window (always-on-top, no focus-out dismiss) vs the
    /// default parked tray popup.
    pub pinned_window: bool,
    /// Named display profiles, persisted as text so the JSON stays readable.
    pub profiles: BTreeMap<String, ProfileEntry>,
    /// Profile name (or "primary") -> chord text like `ctrl+shift+alt+pgup`.
    /// Legacy read-only migration input; never written. The registry in
    /// [`crate::shortcuts`] is authoritative.
    pub hotkeys: BTreeMap<String, String>,
    /// Canonical shortcut registry: defaults toggle plus namespaced bindings.
    pub shortcuts: ShortcutsSettings,
    /// System / Light / Dark, persisted as the legacy theme string.
    pub theme: ThemePref,
    /// Opt-in Windows app+system theme switching (LightSwitch parity).
    pub windows_theme: bool,
    /// Previous registry values to restore when the switch is turned off.
    pub windows_theme_prev: Option<(u32, u32)>,
    /// Chosen accent swatch, an index into `tok::ACCENT_NAMES`.
    pub accent: usize,
    /// Snap animations instead of moving them (also follows the OS setting).
    pub reduce_motion: bool,
    /// Playback endpoint ids, most preferred first (the audio list's order).
    pub audio_order: Vec<String>,
    /// Whether unavailable (off/unplugged) endpoints appear in lists.
    /// Hidden is only a view filter: saved references are kept (see the
    /// Audio pane cleanup for actually forgetting them).
    pub show_unavailable_audio: bool,
    /// Monitor stable ids in the order the user arranged them. Ids that are
    /// not attached (or unknown) keep their OS order after these.
    pub display_order: Vec<String>,
    /// The window's last size and position, reopened on the next run.
    pub window: Option<WindowGeometry>,
    /// Night light settings; `None` = feature off (old settings files).
    pub night_light: Option<NightLightSettings>,
    /// Borderless windows; `None` = feature off (old settings files).
    pub borderless: Option<BorderlessSettings>,
    /// Per-app display assignment; `None` = feature off (old settings files).
    pub app_display: Option<AppDisplaySettings>,
    /// Desktop chrome; `None` = feature off (old settings files).
    pub desktop_chrome: Option<DesktopChromeSettings>,
}

/// One "always borderless" rule as persisted. `display-core` has no serde of
/// its own, so the shape is duplicated here and converted at the edges.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BorderRuleEntry {
    pub path: String,
    pub title: String,
    /// `name` | `path` | `title` (see `display_core::window_style::MatchKind`).
    pub kind: String,
    /// Monitor to fill, by stable id or name; `None` = the window's own.
    pub display: Option<String>,
}

impl BorderRuleEntry {
    pub fn from_rule(rule: &display_core::window_style::BorderRule) -> Self {
        BorderRuleEntry {
            path: rule.path.clone(),
            title: rule.title.clone(),
            kind: rule.kind.label().to_string(),
            display: rule.display.clone(),
        }
    }

    /// Back to the runtime rule; an unknown kind reads as `name` (the
    /// ihateborders default) instead of dropping the rule.
    pub fn to_rule(&self) -> display_core::window_style::BorderRule {
        use display_core::window_style::MatchKind;
        display_core::window_style::BorderRule {
            path: self.path.clone(),
            title: self.title.clone(),
            kind: MatchKind::parse(&self.kind).unwrap_or(MatchKind::Name),
            display: self.display.clone(),
        }
    }
}

/// Borderless windows: master switch, toggle chord and the auto-apply rules.
/// Per-app display assignment: windows matched by exe (and title hint) are
/// moved to a monitor identified by its stable id. Lives outside profiles, so
/// a profile swap does not detach an app from the display it was pinned to.
/// Desktop chrome: double-click the desktop to hide/show its icons, and an
/// auto-hide taskbar (Windows reveals it on hover itself).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DesktopChromeSettings {
    pub enabled: bool,
    /// Double-click on the desktop toggles the icon visibility.
    pub double_click_icons: bool,
    /// Last state we applied, restored on launch.
    pub icons_hidden: bool,
    /// Auto-hide taskbar requested.
    pub taskbar_autohide: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppDisplaySettings {
    pub enabled: bool,
    pub rules: Vec<AppDisplayRuleEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppDisplayRuleEntry {
    pub exe: String,
    /// Optional lowercase substring of the window title ("" = any title).
    pub title_contains: String,
    /// Monitor stable id (EDID device path).
    pub monitor: String,
    /// Display label, kept so a detached monitor can still be named.
    pub monitor_name: String,
    /// `keep` | `fill` | `maximize`.
    pub placement: String,
    /// Leave the window where Windows put it when the monitor is detached.
    pub ignore: bool,
}

impl AppDisplayRuleEntry {
    pub fn to_rule(&self) -> display_core::window_place::AssignRule {
        display_core::window_place::AssignRule {
            exe: self.exe.clone(),
            title_contains: self.title_contains.clone(),
            monitor: self.monitor.clone(),
            monitor_name: self.monitor_name.clone(),
            placement: display_core::window_place::Placement::parse(&self.placement)
                .unwrap_or_default(),
            ignore: self.ignore,
        }
    }
    pub fn from_rule(r: &display_core::window_place::AssignRule) -> Self {
        Self {
            exe: r.exe.clone(),
            title_contains: r.title_contains.clone(),
            monitor: r.monitor.clone(),
            monitor_name: r.monitor_name.clone(),
            placement: r.placement.label().to_string(),
            ignore: r.ignore,
        }
    }
}

impl AppDisplaySettings {
    pub fn rules(&self) -> Vec<display_core::window_place::AssignRule> {
        self.rules.iter().map(AppDisplayRuleEntry::to_rule).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BorderlessSettings {
    /// Off = rules are not auto-applied and the toggle chord does nothing.
    pub enabled: bool,
    /// Chord text for the reserved `borderless` hotkey; `None` = the default.
    pub shortcut: Option<String>,
    pub rules: Vec<BorderRuleEntry>,
}

impl BorderlessSettings {
    /// Runtime rules, in priority order.
    pub fn rules(&self) -> Vec<display_core::window_style::BorderRule> {
        self.rules.iter().map(BorderRuleEntry::to_rule).collect()
    }
}

/// Where the window was left: physical desktop pixels, mirroring rune's
/// `WindowPlacement` (which has no serde impls of its own). The platform
/// coordinate space is resolved by rune when it is restored.
#[derive(Debug, Clone, Copy, PartialEq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowGeometry {
    /// The frame's top-left.
    pub position: (i32, i32),
    /// The content size, without the frame.
    pub content_size: (u32, u32),
    /// Physical pixels per point on the display it was on.
    pub scale: f64,
    pub maximized: bool,
    pub full_screen: bool,
    /// The frame a maximized window returns to (Windows keeps this).
    pub restore: Option<((i32, i32), (u32, u32))>,
}

/// One monitor's part of a persisted profile: stable identity plus text mode
/// (`WxH@Hz`); `mode`/`hdr` None means "leave it alone".
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MonitorEntry {
    pub stable_id: String,
    pub mode: Option<String>,
    pub hdr: Option<bool>,
    /// Desktop origin when the profile was saved; `None` leaves the monitor
    /// where it is (profiles written before positions were captured).
    pub position: Option<[i32; 2]>,
    /// `false` = the profile detaches this display. Absent in older profiles,
    /// which means attached.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// One endpoint (the legacy shape) or a priority list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum AudioSetting {
    One(String),
    Many(Vec<String>),
}

impl AudioSetting {
    pub fn into_vec(self) -> Vec<String> {
        match self {
            AudioSetting::One(one) => vec![one],
            AudioSetting::Many(many) => many,
        }
    }

    pub fn from_slice(ids: &[String]) -> Option<Self> {
        (!ids.is_empty()).then(|| AudioSetting::Many(ids.to_vec()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProfileEntry {
    /// Apply the rest of the profile when a saved monitor is detached.
    pub ignore_missing: bool,
    /// Playback endpoint ids in priority order; `None`/empty leaves audio
    /// alone. A plain string is accepted on read (the pre-priority shape) and
    /// written back as a list.
    pub audio: Option<AudioSetting>,
    pub monitors: Vec<MonitorEntry>,
}

/// display-core profile -> persisted shape.
pub fn profile_to_entry(p: &display_core::Profile) -> ProfileEntry {
    ProfileEntry {
        ignore_missing: p.ignore_missing,
        audio: AudioSetting::from_slice(&p.audio),
        monitors: p
            .monitors
            .iter()
            .map(|m| MonitorEntry {
                stable_id: m.stable_id.clone(),
                mode: m.mode.map(|m| m.to_string()),
                hdr: m.hdr,
                position: m.position.map(|(x, y)| [x, y]),
                enabled: m.enabled,
            })
            .collect(),
    }
}

/// Persisted shape -> display-core profile. Unparseable mode text is dropped
/// rather than guessed.
pub fn entry_to_profile(name: &str, e: &ProfileEntry) -> display_core::Profile {
    display_core::Profile {
        name: name.to_string(),
        ignore_missing: e.ignore_missing,
        audio: e.audio.clone().map(AudioSetting::into_vec).unwrap_or_default(),
        monitors: e
            .monitors
            .iter()
            .map(|m| display_core::MonitorSetting {
                stable_id: m.stable_id.clone(),
                mode: m.mode.as_deref().and_then(|s| s.parse().ok()),
                hdr: m.hdr,
                position: m.position.map(|[x, y]| (x, y)),
                enabled: m.enabled,
            })
            .collect(),
    }
}

fn appdata_base() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

pub fn new_settings_path() -> Option<PathBuf> {
    appdata_base().map(|b| b.join("dev.remusa.sudare").join("settings.json"))
}

pub fn legacy_settings_path() -> Option<PathBuf> {
    appdata_base().map(|b| b.join("com.zpix1.windisplay").join("settings.json"))
}

fn parse(text: &str) -> Option<Settings> {
    // Tolerate a UTF-8 BOM: PowerShell's `Set-Content -Encoding UTF8` writes
    // one, and serde_json rejects it (which would reset every setting).
    let text = text.trim_start_matches('\u{feff}');
    // Normal: {"settings": {...}}. Flat: the Inner fields at the top level
    // (a hand-edit or an older writer) - accept both so a stray edit never
    // silently resets every setting.
    let file: SettingsFile = if text.contains("\"settings\"") {
        serde_json::from_str::<SettingsFile>(text).ok()?
    } else {
        let inner: Inner = serde_json::from_str(text).ok()?;
        SettingsFile { settings: inner }
    };
    let legacy_hotkeys = file.settings.hotkeys.clone().unwrap_or_default();
    let legacy_night_light = file.settings.night_light.clone();
    let shortcuts = file
        .settings
        .shortcuts
        .clone()
        .unwrap_or_else(|| crate::shortcuts::migrate_legacy(&legacy_hotkeys, legacy_night_light.as_ref()));
    Some(Settings {
        show_ui_on_monitor_change: file.settings.show_ui_on_monitor_change.unwrap_or(false),
        keyboard_brightness_shortcut: file
            .settings
            .keyboard_brightness_shortcut
            .unwrap_or_else(|| "system".to_string()),
        pinned_window: file.settings.pinned_window.unwrap_or(false),
        profiles: file.settings.profiles.unwrap_or_default(),
        hotkeys: file.settings.hotkeys.unwrap_or_default(),
        theme: file
            .settings
            .theme
            .as_deref()
            .and_then(|text| text.parse().ok())
            .unwrap_or_default(),
        windows_theme: file.settings.windows_theme.unwrap_or(false),
        windows_theme_prev: file.settings.windows_theme_prev.map(|v| (v[0], v[1])),
        accent: file.settings.accent.unwrap_or(0),
        reduce_motion: file.settings.reduce_motion.unwrap_or(false),
        audio_order: file.settings.audio_order.unwrap_or_default(),
        show_unavailable_audio: file.settings.show_unavailable_audio.unwrap_or(true),
        display_order: file.settings.display_order.unwrap_or_default(),
        window: file.settings.window,
        night_light: file.settings.night_light,
        borderless: file.settings.borderless,
        app_display: file.settings.app_display,
        desktop_chrome: file.settings.desktop_chrome,
        shortcuts,
    })
}

pub fn load_from(new_path: Option<&std::path::Path>, legacy_path: Option<&std::path::Path>) -> (Settings, Source) {
    for (path, source) in [(new_path, Source::New), (legacy_path, Source::Legacy)] {
        if let Some(text) = path.and_then(|p| std::fs::read_to_string(p).ok()) {
            if let Some(settings) = parse(&text) {
                return (settings, source);
            }
        }
    }
    (Settings::default(), Source::Default)
}

pub fn load() -> (Settings, Source) {
    load_from(new_settings_path().as_deref(), legacy_settings_path().as_deref())
}

/// Write settings to the new location only (legacy file is never touched).
/// Field names reuse the legacy camelCase shape via serde renames, so the
/// file stays readable by the legacy-fallback parse above.
pub fn save(settings: &Settings) -> std::io::Result<()> {
    let Some(path) = new_settings_path() else {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no config base dir"));
    };
    save_to(&path, settings)
}

pub(crate) fn save_to(path: &std::path::Path, settings: &Settings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = SettingsFile {
        settings: Inner {
            keyboard_brightness_shortcut: Some(settings.keyboard_brightness_shortcut.clone()),
            show_ui_on_monitor_change: Some(settings.show_ui_on_monitor_change),
            pinned_window: Some(settings.pinned_window),
            profiles: (!settings.profiles.is_empty()).then(|| settings.profiles.clone()),
            // Legacy mirror dropped in 0.76: the block is read on load for
            // migration only and never written (see `parse`).
            hotkeys: None,
            // Always written: the legacy Tauri app understands the string.
            theme: Some(settings.theme.to_string()),
            windows_theme: Some(settings.windows_theme),
            windows_theme_prev: settings.windows_theme_prev.map(|(a, b)| [a, b]),
            accent: Some(settings.accent),
            reduce_motion: Some(settings.reduce_motion),
            audio_order: (!settings.audio_order.is_empty()).then(|| settings.audio_order.clone()),
            show_unavailable_audio: Some(settings.show_unavailable_audio),
            display_order: (!settings.display_order.is_empty())
                .then(|| settings.display_order.clone()),
            window: settings.window,
            // Same: the legacy per-action hotkeys inside the block are
            // migration input only; the registry owns nightlight.* chords.
            night_light: settings.night_light.clone().map(|mut nl| {
                nl.hotkeys.clear();
                nl
            }),
            borderless: settings.borderless.clone(),
            app_display: settings.app_display.clone(),
            desktop_chrome: settings.desktop_chrome.clone(),
            shortcuts: Some(settings.shortcuts.clone()),
            ..Default::default()
        },
    };
    std::fs::write(&path, serde_json::to_string_pretty(&file).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY_JSON: &str = r#"{
        "settings": {
            "keyboardBrightnessShortcut": "system",
            "shouldHideUIOnFocusOut": true,
            "showStartupNotification": true,
            "showUIOnMonitorChange": true,
            "theme": "system"
        }
    }"#;

    #[test]
    fn parses_legacy_tauri_settings_shape() {
        let s = parse(LEGACY_JSON).expect("legacy shape parses");
        assert!(s.show_ui_on_monitor_change);
        assert_eq!(s.keyboard_brightness_shortcut, "system");
        assert_eq!(s.theme, ThemePref::System);
    }

    #[test]
    fn theme_and_accent_roundtrip_and_unknown_theme_falls_back() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-theme", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let st = Settings { theme: ThemePref::Dark, accent: 3, ..Default::default() };
        save_to(&path, &st).unwrap();
        // The legacy string is what lands on disk, not a Rust enum name.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains(r#""theme": "dark""#), "{raw}");
        let (back, _) = load_from(Some(&path), None);
        assert_eq!((back.theme, back.accent), (ThemePref::Dark, 3));

        // A value the old app or a hand edit could leave behind is ignored.
        std::fs::write(&path, r#"{"settings":{"theme":"solarized"}}"#).unwrap();
        assert_eq!(load_from(Some(&path), None).0.theme, ThemePref::System);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn night_light_roundtrips_and_old_files_stay_off() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-nl", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");

        // Old settings file without the key: off.
        let (old, _) = load_from(Some(&path), None);
        assert!(old.night_light.is_none());
        std::fs::write(&path, LEGACY_JSON).unwrap();
        assert!(load_from(Some(&path), None).0.night_light.is_none());

        // Enabled block survives camelCase on disk and back.
        let mut nl = crate::nightlight::NightLightSettings::default();
        nl.enabled = true;
        nl.night_temperature_k = 3000;
        nl.whitelist.push("photoshop.exe".into());
        let st = Settings { night_light: Some(nl.clone()), ..Default::default() };
        save_to(&path, &st).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"nightLight\""), "{raw}");
        assert!(raw.contains("\"nightTemperatureK\": 3000"), "{raw}");
        assert_eq!(load_from(Some(&path), None).0.night_light, Some(nl));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn borderless_roundtrips_and_old_files_stay_off() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-bl", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, LEGACY_JSON).unwrap();
        // Old settings file without the key: off.
        assert!(load_from(Some(&path), None).0.borderless.is_none());

        let bl = BorderlessSettings {
            enabled: true,
            shortcut: Some("ctrl+shift+alt+f15".into()),
            rules: vec![BorderRuleEntry {
                path: "hades.exe".into(),
                title: String::new(),
                kind: "name".into(),
                display: Some(r"\\.\DISPLAY1".into()),
            }],
        };
        let st = Settings { borderless: Some(bl.clone()), ..Default::default() };
        save_to(&path, &st).unwrap();
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("\"borderless\""), "{raw}");
        let back = load_from(Some(&path), None).0.borderless.unwrap();
        assert_eq!(back, bl);
        // The persisted entry converts to a runtime rule and back.
        let rule = back.rules().remove(0);
        assert_eq!(rule.kind, display_core::window_style::MatchKind::Name);
        assert_eq!(BorderRuleEntry::from_rule(&rule), bl.rules[0]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn falls_back_to_legacy_then_defaults() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("settings.json");
        std::fs::write(&legacy, LEGACY_JSON).unwrap();

        let (s, src) = load_from(None, Some(&legacy));
        assert_eq!(src, Source::Legacy);
        assert!(s.show_ui_on_monitor_change);

        let (s, src) = load_from(Some(&dir.join("missing.json")), Some(&dir.join("also-missing.json")));
        assert_eq!(src, Source::Default);
        assert!(!s.show_ui_on_monitor_change);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_then_load_roundtrips_and_new_wins_over_legacy() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-rt", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let new_path = dir.join("new-settings.json");
        let legacy = dir.join("legacy-settings.json");
        std::fs::write(&legacy, LEGACY_JSON).unwrap();

        // Legacy says show=true; saved new says false. New must win.
        save_to(
            &new_path,
            &Settings {
                show_ui_on_monitor_change: false,
                keyboard_brightness_shortcut: "f14".to_string(),
                pinned_window: true,
                ..Default::default()
            },
        )
        .unwrap();
        let (s, src) = load_from(Some(&new_path), Some(&legacy));
        assert_eq!(src, Source::New);
        assert!(!s.show_ui_on_monitor_change);
        assert_eq!(s.keyboard_brightness_shortcut, "f14");
        assert!(s.pinned_window);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn profiles_and_hotkeys_roundtrip_through_json() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-prof", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let mut st = Settings::default();
        let profile = display_core::Profile {
            name: "gaming".into(),
            ignore_missing: true,
            audio: vec!["hdmi-tv".into()],
            monitors: vec![display_core::MonitorSetting {
                stable_id: "uid-1".into(),
                mode: Some(display_core::Mode { width: 2560, height: 1440, refresh_hz: 120 }),
                hdr: Some(true),
                position: Some((0, 0)),
                enabled: true,
            }],
        };
        st.profiles.insert("gaming".into(), profile_to_entry(&profile));
        st.shortcuts.bindings.insert(
            "profile.gaming".into(),
            Some("ctrl+shift+alt+pgup".into()),
        );
        save_to(&path, &st).unwrap();

        let (back, src) = load_from(Some(&path), None);
        assert_eq!(src, Source::New);
        assert_eq!(entry_to_profile("gaming", &back.profiles["gaming"]), profile);
        assert_eq!(
            back.shortcuts.bindings["profile.gaming"].as_deref(),
            Some("ctrl+shift+alt+pgup")
        );
        assert!(!back.hotkeys.contains_key("gaming"), "legacy mirror is not written");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn legacy_monitor_entry_without_enabled_reads_as_enabled() {
        let e: MonitorEntry =
            serde_json::from_str(r#"{"stableId":"x","mode":null,"hdr":null,"position":null}"#)
                .unwrap();
        assert!(e.enabled);
        let off: MonitorEntry =
            serde_json::from_str(r#"{"stableId":"y","enabled":false}"#).unwrap();
        assert!(!off.enabled);
    }

    #[test]
    fn window_geometry_roundtrips_and_is_none_until_saved() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-win", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        save_to(&path, &Settings::default()).unwrap();
        assert_eq!(load_from(Some(&path), None).0.window, None);

        let geo = WindowGeometry {
            position: (120, -40),
            content_size: (700, 480),
            scale: 1.5,
            maximized: false,
            full_screen: false,
            restore: Some(((10, 20), (640, 400))),
        };
        save_to(&path, &Settings { window: Some(geo), ..Default::default() }).unwrap();
        assert_eq!(load_from(Some(&path), None).0.window, Some(geo));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_legacy_single_audio_endpoint_reads_as_a_one_entry_priority_list() {
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-audio", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        // The pre-priority shape: audio was one string.
        std::fs::write(
            &path,
            r#"{"settings":{"profiles":{"tv":{"audio":"hdmi-tv","monitors":[]}}}}"#,
        )
        .unwrap();
        let (back, _) = load_from(Some(&path), None);
        let profile = entry_to_profile("tv", &back.profiles["tv"]);
        assert_eq!(profile.audio, vec!["hdmi-tv".to_string()]);
        // Edited to a list, it round-trips as one.
        let mut st = back.clone();
        st.profiles.get_mut("tv").unwrap().audio =
            AudioSetting::from_slice(&["hdmi-tv".to_string(), "speakers".to_string()]);
        save_to(&path, &st).unwrap();
        let (again, _) = load_from(Some(&path), None);
        assert_eq!(
            entry_to_profile("tv", &again.profiles["tv"]).audio,
            vec!["hdmi-tv".to_string(), "speakers".to_string()]
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
