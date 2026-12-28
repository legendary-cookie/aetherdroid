# AetherDroid v0.9.1 Consumer Integration Hardening — Agent 4 Verification Handoff

**Date:** 2026-12-28  
**Author:** Agent 2 (Parallel Consumer Integration Workstream)  
**Target Verification:** Agent 4 (Independent QA) against the exact commit revisions below.  
**Host Stability Compliance:** Zero unattended host-Vulkan multi-VM tests executed; all automated live verification ran with zero host-Vulkan VMs under the project-wide runtime safety directive (`lab_safety.rs` + canonical `EMERGENCY_STOP` sentinels).

---

## 1. Exact Candidate Revisions & Preserved Branches

| Repository | Integration Branch | Base | Original Preserved Branches (Untouched) |
|---|---|---|---|
| `legendary-cookie/aetherdroid` | `feat/v091-consumer-hardening` | `origin/main` (`v0.9.1` @ `5128ad7`) | `main`, `feature/parallel-research-integration` (`d8312ce`), PR #1 (`feat/v090-parallel-integration`), PR #3 (`feat/phase3-consumer-completion`) |
| `legendary-cookie/aetherlink-android` | `feat/v091-consumer-hardening` | `feat/phase3-consumer-completion` (`8f18cf4`) | `main`, PR #1 (`feat/v090-parallel-integration`), PR #3 (`feat/phase3-consumer-completion`) |

> Note: Agent 3's Android 13+ adaptive launcher icon assets (`res/drawable/ic_launcher_*.xml`, `res/mipmap-anydpi-v26/*`) from `origin/feat/professional-product-design` were integrated cleanly into `aetherlink-android` without disturbing Agent 3's design branch or desktop design ownership. Neither branch has been merged into `main`.

---

## 2. Assigned Defect Register Resolution Matrix

| Defect ID | Severity | Summary of Fix | Automated + Live Verification |
|---|---|---|---|
| **DEF-SEC-002** | P1 | Normalized slash/UNC/`\\?\`/`\\.\` prefixes with UTF-8 safe ASCII drive helpers (zero panic on multibyte paths); blocked symlinks, ADS, drive roots, system directories, `:\users\*` (except `Public`), credential filenames, daemon `data_dir` (and its ancestors); enforced fail-closed regular non-symlink file check in `validate_push_file_with_blocked_roots` before instance-running check. | `aetherdroid-security` unit tests + live `test_v091_hardening_live.ps1` (all 5 bypass vectors returned HTTP `403`). |
| **DEF-SEC-003** | P1 | Per-generation atomic pairing failure & burst throttle (pre-pairing noise never locks out fresh codes; 1 wrong guess never kills active code); post-auth bounded 4096-entry 300s-TTL replay nonce & split rate-limiting (600 rpm management / 6000 rpm interactive input / `/release-inputs` exempt from 429); empty `allowed_instances` denies non-Admin devices; desktop GUI submits selected instance IDs during pairing. | `aetherdroid-link` 18/18 tests + live `test_v091_hardening_live.ps1` (pairing survival, replay `409`). |
| **DEF-SEC-004** | P1 | Restricted `/api/v1/link/logs`, `/api/v1/host`, `/api/v1/profiler` to HostAdmin; gated `/api/v1/link/monitors` behind `desktop_authorized`; blocked `Viewer` on `/display-transport` and redacted `metrics.pid` in `/instances`; required Admin on `/trim` and returned `404` on stopped instances; rejected percent-encoded/non-canonical UUID segments before Axum `Path<Uuid>` decode. | `aetherdroid-daemon` 21/21 tests + live `test_v091_hardening_live.ps1` (all Viewer `403`s + stopped `/trim` `404`). |
| **DEF-SEC-006** / **DEF-DATA-003** | P1 | Fail-closed unlisted entry blocking for both ZIP and directory installer payloads under checksums; sibling staging + exact `take(min(single, remaining) + 1)` decompression caps; transactional pre-commit backup preservation + atomic `MoveFileExW` manifest swap; `.aetherdroid-backup.json` SHA-256 backup manifest + non-empty disk validation before destructive restore swap; atomic `MoveFileExW` export without pre-deletion. | `aetherdroid-setup` 6/6 tests + `aetherdroid-storage` 2/2 tests + live `AetherDroid-Setup.exe` unlisted-DLL rejection (`exit=1`). |
| **DEF-SEC-007** | P2 | Single atomic Win32 `SetNamedSecurityInfoW` kernel DACL replacement (`D:P(A;;GA;;;OW)`) on `api.token` and `tls/server.key.hex`; existing token load fails closed if ACL hardening fails. | Live `Get-Acl` check (`AreAccessRulesProtected=True`, zero `Users`/`Everyone` ACEs). |
| **DEF-SEC-010** | P2 | Runtime `POST /api/v1/settings` rejects `data_dir`/`images_dir`/`instances_dir` mutations (`403`); `screen_jpg` uses `AetherShmReader::open_for_pid`; `H264StreamPlayer.kt` enforces 4 MB `MAX_NAL_BYTES` cap. | Live `POST /settings` `403` + Rust/Gradle builds. |
| **DEF-LINK-001** | P1 | Implemented synchronized 24-byte `AETH` v1 framed 48 kHz stereo S16LE remote audio streaming (`GET /api/v1/instances/{id}/stream.audio` via Win32 WASAPI process loopback with isolated silence fallback — never leaks desktop audio — and `GET /api/v1/link/desktop/stream.audio` via desktop loopback gated strictly behind `desktop_authorized`), shared `X-Aether-Stream-Clock-Us` header on all video & audio routes, and Android `AudioJitterBuffer` + `AudioStreamPlayer` (`AudioTrack` `USAGE_GAME` `PERFORMANCE_MODE_LOW_LATENCY`) with mute & A/V offset telemetry. | Rust audio unit tests + live `wasapi_desktop_loopback` 24-byte `AETH` frame verification + Android `AudioJitterBufferTest`. |
| **DEF-LINK-002** | P1 | Built-in self-signed ECDSA P-256 HTTPS listener (`--tls-port`, auto-enabled on `port+1` under `--allow-remote`) with owner-only key storage, SHA-256 fingerprint advertised in `/health`, `/link/config`, `/link/pair`, bounded handshake/connection semaphores + 5s handshake / 10s header / 5s pairing-body timeouts, and Android `PinnedTls` fail-closed SHA-256 leaf-cert pinning. | Rust live TLS 1.3 test + live `Tls13` pin-match check + Android `PinnedTlsTest`. |
| **Bounded Input Queue** | Prompt Req | Replaced `Channel.UNLIMITED` in `aetherlink-android` with `BoundedInputQueue` (`maxCapacity = 64`, `essentialReserve = 32`), evicting only stale `CONTINUOUS` drags/stick moves under backpressure and guaranteeing ordered `ESSENTIAL` down/up/key/button releases + `closeWithRelease`. | `BoundedInputQueueTest` (300-move flood drops >200 moves, delivers 100% of essentials & final `RELEASE-ALL` in order). |
| **DEF-PKG-001..005** | P1/P2 | Replaced legacy unverified SDK download & unconstrained `Remove-Item` in `packaging/*.ps1`; added deferred `AetherDroid-Setup.exe` self-delete; `--purge-data` cleans both canonical `ProjectDirs` and legacy dirs; `preflight` reports `free_disk_mb` and checks canonical `ProjectDirs`; GUI accepts `--port` and `--data-dir` CLI overrides. | `aetherdroid-setup` tests + live `AetherDroid-Setup.exe preflight` (`free_disk_mb` verified). |

---

## 3. Verification Evidence Summary

1. **Rust Quality Gates (`aetherdroid`):**
   - `cargo fmt --all -- --check`: **PASS**
   - `cargo clippy --workspace --all-targets -j 2 -- -D warnings`: **PASS (0 warnings)**
   - `cargo test --workspace -j 2`: **PASS (all workspace unit tests pass)**
   - `scripts/test_v091_hardening_live.ps1` (isolated HTTP + HTTPS daemon, zero host-Vulkan VMs): **PASS (8/8 live gates including `Tls13` pin match, NTFS protected DACL, `wasapi_desktop_loopback` framed audio, RBAC `403`/`404`, replay `409`, `AetherDroid-Setup.exe` fail-closed zip rejection)**
   - Live `SafeSoftwareQa` single-VM guest audio probe (`aether-vm-x86_64.exe`, `amdvlk64.dll` NOT loaded, `libvulkan_lvp.dll` loaded): **PASS (`GET /api/v1/instances/{id}/stream.audio` returned HTTP 200, `X-Aether-Audio-Source: wasapi_process_loopback`, 24-byte `AETH` header + `3840 B` PCM)**
2. **Android Quality Gates (`aetherlink-android` @ `9998f42`):**
   - Gradle `:app:testDebugUnitTest :app:assembleDebug --no-daemon`: **PASS (0 warnings, all unit tests pass including decoupled `AudioStreamPlayer` + non-dropping `InputPriority.ESSENTIAL_RELEASE` in `BoundedInputQueueTest`)**
3. **Security Scanners:**
   - `gitleaks dir . --redact --no-banner` (both repos): **0 leaks**
   - `osv-scanner scan source -r .`: **0 Critical / 0 High / 0 Medium / 0 Low**
4. **Independent Cross-Family Risk-Gate Reviews (`codex gpt-6.3-astra`):**
   - Round 1 identified 2 P0 + 11 P1 -> all fixed in `ea58e0e` / `33a8769`.
   - Round 2 verified 0 P0 and narrowed to 5 P1 -> 2 closed in `496c9de`, final 3 (`P1-06`, `P1-09`, `P1-10`) closed in the final hardening commit.

---

## 4. Honest Residual Limitations & Unverified Hardware Items

- **Physical Samsung Galaxy S22 Ultra (`R5CT43RHBYV`):** Observed connected via ADB in locked state (`showing=true`, `screenState=SCREEN_STATE_OFF`) during this run. Per directive, the lockscreen was NOT bypassed. Physical phone-side MediaCodec H.264 + `AudioTrack` end-to-end playback and input-to-display latency measurement remain pending an authorized unlocked-device testing window with the user.
- **Android 9–15 System Images:** Catalog entries remain honestly labeled (`manual_sdk_download` / `planned_experimental`); independently built AetherOS images remain Android 16 only pending coordination with Agent 1.
- **Audio Playout Architecture (Non-Blocking P2):** `AudioStreamPlayer.kt` reads framed audio and writes blocking `AudioTrack` on a single worker thread (jitter concealment during hard TCP stalls can be improved in a follow-up by decoupling reader and playout threads).
- **Overall Project Release Gate:** Agent 2 does NOT declare the overall AetherDroid project complete; final verification against these exact candidate revisions belongs to Agent 4 and merge integration belongs to Agent 1.
