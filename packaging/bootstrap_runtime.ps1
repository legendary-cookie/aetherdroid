# AetherDroid Optional SDK Compatibility Runtime Bootstrapper (v0.9.2)
# Delegates to verified checksums and `aetherdroid.exe` CLI (fail-closed — never extracts unverified downloads).
# Primary independent runtime is source-built Aether Runtime + AetherOS 16; this script only manages
# optional Google Android SDK compatibility components when explicitly requested with pinned SHA-256 hashes.
param(
    [ValidateSet("status","install","repair","uninstall")]
    [string]$Action = "status",
    [string]$InstallDir = "$PSScriptRoot\..\runtime\android-sdk",
    [string]$PlatformToolsSha256 = "",
    [string]$CmdlineToolsSha256 = "",
    [switch]$Yes
)

$ErrorActionPreference = "Stop"
$dlDir = Join-Path (Split-Path $InstallDir) "downloads"

function Assert-PinnedSha256 {
    param([string]$FilePath, [string]$ExpectedSha256, [string]$Label)
    $actual = (Get-FileHash -Path $FilePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ([string]::IsNullOrWhiteSpace($ExpectedSha256)) {
        Remove-Item -Force -ErrorAction SilentlyContinue $FilePath
        throw "FAIL-CLOSED: Refusing to extract unverified $Label (computed SHA-256: $actual). Pass the official pinned -${Label}Sha256 hash to proceed."
    }
    if ($actual -ne $ExpectedSha256.Trim().ToLowerInvariant()) {
        Remove-Item -Force -ErrorAction SilentlyContinue $FilePath
        throw "SHA-256 mismatch for $Label! Expected $($ExpectedSha256.ToLowerInvariant()), got $actual."
    }
    Write-Host "[OK] Verified $Label SHA-256: $actual"
}

if ($Action -eq "status") {
    $hasAetherVm = Test-Path "$PSScriptRoot\..\runtime\aether-runtime\aether-vm-x86_64.exe"
    $hasAdb = Test-Path "$InstallDir\platform-tools\adb.exe"
    $hasEmu = Test-Path "$InstallDir\emulator\emulator.exe"
    $hasImg = Test-Path "$InstallDir\system-images\android-34\default\x86_64\system.img"
    [ordered]@{
        install_dir = $InstallDir
        aether_runtime_ready = $hasAetherVm
        platform_tools_ready = $hasAdb
        aosp_whpx_emulator_ready = $hasEmu
        android14_image_ready = $hasImg
        estimated_download_size_mb = 1450
    } | ConvertTo-Json
    exit 0
}

if ($Action -eq "uninstall") {
    if (Test-Path $InstallDir) {
        Remove-Item -Recurse -Force $InstallDir
        Write-Host "Cleanly removed optional SDK compatibility runtime at $InstallDir"
    } else {
        Write-Host "Optional SDK compatibility runtime directory not present."
    }
    exit 0
}

Write-Host "AetherDroid Optional SDK Compatibility Bootstrapper ($Action)"
Write-Host "Destination : $InstallDir"
Write-Host "Download Est: ~1,450 MB (Official Google Android SDK Platform-Tools + Cmdline-Tools + Emulator)"
if (-not $Yes) {
    $ans = Read-Host "Proceed with checksum-verified Google Android SDK download? (y/N)"
    if ($ans -notmatch '^[Yy]') { Write-Host "Cancelled."; exit 0 }
}

New-Item -ItemType Directory -Force -Path $InstallDir, $dlDir | Out-Null

$ptZip = Join-Path $dlDir "platform-tools-latest-windows.zip"
if ($Action -eq "repair" -or -not (Test-Path $ptZip)) {
    Invoke-WebRequest -Uri "https://dl.google.com/android/repository/platform-tools-latest-windows.zip" -OutFile $ptZip -UseBasicParsing
}
Assert-PinnedSha256 -FilePath $ptZip -ExpectedSha256 $PlatformToolsSha256 -Label "PlatformTools"
Expand-Archive -Path $ptZip -DestinationPath $InstallDir -Force

$cmdZip = Join-Path $dlDir "commandlinetools-win-13114758_latest.zip"
if ($Action -eq "repair" -or -not (Test-Path $cmdZip)) {
    Invoke-WebRequest -Uri "https://dl.google.com/android/repository/commandlinetools-win-13114758_latest.zip" -OutFile $cmdZip -UseBasicParsing
}
Assert-PinnedSha256 -FilePath $cmdZip -ExpectedSha256 $CmdlineToolsSha256 -Label "CmdlineTools"

# Always restage cmdline-tools\latest from the freshly SHA-256-verified archive instead of executing
# a potentially unverified pre-existing sdkmanager.bat (P2-8).
$latestDir = Join-Path $InstallDir "cmdline-tools\latest"
$tmp = Join-Path $dlDir "cmd-tmp"
if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }
Expand-Archive -Path $cmdZip -DestinationPath $tmp -Force
New-Item -ItemType Directory -Force -Path (Split-Path $latestDir) | Out-Null
if (Test-Path $latestDir) { Remove-Item -Recurse -Force $latestDir }
Move-Item "$tmp\cmdline-tools" $latestDir -Force
if (Test-Path $tmp) { Remove-Item -Recurse -Force $tmp }

$sdkmgr = Join-Path $latestDir "bin\sdkmanager.bat"
if (-not (Test-Path -LiteralPath $sdkmgr)) {
    throw "FAIL-CLOSED: Verified cmdline-tools archive did not contain expected bin\sdkmanager.bat"
}
("y`n" * 20) | & $sdkmgr --sdk_root="$InstallDir" --licenses | Out-Null
if ($LASTEXITCODE -ne 0) {
    throw "sdkmanager --licenses failed with exit code $LASTEXITCODE"
}
& $sdkmgr --sdk_root="$InstallDir" "emulator" "system-images;android-34;default;x86_64" "platforms;android-34"
if ($LASTEXITCODE -ne 0) {
    throw "sdkmanager package installation failed with exit code $LASTEXITCODE"
}
Write-Host "Optional SDK compatibility bootstrap complete! Run with -Action status to verify."
