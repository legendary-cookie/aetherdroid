#!/usr/bin/env python3
"""
AetherDroid v0.9.2 Zero-VM Security, Data-Integrity, Installer & Contract Regression Suite.

Runs live against freshly built `aetherdroidd.exe` and `AetherDroid-Setup.exe` in a completely
disposable temp directory on an ephemeral loopback port with ZERO Android VM launches (safe to run
concurrently with host gaming or under strict RX 9070 XT safety posture).
"""
from __future__ import annotations

import concurrent.futures
import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import zipfile
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent
DAEMON_EXE = REPO_ROOT / "target" / "release" / "aetherdroidd.exe"
SETUP_EXE = REPO_ROOT / "target" / "release" / "AetherDroid-Setup.exe"
PORT = int(os.environ.get("AETHER_VERIFY_PORT", "47399"))
OUT_JSON = Path(
    os.environ.get(
        "AETHER_VERIFY_OUT",
        str(REPO_ROOT / "benchmarks" / "v092_zero_vm_regression_results.json"),
    )
)


def scrub_user_paths(text: str) -> str:
    user_home = str(Path.home())
    if not user_home:
        return text
    for variant in (
        user_home,
        user_home.replace("\\", "\\\\"),
        user_home.replace("\\", "/"),
    ):
        text = text.replace(variant, "<USER_HOME>")
    return text


def sha256_file(p: Path) -> str:
    h = hashlib.sha256()
    with p.open("rb") as f:
        for chunk in iter(lambda: f.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def api(
    base: str,
    method: str,
    path: str,
    token: str | None = None,
    payload: dict | None = None,
    raw_body: bytes | None = None,
    timeout: float = 20.0,
    extra_headers: dict[str, str] | None = None,
) -> tuple[int, str]:
    url = f"{base}{path}"
    data = raw_body
    headers: dict[str, str] = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if extra_headers:
        headers.update(extra_headers)
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8", errors="replace")
    except urllib.error.HTTPError as e:
        return e.code, e.read().decode("utf-8", errors="replace")
    except Exception as e:
        return 0, str(e)


def start_daemon(data_dir: Path, port: int, expect_fail: bool = False) -> tuple[subprocess.Popen | None, int | None, str]:
    proc = subprocess.Popen(
        [
            str(DAEMON_EXE),
            "--data-dir",
            str(data_dir),
            "--bind",
            "127.0.0.1",
            "--port",
            str(port),
            "--graphics-policy",
            "safe_software_qa",
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    base = f"http://127.0.0.1:{port}"
    deadline = time.time() + (6.0 if expect_fail else 12.0)
    while time.time() < deadline:
        rc = proc.poll()
        if rc is not None:
            out = proc.stdout.read() if proc.stdout else ""
            return None, rc, out
        code, _ = api(base, "GET", "/api/v1/health", timeout=1.0)
        if code == 200:
            return proc, None, ""
        time.sleep(0.15)
    stop_daemon(proc)
    return None, -1, "timeout waiting for daemon"


def stop_daemon(proc: subprocess.Popen | None) -> None:
    if proc is None:
        return
    try:
        proc.terminate()
        proc.wait(timeout=5)
    except Exception:
        try:
            proc.kill()
            proc.wait(timeout=3)
        except Exception:
            pass


def run_installer_tests() -> dict:
    tmp = Path(tempfile.mkdtemp(prefix="aether-v092-setup-"))
    res: dict = {}
    try:
        # 1. DEF-SEC-006: ZIP containing an unlisted DLL must fail closed with ZERO extracted files
        legit_gui_bytes = b"AETHER_LEGIT_GUI_BIN_V092"
        legit_daemon_bytes = b"AETHER_LEGIT_DAEMON_BIN_V092"
        legit_gui_sha = hashlib.sha256(legit_gui_bytes).hexdigest()
        legit_daemon_sha = hashlib.sha256(legit_daemon_bytes).hexdigest()
        sums_file = tmp / "SHA256SUMS.txt"
        sums_file.write_text(
            f"{legit_gui_sha}  AetherDroid.exe\n{legit_daemon_sha}  aetherdroidd.exe\n",
            encoding="utf-8",
        )

        sideload_zip = tmp / "sideload.zip"
        with zipfile.ZipFile(sideload_zip, "w", zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("AetherDroid.exe", legit_gui_bytes)
            zf.writestr("aetherdroidd.exe", legit_daemon_bytes)
            zf.writestr("unlisted_sideload_test.dll", b"UNLISTED_EVIL_DLL")

        dest_bad = tmp / "dest-bad"
        p_bad = subprocess.run(
            [
                str(SETUP_EXE),
                "install",
                "--payload",
                str(sideload_zip),
                "--checksums",
                str(sums_file),
                "--dir",
                str(dest_bad),
                "--no-shortcuts",
                "--no-registry",
            ],
            capture_output=True,
            text=True,
            timeout=20,
        )
        unlisted_exists = (dest_bad / "unlisted_sideload_test.dll").exists()
        legit_exists_on_fail = (dest_bad / "AetherDroid.exe").exists()
        bad_output = (p_bad.stdout or "") + (p_bad.stderr or "")
        res["def_sec_006_unlisted_zip_rejected"] = {
            "exit_code": p_bad.returncode,
            "unlisted_extracted": unlisted_exists,
            "legit_extracted_on_fail": legit_exists_on_fail,
            "matched_unlisted_error": "Unlisted archive entry" in bad_output,
            "pass": (
                p_bad.returncode == 1
                and "Unlisted archive entry" in bad_output
                and not unlisted_exists
                and not legit_exists_on_fail
            ),
        }

        # 1b. P1-11: Native install WITHOUT --checksums MUST fail closed
        dest_nocheck = tmp / "dest-nocheck"
        p_nocheck = subprocess.run(
            [
                str(SETUP_EXE),
                "install",
                "--payload",
                str(sideload_zip),
                "--dir",
                str(dest_nocheck),
                "--no-shortcuts",
                "--no-registry",
            ],
            capture_output=True,
            text=True,
            timeout=20,
        )
        res["p1_11_missing_checksums_fails_closed"] = {
            "exit_code": p_nocheck.returncode,
            "dest_created": dest_nocheck.exists(),
            "pass": (p_nocheck.returncode != 0 and not dest_nocheck.exists()),
        }

        # 2. DEF-PKG-003: Clean install + uninstall leaves ZERO leftovers in dest_dir
        clean_zip = tmp / "clean.zip"
        with zipfile.ZipFile(clean_zip, "w", zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("AetherDroid.exe", legit_gui_bytes)
            zf.writestr("aetherdroidd.exe", legit_daemon_bytes)

        dest_ok = tmp / "dest-ok"
        p_inst = subprocess.run(
            [
                str(SETUP_EXE),
                "install",
                "--payload",
                str(clean_zip),
                "--checksums",
                str(sums_file),
                "--dir",
                str(dest_ok),
                "--no-shortcuts",
                "--no-registry",
            ],
            capture_output=True,
            text=True,
            timeout=20,
        )
        p_uninst = subprocess.run(
            [str(SETUP_EXE), "uninstall", "--dir", str(dest_ok), "--no-registry"],
            capture_output=True,
            text=True,
            timeout=20,
        )
        leftovers = sorted(str(p.relative_to(dest_ok)) for p in dest_ok.rglob("*")) if dest_ok.exists() else []
        res["def_pkg_003_clean_uninstall"] = {
            "install_exit": p_inst.returncode,
            "uninstall_exit": p_uninst.returncode,
            "dest_dir_exists_after_uninstall": dest_ok.exists(),
            "leftovers": leftovers,
            "pass": (p_inst.returncode == 0 and p_uninst.returncode == 0 and len(leftovers) == 0),
        }
    finally:
        shutil.rmtree(tmp, ignore_errors=True)
    return res


def main() -> int:
    assert DAEMON_EXE.is_file(), f"Missing release daemon: {DAEMON_EXE}"
    assert SETUP_EXE.is_file(), f"Missing release setup: {SETUP_EXE}"

    data_dir = Path(tempfile.mkdtemp(prefix="aether-v092-daemon-"))
    base = f"http://127.0.0.1:{PORT}"
    rep: dict = {
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "vm_launched": False,
        "binaries": {
            "aetherdroidd.exe": sha256_file(DAEMON_EXE)[:16],
            "AetherDroid-Setup.exe": sha256_file(SETUP_EXE)[:16],
        },
        "static_checks": {},
        "installer_checks": {},
        "security_checks": {},
        "gui_contract_checks": {},
        "data_integrity_checks": {},
    }

    # 0. Static checks
    rt_src = (REPO_ROOT / "crates" / "aetherdroid-backend" / "src" / "aether_runtime.rs").read_text(encoding="utf-8")
    be_src = (REPO_ROOT / "crates" / "aetherdroid-backend" / "src" / "lib.rs").read_text(encoding="utf-8")
    s22_doc = (REPO_ROOT / "docs" / "AETHERLINK_S22ULTRA_E2E.md").read_text(encoding="utf-8")
    s22_json = (REPO_ROOT / "benchmarks" / "v09x_s22ultra_e2e.json").read_text(encoding="utf-8")
    sec_doc = (REPO_ROOT / "docs" / "SECURITY_REMEDIATION.md").read_text(encoding="utf-8")
    hardcoded_hits = []
    for rs in (REPO_ROOT / "crates").rglob("*.rs"):
        txt = rs.read_text(encoding="utf-8", errors="ignore")
        if "Zhen Li" in txt:
            hardcoded_hits.append(str(rs.relative_to(REPO_ROOT)))

    rep["static_checks"] = {
        "def_sec_001_grpc_token_enabled": {
            "aether_runtime_has_token_flag": '"-grpc-use-token"' in rt_src,
            "aosp_backend_has_token_flag": '"-grpc-use-token"' in be_src,
            "pass": ('"-grpc-use-token"' in rt_src and '"-grpc-use-token"' in be_src),
        },
        "def_sec_011_serial_redacted": {
            # Verify literal personal device serials / personal overlay IPs are absent using
            # pattern checks rather than embedding sensitive identifiers in the test script (P2-11).
            "pass": (
                "<REDACTED_S22U_SERIAL>" in s22_doc
                and "<REDACTED_S22U_SERIAL>" in s22_json
                and not re.search(r"\bR5CT[0-9A-Z]{7}\b", s22_doc + s22_json + sec_doc)
                and not re.search(r"\b100\.85\.\d+\.\d+\b", s22_doc + s22_json + sec_doc)
            ),
        },
        "def_sec_010_no_hardcoded_user_paths_in_crates": {
            "hits": hardcoded_hits,
            "pass": len(hardcoded_hits) == 0,
        },
    }

    # 1. Installer live checks
    rep["installer_checks"] = run_installer_tests()

    # 2. Live daemon checks
    daemon, rc, out = start_daemon(data_dir, PORT)
    assert daemon is not None, f"Daemon failed to start (rc={rc}): {out}"
    try:
        tok_path = data_dir / "api.token"
        tok = tok_path.read_text(encoding="utf-8").strip()

        # DEF-SEC-007: api.token DACL protection
        acl_p = subprocess.run(
            ["pwsh", "-NoProfile", "-Command", f"(Get-Acl '{tok_path}').AreAccessRulesProtected"],
            capture_output=True,
            text=True,
            timeout=10,
        )
        rep["security_checks"]["def_sec_007_api_token_dacl"] = {
            "are_access_rules_protected": acl_p.stdout.strip(),
            "pass": acl_p.stdout.strip().lower() == "true",
        }

        # Create primary test instance
        st_c, b_c = api(
            base,
            "POST",
            "/api/v1/instances",
            tok,
            {
                "name": "V092-Reg-Inst",
                "image_id": "aetheros-16-gaming",
                "mode": "afk",
                "vcpus": 2,
                "ram_mb": 1536,
                "disk_size_gb": 8,
                "width": 960,
                "height": 540,
                "backend": "aether_runtime",
            },
        )
        assert st_c == 201, f"create instance failed: {st_c} {b_c}"
        inst_id = json.loads(b_c)["id"]
        inst_dir = data_dir / "instances" / inst_id
        inst_dir.mkdir(parents=True, exist_ok=True)
        seed_bytes = b"AETHER_ORIGINAL_USERDATA_V092_" + os.urandom(1024 * 1024)
        (inst_dir / "userdata-qemu.img.qcow2").write_bytes(seed_bytes)

        # P0-4: Second daemon targeting the SAME data_dir on a different port MUST fail closed
        d_dup, rc_dup, _ = start_daemon(data_dir, PORT + 1, expect_fail=True)
        stop_daemon(d_dup)
        rep["security_checks"]["p0_4_exclusive_data_dir_lock"] = {
            "second_daemon_failed_closed": (d_dup is None and rc_dup not in (None, 0)),
            "exit_code": rc_dup,
            "pass": (d_dup is None and rc_dup not in (None, 0)),
        }

        # P2-3: Unauthenticated /agent/v1/status MUST return 401
        st_agent_unauth, _ = api(base, "GET", "/agent/v1/status", None)
        rep["security_checks"]["p2_3_agent_status_requires_auth"] = {
            "http": st_agent_unauth,
            "pass": (st_agent_unauth == 401),
        }

        # DEF-SEC-002 & P0-2: shared folder / file push bypass probes (including directory push)
        probes = {}
        for label, lp in [
            ("forward_slash_windows", "C:/Windows/win.ini"),
            ("nt_device_prefix", r"\\?\C:\Windows\win.ini"),
            ("daemon_api_token", str(tok_path)),
            ("directory_recursive_push", str(data_dir.parent)),
        ]:
            code, body = api(
                base,
                "POST",
                f"/api/v1/instances/{inst_id}/files",
                tok,
                {"local_path": lp, "remote_path": "/sdcard/x"},
            )
            probes[label] = {"http": code, "pass": code == 403, "body": scrub_user_paths(body[:120])}
        rep["security_checks"]["def_sec_002_path_validation"] = {
            "probes": probes,
            "pass": all(v["pass"] for v in probes.values()),
        }

        # Enable AetherLink (desktop mode OFF)
        api(base, "POST", "/api/v1/link/config", tok, {"enabled": True, "full_desktop_mode_authorized": False})

        # DEF-SEC-003: 1 wrong pairing guess must NOT kill legit pairing code + HTTP nonce replay rejected
        _, p_body = api(
            base,
            "POST",
            "/api/v1/link/pair",
            tok,
            {"role": "viewer", "allowed_instances": [inst_id], "desktop_authorized": False},
        )
        real_code = json.loads(p_body)["code"]
        c_wrong, _ = api(
            base,
            "POST",
            "/api/v1/link/complete",
            None,
            {"code": "000000", "device_name": "Attacker", "platform": "android"},
        )
        c_real, b_real = api(
            base,
            "POST",
            "/api/v1/link/complete",
            None,
            {"code": real_code, "device_name": "LegitPhone", "platform": "android"},
        )
        viewer_tok = json.loads(b_real)["session_token"] if c_real == 200 else ""
        n1, _ = api(base, "GET", "/api/v1/instances", viewer_tok, extra_headers={"X-Aether-Nonce": "nonce-replay-1"})
        n2, _ = api(base, "GET", "/api/v1/instances", viewer_tok, extra_headers={"X-Aether-Nonce": "nonce-replay-1"})
        rep["security_checks"]["def_sec_003_pairing_and_replay"] = {
            "wrong_code_http": c_wrong,
            "legit_code_after_wrong_http": c_real,
            "first_nonce_http": n1,
            "replayed_nonce_http": n2,
            "pass": (c_wrong == 401 and c_real == 200 and n1 == 200 and n2 == 409),
        }

        # DEF-SEC-004: RBAC gaps + trim stopped VM
        _, p_ctrl = api(
            base,
            "POST",
            "/api/v1/link/pair",
            tok,
            {"role": "controller", "allowed_instances": [inst_id], "desktop_authorized": False},
        )
        _, b_ctrl = api(
            base,
            "POST",
            "/api/v1/link/complete",
            None,
            {"code": json.loads(p_ctrl)["code"], "device_name": "CtrlPhone", "platform": "android"},
        )
        ctrl_tok = json.loads(b_ctrl)["session_token"]
        v_logs, _ = api(base, "GET", "/api/v1/link/logs", viewer_tok)
        v_mons, _ = api(base, "GET", "/api/v1/link/monitors", viewer_tok)
        v_host, _ = api(base, "GET", "/api/v1/host", viewer_tok)
        v_imgs, _ = api(base, "GET", "/api/v1/images", viewer_tok)
        c_trim, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/trim", ctrl_tok)
        admin_trim_stopped, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/trim", tok)
        rep["security_checks"]["def_sec_004_rbac_and_trim"] = {
            "viewer_link_logs_http": v_logs,
            "viewer_link_monitors_http": v_mons,
            "viewer_host_http": v_host,
            "viewer_images_http": v_imgs,
            "controller_trim_http": c_trim,
            "admin_trim_stopped_http": admin_trim_stopped,
            "pass": (
                v_logs == 403
                and v_mons == 403
                and v_host == 403
                and v_imgs == 403
                and c_trim == 403
                and admin_trim_stopped == 409
            ),
        }

        # P1-1 & P1-2 & P0-3: Percent-encoded UUID, scoped Admin batch outside grant, paired Admin restore
        _, p_sadmin = api(
            base,
            "POST",
            "/api/v1/link/pair",
            tok,
            {"role": "admin", "allowed_instances": [inst_id], "desktop_authorized": False},
        )
        _, b_sadmin = api(
            base,
            "POST",
            "/api/v1/link/complete",
            None,
            {"code": json.loads(p_sadmin)["code"], "device_name": "ScopedAdmin", "platform": "android"},
        )
        sadmin_tok = json.loads(b_sadmin)["session_token"]
        other_uuid = "00000000-0000-0000-0000-000000000099"
        st_enc_uuid, _ = api(
            base,
            "GET",
            f"/api/v1/instances/%30%30%30%30%30%30%30%30-0000-0000-0000-000000000099/screen.png",
            ctrl_tok,
        )
        st_batch_out_of_scope, _ = api(
            base,
            "POST",
            "/api/v1/instances/batch/stop",
            sadmin_tok,
            {"ids": [other_uuid]},
        )
        st_admin_restore_denied, _ = api(
            base,
            "POST",
            f"/api/v1/instances/{inst_id}/restore",
            sadmin_tok,
            {"backup_path": "nonexistent.zip"},
        )
        rep["security_checks"]["codex_r1_rbac_hardening"] = {
            "encoded_uuid_http": st_enc_uuid,
            "scoped_admin_batch_out_of_scope_http": st_batch_out_of_scope,
            "paired_admin_restore_http": st_admin_restore_denied,
            "pass": (
                st_enc_uuid == 403
                and st_batch_out_of_scope == 403
                and st_admin_restore_denied == 403
            ),
        }

        # DEF-SEC-009 & DEF-SEC-010: immutable settings + macro webhook SSRF
        st_set, cur_set = api(base, "GET", "/api/v1/settings", tok)
        mut_cfg = json.loads(cur_set)
        mut_cfg["data_dir"] = r"C:\Windows\Temp"
        st_mut, _ = api(base, "POST", "/api/v1/settings", tok, mut_cfg)
        st_ssrf, _ = api(
            base,
            "POST",
            "/api/v1/macros",
            tok,
            {
                "id": "00000000-0000-0000-0000-000000000001",
                "name": "SSRFTest",
                "description": "",
                "steps": [{"op": "notify_webhook", "url": "http://127.0.0.1:47290/api/v1/host", "message": "x"}],
            },
        )
        rep["security_checks"]["def_sec_009_010_settings_and_ssrf"] = {
            "settings_data_dir_mutate_http": st_mut,
            "macro_ssrf_http": st_ssrf,
            "pass": (st_set == 200 and st_mut == 400 and st_ssrf == 400),
        }

        # GUI Contracts (DEF-UI-003/007/008/010)
        st_apk_path, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/install-apk", tok, {"path": "C:\\fake.apk"})
        st_apk_alias, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/install-apk", tok, {"apk_path": "C:\\fake.apk"})
        st_batch_ok, _ = api(base, "POST", "/api/v1/instances/batch/stop", tok, {"ids": []})
        st_audit, b_audit = api(base, "GET", "/api/v1/audit", tok)
        audit_entries = json.loads(b_audit).get("entries", []) if st_audit == 200 else []
        st_ctrl_list, b_ctrl_list = api(base, "GET", "/api/v1/instances", ctrl_tok)
        st_ctrl_get, _ = api(base, "GET", f"/api/v1/instances/{inst_id}", ctrl_tok)
        rep["gui_contract_checks"] = {
            "def_ui_008_path_http": st_apk_path,
            "def_ui_008_alias_http": st_apk_alias,
            "def_ui_007_batch_stop_json_http": st_batch_ok,
            "def_ui_003_audit_entries_count": len(audit_entries),
            "def_ui_010_scoped_controller_list_count": len(json.loads(b_ctrl_list)) if st_ctrl_list == 200 else -1,
            "def_ui_010_scoped_controller_get_http": st_ctrl_get,
            "pass": (
                st_apk_path == 404
                and st_apk_alias == 404
                and st_batch_ok == 200
                and len(audit_entries) >= 1
                and st_ctrl_list == 200
                and len(json.loads(b_ctrl_list)) == 1
                and st_ctrl_get == 200
            ),
        }

        # 4A (DEF-DATA-001): 8-way concurrent backup stress
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as ex:
            futs = [
                ex.submit(api, base, "POST", f"/api/v1/instances/{inst_id}/backup", tok, None, None, 30.0)
                for _ in range(8)
            ]
            b_res = [f.result() for f in futs]
        b_dir = data_dir / "backups"
        zips = sorted(b_dir.glob("*.zip")) if b_dir.exists() else []
        valid_zips = 0
        for z in zips:
            with zipfile.ZipFile(z, "r") as zf:
                if zf.testzip() is None:
                    valid_zips += 1
        ok_200 = sum(1 for s, _ in b_res if s == 200)
        rep["data_integrity_checks"]["test_4a_concurrent_8x_backup"] = {
            "http_statuses": [s for s, _ in b_res],
            "http_200_count": ok_200,
            "unique_zip_files_on_disk": len(zips),
            "valid_zip_count": valid_zips,
            "pass": (ok_200 >= 1 and ok_200 == len(zips) and valid_zips == len(zips)),
        }

        # 4B (DEF-DATA-003 / P0-3): Corrupt, unrelated, & wrong-instance ZIP restore rejected + valid restore works
        corrupt_zip = b_dir / "corrupt_interrupted_backup.zip"
        corrupt_zip.write_bytes(b"PK\x03\x04TRUNCATED_CORRUPT_ARCHIVE")
        unrelated_zip = b_dir / "unrelated_valid.zip"
        with zipfile.ZipFile(unrelated_zip, "w", zipfile.ZIP_DEFLATED) as zf:
            zf.writestr("notes.txt", b"not an android instance backup")
        # Create a second instance to live-verify cross-instance backup ownership enforcement (P0-3 / P2-11)
        st_c2, b_c2 = api(
            base,
            "POST",
            "/api/v1/instances",
            tok,
            {
                "name": "V092-Reg-Inst-Other",
                "image_id": "aetheros-16-gaming",
                "mode": "afk",
                "vcpus": 2,
                "ram_mb": 1536,
                "disk_size_gb": 8,
                "width": 960,
                "height": 540,
                "backend": "aether_runtime",
            },
        )
        assert st_c2 == 201, f"create second instance failed: {st_c2} {b_c2}"
        other_inst_id = json.loads(b_c2)["id"]
        other_inst_dir = data_dir / "instances" / other_inst_id
        other_inst_dir.mkdir(parents=True, exist_ok=True)
        (other_inst_dir / "userdata-qemu.img.qcow2").write_bytes(b"OTHER_INST_DATA")

        st_cr1, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/restore", tok, {"backup_path": str(corrupt_zip)})
        st_cr2, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/backup/restore", tok, {"path": str(corrupt_zip)})
        st_unrel, _ = api(base, "POST", f"/api/v1/instances/{inst_id}/restore", tok, {"backup_path": str(unrelated_zip)})
        st_wrong_inst, _ = api(
            base, "POST", f"/api/v1/instances/{other_inst_id}/restore", tok, {"backup_path": str(zips[0])}
        )
        other_intact = (other_inst_dir / "userdata-qemu.img.qcow2").read_bytes() == b"OTHER_INST_DATA"
        orig_intact = (inst_dir / "userdata-qemu.img.qcow2").read_bytes() == seed_bytes
        # Test valid restore recovers overwritten file
        (inst_dir / "userdata-qemu.img.qcow2").write_bytes(b"MUTATED_BEFORE_RESTORE")
        st_good_r, b_good_r = api(
            base, "POST", f"/api/v1/instances/{inst_id}/restore", tok, {"backup_path": str(zips[0])}
        )
        restored_exact = (inst_dir / "userdata-qemu.img.qcow2").read_bytes() == seed_bytes
        # Clean up second instance so 4D expected total remains deterministic (1 + 16 = 17)
        st_del2, _ = api(base, "DELETE", f"/api/v1/instances/{other_inst_id}", tok)
        rep["data_integrity_checks"]["test_4b_backup_restore_safety"] = {
            "corrupt_restore_http": st_cr1,
            "corrupt_restore_alias_http": st_cr2,
            "unrelated_zip_restore_http": st_unrel,
            "wrong_instance_restore_http": st_wrong_inst,
            "other_instance_preserved": other_intact,
            "other_instance_deleted_http": st_del2,
            "original_preserved_after_corrupt": orig_intact,
            "valid_restore_http": st_good_r,
            "valid_restore_body": scrub_user_paths(b_good_r[:120]),
            "valid_restore_byte_exact": restored_exact,
            "pass": (
                st_cr1 == 400
                and st_cr2 == 400
                and st_unrel == 400
                and st_wrong_inst == 400
                and other_intact
                and st_del2 == 204
                and orig_intact
                and st_good_r == 200
                and restored_exact
            ),
        }

        # 4D: 16-way concurrent instance creation + daemon restart persistence
        def create_one(idx: int):
            return api(
                base,
                "POST",
                "/api/v1/instances",
                tok,
                {
                    "name": f"V092-Conc-{idx:02d}",
                    "image_id": "aetheros-16-gaming",
                    "mode": "afk",
                    "vcpus": 2,
                    "ram_mb": 1536,
                    "disk_size_gb": 8,
                    "width": 960,
                    "height": 540,
                    "backend": "aether_runtime",
                },
            )

        with concurrent.futures.ThreadPoolExecutor(max_workers=16) as ex:
            m_res = list(ex.map(create_one, range(16)))
        created_ok = sum(1 for s, _ in m_res if s == 201)
        stop_daemon(daemon)
        daemon, rc, out = start_daemon(data_dir, PORT)
        assert daemon is not None, f"Daemon restart failed (rc={rc}): {out}"
        st_after, b_after = api(base, "GET", "/api/v1/instances", tok)
        persisted = len(json.loads(b_after)) if st_after == 200 else -1
        rep["data_integrity_checks"]["test_4d_concurrent_16x_mutation"] = {
            "created_201_count": created_ok,
            "persisted_after_restart": persisted,
            "expected_total": 17,
            "pass": (created_ok == 16 and persisted == 17),
        }

        # 4C-1 (DEF-DATA-002): Read-only instances.json returns 500 and preserves memory + disk
        inst_json = data_dir / "instances.json"
        os.chmod(inst_json, stat.S_IREAD)
        st_ro, _ = api(
            base,
            "POST",
            "/api/v1/instances",
            tok,
            {
                "name": "V092-ReadOnly-Fail",
                "image_id": "aetheros-16-gaming",
                "mode": "afk",
                "vcpus": 2,
                "ram_mb": 1536,
                "disk_size_gb": 8,
                "width": 960,
                "height": 540,
                "backend": "aether_runtime",
            },
        )
        st_mem, b_mem = api(base, "GET", "/api/v1/instances", tok)
        mem_count_after_ro = len(json.loads(b_mem)) if st_mem == 200 else -1
        os.chmod(inst_json, stat.S_IWRITE | stat.S_IREAD)
        bak_exists = (data_dir / "instances.json.bak").is_file()

        # 4C-2 (DEF-DATA-002): Truncated instances.json fails closed + quarantines + preserves original
        stop_daemon(daemon)
        daemon = None
        trunc_bytes = b'[{"id":"truncated-mid-write'
        inst_json.write_bytes(trunc_bytes)
        d_trunc, rc_trunc, out_trunc = start_daemon(data_dir, PORT, expect_fail=True)
        stop_daemon(d_trunc)
        trunc_orig_preserved = inst_json.read_bytes() == trunc_bytes
        quar_after_trunc = sorted(p.name for p in data_dir.glob("instances.json.corrupt.*"))

        # 4C-3 (DEF-DATA-002): Binary garbage instances.json also fails closed + quarantines
        garbage_bytes = b"\x00\xff\xfe\x89PNG\r\n\x1a\nCORRUPT"
        inst_json.write_bytes(garbage_bytes)
        d_garb, rc_garb, out_garb = start_daemon(data_dir, PORT, expect_fail=True)
        stop_daemon(d_garb)
        garb_orig_preserved = inst_json.read_bytes() == garbage_bytes
        quar_after_garb = sorted(p.name for p in data_dir.glob("instances.json.corrupt.*"))

        rep["data_integrity_checks"]["test_4c_fail_closed_registry"] = {
            "readonly_write_http": st_ro,
            "mem_count_after_readonly_fail": mem_count_after_ro,
            "bak_recovery_file_present": bak_exists,
            "truncated_startup_failed_closed": (d_trunc is None and rc_trunc is not None and rc_trunc != 0),
            "truncated_original_preserved": trunc_orig_preserved,
            "quarantine_files_after_trunc": quar_after_trunc,
            "garbage_startup_failed_closed": (d_garb is None and rc_garb is not None and rc_garb != 0),
            "garbage_original_preserved": garb_orig_preserved,
            "quarantine_files_after_garb": quar_after_garb,
            "pass": (
                st_ro == 500
                and mem_count_after_ro == 17
                and bak_exists
                and d_trunc is None
                and rc_trunc not in (None, 0)
                and trunc_orig_preserved
                and len(quar_after_trunc) >= 1
                and d_garb is None
                and rc_garb not in (None, 0)
                and garb_orig_preserved
                and len(quar_after_garb) >= 2
            ),
        }

        # Compute overall pass
        all_groups = [
            rep["static_checks"],
            rep["installer_checks"],
            rep["security_checks"],
            {"gui_contracts": rep["gui_contract_checks"]},
            rep["data_integrity_checks"],
        ]
        failed = []
        for grp in all_groups:
            for k, v in grp.items():
                if not v.get("pass", False):
                    failed.append(k)
        rep["overall_pass"] = len(failed) == 0
        rep["failed_checks"] = failed

        OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
        OUT_JSON.write_text(json.dumps(rep, indent=2), encoding="utf-8")
        print(json.dumps(rep, indent=2))
        return 0 if rep["overall_pass"] else 1
    finally:
        stop_daemon(daemon)
        try:
            ij = data_dir / "instances.json"
            if ij.exists():
                os.chmod(ij, stat.S_IWRITE | stat.S_IREAD)
        except Exception:
            pass
        shutil.rmtree(data_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
