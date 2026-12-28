# Shared Host Stability Incident Report — 2026-12-28 Windows Desktop Freezes (RX 9070 XT)

- **Incident Date:** 2026-12-28 (Local Time UTC+08:00)
- **Authoring Agent:** Agent 2 (Parallel Engineering Workstream, `aetherdroid-v090-integration`)
- **Shared Across:** Agents 1, 2, 3, and 4 + Workstation Owner
- **Status:** Hardware-accelerated automated QA **SUSPENDED**; stale Agent 2 pre-fix daemon binaries **QUARANTINED**; fail-closed 4-mode `GraphicsRuntimePolicy` + machine-wide `LabCoordinator` client implemented and software-rendering isolation empirically verified. **Host desktop freeze fix is NOT yet proven** (see §7 & §8).

---

## 1. Incident & Event Log Timeline (Local Time, UTC+08:00)

| Timestamp | Source | Event / Observation |
|---|---|---|
| `2026-12-28 12:23:25 PM` | Windows `EventLog` (ID `6008`) | Recorded as last heartbeat/unexpected shutdown time prior to the `1:01:46 PM` reboot |
| `2026-12-28 12:50:40 PM` | User Report | **Desktop Freeze #1** on primary Windows workstation (`DESKTOP-TB2N34G`) |
| `2026-12-28 12:58:20 PM` | Windows `User32` (ID `1074`) | `shutdown.exe` initiated restart on behalf of `DESKTOP-TB2N34G\Zhen Li` |
| `2026-12-28 01:01:46 PM` | Windows `Kernel-Power` (ID `41`, Critical) | System rebooted without cleanly shutting down first |
| `2026-12-28 01:12:44 PM` | Windows `User32` (ID `1074`) | Clean restart initiated via `StartMenuExperienceHost.exe` |
| `2026-12-28 01:17–02:16 PM` | Agent 2 (`aetherdroid-v090-integration`) | Single-VM E2E runs (`aether-vm-5554.log`, `e2e-pr1-final`) executed from stale `v0.9.0` `aether_runtime.rs` with `GuestAngle` **enabled** and `vulkan_mode_selected:host` |
| `2026-12-28 02:27:42–02:30:19 PM` | Agent 2 (`phase3-live-qa`) | **Concurrent 2-VM host-Vulkan run + OpenGL GUI capture + VM teardown + QCOW2 snapshot:** Two simultaneous AetherOS 16 VMs (`7ffb02c6` PID `6364` on `5618`, `51ada9b5` PID `11156` on `5616`) launched with `GuestAngle` **enabled** & `vulkan_mode_selected:host` on RX 9070 XT while `AetherDroid.exe` (eframe/OpenGL) captured 3 screenshots (`2:29:45`, `2:29:52`, `2:29:59 PM`), followed immediately by concurrent `VkDevice`/`VkInstance` teardown at **`2:30:01 PM`** and **`2:30:19 PM`** |
| `2026-12-28 02:30:14 PM` | User Report | **Desktop Freeze #2** — directly bracketed by Agent 2's concurrent 2-VM `VkDevice` teardown (`2:30:01 PM` & `2:30:19 PM`) and `AetherDroid.exe` OpenGL activity (`2:29:59 PM`) |
| `2026-12-28 04:33:33 PM` | Windows `EventLog` (ID `6008`) | Recorded unexpected shutdown timestamp prior to `5:06:39 PM` reboot |
| `2026-12-28 05:01:57 PM` | Agent 2 (`s22u-live-test`) | Single-VM `aether-vm-5614.log` (PID `6260`) executed from stale `v0.9.0` daemon with `GuestAngle` **enabled** |
| `2026-12-28 05:06:39 PM` | Windows `Kernel-Power` (ID `41`, Critical) | Second unexpected reboot without clean shutdown |
| `2026-12-28 00:00–17:38 PM` | `C:\Windows\LiveKernelReports` & `Display` (ID `4101`) | **0** LiveKernelReports / **0** WDDM TDR `4101` recovery records — consistent with hard display/kernel lockups that did not recover via WDDM TDR |

---

## 2. Host Hardware, GPU Driver & Vulkan Configuration

- **Primary GPU:** `AMD Radeon RX 9070 XT` (`PCI\VEN_1002&DEV_7550&SUBSYS_54031849&REV_C0`)
  - **Windows WDDM Driver Version:** `32.0.32031.5009` (`DriverDate: 2026-12-13`, Adrenalin `26.12.1`)
  - **Vulkan ICD (`amdvlk64.dll`):** Reported by `emuglConfig_get_vulkan_hardware_gpu_support_info` as `VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU`, `apiVersion: 1.4.367`, `driverVersion: 2.0.424`
- **Integrated GPU (Noted Anomaly):** `AMD Radeon(TM) Graphics` (`PCI\VEN_1002&DEV_13C0`), Driver `32.0.21045.35002` (`2026-12-10`), `Win32_VideoController.Status = Error`
- **Virtual Display Adapter Present:** `MuMuPlayer Virtual Display Adapter` (`ROOT\DISPLAY\0001`), Driver `22.3.52.447` (`2026-08-19`)
- **Host Global Vulkan Env Vars:** None set globally (no global `VK_*` overrides; left untouched per safety rule #6).
- **Third-Party Implicit Vulkan Layers Known on Host** (from Agent 1 `docs/GRAPHICS_ENGINE_MATURITY.md`): `we-graphics-hook64.dll` (Wallpaper Engine/OBS), `EOSOverlayVkLayer-Win64`, `SteamOverlayVulkanLayer64`, `SteamFossilizeVulkanLayer64`.

---

## 3. Runtime Versions & Exact Binary SHA-256 Inventory

- **Shared Aether Runtime Metadata (`BUILD_METADATA.json`):**
  - `product`: `aether-runtime`, `version`: `0.9.0`, `emulator_revision`: `37.2.10`
  - `qt_free_verified`: `true`, `headless_only`: `true`, `shm_fb_protocol`: `AETHER_SHM_FB_NAME/v2`
  - `built_utc`: `2026-12-28T05:35:32.6325595Z`, `compiler`: MSVC `19.50.35725` x64

| Binary | Workspace / Role | Timestamp | Size (B) | SHA-256 | Safety Disposition |
|---|---|---|---|---|---|
| `aether-vm-x86_64.exe` | `scratch\aetherdroid\runtime\aether-runtime\qemu\windows-x86_64\` | `2026-12-28 13:34:46` | `57,585,152` | `6B4F15FFA0F4C22F439EFDFF7C2BCEC90EA1B1316DD0B90533B45EC39478D8FB` | Shared source-built VM binary (`37.2.10`) |
| `libgfxstream_backend.dll` | `scratch\aetherdroid\runtime\aether-runtime\lib64\` | `2026-12-28 13:33:27` | `23,678,464` | `B66E5570DFC74649EDDA90EAF9EF1548DD08538AAAE31541D02D1C1F42F32527` | Shared source-built gfxstream DLL |
| `aetherdroidd.exe` (**STALE v0.9.0**) | `scratch\aetherdroid-v090-integration\cargo-target\debug\` | `2026-12-28 17:03:12` | `27,387,904` | `30642B709F9A3C8019448AC82965B1F7A0FA2A1D2E514115DF73A60E5C322ECC` | **QUARANTINED** (`.stale-v090-quarantined`) & blocklisted in `lab_safety.rs` (`GuestAngle` enabled, no `VK_LOADER_LAYERS_DISABLE`, no coordinator) |
| `AetherDroid.exe` | `scratch\aetherdroid-v090-integration\cargo-target\debug\` | `2026-12-28 14:31:58` | `21,134,336` | `079D5B8000E12761960F93A97C32131F05439FD8B5D22113F4EAA16AD045C04C` | GUI binary active at `14:29:45–14:29:59 PM` |
| `aetherdroidd.exe` (Primary v0.9.1) | `scratch\aetherdroid\target\release\` | `2026-12-28 16:14:32` | `6,609,408` | `A5D4F71DE1124FAA95F635CC45710086A11989B2BBEA99779296BC5EAE5AB6F3` | Agent 1 `v0.9.1` release (`-GuestAngle` + `VK_LOADER_LAYERS_DISABLE`) |
| `aetherdroidd.exe` (**Hardened Agent 2**) | `scratch\aetherdroid-v090-integration\target-p3\debug\` | `2026-12-28 17:37:48` | `27,593,728` | `376FBA8F15724BA776447A799886E850702DD21DF4C18B1BFE6A32568D4B2371` | Hardened with `lab_safety.rs` 4-mode policy + `LabCoordinator` |

---

## 4. Process Trees, VM Launch Arguments & Runtime Log Excerpts

### Stale `v0.9.0` Launch Path (Used by Agent 2 During `14:27–14:30:19 PM` Window)
- **Process Tree:** `pwsh.exe (phase3_multi_instance_and_launcher_qa.ps1)` -> `aetherdroidd.exe` (stale `v0.9.0`, port `47494`) -> **2 concurrent** `aether-vm-x86_64.exe` child processes (`PID 6364` on console `5618` / gRPC `8618`, `PID 11156` on console `5616` / gRPC `8616`) + `AetherDroid.exe` (OpenGL/eframe) + offline `aether-qemu-img.exe convert` QCOW2 snapshot (`382.5 MB`).
- **Stale VM Launch Args:**
  - `-gpu host` (from `GraphicsBackend::Auto`)
  - `-feature GuestAngle,VulkanBatchedDescriptorSetUpdate,EncryptUserData` (**BUG:** `GuestAngle` enabled!)
  - Missing parent `VK_LOADER_LAYERS_DISABLE=~implicit~` (so early `emuglConfig_get_vulkan_hardware_gpu_support_info` ran `vkCreateInstance` BEFORE `VulkanDispatchImpl::initialize()` auto-set `~implicit~`)
- **Observed Runtime Log Evidence (`aether-vm-5618.log` @ `14:30:01`, `aether-vm-5616.log` @ `14:30:19`):**
  - `Feature 'GuestAngle' (102) is overridden to 'enabled'`
  - `emuglConfig_init: vulkan_mode_selected:host gles_mode_selected:host`
  - `Found physical GPU 'AMD Radeon RX 9070 XT', type: VK_PHYSICAL_DEVICE_TYPE_DISCRETE_GPU, apiVersion: 1.4.367, driverVersion: 2.0.424`
  - Rapid concurrent `Created VkInstance` / `Created VkDevice` (`ASTC emulation:on`) followed by simultaneous `Destroyed VkDevice` / `Destroyed VkInstance` (`surfaceflinger`, `android framework`) across both VMs during graceful shutdown at `14:30:01` and `14:30:19`, plus two prior crashreports deleted by crashpad (`e8e43619-...`, `68cc74b9-...`).

### Additional Source-Code Defect Discovered During Audit
- In `aether-runtime-src/tree/external/qemu/android/android-ui/modules/aemu-gl-init/src/android/main-emugl.cpp:74`, `allowedOptions` is `{ "auto", "host", "lavapipe", "swiftshader", "swangle", "software" }`.
- Passing `-gpu angle_indirect` (previously emitted by `aether_runtime.rs` for `GraphicsBackend::Angle`) is **rejected as invalid** and silently falls back to `"auto"`, which can silently route back to `"host"` Vulkan. Fixed to `"swangle"`.

---

## 5. Suspected Root Cause vs. Demonstrated Causal Mechanism

> **Epistemic Discipline:** We explicitly distinguish what is **proven** from what remains **suspected**.

### Demonstrated Facts (Proven by Logs, Source Code & Module Inspection)
1. **Stale cross-workspace binaries bypassed Agent 1's `v0.9.1` mitigations:** Agent 2's isolated clone (`aetherdroid-v090-integration`) launched concurrent host-Vulkan VMs with `GuestAngle` enabled and without parent `VK_LOADER_LAYERS_DISABLE=~implicit~` directly during the `14:27–14:30:19 PM` window (bracketing Freeze #2 at `14:30:14 PM`).
2. **`GuestAngle` + `amdvlk64.dll` 26.12.1 `VK_ERROR_DEVICE_LOST` mechanism (documented in Agent 1 `docs/GRAPHICS_ENGINE_MATURITY.md`):** Under `GuestAngle`, `FrameBuffer::Impl::m_emulationGl == nullptr` forces readbacks through `VkEmulation::readColorBufferToBytesLocked` concurrently with `vkCreateInstance`, triggering `VK_ERROR_DEVICE_LOST` in `amdvlk64.dll`.
3. **Early `DetectGpuInfo` `vkCreateInstance` runs before `libgfxstream_backend.dll` auto-disables implicit layers** (`emugl_config.cpp:747` vs `vulkan_dispatch.cpp:450`), proving parent-process `VK_LOADER_LAYERS_DISABLE=~implicit~` is required.
4. **Software rendering isolation (`SafeSoftwareQa`) empirically avoids `amdvlk64.dll`:** Live module inspection of `aether-vm-x86_64.exe` (PID `5092`) verified `amdvlk64.dll = False`, `libvulkan_lvp.dll = True`, `libGLESv2.dll` (SwiftShader) `= True`, third-party overlay DLLs `= NONE`, and `0` TDR events.

### Suspected Root Cause (NOT Yet Causally Proven for Full-Desktop Freezes)
- Concurrent `VkDevice` creation/teardown across multiple host-Vulkan `aether-vm-x86_64.exe` processes (especially with `GuestAngle` enabled, unshielded early implicit Vulkan layers, and concurrent OpenGL/DWM desktop composition or gaming workloads) triggering an unrecoverable WDDM/kernel hang in the AMD RDNA 4 (`RX 9070 XT` driver `32.0.32031.5009`) stack.
- **Not yet causally isolated:** Because neither a kernel crash dump (`MEMORY.DMP`), nor a `LiveKernelReport`, nor a WDDM `4101` TDR event was captured on disk during the hard freezes, we have **not** yet proven whether the full-system desktop lockup is triggered exclusively by `GuestAngle`, by concurrent multi-process `amdvlk64.dll` `VkDevice` teardown even with `-GuestAngle`, by interaction with the errored integrated GPU (`AMD Radeon(TM) Graphics`, `Status: Error`), or by third-party display/overlay drivers (`MuMuPlayer Virtual Display Adapter` / Process Lasso / implicit Vulkan layers).

---

## 6. Applied Mitigations (Agent 2 Scope)

1. **Quarantined stale pre-fix binaries:** Renamed both copies of stale `aetherdroidd.exe` (`30642B70...`) to `aetherdroidd.exe.stale-v090-quarantined` and blocklisted that SHA-256 inside `lab_safety.rs`.
2. **Centralized 4-mode `GraphicsRuntimePolicy` (`crates/aetherdroid-backend/src/lab_safety.rs` + `aether_runtime.rs`):**
   - `SafeSoftwareQa` (default for automated QA): `-gpu lavapipe` (or `swiftshader_indirect` fallback; fail-closed if missing), `-feature -GuestAngle,...`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, `ANDROID_EMU_SKIP_GPU_CHECKS=1`, `ANDROID_EMU_VK_ICD=lavapipe`, pinned `VK_DRIVER_FILES` & `VK_ICD_FILENAMES`.
   - `SingleInstanceHardware`: requires explicit `AETHERDROID_ALLOW_HW_VULKAN=1`, max 1 host-Vulkan VM machine-wide, fails closed if consumer gaming owns the GPU, enforces `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~`.
   - `ApprovedMultiInstanceHardware`: **fail-closed DENY by default** unless a non-expired, signed `approved_multi_hw_window.json` exists in `%LOCALAPPDATA%\AetherDroid\lab-coordinator\`.
   - `NormalConsumerGaming`: interactive mode enforcing `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~` + fixed `swangle` mapping, holding a `consumer_gaming` lease that blocks automated QA hardware launches and snapshot operations while the user is gaming.
3. **Machine-wide `LabCoordinator` Client (`%LOCALAPPDATA%\AetherDroid\lab-coordinator\`):**
   - Atomic `coordinator.lock` + dead-PID reclamation, `active_leases.json`, persistent `test_sessions.jsonl`, `emergency_stop.flag` fail-closed check, CPU (`8` vCPU) / RAM (`12,288 MB`) / VM count budgets, runtime `BUILD_METADATA.json` + SHA-256 verification (`approved_runtime_checksums.json`), RAII `LabLease` drop cleanup, and snapshot safety gating (`create_avd_userdata_snapshot` & `restore_avd_userdata_snapshot`).
   - Interoperable file-protocol design ready to align seamlessly with Agent 1's canonical machine-wide coordinator once published.
4. **Hardened QA Scripts:** Updated `scripts/test_v090_live_e2e.ps1` to default to `safe_software_qa`, verify `amdvlk64.dll` absence at runtime, check `emergency_stop.flag`, and run post-test Display/TDR checks; added fail-closed guards to all 4 legacy scratch `.ps1` scripts.

---

## 7. Verification Status & Remaining Uncertainties

- **Verified:**
  - `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -j 2 -- -D warnings`, **111/111 Rust workspace tests PASS** (including new `lab_safety` tests).
  - Controlled single-VM **`SafeSoftwareQa`** live runtime check (`PID 5092`, port `5624`, 16s): empirically confirmed **`amdvlk64.dll_loaded = False`**, **`libvulkan_lvp.dll_loaded = True`**, **`libGLESv2.dll` (SwiftShader) `= True`**, **`overlay_hook_dlls = NONE`**, `Feature 'GuestAngle' (102) is overridden to 'disabled'`, Lab Coordinator lease acquired & cleanly released to `leases: []`, **`post_run_tdr_events = 0`**.
  - Note for full transparency: Windows passive D3D9/DXGI DLLs (`amdihk64.dll`, `AMDXN64.DLL`, `atidx9loader64.dll`) still loaded via host display enumeration while host Vulkan (`amdvlk64.dll`) remained completely unloaded.
- **NOT Verified / Remaining Uncertainties:**
  1. **Patched source, passing unit tests, and software-rendered QA do NOT prove the RX 9070 XT hardware desktop freeze is resolved.** Controlled single-instance and multi-instance hardware-Vulkan stability on RX 9070 XT remains **unverified** and **suspended** pending Agent 1's canonical Lab Coordinator, independent validation, and an explicit user-approved testing window.
  2. The `Status: Error` state on the integrated `AMD Radeon(TM) Graphics` adapter (`32.0.21045.35002`) has not been touched (per safety rule #6) and remains an uninvestigated potential host factor.
  3. **Release Policy Blockers Remain Active:** Agent 4's independent FAIL verdict remains a production release blocker until reconciled against the exact integrated candidate; no public binary redistribution while licensing blockers remain unresolved; no agent may independently declare the overall project complete.
