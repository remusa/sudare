# Dark/light theme switching (PowerToys LightSwitch parity) + night-light sync

Status: phases 1-5 landed (0.46.0-0.50.0); phase 5 UI/tray follow-up (0.51.0): theme schedule controls in Appearance, tray Theme submenu (System/Light/Dark/Schedule + Switch now + phase readout) and Night light toggle, stdin `theme` command, `theme-schedule` snapshot scene. Still open: hardware fullscreen flip test on apollo.
Source of ideas: `microsoft/PowerToys` `src/modules/LightSwitch` (MIT).
Reference: https://github.com/microsoft/PowerToys/tree/main/src/modules/LightSwitch
Sibling plan: `docs/plans/lightbulb.md` (night light). Both share one schedule.

Requested scope:

- dark/light mode parity with PowerToys LightSwitch
- sync with the night-light (lightbulb) schedule

## What LightSwitch does (parity checklist)

- switches Windows between **light and dark** on a schedule: **sunrise/sunset**
  (location or manual date/time pairs) or a fixed schedule, with an on/off/auto
  mode
- changes both **app theme** and **system theme**:
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize` ->
  `AppsUseLightTheme` (DWORD 0/1) and `SystemUsesLightTheme` (DWORD 0/1), then
  `SendMessageTimeout(HWND_BROADCAST, WM_SETTINGCHANGE, 0, "ImmersiveColorSet")`
  so explorer/apps reload
- **tray icon/menu**: switch now, open settings, pause
- config UI: enable, schedule mode (sunrise/sunset, location or manual times),
  theme pair (light/dark), startup behaviour
- runs at logon, catches up if the scheduled event was missed (sleep/resume)

Not every LightSwitch option is meaningful for Sudare: Sudare already has
`ThemePref::System` (follow OS), so "switch the OS" and "switch ourselves" are
separate switches.

## What Sudare has today

- `ThemePref` = System / Light / Dark (`src/theme.rs`), persisted as a string
  in `settings.json` (`"theme"`); `cx.set_color_scheme()` drives the window,
  `window.set_color_scheme()` the titlebar.
- No time/schedule logic at all. No registry writes.

## Target model

Extend the theme preference with a **Schedule** option, and one shared schedule
with night light:

```
theme = System | Light | Dark | Schedule
schedule = { mode: manual | location, dayStart, nightStart | lat, lon,
             transitionMinutes, transitionOffsetMinutes }
```

- `ThemePref::Schedule` uses the same `Schedule` instance the night light
  engine computes its phase from — one place resolves sunrise/sunset and
  offsets, so the theme flips and the colour temperature start at the same
  moment (offset shifts both together).
- Day phase -> light mode; night phase -> dark mode. Transition window belongs
  to the gamma ramp; the theme switch itself is a step (at the ramp's midpoint
  by default, configurable `themeSwitchAt` = start | midpoint | end, default
  midpoint).
- Two independent apply switches:
  - **Sudare window** (`cx.set_color_scheme`; `ThemePref::Schedule` resolved as
    Light/Dark) — always available, cross-platform.
  - **Windows theme** (registry `AppsUseLightTheme` + `SystemUsesLightTheme` +
    broadcast) — Windows-only, opt-in, like LightSwitch. Off by default so
    Sudare never fights a user's own LightSwitch/Auto Dark Mode install; when on
    it writes only on phase edges (and once at startup/enable), not every tick.
- Pause when a fullscreen app is foreground shares the night-light check.
- Tray/menu: current phase (day/night), "switch now" (manual override until
  next edge), jump to Settings.
- Catch-up: startup computes the phase from the clock; a missed edge while
  asleep is applied once on resume, no replay of skipped transitions.

## LightSwitch parity matrix

| LightSwitch | Sudare plan |
| --- | --- |
| sunrise/sunset schedule, location or manual times | shared `Schedule` from `lightbulb.md` (manual HH:MM or lat/lon, offline solar) |
| on/off/auto | `enabled` + `ThemePref::Schedule`; explicit Light/Dark/System stay as manual modes |
| system theme + app theme | `set_windows_theme(light)` writing both registry DWORDs + `WM_SETTINGCHANGE("ImmersiveColorSet")` |
| tray icon/menu | tray Theme submenu gains Schedule + day/night readout + "switch now" |
| runs at logon | existing autostart (`login_on`) |
| catch-up after sleep | compute phase on startup/resume, apply once |
| transition (LightSwitch: instant) | instant for the theme; gamma transition stays in night light |
| startup/desktop theme | registry writes are idempotent; only write when the value differs |

## Sync with night light

- One `Schedule` value, one scheduler tick (1 s) producing `Phase { day |
  transition(p) | night, temperatureK, brightness }` (`src/nightlight.rs`
  `phase()`); both consumers read the same result:
  - night light -> gamma ramp target (with smoothing/polling/pause)
  - theme -> Light on day, Dark on night; flip at `themeSwitchAt`
- `themeSwitchAt` default = midpoint of the temperature ramp so the UI flips
  while the screen warms/cools rather than at the plateau edge. Changing offset
  moves both together (single offset in `Schedule`, not two).
- Fullscreen pause: pauses gamma; theme switch is held if the flip lands while
  paused (apply once the fullscreen app exits) so a game does not get a theme
  repaint mid-session.
- Whitelist: pauses both (they are "same schedule"); Linux/macOS: only the
  Sudare window theme switch (no registry), the schedule maths still works.

## CLI / agent surface

- `sudare theme --json` — pref, resolved mode, schedule phase, next edge time,
  Windows theme values (read-only in `doctor` too).
- stdin: `theme schedule on|off`, `theme now light|dark` (manual override until
  next edge), existing `theme system|light|dark`.
- `doctor`: theme line gains `schedule=... phase=... windowsTheme=...`.

## Phases

1. Extract the `Schedule`/`phase()` engine from `lightbulb.md` step 3 into a
   shared module; `ThemePref::Schedule` resolving day->light, night->dark in
   `src/theme.rs` (window only, no registry). Settings round-trip keeps legacy
   `"theme"` strings ("system"/"light"/"dark"); unknown -> System, plus
   `"schedule"` new.
2. Theme flip timer on the shared tick, with `themeSwitchAt` (start/midpoint/
   end) and startup/resume catch-up.
3. Windows registry writer `SetWindowsTheme` (`display-core` or `src/platform`):
   read current DWORDs, write only on change, broadcast `WM_SETTINGCHANGE`;
   opt-in switch in Settings; restore previous values when turned off.
4. Fullscreen pause/whitelist interplay (hold flip while paused).
5. Tray submenu + Settings section (reuse the schedule controls; theme section
   gains the two apply switches) + snapshot scenes; `--json`/doctor/stdin.

## Verification

`cargo test` on phase/flip-time maths (pure), `--snap-all`, `--tree`; on apollo
in the interactive session: turn the schedule on with manual times 1 minute
apart, watch the window flip; with the registry switch on verify
`reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`
flips `AppsUseLightTheme`/`SystemUsesLightTheme` and the desktop follows; turn
off and confirm the previous values are restored.
