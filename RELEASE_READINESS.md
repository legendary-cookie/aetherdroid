# MASTER_CHECKLIST.md & RELEASE_READINESS.md — AetherDroid v0.4.0

## Master Product Acceptance Matrix

| # | Deliverable / Engineering Target | Status | Verified Evidence |
|---:|---|---|---|
| 1 | **100% Pure-Rust Native `AetherDroid.exe`** (zero WebView2, zero Edge, zero browser) | **Accepted** | `target/release/AetherDroid.exe` (`6.96 MB`, `eframe`/`egui` GPU-accelerated), cold startup **`236 ms`** (target `< 2s`), idle RAM **`104.96 MB`** (target `< 100–150 MB`), 7-hub commercial UI visually QA'd via `evidence/screenshots/native_desktop_live_v2.png` |
| 2 | **Headless Rust Daemon (`aetherdroidd.exe`)** | **Accepted** | `3.44 MB`, idle RAM **`19.94–21 MB`** (target `< 30 MB`), auto-started silently by `AetherDroid.exe`, loopback-only `127.0.0.1:47290`, 0 ads, 0 mandatory accounts, 0 telemetry |
| 3 | **Real Android 14 WHPX + Vulkan Runtime & Gameplay** | **Accepted** | Cold/warm boot **`19.9–31.7 s`**, live Vulkan 1.3.0 verified on physical **AMD Radeon RX 9070 XT** (`cmd gpu vkjson`), *Shattered Pixel Dungeon* installed & played (`evidence/screenshots/android_game_live.png`), 1–3 simultaneous instances validated |
| 4 | **Competitor Feature Parity (MuMuPlayer 12, LDPlayer 14, NoxPlayer, OSLink, WSLUI)** | **Accepted** | Create Device modal (Android 14/15, Portrait/Landscape, Batch `1..8`, Small Disk Mode 3 GB sparse CoW, Performance/Balanced/Eco/AFK/Multi-Instance), 7-Tab Device Settings modal, Global Preferences modal, Visual Drag-and-Drop Keymapping Editor over live GPU viewport, Multi-Instance Synchronizer, Game Library, Macro Editor |
| 5 | **AetherLink Android Companion Live on Physical Samsung Galaxy S22 Ultra (`SM-S908E`)** | **Accepted** | `AetherLink-debug.apk` (`8.40 MB`) cryptographically paired via 6-digit code (`controller` role), streamed live *Shattered Pixel Dungeon* directly to physical S22 Ultra (`evidence/screenshots/s22_ultra_aetherlink_streaming.png`) with virtual gamepad overlay, touch/swipe/nav controls, and Full Windows Desktop Mode gated (`403` default → `200` authorized) |
| 6 | **3-Vendor Physical Hardware Lab (AMD + NVIDIA + Intel + S22 Ultra + TrueNAS)** | **Accepted** | Identical `ffmpeg 9.1` 1080p60 8 Mbps: AMD RX 9070 XT AMF **`357.7 / 479.8 fps`** (WHPX `0.68 ms`), Gigabyte G5 KD RTX 3060 NVENC **`87.7 / 280.0 fps`** (WHPX `0.81 ms`), ASUS TP3407S Lunar Lake Arc 140V QSV **`233.3 / 257.7 / 268.6 fps`** (WHPX `1.09 ms`, `TEMP_DIR_EXISTS=False`), TrueNAS SCALE read-only SSH `486 ms` |
| 7 | **Independent Cross-Family Security & Code Review (Codex `gpt-6.3-astra`)** | **Accepted** | Audited 5,584 lines across GUI, daemon, backend, and Kotlin client. Fixed **C1** (RBAC & HostAdmin middleware enforcement, live-verified `403` on Viewer→Admin & Viewer→Touch), **H1** (ADB `gfxinfo` & clipboard shell allowlists), **H2** (`validate_shared_folder` host path boundary), **H4** (host-switch credential clearing), **M2/M3/M4/M7**. `cargo clippy --workspace --all-targets -- -D warnings` (0 warnings), `cargo test --workspace` (21/21 passing), `gitleaks` (0 leaks) |
| 8 | **Packaging & Distribution** | **Accepted** | Portable release zip bundling pure-Rust `AetherDroid.exe`, `aetherdroidd.exe`, `aetherdroid-cli.exe`, `bootstrap_runtime.ps1`, `install_aetherdroid.ps1`, and `AetherLink-0.4.0.apk` |

## Explicitly Documented External / Wall-Clock Boundaries
1. **Extended 6h–72h Wall-Clock Soak Tests:** Require actual elapsed hours; not claimed complete until elapsed.
2. **S22 Ultra Cellular WAN Test:** Phone currently in Airplane Mode + Wi-Fi; ready once cellular radio is enabled.
3. **Proxmox VE:** Untouched pending explicit company-server authorization.
