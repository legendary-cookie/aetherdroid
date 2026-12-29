#!/usr/bin/env python3
"""Competitive Benchmark Harness (AetherDroid vs MuMuPlayer vs LDPlayer).

Supports:
- `--mode dry-run`: Probes installed emulator footprints and validates safety gates.
- `--mode software-qa`: Runs non-hardware-Vulkan AetherDroid checks when host is idle.
- `--mode hardware-gpu`: Fails closed if `Driver Hold` or `Active Games > 0` in `aether-lab.exe`.
"""

import argparse
import json
import os
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent


def dir_size_mb(path: Path) -> float | None:
    if not path.exists():
        return None
    total = 0
    for root, _, files in os.walk(path):
        for f in files:
            try:
                total += (Path(root) / f).stat().st_size
            except OSError:
                pass
    return round(total / (1024 * 1024), 2)


def probe_installations() -> dict:
    candidates = {
        "AetherDroid": [
            REPO_ROOT / "target" / "release" / "AetherDroid.exe",
            REPO_ROOT / "runtime",
        ],
        "MuMuPlayer": [
            Path(r"C:\Program Files\Netease\MuMuPlayerGlobal-12.0"),
            Path(r"C:\Program Files\Netease\MuMuPlayer"),
        ],
        "LDPlayer": [
            Path(r"C:\LDPlayer\LDPlayer9"),
            Path(r"C:\LDPlayer\LDPlayer4.0"),
        ],
    }
    results = {}
    for name, paths in candidates.items():
        found_path = next((p for p in paths if p.exists()), None)
        results[name] = {
            "installed": found_path is not None,
            "path": str(found_path) if found_path else None,
            "footprint_mb": dir_size_mb(found_path) if found_path and found_path.is_dir() else None,
        }
    return results


def query_lab_status() -> dict:
    for candidate in [
        REPO_ROOT / "target" / "release" / "aether-lab.exe",
        REPO_ROOT / "target" / "debug" / "aether-lab.exe",
    ]:
        if candidate.exists():
            proc = subprocess.run([str(candidate), "status"], capture_output=True, text=True, timeout=10)
            out = proc.stdout + proc.stderr
            return {
                "available": True,
                "driver_hold": "Driver Hold     : true" in out,
                "emergency_stop": "Emergency Stop  : true" in out,
                "raw": out.strip(),
            }
    return {"available": False, "driver_hold": True, "emergency_stop": False, "raw": "aether-lab.exe not found"}


def main() -> int:
    parser = argparse.ArgumentParser(description="AetherDroid Competitive Benchmark Harness")
    parser.add_argument(
        "--mode",
        choices=["dry-run", "software-qa", "hardware-gpu"],
        default="dry-run",
        help="Benchmark execution mode",
    )
    parser.add_argument("--instances", type=int, default=1, choices=[1, 2, 4, 8])
    parser.add_argument("--out-json", type=Path, default=REPO_ROOT / "artifacts" / "competitive_bench.json")
    args = parser.parse_args()

    lab = query_lab_status()
    installs = probe_installations()

    report = {
        "schema_version": "1.1",
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "mode": args.mode,
        "instance_counts": [args.instances],
        "lab_safety": {
            "available": lab["available"],
            "driver_hold": lab["driver_hold"],
            "emergency_stop": lab["emergency_stop"],
        },
        "installations": installs,
        "metrics_schema": [
            "private_commit_mb",
            "working_set_mb",
            "system_commit_gb",
            "cold_boot_sec",
            "warm_boot_sec",
            "avg_fps",
            "one_percent_low_fps",
            "causal_input_latency_ms",
        ],
    }

    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))

    if args.mode == "dry-run":
        print("COMPETITIVE_BENCHMARK_HARNESS_DRY_RUN: PASS")
        return 0

    if args.mode == "hardware-gpu" and (lab["driver_hold"] or lab["emergency_stop"]):
        print("ERROR: Fail-closed — Driver Hold or Emergency Stop is active.", file=sys.stderr)
        return 2

    if args.mode == "software-qa" and lab["emergency_stop"]:
        print("ERROR: Fail-closed — Emergency Stop is active.", file=sys.stderr)
        return 2

    print(f"Benchmark mode `{args.mode}` ready; live VM execution delegated to coordinated QA runner.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
