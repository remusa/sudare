# Pending items after 0.76.1

Status: **draft**, 2026-12-24. Follows `niceties.md` (N1/N2 shipped in
0.76.0; N3 drawing ported, capture swap deferred) and `spaceman-ui.md`
(shipped in 0.75.0). 0.76.1 (`a2ab8ad`) added arbitrary chord keys
(`ctrl+alt+l`, F1–F24, digits, End/Insert/Delete), CLI `--help`
everywhere, and the recorder hint line.

Everything below is verification or the one deferred feature. No
display/DDC/profile/night-light logic changes are in scope.

## P0 — Physical verification backlog (apollo)

Synthetic input cannot drive RegisterHotKey chords or physical capture
on apollo (measured repeatedly), so these need a human at the keyboard.
Each row: what to do, what "pass" looks like, and what an agent can
pre-verify without the press.

| # | Check | Pass | Agent can pre-verify |
|---|-------|------|----------------------|
| 1 | Rebind any chord in Settings → Shortcuts, press it | Fires without restart (N1) | Log shows `start`, no "restart to re-register" text remains |
| 2 | Clear a chord with Backspace while recording; press the old chord | Nothing fires; explicit unbind shown | **Done pre-0.76.1**: Invoke + `keybd_event` VK_BACK stored `null` in settings.json |
| 3 | Reset a cleared row | Built-in default returns and fires | Registry round-trip test |
| 4 | `sudare shortcuts set …` in a terminal while the tray runs | Takes effect within ~1 s (poll adoption) | **Done 2026-12-30 (0.76.2)**: CLI `set nightlight.temp-up ctrl+alt+f12` → UIA summary 6→7 and Warmer value `Ctrl Alt F12` in the *running* tray within the poll window; `clear` reversed both; `reset` restored. Settings shortcuts block byte-identical to pre-test backup; no WARN in log. Re-verified identically at 0.76.3 after the Rune pin refresh (c2737220) |
| 5 | Bind `ctrl+alt+l` (new in 0.76.1) via recorder or CLI, press it | Fires; no registration WARN in log | CLI `set … ctrl+alt+l` saves/lists (verified on dev host) |
| 6 | Recorder conflict: bind Warmer to a chord another action owns | Refusal names the owning action (`… is already bound to …`) | Scene `shortcuts-conflict`; registry `set` refusal test |
| 7 | Recorder happy path: click Warmer, press one real chord | Saves, row shows new chips, chord fires | UIA Invoke enters capture (`Press shortcut`); the press itself is physical-only |
| 8 | Night-light offset hotkeys: `temp-up/down`, `bright-up/down`, `reset` | Gamma shifts transiently; schedule untouched; reset restores | `sudare night-light` status + snapshot scenes |
| 9 | Audio priority modal: drag-reorder; click an endpoint row | Order persists; output switches immediately | Scene `audio-priority`; settings round-trip |
| 10 | `--help` sanity on the Windows binary | `sudare --help`, `sudare shortcuts set -h` print and exit 0 | **Done 2026-12-30 (0.76.2)**: all 10 variants exit 0 with correct first lines on apollo; `boguscmd` exits 1 |

Gate: P1 does not start until rows 5–7 pass (the capture behaviour P1
replaces must be pinned down first).

## P1 — N3: Spaceman custom recorder (capture swap)

The drawing half is ported (`src/ui/keycaps.rs`: tray/keycap/materials,
press travel, read-only `chords()` face, `chord_legends`; construction
tested in both themes) but unwired. The kit `ShortcutRecorder` still
owns capture because it is hardware-verified and its `build()` has no
custom-visual slot — wiring means replacing capture wholesale.

Semantics to implement (from Spaceman `panes/shortcuts/recorder.rs`,
fetched to `/tmp/spm-recorder.rs`):

- Click/keypress on the tray begins listening; held modifiers sink into
  keycaps live; a second non-modifier key (or releasing modifiers with a
  key held) completes the chord.
- `⌫` clears (explicit unbind), `esc` cancels (no write), an unchanged
  chord is a no-op, a conflicting chord is refused naming its owner.
- Writes go through the existing `shortcuts::Registry::set/clear`
  (+ `reregister_hotkeys`), never a parallel store. This is the 0.73.3
  lesson: the visual must render the same state the handler mutates —
  keep recorder state in `State.chord_recorders` keyed by action id.
- A11y parity: role button, accessible name `"<label> shortcut"`,
  ValuePattern text = human chord (or `Record shortcut` / `Press
  shortcut` placeholders), so existing UIA probes keep working.

Risks specific to this swap:

- Physical-input routing: kit capture lives on the focused control via
  `on_physical_input_handler`; a hand-rolled tray must reproduce
  focus-to-record, focus-loss cancellation, and disabled behaviour.
- No synthetic end-to-end test exists — verification is P0 rows 5–7
  repeated against the new face, plus `--snap-all` scenes for
  idle/recording/refused states in both themes.
- Keep the kit recorder behind a flag (or one row) until the checklist
  passes, so a bad swap is a one-line revert, not a restore.

## P2 — Help/docs completeness (topics done; screenshots ride P1)

- `cli_help` topics now also cover `audio`, `assign`, `scale`, `rotate`
  (0.76.2). Unknown topics still fall back to the top-level text.
- README CLI examples include `audio cleanup` and `shortcuts list`.
  Regenerate the Settings-pane screenshots only if the recorder face
  changes under P1.

## P3 — Conditional polish (only if triggered)

- Profile audio editor: chosen-only rows today; adopt the audio
  `Customize…` modal pattern only if endpoint counts make the inline
  list unwieldy.
- `Details` collapsibles and group `Collapsible`s stay kit components.

## Standing notes

- **UI-probe safety on apollo**: never drive apollo's UI with
  `mouse_event` from a DPI-unaware PowerShell process — coordinates are
  virtualized and clicks land on the wrong control (a stray click
  toggled "Use defaults" off during the 0.76.1 backspace probe; caught
  via the shortcut count and restored). Use UIA `InvokePattern` /
  `ValuePattern`, back up `settings.json` before any UI probe, and
  restore it after.
- Release hygiene unchanged: bump + tag + GH Release asset + scoop
  `chore(sudare): update to X` + hash-verified deploy to apollo.

## P4 — Audio source hygiene (done, unreleased)

Landed after the 0.76.1 draft: `show_unavailable_audio` (default shown)
filters the priority modal, the profile add-list and `sudare audio` text
lines; `--json`/`doctor`/resolution keep the full enumeration. Reorder
saves merge hidden ids back into their slots (`merge_audio_order`).
"Clean up…" (Audio pane + `sudare audio cleanup [--apply]
[--include-unavailable]`) purges *saved references* only — orphans always
offered, known-but-unavailable devices (the sold Audient class) opt-in,
since a TV that's off is legitimate. OS entries are never deleted: a
forgotten device that returns reappears as available at the tail of the
order, without its old priority or profile assignments.

## Proposed order

1. P0 rows 1, 3–6, 8–10 (one sitting; ~15 min). Row 2 already done.
2. P0 row 7 + P1 capture swap (needs the same sitting's keyboard).
3. P2 README/help sync with the P1 release.
4. P3 only when triggered.
