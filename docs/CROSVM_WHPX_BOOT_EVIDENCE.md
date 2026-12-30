# crosvm WHPX Headless Serial Boot Evidence (AetherOS 16)

- **Date**: 2026-12-29
- **Binary**: `runtime/crosvm/crosvm.exe` (built from `aether-crosvm-src` @ `e300759`)
- **Kernel**: `runtime/aether-os/aetheros-16/kernel-ranchu` (`Linux version 6.12.38-android16-aetheros+`)
- **Initrd**: `runtime/aether-os/aetheros-16/ramdisk.img`
- **Hypervisor**: Windows WHPX (`--disable-sandbox --hypervisor whpx --cpus 2 --mem 1024`)
- **GPU**: None (headless/serial only; `Driver Hold: true` respected)

## Observed Serial Output (`--serial type=file,path=...,console,earlycon`)
```
[    0.000000] Linux version 6.12.38-android16-aetheros+ (root@DESKTOP-TB2N34G) (Debian clang version 19.1.7 (3+b1), Debian LLD 19.1.7) #1 SMP PREEMPT Mon Dec 28 12:51:59 +08 2026
[    0.000000] Command line: panic=-1 console=ttyS0 earlycon=uart8250,io,0x3f8 console=ttyS0 earlycon=uart8250,io,0x3f8,115200n8 androidboot.hardware=ranchu
[    0.000000] earlycon: uart8250 at I/O port 0x3f8 (options '')
[    0.000000] printk: legacy bootconsole [uart8250] enabled
[    0.000000] NX (Execute Disable) protection: active
```

## Discovered Windows `crosvm.exe` Blocker for Full Disk Boot
- Passing `--block` on Windows `crosvm.exe` panics at `src/sys/windows.rs:435:5` (`cfg.block_vhost_user_tube.len() == cfg.disks_auto_vhost_user.len()`, `0 != 1`).
- Next `aether-crosvm-src` fix: wire `block_vhost_user_tube` / in-process `virtio-blk` fallback when `--disable-sandbox` is active so `--block` attaches `system.img` and `userdata.img`.

## Update: `run-mp` + `--block` (`sparse=false`) Live Boot Evidence
- **Command**: `crosvm.exe run-mp --disable-sandbox --hypervisor whpx --cpus 2 --mem 1024 --initrd ramdisk.img --block system.img,ro=true,sparse=false --block userdata.img,ro=false,sparse=false --serial type=file,path=...,console,earlycon`
- **Observed**:
  - `vhost-user net device ready, starting run loop...`
  - `disk size 1898971136` (`system.img`) + `vhost-user disk device ready, starting run loop...`
  - `SELinux: Initializing.`, `smpboot: Total of 2 processors activated (15166.52 BogoMIPS)`, `Trying to unpack rootfs image as initramfs...`, `fuse: init (API version 7.41)`.

## Update: `androidboot.boot_devices` + `encryptionkey.img` (`metadata`)
- Adding `encryptionkey.img` (`vdb1: metadata`) + `androidboot.boot_devices=pci0000:00/0000:00:01.0,...,0000:00:06.0` eliminated the first-stage `InitFatalReboot: signal 6` (`partition(s) not found: metadata`), keeping `init` alive past `clocksource: Switched to clocksource tsc`.

## Update: Second-Stage Android Init & VirtIO HAL Modules
- `crosvm.exe run-mp` reached Android second-stage `init` (`late-init`, `early-fs`, `vold`, `servicemanager`, `VINTF`), and `dlkm_loader` loaded `virtio-gpu.ko`, `virtio_input.ko` (`Crosvm Virtio Keyboard 0`), `virtio_net.ko`, `virtio_pmem.ko`, and `virtio_snd.ko`.

## Root Cause of 24.2s Boot Stall (Verified 2026-12-29)
- Inspected `/vendor/etc/fstab.ranchu` from live `AetherOS 16`:
  - `/metadata` is hardcoded to `/dev/block/pci/pci0000:00/0000:00:06.0/by-name/metadata`, whereas under `crosvm.exe run-mp` PCI enumeration `0000:00:06.0` is `virtio_net` (`[1af4:1041]`) and `encryptionkey.img` (`vdb`) is at `0000:00:02.0`.
  - `crosvm.exe` is currently built without `virgl_renderer` or `gfxstream` 3D GPU backends (`--features "whpx,balloon,gpu"` only), so `SurfaceFlinger` / `hwcomposer` cannot initialize a 3D display surface.
- **Fixed in `crosvm_runtime.rs` & `aetherdroid-daemon`**: removed stray positional `androidboot.hardware=ranchu` arg after `--params`, allowed `SoftwareVirgl` preflight during hardware-only driver holds, and wired `ramdisk.img` / `system.img` / `encryptionkey.img` / `userdata.img` resolution in `BackendKind::CrosvmWhpx`.

## Update: 6-Slot `ranchu` PCI Mapping & `/metadata` + `aconfigd` Success (2026-12-29)
- Padded `crosvm.exe run-mp` block layout with 4 MiB stub disks at `vdb`, `vdd`, `vde` so `userdata.img` lands at `vdc` (`0000:00:03.0`) and `encryptionkey.img` (`metadata`) lands at `vdf` (`0000:00:06.0`).
- **Observed**:
  - `init: [libfs_mgr] __mount(source=/dev/block/pci/pci0000:00/0000:00:06.0/by-name/metadata,target=/metadata,type=ext4)=0: Success`
  - `aconfigd_rust::storage_files_manager[251]: writing updated storage records /metadata/aconfig/platform_storage_records.pb`
  - Remaining blocker for full `sys.boot_completed=1`: `crosvm.exe` lacks `virgl_renderer`/`gfxstream` 3D GPU backend (`SurfaceFlinger` / `hwcomposer`).


## Stage 1 Breakthrough: Full Interactive Android 16 Boot on Windows `crosvm.exe` (2026-12-30)
- **Crosvm Fork**: `https://github.com/legendary-cookie/aether-crosvm-whpx` (`aether/v1.0-windows-whpx @ 306a3cf`)
  - Upstream fixes: `device_virtio_net/src/vhost_user/sys/windows.rs:165` (`is_some_and(Option::is_some)`), `devices/src/virtio/input/mod.rs:511-522` (pipe-close `event_source` removal), `third_party/libslirp-rs/src/context.rs` + `net_util/src/slirp/sys/windows/handler.rs` (loopback-only `AETHERDROID_CROSVM_ADB_HOST_PORT` forwarding).
  - Binary: `runtime/crosvm/crosvm.exe` (SHA-256 `EA814A4AAB4ACF47D2A5C6C5BE8043B9C1EBFFAA8DC847428016D4E19756D8C1`), built with `--no-default-features --features "whpx,balloon,gpu,gfxstream,audio,net,slirp,android-sparse,qcow,stats,pvclock"`.
- **Guest Target**: `aether_crosvm_x86_64` (Cuttlefish-native AOSP 16 QPR2, `aether-os/products/aether_crosvm_x86_64.mk`, `os_disk.img` 16592 MiB GPT with `frp`, `super`, `metadata`, `userdata`, `vbmeta*`).
- **Verified Stage 1 (`backend=2d` + Cuttlefish `pastel` guest SwiftShader)**:
  - `verify-no-hw-vulkan`: `blocked_hw=[]`
  - `sys.boot_completed=1`, `ro.build.fingerprint=AetherOS/aether_crosvm_x86_64/vsoc_x86_64_only:Baklava/BP4A.251205.006/eng.aether:userdebug/test-keys`
  - Running services: `netd`, `zygote64`, `android.hardware.graphics.composer3-service.ranchu`, `audioserver`, `surfaceflinger`, `adbd`, `system_server`, `webview_zygote`
  - Display & Network: `Physical size: 1280x720`, `inet 10.0.2.4/24 brd 10.0.2.255 scope global eth0`, ADB `127.0.0.1:5570`
  - App & Input: `SimpleCalculator.apk` installed & launched, `input keyevent` injected, screenshots captured (`v10_crosvm_aetheros_home.png`, `v10_crosvm_aetheros_app.png`)
  - Persistence & Clean Shutdown: `reboot -p` exited cleanly (`HasExited=True`); file `/data/local/tmp/aether_crosvm_persist.txt`, setting `screen_off_timeout=234567`, and `com.simplemobiletools.calculator` survived reboot.
- **Note on `backend=gfxstream` + Lavapipe**: `verify-no-hw-vulkan` passed (`sw=["libvulkan_lvp.dll"]`, `blocked_hw=[]`, `passed=true`); full `gfxstream` `sys.boot_completed=1` framework bring-up remains next.
