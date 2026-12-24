# Spaceman design system for Sudare

Status: in progress, 2026-12-23 (Phases 0-4 mostly done)
Source: `anomalyco/spaceman` (main branch, read-only reference), especially
`docs/design-system.md`, `agent/src/controls.rs`, `agent/src/controls/tokens.rs`,
`agent/src/controls/keycaps.rs`, `agent/src/controls/modal.rs`, `agent/src/view.rs`,
`agent/src/panes.rs`, `agent/src/panes/shortcuts.rs`.
Scope: presentation, layout and copy only. No display, DDC, profile or night-light
logic changes; no change to the stdin/CLI surface.

## Why

Sudare draws its whole UI in `src/main.rs` against `tok::theme(dark)` (a bare
`rune::tok::Theme` of bg/card/text colours) and `rune_kit::Kit::neutral(dark)`.
There are no layout rails, no card system, three sizes of nothing in particular,
and a tab strip (`SegmentedControl::as_tabs`) on a 560x520 window. `field()`
right-aligns a hand-cut label and a control; `button_disabled` dims by 0.5;
`toggle` is a label plus a `Switch`; recorders have their own ad-hoc rows.

Spaceman solves the same job (a settings window with many toggles, pickers and
shortcut recorders) with a published design system built on the same Rune stack
we already pin. It is measurably cleaner (one text rail, one control rail, cards
with hairline separators, concentric radii), more accessible (roles, headings,
labelled controls, literal keycap legends, refused chords named) and its UX is
obvious (sidebar panes, one card per concept, sentence-case copy, a single
accent per screen).

We can adopt it almost verbatim because Spaceman's components are `rune-kit` +
`rune-theme-opencode`, both in the Rune repo we already depend on at
`62d28a389b5c0dda28a3720425ff5ebf5bb42b18`.

## What Spaceman does (the parts worth copying)

### Shell (`view.rs`)

- Window fill `k.c.bg_deep`; a `sidebar_w` 220 sidebar; a raised, rounded content
  panel inset `WINDOW.panel_inset` (8) from the other three edges, filled
  `k.c.bg_base`, hairline border `k.c.border_weak`.
- Sidebar: compact rows (`row_h_compact` 28) with a 4 pt gap, an icon at the
  icon spine (`METRICS.icon_lead` 28) and a text label; selected row filled
  `k.c.layer_02`, `role("button")`, `.focus_selected(on)`. The version and the
  update action sit at the sidebar foot.
- Panel: a pane header (`header_h` 52) with the pane title on the text rail
  (`gutter` 32), then the scrolling body. Body clip fades at top (18) and bottom
  (28), content sits on the rails: cards at `card_edge` (16), content capped at
  `content_max` 720 and centred.
- Errors: a card-shaped notice on the card edge, copy on the text rail, a danger
  dot.

### Rails and tokens (`controls/tokens.rs`)

| Token | Value |
|---|---:|
| `gutter` | 32 |
| `row_px` (row inset; cards hang outward by it) | 16 |
| `card_edge` = gutter - row_px | 16 |
| `section_gap` | 24 |
| `label_gap` | 8 |
| `header_h` | 52 |
| `row_h` / `row_h_described` | 48 / 60 |
| `row_h_compact` | 28 |
| `content_max` | 720 |
| `sidebar_w` | 220 |
| `WINDOW.size` / `min` | 920x660 / 860x580 |
| `MODAL` narrow / medium | 460 / 560 |

Allowed spacing steps: 0, 1, 2, 4, 6, 8, 12, 16, 20, 24, 32, 40, 48. Each
concentric radius is proven at compile time (`card_edge == 16`, `tray_h ==
row_h_compact`, `cap_radius == face_radius + rim`, `tray_radius == cap_radius +
tray_pad`, `button_radius == tray_radius + focus_pad`, `card_w(920) == 660`).

### Cards and rows (`controls.rs`)

- `page(key, sections)` — sections `section_gap` apart.
- `section(p, key, title, rows)` — label line on the rail, `label_gap`, then a
  card. `section_with` adds an accessory (caption or a small control) on the
  label's line.
- `card(p, key, rows)` — raised surface (`bg_base`, `radius.lg` 8, elevated
  shadow), no padding; rows are full-bleed and take the card's corners; hairline
  separators inset `row_px`.
- `row_frame(key, described)` — `min_h` 48/60, `px(row_px)`, centred.
- `setting_row` / `icon_row` — title (and optional description) grow/shrink,
  control at the trailing rail, `ROW_GAP` 24.
- `toggle_row` — the whole row is the press target (`role("toggle")`, `.checked`),
  the switch is a child, `focusable(false)` + `a11y_hidden()`.
- `button` / `button_enabled` / `quiet_button` — `ButtonKind::Primary` at most
  one per screen; disabled is neutral variant (plus `opacity(0.3)` in dark), not
  a blanket 0.5 fade. `forward_button_enabled` is the default button.
- `status_dot` / `pulsing_dot`, `caption`, `highlight` (deep-link row).

### Typography by role

Three sizes plus meta (14 / 13 / 12 / 11), never a style invented at the call
site: `title` (14/500), `section_label` (13, level-2 heading), `row_title`
(13/440), `strong` (13/530, buttons), `description` (12/440), `meta` (11/440),
`tag` (11/530), `tabular(style)` for in-place numbers.

### Shortcut keys and recorder (`controls/keycaps.rs`, `panes/shortcuts/recorder.rs`)

- `keycap` / `tray` / `chords`: low-profile caps with a 1.5 skirt and 0.5 rim in
  a recessed tray (`tray_pad` 3), keys `KEYS.gap` 3 apart, modifiers in order,
  then the key. A held key sinks its face; the cap's bounds never change.
- The tray is the button. While listening: a red dot, the modifiers held so far,
  then `⌫` (clear) and `esc` (cancel) as legends.
- Result: a check after a saved chord; a refusal names the shortcut already
  using it.
- Several chords joined by "or"; none reads "Not set".
- Rows show the chord the current base modifier produces.

### Modals (`controls/modal.rs`)

`modal_panel` inside `modal_sheet` with `ModalWidth::{Narrow, Medium}` (460/560),
rhythm `MODAL.{top,bottom,gap,margin}` 20/16/16/24; reuses the page's rails.

### Copy rules (`docs/design-system.md` > Copy)

- Sentence case for labels, buttons, titles, section labels.
- "…" for progress and for buttons that open a choice (`Customize…`).
- A row's description: one phrase, no closing period, says what the current
  choice does.
- One line per control; no intro paragraphs above cards; no state word beside a
  switch; no hint repeating a label.

## Decisions to settle before Phase 1

API facts checked against the pinned checkout at `62d28a3`:
- `themes/opencode` is a workspace member (`rune-theme-opencode`), so it can be
  added as a git dep at the same rev. It exports `kit(dark) -> &'static Kit`,
  `FONTS`, `FAMILIES = ("Inter", "IBM Plex Mono")`, `scale()`/`ember()` and the
  `icons`/`provider_icons` packs. `Kit` is `Clone`; the accent fields on
  `Palette` are `bg_accent`, `text_accent`, `icon_accent`, `border_focus` and the
  `submit_*` set.
- `AppSpec` has `min_size: Option<(f32, f32)>` (default 420x400) and
  `fonts: &'static [&'static [u8]]`, so the window size and bundled fonts are a
  one-line change each.

1. **Theme crate.** Add `rune-theme-opencode` (same repo, same rev) and build
   `Kit` from `rune_theme_opencode::kit(dark)` instead of `Kit::neutral(dark)`.
   That crate also supplies `FONTS` (Inter + IBM Plex Mono), `icons` and
   `scale("amber", …)` for AA warning ink. Optional alternative: copy the token
   table into `src/theme.rs` and keep `Kit::neutral`. Recommendation: depend on
   the crate; it is in the same pinned checkout and is the point of the exercise.
2. **Accent swatches.** `rune_theme_opencode::kit` returns a `&'static Kit` with
   the OpenCode accent. Sudare currently stores an `accent: usize` swatch index
   and overrides `kit.c.bg_accent`/`border_focus`. `Kit` is `Clone`: keep the
   setting by cloning the theme kit per frame and overriding those two fields
   (and the swatch row's fills), or drop the swatch row and use the brand accent
   (Spaceman has no accent picker). Recommendation: keep the swatch row, override
   the clone; note in the copy that it tints Sudare's own accent, not the
   OpenCode palette.
3. **Window size.** Spaceman opens 920x660 (min 860x580); Sudare opens 560x520.
   With a 220 sidebar and 32 rails, 560 leaves ~292 for cards — too narrow for
   width+height+refresh mode rows and the arrangement preview. Recommendation:
   move to 920x660 / 860x580 (`settings.window` still restores a saved size;
   migrate nothing).
4. **Fonts.** README claims Inter + JetBrains Mono (`family_features` on main).
   The theme crate bundles IBM Plex Mono. Either register `rune_theme_opencode::FONTS`
   and drop the JetBrains claim, or keep Sudare's families and only take the
   colour/type tokens. Recommendation: take the crate's `FAMILIES`/`FONTS` and
   update the README sentence; the mono face is used only for IDs and chord text
   in a few readouts.
5. **Windows chrome.** Spaceman's sidebar relies on macOS traffic lights and
   `window_drag()`. Sudare keeps the native Windows title bar; the sidebar starts
   at the panel top with no traffic-light inset (`SIDEBAR_TOP` = 0 not 52), and
   `window_drag` is a no-op to drop.

## Piece map: Spaceman -> Sudare

| Sudare today | Spaceman piece |
|---|---|
| `section(key, title, t, rows)` (header line + rule) | `section(p, key, title, rows)` + `card` + `section_header` (level-2 heading, hairline separators) |
| `field(label, t, control)` (104 pt label + control) | `setting_row(p, key, title, description, control)` (`row_h` 48, description row 60) |
| `toggle(key, label, on, t, k, f)` | `toggle_row(p, key, title, description, on, flip)` (whole row presses, `role("toggle")`) |
| `button(key, label, t, f)` + `button_disabled` | `button(p, key, label, ButtonKind::Secondary, f)` + `button_enabled` (disabled = neutral variant, `opacity(0.3)` dark only) |
| `acc[...]` / one-off fills | `p.k.c.*` + `p.k.radius.*` + `p.k.elevation.*` only |
| `SegmentedControl::as_tabs` tab strip | 220 sidebar `nav_item` rows + raised content panel + pane header |
| `SCENES` `section` index switch in `view()` | `Pane` enum (`Displays`, `Profiles`, `Settings`) with `key()`/`title()`/`icon()` `render()` |
| `scroll_bar` content col | `view::scroll_body` (clip fade, `card_edge`, `content_max` centred) |
| `confirm-toast` (Toast with progress) | keep the toast, restyle its action buttons on `ButtonKind`; keep the countdown copy |
| per-monitor `dialog` (modal-ish overlay) | `modal_panel` inside `modal_sheet`, `ModalWidth::Medium` |
| accent swatch row (`accent-row`) | `SegmentedControl` or a row of `keycap`-style swatches; keep setting |
| hotkey rows with `ShortcutRecorder` | `panes/shortcuts/recorder` grammar: tray is the button, keycap caps, red dot listening, `⌫`/`esc` legends, refusal names the action |
| colour literals / `t.*` in `main.rs` | `Paint` helpers (`p.text()`, `p.muted()`, `p.row_title()`, …) |

## Splitting Settings (information architecture)

The Settings pane currently stacks ten unrelated cards in one scroll: Hotkeys,
Per-app displays, Borderless, Desktop, Sleep (AC), Audio, Appearance, Night light,
App, About. On top of that the Audio card renders a sortable list of *every*
playback endpoint inline (`audio_list`, `SortableList::new("audio-order")`), so the
page grows with the machine's device count and the list is the tallest thing on
the screen.

Spaceman gives each job its own sidebar pane (General, Layout, Rules, Workspaces,
Shortcuts, Activity, Labs) and keeps a list that can grow out of the page in a
`Customize…` modal. Sudare should do the same.

### Sidebar panes (8)

| # | Pane | Verb | Cards |
|---|---|---|---|
| 1 | Displays | arrange and tune the screens | Arrangement (preview + Save layout / Discard), Monitors list, Monitor detail (Mode, Scale, Picture) |
| 2 | Profiles | save and apply setups | Profiles list + selected detail (Apply, Delete, Ignore missing, Audio priority), Save current |
| 3 | Rules | which apps behave how | Borderless windows, Per-app displays |
| 4 | Shortcuts | rebind keys | Use defaults row, one `section` per group (Window, Displays, Night light, Profiles) |
| 5 | Night light | schedule the warm filter | Night light (enable, mode, schedule, temps/brightness, transition), Whitelist, Offsets |
| 6 | Audio | choose the output | Output (default + picker), Priority order (`Customize…`) |
| 7 | Appearance | theme and accent | Theme segmented, accent swatches, Reduce motion, Windows theme (opt-in) |
| 8 | General | everything else | App (Start at login, Pin on top, Show on change), Desktop, Sleep (AC), About |

- Sidebar order is the order above; `Displays` opens first. Sidebar keys
  `pane-displays`, `pane-profiles`, `pane-rules`, `pane-shortcuts`,
  `pane-night-light`, `pane-audio`, `pane-appearance`, `pane-general`.
- Sidebar foot: `v0.74.0` (tabular meta) and the settings source
  (`new` / `legacy`) as the foot caption; no other chrome.
- `Simulate display change` moves from the window footer into the Displays pane
  as a quiet button on the Arrangement card (it is a test affordance, not a
  session action). `Quit` moves to the sidebar foot as a quiet button beside the
  version, or stays in the tray menu only.
- The `theme` <- `Night light schedule` link: the `Theme follows the schedule`
  note and the `Start / Midpoint / End` buttons move into the Night light pane
  next to the schedule editor, so schedule semantics live in one pane.
  Appearance keeps only Theme, accent, Reduce motion and Windows theme.

### Audio, out of the page

- **Audio pane, `Output` card:**
  - `Default output` row: current endpoint name (`p.strong()`), control is a
    `Select`/ComboBox of playback endpoints (same `set_audio_now` path as today).
  - `Priority order` row: description "Used to pick an output when devices
    change", control is `quiet_button("Customize…")`; hidden when fewer than
    two endpoints are reported.
- **`Priority order…` modal** (`ModalWidth::Medium`, 560): title, one-line
  description, then the existing `SortableList` (drag to reorder, press to make
  default) inside the modal's card; `Done` as the default button. Escape and a
  press outside close it; every reorder writes `audio_order` live as today.
  The modal scrolls internally, so device count no longer grows any pane.
- **Profiles pane:** the profile detail's `Audio priority` section keeps only
  the endpoints that profile has chosen (compact rows + Remove), the
  `Add output…` select and `Clear`; the full endpoint list never renders there
  either.

### Pane sizes (why this split)

| Pane | Cards | Approx rows | Notes |
|---|---:|---:|---|
| Displays | 4 | ~18 | longest pane; monitor detail only for the selected monitor |
| Profiles | 3 | ~8 + profiles | list grows with saved profiles |
| Rules | 2 | ~2 + rules | rules grow; each row is one line + Remove |
| Shortcuts | 1 | 1 + 3-4 groups | ~6 + profiles + night-light actions |
| Night light | 3 | ~16 | schedule, look, whitelist, offsets |
| Audio | 2 | 2 | constant size; list lives in the modal |
| Appearance | 1 | 4 | small |
| General | 4 | ~10 | App, Desktop, Sleep, About |

No pane exceeds ~16 rows once the audio list and the group collapsibles are
gone; the ten-card single scroll disappears.

### Scenes

`SCENES` switches from `s.section = usize` to a `Pane` value, and
`--snap-all` gains one scene per pane (`displays`, `profiles`, `rules`,
`shortcuts`, `night-light`, `audio`, `appearance`, `general`) replacing
`settings`, `borderless`, `app-display`, `desktop-chrome`, `night-light`,
`theme-schedule` (those scenarios move into their pane's scene). The modal
scene adds `audio-priority`.

## Phases

### Phase 0 - baseline and harness (done)

- Render snapshots of the existing screens at both themes into
  `docs/plans/spaceman-ui-before/` so the diff is visible.
- Note the current 26 `SCENES` and the `--tree` output, so keys/roles that tests
  or scripts depend on are known before renames.

### Phase 1 - tokens, theme and proof (done)

Landed: `src/ui/{tokens,paint,controls}.rs` (ported from Spaceman; `ui` is
`#![allow(dead_code)]` until Phase 3 calls the controls), `rune-theme-opencode`
as a git dep at the pinned rev, `theme::kit` clones the OpenCode kit and
overrides `bg_accent`/`border_focus` with the swatch (tested), and the app now
registers `rune_theme_opencode::FONTS` / `FAMILIES` (Inter + IBM Plex Mono,
README updated). `Paint::new` has no scale accessor on `Cx` here, so `hair` is
1.0 for now. Kit-drawn components (buttons, switches, sliders, tabs) already
paint in the OpenCode palette while the old `tok::Theme` call sites remain
until Phase 3.

- Add `rune-theme-opencode` to `Cargo.toml` at the pinned rev.
- New `src/ui/tokens.rs` (copy `METRICS`, `WINDOW`, `MODAL`, `KEYS`,
  `ModalWidth` with the compile-time asserts) and `src/ui/paint.rs`
  (`Paint { k: &'static Kit, hair }` or an owned `Kit`, role helpers, `p.scale`).
- `src/ui/controls.rs`: `page`, `section`, `section_with`, `card`, `surface`,
  `row_frame`, `setting_row`, `icon_row`, `toggle_row`, `button`,
  `button_enabled`, `quiet_button`, `status_dot`, `caption`.
- `theme::kit` switches to the theme crate (accent override per Decision 2).
- Keep old helper names as thin wrappers so the rest compiles untouched during
  migration.

### Phase 2 - shell and navigation (done)

Landed: `src/ui/pane.rs` (8-pane enum with keys, titles, 16 pt icons: the
OpenCode set plus one moon for Night light) and `src/ui/shell.rs` (sidebar,
raised panel, pane header with level-1 heading, `scroll_body` with clip fade and
the `content_max` column). `State.section` is now `State.pane: Pane`; the
window is `WINDOW.size` / `min_size` (920x660 / 860x580) and a saved placement
smaller than the new minimum opens at the minimum. `Simulate display change` is
a quiet button in the Displays pane; `Quit` and the version sit in the sidebar
foot; the display count is the Displays pane header accessory. Scenes are now:
main, profiles, rules, shortcuts, night-light, audio, appearance, general,
borderless, app-display, desktop-chrome, theme-schedule, confirm, toast, dialog,
monitor-settings, monitor-settings-scale (17 scenes, 34 PNGs).

- Window: `bg_deep` fill; 220 sidebar + raised rounded panel with `panel_inset`;
  pane header 52 with the pane title as a level-1 heading on the text rail; body
  via `scroll_body`.
- `State.section` becomes a `Pane` enum with the eight panes above; sidebar
  items get keys (`pane-displays`, ..., `pane-general`), names and
  `focus_selected`. Update any scripted `section-nav` references and the scene
  helpers that set `s.section`.
- Sidebar foot: version `v0.74.0` (tabular meta) and one status line replaced by
  the About card; the "N displays" count moves to the header or the Displays
  pane title accessory (`section_with`).
- Window size per Decision 3; verify `settings.window` placement restore still
  works.

### Phase 3 - rebuild the eight panes on cards (in progress)

Landed so far: `section` is a Spaceman card (level-2 label, raised card, hairline
separators); `field` is `setting_row`; `toggle` is `toggle_row` (whole-row
switch, `role="toggle"`); `button` is `ui::controls::button`; the old
`t.*` colours are replaced by `Paint` roles in every pane; the arrangement boxes
use `layer_03`/`bg_base` with body/muted text and the WCAG test was updated to
those roles (still >= 4.5:1). Displays splits into Arrangement (with the
Simulate action as its header accessory) and Monitors cards; Picture uses a
stacked slider row; Profiles is one card of rows; Night light, Shortcuts,
Rules, Audio, Appearance and General rows are framed. Fixture scenes now ignore
the saved appearance (and window placement), so `--snap-all` dark PNGs are real
dark renders.

Also landed: the theme-schedule controls moved from Appearance into Night light
(the readout and the Start/Midpoint/End choice sit on the theme link row;
Appearance keeps only the preference), and the audio priority list moved out of
the Audio pane into a `Priority order…` modal (`ModalWidth::Medium`, scrollable
list, primary `Done`; the pane is two rows: Default output + Priority order with
a quiet `Customize…`, hidden under two endpoints). `--snap-all` is now 18 scenes
/ 36 PNGs (`audio-priority` added; `theme-schedule` renders on Night light).

Still open in Phase 3: a few control rows and the per-monitor dialog are not yet
rebuilt; `Collapsible`/`details` and the profile audio editor can move to the
Spaceman customises.

- Displays: arrangement preview in a card (no change to the preview model),
  monitor list as pressable rows on `row_frame`, monitor detail as sections
  (`Mode`, `Scale`, `Picture`) with `setting_row`s and `SegmentedControl`s;
  Per-app displays rules with `Remove`/`add` rows on `row_frame`.
- Profiles: list rows (`ListRow` stays, styled on the card), detail as sections;
  the `Shortcut: profile.<name>` pointer and the profile shortcut line stay.
- Rules: Borderless + Per-app displays in two cards.
- Shortcuts: one flat `section` per group (no `Collapsible`; Spaceman's
  Shortcuts pane is a flat page of sections and it reads better).
- Night light, Audio (with the `Priority order…` modal), Appearance, General
  per the IA table above. Move `Simulate display change` into the Arrangement
  card and the theme-schedule controls into Night light.
- Replace every `button_disabled` with `button_enabled`; remove `button_disabled`
  when nothing uses it.
- Replace the `t: tok::Theme` parameter threading with `Paint` and delete the
  wrappers once call sites move.

### Phase 4 - controls that are visible in the snapshots (mostly done)

Decision: Sudare keeps the kit `ShortcutRecorder` (its capture is
hardware-verified and reimplementing Spaceman's custom recorder would risk the
state-mismatch bug of 0.73.3). The kit recorder already draws keycap chips via
`Keybind` and refuses chords through `on_change`, so the Spaceman grammar is
applied around it instead of replacing it.

Landed: shortcut rows show a quiet `Reset` only when the binding is explicit
(its presence is the custom cue; the `custom`/`default` word is gone) and a
danger `conflicts with <action>` note naming the other action, with refusals
worded the same way (`<chord> is already bound to <label>`). The per-monitor
dialog is rebuilt as a Medium card of setting rows (Mode, Scale, Orientation
stacked under its label, actions, message) at `ModalWidth::Medium`; the confirm
dialog's action is the screen's primary button. The confirm toast already used
primary Keep / secondary Revert. Scenes: `shortcuts-custom` and
`shortcuts-conflict` (recorder states synced in the scene, since a scene
mutation does not rebuild them) — 20 scenes / 40 PNGs.

Still open: nothing structural; the listening-state face is the kit's (red
ring + "Press shortcut"), not Spaceman's tray grammar.

### Phase 5 - copy and semantics

- Sentence case across every label, button, section title and dialog copy
  ("Use defaults", "Save layout", "Start in tray", "Make primary", "Reset
  offsets"); proper nouns keep caps (DDC/CI, HDR, Night light as a feature name is
  a common noun in sentence case: "Night light" stays as a title at the top of
  its section; inside sentences "night light").
- Row descriptions say what the current choice does; drop the period; drop hints
  that repeat a label (e.g. "Keep assigned apps on their displays" as both toggle
  and button label).
- One accent per screen: at most one `ButtonKind::Primary` visible; `Save layout`
  is the primary in Displays, `Apply` the primary in the dialog, none in
  Settings.
- A11y pass: section titles `role("heading").level(2)`; pane title level 1; each
  toggle `role("toggle").checked`; recorder value/description as Spaceman does;
  every interactive row `focusable(true)` with `focus_ring`; `a11y_hidden` on
  decorative separators and switches inside `toggle_row`.

### Phase 6 - guardrails

- Add `src/design_tokens.rs` (adapted from Spaceman's): count, per file under
  `src/`, spacing literals off the 0/1/2/4/6/8/12/16/20/24/32/40/48 scale,
  `.radius(<literal >= 3>)`, `TextStyle::new(`, `.k.ty.` outside `ui/`,
  `.min_h(<literal>)` / `.size(<lit>, <lit>)` outside `ui/`, `.py(<literal>)`
  in row files, and direct use of the kit's `Dialog`, `Keybind` and
  `ShortcutRecorder` (the last once Phase 4 replaces it). Start with an exception
  ceiling for `src/main.rs` as it shrinks.
- Extend `--snap-all` scenes to include the modal, the recorder listening state,
  and a conflict refusal; snapshot at 860x580 and 920x660 in both themes.
- Compile-time asserts ported: card_edge, keycap radii, card widths at 860/920.

## Verification

- `cargo test`, `cargo test -p display-core`, `cargo check --target
  x86_64-pc-windows-msvc`.
- `SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all <dir>` (both themes, both
  sizes once Phase 2 lands) and look at each image.
- `--tree` diff for roles/names: every control still named, new heading levels,
  toggles carry `role("toggle")`.
- On apollo: `sudare shortcuts list` unchanged by the UI work; the recorder
  still writes through the registry; one physical record/clear/reset.

## Risks

- 306 references to `t.*` and 100+ call sites of `field`/`toggle`/`button` in one
  8600-line `main.rs`. Mitigation: wrapper names stay until Phase 3 deletes them
  in the same commit as the last caller; every phase leaves `cargo test` green
  and snaps rendering.
- `rune-theme-opencode` pulls a JSON theme + fonts; binary size grows (font
  bytes are probably compiled into Rune already for Inter). Check the exe size
  delta and the `Cargo.lock`/scoop hash after Phase 1.
- Window size change alters the persisted placement on first run: a 560x520
  saved `settings.window` will keep the smaller size; document that the user
  resizes once, or add a one-time bump when the saved size is smaller than the
  new minimum.
- The `dialog` and `toast` overlays are hand-positioned today; switching to
  `modal_sheet` changes their keys (`confirm-dialog`, `keep`, `revert`). Update
  tests and the Automation scripts used on apollo.
- README claims (Inter + JetBrains Mono; "Spaceman-style" not claimed) need to be
  true after the font decision.
- Spaceman's design system is macOS-shaped in three places (traffic-light inset,
  `window_drag`, sheet animations); copy the tokens and rows, not the drag
  affordances.

## Non-goals

- No change to display/DDC/profile/night-light logic or settings schema (except
  the already-shipped `shortcuts` block).
- No clipboard or new external UI toolkit; `rune-theme-opencode` is in the Rune
  repo we already pin.
- No per-user theme editor, no font picker, no layout density setting.
- No change to tray menu structure, hotkey registration, or CLI output shapes
  (except copy polish).
