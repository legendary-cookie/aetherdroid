# AetherDroid Windows Portable Distribution Packager
param(
    [string]$Version = "0.1.0",
    [string]$OutDir = "$PSScriptRoot\..\dist"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$stage = Join-Path $OutDir "aetherdroid-$Version-windows-x86_64"
$zipPath = Join-Path $OutDir "aetherdroid-$Version-windows-x86_64-portable.zip"

if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path "$stage\bin", "$stage\ui\dist", "$stage\docs", "$stage\scripts", "$stage\companion" | Out-Null

$release = Join-Path $root "target\release"
Copy-Item (Join-Path $release "aetherdroidd.exe") "$stage\bin\"
Copy-Item (Join-Path $release "aetherdroid.exe") "$stage\bin\"
$deskExe = Join-Path $root "desktop\src-tauri\target\release\aetherdroid-desktop.exe"
if (Test-Path $deskExe) {
    Copy-Item $deskExe "$stage\AetherDroid.exe"
}
Copy-Item (Join-Path $root "ui\dist\index.html") "$stage\ui\dist\"
if (Test-Path "$PSScriptRoot\bootstrap_runtime.ps1") {
    Copy-Item "$PSScriptRoot\bootstrap_runtime.ps1" "$stage\scripts\"
}
$linkApk = Join-Path $root "aetherlink-android\app\build\outputs\apk\debug\app-debug.apk"
if (Test-Path $linkApk) {
    Copy-Item $linkApk "$stage\companion\AetherLink-$Version.apk"
}
foreach ($doc in @("README.md", "ARCHITECTURE.md", "SECURITY.md", "BENCHMARKS.md", "LICENSE_AUDIT.md", "IMPLEMENTATION_AUDIT.md", "DESIGN_SYSTEM.md", "AETHERLINK_ARCHITECTURE.md", "APK_TEST_MATRIX.md", "DEPENDENCIES.md")) {
    $p = Join-Path $root $doc
    if (Test-Path $p) { Copy-Item $p "$stage\docs\" }
}

# Create convenient launcher script
@"
@echo off
setlocal
set DATA_DIR=%~dp0data
start "AetherDroid Daemon" /B "%~dp0bin\aetherdroidd.exe" --data-dir "%DATA_DIR%" --ui-dir "%~dp0ui\dist" --port 47290
timeout /t 1 /nobreak >nul
start "" "http://127.0.0.1:47290"
"@ | Set-Content -Path "$stage\Launch-AetherDroid.bat" -Encoding ASCII

if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
Compress-Archive -Path "$stage\*" -DestinationPath $zipPath -CompressionLevel Optimal

$hash = (Get-FileHash $zipPath -Algorithm SHA256).Hash
$sizeMb = [math]::Round((Get-Item $zipPath).Length / 1MB, 2)
Write-Host "Packaged: $zipPath ($sizeMb MB) | SHA256=$hash"
"$hash  $(Split-Path $zipPath -Leaf)" | Set-Content -Path "$zipPath.sha256" -Encoding ASCII
