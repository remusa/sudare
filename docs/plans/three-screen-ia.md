# Three-screen IA (borrowed from Monarch)

Status: draft, 2026-12-20
Source of ideas: `Nuzair46/Monarch` v2.0.4 (Tauri + React), read-only reference.
Scope: presentation and organization only. No display/DDC/profile logic changes,
no backend work, no change to the stdin command surface (`status`, `profile ...`).

## Why

Sudare has seven flat tabs for one window: Displays, Picture, Profiles, Hotkeys,
Sleep, Audio, Appearance. Monarch does the same job in three screens:

- **Displays** - the live topology: arrangement preview, monitor list, current
  audio output, layout draft with Discard / Save.
- **Profiles** - saved setups: save-current form, and each profile with Apply,
  Delete and its own inline editors (audio, ignore-missing).
- **Settings** - preferences: revert timeout, autostart, startup profile,
  shortcuts, update check.

The lesson is not the tab count, it is that each screen owns one verb: look at
displays, manage profiles, change preferences. Sudare's Hotkeys/Sleep/Audio/
Appearance tabs are all "change preferences" and the Picture tab is part of
"look at displays".

## Target IA

| Screen | Contains (today) |
| --- | --- |
| Displays | monitor sortable list, Details, picture controls (brightness/contrast/volume/input/color temp/HDR/standby), current audio output |
| Profiles | profile list + apply, per-profile audio priority editor, delete, save-current |
| Settings | hotkeys (chord recorders), sleep scheduler, audio preference list, appearance (theme/accent/reduce motion) |

Later: Settings grows an About/troubleshooting block instead of a fourth tab.

## Phases

Progress: Phase 1 shipped in 0.31.0, Phase 2 in 0.32.0, Phase 3 in 0.33.0,
Phase 5 in 0.34.0, Phase 6 in 0.35.0.
Phase 3 variation: one selected-profile detail panel (list + actions +
audio priority + ignore-missing + save-current) instead of inline editors on
every row - one editor state is enough and the window is narrow.
Phase 4 is largely covered by Phase 1 (the Settings screen is the grouped
sections); an About/troubleshooting block is the only part left.

### Phase 1 - collapse the tabs (no widget changes)

- `State.section` stays a `usize` index, but the tab strip is built from three
  entries: `Displays`, `Profiles`, `Settings`.
- Move the Picture section into the Displays screen (below the monitor list).
- Move Hotkeys, Sleep, Audio and Appearance sections under Settings, stacked
  with sub-headings.
- Keep `section(...)` keys (`hotkeys`, `sleep`, `audio`, `appearance`) on the
  inner blocks so the tree keeps naming things the same way; only the tab keys
  change (`tab-main`, `tab-profiles`, `tab-settings`).
- `SCENES` becomes: `main`, `profiles`, `settings`, plus the state scenes
  (`picture` removed; `confirm`, `toast`, `dialog` kept). `--snap-all` count
  stays 20 if two sub-scene snapshots are added for Settings (hotkeys and
  appearance), otherwise drops to 16 - decide when writing it.
- Update scripted keys if any test stdin script references the old tab keys.

Verify: `cargo check`, `cargo test`, Windows target check, `--snap-all` review,
`--tree` shows the same inner keys under the new tabs.

### Phase 2 - Displays as list + detail

Monarch puts the live arrangement on the left and the monitor list on the
right. Sudare's equivalent:

- Left column: monitor list (existing `SortableList`) + Details.
- Right column: picture controls for the selected monitor (the sliders,
  select, HDR and standby rows), headed by the monitor label.
- Keep the existing `key(...)` ids (`mon-<i>`, `brightness-track`, ...).
- On narrow widths Rune's `el()` has no CSS grid; use `row()` with a fixed
  detail width (`w(320.0)`-ish, `flex_1` list) and accept that the window
  minimum width grows. If the window is resizable below that, keep the single
  column and only split when it fits - check `Cx` for available width before
  committing to this phase.

Verify: snapshots light/dark at `--scale 1`, tree keys, no a11y warnings.

### Phase 3 - Profiles does profile work

- Each profile row gains an inline audio priority editor, reusing the
  `SortableList` pattern from the Audio tab against `profile.audio` (the
  per-profile priority list), saved through the existing settings path.
- Add a delete action per profile (dialog-gated, like Monarch's
  `DeleteProfileDialog`), reusing `PendingAction`.
- Add a "save current setup" row: name field + Save, matching
  `profile save <name>`.
- Empty state when there are no profiles.

Depends on: the sortable audio list (0.29.0).
Note: profile edits already have a stdin surface; the UI must call the same
functions, not a second implementation.

### Phase 4 - Settings as one screen

- Group into labelled blocks: Shortcuts, Sleep, Audio, Appearance.
- Keep each control's key; only wrapping changes.
- Add a dirty-state only if a control stops saving immediately. Current
  controls save on change, so skip Monarch's draft machinery
  (`settingsDirtyRef`) - it exists to protect drafts from snapshot refresh.
- Add an About/troubleshooting `<details>`-equivalent block (version, repo,
  log path, `sudare doctor` hint).

### Phase 5 - lock during a pending revert

Monarch disables every mutating control while `pending_confirmation` is set
(`locked = actionBusy || hasPendingConfirmation`). Sudare arms a confirm timer
with automatic rollback; a second action during it can race the rollback.

- While `s.confirm` is armed: disable or hide apply/profile/settings controls,
  keep Keep/Revert enabled.
- Reuse the existing `PendingAction` dialog for anything that must still be
  reachable.

### Phase 6 - small wins (independent, cherry-pick)

- count badges: `"{n} saved"` on Profiles, `"{active}/{total} active"` on Displays
- real empty states with the next action spelled out
- `role=status` / `role=alert` equivalents: Rune's a11y hints on message text
- header row with app name + version (from `env!("CARGO_PKG_VERSION")`)
- keep the existing toast/dialog for feedback; do not add a second channel

## Non-goals

- React/Tauri structure, `web/` frontend, GitHub header button.
- Multi-window layout (`launcher_panel`) and the all-display overlay - still
  deferred in `ui-overhaul.md`.
- Changing which settings exist. This plan moves and groups them only.

## Verification (every phase)

```
cargo check
cargo check --target x86_64-pc-windows-msvc
cargo test
cargo build
SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all /tmp/snap-<phase>
SUDARE_FIXTURE=1 ./target/debug/sudare --tree /tmp/tree-<phase>.txt
```

Compare tree keys per phase: a moved widget keeps its key, a removed one is
listed in the commit body.
