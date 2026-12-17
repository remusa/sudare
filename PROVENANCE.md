# Provenance & clean-room rules

This project is an independent implementation. It must stay clear of two
things: licence obligations we accidentally inherit, and code we have no
right to copy.

## Allowed sources (implement from these)

- **Rune's public APIs and docs** (`anomalyco/rune`, pinned `dev` rev in
  `Cargo.toml`) — used as a library dependency, never vendored or copied
  in-tree. Rune core and `rune-kit` are **MIT** (© Anomaly). Its vendored
  wgpu/wgpu-hal/naga are **MIT OR Apache-2.0**.
- **Microsoft Win32 documentation and headers** (`d3dkmdt.h` VideoOutputTechnology
  values, DisplayConfig/GDI/DDC-CI APIs) — facts and specifications.
- **Behavioural findings derived from our own measurements on Windows test
  hardware** (probes, logs, registry reads). These describe *what must
  happen*, not code.

## Forbidden sources

- **Any `zpix1/windisplay` source** (the upstream Tauri app and our fork of it).
  Upstream ships **no LICENSE file and no licence field** — default copyright
  is all-rights-reserved. Do not open, copy, or adapt its Rust or frontend
  code when implementing `display-core` or the app shell. This includes our
  own fork commits: those files are intertwined with upstream code, so the
  whole tree is treated as off-limits for copying.
- **Upstream branding/assets**: name, logos, icons, screenshots. Sudare is
  the product name; the upstream name is not used. The tray glyph in
  `src/main.rs` is generated pixels.

## Compatibility we deliberately keep

- Reading an existing Tauri settings file
  (`%APPDATA%\com.zpix1.windisplay\settings.json`) as a fallback. This is
  data-format compatibility with the user's own settings file, not code reuse.

## Distribution obligations

- Ship Rune's MIT notice and `THIRD_PARTY_NOTICES.md` (or equivalents) in
  this repo and in release packages.
- Bundled fonts under Rune's assets are **SIL OFL 1.1** (KaTeX etc. ship
  inside Rune). If Rune's bundled fonts/themes are used, keep their notices
  shipped; using system fonts avoids the question.
- CI must run a licence scan (`cargo deny` or equivalent) so a copyleft
  dependency cannot silently enter the tree.

## History hygiene

This repo was created fresh for this project. Never import, cherry-pick, or
merge commits from the Tauri fork repo.
