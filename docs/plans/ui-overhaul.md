# UI overhaul: rune-kit components, theming (system/light/dark), feedback

Status: plan, not started
Repo: sudare
Rune rev studied: `62d28a3` (same rev pinned in `Cargo.toml:19`; local reference clone `~/Documents/Repositories/rune-ref`)

## Why

The window is one long scrolling column of hand-rolled primitives
(`src/main.rs:1333`): a custom toggle (`:1256`), a custom drag slider
(`:1291`), text-only buttons (`:1210`), and status messages rendered as plain
text (`apply_msg`, `hotkey_msg`, `profiles`). There are no overlays, no
navigation, no feedback states, and the slider carries no slider semantics.

Rune ships a component library in the same repository (`crates/rune-kit`),
mirroring the `@opencode/ui` Storybook by component name. `examples/kit-gallery`
renders every one of those stories, and `examples/settings` is a real settings
window built from core primitives with a theme switch, segmented control,
animated switch, combobox pickers, dialogs and a blurred/transparent window.

Two concrete bugs fall out of the current code while reading it:

- `Inner.theme` is parsed from settings (`src/settings.rs:44`) and written as
  `"system"` by default (`:263`), but it never reaches `Settings` and the view
  hardcodes `tok::theme(cx.system_dark())` (`src/main.rs:1334`). A saved theme
  preference is silently ignored.
- `slider_w` is a plain row with `on_drag`; no `role("slider")`, no value or
  range for accessibility, no keyboard stepping. The only row with a role is
  the toggle (`role("button")`).

## Goals

- Adopt `rune-kit` for controls, overlays and containers instead of growing the
  hand-rolled set.
- Theme preference: system / light / dark, persisted, applied to both the Rune
  view and native window chrome, plus an accent choice.
- Replace the single column with navigable sections.
- Turn text status lines into real feedback: toast, dialog, progress.
- Improve motion and accessibility without changing behavior semantics.

## Non-goals

- No redesign of the display/DDC/profile logic. This is presentation only.
- No Linux/macOS backend work (still listed as not done in the README).
- No new dependency beyond `rune-kit` (same Rune repo, same rev).

## Priority 0 - agentic use and debugging (do first)

Cheap affordances that make every later phase verifiable by an agent, and
that pay off even if the UI overhaul stops after Phase 1.

1. **Log file + panic hook.** Append-only `%LOCALAPPDATA%\sudare\sudare.log`
   (size-capped, one rotation), `SUDARE_LOG=debug|trace` to raise verbosity,
   and a panic hook writing message + location (+ backtrace when enabled) to
   it. The tray app has no console on Windows, so anything not written down is
   lost. A line logger needs no new dependency; add `tracing` only if spans
   become necessary.
2. **`sudare doctor`.** One argv command dumping version, exe path, settings
   path and parsed settings, monitors (id, name, mode, HDR, scale), DDC
   capability per monitor, registered hotkeys, audio endpoints, autostart,
   session id and console attachment. Text first, `--json` next.
3. **`--json` on the read paths.** `scale`, `profile list`, `audio list`,
   `monitors`. serde is already in the tree for settings; agents should never
   have to regex human output.
4. **Snapshot matrix.** `--snap-all <dir>` renders every `--list-scenes` scene
   in fixture mode, and after Phase 1 once per theme (system/light/dark).
   Deterministic output (no clock, no random, fixed fonts) so images can be
   diffed in CI.

Acceptance: `SUDARE_FIXTURE=1 sudare --snap-all target/ui` produces a stable
set of PNGs; `sudare doctor` runs on a bare Windows box with no monitors
attached and still prints a complete report; a forced panic leaves a line in
the log.

## What the examples give us

| Example | Idea to borrow |
| --- | --- |
| `examples/settings` | Card sections with hairline separators and shadows (`controls.rs:11`), 44 px setting rows with hover/press, animated segmented control (`controls.rs:74`), spring switch with knob shadow (`controls.rs:39`), modal sheets (`chrome.rs`), theme override wiring (`panes.rs:11`, `main.rs:99`), reduce-motion + time scale (`panes.rs:17`) |
| `examples/kit-gallery` | Full rune-kit catalog: switch, slider, segmented, select, combobox, popup list, toast, tooltip, hover card, menu, dialog, table, accordion, progress, spinner, skeleton, badge, callout, keybind, sortable, wheel picker |
| `examples/matched` | Matched-element flight for an expanding list; `Tx::instant()` toast entrance; `Enter in instant` so a snap does not swallow the animation |
| `examples/frosted-bar` | `El::backdrop_blur` for a pinned bottom action bar over the scrolling list, with `ScrollSource` if we want to react to momentum |
| `examples/odometer` | `RollingText` for live numbers (brightness %, Hz, seconds left) |
| `examples/todo` | Keyed list with enter/exit presence animations and a progress bar |
| `examples/background`, `examples/electron-port` | Tray with checkable items, live icon/title/tooltip, menu rebuild on state change (`electron-port/src/desktop.rs:450`, `background/src/main.rs:424`) |
| `examples/cursed-settings` | Optional `rune-fx` / `rune-light` effects on control commits |
| `examples/knobs` | Live tuning while developing the panel |

## Phase 0 - scaffolding

**Landed 2026-12-18.** `rune-kit` is a dependency at the same rev as `rune`
with `default-features = false` - no feature extras were needed yet, since
`Kit`, `SegmentedControl`, `Switch` and `root` are ungated. `view()` builds the
`Kit` per frame (`src/theme.rs`) and returns `rune_kit::root(window, overlays)`
with an empty overlay vector.

`Cargo.toml`:

```toml
rune-kit = { git = "https://github.com/anomalyco/rune", rev = "62d28a3...", default-features = false,
  features = ["extra-widgets", "menu", "table", "sortable", "wheel-picker", "shell-layout"] }
```

Features actually needed: `extra-widgets` (shortcut recorder, color picker,
accordion, description list, range slider, drawer, sheet, find bar),
`menu`, `table`, `sortable`, `wheel-picker`. `syntax`/`markdown`/`studio`
defaults are dead weight here. Same rev as the `rune` dep; the
"every patch at the same rev" comment in `Cargo.toml:26` only concerns
`[patch.crates-io]`, so `rune-kit` needs no patch entry.

In `view()`:

```rust
let dark = effective_dark(s, cx);
let t = tok::theme(dark);
let accent = tok::accent(s.accent, dark);
let mut k = rune_kit::Kit::neutral(dark);
k.c.bg_accent = accent;
k.c.border_focus = accent;
let mut overlays = Vec::new();
...
rune_kit::root(window, overlays)
```

Kit is built per frame (cheap tokens struct), overlays collected and mounted at
the root so popovers/toasts escape clipping ancestors. `Kit` and the overlay
vector become part of the view plumbing, not `State`.

## Phase 1 - theme: system / light / dark (+ accent)

**Landed 2026-12-18.** `ThemePref` and the `Kit` builder live in `src/theme.rs`;
`Settings.theme`/`Settings.accent` parse from and persist as the legacy
`theme` string plus an `accent` index; the `App` builder gets
`.color_scheme(...)`; the Appearance section uses the kit's
`SegmentedControl` for System/Light/Dark and a six-swatch accent row; the
window chrome is updated via `Tx::set_color_scheme` + `WindowHandle`.

This is the piece that is already half-present and broken.

1. `src/settings.rs`
   - `Inner.theme` already exists (`:44`, default `"system"` at `:263`).
     Parse `"system" | "light" | "dark"` into a new
     `pub enum ThemePref { System, Light, Dark }` with
     `FromStr`/`Display` (unknown values fall back to `System`, matching the
     legacy file).
   - Add `pub theme: ThemePref` and `pub accent: usize` to `Settings`,
     populate from `Inner`, persist on save. Keep the JSON key `theme` as a
     string so the old Tauri settings file still round-trips.
2. Startup (`src/main.rs:1988`)
   - `.color_scheme(saved.theme.into())` on the `App` builder, so native
     chrome (titlebar, menus, scrollbars, tray popup) matches from the first
     frame. This is exactly what `examples/settings` does at
     `main.rs:358`.
   - No separate `WindowOptions` change needed on Windows; the scheme is
     applied to the window.
3. Effective scheme in the view
   - Replace `tok::theme(cx.system_dark())` (`:1334`) with:
     ```rust
     fn effective_dark(pref: ThemePref, system_dark: bool) -> bool {
         match pref {
             ThemePref::System => system_dark,
             ThemePref::Light => false,
             ThemePref::Dark => true,
         }
     }
     ```
     Same logic as `examples/settings/src/panes.rs:11`.
   - In `System`, the host calls `set_system_dark` on change and marks the view
     dirty, so following the OS needs no polling. Verify on Windows with a
     live OS theme switch; if the change does not arrive, poll
     `cx.system_dark()` in the existing `poll` hook.
4. Changing the preference
   - `tx.set_color_scheme(scheme)` for the Rune window, plus
     `AppHandle::set_color_scheme` when a handle is stored (mirror
     `examples/settings/src/main.rs:99`).
   - Save settings immediately; no rebuild needed.
5. Accent
   - A row of swatches using `tok::accent(i, dark)` (see
     `examples/settings` `swatches`, `controls.rs:190`); store the index.
   - Feed it into `Kit.c.bg_accent` / `border_focus` and the hand-rolled
     indicator fills (`t.indicator`) so kit and non-kit widgets agree.
6. UI control
   - `SegmentedControl` with System / Light / Dark, or a `Select` if the row
     gets crowded. Show the effective scheme as secondary text when the
     preference is System ("System (dark)").

Acceptance: choose Dark, restart, window and native chrome are dark; choose
System, flip the OS theme, the window follows; the legacy settings file's
`"theme"` value is honored.

## Phase 2 - controls

**Landed 2026-12-18.** `toggle()` is `rune_kit::Switch`, `slider()`/
`slider_w()` are `rune_kit::Slider` (knobless, drag throttle and release commit
kept), and the chord text input + Save is `rune_kit::ShortcutRecorder` (no
feature gate needed at the pinned rev; it validates through
`display_core::parse_chord` and keeps the `chord-edit-<i>` keys). Optional rows
deliberately skipped: the `-10`/`+10` buttons stay (the slider is enough), the
colour-temperature readout is read-only so no `ColorPicker`, and `button()`
stays local until the navigation phase decides what a primary/destructive
variant is for.

| Current | Replace with | Notes |
| --- | --- | --- |
| `toggle()` `:1256` | `rune_kit::Switch` | Spring knob, sizes, focus ring, `role="switch"` |
| `slider()` / `slider_w()` `:1291` | `rune_kit::Slider` | Labels, ticks, keyboard stepping, a11y value; keep the drag-commit logic (`commit_knob`, `LIVE_WRITE_SECS`) in the handler |
| chord input + Save `:1425` | `ShortcutRecorder` (`extra-widgets`) | Validates and shows rejection text instead of `parse_chord` + string message |
| `-10`/`+10` buttons | `NumberField` scrub | Optional; keep buttons if the slider is enough |
| color temp hex readout | `ColorPicker` | Only if writes ever move from stdin to UI |
| `button()` `:1210` | `Button` variants / `IconButton` | Use `ButtonVariant` for destructive actions |
| `text_input` for chord edits | `TextField` / `TextInput` | Field wrapper gives label, invalid state, help text |

Keep every existing `key(...)` id or update the scripted stdin tests at the
same time; the stdin command surface (`status`, `profile ...`) should not change.

## Phase 3 - navigation and layout

**Landed 2026-12-18.** The content column is split into seven tab groups
(Displays, Picture, Profiles, Hotkeys, Sleep, Audio, Appearance) behind a kit
`SegmentedControl` (`as_tabs`, `fit`), with the selection remembered in
`State.section`; mode rides on the Displays tab and Appearance carries the
theme, accent, pin and autostart. The content viewport is wrapped in
`rune_kit::scroll_bar`. Monitor rows are `ListRow`s in a `SortableList`
(drag or keyboard reorder on a grip, persisted to `display_order`, replacing
move-up/down), the mode picker is a kit `Select` into the overlays vector
(replacing the expand toggle), the Details toggle is a `Collapsible`, and
`--snap-all` renders one scene per tab.

Not portable at the pinned Rune rev: `El::clip_fade` does not exist, and
`backdrop_blur` exists only on overlay widgets, so the footer action bar stays
a plain pinned row - it already sits outside the scroll area, which is what
keeps Apply/Confirm/Restore reachable. Profiles stay buttons: the per-row
`Menu` alternative is an interaction rewrite with no current payoff.

## Phase 4 - feedback

**Landed 2026-12-18.** The revert countdown is a `Toast` in a `ToastRegion`
overlay (bottom right, progress bar = fraction left, keep/revert actions), and
the message toast uses the same region. HDR toggling and quitting while a
revert is pending ask through a `Dialog` (`PendingAction`). A monitor with no
DDC controls gets one `Callout` instead of three bare sliders, and an
unavailable slider carries a tooltip saying why. `--snap-all` gained
`confirm`, `toast` and `dialog` scenes for exactly these states.

Left out, with reasons: `apply_msg` stays inline text in its section (it is
section-local and never outlives the row it explains; the toast already covers
the transient, cross-section messages); a `Spinner`/`Skeleton` for slow DDC
reads is impossible while the reads run synchronously on the UI thread - that
is the slider-lag item on the board, a threading change rather than a widget
one; `HoverCard` on mode rows waits for the mode select to expose per-option
hover state.

## Phase 5 - motion

**Landed 2026-12-18.** The DDC readouts (brightness, contrast, volume) are
`RollingText`, so a changed number rolls to its value. A persisted
"Reduce motion" switch in Appearance feeds `cx.reduced_motion(...)`, and every
rolling text honours it. The rest came free with the kit migration: `Switch`
and `Slider` carry their own springs (`motion::SNAPPY`-style), and `Toast`
already animates its entrance/exit in the toast region.

Dropped as moot: the matched-element flight for mode/profile expansion (the
mode list is now a `Select` popup, and profile rows do not expand).

## Phase 6 - tray and shell

**Landed 2026-12-18.** The tray menu carries a Profiles submenu (each entry
applies through the window's own path, so the revert timer is armed in state
and the window is revealed), and while a revert is pending it grows
Keep/Revert entries and its tooltip turns into a status line. A pending
revert marks the window edited (`Tx::set_document_edited`), which is the
Windows taskbar dot, and keeping, reverting or timing out clears it.

Not done: the all-display overlay pill (`App::overlay` is a second window and
a bigger change; the toast already covers feedback while the window is
visible) and `WindowOptions::launcher_panel` (worth revisiting when the panel
gains more sections). The tray menu mirrors pending state only on tray events,
so a keep done in the window leaves the tray's Keep/Revert stale until the
next event - they are no-ops by then (both take `confirm`).

## Accessibility checklist

- Every interactive element: role, label, checked/value where applicable.
  Kit components already do this; the hand-rolled ones must not regress.
- Slider: `role("slider")`, value, min/max, keyboard step.
- Focus order follows visual order; focus ring from kit tokens.
- Announce toast/apply results with `Tx::announce` if they are not focused.
- Contrast: use `Kit` tokens (they carry contrast helpers) instead of
  hand-picked colors.

## Testing

- Headless snapshots: `cargo run -p sudare -- --snap target/ui-<section>.png --scene <name>`
  for each new section and for the three theme modes (light/dark/system-dark
  forced scene).
- Keep the stdin script tests green; add scenes for toast, dialog and revert
  countdown.
- `Kit::neutral` in tests means snapshots do not depend on the OpenCode theme.

## Risks

- `rune-kit` is a young 0.0.1 crate in the same repo; API churn is possible.
  Pin the rev, and keep the swap per-control so a revert is one commit.
- Overlay mounting at the root must happen exactly once; popover/toast state
  that lives in `State` needs to be threaded carefully or it will disappear on
  the next view rebuild.
- Hand-rolled slider drag logic (live-write throttle) is real behavior; port
  it into the kit slider handler, do not drop it.
- Windows-native chrome theming for the tray popup may lag the in-app theme;
  verify separately from the Rune surface.

## Open questions

- Segmented control or tab strip for sections? Segmented is smaller, tabs
  scale better if Audio/Sleep keep growing.
- Should the theme/accent live in the main panel or a separate Appearance
  section? It is a "set once" thing; a compact row at the bottom is fine.
- Do we want the kit's OpenCode theme as an option (`rune-theme-opencode`), or
  only `Kit::neutral` with our accent? Neutral + accent is the plan unless we
  want a second look.
