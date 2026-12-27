# BENCHMARKS.md — Fair Complete-System & Component Benchmarks

> **Methodology Discipline (Section 31):** Component microbenchmarks (Rust daemon RSS, native WHPX partition lifecycle, CoW clone, template matching) are strictly separated from **Complete-System Android 14 Benchmarks** (full Android 14 x86_64 cold boot, GPU acceleration, full runtime+image disk footprint, live APK install/launch). Zero figures are estimated or fabricated.

## 1. Host Environment
- **OS:** Windows 11 Pro 10.0.26300 (Build 26300), WHPX enabled (`WHvCapabilityHypervisorPresent = 1`)
- **CPU:** AMD Ryzen 7 9700X (8 Cores / 16 Threads) | **RAM:** 31.12 GB | **GPU:** AMD Radeon RX 9070 XT
- **Local Competitor Installed:** MuMuPlayer Global 6.8.24.0 (`C:\Program Files\Netease\MuMuPlayer`)

## 2. Complete-System Android 14 Benchmarks (Measured Live)
Source: `tests/live_android14_e2e.ps1` → `benchmarks/results/android14-live/android14-live-report.json`

| Complete-System Metric | AetherDroid v0.2.0 (Android 14 x86_64, WHPX + `gfxstream`) | MuMuPlayer 6.8.24.0 Baseline | Notes |
|---|---:|---:|---|
| **Full Installed Footprint (Host + Runtime + Android Image)** | **3,035.56 MB** (3.04 GB) | **6,892.74 MB** (6.89 GB) | **55.96% smaller** (fair full-stack comparison; MuMu ships Android 12 + 15 + 3× duplicated Qt5/CEF/OpenCV trees) |
| **Android 14 First Cold Boot (`sys.boot_completed=1`)** | **43.94 s** (`43,937.5 ms`) | Not yet timed on clean first-boot | Includes first-time `/data` partition initialization (`4 vCPU`, `4096 MB RAM`, headless AFK mode) |
| **Hardware GPU Acceleration** | **Verified** (`AMD Radeon RX 9070 XT`, OpenGL ES 3.1 + `ranchu` Vulkan) | Vulkan/ANGLE (`shell_config.json`) | Verified via `dumpsys SurfaceFlinger` inside live Android 14 |
| **Live Android 14 Host RAM RSS (4 GB guest)** | **4,835.9 MB** → **4,824.7 MB** after Win32 trim | Not yet sampled side-by-side | Live process working set of `qemu-system-x86_64` |
| **App Install + Launch: 2048 Open Source** | Install **201 ms** · Launch **773 ms** · 0 crashes | — | Real APK via loopback ADB |
| **App Install + Launch: Shattered Pixel Dungeon (OpenGL ES)** | Install **446 ms** · Launch **252 ms** · 0 crashes | — | Visually verified live PNG screenshot |
| **Background Services When Idle** | **0** | **1** (`MuMuPlayerRemoteService`, Running) | Zero unwanted services |
| **Binary Hardening (`guard_cf` / CFG via REA)** | **Enabled** (`aetherdroidd.exe`, `aetherdroid.exe`) | **Disabled** (all 5 inspected binaries) | Verified with REA CLI `7.2.0` |
| **Ads / Mandatory Telemetry** | **0 / Disabled** | Telemetry reporter + Sentry | Verified in live API & binary audit |

## 3. Component Microbenchmarks (7-Run Medians — Not Full Android Boot)
Source: `benchmarks/run_benchmarks.ps1 -Runs 7` → `benchmarks/results/latest.json`

| Component Metric | Measured Result | Notes |
|---|---:|---|
| **AetherDroid Core Binaries + 22-Screen UI** | **5.79 MB** (`2.85 MB` zip) | Host orchestrator only (excludes Android SDK/image) |
| **Daemon Idle RSS (UI Closed)** | **18.69 MB** | Serves REST API + AetherLink + multi-instance manager |
| **Native `aetherdroid-whpx` Partition Create/Run/Halt** | **0.53 ms** (0.68 ms w/ 26 COM1 exits) | Raw WHPX micro-VMM overhead |
| **CoW Overlay Clone Latency** | **1.01 ms** | Shared read-only base layer |
| **Pure-Rust 720p AFK Template Recognition (32×32)** | **5.31 ms** | **19.7× speedup** from `104.66 ms` via branch-and-bound early exit |
