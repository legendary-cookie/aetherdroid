# ReDroid Experimental Container Backend — Feasibility & Architecture Study

**Audited Repositories:** `remote-android/redroid-doc` (`eba9a48`), `waydroid/waydroid` (`c75abd0`)  
**Audit Date:** 2026-12-28  
**Host Probe:** Verified read-only against local Windows 11 + WSL2 (`Debian`) environment (without modifying host, TrueNAS, or Proxmox).

---

## 1. Strategic Role in AetherDroid

**ReDroid is strictly an OPTIONAL experimental server/container backend — never mandatory for Windows desktop gamers.**

| Workload | `aether-runtime` (WHPX VM) | **ReDroid (Linux Container Backend)** | Winner |
|---|---|---|---|
| **Interactive Windows 11 Gaming (60–120 FPS, Vulkan, Keymap)** | Native WHPX + `gfxstream` + `<1 ms` Win32 SHM display | Requires Linux kernel + `binderfs` + DRI GPU + remote video stream (`scrcpy`/WebRTC) | **`aether-runtime`** |
| **High-Density Headless AFK / Automated App Testing / CI** | ~1.5–2.5 GB host RSS per VM (full guest kernel + QEMU overhead) | **~350–700 MB RSS per container** (shared host Linux kernel + `overlayfs` shared `/data-base`!) | **ReDroid (2.5–4× higher density)** |
| **Local AI Agents (`aetherdroid-agent`) & Parallel QA Farms** | 3–6 simultaneous VMs on 32 GB RAM | **10–20+ headless containers on a 32 GB Linux VM / server** | **ReDroid** |
| **Security Isolation** | Hardware VT-x/AMD-V hypervisor boundary (strongest) | Linux container (`--privileged` required by default — weaker host boundary!) | **`aether-runtime`** |

---

## 2. Deployment Targets & Requirements Audit

| Target Environment | Kernel `binderfs` / `memfd` | GPU Acceleration (`/dev/dri`) | Isolation & Safety Rules | Feasibility Verdict |
|---|---|---|---|---|
| **Dedicated Linux Host / Dedicated Linux VM (Ubuntu/Debian/Arch)** | Stock `linux-modules-extra` provides `binder_linux` (`binderfs`) + `memfd` (`androidboot.use_memfd=1` replaces deprecated `ashmem`!) | Native Mesa DRI (`/dev/dri/renderD128`) on AMD/Intel (`androidboot.redroid_gpu_mode=host`); VA-API HW video encode | Put ReDroid inside a dedicated VM so `--privileged` cannot reach production host OS. Bind ADB strictly to `127.0.0.1:<port>:5555`. | **BEST TARGET (Production-viable for server/CI farms)** |
| **Windows 11 WSL2** | **Stock Microsoft WSL2 kernel does NOT enable `CONFIG_ANDROID_BINDERFS` or `CONFIG_ANDROID_BINDER_IPC`!** (`redroid-doc/deploy/wsl.md` confirms a custom-compiled `WSL2-Linux-Kernel` `bzImage` referenced via `.wslconfig` is mandatory!) | `/dev/dxg` (DirectX paravirtualization) does not expose raw DRM `/dev/dri/renderD128` to ReDroid's Mesa HAL without Mesa `d3d12` Gallium; defaults to software (`guest`) rendering. | Never modify user's active `.wslconfig` automatically while primary agent runs WSL builds. | **EXPERIMENTAL ONLY** (requires opt-in custom WSL2 kernel) |
| **Authorized Isolated Proxmox Environment** | **Do NOT install on Proxmox host!** Run inside an isolated **KVM/QEMU Debian/Ubuntu VM** (not unprivileged LXC unless binderfs is explicitly provisioned on a test node). | Optional PCIe GPU passthrough or vGPU into the dedicated Linux VM; software (`guest`) works out-of-the-box for headless AFK/agent CI. | Requires explicit admin authorization; zero modifications to Proxmox host or production TrueNAS SCALE datasets/services. | **VIABLE inside dedicated guest VM** (subject to authorization) |

---

## 3. Kernel, Storage, Graphics & Security Analysis

1. **Binder & Ashmem:**
   - Modern Linux >= 5.15 kernels deprecated `ashmem_linux`; ReDroid supports `androidboot.use_memfd=1` (`redroid-doc/README.md:94`), eliminating the `ashmem` module requirement!
   - `CONFIG_ANDROID_BINDERFS=y` is mandatory (dynamic per-container binder instances allocated under `/dev/binderfs`, far cleaner than Waydroid's single-session `anbox-*` shared binder nodes!).
   - `CONFIG_DMABUF_HEAPS=y` + `CONFIG_DMABUF_HEAPS_SYSTEM=y` required for Codec2 buffers.
2. **Storage Efficiency (`overlayfs`):**
   - Passing `androidboot.use_redroid_overlayfs=1` lets N containers mount one shared read-only `/data-base` volume and write only small per-container deltas into `/data-diff` — mirroring AetherDroid's QCOW2 CoW architecture for containers!
3. **Network & Security Hardening (CRITICAL):**
   - `redroid-doc/README.md:54-56` warns explicitly: *"Should NOT expose adb port on public network; otherwise, redroid container (even host OS) may get compromised."*
   - **Mandatory guardrails enforced by `aetherdroid-redroid`:**
     - Always bind `-p 127.0.0.1:<port>:5555` (reject `0.0.0.0` unless explicitly overridden with security acknowledgement).
     - Enforce `--memory`, `--cpus`, `--pids-limit`, and isolated Docker bridge/internal network (never `--network host`).
     - Tag every created container with `--label managed-by=aetherdroid-redroid` so cleanup operations **only** ever stop/remove AetherDroid-owned containers.
     - Explicitly document `--privileged` blast radius and recommend running ReDroid inside a dedicated Linux VM rather than directly on a workstation or NAS host.
4. **Supported Android Versions (`redroid/redroid` official tags):**
   - `8.1.0`, `9.0.0`, `10.0.0`, `11.0.0`, `12.0.0` (`+ 64only`), `13.0.0` (`+ 64only`), `14.0.0` (`+ 64only`), `15.0.0` (`+ 64only`), `16.0.0` (`+ 64only`) — full multi-version parity across both `amd64` and `arm64` hosts!

---

## 4. Integration Prototype (`parallel-crates/aetherdroid-redroid`)

We implemented an isolated, tested Rust crate `aetherdroid-redroid` exposing ReDroid through the **exact same `RuntimeBackend` trait (`aetherdroid-contracts`)** used by AetherDroid's VM backends:
- `ReDroidBackend::probe_host()` — read-only inspection of `docker`/`podman`, kernel features, `/dev/binderfs`, `/dev/dri`, and container readiness (never installs system dependencies!).
- `ReDroidBackend::build_run_spec(cfg, manifest)` — generates deterministic, hardened `docker`/`podman` argument vectors with loopback ADB, memory/CPU/PID caps, `use_memfd=1`, `use_redroid_overlayfs=1`, GPU mode, and resolution/FPS boot props.
- `ReDroidBackend::estimate_density()` — compares sustainable container density vs WHPX VMs for AFK, automated testing, and AI agent farms.
- **Host Coordination Note:** On the local workstation during this parallel run, `docker-desktop` WSL2 was stopped and `Debian` WSL2 held 10.1 GB RAM (primary agent's active build), leaving ~3.3 GB free RAM. To preserve hardware headroom and obey isolation rules, `aetherdroid-redroid` was validated via read-only kernel capability probes, unit tests, and CLI command-generation/contract tests without launching Docker Desktop locally.
