//! Settings controls on `rune-kit` with the OpenCode theme: the pane's rails,
//! the raised card and its rows, switches, buttons, dots. Ported from
//! Spaceman's `agent/src/controls.rs`; every size is a token (`tokens.rs`).
//!
//! Wired into `main.rs` at the pane rebuild (Phase 3 of
//! docs/plans/spaceman-ui.md); until then the old helpers stay as they are.

use rune::{Color, El, Icon, LoopSpec, Tx, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Switch};

use super::paint::{Paint, SECTION_LABEL_LINE};
use super::tokens::METRICS;

/// Clear space above and below a row's copy when a description wraps to a
/// second line.
const ROW_PY: f32 = 8.0;
/// Between a row's copy and its control.
const ROW_GAP: f32 = 24.0;
/// A push button's text inset.
const BUTTON_PX: f32 = 12.0;
/// The listening dot's pulse (the recorder sets its own loop from KEYS).
const PULSE: LoopSpec = LoopSpec::opacity(2.0, 0.0, 1.0, 0.45);

/// A pane: its sections, `section_gap` apart. The shell puts it on the rails.
pub fn page(key: &str, sections: Vec<El>) -> El {
    col().key(key).gap(METRICS.section_gap).children(sections)
}

/// A titled card of rows.
pub fn section(p: Paint<'_>, key: &str, title: &str, rows: Vec<El>) -> El {
    col()
        .key(key)
        .gap(METRICS.label_gap)
        .child(section_header(p, title, None))
        .child(card(p, "card", rows))
}

/// A [`section`] with an accessory on its label's line: a caption
/// ([`caption`]) or a small control.
pub fn section_with(p: Paint<'_>, key: &str, title: &str, accessory: El, rows: Vec<El>) -> El {
    col()
        .key(key)
        .gap(METRICS.label_gap)
        .child(section_header(p, title, Some(accessory)))
        .child(card(p, "card", rows))
}

/// A section's label line on its own, for a view that lays its own content
/// under it. Inset `row_px` from the card edge, so the label sits on the text
/// rail.
pub fn section_header(p: Paint<'_>, title: &str, accessory: Option<El>) -> El {
    row()
        .key("header")
        .h(SECTION_LABEL_LINE)
        .mx(METRICS.row_px)
        .gap(8.0)
        .center_y()
        .child(section_label(p, title).grow(1.0))
        .children(accessory)
}

/// A section label: above its card, on the pane's text rail. Screen readers
/// move between sections by it.
pub fn section_label(p: Paint<'_>, title: &str) -> El {
    text(title)
        .key("title")
        .role("heading")
        .level(2)
        .font(p.label())
        .color(p.muted())
}

/// Quiet copy for a section label's line.
pub fn caption(p: Paint<'_>, copy: &str) -> El {
    text(copy.to_owned())
        .key("caption")
        .font(p.meta())
        .color(p.muted())
}

/// A raised card of rows with hairline separators between them. The card has
/// no padding: rows reach its edges and take its corners, so a row's fill is
/// full-bleed and needs no radius of its own.
pub fn card(p: Paint<'_>, key: &str, rows: Vec<El>) -> El {
    let radius = p.k.radius.lg;
    let last = rows.len().saturating_sub(1);
    let mut card = surface(p, col().key(key));
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 {
            card = card.child(
                el()
                    .key(format!("sep{index}"))
                    .h(p.hair)
                    .mx(METRICS.row_px)
                    .fill(p.k.c.border_muted)
                    .a11y_hidden(),
            );
        }
        let top = if index == 0 { radius } else { 0.0 };
        let bottom = if index == last { radius } else { 0.0 };
        card = card.child(row.corners([top, top, bottom, bottom]));
    }
    card
}

/// The card's raised surface on any element.
pub fn surface(p: Paint<'_>, element: El) -> El {
    let mut element = element.fill(p.k.c.bg_base).radius(p.k.radius.lg);
    for shadow in &p.k.elevation.raised {
        element = element.box_shadow(*shadow);
    }
    element
}

/// A card row's frame: its height (as a minimum, so wrapped copy grows it),
/// its inset to the text rail, and its content centred. Every row in a card is
/// built on it.
pub fn row_frame(key: &str, described: bool) -> El {
    row()
        .key(key)
        .min_h(if described {
            METRICS.row_h_described
        } else {
            METRICS.row_h
        })
        .px(METRICS.row_px)
        .py(ROW_PY)
        .center_y()
}

/// A setting: title and optional description on the left, its control on the
/// right.
pub fn setting_row(
    p: Paint<'_>,
    key: &str,
    title: &str,
    description: Option<(String, Color)>,
    control: El,
) -> El {
    leading_row(p, key, None, title, description, control)
}

/// A setting row led by a 16-point glyph on a shared icon spine.
pub fn icon_row(
    p: Paint<'_>,
    key: &str,
    glyph: &'static Icon,
    title: &str,
    description: Option<(String, Color)>,
    control: El,
) -> El {
    let lead = icon(glyph, METRICS.icon).key("icon").color(p.k.c.icon_base);
    leading_row(p, key, Some(lead), title, description, control)
}

fn leading_row(
    p: Paint<'_>,
    key: &str,
    lead: Option<El>,
    title: &str,
    description: Option<(String, Color)>,
    control: El,
) -> El {
    let frame = row_frame(key, description.is_some());
    let copy = col()
        .key("copy")
        .grow(1.0)
        .shrink()
        .gap(2.0)
        .child(text(title).key("label").font(p.row_title()).color(p.text()))
        .children(description.map(|(copy, color)| {
            text(copy)
                .key("description")
                .font(p.description())
                .color(color)
                .wrap()
        }));
    frame
        .gap(ROW_GAP)
        .justify_between()
        .label(title)
        .child(match lead {
            None => copy,
            Some(lead) => row()
                .key("lead")
                .grow(1.0)
                .shrink()
                .gap(METRICS.icon_lead - METRICS.icon)
                .center_y()
                .child(lead)
                .child(copy),
        })
        .child(control)
}

/// A whole-row switch: the row presses, the switch shows the state.
pub fn toggle_row<S: 'static>(
    p: Paint<'_>,
    key: &str,
    title: &str,
    description: Option<(String, Color)>,
    on: bool,
    flip: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let switch = Switch::new(on)
        .build(p.k)
        .key("switch")
        .focusable(false)
        .a11y_hidden();
    setting_row(p, key, title, description, switch)
        .role("toggle")
        .checked(on)
        .focusable(true)
        .on_press(flip)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
}

pub fn button<S: 'static>(
    p: Paint<'_>,
    key: &str,
    label: &str,
    kind: ButtonKind,
    press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    button_enabled(p, key, label, kind, true, press)
}

/// A [`button`] that is dimmed and takes no press while there is nothing for
/// it to do.
pub fn button_enabled<S: 'static>(
    p: Paint<'_>,
    key: &str,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
    press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let variant = match kind {
        ButtonKind::Primary if enabled || p.k.dark => ButtonVariant::Contrast,
        ButtonKind::Primary | ButtonKind::Secondary => ButtonVariant::Neutral,
    };
    let el = Button::new(label)
        .variant(variant)
        .on_press(press)
        .disabled(!enabled)
        .control_size(ControlSize::Large)
        .build(p.k)
        .px(BUTTON_PX)
        .radius(p.k.radius.md)
        .key(key);
    if matches!(kind, ButtonKind::Primary) && !enabled && p.k.dark {
        el.opacity(0.3)
    } else {
        el
    }
}

/// A quiet button beside a row's main control: it opens that feature's
/// refinements (`Customize…`). No fill at rest, so the main control stays the
/// row's one loud thing.
pub fn quiet_button<S: 'static>(
    p: Paint<'_>,
    key: &str,
    label: &str,
    press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::GhostMuted)
        .on_press(press)
        .control_size(ControlSize::Large)
        .build(p.k)
        .px(8.0)
        .radius(p.k.radius.md)
        .key(key)
}

pub fn status_dot(color: Color) -> El {
    el()
        .key("dot")
        .size(METRICS.dot, METRICS.dot)
        .radius(METRICS.dot / 2.0)
        .fill(color)
}

pub fn pulsing_dot(color: Color) -> El {
    status_dot(color).looping(PULSE)
}
