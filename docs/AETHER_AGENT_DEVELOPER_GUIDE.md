# Aether Agent Developer Guide (Opt-In Local AI Automation)

> **Security Default:** Aether Agent is **disabled by default**. Ordinary gamers incur zero extra background threads, sockets, or runtime overhead unless explicitly enabled via `--enable-agent` or the **Tools -> Macros & Agent** toggle in `AetherDroid.exe`.

## 1. Architecture & Isolation Model

Aether Agent exposes structured, scoped, loopback-only interfaces backed directly by AetherDroid's independent `aether-runtime` (Win32 SHM v2 frames + persistent gRPC `EmulatorController` input + ADB guest inspection):

- **REST API:** `http://127.0.0.1:<port>/agent/v1/*` (default port `47290`, strictly loopback-bound)
- **WebSocket Events:** `ws://127.0.0.1:<port>/agent/v1/events` (immediately closes on agent disable or token rotation)
- **MCP Server (stdio):** `aetherdroid_agent_mcp` (standard Model Context Protocol tool bridge)
- **Python SDK:** `sdk/python/aetherdroid_agent` (`AetherAgentClient`, zero third-party deps, loopback-only SSRF & redirect protection)
- **CLI:** `aetherdroid-cli agent ...`

### Security Guarantees
1. **Owner-Only Token Storage:** `agent.token` is created via empty temp file -> pre-write fail-closed NTFS ACL (`icacls /inheritance:r /grant:r <user>:(R,W)` on Windows; `0o600` on Unix) -> write & sync -> atomic rename.
2. **Immediate Revocation & Rotation:** Disabling the agent revokes all active grants immediately and broadcasts `agent.disabled` to terminate idle WebSockets; re-enabling rotates the token and broadcasts `agent.token_rotated`.
3. **In-Worker Re-Authorization:** `AgentCoordinator::run_guarded` re-verifies `enabled`, active constant-time token hash, and `emergency_stop` **inside** the `spawn_blocking` worker right before invoking the backend.
4. **Scoped Permissions & Instance Isolation:** Every grant explicitly enumerates `AgentScope` (`Observe`, `Input`, `AppManage`, `AutomationRun`, `Admin`) and `allowed_instances`.
5. **TOCTOU-Hardened APK Staging:** `install_apk` requires `--approved-apk-root`, opens the file once, verifies the kernel handle's canonical path (`GetFinalPathNameByHandleW` on Windows, `/proc/self/fd` on Linux, `(dev, ino)` on Unix) remains inside the approved root with `.apk` extension and `PK\x03\x04` header, copies to an immutable private temp file, and installs from the staged copy.
6. **Emergency Stop Kill Switch:** `POST /agent/v1/emergency-stop` cancels active workflows, acquires per-instance device locks, cancels running visual macros, clears gamepad slots, and releases all held touches/keys.

---

## 2. Quickstart

### Enable Opt-In Agent on Isolated Daemon
```powershell
aetherdroidd.exe --data-dir ".\data" --bind 127.0.0.1 --port 47290 `
  --enable-agent --approved-apk-root "C:\ApprovedApks"
```

### Python SDK Example
```python
from aetherdroid_agent import AetherAgentClient

token = open(r"data\agent.token").read().strip()
client = AetherAgentClient("http://127.0.0.1:47290", token)

# 1. Discover running instances
instances = client.list_instances()
iid = instances[0]["instance_id"]

# 2. Observe screen (Win32 SHM v2) & accessibility tree
frame = client.capture_screen(iid)
print(f"Captured {frame['width']}x{frame['height']} via {frame['transport']}")
nodes = client.read_accessibility_tree(iid)
print(f"Found {len(nodes)} accessibility nodes")

# 3. Install approved APK, launch, and check health
client.install_apk(iid, r"C:\ApprovedApks\demo.apk")
client.launch_app(iid, "dev.aetherdroid.home")
print(client.check_app_health(iid, "dev.aetherdroid.home"))

# 4. Authorized input & emergency stop
client.tap(iid, 640, 360)
client.emergency_stop()
```

---

## 3. REST & MCP Capability Reference

| Endpoint / MCP Tool | Required Scope | Description |
|---|---|---|
| `GET /agent/v1/status` | Public (loopback) | Returns `{ enabled, emergency_stop_active, version }` |
| `GET /agent/v1/instances` (`list_instances`) | `Observe` | Lists running instances allowed for this token |
| `GET /agent/v1/instances/{id}/screen` (`capture_screen`) | `Observe` | Zero-copy SHM v2 RGBA frame capture with metadata |
| `GET /agent/v1/instances/{id}/accessibility` (`read_accessibility_tree`) | `Observe` | Structured `uiautomator dump` UI hierarchy |
| `GET /agent/v1/instances/{id}/apps` (`list_apps`) | `Observe` | Installed packages inside the guest |
| `POST /agent/v1/instances/{id}/apps/install` (`install_apk`) | `AppManage` | TOCTOU-hardened APK install confined to `--approved-apk-root` |
| `POST /agent/v1/instances/{id}/apps/launch` (`launch_app`) | `AppManage` | Launches package via guest `monkey`/`am` |
| `GET /agent/v1/instances/{id}/apps/{pkg}/health` (`check_app_health`) | `Observe` | Foreground/background/crashed status + PID |
| `POST /agent/v1/instances/{id}/recover` (`recover_app`) | `AppManage` | Relaunches crashed/stopped target package |
| `POST /agent/v1/instances/{id}/input` (`send_input`) | `Input` | Authorized tap, swipe, multi-touch, key, or safe text |
| `POST /agent/v1/workflows/run` (`run_workflow`) | `AutomationRun` | Executes bounded step workflow with step limits & stop hooks |
| `POST /agent/v1/emergency-stop` (`emergency_stop`) | Scoped / `Admin` | Immediately halts workflows and releases all inputs |
| `GET /agent/v1/audit` | `Observe` | Scoped JSONL audit log of every allowed/denied action |
| `WS /agent/v1/events` | `Observe` | Real-time action, stop, disable, and rotation events |
