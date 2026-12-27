# PHYSICAL_DEVICE_MATRIX.md — Complete Multi-Vendor Physical Lab Validation Matrix

> **Evidence Discipline:** Every entry below is directly measured on physical hardware across **AMD (Ryzen 7 9700X / RX 9070 XT)**, **Intel + NVIDIA (Core i5-11400H / RTX 3060)**, **Intel Lunar Lake + Arc (Core Ultra 7 258V / Arc 140V)**, **Samsung Galaxy S22 Ultra (Android 14 / arm64-v8a)**, and **TrueNAS SCALE**.

## 1. Verified Physical Hardware Fleet

| Machine | IP / Transport | OS | CPU / GPU / RAM | Virtualization & Video HW | Status |
|---|---|---|---|---|---|
| **Primary Workstation (`zl-main-desktop`)** | LAN `192.168.88.4` · TS `100.85.14.94` | Windows 11 Pro Build 26300 | AMD Ryzen 7 9700X · AMD Radeon RX 9070 XT · 31.12 GB | **WHPX (AMD-V): `0.68 ms`** (26 exits) · **AMD AMF (`h264_amf` `357.7 fps`, `hevc_amf` `479.8 fps`)** · Vulkan 1.3.0 (`cmd gpu vkjson`) | **Verified Live** |
| **Gigabyte G5 KD (`LAPTOP`)** | Wi-Fi `192.168.88.35` · TS `100.99.141.92` | Windows 11 Pro | 11th Gen Intel Core i5-11400H · **NVIDIA RTX 3060 Laptop GPU** · 15.78 GB | **WHPX (Intel VT-x): `0.81 ms`** (26 exits, `AetherDroid WHPX Live OK`) · **NVIDIA NVENC (`h264_nvenc` `87.7 fps`, `hevc_nvenc` `280.0 fps`)** · **NVDEC (`nvcuvid.dll` = True)** | **Verified Live via SSH** |
| **ASUS TP3407S (`LAPTOP-9O8VU7J2`)** | Wi-Fi `192.168.88.17:2222` · TS `100.111.133.91` | Windows 11 Pro Build 26300 | **Intel Core Ultra 7 258V** (8C/8T) · **Intel Arc 140V (16 GB)** · 31.45 GB | **WHPX (Intel Lunar Lake VT-x): `1.09 ms`** (26 exits, `AetherDroid WHPX Live OK`) · **Intel QSV (`h264_qsv` `233.3 fps`, `hevc_qsv` `257.7 fps`, `av1_qsv` `268.6 fps`)** · **Decode (`d3d11va` `561.9 fps`, `qsv` `201.8 fps`)** | **Verified Live via Portable SSH (Clean-Room)** |
| **Samsung Galaxy S22 Ultra (`SM-S908E`)** | USB `R5CT43RHBYV` · Wi-Fi `192.168.88.30` | Android 14 (API 34), `arm64-v8a`, `verifiedboot=green` | Snapdragon / Adreno | `AetherLink-debug.apk` launched in **`947 ms`**, `gfxinfo p50=32ms`, **0 crashes**, battery `79%→79%`, temp `29.1→29.2°C` | **Verified Live (USB + Wi-Fi)** |
| **TrueNAS SCALE (`truenas`)** | SSH `truenas` · TS `100.120.13.70` | Linux `6.12.15-production+truenas` x86_64 | NAS host | Read-only SSH **`486 ms`**, 0 modifications | **Verified Read-Only** |
| **Proxmox VE (`pve`)** | TS `100.115.148.44` | Linux | Optional hypervisor | Held untouched pending explicit authorization | **Untouched (Authorized-Only)** |

## 2. Multi-Machine Topology Measurements (Workstream 12)

| # | Topology | Status | Measured Metrics |
|---:|---|---|---|
| 1 | **Primary Workstation → S22 Ultra (USB)** | **Verified Live** | APK install `28.95 s`, launch **`947 ms`**, `gfxinfo p50=32ms`, **0 crashes**, `1440×3088` UI visually verified |
| 2 | **Primary Workstation ↔ S22 Ultra (Wi-Fi LAN)** | **Verified Live** | `192.168.88.4 → 192.168.88.30`: **10/10 replies**, **0% loss**, avg RTT **`49.4 ms`**, max `111 ms` |
| 3 | **Primary Workstation ↔ Gigabyte G5 KD (Tailscale SSH)** | **Verified Live** | `100.85.14.94 → 100.99.141.92`: **5/5 replies**, **0% loss**, avg RTT **`4.2 ms`** · SCP `6.48 MB` in **`884 ms` (`~58.7 Mbps`)** · Remote Intel VT-x WHPX **`0.81 ms`** · Temp dir cleanup **`Removed=True`** |
| 4 | **Primary Workstation ↔ ASUS TP3407S (LAN Portable SSH)** | **Verified Live (Clean-Room)** | `192.168.88.4 → 192.168.88.17:2222`: TCP RTT **`7.22 ms`** · SCP `223.48 MB` in **`5.179 s` (`361.95 Mbps`)** · Remote Intel Lunar Lake WHPX **`1.09 ms`** · Intel Arc 140V QSV (`h264_qsv` `233.3 fps`, `hevc_qsv` `257.7 fps`, `av1_qsv` `268.6 fps`) · Cleanup **`TEMP_DIR_EXISTS=False`** |
| 5 | **Primary Workstation → TrueNAS SCALE** | **Verified Read-Only** | SSH `BatchMode=yes` **`486 ms`** (`Linux 6.12.15-production+truenas`), 0 dataset/app changes |
| 6 | **Primary Workstation ↔ S22 Ultra (Mobile Data WAN)** | **Pending** | S22 Ultra currently in Airplane Mode + Wi-Fi |
| 7 | **Primary Workstation → Proxmox VE** | **Unauthorized / Held** | Zero connections made |

## 3. Identical-FFmpeg 3-Vendor Hardware Video Encoding Comparison (1080p60, 300 frames, 8 Mbps)
- **Primary Workstation (AMD Radeon RX 9070 XT):** `h264_amf = 357.7 fps` (`839 ms`), `hevc_amf = 479.8 fps` (`625 ms`).
- **Gigabyte G5 KD (NVIDIA GeForce RTX 3060 Laptop GPU):** `h264_nvenc = 87.7 fps` (`3,422 ms`), `hevc_nvenc = 280.0 fps` (`1,071 ms`).
- **ASUS TP3407S (Intel Arc 140V GPU 16 GB):** `h264_qsv = 233.3 fps` (`1,286 ms`), `hevc_qsv = 257.7 fps` (`1,164 ms`), `av1_qsv = 268.6 fps` (`1,116 ms`), hardware decode `d3d11va = 561.9 fps` (`533 ms`) / `qsv = 201.8 fps` (`1,486 ms`).
