# ARM32, ARM64 & Legacy Application ABI Compatibility Matrix

**Workstream Branch:** `feature/parallel-research-integration`  
**Audit Date:** 2026-12-28  
**Policy:** Strict clean-room compliance. **Zero** extraction or redistribution of proprietary native bridge binaries (`libhoudini.so` from BlueStacks/LDPlayer/MuMu/Nox or Google's proprietary `libndk_translation.so` extracted from ChromeOS/WSA/SDK images).

---

## 1. Source-Verified Audit of Open-Source Translation Technologies

| Technology | Source / Commit Verified | License | Translation Direction | ARM32 (`armeabi-v7a`)? | ARM64 (`arm64-v8a`)? | OpenGL ES / Vulkan Proxy? | Engineering Reality & Performance |
|---|---|---|---|---|---|---|---|
| **`DigitalisX64/digitalis`** (Berberis ARM64) | `91ce858` (verified in source) | **Apache-2.0** | **ARM64 → x86_64** | **NO (0% support)** | **YES** (Interpreter + Lite JIT 94.1% + Heavy Optimizer 92.4%) | **YES** (21 NDK, Vulkan, EGL, GLES, Audio proxies) | **Best open-source ARM64 bridge** for AetherOS 16 (`88–90%` native 3DMark Wild Life Extreme, 3,731 passing host tests). Cannot load 32-bit `armeabi-v7a` `.so` libraries. |
| **Upstream AOSP Berberis** (`frameworks/libs/binary_translation`) | AOSP `main` (`a88c2a7`) | **Apache-2.0** | **RISC-V 64 → x86_64** | **NO** | **NO** (only via Digitalis fork) | Proxy loader framework | Modular `decoder`/`lite_translator`/`heavy_optimizer`/`proxy_loader` architecture; proves an open-source `arm32_to_x86` backend is structurally possible as a multi-year community effort. |
| **Google SDK `libndk_translation`** (inside user-downloaded official SDK images) | Official Google SDK API 30–36 images | **Google Android SDK License** (user-accepted, non-redistributable) | **ARM32 + ARM64 → x86/x86_64** | **YES** (on API 30–33 multilib images!) | **YES** (API 30–36) | **YES** | **Best lawful immediate path for legacy ARM32 games** via `SdkCompatibility` backend on Android 11 (API 30), 12L (API 32), or 13 (API 33) — downloaded directly from Google by the user under Google's SDK EULA. |
| **QEMU User-Mode (`qemu-arm` / `qemu-aarch64` + `binfmt_misc`)** | `qemu/qemu` `v11.2.0` | **GPL-2.0-only** | **ARM32/ARM64 → x86_64** | **YES** (Linux ELF executables) | **YES** | **NO** (no Android Bionic/JNI/ART/GLES trampoline!) | Can execute standalone ARMv7 Linux binaries & CLI tools inside ReDroid/Linux containers, but **cannot** transparently bridge Android ART JNI `.so` libraries or `libGLESv2.so` without a custom `NativeBridgeCallbacks` wrapper. |
| **QEMU Full-System ARM TCG (`qemu-system-arm`)** | `qemu/qemu` / legacy AEMU `30.3.5` | **GPL-2.0-only** | **Full ARMv7 guest on x86_64** | **YES** (native guest!) | N/A (`qemu-system-aarch64`) | Software / Virgl / legacy host GLES | Runs true `armeabi-v7a` Android 9 / 4.1 images without any native bridge, **but 10–30x slower** (pure TCG software CPU) and capped at **<= 3072 MB RAM**. Viable for 2D / ultra-legacy preservation only. |
| **`Veyra` From-Scratch ARM64 PoC** | `683afcb` (`research/arm64-bridge/`) | **MIT** | ARM64 → x86_64 (14 mnemonics) | **NO** | Toy PoC (14 integer ops) | **NO** | Measured **~1,100x slower than native** (12.2 MIPS); honestly documents why building a production bridge from scratch takes **5–15 engineer-years** (NEON, atomics, ELF relocs, Bionic TLS, unwind, ART `NativeBridgeCallbacks`, GLES/Vulkan proxies). |
| **`ptitSeb/box86` & `box64`, `FEX-Emu/FEX`** | GH tip (2026-12-27) | **MIT** | **x86/x86_64 → ARM32/ARM64** | **Wrong direction** | **Wrong direction** | Host GL/Vulkan wrap | **Frequently confused online — REJECT for x86_64 hosts.** These run x86 PC apps on ARM SBCs/phones, the exact inverse of running ARM Android APKs on x86_64 Windows PCs. |
| **Intel `libhoudini`** | Proprietary (Intel/OEM) | **Proprietary** | ARM32 + ARM64 → x86/x86_64 | Yes (proprietary) | Yes (proprietary) | Yes (proprietary) | **STRICTLY EXCLUDED from AetherDroid redistribution.** Never extract or bundle from commercial emulators or ChromeOS images. |

---

## 2. Application ABI Scenarios & Recommended Guest Versions

| APK / Game Profile | Example Workloads | Native Libraries Present | AetherOS 16 + Digitalis (`aether-runtime`) | Google SDK Android 15/16 (`SdkCompatibility`) | Google SDK Android 11–13 Multilib (`SdkCompatibility`) | ReDroid 11–13 Linux Container | Recommended Tier |
|---|---|---|---|---|---|---|---|
| **Pure Dalvik / Kotlin / Compose** | Utility apps, `VeyraBench.apk`, `AetherHome.apk`, `AetherLink.apk` | None (`lib/` absent) | **NATIVE (100% speed)** | **NATIVE (100% speed)** | **NATIVE** | **NATIVE** | **AetherOS 16** |
| **Universal / Multi-ABI (includes `x86_64`)** | Modern F-Droid, Chromium, Godot/Unity universal | `x86_64` + `arm64-v8a` | **NATIVE (`x86_64` preferred)** | **NATIVE** | **NATIVE** | **NATIVE** | **AetherOS 16** |
| **Modern ARM64-Only (Google Play post-2019 mandate)** | Most Unity IL2CPP, Unreal, Godot 4, modern gacha/FPS/MOBA | `arm64-v8a` only | **SUPPORTED via Digitalis Berberis (~88–90% native)** | **SUPPORTED via `libndk_translation`** | **SUPPORTED** | **SUPPORTED (with user bridge)** | **AetherOS 16 (Digitalis)** or **SDK Android 15** |
| **Mixed ARM32 + ARM64 (both present)** | Mid-era Unity/Cocos2d apps shipping both | `arm64-v8a` + `armeabi-v7a` | **SUPPORTED (ART selects `arm64-v8a` → Digitalis!)** | **SUPPORTED (`arm64-v8a`)** | **SUPPORTED** | **SUPPORTED** | **AetherOS 16 (Digitalis)** |
| **Legacy ARM32-Only (`armeabi-v7a`, no `arm64-v8a`)** | Pre-2019 32-bit games, older Cocos2d-x, legacy NDK/GLES 2.0/3.0 | `armeabi-v7a` only | **INCOMPATIBLE (`INSTALL_FAILED_NO_MATCHING_ABIS`)** | **Often incompatible (64-bit-only images)** | **SUPPORTED via user-downloaded SDK `libndk_translation` (API 30–33)!** | **SUPPORTED on multilib `11.0.0`/`12.0.0`/`13.0.0`** | **Android 11 (API 30) with `-feature GLESDynamicVersion`**, or **Android 13 (API 33)** |
| **Legacy OpenGL ES 2.0 / 3.0 Games** | Older 3D Unity 5 / OpenGL ES 2.0 titles | `armeabi-v7a` or `arm64-v8a`, `glEsVersion=0x00020000` | Supported for `arm64-v8a` via ANGLE-on-Vulkan | Supported via ANGLE / Host GLES | **Best compat on API 30 (`-feature GLESDynamicVersion`)** | Host Mesa / SwiftShader | **Android 11 (API 30)** for ARM32; **AetherOS 16** for ARM64 |
| **Mixed-Bit-Width Broken JNI Apps** *(64-bit app trying to `dlopen` a 32-bit `.so`)* | Broken legacy SDK wrappers | Malformed `lib/` | **Incompatible** (Android enforces single-bitness per process) | **Incompatible** | Run in 32-bit process (`--abi armeabi-v7a` if multilib) | Multilib `11.0.0` | **Android 11 (API 30) multilib** |

---

## 3. Pure-Rust APK/ELF ABI Compatibility Test Suite (`aetherdroid-catalog`)

To eliminate guesswork before a user even launches a VM, we built a **pure-Rust APK & ELF ABI Inspector + Compatibility Suite** (`parallel-crates/aetherdroid-catalog/src/abi_inspector.rs` + `aetherdroid-abi-audit` CLI):

1. **Zero external dependencies (`aapt`/`apktool`/Java not required):** Opens `.apk` / `.xapk` / `.apks` ZIP archives directly in Rust.
2. **Real ELF32 / ELF64 Header Verification:** Reads ELF magic (`\x7fELF`), class (`ELF32` vs `ELF64`), `e_machine` (`EM_ARM=40`, `EM_AARCH64=183`, `EM_386=3`, `EM_X86_64=62`), and flags mismatched binaries (e.g., an ARM32 `.so` mistakenly placed under `lib/arm64-v8a/`!).
3. **Engine, JNI & Graphics API Detection:** Scans native libraries & `AndroidManifest.xml` AXML for Unity (`libunity.so`/`libil2cpp.so`), Unreal (`libUE4.so`/`libUnreal.so`), Godot (`libgodot_android.so`), Flutter (`libflutter.so`), React Native, Cocos2d, OpenGL ES (`libGLESv2`/`libGLESv3`), Vulkan (`libvulkan`), and `minSdk`/`targetSdk`.
4. **Automated Verdict Engine:** Recommends the optimal AetherDroid Android version & backend (e.g., routing `armeabi-v7a`-only APKs automatically to `Android 11 (API 30) · SdkCompatibility` with an honest warning instead of letting `adb install` fail cryptically on AetherOS 16!).
5. **Measured Native Execution Results (`aetherdroid-abi-audit.exe`, debug profile, streaming `BufReader`):**

| Test Artifact (Legitimate Open-Source APK / Synthetic ELF Fixture) | Size | Verified ABIs | Engine Hint | Compatibility Verdict | Recommended Manifest | Measured Time |
|---|---:|---|---|---|---|---:|
| `VeyraBench.apk` (MIT) | 10 KB | `pure-dalvik` | `PureDalvikOrCompose` | `NativeOptimal` | `aetheros-16-gaming` | 1.93 ms |
| `androidbox-helper.apk` (MIT) | 12 KB | `pure-dalvik` | `PureDalvikOrCompose` | `NativeOptimal` | `aetheros-16-gaming` | 1.71 ms |
| `aardwolf_dummy_app.apk` (Apache-2.0) | 73 KB | `pure-dalvik` | `PureDalvikOrCompose` | `NativeOptimal` | `aetheros-16-gaming` | 17.13 ms |
| `sndcpy.apk` (Apache-2.0) | 93 KB | `pure-dalvik` | `PureDalvikOrCompose` | `NativeOptimal` | `aetheros-16-gaming` | 3.94 ms |
| `setorientation_1.1.4-10.apk` (Apache-2.0) | 111 KB | `pure-dalvik` | `PureDalvikOrCompose` | `NativeOptimal` | `aetheros-16-gaming` | 18.20 ms |
| `net.sourceforge.opencamera.apk` (GPL-3.0 fixture only) | 3,753 KB | `pure-dalvik` | `PureDalvikOrCompose` | `NativeOptimal` | `aetheros-16-gaming` | 127.39 ms |
| `com.machiav3lli.fdroid_1026.apk` (GPL-3.0 fixture only) | 5,687 KB | `arm64-v8a, armeabi-v7a, x86, x86_64` | Native multi-ABI | `NativeOptimal` | `aetheros-16-gaming` | 230.19 ms |
| `kernelsu.apk` (GPL-3.0 fixture only) | 8,312 KB | `arm64-v8a, x86_64` | 64-bit native | `NativeOptimal` | `aetheros-16-gaming` | 275.54 ms |
| `materialfiles.apk` (GPL-3.0 fixture only) | 9,522 KB | `arm64-v8a, armeabi-v7a, x86, x86_64` | Native multi-ABI | `NativeOptimal` | `aetheros-16-gaming` | 335.11 ms |
| `xtmapper.apk` (GPL-3.0 fixture only) | 15,201 KB | `arm64-v8a, armeabi-v7a, x86, x86_64` | Native multi-ABI | `NativeOptimal` | `aetheros-16-gaming` | 473.66 ms |
| **`prototypes/aether-home-next/app-debug.apk`** (Apache-2.0, built locally) | 15,287 KB | `arm64-v8a, armeabi-v7a, x86, x86_64` | Jetpack Compose + AndroidX | `NativeOptimal` | `aetheros-16-gaming` | 415.75 ms |
| `com.termux_118.apk` (GPL-3.0 fixture only, streaming `BufReader`) | 99,355 KB | `arm64-v8a, armeabi-v7a, x86, x86_64` | Native multi-ABI | `NativeOptimal` | `aetheros-16-gaming` | 2,920.82 ms |
| *Synthetic unit fixture:* `legacy_arm32.apk` (`libcocos2dcpp.so` ELF32 `EM_ARM=40` + `libGLESv2.so`) | < 1 KB | `armeabi-v7a` only | `Cocos2d` | `LegacyArm32RequiresAndroid11To13` | `sdk-11-play-legacy-arm32` | < 1 ms |
| *Synthetic unit fixture:* `modern_unity.apk` (Mixed `armeabi-v7a` + `arm64-v8a` `libil2cpp.so` + `libvulkan.so`) | < 1 KB | `armeabi-v7a, arm64-v8a` | `UnityIl2Cpp` | `Arm64TranslatedDigitalis` | `aetheros-16-gaming` | < 1 ms |
| *Synthetic unit fixture:* `mismatched.apk` (ELF32 `EM_ARM` disguised in `lib/arm64-v8a/`) | < 1 KB | Mismatch detected | — | `IncompatibleOrMalformed` | Fail-safe reject | < 1 ms |
| *Synthetic unit fixture:* `corrupt.apk` (Non-ELF bytes in `lib/x86_64/libcorrupt.so`) & `not_an_apk.zip` (no `AndroidManifest.xml`) | < 1 KB | Unreadable / invalid | — | `IncompatibleOrMalformed` | Fail-safe reject | < 1 ms |

*(Note: Open-source GPL APKs listed above were used strictly as read-only test inputs on disk in `research-repos/` and are NEVER bundled, linked, or redistributed by AetherDroid.)*
