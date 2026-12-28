# AetherDroid Windows Installer Wrapper — Delegates Strictly to Manifest-Verified `AetherDroid-Setup.exe` (DEF-PKG-002)
# Legacy unconstrained `Remove-Item -Recurse -Force` and case-colliding binary copies have been removed.
param(
    [ValidateSet("preflight","install","verify","rollback","uninstall")]
    [string]$Action = "preflight",
    [string]$InstallDir = "$env:LOCALAPPDATA\AetherDroid",
    [string]$PayloadDir = "",
    [string]$Checksums = "",
    [switch]$Portable,
    [switch]$PurgeData
)

$ErrorActionPreference = "Stop"
$setupExe = Join-Path $PSScriptRoot "..\target\release\AetherDroid-Setup.exe"
if (-not (Test-Path $setupExe)) {
    $setupExe = Join-Path $PSScriptRoot "..\target\debug\AetherDroid-Setup.exe"
}
if (-not (Test-Path $setupExe)) {
    throw "AetherDroid-Setup.exe not found. Build it with: cargo build --release -p aetherdroid-setup"
}

$argsList = @($Action, "--dir", $InstallDir)
if ($Action -eq "install") {
    if (-not $PayloadDir) { throw "Specify -PayloadDir pointing to a verified payload directory or .zip" }
    $argsList += @("--payload", $PayloadDir)
    if ($Checksums) { $argsList += @("--checksums", $Checksums) }
    if ($Portable) { $argsList += "--portable" }
}
if ($Action -eq "uninstall" -and $PurgeData) {
    $argsList += "--purge-data"
}

& $setupExe @argsList
exit $LASTEXITCODE
