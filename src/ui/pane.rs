//! The sidebar panes: one job per pane (docs/plans/spaceman-ui.md > Splitting
//! Settings). Order is the sidebar order and `Displays` opens first.

use rune::Icon;

/// A moon: the night-light pane. The OpenCode icon set has no moon, so it is
/// defined here in the same 16-point view-box style as the rest.
static NIGHT_LIGHT_ICON: Icon = Icon {
    name: "sudare-night-light",
    view: 16.0,
    body: r#"<path d="M13.5 9.6A5.6 5.6 0 0 1 6.4 2.5a5.6 5.6 0 1 0 7.1 7.1Z" stroke-linejoin="round" stroke="currentColor"/>"#,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    Displays,
    Profiles,
    Rules,
    Shortcuts,
    NightLight,
    Audio,
    Appearance,
    General,
}

impl Pane {
    pub const ALL: [Pane; 8] = [
        Pane::Displays,
        Pane::Profiles,
        Pane::Rules,
        Pane::Shortcuts,
        Pane::NightLight,
        Pane::Audio,
        Pane::Appearance,
        Pane::General,
    ];

    pub const fn key(self) -> &'static str {
        match self {
            Pane::Displays => "displays",
            Pane::Profiles => "profiles",
            Pane::Rules => "rules",
            Pane::Shortcuts => "shortcuts",
            Pane::NightLight => "night-light",
            Pane::Audio => "audio",
            Pane::Appearance => "appearance",
            Pane::General => "general",
        }
    }

    /// The sidebar key: `pane-displays`, `pane-night-light`, ...
    pub const fn pane_key(self) -> &'static str {
        match self {
            Pane::Displays => "pane-displays",
            Pane::Profiles => "pane-profiles",
            Pane::Rules => "pane-rules",
            Pane::Shortcuts => "pane-shortcuts",
            Pane::NightLight => "pane-night-light",
            Pane::Audio => "pane-audio",
            Pane::Appearance => "pane-appearance",
            Pane::General => "pane-general",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Pane::Displays => "Displays",
            Pane::Profiles => "Profiles",
            Pane::Rules => "Rules",
            Pane::Shortcuts => "Shortcuts",
            Pane::NightLight => "Night light",
            Pane::Audio => "Audio",
            Pane::Appearance => "Appearance",
            Pane::General => "General",
        }
    }

    pub const fn icon(self) -> &'static Icon {
        match self {
            Pane::Displays => &rune_theme_opencode::icons::MONITOR,
            Pane::Profiles => &rune_theme_opencode::icons::WORKSPACE,
            Pane::Rules => &rune_theme_opencode::icons::SLIDERS,
            Pane::Shortcuts => &rune_theme_opencode::icons::KEYBOARD,
            Pane::NightLight => &NIGHT_LIGHT_ICON,
            Pane::Audio => &rune_theme_opencode::icons::OUTLINE_WAVE_AUDIO,
            Pane::Appearance => &rune_theme_opencode::icons::APPEARANCE,
            Pane::General => &rune_theme_opencode::icons::SETTINGS_GEAR,
        }
    }
}
