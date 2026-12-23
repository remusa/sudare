# Desktop double-click hides icons; taskbar reveals on hover

Status: phases 1-5 implemented 2026-12-23 (0.68.0): display-core
`desktop_chrome` (class predicates, ClickTracker, edge math, reveal strip,
DesktopProbe/tick_double_click + Win32 HideIcons toggle, AppBar auto-hide,
desktop probe; 6 unit tests), settings block `desktopChrome`, CLI/stdin/doctor
`desktop-chrome`, poll watcher at 100 ms, Settings "Desktop" section and the
`desktop-chrome` scene (snap-all 26 PNGs).

Hardware-verified on apollo 0.68.5 (2026-12-23):
- The 0x7402 shell command to Progman did nothing on Windows 11 24H2, so the
  toggle now hides/shows `SysListView32` under `SHELLDLL_DefView` (Progman or
  WorkerW) and writes `HideIcons` (with live-list visibility as the read).
- Two synthetic double-clicks on the desktop (interactive schtasks task,
  SetCursorPos + mouse_event) flipped `HideIcons` 0 -> 1 -> 0; log shows the
  detection and toggle.
- `sudare desktop-chrome taskbar-autohide on/off` read back true/false from
  SHAppBarMessage(ABM_GETSTATE); Windows owns the reveal-on-hover.
Also fixed: `settings::save` had stopped writing `appDisplay`, so app-display
rules are now persisted.
Requested: AutoHotkey-style behaviours built into Sudare (no AHK dependency):
- Double-click on an empty spot of the desktop hides/shows the desktop icons
  (works on a single monitor and per-monitor).
- While the taskbar is hidden, hovering the bottom edge of the primary monitor
  (or the monitor's taskbar edge) reveals it, and it hides again when the
  pointer leaves it — the AutoHide taskbar behaviour, toggled from Sudare.

Reference behaviour worth matching: AutoHotkey scripts like `HideDesktopIcons`
use `ControlGet`/`ControlShow` on `SysListView32` of the `Progman`/`WorkerW`,
and `WinHide` on the `Shell_TrayWnd` class; the lighter, Windows-supported
calls below do the same without class-struction hacks when possible.

## Mechanism (new `display-core/src/desktop_chrome.rs`)

All Win32 work is behind `#[cfg(windows)]`; pure logic (edge math, state
model) lives in the same module and is unit-tested off Windows.

### 1. Desktop icons visibility

Two supported routes, in preference order:

1. **Shell `SHELLSTATE` toggle** (preferred; survives Explorer refresh):
   - Read `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced`
     value `HideIcons` (DWORD, 0/1) — the registry source of truth.
   - Write the flipped value, then broadcast `WM_SETTINGCHANGE` or call
     `SHChangeNotify(SHCNE_ASSOCCHANGED, ...)` so Explorer picks it up; in
     practice a `SendMessageTimeoutW(HWND_BROADCAST, WM_COMMAND, 0x7402, 0)`
     to Progman has also worked historically (the "Show desktop icons"
     context-menu command id).
   - Fallback if the broadcast does not refresh Explorer: post
     `WM_COMMAND / 0x7402` to `Progman` (class `Progman`) — the exact id the
     desktop context menu uses.
2. **`ShowWindow` on the icon host** (if (1) fails): find `SysListView32`
   (`SHELLDLL_DefView`) under `Progman` or a `WorkerW`, and `ShowWindow(...,
   SW_HIDE / SW_SHOW)`. Per-user only, reset by an Explorer restart.

State: `DesktopIconsSettings { enabled, chord }`, plus a persisted
`icons_hidden` boolean so a restart restores what the user last chose.
Only toggle when our own chord fires (never on plain desktop double-click
outside Sudare? see trigger below).

### 2. Trigger: double-click on the desktop

- Register a low-level mouse hook (`SetWindowsHookExW(WH_MOUSE_LL, ...)`)
  on a dedicated thread with a message loop, *or* poll `GetAsyncKeyState` +
  `WindowFromPoint` on the existing 1 s tick. The hook gives exact
  double-click timing; polling is far cheaper and adequate for a toggle that
  can be up to 500 ms late.
- Detection on a tick:
  1. `GetCursorPos`; `WindowFromPoint(pos)`.
  2. Accept when the hit window's root (`GetAncestor(GA_ROOT)`) is
     `Progman` or a `WorkerW`/`SHELLDLL_DefView` host — i.e. the desktop,
     not an app window and not the taskbar (`Shell_TrayWnd`,
     `Shell_SecondaryTrayWnd`).
  3. Double-click: `GetDoubleClickTime` window, track last click time/pos
     for the left button; toggle on the second click inside the window.
  4. Never fire when a fullscreen app/exclusive game is foreground
     (`pause_reason`-style check already exists for night light).
- Alternative: use a `WH_MOUSE_LL` hook (works with the window hidden and
  gives click count directly); polling avoids a global hook that antivirus
  and corporate policies dislike. Start with polling at 100 ms while
  enabled, using `GetAsyncKeyState(VK_LBUTTON)` edge detection.

### 3. Taskbar auto-hide with hover

- Windows already implements auto-hide itself: set it with
  `SHAppBarMessage(ABM_SETSTATE, ABMData { hWnd: FindWindow("Shell_TrayWnd",
  ""), lParam: ABS_AUTOHIDE | ABS_ALWAYSONTOP })`, persisted by Explorer in
  `HKCU\...\StuckRects3` `Settings`.
- Writing the registry (`Settings[8]` bit `0x01` auto-hide) and broadcasting
  `TaskbarCreated`/`WM_SETTINGCHANGE` is the more reliable modern method on
  Win 10/11 where `ABM_SETSTATE` is ignored by some builds; doing both and
  reading back is the plan.
- If Explorer's own auto-hide is unreliable with multi-monitor, the fallback
  is a pointer watcher (same tick): when the pointer is within the taskbar
  reveal strip at the monitor's taskbar edge, call
  `ShowWindow(taskbar_hwnd, SW_SHOWNOACTIVATE)`; otherwise hide. Windows'
  own reveal-on-hover still works with the registry setting; the fallback
  exists for `Shell_SecondaryTrayWnd` on secondary monitors.
- Toggling: a Settings toggle "Auto-hide taskbar" (persisted), one reserved
  hotkey (`Ctrl+Shift+Alt+F13` — check available `ChordKey`s; only
  `PgUp/PgDn/Home/F14/F15` exist today, so a new key is needed, see below),
  tray item, and CLI `sudare desktop-chrome icons [on|off|toggle]` /
  `sudare desktop-chrome taskbar-autohide [on|off|toggle]`.

## Settings (`src/settings.rs`, new `desktopChrome: Option<DesktopChromeSettings>`)

```
{ enabled: bool,
  doubleClickIcons: bool,     // desktop double-click toggles icons
  iconsHidden: bool,          // last state we applied (restored on launch)
  taskbarAutohide: bool }     // persisted auto-hide choice
```

`#[serde(default)]` so old files load. Off by default (a global input hook
is opt-in).

## UI (Settings screen)

Under a new "Desktop" section (after Borderless):
- toggle "Double-click desktop to hide icons"
- toggle "Auto-hide taskbar"
- status line for the last toggle ("icons hidden", "taskbar auto-hide on")
- short note: Windows has no setting-level hook for this; Sudare watches
  the pointer only while enabled.

Displays screen: nothing new (it is per-machine, not per-monitor).

Tray: nothing new beyond the two Settings toggles (avoid a third submenu).

## CLI / stdin / doctor

- `sudare desktop-chrome status|--json`
- `sudare desktop-chrome icons on|off|toggle`
- `sudare desktop-chrome taskbar-autohide on|off|toggle`
- stdin: `desktop-chrome icons toggle`, `desktop-chrome taskbar-autohide on`
- `doctor`: current icons visibility, taskbar auto-hide state, whether the
  watcher is enabled and the last action.

## Phases

1. `display-core/src/desktop_chrome.rs` pure model: settings shape, the
   "is this point on the desktop" predicate, double-click state machine
   (click timestamps within `GetDoubleClickTime`), taskbar edge math
   (which edge is the taskbar on, given a monitor rect and taskbar rect).
   Unit tests off Windows.
2. Windows calls: read/write `HideIcons` + refresh broadcast; read/write
   `StuckRects3` auto-hide + `ABM_SETSTATE`; `FindWindow("Shell_TrayWnd")`;
   reveal/hide fallback; desktop hit test.
3. `settings.rs` block, CLI, stdin, doctor.
4. Poll integration (100 ms tick while enabled; otherwise none), state map
   for the double-click tracker, pause when fullscreen app is foreground.
5. Settings UI "Desktop" block + snapshot scene `desktop-chrome`
   (dark + light).
6. Hardware check on apollo under the `schtasks /it` interactive recipe:
   double-click desktop hides icons, double-click again shows; auto-hide
   taskbar then hover bottom edge reveals it.

## Verification

```
cargo test
cargo check --target x86_64-pc-windows-msvc
SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all /tmp/snap-desktop
SUDARE_FIXTURE=1 ./target/debug/sudare --tree /tmp/tree-desktop.txt
```

## Non-goals / risks

- Per-monitor icon sets (Windows 11 only supports one desktop icon layer per
  primary monitor; the toggle applies to all).
- Rewriting the taskbar; this only flips auto-hide, Windows still owns the
  reveal animation.
- A global mouse hook is avoided unless polling proves too slow; AV tools
  dislike `WH_MOUSE_LL`.
- `ChordKey` currently has only `PgUp/PgDn/Home/F14/F15`. If a hotkey is
  wanted for desktop-chrome as well as sleep-display, extend `ChordKey` with
  one more reserved key (e.g. `F13`) and keep the default chords unique.
