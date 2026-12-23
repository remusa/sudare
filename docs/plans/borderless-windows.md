# Borderless window toggle (ihateborders parity)

Status: phases 1-3 implemented 2026-12-22 (0.58.0-0.59.0): `window_style` in
display-core, persisted settings, reserved hotkey, poll-loop rules, CLI/stdin/doctor,
Settings block and tray entries. Hardware-verified 2026-12-22 on apollo (see
Verification). 0.62.0 dropped the optional resize: borderless always fills the
monitor, so the per-rule and per-toggle fill switches are gone (old settings keys
are ignored on load).
Reference: `Z1xus/ihateborders` v2.0.1 (`src/system.rs`, `src/state.rs`,
`src/config.rs`), read via GitHub API; README: active window toggle, global
shortcut, "Always borderless" rules matched by exe name / full path / title,
start-with-Windows tray.

Requested as feature 2/3: "Borderless window like `ihateborders`, with keyboard
shortcut. Should support a list of applications set borderless automatically,
triggerable via shortcut."

## How ihateborders works

- **Enumerate**: `EnumWindows` + filter: visible, not cloaked
  (`DwmGetWindowAttribute(DWMWA_CLOAKED)`), not a tool window
  (`WS_EX_TOOLWINDOW`), title non-empty, not `Program Manager`, not itself,
  visible-owner dialogs skipped; root window (`GA_ROOT`).
- **Strip**: read `GWL_STYLE` / `GWL_EXSTYLE` and outer rect; clear
  `WS_CAPTION | WS_THICKFRAME` and `WS_EX_DLGMODALFRAME | WS_EX_CLIENTEDGE |
  WS_EX_STATICEDGE | WS_EX_WINDOWEDGE`; `SetWindowPos(...SWP_FRAMECHANGED |
  SWP_NOZORDER | SWP_NOACTIVATE)` to the target rect (full display
  `MONITORINFOEXW.rcMonitor` when "resize to fill" or centered at the
  window's own client size otherwise). If the app "limits its window size"
  (placed size != target) a note is shown — still considered borderless.
- **Restore**: put the saved style + rect back via `SetWindowPos`.
- **Before map**: per `HWND` saved `(style, exstyle, rect)` so restore is exact;
  on app re-framing (games put the frame back) a polled refresh re-strips it;
  idempotent "already borderless without rule" is left alone unless toggled.
- **Rules**: list of `{path, title, match: Title|Path|Name, resize, display}`.
  `Name` = exe filename match (default), `Path` = full path, `Title` = exact
  path + title. Auto-apply on window appearance when a rule matches.
- **Global shortcut**: one `RegisterHotKey` for the active window; CLI
  `toggle`, `borderless <exe>`, `restore <exe>`. Threading: `SetWinEventHook`
  (`EVENT_OBJECT_DESTROY/HIDE/NAMECHANGE`) + polling wake.

## What Sudare already has

| Piece | Where | State |
| --- | --- | --- |
| `RegisterHotKey` chord listener (named bindings, recorder UI, settings `hotkeys` map) | `display-core::spawn_hotkey_listener`, `default_hotkeys` | present — chords are `ctrl+shift+alt+key` |
| Settings persistence (`settings.json` camelCase) | `src/settings.rs` | present |
| Tray menu model (`TrayItem`) | `src/main.rs` | present |
| `--json` / `doctor` / stdin command surface | `src/main.rs` | present |
| Any window-style management | none | absent |
| Any `EnumWindows` / WinEvent hooks | none | absent |

## Scope (phases)

### Phase 1 - Win32 window module (backend)

New `crates/display-core/src/window_style.rs` (or a sibling crate; put it beside
`gamma.rs` in display-core since it is already the Win32 shim):

Pure model (testable with no HWND):
- `pub enum MatchKind { Name, Path, Title }`
- `pub struct BorderRule { pub path: String, pub title: String, pub kind: MatchKind, pub resize: bool, pub display: Option<String> }`
- `pub fn rule_matches(rule: &BorderRule, window: &WindowRef) -> bool` (compare
  by kind; `Name` compares `file_name` case-insensitively, `Path` the whole
  path, `Title` path+title).
- `pub fn active_rule_index(rules, window) -> Option<usize>` (first match).

Platform sources (Windows only, `#[cfg(windows)]`):
- `WindowRef { hwnd: isize, title: String, path: PathBuf, display: String, borderless: bool }`
  and `enumerate_windows()` reusing the ihateborders filter.
- `active_window()` -> `GetForegroundWindow()` + resolve to `WindowRef`.
- `strip(hwnd, display_rect: Rect, resize: bool) -> Result<Before, String>` and
  `restore(hwnd, before: Option<Before>) -> Result<(), String>` — exact
  `GWL_STYLE`/`GWL_EXSTYLE` save/restore like ihateborders, `SWP_FRAMECHANGED`,
  `SWP_NOZORDER | SWP_NOACTIVATE`. Never touch our own HWND.
- `record_style(hwnd)` for windows already borderless (toggle off → restore).
- Note `SetWindowLongPtrW` across process boundaries: works for same-UID
  windows; refuse with the ihateborders message ("try as administrator") on
  `ERROR_ACCESS_DENIED`, and never panic.
- A small `Styles` map (`HashMap<isize, Before>`) owned by the caller; drop
  entries when the window is gone (re-enumerate on refresh).

Non-Windows: compiled out to no-ops returning `Err("windows only")` so the
workspace still checks on macOS.

### Phase 2 - wiring: hotkey, auto-apply, settings, CLI

- **Settings** (`src/settings.rs`): add
  `borderless: Option<BorderlessSettings>`:
  `{ enabled: bool, shortcut: Option<String>, rules: Vec<BorderRule>,
     fill_display: bool }` (camelCase JSON, `#[serde(default)]` so old files
  load). The global shortcut uses the *existing* hotkey mechanism — add a
  reserved binding name `"borderless"` in `default_hotkeys` (e.g.
  `ctrl+shift+alt+B`) and route its `on_hotkey` to `toggle_active_borderless`
  instead of a profile. Do **not** invent a second hotkey listener; this keeps
  the existing recorder UI and `hotkeys` map as the single source of truth for
  chords.
- **Hotkey handler**: if the active window has a rule, toggle is a no-op
  (already borderless); otherwise strip if not borderless, restore if
  borderless (exact `Before` saved on strip). Active-window lookup runs on the
  hotkey thread; state mutations go through a channel to the main poll loop
  (Sudare's pattern: the poll loop drains a queue; never mutate from the
  listener thread).
- **Auto-apply**: on each poll tick (the same tick that already refreshes
  monitors) enumerate windows; for any window whose `rule_matches` and
  `!borderless`, strip once and remember the rule so "apps that re-frame
  themselves" get re-stripped on the next tick, with a per-window retry cap
  (ihateborders uses a note set). No WinEvent hook in v1 — polling already
  exists in the Sudare poll loop; add `SetWinEventHook` only if the poll
  latency (currently the schedule tick can be long) is visibly too slow.
- **CLI**: `sudare borderless [toggle | <exe-or-path> | status | --json]`,
  `sudo`-less; mirror the existing `theme`/`scale` subcommand style
  (`apply_borderless` + `borderless_json()` for doctor).
- **Stdin**: `borderless toggle`, `borderless list`, `borderless on <exe>`,
  `borderless off <exe>`.
- **Doctor**: one line per rule and per currently borderless window.

### Phase 3 - UI (Settings block + tray)

Per the three-screen IA (`docs/plans/three-screen-ia.md`), this is a
**Settings** block, not a new tab:

- **Settings → Borderless** section with:
  - an Enable toggle (off = rules not auto-applied, hotkey still works? no —
    keep a single switch: off disables both, with clear copy);
  - the global shortcut recorder (reuse `rune_kit::ShortcutRecorder` already
    used by the Hotkeys section, bound to the `"borderless"` binding name);
  - a rule list (same `SortableList`/row pattern as the audio priority list):
    each row = app name (from path), match kind chip (`name`/`path`/`title`),
    a "fill display" toggle, a remove button; an **Add rule** flow that lists
    from `enumerate_windows()` (app icon via `SHGetFileInfoW`, title + exe),
    picking the active window by default — same "pick a window" affordance as
    ihateborders;
  - per-row error/status inline line (`role=status`), using the dialog's
    `dlg-msg` style; failed strip (access denied) surfaces there, not a toast
    storm.
- **Tray**: a single `Borderless active window` item plus a `Borderless` check
  for the enabled switch (the tray already has a `Night light` check pattern,
  use it), so the user can act without opening the window.
- **Wording**: "Borderless" not "Fullscreen" — the window keeps its size unless
  "fill display" is on; the fill option shows which monitor it fills (by name,
  default the window's current monitor), matching the Monarch arrangement
  language.

**UX cautions**
- Never auto-strip Sudare's own window or any window whose title is empty
  (hidden/owned/tool windows) — flipped from ihateborders's filter.
- Restore on quit? No: an un-styled window loses its titlebar frame; if Sudare
  exits while a game is borderless, keep `Before` in memory only (process
  exit clears it) and the next `restore`/toggle can re-frame
  (`style | FRAME` fallback like ihateborders). State clearly in the UI copy
  that borderless stays until toggled back or the app restarts.
- Multi-monitor: "fill display" must target the monitor's rect in physical
  pixels (`MonitorInfo.rect`, already present after
  `docs/plans/display-arrangement.md` Phase 1) — not a hardcoded screen size.

## Non-goals
- Style injection into UWP/Store apps (ihateborders also cannot).
- True exclusive fullscreen / DWM bypass.
- A separate hotkey listener; reuse the existing chord registry.

## Verification
```
cargo test                       # pure rule-matching + style save/restore logic via fixtures
cargo check --target x86_64-pc-windows-msvc
SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all /tmp/snap-borderless
SUDARE_FIXTURE=1 ./target/debug/sudare --tree /tmp/tree-borderless.txt
```
Hardware: apollo interactive session (`schtasks /it` recipe), run a windowed
app, `sudare borderless toggle`, confirm `GWL_STYLE` bits and outer rect via a
PowerShell `GetWindowLong`/`GetWindowRect` probe; toggle back and confirm
restore.

Measured on apollo 2026-12-22 (0.59.0, Notepad, one interactive task running
`sudare borderless on notepad.exe` then `off`, probing `GWL_STYLE`/
`GWL_EXSTYLE`/`GetWindowRect` between steps):

```
before:   style=0x14cf0000 ex=0x00000110 rect=(491,283,1311,719)
stripped: style=0x140b0000 ex=0x00000010 rect=(491,283,1311,719)
restored: style=0x14cf0000 ex=0x00000110 rect=(491,283,1311,719)
```

Caption + thick frame and the dialog/window edge ex-styles were cleared, the
rect was untouched with `fillDisplay` off, and the frame came back bit-exact
(the second process has no saved `Before`, so this also covers the `reframe`
fallback). The poll-loop rule path shares `strip`/matching but its glue has not
been exercised on hardware yet, and the hotkey registration needs the feature
enabled at startup.

Measured 2026-12-22 on apollo with 0.61.0 (Playnite, rule `name
Playnite.DesktopApp.exe`, `resize` on): Playnite's window is borderless by
style already (custom chrome, no `WS_CAPTION`/`WS_THICKFRAME`), so the first
rule pass only stripped nothing - the fill was the missing half. After
`window_style::fill` was added to the rule path, restoring the window from the
taskbar left it at `style=0x160b0000 rect=(0,0,2560,1440)` (the monitor rect)
and it stayed there three seconds later. Two other fixes came out of the same
session: rules gave up after 3 attempts, so apps that re-add their frame
(Steam, Playnite) were left framed (retries now continue every tenth tick),
and `poll` never ran after a windowless launch until some event happened, so
the rules never applied at all (one 1 s wake is now requested at startup).

Removing a rule now undoes it too (0.61.2): rule-stripped HWNDs are tracked
separately from toggle-stripped ones, and a window that stops matching gets its
saved style and rect back. Measured on apollo with a temporary `notepad.exe`
rule: the log shows `borderless rule: "Untitled - Notepad"` at 01:06:35 and
`borderless rule gone: restored 0xf06b6` six seconds after the settings file
was restored.
