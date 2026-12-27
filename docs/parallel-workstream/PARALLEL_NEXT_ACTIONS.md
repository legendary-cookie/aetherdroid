# Parallel Workstream — Next Actions & Dependency Queue

**Workstream Branch:** `feature/parallel-research-integration`  
**Updated:** 2026-12-28

---

## 1. Ready for Immediate Primary-Agent Integration (Zero Conflicts)

1. **CRITICAL Primary-Engine Catch (P1-14 SHM Snapshot Consistency Race):** Before wiring `AetherShmReader` into `DisplayProvider` or shipping `feat/independent-engine`, fix the writer/reader snapshot consistency race identified during our independent cross-family audit in primary `crates/aetherdroid-core/src/shm_fb.rs:248-296` and `aether-runtime/patches/aether-runtime-combined.patch:7783-7795` (details & exact seqlock fix in `INTEGRATION_HANDOFF.md` §5).
2. **Workspace Integration (`parallel-crates/`):** Add the 6 new modular crates (`aetherdroid-contracts`, `aetherdroid-gaming`, `aetherdroid-catalog`, `aetherdroid-agent`, `aetherdroid-redroid`, `aetherdroid-remote-proto`) to root `Cargo.toml` `[workspace].members` once `feat/independent-engine` lands on `main`.
3. **Adopt `RuntimeBackend` & `DisplayProvider` Contracts:** Implement `aetherdroid_contracts::{RuntimeBackend, DisplayProvider, InputProvider}` on `RunningAetherInstance` (`aether_runtime.rs`) + `AetherShmReader` (`shm_fb.rs`) and `RunningAospInstance` (`SdkCompatibility`) so `aetherdroid-gaming` and `aetherdroid-agent` drive BOTH engines identically.
4. **Wire `aetherdroid-gaming` into `aetherdroid-gui` & `aetherdroid-daemon`:** Replace v0.8.0's minimal `translate_key` with `KeymapEngine` (10 control kinds + MOBA skillshot + FPS aim recenter + dynamic non-colliding pointer slots + `System32`-locked XInput poller + visual macro engine + multi-instance sync broadcaster).
5. **Wire `aetherdroid-catalog` & Pre-Install ABI Gate:** Replace hardcoded `SdkImageSpec` / `AetherOsImageSpec` tables with `ImageCatalogManager` (Android 9–16 manifests + `-feature GLESDynamicVersion` + 3072 MB 32-bit cap + EOL warnings) and run streaming `inspect_apk_file()` before `adb install` so `armeabi-v7a`-only APKs clearly prompt for Android 11–13 compatibility instead of failing cryptically on AetherOS 16.
6. **Fix Top-5 P1 Visual QA Defects in `DESIGN_REVIEW.md`:**
   - Re-capture the 3 solid-black v0.8.0 S22 screenshots (`v8_s22_*.png`).
   - Fix vertical clipping of `Operating mode` in `Create Android device` and `Background FPS cap` in `Settings` + add bottom scroll-fade masks.
   - Collapse 4 bordered pills per Device Manager row into 1 edition badge + 1 dot-separated `tabular-nums` spec line.
   - Remove raw `gRPC` string from Emulator Player title bar and raw `h264_amf` from AetherLink mobile main card.
   - Fix Virtual Gamepad `SELECT`/`START` overlap with Android nav bar + add 16dp safe-area insets & 45% idle opacity.

## 2. Blocked on Primary Agent / External Environment (Documented, Not Blocking Parallel Delivery)

| Item | Blocker / Dependency | Owner / Next Step |
|---|---|---|
| Live boot of `aether-vm-x86_64.exe` + `AetherOS 16` via `RuntimeBackend` | Primary agent currently completing `feat/independent-engine` AOSP 16 + Qt-free runtime build | Wire `AetherRuntimeAdapter` after primary agent merges `feat/independent-engine` |
| Live ReDroid container smoke test on Linux/WSL2 | Local WSL2 Debian under 10 GB primary-agent build load; stock WSL2 kernel lacks `CONFIG_ANDROID_BINDERFS`; Docker Desktop stopped to protect RAM | Run `aetherdroid-redroid` integration test on a dedicated Linux VM or authorized Proxmox guest VM once scheduled |
| Live S22 Ultra AetherLink audio + `KEY_OPERATING_RATE` benchmark | Shared physical Galaxy S22 Ultra reserved/coordinated with primary agent | Apply `H264StreamPlayer.kt` low-latency hints & Opus track after primary agent finishes active S22 session |
| Long-term open-source ARM32 (`armeabi-v7a`) Berberis backend | `DigitalisX64/digitalis` is verified ARM64-only; upstream Berberis is `riscv64`-only | Short-term: route legacy ARM32 APKs cleanly to user-downloaded Android 11/13 SDK `libndk_translation` or QEMU TCG; long-term: track upstream/community ARM32 Berberis R&D |
