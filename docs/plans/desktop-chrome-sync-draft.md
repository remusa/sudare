# Desktop chrome: AutoHotkey findings, icon/taskbar sync — DRAFT

Status: implemented 2026-12-23 in 0.69.0-0.69.2 (linked action = the extra
"Hide icons + auto-hide taskbar" button + `sudare desktop-chrome both`).

## What the AutoHotkey community does

There is no single canonical "hide desktop icons + autohide taskbar" AHK
library; the common one-off scripts split the two jobs:

| job | common AHK technique | notes |
| --- | --- | --- |
| hide/show desktop icons | `ControlGet, hwnd, Hwnd, , SysListView321, ahk_class Progman` then `WinHide`/`WinShow` on the list view (Win11 scripts search `WorkerW` / `SHELLDLL_DefView` too) | instant, but only changes visibility; the shell's own "Show desktop icons" checkbox is not necessarily updated, and `HideIcons` registry write is a separate step in better scripts |
| same, cleaner | `SHGetSetSettings(SHELLSTATE{fHideIcons}, SSF_HIDEICONS, TRUE)` via `DllCall("shell32\SHGetSetSettings", ...)` | the documented shell setting the "Show desktop icons" context-menu item writes; takes effect immediately and survives Explorer restarts; the bit is `0x4000` (SSF_HIDEICONS = 16384) in `SHELLSTATE._bitfield1` |
| taskbar auto-hide | `DllCall("shell32\SHAppBarMessage", "UInt", 0x000A /*ABM_SETSTATE*/, "Ptr", &APPBARDATA)` with `lParam = ABS_AUTOHIDE (1)` | same call Sudare uses; reads back with `ABM_GETSTATE (4)`. Some scripts flip the `StuckRects3\Settings` byte instead and restart `explorer.exe`, which is heavier |
| taskbar hide (not auto-hide) | `WinHide ahk_class Shell_TrayWnd` | not what we want; no hover reveal |
| desktop double-click trigger | `#If WinActive("ahk_class Progman")` + `~LButton::` click-counter, or a mouse hook (`WH_MOUSE_LL`) that checks `WindowFromPoint` class against `Progman`/`WorkerW`/`SHELLDLL_DefView`/`SysListView32` | same hit-test Sudare polls; AHK avoids `WH_MOUSE_LL` where it can |

So the AHK ecosystem's better half uses SHGetSetSettings for the icon state
(not raw registry + show/hide), and AppBar state for the taskbar (what Sudare
already does). Neither technique tracks *external* changes: an AHK script
that toggles on a hotkey is usually unaware that the user then right-clicked
the desktop and toggled icons by hand, or changed taskbar behaviour in
Windows Settings.

## Where Sudare differs today (0.68.5)

- Icons: `SysListView32` `ShowWindow` + direct `HideIcons` registry write.
  Works (hardware-verified) but bypasses the documented shell API; a shell
  refresh could overwrite or ignore the registry half.
- Taskbar auto-hide: `ABM_SETSTATE` / `ABM_GETSTATE` — already the best
  path.
- State: `desktopChrome.iconsHidden` and `desktopChrome.taskbarAutohide` in
  settings are written only when Sudare itself toggles them. External
  changes (desktop context menu "Show desktop icons", Windows Settings →
  taskbar behaviours, another tool's AppBar call) leave the Settings toggles,
  tray, doctor and CLI status stale until a Sudare action writes them.

## Proposed draft ("sync hiding desktop icons and autohide taskbar")

Treat the OS as the single source of truth; Sudare mirrors it:

1. **Icon toggle via documented API.**
   `desktop_chrome::toggle_desktop_icons`:
   - read `SHELLSTATE` with `SHGetSetSettings(None, SSF_HIDEICONS, false)`?
     (read) then `SHGetSetSettings(&state, SSF_HIDEICONS, true)` with the
     `fHideIcons` bit (0x4000) flipped; keep the existing list-view
     `ShowWindow` as a visual fallback if the shell setting does not show
     immediately (checked with `IsWindowVisible`, like now).
   - `icons_hidden()` reads `SHGetSetSettings` + `IsWindowVisible` and returns
     the effective value.
   - keep writing `HideIcons` only through the API (drop the raw registry
     write path).
2. **Live-state sync on the existing 1 s poll tick** (when desktop chrome is
   enabled, and also once at startup):
   - read `icons_hidden()` and `taskbar_autohide()` every tick;
   - update `State` live values (new `dc_icons_hidden: Option<bool>`,
     `dc_taskbar_autohide: Option<bool>`) and persist the two `desktopChrome`
     cache fields only when they change (so a Sudare restart / doctor offline
     knows the last seen state, and external toggles are recorded);
   - never write to the OS from the sync (read-only) so it cannot fight the
     user or Explorer;
   - Settings toggles (`dc-doubleclick`, `dc-autohide`), the Desktop block's
     state line, tray if surfaced, CLI `status` and `doctor` show the live
     values when available, falling back to settings when the OS query is
     unavailable (non-Windows/fixture).
3. **Combined "sync" surface** (small): `sudare desktop-chrome sync` forces an
   immediate read-back (useful for scripts) and a `sync` button in the
   Desktop block clears `dc_msg` to "in sync: icons hidden, taskbar auto-hide
   on" — shows the pair together, no new persistence.
4. **No behaviour coupling**: hiding icons and auto-hide taskbar remain
   independent toggles (the request reads as keeping them in sync with the
   OS, not as tying one control to the other). If the intent was "one switch
   flips both", that is a 1-line extra (`dc-autohide` sets both) and should be
   confirmed before coding.

## Phases

1. `desktop_chrome`: `SHGetSetSettings` read/set path + keep list-view
   fallback; unit-testable pure part stays the existing state machine (the
   shell call has no off-Windows test).
2. Poll sync on the 1 s live tick + startup read; settings cache write only
   on change.
3. UI/doctor/CLI status reads live state; `sync` CLI/button.
4. Hardware verification on apollo (interactive task): toggle via Sudare then
   toggle via desktop context menu / `Set-ItemProperty` + notify, confirm
   Sudare's toggles and status follow within a tick; taskbar auto-hide flip
   from us and read back; no write loop in the log.

## Open questions

- Should the two toggles be linked (one switch does both), or only synced to
  OS state? Draft assumes synced, not linked.
- Should `doctor`/status call `SHGetSetSettings` live even when desktop chrome
  is off? Draft: yes, read-only, no settings write.

## Implementation notes (2026-12-23, 0.69.x)

- Icons: `set_desktop_icons(hidden)` calls `SHGetSetSettings(SSF_HIDEICONS)`,
  then `ShowWindow(SysListView32)` for immediate effect, then writes
  `HideIcons` DWORD — measured on Windows 11 24H2 that `SHGetSetSettings`
  alone did not persist `HideIcons` (icons hid, registry stayed 0), so the
  explicit registry write is intentional. `icons_hidden()` reads the icon
  list visibility (falls back to the shell setting).
- Sync: the 1 s live poll reads `icons_hidden()` and `taskbar_autohide()` every
  tick (read-only), stores them as `State.dc_live_icons` /
  `dc_live_taskbar`, and when the persisted `desktopChrome` cache drifts it is
  updated and saved. UI toggles and the icons state line use the live values.
- Linked action: Settings button `dc-both` ("Hide icons + auto-hide taskbar"
  / "Show icons + restore taskbar") and CLI `sudare desktop-chrome both
  [on|off|toggle]` set both together; the individual toggles stay independent.
- Hardware-verified on apollo (0.69.2, 2026-12-23):
  - `both on` from a clean visible/0 state -> list hidden + HideIcons 1;
    `both off` -> list visible + HideIcons 0.
  - External `ShowWindow` on the icon list -> within 3 s the settings cache
    flipped to iconsHidden=false and status showed "desktop icons: shown";
    external hide flipped it back.
  - External `SHAppBarMessage(ABM_SETSTATE)` autohide off -> cache
    taskbarAutohide=false and status false within 3 s.
  - Synthetic desktop double-click still toggles HideIcons 0 -> 1 -> 0.
