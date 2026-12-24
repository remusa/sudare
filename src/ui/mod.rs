//! The Spaceman design system for Sudare (docs/plans/spaceman-ui.md).
//!
//! `tokens` holds the measurements, `paint` the OpenCode theme roles, and
//! `controls` the card/row/button builders. Everything colours from
//! `rune_theme_opencode::kit` (the same Rune repo and rev as `rune` and
//! `rune-kit`), so no colour literal is written outside `theme.rs` and the
//! theme crate.

// Scaffolding until the panes are rebuilt on the kit (Phase 3): the tokens
// and controls are already defined and asserted, not yet all called.
#![allow(dead_code)]

pub mod controls;
pub mod keycaps;
pub mod paint;
pub mod pane;
pub mod shell;
pub mod tokens;
