# Assign applications to a display (per-app monitor pinning)

Status: phases 1-5 done 2026-12-23 (0.65.0-0.66.0): settings block,
CLI (`sudare assign ...`), doctor lines, Settings block, the `app-display`
scene and snap-all. Phase 4's poll watcher (`app_display_apply_rules`) landed
in 0.68.0 (the earlier commit message claimed it but the function was never
written; also `settings::save` had stopped writing `appDisplay`). Phase 6
hardware check on apollo done 2026-12-23 (0.68.x): `sudare assign notepad.exe 1
--placement fill` persisted to settings (`appDisplay` written) and the log
shows `app-display: moved notepad.exe ("Untitled - Notepad") to Odyssey G81SF`
within 1 s of launching Notepad. The tray app now always re-reads the three
watcher blocks on its 1 s tick (0.68.2) so a CLI edit starts the watcher
without a restart, and Fill/Maximize apply once even when the window already
opens on the target monitor (0.68.1).
Requested as feature 4: "Assign applications to a display by monitor ID, so even
switching main display keeps assigned apps on their monitors."

Reference points: Playnite's "window position" per-game (per *title*, not per
display), PowerToys `AlwaysOnTop`/`Workspaces` (no per-monitor pin in FancyZones),
DisplayFusion "Monitor Splitting / Application Compatibility" (window location
rules by process/class/title → monitor). No first-party Windows API "assign app
to monitor" exists: Windows places new top-level windows under the cursor or
where the app saved its own `WINDOWPLACEMENT`; both are desktop-global, not
monitor-id-anchored — which is why this has to be a Sudare-side watcher, and
why "by monitor ID" (stable id, not index or rect) is the right key: layout
positions and primary change per profile.

## Model

Settings (`src/settings.rs`), new block `appDisplay: Option<AppDisplaySettings>`
(`#[serde(default)]` so older files load):
```
{ enabled: bool,
  rules: [ { exe: "chrome.exe",        // matched on process image name, lowercase
             title_contains: "",       // optional finer match ("" = any title)
             monitor: "<stable_id>",   // MonitorEntry.stable_id (EDID path)
             monitor_name: "SAMSUNG 49\"", // display label for the UI when detached
             placement: "keep" | "fill" | "maximize" } ] }
```
- One rule per `(exe, title_contains)`; first match wins.
- `monitor` is `stable_id` (monitor device path / EDID). If that display is
  attached when the window is matched → move the window to it. If detached:
  `ignore = true` → leave the window where Windows put it (rule inert, noted
  in status); choosing a display that is currently detached in the picker is
  allowed (saved by id + name) so a profile's TV-only setup can pin the TV
  app while the monitor stays on the other profile — the rule fires when the
  display is attached again.
- Rule state lives *outside* profiles: assigning an app to the S90F TV should
  hold when "TV main" vs "Default" profiles swap primaries. Profile apply
  re-evaluates nothing about rules; only the monitor list changed, and the
  watcher uses `stable_id` so a re-labelled `\\.\DISPLAY1` never moves a rule.

## Win32 mechanism (new `display-core/src/window_place.rs`)

No new dependencies; the calls are already reachable through the `windows`
crate used by `gamma.rs`.

- **Watch**: a background thread polls `EnumWindows` on an interval (the same
  tick style as `gamma`/hotkeys; combine with the poll loop, don't start a
  fourth thread if the main loop can do it — a 1-2 s tick is enough). For each
  visible top-level window (filter as `borderless-windows.md`), resolve:
  - process exe: `GetWindowThreadProcessId` → `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)`
    → `QueryFullProcessImageNameW` (ACL note: need `PROCESS_QUERY_LIMITED_INFORMATION`,
    not `PROCESS_QUERY_INFORMATION`; works for same-user apps);
  - title: `GetWindowTextW` (skip empty);
  - class: `GetClassNameW`;
  - monitor: `MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)` → resolve
    to `stable_id` via the existing `DisplayConfig` identity mapping
    (`enumerate.rs` / `query_active_targets` in `windows.rs` already maps
    source GDI name ↔ monitor device path: `MonitorFromWindow` gives an
    `HMONITOR`; GDI device name comes from `GetMonitorInfoW(MONITORINFOEXW).szDevice`)
    — same identity the monitor list already uses, keep one mapping function.
- **Match**: `rule_matches(rule, exe, title)` — case-insensitive exe equality
  on `file_name`, then `title_contains` (ASCII/Unicode lowercase substring).
  Pure function, unit-tested.
- **Act**: when a window appears (or its title changes to first match) and its
  current monitor's stable id != rule monitor, and the rule monitor is attached:
  - target = that monitor's work rectangle from `GetMonitorInfoW(MONITORINFOEXW).rcWork`
    (physical pixels; `MonitorInfo.rect` is `rcMonitor`, use the work area).
  - `SetWindowPlacement` with `WPF_RESTORETOMAXIMIZED` when max, else
    `SetWindowPos` to move while preserving size (clamp to the work area so the
    titlebar stays reachable), then `ShowWindow(SW_MAXIMIZE)` for
    `maximize`.
  - **One-shot per window/origin**: remember `(hwnd, last_monitor_id)` in a
    map; re-apply only when the window moved back to the wrong monitor *after
    being moved* or when the monitor geometry changed (display-change event).
    Do NOT fight the user dragging the window to another monitor afterwards —
    after the first placement, leave it until the next app launch/title
    match-on-new-window. (Playnite does the same: acts on launch, not on drag.)
  - Skip minimized/off-screen/zero-size windows and our own process.
  - If the move fails (UAC/elevated target, `ERROR_ACCESS_DENIED`) log info to
    the file log, show nothing in the UI except a doctor line.
- **No profile coupling**: display-change does not re-run rules for existing
  windows (a `Default`→`TV main` profile apply changes primary; an open app
  stays where it is, as the request says: "even switching main display keeps
  assigned apps on their monitors" — the newly-assigned placement is by
  monitor id so the app stays on the TV even when the TV stops being primary).
  If you want it re-applied after a profile apply (apps launched before the
  switch on the wrong display), that's an opt-in checkbox later, not v1.

## UX (Settings → Per-app displays block)

Place under **Settings** (three-screen IA), below Borderless:
- **Assigned apps** list, each row: exe name + title hint, current target
  monitor name shown with a monitor index badge matching the Displays screen
  numbering (`Monitor 2 - S90F`), a "detached" chip when the rule's monitor is
  not attached, and edit/remove.
- **Assign app** row: pick a running app from `enumerate_windows()` (same
  picker as Borderless rules; "pick active window" default), pick a monitor
  from the current `monitors()` list (by name + index; disabled displays show
  as "detached — applies when connected"), placement dropdown
  (Keep position / Fill display / Maximize).
- **Global toggle** ("Keep assigned apps on their displays") with a short
  one-line explanation: *Windows has no native app→monitor assignment;
  Sudare moves the window when the app opens.*
- **Behavior**: the rule fires on window creation and on first title match;
  status line in the block shows the last action ("moved chrome.exe to
  Monitor 2") with `role=status`, cleared on next change.
- **Displays screen**: next to each monitor in the list, a small count badge
  ("2 apps") when rules point at it — visible feedback for the mapping
  without a fourth screen. Tooltip (accessible label) lists the exe names.
- **Tray**: nothing new beyond the Settings toggle (avoid a third submenu).
- **CLI/stdin**: `sudare assign <exe> <monitor-index|stable-id> [--placement keep|fill|maximize]`,
  `sudare assign list`, `sudare assign remove <exe>`; stdin
  `assign <exe> <n>`; `doctor` prints rules and their attached state.

## Edge cases / traps

- **Stable-id on Windows**: use the monitor device path from
  `MonitorInfo.stable_id`. If a rule's monitor is replugged on another port the
  EDID-derived id stays the same (same as profiles' stable ids) — existing
  identity code does this; do not match by index or GDI name.
- **Elevated targets**: `SetWindowPos` from a non-elevated process is refused
  (`ERROR_ACCESS_DENIED`); same as ihateborders. Either run Sudare elevated
  (not desired) or accept that elevated apps stay put and log it. Surface in
  `doctor` ("cannot move elevated windows").
- **UWP/Store apps**: they live in `ApplicationFrameHost.exe`; exe match must
  use the real packaged app exe (the child window's process) or refuse. v1:
  document that UWP apps match by their actual process exe from the window
  picker; no `ApplicationFrameHost` special-casing.
- **Dialogs/popups**: match only top-level windows without a visible owner
  (same `GW_OWNER` filter used for the window picker) so an open dialog does
  not trigger a move of its parent.
- **Startup apps that create windows minimized**: skip placement until a
  non-minimized window is shown, then place (track hwnd with a pending flag).
- **Desktop layout change**: if the assigned monitor is vertically/horizontally
  rearranged (profile apply), `MonitorFromWindow` resolves by the *new*
  geometry automatically — no stored rects.
- **Multiple windows of the same exe** (e.g. two Chrome windows): rule applies
  to each window on first appearance — acceptable; title hint narrows it.

## Phases

1. `display-core/src/window_place.rs`: pure `rule_matches` + settings type +
   unit tests; stub trait methods (`monitor_of_window`, `work_rect_of_monitor`,
   `move_window_to_monitor`) so non-Windows compiles.
2. Windows implementation: enumerate → match → `SetWindowPlacement` /
   `SetWindowPos`; `MonitorFromWindow` → `stable_id` mapping (share the
   existing GDI-name↔device-path mapper in `windows.rs`).
3. `settings.rs` block + CLI (`sudare assign ...`) + `doctor` lines.
4. Main poll integration (1-2 s tick or piggyback the existing poll), one-shot
   per-window state map.
5. Settings UI block + Displays badge + snapshot scene `app-display` (dark +
   light, 380 and 620 widths).
6. Hardware check on apollo under the `schtasks /it` interactive recipe: assign
   Notepad to the S90F stable id while it is the secondary, launch, confirm
   rect on the TV; switch primary (Make primary) and confirm a re-launched
   Notepad still opens on the TV.

## Verification
```
cargo test
cargo check --target x86_64-pc-windows-msvc
SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all /tmp/snap-assign
SUDARE_FIXTURE=1 ./target/debug/sudare --tree /tmp/tree-assign.txt
```

## Non-goals
- Moving every window of a running app retroactively on rule add (v1 only
  matches on appearance/launch; add "Apply now" later).
- Per-profile rule sets (rules are global by monitor stable id).
- Persisting window positions themselves (that stays the app's own job).
