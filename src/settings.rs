//! Settings load with legacy fallback.
//!
//! The Tauri fork stores settings at `<appdata>/com.zpix1.windisplay/settings.json`.
//! Spike rule (plan decision 3): read order new → legacy, write new only, so the
//! replacement can take over apollo without losing tuned settings.

use serde::Deserialize;
use std::path::PathBuf;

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

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Inner {
    pub keyboard_brightness_shortcut: Option<String>,
    // Legacy JSON spells these with an uppercase UI; serde camelCase would expect Ui.
    #[serde(rename = "shouldHideUIOnFocusOut")]
    pub should_hide_ui_on_focus_out: Option<bool>,
    pub show_startup_notification: Option<bool>,
    #[serde(rename = "showUIOnMonitorChange")]
    pub show_ui_on_monitor_change: Option<bool>,
    pub theme: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct SettingsFile {
    pub settings: Inner,
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub show_ui_on_monitor_change: bool,
    pub keyboard_brightness_shortcut: String,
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
    appdata_base().map(|b| b.join("com.remusa.windisplay-rewrite").join("settings.json"))
}

pub fn legacy_settings_path() -> Option<PathBuf> {
    appdata_base().map(|b| b.join("com.zpix1.windisplay").join("settings.json"))
}

fn parse(text: &str) -> Option<Settings> {
    let file: SettingsFile = serde_json::from_str(text).ok()?;
    Some(Settings {
        show_ui_on_monitor_change: file.settings.show_ui_on_monitor_change.unwrap_or(false),
        keyboard_brightness_shortcut: file
            .settings
            .keyboard_brightness_shortcut
            .unwrap_or_else(|| "system".to_string()),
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
    }

    #[test]
    fn falls_back_to_legacy_then_defaults() {
        let dir = std::env::temp_dir().join(format!("wd-spike-test-{}", std::process::id()));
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
}
