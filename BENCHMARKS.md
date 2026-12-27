# BENCHMARKS.md — v0.3.0 Complete-System, Multi-Instance & Component Benchmarks

> **Methodology Discipline:** Complete-system Android 14 benchmarks, multi-instance scaling profiles, and component microbenchmarks are strictly separated. All figures below are directly measured on **AMD Ryzen 7 9700X (8C/16T) · 31.12 GB RAM · AMD Radeon RX 9070 XT · Windows 11 Pro Build 26300**.

## 1. Multi-Instance Scaling Profile (Separated Daemon vs. VM vs. Host)
Source: `tests/v030_full_validation.ps1` → `benchmarks/results/v030-validation/v030-report.json` (`2 vCPU / 2048 MB` per AFK headless Android 14 instance, shared read-only `system.img`):

| Running Instances | Boot Time | Daemon RSS (`aetherdroidd`) | Total Android VM RSS | Per-VM RSS | Host Available RAM |
|---|---:|---:|---:|---:|---:|
| **1 Instance** | **40.94 s** | **23.87 MB** | **3,233.38 MB** | 3,221.5 MB + 11.9 MB wrapper | 9,546 MB |
| **2 Simultaneous Instances** | **40.09 s** (2nd) | **24.34 MB** | **6,461.33 MB** | 3,221.6 MB & 3,215.9 MB | 6,755 MB |

- **Key Finding:** Daemon overhead stays virtually flat (**+0.47 MB** going from 1 → 2 live Android 14 VMs), while VM RAM scales linearly (~3.22 GB per 2 GB guest). Based on remaining host headroom (6.75 GB free at 2 instances on this busy host session), automatic host allocation recommends 4–6 simultaneous 2 GB instances on a clean 32 GB boot.

## 2. Complete-System Comparison vs. MuMuPlayer 6.8.24.0
| Metric | AetherDroid v0.3.0 (Complete System) | MuMuPlayer 6.8.24.0 | Notes |
|---|---:|---:|---|
| **Full Disk Footprint (Host + SDK + Android 14 Image)** | **3,035.56 MB** (3.04 GB) | **6,892.74 MB** (6.89 GB) | **55.96% smaller** |
| **Hardware GPU Stack** | **AMD Radeon RX 9070 XT** (OpenGL ES 3.1 + `ranchu` Vulkan) | Vulkan / ANGLE | Verified via `dumpsys SurfaceFlinger` + `dumpsys gfxinfo` |
| **Background Services When Idle** | **0** | **1** (`MuMuPlayerRemoteService`) | Zero unwanted background services |
| **Binary Hardening (`guard_cf` / CFG via REA)** | **Enabled** (`aetherdroidd.exe`, `aetherdroid.exe`) | **Disabled** (all 5 binaries) | Verified via REA CLI 7.2.0 |
| **Ads / Mandatory Telemetry** | **0 / Disabled** | Telemetry reporter + Sentry | Zero ads, zero forced login |

## 3. Component Microbenchmarks (7-Run Medians)
- **Core Portable Package (`aetherdroid-0.3.0-windows-x86_64-portable.zip`):** Includes daemon, CLI, 22-screen UI, `bootstrap_runtime.ps1`, AND compiled `AetherLink-0.3.0.apk`.
- **Native `aetherdroid-whpx` Partition Lifecycle:** **`0.53 ms`** (`0.68 ms` with 26 COM1 serial exits).
- **CoW Overlay Clone:** **`1.01 ms`**.
- **Pure-Rust 720p AFK Template Matching:** **`5.31 ms`** (optimized 19.7× from `104.66 ms`).

## 4. Explicit External Validation Boundaries
- **Physical Phone Multi-Network AetherLink Test** (same Wi-Fi, different LAN, external WAN) and **72-hour continuous wall-clock soak test** cannot be executed autonomously within a single unattended container/desktop session without an attached physical phone and 72 hours of wall-clock time. Both test plans and scripts are preserved in `tests/` for execution when hardware/time is allocated.
