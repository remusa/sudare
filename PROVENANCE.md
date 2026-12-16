# Provenance & clean-room rules

This repo is a ground-up rewrite. It must stay clear of two things:
licence obligations we accidentally inherit, and code we have no right to copy.

## Allowed sources (implement from these)

- **Rune's public APIs and docs** (`anomalyco/rune`, pinned `dev` rev in
  `Cargo.toml`) — used as a library dependency, never vendored/copied in-tree.
  Rune core and `rune-kit` are **MIT** (© Anomaly). Its vendored
  wgpu/wgpu-hal/naga are **MIT OR Apache-2.0**.
- **Microsoft Win32 documentation and headers** (`d3dkmdt.h` VideoOutputTechnology
  values, DisplayConfig/GDI/DDC-CI APIs) — facts and specifications.
- **Our own findings docs in the homelab repo** (`hosts/apollo/findings/`,
  esp. `display-dpi-350.md`) — behavioural specs derived from our own
  measurements on apollo. These describe *what must happen*, not code.
- **Live measurement on apollo** (probes, logs, registry reads).

## Forbidden sources

- **Any `zpix1/windisplay` source** (upstream Tauri app and our fork of it).
  Upstream ships **no LICENSE file and no licence field** — default
  copyright is all-rights-reserved. Do not open, copy, or adapt its Rust or
  frontend code when implementing `display-core` or the app shell. This
  includes our own fork commits: those files are intertwined with upstream
  code, so the whole tree is treated as off-limits for copying.
- **Upstream branding/assets**: name, logos, icons, screenshots. "WinDisplay"
  is a working codename only; pick a distinct product name before any
  public release. The tray glyph in `src/main.rs` is generated pixels.

## Compatibility we deliberately keep

- Reading the user's existing Tauri settings file
  (`%APPDATA%\com.zpix1.windisplay\settings.json`) as a fallback. This is
  data-format compatibility with the user's own settings file, not code reuse.

## Distribution obligations

- Ship Rune's MIT notice and `THIRD_PARTY_NOTICES.md` (or equivalents) in
  this repo and in release/scoop packages.
- Bundled fonts under Rune's assets are **SIL OFL 1.1** (KaTeX etc. ship
  inside Rune). If we use Rune's bundled fonts/themes, keep their notices
  shipped; using system fonts avoids the question. Decide in Phase 1.
- CI must run a licence scan (`cargo deny` or equivalent) so a copyleft
  dependency cannot silently enter the tree.

## History hygiene

This repo was created fresh for the spike and continues into Phase 1.
Never import, cherry-pick, or merge commits from the Tauri fork repo.
