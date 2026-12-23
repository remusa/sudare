//! One registry for every global shortcut.
//!
//! The legacy settings kept reserved actions, profile chords and night-light
//! actions in two different maps. This module resolves all of them to one
//! namespaced action list, migrates the old maps, and writes the canonical
//! `shortcuts` block back. The UI and the hotkey listener both read the same
//! registry, so a chord cannot exist in one place and be invisible in another.

use std::collections::BTreeMap;

use display_core::{Chord, default_hotkeys, parse_chord};
use serde::{Deserialize, Serialize};

use crate::nightlight::NightLightSettings;
use crate::settings::Settings;

/// Night-light actions, in display order.
pub const NIGHT_LIGHT_ACTIONS: [(&str, &str); 6] = [
    ("toggle", "Toggle"),
    ("temp-up", "Warmer"),
    ("temp-down", "Cooler"),
    ("bright-up", "Brighter"),
    ("bright-down", "Dimmer"),
    ("reset", "Reset offsets"),
];

/// The persisted block. `bindings` maps an action id to:
/// - absent: use the built-in default when `defaults` is on
/// - a chord string: an explicit binding
/// - `null`: explicitly unbound, even when a default exists
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ShortcutsSettings {
    pub defaults: bool,
    pub bindings: BTreeMap<String, Option<String>>,
}

impl Default for ShortcutsSettings {
    fn default() -> Self {
        Self { defaults: true, bindings: BTreeMap::new() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Window,
    Displays,
    NightLight,
    Profiles,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::Window => "Window",
            Group::Displays => "Displays",
            Group::NightLight => "Night light",
            Group::Profiles => "Profiles",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub group: Group,
    pub label: String,
    pub default: Option<Chord>,
    /// False for a feature-gated action that is not active right now.
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub chord: Chord,
    pub actions: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Registry {
    pub defaults: bool,
    pub bindings: BTreeMap<String, Option<String>>,
    pub actions: Vec<Action>,
}

impl Default for Registry {
    fn default() -> Self {
        Self { defaults: true, bindings: BTreeMap::new(), actions: Vec::new() }
    }
}

impl Registry {
    /// Resolve every action from the settings. The new block is authoritative;
    /// legacy maps are only consulted when the block is absent.
    pub fn from_settings(st: &Settings) -> Self {
        let mut actions = reserved_actions(st);
        for (action, label) in NIGHT_LIGHT_ACTIONS {
            let id = format!("nightlight.{action}");
            actions.push(Action {
                id: id.clone(),
                group: Group::NightLight,
                label: label.to_string(),
                default: None,
                enabled: st.night_light.is_some() || st.shortcuts.bindings.contains_key(&id),
            });
        }
        for name in st.profiles.keys() {
            actions.push(Action {
                id: format!("profile.{name}"),
                group: Group::Profiles,
                label: name.clone(),
                default: None,
                enabled: true,
            });
        }
        // An explicit binding whose owner is gone (a deleted profile, an old
        // legacy name) keeps a row: a user chord is never silently dropped,
        // and the editor is where it gets cleared.
        for id in st.shortcuts.bindings.keys() {
            if actions.iter().any(|a| &a.id == id) {
                continue;
            }
            let (group, label) = match id.split_once('.') {
                Some(("profile", name)) => (Group::Profiles, format!("{name} (missing)")),
                Some(("nightlight", name)) => (Group::NightLight, name.to_string()),
                Some(("window", name)) => (Group::Window, name.to_string()),
                Some(("display", name)) => (Group::Displays, name.to_string()),
                _ => (Group::Profiles, id.clone()),
            };
            actions.push(Action {
                id: id.clone(),
                group,
                label,
                default: None,
                enabled: true,
            });
        }
        Self { defaults: st.shortcuts.defaults, bindings: st.shortcuts.bindings.clone(), actions }
    }

    /// Rebuild the dynamic part of the action list from live state, so a
    /// profile created after startup gets a row without a restart.
    pub fn refresh(
        &mut self,
        profiles: impl IntoIterator<Item = String>,
        night_light: bool,
        borderless: bool,
    ) {
        if let Some(action) = self.actions.iter_mut().find(|a| a.id == "display.borderless") {
            action.enabled = borderless;
        }
        let mut ensure = |id: String, group: Group, label: String, enabled: bool| {
            match self.actions.iter_mut().find(|a| a.id == id) {
                Some(action) => action.enabled = enabled,
                None => self.actions.push(Action { id, group, label, default: None, enabled }),
            }
        };
        for (action, label) in NIGHT_LIGHT_ACTIONS {
            let id = format!("nightlight.{action}");
            let bound = self.bindings.contains_key(&id);
            ensure(id, Group::NightLight, label.to_string(), night_light || bound);
        }
        for name in profiles {
            ensure(format!("profile.{name}"), Group::Profiles, name, true);
        }
    }

    /// The effective chord for one action: an explicit entry wins, including
    /// an explicit `null`; otherwise the default applies only when enabled.
    pub fn chord(&self, id: &str) -> Option<Chord> {
        if let Some(entry) = self.bindings.get(id) {
            return entry.as_deref().and_then(parse_chord);
        }
        if self.defaults {
            self.actions.iter().find(|a| a.id == id).and_then(|a| a.default)
        } else {
            None
        }
    }

    pub fn action(&self, id: &str) -> Option<&Action> {
        self.actions.iter().find(|a| a.id == id)
    }

    /// Effective bindings that should be registered with the OS.
    pub fn registrations(&self) -> Vec<(String, Chord)> {
        self.actions
            .iter()
            .filter(|a| a.enabled)
            .filter_map(|a| self.chord(&a.id).map(|c| (a.id.clone(), c)))
            .collect()
    }

    /// Actions sharing one chord. The listener can only register one of them.
    pub fn conflicts(&self) -> Vec<Conflict> {
        let mut by_chord: BTreeMap<String, (Chord, Vec<String>)> = BTreeMap::new();
        for (id, chord) in self.registrations() {
            by_chord
                .entry(chord.to_string())
                .or_insert_with(|| (chord, Vec::new()))
                .1
                .push(id);
        }
        by_chord
            .into_values()
            .filter(|(_, ids)| ids.len() > 1)
            .map(|(chord, actions)| Conflict { chord, actions })
            .collect()
    }

    /// Set an explicit chord. `None` means explicitly unbound.
    pub fn set(&mut self, id: &str, chord: Option<Chord>) {
        self.bindings.insert(id.to_string(), chord.map(|c| c.to_string()));
    }

    /// Explicitly unbind, even when a default exists.
    pub fn clear(&mut self, id: &str) {
        self.bindings.insert(id.to_string(), None);
    }

    /// Drop the override so the default applies again.
    pub fn reset(&mut self, id: &str) {
        self.bindings.remove(id);
    }

    pub fn rename_profile(&mut self, old: &str, new: &str) {
        if let Some(value) = self.bindings.remove(&format!("profile.{old}")) {
            self.bindings.insert(format!("profile.{new}"), value);
        }
    }

    pub fn settings(&self) -> ShortcutsSettings {
        ShortcutsSettings { defaults: self.defaults, bindings: self.bindings.clone() }
    }

    /// Write the canonical block and mirror the known actions into the legacy
    /// maps, so a build without the registry keeps seeing the same chords.
    pub fn apply_to_settings(&self, st: &mut Settings) {
        st.shortcuts = self.settings();
        // Every id we know about: the action list and the explicit bindings
        // (which can outlive their action, e.g. a renamed profile).
        let mut ids: std::collections::BTreeSet<String> =
            self.bindings.keys().cloned().collect();
        ids.extend(self.actions.iter().map(|a| a.id.clone()));
        for id in ids {
            let text = self.bindings.get(&id).and_then(|v| v.clone());
            match legacy_target(&id) {
                Some(LegacyTarget::Top(name)) => update(&mut st.hotkeys, name, text),
                Some(LegacyTarget::Profile(name)) => update(&mut st.hotkeys, &name, text),
                Some(LegacyTarget::NightLight(action)) => {
                    if let Some(nl) = st.night_light.as_mut() {
                        update(&mut nl.hotkeys, &action, text);
                        st.hotkeys.remove(&format!("night-light-{action}"));
                    } else {
                        update(&mut st.hotkeys, &format!("night-light-{action}"), text);
                    }
                }
                None => {}
            }
        }
    }
}

fn update(map: &mut BTreeMap<String, String>, key: impl AsRef<str>, value: Option<String>) {
    match value {
        Some(text) => {
            map.insert(key.as_ref().to_string(), text);
        }
        None => {
            map.remove(key.as_ref());
        }
    }
}

enum LegacyTarget {
    Top(String),
    Profile(String),
    NightLight(String),
}

fn legacy_target(id: &str) -> Option<LegacyTarget> {
    match id {
        "window.primary" => Some(LegacyTarget::Top("primary".into())),
        "display.borderless" => Some(LegacyTarget::Top("borderless".into())),
        "display.sleep" => Some(LegacyTarget::Top("sleep-display".into())),
        _ => {
            if let Some(action) = id.strip_prefix("nightlight.") {
                Some(LegacyTarget::NightLight(action.to_string()))
            } else {
                id.strip_prefix("profile.")
                    .map(|name| LegacyTarget::Profile(name.to_string()))
            }
        }
    }
}

fn reserved_actions(st: &Settings) -> Vec<Action> {
    let defaults: BTreeMap<String, Chord> = default_hotkeys().into_iter().collect();
    let chord = |name: &str| defaults.get(name).copied();
    vec![
        Action {
            id: "window.primary".into(),
            group: Group::Window,
            label: "Primary".into(),
            default: chord("primary"),
            enabled: true,
        },
        Action {
            id: "display.borderless".into(),
            group: Group::Displays,
            label: "Borderless".into(),
            default: chord("borderless"),
            enabled: st.borderless.as_ref().map(|b| b.enabled).unwrap_or(false),
        },
        Action {
            id: "display.sleep".into(),
            group: Group::Displays,
            label: "Sleep display".into(),
            default: chord("sleep-display"),
            enabled: true,
        },
    ]
}

/// Build the canonical block from the two legacy maps.
pub fn migrate_legacy(
    hotkeys: &BTreeMap<String, String>,
    night_light: Option<&NightLightSettings>,
) -> ShortcutsSettings {
    let mut bindings = BTreeMap::new();
    for (name, text) in hotkeys {
        bindings.insert(legacy_id(name), Some(text.clone()));
    }
    if let Some(nl) = night_light {
        for (action, text) in &nl.hotkeys {
            bindings.insert(format!("nightlight.{action}"), Some(text.clone()));
        }
    }
    ShortcutsSettings { defaults: true, bindings }
}

pub fn legacy_id(name: &str) -> String {
    match name {
        "primary" => "window.primary".into(),
        "borderless" => "display.borderless".into(),
        "sleep-display" => "display.sleep".into(),
        "night-light-toggle" => "nightlight.toggle".into(),
        other if other.starts_with("night-light-") => {
            format!("nightlight.{}", &other["night-light-".len()..])
        }
        other => format!("profile.{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;

    fn settings() -> Settings {
        Settings::default()
    }

    #[test]
    fn migrates_reserved_profile_night_light_and_unknown_names() {
        let mut hotkeys = BTreeMap::new();
        hotkeys.insert("primary".into(), "ctrl+shift+alt+home".into());
        hotkeys.insert("gaming".into(), "ctrl+shift+alt+pgup".into());
        hotkeys.insert("night-light-toggle".into(), "ctrl+shift+alt+pgdn".into());
        let mut nl = NightLightSettings::default();
        nl.hotkeys.insert("temp-up".into(), "ctrl+shift+alt+f14".into());
        let s = migrate_legacy(&hotkeys, Some(&nl));
        assert_eq!(s.bindings["window.primary"].as_deref(), Some("ctrl+shift+alt+home"));
        assert_eq!(s.bindings["profile.gaming"].as_deref(), Some("ctrl+shift+alt+pgup"));
        // The night-light block is more specific than the legacy top-level name.
        assert_eq!(s.bindings["nightlight.toggle"].as_deref(), Some("ctrl+shift+alt+pgdn"));
        assert_eq!(s.bindings["nightlight.temp-up"].as_deref(), Some("ctrl+shift+alt+f14"));
    }

    #[test]
    fn defaults_apply_only_when_enabled_and_an_explicit_null_wins() {
        let mut st = settings();
        st.shortcuts = ShortcutsSettings {
            defaults: true,
            bindings: BTreeMap::new(),
        };
        let mut reg = Registry::from_settings(&st);
        let primary = reg
            .actions
            .iter()
            .find(|a| a.id == "window.primary")
            .and_then(|a| a.default);
        assert!(primary.is_some());
        assert_eq!(reg.chord("window.primary"), primary);
        reg.clear("window.primary");
        assert_eq!(reg.chord("window.primary"), None);
        reg.reset("window.primary");
        assert_eq!(reg.chord("window.primary"), primary);
        reg.defaults = false;
        assert_eq!(reg.chord("window.primary"), None);
    }

    #[test]
    fn duplicate_chords_are_reported_and_feature_gates_are_honoured() {
        let mut st = settings();
        st.profiles.insert("gaming".into(), Default::default());
        st.borderless = None;
        let mut reg = Registry::from_settings(&st);
        reg.set("profile.gaming", parse_chord("ctrl+shift+alt+home"));
        let conflicts = reg.conflicts();
        assert!(conflicts.iter().any(|c| c.actions.contains(&"profile.gaming".to_string())
            && c.actions.contains(&"window.primary".to_string())));
        assert!(!reg.registrations().iter().any(|(id, _)| id == "display.borderless"));
    }

    #[test]
    fn removing_and_reassigning_roundtrips_through_json() {
        // A legacy file: no `shortcuts` block, one profile chord in `hotkeys`.
        let legacy = r#"{"settings":{"hotkeys":{"gaming":"ctrl+shift+alt+pgup"}}}"#;
        let dir = std::env::temp_dir().join(format!("sudare-test-{}-sc", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        std::fs::write(&path, legacy).unwrap();
        let (mut st, _) = crate::settings::load_from(Some(&path), None);
        assert_eq!(st.shortcuts.bindings["profile.gaming"].as_deref(), Some("ctrl+shift+alt+pgup"));

        // Reassigning to a chord another action owns is a conflict, not a
        // silent second registration.
        let mut reg = Registry::from_settings(&st);
        reg.set("profile.gaming", parse_chord("ctrl+shift+alt+home"));
        assert_eq!(reg.conflicts().len(), 1);

        // Clearing keeps an explicit null: the row survives a defaults toggle.
        reg.clear("profile.gaming");
        reg.apply_to_settings(&mut st);
        crate::settings::save_to(&path, &st).unwrap();
        let (back, _) = crate::settings::load_from(Some(&path), None);
        assert_eq!(back.shortcuts.bindings["profile.gaming"], None);
        assert!(!back.hotkeys.contains_key("gaming"));

        // Binding a previously cleared action works again.
        let mut reg = Registry::from_settings(&back);
        reg.set("profile.gaming", parse_chord("ctrl+shift+alt+pgdn"));
        reg.apply_to_settings(&mut st);
        crate::settings::save_to(&path, &st).unwrap();
        let (back, _) = crate::settings::load_from(Some(&path), None);
        assert_eq!(back.shortcuts.bindings["profile.gaming"].as_deref(), Some("ctrl+shift+alt+pgdn"));
        assert_eq!(back.hotkeys["gaming"], "ctrl+shift+alt+pgdn");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn apply_writes_the_block_and_mirrors_known_actions() {
        let mut st = settings();
        st.profiles.insert("gaming".into(), Default::default());
        st.night_light = Some(NightLightSettings::default());
        let mut reg = Registry::from_settings(&st);
        reg.set("profile.gaming", parse_chord("ctrl+shift+alt+pgup"));
        reg.set("nightlight.toggle", parse_chord("ctrl+shift+alt+pgdn"));
        reg.apply_to_settings(&mut st);
        assert_eq!(st.shortcuts.bindings["profile.gaming"].as_deref(), Some("ctrl+shift+alt+pgup"));
        assert_eq!(st.hotkeys["gaming"], "ctrl+shift+alt+pgup");
        assert_eq!(
            st.night_light.as_ref().unwrap().hotkeys["toggle"],
            "ctrl+shift+alt+pgdn"
        );
    }
}
