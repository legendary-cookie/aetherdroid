# Source & License Compliance Audit (Parallel Workstream)

**Workstream Branch:** `feature/parallel-research-integration`  
**Audit Date:** 2026-12-28  
**Rule:** Never assume any component inherits the repository's root `Apache-2.0` license. Maintain strict architectural and process separation between permissive (`MIT` / `Apache-2.0` / `BSD-3-Clause`) components and copyleft (`GPL-2.0` / `GPL-3.0` / `AGPL-3.0`) components. Zero copying of proprietary code, drivers, or assets from MuMuPlayer, LDPlayer, BlueStacks, NoxPlayer, GameLoop, or OSLink.

---

## 1. License Boundary Classification of All Audited Open-Source Projects

| Project | Pinned Commit | Verified SPDX License | Copyleft / Risk Tier | Permitted Use in AetherDroid | Attribution / Obligations |
|---|---|---|---|---|---|
| **AetherDroid Rust Crates & Parallel Crates** | `5e05547` + parallel branch | `Apache-2.0` | Permissive (Safe) | First-party source code | Root `LICENSE` + `NOTICE` |
| **`Wolklaw/AndroidBox`** | `e01b828` | `MIT` | Permissive (Safe) | Algorithms & design ported/improved in `aetherdroid-gaming` | Retain MIT attribution notice in `THIRD-PARTY-NOTICES` & crate docs |
| **`notgate/REPlayer`** | `3e3c3c0` | `MIT` | Permissive (Safe) | Security/concurrency/evidence architecture cleanly reimplemented in `aetherdroid-agent`; DLL binary patching **REJECTED** | Retain MIT attribution for inspired concurrency policy concepts |
| **`Artleboss2/Veyra`** | `683afcb` | `MIT` | Permissive (Safe) | Pure-code APK/ELF ABI pre-flight concept & `VeyraBench.apk` legitimate Dalvik test fixture | Retain MIT attribution |
| **`hyperdrive13/Js-Emulator`** | `1c5f4c1` | `MIT` | Permissive (Safe) | Early-crash GPU fallback & allowlist validation concepts | Retain MIT attribution |
| **`Genymobile/scrcpy`** | `04ef9f6` | `Apache-2.0` | Permissive (Safe) | Protocol & audio capture architecture reference; compatible with Apache-2.0 | Apache-2.0 attribution if any code/server binary used |
| **`barry-ran/QtScrcpy`** | `b018bec` | `Apache-2.0` | Permissive (Safe) | JSON keymap format compatibility importer in `aetherdroid-gaming` | Format interoperability + Apache-2.0 attribution |
| **`DigitalisX64/digitalis`** | `91ce858` | `Apache-2.0` | Permissive (Safe) | Primary agent's ARM64 bridge in AetherOS 16 | Apache-2.0 `NOTICE` |
| **`google/gfxstream`** | `main` | `Apache-2.0` | Permissive (Safe) | Primary agent's host GPU backend | Apache-2.0 `NOTICE` |
| **`google/angle`** | `main` | `BSD-3-Clause` | Permissive (Safe) | Guest/host GLES-on-Vulkan translation | BSD-3-Clause attribution + third-party notices |
| **`BlissOS/platform_packages_apps_{x86PlatformSettings,Inputctl,MesaOverlay}`** | `a16c101`, `0cdbde8`, `c6e7b8f` | `Apache-2.0` | Permissive (Safe) | Optional guest utility references | Apache-2.0 attribution |
| **`farmerbb/Taskbar`** | `e2a00b9` | `Apache-2.0` | Permissive (Safe) | Freeform windowing intent reference only | Apache-2.0 attribution |
| **`AOSP Launcher3`** | `android16`/`android17` | `Apache-2.0` | Permissive (Safe) | OS-level fallback launcher inside AetherOS | Standard AOSP `NOTICE` |
| **`LawnchairLauncher/lawnchair`** | `b8504b8` | `Apache-2.0` + **`GPL-2.0-or-later`** deps (`libsu`) | **MIXED COPYLEFT** | **REJECTED for direct fork** (hidden API + GPL-2.0 transitive dep risk); clean-room public-API `AetherHome Next` built instead | N/A (zero code copied) |
| **`qemu/qemu` & `kuloPo/Kemu` QEMU core** | `v11.2.0` / `1d75464` | **`GPL-2.0-only` / `GPL-2.0-or-later`** | **Strong Copyleft (Process Boundary Required)** | **Strict separate process boundary only** (`aether-vm-x86_64.exe` / `qemu-img.exe` via documented IPC: gRPC, Win32 SHM, CLI). Zero static/dynamic linking into Apache-2.0 Rust crates! | Corresponding source offer + `GPL-2.0` text + Qt-free removal eliminates Kemu's Qt 6.5.3 provenance gap |
| **`remote-android/redroid-doc`** | `eba9a48` | `Apache-2.0` (userspace) / **`GPL-2.0`** (kernel modules) | Separate Container Boundary | Invoked strictly as an optional external Docker/Podman container via CLI/ADB (`aetherdroid-redroid`). Zero kernel code bundled. | Document ReDroid Apache-2.0 + Linux kernel GPL-2.0 obligations |
| **`SunshineStream/Sunshine`** | `a8168c2` | **`GPL-3.0-only`** | **INCOMPATIBLE WITH APACHE-2.0 LINKING** | **CONCEPTS ONLY — ZERO SOURCE CODE COPIED.** Clean-room Rust implementation in `aetherdroid-remote-proto`. | No GPL-3.0 code included |
| **`moonlight-stream/moonlight-android`** | `ac38957` | **`GPL-3.0-only`** | **INCOMPATIBLE WITH APACHE-2.0 LINKING** | **CONCEPTS & PUBLIC ANDROID API PATTERNS ONLY — ZERO SOURCE CODE COPIED.** | No GPL-3.0 code included |
| **`waydroid/waydroid`** | `c75abd0` | **`GPL-3.0-only`** | **INCOMPATIBLE WITH APACHE-2.0 LINKING** | **REJECTED for reuse.** Concepts only. | No GPL-3.0 code included |
| **`rustdesk/rustdesk`** | `8cf2266` | **`AGPL-3.0-only`** | **NETWORK COPYLEFT — STRICTLY ISOLATED** | **CONCEPTS ONLY — ZERO SOURCE CODE COPIED.** Clean-room Rust relay allowlist in `aetherdroid-remote-proto`. | No AGPL-3.0 code included |
| **`BlissOS/android_device_generic_x86_64_tablet`** | `0879044` | **`AGPL-3.0-only OR LicenseRef-Navotpala-Commercial`** | **HIGH-RISK LICENSE TRAP** | **STRICTLY REJECTED for code import.** Discovered via direct inspection of `LICENSING.md`. | Zero files copied |
| **Google Android SDK / Play Store System Images / `libndk_translation`** | Official Google Repo XML | **Google Android SDK License (Proprietary)** | **NON-REDISTRIBUTABLE** | **NEVER bundled or redistributed by AetherDroid.** Downloaded strictly on-demand by the end user under Google's license via `SdkCompatibility` backend. | Display official Google license text prior to user download |
| **Intel `libhoudini` & Commercial Emulator Assets** | N/A | **Proprietary** | **PROHIBITED** | **ZERO extraction, copying, or redistribution.** | N/A |

---

## 2. Complete Transitive Dependency-License Inventory (250 / 250 Locked Crates)

Verified programmatically via `cargo metadata --format-version 1 --locked` across `parallel-crates/Cargo.lock` (**250 total packages**, **0 unspecified manifests**, **0 GPL/AGPL-only crates**):

| SPDX License Expression | Crate Count | Compliance Determination |
|---|---:|---|
| `MIT OR Apache-2.0` / `Apache-2.0 OR MIT` / `MIT/Apache-2.0` | 154 | Permissive — fully compatible with Apache-2.0 |
| `MIT` | 33 | Permissive — retain MIT attribution |
| `Unicode-3.0` (`icu_*`, `zerovec*`, `yoke*`, `litemap`, `tinystr`, `writeable`, `potential_utf`, `zerotrie`, `zerofrom`) | 18 | Permissive Unicode data/library license — retain Unicode-3.0 notice |
| `Apache-2.0` | 11 | First-party & upstream permissive |
| `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | 5 | Permissive (elect `Apache-2.0`) |
| `MIT OR Apache-2.0 OR Zlib` / `MIT OR Zlib OR Apache-2.0` / `Zlib OR Apache-2.0 OR MIT` / `Zlib` | 8 | Permissive (elect `Apache-2.0`) |
| `BSD-3-Clause` / `BSD-3-Clause OR Apache-2.0` / `BSD-2-Clause OR Apache-2.0 OR MIT` / `MIT AND BSD-3-Clause` | 6 | Permissive — retain BSD notices |
| `ISC` / `Apache-2.0 OR ISC OR MIT` / `Apache-2.0 AND ISC` | 5 | Permissive — retain ISC notice |
| `Unlicense OR MIT` / `CC0-1.0 OR MIT-0 OR Apache-2.0` / `0BSD OR MIT OR Apache-2.0` / `Apache-2.0 OR BSL-1.0` | 5 | Permissive (elect `MIT` / `Apache-2.0`) |
| `MIT OR Apache-2.0 OR LGPL-2.1-or-later` (2 crates) | 2 | Triple-licensed — **elect `Apache-2.0` / `MIT`** (zero LGPL election) |
| `(MIT OR Apache-2.0) AND Unicode-3.0` (`unicode-ident 1.0.27`) | 1 | Permissive — retain MIT/Apache-2.0 + Unicode-3.0 notice |
| `CDLA-Permissive-2.0` (`webpki-roots 1.0.12`, inherited via `aetherdroid-link`/`reqwest`) | 1 | Permissive Mozilla CA root bundle data license — retain CDLA-Permissive-2.0 notice |
| `MPL-2.0` (`option-ext 0.2.0`, transitive via `directories` in root `aetherdroid-core`) | 1 | **Weak file-level copyleft** — unmodified Cargo crate is compatible with Apache-2.0 larger works; disclose MPL-2.0 source link in `THIRD-PARTY-NOTICES` |

### Security Scanner Audit (Parallel Workstream)
- **`gitleaks dir`** across `docs/parallel-workstream`, `parallel-crates`, `prototypes`, `sdk`: **0 leaks (exit 0)**.
- **`trivy fs --scanners vuln,secret,misconfig --severity HIGH,CRITICAL`** on `parallel-crates`: **0 vulnerabilities, 0 secrets, 0 misconfigurations (exit 0)**.
- **`osv-scanner scan source -r parallel-crates`**: **0 Critical, 0 High, 0 Medium, 0 Low**. Reports 1 unfixed informational advisory (`RUSTSEC-2026-0543` on inherited `chrono 0.4.46`, no upstream fix available as of 2026-12-28; tracked transparently for workspace-wide upgrade once upstream releases a patch).

### Non-Rust Prototype & SDK Dependencies
1. **`sdk/python/aetherdroid_agent/`:** **Zero external PyPI dependencies** (Python 3 standard library only — `urllib`, `json`, `typing`, `unittest`).
2. **`prototypes/aether-home-next/` (Kotlin/Compose):** Uses only Google `androidx.*` (`Apache-2.0`), `kotlinx-coroutines` (`Apache-2.0`), Android SDK public APIs, and `junit:junit` (`EPL-1.0`, test-only). Zero proprietary icons, wallpapers, or fonts copied.
3. **`prototypes/design-system-showcase/`:** 100% original zero-CDN HTML/CSS/SVG using OS system fonts (`Segoe UI Variable`, `Roboto`, `Cascadia Mono`) and original inline 1.5 px SVG vector icons.
