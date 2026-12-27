# REPlayer Automation & Security Architecture Audit

**Audited Repository:** `https://github.com/notgate/REPlayer`  
**Pinned Commit:** `3e3c3c01f51c22b6d1cdfd0d953ccd3db17b6307` (2026-07-13)  
**License:** MIT (`LICENSE`, 1,083 bytes)  
**Audit Scope:** Complete source-code inspection of `ReVM/Automation/*.cs`, `docs/agent-harness.md`, `docs/runtime-architecture.md`, `guest-src/revm-fastpipe-guest/`, and `android-tools/`.

---

## 1. Architectural Strengths Worth Adopting (Clean-Room Rust in `aetherdroid-agent`)

Inspecting `ReVM/Automation/` revealed one of the cleanest security-conscious Android agent harnesses in open source:

1. **Zero Host Shell Execution (`AdbAgentTransport.cs`, `docs/agent-harness.md`):**
   - Never concatenates command strings into `cmd.exe /c` or `sh -c`. Every operation passes a validated `argv` array directly to `ProcessStartInfo.ArgumentList` with AetherDroid/REPlayer owning the executable path and `-s <serial>` prefix.
2. **Two-Tier Access & Concurrency Scheduling (`AndroidAgentCoordinator.cs:19-105`):**
   - **`Observe` (Concurrent on same device):** Read-only diagnostics (`getprop`, `screencap -p`, `pm list`, `dumpsys` read-only, `logcat` read-only) run concurrently across multiple observers on the same instance.
   - **`DeviceControl` (Strictly serialized per device serial via `SemaphoreSlim(1, 1)`):** Activity launch, touch/key injection, APK install, settings mutations are strictly serialized per instance so two autonomous workers never race over the same Android foreground UI, while distinct instances still execute in parallel!
   - Bounded global concurrency semaphore (`maximumConcurrentAgents`, capped `1..=32`) prevents host exhaustion.
3. **Server-Side Command Policy Classification (`AdbAgentCommandPolicy.cs:10-128`):**
   - **Never trusts the LLM's requested access class.** `IsObserveOnly()` inspects every argument server-side:
     - Rejects leading `-` global ADB flags (caller cannot override `-s` target serial!).
     - Rejects all shell metacharacters (`; | & > < \` $ \r \n`) in Observe shell args.
     - Blocks mutating `logcat` flags (`-c`, `--clear`, `-f`, `-G`, `-n`, `-r`).
     - Blocks mutating `dumpsys` sub-verbs (`clear`, `delete`, `disable`, `enable`, `force-idle`, `reset`, `set`, `start`, `step`, `stop`, `unforce`, `write`).
     - Restricts `screencap` to streaming (`-p` only, no writing guest files).
     - Restricts `pm` to `dump | list | path`, `settings` to `get | list`, and `cmd package` to read-only query subcommands.
4. **Credential Isolation & Redaction (`AiAgentTaskRunner.cs:169-174, 293-301`):**
   - Checks `ContainsSecret(args, apiKey)` before every tool call and **blocks execution** if a prompt-injected LLM tries to exfiltrate credentials via ADB!
   - Applies `RedactSecret()` to every persisted prompt, tool stdout/stderr, final report, and JSONL evidence line.
5. **Immutable JSONL Evidence Ledger & Crash Recovery (`AiAgentTaskStore` + `AndroidAgentCoordinator`):**
   - Writes append-only `events.jsonl` per run (`run.queued`, `run.started`, `step.started`, `step.completed`, `tool.denied`, `run.completed`).
   - Atomic temp-file-then-rename (`File.Move(tmp, dest, overwrite: true)`) for task state snapshots, plus `RecoverInterrupted()` marking orphaned `Pending`/`Running` tasks `Incomplete` after host crash.
6. **Atomic File-Based Inbox / Outbox / Cancel (`AndroidAgentInbox.cs`):**
   - External planners atomically rename `<requestId>.json` into `inbox/`, processed via `processing/` → `outbox/<requestId>.result.json` + `archive/`, with `<requestId>.cancel` sentinel support.

---

## 2. Critical Weaknesses & Explicitly REJECTED Practices in REPlayer

| Finding | Evidence in Source | Verdict for AetherDroid |
|---|---|---|
| **Binary Patching Google's Signed `libgfxstream_backend.dll`** | `docs/runtime-architecture.md:17-37` — transforms DLL SHA-256 `f84d3a27...` → `4658c1e7...` to rewrite `GL_VENDOR`/`GL_RENDERER` strings. | **STRICTLY REJECT.** Violates AetherDroid's clean-room policy, invalidates Authenticode signatures, breaks on every upstream update, and sits adjacent to anti-cheat/attestation spoofing which AetherDroid explicitly forbids. Primary agent builds `gfxstream` cleanly from source. |
| **Tight Coupling to Pinned Google `emulator.exe` (`37.1.7`)** | `docs/runtime-architecture.md:5-13` — `GoogleEmulatorRuntimeService` depends on exact build `15769812`. | **REJECT.** AetherDroid Agent operates over backend-agnostic `AutomationProvider` & `InputProvider` traits (works identically on `aether-runtime`, `SdkCompatibility`, and `ReDroid`). |
| **Slow Raw ADB Subprocess Latency** | `AdbAgentTransport.cs` spawns `adb.exe` for every tap/key/screencap (~150–400 ms per action). | **IMPROVE.** `aetherdroid-agent` routes touch/key/frame ops over persistent gRPC / Win32 SHM (`< 5 ms` input, `< 1 ms` frame read) with `argv`-safe ADB fallback only for shell/pm/uiautomator ops. |
| **No MCP, REST, WebSocket, or Python/Rust SDK** | Only WPF GUI + local JSON inbox folder + direct provider HTTP calls. | **IMPROVE.** `aetherdroid-agent` provides stdio **MCP JSON-RPC 2.0**, loopback **Axum REST + WebSocket events**, **Rust SDK**, **Python SDK**, and **CLI**. |
| **No Visual Automation / Accessibility / OCR / Recovery Engine** | LLM must manually craft raw `dumpsys` / `uiautomator` shell invocations every turn. | **IMPROVE.** `aetherdroid-agent` includes native Rust `uiautomator` XML tree parser, template matching, screen stillness detector, pluggable local OCR/VLM traits, structured workflow runner (conditions, loops, schedules, ANR/crash recovery), and an instant global **Emergency Stop** switch! |
| **Single-Process In-App Provider Coupling** | Couples OpenRouter/OpenAI/Anthropic HTTP clients inside the emulator GUI. | **DECOUPLE.** Keep AI **disabled by default (0 overhead)** and expose clean local APIs (MCP / REST / WS / SDK) so any authorized local agent (Claude Code, Codex, Ollama, custom Python/Rust scripts) connects cleanly without bloating `AetherDroid.exe`. |

---

## 3. Side-by-Side Comparison: REPlayer vs AndroidBox MCP vs Aether Agent

| Capability | REPlayer (`3e3c3c0`) | AndroidBox MCP (`e01b828`) | **Aether Agent (`aetherdroid-agent`)** |
|---|---|---|---|
| **Disabled by default (zero idle overhead)** | Partial (UI panel) | Yes (`claude_access: false`) | **Yes** (`AgentConfig::default().enabled == false`) |
| **Observe vs DeviceControl per-device serialization** | **Yes** | No | **Yes** (concurrent `Observe` + per-instance async `Mutex` for `DeviceControl`) |
| **Server-side command policy & shell-injection block** | **Yes** | No (uses `shell_quote`) | **Yes** (strict `argv` validator + metacharacter rejection) |
| **Secret redaction & credential exfil guard** | **Yes** | No | **Yes** (blocks credential args & redacts all logs/events) |
| **Append-only JSONL audit ledger** | **Yes** | No | **Yes** (structured per-action audit log + ring buffer) |
| **Global Emergency Stop + `release_all()`** | Cancel file only | No | **Yes** (atomic kill-switch halts all workflows + lifts all active touches) |
| **MCP JSON-RPC 2.0 Server** | No | Yes (Python stdio) | **Yes** (pure Rust `aetherdroid-agent-mcp` binary, 18 tools) |
| **REST API + WebSocket real-time events** | No | No | **Yes** (loopback Axum router + WS event stream + bearer auth) |
| **Python & Rust SDK + CLI** | No | CLI script only | **Yes** (typed Rust client + zero-dep Python SDK + CLI) |
| **Accessibility XML + Vision + OCR/VLM hooks** | No | Basic `ET.fromstring` | **Yes** (Rust XML tree, SAD template match, stillness, pluggable OCR/VLM traits) |
| **Workflows (if/loop/schedule/crash-recovery)** | No | Basic macro file | **Yes** (conditions, bounded loops, crash/ANR watchdog, scheduled tasks) |
| **Backend independence** | Google 37.1.7 only | Google `emulator.exe` only | **Yes** (`aether-runtime`, `SdkCompatibility`, `ReDroid`, mock test backend) |
