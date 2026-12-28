#!/usr/bin/env python3
"""Independently reproducible DEF-RT-003 (native/3D) & DEF-RT-004 (pure noarch) compatibility
regression harness governed strictly by the machine-wide Aether Lab Coordinator.

Hardened against Codex Rounds 7 & 8 (R7-P1-05/06, R7-P2-05/06, R8-P1-02, R8-P2-03/04/06):
- Structural zero-VM contract check (`--verify-contracts` ALWAYS exits before any VM launch and
  sends `validate_only: true` on `/api/v1/lab/instances/{id}/start` so a VM can never spawn).
- Strict `aether-lab status --json` schema validation including every nested `ObservedProcess`
  record (`pid`, non-empty `name`, `memory_mb`, `start_time_unix`).
- Full 64-character SHA-256 digest pinning on every corpus APK.
- Unique per-invocation non-symlink temporary directory confined strictly inside `target/`.
- Live run (only when invoked WITHOUT `--verify-contracts`/`--preflight-only` on an idle host)
  verifies authoritative non-empty `adb_serial`, policy adoption via `/api/v1/lab/instances/{id}/adopt`,
  APK install, launch, tap exit code, guest `pidof`, `metrics.state == "running"`, and uninstall.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RELEASE_DIR = ROOT / "target" / "release"
LAB_EXE = RELEASE_DIR / "aether-lab.exe"
DAEMON_EXE = RELEASE_DIR / "aetherdroidd.exe"
RT_ROOT = ROOT / "runtime" / "aether-runtime"
OS_ROOT = ROOT / "runtime" / "aether-os"
ADB_EXE = ROOT / "runtime" / "platform-tools" / "adb.exe"
APK_DIR = ROOT / "test-apks"
OUT_JSON = ROOT / "benchmarks" / "v092_def_rt_003_004_regression.json"

CORPUS = [
    {
        "defect": "DEF-RT-003",
        "category": "native_3d",
        "apk": "MuPDF-Native.apk",
        "package": "com.artifex.mupdf.viewer.app",
        "expected_sha256": "18c1f0b47d89870ddbf3b93d4f4d444e479c686377c696ef54dbe0e73a7b0a0e",
    },
    {
        "defect": "DEF-RT-003",
        "category": "native_3d",
        "apk": "Luanti-Minetest-3D.apk",
        "package": "net.minetest.minetest",
        "expected_sha256": "6244e68e0d40caec7864b852aea1a15b8b43d650a6ea21d2e76b925b4d89dfac",
    },
    {
        "defect": "DEF-RT-003",
        "category": "native_3d",
        "apk": "Kodi-Media.apk",
        "package": "org.xbmc.kodi",
        "expected_sha256": "2ced80c56809f73a21726cefc406233cc143566333cea6882af67576a0852407",
    },
    {
        "defect": "DEF-RT-003",
        "category": "native_3d",
        "apk": "LibreOffice-Viewer.apk",
        "package": "org.documentfoundation.libreoffice",
        "expected_sha256": "17f989dca2296b7293829e37062a28ba84203fa1ad7d3ff8dee60b57d486434c",
    },
    {
        "defect": "DEF-RT-004",
        "category": "noarch_dex",
        "apk": "2048-OpenSource.apk",
        "package": "com.uberspot.a2048",
        "expected_sha256": "7c66ccdf3d1fb9fd18d2a088f34bde4069c1107e4fc4b787b18012d7021df17f",
    },
    {
        "defect": "DEF-RT-004",
        "category": "noarch_dex",
        "apk": "AndorsTrail-RPG.apk",
        "package": "com.gpl.rpg.AndorsTrail",
        "expected_sha256": "a8c755d2851fb617cd9b82d46864b1c75f9a4f443fa098a4b34124ae61577543",
    },
]


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def is_reparse_or_symlink(p: Path) -> bool:
    if p.is_symlink():
        return True
    if os.name == "nt" and p.exists():
        try:
            st = os.lstat(p)
            return bool(getattr(st, "st_file_attributes", 0) & 0x0400)
        except OSError:
            return True
    return False


def create_isolated_temp_dir(prefix: str) -> Path:
    target_dir = ROOT / "target"
    if not target_dir.is_dir() or is_reparse_or_symlink(target_dir):
        raise RuntimeError(f"refusing unsafe target dir: {target_dir}")
    created = Path(tempfile.mkdtemp(prefix=prefix, dir=str(target_dir)))
    resolved_target = target_dir.resolve(strict=True)
    resolved_created = created.resolve(strict=True)
    if not resolved_created.is_relative_to(resolved_target) or is_reparse_or_symlink(created):
        raise RuntimeError(f"created temp dir escaped target containment: {created}")
    return created


def safe_cleanup_temp_dir(created: Path):
    target_dir = (ROOT / "target").resolve(strict=True)
    if created.exists() and not is_reparse_or_symlink(created):
        if created.resolve(strict=True).is_relative_to(target_dir):
            shutil.rmtree(created)


def api(base: str, method: str, path: str, token: str | None = None, body: dict | None = None, timeout: int = 30) -> tuple[int, str]:
    headers = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = None
    if body is not None:
        data = json.dumps(body).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(base + path, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", errors="replace")
    except Exception as e:
        return -1, str(e)


U32_MAX = (1 << 32) - 1
U64_MAX = (1 << 64) - 1


def validate_lab_status_payload(data: object) -> dict:
    """Strictly validate `aether-lab status --json` schema including exact Rust u32/u64 bounds on
    every nested `ObservedProcess` record (`R7-P1-06` / `R8-P2-03` / `R9-P2-02`)."""
    if not isinstance(data, dict):
        raise RuntimeError("aether-lab status did not return a JSON object")
    required_types = {
        "emergency_stop_active": bool,
        "active_gaming_processes": list,
        "driver_hold_blocks_hw_qa": bool,
    }
    for key, typ in required_types.items():
        if key not in data or not isinstance(data[key], typ):
            raise RuntimeError(f"aether-lab status missing or malformed required safety field `{key}`")
    for idx, proc in enumerate(data["active_gaming_processes"]):
        if not isinstance(proc, dict):
            raise RuntimeError(f"active_gaming_processes[{idx}] is not an object")
        pid = proc.get("pid")
        name = proc.get("name")
        mem = proc.get("memory_mb")
        start_ts = proc.get("start_time_unix")
        if (
            not isinstance(pid, int) or isinstance(pid, bool) or not (1 <= pid <= U32_MAX)
            or not isinstance(name, str) or not name.strip()
            or not isinstance(mem, int) or isinstance(mem, bool) or not (0 <= mem <= U64_MAX)
            or not isinstance(start_ts, int) or isinstance(start_ts, bool) or not (0 <= start_ts <= U64_MAX)
        ):
            raise RuntimeError(f"active_gaming_processes[{idx}] failed ObservedProcess schema validation: {proc}")
    return data


def self_test_lab_status_validator() -> bool:
    """Regression assertions proving malformed / out-of-range ObservedProcess records are rejected (R9-P2-02)."""
    base_good = {
        "emergency_stop_active": False,
        "active_gaming_processes": [{"pid": 1234, "name": "Game.exe", "memory_mb": 512, "start_time_unix": 1700000000}],
        "driver_hold_blocks_hw_qa": False,
    }
    validate_lab_status_payload(base_good)
    bad_cases = [
        {"emergency_stop_active": False, "active_gaming_processes": [{"pid": True, "name": "G.exe", "memory_mb": 1, "start_time_unix": 1}], "driver_hold_blocks_hw_qa": False},
        {"emergency_stop_active": False, "active_gaming_processes": [{"pid": U32_MAX + 1, "name": "G.exe", "memory_mb": 1, "start_time_unix": 1}], "driver_hold_blocks_hw_qa": False},
        {"emergency_stop_active": False, "active_gaming_processes": [{"pid": 10, "name": "G.exe", "memory_mb": U64_MAX + 1, "start_time_unix": 1}], "driver_hold_blocks_hw_qa": False},
        {"emergency_stop_active": False, "active_gaming_processes": [{"pid": 10, "name": "G.exe", "memory_mb": 1, "start_time_unix": U64_MAX + 1}], "driver_hold_blocks_hw_qa": False},
        {"emergency_stop_active": False, "active_gaming_processes": [{"pid": 10, "name": "", "memory_mb": 1, "start_time_unix": 1}], "driver_hold_blocks_hw_qa": False},
    ]
    for bad in bad_cases:
        try:
            validate_lab_status_payload(bad)
        except RuntimeError:
            continue
        raise RuntimeError(f"validator unexpectedly accepted malformed payload: {bad}")
    return True


def query_lab_status_strict() -> dict:
    p = subprocess.run([str(LAB_EXE), "status", "--json"], capture_output=True, text=True, timeout=20)
    if p.returncode != 0:
        raise RuntimeError(f"aether-lab status failed ({p.returncode}): {p.stderr.strip()}")
    return validate_lab_status_payload(json.loads(p.stdout))


def audit_apk_corpus() -> list[dict]:
    items = []
    for entry in CORPUS:
        apk_path = APK_DIR / entry["apk"]
        present = apk_path.is_file() and not is_reparse_or_symlink(apk_path)
        actual_sha256 = sha256_file(apk_path) if present else None
        expected_sha256 = entry["expected_sha256"]
        items.append({
            "defect": entry["defect"],
            "category": entry["category"],
            "apk": entry["apk"],
            "package": entry["package"],
            "present": present,
            "size_bytes": apk_path.stat().st_size if present else 0,
            "expected_sha256": expected_sha256,
            "sha256": actual_sha256,
            "sha256_verified": present and actual_sha256 == expected_sha256,
        })
    return items


def build_create_instance_payload(policy: str) -> dict:
    return {
        "name": "Compat-RT003-RT004",
        "image_id": "aetheros-16-gaming",
        "mode": "afk",
        "vcpus": 4,
        "ram_mb": 3072,
        "disk_size_gb": 12,
        "width": 1280,
        "height": 720,
        "backend": "aether_runtime",
        "graphics": "swift_shader" if policy == "safe_software_qa" else "vulkan",
    }


def verify_daemon_contracts_zero_vm(policy: str, expected_block_reason: str | None) -> dict:
    """Deterministic zero-VM verification of exact daemon API contracts (`R8-P1-02` / `R9-P2-02` / `R9-P2-03`).
    Sends `validate_only: true` on `/api/v1/lab/instances/{id}/start`, which structurally cannot
    launch any VM, and verifies the machine-readable `block_reason` returned by the daemon."""
    validator_self_test_ok = self_test_lab_status_validator()
    tmp_dir = create_isolated_temp_dir("qa-compat-contract-")
    port = free_port()
    base = f"http://127.0.0.1:{port}"
    env = os.environ.copy()
    env["AETHERDROID_RUNTIME_ROOT"] = str(RT_ROOT)
    env["AETHERDROID_OS_IMAGES_DIR"] = str(OS_ROOT)
    env["AETHER_GRAPHICS_POLICY"] = policy
    daemon = subprocess.Popen(
        [str(DAEMON_EXE), "--bind", "127.0.0.1", "--port", str(port), "--data-dir", str(tmp_dir)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        healthy = False
        for _ in range(80):
            if api(base, "GET", "/api/v1/health")[0] == 200:
                healthy = True
                break
            time.sleep(0.1)
        if not healthy:
            raise RuntimeError("contract verification daemon failed to start")
        tok = (tmp_dir / "api.token").read_text(encoding="utf-8").strip()

        st_c, b_c = api(base, "POST", "/api/v1/instances", tok, build_create_instance_payload(policy))
        inst_id = json.loads(b_c).get("id") if st_c in (200, 201) else None
        create_ok = st_c in (200, 201) and isinstance(inst_id, str)

        st_g, b_g = api(base, "GET", f"/api/v1/instances/{inst_id}", tok) if create_ok else (-1, "")
        view = json.loads(b_g) if st_g == 200 else {}
        metrics_state = view.get("metrics", {}).get("state") if isinstance(view, dict) else None
        view_ok = st_g == 200 and isinstance(metrics_state, str) and metrics_state.lower() == "stopped"

        # Deterministic validate_only=true probe: NEVER spawns a VM, ALWAYS checks StartInstanceReq
        # deserialization, RBAC, policy validation, and Lab Coordinator gate!
        st_s, b_s = api(
            base,
            "POST",
            f"/api/v1/lab/instances/{inst_id}/start",
            tok,
            {"graphics_policy": policy, "validate_only": True},
        ) if create_ok else (-1, "")
        start_body = json.loads(b_s) if st_s in (200, 423) and b_s.strip().startswith("{") else {}
        block_reason = start_body.get("block_reason")
        reason_ok = (
            block_reason == expected_block_reason
            if expected_block_reason is not None
            else (st_s == 200 and block_reason is None)
        )
        start_contract_ok = (
            st_s in (200, 423)
            and start_body.get("validated_only") is True
            and start_body.get("vm_launched") is False
            and reason_ok
        )

        return {
            "validator_bounds_self_test_ok": validator_self_test_ok,
            "create_http": st_c,
            "create_swift_shader_ok": create_ok,
            "get_instance_http": st_g,
            "instance_view_metrics_state": metrics_state,
            "instance_view_shape_ok": view_ok,
            "lab_start_validate_only_http": st_s,
            "lab_start_validate_only_block_reason": block_reason,
            "expected_block_reason": expected_block_reason,
            "lab_start_validate_only_ok": start_contract_ok,
            "vm_launched": False,
            "passed": validator_self_test_ok and create_ok and view_ok and start_contract_ok,
        }
    finally:
        daemon.terminate()
        try:
            daemon.wait(timeout=8)
        except Exception:
            daemon.kill()
            daemon.wait(timeout=3)
        safe_cleanup_temp_dir(tmp_dir)


def main() -> int:
    parser = argparse.ArgumentParser(description="DEF-RT-003 & DEF-RT-004 reproducible compatibility regression harness")
    parser.add_argument("--policy", default="safe_software_qa", choices=["safe_software_qa", "single_instance_hardware_test"])
    parser.add_argument("--preflight-only", action="store_true", help="Verify Lab Coordinator gate, full 64-char APK hashes, and deterministic validate_only daemon contracts without launching any VM")
    parser.add_argument("--verify-contracts", action="store_true", help="Run zero-VM deterministic daemon API contract + APK SHA-256 verification and exit (NEVER launches a VM)")
    args = parser.parse_args()

    assert LAB_EXE.is_file(), f"missing {LAB_EXE}"
    assert DAEMON_EXE.is_file(), f"missing {DAEMON_EXE}"

    corpus_audit = audit_apk_corpus()
    all_apks_verified = all(c["sha256_verified"] for c in corpus_audit)
    lab_status = query_lab_status_strict()
    active_games = [g["name"] for g in lab_status["active_gaming_processes"]]
    estop = lab_status["emergency_stop_active"]
    driver_hold = lab_status["driver_hold_blocks_hw_qa"]

    expected_block_reason = (
        "emergency_stop"
        if estop
        else ("active_host_gaming" if active_games else ("driver_health_hold" if (args.policy != "safe_software_qa" and driver_hold) else None))
    )
    zero_vm_mode = bool(args.verify_contracts or args.preflight_only)
    contract_check = verify_daemon_contracts_zero_vm(args.policy, expected_block_reason) if zero_vm_mode else None

    report: dict = {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "policy_requested": args.policy,
        "binaries": {
            "aether-lab.exe": sha256_file(LAB_EXE)[:16],
            "aetherdroidd.exe": sha256_file(DAEMON_EXE)[:16],
        },
        "lab_gate": {
            "emergency_stop_active": estop,
            "active_gaming_processes": active_games,
            "driver_hold_blocks_hw_qa": driver_hold,
        },
        "corpus_inventory": corpus_audit,
        "all_apks_present": all(c["present"] for c in corpus_audit),
        "all_apks_sha256_verified": all_apks_verified,
        "daemon_contract_self_test": contract_check,
        "vm_launched": False,
        "status": "pending",
        "results": [],
    }

    if zero_vm_mode or estop or active_games or (args.policy != "safe_software_qa" and driver_hold):
        reasons = []
        if args.verify_contracts:
            reasons.append("verify_contracts_zero_vm_mode")
        if args.preflight_only:
            reasons.append("preflight_only_requested")
        if estop:
            reasons.append("emergency_stop_active")
        if active_games:
            reasons.append(f"active_host_gaming:{','.join(active_games)}")
        if args.policy != "safe_software_qa" and driver_hold:
            reasons.append("driver_health_hold_active")
        report["status"] = "deferred_host_safety_gate" if (estop or active_games or (args.policy != "safe_software_qa" and driver_hold)) else "contracts_verified_zero_vm"
        report["defer_reasons"] = reasons
        OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        contracts_ok = contract_check["passed"] if contract_check is not None else True
        print(f"DEF-RT-003/004 HARNESS: status={report['status']} reasons={reasons} apks_sha256_verified={all_apks_verified} contracts_ok={contracts_ok}")
        return 0 if (all_apks_verified and contracts_ok) else 2

    if not all_apks_verified:
        report["status"] = "apk_integrity_mismatch"
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        return 2

    # Idle non-gaming live execution path: launch isolated VM strictly under Lab Coordinator & chosen policy.
    tmp_dir = create_isolated_temp_dir("qa-compat-live-")
    port = free_port()
    base = f"http://127.0.0.1:{port}"
    env = os.environ.copy()
    env["AETHERDROID_RUNTIME_ROOT"] = str(RT_ROOT)
    env["AETHERDROID_OS_IMAGES_DIR"] = str(OS_ROOT)
    env["AETHER_GRAPHICS_POLICY"] = args.policy
    daemon = subprocess.Popen(
        [str(DAEMON_EXE), "--bind", "127.0.0.1", "--port", str(port), "--data-dir", str(tmp_dir)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    inst_id = None
    tok = None
    try:
        for _ in range(80):
            if api(base, "GET", "/api/v1/health")[0] == 200:
                break
            time.sleep(0.1)
        tok = (tmp_dir / "api.token").read_text(encoding="utf-8").strip()
        st, b = api(base, "POST", "/api/v1/instances", tok, build_create_instance_payload(args.policy))
        assert st in (200, 201), f"create failed: {st} {b}"
        inst_id = json.loads(b)["id"]

        st, b = api(base, "POST", f"/api/v1/lab/instances/{inst_id}/start", tok, {"graphics_policy": args.policy}, timeout=180)
        if st != 200:
            report["status"] = "start_blocked_or_failed"
            report["start_http"] = st
            report["start_body"] = b[:300]
            OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            return 1

        report["vm_launched"] = True
        start_info = json.loads(b)
        adb_serial = start_info.get("adb_serial")
        if not isinstance(adb_serial, str) or not adb_serial.strip():
            raise RuntimeError(f"start response missing authoritative adb_serial: {start_info}")

        # Verify committed policy/lease identity via /api/v1/lab/instances/{id}/adopt (R8-P2-06)
        st_ad, b_ad = api(base, "POST", f"/api/v1/lab/instances/{inst_id}/adopt", tok, {"expected_policy": args.policy})
        if st_ad != 200 or not json.loads(b_ad).get("adopted"):
            raise RuntimeError(f"policy adoption check failed ({st_ad}): {b_ad[:200]}")
        report["policy_adoption_verified"] = True

        booted = False
        for _ in range(90):
            p = subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "getprop", "sys.boot_completed"], capture_output=True, text=True, timeout=10)
            if p.stdout.strip() == "1":
                booted = True
                break
            time.sleep(2)
        if not booted:
            raise RuntimeError("AetherOS 16 guest did not reach sys.boot_completed=1 within 180s")

        for entry in CORPUS:
            apk_path = APK_DIR / entry["apk"]
            p_inst = subprocess.run([str(ADB_EXE), "-s", adb_serial, "install", "-r", "-g", str(apk_path)], capture_output=True, text=True, timeout=120)
            p_launch = subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "monkey", "-p", entry["package"], "-c", "android.intent.category.LAUNCHER", "1"], capture_output=True, text=True, timeout=30)
            time.sleep(6)
            p_tap = subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "input", "tap", "640", "360"], capture_output=True, text=True, timeout=15)
            time.sleep(4)
            p_pid = subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "pidof", entry["package"]], capture_output=True, text=True, timeout=15)
            app_alive = p_pid.returncode == 0 and bool(p_pid.stdout.strip())
            st_i, b_i = api(base, "GET", f"/api/v1/instances/{inst_id}", tok)
            vm_alive = st_i == 200 and str(json.loads(b_i).get("metrics", {}).get("state", "")).lower() == "running"
            p_uninst = subprocess.run([str(ADB_EXE), "-s", adb_serial, "uninstall", entry["package"]], capture_output=True, text=True, timeout=30)
            passed = all([
                p_inst.returncode == 0,
                p_launch.returncode == 0,
                p_tap.returncode == 0,
                app_alive,
                vm_alive,
                p_uninst.returncode == 0,
            ])
            report["results"].append({
                "defect": entry["defect"],
                "apk": entry["apk"],
                "install_ok": p_inst.returncode == 0,
                "launch_ok": p_launch.returncode == 0,
                "tap_ok": p_tap.returncode == 0,
                "guest_app_alive_after_tap": app_alive,
                "vm_host_alive_after_tap": vm_alive,
                "uninstall_ok": p_uninst.returncode == 0,
                "passed": passed,
            })

        all_ok = all(r["passed"] for r in report["results"])
        report["status"] = "pass" if all_ok else "fail"
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        return 0 if all_ok else 1
    finally:
        if inst_id and tok:
            api(base, "POST", f"/api/v1/instances/{inst_id}/stop", tok, timeout=30)
        daemon.terminate()
        try:
            daemon.wait(timeout=8)
        except Exception:
            daemon.kill()
            daemon.wait(timeout=3)
        safe_cleanup_temp_dir(tmp_dir)


if __name__ == "__main__":
    sys.exit(main())
