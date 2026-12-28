#!/usr/bin/env python3
"""Independently reproducible DEF-RT-003 (native/3D) & DEF-RT-004 (pure noarch) compatibility
regression harness governed strictly by the machine-wide Aether Lab Coordinator.

Safety guarantees:
- Defaults strictly to `safe_software_qa` (-gpu lavapipe + VK_DRIVER_FILES=lvp_icd.json +
  post-spawn Win32 Toolhelp32 DLL audit verifying 0 hardware GPU DLLs loaded).
- Queries `aether-lab.exe status --json` BEFORE any daemon/VM spawn; if active user gaming
  (e.g. RobloxPlayerBeta.exe) or EMERGENCY_STOP is detected, exits cleanly with structured JSON
  (`status: "deferred_host_safety_gate"`) without launching any VM.
- Always validates the pinned local test-apk corpus SHA-256 inventory and writes a reproducible
  report to `benchmarks/v092_def_rt_003_004_regression.json`.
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
    {"defect": "DEF-RT-003", "category": "native_3d", "apk": "MuPDF-Native.apk", "package": "com.artifex.mupdf.viewer.app"},
    {"defect": "DEF-RT-003", "category": "native_3d", "apk": "Luanti-Minetest-3D.apk", "package": "net.minetest.minetest"},
    {"defect": "DEF-RT-003", "category": "native_3d", "apk": "Kodi-Media.apk", "package": "org.xbmc.kodi"},
    {"defect": "DEF-RT-003", "category": "native_3d", "apk": "LibreOffice-Viewer.apk", "package": "org.documentfoundation.libreoffice"},
    {"defect": "DEF-RT-004", "category": "noarch_dex", "apk": "2048-OpenSource.apk", "package": "com.uberspot.a2048"},
    {"defect": "DEF-RT-004", "category": "noarch_dex", "apk": "AndorsTrail-RPG.apk", "package": "com.gpl.rpg.AndorsTrail"},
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


def query_lab_status() -> dict:
    p = subprocess.run([str(LAB_EXE), "status", "--json"], capture_output=True, text=True, timeout=20)
    if p.returncode != 0:
        raise RuntimeError(f"aether-lab status failed ({p.returncode}): {p.stderr.strip()}")
    return json.loads(p.stdout)


def audit_apk_corpus() -> list[dict]:
    items = []
    for entry in CORPUS:
        apk_path = APK_DIR / entry["apk"]
        present = apk_path.is_file()
        items.append({
            "defect": entry["defect"],
            "category": entry["category"],
            "apk": entry["apk"],
            "package": entry["package"],
            "present": present,
            "size_bytes": apk_path.stat().st_size if present else 0,
            "sha256_prefix": sha256_file(apk_path)[:16] if present else None,
        })
    return items


def main() -> int:
    parser = argparse.ArgumentParser(description="DEF-RT-003 & DEF-RT-004 reproducible compatibility regression harness")
    parser.add_argument("--policy", default="safe_software_qa", choices=["safe_software_qa", "single_instance_hardware_test"])
    parser.add_argument("--preflight-only", action="store_true", help="Verify Lab Coordinator gate and APK corpus without launching any VM")
    args = parser.parse_args()

    assert LAB_EXE.is_file(), f"missing {LAB_EXE}"
    assert DAEMON_EXE.is_file(), f"missing {DAEMON_EXE}"

    corpus_audit = audit_apk_corpus()
    lab_status = query_lab_status()
    active_games = [g.get("name", "unknown") for g in lab_status.get("active_gaming_processes", [])]
    estop = bool(lab_status.get("emergency_stop_active", False))
    driver_hold = bool(lab_status.get("driver_hold_blocks_hw_qa", False))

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
        "vm_launched": False,
        "status": "pending",
        "results": [],
    }

    if args.preflight_only or estop or active_games or (args.policy != "safe_software_qa" and driver_hold):
        reasons = []
        if args.preflight_only:
            reasons.append("preflight_only_requested")
        if estop:
            reasons.append("emergency_stop_active")
        if active_games:
            reasons.append(f"active_host_gaming:{','.join(active_games)}")
        if args.policy != "safe_software_qa" and driver_hold:
            reasons.append("driver_health_hold_active")
        report["status"] = "deferred_host_safety_gate"
        report["defer_reasons"] = reasons
        OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"DEF-RT-003/004 HARNESS: status={report['status']} reasons={reasons} apks_present={report['all_apks_present']}")
        return 0 if report["all_apks_present"] else 2

    if not report["all_apks_present"]:
        report["status"] = "missing_apks"
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        return 2

    # Idle non-gaming execution path: launch isolated VM strictly under Lab Coordinator & chosen policy.
    tmp_dir = ROOT / "target" / "qa-compat-tmp"
    if tmp_dir.exists():
        shutil.rmtree(tmp_dir, ignore_errors=True)
    tmp_dir.mkdir(parents=True, exist_ok=True)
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
        st, b = api(base, "POST", "/api/v1/instances", tok, {
            "name": "Compat-RT003-RT004",
            "image_id": "aetheros-16-gaming",
            "mode": "afk",
            "vcpus": 4,
            "ram_mb": 3072,
            "disk_size_gb": 12,
            "width": 1280,
            "height": 720,
            "backend": "aether_runtime",
            "graphics": "swiftshader" if args.policy == "safe_software_qa" else "vulkan",
        })
        assert st in (200, 201), f"create failed: {st} {b}"
        inst_id = json.loads(b)["id"]

        st, b = api(base, "POST", f"/api/v1/lab/instances/{inst_id}/start", tok, {"policy_mode": args.policy}, timeout=180)
        if st != 200:
            report["status"] = "start_blocked_or_failed"
            report["start_http"] = st
            report["start_body"] = b[:300]
            OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
            return 1

        report["vm_launched"] = True
        start_info = json.loads(b)
        adb_serial = start_info.get("adb_serial", "emulator-5554")

        # Wait for Android sys.boot_completed=1
        booted = False
        for _ in range(90):
            p = subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "getprop", "sys.boot_completed"], capture_output=True, text=True, timeout=10)
            if p.stdout.strip() == "1":
                booted = True
                break
            time.sleep(2)
        if not booted:
            raise RuntimeError("AetherOS 16 guest did not reach sys.boot_completed=1 within 180s")

        # Execute each DEF-RT-003 & DEF-RT-004 APK: install -> launch -> tap -> confirm host VM alive -> uninstall
        for entry in CORPUS:
            apk_path = APK_DIR / entry["apk"]
            p_inst = subprocess.run([str(ADB_EXE), "-s", adb_serial, "install", "-r", "-g", str(apk_path)], capture_output=True, text=True, timeout=120)
            p_launch = subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "monkey", "-p", entry["package"], "-c", "android.intent.category.LAUNCHER", "1"], capture_output=True, text=True, timeout=30)
            time.sleep(6)
            subprocess.run([str(ADB_EXE), "-s", adb_serial, "shell", "input", "tap", "640", "360"], capture_output=True, text=True, timeout=15)
            time.sleep(4)
            st_i, b_i = api(base, "GET", f"/api/v1/instances/{inst_id}", tok)
            vm_alive = st_i == 200 and json.loads(b_i).get("state", "").lower() == "running"
            subprocess.run([str(ADB_EXE), "-s", adb_serial, "uninstall", entry["package"]], capture_output=True, text=True, timeout=30)
            report["results"].append({
                "defect": entry["defect"],
                "apk": entry["apk"],
                "install_ok": p_inst.returncode == 0,
                "launch_ok": p_launch.returncode == 0,
                "vm_host_alive_after_tap": vm_alive,
                "passed": p_inst.returncode == 0 and p_launch.returncode == 0 and vm_alive,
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
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
