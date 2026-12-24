//! What a control needs to paint itself: the OpenCode kit for the current
//! appearance and the role helpers (type styles and inks) every control uses.
//! Ported from Spaceman's `controls.rs` `Paint` type; no colour literal lives
//! outside `theme.rs` and the theme crate.

use rune::{Color, TextStyle};
use rune_kit::Kit;

/// Row descriptions and secondary copy (12/440/16).
const DESCRIPTION: TextStyle = TextStyle::new(12.0, 440.0).lh(16.0);
/// A section label's line: the label's own height, so its card sits
/// `label_gap` under it.
pub const SECTION_LABEL_LINE: f32 = 16.0;

/// Everything a control needs to paint itself.
#[derive(Clone, Copy)]
pub struct Paint<'a> {
    pub k: &'a Kit,
    pub hair: f32,
}

impl<'a> Paint<'a> {
    pub fn new(k: &'a Kit) -> Self {
        Self { k, hair: 1.0 }
    }

    /// Pane title and modal title (14/500/21).
    pub fn title(self) -> TextStyle {
        self.k.ty.body_medium
    }

    /// Section label above a card, and a row's value (13/530/16).
    pub fn label(self) -> TextStyle {
        self.k.ty.ui_medium.lh(SECTION_LABEL_LINE)
    }

    /// Row title, sidebar item and a pressable row (13/440/20).
    pub fn row_title(self) -> TextStyle {
        self.k.ty.ui
    }

    /// Button label, a tile's number, the recorder's prompt (13/530/20).
    pub fn strong(self) -> TextStyle {
        self.k.ty.ui_medium
    }

    /// Row description, note and empty row (12/440/16).
    pub fn description(self) -> TextStyle {
        DESCRIPTION
    }

    /// Label accessory, sidebar foot and preview caption (11/440/12).
    pub fn meta(self) -> TextStyle {
        self.k.ty.small
    }

    /// A count or an initial in a chip (11/530/12).
    pub fn tag(self) -> TextStyle {
        self.k.ty.small_medium
    }

    /// Tabular figures, for a number that changes in place or sits in a column.
    pub fn tabular(self, style: TextStyle) -> TextStyle {
        TextStyle {
            features: "'tnum' 1",
            ..style
        }
    }

    pub fn text(self) -> Color {
        self.k.c.text_base
    }

    pub fn muted(self) -> Color {
        self.k.c.text_muted
    }

    pub fn faint(self) -> Color {
        self.k.c.text_faint
    }

    pub fn success(self) -> Color {
        self.k.c.success.fg
    }

    /// Warning ink that clears AA on light surfaces: the theme's light
    /// `warning.fg` sits around 2.4:1, amber step 11 is the scale's AA ink.
    pub fn warning(self) -> Color {
        if self.k.dark {
            self.k.c.warning.fg
        } else {
            rune_theme_opencode::scale("amber", false, 11)
        }
    }

    pub fn danger(self) -> Color {
        self.k.c.danger.fg
    }

    pub fn accent(self) -> Color {
        self.k.c.text_accent
    }
}
