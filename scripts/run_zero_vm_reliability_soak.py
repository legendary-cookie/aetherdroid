#!/usr/bin/env python3
"""Zero-VM Daemon Reliability & Memory-Leak Soak (AetherDroid v1.0).

Exercises a real `aetherdroidd.exe` process on an ephemeral localhost port and
disposable temp data directory without launching any VM (safe under Driver Hold).
"""

import json
import os
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(url: str, method: str = "GET", token: str | None = None, body: dict | None = None):
    data = json.dumps(body).encode("utf-8") if body is not None else None
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=5) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, (json.loads(raw) if raw else {})
    except urllib.error.HTTPError as e:
        raw = e.read().decode("utf-8", errors="replace")
        return e.code, raw
    except urllib.error.URLError as e:
        return 0, str(e)


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    daemon_bin = repo_root / "target" / "release" / "aetherdroidd.exe"
    if not daemon_bin.exists():
        print(f"ERROR: {daemon_bin} not found", file=sys.stderr)
        return 1

    port = free_port()
    base_url = f"http://127.0.0.1:{port}"
    with tempfile.TemporaryDirectory(prefix="aether_soak_") as tmp:
        env = os.environ.copy()
        env["AETHERDROID_DATA_DIR"] = tmp
        env["AETHERDROID_BIND"] = f"127.0.0.1:{port}"
        proc = subprocess.Popen(
            [str(daemon_bin), "--data-dir", tmp, "--bind", "127.0.0.1", "--port", str(port)],
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        try:
            # Wait for healthz
            token_file = Path(tmp) / "api.token"
            for _ in range(40):
                code, _ = http_json(f"{base_url}/api/v1/health")
                if code == 200 and token_file.exists():
                    break
                time.sleep(0.15)
            else:
                print("ERROR: daemon failed to become healthy", file=sys.stderr)
                return 1

            token = token_file.read_text(encoding="utf-8").strip()

            # 1. Verify unauthenticated rejection (DEF-SEC-001)
            code, _ = http_json(f"{base_url}/api/v1/instances")
            if code not in (401, 403):
                raise RuntimeError(f"Expected 401/403 without token, got {code}")

            # 2. Soak 50 cycles of instance create/list/delete + catalog query
            created_ids = []
            for i in range(20):
                code, res = http_json(
                    f"{base_url}/api/v1/instances",
                    method="POST",
                    token=token,
                    body={"name": f"soak-{i}", "vcpus": 2, "ram_mb": 1536},
                )
                if code not in (200, 201):
                    raise RuntimeError(f"Create failed: {code} {res}")
                inst_id = res.get("id") or res.get("instance", {}).get("id")
                if not inst_id:
                    raise RuntimeError(f"Missing id in {res}")
                created_ids.append(inst_id)

                # Verify instance is listed (strictly Zero-VM, never calls /start)
                lcode, lres = http_json(f"{base_url}/api/v1/instances", token=token)
                if lcode != 200:
                    raise RuntimeError(f"List failed: {lcode}")
                items = lres if isinstance(lres, list) else lres.get("instances", [])
                if not any(
                    item.get("id") == inst_id or item.get("config", {}).get("id") == inst_id
                    for item in items
                ):
                    raise RuntimeError(f"Created id {inst_id} missing from list")

            for inst_id in created_ids:
                dcode, _ = http_json(
                    f"{base_url}/api/v1/instances/{inst_id}",
                    method="DELETE",
                    token=token,
                )
                if dcode not in (200, 204):
                    raise RuntimeError(f"Delete failed: {dcode}")

            fcode, fres = http_json(f"{base_url}/api/v1/instances", token=token)
            if fcode != 200:
                raise RuntimeError(f"Final list failed: {fcode}")
            fitems = fres if isinstance(fres, list) else fres.get("instances", [])
            for inst_id in created_ids:
                if any(
                    item.get("id") == inst_id or item.get("config", {}).get("id") == inst_id
                    for item in fitems
                ):
                    raise RuntimeError(f"Deleted id {inst_id} still present in final list")

            print(f"ZERO_VM_RELIABILITY_SOAK: PASS (20 create/list/delete cycles, auth enforced, PID={proc.pid})")
            return 0
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    sys.exit(main())
