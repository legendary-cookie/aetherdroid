# AetherDroid v1.0 Verification Matrix

Classification levels:
- `Not implemented`
- `Implemented`
- `Built`
- `Unit-tested`
- `Integration-tested`
- `Physical hardware verified`
- `Release-approved`

| Component / Capability | Status | Evidence / Notes |
| --- | --- | --- |
| **AetherOS 16 Cuttlefish-native (`crosvm.exe` 2D + `pastel`)** | `Integration-tested` | `sys.boot_completed=1` (<8s warm boot), ADB, networking, `SimpleCalculator.apk` install/launch, clean `reboot -p`, reboot persistence |
| **AetherOS 16 (`crosvm.exe` `backend=gfxstream` + Lavapipe)** | `Integration-tested` | `sys.boot_completed=1` in 9.9s; `verify-no-hw-vulkan` PASS (`libvulkan_lvp.dll`, `blocked_hw=[]`); continuous SHM frame verification pending host idle (`Active Games: 0`) |
| **Win32 SHM v2 Framebuffer (`aether_shm.rs` + `shm_fb.rs`)** | `Integration-tested` | Owner-only SDDL DACL, `ERROR_ALREADY_EXISTS` on mapping & event, live `1280x720` RGBA/BGRA verified on `backend=2d` (`shm_live_frame.png`) |
| **Daemon `CrosvmWhpx` Integration (`aetherdroid-daemon`)** | `Unit-tested` | Cuttlefish GPT auto-detection, per-instance `os_disk.img`, SHM nonce, `adb_pair`, `display-transport`; live daemon start blocked by `Active Games: 1` |
| **Desktop GUI (`aetherdroid-gui`)** | `Built` | `cargo test --workspace` + `cargo clippy -- -D warnings` + release build PASS; live `CrosvmWhpx` viewport pending host idle |
| **AetherOS 11 & 12L Targets + SELinux Enforcing + Berberis** | `Implemented` | `aether-os @ 7fc423f`: `aether_11_x86_64.mk`, `aether_12l_light_x86_64.mk`, `sepolicy/vendor/aether_crosvm.te`; full AOSP WSL2 image builds pending |
| **AetherLink Android (`aetherlink-android-rc @ 98e4e2d`)** | `Physical hardware verified` | Gradle 8.10.2 wrapper + `testDebugUnitTest assembleDebug` PASS; installed & launched on Samsung Galaxy S22 Ultra (`R5CT43RHBYV`) with 0 crashes |
| **AetherLink Rust Engine (`aetherdroid-link`)** | `Unit-tested` | `cargo test -p aetherdroid-link` 24/24 PASS (RBAC, replay protection, relay SSRF allowlist, Tailscale detection) |
| **Competitive Benchmark Harness** | `Implemented` | `scripts/benchmark_emulators.py` |
| **Hardware Vulkan (`amdvlk64.dll` on RX 9070 XT)** | `Blocked` | `driver_health_hold = true` preserved; never bypassed |
