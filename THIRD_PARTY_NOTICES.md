# Third-Party Notices — AetherDroid v1.0

This document summarizes the third-party software components, licenses, and provenance for the AetherDroid workspace.

## 1. Host Rust Workspace (`aetherdroid`)
- **Workspace License:** Apache-2.0 (`Cargo.toml`)
- **Machine-Readable SBOM:** [aetherdroid-rust-sbom.cdx.json](docs/sbom/aetherdroid-rust-sbom.cdx.json) (531 crates, CycloneDX 1.5, generated from `Cargo.lock`).
- **License Posture:** Permissive + weak file-level copyleft (`Apache-2.0`, `MIT`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `MPL-2.0` via `option-ext 0.2.0`, `Unicode-3.0`). Zero GPL static linkage.

## 2. Android Companion & Guest Launcher (`aetherlink-android`, `aether-home`)
- **License:** Apache-2.0 (Kotlin, Jetpack Compose, AndroidX, Material3).
- **Process Boundary:** Separate APK packages running on Android.

## 3. Experimental Permissive VMM (`crosvm` — Target v1.0+ Public Runtime)
- **Upstream:** `google/crosvm` (`BSD-3-Clause`)
- **Graphics:** `gfxstream` (`Apache-2.0` / `BSD-3-Clause`, FFMPEG-free) + `ANGLE` (`BSD-3-Clause`).

## 4. Internal Source-Build Runtime (`aether-runtime` — Public Binary Redistribution Hold)
- **Status:** Source-build only. Public binary redistribution is **HELD** due to upstream QEMU 2.12 (`GPL-2.0-only`) static linkage with Apache-2.0 `android-emu-*` targets (`DEF-LIC-001`).
- **`regex-win32` Metadata Correction (`DEF-LIC-002`):** `NOTICE.csv:43` in upstream AOSP/Kemu mislabels `regex-win32` as `BSD-4-Clause`; `NOTICE.txt:4159` confirms it is Henry Spencer's permissive license.

## 5. Guest Kernel (`kernel-ranchu` `6.12.38-android16-aetheros+`)
- **License:** GPL-2.0-only.
- **Corresponding Source:** Published at `https://github.com/legendary-cookie/aether-os/releases/tag/kernel-v6.12.38-aetheros-r1` (`11/11` `sha256sum -c` verified).
