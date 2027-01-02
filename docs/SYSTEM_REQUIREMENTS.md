# AetherDroid System Requirements

## 1. Operating System & Hypervisor

| Requirement | Minimum | Recommended |
| --- | --- | --- |
| **OS** | Windows 10 64-bit (21H2 or newer) | Windows 11 64-bit (22H2 / 24H2 / 25H2+) |
| **Architecture** | `x86_64` (64-bit) | `x86_64` with AVX2 |
| **Hypervisor** | Windows Hypervisor Platform (`WHPX` / `WinHvPlatform.dll`) enabled | WHPX alongside Windows 11 VBS/HVCI, Core Isolation, Secure Boot, and WSL2 |
| **Kernel Drivers** | **None** (zero Ring-0 drivers) | **None** |
| **Runtime Libraries** | Visual C++ 2015–2022 Redistributable x64 (`vcruntime140.dll`, `vcruntime140_1.dll`) | Same |

---

## 2. CPU, Memory, and Storage

| Resource | Minimum (Single Instance) | Recommended (Interactive Gaming) | High-Density Multi-Instance / AFK (4×–8×) |
| --- | --- | --- | --- |
| **CPU** | 4 physical cores, Intel VT-x + EPT or AMD-V (SVM) + RVI enabled in BIOS/UEFI | 6–8 physical cores (e.g., AMD Ryzen 7 9700X, Intel Core Ultra 7 258V) | 8+ physical cores / 16 threads |
| **Host RAM** | 8 GB (single 2048 MB guest) | 16 GB (single 4096 MB guest or 2–3 lighter guests) | 32 GB (validated 8× simultaneous AetherOS 16 `-lowram` guests at ~1.60 GB net physical RAM/instance; ensure adequate Windows pagefile/commit headroom) |
| **Storage** | 25 GB free SSD space (NTFS sparse-file aware) | 50 GB+ free NVMe SSD | 100 GB+ free NVMe SSD for snapshots, backups, and per-instance `os_disk.img` / QCOW2 overlays |

### Host Footprint Reference

- **Host Rust Binaries (`AetherDroid.exe`, `aetherdroidd.exe`, `aether-lab.exe`, `AetherDroid-Setup.exe`):** ~22 MB total on disk.
- **Idle Daemon (`aetherdroidd.exe`):** ~16–25 MB Working Set (~3 MB Private Commit measured on ASUS TP3407S clean-room validation).
- **AetherOS 16 Cuttlefish GPT Image (`os_disk.img`):** 16,592 MiB logical sparse GPT image on NTFS.

---

## 3. GPU Tiers & Software Fallbacks

### Vulkan Loader Prerequisite (Hardware GPU Modes)

Hardware-accelerated Vulkan modes require **both** `C:\Windows\System32\vulkan-1.dll` and any bundled runtime `vulkan-1.dll` to be **version `>= 1.3.234`** so `VK_LOADER_LAYERS_DISABLE=~implicit~` can shield the VM from third-party overlay layers (Steam, Epic, OBS).

### Hardware GPU Support Tiers

| Vendor / Tier | Validated Hardware & Driver Notes | Graphics & Video Encoding Capabilities | Current Policy Status |
| --- | --- | --- | --- |
| **NVIDIA GeForce (RTX 20/30/40/50 Series)** | Validated on RTX 3060 Laptop GPU (Gigabyte G5 KD baseline) | Hardware Vulkan / OpenGL ES via `gfxstream`; `h264_nvenc` hardware encoding for AetherLink | Supported for hardware consumer mode when Vulkan loader `>= 1.3.234` and no driver hold is active |
| **Intel Arc / Lunar Lake / Xe Graphics** | Validated on Intel Arc 140V (16 GB shared, WDDM `32.0.101.8860`, Vulkan `1.4.348`, ASUS TP3407S) | WHPX `WHvGetCapability` PASS, Vulkan `1.4.348`, Intel Quick Sync Video (`h264_qsv`, H.265, VP9, AV1 MFTs verified) | Host WHPX / Vulkan / QSV API readiness verified; full guest GPU soak pending |
| **AMD Radeon (RX 6000 / 7000 / 9000 Series)** | Primary workstation: AMD Radeon RX 9070 XT 16 GB (Adrenalin `26.12.1` / driver `32.0.32031.5009`, Vulkan `1.4.344`) | Single-VM Vulkan + `h264_amf` (>180 s sustained SHM v2 stream verified) | **RX 9070 XT Driver Health Hold Active** (`driver_health_hold = true`) for unattended / multi-VM hardware Vulkan QA pending whole-desktop freeze investigation — see [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) |

### Software Rendering Fallbacks (Zero Hardware GPU Dependency)

AetherDroid supports two hardware-independent rendering backends that run safely even when a host GPU driver hold is active, during automated QA, or on hosts without a supported Vulkan GPU:

| Fallback Backend | Renderer Stack | Verified Behavior | Best For |
| --- | --- | --- | --- |
| **Lavapipe Software Vulkan (`backend=gfxstream` + `libvulkan_lvp.dll`)** | Mesa Lavapipe CPU Vulkan `1.4.318` via `crosvm.exe` + `gfxstream` (pinned `VK_DRIVER_FILES` / `ANDROID_EMU_VK_ICD=lavapipe`) | Verified **9.9 s** boot to `sys.boot_completed=1` on Windows WHPX; `verify-no-hw-vulkan` PASS (`blocked_hw=[]`, zero hardware GPU DLLs loaded) | Automated QA, CI, driver-hold safe 3D/Vulkan testing |
| **Native 2D / Guest SwiftShader (`backend=2d`)** | `crosvm.exe` `backend=2d` + Cuttlefish `pastel` guest SwiftShader + SHM v2 framebuffer | Verified **<8 s** warm boot, live `1280x720` SHM v2 framebuffer (`shm_live_frame.png`), ADB + app launch + reboot persistence, zero host Vulkan loader usage | Headless/low-risk bring-up, older host GPUs, maximum host graphics isolation |

---

## 4. Network & AetherLink Companion Requirements

- **Local Control API:** Loopback TCP `127.0.0.1:47290` (never exposed externally by default).
- **AetherLink Remote Streaming (Opt-In `--allow-remote`):**
  - HTTPS pinned TLS (ECDSA P-256 + SHA-256 leaf fingerprint): TCP `47291` by default (or custom `--tls-port`, e.g., `47299`).
  - Zero-config LAN discovery beacon: UDP `47295` (broadcasts host name, TLS port, and certificate SHA-256 only; never transmits tokens or pairing codes).
  - Recommended network: 5 GHz Wi-Fi or Gigabit Ethernet LAN (<10 ms RTT), or Tailscale/WireGuard overlay for remote access.
- **AetherLink Android App:** Android 8.0+ (API 26 minimum; targetSdk 34; physical hardware verified on Samsung Galaxy S22 Ultra running Android 14 Enforcing).
- **ADB Port Pool:** Loopback TCP `127.0.0.1:5554..=5682`.
