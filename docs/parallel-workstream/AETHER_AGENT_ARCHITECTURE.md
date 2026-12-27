# Aether Agent Architecture — Optional AI Automation & Visual Workflow Subsystem

**Workstream Branch:** `feature/parallel-research-integration`  
**Crate:** `parallel-crates/aetherdroid-agent` + `sdk/python/aetherdroid_agent/`  
**Default Policy:** **DISABLED BY DEFAULT (`AgentConfig::default().enabled == false`).** Zero background threads, zero sockets, zero memory/CPU overhead for users who do not enable AI automation.

---

## 1. Design Principles & Non-Negotiable Safety Boundaries

Synthesized from our source-code audits of `notgate/REPlayer` (`3e3c3c0`), `Wolklaw/AndroidBox` (`e01b828`), and `droidrun/mobilerun`:

1. **Zero Idle Overhead:** When `enabled == false`, `aetherdroidd` never spawns the Agent coordinator, event bus, MCP stdio loop, or HTTP/WS sub-router.
2. **Explicit Capability Scopes (Least Privilege):** Every client/token receives an explicit subset of scopes:
   - `Observe`: list instances, list apps, capture screen, read accessibility XML tree, read performance metrics, check app health/crash status.
   - `Input`: tap, tap-by-text, multi-touch batch, swipe, key, type text, mouse move/click/scroll.
   - `AppManage`: install APK, launch app, stop/restart app.
   - `AutomationRun`: execute structured visual workflows, loops, schedules, crash-recovery handlers.
   - `Admin`: register/revoke agent tokens, adjust rate limits, reset emergency stop.
3. **Observe vs DeviceControl Concurrency (Adopted from REPlayer):**
   - Multiple `Observe` operations run **concurrently** on the same Android instance.
   - All mutating `DeviceControl` operations (`Input`, `AppManage`, mutating `AutomationRun` steps) acquire a **per-instance async mutex**, preventing two agents from fighting over the same foreground UI while allowing independent instances to run in parallel.
   - Global semaphore caps total concurrent operations across all instances (`max_concurrent_ops`, default `8`).
4. **Zero Shell Injection & Server-Side Classification:**
   - Every ADB/guest command is structured `argv` — never `sh -c` or `cmd /c`.
   - `CommandPolicy::classify_adb_args()` rejects global `-` overrides, shell metacharacters (`; | & > < \` $ \r \n`), and mutating `dumpsys`/`logcat`/`pm`/`settings` flags under `Observe`.
5. **Hard Safety Guardrails:**
   - **Per-run step budget** (`max_steps`, default `100`, hard cap `1000`) and **wall-clock timeout** (`max_duration_secs`).
   - **Sliding-window rate limiter** (`max_actions_per_minute`, default `120`).
   - **Credential / secret redaction** on every input arg check, response payload, WebSocket event, and JSONL audit log entry (blocks exfiltration of bearer/API secrets!).
   - **Append-only JSONL Action Audit Ledger** (`<data_dir>/agent-audit.jsonl`) recording timestamp, agent ID, scope, instance ID, action, outcome, and latency.
   - **Global Atomic Emergency Stop (`EmergencyStop`):** Instant `AtomicBool` + Tokio watch channel that immediately aborts every in-flight workflow/action and invokes `InputProvider::release_all()` so no touch pointers or keys stay stuck down!
6. **Strict Ethical / Fair-Play Boundaries:**
   - Explicitly prohibited and absent: anti-cheat bypass, unauthorized competitive automation, credential interception, hardware attestation spoofing, and security circumvention.

---

## 2. Layered Subsystem Architecture

```
┌────────────────────────────────────────────────────────────────────────────┐
│                         Authorized Local AI Clients                        │
│  ┌──────────────────┐  ┌──────────────────┐  ┌──────────────────────────┐ │
│  │ MCP Clients      │  │ Python SDK / CLI │  │ Rust SDK / Local Scripts │ │
│  │ (Claude/Codex/   │  │ (aetherdroid_    │  │ (REST + WS Event Stream) │ │
│  │  IDE Agents)     │  │  agent package)  │  │                          │ │
│  └────────┬─────────┘  └────────┬─────────┘  └────────────┬─────────────┘ │
└───────────┼─────────────────────┼─────────────────────────┼───────────────┘
            │ JSON-RPC 2.0 stdio  │ HTTP 127.0.0.1 + Bearer │ WS /agent/v1/events
┌───────────▼─────────────────────▼─────────────────────────▼───────────────┐
│                    aetherdroid-agent (Opt-In Subsystem)                   │
│  ┌────────────────────┐ ┌──────────────────────┐ ┌─────────────────────┐ │
│  │ Permission & Rate  │ │ Per-Instance Concurr.│ │ Global Emergency    │ │
│  │ Gate + Secret Guard│ │ Coordinator (Obs/Ctl)│ │ Stop + JSONL Audit  │ │
│  └─────────┬──────────┘ └──────────┬───────────┘ └──────────┬──────────┘ │
│  ┌─────────▼───────────────────────▼────────────────────────▼──────────┐ │
│  │            Visual Automation & Screen Understanding Engine          │ │
│  │  • Pure-Rust UI Accessibility XML Tree Parser (`uiautomator`)       │ │
│  │  • Coarse-to-Fine SAD Template Matcher + Stillness Detector         │ │
│  │  • Pluggable `OcrProvider` & Local `VlmProvider` Traits (Opt-In)    │ │
│  │  • Workflow Runner: If/Loop/Wait/Schedule + Crash/ANR Recovery      │ │
│  └─────────────────────────────────┬───────────────────────────────────┘ │
└────────────────────────────────────┼──────────────────────────────────────┘
                                     │ Backend-Agnostic Traits (`aetherdroid-contracts`)
┌────────────────────────────────────▼──────────────────────────────────────┐
│  `RuntimeBackend` · `InputProvider` · `DisplayProvider` · `GuestProvider` │
│  (Aether Runtime SHM/gRPC · SdkCompatibility · ReDroid · Mock Test Double)│
└───────────────────────────────────────────────────────────────────────────┘
```

---

## 3. Transport & SDK Surface (Implemented & Tested)

### A. MCP JSON-RPC 2.0 Stdio Server (`aetherdroid-agent-mcp`)
Exposes **18 structured tools** over standard MCP `initialize` / `tools/list` / `tools/call`:
`list_instances`, `list_apps`, `install_apk`, `launch_app`, `stop_app`, `capture_screen`, `read_accessibility_tree`, `tap`, `tap_text`, `multi_touch`, `swipe`, `send_key`, `type_text`, `mouse_action`, `check_app_health`, `run_workflow`, `get_performance`, `emergency_stop`.

### B. Loopback REST + WebSocket API (`aetherdroid-agent-server`)
All endpoints require `Authorization: Bearer <token>` and bind strictly to `127.0.0.1`:
- `GET  /agent/v1/status` — enabled state, emergency-stop state, active runs, metrics.
- `GET  /agent/v1/instances` — discover running/stopped instances and capabilities.
- `GET  /agent/v1/instances/:id/apps` — discover installed packages.
- `POST /agent/v1/instances/:id/apps/install` — install APK (scope: `AppManage`).
- `POST /agent/v1/instances/:id/apps/launch` — launch package (scope: `AppManage`).
- `GET  /agent/v1/instances/:id/screen` — PNG/RGBA screen capture (scope: `Observe`).
- `GET  /agent/v1/instances/:id/accessibility` — parsed UI node tree (scope: `Observe`).
- `POST /agent/v1/instances/:id/input` — tap / multi-touch / swipe / key / text / mouse (scope: `Input`).
- `GET  /agent/v1/instances/:id/health` — foreground app, crash/ANR state, FPS/CPU/RAM (scope: `Observe`).
- `POST /agent/v1/instances/:id/recover` — restart crashed/ANR app with backoff (scope: `AppManage`).
- `POST /agent/v1/workflows/run` — run structured visual workflow (scope: `AutomationRun`).
- `POST /agent/v1/emergency-stop` — halt all runs + `release_all()` immediately.
- `POST /agent/v1/emergency-stop/reset` — explicit owner reset (scope: `Admin`).
- `GET  /agent/v1/audit` — recent structured audit log entries.
- `WS   /agent/v1/events` — real-time JSON event stream (`action.executed`, `workflow.step`, `app.crashed`, `app.recovered`, `emergency_stop.triggered`).

### C. Local VLM, OCR & Image-Matching Extensibility
- **Image Matching & Stillness (Built-In, 0 External Deps):** Uses pure-Rust `find_template()` + region RGB grid hash + stillness detector (sub-10 ms on 720p).
- **Accessibility-First Workflows (Built-In, 0 VLM Cost):** `parse_uiautomator_xml()` resolves clickable elements by `text`, `content-desc`, or `resource-id` with center bounds — deterministic, fast, and zero GPU burn!
- **Optional Local OCR (`trait OcrProvider`):** Clean plug-in seam for local `Windows.Media.Ocr` (WinRT built-in!), `tesseract`, or `PaddleOCR` — zero bundled models.
- **Optional Local VLM (`trait VlmProvider`):** Clean plug-in seam for local OpenAI-compatible endpoints (`Ollama`, `llama.cpp`, `vLLM`, e.g., `Qwen2.5-VL` / `MiniCPM-V` on `127.0.0.1:11434`), keeping cloud/local inference strictly out-of-process and user-configured.

### D. SDKs & CLI
- **Rust SDK:** `aetherdroid_agent::sdk::AetherAgentClient` (async typed wrapper over REST/WS).
- **Python SDK:** `sdk/python/aetherdroid_agent/` (zero third-party runtime dependencies using stdlib `urllib`/`json`/`dataclasses`, full unit tests in `tests/test_client.py`).
- **CLI:** `aetherdroid-agent-cli` supporting `status`, `instances`, `tree`, `tap`, `workflow`, `emergency-stop`, and `mcp`.
