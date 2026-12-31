# Sudare

A small tray app for managing displays, profiles and monitor settings on Windows,
with Linux and macOS planned. Built in Rust on [Rune](https://github.com/anomalyco/rune).

The name comes from the Japanese *sudare* (簾), a bamboo blind that softens harsh
light.

## Features

- [x] Tray app; the window parks in the tray and pops up on click
- [x] Optional pinned floating window (always on top, no auto-dismiss)
- [x] Remembers the window's size and position across runs
- [x] Display-change watcher: repositions the window without stealing focus
- [x] Single-instance guard and autostart toggle
- [x] Settings migration from the previous app's settings file
- [x] Monitor enumeration: resolution, refresh rate, scale, HDR state and mode list
- [x] Apply resolution + refresh rate per monitor
- [x] HDR on/off (DisplayConfig advanced color)
- [x] Scale readout (effective DPI)
- [x] Primary display switching
- [x] Named display profiles: save, apply, list, via UI, CLI and hotkeys
- [x] Global hotkeys with a rebinding UI, one registry for reserved actions, night light and profiles (`sudare shortcuts list|set|clear|reset|defaults`)
- [x] DDC/CI brightness and contrast for external monitors
- [x] System sleep / display-off timeout control (AC)
- [x] Scale apply (per-monitor step read/write; Windows applies it at sign-in)
- [x] Live scale change (DisplayConfig SET_DPI_SCALE, no sign-in) and rotation (0/90/180/270) from the monitor dialog and CLI
- [x] Borderless windows: hotkey toggle, per-app rules applied automatically, Settings block and `sudare borderless` CLI
- [x] Per-app display assignment: rules by exe and title hint move a window to a monitor by stable id, with a Settings block and `sudare assign` CLI
- [x] Desktop chrome: double-click the desktop to hide/show icons, auto-hide taskbar (`sudare desktop-chrome` CLI)
- [x] Sleep display: tray item, reserved hotkey, `sudare sleep-display` and the stdin command
- [x] More DDC/CI controls: volume write, input source, color temperature, power state reads (capability-gated)
- [x] Audio output per profile (endpoint id, applied after the displays, verified with rollback)
- [x] Audio pane: hide unavailable outputs (off/unplugged) and clean up saved references to devices Windows no longer knows (`sudare audio cleanup`)
- [x] Confirmation timer with automatic rollback after a profile change
- [x] "Ignore missing displays" option for profiles
- [ ] Identify overlay, startup notification
- [ ] Linux backend (DRM/RandR/wlroots)
- [ ] macOS backend
- [x] Packaging: Scoop (Windows)
- [ ] Packaging: Nix (Linux)

## Build and run

Requires a recent Rust toolchain; on Windows the MSVC target
(`x86_64-pc-windows-msvc`).

```sh
cargo run                      # tray app; stdin commands: status, monitors, brightness, apply, hdr, profile, primary, pin, ...
cargo run -- --open            # start with the window visible
cargo run -- --snap out.png    # headless render (debug builds)
cargo run -- --snap-all target/ui  # every scene, light and dark, fixture backend
cargo run -- doctor            # version, settings, monitors, DDC caps, audio, hotkeys
cargo run -- monitors --json  # machine-readable monitor list
cargo run -- scale --json     # scale readout as JSON
cargo run -- scale --live 175 --monitor 1   # apply scale live, no sign-in
cargo run -- rotate 2 90      # rotate monitor 2 to portrait
cargo run -- audio --json     # audio endpoints as JSON
cargo run -- audio cleanup    # stale saved audio references (dry run; --apply removes)
cargo run -- shortcuts list   # the shortcut registry; `sudare <command> --help` anywhere
cargo run -- profile list --json
cargo run -- positions             # desktop rectangle per monitor (x= y= w= h=)
cargo run -- positions '<id>' <x> <y>  # move displays (all active sources at once)
SUDARE_FIXTURE=1 cargo run     # canned two-monitor topology, no hardware needed
SUDARE_LOG=debug cargo run    # verbose file log (see below)
cargo run -- profile gaming       # apply a saved profile (no window; exit 1 on failure)
cargo run -- profile save gaming  # capture the current per-monitor state
cargo run -- profile list
cargo test                    # display-core + settings + parsing
```

The tray app has no console on Windows, so it keeps a file log:
`%LOCALAPPDATA%\sudare\sudare.log` on Windows,
`~/Library/Logs/sudare/sudare.log` on macOS, and
`$XDG_STATE_HOME/sudare/sudare.log` elsewhere (1 MiB, one rotation).
`SUDARE_LOG=off|error|warn|info|debug|trace` sets the level (default info);
panics and their backtraces land there too. `sudare doctor` prints the path.

CI builds and tests on Windows and macOS for every push.

Git guards are vendored (lefthook): conventional-commit subjects and no
merge commits on `master` — run `lefthook install` after cloning (pinned
in `mise.toml`). See `lefthook.yml` and `docs/plans/lefthook-vendor-guards.md`.

Rune is pinned to a development revision (see `Cargo.toml`). No
`[patch.crates-io]` block is needed: upstream retired its wgpu/wgpu-hal/naga
fork in favour of its own `rune-gpu` backends, so nothing needs patching.

## Typography

Inter for UI text and IBM Plex Mono for the mono slot, both shipped by
`rune-theme-opencode` (`rune_theme_opencode::FONTS` / `FAMILIES`, the same
pinned rev as Rune), with tabular figures enabled
(`App::family_features("Inter", "'tnum' 1")`) so changing numbers keep their
width. Native system font for tray menus.

## Provenance

Sudare is an independent implementation, written from public API documentation
and measured behaviour. Third-party code and assets it builds on are listed in
[PROVENANCE.md](PROVENANCE.md).
