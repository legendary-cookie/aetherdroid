# CHANGELOG.md

## [0.3.0] — Production Ecosystem Release
### Added & Verified
- **Honest System Audit (`IMPLEMENTATION_AUDIT.md`):** Audited all 12 crates, UI screens, AetherLink, security, and benchmarks; separated component microbenchmarks from complete-system Android 14 benchmarks.
- **Compiled & Live-Tested AetherLink Android Companion (`AetherLink-0.3.0.apk`, 8.34 MB):** Built real Kotlin + Jetpack Compose APK with Gradle 8.10.2 + Android SDK 34, verified signature with `apksigner`, installed & launched live on Android 14 (`p50=17ms`, 0 crashes), visually verified rendered Material 3 UI.
- **10-APK Automated Compatibility & `dumpsys gfxinfo` Suite (`tests/v030_full_validation.ps1`):** 10/10 signed open-source APKs (`AetherLink`, `2048`, `ShatteredPixelDungeon`, `Unciv`, `Termux`, `AnkiDroid`, `VLC`, `DuckDuckGo`, `SimpleCalculator`, `F-Droid`) verified, installed, tested, and uninstalled with 0 crashes.
- **Multi-Instance Scaling Profiler (`sample_system_profile` + `/api/v1/profiler`):** Booted 1 → 2 simultaneous Android 14 instances (`24.34 MB` daemon RSS, linear `3.22 GB`/VM scaling) with separated Daemon vs. VM vs. Host telemetry.
- **Security Hardening Upgrades:** Tightened daemon CORS to localhost-only origins, added sliding-window per-device rate limiting to `aetherdroid-link`, wired live `/api/v1/audit`, `/api/v1/settings`, `/api/v1/plugins/validate`, and remote key/clipboard/file-transfer endpoints.
- **Runtime Bootstrapper (`packaging/bootstrap_runtime.ps1`):** Interactive status, SHA-256 verified install with explicit download-size disclosure, repair, and clean uninstall — bundled inside the v0.3.0 portable package alongside `AetherLink-0.3.0.apk`.

## [0.2.0] — Live Android 14 Runtime, 22-Screen UI & AetherLink Foundation
## [0.1.0] — Initial WHPX-Native Modular Rust Workspace
