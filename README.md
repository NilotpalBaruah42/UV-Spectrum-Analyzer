# UV Spectrum Analyzer

Offline **Rust + Tauri v2** desktop application for 365 nm UV optical measurement, data acquisition, deterministic signal statistics, historical comparison, and vector PDF/PNG reporting.

## Features

- **Offline-first desktop architecture** — Embedded SQLite (`rusqlite` bundled with WAL mode), static frontend bundled directly into the binary, zero CDNs, CSP locked to `default-src 'self'`, and no HTTP or auto-updater plugins.
- **Dynamic path resolution** — All configuration, log, database, report, graph, and recovery paths resolve via Tauri's `app.path()` API.
- **Live Arduino serial acquisition** — Multi-format serial line parser (`612`, `612,2.99`, `ADC: 612, Voltage: 2.99`, `A0=612 V=2.99`, etc.), VID-based port auto-detection, connection tester, pause/resume exclusion, and crash-recovery `.partial.csv` journaling.
- **Analytical chemistry UI** — Light & Dark modes, 4 laboratory themes (**Quartz**, **Titration**, **Benchtop**, **Cleanroom**), Comfortable / Compact layout density persisted locally, dark-mode-aware native date/number controls, and scroll-wheel value stepping on number inputs (hold `Shift` for 10× step).
- **Deterministic statistics & exports** — Baseline windowing, sample std/variance (`n-1`), ΔADC, % response, 16-feature extraction, analyte/volume grouping, interactive Canvas plotting (all 10 chart types with zoom/pan/point inspect), CSV + JSON sidecar output, high-DPI PNG export, and dependency-free vector PDF reports.
- **Lean release binary** — Static HTML/CSS/JS frontend (no SSR server) compiled with `lto = true`, `codegen-units = 1`, `strip = true`, and `opt-level = "s"`.

## Measurement Chain

`365 nm UV LED` → `sample cuvette (EBCN MOF + analyte)` → `2DU3 photodiode` → `OPA381 transimpedance amplifier` → `Arduino Uno ADC (A0)` → `USB serial` → **UV Spectrum Analyzer**

## Install (Windows)

Download `UV-Spectrum-Analyzer-0.2.0-setup.exe` from the [Releases](https://github.com/NilotpalBaruah42/UV-Spectrum-Analyzer/releases) page.

- Installs per-user (no administrator rights required) to `%LOCALAPPDATA%\Programs\UV Spectrum Analyzer`.
- Creates Start Menu and Desktop shortcuts with the application icon and registers a clean uninstaller.
- Checks for Microsoft Edge WebView2 Runtime (preinstalled on Windows 11).

> **Code signing status:** This project is applying to the [SignPath Foundation](https://signpath.org/) for free Windows code signing. Until approval is complete, current release binaries are unsigned and Windows may show an "Unknown publisher" SmartScreen prompt on first launch. Once approved, both future releases and existing releases (`v1`, `v0.2.0`) will be rebuilt via GitHub Actions and signed with SignPath Foundation certificates. See the [Code signing policy](#code-signing-policy) below and verify file integrity against the `SHA256SUMS.txt` attached to each release.

## Code signing policy

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/). *(Application pending approval; releases will be signed automatically via GitHub Actions once activated.)*

### Roles

All project maintainers and signing approvers use multi-factor authentication (MFA) on both GitHub and SignPath:

- **Committers and reviewers:** [@NilotpalBaruah42](https://github.com/NilotpalBaruah42)
- **Approvers:** [@NilotpalBaruah42](https://github.com/NilotpalBaruah42)

All signed binaries are built exclusively from source on GitHub-hosted runners using [`.github/workflows/release.yml`](.github/workflows/release.yml). Both the application executable (`uv-spectrum-analyzer.exe`) and the Windows setup installer (`UV-Spectrum-Analyzer-*-setup.exe`) are signed and accompanied by updated `SHA256SUMS.txt` hashes.

### Privacy policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

## Build From Source (Windows)

Prerequisites: Rust toolchain (`stable-x86_64-pc-windows-msvc`), Visual Studio 2019/2022 C++ Build Tools, and optionally NSIS 3.x to build the setup installer.

```cmd
"C:\Program Files (x86)\Microsoft Visual Studio\2019\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
cargo test --offline --manifest-path src-tauri/Cargo.toml
cargo build --offline --release --manifest-path src-tauri/Cargo.toml
```

Build the Windows setup installer:

```powershell
& "$env:LOCALAPPDATA\tauri\NSIS-3.13\makensis.exe" installer\setup.nsi
```

## License

MIT License — see [LICENSE](LICENSE).
