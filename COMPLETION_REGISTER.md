# AetherDroid v1.0 Completion Register

8-stage tracking: `Missing` -> `Implemented` -> `Compiled` -> `Unit-tested` -> `Integrated` -> `Live-tested` -> `Independently verified` -> `Consumer-ready`.

| Workstream / Feature | Stage | Evidence & Notes |
| --- | --- | --- |
| **1. `crosvm` / WHPX Runtime** | `Live-tested` (kernel + block/net) | `runtime/crosvm/crosvm.exe run-mp` boots `AetherOS 16` `kernel-ranchu` + `ramdisk.img` + `system.img` (`ro=true,sparse=false`) + `userdata.img` on WHPX with `vhost-user` `virtio-blk` & `virtio-net` (`docs/CROSVM_WHPX_BOOT_EVIDENCE.md`). |
| **2. `AetherRuntime` (QEMU-WHPX Fallback)** | `Live-tested` | Boots `AetherOS 16`, SHM v2, VirtIO ballooning; `Driver Hold: true` active after `exit_code=1` on PID `16976` (requires user-approved RX 9070 XT window). |
| **3. AetherLink LAN Discovery & QR/URI Pairing** | `Integrated` + `Unit-tested` | Daemon UDP `47295` responder + `pairing_uri` (`f2cb440`); Desktop `AetherDroid.exe` QR code + `Copy URI`; Android `LanDiscovery.kt` + `PairingUri.kt` + `SavedHostsStore.kt` (`932ca6f`). |
| **4. AetherLink Physical Device Streaming** | `Live-tested` (USB/API) | Installed & launched on Samsung Galaxy S22 Ultra (`R5CT43RHBYV`); Wi-Fi TLS playback gated on optional TCP `47299` admin firewall rule. |
| **5. AetherDroid Desktop UI (`AetherDroid.exe`)** | `Compiled` + `Live-tested` | Native `egui`/`eframe` UI (`screenshots/v10_fresh_desktop_devices.png`), QR pairing panel, pending user visual sign-off. |
| **6. Aether Home (Android Launcher)** | `Unit-tested` + `Compiled` | Clipped 3rd icon row & duplicate dock categories fixed (`5d48d93`); `gradle testDebugUnitTest assembleDebug` PASS. |
| **7. Competitive Benchmark Harness** | `Integrated` | `scripts/run_competitive_benchmarks.py --mode dry-run` probes `AetherDroid`, `MuMuPlayer`, `LDPlayer` footprints and enforces `aether-lab.exe` `Driver Hold`. |
| **8. Public Binary Redistribution** | `Blocked` (Legal) | Distribution hold retained pending human legal review of licensing & corresponding-source package. |
