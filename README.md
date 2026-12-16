# windisplay-rewrite — Rune spike

Ground-up WinDisplay replacement spike, framework candidate #1: **Rune**
(anomalyco/rune, GPU-rendered Rust UI). Plan: homelab
`docs/plans/windisplay-rewrite-plan.md`. Decision log and kill criteria live
there; this README is the scorecard.

Rune is pinned to a `dev` rev (pre-release consumption rules): see
`[patch.crates-io]` in `Cargo.toml` — wgpu/wgpu-hal/naga at the same rev.

## Run

```sh
cargo run                 # tray app, windowless; stdin commands work (status/displaychange/open/show/hide/focus/quit)
cargo run -- --open       # start with window visible
cargo run -- --snap out.png   # headless render (debug builds)
cargo test                # settings legacy-fallback tests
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
| Apollo MSVC build | green | VS2022 BuildTools env (manual INCLUDE/LIB; VsDevCmd.bat exits caller batch); debug exe 101MB |
| Binary size | 101MB Windows debug / 217MB macOS debug | unoptimized; release TBD |
| Spike coexistence on apollo | verified (partial) | spike tray alive in session 1 alongside Vanquish: fg stayed `VANQUISH`, game never iconic. Monitor was off (640x480 fallback, GPU display disabled) so no exclusive mode switch fired; forced 800x600 = BADMODE (single-mode adapter). Same-mode restore (rc=0) showed no steal. **Exclusive-switch foreground test still pending a monitor-on session.** |

## What this spike is not

No real display enumeration/apply yet (`platform::current_mode` only),
no DDC/CI, no hotkeys, no settings writes. Those are Phase 1/2 once the
framework decision lands.
