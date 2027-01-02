# AetherDroid Known Limitations (v1.0)

This document lists verified, unresolved engineering, hardware, and compliance boundaries as of v1.0. Every item reflects direct lab evidence rather than assumptions (see [VERIFICATION_MATRIX.md](VERIFICATION_MATRIX.md)).

---

## 1. AMD Radeon RX 9070 XT Hardware Vulkan Driver Health Hold

- **Status:** **Blocked (`driver_health_hold = true`)** for unattended and multi-VM hardware Vulkan QA.
- **Background:** During pre-coordinator v0.9.x testing on the primary Ryzen 7 9700X / AMD Radeon RX 9070 XT (16 GB, Adrenalin `26.12.1` / driver `32.0.32031.5009`) workstation, three whole-desktop Windows freezes occurred (`AETHER-INC-2026-12-28`, detailed in [HOST_FREEZE_INCIDENT_2026_12_28.md](HOST_FREEZE_INCIDENT_2026_12_28.md)).
- **Why the Hold Remains Active:**
  - Userspace `VK_ERROR_DEVICE_LOST` mitigations (`-GuestAngle`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, Vulkan loader `>= 1.3.234` check, machine-wide `aether-lab` GPU serialization, and 3,000 ms lifecycle cooldowns) are implemented and unit-tested.
  - However, kernel `LiveKernelReports\WATCHDOG` dumps are access-restricted under standard user permissions and no `Display 4101` TDR event was logged, so the exact kernel/DWM deadlock stack remains unconfirmed.
  - Hardware Vulkan (`amdvlk64.dll`) on RX 9070 XT therefore remains gated behind `driver_health_hold` and explicit user-approved single-VM windows; it is never silently bypassed.
- **Working Alternatives Today:** Both **`crosvm.exe` `backend=gfxstream` + Mesa Lavapipe** (`9.9 s` boot, `blocked_hw=[]`) and **`crosvm.exe` `backend=2d` + Cuttlefish `pastel`** (`< 8 s` warm boot, live `1280x720` SHM v2) run cleanly with zero hardware GPU DLLs loaded.

---

## 2. Pending Full AOSP 11 & Android 12L Guest Image Builds

- **Status:** **Implemented (product configs), full AOSP builds pending.**
- **Details:**
  - Product targets `aether_11_x86_64.mk` (Android 11 / API 30) and `aether_12l_light_x86_64.mk` (Android 12L / API 32) exist in `legendary-cookie/aether-os @ 7fc423f` alongside `aetherdroid-catalog` manifests.
  - Full WSL2/Linux AOSP clean-checkout builds, GPLv2 §3 kernel provenance bundles (`5.4` / `5.10`), and live boot verification have **not** been executed yet. Only **AetherOS 16** (API 36) is built and boot-verified.
  - Both Android 11 (EOL Feb 2024) and Android 12L (EOL Mar 2025) are upstream security-patch EOL and will display an explicit `eol_security_warning` badge in Image Manager once built.
  - **32-bit ARM (`armeabi-v7a`) Apps:** AetherOS 16 is 64-bit-first with Apache-2.0 Berberis/Digitalis ARM64 translation. Proprietary `libhoudini` or `libndk_translation.so` are never bundled or redistributed.

---

## 3. SELinux Enforcing Live Soak & Continuous `crosvm` `gfxstream` SHM Verification

- **Status:** **Implemented (`sepolicy`), live soak & GUI viewport pending host idle window.**
- **Details:**
  - Vendor SELinux policy (`sepolicy/vendor/aether_crosvm.te` in `aether-os @ 7fc423f`) is implemented and `CrosvmSecurityProfile::Production` defaults to `androidboot.selinux=enforcing`.
  - Stage 1 (`backend=2d`) and Stage 2 (`backend=gfxstream` + Lavapipe, `9.9 s`) boots reached `sys.boot_completed=1`, and live `1280x720` SHM v2 framebuffer capture (`shm_live_frame.png`) was verified on `backend=2d`.
  - A sustained multi-hour SELinux `Enforcing` live soak on `aether_crosvm_x86_64`, continuous `gfxstream` SHM v2 dirty-rect frame verification, and live end-to-end `aetherdroidd.exe` + `AetherDroid.exe` `CrosvmWhpx` viewport validation remain queued for an idle workstation window (`Active Games: 0`).

---

## 4. Public Binary Redistribution Legal Hold

- **Status:** **Active Hold — Local Staging & Source-Build Distribution Only.**
- **Details (see [LICENSING_REDISTRIBUTION_GATE.md](LICENSING_REDISTRIBUTION_GATE.md) & [V1_LICENSING_ARCHITECTURE_DECISION.md](V1_LICENSING_ARCHITECTURE_DECISION.md)):**
  - **Host Rust Binaries (`AetherDroid.exe`, `aetherdroidd.exe`, `aether-lab.exe`, `AetherDroid-Setup.exe`):** 100% permissive Rust workspace (zero GPL linkage; 512 third-party crates audited via `cargo metadata` and `osv-scanner`), but release staging remains local (`dist\`) until full ecosystem compliance review completes.
  - **Legacy `aether-runtime` (`aether-vm-x86_64.exe`, `aether-qemu-img.exe`, `bin64/*`):** **Strictly blocked** from public binary redistribution because GPL-2.0-only QEMU 2.12 statically links 413 Apache-2.0 targets (`DEF-LIC-001`) and bundles GPL/LGPL `e2fsprogs` + `cygwin1.dll`. Transition to BSD-3-Clause `crosvm` WHPX resolves this architecturally for v1.0+.
  - **Linux `6.12.38` Guest Kernel (`kernel-ranchu` + `.ko` modules, GPL-2.0-only):** Initial 239 MB corresponding-source bundle is published at `aether-os/releases/tag/kernel-v6.12.38-aetheros-r1` and module counts were reconciled (`aether-os @ aeda214`), but public binary hosting of compiled kernels remains held pending final clean-checkout rebuild parity and legal sign-off.
  - **Android APKs (`AetherLink.apk`, `AetherHome.apk`):** Awaiting finalized Gradle license/SBOM sign-off prior to external binary distribution.
  - **Zero Proprietary Google Binaries:** Google Play Store, GMS APKs, and Google SDK emulator binaries are never bundled (`gms_count = 0`).

---

## 5. Additional Known Scope Boundaries

- **Zero-Copy DXGI Texture Sharing:** Current display presentation copies frames (or dirty-rect row slices via SHM v2 `24c2ae1` / `c9f7401`) through Win32 Named Shared Memory; zero-copy `DXGI` / `VK_KHR_external_memory_win32` shared texture handles are planned post-v1.0 ([NATIVE_GRAPHICS_OPTIMIZATION.md](NATIVE_GRAPHICS_OPTIMIZATION.md)).
- **RAM-State Quickboot Warm Resume on Legacy WHPX:** On legacy QEMU 2.12/WHPX with Android 16 Vulkan, `default_boot` RAM-state save fails safely back to cold boot. Under `crosvm.exe`, cold/warm boots already reach `< 8 s` (`backend=2d`) and `9.9 s` (`backend=gfxstream` + Lavapipe).
- **AetherLink Companion On-Device Decoder & Cross-Network Telemetry:** Physical Samsung Galaxy S22 Ultra (`R5CT43RHBYV`, Android 14 Enforcing) verified pinned ECDSA P-256 TLS pairing + 401 revocation rejection AND **synthetic media transport E2E** (`602` hardware-decoded `c2.qti.avc.decoder` frames @ `29.9 FPS avg`, `3 ms avg` decode, `0` drops, `1,109` PCM audio frames, `6/6` touch/swipe/key events, `0` crashes, `aetherlink-android-rc @ e8f9f2a`). Live cross-network streaming from a running `CrosvmWhpx` Android VM remains queued for an idle host window (`Active Games: 0`).
- **Installer Authenticode & Detached Signature Verification:** `AetherDroid-Setup.exe verify` detects file corruption, sideloaded unlisted `.dll`/`.exe`/`.sys` files, and tampering against local `install_manifest.json` (`SHA-256`), and `install` requires an external `SHA256SUMS.txt`. Cryptographic Authenticode signing (`WinVerifyTrust`) and detached manifest signature verification (`minisign`/Sigstore) are required before lifting the public binary redistribution hold.
- **Upstream `crosvm` Lockfile Dependency Refresh:** `osv-scanner` flagged 21 upstream ChromiumOS workspace crates in `aether-crosvm-src/Cargo.lock` (including unused `openssl 0.10.51` and `lz4_flex 0.11.1`; `aetherdroid` and `aetherlink-android-rc` have 0 CVEs). Refreshing the upstream `crosvm` lockfile is required prior to public binary redistribution.
- **Intel Arc / NVIDIA Live `crosvm` Guest Soaks:** Intel Arc 140V (ASUS TP3407S) verified WHPX, Vulkan `1.4.348`, and Intel QSV MFTs in clean-room probing, and Gigabyte G5 KD (RTX 3060) provided the v0.4.0 NVENC baseline; full multi-hour `crosvm` guest soaks on Intel Arc and NVIDIA hardware remain pending hardware availability.
