# PDF Compressor

[![CI](https://github.com/cosct/pdf-compressor/actions/workflows/ci.yml/badge.svg)](https://github.com/cosct/pdf-compressor/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/cosct/pdf-compressor.svg)](https://github.com/cosct/pdf-compressor/releases)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

English | [简体中文](README.zh-CN.md)

Make PDFs smaller **without breaking them**: text stays searchable and copyable, images get re-encoded to your quality target, everything else is left untouched. PDF processing happens on your own machine — no uploads, no accounts, no network required.

**The 1.0 desktop implementation is native GPUI, with no WebView or parallel legacy desktop shell.** The CLI and Android application keep using the same Rust engine. Available public versions are listed on [Releases](https://github.com/cosct/pdf-compressor/releases); a draft is not a published release.

![Archived visual reference](docs/screenshots/app-main.png)

The image above is the preserved visual reference, not a newly captured GPUI release screenshot. Native rendering evidence and known differences are recorded in [Testing](docs/TESTING.md).

## What it does

- **Touches only what matters**: analysis identifies images, embedded fonts and redundant data; text and line art are never converted to pictures.
- **Serious image compression**: JPEG re-encoding, downsampling, grayscale and lossless G4 for suitable black-and-white scans.
- **Budget for attachments**: target-size mode searches quality/resolution combinations, reporting honestly when the budget cannot be reached.
- **Cleans up invisible bloat**: merges byte-identical duplicates, removes unused resources and subsets supported embedded fonts.
- **Plays it safe**: a larger output is never written; password-protected files follow an explicit flow; originals are not overwritten.
- **Fits your workflow**: a multi-file native queue, CLI batches, and file-manager integrations for Windows, macOS, KDE and GNOME/Nemo.
- **Native settings**: light/dark/system appearance, English/Chinese/system language, per-file parameters and a separate quick profile shared with the CLI.

## Install and build

| Platform | How |
| --- | --- |
| Windows | Signed-updater `.exe` installer from [Releases](https://github.com/cosct/pdf-compressor/releases), with CLI and Explorer menu |
| macOS | Universal `.dmg` for Intel / Apple Silicon; CLI and optional Finder Quick Action included |
| Arch Linux | `yay -S pdf-compressor-bin` or `yay -S pdf-compressor` after the corresponding version is public |
| Other Linux | `.AppImage` or `.deb`; AppImage contains a CLI dispatch but does not automatically add a host PATH entry |
| From source | Rust **1.100+** and platform libraries; `cargo build --release --locked -p pdf-compressor-gui --features jpx,cmyk-cms` |

Build the matching CLI with `cargo build --release --locked -p pdf-core --bin pdf-compressor-cli --features jpx,cmyk-cms`. Full native installers use `cargo run --locked -p xtask -- package --target <target> --format all`; see [Development](docs/DEVELOPMENT.md) for platform tools. No npm dependency installation is needed.

> **Signing and updates:** Minisign authenticates compatible updater artifacts; it is not Windows Authenticode or Apple Developer ID/notarization. OS launch warnings may remain. The GPUI application only checks releases and opens the fixed release page: **upgrades are manual or package-manager managed**, not automatic download/install/restart. Native release metadata includes signed checksums. Android APK signing remains a separate step.

## Quick start

**GUI** — drag PDFs in or browse, review analysis and the recommended preset, then compress. The title-bar settings button opens the full settings page; returning keeps the queue and active settings entities. Results are saved without overwriting originals.

**CLI** —

```bash
pdf-compressor-cli analyze input.pdf
pdf-compressor-cli compress input.pdf --preset maximum
pdf-compressor-cli compress input.pdf --target-size 5MB
pdf-compressor-cli quick scans/ --no-notify
pdf-compressor-cli compress - --stdout < input.pdf > small.pdf
```

The GUI and CLI share parameter semantics. See the [user guide](docs/USER-GUIDE.zh-CN.md) for presets, password handling and context menus.

### Upgrading from the previous desktop UI

The product identity, updater public key and bundled CLI locations are preserved. Saved preset and quick profiles use the existing core migration rules. The old WebView's localStorage queue is **not automatically imported**: re-add pending PDFs and reapply any unsaved per-file edits. Upgrade/uninstall must not delete user profiles or generated PDFs.

## How it works

Large PDFs often contain oversized images, whole fonts or redundant editing data. The engine optimizes those objects without rasterizing text or page structure. Compression can be lossy for images; budget and fidelity notices describe the actual outcome rather than promising a hard size or memory limit.

## Stability

Starting with public 1.0, the 1.x compatibility promise covers:

- `pdf-core` public engine entry points, settings/results and config-migration helpers;
- the FFI boundary used by Android;
- CLI subcommands, flags, exit codes and stdout-PDF/stderr-JSON discipline;
- structured `error.*` codes and values, mirrored in native locale tests;
- saved preset and quick-profile formats and their migration chains.

The retired desktop IPC/TypeScript bindings are not a 1.x interface. Native single-instance transport is internal, not a public command API. Breaking supported interfaces requires a new major and at least one minor deprecation window. Defaults are not frozen: correctness fixes may change them through explicit migration and changelog entries.

## Documentation

| Document | Audience |
| --- | --- |
| [User guide (中文)](docs/USER-GUIDE.zh-CN.md) | Installation, GUI/CLI, context menus and FAQ |
| [Changelog](CHANGELOG.md) | Release history and current 1.0 changes |
| [Development](docs/DEVELOPMENT.md) | Native architecture, platform tools and release workflow |
| [Testing](docs/TESTING.md) | Functional, rendering, packaging and release gates |
| [1.0 plan](docs/PLAN-1.0.md) | Current scope and explicitly unverified release gates |

## Contributing

Issues and pull requests are welcome. Run `bash scripts/quality-gate.sh` with the supported toolchain before opening a PR. Real rendering and platform installer checks are separate from unit tests.

## License

[MIT](LICENSE). Native packages also carry the third-party notices and complete GPUI/icon license texts listed in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
