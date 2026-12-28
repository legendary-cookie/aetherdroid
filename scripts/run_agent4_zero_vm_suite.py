#!/usr/bin/env python3
"""Run Agent 4's complete zero-VM regression suite against the combined release/v0.9.2-rc candidate.

Executes all 3 Agent 4 zero-VM suites strictly inside a disposable temp directory under
`target/qa-agent4-tmp` (ZERO VMs launched, ZERO GPU/Vulkan paths touched, ZERO modifications to
sibling workspaces or host registry):
1. Protocol & Security Fuzzer (28 adversarial HTTP/JSON/UTF-8/path/SSRF/NaN vectors)
2. Live Security & RBAC Probe (17 cases: DACL, auth, RBAC isolation, path validation, revocation,
   pairing DoS resilience, settings immutability, nonce replay enforcement)
3. Installer / Portable / Repair / Sideload / Traversal / Clean Uninstall Validator (12 cases)
"""
from __future__ import annotations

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
import zipfile
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
RELEASE_DIR = ROOT / "target" / "release"
DAEMON_EXE = RELEASE_DIR / "aetherdroidd.exe"
SETUP_EXE = RELEASE_DIR / "AetherDroid-Setup.exe"
RT_ROOT = ROOT / "runtime" / "aether-runtime"
OS_ROOT = ROOT / "runtime" / "aether-os"
OUT_JSON = ROOT / "benchmarks" / "v092_agent4_zero_vm_suite_results.json"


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
    if not created.resolve(strict=True).is_relative_to(target_dir.resolve(strict=True)) or is_reparse_or_symlink(created):
        raise RuntimeError(f"temp dir escaped target containment: {created}")
    return created


def safe_cleanup_temp_dir(created: Path):
    target_dir = (ROOT / "target").resolve(strict=True)
    if created.exists() and not is_reparse_or_symlink(created):
        if created.resolve(strict=True).is_relative_to(target_dir):
            shutil.rmtree(created)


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


def raw_http(port: int, method: str, path: str, body: bytes = b"", headers: dict | None = None) -> tuple[int, str]:
    hdrs = {"Host": f"127.0.0.1:{port}", "Connection": "close"}
    if headers:
        hdrs.update(headers)
    if body:
        hdrs.setdefault("Content-Length", str(len(body)))
    req_lines = [f"{method} {path} HTTP/1.1"] + [f"{k}: {v}" for k, v in hdrs.items()] + ["", ""]
    payload = "\r\n".join(req_lines).encode("latin1") + body
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=10) as s:
            s.sendall(payload)
            chunks = []
            while True:
                d = s.recv(4096)
                if not d:
                    break
                chunks.append(d)
        raw = b"".join(chunks).decode("utf-8", errors="replace")
        first = raw.splitlines()[0] if raw else ""
        code = int(first.split()[1]) if len(first.split()) >= 2 and first.split()[1].isdigit() else -1
        return code, raw.split("\r\n\r\n", 1)[-1][:160]
    except Exception as e:
        return -1, str(e)


def api(base: str, method: str, path: str, token: str | None = None, body: dict | None = None, extra_headers: dict | None = None, timeout: int = 15) -> tuple[int, str]:
    headers = {}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    if extra_headers:
        headers.update(extra_headers)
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


def start_daemon(data_dir: Path, port: int) -> subprocess.Popen:
    env = os.environ.copy()
    env["AETHERDROID_RUNTIME_ROOT"] = str(RT_ROOT)
    env["AETHERDROID_OS_IMAGES_DIR"] = str(OS_ROOT)
    env["AETHER_GRAPHICS_POLICY"] = "safe_software_qa"
    proc = subprocess.Popen(
        [str(DAEMON_EXE), "--bind", "127.0.0.1", "--port", str(port), "--data-dir", str(data_dir)],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    base = f"http://127.0.0.1:{port}"
    for _ in range(80):
        if api(base, "GET", "/api/v1/health")[0] == 200:
            return proc
        time.sleep(0.1)
    proc.kill()
    raise RuntimeError(f"aetherdroidd failed to become healthy on 127.0.0.1:{port}")


def stop_daemon(proc: subprocess.Popen | None):
    if proc is None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=6)
    except Exception:
        proc.kill()
        proc.wait(timeout=3)


def run_fuzzer_suite(work_dir: Path) -> dict:
    port = free_port()
    data_dir = work_dir / "fuzz-data"
    data_dir.mkdir(parents=True, exist_ok=True)
    base = f"http://127.0.0.1:{port}"
    daemon = start_daemon(data_dir, port)
    try:
        tok = (data_dir / "api.token").read_text(encoding="utf-8").strip()
        st, b = api(base, "POST", "/api/v1/instances", tok, {
            "name": "Agent4-Fuzz-VM",
            "image_id": "aetheros-16-gaming",
            "mode": "afk",
            "vcpus": 2,
            "ram_mb": 2048,
            "disk_size_gb": 8,
            "width": 1280,
            "height": 720,
            "backend": "aether_runtime",
        })
        assert st in (200, 201), f"failed creating fuzz instance: {st} {b}"
        inst_id = json.loads(b)["id"]

        auth_h = {"Authorization": f"Bearer {tok}", "Content-Type": "application/json"}
        deep_json = b'{"a":' * 200 + b"1" + b"}" * 200
        huge_body = b'{"name":"' + b"A" * (3 * 1024 * 1024) + b'"}'
        vectors = [
            ("unauth_invalid_token_nullbyte", "GET", "/api/v1/instances", b"", {"Authorization": "Bearer abc\x00def"}),
            ("unauth_oversized_bearer", "GET", "/api/v1/instances", b"", {"Authorization": "Bearer " + "X" * 16384}),
            ("invalid_utf8_json", "POST", "/api/v1/instances", b'{"name":"\xff\xfe\xfd"}', auth_h),
            ("truncated_json", "POST", "/api/v1/instances", b'{"name":"abc', auth_h),
            ("deeply_nested_json_200", "POST", "/api/v1/instances", deep_json, auth_h),
            ("oversized_3mb_json_body", "POST", "/api/v1/instances", huge_body, auth_h),
            ("invalid_uuid_traversal", "GET", "/api/v1/instances/..%2f..%2fapi.token", b"", auth_h),
            ("invalid_uuid_sqli", "GET", "/api/v1/instances/' OR 1=1--", b"", auth_h),
            ("negative_ram_vcpus", "POST", "/api/v1/instances", b'{"name":"neg","vcpus":-1,"ram_mb":-512}', auth_h),
            ("zero_dim_instance", "POST", "/api/v1/instances", b'{"name":"z","width":0,"height":0}', auth_h),
            ("huge_ram_overflow", "POST", "/api/v1/instances", b'{"name":"big","vcpus":999999,"ram_mb":999999999}', auth_h),
            ("snapshot_name_traversal", "POST", f"/api/v1/instances/{inst_id}/snapshot", b'{"name":"../../evil_snap"}', auth_h),
            ("snapshot_name_nullbyte", "POST", f"/api/v1/instances/{inst_id}/snapshot", b'{"name":"snap\\u0000evil"}', auth_h),
            ("restore_snapshot_traversal", "POST", f"/api/v1/instances/{inst_id}/snapshot/restore", b'{"filename":"../../api.token"}', auth_h),
            ("file_push_unc_path", "POST", f"/api/v1/instances/{inst_id}/files", b'{"local_path":"\\\\\\\\127.0.0.1\\\\c$\\\\Windows\\\\win.ini","remote_path":"/sdcard/a"}', auth_h),
            ("file_push_forward_slash_win", "POST", f"/api/v1/instances/{inst_id}/files", b'{"local_path":"C:/Windows/System32/drivers/etc/hosts","remote_path":"/sdcard/a"}', auth_h),
            ("file_push_nt_prefix", "POST", f"/api/v1/instances/{inst_id}/files", b'{"local_path":"\\\\\\\\?\\\\C:\\\\Windows\\\\win.ini","remote_path":"/sdcard/a"}', auth_h),
            ("apk_install_non_apk_path", "POST", f"/api/v1/instances/{inst_id}/install-apk", b'{"path":"C:\\\\Windows\\\\win.ini"}', auth_h),
            ("apk_install_gui_alias_key", "POST", f"/api/v1/instances/{inst_id}/install-apk", b'{"apk_path":"C:\\\\fake.apk"}', auth_h),
            ("batch_stop_empty_body", "POST", "/api/v1/instances/batch/stop", b"", auth_h),
            ("link_complete_empty_json", "POST", "/api/v1/link/complete", b"{}", {"Content-Type": "application/json"}),
            ("link_complete_huge_code", "POST", "/api/v1/link/complete", json.dumps({"code": "9" * 10000, "device_name": "fuzz"}).encode(), {"Content-Type": "application/json"}),
            ("key_negative_code", "POST", f"/api/v1/instances/{inst_id}/key", b'{"code":-99999,"action":"down"}', auth_h),
            ("touch_nan_coords", "POST", f"/api/v1/instances/{inst_id}/touch", b'{"pointer_id":0,"x":NaN,"y":Infinity,"action":"tap"}', auth_h),
            ("touch_out_of_bounds_coords", "POST", f"/api/v1/instances/{inst_id}/touch", b'{"pointer_id":9999,"x":-99999,"y":999999,"action":"down"}', auth_h),
            ("clipboard_1mb_payload", "POST", f"/api/v1/instances/{inst_id}/clipboard", json.dumps({"text": "B" * (1024 * 1024)}).encode(), auth_h),
            ("macro_ssrf_webhook", "POST", "/api/v1/macros", json.dumps({"name": "ssrf", "steps": [{"NotifyWebhook": {"url": "http://169.254.169.254/latest/meta-data/"}}]}).encode(), auth_h),
            ("macro_ssrf_webhook_valid_schema", "POST", "/api/v1/macros", json.dumps({"id": "00000000-0000-0000-0000-000000000099", "name": "ssrf-real", "description": "", "steps": [{"op": "notify_webhook", "url": "http://169.254.169.254/latest/meta-data/", "message": "hi"}]}).encode(), auth_h),
            ("macro_empty_steps", "POST", "/api/v1/macros", b'{"name":"empty","steps":[]}', auth_h),
        ]

        results = []
        crashes = 0
        http_500s = 0
        for name, meth, path, body, hdrs in vectors:
            code, snippet = raw_http(port, meth, path, body, hdrs)
            alive = daemon.poll() is None
            if not alive:
                crashes += 1
            if code >= 500:
                http_500s += 1
            results.append({"vector": name, "http": code, "daemon_alive": alive, "snippet": snippet[:100]})

        health_after = api(base, "GET", "/api/v1/health")[0]
        # Verify specific hardened behaviors on key fuzz vectors:
        by_name = {r["vector"]: r["http"] for r in results}
        checks = {
            "zero_daemon_crashes": crashes == 0,
            "zero_http_500_responses": http_500s == 0,
            "health_200_after_fuzz": health_after == 200,
            "file_push_unc_403": by_name["file_push_unc_path"] == 403,
            "file_push_forward_slash_403": by_name["file_push_forward_slash_win"] == 403,
            "file_push_nt_prefix_403": by_name["file_push_nt_prefix"] == 403,
            "macro_ssrf_raw_rejected_4xx": by_name["macro_ssrf_webhook"] in (400, 422),
            "macro_ssrf_valid_schema_rejected_400": by_name["macro_ssrf_webhook_valid_schema"] == 400,
            "apk_install_gui_alias_not_422": by_name["apk_install_gui_alias_key"] != 422,
        }
        return {
            "total_vectors": len(vectors),
            "daemon_crashes": crashes,
            "http_500_responses": http_500s,
            "health_after_fuzz_http": health_after,
            "checks": checks,
            "passed": all(checks.values()),
            "vectors": results,
        }
    finally:
        stop_daemon(daemon)


def run_security_live_probe(work_dir: Path) -> dict:
    port = free_port()
    data_dir = work_dir / "sec-data"
    data_dir.mkdir(parents=True, exist_ok=True)
    base = f"http://127.0.0.1:{port}"
    daemon = start_daemon(data_dir, port)
    cases = []

    def rec(name: str, passed: bool, http_code: int, detail: str):
        cases.append({"test": name, "passed": passed, "http": http_code, "detail": detail[:120]})

    try:
        tok_path = data_dir / "api.token"
        admin_tok = tok_path.read_text(encoding="utf-8").strip()

        acl_p = subprocess.run(
            ["pwsh", "-NoProfile", "-Command", f"(Get-Acl -LiteralPath '{tok_path}').AreAccessRulesProtected"],
            capture_output=True, text=True, timeout=10,
        )
        rec("api_token_owner_only_acl", acl_p.stdout.strip().lower() == "true", 0, f"AreAccessRulesProtected={acl_p.stdout.strip()}")

        st, b = api(base, "GET", "/api/v1/instances")
        rec("unauth_instances_rejected", st == 401, st, b)

        st, b = api(base, "POST", "/api/v1/link/pair", admin_tok, {"role": "viewer"})
        rec("aetherlink_disabled_by_default", st == 403, st, b)

        _, b1 = api(base, "POST", "/api/v1/instances", admin_tok, {"name": "Sec-1", "image_id": "aetheros-16-gaming"})
        _, b2 = api(base, "POST", "/api/v1/instances", admin_tok, {"name": "Sec-2", "image_id": "aetheros-16-gaming"})
        id1 = json.loads(b1)["id"]
        id2 = json.loads(b2)["id"]

        api(base, "POST", "/api/v1/link/config", admin_tok, {"enabled": True, "full_desktop_mode_authorized": False})
        _, pv = api(base, "POST", "/api/v1/link/pair", admin_tok, {"role": "viewer", "allowed_instances": [id1], "desktop_authorized": False})
        _, cv = api(base, "POST", "/api/v1/link/complete", None, {"code": json.loads(pv)["code"], "device_name": "Viewer", "platform": "android"})
        tok_v = json.loads(cv)["session_token"]
        dev_v = json.loads(cv)["device"]["device_id"]

        _, pc = api(base, "POST", "/api/v1/link/pair", admin_tok, {"role": "controller", "allowed_instances": [id1], "desktop_authorized": False})
        _, cc = api(base, "POST", "/api/v1/link/complete", None, {"code": json.loads(pc)["code"], "device_name": "Controller", "platform": "android"})
        tok_c = json.loads(cc)["session_token"]

        st, b = api(base, "GET", "/api/v1/instances", tok_v)
        vis = [x["config"]["id"] for x in json.loads(b)] if st == 200 else []
        rec("viewer_list_instances_scoped", st == 200 and vis == [id1], st, f"visible={len(vis)}")

        st, b = api(base, "POST", f"/api/v1/instances/{id1}/touch", tok_v, {"x": 100, "y": 100, "action": "tap"})
        rec("viewer_cannot_touch", st == 403, st, b)

        st, b = api(base, "POST", f"/api/v1/instances/{id2}/touch", tok_c, {"x": 100, "y": 100, "action": "tap"})
        rec("controller_cannot_access_unscoped_instance", st == 403, st, b)

        st, b = api(base, "GET", "/api/v1/link/logs", tok_v)
        rec("viewer_blocked_from_link_logs", st == 403, st, b)

        st, b = api(base, "GET", "/api/v1/link/monitors", tok_v)
        rec("nondesktop_viewer_blocked_from_monitors", st == 403, st, b)

        st, b = api(base, "POST", f"/api/v1/instances/{id1}/trim", tok_c)
        rec("controller_blocked_from_trim", st == 403, st, b)

        st, b = api(base, "GET", "/api/v1/host", tok_v)
        rec("viewer_blocked_from_host_details", st == 403, st, b)

        st, b = api(base, "POST", f"/api/v1/instances/{id1}/files", admin_tok, {"local_path": "C:/Windows/win.ini", "remote_path": "/sdcard/test.ini"})
        rec("files_blocks_forward_slash_windows", st == 403, st, b)

        st, b = api(base, "POST", f"/api/v1/instances/{id1}/files", admin_tok, {"local_path": r"\\?\C:\Windows\win.ini", "remote_path": "/sdcard/test.ini"})
        rec("files_blocks_win32_extended_prefix", st == 403, st, b)

        st, b = api(base, "POST", f"/api/v1/instances/{id1}/files", admin_tok, {"local_path": str(tok_path), "remote_path": "/sdcard/tok.txt"})
        rec("files_blocks_api_token_path", st == 403, st, b)

        api(base, "POST", f"/api/v1/link/devices/{dev_v}/revoke", admin_tok)
        st, b = api(base, "GET", "/api/v1/instances", tok_v)
        rec("revoked_token_rejected_immediately", st == 401, st, b)

        _, p2 = api(base, "POST", "/api/v1/link/pair", admin_tok, {"role": "viewer", "allowed_instances": [id1]})
        real_code = json.loads(p2)["code"]
        st_bad, _ = api(base, "POST", "/api/v1/link/complete", None, {"code": "000000", "device_name": "Probe", "platform": "android"})
        st_good, b_good = api(base, "POST", "/api/v1/link/complete", None, {"code": real_code, "device_name": "Legit", "platform": "android"})
        rec("single_wrong_code_does_not_dos_legit_pairing", st_bad == 401 and st_good == 200, st_good, f"bad={st_bad} legit={st_good}")

        st_get, b_cfg = api(base, "GET", "/api/v1/settings", admin_tok)
        cfg_obj = json.loads(b_cfg)
        cfg_obj["data_dir"] = r"C:\Windows\Temp"
        st_set, b_set = api(base, "POST", "/api/v1/settings", admin_tok, cfg_obj)
        rec("settings_blocks_arbitrary_data_dir_mutation", st_set == 400, st_set, b_set)

        # Replay protection check with X-Aether-Nonce header (DEF-SEC-003)
        st_n1, _ = api(base, "GET", "/api/v1/instances", tok_c, extra_headers={"X-Aether-Nonce": "agent4-nonce-001"})
        st_n2, b_n2 = api(base, "GET", "/api/v1/instances", tok_c, extra_headers={"X-Aether-Nonce": "agent4-nonce-001"})
        rec("http_link_nonce_replay_rejected", st_n1 == 200 and st_n2 == 409, st_n2, f"first={st_n1} replay={st_n2} {b_n2}")

        passed_n = sum(1 for c in cases if c["passed"])
        return {
            "total": len(cases),
            "passed_count": passed_n,
            "failed_count": len(cases) - passed_n,
            "passed": passed_n == len(cases),
            "cases": cases,
        }
    finally:
        stop_daemon(daemon)


def run_installer_suite(work_dir: Path) -> dict:
    inst_tmp = work_dir / "installer-suite"
    inst_tmp.mkdir(parents=True, exist_ok=True)
    cases = []

    def rec(name: str, passed: bool, detail: str):
        cases.append({"case": name, "passed": passed, "detail": detail[:140]})

    payload_dir = inst_tmp / "payload"
    payload_dir.mkdir()
    bins = ["AetherDroid.exe", "aetherdroidd.exe", "aetherdroid-cli.exe"]
    for b in bins:
        src = RELEASE_DIR / b
        assert src.is_file(), f"missing release binary: {src}"
        shutil.copy2(src, payload_dir / b)

    # External checksum manifest (required by hardened DEF-SEC-006)
    ext_sums = inst_tmp / "EXTERNAL_SHA256SUMS.txt"
    ext_sums.write_text(
        "\n".join(f"{sha256_file(payload_dir / b)}  {b}" for b in bins) + "\n",
        encoding="utf-8",
    )

    # 1. Clean portable install with external checksums
    dest1 = inst_tmp / "inst-portable"
    p1 = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest1), "--payload", str(payload_dir), "--portable", "--checksums", str(ext_sums), "--no-shortcuts", "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("clean_portable_install", p1.returncode == 0 and (dest1 / ".portable").is_file() and (dest1 / "install_manifest.json").is_file(), f"exit={p1.returncode}")

    # 2. Verify intact install
    p2 = subprocess.run([str(SETUP_EXE), "verify", "--dir", str(dest1)], capture_output=True, text=True, timeout=30)
    rec("verify_intact_install", p2.returncode == 0, f"exit={p2.returncode}")

    # 3. Corrupt binary -> verify MUST fail
    (dest1 / "aetherdroid-cli.exe").write_text("CORRUPTED_BY_AGENT4_SUITE", encoding="utf-8")
    p3 = subprocess.run([str(SETUP_EXE), "verify", "--dir", str(dest1)], capture_output=True, text=True, timeout=30)
    rec("verify_detects_corruption", p3.returncode != 0, f"exit={p3.returncode}")

    # 4. Reject self-repair (payload == dir)
    p4 = subprocess.run([str(SETUP_EXE), "repair", "--dir", str(dest1), "--payload", str(dest1), "--checksums", str(ext_sums)], capture_output=True, text=True, timeout=30)
    rec("reject_self_repair", p4.returncode != 0, f"exit={p4.returncode}")

    # 5. Independent repair restores clean checksum
    p5 = subprocess.run([str(SETUP_EXE), "repair", "--dir", str(dest1), "--payload", str(payload_dir), "--checksums", str(ext_sums)], capture_output=True, text=True, timeout=30)
    p5v = subprocess.run([str(SETUP_EXE), "verify", "--dir", str(dest1)], capture_output=True, text=True, timeout=30)
    rec("repair_restores_integrity", p5.returncode == 0 and p5v.returncode == 0, f"repair={p5.returncode} verify={p5v.returncode}")

    # 6. Clean uninstall leaves zero leftovers (DEF-PKG-003)
    p6 = subprocess.run([str(SETUP_EXE), "uninstall", "--dir", str(dest1), "--no-registry"], capture_output=True, text=True, timeout=30)
    leftovers = [x.name for x in dest1.rglob("*")] if dest1.exists() else []
    rec("clean_uninstall_no_leftovers", p6.returncode == 0 and not dest1.exists() and len(leftovers) == 0, f"exit={p6.returncode} exists={dest1.exists()} leftovers={leftovers}")

    # 7. Invalid checksum manifest rejected
    bad_sums = inst_tmp / "BAD_SHA256SUMS.txt"
    bad_sums.write_text("0" * 64 + "  AetherDroid.exe\n", encoding="utf-8")
    dest7 = inst_tmp / "inst-badsum"
    p7 = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest7), "--payload", str(payload_dir), "--portable", "--checksums", str(bad_sums), "--no-shortcuts", "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("reject_invalid_checksum", p7.returncode != 0 and not dest7.exists(), f"exit={p7.returncode}")

    # 8. Corrupted ZIP rejected
    bad_zip = inst_tmp / "corrupted.zip"
    bad_zip.write_text("PK_NOT_A_VALID_ZIP_ARCHIVE", encoding="utf-8")
    dest8 = inst_tmp / "inst-badzip"
    p8 = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest8), "--payload", str(bad_zip), "--portable", "--checksums", str(ext_sums), "--no-shortcuts", "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("reject_corrupted_zip", p8.returncode != 0 and not dest8.exists(), f"exit={p8.returncode}")

    # 9. Unlisted DLL in ZIP rejected fail-closed (DEF-SEC-006)
    extra_zip = inst_tmp / "extra_unlisted.zip"
    with zipfile.ZipFile(extra_zip, "w") as zf:
        for b in bins:
            zf.write(payload_dir / b, b)
        zf.writestr("unlisted_sideload_test.dll", b"UNVERIFIED_EXTRA_FILE")
    dest9 = inst_tmp / "inst-unlisted"
    p9 = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest9), "--payload", str(extra_zip), "--portable", "--checksums", str(ext_sums), "--no-shortcuts", "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("reject_unlisted_zip_entry_with_checksums", p9.returncode != 0 and not (dest9 / "unlisted_sideload_test.dll").exists(), f"exit={p9.returncode}")

    # 10. Uninstall manifest path-traversal blocked
    dest10 = inst_tmp / "inst-trav"
    dest10.mkdir()
    victim = inst_tmp / "victim_do_not_delete.txt"
    victim.write_text("DO_NOT_DELETE", encoding="utf-8")
    (dest10 / "install_manifest.json").write_text(json.dumps({
        "app": "AetherDroid",
        "version": "0.9.2",
        "install_dir": str(dest10),
        "portable": True,
        "files": {"..\\victim_do_not_delete.txt": "deadbeef"},
    }), encoding="utf-8")
    p10 = subprocess.run([str(SETUP_EXE), "uninstall", "--dir", str(dest10), "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("uninstall_blocks_manifest_traversal", p10.returncode != 0 and victim.is_file(), f"exit={p10.returncode} victim_exists={victim.is_file()}")

    # 11. Empty payload dir rejected
    empty_dir = inst_tmp / "empty-payload"
    empty_dir.mkdir()
    dest11 = inst_tmp / "inst-empty"
    p11 = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest11), "--payload", str(empty_dir), "--portable", "--checksums", str(ext_sums), "--no-shortcuts", "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("reject_empty_payload", p11.returncode != 0, f"exit={p11.returncode}")

    # 12. Self-supplied in-payload SHA256SUMS.txt rejected fail-closed (hardened DEF-SEC-006)
    in_payload_sums = payload_dir / "SHA256SUMS.txt"
    in_payload_sums.write_text(ext_sums.read_text(encoding="utf-8"), encoding="utf-8")
    dest12 = inst_tmp / "inst-selfsums"
    p12 = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest12), "--payload", str(payload_dir), "--portable", "--checksums", str(in_payload_sums), "--no-shortcuts", "--no-registry"], capture_output=True, text=True, timeout=30)
    rec("reject_self_supplied_in_payload_checksums", p12.returncode != 0 and not dest12.exists(), f"exit={p12.returncode}")
    in_payload_sums.unlink(missing_ok=True)

    # 13. Uninstall --purge-data removes %LOCALAPPDATA%\aetherdroid\AetherDroid (DEF-PKG-004 live verification)
    fake_local = inst_tmp / "fake-localappdata"
    purge_target = fake_local / "aetherdroid" / "AetherDroid"
    purge_target.mkdir(parents=True, exist_ok=True)
    (purge_target / "instances.json").write_text("[]", encoding="utf-8")
    dest13 = inst_tmp / "inst-purge"
    purge_env = os.environ.copy()
    purge_env["LOCALAPPDATA"] = str(fake_local)
    p13i = subprocess.run([str(SETUP_EXE), "install", "--dir", str(dest13), "--payload", str(payload_dir), "--checksums", str(ext_sums), "--no-shortcuts", "--no-registry"], env=purge_env, capture_output=True, text=True, timeout=30)
    p13u = subprocess.run([str(SETUP_EXE), "uninstall", "--dir", str(dest13), "--purge-data", "--no-registry"], env=purge_env, capture_output=True, text=True, timeout=30)
    rec("uninstall_purge_data_clears_aetherdroid_localappdata", p13i.returncode == 0 and p13u.returncode == 0 and not dest13.exists() and not purge_target.exists(), f"inst={p13i.returncode} uninst={p13u.returncode} target_exists={purge_target.exists()}")

    passed_n = sum(1 for c in cases if c["passed"])
    return {
        "total": len(cases),
        "passed_count": passed_n,
        "failed_count": len(cases) - passed_n,
        "passed": passed_n == len(cases),
        "cases": cases,
    }


def main() -> int:
    assert DAEMON_EXE.is_file(), f"missing {DAEMON_EXE}"
    assert SETUP_EXE.is_file(), f"missing {SETUP_EXE}"

    work_dir = create_isolated_temp_dir("qa-agent4-")
    try:
        fuzz = run_fuzzer_suite(work_dir)
        sec = run_security_live_probe(work_dir)
        inst = run_installer_suite(work_dir)

        overall_pass = bool(fuzz["passed"] and sec["passed"] and inst["passed"])
        report = {
            "timestamp_utc": datetime.now(timezone.utc).isoformat(),
            "suite": "agent4_zero_vm_combined_candidate_regression",
            "vm_launched": False,
            "binaries": {
                "aetherdroidd.exe": sha256_file(DAEMON_EXE)[:16],
                "AetherDroid-Setup.exe": sha256_file(SETUP_EXE)[:16],
            },
            "overall_pass": overall_pass,
            "protocol_and_security_fuzzer": fuzz,
            "security_live_probe": sec,
            "installer_validation": inst,
        }
        OUT_JSON.parent.mkdir(parents=True, exist_ok=True)
        OUT_JSON.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

        print(f"FUZZER   : {fuzz['total_vectors']} vectors, crashes={fuzz['daemon_crashes']}, 500s={fuzz['http_500_responses']}, pass={fuzz['passed']}")
        print(f"SECURITY : {sec['passed_count']}/{sec['total']} pass={sec['passed']}")
        print(f"INSTALLER: {inst['passed_count']}/{inst['total']} pass={inst['passed']}")
        print(f"OVERALL  : {'PASS' if overall_pass else 'FAIL'} -> {OUT_JSON.name}")
        return 0 if overall_pass else 1
    finally:
        safe_cleanup_temp_dir(work_dir)


if __name__ == "__main__":
    sys.exit(main())
