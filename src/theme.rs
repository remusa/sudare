//! Theme preference and the one place the UI's `Kit` is built.
//!
//! The persisted `theme` field is the legacy Tauri string (`"system"`,
//! `"light"`, `"dark"`), so settings keep it as text and parse it into
//! [`ThemePref`]; an unknown value falls back to System rather than failing
//! the whole settings file.

use rune::ColorScheme;
use rune::tok;
use rune_kit::Kit;

/// What the user picked. `System` follows the OS appearance live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
    /// Follow the shared night-light schedule: day -> light, night -> dark.
    Schedule,
}

/// Segmented-control order, also the persisted index for the accent row.
pub const APPEARANCES: [ThemePref; 4] = [ThemePref::System, ThemePref::Light, ThemePref::Dark, ThemePref::Schedule];

/// Number of accent choices (`tok::accent` wraps at six).
pub const ACCENTS: usize = tok::ACCENT_NAMES.len();

impl ThemePref {
    pub fn label(self) -> &'static str {
        match self {
            ThemePref::System => "System",
            ThemePref::Light => "Light",
            ThemePref::Dark => "Dark",
            ThemePref::Schedule => "Schedule",
        }
    }

    pub fn index(self) -> usize {
        APPEARANCES.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn from_index(index: usize) -> Self {
        APPEARANCES.get(index).copied().unwrap_or_default()
    }

    /// Whether the UI should render dark, given the OS appearance.
    pub fn dark(self, system_dark: bool) -> bool {
        match self {
            ThemePref::System => system_dark,
            ThemePref::Light => false,
            ThemePref::Dark => true,
            // Without a resolved phase, fall back to the OS appearance.
            ThemePref::Schedule => system_dark,
        }
    }

    /// Native window chrome follows the same choice as the content.
    pub fn color_scheme(self) -> ColorScheme {
        match self {
            ThemePref::System => ColorScheme::System,
            ThemePref::Light => ColorScheme::Light,
            ThemePref::Dark => ColorScheme::Dark,
            // Resolved by the caller when the phase is known.
            ThemePref::Schedule => ColorScheme::System,
        }
    }

    /// Resolved colour scheme for a Schedule preference, given the current OS
    /// appearance and the (optional) night-light block. Non-schedule prefs
    /// ignore the extra inputs and delegate to [`Self::color_scheme`].
    pub fn color_scheme_resolved(
        self,
        system_dark: bool,
        night_light: Option<&crate::nightlight::NightLightSettings>,
    ) -> ColorScheme {
        match self {
            ThemePref::Schedule => {
                let dark = night_light
                    .map(crate::nightlight::theme_is_dark)
                    .unwrap_or(system_dark);
                if dark {
                    ColorScheme::Dark
                } else {
                    ColorScheme::Light
                }
            }
            _ => self.color_scheme(),
        }
    }
}

impl std::fmt::Display for ThemePref {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            ThemePref::System => "system",
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
            ThemePref::Schedule => "schedule",
        };
        f.write_str(text)
    }
}

impl std::str::FromStr for ThemePref {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "system" | "" => Ok(ThemePref::System),
            "light" => Ok(ThemePref::Light),
            "dark" => Ok(ThemePref::Dark),
            "schedule" => Ok(ThemePref::Schedule),
            _ => Err(()),
        }
    }
}

/// The semantic token bundle every rune-kit component reads. Built per frame:
/// the OpenCode kit for the appearance (the Spaceman design system's theme),
/// with Sudare's accent swatch overriding the interactive accent.
pub fn kit(dark: bool, accent: usize) -> Kit {
    let mut kit = rune_theme_opencode::kit(dark).clone();
    let accent = tok::accent(accent, dark);
    kit.c.bg_accent = accent;
    kit.c.border_focus = accent;
    kit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_theme_strings_parse_and_unknown_falls_back() {
        assert_eq!("system".parse(), Ok(ThemePref::System));
        assert_eq!("Light".parse(), Ok(ThemePref::Light));
        assert_eq!(" dark ".parse(), Ok(ThemePref::Dark));
        assert_eq!("".parse(), Ok(ThemePref::System));
        assert_eq!("solarized".parse::<ThemePref>(), Err(()));
    }

    #[test]
    fn pref_roundtrips_through_text_and_index() {
        for pref in APPEARANCES {
            assert_eq!(pref.to_string().parse(), Ok(pref));
            assert_eq!(ThemePref::from_index(pref.index()), pref);
        }
        assert_eq!(ThemePref::from_index(99), ThemePref::System);
    }

    #[test]
    fn kit_is_the_opencode_theme_with_the_accent_swatch() {
        for dark in [false, true] {
            for i in 0..ACCENTS {
                let kit = kit(dark, i);
                let base = rune_theme_opencode::kit(dark);
                // Only the interactive accent is ours; everything else is the theme's.
                assert_eq!(kit.c.page, base.c.page);
                assert_eq!(kit.c.bg_base, base.c.bg_base);
                assert_eq!(kit.c.text_base, base.c.text_base);
                assert_eq!(kit.elevation.raised, base.elevation.raised);
                assert_eq!(kit.radius.md, base.radius.md);
                assert_eq!(kit.c.bg_accent, tok::accent(i, dark));
                assert_eq!(kit.c.border_focus, tok::accent(i, dark));
            }
        }
    }

    #[test]
    fn dark_resolution_covers_all_three_modes() {
        assert!(ThemePref::System.dark(true));
        assert!(!ThemePref::System.dark(false));
        assert!(!ThemePref::Light.dark(true));
        assert!(ThemePref::Dark.dark(false));
    }
}
