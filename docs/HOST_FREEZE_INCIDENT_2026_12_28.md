# Shared Host Stability Incident Report — Primary Workstation Desktop Freezes (2026-12-28)

**Document ID:** `AETHER-INC-2026-12-28`  
**Owner:** Agent 1 (Primary Runtime & Integration) — reconciled with independent forensics from Agent 4 (`QA-INC-2026-12-28`) and read-only audit logs from Agent 2 (`aetherdroid-v090-integration`)  
**Affected Host:** Primary Windows 11 Workstation — AMD Ryzen 7 9700X (8C/16T), AMD Radeon RX 9070 XT 16 GB, 32 GB DDR5 (31.12 GB usable), Windows 11 Pro `10.0.26300` (Build `26300`)  
**Status:** **OPEN / UNRESOLVED — UNATTENDED HARDWARE-VULKAN TESTING SUSPENDED**  
**Release Impact:** **HARD RELEASE BLOCKER.** Agent 4's independent `FAIL` verdict (`DEF-SEC-001` + host stability blocker `DEF-HOST-001` + 18 P1 findings) remains a production release gate across `v0.9.0`, `v0.9.1` (`5128ad7`), and all active branches. Public binary redistribution remains **BLOCKED** while licensing and host-stability gates are unresolved.

> **Epistemic Discipline Statement:** This report explicitly separates **(A) Verified Observed Facts**, **(B) Demonstrated Userspace Crash Mechanism**, **(C) Suspected / Strongly Correlated Host Freeze Triggers**, and **(D) Unproven Causal Mechanisms & Remaining Uncertainties**. Patched source code, clean builds, and passing unit tests do **not** constitute proof that the Windows whole-desktop freeze has been eliminated.

---

## 1. Freeze & Unclean Reboot Timestamps (2026-12-28, Local `+08:00` / UTC)

| Event | Local Time (`+08:00`) | UTC Time | Source | Observed Details |
|---|---|---|---|---|
| Pre-incident `crashpad_handler.exe` fault | `12:44:58 PM` | `04:44:58Z` | Windows `Application` Event `1000` | `crashpad_handler.exe` (`aether-runtime`) faulted with `Exception code: 0x80000003` (`STATUS_BREAKPOINT`, offset `0x78c5`, PID `0x4FF8`). |
| **Desktop Freeze #1 (User Reported)** | **`12:50:40 PM`** | **`04:50:40Z`** | User incident report + Windows `System` log | Complete desktop freeze during pre-mitigation `v0.9.0` (`449dc48`) host-Vulkan workloads. At `12:58:20 PM` (`User32 1074`), restart via `shutdown.exe` was attempted; `12:58:31 PM` `PickerHost.exe` delayed shutdown 5 s; **`12:58:36 PM` `RadeonSoftware.exe` delayed shutdown >10 s**; `12:58:49 PM` `explorer.exe` delayed shutdown >10 s. |
| Unclean Reboot #1 | `13:01:38–13:01:54 PM` | `05:01:38–05:01:54Z` | Windows `System` log | `13:01:46 PM` **`Kernel-Power 41` (Critical)**; `13:01:54 PM` **`EventLog 6008` (Error)** (*"The previous system shutdown at 12:23:25 PM on 12/28/2026 was unexpected"*); `13:05:58 PM` **`Service Control Manager 7009 / 7000`** (*"A timeout was reached (90000 milliseconds) while waiting for the AMD External Events Utility service to connect"*). Followed by user-initiated clean restart at `13:12:44 PM` (`StartMenuExperienceHost.exe` → `EventLog 6006`, booted `13:13:21 PM`). |
| **Desktop Freeze #2 (User Reported)** | **`14:30:14 PM`** | **`06:30:14Z`** | User incident report + Agent 2 & Agent 4 `audit.jsonl` | Complete desktop freeze. **No `Kernel-Power 41`, no `Display 4101` TDR, and no user-readable `LiveKernelReports` logged in `14:25–14:36 PM`.** **Exact-second cross-workspace overlap confirmed:** At `14:28:40.978 PM` (`06:28:40Z`) and `14:28:44.209 PM` (`06:28:44Z`), Agent 2 launched **2 concurrent unshielded host-Vulkan VMs** (`Master-720p`, `Follower-540p`); 3 seconds later at `14:28:47.595 PM` (`06:28:47Z`), Agent 4 launched a **3rd concurrent unshielded host-Vulkan VM** (`QA-AetherOS16-Isolated`, restarted `14:29:27.851`, `14:30:37.068`, `14:31:11.986`); and at **`14:30:14.874 PM` (`06:30:14.874Z`)** — matching the user-reported freeze timestamp to the second — Agent 2 executed `snapshot_create` on `Follower-540p` followed 1.46 s later (`14:30:16.335 PM`) by `snapshot_restore`. |
| Unclean Shutdown / Freeze #3 | `16:33:33 PM` (last heartbeat) → **`17:06:39 PM`** reboot | `08:33:33Z` → `09:06:39Z` | Windows `System` log + Agent 2 `s22u-live-test/audit.jsonl` | `17:06:39 PM` **`Kernel-Power 41` (Critical)**; `17:06:45 PM` **`EventLog 6008` (Error)** (*"The previous system shutdown at 4:33:33 PM on 12/28/2026 was unexpected"*). Occurred after Agent 1 merged `v0.9.1` (`5128ad7`) at `16:18:40 PM`. Agent 2 logged `s22u-live-test` (`AetherOS-S22U-Stream` on `aether_runtime`) at `17:00:13–17:00:14 PM` (`09:00:13Z`) from branch `feat/phase3-consumer-completion @ e7095fe` (which lacks `-GuestAngle` and `VK_LOADER_LAYERS_DISABLE=~implicit~` in source); the post-incident inventory at `17:03:12 PM` hashed the rebuilt `debug\aetherdroidd.exe` (`30642b709f9a3c80...`). |

---

## 2. Runtime Versions & Cross-Workspace Repository Revisions

| Workspace (Read-Only Inventory) | Agent Role | Branch & Commit | Runtime / Engine State at Incident Time |
|---|---|---|---|
| `scratch/aetherdroid` | Agent 1 (Primary) | `main @ 5128ad7` (`v0.9.1`, merged `16:18:40 PM`; prior `v0.9.0` was `449dc48` at `12:30:28 PM`) | `aether-runtime` rebuilt `13:34:46 PM` (`8164c2113b635f74e9cfda81ab61ddf56f418ca2`) with `#if defined(__linux__)` guard around `VulkanAllocateDeviceMemoryOnly`; `v0.9.1` added `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~`, but had **no** machine-wide coordinator and did **not** pin `VK_DRIVER_FILES` in software mode. |
| `scratch/aether-runtime` | Agent 1 | `main @ 8164c2113b635f74e9cfda81ab61ddf56f418ca2` | `BUILD_METADATA.json`: `aether-runtime` `0.9.0`, `emulator_revision: 37.2.10`, `qt_free_verified: true`, `headless_only: true`, `shm_fb_protocol: AETHER_SHM_FB_NAME/v2`, built `2026-12-28T05:35:32Z` (MSVC `19.50.35725`). |
| `scratch/aether-os` | Agent 1 | `main @ bd3c5728a424ad842a19d590e16cf5e4b5fe2ce6` | Custom source-built AOSP 16 QPR2 (`AetherOS 16`), Digitalis ARM64 native bridge. |
| `scratch/aetherdroid-v090-integration` | Agent 2 | `feat/phase3-consumer-completion @ e7095fe` | Forked off pre-mitigation `v0.9.0` (source lacks `-GuestAngle`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, and coordinator locking). Post-incident binary inventory hashed `cargo-target\debug\aetherdroidd.exe` rebuilt at `17:03:12 PM` (note: that mtime postdates Freeze #2 at `14:30:14 PM`, so exact Freeze #2 executable bytes are inferred from branch `e7095fe` rather than directly hashed at `14:30`). |
| `scratch/aetherdroid-parallel` | Agent 2 (earlier) | `feature/parallel-research-integration @ d8312ce` | Pre-mitigation branch snapshot. |
| `scratch/aetherdroid-qa-lab` | Agent 4 (Independent QA) | `qa/independent-release-validation @ 7d62105` (audited `aetherdroid @ 449dc48`, `aether-runtime @ 3607a57`) | Audited unpatched `v0.9.0` (`449dc48`) source lacking `-GuestAngle`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, and coordinator locking; post-incident inventory hashed `cargo-target\release\aetherdroidd.exe` (`4680f9db...`, mtime `17:04:12 PM`, postdating Freeze #2) which is now quarantined by both Agent 4's `qa_safety_guard.py` and `crates/aetherdroid-lab/runtime-manifest.json`. |

---

## 3. Exact Binary SHA-256 Checksums (Full 64-Character Digests)

### 3.1 Approved Post-Mitigation Runtime Binaries (`scratch/aetherdroid/runtime/aether-runtime`)

| Binary | Size (Bytes) | Modified (`+08:00`) | Full SHA-256 | Classification |
|---|---:|---|---|---|
| `qemu\windows-x86_64\aether-vm-x86_64.exe` | 57,585,152 | `2026-12-28 13:34:46` | `6b4f15ffa0f4c22f439efdff7c2bcec90ea1b1316dd0b90533b45ec39478d8fb` | Approved runtime (post-Freeze #1) |
| `lib64\libgfxstream_backend.dll` | 23,678,464 | `2026-12-28 13:33:27` | `b66e5570dfc74649edda90eaf9ef1548dd08538aaae31541d02d1c1f42f32527` | Approved runtime (post-Freeze #1 Linux-guard patch) |
| `aether-qemu-img.exe` | 1,623,552 | `2026-12-28 13:33:13` | `3f013a42769817e248e79d4dfa0a653ac568592e9ed13a7e0f07093aa83240ae` | Approved runtime |
| `lib64\vulkan\vulkan-1.dll` | 770,560 | `2026-12-28 05:04:36` | `bd930cb6aeba6eadb4417413c2760b4d45697400b68fef182510389976d7baad` | Bundled Vulkan Loader (Dev Build) |
| `lib64\vulkan\libvulkan_lvp.dll` | 50,696,704 | `2026-12-28 05:04:37` | `dc2377b3cdc44c06e697329bbba71ce2df014828940e7c8419d7555f98193221` | Bundled Mesa Lavapipe SW Vulkan `1.4.318` |
| `lib64\vulkan\lvp_icd.json` | 136 | `2026-12-28 05:04:36` | `86fca984943cbc73b18c7a3ede313e9791b5b62f3f8c434e09345fc782c59d4c` | Lavapipe ICD manifest |
| `lib64\vulkan\vk_swiftshader.dll` | 23,795,712 | `2026-12-28 05:04:37` | `00763c46935be93f44f4a328a6f3359b48335abb06dda025b57c49b85a780afb` | Bundled SwiftShader SW Vulkan `1.0.5` |
| `lib64\vulkan\vk_swiftshader_icd.json` | 132 | `2026-12-28 05:04:36` | `a3749d1edd6f36d06920d6c35eab292c99b90a79b39a98250896d15ff3ce0b1c` | SwiftShader ICD manifest |

### 3.2 Pre-Coordinator & Stale / Quarantined Executables Identified Across Workspaces

| Binary & Relative Path | Size (Bytes) | Modified (`+08:00`) | Full SHA-256 | Safety Classification |
|---|---:|---|---|---|
| `aetherdroid\target\release\aetherdroidd.exe` (`v0.9.1` pre-coordinator) | 6,609,408 | `2026-12-28 16:14:32` | `a5d4f71de1124faa95f635cc45710086a11989b2bbea99779296bc5eae5ab6f3` | **Superseded** (had `-GuestAngle` + layer shield, but **no** coordinator & no SW ICD pinning) |
| `aetherdroid\target\release\AetherDroid.exe` (`v0.9.1` pre-coordinator) | 8,271,360 | `2026-12-28 15:12:38` | `fa9a36c004197d2d2e5b9401f9b6aab1f6d886a25cc65a655252cf625dbea0fe` | **Superseded** (no coordinator / emergency-stop awareness) |
| `aether-runtime-src\build\libgfxstream_backend.dll` | 23,678,464 | `2026-12-28 12:07:47` | `69996f57d48c216cb4e8a89a254705f0fabfce6fc9286a9a768d7ccb2b2716b6` | **STALE / QUARANTINED** (pre-Freeze #1 build) |
| `aetherdroid-v090-integration\cargo-target\debug\aetherdroidd.exe` | 27,387,904 | `2026-12-28 17:03:12` | `30642b709f9a3c8019448ac82965b1f7a0fa2a1d2e514115df73a60e5c322ecc` | **STALE / QUARANTINED** (post-Freeze #2 inventory of Agent 2 `e7095fe` — source lacks `-GuestAngle`, layer shield, coordinator) |
| `aetherdroid-qa-lab\cargo-target\release\aetherdroidd.exe` | 6,351,360 | `2026-12-28 17:04:12` | `4680f9db6a376e06ff07f27fa5d8f73c25469a5e90fe6351f20198647b0ea94c` | **STALE / QUARANTINED** (post-Freeze #2 inventory of Agent 4 `v0.9.0` — source lacks `-GuestAngle`, layer shield, coordinator) |
| `aetherdroid-qa-lab\cargo-target\release\AetherDroid.exe` | 8,483,840 | `2026-12-28 14:22:31` | `b8bfa0a2b01a37b3d2a73e1e094ce3446b7e25e0061c70f31637c31a48ec9bbf` | **STALE / QUARANTINED** (Agent 4 `v0.9.0` GUI) |
| `aetherdroid\runtime\android-sdk\emulator\lib64\libgfxstream_backend.dll` | 23,060,120 | `2026-12-27 21:29:13` | `4769b6be73db471ccee75bfad2a5590d86991d836258eaf383ea2ffe99757238` | **STALE / QUARANTINED** (Google SDK prebuilt copy) |
| `aetherdroid\dist\aetherdroid-0.1.0-windows-x86_64\bin\aetherdroidd.exe` | 2,810,368 | `2026-12-27 21:14:01` | `b055bbf385b0ffa2ec3a5f5d0528a40d3b74b2f8fe8c9241f1dbc8b15b732b0b` | **STALE / QUARANTINED** (`v0.1.0` archive) |
| `aetherdroid\dist\aetherdroid-0.2.0-windows-x86_64\bin\aetherdroidd.exe` | 3,353,088 | `2026-12-27 21:33:17` | `353d14c4af36fa53cf8ebc1736934abf3c916b8b201f60222a81c78dfbbba91c` | **STALE / QUARANTINED** (`v0.2.0` archive) |
| `aetherdroid\dist\aetherdroid-0.3.0-windows-x86_64\bin\aetherdroidd.exe` | 3,466,240 | `2026-12-27 21:48:34` | `1cd2b5939ab6d957d43cd640befb8f424c2b8919bc75d08bea1601689c8eb9ba` | **STALE / QUARANTINED** (`v0.3.0` archive) |
| `aetherdroid\dist\aetherdroid-0.4.0-windows-x86_64\bin\aetherdroidd.exe` | 3,529,216 | `2026-12-27 22:05:29` | `428ecff1da7d8e3351e75aa05accd93deb6296dc2c8b6dbd4d7d019a4b873c91` | **STALE / QUARANTINED** (`v0.4.0` archive) |

---

## 4. Process Trees, Concurrent Workloads & Snapshot Operations

### 4.1 Freeze #1 Window (`12:44–13:01 PM`)
- **Active workload:** Agent 1 pre-mitigation `v0.9.0` (`449dc48`) single- and multi-app compatibility tests running `aether-vm-x86_64.exe` with `-gpu host` and default `GuestAngle = on` (`advancedFeatures.ini`) before the `13:34:46` runtime rebuild.
- **Process fault:** `crashpad_handler.exe` (spawned by `aether-vm-x86_64.exe` on abort) hit `0x80000003` at `12:44:58 PM`.
- **Host UI hang during recovery:** `RadeonSoftware.exe` hung >10 s (`12:58:36 PM`) and `explorer.exe` hung >10 s (`12:58:49 PM`) during `shutdown.exe` restart attempt; hard reboot logged `Kernel-Power 41` (`13:01:46 PM`) and `AMD External Events Utility` 90 s startup timeout (`13:05:58 PM`).

### 4.2 Freeze #2 Window (`14:26–14:35 PM`) — Verified Cross-Workspace Collision
```text
Workstation (RX 9070 XT 16 GB — ONE shared physical GPU)
├── Agent 2 (scratch/aetherdroid-v090-integration/phase3-live-qa)
│   └── debug/aetherdroidd.exe [STALE: no -GuestAngle, no layer shield, no coordinator]
│       ├── 14:28:40.978 PM: instance_start Master-720p   -> aether-vm-x86_64.exe (-gpu host, GuestAngle=on)
│       ├── 14:28:44.209 PM: instance_start Follower-540p -> aether-vm-x86_64.exe (-gpu host, GuestAngle=on)
│       ├── 14:30:14.874 PM: snapshot_create Follower-540p   <-- EXACT SECOND OF REPORTED FREEZE #2
│       └── 14:30:16.335 PM: snapshot_restore Follower-540p
└── Agent 4 (scratch/aetherdroid-qa-lab)
    └── release/aetherdroidd.exe [STALE v0.9.0: no -GuestAngle, no layer shield, no coordinator]
        └── 14:28:47.595 PM: instance_start QA-AetherOS16-Isolated -> aether-vm-x86_64.exe (-gpu host, GuestAngle=on)
            ├── 14:29:27.851 PM: restart during 2048/MuPDF repro
            ├── 14:30:37.068 PM: restart during crash repro
            ├── 14:31:11.986 PM: restart during crash repro
            └── 14:31:07–14:56:44 PM: 18 logged vm_crash_*.log host-Vulkan exits
```

### 4.3 Freeze #3 / Unexpected Shutdown Window (`16:33–17:06 PM`)
- `EventLog 6008` recorded the last EventLog heartbeat before unexpected shutdown at `16:33:33 PM`; reboot completed `17:06:31 PM` (`Kernel-Power 41` at `17:06:39 PM`).
- At `17:00:12–17:00:14 PM`, Agent 2's `s22u-live-test` started `AetherOS-S22U-Stream` (`aether_runtime`, `aetherlink_config enabled=true, desktop=true`) from a stale `debug\aetherdroidd.exe` without `-GuestAngle` or `VK_LOADER_LAYERS_DISABLE=~implicit~`.
- **Active Post-Reboot User Gaming (Observed `17:32 PM`):** `RobloxPlayerBeta.exe` (PID `18480`, started `17:07:52 PM`, `2330.9 MB` WS) + `MuMuPlayerRemote*` background services (`4976`, `5108`, `6080`). **Zero `aether*` VMs or daemons running; zero user processes touched.**

---

## 5. VM Launch Arguments & Source-Verified Graphics Configuration

### 5.1 Pre-Mitigation Launch Arguments (`v0.9.0` `449dc48`, Agent 2 `e7095fe`, Agent 4 `4680f9db`)
- `-gpu host` (or `-gpu angle_indirect`, which `main-emugl.cpp:74-87` rejects as invalid and silently falls back to `auto` → `host`!).
- `-feature VulkanBatchedDescriptorSetUpdate,-EncryptUserData` (omitted `-GuestAngle`, leaving `GuestAngle = on` from `advancedFeatures.ini`).
- **Did NOT set `VK_LOADER_LAYERS_DISABLE=~implicit~`** in parent process env, allowing all 5 registered desktop implicit layers to attach during early Vulkan loader probing.

### 5.2 Source-Level Audit of `aether-runtime 37.2.10` Graphics Paths (Verified in `aether-runtime-src`)
1. **`-GuestAngle` Feature Name (`FeatureControlDefGuest.h:81`):** Confirmed exact feature ID `Feature: 'GuestAngle' (102)`. Runtime logs (`%TEMP%\aether_trial_host_NoGuestAngle_WITH_SHM.log`) confirmed:
   - `INFO | Feature 'GuestAngle' (102) is overridden to 'disabled'`
   - `INFO | emuglConfig_init: vulkan_mode_selected:host gles_mode_selected:host`
2. **Invalid `-gpu angle_indirect` Bug Discovered (`main-emugl.cpp:36-87`):**
   - `allowedOptions = {"auto", "host", "lavapipe", "swiftshader", "swangle", "software"}` (with legacy aliases `swiftshader_indirect → swiftshader` and `swangle_indirect → swangle`).
   - Passing `-gpu angle_indirect` (previously emitted by `aether_runtime.rs:1665` and `lib.rs:701` for `GraphicsBackend::Angle`) prints `Selected GPU option 'angle_indirect' is not valid, switching to 'auto' mode` and silently falls back to **hardware Vulkan (`host`)**!
3. **Vulkan Loader Implicit Layer Support (`vulkan-1.dll` + `vulkan_dispatch.cpp:446-466`):**
   - **System32 loader:** `C:\Windows\System32\vulkan-1.dll` is **`1.4.363.0`** (supports `VK_LOADER_LAYERS_DISABLE=~implicit~` since Vulkan Loader `1.3.234`).
   - **Bundled runtime loader:** `runtime/aether-runtime/lib64/vulkan/vulkan-1.dll` (SHA-256 `bd930cb6aeba6ead...`, pinned in `crates/aetherdroid-lab/runtime-manifest.json`, PE `FileDescription: 1.4.344.Dev Build`) contains both `VK_LOADER_LAYERS_DISABLE` and `~implicit~` strings and is placed ahead of System32 on the child `PATH` (`aether_runtime.rs`).
   - Centralized `resolve_graphics_launch_plan` now validates **both** System32 `vulkan-1.dll` and the pinned bundled `lib64/vulkan/vulkan-1.dll` against `>= 1.3.234` for hardware Vulkan launches. In `SafeSoftwareQa`, software rendering relies on pinned `VK_DRIVER_FILES`/`VK_ICD_FILENAMES`/`ANDROID_EMU_VK_ICD` + per-layer disable variables even if a host System32 loader were below `1.3.234`, and records that fallback explicitly in `GraphicsLaunchPlan.notes`.
   - `libgfxstream_backend.dll` (`vulkan_dispatch.cpp:447`) auto-sets `VK_LOADER_LAYERS_DISABLE=~implicit~` inside `VulkanDispatchImpl::initialize()`, and setting it in the parent Rust process before `spawn()` also shields early `emuglConfig_get_vulkan_hardware_gpu_support_info()` loader initialization inside `aether-vm-x86_64.exe`.
4. **Software Rendering Isolation Path (`emugl_config.cpp:1148-1325`, `vulkan_dispatch.cpp:95-145`):**
   - `-gpu lavapipe` sets `kFeature_ForceLavapipe` → `ANDROID_EMU_VK_ICD=lavapipe` → `vulkan_dispatch.cpp` loads `lib64/vulkan/lvp_icd.json` (`libvulkan_lvp.dll`, Mesa Lavapipe Vulkan `1.4.318`) + SwiftShader GLES (`lib64/gles_swiftshader`).
   - **Gap found in `v0.9.1` (`5128ad7`):** `aether_runtime.rs` did NOT pin `VK_DRIVER_FILES` / `VK_ICD_FILENAMES` / `ANDROID_EMU_VK_ICD` in software mode and did NOT inspect loaded process DLLs post-spawn to prove `amdvlk64.dll` was unloaded.

---

## 6. GPU Driver, Display Adapters & Vulkan Configuration

| Component | Exact Observed Value | Notes |
|---|---|---|
| Primary GPU | `AMD Radeon RX 9070 XT` (16 GB VRAM, Vendor `0x1002`) | Driver **`32.0.32031.5009`** (`2026-12-13`), Adrenalin `26.12.1 (LLPC)`, Vulkan API `1.4.344` / `1.4.367` (`Driver Version 2.0.424`), Status: `OK`. |
| Integrated GPU | `AMD Radeon(TM) Graphics` | Driver `32.0.21045.35002` (`2026-12-10`), **Status: `Error`** in `Win32_VideoController` (uncontrolled host variable; NOT modified). |
| Virtual Display Adapter | `MuMuPlayer Virtual Display Adapter` | Driver `22.3.52.447` (`2026-08-19`), Status: `OK`. |
| System Vulkan Loader | `C:\Windows\System32\vulkan-1.dll` | Version **`1.4.363.0`** (SHA-256 prefix `a239276648daa240`). |
| Active Global `VK_*` Env Vars | None (empty) | Verified read-only; NOT modified. |
| Registered Implicit Vulkan Layers (5) | **HKLM:** `SteamOverlayVulkanLayer64.json`, `SteamFossilizeVulkanLayer64.json`, `EOSOverlayVkLayer-Win64.json`<br>**HKCU:** `C:\ProgramData\obs-studio-hook\we-obs-vulkan64.json`, `we-obs-vulkan32.json` | All 5 are **registered and enabled (`DWORD = 0`)** in the Windows registry, making them eligible for attachment to unshielded Vulkan instances; actual per-process attachment of all 5 during Freezes #1–#3 was **not** directly captured via `VK_LOADER_DEBUG=layer` or process module dumps. |
| `C:\WINDOWS\LiveKernelReports\WATCHDOG` | `Access is denied` under standard user permissions | Not escalated per safety rules; kernel TDR/watchdog dumps were not accessible for inspection. |

---

## 7. Relevant Windows Event Logs & Runtime Logs

- **Windows Event Log Highlights (`2026-12-28`, local `+08:00`):**
  - `12:44:58 PM` `Application / Application Error (1000)`: `crashpad_handler.exe` exception `0x80000003` (`STATUS_BREAKPOINT`).
  - `12:58:20 PM` `System / User32 (1074)`: restart via `shutdown.exe`.
  - `12:58:31 PM` / `12:58:36 PM` / `12:58:49 PM` `System / winsrvext (100)`: shutdown delays >5–10 s by `PickerHost.exe`, **`RadeonSoftware.exe`**, and **`explorer.exe`**.
  - `13:01:46 PM` `System / Kernel-Power (41)` (Critical) & `13:01:54 PM` `System / EventLog (6008)` (Error, last heartbeat `12:23:25 PM`).
  - `13:05:58 PM` `System / Service Control Manager (7009 & 7000)`: **`AMD External Events Utility`** failed to connect within 90,000 ms.
  - `17:06:39 PM` `System / Kernel-Power (41)` (Critical) & `17:06:45 PM` `System / EventLog (6008)` (Error, last heartbeat `4:33:33 PM`).
- **Runtime Log Highlights:**
  - `aetherdroid-qa-lab/evidence/logs/vm_crash_2048-OpenSource.apk.log`: `Graphics Adapter AMD Radeon RX 9070 XT`, `Graphics API Version Vulkan 1.4.344, 26.12.1 (LLPC)`, `androidboot.hardwareegl=angle`, `androidboot.debug.renderengine.backend=skiavkthreaded`, multiple rapid `Created VkInstance` / `Created VkDevice` for `surfaceflinger` and `android framework`, followed by sudden host VM termination (`18/109` apps on unpatched `v0.9.0`).
  - `%TEMP%\aether_trial_host_GuestAngle_NO_SHM.log` vs `%TEMP%\aether_trial_host_NoGuestAngle_WITH_SHM.log` (`13:07–13:08 PM`): verified `Feature 'GuestAngle' (102)` override behavior on `aether-vm-x86_64.exe`.

---

## 8. Causal Classification — Demonstrated vs. Suspected vs. Unproven

| Finding | Classification | Justification |
|---|---|---|
| Host VM userspace `VK_ERROR_DEVICE_LOST` / `ucrtbase!abort` in `VkEmulation::readColorBufferToBytesLocked` (`vk_common_operations.cpp:3607`) under `-gpu host` + `GuestAngle=on` on AMD RX 9070 XT | **Demonstrated Userspace Mechanism** | Directly observed in `dbghelp` `StackWalk64` crash traces (`V09X_COMPAT_FAILURE_ROOT_CAUSES.md`) and independently reproduced across 18/109 apps by Agent 4 on unpatched `v0.9.0`. |
| Uncoordinated concurrent host-Vulkan VMs across stale agent workspaces + snapshot teardown + active implicit Vulkan overlay layers + AMD driver `32.0.32031.5009` causing whole-desktop Windows freezes (`12:50:40`, `14:30:14`, `16:33:33`) | **Suspected / Strongly Correlated Trigger (NOT Proven Causal Mechanism)** | Exact-second overlap at `14:30:14.874` (`snapshot_create` while 3 unshielded host-Vulkan VMs ran across Agents 2 & 4), `RadeonSoftware.exe` >10 s hang at `12:58:36`, and `AMD External Events Utility` 90 s timeout at `13:05:58`. **However**, no kernel minidump / `WATCHDOG` report / `Display 4101` TDR event was readable, Freeze #3's `16:33:33` heartbeat occurred after `v0.9.1` merged (while stale Agent 2/4 binaries still existed), and the secondary `AMD Radeon(TM) Graphics` adapter is in `Status: Error`. |
| Whether `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~` alone completely prevents Windows whole-desktop freezes | **UNPROVEN** | Must NOT be claimed fixed until verified in an explicit user-approved single-instance controlled hardware test window under the machine-wide `Aether Lab Coordinator`. |

---

## 9. Applied Mitigations & Verification Status

### 9.1 Mitigations Implemented on `feat/host-safety-lab-coordinator` (Agent 1)
1. **Suspended all unattended hardware-Vulkan, concurrent-VM, and snapshot stress tests** on the primary workstation.
2. **Implemented Machine-Wide `Aether Lab Coordinator` (`crates/aetherdroid-lab` + `aether-lab.exe`):**
   - Single OS-authoritative machine-wide coordination directory resolved via Win32 `SHGetKnownFolderPath(FOLDERID_ProgramData)` (`C:\ProgramData\aetherdroid\lab-coordinator`, verified non-reparse/non-symlink, ignoring `PROGRAMDATA`/`LOCALAPPDATA` process environment variables; isolated temp directories restricted to `#[cfg(test)]`) with Win32 `LockFileEx` cross-process locking (fail-closed on unsupported OSes), atomic `ReplaceFileW` `state.json` (`schema_version = 2` with full lease/reservation/snapshot invariant checks), and append-only `sessions.jsonl`. LocalAppData sentinel resolution propagates errors fail-closed and rejects symlink/reparse intermediate directories (`R3-P1-01`).
   - Immutable compile-time manifest integrity floor (`crates/aetherdroid-lab/runtime-manifest.json`): external synced manifests must match exact SHA-256 digests for every mandatory pinned runtime file (`aether-vm-x86_64.exe`, `libgfxstream_backend.dll`, `aether-qemu-img.exe`, `lib64/vulkan/vulkan-1.dll`, Lavapipe/SwiftShader ICDs), preserve the monotonic loader version floor, and union quarantined stale binary digests. Fallback backends (`AospSdkCompatibility`, `QemuWhpx`) are disabled in all QA modes and verified strictly against their own canonical executable/sibling directory layout via fallible `symlink_metadata` in consumer mode.
   - Atomic single-lock two-phase `Pending -> Committed` VM admission + thread resume: VMs spawn `CREATE_SUSPENDED`, attach to a Windows Job Object, and inside ONE `coordinator.lock` critical section verify `owner_token` SHA-256, exact parent-child ownership (`query_process_parent_pid == owner_pid` and `child_filetime >= owner_filetime`), no duplicate PID attachment across leases, exact image path + SHA-256, and ALL mutable gates (emergency stop, gaming, driver hold, approval window + concurrency ceiling, symmetric mode compatibility, reciprocal tokenized primary GPU reservation, snapshot exclusion, untracked Aether VMs excluding only the verified suspended candidate, third-party emulators) immediately before calling `resume_suspended_process(pid)` (checking actual `ResumeThread` return value and suspension-count transition, marking `CleanupRequired` and propagating persistence errors on failure) while still holding `coordinator.lock`. External CLI `acquire-vm` / `reserve-hw` restrict `--owner-pid` strictly to the exact verified direct parent process of the CLI (`verify_direct_parent_process`).
   - Symmetric multi-mode GPU exclusion matrix across all 4 modes, reciprocal tokenized `primary-rx9070xt` hardware reservations (blocking ALL unauthenticated hardware/software VMs and snapshots, with readiness verification restricted strictly to hardware QA modes), untracked live emulator detection, third-party emulator contention checks during HW-Vulkan QA, and active user gaming detection (`RobloxPlayerBeta.exe`, Steam/Epic/Riot/AAA titles).
   - Bidirectional VM <-> snapshot exclusion using canonical instance IDs, covering disk snapshot create/restore, full-lifetime transactional Quickboot mode transitions (`QuickbootTransitionTxn` holds its coordinator snapshot lease from BEFORE the first mutating rename/recovery until AFTER `commit()` or `rollback()`/`Drop` finishes), daemon-backed protected `POST /api/v1/instances/{id}/quickboot/reset`, and Quickboot shutdown-time saves (strictly requiring a `Committed` owning VM lease with complete live identity, matching `policy_mode`, and `quickboot_enabled == true`, falling back to non-Quickboot Job Object termination during gaming or `EMERGENCY_STOP`). Native WHPX self-test and `WhpxNative` starts are also gated by `EMERGENCY_STOP`.
   - Read-only Windows Event Log driver/freeze scanner (`Kernel-Power 41`, `EventLog 6008`, `Display 4101`, `SCM 7009` AMD External Events, `BugCheck 1001`): runs explicitly via `aether-lab check-driver-events --arm-hold` **and** automatically during HW-Vulkan QA admission whenever the last authoritative 24-hour scan is stale (>15 min). Short diagnostic scans (`< 24h`) may arm/escalate on findings but cannot clear active holds or refresh the 24-hour admission scan timestamp. Acknowledgements expire strictly on `acknowledged_until_utc` and are immediately invalidated by any newer incident timestamp.
   - Machine-wide `EMERGENCY_STOP` kill-switch (OS-resolved `ProgramData` + `LocalAppData` + coordinator sentinels and `state.json`): blocks all new VM admissions, pre-resume commits, snapshot/Quickboot operations, and native WHPX execution fail-closed. *Scope limitation:* arming `emergency-stop` persists an admission/commit block and writes sentinel files; it does not itself terminate already-running VMs without explicit daemon `/stop` or `aether-lab cleanup-owned`.
   - Owned-process cleanup (`cleanup-owned --lease-id ... --owner-token ...`): requires valid `owner_token`, opens a single Win32 process handle (`OpenProcess`), verifies exact 64-bit `FILETIME` creation timestamp + canonical full image path + approved VM executable basename + non-gaming check on **that same handle** before `TerminateProcess` + `WaitForSingleObject`, and refuses uncertain/recycled identities (retaining `CleanupRequired` rather than releasing live leases). `RunningAospInstance::drop` terminates only owned child/Job Object handles and never sends serial-addressed `adb emu kill`.
3. **Centralized Runtime Graphics Compatibility Policy (`GraphicsPolicyMode`):**
   - Four distinct modes: `SafeSoftwareQa`, `SingleInstanceHardwareTest`, `ApprovedMultiInstanceHardwareTest`, `NormalConsumerGaming`.
   - Policy-controlled feature stems (`GuestAngle`, `VulkanBatchedDescriptorSetUpdate`, `VulkanSnapshots`, `EncryptUserData`, `ForceLavapipe`, `ForceSwiftshader`) are reserved exclusively for the policy resolver.
   - Fixed invalid `-gpu angle_indirect` mapping across `RunningAetherInstance` and `RunningAospInstance`.
   - In `SafeSoftwareQa`: forces `-gpu lavapipe` (fallback `swiftshader`), pins `ANDROID_EMU_VK_ICD=lavapipe`, `VK_DRIVER_FILES` & `VK_ICD_FILENAMES` to `lib64\vulkan\lvp_icd.json`, sets `VK_LOADER_LAYERS_DISABLE=~implicit~` + per-layer disable vars, and runs an independent hard-deadline 45-second OS watchdog thread inside `RunningAetherInstance` (deadline anchored at resume, retaining an owned `Arc<ProcessJobObject>` so coordinator/manifest uncertainty still fails closed and terminates the VM, using atomic single-lock `trigger_emergency_stop_if_committed_lease` to eliminate stale-watchdog races, and keeping the watchdog armed until `stop()` confirms process exit). External CLI `attach-vm-pid` enforces software DLL auditing automatically for `SafeSoftwareQa` leases. *Limitation:* Toolhelp32 module inspection samples at spawn and on 500 ms intervals up to 45 s rather than hooking transient kernel DLL loads via ETW; if a blocked ICD were transiently loaded and unloaded between samples, Toolhelp32 alone would not observe it.
   - Preserves hardware Vulkan acceleration in `NormalConsumerGaming` (with `-GuestAngle`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, verified System32 + bundled Vulkan loaders `>= 1.3.234`, and runtime checksum verification).
4. **Fail-Closed Wiring Across All Entrypoints:** Integrated into `aetherdroid-backend`, `aetherdroid-daemon` (dedicated protocol-v2 `POST /api/v1/lab/instances/{id}/start` & daemon-backed atomic `POST /api/v1/lab/instances/{id}/adopt` unavailable on legacy daemons, protected `POST /api/v1/instances/{id}/quickboot/reset`, single-guard policy-preserving `/restart` & `/batch/restart` propagating stop failures, HTTP 423 per-instance `results`, `/api/v1/lab/status` `protocol_version: 2`, WHPX emergency-stop gate), `aetherdroid-gui` (starts unverified until live OS PID + SHA-256 + `protocol_version >= 2` handshake succeeds, `CREATE_SUSPENDED` autostart verification, invalidates trust on disconnect, centralized `is_guarded_lifecycle_endpoint` including `/api/v1/whpx/selftest`, revalidates OS identity immediately before guarded lifecycle POSTs, surfaces mixed batch failures), and all 7 `scripts/run_v09*.ps1` harnesses via `scripts/AetherLabCoordinator.psm1` (mandatory daemon handshake, dedicated protocol-v2 start & atomic adopt endpoints, tokenized `primary-rx9070xt` revalidation inside immediate `try/finally`, exact Win32 `(ProcessId, CreationDate, ExecutablePath)` competitor index-0 ownership binding with verified exit status, zero raw `Stop-Process` calls).

### 9.2 Verification Status (Honest & Explicitly Separated by Evidence Type)
- **Verified — Synthetic Unit Tests (`crates/aetherdroid-lab` + workspace `cargo test`):**
  - Real `SyntheticHostProbe` unit tests in `crates/aetherdroid-lab/src/coordinator.rs`, `manifest.rs`, `graphics_policy.rs`, and `aetherdroid-gui/src/main.rs`:
    - Full 4-mode symmetric compatibility matrix covering both forbidden pairs in both orders AND permitted concurrent pairs (`ApprovedMultiInstanceHardwareTest + ApprovedMultiInstanceHardwareTest`, `NormalConsumerGaming + NormalConsumerGaming`, and `SafeSoftwareQa` software concurrency ceiling).
    - Primary GPU (`primary-rx9070xt`) reservation token authentication: positive VM reuse with exact token, negative rejection for missing/wrong token (both hardware AND software VMs) and concurrent snapshots, and negative rejection of non-HW-QA modes (`NormalConsumerGaming`, `SafeSoftwareQa`) in `verify_hardware_reservation_and_hw_ready`.
    - Bidirectional VM <-> snapshot exclusion and Quickboot shutdown save authentication: positive ONLY on `Committed` lease with `quickboot_enabled == true`, matching token, instance ID, and policy; negative rejection for `Pending` phase, missing token, wrong token, wrong instance ID, wrong policy, and pre-launch flatten after commit.
    - Daemon-backed `verify_committed_vm_lease` adoption (positive live match; negative dead/mismatched PID) and atomic `trigger_emergency_stop_if_committed_lease` (positive active committed match; no-op on wrong PID or post-release stale watchdog).
    - Commit-lock revalidation rejecting an untracked Aether VM appearing between `Pending` and `Commit`, simulated `ResumeThread` failure transitioning lease to `CleanupRequired` and returning `Err`, and simulated `FOLDERID_LocalAppData` failure failing closed.
    - Host CPU & pending uncommitted RAM budget enforcement, short diagnostic driver scan non-clearing, driver-hold TTL expiry & newer-incident invalidation, fallback backend QA rejection (`AospSdkCompatibility` + `QemuWhpx`), external manifest pinned-digest immutability, reserved policy feature rejection, state invariant validation for incomplete committed leases, `EMERGENCY_STOP` blocking VM + WHPX gates, and GUI `is_guarded_lifecycle_endpoint` coverage including `/api/v1/whpx/selftest`.
    - *Note:* Live suspended-child OS commit-and-resume of a real `aether-vm-x86_64.exe` process was NOT exercised in unit tests while user gaming is active.
- **Verified — Live Zero-VM Host Probes & Ephemeral Daemon E2E on Primary Workstation (Zero VMs Launched):**
  - `aether-lab sync-manifest` -> `C:\ProgramData\aetherdroid\lab-coordinator\approved_runtimes.json`.
  - `aether-lab check-binaries` against live release `aetherdroidd.exe` (PASS) and quarantined Agent 4 `4680f9db...` daemon (FAIL, exit `91`).
  - `aether-lab check-driver-events --hours 24 --arm-hold` live `wevtutil` query detecting all 7 real `2026-12-28` host freeze/reboot events and arming `driver_health_hold`.
  - `aether-lab preflight-qa` fail-closed refusal (`exit=90`) while live `RobloxPlayerBeta.exe` is running, plus tokenized `reserve-hw`/`release-hw` rejection of invalid tokens.
  - Ephemeral `aetherdroidd.exe` (`--graphics-policy safe_software_qa` on ephemeral port `47399` + disposable temp data dir): verified `GET /api/v1/lab/status` (`protocol_version: 2`, `daemon_pid`, `daemon_sha256`), HTTP `423 Locked` rejection on `POST /api/v1/lab/instances/{id}/start`, `POST /api/v1/instances/{id}/start` (including consumer escalation attempt), `POST /snapshot`, `POST /api/v1/instances/batch/start`, `POST /api/v1/instances/batch/restart`, and `POST /api/v1/whpx/selftest`.
- **Deferred Pending Non-Gaming User-Approved Window (NOT YET EXECUTED):**
  - **Live single-instance `SafeSoftwareQa` loaded-DLL verification** (confirming `amdvlk64.dll` is NOT loaded and `libvulkan_lvp.dll` IS loaded in a live `aether-vm-x86_64.exe` process tree, plus live suspended-child commit+resume) — **intentionally NOT executed while user gaming (`RobloxPlayerBeta.exe`) is active** per Immediate Safety Rules #3 and #8.
  - **Controlled single-instance hardware-Vulkan validation** on RX 9070 XT — **suspended** until user ends gaming and explicitly authorizes a controlled test window.

---

## 10. Remaining Uncertainties

1. **Missing Kernel/Watchdog Stack Trace:** `C:\WINDOWS\LiveKernelReports\WATCHDOG` is access-restricted under standard user permissions and no `Display 4101` TDR event was logged, so the exact kernel/DWM deadlock stack during the three freezes remains unconfirmed.
2. **Exact `16:33:33 PM` Trigger Prior to Freeze #3:** `EventLog 6008` records the last heartbeat at `16:33:33 PM` (15 minutes after `v0.9.1` merged), while Agent 2's stale daemon logged `s22u-live-test` at `17:00:13 PM` prior to the `17:06:39 PM` `Kernel-Power 41` boot; the exact process state between `16:33` and `17:06` was not continuously captured.
3. **Uncontrolled Host Adapter Variables:** `AMD Radeon(TM) Graphics` iGPU currently reports `Status: Error`, and `MuMuPlayer Virtual Display Adapter` (`22.3.52.447`) is installed. Their contribution to WDDM/DXGKrnl stability under concurrent Vulkan teardown is unknown (left untouched per Safety Rule #6).
4. **Live Runtime DLL Verification Under `SafeSoftwareQa`:** Although source inspection of `emugl_config.cpp` and `vulkan_dispatch.cpp` confirms `VK_DRIVER_FILES` + `ANDROID_EMU_VK_ICD=lavapipe` selects `libvulkan_lvp.dll`, **runtime empirical DLL verification (`verify_process_no_hw_vulkan`) on a live VM remains required** during the next non-gaming test window before declaring software QA isolation empirically proven.
5. **Open Independent QA Blockers (`Agent 4 FAIL Verdict`):** Unauthenticated wildcard gRPC (`DEF-SEC-001`), licensing redistribution holds (`DEF-LIC-001`), and remaining P1 items in `aetherdroid-qa-lab/reports/DEFECT_REGISTER.md` remain open release blockers outside this emergency host-safety patch.
