# crosvm WHPX Boot & Display Evidence (AetherOS 16)

This document tracks the progression of Windows WHPX `crosvm.exe` bring-up for `AetherOS 16`, from initial headless serial bring-up through Stage 1 (`backend=2d`) and Stage 2 (`backend=gfxstream` + Lavapipe + live SHM v2 dirty-rect transport).

---

## Stage 2 Milestone: `backend=gfxstream` + Lavapipe 9.9 s Boot & Dirty-Rect SHM v2 (2026-12-30 – 2026-12-31)

- **Crosvm Fork:** `https://github.com/legendary-cookie/aether-crosvm-whpx` (`aether/v1.0-windows-whpx`)
  - `15a3d34`: `gpu_display(windows): persistent SHM v2 producer, CreateEventA squatting check, and gfxstream scanout readback`
  - `24c2ae1`: `gpu_display(windows): add backward-compatible dirty-rect SHM v2 support` (`gpu_display/src/gpu_display_win/aether_shm.rs`)
  - `e083f75` / `0e9a26a`: `aether_shm` unit tests (dirty-rect roundtrip, squatting without handle leak, `Drop` `shutdown_flag`) + `.gitleaksignore` (`gitleaks` exit 0)
  - `b671385`: Audit 1 hardening (`SeqCst` Dekker seqlock handshake + pin re-check, 250ms stale-pin reclamation, dropped-frame `force_full`, release-ordered `magic` publication, invalid format/stride rejection, and `virtio_gpu.rs` cursor flush + `ErrInvalidResourceId` fix; `6/6` `aether_shm` tests PASS)
- **Host Counterpart:** `legendary-cookie/aetherdroid` (`crates/aetherdroid-core/src/shm_fb.rs` + `crates/aetherdroid-backend/src/crosvm_runtime.rs` + `crates/aetherdroid-daemon/src/main.rs`: `AETHER_SHM_SLOT_FLAG_DIRTY_RECT`, rotation/skip-safe partial copy, stale-pin reclamation, `ProcessJobObject` immediate 0 ms kill, preventive `VK_LOADER_DRIVERS_DISABLE=*` isolation, 3s audit timeout, 1s continuous watchdog).
- **Binary:** `runtime/crosvm/crosvm.exe` (current staged SHA-256 `A907F17240BA5500D72BBA4EB02C46B60547E8EBF11528DD39DA1145A968FEB4`), built with `--no-default-features --features "whpx,balloon,gpu,gfxstream,audio,net,slirp,android-sparse,qcow,stats,pvclock"`.
- **Guest Target:** `aether_crosvm_x86_64` (Cuttlefish-native AOSP 16 QPR2, `aether-os/products/aether_crosvm_x86_64.mk`, `os_disk.img` 16,592 MiB GPT with `frp`, `super`, `metadata`, `userdata`, `vbmeta*`).
- **Verified `backend=gfxstream` + Mesa Lavapipe Boot:**
  - **Boot Time:** **`sys.boot_completed=1` in `9.9 s`** on Windows WHPX with `backend=gfxstream` and host Mesa Lavapipe CPU software Vulkan.
  - **Software-Isolation Audit (`verify-no-hw-vulkan`):** **PASS** (`sw=["libvulkan_lvp.dll"]`, `blocked_hw=[]`, `passed=true` — zero hardware GPU Vulkan/OpenGL/D3D ICDs loaded; `driver_health_hold = true` on RX 9070 XT respected).
- **Verified Live Win32 SHM v2 Framebuffer (`aether_shm.rs` + `shm_fb.rs`):**
  - Owner-only Win32 SDDL DACL (`D:P(A;;GA;;;OW)`) and fail-closed `ERROR_ALREADY_EXISTS` squatting checks on both file-mapping and event creation.
  - Live `1280x720` RGBA/BGRA framebuffer readback verified on `backend=2d` (`shm_live_frame.png`).
  - Dirty-rect SHM v2 protocol (`24c2ae1` / `c9f7401`) unit-tested and compiled cleanly; continuous `gfxstream` SHM frame soak and live daemon/GUI `CrosvmWhpx` viewport run remain queued for an idle host window (`Active Games: 0`, per [VERIFICATION_MATRIX.md](VERIFICATION_MATRIX.md)).

---

## Stage 1 Breakthrough: Full Interactive Android 16 Boot on Windows `crosvm.exe` (`backend=2d`, 2026-12-30)

- **Crosvm Fork Baseline:** `https://github.com/legendary-cookie/aether-crosvm-whpx` (`aether/v1.0-windows-whpx @ 306a3cf`)
  - Upstream fixes: `device_virtio_net/src/vhost_user/sys/windows.rs:165` (`is_some_and(Option::is_some)`), `devices/src/virtio/input/mod.rs:511-522` (pipe-close `event_source` removal), `third_party/libslirp-rs/src/context.rs` + `net_util/src/slirp/sys/windows/handler.rs` (loopback-only `AETHERDROID_CROSVM_ADB_HOST_PORT` forwarding).
  - Stage 1 Binary SHA-256: `EA814A4AAB4ACF47D2A5C6C5BE8043B9C1EBFFAA8DC847428016D4E19756D8C1`.
- **Verified Stage 1 (`backend=2d` + Cuttlefish `pastel` guest SwiftShader):**
  - `verify-no-hw-vulkan`: `blocked_hw=[]`
  - `sys.boot_completed=1` (`< 8 s` warm boot), `ro.build.fingerprint=AetherOS/aether_crosvm_x86_64/vsoc_x86_64_only:Baklava/BP4A.251205.006/eng.aether:userdebug/test-keys`
  - Running services: `netd`, `zygote64`, `android.hardware.graphics.composer3-service.ranchu`, `audioserver`, `surfaceflinger`, `adbd`, `system_server`, `webview_zygote`
  - Display & Network: `Physical size: 1280x720`, `inet 10.0.2.4/24 brd 10.0.2.255 scope global eth0`, ADB `127.0.0.1:5570`
  - App & Input: `SimpleCalculator.apk` installed & launched, `input keyevent` injected, screenshots captured (`v10_crosvm_aetheros_home.png`, `v10_crosvm_aetheros_app.png`)
  - Persistence & Clean Shutdown: `reboot -p` exited cleanly (`HasExited=True`); file `/data/local/tmp/aether_crosvm_persist.txt`, setting `screen_off_timeout=234567`, and `com.simplemobiletools.calculator` survived reboot.

---

## Historical Bring-Up Log (2026-12-29 — Resolved)

### Initial Headless Serial Boot (`aether-crosvm-src @ e300759`)
- **Kernel:** `runtime/aether-os/aetheros-16/kernel-ranchu` (`Linux version 6.12.38-android16-aetheros+`)
- **Initrd:** `runtime/aether-os/aetheros-16/ramdisk.img`
- **Hypervisor:** Windows WHPX (`--disable-sandbox --hypervisor whpx --cpus 2 --mem 1024`)
- **GPU:** None (headless/serial only; `Driver Hold: true` respected)

```text
[    0.000000] Linux version 6.12.38-android16-aetheros+ (root@DESKTOP-TB2N34G) (Debian clang version 19.1.7 (3+b1), Debian LLD 19.1.7) #1 SMP PREEMPT Mon Dec 28 12:51:59 +08 2026
[    0.000000] Command line: panic=-1 console=ttyS0 earlycon=uart8250,io,0x3f8 console=ttyS0 earlycon=uart8250,io,0x3f8,115200n8 androidboot.hardware=ranchu
[    0.000000] earlycon: uart8250 at I/O port 0x3f8 (options '')
[    0.000000] printk: legacy bootconsole [uart8250] enabled
[    0.000000] NX (Execute Disable) protection: active
```

### Block-Device & Legacy `ranchu` Bring-Up Milestones (Resolved by `run-mp` + Cuttlefish GPT)
1. **Windows `run` vs `run-mp` `--block` panic:** Passing `--block` to single-process `run` panicked at `src/sys/windows.rs:435:5` (`0 != 1`). Resolved by launching via `crosvm.exe run-mp` with `sparse=false`, activating `vhost-user` disk/net devices (`SELinux: Initializing.`, `smpboot: Total of 2 processors activated`, `fuse: init (API version 7.41)`).
2. **`/metadata` & Second-Stage Android Init:** Adding `encryptionkey.img` + 6-slot PCI padding (`0000:00:06.0` -> `/metadata`) and `androidboot.boot_devices` reached second-stage `init` (`late-init`, `vold`, `servicemanager`, `VINTF`, `aconfigd`) and loaded `virtio-gpu.ko`, `virtio_input.ko`, `virtio_net.ko`, `virtio_pmem.ko`, and `virtio_snd.ko`.
3. **3D GPU Backend & Cuttlefish GPT Resolution:** Earlier 2026-12-29 builds lacked `gfxstream` and relied on legacy `ranchu` PCI slot padding. Enabling `--features "...,gpu,gfxstream,..."` and migrating the guest image to Cuttlefish-native GPT (`aether_crosvm_x86_64`) resolved both limitations, enabling the Stage 1 (`backend=2d`) and Stage 2 (`backend=gfxstream` + Lavapipe `9.9 s`) boots documented above.
