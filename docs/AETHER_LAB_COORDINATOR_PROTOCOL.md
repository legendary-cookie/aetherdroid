# Aether Lab Coordinator Protocol — Multi-Agent Host Safety Contract (Agents 1–4)

**Status:** Mandatory across all AetherDroid workspaces, Git worktrees, daemons, GUI launches, and automated QA scripts on the shared Windows workstation.  
**Canonical Implementation:** `crates/aetherdroid-lab` (`aether-lab.exe`) in `legendary-cookie/aetherdroid`  
**Canonical Shared State Directory:** `%LOCALAPPDATA%\aetherdroid\lab-coordinator\`  
**Related Incident Report:** [HOST_FREEZE_INCIDENT_2026_12_28.md](HOST_FREEZE_INCIDENT_2026_12_28.md)

---

## 1. Why This Protocol Exists

A separate Git worktree provides source isolation, **not hardware isolation**. On 2026-12-28, uncoordinated concurrent host-Vulkan VMs and snapshot operations launched from stale pre-mitigation daemon binaries across multiple agent workspaces overlapped on the single physical AMD Radeon RX 9070 XT GPU (`14:28:40–14:30:16 +08:00`).

Every agent (Agents 1, 2, 3, and 4), daemon (`aetherdroidd.exe`), desktop app (`AetherDroid.exe`), and QA script **must** coordinate through the single machine-wide `Aether Lab Coordinator` before starting any VM, running snapshots, or claiming shared hardware. All checks **fail closed** (exit code `90`/`91`/`92` or Rust `LabError`).

---

## 2. Shared Machine-Wide Files & Lock Discipline

| Path | Purpose | Locking / Atomicity |
|---|---|---|
| `%LOCALAPPDATA%\aetherdroid\lab-coordinator\coordinator.lock` | Cross-process OS mutex | Win32 `LockFileEx` (`LOCKFILE_EXCLUSIVE_LOCK`), 10 s timeout, fail-closed |
| `%LOCALAPPDATA%\aetherdroid\lab-coordinator\state.json` | Active VM leases, HW reservations, emergency stop, driver hold, HW approval window, CPU/RAM budgets | Atomic temp-write + `ReplaceFileW`; corrupted JSON fails closed (never wiped) |
| `%LOCALAPPDATA%\aetherdroid\lab-coordinator\sessions.jsonl` | Persistent append-only audit log of every grant, denial, release, DLL audit, and emergency stop | Appended under `coordinator.lock` |
| `%LOCALAPPDATA%\aetherdroid\lab-coordinator\approved_runtimes.json` | Synced canonical runtime SHA-256 manifest + quarantined stale binary denylist | Always unioned with compile-time floor so quarantined hashes cannot be stripped |
| `%LOCALAPPDATA%\aetherdroid\EMERGENCY_STOP`<br>`%PROGRAMDATA%\aetherdroid\EMERGENCY_STOP`<br>`%LOCALAPPDATA%\aetherdroid\lab-coordinator\EMERGENCY_STOP` | Instant machine-wide kill-switch sentinels (compatible with Agent 4's `qa_safety_guard.py`) | Any sentinel file present **or** `state.json` flag blocks all VM & snapshot launches |

---

## 3. Centralized Runtime Graphics Compatibility Policy

| Mode (`AETHER_GRAPHICS_POLICY`) | Intended Audience | Effective `-gpu` & Env | Hardware Vulkan? | Concurrent Limit | Required Gates |
|---|---|---|---|---|---|
| **`safe_software_qa`** *(Default for all QA & headless daemon)* | Automated QA, CI, compat tests | `-gpu lavapipe` (fallback `swiftshader`) + `ANDROID_EMU_VK_ICD=lavapipe` + `VK_DRIVER_FILES=<abs lvp_icd.json>` + `VK_ICD_FILENAMES=<abs lvp_icd.json>` + `VK_LOADER_LAYERS_DISABLE=~implicit~` + `-GuestAngle,-VulkanSnapshots,ForceLavapipe` | **NO** (post-spawn Win32 `TH32CS_SNAPMODULE` DLL audit verifies zero `amdvlk64.dll` / HW ICDs) | 1 (max 2) | No `EMERGENCY_STOP`, approved runtime SHA-256, non-quarantined daemon, zero active user games, no untracked VMs, CPU/RAM headroom |
| **`single_instance_hardware_test`** | Controlled single-VM RX 9070 XT validation | `-gpu host` + `-GuestAngle,VulkanBatchedDescriptorSetUpdate` + `VK_LOADER_LAYERS_DISABLE=~implicit~` + scrubbed `VK_DRIVER_FILES` | **YES** | Strictly **1** machine-wide | All above + `vulkan-1.dll >= 1.3.234` + zero `driver_health_hold` + active `hw_approval_window` + `AETHER_HW_VULKAN_APPROVED=1` |
| **`approved_multi_instance_hardware_test`** | User-approved multi-VM scaling benchmarks | Same as above | **YES** | `<= hw_approval_window.max_vms` | All above + explicit `approved_multi_instance_hardware_test` window |
| **`normal_consumer_gaming`** | Interactive end-user via `AetherDroid.exe` | `-gpu host` + `-GuestAngle,VulkanBatchedDescriptorSetUpdate` + `VK_LOADER_LAYERS_DISABLE=~implicit~` | **YES** (never sacrificed permanently) | Host-budgeted (cannot overlap HW QA leases) | No `EMERGENCY_STOP`, approved runtime SHA-256, `vulkan-1.dll >= 1.3.234`, no conflicting QA GPU lease |

> **Critical Fix:** `-gpu angle_indirect` is **banned** (`aether-runtime 37.2.10` `main-emugl.cpp` rejects it as invalid and silently falls back to `auto` → hardware Vulkan). `GraphicsBackend::Angle` now resolves strictly through `resolve_graphics_launch_plan`.

---

## 4. Adoption Guide for Agents 2, 3, and 4

### 4.1 Locate the Canonical CLI
Use `C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\aether-lab.exe` (or build `cargo build --release -p aetherdroid-lab` once merged into your branch).

### 4.2 PowerShell Integration (Recommended for QA Scripts)
```powershell
Import-Module "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\scripts\AetherLabCoordinator.psm1" -Force

# 1. Fail-closed preflight (defaults to safe_software_qa; blocks stale binaries & active user games!)
$null = Assert-AetherLabQaPreflight -AgentId "agent-2" -PolicyMode "safe_software_qa" -MaxVms 1

# 2. Optional shared hardware reservation (e.g. physical Samsung S22 Ultra or laptop)
$null = Enter-AetherLabHwReservation -Resource "s22-ultra" -AgentId "agent-2" -Reason "S22U H264 E2E" -TtlMins 20
try {
    # ... run daemon-controlled safe_software_qa test ...
    # 3. Verify spawned VM loaded ZERO hardware GPU Vulkan ICDs
    Assert-AetherVmNoHwVulkan -VmPid $vmPid
} finally {
    Exit-AetherLabHwReservation -Resource "s22-ultra" -AgentId "agent-2"
}
```

### 4.3 Python Integration (Agent 4 `qa_safety_guard.py`)
```python
import json, os, subprocess
AETHER_LAB = r"C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\aether-lab.exe"

# Direct VM launch lease (pass os.getpid() so lease lives while script lives and auto-reaps if script crashes)
proc = subprocess.run(
    [AETHER_LAB, "acquire-vm", "--agent", "agent-4", "--workspace", os.getcwd(),
     "--instance", instance_id, "--mode", "safe_software_qa",
     "--runtime-root", runtime_root, "--daemon-exe", daemon_exe,
     "--owner-pid", str(os.getpid()), "--json"],
    capture_output=True, text=True
)
if proc.returncode != 0:
    raise RuntimeError(f"Aether Lab Coordinator FAIL-CLOSED: {proc.stderr}")
lease_id = json.loads(proc.stdout)["lease"]["lease_id"]
try:
    # Attach spawned VM PID + verify zero hardware GPU Vulkan DLLs loaded
    subprocess.run([AETHER_LAB, "attach-vm-pid", "--lease-id", lease_id, "--pid", str(vm_pid), "--verify-software-dlls"], check=True)
finally:
    subprocess.run([AETHER_LAB, "cleanup-owned", "--lease-id", lease_id], check=False)
```

### 4.4 Operator & Incident Response Commands
```powershell
# Inspect machine-wide status, active games, leases, and host headroom
aether-lab status --json

# Scan all sibling workspaces for stale or quarantined binaries (read-only)
aether-lab scan-workspaces --root "C:\Users\Zhen Li\.gemini\antigravity\scratch" --json

# Scan Windows Event Logs (last 24h) for Kernel-Power 41 / EventLog 6008 / Display 4101 / AMD timeouts and arm hold
aether-lab check-driver-events --hours 24 --arm-hold --json

# Immediately halt ALL VM and snapshot activity across all workspaces
aether-lab emergency-stop --reason "Desktop stutter observed" --by "user"

# Sync canonical crates/aetherdroid-lab/runtime-manifest.json into machine-wide coordinator storage
aether-lab sync-manifest --source "crates/aetherdroid-lab/runtime-manifest.json"

# Clear emergency stop after investigation
aether-lab clear-emergency-stop --by "user"

# Grant an explicit user-approved 30-minute single-instance hardware-Vulkan validation window
aether-lab ack-driver-hold --by "user" --ttl-hours 4
aether-lab grant-hw-window --mode single_instance_hardware_test --max-vms 1 --ttl-mins 30 --approved-by "user" --reason "Controlled RX 9070 XT validation"
```

---

## 5. Owned-Process Cleanup Guarantee

`aether-lab cleanup-owned --lease-id <uuid>` checks **both** `vm_pid` and the recorded process creation timestamp (`vm_start_time_unix`, within ±2 s) and explicitly rejects `PID 0`, its own PID, and any detected gaming process. It will **never** terminate unrelated applications, user games, browser sessions, or other agents' processes.
