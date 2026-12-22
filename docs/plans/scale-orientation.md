# Scale + rotation control (WinDisplay parity)

Status: implemented 2026-12-22 (0.57.0) — phases 1-3 landed.
Reference: `remusa/windisplay` fork in `~/Documents/Repositories/windisplay`
(`src-tauri/src/winDisplays.rs`: `get_scales_for_device`,
`set_monitor_scale_windows`, `set_monitor_orientation_windows`), and
`src-tauri/src/displays.rs` `orientation: 0/90/180/270`.

Requested as feature 1: "Control scale and orientation like WinDisplay does".

## What WinDisplay does

**Scale (live, no sign-out).** Three steps:

1. `DisplayConfigGetDeviceInfo` with the undocumented packet
   `DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE = -3`, struct
   `{ header, min_scale_rel: i32, cur_scale_rel: i32, max_scale_rel: i32 }`,
   addressed to the DisplayConfig **source** `(adapterId, id)` resolved from
   the GDI name. Field semantics: steps below/from/above the *recommended*
   scale, so `recommended_idx = -min_scale_rel`;
   the supported index range on the ladder
   `SCALE_STEPS = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500]`
   is `[recommended + min_rel, recommended + max_rel]` clamped.
2. `DisplayConfigSetDeviceInfo` with
   `DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE = -4`, struct
   `{ header, scale_rel: i32 }` where `scale_rel = target_idx - recommended_idx`.
   Takes effect live; returns rc != 0 on unsupported.
3. Persist: registry
   `HKCU\Control Panel\Desktop\PerMonitorSettings\<monitor device-path key>\DpiValue`
   = `scale_rel as u32` (a *step offset*, 0 = recommended, negative = down).
   The old WinDisplay formula (`percent * 96 / 100`) was wrong and clamped;
   the fork fixed it. Note the monitor device key here is the *registry name*
   (e.g. `SAM7753HNBY400244_12_07E9_0F_3BFDE23BBEA36934799201BBB3FA9633`),
   derivable from the EDID container-id / device path, not the
   `DISPLAY#...` path.

**Rotation.** `ChangeDisplaySettingsExW` on the GDI device with only
`dmDisplayOrientation` (0 / 90 / 180 / 270) plus `DM_DISPLAYORIENTATION` in
`dmFields`, reading current DEVMODE first (same field-mask discipline as
`apply_mode`). Applied at the mode-switch level, applied live.

## What Sudare already has

| Piece | Where | State |
| --- | --- | --- |
| Scale *step* read/write relative to recommended (`scale_setting`, `set_scale_step`, `restore_scale_step`) | `crates/display-core/src/lib.rs` trait + `windows.rs` | present (draft: WinDisplay style) |
| `SCALE_STEPS` ladder + `scale_index`, `scale_percent` in `MonitorInfo` | `display-core` | present |
| `sudare scale [pct|--step n|restore]` CLI | `src/main.rs` `apply_scale` | present, **primary monitor only** |
| `apply_mode` (resolution + refresh only, preserves other DEVMODE fields) | `windows.rs` | present |
| `MonitorInfo` scale read | `windows.rs::monitor_info` (GetDpiForMonitor) | present |
| Orientation read/write | none | absent |

So **the scale gap is UI + per-monitor target** (CLI only touches primary,
no live `SET_DPI_SCALE` call, only the registry/step path which needs sign-in);
**rotation is fully absent**.

## Scope (phases)

### Phase 1 - backend: live scale + orientation

`crates/display-core/src/lib.rs`:
- `pub enum Rotation { Landscape, Portrait, LandscapeFlipped, PortraitFlipped }`
  with `degrees() -> u32` (0/90/180/270) and `label()`.
- `MonitorInfo.rotation: Option<Rotation>` (None on stub/fixture).
- Trait additions (default `Err("not supported")` as today):
  - `fn set_scale_live(&self, monitor_id: &str, percent: u32) -> Result<(), String>`
  - `fn set_rotation(&self, monitor_id: &str, rotation: Rotation) -> Result<(), String>`
  - `fn scale_choices(&self, monitor_id: &str) -> Result<Vec<u32>, String>`
    (ladder clipped by GET_DPI_SCALE; returns full ladder when unsupported).
- `windows.rs`:
  - `dpi_scale_info(monitor_id)` -> `(adapterId, sourceId, min_rel, cur_rel, max_rel)`
    using `DisplayConfigGetDeviceInfo(GET_DPI_SCALE = -3)`.
  - `set_scale_live`: resolve source via `query_active_targets` (already maps
    GDI name -> source/target), compute `rel = idx - rec`, call
    `DisplayConfigSetDeviceInfo(SET_DPI_SCALE = -4)`, then write the registry
    `DpiValue` step (reuse existing `write_scale_step` path from
    `set_scale_step`).
  - `set_rotation`: read DEVMODE, set `dmDisplayOrientation` + field bit, call
    `ChangeDisplaySettingsExW(CDS_UPDATEREGISTRY)`; on failure restore the
    previous DEVMODE value (no partial rotation). The source-mode `width/height`
    swap is handled by Windows from the rotation field, not by us.
  - Fixture backend implements both (rotation stored in a `Mutex`, scale returns
    "ok" and updates `scale_percent`).
- Unit tests (fixture): rotation roundtrip, scale choices clipped to ladder,
  `scale_rel` computation (`recommended_idx`, bounds, refuse off-ladder).
  Because GET/SET_DPI_SCALE are undocumented, **keep parsing pure**: a
  `DpiScaleReply` struct parsed by a pure `fn` tested on canned raw numbers,
  and the syscall wrapped so failure falls back to the current registry step
  path with a clear error.

### Phase 2 - CLI + settings surface

- `sudare scale <pct> --monitor <id|index>` (default still primary),
  `sudare scale --monitor N choices` (read-only list),
  `sudare rotate <id|N> 0|90|180|270`.
- `sudare monitors --json` gains `"rotation": "landscape"|"portrait"|...`
  and `"scaleChoices": [...]`.
- `sudare doctor` lines: per monitor live scale, stored step, supported
  range, current rotation.
- Snapshot scene `monitor-settings-scale` (dark + light, 380 and 620 widths).

### Phase 3 - per-monitor Settings dialog UI

Reuse the existing `monitor-settings-dialog` (from 0.41.0) rather than adding a
new screen:
- Add a **Scale** row: a `Select` styled like the mode select, options from
  `scale_choices`, current value marked "(recommended)"; Apply calls
  `set_scale_live`; a small `restore recommended` text button next to it.
  On stub/fixture where live scale is unsupported, render a read-only label
  with the current % (matches today's CLI limitation) — never a dead control.
- Add an **Orientation** row: segmented control (Landscape / Portrait /
  Landscape flipped / Portrait flipped) with the current value active;
  Apply calls `set_rotation`; the arrangement preview reflects the rotated
  width/height after the refresh (see `docs/plans/display-arrangement.md`).
- Keep the dialog's existing `role=status` `dlg-msg` for "scale set to 150%"
  and errors; while a scale/rotation apply is in flight, disable the apply row
  (same `pending_action` lock pattern as HDR/mode).

**UX notes**
- Scale is a *live* change that resizes the desktop and can shift Sudare's
  window off-screen. After applying, re-clamp the window into the new
  virtual desktop before the next paint (there is already window geometry
  clamping on monitor changes in `refresh_monitors`), and show the
  confirmation in `dlg-msg` — no separate modal.
- Orientation list is fixed 4 entries (no free text); disable options the
  driver rejects via `ChangeDisplaySettingsExW` only on error (Windows has no
  cheap query, unlike scale).
- Label wording follows the README's sentence-case style ("Scale",
  "Orientation", not "DPI Scaling").
- Never show a percentage the ladder cannot produce: if the OS returns a
  non-ladder value (e.g. custom driver), show it read-only with a "custom"
  tag instead of guessing a step.

## Non-goals
- Changing how `apply_mode` sets resolution/refresh.
- Rotation in saved profiles (a later add if requested; the profile model
  would need a `rotation` field alongside `mode`).
- DDC/CI or brightness controls.

## Verification
```
cargo test
cargo check --target x86_64-pc-windows-msvc
SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all /tmp/snap-scale
SUDARE_FIXTURE=1 ./target/debug/sudare --tree /tmp/tree-scale.txt
```
Hardware check on apollo: session 0 witness — run `sudare scale 150` under the
`schtasks /it` recipe, then read back `sudare scale` and the registry
`DpiValue`; rotation by `sudare rotate <id> 90` and verify `GetMonitorInfo` /
window size orientation.
