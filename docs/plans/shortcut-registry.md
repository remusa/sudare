# Shortcut registry consolidation

Status: phases 1-3 implemented 2026-12-23 (`src/shortcuts.rs`); phase 4
(conflict polish, live re-registration) and phase 5 (remove the legacy maps) are
open. The appended section at the bottom records what shipped and what it
changed.

Companion fix: the night-light and profile shortcut recorders were rendering a
fresh local `ShortcutRecorderState` while their press handler mutated a different
stored state, so a click began capture invisibly. They now render the stored
state.

## Problem

Shortcuts are spread across several owners today:

| surface | storage | notes |
| --- | --- | --- |
| Reserved window/display actions | `settings.hotkeys` | `primary`, `borderless`, `sleep-display` |
| Profile hotkeys | `settings.hotkeys` | keyed by profile name, same map as reserved actions |
| Night-light actions | `nightLight.hotkeys` | `toggle`, `temp-up`, `temp-down`, `bright-up`, `bright-down`, `reset` |
| Defaults | `display_core::default_hotkeys()` | reserved actions only |
| Registration | `registered_hotkey_bindings()` | merges the two maps, namespaces night light as `night-light-*` |
| Editors | Settings > Hotkeys, Profiles detail, Night light | three separate recorder surfaces |
| CLI | `sudare hotkey`, `sudare night-light hotkey`, `sudare hotkeys` | split by storage location |

Consequences:

- No single place shows every binding.
- No conflict detection: two actions can claim the same chord and only the
  second `RegisterHotKey` failure reveals it.
- Profile identity is overloaded: a profile name is both a profile key and a
  hotkey action name.
- Night-light hotkeys disappear with the night-light block even though the
  action is app-level.
- Defaults exist in code but are not visible or resettable in one editor.

## What Spaceman does

Spaceman's `config.toml` puts every shortcut in one table:

```toml
[shortcuts]
defaults = true
modifier = "alt"
option_click_keep_visible = true

# [shortcuts.bindings]
# "alt+shift+ctrl+left" = "focus left"
```

Properties worth copying:

- **One table** for defaults, modifier and bindings.
- **One bindings map**: chord text to action name.
- **`defaults = true`**: built-in bindings apply unless overridden.
- **One base modifier** for the common case.
- **Config is the source of truth**, with `spaceman config get/set/check`
  operating on the same model.

Spaceman stores chord -> action because it is a keymap. Sudare can keep
action -> chord internally for a better editor, while still presenting one map
and validating that chords are unique.

## Target model

Add one Sudare-only settings block:

```json
"shortcuts": {
  "defaults": true,
  "bindings": {
    "window.primary": "ctrl+shift+alt+f14",
    "display.borderless": "ctrl+shift+alt+b",
    "display.sleep": "ctrl+shift+alt+s",
    "nightlight.toggle": "ctrl+shift+alt+pgup",
    "nightlight.temp-up": "ctrl+shift+alt+home",
    "profile.gaming": "ctrl+shift+alt+pgdn"
  }
}
```

Action ids are namespaced:

- `window.*` - primary, maybe open/focus later
- `display.*` - borderless, sleep-display
- `nightlight.*` - toggle, temp-up, temp-down, bright-up, bright-down, reset
- `profile.<name>` - one per user profile

`defaults` controls whether built-in defaults apply for unbound actions.
`bindings` is the only persisted override map. A `modifier` field can be added
later as recorder convenience; v1 keeps full chord text because Sudare chords
span ctrl/alt/shift/win.

### Registry API

```rust
struct ShortcutAction {
    id: String,              // stable, persisted
    group: ShortcutGroup,    // Window / Displays / Night light / Profiles
    label: String,           // UI and a11y name
    default: Option<Chord>,
    enabled: fn(&Settings) -> bool,
}

struct ShortcutRegistry {
    actions: Vec<ShortcutAction>,
    bindings: BTreeMap<String, Chord>,
}

impl ShortcutRegistry {
    fn resolve(st: &Settings) -> Self;       // legacy migration included
    fn write(&self, st: &mut Settings);      // writes the new block
    fn registrations(&self) -> Vec<(String, Chord)>;
    fn conflicts(&self) -> Vec<ShortcutConflict>;
}
```

The registry owns:

- action discovery (static actions + one per profile)
- default resolution
- legacy migration
- feature gating (`display.borderless` only while enabled)
- duplicate-chord detection
- the list handed to `spawn_hotkey_listener`
- the rows rendered by the UI

The hotkey handler matches on action id instead of the current string shapes
(`night-light-*`, a bare profile name, reserved names).

## Migration

### Load

1. If `shortcuts` is present, use it.
2. Otherwise build it from:
   - `settings.hotkeys` reserved names -> `window.*` / `display.*`
   - every other `settings.hotkeys` entry -> `profile.<name>`
   - `nightLight.hotkeys` -> `nightlight.<action>`
   - `defaults = true`
3. Unknown legacy names become `legacy.<name>` rather than being dropped.

### Save

During the transition, write both:

- the new `shortcuts` block
- the legacy `hotkeys` and `nightLight.hotkeys` mirrors

Stop mirroring after one release. `save_to` must write the new block explicitly;
an omitted block is silently dropped.

## UI

One editor, under Settings:

```
Shortcuts                    [x] Use defaults
  Window
    Primary display profile  [ctrl+alt+shift+F14]  [Reset] [Clear]
  Displays
    Borderless windows       [not set]             [Reset] [Clear]
    Sleep display            [ctrl+alt+shift+S]    [Reset] [Clear]
  Night light
    Toggle                   [ctrl+alt+shift+PgUp] [Reset] [Clear]
    Warmer                   [not set]             [Reset] [Clear]
    ...
  Profiles
    gaming                   [ctrl+alt+shift+PgDn] [Reset] [Clear]
```

- Rows grouped by `ShortcutGroup`.
- A row shows a conflict badge when another action owns the same chord.
- Profile detail and the Night light section link to this editor instead of
  keeping their own recorder rows.
- `defaults` is a switch at the top.
- The empty state explains that profile rows appear when profiles exist.

## CLI

```
sudare shortcuts list [--json]
sudare shortcuts set <action> <chord>
sudare shortcuts clear <action>
sudare shortcuts defaults on|off
```

Keep the old commands as deprecated aliases for one release:

- `sudare hotkey <name> <chord>` -> `shortcuts set`
- `sudare night-light hotkey <action> <chord|clear>` -> `shortcuts set/clear`
- `sudare hotkeys` -> `shortcuts list`

## Registration

- One list from `ShortcutRegistry::registrations()`.
- Detect duplicate chords before calling `RegisterHotKey`; report every
  conflicting action pair in the UI and the log.
- Keep OS registration failures per action, as today.
- Feature-gated actions are omitted, not registered disabled.
- Live re-registration is a later phase: `spawn_hotkey_listener` needs a
  stop/replace handle. Until then, the editor keeps the existing
  "restart Sudare" notice.

## Phases

1. **Registry extraction, no schema change**
   - Add action descriptors and `ShortcutRegistry::resolve`.
   - Make `registered_hotkey_bindings` delegate to it.
   - Tests for reserved/profile/night-light resolution and conflicts.
2. **New settings block + migration**
   - Add `ShortcutsSettings`, load/migrate, dual-write.
   - Add `shortcuts list/set/clear/defaults`.
   - Keep old CLI aliases.
3. **Single UI editor**
   - Render registry rows; remove the duplicated recorders from Profiles and
     Night light, replacing them with links.
4. **Conflict and live-reload polish**
   - Conflict badges, duplicate refusal, listener restart on save.
5. **Remove legacy**
   - Drop the old maps and CLI aliases after a release.
   - Update README and the doctor output.

## Tests

- Legacy migration: reserved name, profile, night-light action, unknown name.
- `defaults = true` applies a default; `defaults = false` leaves it unbound.
- Duplicate chord reports a conflict and does not register twice.
- Borderless omitted while the feature is disabled.
- Profile rename moves `profile.<old>` to `profile.<new>`.
- Settings round-trip through JSON preserves the block.
- Fixture snapshot of the consolidated Shortcuts screen.
- Recorder state: clicking a row enters capture and the visual reflects it.

## Risks

- `settings.hotkeys` is part of the current CLI contract; dual-write protects it.
- A profile may be named `primary` or `nightlight.toggle`; the `profile.` prefix
  removes the ambiguity.
- Night-light hotkeys may exist while the night-light feature is absent; the
  registry must still expose them during migration.
- `defaults = false` can leave `window.primary` unbound; the UI should say so.
- The handler's `sleep-display` path deliberately suppresses revealing the
  window. Keep that behavior when matching by action id.
- Live re-registration touches the listener lifecycle; do not mix it into the
  migration phase.

## Non-goals

- No new chord parser keys.
- No change to which Win32 registration API is used.
- No removal of legacy settings fields in the migration phase.

## What shipped (2026-12-23)

- `src/shortcuts.rs`: `ShortcutsSettings { defaults, bindings }`, `Action`,
  `Group`, `Registry::{from_settings, refresh, chord, registrations, conflicts,
  set, clear, reset, rename_profile, apply_to_settings}`, `migrate_legacy`.
- `settings.rs`: the `shortcuts` block is parsed and always written; when it is
  absent the two legacy maps are migrated on load.
- Settings > Hotkeys is the only editor: a `Use defaults` switch, a summary with
  conflicts, one collapsible per group, per-row `Reset`, and `default` /
  `custom` / `inactive` markers. The profile-detail and night-light recorders are
  replaced by pointer rows.
- CLI/stdin: `sudare shortcuts list [--json] | set <action> <chord> |
  clear <action> | reset <action> | defaults on|off`. `hotkey <name> <chord>` and
  `night-light hotkey ...` still work and now write through the registry.
- The hotkey listener dispatches namespaced ids (`window.primary`,
  `display.sleep`, `nightlight.<action>`, `profile.<name>`) and still accepts the
  legacy spellings until the next restart.
- `Backspace` on a recorder stores an explicit `null`, so a cleared action stays
  cleared even with defaults on. `Reset` removes the entry so the default returns.
- Reassigning a chord another action owns is refused in the UI and the CLI.

Open: live re-registration (the listener has no replace handle yet), a conflict
badge beyond the text row, and deleting the legacy `hotkeys` mirror.
