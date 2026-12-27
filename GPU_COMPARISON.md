# GPU_COMPARISON.md — Multi-Vendor Hardware GPU & Video Encoding Validation

## 1. Identical-FFmpeg 3-Vendor Hardware Video Encoding (AMD AMF vs. NVIDIA NVENC vs. Intel Quick Sync)
- **Identical Binary:** `ffmpeg version 9.1-full_build-www.gyan.dev` (same executable deployed via SCP to Gigabyte G5 KD and ASUS TP3407S and deleted immediately afterward: `Removed=True` / `TEMP_DIR_EXISTS=False`).
- **Identical Workload:** `testsrc2`, 300 frames (5 seconds @ 1920×1080 60 fps), target bitrate `8 Mbps`, null muxer.

| Hardware Target | GPU | Encoder | Status | Encode Time (300 frames) | Encoding FPS | Headroom vs. 1080p60 |
|---|---|---|---|---:|---:|---:|
| **Primary Workstation** | **AMD Radeon RX 9070 XT (16 GB)** | **`h264_amf`** | **PASS** | **`839 ms`** | **`357.7 fps`** | **5.96× real-time** |
| **Primary Workstation** | **AMD Radeon RX 9070 XT (16 GB)** | **`hevc_amf`** | **PASS** | **`625 ms`** | **`479.8 fps`** | **8.00× real-time** |
| **Gigabyte G5 KD** | **NVIDIA GeForce RTX 3060 Laptop** | **`h264_nvenc`** | **PASS** | **`3,422 ms`** | **`87.7 fps`** | **1.46× real-time** |
| **Gigabyte G5 KD** | **NVIDIA GeForce RTX 3060 Laptop** | **`hevc_nvenc`** | **PASS** | **`1,071 ms`** | **`280.0 fps`** | **4.67× real-time** |
| **ASUS TP3407S** | **Intel Arc 140V GPU (16 GB)** | **`h264_qsv`** | **PASS** | **`1,286 ms`** | **`233.3 fps`** | **3.89× real-time** |
| **ASUS TP3407S** | **Intel Arc 140V GPU (16 GB)** | **`hevc_qsv`** | **PASS** | **`1,164 ms`** | **`257.7 fps`** | **4.30× real-time** |
| **ASUS TP3407S** | **Intel Arc 140V GPU (16 GB)** | **`av1_qsv`** | **PASS** | **`1,116 ms`** | **`268.6 fps`** | **4.48× real-time** |

## 2. Live Android 14 Guest 3D Graphics Acceleration Proof
- **Vulkan (`adb shell cmd gpu vkjson`):** `vulkan_verified: true`, `device_name: "AMD Radeon RX 9070 XT"`, `vendor_id: 4098` (`0x1002`), `api_version: 4206592` (**Vulkan 1.3.0**).
- **OpenGL ES (`dumpsys SurfaceFlinger`):** `Android Emulator OpenGL ES Translator (AMD Radeon RX 9070 XT), OpenGL ES 3.1 (4.5.0 Core Profile Context 26.11.2.261114)`.
- **Real App `dumpsys gfxinfo` p50 Frame Times:** `17–21 ms` across `AetherLink`, `2048`, `ShatteredPixelDungeon` (OpenGL ES), `Termux`, `AnkiDroid`, and `VLC`.

## 3. Intel Lunar Lake Hardware Validation (ASUS TP3407S)
- **Verified Hardware:** `Intel Core Ultra 7 258V` (8C/8T) · `Intel Arc 140V GPU (16 GB)` (Driver `32.0.101.8860`, `vulkan-1.dll = True`) · `31.45 GB RAM` · Windows 11 Pro Build 26300.
- **Native WHPX Execution (`aetherdroid.exe whpx-test --iterations 5`):** `hypervisor_present = true`, `features_bits = 767`, `extended_vm_exits_bits = 32767`, **`median_create_boot_halt_ms = 1.09 ms`** (26 exits, `"AetherDroid WHPX Live OK"`).
- **Hardware Decode (1080p60 H.264, 300 frames):** `qsv = 201.8 fps` (`1,486 ms`), `d3d11va = 561.9 fps` (`533 ms`, **9.37× real-time**).
- **Clean-Room Cleanup:** `TEMP_DIR_EXISTS=False` (100% of temporary binaries deleted automatically in `finally`).
