# AndroidBox Deep Feature Audit & Rust Porting Blueprint

**Audited Repository:** `https://github.com/Wolklaw/AndroidBox`  
**Pinned Commit:** `e01b828aeffe70a078cfabc898b2b62cd1bcbf7a` (2026-12-23)  
**License:** MIT (`LICENSE`, 1,064 bytes)  
**Audit Scope:** Complete source-code inspection of `androidbox/*.py`, `helper/`, `plugin/server/androidbox.py`, `games/`, `tests/`, and `setup.iss`, compared directly against AetherDroid v0.8.0 (`5e05547`).

---

## 1. Executive Architecture Comparison

| Dimension | `Wolklaw/AndroidBox` (`e01b828`) | AetherDroid v0.8.0 (`5e05547`) + Parallel Additions |
|---|---|---|
| **Runtime Architecture** | Python 3 + PySide6/Qt + PyInstaller wrapper strictly tied to Google's prebuilt `emulator.exe` (gRPC `EmulatorController`) + `scrcpy-server` v5.0.1 for real phone mirroring. | Pure-Rust decoupled daemon (`aetherdroidd`) + native Win11 Fluent GUI (`AetherDroid.exe`, 18.68 MB total) + pluggable `RuntimeBackend` supporting primary agent's source-built Qt-free `aether-runtime`, `SdkCompatibility`, and experimental `ReDroid`. |
| **Instance Limit** | Hardcoded 16 slots (`CONSOLE_PORTS` in `instances.py:16`). | Dynamic port allocation & CoW QCOW2 overlays, constrained only by host RAM/CPU governor. |
| **Keymapping Engine** | **Very strong** (`keymap.py`, 331 lines): 10 control kinds, identity-based touch slots (`FIRST_TOUCH = 10`), 5 genre templates, MOBA skillshot vector, FPS mouse-lock auto-recenter, turbo pulse, toggle hold, accelerometer tilt. | **v0.8.0 gap:** `aetherdroid-input` only translated `Tap` and `Swipe` (304 lines). **Fixed in `aetherdroid-gaming`:** full 10-kind Rust engine + QtScrcpy/AndroidBox JSON import + pointer allocator! |
| **Gamepad Support** | **Strong** (`gamepad.py`, 200 lines): SDL2 + XInput FFI (`xinput1_4`/`1_3`/`9_1_0`), 1s disconnected-slot rescan throttle, multi-controller merge, radial deadzone (`0.22`), trigger threshold (`0.25`). | **v0.8.0 gap:** `apply_deadzone` helper only; no live XInput poller. **Fixed in `aetherdroid-gaming`:** native zero-DLL Windows XInput FFI poller + trigger/stick/button synthesis. |
| **Macro Recording & Visual Playback** | **Very strong** (`macros.py`, 498 lines + `vision.py`, 163 lines): records gRPC protobuf events, groups raw events into human actions (`Tap`/`Hold`/`Swipe`/`Key`), supports `if`/`end`, `repeat`/`until`, `area`, `still` (wait for stillness), `find` (coarse-to-fine tap), speed `0.5x–4.0x`, loops, gaps, and **`let_go()`** safety release. | **v0.8.0 gap:** `aetherdroid-automation` had AST enum + SAD template matcher only (no live executor or `let_go()` cleanup). **Fixed in `aetherdroid-gaming` & `aetherdroid-agent`:** deterministic Rust macro/workflow executor with `if`/`repeat`/`still`/`find`, speed/loops, and guaranteed pointer release! |
| **Multi-Instance Sync** | `sync_input` setting broadcasts inputs across active windows (`profiles.py:338`). | **Fixed in `aetherdroid-gaming`:** `SyncInputBroadcaster` scaling normalized coordinates cleanly across heterogeneous follower resolutions with per-instance mute/pause. |
| **Eco Mode & Resource Optimization** | Basic `eco: bool` flag + `cpu_limit` percentage (`10..90%`) + `hardware_warnings()` RAM/disk pre-flight check (`instances.py:182`). | **AetherDroid stronger:** 6 operating modes (`Performance`/`Balanced`/`Eco`/`AFK`/`MultiInstance`/`Custom`), P/E-core & AMD CCD affinity, Win32 `K32EmptyWorkingSet`, plus `aetherdroid-gaming` adds AndroidBox's plain-language pre-flight RAM/disk warnings! |
| **GPU Configuration** | `host` / `auto` / `swangle` + `-feature GLESDynamicVersion` (critical fix so Android 11 exposes GLES 3.0 in Play Store!). | v0.8.0 supports `Vulkan`/`D3D11`/`ANGLE`/`SwiftShader`; **added** `-feature GLESDynamicVersion` rule in `aetherdroid-catalog` manifests + Js-Emulator 6s early-crash fallback state machine! |
| **APK Installation** | `.apk`, `.apks`, `.xapk`, `.apkm` (`emulator.py:24`) + community game list (`games/index.json`). | v0.8.0 already unpacks APK/XAPK/APKM + `adb install-multiple`; **upgraded in `aetherdroid-catalog`** with pure-Rust pre-install APK/ELF ABI inspector (`aetherdroid-abi-audit`). |
| **Google Play & Android Images** | Official Google XML manifest parser (`repository2-3.xml`, `sys-img2-3.xml`), resumable HTTP Range downloads, SHA-1 verify, custom mirror URLs, Android 16 + 11 + legacy 4.1 (pinned emulator `30.3.5` for `armeabi-v7a`, 3072 MB RAM cap). | **Upgraded in `aetherdroid-catalog`:** unified multi-version manifest schema covering **Android 9 through 16** across AetherOS, Google SDK, BlissOS/Android-x86, and ReDroid with SHA-256 verification & offline archive import. |
| **Device Settings & Telecom** | Phone/Tablet/OUYA/GameStick presets, `EF_MSISDN` + MCC/MNC SIM profile XML patching for Android 12+ (`instances.py:114-169`), HTTP + SOCKS5 local relay (`socks_relay.py`), network emulation (`lte`/`umts`/`edge`/`gprs`), `keep_running` app watchdog, `start_at`/`stop_at` daily scheduler. | **Ported cleanly in `aetherdroid-gaming`:** proxy parser + credential redactor (`proxy_label`), SIM `EF_MSISDN` BCD/country encoder, network profile presets, and scheduler primitives. |
| **Guest Helper APK** | 12.7 KB `androidbox-helper.apk` (`TypeService` IME for Unicode text injection + `NotificationService` writing JSON lines to logcat for desktop toast forwarding). | **Architected in `GuestIntegrationProvider` (`aetherdroid-contracts`)**: clean notification & Unicode IME contract usable by any AetherDroid backend without tight coupling. |
| **AI / MCP Integration** | `plugin/server/androidbox.py` (885 lines): opt-in (`claude_access: true`) stdio MCP server with 28 ADB tools (`screenshot`, `read_screen`, `ui_tree`, `tap_text`, `wait_for_text`, etc.). | **Significantly improved in `aetherdroid-agent`**: Rust MCP stdio + REST/WS server + Python SDK + REPlayer-grade Observe/DeviceControl RBAC, per-device mutex, secret redaction, JSONL audit log, and emergency stop! |
| **Window Management & Installer** | PySide6 pop-out windows, Inno Setup (`setup.iss`), WinGet manifest (`packaging/winget/`), custom icon font (`make_icon_font.py`). | AetherDroid already has pure-Rust `aetherdroid-setup`, independent OS emulator windows, and Arrange Windows grid; WinGet manifest template noted for release automation. |

---

## 2. Critical Engineering Gotchas Verified in `AndroidBox` Source

Every one of these real-world pitfalls was verified directly in `AndroidBox`'s source code and incorporated into our Rust crates:

1. **Duplicate Control Identity Collision (`keymap.py:143-147`):** Assigning Android touch pointer IDs via value equality (`controls.index(c)`) causes two identical/unbound controls to steal each other's pointer ID. **Our Rust port (`aetherdroid-gaming`)** assigns immutable `ControlId(u64)` keys mapped deterministically to pointer slots `10..=25`.
2. **FPS Mouse-Look Edge Hit (`keymap.py:259-272`):** Continuous relative mouse drag eventually hits the screen edge in Android. AndroidBox lifts the touch pointer and re-anchors at `control.(x, y)` whenever `hypot(offset_x * w, offset_y * h) > 0.22 * min(w, h)`. **Ported cleanly into `KeymapEngine::mouse_look()`.**
3. **Disconnected XInput Polling Latency (`gamepad.py:124-129`):** Calling `XInputGetState` every frame on empty controller slots `0..3` causes multi-millisecond stalls on Windows! Polling disconnected slots only once per `1.0s` while polling connected slots at 120+ Hz eliminates the stutter. **Ported cleanly into `aetherdroid-gaming::gamepad`.**
4. **Macro Mid-Flight Stop Stuck Pointers (`macros.py:394-403`):** Stopping a macro mid-hold or mid-swipe leaves virtual fingers/keys stuck down in Android forever unless `let_go()` tracks every active pointer/key and emits synthetic `Up` events on abort/panic/emergency-stop. **Enforced in both `aetherdroid-gaming` and `aetherdroid-agent`.**
5. **Android 11 OpenGL ES 2.0 Cap (`emulator.py:109-111`):** Without `-feature GLESDynamicVersion`, Android 11 images cap GLES at 2.0 and hide ES 3.0 games on Play Store. **Encoded in `aetherdroid-catalog` Android 11 manifest.**
6. **32-Bit Guest 4 GB Boot Hang (`installer.py:29`):** 32-bit Android guests hang at boot with ADB offline if allocated >= 4096 MB RAM (`LEGACY_MAX_RAM = 3072`). **Enforced by `aetherdroid-catalog` validator.**
7. **Android 12+ `-phone-number` Ignored (`emulator.py:139-141`, `instances.py:113-169`):** Android 12+ reads phone number & carrier from `iccprofile_for_sim0.xml` (`EF_MSISDN` BCD swapped nibbles + `EF_ICCID` + `EF_AD`), not `-phone-number`. **Ported cleanly in `aetherdroid-gaming::device`.**
8. **Shared ADB Port 5037 Instability (`emulator.py:16-18`):** Android Studio / Godot kill and restart the global ADB server on port `5037`, disconnecting active emulator instances. Supporting an isolated `ANDROID_ADB_SERVER_PORT` protects long-running AFK farms.
9. **Read-Only `pstore.bin` Deletion Failure on Windows (`instances.py:553-557`):** QEMU marks `pstore.bin` read-only on Windows, causing `remove_dir_all` to fail unless write permission is restored before unlinking.
10. **Stale `hardware-qemu.ini.lock` & Quick-Boot Hang (`emulator.py:173-209`):** Crashed VMs leave stale lock folders/files; verifying lock PID liveness and enforcing a `45s` quick-boot fallback limit prevents deadlocked starts.

---

## 3. Porting Matrix (`AndroidBox` → `aetherdroid-gaming` & `aetherdroid-catalog`)

| Feature | Target Crate | Status | License / Attribution |
|---|---|---|---|
| 10-kind Keymap Engine (`Tap`, `Joystick`, `Aim`, `Look`, `Skill`, `Turbo`, `Swipe`, `Toggle`, `Tilt`, `Macro`) | `parallel-crates/aetherdroid-gaming` | Implemented & tested | Clean-room Rust port inspired by MIT `Wolklaw/AndroidBox` (attributed in crate & `LICENSE_AUDIT.md`) |
| Built-in Genre Templates + AndroidBox & QtScrcpy JSON Importer | `parallel-crates/aetherdroid-gaming` | Implemented & tested | MIT / Apache-2.0 compatible |
| Native Windows XInput FFI Poller (throttled rescan, radial deadzone, multi-pad merge) | `parallel-crates/aetherdroid-gaming` | Implemented & tested | Original Rust FFI (`xinput1_4`/`1_3`/`9_1_0`) |
| Visual Macro Player (`IfArea`, `RepeatUntil`, `WaitStill`, `FindAndTap`, speed/loops, `let_go()`) | `parallel-crates/aetherdroid-gaming` | Implemented & tested | Clean-room Rust engine |
| Multi-Instance Synchronized Input Broadcaster | `parallel-crates/aetherdroid-gaming` | Implemented & tested | Original Rust component |
| Proxy Parser + Redactor, SIM `EF_MSISDN` BCD Encoder, Pre-flight RAM/Disk Warnings, GPU Crash Fallback | `parallel-crates/aetherdroid-gaming` | Implemented & tested | Clean-room Rust utilities |
| Profile Export/Import ZIP (path-traversal hardened) | `parallel-crates/aetherdroid-gaming` | Implemented & tested | Original Rust component |
| MCP + Visual Automation Agent | `parallel-crates/aetherdroid-agent` | Implemented & tested | Combines REPlayer safety + AndroidBox MCP ergonomics |
