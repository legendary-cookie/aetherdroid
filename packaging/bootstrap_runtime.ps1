# AetherDroid Runtime Bootstrapper — Deprecated Legacy Script (DEF-PKG-001)
# Unverified Google SDK downloads and unconstrained recursive deletes have been removed.
# Use `AetherDroid-Setup.exe preflight` and verified source-built `aether-runtime` + `AetherOS` artifacts.
param(
    [ValidateSet("status")]
    [string]$Action = "status",
    [string]$RuntimeRoot = "$PSScriptRoot\..\runtime\aether-runtime"
)

$ErrorActionPreference = "Stop"

$vmExe = Join-Path $RuntimeRoot "qemu\windows-x86_64\aether-vm-x86_64.exe"
$gfxDll = Join-Path $RuntimeRoot "lib64\libgfxstream_backend.dll"
$meta = Join-Path $RuntimeRoot "BUILD_METADATA.json"

[ordered]@{
    runtime_root = $RuntimeRoot
    aether_runtime_vm_present = (Test-Path $vmExe)
    aether_runtime_vm_sha256 = if (Test-Path $vmExe) { (Get-FileHash $vmExe -Algorithm SHA256).Hash } else { $null }
    gfxstream_dll_present = (Test-Path $gfxDll)
    build_metadata_present = (Test-Path $meta)
    note = "Legacy unverified Google SDK bootstrapper removed (DEF-PKG-001). Use AetherDroid-Setup.exe."
} | ConvertTo-Json
