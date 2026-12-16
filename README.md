# sudare — Rune spike

**Sudare** (named 2026-12-15: a bamboo blind that diffuses harsh light
into soft light — tame a bright panel into something comfortable).
Ground-up WinDisplay replacement spike, framework candidate #1: **Rune**
(anomalyco/rune, GPU-rendered Rust UI). Plan: homelab
`docs/plans/windisplay-rewrite-plan.md`. Decision log and kill criteria live
there; this README is the scorecard.

Rune is pinned to a `dev` rev (pre-release consumption rules): see
`[patch.crates-io]` in `Cargo.toml` — wgpu/wgpu-hal/naga at the same rev.

## Run

```sh
cargo run                 # tray app, windowless; stdin commands work (status/monitors/apply/hdr/profile/pin/displaychange/open/show/hide/focus/quit)
cargo run -- --open       # start with window visible
cargo run -- --snap out.png   # headless render (debug builds)
SUDARE_FIXTURE=1 cargo run    # canned Apollo topology, no hardware
cargo run -- profile gaming      # apply a saved profile (no window; exit 1 on failure)
cargo run -- profile save gaming # capture the current per-monitor state
cargo run -- profile list
cargo run -- profile primary     # move the desktop origin to the next monitor
cargo test                # display-core + settings + mode parsing
```

Windows: MSVC toolchain (`x86_64-pc-windows-msvc`). CI builds windows +
macos on every push (`.github/workflows/build.yml`).

## Scorecard (plan checklist)

| Item | Status | Notes |
|---|---|---|
| Tray icon + menu | implemented | `App::tray`; Activate uses activation token |
| Parked window, tray-click popup at tray rect | implemented (untested on Windows) | tray rect available via `Tray::rect()`; popup anchoring TBD on apollo |
| `WM_DISPLAYCHANGE` watcher | implemented (Windows) | message-only window thread; stub elsewhere |
| Display-change reveal without activation | implemented | `show()` only; **foreground probe on apollo pending** |
| DPI awareness 150%/350% | framework-handled? | verify on apollo |
| Single-instance | implemented | `rune::single_instance` |
| Autostart | implemented | `rune::login_item` (off UI thread) |
| Legacy settings fallback read | implemented + unit tests | `com.zpix1.windisplay/settings.json` |
| Headless render/test | verified macOS | `--snap` PNG renders window; frame cpu ~99ms first frame, gpu init ~300ms (debug, headless) |
| CI build windows+macos | green | GH Actions: build + test + headless snap on both runners |
| Phase 1 rename + display-core | done (v0.1.0) | crate/binary `sudare`; `display-core` trait + Windows backend (monitors/modes/watcher); verified on apollo (`3840x2160@240`, legacy settings read, scoop install+launch OK). res/refresh apply (UI + per-monitor) landed 5b056fc; DGXI identity/HDR/scale pending |
| Monitor identity + HDR (DisplayConfig) | done (v0.3.0) | `stable_id` = EDID monitor device path, friendly name, HDR get/set; verified on apollo |
| Scale read + step math | done (v0.4.0) | `GetDpiForMonitor`; recommended-relative step functions (never absolute DPI); 150% read on the Odyssey |
| Pinned floating window vs parked popup | done (v0.5.0) | `pinnedWindow` setting; focus-out dismiss only when unpinned; tray check, UI button, stdin `pin` |
| Display profiles + hotkeys | done (v0.5.0) | `sudare profile <name>\|save <name>\|list`, `primary`; profiles join monitors by `stable_id`; RegisterHotKey `^+!PgUp/PgDn/Home` matching apollo's AHK. Verified on apollo session 1: save/list/apply-no-op, tray registration (all three chords OK while AHK was not running). `primary` toggle is fixture-tested only — not yet exercised on hardware; the chord-conflict FAIL path is unit-tested, not live-conflicted |
| Apollo MSVC build | green | VS2022 BuildTools env (manual INCLUDE/LIB; VsDevCmd.bat exits caller batch); debug exe 101MB |
| Binary size | 101MB Windows debug / 217MB macOS debug | unoptimized; release TBD |
| Foreground invariant on apollo | **verified (monitor-on differential)** | 2026-12-15: forced real mode switches (800x600 rc=0, restore 3840x2160 rc=0) with spike tray alive + Vanquish fg: fg went `VANQUISH` -> shell (`EarTrumpet`) during switch, **never** to wd-spike, across 16 samples; game never iconic. GPUI spike under identical stimulus stole fg within 1s. Caveat: game was borderless; stimulus was forced `ChangeDisplaySettingsEx`, not the game's own exclusive switch. |

## What this spike is not yet

Remaining Phase 2 parity: DDC/CI brightness, scale *apply* (#884), identify
overlay, rotation, input-source switching, monitor power, startup
notification. Linux and macOS backends are later phases. Hotkey chords are
fixed defaults (config file overrides work; no rebinding UI).
