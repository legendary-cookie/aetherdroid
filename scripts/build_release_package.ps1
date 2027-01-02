<#
.SYNOPSIS
    Stages local AetherDroid Windows release packages (installer payload + portable ZIP)
    and optionally runs an end-to-end AetherDroid-Setup.exe lifecycle verification.

.DESCRIPTION
    Packages ONLY permissive local release binaries (AetherDroid.exe, aetherdroidd.exe,
    aether-lab.exe, AetherDroid-Setup.exe) plus THIRD_PARTY_LICENSES.md and
    docs/INSTALLATION.md into:
      1) <OutDir>\installer-payload\ + <OutDir>\installer-payload\release-manifest.json
         + external <OutDir>\SHA256SUMS.txt (strict P1-11 compatible with AetherDroid-Setup.exe)
         + top-level <OutDir>\release-manifest.json
      2) <OutDir>\AetherDroid-v<Version>-portable-win64.zip containing portable.flag,
         SHA256SUMS.txt, and REDISTRIBUTION_HOLD_NOTICE.txt (+ .sha256 sidecar)

    Strictly preserves the public binary redistribution hold: stages locally only,
    never uploads artifacts, and refuses to bundle proprietary Google SDK/GMS or
    copyleft VM/kernel binaries.

.PARAMETER OutDir
    Destination staging directory (defaults to <RepoRoot>\dist).

.PARAMETER ReleaseBinDir
    Directory containing release binaries (defaults to <RepoRoot>\target\release).

.PARAMETER Version
    Release version label used for manifest metadata and portable ZIP naming (default: 1.0.0).

.PARAMETER VerifySetupE2E
    Runs target\release\AetherDroid-Setup.exe against disposable temporary directories
    to verify preflight -> fail-closed guard -> install -> verify -> corrupt/repair ->
    upgrade/rollback -> clean uninstall, plus portable ZIP checksum & portable setup checks.
#>
[CmdletBinding()]
param(
    [string]$RepoRoot = '',
    [string]$ReleaseBinDir = '',
    [string]$OutDir = '',
    [string]$Version = '1.0.0',
    [switch]$VerifySetupE2E
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($RepoRoot)) {
    $scriptDir = if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        $PSScriptRoot
    } else {
        Split-Path -Parent $MyInvocation.MyCommand.Path
    }
    $RepoRoot = Split-Path -Parent $scriptDir
}

if ([string]::IsNullOrWhiteSpace($ReleaseBinDir)) {
    $ReleaseBinDir = Join-Path $RepoRoot 'target\release'
}
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot 'dist'
}

$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-Utf8NoBom {
    param(
        [Parameter(Mandatory = $true)][string]$Path,
        [Parameter(Mandatory = $true)][string]$Content
    )
    $parent = Split-Path -Parent $Path
    if (-not [string]::IsNullOrWhiteSpace($parent) -and -not (Test-Path -LiteralPath $parent)) {
        [void](New-Item -ItemType Directory -Path $parent -Force)
    }
    [System.IO.File]::WriteAllText($Path, $Content, $Utf8NoBom)
}

function Get-Sha256Lower {
    param([Parameter(Mandatory = $true)][string]$Path)
    return (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Get-RelativePosixPath {
    param(
        [Parameter(Mandatory = $true)][string]$RootDir,
        [Parameter(Mandatory = $true)][string]$FullPath
    )
    $rootFull = [System.IO.Path]::GetFullPath($RootDir).TrimEnd('\', '/')
    $itemFull = [System.IO.Path]::GetFullPath($FullPath)
    if (-not $itemFull.StartsWith($rootFull + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) {
        throw "Path '$itemFull' is outside root '$rootFull'"
    }
    return $itemFull.Substring($rootFull.Length + 1).Replace('\', '/')
}

function Write-Sha256SumsFile {
    param(
        [Parameter(Mandatory = $true)][string]$RootDir,
        [Parameter(Mandatory = $true)][string]$OutFile,
        [string[]]$ExcludeRelativePaths = @()
    )
    $excludeSet = @{}
    foreach ($ex in $ExcludeRelativePaths) {
        $excludeSet[$ex.Replace('\', '/').ToLowerInvariant()] = $true
    }
    $entries = New-Object System.Collections.Generic.List[object]
    $files = Get-ChildItem -LiteralPath $RootDir -Recurse -File | Sort-Object { Get-RelativePosixPath -RootDir $RootDir -FullPath $_.FullName }
    foreach ($f in $files) {
        $rel = Get-RelativePosixPath -RootDir $RootDir -FullPath $f.FullName
        if ($excludeSet.ContainsKey($rel.ToLowerInvariant())) {
            continue
        }
        $sha = Get-Sha256Lower -Path $f.FullName
        $entries.Add([PSCustomObject]@{
            path       = $rel
            size_bytes = [int64]$f.Length
            sha256     = $sha
        })
    }
    $lines = $entries | ForEach-Object { "$($_.sha256)  $($_.path)" }
    Write-Utf8NoBom -Path $OutFile -Content (($lines -join "`n") + "`n")
    return ,$entries
}

function New-PosixZipFromDirectory {
    param(
        [Parameter(Mandatory = $true)][string]$SourceDir,
        [Parameter(Mandatory = $true)][string]$ZipPath
    )
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    if (Test-Path -LiteralPath $ZipPath) {
        Remove-Item -LiteralPath $ZipPath -Force
    }
    $zipStream = [System.IO.File]::Open($ZipPath, [System.IO.FileMode]::CreateNew)
    try {
        $archive = New-Object System.IO.Compression.ZipArchive($zipStream, [System.IO.Compression.ZipArchiveMode]::Create, $false)
        try {
            $files = Get-ChildItem -LiteralPath $SourceDir -Recurse -File | Sort-Object { Get-RelativePosixPath -RootDir $SourceDir -FullPath $_.FullName }
            foreach ($f in $files) {
                $rel = Get-RelativePosixPath -RootDir $SourceDir -FullPath $f.FullName
                $entry = $archive.CreateEntry($rel, [System.IO.Compression.CompressionLevel]::Optimal)
                $inStream = [System.IO.File]::OpenRead($f.FullName)
                try {
                    $outStream = $entry.Open()
                    try {
                        $inStream.CopyTo($outStream)
                    } finally {
                        $outStream.Dispose()
                    }
                } finally {
                    $inStream.Dispose()
                }
            }
        } finally {
            $archive.Dispose()
        }
    } finally {
        $zipStream.Dispose()
    }
}

function Assert-NoProhibitedBundledFiles {
    param([Parameter(Mandatory = $true)][string]$Directory)
    $prohibitedPatterns = @(
        'aether-vm-x86_64.exe',
        'aether-qemu-img.exe',
        'qemu-system*',
        'kernel-ranchu',
        'vmlinuz*',
        'bzImage*',
        '*.ko',
        '*.img',
        'cygwin1.dll',
        'e2fsck.exe',
        'resize2fs.exe',
        'libndk_translation.so',
        'libhoudini.so',
        'Phonesky.apk',
        'GoogleServicesFramework.apk',
        '*gms*.apk',
        '*play*store*.apk',
        '*vending*.apk'
    )
    $files = Get-ChildItem -LiteralPath $Directory -Recurse -File
    foreach ($f in $files) {
        foreach ($pat in $prohibitedPatterns) {
            if ($f.Name -like $pat) {
                throw "REDISTRIBUTION HOLD VIOLATION: prohibited file '$($f.FullName)' matched '$pat'"
            }
        }
    }
}

function Invoke-SetupExe {
    param(
        [Parameter(Mandatory = $true)][string]$ExePath,
        [Parameter(Mandatory = $true)][string[]]$Arguments,
        [switch]$ExpectFailure
    )
    $prevErrPref = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $output = & $ExePath @Arguments 2>&1
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevErrPref
    }
    $text = ($output | ForEach-Object { $_.ToString() }) -join "`n"
    if ($ExpectFailure) {
        if ($code -eq 0) {
            throw "Expected failure but AetherDroid-Setup exited 0 for args: $($Arguments -join ' ')`nOutput:`n$text"
        }
    } else {
        if ($code -ne 0) {
            throw "AetherDroid-Setup failed (exit $code) for args: $($Arguments -join ' ')`nOutput:`n$text"
        }
    }
    return [PSCustomObject]@{
        ExitCode = $code
        Output   = $text
    }
}

# 1. Validate required inputs (fail-closed)
$requiredBins = @(
    'AetherDroid.exe',
    'aetherdroidd.exe',
    'aether-lab.exe',
    'AetherDroid-Setup.exe'
)
foreach ($bin in $requiredBins) {
    $src = Join-Path $ReleaseBinDir $bin
    if (-not (Test-Path -LiteralPath $src -PathType Leaf)) {
        throw "Required release binary missing: $src (run 'cargo build --release' first)"
    }
}

$licensesDoc = Join-Path $RepoRoot 'docs\THIRD_PARTY_LICENSES.md'
$installDoc = Join-Path $RepoRoot 'docs\INSTALLATION.md'
foreach ($doc in @($licensesDoc, $installDoc)) {
    if (-not (Test-Path -LiteralPath $doc -PathType Leaf)) {
        throw "Required release documentation missing: $doc"
    }
}

$gitRev = ''
try {
    $gitRev = (& git -C $RepoRoot rev-parse --short HEAD 2>$null).Trim()
} catch {
    $gitRev = 'unknown'
}
$builtUtc = [DateTime]::UtcNow.ToString('yyyy-MM-ddTHH:mm:ssZ')

# 2. Prepare output directories
if (-not (Test-Path -LiteralPath $OutDir)) {
    [void](New-Item -ItemType Directory -Path $OutDir -Force)
}
$OutDir = [System.IO.Path]::GetFullPath($OutDir)

$payloadDir = Join-Path $OutDir 'installer-payload'
$portableStageDir = Join-Path $OutDir '.portable-stage'
$portableZipName = "AetherDroid-v$Version-portable-win64.zip"
$portableZipPath = Join-Path $OutDir $portableZipName
$installerSumsPath = Join-Path $OutDir 'SHA256SUMS.txt'
$payloadManifestPath = Join-Path $payloadDir 'release-manifest.json'
$topManifestPath = Join-Path $OutDir 'release-manifest.json'

foreach ($dir in @($payloadDir, $portableStageDir)) {
    if (Test-Path -LiteralPath $dir) {
        Remove-Item -LiteralPath $dir -Recurse -Force
    }
    [void](New-Item -ItemType Directory -Path $dir -Force)
}

# 3. Stage installer payload directory
[void](New-Item -ItemType Directory -Path (Join-Path $payloadDir 'docs') -Force)
foreach ($bin in $requiredBins) {
    Copy-Item -LiteralPath (Join-Path $ReleaseBinDir $bin) -Destination (Join-Path $payloadDir $bin) -Force
}
Copy-Item -LiteralPath $licensesDoc -Destination (Join-Path $payloadDir 'THIRD_PARTY_LICENSES.md') -Force
Copy-Item -LiteralPath $installDoc -Destination (Join-Path $payloadDir 'docs\INSTALLATION.md') -Force

Assert-NoProhibitedBundledFiles -Directory $payloadDir

$payloadFilesPreManifest = Get-ChildItem -LiteralPath $payloadDir -Recurse -File | Sort-Object { Get-RelativePosixPath -RootDir $payloadDir -FullPath $_.FullName }
$manifestFileEntries = New-Object System.Collections.Generic.List[object]
foreach ($f in $payloadFilesPreManifest) {
    $manifestFileEntries.Add([PSCustomObject]@{
        path       = (Get-RelativePosixPath -RootDir $payloadDir -FullPath $f.FullName)
        size_bytes = [int64]$f.Length
        sha256     = (Get-Sha256Lower -Path $f.FullName)
    })
}

$payloadManifestObj = [ordered]@{
    schema_version      = 1
    app                 = 'AetherDroid'
    version             = $Version
    git_commit          = $gitRev
    built_utc           = $builtUtc
    platform            = 'windows-x86_64'
    redistribution_hold = [ordered]@{
        active                     = $true
        scope                      = 'Local staging only; public binary redistribution of VM runtimes and guest kernels remains on hold pending licensing & corresponding-source sign-off.'
        proprietary_google_bundled = $false
        gpl_binaries_bundled       = $false
    }
    files               = $manifestFileEntries
}
Write-Utf8NoBom -Path $payloadManifestPath -Content (($payloadManifestObj | ConvertTo-Json -Depth 6) + "`n")

# External SHA256SUMS.txt covering EVERY file inside installer-payload\ (strict 1:1 P1-11 match)
$installerSumEntries = Write-Sha256SumsFile -RootDir $payloadDir -OutFile $installerSumsPath

# 4. Stage portable ZIP archive
[void](New-Item -ItemType Directory -Path (Join-Path $portableStageDir 'docs') -Force)
foreach ($bin in $requiredBins) {
    Copy-Item -LiteralPath (Join-Path $ReleaseBinDir $bin) -Destination (Join-Path $portableStageDir $bin) -Force
}
Copy-Item -LiteralPath $licensesDoc -Destination (Join-Path $portableStageDir 'THIRD_PARTY_LICENSES.md') -Force
Copy-Item -LiteralPath $installDoc -Destination (Join-Path $portableStageDir 'docs\INSTALLATION.md') -Force

$portableFlagContent = @"
AetherDroid Portable Mode Marker
version=$Version
git_commit=$gitRev
built_utc=$builtUtc
"@
Write-Utf8NoBom -Path (Join-Path $portableStageDir 'portable.flag') -Content ($portableFlagContent.Replace("`r`n", "`n"))

$holdNoticeContent = @"
AETHERDROID PUBLIC BINARY REDISTRIBUTION HOLD NOTICE
====================================================

Version: v$Version (commit $gitRev, staged $builtUtc)

1. LOCAL STAGING ONLY:
   This portable archive is staged locally for testing and verification only.
   Do NOT upload or publicly redistribute prebuilt binaries from this archive
   until all ecosystem licensing and compliance gates are formally cleared
   (see docs/LICENSING_REDISTRIBUTION_GATE.md).

2. INCLUDED COMPONENTS (PERMISSIVE HOST BINARIES ONLY):
   - AetherDroid.exe, aetherdroidd.exe, aether-lab.exe, AetherDroid-Setup.exe
     (Apache-2.0 workspace; permissive third-party crates documented in THIRD_PARTY_LICENSES.md)
   - docs/INSTALLATION.md, THIRD_PARTY_LICENSES.md, portable.flag, SHA256SUMS.txt

3. EXCLUDED BY POLICY:
   - ZERO proprietary Google SDK, Google Mobile Services (GMS), or Play Store binaries.
   - ZERO GPL-2.0-only legacy QEMU binaries (aether-vm-x86_64.exe, aether-qemu-img.exe, cygwin1.dll).
   - ZERO compiled Linux guest kernels (kernel-ranchu / *.ko).
"@
Write-Utf8NoBom -Path (Join-Path $portableStageDir 'REDISTRIBUTION_HOLD_NOTICE.txt') -Content ($holdNoticeContent.Replace("`r`n", "`n"))

Assert-NoProhibitedBundledFiles -Directory $portableStageDir

$portableSumsPath = Join-Path $portableStageDir 'SHA256SUMS.txt'
$portableSumEntries = Write-Sha256SumsFile -RootDir $portableStageDir -OutFile $portableSumsPath -ExcludeRelativePaths @('SHA256SUMS.txt')

New-PosixZipFromDirectory -SourceDir $portableStageDir -ZipPath $portableZipPath
Remove-Item -LiteralPath $portableStageDir -Recurse -Force

$portableZipSha = Get-Sha256Lower -Path $portableZipPath
$portableZipSize = (Get-Item -LiteralPath $portableZipPath).Length
Write-Utf8NoBom -Path ($portableZipPath + '.sha256') -Content "$portableZipSha  $portableZipName`n"

$topManifestObj = [ordered]@{
    schema_version            = 1
    app                       = 'AetherDroid'
    version                   = $Version
    git_commit                = $gitRev
    built_utc                 = $builtUtc
    platform                  = 'windows-x86_64'
    redistribution_hold       = $payloadManifestObj.redistribution_hold
    installer_payload_dir     = 'installer-payload'
    installer_checksums_file  = 'SHA256SUMS.txt'
    installer_checksums_sha256 = (Get-Sha256Lower -Path $installerSumsPath)
    installer_payload_files   = $installerSumEntries
    portable_archive          = [ordered]@{
        file       = $portableZipName
        size_bytes = [int64]$portableZipSize
        sha256     = $portableZipSha
        entry_count = ($portableSumEntries.Count + 1)
    }
}
Write-Utf8NoBom -Path $topManifestPath -Content (($topManifestObj | ConvertTo-Json -Depth 6) + "`n")

Write-Host "[OK] Staged installer payload: $payloadDir ($($installerSumEntries.Count) verified files)"
Write-Host "[OK] External checksums:       $installerSumsPath"
Write-Host "[OK] Release manifest:         $topManifestPath"
Write-Host "[OK] Portable ZIP archive:     $portableZipPath ($portableZipSize bytes, SHA-256: $portableZipSha)"

# 5. Optional end-to-end AetherDroid-Setup.exe verification
if ($VerifySetupE2E) {
    $setupExe = Join-Path $ReleaseBinDir 'AetherDroid-Setup.exe'
    $e2eRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("aetherdroid_setup_e2e_" + [Guid]::NewGuid().ToString('N').Substring(0, 12))
    $installDir = Join-Path $e2eRoot 'install'
    $dataDir = Join-Path $e2eRoot 'data'
    $v2PayloadDir = Join-Path $e2eRoot 'v2-payload'
    $v2SumsPath = Join-Path $e2eRoot 'v2.SHA256SUMS.txt'
    $portableExtractDir = Join-Path $e2eRoot 'portable-extract'
    $portableInstallDir = Join-Path $e2eRoot 'portable-install'

    [void](New-Item -ItemType Directory -Path $e2eRoot -Force)
    [void](New-Item -ItemType Directory -Path $dataDir -Force)

    Write-Host ""
    Write-Host "=== Running AetherDroid-Setup.exe E2E Lifecycle Verification ==="
    Write-Host "Sandbox: $e2eRoot"

    try {
        # Step 1: Preflight JSON check
        $pf = Invoke-SetupExe -ExePath $setupExe -Arguments @('preflight', '--dir', $installDir, '--data-dir', $dataDir)
        $pfJson = $pf.Output | ConvertFrom-Json
        if ([string]::IsNullOrWhiteSpace($pfJson.os_arch)) {
            throw "Preflight JSON missing os_arch"
        }
        Write-Host "[PASS 1/8] preflight (os_arch=$($pfJson.os_arch), whpx=$($pfJson.whpx_dll_present), vc_runtime=$($pfJson.vc_runtime_present))"

        # Step 2: Fail-closed negative check (install without --checksums must fail)
        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('install', '--dir', $installDir, '--payload', $payloadDir, '--no-shortcuts', '--no-registry') -ExpectFailure)
        if (Test-Path -LiteralPath (Join-Path $installDir 'AetherDroid.exe')) {
            throw "Unverified install leaked binary into $installDir"
        }
        Write-Host "[PASS 2/8] fail-closed guard rejected install without external --checksums"

        # Step 3: Verified install
        $inst = Invoke-SetupExe -ExePath $setupExe -Arguments @('install', '--dir', $installDir, '--payload', $payloadDir, '--checksums', $installerSumsPath, '--no-shortcuts', '--no-registry')
        foreach ($entry in $installerSumEntries) {
            $installedPath = Join-Path $installDir ($entry.path.Replace('/', '\'))
            if (-not (Test-Path -LiteralPath $installedPath -PathType Leaf)) {
                throw "Installed file missing: $installedPath"
            }
        }
        $origLicSha = Get-Sha256Lower -Path (Join-Path $installDir 'THIRD_PARTY_LICENSES.md')
        $origDocSha = Get-Sha256Lower -Path (Join-Path $installDir 'docs\INSTALLATION.md')
        Write-Host "[PASS 3/8] install -> $($inst.Output.Trim())"

        # Step 4: Verify clean installation
        $ver = Invoke-SetupExe -ExePath $setupExe -Arguments @('verify', '--dir', $installDir)
        Write-Host "[PASS 4/8] verify (clean) -> $($ver.Output.Trim())"

        # Step 5: Corrupt + delete tracked files -> verify MUST fail -> repair -> verify MUST pass
        Write-Utf8NoBom -Path (Join-Path $installDir 'THIRD_PARTY_LICENSES.md') -Content "CORRUPTED-BY-E2E-TEST`n"
        Remove-Item -LiteralPath (Join-Path $installDir 'docs\INSTALLATION.md') -Force
        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('verify', '--dir', $installDir) -ExpectFailure)

        $rep = Invoke-SetupExe -ExePath $setupExe -Arguments @('repair', '--dir', $installDir, '--payload', $payloadDir, '--checksums', $installerSumsPath)
        $verAfterRepair = Invoke-SetupExe -ExePath $setupExe -Arguments @('verify', '--dir', $installDir)
        if ((Get-Sha256Lower -Path (Join-Path $installDir 'THIRD_PARTY_LICENSES.md')) -ne $origLicSha) {
            throw "Repair did not restore original THIRD_PARTY_LICENSES.md digest"
        }
        if ((Get-Sha256Lower -Path (Join-Path $installDir 'docs\INSTALLATION.md')) -ne $origDocSha) {
            throw "Repair did not restore deleted docs/INSTALLATION.md digest"
        }
        Write-Host "[PASS 5/8] corrupt/delete -> verify fail -> repair -> verify pass ($($rep.Output.Trim()) | $($verAfterRepair.Output.Trim()))"

        # Step 6: Upgrade (v1 -> synthetic v2) -> verify -> rollback -> verify v1 restored
        Copy-Item -LiteralPath $payloadDir -Destination $v2PayloadDir -Recurse -Force
        Write-Utf8NoBom -Path (Join-Path $v2PayloadDir 'THIRD_PARTY_LICENSES.md') -Content "AetherDroid v$Version-upgrade-test`n"
        Write-Utf8NoBom -Path (Join-Path $v2PayloadDir 'docs\UPGRADE_MARKER.txt') -Content "v2-added-file`n"
        [void](Write-Sha256SumsFile -RootDir $v2PayloadDir -OutFile $v2SumsPath)
        $v2LicSha = Get-Sha256Lower -Path (Join-Path $v2PayloadDir 'THIRD_PARTY_LICENSES.md')

        $upg = Invoke-SetupExe -ExePath $setupExe -Arguments @('install', '--dir', $installDir, '--payload', $v2PayloadDir, '--checksums', $v2SumsPath, '--no-shortcuts', '--no-registry')
        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('verify', '--dir', $installDir))
        if ((Get-Sha256Lower -Path (Join-Path $installDir 'THIRD_PARTY_LICENSES.md')) -ne $v2LicSha) {
            throw "Upgrade did not commit v2 THIRD_PARTY_LICENSES.md"
        }
        if (-not (Test-Path -LiteralPath (Join-Path $installDir 'docs\UPGRADE_MARKER.txt') -PathType Leaf)) {
            throw "Upgrade did not install v2 docs/UPGRADE_MARKER.txt"
        }
        if (-not (Test-Path -LiteralPath (Join-Path $installDir '.rollback\install_manifest.json') -PathType Leaf)) {
            throw "Upgrade did not create .rollback snapshot"
        }

        $rb = Invoke-SetupExe -ExePath $setupExe -Arguments @('rollback', '--dir', $installDir)
        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('verify', '--dir', $installDir))
        if ((Get-Sha256Lower -Path (Join-Path $installDir 'THIRD_PARTY_LICENSES.md')) -ne $origLicSha) {
            throw "Rollback did not restore v1 THIRD_PARTY_LICENSES.md"
        }
        if (Test-Path -LiteralPath (Join-Path $installDir 'docs\UPGRADE_MARKER.txt')) {
            throw "Rollback did not remove v2-only docs/UPGRADE_MARKER.txt"
        }
        Write-Host "[PASS 6/8] upgrade -> rollback -> verify pass ($($upg.Output.Trim()) | $($rb.Output.Trim()))"

        # Step 7: Clean self-uninstall invoked from the INSTALLED AetherDroid-Setup.exe (P1-03)
        $installedSetupExe = Join-Path $installDir 'AetherDroid-Setup.exe'
        $uninst = Invoke-SetupExe -ExePath $installedSetupExe -Arguments @('uninstall', '--dir', $installDir, '--no-registry')
        $deadline = (Get-Date).AddSeconds(10)
        while ((Test-Path -LiteralPath $installDir) -and ((Get-Date) -lt $deadline)) {
            Start-Sleep -Milliseconds 150
        }
        if (Test-Path -LiteralPath $installDir) {
            $leftovers = Get-ChildItem -LiteralPath $installDir -Force -Recurse | Select-Object -ExpandProperty FullName
            throw "Installed self-uninstall left residual files/dirs in ${installDir}: $($leftovers -join ', ')"
        }
        Write-Host "[PASS 7/8] installed self-uninstall removed AetherDroid-Setup.exe & all dirs ($($uninst.Output.Trim()))"

        # Step 8: Portable ZIP extraction & checksum audit + portable CLI setup lifecycle
        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [System.IO.Compression.ZipFile]::ExtractToDirectory($portableZipPath, $portableExtractDir)
        foreach ($reqPortable in @('portable.flag', 'REDISTRIBUTION_HOLD_NOTICE.txt', 'SHA256SUMS.txt', 'THIRD_PARTY_LICENSES.md', 'docs\INSTALLATION.md', 'AetherDroid.exe', 'aetherdroidd.exe', 'aether-lab.exe', 'AetherDroid-Setup.exe')) {
            $p = Join-Path $portableExtractDir $reqPortable
            if (-not (Test-Path -LiteralPath $p -PathType Leaf)) {
                throw "Portable ZIP missing expected entry: $reqPortable"
            }
        }
        $portableChecked = 0
        foreach ($line in (Get-Content -LiteralPath (Join-Path $portableExtractDir 'SHA256SUMS.txt'))) {
            $trimmed = $line.Trim()
            if ([string]::IsNullOrWhiteSpace($trimmed)) { continue }
            $parts = $trimmed -split '\s+', 2
            $expectedHash = $parts[0].ToLowerInvariant()
            $relPath = $parts[1].Replace('/', '\')
            $actualHash = Get-Sha256Lower -Path (Join-Path $portableExtractDir $relPath)
            if ($actualHash -ne $expectedHash) {
                throw "Portable ZIP SHA-256 mismatch for $($parts[1]): expected $expectedHash, got $actualHash"
            }
            $portableChecked++
        }

        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('install', '--portable', '--dir', $portableInstallDir, '--payload', $payloadDir, '--checksums', $installerSumsPath, '--no-shortcuts', '--no-registry'))
        if (-not (Test-Path -LiteralPath (Join-Path $portableInstallDir '.portable') -PathType Leaf)) {
            throw "Portable install did not write .portable marker"
        }
        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('verify', '--dir', $portableInstallDir))
        [void](Invoke-SetupExe -ExePath $setupExe -Arguments @('uninstall', '--dir', $portableInstallDir, '--no-registry'))
        if (Test-Path -LiteralPath $portableInstallDir) {
            throw "Portable uninstall left residual directory: $portableInstallDir"
        }
        Write-Host "[PASS 8/8] portable ZIP ($portableChecked/8 checksums OK) + portable install/verify/uninstall OK"
        Write-Host "=== E2E SETUP VERIFICATION: ALL 8/8 STAGES PASSED ==="
    } finally {
        if (Test-Path -LiteralPath $e2eRoot) {
            Remove-Item -LiteralPath $e2eRoot -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
