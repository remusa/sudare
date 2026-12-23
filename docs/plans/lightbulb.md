# Night light (LightBulb-style gamma temperature/brightness)

Status: phases 1-6 landed 2026-12-22 (0.45.0); follow-ups landed 2026-12-23 (0.71.0-0.72.0): whitelist add/remove, HH:MM + lat/lon text inputs with Apply, hotkey actions with Settings recorders and CLI (`sudare night-light hotkey <action> <chord|clear>`). Temperature/brightness hotkeys are transient LightBulb-style offsets with a Reset action, not edits to the day/night configuration.
Original draft: 2026-12-21
Source of ideas: `Tyrrrz/LightBulb` (MIT, C#/WPF, Windows). Read-only reference —
feature list from its README plus the user's list below.
Scope: Windows-first. No DDC/CI involved: this is a GPU gamma ramp filter, not
the Picture sliders. Presentation + a new background engine only; the existing
DDC/CI controls, profiles and arrangement stay as they are.

Requested feature set:

- day-time and night-time colour temperature and brightness
- transition duration and transition offset
- manual sunrise/sunset times, or location-based
- pause when a fullscreen app is in the foreground
- gamma smoothing
- gamma polling
- application whitelist (colour-sensitive apps)
- reference: https://github.com/Tyrrrz/LightBulb

## Model

One `NightLightSettings` block in `settings.json` (`serde(rename_all =
"camelCase", default)`, `nightLight: null` = feature off, old settings files
unaffected):

| field | meaning |
| --- | --- |
| `enabled` | master switch (fast toggle from tray/hotkey) |
| `dayTemperatureK` | colour temperature during the day, e.g. 6600 K (neutral) |
| `dayBrightness` | gamma brightness multiplier during the day, 100% |
| `nightTemperatureK` | at night, e.g. 3600 K |
| `nightBrightness` | at night, e.g. 80% |
| `transitionMinutes` | length of each day<->night ramp (0 = instant step) |
| `transitionOffsetMinutes` | shift both solar events by this many minutes |
| `schedule` | `manual { dayTime, nightTime }` (HH:MM local) or `location { lat, lon }` |
| `gammaSmoothing` | interpolate intermediate ramps inside a tick instead of stepping |
| `gammaPollMs` | polling interval; 0 disables (reapply when ramps were overwritten) |
| `fullscreenPause` | suppress the filter while a fullscreen app is foreground |
| `whitelist` | list of process names (`xyz.exe`) that suspend the filter while foreground |
| `hotkeys` | optional global hotkeys (toggle, brightness/temperature up/down) |

Derived values (`src/nightlight.rs`, pure functions, unit-testable):

- `solar_times(date, lat, lon) -> (sunrise, sunset)` — NOAA/SunCalc-style
  approximation, no network, no timezone database beyond the local offset.
  Unavailable at polar latitudes -> fall back to manual times and say so in the
  UI rather than guessing.
- `phase(now, schedule, transitionMinutes, offsetMinutes) -> { temperatureK, brightness }`
  — day plateau between sunrise+transition and sunset-offset; linear (in K and
  %) ramps across `transitionMinutes` centred on the event + offset; night
  plateau otherwise. `transitionMinutes = 0` = step at the event.
- `gamma_ramp(temperatureK, brightness) -> [u16; 3 * 256]` — blackbody RGB
  scale (Tanner Helland / LightBulb's approximation) times the brightness
  multiplier, applied to a linear 0..65535 ramp. Exposed as a pure function so
  the RGB maths has a test, independent of the Win32 call.

## Gamma engine (Windows)

Per-monitor via `EnumDisplayMonitors` + `CreateDCW` on each monitor's GDI device
name -> `GetDeviceGammaRamp` / `SetDeviceGammaRamp` (`Win32_Graphics_Gdi`,
already loaded for the HWND-less app). Each monitor keeps its own original ramp
captured before the first write; on disable/exit restore it.

- **Smoothing**: a single 1 s tick computes the target ramp for `now`; with
  `gammaSmoothing` the ramp is applied as a 3-5 step interpolation between the
  last applied ramp and the target across the tick's sub-intervals (LightBulb
  applies a "gamma transition" over a short window), so a ramp step is not a
  visible flash. Without smoothing: one `SetDeviceGammaRamp` per tick.
- **Polling**: every `gammaPollMs` (default 2000 ms) read back each monitor's
  ramp with `GetDeviceGammaRamp`; if it differs from the last value we wrote
  (another app, a game reset, a driver reset after resume), re-apply the target
  ramp — rate-limited so a hostile app cannot make the loop spin.
- **Re-assert hooks**: `WM_DISPLAYCHANGE`, resume/unlock, and the tray's
  existing display-change path re-capture originals for new monitors and
  re-apply immediately. Displays with no gamma support are skipped and reported
  once (`doctor`, log).
- **HDR caveat**: on an HDR-enabled output gamma ramps are ignored or wrong
  (Windows applies SDR gamma per-output). Skip HDR outputs with a log line
  instead of writing a ramp the compositor will undo.

## Fullscreen pause + whitelist

One foreground check every tick: `GetForegroundWindow` ->
`GetWindowThreadProcessId` -> `QueryFullProcessImageNameW` for the exe name,
plus `SHQueryUserNotificationState` (`QUNS_RUNNING_D3D_FULL_SCREEN`,
`QUNS_BUSY`) and the window's client rect covering its monitor rect. During a
pause the original (unfiltered) ramp is restored smoothly (or held); on exit
the target ramp comes back over a short transition. Whitelist: same check by exe
name (case-insensitive) — e.g. games and colour-critical editors. Pause state is
surfaced in the tray tooltip and `sudare night-light --json`.

## UI (Settings screen)

New "Night light" section in the Settings tab, same `field()` / `toggle()` /
`slider()` helpers as the DDC Picture section:

- enable switch + day/night temperature sliders (2000-6600 K) + day/night
  brightness sliders (20-100%)
- schedule `SegmentedControl`: Manual / Location; two time fields or lat/lon
  inputs (+ "use current location" left to a manual paste — no geolocation
  service; no network)
- transition duration slider (0-120 min) + offset field (-60..+60 min)
- gamma smoothing + fullscreen pause switches, poll interval field
- whitelist editor (add/remove exe names)
- live readout: computed phase ("day", "ramp 42%", "night") and current target K
  / brightness; a preview slider to override without waiting for the clock

All keys prefixed `nightlight-`, status texts `role("status")` +
`LiveRegion::Polite` like the rest.

## CLI / agent surface

- `sudare night-light --json` — enabled, schedule mode, resolved solar times,
  current phase, target temperature/brightness, pause reason, ramp support per
  monitor (headless, read-only).
- stdin on the running tray: `night-light on|off|status|preview <K> <pct>`
  (preview is temporary, not persisted).
- `doctor` gains a night-light line per monitor (gamma supported, HDR skip).

## Files

- `src/nightlight.rs` — settings struct, solar/phase/gamma pure maths + tests.
- `crates/display-core/src/gamma.rs` — Win32 gamma read/write per monitor
  (behind the existing `cfg(windows)` boundary; stub elsewhere).
- `src/main.rs` — Settings section, tick from `poll` (or a worker thread) using
  the existing `wake_after` pattern; pause/whitelist detection.
- `src/settings.rs` — `night_light: Option<NightLightSettings>`.
- `docs/plans/lightswitch.md` — shares the schedule engine (phase 3 below).

## Phases

1. Settings model + pure schedule/gamma maths (`src/nightlight.rs`) with tests.
2. Win32 gamma read/write + per-monitor ramp capture/restore; tick + smoothing.
3. Schedule: manual times, then location (offline solar) — shared `Schedule`
   type so `lightswitch` can reuse it.
4. Transitions: offset/duration, smoothing sub-steps, gamma polling + re-assert
   on display change/resume.
5. Fullscreen pause + whitelist; tray tooltip + state in `doctor`.
6. UI Settings section + `--json` + stdin commands; hotkeys (reuse the existing
   RegisterHotKey table); snapshot scene `night-light`.

Open questions: whether to write per-monitor gamma on HDR outputs at all (plan:
skip + log), and whether the whitelist should also pause the DDC Picture
controls (plan: no, DDC stays manual).

## Verification loop

`cargo test` (schedule/gamma maths), `cargo build` + `--snap-all` (new scene,
15/16 PNGs), `--tree` keys present, then on apollo: `sudare night-light --json`
and a manual ramp check (`gamma` applied -> brightness visibly shifts, disable
restores the captured ramp). DDC/CI path untouched.
