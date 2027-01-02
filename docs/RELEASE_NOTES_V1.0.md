# AetherDroid v1.0 Release Notes

**Release Status:** Local Release Candidate / Source-Build Distribution (`public binary redistribution hold active` — see [LICENSING_REDISTRIBUTION_GATE.md](LICENSING_REDISTRIBUTION_GATE.md))  
**Workspace Package Version:** `0.9.0` (v1.0 integration milestone; local staging bundle tagged `v1.0.0`)

---

## Highlights

### 1. Permissive `crosvm` Windows WHPX VMM Transition
- **Permissive `crosvm` Windows WHPX VMM Transition (`aether-crosvm-whpx @ b671385`):** Replaced legacy GPL-2.0-only QEMU 2.12 as the target v1.0 host VMM with our BSD-3-Clause Windows WHPX `crosvm` fork, hardened after independent Claude Opus 5.5 review (Dekker `SeqCst` seqlock handshake, 250ms stale-pin reclamation, release-ordered `magic`, cursor flush + `ErrInvalidResourceId` preservation).
- **Stage 1 (`backend=2d` + Cuttlefish `pastel` guest SwiftShader):** Verified interactive `AetherOS 16` (`aether_crosvm_x86_64`) boot (`sys.boot_completed=1`, `< 8 s` warm boot), loopback-only ADB forwarding (`306a3cf`), networking (`eth0`), app installation/launch (`SimpleCalculator.apk`), clean `adb shell reboot -p` shutdown, and reboot persistence.
- **Stage 2 (`backend=gfxstream` + Mesa Lavapipe):** Verified **9.9 s** boot to `sys.boot_completed=1` with `verify-no-hw-vulkan` PASS (`libvulkan_lvp.dll`, `blocked_hw=[]`, zero hardware GPU DLLs loaded).
- Added capability-based GPU backend selection (`a2cb656`) that fails closed to software rendering (`GfxstreamLavapipe` / `Software2d`) whenever `SafeSoftwareQa` or `driver_health_hold` is active.

### 2. Quad-Buffered Win32 SHM v2 Display Transport with Dirty-Rect Updates
- Hardened quad-buffered Win32 Named Shared Memory framebuffer (`Local\AetherDroidFB_*`) with Owner-only SDDL DACL (`D:P(A;;GA;;;OW)`), `ERROR_ALREADY_EXISTS` squatting protection on both mapping and event handles (`aether-crosvm-whpx @ 15a3d34`), per-slot reader pinning, and strict monotonic publication sequences.
- Verified live `1280x720` RGBA/BGRA capture on Windows `crosvm.exe` (`shm_live_frame.png`).
- Added backward-compatible dirty-rectangle row-slice updates (`aether-crosvm-whpx @ 24c2ae1`, `aetherdroid @ c9f7401`, `AETHER_SHM_SLOT_FLAG_DIRTY_RECT`) to reduce memory bandwidth on partial UI updates.

### 3. Host Safety & Machine-Wide `Aether Lab Coordinator` (`aether-lab.exe`)
- Enforced single machine-wide coordination state under `C:\ProgramData\aetherdroid\lab-coordinator` (Win32 `LockFileEx`, atomic `ReplaceFileW`, append-only `sessions.jsonl`).
- Added automatic active-game detection (blocks VM launches while host games run), Windows Event Log driver-health hold scanning, continuous lifetime post-spawn software-isolation watchdog (`fd6efc8`, `c302a04`, `c9f7401`), GPU lifecycle cooldowns, and fail-closed `EMERGENCY_STOP` sentinels.

### 4. Pure-Rust Native Desktop GUI & Verified Windows Installer
- **Desktop Shell (`AetherDroid.exe`):** Zero Qt, zero Electron, zero WebView2 (`egui`/`eframe`). Added FPS/keymap HUD polish (`c9f7401`), empty-state CTA (`a2cb656`), and fail-closed daemon OS PID + SHA-256 + `protocol_version >= 2` verification.
- **Installer & Package Pipeline (`AetherDroid-Setup.exe` & `scripts/build_release_package.ps1`):**
  - Transactional staging with strict 1:1 external `SHA256SUMS.txt` verification, automatic `.rollback\` snapshots, repair, rollback (including `.portable` reconciliation and nested directory pruning), clean uninstall, and `preflight` host readiness JSON checks.
  - Added `scripts/build_release_package.ps1` producing both an installer payload (`dist\installer-payload\` + `SHA256SUMS.txt` + `release-manifest.json`) and a portable archive (`dist\AetherDroid-v1.0.0-portable-win64.zip` with `portable.flag`, `SHA256SUMS.txt`, and `REDISTRIBUTION_HOLD_NOTICE.txt`), plus `-VerifySetupE2E` end-to-end lifecycle verification.

### 5. AetherLink Remote Companion & Security Hardening
- Hardened `aetherdroid-link` (24/24 unit tests PASS: scoped RBAC, replay protection, relay SSRF allowlist, Tailscale detection; custom P2P crypto removed in `0bf806c`).
- Enforced pinned ECDSA P-256 HTTPS TLS (`--allow-remote` keeps plaintext HTTP pinned to `127.0.0.1:47290`), zero-secret UDP `47295` LAN discovery beacons, and QR pairing URIs (`aetherlink://pair?...`).
- Verified `AetherLink` Android companion (`aetherlink-android-rc @ e8f9f2a`, Gradle 8.10.2 with `LockMode.STRICT` + 0-CVE `app/gradle.lockfile`, QR token-leak fix, generation-token `H264StreamPlayer` stop/start safety, trailing-edge `NetworkMonitor`, fail-closed Android Keystore `SavedHostsStore`) on physical Samsung Galaxy S22 Ultra (Android 14 Enforcing): pinned TLS pairing/revocation + **synthetic media transport E2E** (`602` HW-decoded `c2.qti.avc.decoder` frames @ `29.9 FPS avg`, `3 ms avg` decode, `0` drops, `6/6` touch/swipe/key events, `0` crashes).

---

## Documentation Added / Updated in v1.0

- [INSTALLATION.md](INSTALLATION.md) — WHPX prerequisites, verified installer, portable mode, upgrade, repair, rollback, and uninstall
- [SYSTEM_REQUIREMENTS.md](SYSTEM_REQUIREMENTS.md) — Hardware requirements, Intel/AMD/NVIDIA GPU tiers, and Lavapipe / 2D software fallbacks
- [TROUBLESHOOTING.md](TROUBLESHOOTING.md) — WHPX, driver holds, LabCoordinator active-game pause, ADB/firewall, and AetherLink TLS/QR pairing
- [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) — Honest accounting of RX 9070 XT driver hold, pending AOSP 11/12L builds, SELinux enforcing soak, and redistribution hold
- [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) — Complete workspace crate license inventory from `cargo metadata` plus `crosvm`, AOSP, Mesa/Lavapipe, and ZXing notices
- [CROSVM_WHPX_BOOT_EVIDENCE.md](CROSVM_WHPX_BOOT_EVIDENCE.md) — Updated with verified 9.9 s `gfxstream` + Lavapipe boot, live `1280x720` SHM v2 verification, and dirty-rect commit `24c2ae1`
- [VERIFICATION_MATRIX.md](VERIFICATION_MATRIX.md) — Component-by-component verification status

---

## Known Limitations & Compliance Notice

Please review [KNOWN_LIMITATIONS.md](KNOWN_LIMITATIONS.md) and [LICENSING_REDISTRIBUTION_GATE.md](LICENSING_REDISTRIBUTION_GATE.md) before staging or testing:
- AMD Radeon RX 9070 XT hardware Vulkan QA remains under `driver_health_hold = true`.
- Full AOSP 11 / 12L builds and sustained `crosvm` SELinux `Enforcing` + continuous `gfxstream` SHM soaks remain pending an idle host window.
- Public binary redistribution of VM runtimes and guest kernels remains on hold; all release packages built by `scripts/build_release_package.ps1` are for local staging and verification only and never bundle proprietary Google SDK or GMS binaries.
