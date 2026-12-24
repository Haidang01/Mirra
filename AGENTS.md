# AGENTS.md — Mirra Project Context

## 1. Project Overview
- **Mirra** (`v0.0.1`, `MIT OR Apache-2.0`) is a Windows-first, open-source Rust workspace for mirroring, controlling, and transferring photos/files with non-jailbroken iPhones on Windows 10 & 11 (x64) over **USB**, **Wi-Fi**, or **AirPlay** — including Adaptive Streaming, bilingual Vietnamese/English UI, mouse/touch input, Vietnamese (`VNI`/`Telex`) typing, two-way clipboard sync, low-latency PC audio, and Native File & Media Bridge (4-column Photo Grid & dedicated `Mirra` folder).
- **Rust Toolchain & Target (`rust-toolchain.toml`, `Cargo.toml`):**
  - Pinned channel: `1.100.1-x86_64-pc-windows-gnu` (MSRV `1.94`, edition `2021`, `cargo` target `x86_64-pc-windows-gnu`).
  - Release profile: `opt-level = 3`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`.
- **Shell Environment:** Windows PowerShell 5.1 on Windows. Do not use `&&`, `||`, or POSIX-only CLI flags; use `;` and PowerShell cmdlets (`Select-String`, `Get-ChildItem`, etc.).

---

## 2. Repository Structure
- `crates/` — 8-crate Cargo workspace (`Cargo.toml`):
  - `mirra-core` — shared types, config, errors, traits, session & telemetry primitives.
  - `mirra-ios` — `usbmuxd`, pairing/RemotePairing, Developer Mode / DDI, CoreDevice & Wi-Fi transport.
  - `mirra-diagnostics` — multi-layer environment/device checks (`mirra doctor`) & auto-fix helpers.
  - `mirra-input` — input backends (`HID` / `WDA`), coordinate mapping, Vietnamese `VNI`/`Telex` input & clipboard sync.
  - `mirra-video` — video capture, Windows Media Foundation / hardware decode, audio pipeline (`libavcodec` static & external fallback, `cpal`/WASAPI output, A/V sync).
  - `mirra-window` — native `winit` + `wgpu` renderer, floating iPhone window, `Ctrl+Shift+F` HUD overlay, shortcuts.
  - `mirra-tui` — `ratatui` terminal dashboard.
  - `mirra-cli` — main binary (`mirra.exe`); feature flag `experimental-libavcodec-static` forwards to `mirra-video/experimental-libavcodec-static`.
- `third_party/shairplay` — local patched AirPlay dependency (`[patch.crates-io]`).
- `scripts/` — Windows build, CI parity, media probe, SBOM/compliance, packaging, and benchmark PowerShell scripts.
- `packaging/` — Windows Inno Setup installer, licence checks (`compliance/`), release notes (`release-notes/vX.Y.Z.md`, optional).

---

## 3. Production Build, Audio & Benchmarking Rules
- **Production Release Parity (`release.yml`):**
  - Static Minimal LGPL FFmpeg `n7.1.1` (`libavcodec.a` + `libavutil.a`, AAC/AAC-ELD decoder only) is built via `.\scripts\build-ci-libavcodec.ps1` (exports `MIRRA_LIBAVCODEC_STATIC_DIR`).
  - Release binaries enable `--features experimental-libavcodec-static` with `--target x86_64-pc-windows-gnu --release`.
- **Benchmarking Discipline:**
  - **Never** benchmark `cargo run` or debug builds as representative performance numbers.
  - Use `.\scripts\benchmark-production-parity.ps1 -BinaryPath <release-exe> -Label <name> -ExpectBackend static ...` (pass `-BranchGuard ""` if testing outside `exp/coredevice-hq-modes`, or set `-BranchGuard main` as appropriate).
- **Rust Verification Commands:**
  ```powershell
  .\scripts\verify-build-env.ps1 -ExpectedTarget x86_64-pc-windows-gnu
  cargo fmt --all -- --check
  cargo clippy --locked --workspace --all-targets --target x86_64-pc-windows-gnu
  .\scripts\test-native-media.ps1 -Policy advisory -Codecs h264,hevc -Target x86_64-pc-windows-gnu
  ```

---

## 4. Git, Release & Cleanup Conventions
- **Manual Workflows Only:**
  - `.github/workflows/release.yml` is strictly `workflow_dispatch`-only. **Never** push `vX.Y.Z` tags manually — `release.yml` validates no tag collision exists and creates/pushes the tag only during its gated `publish-release` step.
- **Safety Boundaries:**
  - Never commit, push, merge to `main`, or publish releases without explicit user instruction.
  - Do not run destructive `cargo clean` unless explicitly requested; to clean redundant build artifacts while keeping `target\x86_64-pc-windows-gnu\release\mirra.exe`, remove `target\x86_64-pc-windows-gnu\release\build`, `incremental`, `examples`, `tmp`, `*.d`, benchmark temp dirs.
