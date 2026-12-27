# CHANGELOG.md

## [0.1.0] — Initial Production-Quality Release
### Added
- **Native WHPX VMM (`aetherdroid-whpx`):** Direct `WinHvPlatform.dll` hardware virtualization engine with `VirtualAlloc` page-aligned GPA memory, x86_64 vCPU lifecycle, COM1 serial capture, and Linux `bzImage` Direct Kernel Boot parser.
- **Pluggable VM Backends (`aetherdroid-backend`):** `WhpxNativeBackend` and `QemuWhpxBackend` (WHPX + VirtIO-GPU/ANGLE/Vulkan + CoW QCOW2 + loopback ADB + QMP), plus `.apk`/`.xapk`/`.apkm`/split-APK installer.
- **Copy-on-Write Storage (`aetherdroid-storage`):** Read-only shared base image registry, CoW overlays, instant cloning, snapshots, ZIP backup/export, and AES-256-GCM vault encryption.
- **Intelligent Resource Governor (`aetherdroid-governor`):** 6 operating modes (Performance, Balanced, Eco, AFK, Multi-Instance, Custom), P/E-core & AMD CCD affinity masks, live Windows process priority & working-set RAM trimming, capacity estimator, and exponential-backoff crash-recovery watchdog.
- **Gaming Input (`aetherdroid-input`):** Per-game keymapping profiles, multi-touch/swipe synthesis, analog stick dead-zone filtering, JSON/TOML import/export, and input recording structures.
- **AFK Automation (`aetherdroid-automation`):** Structured macro AST, pure-Rust SAD template-matching image recognition, scheduler, and permission-sandboxed plugin validator.
- **Frame-Pacing Telemetry (`aetherdroid-renderer`):** Rolling frame-time analyzer computing Average FPS, 1% Low FPS, 0.1% Low FPS, p99 frame time, and jitter.
- **Headless Daemon & CLI (`aetherdroidd`, `aetherdroid`):** Token-authenticated `127.0.0.1` REST API, multi-instance orchestration, and built-in benchmarking/diagnostics.
- **Lightweight Management UI (`ui/dist/index.html`):** Zero-bloat dark/light themed dashboard with custom accent colors, compact mode, searchable instances, and live WHPX diagnostics.
- **Security Hardening:** Control Flow Guard (`/guard:cf`), ASLR, High-Entropy VA, NX, loopback-only API & ADB, shared-folder ACLs, and zero telemetry.
