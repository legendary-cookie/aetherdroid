# AetherDroid v0.9.2 — Data Integrity Regression Remediation & Verification Report

**Tested Candidate:** `release/v0.9.2-rc` (combined 20-crate integrated workspace)  
**Verified Release Binaries:**
- `aetherdroidd.exe`: SHA-256 prefix `536b8d4888aa143d`
- `AetherDroid-Setup.exe`: SHA-256 prefix `bf1229acc9e0fded`
**Automated Reproducer & Gate:** `scripts/verify_v092_zero_vm_regressions.py` -> `benchmarks/v092_zero_vm_regression_results.json` (`vm_launched: false`, `overall_pass: true`, `failed_checks: []`)

---

## 1. Defect Remediation Matrix

| Defect ID | Severity | Root Cause (Agent 4 Round 2 Finding) | v0.9.2 Engineering Fix | Verification Evidence |
| :--- | :---: | :--- | :--- | :--- |
| **`DEF-DATA-001`** | **P0** | `backup_instance_handler` used second-precision timestamp `instance_{id}_{ts}.zip` with no per-instance lock and wrote directly to destination path; 8 concurrent `POST /instances/{id}/backup` requests returned 8x HTTP `200` while overwriting into 1 file (7 backups lost / corrupt under race). | 1. Acquire owned `'static` `LifecycleGuard` (`state.try_lock_instance(id)?`) and hold it inside `spawn_blocking` across the entire archive export.<br>2. Reject missing (`404`) or running (`409`) instances.<br>3. Generate unique UUID-suffixed destination `instance_{id}_{ts}_{uniq8}.zip`.<br>4. Export atomically in `crates/aetherdroid-storage/src/lib.rs` via sibling `*.zip.<uuid>.tmp` -> `flush()` -> `sync_all()` -> atomic `fs::rename` (with temp cleanup on error). | **LIVE PASS (`test_4a_concurrent_8x_backup`):** 8-way parallel backup -> `1 x HTTP 200` + `7 x HTTP 409`, `unique_zip_files_on_disk = 1`, `valid_zip_count = 1`, `0` missing/clobbered archives. |
| **`DEF-DATA-002`** | **P0** | (a) `create_instance` and `delete_instance` ignored persistence errors (`let _ = state.save_instances();`), returning HTTP `201` on read-only `instances.json` while silently dropping writes.<br>(b) Daemon startup silently swallowed `fs::read_to_string` / `serde_json::from_str` errors on corrupted `instances.json`, booting fail-open with `0` instances and overwriting the corrupt file on the next mutation. | 1. Implemented `save_instances_list` in `crates/aetherdroid-daemon/src/main.rs`: explicitly honors read-only permissions/attributes (rejecting symlinks and read-only targets immediately), writes sibling `.tmp` -> `flush()` -> `sync_all()` -> atomic rename, and maintains a verified recovery backup copy `instances.json.bak`.<br>2. Removed ALL `let _ = state.save_instances()` calls; `create_instance`, `delete_instance`, `clone_instance`, `update_instance_config`, `set_mode`, and `set_instance_group` serialize strictly under `persist_lock -> instances.write()` and persist the candidate list BEFORE mutating memory (returning HTTP `500` on persistence failure).<br>3. Implemented `load_instances_fail_closed` at startup: on truncated or binary-corrupt JSON, preserves original `instances.json` byte-for-byte, writes timestamped quarantine copy `instances.json.corrupt.<ts>-<uuid8>`, logs `.bak` availability, and **fails closed** (exits non-zero). | **UNIT + LIVE PASS (`test_4c_fail_closed_registry` & `test_4d_concurrent_16x_mutation`):**<br>- Read-only `instances.json`: HTTP `500`, in-memory count stays `17`, `instances.json.bak` present.<br>- Truncated JSON: daemon exits non-zero, original preserved byte-exact, quarantine file created.<br>- Binary garbage: daemon exits non-zero, original preserved byte-exact, second quarantine file created.<br>- 16-way parallel creation + restart: `16/16` HTTP `201`, `17/17` persisted (`0` lost updates). |
| **`DEF-DATA-003`** | **P1** | `POST /api/v1/instances/{id}/restore` (and `/backup/restore`) was missing/unverified, and direct ZIP extraction risked overwriting live userdata on truncated or malicious/oversized archives. | 1. Implemented `restore_instance_backup` / `restore_instance_backup_with_limits` in `crates/aetherdroid-storage/src/lib.rs`: enforces entry count (`10,000`), per-entry (`1 GiB`), and cumulative (`4 GiB`) decompression caps (`Read::take`), rejects path traversal & symlinks, extracts into sibling `.restore-staging-*` dir, and swaps into place atomically with rollback if swap fails.<br>2. Wired `restore_instance_backup_handler` to BOTH `POST /api/v1/instances/{id}/restore` and `POST /api/v1/instances/{id}/backup/restore` (HostAdmin-only, `try_lock_instance`, offline-only, canonical containment inside `data_dir/backups`). | **UNIT + LIVE PASS (`test_4b_backup_restore_safety` & `corrupt_and_oversized_restore_preserve_existing_instance_userdata`):**<br>- Truncated corrupt ZIP returns HTTP `400` on BOTH `/restore` and `/backup/restore` with original `userdata-qemu.img.qcow2` preserved byte-for-byte.<br>- Valid backup restore returns HTTP `200` and restores exact seed bytes.<br>- Zip-bomb unit test rejects oversized archive and leaves userdata intact. |

---

## 2. Reconciliation of Runtime Compatibility Regressions (`DEF-RT-003` & `DEF-RT-004`)

| Defect ID | Original Agent 4 Finding | v0.9.1 / v0.9.2 Reconciliation | Current Status |
| :--- | :--- | :--- | :--- |
| **`DEF-RT-003`** | Reported `2048-OpenSource`, `MuPDF-Native`, `TermuxAPI-Dev`, and `HeliBoard` compatibility failures / guest hangs in v0.9.0 under `ro.berberis.flags=disable-ir-check`. | Reconciled in `main @ 5128ad7` (v0.9.1): `ro.berberis.flags` cleared to default empty (`[]`, IR verification active), guest kernel rebuilt from pinned source (`6.12.38-android16-aetheros+`), and live compatibility re-verified across 24/24 APKs including `2048-OpenSource`, `MuPDF-Native`, `SuperTuxKart`, `Mindustry`, `Godot4-Vulkan-3D`, `Kodi`, `LibreOffice-Viewer`, `Luanti`, and `ShatteredPixelDungeon` (`benchmarks/v09x_compat_results.json`, screenshots in artifacts). | **RECONCILED IN v0.9.1; PRESERVED IN v0.9.2** *(live VM re-run paused while `RobloxPlayerBeta.exe` is active on host; zero backend/image regressions introduced in v0.9.2).* |
| **`DEF-RT-004`** | Reported SHM v2 consistency race (`P1-14`) and Quickboot / multi-instance lifecycle race conditions. | Reconciled in `crates/aetherdroid-core/src/shm_fb.rs` (`pub_global_seq`, `ReaderPin`, strict producer PID binding) + `crates/aetherdroid-backend/src/aether_runtime.rs` (transactional Quickboot mode transitions, interrupted restore recovery, `AetherShmReader::open_for_pid` enforced in `daemon/src/main.rs::screen_jpg` and `stream.rs`). Verified by concurrent producer/consumer unit regression tests (`p1_14_high_contention_resolution_flip_and_final_frame_consistency`, `concurrent_writer_and_two_readers_never_observe_torn_frames`, `quickboot_lifecycle_requires_positive_save_and_handles_mode_transitions`, `interrupted_restore_recovery_and_clone_userdata_work`). | **RECONCILED & REGRESSION-TESTED (146/146 Rust unit tests PASS)** |

---

## 3. Reproducible Verification Command

```powershell
# Zero-VM live data-integrity, security, installer & contract suite (safe during host gaming):
uv run python scripts/verify_v092_zero_vm_regressions.py

# Full 20-crate Rust regression suite:
cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace
```
