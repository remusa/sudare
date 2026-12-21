# Display arrangement preview (like Monarch's Displays screen)

Status: investigation, 2026-12-21. Not implemented.
Reference: `Nuzair46/Monarch` v2.0.4 (`web/app/components/monitor-arrangement.tsx`,
`web/app/arrangement.ts`, `web/app/display-editor.ts`,
`src-tauri/src/backend/windows/apply.rs`).

## What Monarch does

### Data model

`Layout.outputs[]` - one entry per **path** (not per monitor), each with:

- `display_key` - stable monitor identity (DisplayConfig path + EDID), the same
  idea as Sudare's `stable_id`
- `position {x, y}` - the desktop origin in **physical pixels**
- `resolution {width, height}`, `refresh_rate_mhz`, `rotation`
- `primary` (the source whose position is (0,0)), `enabled`, `clone_group`

Because positions and resolutions are real pixels, drawing each output as a
`<rect x=position.x y=position.y width=width height=height>` shows relative
panel sizes (4K vs 1080p) and the desktop topology literally.

### UI (`monitor-arrangement.tsx`, 185 lines)

- an `<svg>` whose `viewBox` is the union of all rects plus 16% padding
  (`min x - pad, min y - pad, w + 2pad, h + 2pad`); the rect coordinates are
  untouched, only the viewBox scales - so the preview is just "the desktop,
  fitted"
- each monitor is a `<g>` with `role=button`, `tabIndex=0`, aria-label
  "Move monitor N: name"; inside it a `<rect>` (muted fill, foreground stroke,
  `vector-effect: non-scaling-stroke` so the outline stays 1.5px at any zoom)
  and a centered index `<text>` ("1", "2", ...) whose font size is
  `0.2 * min(w, h)` (scales with the rect), plus "Primary" at 82% height
- **drag**: pointerdown captures the pointer (`setPointerCapture`) and freezes
  the viewBox (`frozenBounds`) so the picture does not rescale mid-drag;
  pointermove converts client px to SVG units through
  `getScreenCTM().inverse()` and adds the delta to the monitor's start
  position; pointerup commits; Escape / pointercancel snaps back to the start
  position
- **keyboard**: arrows move the focused monitor by `step = 10` px (`Shift` =
  100 px), so the arrangement is usable without a pointer
- `disabled` turns the same component into a view-only picture

### Snapping (`arrangement.ts`, 175 lines, pure functions - no DOM)

- `snapPosition(moving, others, pos, tolerance)`: for x, snap to any other's
  `x - w`, `x + w`, `x`, `x + w - w`, and centered
  `x + (w - w)/2`; pick the nearest, only when within `tolerance`
  (`10 / svgScale` = 10 screen px). Same for y. Round to whole pixels.
- `edgesTouch(a, b)`: an edge of one equals an edge of the other AND they
  overlap on the other axis (contact, not corner-touch).
- `rectanglesOverlap(a, b)`: standard AABB.
- `connectedPosition(moving, others, pos)`: if the drop is not touching and/or
  overlaps, generate candidates along every other's four sides (clamped to
  the shared span, plus corner-aligned variants), filter out overlapping
  ones, and pick the nearest by Euclidean distance to the drop. Used on drop
  (`joinOnDrop`) so two monitors always end up edge-to-edge; also used by
  `fitDesktop`.
- `closeDisconnectedGroups(monitors)`: used when a saved profile's monitors
  are missing - groups rects by edge-contact, keeps the primary's group,
  then moves the closest other group next to it until everything is one
  connected desktop; errors when it cannot close the gaps without overlap.
- Desktop rules in `display-editor.ts`:
  - `layoutError`: each output exists in capabilities, resolution/refresh
    supported, `|position| <= 1_000_000`, no overlaps
  - `desktopGeometryError`: all active outputs overlap-free **and connected**
    through edge contact (Windows allows gaps, but they make a portalled
    mouse and lost windows, so Monarch refuses them)
  - `fitDesktop` / `rebaseLayout`: after a resolution change the layout is
    re-joined and re-based so the primary sits at (0,0)

### Draft model (`main-tab.tsx`)

- `offsets: Record<key, {x, y}>` - only the deltas since the last snapshot, so
  saving properties (mode/HDR/scale) never applies a staged arrangement
  (`arrangementDraft` merges offsets onto the live snapshot for the preview)
- "Unsaved layout" badge, `Discard changes` / `Save layout`, inline
  `role=status` / `role=alert` lines
- `OnApplyLayout` runs the same busy/lock guard as everything else; a
  display-change notification resets the draft (`signature` effect), noting
  that unsaved adjustments are still shown

### Backend (Rust)

- read: `QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS)` once per snapshot ->
  `DISPLAYCONFIG_PATH_INFO` + `DISPLAYCONFIG_MODE_INFO`; the source mode's
  `position` is the desktop origin; resolution is the source mode's
  width/height; refresh and rotation from the target mode/path
- write: `SetDisplayConfig(paths, modes, SDC_APPLY |
  SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE)` with every active
  source's `sourceMode.position` set to the desired value, after
  `validate_plan` and `validate_transition` (capability rules)
- applies through `apply_with_recovery`: the previous layout is captured and
  restored if `SetDisplayConfig` fails
- remembers geometry history in `monitor_geometry.json` (a cache keyed by
  stable identity) so a detached monitor can be placed back on reconnect

## What Sudare already has

| Piece | Where | State |
| --- | --- | --- |
| Monitor list with id / stable_id / name / primary / modes / scale / HDR | `crates/display-core/src/lib.rs` `MonitorInfo` | present |
| Monitor rect | `windows.rs::monitor_info` already calls `GetMonitorInfoW` into `MONITORINFOEXW` | **available, not exposed** (`rcMonitor` has left/top/right/bottom) |
| Active-path query + source-mode `position` read/write + `SetDisplayConfig(SDC_APPLY \| SDC_SAVE_TO_DATABASE)` | `windows.rs::make_primary` | present (swaps two origins only) |
| Fixture backend for headless snapshots | `display-core` fixture | needs rects in the fixture data |
| Rune absolute layout, drag, offset | `.absolute(x, y)`, `.on_drag(|s, drag, tx| ..)`, `.offset(x, y)` | present |
| Persisted per-profile geometry | `ProfileEntry.monitors` has mode + hdr only | not present |

Sudare does **not** need new Windows API calls for the basic version: the
rectangle comes from the `MONITORINFOEXW` it already fetches, and moving a
monitor is the same `QueryDisplayConfig`/`SetDisplayConfig` pair
`make_primary` already uses, just setting `sourceMode.position` for each
active path instead of swapping two.

## Gaps to close

1. `MonitorInfo` has no rect: add `x: i32, y: i32, width: u32, height: u32`
   (or a `Rect`), filled in `monitor_info` from `rcMonitor`. Physical pixels,
   same as Windows; scale is a separate concept already in the struct.
   `monitor_lines`/`monitors --json`/doctor print it for free.
2. `display-core` trait: `move_monitor` / `set_positions(&[(id, x, y)])`
   (apply all active positions at once - `SetDisplayConfig` takes the whole
   layout; moving one monitor into another's space must move/validate the
   rest). Needs the same fallback and error text as `make_primary`. On
   failure restore the previous positions (capture then re-apply).
3. Snap/connect/join maths: port `snapPosition`, `edgesTouch`,
   `rectanglesOverlap`, `connectedPosition` as pure functions in
   `display-core` (or a `layout` module) so they are unit-testable without
   the UI; `closeDisconnectedGroups` only if profiles carry geometry.
4. UI: an arrangement preview widget on the Displays screen (above the
   monitor list), built from the existing absolute/offset/on_drag layer:
   - bounds = union of rects + padding, mapped to a fixed-height box with a
     scale factor
   - one `rectangle` per monitor at `(x - min_x) * scale`, `(w) * scale`,
     label = monitor index (and "primary" marker), selected = highlight
   - `on_drag`: move the draft rect; `snapPosition` on every move; on
     release `connectedPosition`; Up with a cancelled flag (Esc) restores
   - arrow keys on the focused rect (±10 px, Shift ±100)
   - draft offsets in `State` like `arrangementDraft`; Unsaved badge +
     Discard/Save; while a revert is pending the existing
     `locked_by_confirm` refusal applies - positions change the desktop the
     revert expects
5. Profiles (optional, second step): store `x, y` per profile monitor so a
   profile restores the arrangement too. That changes `ProfileEntry` and
   `profile_to_entry`/`entry_to_profile`; old profiles default to their
   current positions. `closeDisconnectedGroups` matters only here.
6. Scenes/snapshots: add rects to the fixture monitors (e.g. primary
   3840x2160 at 0,0 and second 1920x1080 at 3840,0) so `--snap-all` shows
   the preview in `main-*`.

## Validation rules to keep (Monarch's)

- no overlaps between active rects, edges must touch the connected set
  (a gap is allowed by Windows but disables edge crossing; Monarch refuses)
- at least one active monitor; primary at (0,0) after rebase
- positions within ±1,000,000 (Windows desktop coordinate range)
- resolution/mode changes re-join via `fitDesktop`
- a display-change notification discards/reloads a stale draft

## Suggested order

1. `display-core`: rect on `MonitorInfo` + fixture + json/lines/doctor.
2. Pure geometry helpers + tests.
3. `set_positions` in the backend (active-paths read, set positions, apply,
   restore on failure); a `mirror`-free mini test via fixture for validation.
4. Preview widget read-only (current layout, label + primary + selected) in
   `main`; snapshot.
5. Drag + keyboard + draft + Save/Discard + locked guard.
6. Optional: geometry in profiles.

## Progress

- [x] 1. `MonitorInfo.rect: Option<Rect>` from `MONITORINFOEXW.rcMonitor`
  (`windows.rs::monitor_info`); fixture rects 3840x2160+0+0 / 1920x1080+3840+0;
  `monitors` line `rect=WxH+X+Y`, `monitors --json` `rect`, doctor, `sudare
  positions`. `f64e9c9`.
- [x] 2. `crates/display-core/src/arrangement.rs`: `snap_position`,
  `rectangles_overlap`, `edges_touch`, `desktop_connected`,
  `connected_position` + 5 tests. `009234c`.
- [x] 3. `DisplayBackend::set_positions(&[(id,x,y)])` (Windows:
  QueryDisplayConfig active paths, set each named source mode position, one
  `SetDisplayConfig(SDC_APPLY|SDC_USE_SUPPLIED_DISPLAY_CONFIG|
  SDC_SAVE_TO_DATABASE)`; refuses unknown names and conflicting positions for
  one mirrored source). App `set_positions` captures the current rects and
  rolls back on failure. stdin `positions [<id> <x> <y> ...]`, CLI `sudare
  positions [<id> <x> <y> ...]`; `parse_positions` + test (22 tests). Fixture
  `set_positions` validates ids only.
- [x] 4. Read-only preview: fixed 260x132 canvas (`preview_boxes` maps rects
  into it, aspect preserved, centred) — Rune has no width query and fractional
  positioning would distort aspect. Boxes are `El::absolute` children of the
  canvas, each a pressable button selecting the monitor (`arrange-mon-N`),
  labelled with its list index (`1*` for primary).
- [x] 5. Drag + keyboard + draft: `State.draft_pos: HashMap<id, (x, y)>`,
  `ArrangeDrag { id, start, scale }`, `arrange_msg`.
  - drag (`on_drag` on each box): Down freezes start+scale; Move snaps with
    `snap_position` (tolerance 10 canvas points); Up commits with
    `connected_position`; a cancelled Up/Esc drops that monitor's draft
    entry; a drag ending where the monitor already is leaves no draft entry.
  - keyboard (`on_key` on the box): arrows move 10 desktop px (Shift 100).
  - `effective_rect` overlays the draft on the live rects; the preview and
    the validators read it, so the picture follows the drag live.
  - `draft_error`: no overlaps, all rects connected (`desktop_connected`),
    |x|,|y| <= 1_000_000, at least one monitor.
  - `save_arrangement` applies every monitor's target origin in one
    `set_positions` call; on fixture success it updates the local rects; on
    failure the backend rolls back and the draft stays.
  - `discard_arrangement` clears; `note_display_change` also clears (a
    topology change invalidates the draft).
  - Save/Discard/`arrange-msg` (role=status, polite) row under the canvas.
  - While `confirm` is pending, drag/keyboard/Save/Discard refuse and say
    why in `arrange_msg` (the same lock as `locked_by_confirm`, reported in
    this panel's own line rather than the Mode row's `apply_msg`).
- [x] 6. Geometry in profiles: `MonitorSetting.position: Option<(i32, i32)>`
  (`MonitorEntry.position: Option<[i32; 2]>`, `#[serde(default)]` so old
  profiles read `null` = leave the monitor where it is). `capture_profile`
  records each monitor's live origin. `apply_profile` runs
  `profile_positions` after mode/HDR and before audio: one `set_positions`
  with every attached monitor's target (primary first), refused when it
  overlaps, and passed through `arrangement::close_disconnected_groups` when
  a saved monitor is missing so the desktop stays connected. The revert timer
  captures the before-profile with positions too. `profile list --json`
  shows `position`.
