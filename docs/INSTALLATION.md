# AetherDroid Installation Guide

> **Public Binary Redistribution Hold:** Public distribution of prebuilt VM runtime binaries (`aether-vm-x86_64.exe`, `aether-qemu-img.exe`, `bin64/*`) and guest Linux kernels (`kernel-ranchu` + `.ko` modules) remains on hold pending licensing and corresponding-source sign-off (see [LICENSING_REDISTRIBUTION_GATE.md](LICENSING_REDISTRIBUTION_GATE.md)). The AetherDroid installer packages only permissive (Apache-2.0 / MIT) host Rust binaries and documentation. Proprietary Google SDK or GMS binaries are never bundled.

---

## 1. Prerequisites (Windows 10 / 11 x64)

1. **Hardware Virtualization (BIOS/UEFI):** Enable **Intel VT-x** or **AMD-V (SVM)** in firmware settings.
2. **Windows Hypervisor Platform (WHPX):** AetherDroid runs exclusively on Microsoft's user-mode WHPX API (`WinHvPlatform.dll`) with zero Ring-0 kernel drivers and coexists cleanly with Windows 11 VBS/HVCI, Core Isolation, Secure Boot, and WSL2.
   - Enable via PowerShell (elevated Administrator terminal):
     ```powershell
     Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform
     ```
   - Or via **Windows Features** (`OptionalFeatures.exe`) -> check **Windows Hypervisor Platform** -> restart Windows.
3. **Microsoft Visual C++ 2015–2022 Redistributable (x64):** Required for `vcruntime140.dll` and `vcruntime140_1.dll`.
4. **Optional Companion Tools:**
   - `ffmpeg.exe` on `PATH` for AetherLink H.264 video streaming.
   - `adb.exe` (Android Platform Tools) for direct ADB debugging.

### Run Preflight Check

Before installing, verify host readiness:

```powershell
.\AetherDroid-Setup.exe preflight
```

`preflight` outputs a JSON readiness report checking `WinHvPlatform.dll`, `vcruntime140*.dll`, `crosvm.exe`, `libgfxstream_backend.dll`, `ffmpeg.exe`, `adb.exe`, existing instances, and any staged AetherOS image `SHA256SUMS.txt`.

---

## 2. Standard User-Level Installation (Recommended)

AetherDroid installs per-user into `%LOCALAPPDATA%\Programs\AetherDroid` without requiring Administrator privileges.

`AetherDroid-Setup.exe` enforces fail-closed SHA-256 verification: you must supply an external `SHA256SUMS.txt` manifest located **outside** the payload directory (preventing self-signed payload tampering).

```powershell
.\AetherDroid-Setup.exe install `
    --payload .\dist\installer-payload `
    --checksums .\dist\SHA256SUMS.txt
```

What the installer performs:
1. Stages all payload files into an isolated sibling staging directory and verifies a strict 1:1 file membership and SHA-256 match against `--checksums` before touching the destination.
2. Commits verified binaries (`AetherDroid.exe`, `aetherdroidd.exe`, `aether-lab.exe`, `AetherDroid-Setup.exe`) and documentation (`THIRD_PARTY_LICENSES.md`, `docs\INSTALLATION.md`, `release-manifest.json`).
3. Writes `install_manifest.json` with SHA-256 hashes of every installed file.
4. Creates Start Menu and Desktop shortcuts and registers AetherDroid under `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\AetherDroid`.

### Optional Install Flags

| Flag | Purpose |
| --- | --- |
| `--dir <path>` | Override installation directory (default: `%LOCALAPPDATA%\Programs\AetherDroid`) |
| `--portable` | Portable install: creates `.portable` marker, skips registry entries and shortcuts |
| `--no-shortcuts` | Skip Desktop and Start Menu shortcut creation |
| `--no-registry` | Skip HKCU Add/Remove Programs registration |

---

## 3. Portable Installation

### Option A: Portable ZIP Archive

1. Extract `AetherDroid-v1.0.0-portable-win64.zip` to any writable folder (for example, `D:\Apps\AetherDroid`).
2. Confirm `portable.flag`, `REDISTRIBUTION_HOLD_NOTICE.txt`, and `SHA256SUMS.txt` are present.
3. Verify file hashes before first run:
   ```powershell
   Get-Content .\SHA256SUMS.txt | ForEach-Object {
       $parts = $_ -split '\s+', 2
       $actual = (Get-FileHash $parts[1] -Algorithm SHA256).Hash.ToLowerInvariant()
       if ($actual -ne $parts[0].ToLowerInvariant()) { throw "Checksum mismatch: $($parts[1])" }
   }
   Write-Host "All portable package SHA-256 checksums verified."
   ```
4. Launch `.\AetherDroid.exe` (or start the headless daemon with a local data directory: `.\aetherdroidd.exe --data-dir .\data`).

### Option B: Portable Install via `AetherDroid-Setup.exe`

```powershell
.\AetherDroid-Setup.exe install `
    --portable `
    --dir D:\Apps\AetherDroid `
    --payload .\dist\installer-payload `
    --checksums .\dist\SHA256SUMS.txt
```

---

## 4. First Launch & Local Runtime Staging

1. Launch **AetherDroid** from the Start Menu, Desktop shortcut, or `AetherDroid.exe`.
   - `AetherDroid.exe` automatically starts `aetherdroidd.exe` on loopback (`127.0.0.1:47290`) and verifies the daemon PID, SHA-256 digest, and Lab Coordinator `protocol_version >= 2` handshake before enabling lifecycle actions.
2. Check host safety status with `aether-lab.exe`:
   ```powershell
   .\aether-lab.exe status --json
   ```
3. Stage your locally built `crosvm.exe` + `AetherOS 16` Cuttlefish-native GPT image (`os_disk.img`, `kernel`, `ramdisk-combined.img`, `SHA256SUMS.txt`) under your runtime/images directory (see [CROSVM_WHPX_BOOT_EVIDENCE.md](CROSVM_WHPX_BOOT_EVIDENCE.md) and [LICENSING_REDISTRIBUTION_GATE.md](LICENSING_REDISTRIBUTION_GATE.md)), or configure an optional user-obtained Android SDK system image in **Image Manager**.

---

## 5. Verification, Repair, Upgrade, and Rollback

### Verify Installed Files

```powershell
.\AetherDroid-Setup.exe verify [--dir <install_dir>]
```

Recomputes SHA-256 digests for every entry in `install_manifest.json` and exits non-zero if any file is missing or modified.

### Repair a Damaged Installation

Provide an independent verified payload directory (self-repair from the installation directory itself is rejected):

```powershell
.\AetherDroid-Setup.exe repair `
    --payload .\dist\installer-payload `
    --checksums .\dist\SHA256SUMS.txt `
    [--dir <install_dir>]
```

`repair` restores missing or corrupted binaries and preserves portable mode when `.portable` or `portable.flag` is present.

### Upgrade

Run `install` against an existing verified installation directory with the new payload and external `SHA256SUMS.txt`:

```powershell
.\AetherDroid-Setup.exe install `
    --payload .\new-release\installer-payload `
    --checksums .\new-release\SHA256SUMS.txt `
    [--dir <install_dir>]
```

Before overwriting any live binary, `AetherDroid-Setup.exe` atomically snapshots the verified current installation into `.rollback\`. If a mid-commit failure occurs, the installer automatically restores the previous snapshot and removes any partially introduced files.

### Rollback

Revert to the last verified pre-upgrade snapshot:

```powershell
.\AetherDroid-Setup.exe rollback [--dir <install_dir>]
```

Rollback verifies every `.rollback\` file against its saved SHA-256 manifest before restoring, removes files introduced only in the newer release, prunes empty subdirectories, and reconciles the `.portable` marker.

---

## 6. Clean Uninstall

### Preserve User Data (Default)

Uninstall via **Windows Settings -> Apps -> Installed apps -> AetherDroid**, or run:

```powershell
.\AetherDroid-Setup.exe uninstall [--dir <install_dir>]
```

This removes all manifest-tracked files, nested empty directories, `install_manifest.json`, `.portable`, `.rollback\`, Desktop/Start Menu shortcuts, and the HKCU uninstall registry key while leaving VM disk images and instance configs intact under `%LOCALAPPDATA%\aetherdroid\AetherDroid`.

### Full Purge (Remove User Data & Instances)

```powershell
.\AetherDroid-Setup.exe uninstall --purge-data [--dir <install_dir>]
```

> **Warning:** `--purge-data` permanently deletes `%LOCALAPPDATA%\aetherdroid\AetherDroid` and `%LOCALAPPDATA%\AetherDroid`, including instance userdata disks and local configuration. Export any instance backups before purging.
