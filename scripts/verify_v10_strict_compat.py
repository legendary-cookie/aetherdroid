#!/usr/bin/env python3
"""
AetherDroid v1.0 — Strict Level-4 Application Compatibility, Provenance & Unified Daemon Contract Harness.

Directly closes the methodology weaknesses identified in Agent 4's V091_CLAIMS_AUDIT.md:
1. Full 64-char SHA-256 APK provenance verification (no skipped preinstalled shortcuts).
2. Explicit ABI disclosure (`arm64-v8a`, `x86_64`, `armeabi-v7a`, `noarch`); ARM32-only apps are
   transparently labeled `unsupported_arm32_expected` rather than omitted.
3. Strict Level-4 rendering & interaction grading (`grade_level4_run`):
   - Rejects 0-frame and 1-frame static launches (`FAIL_ZERO_OR_STATIC_FRAME`).
   - Requires >= 10 rendered frames OR verified visual pixel variance >= 0.5% after real input.
   - Requires foreground top-resumed window focus, zero FATAL EXCEPTION / ANR / SIGSEGV crashes,
     and live VM health (`metrics.state == "running"`).
4. Zero-VM `--verify-contracts` mode (100% safe during active host gaming):
   - Verifies all Level-4 grading classifier edge cases in memory.
   - Verifies all 6 pinned APK SHA-256 digests on disk.
   - Launches an isolated zero-VM `aetherdroidd.exe` with `--tls-port` and verifies:
     * `GET /api/v1/profiles` returns canonical Gaming/Balanced/Eco/AFK profiles.
     * `GET /api/v1/host` exposes real `host_commit` (`system_commit_used_mb`, `system_commit_limit_mb`)
       and `daemon_private_commit_mb`.
     * Built-in self-signed ECDSA P-256 HTTPS listener serves `/api/v1/health` with exact matching
       SHA-256 leaf certificate fingerprint (DEF-LINK-002).
     * Audio endpoints enforce auth & authorization: `/api/v1/link/desktop/stream.audio` returns 403
       when full desktop mode is disabled; `/api/v1/instances/{id}/stream.audio` returns 404 when
       stopped (DEF-LINK-001).
     * Lab Coordinator fail-closed safety gate (`validate_only: true`, zero VMs launched).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import socket
import ssl
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
DAEMON_EXE = REPO_ROOT / "target" / "release" / "aetherdroidd.exe"
LAB_EXE = REPO_ROOT / "target" / "release" / "aether-lab.exe"
APK_DIR = REPO_ROOT / "test-apks"
OUT_JSON = REPO_ROOT / "benchmarks" / "v10_strict_compat_and_contracts.json"

MIN_LEVEL4_FRAMES = 10
MIN_LEVEL4_PIXEL_DIFF_PCT = 0.5

PINNED_CORPUS = [
    {
        "defect": "DEF-RT-003",
        "apk": "MuPDF-Native.apk",
        "package": "com.artifex.mupdf.viewer.app",
        "abi_class": "native_multi_abi",
        "expected_sha256": "18c1f0b47d89870ddbf3b93d4f4d444e479c686377c696ef54dbe0e73a7b0a0e",
    },
    {
        "defect": "DEF-RT-003",
        "apk": "Luanti-Minetest-3D.apk",
        "package": "net.minetest.minetest",
        "abi_class": "native_3d_arm64_x86_64",
        "expected_sha256": "6244e68e0d40caec7864b852aea1a15b8b43d650a6ea21d2e76b925b4d89dfac",
    },
    {
        "defect": "DEF-RT-003",
        "apk": "Kodi-Media.apk",
        "package": "org.xbmc.kodi",
        "abi_class": "native_media_arm64",
        "expected_sha256": "2ced80c56809f73a21726cefc406233cc143566333cea6882af67576a0852407",
    },
    {
        "defect": "DEF-RT-003",
        "apk": "LibreOffice-Viewer.apk",
        "package": "org.documentfoundation.libreoffice",
        "abi_class": "native_productivity",
        "expected_sha256": "17f989dca2296b7293829e37062a28ba84203fa1ad7d3ff8dee60b57d486434c",
    },
    {
        "defect": "DEF-RT-004",
        "apk": "2048-OpenSource.apk",
        "package": "com.uberspot.a2048",
        "abi_class": "noarch_dex",
        "expected_sha256": "7c66ccdf3d1fb9fd18d2a088f34bde4069c1107e4fc4b787b18012d7021df17f",
    },
    {
        "defect": "DEF-RT-004",
        "apk": "AndorsTrail-RPG.apk",
        "package": "com.gpl.rpg.AndorsTrail",
        "abi_class": "noarch_dex",
        "expected_sha256": "a8c755d2851fb617cd9b82d46864b1c75f9a4f443fa098a4b34124ae61577543",
    },
]


def grade_level4_run(obs: dict) -> tuple[str, list[str]]:
    """
    Strict Level-4 compatibility grader (eliminates 0-frame & 1-frame false passes).
    Returns `(verdict, reasons)`.
    """
    reasons: list[str] = []
    if obs.get("abi_class") == "arm32_only":
        return "unsupported_arm32_expected", ["64-bit-only AetherOS 16 does not support ARM32-only APKs"]
    if not obs.get("sha256_verified", False):
        return "FAIL_PROVENANCE", ["APK SHA-256 digest unverified"]
    if not obs.get("fresh_install_ok", False):
        return "FAIL_INSTALL", ["fresh clean uninstall+install did not succeed"]
    if obs.get("vm_state") != "running":
        return "FAIL_VM_FAULT", [f"VM state degraded to {obs.get('vm_state')}"]
    if obs.get("crash_or_anr_detected", False):
        return "FAIL_APP_CRASH_OR_ANR", ["FATAL EXCEPTION, ANR, or native SIGSEGV detected in logcat"]
    if not obs.get("pid_alive_after_input", False):
        reasons.append("process exited during/after interaction")
    if not obs.get("top_resumed_matches_pkg", False):
        reasons.append("target package did not hold foreground window focus")
    frames = int(obs.get("gfxinfo_total_frames", 0))
    pixel_diff = float(obs.get("visual_pixel_diff_pct", 0.0))
    # P2-07: Zero-frame and single-frame static launches ALWAYS fail regardless of pixel variance!
    if frames < 2:
        reasons.append(
            f"zero_or_static_frame (frames={frames} < 2 minimum rendered frames)"
        )
        return "FAIL_ZERO_OR_STATIC_FRAME", reasons
    if frames < MIN_LEVEL4_FRAMES and pixel_diff < MIN_LEVEL4_PIXEL_DIFF_PCT:
        reasons.append(
            f"insufficient_render_activity (frames={frames} < {MIN_LEVEL4_FRAMES}, visual_diff={pixel_diff:.2f}% < {MIN_LEVEL4_PIXEL_DIFF_PCT}%)"
        )
        return "FAIL_ZERO_OR_STATIC_FRAME", reasons
    if reasons:
        return "FAIL_INTERACTION_OR_FOCUS", reasons
    return "PASS_LEVEL4", []


def self_test_level4_grader() -> dict:
    """Prove 0-frame, 1-frame, ARM32-only, crash, and unverified-APK shortcuts are never misgraded."""
    cases = [
        (
            "zero_frame_rejected",
            {
                "abi_class": "native_multi_abi",
                "sha256_verified": True,
                "fresh_install_ok": True,
                "vm_state": "running",
                "crash_or_anr_detected": False,
                "pid_alive_after_input": True,
                "top_resumed_matches_pkg": True,
                "gfxinfo_total_frames": 0,
                "visual_pixel_diff_pct": 0.0,
            },
            "FAIL_ZERO_OR_STATIC_FRAME",
        ),
        (
            "one_frame_static_rejected",
            {
                "abi_class": "noarch_dex",
                "sha256_verified": True,
                "fresh_install_ok": True,
                "vm_state": "running",
                "crash_or_anr_detected": False,
                "pid_alive_after_input": True,
                "top_resumed_matches_pkg": True,
                "gfxinfo_total_frames": 1,
                "visual_pixel_diff_pct": 0.0,
            },
            "FAIL_ZERO_OR_STATIC_FRAME",
        ),
        (
            "arm32_transparently_disclosed",
            {"abi_class": "arm32_only", "sha256_verified": True},
            "unsupported_arm32_expected",
        ),
        (
            "unverified_sha256_rejected",
            {"abi_class": "noarch_dex", "sha256_verified": False},
            "FAIL_PROVENANCE",
        ),
        (
            "native_sigsegv_rejected",
            {
                "abi_class": "native_3d_arm64_x86_64",
                "sha256_verified": True,
                "fresh_install_ok": True,
                "vm_state": "running",
                "crash_or_anr_detected": True,
                "pid_alive_after_input": False,
                "top_resumed_matches_pkg": False,
                "gfxinfo_total_frames": 25,
                "visual_pixel_diff_pct": 3.2,
            },
            "FAIL_APP_CRASH_OR_ANR",
        ),
        (
            "zero_frame_with_pixel_diff_still_rejected",
            {
                "abi_class": "native_multi_abi",
                "sha256_verified": True,
                "fresh_install_ok": True,
                "vm_state": "running",
                "crash_or_anr_detected": False,
                "pid_alive_after_input": True,
                "top_resumed_matches_pkg": True,
                "gfxinfo_total_frames": 0,
                "visual_pixel_diff_pct": 12.5,
            },
            "FAIL_ZERO_OR_STATIC_FRAME",
        ),
        (
            "one_frame_with_pixel_diff_still_rejected",
            {
                "abi_class": "noarch_dex",
                "sha256_verified": True,
                "fresh_install_ok": True,
                "vm_state": "running",
                "crash_or_anr_detected": False,
                "pid_alive_after_input": True,
                "top_resumed_matches_pkg": True,
                "gfxinfo_total_frames": 1,
                "visual_pixel_diff_pct": 8.0,
            },
            "FAIL_ZERO_OR_STATIC_FRAME",
        ),
        (
            "valid_rendered_interactive_pass",
            {
                "abi_class": "native_3d_arm64_x86_64",
                "sha256_verified": True,
                "fresh_install_ok": True,
                "vm_state": "running",
                "crash_or_anr_detected": False,
                "pid_alive_after_input": True,
                "top_resumed_matches_pkg": True,
                "gfxinfo_total_frames": 48,
                "visual_pixel_diff_pct": 4.1,
            },
            "PASS_LEVEL4",
        ),
    ]
    results = {}
    all_ok = True
    for name, obs, expected in cases:
        got, _ = grade_level4_run(obs)
        ok = got == expected
        results[name] = {"expected": expected, "got": got, "pass": ok}
        all_ok = all_ok and ok
    return {"passed": all_ok, "cases": results}


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_req(base: str, method: str, path: str, token: str | None = None, body: dict | None = None) -> tuple[int, str]:
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    data = json.dumps(body).encode("utf-8") if body is not None else None
    req = urllib.request.Request(f"{base}{path}", data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=8) as r:
            return r.status, r.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", errors="replace")


def verify_unified_v10_daemon_contracts_zero_vm() -> dict:
    """Zero-VM verification of unified v1.0 daemon features:
    - Gaming/Balanced/Eco/AFK profiles (`GET /api/v1/profiles`)
    - Real OS Private Commit & System Commit Charge (`GET /api/v1/host`, `GET /api/v1/profiler`)
    - Built-in self-signed ECDSA P-256 TLS listener & exact SHA-256 leaf fingerprint match (DEF-LINK-002)
    - Audio endpoints RBAC & stopped-instance 404 (DEF-LINK-001)
    """
    tmp_dir = Path(tempfile.mkdtemp(prefix="aether-v10-contracts-"))
    http_port = free_port()
    tls_port = free_port()
    while tls_port == http_port:
        tls_port = free_port()
    base = f"http://127.0.0.1:{http_port}"
    proc = subprocess.Popen(
        [
            str(DAEMON_EXE),
            "--data-dir",
            str(tmp_dir),
            "--bind",
            "127.0.0.1",
            "--port",
            str(http_port),
            "--tls-port",
            str(tls_port),
            "--graphics-policy",
            "safe_software_qa",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        token_path = tmp_dir / "api.token"
        deadline = time.time() + 15
        while time.time() < deadline and not token_path.is_file():
            time.sleep(0.15)
        token = token_path.read_text(encoding="utf-8").strip()

        ready = False
        while time.time() < deadline:
            try:
                st, _ = http_req(base, "GET", "/api/v1/health")
                if st == 200:
                    ready = True
                    break
            except Exception:
                pass
            time.sleep(0.15)
        if not ready:
            raise RuntimeError("isolated v1.0 daemon failed to become ready")

        # 1. Health advertises TLS port, 64-char fingerprint, and audio_streaming=true
        st_h, b_h = http_req(base, "GET", "/api/v1/health")
        health = json.loads(b_h)
        fp = health.get("tls_fingerprint_sha256") or ""
        health_ok = (
            st_h == 200
            and health.get("tls_port") == tls_port
            and len(fp) == 64
            and health.get("audio_streaming") is True
        )

        # 2. Live TLS handshake against 127.0.0.1:<tls_port> verifies exact leaf DER SHA-256 fingerprint!
        ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        ctx.check_hostname = False
        ctx.verify_mode = ssl.CERT_NONE
        with socket.create_connection(("127.0.0.1", tls_port), timeout=5) as raw_sock:
            with ctx.wrap_socket(raw_sock, server_hostname="localhost") as tls_sock:
                peer_der = tls_sock.getpeercert(binary_form=True)
                actual_fp = hashlib.sha256(peer_der).hexdigest()
                tls_sock.sendall(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                resp_chunks = []
                while True:
                    chunk = tls_sock.recv(4096)
                    if not chunk:
                        break
                    resp_chunks.append(chunk)
                tls_resp_text = b"".join(resp_chunks).decode("utf-8", errors="replace")
        tls_ok = (actual_fp == fp) and ("200 OK" in tls_resp_text) and ('"audio_streaming":true' in tls_resp_text)

        # 3. Canonical Operating Profiles (`GET /api/v1/profiles`)
        st_p, b_p = http_req(base, "GET", "/api/v1/profiles", token)
        profiles = json.loads(b_p) if st_p == 200 else []
        profile_ids = [p.get("id") for p in profiles]
        profiles_ok = st_p == 200 and profile_ids == ["gaming", "balanced", "eco", "afk"] and all(
            p.get("estimated_host_private_commit_mb", 0) > p.get("ram_mb", 0) for p in profiles
        )

        # 4. Real Private Commit & System Commit Charge (`GET /api/v1/host` + `GET /api/v1/profiler`)
        st_host, b_host = http_req(base, "GET", "/api/v1/host", token)
        host_json = json.loads(b_host) if st_host == 200 else {}
        hc = host_json.get("host_commit") or {}
        sec = host_json.get("security") or {}
        commit_ok = (
            st_host == 200
            and isinstance(host_json.get("daemon_private_commit_mb"), (int, float))
            and host_json.get("daemon_private_commit_mb", 0) > 0
            and hc.get("physical_total_mb", 0) > 0
            and isinstance(hc.get("system_commit_used_mb"), int)
            and isinstance(hc.get("system_commit_limit_mb"), int)
            and hc["system_commit_limit_mb"] >= hc["system_commit_used_mb"] > 0
            and host_json.get("capacity_estimate", {}).get("estimate_status") == "unvalidated_heuristic"
            and sec.get("http_loopback_only") is True
            and sec.get("tls_enabled") is True
        )

        st_prof, b_prof = http_req(base, "GET", "/api/v1/profiler", token)
        prof_json = json.loads(b_prof) if st_prof == 200 else {}
        profiler_ok = (
            st_prof == 200
            and isinstance(prof_json.get("host_system_commit_used_mb"), int)
            and isinstance(prof_json.get("host_system_commit_limit_mb"), int)
            and prof_json["host_system_commit_limit_mb"] >= prof_json["host_system_commit_used_mb"] > 0
            and isinstance(prof_json.get("daemon", {}).get("virtual_commit_mb"), (int, float))
            and prof_json["daemon"]["virtual_commit_mb"] > 0
        )

        # 5. Audio endpoints enforce auth, paired-device RBAC, and stopped-instance 404 (DEF-LINK-001 / P2-07)
        st_da_unauth, _ = http_req(base, "GET", "/api/v1/link/desktop/stream.audio")
        st_da_disabled, _ = http_req(base, "GET", "/api/v1/link/desktop/stream.audio", token)
        st_c, b_c = http_req(
            base,
            "POST",
            "/api/v1/instances",
            token,
            {"name": "AudioCheck", "image_id": "aetheros-16-gaming", "mode": "afk", "vcpus": 2, "ram_mb": 1536},
        )
        inst_id = json.loads(b_c).get("id") if st_c == 201 else None
        st_ia_unauth = http_req(base, "GET", f"/api/v1/instances/{inst_id}/stream.audio")[0] if inst_id else -1
        st_ia_stopped = http_req(base, "GET", f"/api/v1/instances/{inst_id}/stream.audio", token)[0] if inst_id else -1

        # Negative paired-device RBAC: enable global desktop remote, pair a non-desktop Viewer device
        # with NO allowed instances, and prove both audio endpoints reject it with 403 Forbidden!
        http_req(base, "POST", "/api/v1/link/config", token, {"enabled": True, "full_desktop_mode_authorized": True})
        st_pair, b_pair = http_req(
            base,
            "POST",
            "/api/v1/link/pair",
            token,
            {"role": "viewer", "allowed_instances": [], "desktop_authorized": False},
        )
        pair_code = json.loads(b_pair).get("code") if st_pair == 200 else None
        st_comp, b_comp = http_req(
            base,
            "POST",
            "/api/v1/link/complete",
            body={"code": pair_code, "device_name": "UnauthorizedTestPhone", "platform": "android"},
        ) if pair_code else (-1, "{}")
        dev_tok = json.loads(b_comp).get("session_token") if st_comp == 200 else None
        st_da_paired_denied = (
            http_req(base, "GET", "/api/v1/link/desktop/stream.audio", dev_tok)[0] if dev_tok else -1
        )
        st_ia_paired_denied = (
            http_req(base, "GET", f"/api/v1/instances/{inst_id}/stream.audio", dev_tok)[0]
            if (dev_tok and inst_id)
            else -1
        )
        # Restore global desktop disabled after test
        http_req(base, "POST", "/api/v1/link/config", token, {"enabled": True, "full_desktop_mode_authorized": False})

        audio_routes_ok = (
            st_da_unauth == 401
            and st_ia_unauth == 401
            and st_da_disabled == 403
            and st_ia_stopped == 404
            and st_da_paired_denied == 403
            and st_ia_paired_denied == 403
        )

        # 6. Explicit Lab Coordinator zero-VM validate_only preflight check (P2-07)
        st_lab_status_before, b_lab_status_before = http_req(base, "GET", "/api/v1/lab/status", token)
        st_lab_val, b_lab_val = (
            http_req(
                base,
                "POST",
                f"/api/v1/lab/instances/{inst_id}/start",
                token,
                {"validate_only": True, "graphics_policy": "safe_software_qa"},
            )
            if inst_id
            else (-1, "{}")
        )
        st_lab_status_after, b_lab_status_after = http_req(base, "GET", "/api/v1/lab/status", token)
        lab_status_before = json.loads(b_lab_status_before) if st_lab_status_before == 200 else {}
        lab_val_json = json.loads(b_lab_val) if b_lab_val.startswith("{") else {}
        lab_status_after = json.loads(b_lab_status_after) if st_lab_status_after == 200 else {}
        lab_validate_only_ok, observed_vm_launched = validate_lab_preflight_evidence(
            st_lab_status_before,
            lab_status_before,
            st_lab_val,
            lab_val_json,
            st_lab_status_after,
            lab_status_after,
        )

        return {
            "health_tls_audio_ok": health_ok,
            "pinned_tls_handshake_verified": tls_ok,
            "tls_fingerprint_match": actual_fp == fp,
            "profiles_ok": profiles_ok,
            "profile_ids": profile_ids,
            "host_commit_telemetry_ok": commit_ok,
            "profiler_commit_telemetry_ok": profiler_ok,
            "desktop_audio_unauth_http": st_da_unauth,
            "desktop_audio_disabled_http": st_da_disabled,
            "desktop_audio_paired_denied_http": st_da_paired_denied,
            "instance_audio_unauth_http": st_ia_unauth,
            "stopped_instance_audio_http": st_ia_stopped,
            "instance_audio_paired_denied_http": st_ia_paired_denied,
            "audio_routes_ok": audio_routes_ok,
            "lab_validate_only_http": st_lab_val,
            "lab_validate_only_body_validated_only": lab_val_json.get("validated_only"),
            "lab_validate_only_body_vm_launched": lab_val_json.get("vm_launched"),
            "lab_validate_only_ok": lab_validate_only_ok,
            "vm_launched": observed_vm_launched,
            "passed": (
                health_ok
                and tls_ok
                and profiles_ok
                and commit_ok
                and profiler_ok
                and audio_routes_ok
                and lab_validate_only_ok
                and not observed_vm_launched
            ),
        }
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
        import shutil
        shutil.rmtree(tmp_dir, ignore_errors=True)


def validate_lab_preflight_evidence(
    st_status_before: int,
    status_before: dict,
    st_val: int,
    val_json: dict,
    st_status_after: int,
    status_after: dict,
) -> tuple[bool, bool]:
    """
    Strict zero-VM Lab Coordinator validation predicate (P2-07).
    Never defaults missing keys to passing values.
    Returns `(passed, observed_vm_launched)`.
    """
    def extract_vm_leases(status_obj: dict) -> dict | None:
        if not isinstance(status_obj, dict):
            return None
        coord = status_obj.get("coordinator")
        if not isinstance(coord, dict):
            return None
        state = coord.get("state")
        if not isinstance(state, dict):
            return None
        leases = state.get("vm_leases")
        return leases if isinstance(leases, dict) else None

    leases_before = extract_vm_leases(status_before)
    leases_after = extract_vm_leases(status_after)
    observed_vm_launched = (
        val_json.get("vm_launched") is True
        or (leases_after is not None and len(leases_after) > 0)
    )
    passed = (
        st_status_before == 200
        and st_status_after == 200
        and status_before.get("daemon_graphics_policy") == "safe_software_qa"
        and status_after.get("daemon_graphics_policy") == "safe_software_qa"
        and leases_before is not None
        and leases_after is not None
        and len(leases_before) == 0
        and len(leases_after) == 0
        and st_val in (200, 423)
        and isinstance(val_json, dict)
        and val_json.get("validated_only") is True
        and val_json.get("vm_launched") is False
    )
    return passed, observed_vm_launched


def self_test_lab_preflight_predicate() -> dict:
    """Prove empty objects and `vm_launched=true` payloads can NEVER false-pass (P2-07)."""
    ok_status = {
        "daemon_graphics_policy": "safe_software_qa",
        "coordinator": {"state": {"vm_leases": {}}},
    }
    cases = {
        "empty_payload_rejected": not validate_lab_preflight_evidence(
            200, ok_status, 200, {}, 200, ok_status
        )[0],
        "vm_launched_true_rejected": not validate_lab_preflight_evidence(
            200, ok_status, 200, {"validated_only": False, "vm_launched": True}, 200, ok_status
        )[0],
        "missing_vm_leases_rejected": not validate_lab_preflight_evidence(
            200, {"daemon_graphics_policy": "safe_software_qa", "coordinator": {}},
            200, {"validated_only": True, "vm_launched": False},
            200, ok_status,
        )[0],
        "valid_locked_preflight_accepted": validate_lab_preflight_evidence(
            200, ok_status, 423, {"validated_only": True, "vm_launched": False}, 200, ok_status
        ) == (True, False),
    }
    return {"passed": all(cases.values()), "cases": cases}


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--verify-contracts", action="store_true", help="Run zero-VM Level-4 grader, APK provenance, and unified v1.0 daemon contract verification")
    args = parser.parse_args()

    grader_test = self_test_level4_grader()
    lab_pred_test = self_test_lab_preflight_predicate()
    apks = []
    for entry in PINNED_CORPUS:
        p = APK_DIR / entry["apk"]
        present = p.is_file()
        actual = sha256_file(p) if present else None
        apks.append({
            "apk": entry["apk"],
            "package": entry["package"],
            "abi_class": entry["abi_class"],
            "present": present,
            "sha256_verified": present and actual == entry["expected_sha256"],
        })
    apks_ok = all(a["sha256_verified"] for a in apks)
    daemon_contracts = verify_unified_v10_daemon_contracts_zero_vm()

    report = {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "mode": "verify_contracts_zero_vm" if args.verify_contracts else "preflight_zero_vm",
        "binaries": {
            "aetherdroidd.exe": sha256_file(DAEMON_EXE)[:16],
            "aether-lab.exe": sha256_file(LAB_EXE)[:16],
        },
        "level4_grader_self_test": grader_test,
        "lab_preflight_predicate_self_test": lab_pred_test,
        "apk_provenance": apks,
        "all_apks_sha256_verified": apks_ok,
        "unified_v10_daemon_contracts": daemon_contracts,
        "vm_launched": daemon_contracts["vm_launched"],
        "overall_pass": grader_test["passed"] and lab_pred_test["passed"] and apks_ok and daemon_contracts["passed"],
    }
    OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
    OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(
        f"V10 STRICT COMPAT & UNIFIED CONTRACTS: overall_pass={report['overall_pass']} "
        f"grader={grader_test['passed']} lab_pred={lab_pred_test['passed']} apks={apks_ok} "
        f"tls={daemon_contracts['pinned_tls_handshake_verified']} profiles={daemon_contracts['profiles_ok']} "
        f"commit={daemon_contracts['host_commit_telemetry_ok']} audio={daemon_contracts['audio_routes_ok']} "
        f"lab={daemon_contracts['lab_validate_only_ok']} vm_launched={report['vm_launched']}"
    )
    return 0 if report["overall_pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
