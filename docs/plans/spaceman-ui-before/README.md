# Baseline before the Spaceman design-system port (Phase 0)

Captured 2026-12-23 from `v0.74.0` at commit `56804a9`, before any of the
changes in `../spaceman-ui.md`.

## Regenerate

```
SUDARE_FIXTURE=1 ./target/debug/sudare --snap-all docs/plans/spaceman-ui-before
```

26 PNGs — 13 scenes x light/dark. `keys.txt` lists every keyed accessibility
element per scene (`--scene <name> --theme light --tree`).

## Scenes (13)

| Scene | Screen today | Keys |
|---|---|---:|
| main | Displays tab | 70 |
| profiles | Profiles tab | 47 |
| settings | Settings tab | 157 |
| night-light | Settings, night light section | 157 |
| borderless | Settings, borderless section | 163 |
| app-display | Settings, per-app displays section | 167 |
| desktop-chrome | Settings, desktop section | 157 |
| theme-schedule | Settings, theme = Schedule | 157 |
| confirm | toast: pending revert | 42 |
| toast | plain message toast | 74 |
| dialog | per-monitor settings dialog | 8 |
| monitor-settings | settings dialog, mode tab | 28 |
| monitor-settings-scale | settings dialog, scale tab | 28 |

The Settings tab (157 keyed elements) carries ten sections in one scroll; the
settings-based scenes mostly repeat it with one section armed, which is why
they share ~157 keys.

## What changes after the port

The three tabs become eight sidebar panes, the Settings sections become pane
cards (see `../spaceman-ui.md` > "Splitting Settings"), and the audio priority
list moves into a modal. `keys.txt` is the reference for which keys exist
before the move so nothing used by `--snap-all`, the tests or the apollo
automation scripts is dropped silently.
