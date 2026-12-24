//! The window shell: a sidebar of panes beside a raised, rounded panel holding
//! the selected pane. Ported from Spaceman's `view.rs` (docs/plans/spaceman-ui.md).
//!
//! Windows keeps the native title bar, so the sidebar has no traffic-light
//! inset and nothing here drags the window.

use rune::{El, ScrollSpec, Tx, col, el, icon, row, text};

use super::pane::Pane;
use super::paint::Paint;
use super::tokens::{METRICS, WINDOW};

/// Compact nav rows, a 4 pt gap, as Spaceman's sidebar.
const NAV_ROW_GAP: f32 = 4.0;
/// The sidebar's inset; an item's icon and label sit one step further in.
const SIDEBAR_PX: f32 = 8.0;
/// How far a pane body's content dissolves as it scrolls under the header (top)
/// and off the panel's foot (bottom).
const SCROLL_FADE: (f32, f32) = (18.0, 28.0);
/// The gap between the header and a pane's first row at rest.
const REST_TOP: f32 = 4.0;

/// The sidebar: one nav item per pane, then the foot (version, quit).
pub fn sidebar<S: 'static>(
    p: Paint<'_>,
    current: Pane,
    switch: impl Fn(&mut S, Pane) + Copy + 'static,
    foot: Vec<El>,
) -> El {
    let mut nav = col().key("nav").role("list").gap(NAV_ROW_GAP);
    for pane in Pane::ALL {
        nav = nav.child(nav_item(p, pane, pane == current, move |s, _| {
            switch(s, pane)
        }));
    }
    col()
        .key("sidebar")
        .role("navigation")
        .w(METRICS.sidebar_w)
        .h_full()
        .pt(16.0)
        .pb(16.0)
        .px(SIDEBAR_PX)
        .child(nav)
        .child(el().key("spacer").grow(1.0))
        .children(foot)
}

fn nav_item<S: 'static>(
    p: Paint<'_>,
    pane: Pane,
    on: bool,
    press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let c = &p.k.c;
    let mut item = row()
        .key(pane.pane_key())
        .role("button")
        .label(pane.title())
        .h(METRICS.row_h_compact)
        .px(SIDEBAR_PX)
        .gap(8.0)
        .center_y()
        .radius(p.k.radius.sm)
        .hover(c.hover)
        .press(c.pressed)
        .on_press(press)
        .child(
            icon(pane.icon(), METRICS.icon)
                .key("icon")
                .color(if on { c.icon_base } else { c.icon_muted }),
        )
        .child(
            text(pane.title())
                .key("label")
                .font(p.row_title())
                .color(if on { c.text_base } else { c.text_muted })
                .truncate(),
        );
    if on {
        item = item.fill(c.layer_02);
    }
    item.focusable(true)
        .focus_selected(on)
        .focus_ring(2.0, -2.0, c.border_focus)
}

/// The content column: as wide as the panel until the cards reach
/// `content_max`, then centred, so the header and the cards share the text rail.
fn column(key: &str) -> El {
    col()
        .key(key)
        .w_full()
        .max_w(METRICS.content_max + 2.0 * METRICS.card_edge())
        .self_center()
}

/// The raised panel holding the pane: filled `bg_base`, rounded, hairline
/// border, inset from the window's top, right and bottom.
pub fn panel(p: Paint<'_>, title: &str, accessory: Option<El>, body: El) -> El {
    col()
        .key("panel")
        .grow(1.0)
        .shrink()
        .mt(WINDOW.panel_inset)
        .mr(WINDOW.panel_inset)
        .mb(WINDOW.panel_inset)
        .radius(p.k.radius.lg)
        .fill(p.k.c.bg_base)
        .border(p.hair, p.k.c.border_weak)
        .padding(p.hair)
        .clip_soft(0.0)
        .child(pane_header(p, title, accessory))
        .child(body)
}

/// The panel's title bar: the pane name is a level-1 heading on the text rail.
pub fn pane_header(p: Paint<'_>, title: &str, accessory: Option<El>) -> El {
    col().key("pane-header").h(METRICS.header_h).child(
        column("rail").h_full().child(
            row()
                .key("title-row")
                .h_full()
                .px(METRICS.gutter)
                .center_y()
                .child(
                    text(title)
                        .key("pane-title")
                        .role("heading")
                        .level(1)
                        .font(p.title())
                        .color(p.text())
                        .shrink()
                        .truncate(),
                )
                .child(rune::spacer())
                .children(accessory),
        ),
    )
}

/// A vertically scrolling pane body on the page's rails: cards at the card
/// edge, capped at `content_max` and centred past it. Content dissolves under
/// the header and at the panel's foot instead of clipping on a straight line.
pub fn scroll_body(key: &str, content: El) -> El {
    let (top, bottom) = SCROLL_FADE;
    col()
        .key(key)
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .mt(REST_TOP - top)
        .clip_fade(0.0, top, 0.0, bottom)
        .scroll(ScrollSpec::default())
        .child(
            column("inset")
                .px(METRICS.card_edge())
                .pt(top)
                .pb(bottom)
                .child(content),
        )
}
