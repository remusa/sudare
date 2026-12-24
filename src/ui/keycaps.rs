//! A shortcut's keys, as Spaceman draws them: low-profile scissor keys after
//! Apple's Magic Keyboard, a flat face on a cap whose skirt shows below it,
//! resting in a tray recessed into the card. Sizes are `KEYS` (`tokens.rs`).
//!
//! Scaffolding for the custom recorder face (niceties N3): the kit
//! `ShortcutRecorder` still owns capture today, so these builders are not
//! wired into a pane yet. They are compile- and construction-tested below.

use rune::{Color, El, Shadow, Spring, TextStyle, col, row, text};
use rune_kit::{Kit, KitExt};

use super::paint::Paint;
use super::tokens::KEYS;

/// A press sinks the face most of the way, leaving a hairline of skirt.
const TRAVEL: f32 = KEYS.skirt - KEYS.rim;
/// The legend on a key.
const LEGEND: TextStyle = TextStyle::new(11.0, 400.0).lh(14.0);
/// A face sinks fast and comes back up a little slower, both without bounce.
const KEY_DOWN: Spring = Spring::new(0.08, 0.0);
const KEY_UP: Spring = Spring::new(0.18, 0.0);

/// The keys' material, from the theme's tokens: in light a warm off-white
/// face on a cap that shades to warm grey; in dark a space-black face on a
/// cap that falls to the deepest background.
struct Material {
    cap_top: Color,
    cap_bottom: Color,
    face: Color,
    ink: Color,
    /// The tight shadow under the cap and the soft one it casts at rest.
    contact: f32,
    cast: f32,
}

impl Material {
    fn new(k: &Kit) -> Self {
        let c = &k.c;
        if k.dark {
            Self {
                cap_top: c.layer_03.mix(c.layer_04, 0.35),
                cap_bottom: c.bg_deep,
                face: c.bg_base.mix(c.layer_01, 0.6),
                ink: c.text_base.mix(c.text_faint, 0.15),
                contact: 0.8,
                cast: 0.5,
            }
        } else {
            let warm = c.warning.bg;
            Self {
                cap_top: c.white,
                cap_bottom: c.layer_04.mix(c.text_faint, 0.28).mix(c.warning.fg, 0.05),
                face: c.layer_02.mix(warm, 0.35),
                ink: c.text_base.mix(c.text_muted, 0.15),
                contact: 0.2,
                cast: 0.12,
            }
        }
    }
}

/// One key. `down` sinks the face into the skirt and tightens the cap's
/// shadow; the key's bounds never change.
pub fn keycap(p: Paint<'_>, index: usize, label: &str, down: bool) -> El {
    let k = p.k;
    let m = Material::new(k);
    let pressed = if down { 1.0 } else { 0.0 };
    let travel = TRAVEL * pressed;
    let face_height = KEYS.key_h - KEYS.rim - KEYS.skirt;
    let face = row()
        .key("face")
        .min_w(KEYS.key_h - 2.0 * KEYS.rim)
        .h(face_height)
        .px(KEYS.face_px)
        .center()
        .radius(KEYS.face_radius)
        .continuous_corners()
        .fill(m.face)
        .gradient(k.light(0.03 - 0.03 * pressed), k.dark_a(0.02 + 0.06 * pressed))
        .child(text(label.to_owned()).key("label").font(LEGEND).color(m.ink));
    // Shadow offsets never spring, so the resting and pressed casts are two
    // layers that trade strength.
    let cast = |y: f32, blur: f32, strength: f32| Shadow {
        y,
        blur,
        color: k.dark_a(m.cast * strength),
        ..Shadow::default()
    };
    let cap = col()
        .key("cap")
        .px(KEYS.rim)
        .pt(KEYS.rim)
        .pb(KEYS.skirt - travel)
        .radius(KEYS.cap_radius())
        .continuous_corners()
        .fill(m.cap_bottom)
        .gradient(m.cap_top, m.cap_bottom)
        .shadow(0.5, 0.5, k.dark_a(m.contact))
        .box_shadow(cast(KEYS.skirt, 2.0 * KEYS.skirt, 1.0 - pressed))
        .box_shadow(cast(KEYS.rim, 2.0, pressed))
        .child(face);
    col()
        .key(format!("keycap{index}"))
        .h(KEYS.key_h)
        .pt(travel)
        .motion(if down { KEY_DOWN } else { KEY_UP })
        .child(cap)
}

/// The recess a chord's keys rest in, lit from above so its top edge falls
/// into shadow. Concentric with the caps inside it.
fn well(p: Paint<'_>, key: &str) -> El {
    let k = p.k;
    let c = &k.c;
    let (top, bottom, rim, well) = if k.dark {
        (c.bg_deep, c.bg_base.mix(c.layer_01, 0.7), k.light(0.07), 0.6)
    } else {
        (
            c.layer_04.mix(c.layer_03, 0.35),
            c.layer_03.mix(c.layer_02, 0.6),
            k.dark_a(0.07),
            0.14,
        )
    };
    let radius = KEYS.tray_radius();
    row()
        .key(key)
        .padding(KEYS.tray_pad)
        .gap(KEYS.gap)
        .center_y()
        .radius(radius)
        .continuous_corners()
        .clip_rounded(radius)
        .fill(bottom)
        .gradient(top, bottom)
        .border(p.hair.max(0.5), rim)
        .box_shadow(Shadow {
            y: 1.0,
            blur: 2.5,
            color: k.dark_a(well),
            inset: true,
            ..Shadow::default()
        })
}

/// A chord's keys at rest in their tray.
pub fn tray(p: Paint<'_>, key: &str, caps: &[String]) -> El {
    well(p, key).children(
        caps.iter()
            .enumerate()
            .map(|(index, cap)| keycap(p, index, cap, false)),
    )
}

/// A chord as keycap legends: modifiers in Ctrl, Alt, Shift, Win order, then
/// the key — the order the recorder will show them held.
pub fn chord_legends(chord: &display_core::Chord) -> Vec<String> {
    let mut legends = Vec::new();
    if chord.ctrl {
        legends.push("Ctrl".to_string());
    }
    if chord.alt {
        legends.push("Alt".to_string());
    }
    if chord.shift {
        legends.push("Shift".to_string());
    }
    if chord.win {
        legends.push("Win".to_string());
    }
    legends.push(match chord.key {
        display_core::ChordKey::PageUp => "PgUp".to_string(),
        display_core::ChordKey::PageDown => "PgDn".to_string(),
        display_core::ChordKey::Home => "Home".to_string(),
        display_core::ChordKey::End => "End".to_string(),
        display_core::ChordKey::Insert => "Insert".to_string(),
        display_core::ChordKey::Delete => "Delete".to_string(),
        display_core::ChordKey::F14 => "F14".to_string(),
        display_core::ChordKey::F15 => "F15".to_string(),
        display_core::ChordKey::Letter(b) => (b as char).to_string(),
        display_core::ChordKey::Digit(b) => (b as char).to_string(),
        display_core::ChordKey::Function(n) => format!("F{n}"),
    });
    legends
}

/// One or more chords as trays joined by "or" (two at most), or "Not set" in
/// the same slot — the read-only face of a shortcut row.
pub fn chords(p: Paint<'_>, chords: &[display_core::Chord]) -> El {
    let mut keys = row().key("keys").gap(6.0).center_y();
    if chords.is_empty() {
        keys = keys.child(
            row().key("off").h(KEYS.tray_h()).px(8.0).center().child(
                text("Not set")
                    .key("label")
                    .font(p.row_title())
                    .color(p.faint()),
            ),
        );
    }
    for (index, chord) in chords.iter().take(2).enumerate() {
        if index > 0 {
            keys = keys.child(text("or").key("or").font(p.meta()).color(p.faint()));
        }
        keys = keys.child(tray(p, &format!("tray{index}"), &chord_legends(chord)));
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme;

    #[test]
    fn legends_are_modifiers_then_key() {
        let chord = display_core::Chord {
            ctrl: true,
            shift: true,
            alt: true,
            win: true,
            key: display_core::ChordKey::PageUp,
        };
        assert_eq!(
            chord_legends(&chord),
            vec!["Ctrl", "Alt", "Shift", "Win", "PgUp"]
        );
        let bare = display_core::Chord {
            ctrl: false,
            shift: false,
            alt: false,
            win: false,
            key: display_core::ChordKey::F14,
        };
        assert_eq!(chord_legends(&bare), vec!["F14"]);
    }

    #[test]
    fn tray_and_chords_build_in_both_themes() {
        for dark in [false, true] {
            let kit = theme::kit(dark, 0);
            let p = Paint::new(&kit);
            let chord = display_core::parse_chord("ctrl+alt+shift+home").unwrap();
            let _tray = tray(p, "tray", &chord_legends(&chord));
            let _chords = chords(p, &[chord]);
            let _none = chords(p, &[]);
            let _down = keycap(p, 0, "Ctrl", true);
        }
    }
}
