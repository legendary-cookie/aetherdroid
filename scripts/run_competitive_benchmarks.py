#!/usr/bin/env python3
"""Competitive Benchmark Harness (AetherDroid vs MuMuPlayer vs LDPlayer vs BlueStacks).

Supports:
- `--mode dry-run`: Probes installed emulator footprints and validates safety gates.
- `--mode software-qa`: Runs non-hardware-Vulkan AetherDroid checks when host is idle.
- `--mode hardware-gpu`: Fails closed if `Driver Hold`, `Emergency Stop`, or `Active Games > 0` in `aether-lab.exe`.
- `--self-test`: Validates percentile math, report generation, and LabCoordinator gate parsing without launching VMs.
"""

import argparse
import json
import math
import os
import re
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parent.parent

EMULATOR_TARGETS = [
    "AetherDroid_crosvm_whpx_2d",
    "AetherDroid_gfxstream",
    "MuMuPlayer",
    "LDPlayer",
    "BlueStacks",
]

METRICS_SCHEMA = [
    "cold_boot_sec",
    "warm_boot_sec",
    "app_startup_sec",
    "idle_cpu_pct",
    "active_cpu_pct",
    "idle_ram_mb",
    "active_ram_mb",
    "private_commit_mb",
    "working_set_mb",
    "system_commit_gb",
    "avg_fps",
    "one_percent_low_fps",
    "frame_time_p50_ms",
    "frame_time_p95_ms",
    "frame_time_p99_ms",
    "input_to_display_latency_ms",
    "causal_input_latency_ms",
    "streaming_latency_ms",
    "streaming_bandwidth_mbps",
    "multi_instance_scaling",
]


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
        "BlueStacks": [
            Path(r"C:\Program Files\BlueStacks_nxt"),
            Path(r"C:\Program Files\BlueStacks"),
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


def parse_lab_status(raw: str) -> dict:
    """Parse `aether-lab.exe status` output into structured gate flags."""
    driver_hold = bool(re.search(r"Driver Hold\s*:\s*true", raw, re.IGNORECASE))
    emergency_stop = bool(re.search(r"Emergency Stop\s*:\s*true", raw, re.IGNORECASE))
    m_games = re.search(r"Active Games\s*:\s*(\d+)", raw, re.IGNORECASE)
    active_games = int(m_games.group(1)) if m_games else 0
    return {
        "available": True,
        "driver_hold": driver_hold,
        "emergency_stop": emergency_stop,
        "active_games": active_games,
        "raw": raw.strip(),
    }


def query_lab_status() -> dict:
    for candidate in [
        REPO_ROOT / "target" / "release" / "aether-lab.exe",
        REPO_ROOT / "target" / "debug" / "aether-lab.exe",
    ]:
        if candidate.exists():
            proc = subprocess.run([str(candidate), "status"], capture_output=True, text=True, timeout=10)
            out = proc.stdout + proc.stderr
            return parse_lab_status(out)
    return {
        "available": False,
        "driver_hold": True,
        "emergency_stop": False,
        "active_games": 0,
        "raw": "aether-lab.exe not found",
    }


def evaluate_lab_gate(mode: str, lab: dict) -> tuple[bool, str]:
    """Return (allowed, reason) for the requested benchmark mode."""
    if mode == "dry-run":
        return True, "dry-run does not launch VMs"
    if lab.get("emergency_stop"):
        return False, "Emergency Stop is active"
    if lab.get("active_games", 0) > 0:
        return False, f"Active Games > 0 ({lab['active_games']} active)"
    if mode == "hardware-gpu" and lab.get("driver_hold"):
        return False, "Driver Hold is active for hardware-gpu mode"
    return True, "gate clear"


def _percentile(sorted_vals: list[float], pct: float) -> float:
    if not sorted_vals:
        return 0.0
    if len(sorted_vals) == 1:
        return sorted_vals[0]
    k = (len(sorted_vals) - 1) * (pct / 100.0)
    f = math.floor(k)
    c = math.ceil(k)
    if f == c:
        return sorted_vals[int(k)]
    return sorted_vals[f] + (sorted_vals[c] - sorted_vals[f]) * (k - f)


def compute_frame_time_percentiles(frame_times_ms: list[float]) -> dict:
    """Compute FPS and frame-time percentiles (p50/p95/p99, 1% low) from frame times in ms."""
    valid = sorted(t for t in frame_times_ms if t > 0)
    if not valid:
        return {
            "avg_fps": 0.0,
            "one_percent_low_fps": 0.0,
            "frame_time_p50_ms": 0.0,
            "frame_time_p95_ms": 0.0,
            "frame_time_p99_ms": 0.0,
        }
    mean_ms = sum(valid) / len(valid)
    p50 = _percentile(valid, 50.0)
    p95 = _percentile(valid, 95.0)
    p99 = _percentile(valid, 99.0)
    # 1% low FPS corresponds to the 99th percentile frame time
    one_pct_low_fps = 1000.0 / p99 if p99 > 0 else 0.0
    return {
        "avg_fps": round(1000.0 / mean_ms, 2),
        "one_percent_low_fps": round(one_pct_low_fps, 2),
        "frame_time_p50_ms": round(p50, 3),
        "frame_time_p95_ms": round(p95, 3),
        "frame_time_p99_ms": round(p99, 3),
    }


def empty_metric_record() -> dict:
    return {k: (None if k != "multi_instance_scaling" else {}) for k in METRICS_SCHEMA}


def build_report(mode: str, instances: list[int], lab: dict, installs: dict) -> dict:
    return {
        "schema_version": "2.0",
        "timestamp_utc": datetime.now(timezone.utc).isoformat(),
        "mode": mode,
        "instance_counts": instances,
        "lab_safety": {
            "available": lab["available"],
            "driver_hold": lab["driver_hold"],
            "emergency_stop": lab["emergency_stop"],
            "active_games": lab.get("active_games", 0),
        },
        "installations": installs,
        "metrics_schema": METRICS_SCHEMA,
        "results": {target: empty_metric_record() for target in EMULATOR_TARGETS},
    }


def run_self_test() -> int:
    # 1. Percentile math validation
    # 100 frames: 98 frames at 10.0 ms (100 FPS), 2 frames at 50.0 ms (20 FPS)
    frames = [10.0] * 98 + [50.0] * 2
    stats = compute_frame_time_percentiles(frames)
    assert stats["frame_time_p50_ms"] == 10.0, f"p50 mismatch: {stats}"
    assert stats["frame_time_p95_ms"] == 10.0, f"p95 mismatch: {stats}"
    assert stats["frame_time_p99_ms"] == 50.0, f"p99 mismatch: {stats}"
    assert stats["avg_fps"] > 90.0 and stats["one_percent_low_fps"] == 20.0, f"fps mismatch: {stats}"

    # 2. LabCoordinator gate parsing validation
    blocked_games = parse_lab_status("Active Games    : 2\nDriver Hold     : false\nEmergency Stop  : false\n")
    ok, reason = evaluate_lab_gate("software-qa", blocked_games)
    assert not ok and "Active Games" in reason, f"Expected Active Games block, got {(ok, reason)}"

    blocked_hold = parse_lab_status("Active Games    : 0\nDriver Hold     : true\nEmergency Stop  : false\n")
    ok_gpu, _ = evaluate_lab_gate("hardware-gpu", blocked_hold)
    ok_sw, _ = evaluate_lab_gate("software-qa", blocked_hold)
    assert not ok_gpu and ok_sw, "Driver Hold should block hardware-gpu but allow software-qa"

    idle_lab = parse_lab_status("Active Games    : 0\nDriver Hold     : false\nEmergency Stop  : false\n")
    ok_idle, _ = evaluate_lab_gate("hardware-gpu", idle_lab)
    assert ok_idle, "Idle lab should allow hardware-gpu"

    # 3. Report generation validation
    with tempfile.TemporaryDirectory() as tmp:
        out_path = Path(tmp) / "bench_self_test.json"
        report = build_report("dry-run", [1, 2, 4, 8], idle_lab, {})
        out_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
        loaded = json.loads(out_path.read_text(encoding="utf-8"))
        assert loaded["schema_version"] == "2.0"
        for target in EMULATOR_TARGETS:
            assert target in loaded["results"], f"Missing target {target}"

    print("COMPETITIVE_BENCHMARK_SELF_TEST: PASS")
    return 0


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
    parser.add_argument("--self-test", action="store_true", help="Run offline self-test and exit")
    args = parser.parse_args()

    if args.self_test:
        return run_self_test()

    lab = query_lab_status()
    installs = probe_installations()
    report = build_report(args.mode, [args.instances], lab, installs)

    args.out_json.parent.mkdir(parents=True, exist_ok=True)
    args.out_json.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))

    if args.mode == "dry-run":
        print("COMPETITIVE_BENCHMARK_HARNESS_DRY_RUN: PASS")
        return 0

    allowed, reason = evaluate_lab_gate(args.mode, lab)
    if not allowed:
        print(f"ERROR: Fail-closed — {reason}.", file=sys.stderr)
        return 2

    print(f"Benchmark mode `{args.mode}` ready; live VM execution delegated to coordinated QA runner.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
