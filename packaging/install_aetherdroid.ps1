# AetherDroid Windows User-Level Installer (Zero UAC / Zero Kernel Drivers)
# Supports: Fresh Install, Repair, Offline Install, Version Migration, Start Menu Shortcut, Clean Uninstall.
param(
    [ValidateSet("install","repair","uninstall")]
    [string]$Action = "install",
    [string]$InstallDir = "$env:LOCALAPPDATA\AetherDroid",
    [switch]$InstallRuntime,
    [switch]$Yes
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\AetherDroid"

if ($Action -eq "uninstall") {
    Get-Process -Name "aetherdroidd" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    if (Test-Path $startMenu) { Remove-Item -Recurse -Force $startMenu }
    if (Test-Path $InstallDir) { Remove-Item -Recurse -Force $InstallDir }
    Write-Host "Cleanly uninstalled AetherDroid from $InstallDir"
    exit 0
}

Write-Host "=== AetherDroid Windows Installer ($Action) ==="
Write-Host "Target Directory: $InstallDir"
New-Item -ItemType Directory -Force -Path "$InstallDir\bin", "$InstallDir\ui\dist", "$InstallDir\scripts", "$InstallDir\companion", "$InstallDir\docs" | Out-Null

$rel = Join-Path $root "target\release"
Copy-Item -Force (Join-Path $rel "aetherdroidd.exe") "$InstallDir\bin\"
Copy-Item -Force (Join-Path $rel "aetherdroid.exe") "$InstallDir\bin\"
$deskExe = Join-Path $root "desktop\src-tauri\target\release\aetherdroid-desktop.exe"
if (Test-Path $deskExe) {
    Copy-Item -Force $deskExe "$InstallDir\AetherDroid.exe"
}
Copy-Item -Force (Join-Path $root "ui\dist\index.html") "$InstallDir\ui\dist\"
Copy-Item -Force "$PSScriptRoot\bootstrap_runtime.ps1" "$InstallDir\scripts\"
$apk = Join-Path $root "aetherlink-android\app\build\outputs\apk\debug\app-debug.apk"
if (Test-Path $apk) { Copy-Item -Force $apk "$InstallDir\companion\AetherLink.apk" }

@"
@echo off
setlocal
start "AetherDroid Daemon" /B "%~dp0bin\aetherdroidd.exe" --data-dir "%~dp0data" --ui-dir "%~dp0ui\dist" --port 47290
timeout /t 1 /nobreak >nul
start "" "http://127.0.0.1:47290"
"@ | Set-Content -Path "$InstallDir\AetherDroid.bat" -Encoding ASCII

# Create Start Menu shortcut
New-Item -ItemType Directory -Force -Path $startMenu | Out-Null
$ws = New-Object -ComObject WScript.Shell
$sc = $ws.CreateShortcut("$startMenu\AetherDroid.lnk")
$sc.TargetPath = "$InstallDir\AetherDroid.bat"
$sc.WorkingDirectory = $InstallDir
$sc.Save()

Write-Host "[OK] Installed AetherDroid management application to $InstallDir"
if ($InstallRuntime) {
    $argsList = @("-Action", "install", "-InstallDir", "$InstallDir\runtime\android-sdk")
    if ($Yes) { $argsList += "-Yes" }
    & "$InstallDir\scripts\bootstrap_runtime.ps1" @argsList
}
