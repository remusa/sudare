# Niceties after the Spaceman port

Status: in progress, 2026-12-24 (N1, N2 done; N3 drawing ported, capture swap needs physical verification). Follows `spaceman-ui.md` (done, shipped in 0.75.0)
and `shortcut-registry.md` phases 4-5.
Scope: no display/DDC/profile/night-light logic changes. Order is deliberate:
agent-driven items first (N1, N2), the custom recorder last (N3) because its
verification needs a physical keypress, and a physical checklist at the end.

## N1 — Live hotkey re-registration (no restart) (done)

Today every chord edit ends with "restart Sudare to re-register"
(`src/main.rs` recorder `on_change`, stdin `hotkey`/`shortcuts`, borderless
toggle). The listener (`crates/display-core/src/windows.rs::spawn_hotkeys`)
registers once at startup on its own thread and loops `GetMessageW`; there is
no control channel.

Design:

- `spawn_hotkeys` gains a command channel:
  `enum HotkeyCmd { Replace(Vec<(String, Chord)>, mpsc::Sender<HotkeyResults>), Shutdown }`.
  The thread captures its id, registers the initial set, replies, then loops.
  A `Replace` unregisters the old ids, registers the new set (ids reassigned
  from 1), and replies with per-binding results. The caller wakes the loop
  with `PostThreadMessageW(WM_NULL)` so `GetMessageW` returns.
- `display_core::spawn_hotkey_listener` returns a `HotkeyListener` handle
  (`replace(bindings) -> HotkeyResults`, blocking on the reply with the same
  semantics as startup). Non-Windows returns a handle whose `replace` yields
  the existing "not supported on this platform" errors.
- Pure planning extracted for tests: given old/new binding lists, compute the
  unregister ids and the register list (`plan_replace` in display-core, runs
  on macOS CI).
- `main.rs` keeps the handle in a `static Mutex<Option<HotkeyListener>>`
  (same pattern as `APP`/`WINDOW`), plus `reregister_hotkeys(s)`:
  `registered_hotkey_bindings(load())` → `handle.replace(...)` → refresh
  `s.hotkey_status`, surface failures in `hotkey_msg`/log exactly like startup.
- Call sites: recorder `on_change` (save and clear), row `Reset`, the
  `Use defaults` toggle, the borderless enable toggle, and the stdin
  `shortcuts …` / `hotkey …` commands. Messages drop "restart …": success is
  `"<label>: <chord> saved"`, failure names the chord that could not register.
- CLI processes (`sudare shortcuts set …`) cannot touch the tray's listener,
  so the 1 s live poll adopts on-disk registry changes: when the loaded
  `shortcuts` block differs from `State.shortcuts`, adopt it and re-register.
  That makes CLI edits live within a second, no restart either.

Tests: `plan_replace` unit tests (empty→some, some→empty, chord change,
rename, order-only). Hardware check deferred to the checklist (physical chord
press after a rebind, no restart).

## N2 — Drop the legacy hotkey mirrors (done)

Since 0.74.0 the `settings.shortcuts` block is authoritative; `save_to` also
mirrors into legacy `hotkeys` / `nightLight.hotkeys`
(`Registry::apply_to_settings`, `src/settings.rs:462`). One release (0.75.0)
has soaked with the mirror written.

- Stop writing the mirrors: remove the mirror half of `apply_to_settings`
  (keep `migrate_legacy` for files that predate the block — a settings file
  that has never run under ≥0.74 still migrates on load, then saves canonically).
- Remove `Inner.hotkeys` as a *write*; keep it as a read-only serde field so
  old files still parse (unknown fields are ignored anyway, but the explicit
  field documents the migration source). Same for `NightLightSettings.hotkeys`
  reads in `migrate_legacy`.
- CLI/stdin legacy aliases (`sudare hotkey <name> <chord>`,
  `sudare night-light hotkey …`, `sudare hotkeys`) stay this release but print
  a deprecation line pointing at `sudare shortcuts …`; they already write
  through the registry, so behaviour is unchanged.
- Tests: round-trip test updated (`removing_and_reassigning_…` currently
  asserts mirrors); assert the saved JSON has no legacy keys and reloads
  identically. Migration test (legacy-only file → registry) stays.

## N3 — Spaceman custom recorder face (last; drawing ported)

Spaceman records with a custom capture (`panes/shortcuts/recorder.rs` +
`controls/keycaps.rs`): the tray is the button, held modifiers sink into
keycaps, a red pulsing dot listens, `⌫`/`esc` keycap legends end it, refusals
name the action. Sudare keeps the kit `ShortcutRecorder` today because its
capture is hardware-verified and the kit already draws `Keybind` chips.

- Port `keycaps.rs` drawing (tray/keycap/materials) into `src/ui/keycaps.rs`
  behind the same `KEYS` tokens; fetch Spaceman's `recorder.rs` for the
  capture semantics (begin/held/refused/saved/cancel, backspace clears,
  escape cancels, unchanged chord is a no-op). **Drawing ported** (tray,
  keycap with press travel, `chords()` read-only face, `chord_legends`;
  build/construction tests in both themes) but not yet wired into a pane —
  the kit recorder still owns capture, and its `build` has no custom-visual
  slot, so wiring means replacing capture, which is the part that needs a
  physical keypress on apollo to verify.
- Replace the kit recorder in the shortcut rows only; registry writes go
  through the same `shortcuts::Registry::set/clear` + conflict refusal as now.
- This is the one nicety that is **not** agent-verifiable end to end:
  synthetic input cannot drive physical capture on apollo (measured 0.73.x),
  so it ships only after the physical checklist passes.

## N4 — Small polish left from Phase 3

- Profile audio editor: keep chosen-only rows (already), consider the same
  `Customize…` modal pattern if endpoint counts grow.
- `Details` collapsible and group `Collapsible`s are fine as kit components.

## Physical checklist (apollo, after each release)

1. Rebind one chord in Settings → Shortcuts, press it physically — fires
   without restart (N1).
2. Clear a chord (backspace), press it — nothing; Reset — default returns.
3. `sudare shortcuts set …` from a terminal while the tray runs — takes
   effect within ~1 s (poll adoption).
4. Recorder: click Warmer, press a chord — saves; press a conflicting chord —
   refusal names the action.
5. Night-light offset hotkeys (`temp-up/down`, `bright-up/down`, `reset`).
6. Audio priority modal: drag-reorder, press-to-switch.

## Order of work

N1 → tests → N2 → tests → release → N3 (needs the checklist) → N4 if wanted.

Landed: N1 in `09e979f`, N2 after it. `apply_to_settings` writes only the
canonical block; `save_to` writes `hotkeys: None` and clears
`nightLight.hotkeys`; `migrate_legacy` reads remain for pre-0.74 files.
Legacy aliases (`hotkey`, `hotkeys`, `night-light hotkey`) print a
deprecation line and still work through the registry. Note the version
comment in `save_to` says "0.76" for the next release.
