# Multi-Version Android Compatibility Image Prototypes (Android 11, 12, 14 & Lightweight AFK/Legacy Profiles)

> **Honest Status:** Only **AetherOS 16** (`aetheros-16-gaming`, API 36) is currently source-built and live-booted on the independent `aether-runtime`. Android 14/15/16 Google SDK images support 1-click SDK installation (`DownloadableSdk`), while Android 9, 11, 12L, and 13 remain explicitly labeled `ManualSdkDownload` or `SourceBuildRequired` in `aetherdroid-catalog` until reproducible compatibility images are built and coordinated with the primary agent.

## 1. Why Target Android 11, 12, and 14 Alongside AetherOS 16?

| Target Version | API | Primary Workload | Native ABI Footprint | RAM Floor (Idle / AFK) | Graphics / HAL Notes |
|---|---|---|---|---|---|
| **Android 11 (R)** | 30 | Legacy 32-bit ARMv7 + mixed-ABI games (`armeabi-v7a`) & low-RAM AFK farms | `x86`, `x86_64`, `armeabi-v7a`, `arm64-v8a` | **1.5 GB** (Eco AFK: 1024–1536 MB) | Goldfish GLES 3.0 + Vulkan 1.1; last major release with broad 32-bit-first game compatibility and lower SurfaceFlinger overhead |
| **Android 12 / 12L (S/Sv2)** | 31 / 32 | Modern Unity/Unreal mobile games, tablet taskbar UX, high-density multi-instance | `x86_64` + `armeabi-v7a` / `arm64-v8a` (API 32+) | **2.0 GB** (Eco AFK: 1536–2048 MB) | VirtIO-GPU (`virtgpu` / gfxstream GLES 3.1 + Vulkan 1.1); introduces large-screen 12L taskbar + letterbox overrides ideal for desktop emulators |
| **Android 14 (U)** | 34 | Modern Play-integrity / 64-bit-only games, latest Compose apps, low-risk SDK bridge | `x86_64` (+ `arm64-v8a` via native bridge) | **2.5 GB** (Balanced: 3072–4096 MB) | VirtIO-GPU + gfxstream Vulkan 1.3; enforces `minSdkVersion >= 23` install floor (bypassable for testing with `--bypass-low-target-sdk-block`) |
| **AetherOS 16 (Baklava)** | 36 | Flagship independent AetherDroid image (`aether-runtime` native) | `x86_64` (+ primary agent's ARM64 translation workstream) | **3.0–4.0 GB** | Native SHM v2 (`Local\AetherDroidFB_<port>_<nonce>`) + persistent gRPC input + Vulkan/ANGLE |

---

## 2. Lightweight AFK & Legacy Gaming Prototype Profiles

These profiles are already encoded in `crates/aetherdroid-catalog/src/catalog.rs` and selectable via `GET /api/v1/catalog` and `aetherdroid-cli catalog`:

### Prototype A — Android 11 Legacy ARM32 / AFK (`sdk-11-play-legacy-arm32`)
- **AOSP / Kernel Baseline:** `android-11.0.0_r48` + `common-android11-5.4` GKI (`5.4-r` goldfish x86_64).
- **Recommended VM Preset (AFK / Eco):** 2 vCPUs, 1536 MB RAM, `960x540 @ 160 DPI`, 15–30 FPS cap, `hw.gpu.mode=host` (fallback `swiftshader_indirect` on headless AFK).
- **Compatibility Advantage:** Retains full 32-bit zygote (`zygote64_32`), runs older `armeabi-v7a`-only Unity/Cocos2d games when paired with a legally licensed ARM32 native bridge or SDK image, and uses ~40% less RAM per instance than Android 15/16.
- **Known Runtime Boundary:** Requires `qemu-system-x86_64` goldfish pipe v1 compatibility flags (`-feature -VulkanSnapshots` on older kernels) and does **not** ship with AetherOS 16's custom SHM v2 guest HAL unless backported.

### Prototype B — Android 12L Tablet & Multi-Instance (`aetheros-12l-tablet` / `sdk-12l-x86_64`)
- **AOSP / Kernel Baseline:** `android-12.1.0_r27` + `common-android12-5.10` GKI.
- **Recommended VM Preset:** 2–4 vCPUs, 2048 MB RAM, `1280x720 @ 240 DPI`, 60 FPS, VirtIO-GPU gfxstream.
- **Compatibility Advantage:** Sweet spot between modern Vulkan 1.1+ games, Android 12L large-screen windowing (borrowed conceptually from BlissOS / AOSP 12L without copying GPL components), and lower memory overhead than Android 14–16.
- **Build Coordination Gate:** Full source build requires ~250 GB SSD + 32 GB RAM (~3.5h on Ryzen 7 9700X); **deferred** until coordinated with the primary agent's `aether-os-manifest` branch so host builds do not contend for CPU/RAM/disk.

### Prototype C — Android 14 Modern Compatibility (`sdk-14-play-x86_64`)
- **AOSP / Kernel Baseline:** `android-14.0.0_r75` + `common-android14-6.1` GKI (or 1-click Google SDK `system-images;android-34;google_apis_playstore;x86_64`).
- **Recommended VM Preset:** 4 vCPUs, 3072–4096 MB RAM, `1280x720 @ 240 DPI`, 60 FPS, gfxstream Vulkan 1.3.
- **Verification Path:** Already wired for 1-click SDK download in `aetherdroid-backend` (`discover_sdk_images`, verifying `system.img` `is_file()`) and honest status reporting in `aetherdroid-catalog`.

---

## 3. Reproducible Prototype Inspection & Offline Import Workflow

1. **Inspect APK ABI requirements before choosing an image:**
   ```powershell
   aetherdroid-cli abi-audit path\to\game.apk
   ```
   - `native_optimal` (`x86_64` present) -> Recommend **AetherOS 16** (fastest, lowest overhead).
   - `arm64_translation_required` -> Recommend **AetherOS 16** (with ARM64 translation) or **Android 14**.
   - `arm32_legacy_only` -> Recommend **Android 11** (`sdk-11-play-legacy-arm32`) and warn user before installing onto 64-bit-only images.
2. **Import a locally built or archived compatibility image offline (SHA-256 verified):**
   ```powershell
   POST /api/v1/catalog/import { "archive_path": "...", "manifest_id": "sdk-11-play-legacy-arm32" }
   ```
3. **Verify integrity & safely remove unused shared base images (refcount-guarded):**
   `ImageCatalogManager::verify_installed` and `ImageCatalogManager::remove_installed` refuse removal while any instance references the image.
