# AetherDroid Windows User-Level Installer Wrapper (v0.9.2, Zero UAC / Zero Kernel Drivers)
# Delegates installation, repair, and clean uninstall directly to native `AetherDroid-Setup.exe`
# (pure Rust native desktop installer — no Tauri/WebView2/browser batch wrapper).
param(
    [ValidateSet("install","repair","uninstall")]
    [string]$Action = "install",
    [string]$InstallDir = "$env:LOCALAPPDATA\AetherDroid",
    [string]$PayloadZip = "",
    [string]$ChecksumsFile = "",
    [switch]$PurgeData
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."

$setupCandidates = @(
    (Join-Path $root "target\release\AetherDroid-Setup.exe"),
    (Join-Path $root "dist\AetherDroid-Setup.exe"),
    (Join-Path $InstallDir "AetherDroid-Setup.exe")
)
$setupExe = $setupCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $setupExe) {
    throw "AetherDroid-Setup.exe not found. Build it first with: cargo build --release -p aetherdroid-setup"
}

if ($Action -eq "uninstall") {
    $uArgs = @("uninstall", "--dir", $InstallDir)
    if ($PurgeData) { $uArgs += "--purge-data" }
    & $setupExe @uArgs
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    exit 0
}

if ([string]::IsNullOrWhiteSpace($PayloadZip)) {
    $PayloadZip = Get-ChildItem -Path (Join-Path $root "dist") -Filter "AetherDroid-*-windows-x64-portable.zip" -ErrorAction SilentlyContinue |
        Sort-Object LastWriteTime -Descending |
        Select-Object -First 1 -ExpandProperty FullName
}
if ([string]::IsNullOrWhiteSpace($ChecksumsFile)) {
    $defaultSums = Join-Path $root "dist\SHA256SUMS.txt"
    if (Test-Path $defaultSums) { $ChecksumsFile = $defaultSums }
}

if ([string]::IsNullOrWhiteSpace($PayloadZip) -or -not (Test-Path $PayloadZip)) {
    throw "Portable payload ZIP not found. Pass -PayloadZip <path> (and -ChecksumsFile <SHA256SUMS.txt>)."
}
if ([string]::IsNullOrWhiteSpace($ChecksumsFile) -or -not (Test-Path $ChecksumsFile)) {
    throw "FAIL-CLOSED: SHA256SUMS.txt manifest is required for verified installation. Pass -ChecksumsFile <path>."
}

$iArgs = @($Action, "--payload", $PayloadZip, "--checksums", $ChecksumsFile, "--dir", $InstallDir)
& $setupExe @iArgs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host "[OK] Native AetherDroid ($Action) complete via AetherDroid-Setup.exe at $InstallDir"
