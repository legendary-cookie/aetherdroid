# BENCHMARKS.md — Measured Performance & Competitive Validation

> **Evidence Discipline:** Every number below was directly measured on the host hardware via `benchmarks/run_benchmarks.ps1 -Runs 7` (`benchmarks/results/latest.json`) or direct filesystem/REA inspection. Unmeasured full-AOSP 3D gaming metrics are explicitly marked **Not Yet Measured (requires user-provisioned QEMU + AOSP image)** rather than estimated.

## 1. Test Environment
- **OS:** Windows 11 Pro 10.0.26300 (Build 26300), WHPX enabled (`WHvCapabilityHypervisorPresent = 1`, `Features = 0x2FF`)
- **CPU:** AMD Ryzen 7 9700X (8 Cores / 16 Logical Processors)
- **RAM:** 31.12 GB
- **GPU:** AMD Radeon RX 9070 XT
- **Baseline Competitor Installed Locally:** MuMuPlayer Global 6.8.24.0 (`C:\Program Files\Netease\MuMuPlayer`)

## 2. Measured Results (7-Run Medians)

| Metric | AetherDroid v0.1.0 (Measured) | MuMuPlayer 6.8.24.0 (Measured) | Delta / Notes |
|---|---:|---:|---|
| **Core Install Footprint** | **5.79 MB** (`2.85 MB` portable zip) | **6,892.74 MB** | **99.92% smaller** (zero duplicated Qt5/CEF/OpenCV/Poco DLL trees; Android system images stored separately) |
| **Background Services When Idle** | **0** | **1** (`MuMuPlayerRemoteService`, Automatic, Running) | Zero unwanted background services |
| **Daemon Idle RSS (API + UI + Orchestrator)** | **18.69 MB** | N/A (monolithic Qt5/CEF shell) | UI closes cleanly to 0 MB while daemon keeps AFK VMs running |
| **Binary Hardening (`guard_cf` / CFG)** | **Enabled** (`aetherdroidd.exe`, `aetherdroid.exe` via REA) | **Disabled** (all 5 inspected binaries via REA) | Verified with REA CLI `7.2.0` |
| **Native WHPX VM Create + Boot + Halt** | **0.53 ms** (median, 7 runs) | N/A (VirtualBox ring-0 driver) | Direct `WinHvPlatform.dll` partition lifecycle |
| **Native WHPX Guest Serial Test (26 VM exits)** | **0.68 ms** (median, 7 runs) | N/A | Real x86 guest outputting `"AetherDroid WHPX Live OK"` over COM1 `0x3F8` |
| **Copy-on-Write Overlay Clone Latency** | **1.01 ms** (median, 7 runs) | Full multi-GB image copy or VDI diff | Shared read-only base layer |
| **AFK 720p Template Recognition (32×32)** | **5.31 ms** (median, 7 runs) | Ships 5 OpenCV 4 DLLs × 3 copies | **19.7× speedup** after branch-and-bound optimization (`104.66 ms` → `5.31 ms`) |
| **Ads / Mandatory Telemetry** | **0 / Disabled** | Telemetry reporter + Sentry + report JSONL | Verified in live API & binary audit |

## 3. Continuous Optimization Evidence (Phase 13)
- **Target:** `aetherdroid-automation::find_template` (720p AFK frame, 32×32 template, 7 runs).
- **Before (v0.1.0-alpha):** `104.66 ms` median (per-pixel bounds-checked `get_pixel`, no early abort).
- **After (v0.1.0):** **`5.31 ms` median** (direct raw slice indexing + row-level branch-and-bound early exit against `best_sad.min(max_allowed_sad + 1)`).
- **Measured Improvement:** **19.71× faster** with zero accuracy regression (all unit tests pass).

## 4. Remaining Competitive Benchmarks (External Dependency)
Full Android 14/15 guest cold-boot time, 3D Vulkan gaming FPS / 1% lows, and 72-hour soak comparisons against MuMuPlayer require provisioning `qemu-system-x86_64` + `adb` + an open-source AOSP/BlissOS system image into `images/`. The reproducible harness (`benchmarks/run_benchmarks.ps1`) and `aetherdroid-renderer::FramePacer` telemetry engine are ready to execute these comparisons as soon as an external Android image is registered.
