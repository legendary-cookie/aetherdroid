# AetherDroid Troubleshooting Guide

Start every diagnosis by checking the two built-in health tools:

```powershell
.\AetherDroid-Setup.exe preflight
.\aether-lab.exe status --json
```

---

## 1. WHPX / Hyper-V Virtualization Errors

### Symptoms
- `preflight` reports `"whpx_dll_present": false`.
- VM fails to start with WHPX unavailable or `WHvGetCapability` errors.

### Resolution
1. Verify hardware virtualization is enabled in UEFI/BIOS (**Intel VT-x** / **AMD SVM**).
2. Enable Windows Hypervisor Platform from an elevated PowerShell prompt and reboot:
   ```powershell
   Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
   ```
3. Confirm `C:\Windows\System32\WinHvPlatform.dll` exists after reboot.
4. **Hyper-V / VBS / WSL2 Coexistence:** Do **not** disable Windows 11 Memory Integrity (HVCI), VBS, or WSL2 — AetherDroid uses WHPX natively and is designed to coexist with them. If you previously installed legacy Ring-0 hypervisors (such as Intel HAXM or old VirtualBox versions configured without WHPX), uninstall or switch them to WHPX mode so they do not conflict over hardware virtualization extensions.

---

## 2. Driver Health Hold & Emergency Stop (`HTTP 423 Locked` / Exit Codes `90`–`92`)

### Symptoms
- Starting a VM returns `HTTP 423 Locked` or `LabCoordinator blocked ... (Emergency Stop, Driver Hold, or Active Game)`.
- `aether-lab.exe` exits with code `90`, `91`, or `92`.

### Why This Happens
`aether-lab` protects host desktop stability by scanning the last 24 hours of Windows Event Logs (`Kernel-Power 41`, `EventLog 6008`, `Display 4101` TDR, `SCM 7009` AMD External Events timeout, `BugCheck 1001`) and monitoring VM logs for confirmed Vulkan/DXGI device loss (`VK_ERROR_DEVICE_LOST`, `DXGI_ERROR_DEVICE_REMOVED`, `DXGI_ERROR_DEVICE_RESET`). When an event is detected, `driver_health_hold` activates fail-closed.

### Resolution
1. Inspect the active block reason and recent driver events:
   ```powershell
   .\aether-lab.exe status --json
   .\aether-lab.exe check-driver-events --hours 24 --json
   ```
2. **Use Software Mode Immediately:** While a hardware driver hold is active, `safe_software_qa` (Mesa Lavapipe `backend=gfxstream` or `backend=2d` Cuttlefish `pastel`) remains available once no host game is running, and `crosvm` capability selection automatically fails closed to software rendering.
3. **Acknowledge Hold Only After Verifying Host Stability:** After updating GPU drivers or confirming no active system instability, acknowledge the hold for a bounded window:
   ```powershell
   .\aether-lab.exe ack-driver-hold --by "<your-name>" --ttl-hours 4
   ```
   For controlled single-VM hardware Vulkan testing, also grant a time-boxed approval window:
   ```powershell
   .\aether-lab.exe grant-hw-window `
       --mode single_instance_hardware_test `
       --max-vms 1 `
       --ttl-mins 30 `
       --approved-by "<your-name>" `
       --reason "Controlled single-VM validation"
   ```
4. **Clearing `EMERGENCY_STOP`:** If `emergency_stop_active` is `true` (triggered by manual stop, unexpected HW Vulkan DLL detection in software mode, or unresolved GPU device loss), verify no hung VM processes remain, inspect `C:\ProgramData\aetherdroid\lab-coordinator\sessions.jsonl`, and clear explicitly:
   ```powershell
   .\aether-lab.exe clear-emergency-stop --by "<your-name>"
   ```
5. **Quarantined or Outdated Binaries (Exit Code `91`):** Run `.\aether-lab.exe sync-manifest --source crates\aetherdroid-lab\runtime-manifest.json` and ensure you are not launching stale binaries from old build directories or worktrees.

---

## 3. LabCoordinator Active-Game Pause

### Symptoms
- VM launch is blocked with an active-game message even though no other emulator is running.
- `aether-lab.exe status --json` lists one or more processes under active games (for example, `RobloxPlayerBeta.exe`, Steam, Epic Games, Riot, or AAA titles).

### Resolution
- This is intentional protection: AetherDroid pauses new VM admissions and snapshot operations while a native Windows game is running to avoid GPU VRAM contention, frame pacing hitching, and WDDM/TDR instability.
- Close the active desktop game completely, verify `active_games` is empty via `.\aether-lab.exe status --json`, and retry launching the VM. Do not attempt to kill or bypass `aether-lab`.

---

## 4. ADB & Windows Firewall Issues

### ADB Device Offline or Not Found
AetherDroid binds ADB strictly to loopback (`127.0.0.1:5554..=5682`; `crosvm.exe` uses `AETHERDROID_CROSVM_ADB_HOST_PORT`, e.g., `127.0.0.1:5570`).
1. Restart the local ADB server and reconnect explicitly:
   ```powershell
   adb kill-server
   adb start-server
   adb connect 127.0.0.1:<adb_port>
   adb devices
   ```
2. Check for port collisions with other emulators or stale processes:
   ```powershell
   Get-NetTCPConnection -LocalAddress 127.0.0.1 -LocalPort 5554..5682 -ErrorAction SilentlyContinue
   ```
3. Verify `adb.exe` is detected in `.\AetherDroid-Setup.exe preflight`.

### Windows Firewall Blocking AetherLink on LAN
By default, `aetherdroidd.exe` binds plaintext HTTP strictly to `127.0.0.1:47290`. When remote access is enabled (`--allow-remote --bind 0.0.0.0`), plaintext HTTP **remains pinned to `127.0.0.1:47290`** while AetherLink serves pinned HTTPS TLS on `--tls-port` (default `47291`, or custom port such as `47299`) and answers LAN discovery probes on **UDP `47295`**.

If your Android phone cannot discover or reach the PC on the same Wi-Fi/LAN:
1. Ensure the Windows network profile is set to **Private** (not Public).
2. Add inbound Windows Defender Firewall rules for `Private` profile only:
   ```powershell
   New-NetFirewallRule -DisplayName "AetherLink HTTPS TLS" -Direction Inbound -Protocol TCP -LocalPort 47291 -Profile Private -Action Allow
   New-NetFirewallRule -DisplayName "AetherLink LAN Discovery" -Direction Inbound -Protocol UDP -LocalPort 47295 -Profile Private -Action Allow
   ```
   *(Adjust `-LocalPort` if you configured a custom `--tls-port`.)*
3. Confirm your router does not have **AP Isolation / Client Isolation** enabled between Wi-Fi and Ethernet clients.

---

## 5. AetherLink TLS Pinning & QR Pairing

### How Pairing Works
- On startup with TLS enabled, `aetherdroidd.exe` creates/loads a self-signed ECDSA P-256 certificate and exposes its 64-character lowercase SHA-256 leaf fingerprint (`tls_fingerprint_sha256`).
- The QR code encodes `aetherlink://pair?h=<host_ip>&p=<tls_port>&c=<6-digit-code>&fp=<cert_sha256>&n=<host_name>`.
- Pairing codes are short-lived 6-digit tokens; the UDP `47295` LAN beacon never transmits pairing codes or auth tokens.

### Common Pairing Failures & Fixes

| Symptom | Cause | Fix |
| --- | --- | --- |
| **TLS certificate pin mismatch / handshake failed** | Host certificate was regenerated, data directory changed, or a different host answered on the same IP. | Generate a fresh QR code in `AetherDroid.exe` and re-pair from AetherLink. Verify `fp=` matches `tls_fingerprint_sha256` from `/api/v1/health`. Never disable TLS pinning. |
| **Pairing code expired or rejected** | The 6-digit pairing code timed out or was already consumed. | Request a new pairing QR code in `AetherDroid.exe` and scan again immediately. |
| **Daemon refuses `--allow-remote` with `--tls-port 0`** | Remote plaintext HTTP is blocked fail-closed by default. | Omit `--tls-port 0` so HTTPS TLS binds automatically to `port + 1` (`47291`) or specify a valid `--tls-port`. Never use `--allow-insecure-remote-http` on untrusted networks. |
| **AetherLink displays `DecryptionFailed` recovery banner** | Android Keystore could not decrypt the saved host credential store (e.g., after OS lockscreen reset or backup restore). AetherLink fails closed without silently overwriting saved hosts. | Use the in-app recovery action to clear the unreadable keystore entry, then re-pair your host via QR code. |
| **Stream opens but shows no H.264 video** | `ffmpeg.exe` missing from `PATH` or hardware encoder unavailable. | Verify `ffmpeg_detected: true` in `AetherDroid-Setup.exe preflight` and check daemon logs for `h264_amf` / `h264_nvenc` / `h264_qsv` / software fallback status. |

---

## 6. Installer & Checksum Verification Errors

- **`FAIL-CLOSED: checksum manifest ... cannot reside inside the untrusted payload directory`:** Place `SHA256SUMS.txt` outside `installer-payload\` (for example, `dist\SHA256SUMS.txt` alongside `dist\installer-payload\`) and pass `--checksums dist\SHA256SUMS.txt`.
- **`Unlisted payload file ... rejected`:** Remove any extra/untracked files from the payload directory so its contents match `SHA256SUMS.txt` 1:1.
- **`Existing installation ... failed integrity verification`:** A file in the target install directory was modified or deleted. Run `AetherDroid-Setup.exe repair --payload <payload> --checksums <sums>` or `AetherDroid-Setup.exe rollback`.
- **`Destination ... already contains unmanaged file ... without install_manifest.json`:** Install into a clean directory or pass `repair` explicitly if recovering a known installation.
