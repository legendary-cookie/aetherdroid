# AetherDroid Windows Native Portable Distribution Packager (v0.9.2, P2-7)
# Emits `AetherDroid-<Version>-windows-x64-portable.zip`, archive `.sha256`, and per-entry
# `SHA256SUMS.txt` matching `packaging/install_aetherdroid.ps1` and `AetherDroid-Setup.exe`.
# NOTE: Public redistribution of Aether Runtime / guest kernel binaries remains ON HOLD per
# docs/LICENSING_REDISTRIBUTION_GATE.md; this packager bundles only Apache/MIT-cleared Rust
# desktop/daemon/CLI binaries and optional locally built companion APKs.
param(
    [string]$Version = "0.9.2",
    [string]$OutDir = "$PSScriptRoot\..\dist"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$stage = Join-Path $OutDir "AetherDroid-$Version-windows-x64"
$zipPath = Join-Path $OutDir "AetherDroid-$Version-windows-x64-portable.zip"
$sumsPath = Join-Path $OutDir "SHA256SUMS.txt"

if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null

$release = Join-Path $root "target\release"
$requiredBins = @("AetherDroid.exe", "aetherdroidd.exe", "aetherdroid-cli.exe", "aether-lab.exe")
foreach ($bin in $requiredBins) {
    $src = Join-Path $release $bin
    if (-not (Test-Path $src)) {
        throw "Required native release binary missing: $src (build with `cargo build --release --workspace`)"
    }
    Copy-Item $src (Join-Path $stage $bin)
}

$setupSrc = Join-Path $release "AetherDroid-Setup.exe"
if (Test-Path $setupSrc) {
    Copy-Item $setupSrc (Join-Path $OutDir "AetherDroid-Setup.exe") -Force
}

$linkApk = Join-Path $root "..\aetherlink-android-rc\app\build\outputs\apk\debug\app-debug.apk"
if (Test-Path $linkApk) {
    Copy-Item $linkApk (Join-Path $stage "AetherLink.apk")
}
$homeApk = Join-Path $root "aether-home\app\build\outputs\apk\debug\app-debug.apk"
if (Test-Path $homeApk) {
    Copy-Item $homeApk (Join-Path $stage "AetherHome.apk")
}

# Generate per-entry SHA256SUMS.txt matching EVERY file inside the portable ZIP (P2-7)
$stagePrefix = (Resolve-Path $stage).Path.TrimEnd('\') + '\'
$sumLines = @()
Get-ChildItem -Path $stage -Recurse -File | Sort-Object FullName | ForEach-Object {
    $rel = $_.FullName.Substring($stagePrefix.Length).Replace('\', '/')
    $sha = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumLines += "$sha  $rel"
}
$sumLines | Set-Content -Path $sumsPath -Encoding ASCII

if (Test-Path $zipPath) { Remove-Item -Force $zipPath }
Compress-Archive -Path "$stage\*" -DestinationPath $zipPath -CompressionLevel Optimal

$hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sizeMb = [math]::Round((Get-Item $zipPath).Length / 1MB, 2)
Write-Host "Packaged: $zipPath ($sizeMb MB) | SHA256=$hash | Entries=$($sumLines.Count)"
"$hash  $(Split-Path $zipPath -Leaf)" | Set-Content -Path "$zipPath.sha256" -Encoding ASCII
