param(
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_competitor_bench.json",
    [ValidateSet("single_instance_hardware_test")]
    [string]$PolicyMode = "single_instance_hardware_test"
)

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force

# Initialize all cleanup state BEFORE acquiring the exclusive GPU reservation (R3-P2-03).
$gpuToken = ""
$ownedMumuIdent = @()
$mumuMgr = "C:\Program Files\Netease\MuMuPlayer\nx_main\MuMuManager.exe"
$mumuPort = 16384
$ownedLdIdent = @()
$ldCon = "C:\LDPlayer\LDPlayer14\ldconsole.exe"
$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$aetherId = "4e92409e-366c-4ac3-b20d-379a01412f95"

function Get-ExactProcessIdentity([int]$PidVal) {
    # Explicit 3-state lookup ("found" | "not_found" | "error") so CIM inspection errors NEVER
    # masquerade as confirmed process exit (R4-P1-07).
    if ($PidVal -le 0) {
        return [pscustomobject]@{ State = "error"; Ident = $null; Error = "invalid pid $PidVal" }
    }
    try {
        $p = Get-CimInstance Win32_Process -Filter "ProcessId=$PidVal" -ErrorAction Stop
    } catch {
        return [pscustomobject]@{ State = "error"; Ident = $null; Error = $_.Exception.Message }
    }
    if ($null -eq $p) {
        return [pscustomobject]@{ State = "not_found"; Ident = $null; Error = "" }
    }
    if (-not $p.CreationDate -or -not $p.ExecutablePath) {
        return [pscustomobject]@{ State = "error"; Ident = $null; Error = "missing CreationDate or ExecutablePath for PID $PidVal" }
    }
    return [pscustomobject]@{
        State = "found"
        Error = ""
        Ident = [pscustomobject]@{
            Pid            = [int]$p.ProcessId
            CreationDate   = $p.CreationDate.ToUniversalTime().ToString("o")
            ExecutablePath = [string]$p.ExecutablePath
        }
    }
}

function Get-MumuIndex0CurrentIdentities([string]$MgrPath) {
    $raw = (& $MgrPath info -v 0 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) { return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "MuMuManager info failed (exit=$LASTEXITCODE)" } }
    try { $obj = $raw | ConvertFrom-Json -ErrorAction Stop } catch { return [pscustomobject]@{ Ok = $false; Idents = @(); Error = $_.Exception.Message } }
    $candPids = @()
    foreach ($prop in @("pid", "headless_pid", "main_pid")) {
        if ($obj.PSObject.Properties[$prop] -and [int]$obj.$prop -gt 0) { $candPids += [int]$obj.$prop }
    }
    $candPids = @($candPids | Select-Object -Unique | Sort-Object)
    if ($candPids.Count -eq 0) { return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "no instance-0 PIDs reported" } }
    $idents = @()
    foreach ($pv in $candPids) {
        $r = Get-ExactProcessIdentity -PidVal $pv
        if ($r.State -ne "found") {
            return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "failed resolving PID ${pv}: $($r.State) $($r.Error)" }
        }
        $idents += $r.Ident
    }
    return [pscustomobject]@{ Ok = $true; Idents = $idents; Error = "" }
}

function Get-LdIndex0CurrentIdentities([string]$ConPath) {
    $row0 = (@(& $ConPath list2 2>&1) | Where-Object { $_ -match '^0,' } | Select-Object -First 1)
    if ($LASTEXITCODE -ne 0 -or -not $row0) { return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "ldconsole list2 failed" } }
    $cols = $row0 -split ','
    if ($cols.Count -lt 7 -or $cols[4] -ne '1') { return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "instance 0 not running" } }
    $candPids = @()
    foreach ($idxCol in @(5, 6)) {
        $pv = 0
        if ([int]::TryParse($cols[$idxCol], [ref]$pv) -and $pv -gt 0) { $candPids += $pv }
    }
    $candPids = @($candPids | Select-Object -Unique | Sort-Object)
    if ($candPids.Count -eq 0) { return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "no instance-0 PIDs reported" } }
    $idents = @()
    foreach ($pv in $candPids) {
        $r = Get-ExactProcessIdentity -PidVal $pv
        if ($r.State -ne "found") {
            return [pscustomobject]@{ Ok = $false; Idents = @(); Error = "failed resolving PID ${pv}: $($r.State) $($r.Error)" }
        }
        $idents += $r.Ident
    }
    return [pscustomobject]@{ Ok = $true; Idents = $idents; Error = "" }
}

function Test-ExactMembershipEqual([object[]]$Expected, [object[]]$Current) {
    if ($null -eq $Expected -or $Expected.Count -eq 0 -or $null -eq $Current -or $Expected.Count -ne $Current.Count) {
        return $false
    }
    $expSorted = @($Expected | Sort-Object Pid)
    $curSorted = @($Current | Sort-Object Pid)
    for ($i = 0; $i -lt $expSorted.Count; $i++) {
        if ($expSorted[$i].Pid -ne $curSorted[$i].Pid -or
            $expSorted[$i].CreationDate -ne $curSorted[$i].CreationDate -or
            -not $expSorted[$i].ExecutablePath.Equals($curSorted[$i].ExecutablePath, [StringComparison]::OrdinalIgnoreCase)) {
            return $false
        }
    }
    return $true
}

function Wait-OwnedIdentitiesExit([object[]]$Idents, [int]$TimeoutSec = 15) {
    if ($null -eq $Idents -or $Idents.Count -eq 0) { return $true }
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    while ((Get-Date) -lt $deadline) {
        $allConfirmedExited = $true
        foreach ($id in $Idents) {
            $r = Get-ExactProcessIdentity -PidVal ([int]$id.Pid)
            if ($r.State -eq "error") {
                # Fail closed on CIM error: NEVER treat inspection error as confirmed exit (R4-P1-07)!
                $allConfirmedExited = $false
                break
            }
            if ($r.State -eq "found" -and $r.Ident.CreationDate -eq $id.CreationDate -and $r.Ident.ExecutablePath.Equals($id.ExecutablePath, [StringComparison]::OrdinalIgnoreCase)) {
                $allConfirmedExited = $false
                break
            }
        }
        if ($allConfirmedExited) { return $true }
        Start-Sleep -Milliseconds 400
    }
    return $false
}

# Launches hardware-accelerated competitor/AetherDroid comparisons: requires explicit single-instance HW approval window
# AND holds an exclusive machine-wide `primary-rx9070xt` hardware reservation for the full duration (P1-15 / R3-P2-03).
# Begin try/finally IMMEDIATELY after reservation acquisition so preflight failures NEVER leak the reservation!
$gpuRes = Enter-AetherLabHwReservation -Resource "primary-rx9070xt" -AgentId "agent-1" -Reason "Competitor GPU benchmark" -TtlMins 30
$gpuToken = [string]$gpuRes.reservation_token

try {
$null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -RamMbPerVm 3072 -HwReservationToken $gpuToken
$ErrorActionPreference = "Continue"
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }

function Measure-DirMb([string[]]$Paths) {
    $sum = 0L
    foreach ($p in $Paths) {
        if (Test-Path $p) {
            $sum += ((Get-ChildItem $p -Recurse -File -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum)
        }
    }
    return [math]::Round($sum / 1MB, 1)
}

function Sample-ProcTree([string[]]$Patterns) {
    $procs = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $n = $_.Name
        foreach ($pat in $Patterns) { if ($n -like $pat) { return $true } }
        return $false
    })
    $ws = [math]::Round((($procs | Measure-Object WorkingSet64 -Sum).Sum) / 1MB, 1)
    $pm = [math]::Round((($procs | Measure-Object PrivateMemorySize64 -Sum).Sum) / 1MB, 1)
    $cpu1 = (($procs | Measure-Object CPU -Sum).Sum)
    Start-Sleep -Seconds 3
    $procs2 = @(Get-Process -ErrorAction SilentlyContinue | Where-Object {
        $n = $_.Name
        foreach ($pat in $Patterns) { if ($n -like $pat) { return $true } }
        return $false
    })
    $cpu2 = (($procs2 | Measure-Object CPU -Sum).Sum)
    $cpuPct = [math]::Round((($cpu2 - $cpu1) / (3.0 * [Environment]::ProcessorCount)) * 100.0, 2)
    return [ordered]@{
        process_count = $procs2.Count
        process_names = @($procs2 | Select-Object -ExpandProperty Name -Unique)
        total_ws_mb = $ws
        total_private_mb = $pm
        idle_cpu_pct = [math]::Max(0.0, $cpuPct)
    }
}

# Measure exact canonical deduplicated native Rust workspace binaries (never double-count case-insensitive paths, R3-P2-02)
$aetherBinCandidates = @(
    "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\aetherdroidd.exe",
    "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\AetherDroid.exe",
    "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\aetherdroid-cli.exe",
    "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\target\release\AetherDroid-Setup.exe"
)
$seenBinPaths = New-Object System.Collections.Generic.HashSet[string] ([StringComparer]::OrdinalIgnoreCase)
$aetherBinPaths = @()
$aetherBinBreakdown = [ordered]@{}
foreach ($bp in $aetherBinCandidates) {
    if (Test-Path -LiteralPath $bp) {
        $canon = [IO.Path]::GetFullPath($bp)
        if ($seenBinPaths.Add($canon)) {
            $aetherBinPaths += $canon
            $aetherBinBreakdown[(Split-Path $canon -Leaf)] = [math]::Round((Get-Item -LiteralPath $canon).Length / 1MB, 2)
        }
    }
}
$aetherBinsMb = Measure-DirMb $aetherBinPaths
$aetherRtMb   = Measure-DirMb @("C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\aether-runtime")
$aetherOsMb   = Measure-DirMb @("C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\aether-os\aetheros-16")

$report = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    host = "AMD Ryzen 7 9700X (8C/16T) | AMD Radeon RX 9070 XT 16 GB | 32 GB DDR5 | Windows 11"
    disk_footprint_mb = [ordered]@{
        aetherdroid_complete = [math]::Round($aetherBinsMb + $aetherRtMb + $aetherOsMb, 1)
        aetherdroid_binaries = $aetherBinsMb
        aetherdroid_binary_breakdown_mb = $aetherBinBreakdown
        aetherdroid_runtime = $aetherRtMb
        aetherdroid_os_image = $aetherOsMb
        ldplayer14_complete = Measure-DirMb @("C:\LDPlayer\LDPlayer14", "C:\LDPlayer\ldmutiplayer")
        mumuplayer_complete = Measure-DirMb @("C:\Program Files\Netease\MuMuPlayer")
    }
    aetherdroid = [ordered]@{}
    mumuplayer = [ordered]@{}
    ldplayer14 = [ordered]@{}
}

Write-Host "=== Complete Disk Footprints (MB) ==="
$report.disk_footprint_mb | ConvertTo-Json | Out-Host

# 1. AetherDroid v0.9.x (2 cold boot trials + idle RAM/CPU + 1024MB AFK comparison)
Write-Host "`n=== 1. Benchmarking AetherDroid v0.9.x (3072MB Gaming + 1024MB AFK) ==="
$verifiedSession = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode -DaemonPort 47290
$myDaemonPid = [int]$verifiedSession.Pid
try { Invoke-AetherLabVerifiedRestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$aetherId/stop" -Method Post -Headers $hdr -TimeoutSec 15 -PolicyMode $PolicyMode | Out-Null } catch {}
Start-Sleep -Seconds 2

# Record ALL AetherDroid boot trials (never discard failed trials, R3-P2-03)
$aetherTrials = @()
$aetherBoots = @()
$aetherIdle3g = $null
for ($trial = 1; $trial -le 2; $trial++) {
    $null = Assert-AetherLabHwReservationReady -Resource "primary-rx9070xt" -Token $gpuToken -PolicyMode $PolicyMode -ErrorAction Stop
    $null = Invoke-AetherLabVerifiedRestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$aetherId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":3072,"vcpus":4,"quickboot_enabled":false}' -PolicyMode $PolicyMode
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $stA = Invoke-AetherLabStartInstance -InstanceId $aetherId -Headers $hdr -PolicyMode $PolicyMode -HwReservationToken $gpuToken -ErrorAction Stop
    $vmPidA = [int]$stA.pid
    $aetherBooted = $false
    for ($i = 0; $i -lt 60; $i++) {
        $bc = (& $adb -s emulator-5562 shell getprop sys.boot_completed 2>$null | Out-String).Trim()
        if ($bc -eq "1") { $aetherBooted = $true; break }
        Start-Sleep -Milliseconds 500
    }
    $sw.Stop()
    $sec = if ($aetherBooted) { [math]::Round($sw.Elapsed.TotalSeconds, 2) } else { $null }
    $aetherTrials += [ordered]@{ trial = $trial; booted = $aetherBooted; cold_boot_sec = $sec; vm_pid = $vmPidA }
    if ($null -ne $sec) { $aetherBoots += $sec }
    Write-Host "  AetherDroid 3GB Trial ${trial}: booted=$aetherBooted cold_boot=${sec}s (pid=$vmPidA)"
    if ($trial -eq 2 -and $aetherBooted) {
        Start-Sleep -Seconds 6
        $pList = @($vmPidA)
        if ($myDaemonPid) { $pList += $myDaemonPid }
        $procsA = @(Get-Process -Id $pList -ErrorAction SilentlyContinue)
        $c1 = (($procsA | Measure-Object CPU -Sum).Sum)
        Start-Sleep -Seconds 3
        $procsA2 = @(Get-Process -Id $pList -ErrorAction SilentlyContinue)
        $c2 = (($procsA2 | Measure-Object CPU -Sum).Sum)
        $aetherIdle3g = [ordered]@{
            process_count = $procsA2.Count
            process_names = @($procsA2 | Select-Object -ExpandProperty Name -Unique)
            total_ws_mb = [math]::Round((($procsA2 | Measure-Object WorkingSet64 -Sum).Sum) / 1MB, 1)
            total_private_mb = [math]::Round((($procsA2 | Measure-Object PrivateMemorySize64 -Sum).Sum) / 1MB, 1)
            idle_cpu_pct = [math]::Max(0.0, [math]::Round((($c2 - $c1) / (3.0 * [Environment]::ProcessorCount)) * 100.0, 2))
        }
        $guestMem = (& $adb -s emulator-5562 shell "grep -E 'MemTotal|MemAvailable' /proc/meminfo" 2>$null | Out-String).Trim()
        $aetherIdle3g.guest_meminfo = ($guestMem -replace "`r?`n", "; ")
        # Measure Mindustry gfxinfo p50/p95 on AetherDroid
        & $adb -s emulator-5562 shell dumpsys gfxinfo io.anuke.mindustry reset 2>$null | Out-Null
        & $adb -s emulator-5562 shell monkey -p io.anuke.mindustry -c android.intent.category.LAUNCHER 1 2>&1 | Out-Null
        Start-Sleep -Seconds 5
        & $adb -s emulator-5562 shell input tap 640 360 2>$null
        Start-Sleep -Seconds 2
        $gfx = (& $adb -s emulator-5562 shell dumpsys gfxinfo io.anuke.mindustry 2>$null | Out-String)
        $p50 = if ($gfx -match "50th percentile:\s*(\d+)ms") { [int]$Matches[1] } else { $null }
        $p95 = if ($gfx -match "95th percentile:\s*(\d+)ms") { [int]$Matches[1] } else { $null }
        $p99 = if ($gfx -match "99th percentile:\s*(\d+)ms") { [int]$Matches[1] } else { $null }
        $aetherIdle3g.mindustry_p50_ms = $p50
        $aetherIdle3g.mindustry_p95_ms = $p95
        $aetherIdle3g.mindustry_p99_ms = $p99
        & $adb -s emulator-5562 shell am force-stop io.anuke.mindustry 2>$null
    }
    # Require confirmed AetherDroid shutdown (never suppress /stop failures before competitor launch, P1-15)
    $null = Invoke-AetherLabVerifiedRestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$aetherId/stop" -Method Post -Headers $hdr -TimeoutSec 25 -PolicyMode $PolicyMode
    $aetherStopped = $false
    for ($w = 0; $w -lt 25; $w++) {
        $allInsts = @(Invoke-AetherLabVerifiedRestMethod -Uri "http://127.0.0.1:47290/api/v1/instances" -Headers $hdr -TimeoutSec 5 -PolicyMode $PolicyMode)
        $mineA = $allInsts | Where-Object { $_.config.id -eq $aetherId } | Select-Object -First 1
        if ($mineA -and [string]$mineA.metrics.state -eq "stopped" -and -not (Get-Process -Id $vmPidA -ErrorAction SilentlyContinue)) {
            $aetherStopped = $true
            break
        }
        Start-Sleep -Milliseconds 400
    }
    if (-not $aetherStopped) {
        throw "[AetherLab FAIL-CLOSED] AetherDroid VM PID $vmPidA did not confirm stopped state; aborting before subsequent trials or competitor launches."
    }
    Start-Sleep -Seconds 2
}
$report.aetherdroid = [ordered]@{
    android_version = "Android 16 (AetherOS 16, Linux 6.12.38 source-built)"
    total_trials = $aetherTrials.Count
    booted_trials = $aetherBoots.Count
    cold_boot_trials = $aetherTrials
    cold_boot_trials_sec = $aetherBoots
    cold_boot_avg_sec = if ($aetherBoots.Count -gt 0) { [math]::Round(($aetherBoots | Measure-Object -Average).Average, 2) } else { $null }
    idle_3gb_profile = $aetherIdle3g
}

# 2. MuMuPlayer live benchmark (full GPU reservation + immediate pre-launch revalidation + strict owned-PID proof, P1-13 / P1-15)
Write-Host "`n=== 2. Benchmarking installed MuMuPlayer ==="
$mumuLaunchAttempted = $false
if (Test-Path $mumuMgr) {
    $null = Assert-AetherLabHwReservationReady -Resource "primary-rx9070xt" -Token $gpuToken -PolicyMode $PolicyMode -ErrorAction Stop
    $mumuInfoRaw = (& $mumuMgr info -v 0 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED] MuMuManager info -v 0 failed (exit=$LASTEXITCODE); refusing unverified competitor launch."
    }
    $mumuObj = $mumuInfoRaw | ConvertFrom-Json -ErrorAction Stop
    if ($mumuObj.is_process_started -ne $false) {
        throw "[AetherLab FAIL-CLOSED] MuMuPlayer index 0 is not positively confirmed stopped (is_process_started=$($mumuObj.is_process_started)); refusing to touch user instance."
    }
    # P1-13: Revalidate coordinator readiness, gaming exclusion & GPU reservation IMMEDIATELY before launch!
    $null = Assert-AetherLabHwReservationReady -Resource "primary-rx9070xt" -Token $gpuToken -PolicyMode $PolicyMode -ErrorAction Stop
    $mumuLaunchAttempted = $true
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $mumuMgr control -v 0 launch 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) {
        Invoke-AetherLabEmergencyStop -Reason "MuMuManager launch returned non-zero exit=$LASTEXITCODE after launch attempt" -By "competitor-bench"
        throw "[AetherLab FAIL-CLOSED] MuMuManager launch failed (exit=$LASTEXITCODE); armed EMERGENCY_STOP."
    }
    # Require ALL manager-reported instance-0 PIDs to resolve with exact identities (never partial subset, R4-P1-07)
    $ownedMumuIdent = @()
    for ($k = 0; $k -lt 15; $k++) {
        Start-Sleep -Milliseconds 500
        $mRes = Get-MumuIndex0CurrentIdentities -MgrPath $mumuMgr
        if ($mRes.Ok -and $mRes.Idents.Count -gt 0) {
            $ownedMumuIdent = $mRes.Idents
            break
        }
    }
    if ($ownedMumuIdent.Count -eq 0) {
        Invoke-AetherLabEmergencyStop -Reason "MuMuPlayer index 0 launched but complete exact process identity could not be established" -By "competitor-bench"
        throw "[AetherLab FAIL-CLOSED] Could not establish complete exact ownership for launched MuMuPlayer index 0; armed EMERGENCY_STOP."
    }
    if ($mumuObj.adb_port) { $mumuPort = [int]$mumuObj.adb_port }
    $mumuBooted = $false
    for ($i = 0; $i -lt 90; $i++) {
        & $adb connect "127.0.0.1:$mumuPort" 2>&1 | Out-Null
        $bc = (& $adb -s "127.0.0.1:$mumuPort" shell getprop sys.boot_completed 2>$null | Out-String).Trim()
        if ($bc -eq "1") { $mumuBooted = $true; break }
        Start-Sleep -Seconds 1
    }
    $sw.Stop()
    $mumuBootSec = if ($mumuBooted) { [math]::Round($sw.Elapsed.TotalSeconds, 2) } else { $null }
    Start-Sleep -Seconds 6
    $mumuSample = Sample-ProcTree @("MuMu*", "Nemu*")
    $mumuVer = if ($mumuBooted) { (& $adb -s "127.0.0.1:$mumuPort" shell getprop ro.build.version.release 2>$null | Out-String).Trim() } else { "unknown" }
    $mumuMem = if ($mumuBooted) { ((& $adb -s "127.0.0.1:$mumuPort" shell "grep -E 'MemTotal|MemAvailable' /proc/meminfo" 2>$null | Out-String).Trim() -replace "`r?`n", "; ") } else { "" }
    Write-Host ("  MuMuPlayer: booted={0} in {1}s | Android {2} | WS={3} MB | PM={4} MB | CPU={5}%" -f $mumuBooted, $mumuBootSec, $mumuVer, $mumuSample.total_ws_mb, $mumuSample.total_private_mb, $mumuSample.idle_cpu_pct)
    $report.mumuplayer = [ordered]@{
        booted = $mumuBooted
        android_version = $mumuVer
        adb_port = $mumuPort
        cold_boot_sec = $mumuBootSec
        idle_metrics = $mumuSample
        guest_meminfo = $mumuMem
    }
    # Re-read live manager index-0 membership immediately before shutdown (R4-P1-07)
    $curMumu = Get-MumuIndex0CurrentIdentities -MgrPath $mumuMgr
    if ($curMumu.Ok -and (Test-ExactMembershipEqual $ownedMumuIdent $curMumu.Idents)) {
        & $mumuMgr control -v 0 shutdown 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "[AetherLab FAIL-CLOSED] MuMuManager shutdown failed (exit=$LASTEXITCODE)."
        }
        if (-not (Wait-OwnedIdentitiesExit $ownedMumuIdent 15)) {
            throw "[AetherLab FAIL-CLOSED] Owned MuMuPlayer index 0 processes did not exit within 15s after shutdown."
        }
        $ownedMumuIdent = @()
        $mumuLaunchAttempted = $false
        & $adb disconnect "127.0.0.1:$mumuPort" 2>&1 | Out-Null
    } else {
        Invoke-AetherLabEmergencyStop -Reason "MuMuPlayer index 0 membership changed or became unverified before shutdown" -By "competitor-bench"
        throw "[AetherLab FAIL-CLOSED] Refusing MuMuPlayer shutdown because current manager membership did not match owned identities; armed EMERGENCY_STOP."
    }
} else {
    $report.mumuplayer = [ordered]@{ installed = $false }
}

# 3. LDPlayer 14 live benchmark (full GPU reservation + immediate pre-launch revalidation + strict owned-PID proof, P1-13 / P1-15)
Write-Host "`n=== 3. Benchmarking installed LDPlayer 14 ==="
$ldLaunchAttempted = $false
if (Test-Path $ldCon) {
    $null = Assert-AetherLabHwReservationReady -Resource "primary-rx9070xt" -Token $gpuToken -PolicyMode $PolicyMode -ErrorAction Stop
    $ldList = (& $ldCon list2 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED] ldconsole list2 failed (exit=$LASTEXITCODE); refusing unverified competitor launch."
    }
    Write-Host "  LDPlayer list2: $ldList"
    $ldPreRunning = (& $ldCon isrunning --index 0 2>&1 | Out-String).Trim()
    $ldRow0Pre = ($ldList -split "`r?`n" | Where-Object { $_ -match '^0,' } | Select-Object -First 1)
    if ($LASTEXITCODE -ne 0 -or $ldPreRunning -ne "stop" -or (-not ($ldRow0Pre -match '^0,[^,]*,\d+,\d+,0,'))) {
        throw "[AetherLab FAIL-CLOSED] LDPlayer index 0 is not positively confirmed stopped (isrunning='$ldPreRunning', row='$ldRow0Pre'); refusing to touch user instance."
    }
    # Snapshot pre-existing ADB serials BEFORE launch (requiring exit code 0) so LDPlayer cannot claim an unrelated guest (R3-P2-03).
    $preAdbLines = @(& $adb devices 2>&1)
    $preAdbOk = ($LASTEXITCODE -eq 0 -and ($preAdbLines -join "`n") -match 'List of devices attached')
    $preLdSerials = if ($preAdbOk) {
        @($preAdbLines | ForEach-Object { if ($_ -match '^(\S+)\s+(device|offline|unauthorized)\b') { $Matches[1] } })
    } else { @() }
    # P1-13: Revalidate coordinator readiness, gaming exclusion & GPU reservation IMMEDIATELY before launch!
    $null = Assert-AetherLabHwReservationReady -Resource "primary-rx9070xt" -Token $gpuToken -PolicyMode $PolicyMode -ErrorAction Stop
    $ldLaunchAttempted = $true
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $ldCon launch --index 0 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) {
        Invoke-AetherLabEmergencyStop -Reason "ldconsole launch returned non-zero exit=$LASTEXITCODE after launch attempt" -By "competitor-bench"
        throw "[AetherLab FAIL-CLOSED] ldconsole launch failed (exit=$LASTEXITCODE); armed EMERGENCY_STOP."
    }
    # Require ALL ldconsole list2 index-0 PIDs to resolve with exact identities (never partial subset, R4-P1-07)
    $ownedLdIdent = @()
    for ($k = 0; $k -lt 20; $k++) {
        Start-Sleep -Milliseconds 500
        $lRes = Get-LdIndex0CurrentIdentities -ConPath $ldCon
        if ($lRes.Ok -and $lRes.Idents.Count -gt 0) {
            $ownedLdIdent = $lRes.Idents
            break
        }
    }
    if ($ownedLdIdent.Count -eq 0) {
        Invoke-AetherLabEmergencyStop -Reason "LDPlayer index 0 launched but complete exact process identity could not be established" -By "competitor-bench"
        throw "[AetherLab FAIL-CLOSED] Could not establish complete exact ownership for launched LDPlayer index 0; armed EMERGENCY_STOP."
    }
    $ldBooted = $false
    $ldSerial = $null
    for ($i = 0; $i -lt 90; $i++) {
        if (-not $preAdbOk) { break }
        $running = (& $ldCon isrunning --index 0 2>&1 | Out-String).Trim()
        $ldRow0 = (@(& $ldCon list2 2>&1) | Where-Object { $_ -match '^0,' } | Select-Object -First 1)
        if ($running -eq "running" -and $ldRow0 -match '^0,[^,]*,\d+,\d+,1,') {
            $curAdbLines = @(& $adb devices 2>&1)
            if ($LASTEXITCODE -eq 0) {
                $curSerials = @($curAdbLines | ForEach-Object { if ($_ -match '^(\S+)\s+device\b') { $Matches[1] } })
                $newCandidates = @($curSerials | Where-Object { $preLdSerials -notcontains $_ -and $_ -match '^(emulator-5554|127\.0\.0\.1:5555)$' })
                if ($newCandidates.Count -gt 0) {
                    $cand = $newCandidates[0]
                    $bc = (& $adb -s $cand shell getprop sys.boot_completed 2>$null | Out-String).Trim()
                    if ($LASTEXITCODE -eq 0 -and $bc -eq "1") { $ldSerial = $cand; $ldBooted = $true; break }
                }
            }
        }
        Start-Sleep -Seconds 1
    }
    $sw.Stop()
    $ldBootSec = if ($ldBooted) { [math]::Round($sw.Elapsed.TotalSeconds, 2) } else { $null }
    Start-Sleep -Seconds 6
    $ldSample = Sample-ProcTree @("dnplayer*", "Ld9Box*", "LdVBox*", "ld*", "VirtualBox*")
    $ldVer = if ($ldBooted) { (& $adb -s $ldSerial shell getprop ro.build.version.release 2>$null | Out-String).Trim() } else { "unknown" }
    $ldMem = if ($ldBooted) { ((& $adb -s $ldSerial shell "grep -E 'MemTotal|MemAvailable' /proc/meminfo" 2>$null | Out-String).Trim() -replace "`r?`n", "; ") } else { "" }
    Write-Host ("  LDPlayer 14: booted={0} in {1}s | Android {2} | WS={3} MB | PM={4} MB | CPU={5}%" -f $ldBooted, $ldBootSec, $ldVer, $ldSample.total_ws_mb, $ldSample.total_private_mb, $ldSample.idle_cpu_pct)
    $report.ldplayer14 = [ordered]@{
        booted = $ldBooted
        android_version = $ldVer
        cold_boot_sec = $ldBootSec
        idle_metrics = $ldSample
        guest_meminfo = $ldMem
    }
    $curLd = Get-LdIndex0CurrentIdentities -ConPath $ldCon
    if ($curLd.Ok -and (Test-ExactMembershipEqual $ownedLdIdent $curLd.Idents)) {
        & $ldCon quit --index 0 2>&1 | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "[AetherLab FAIL-CLOSED] ldconsole quit --index 0 failed (exit=$LASTEXITCODE)."
        }
        if (-not (Wait-OwnedIdentitiesExit $ownedLdIdent 15)) {
            throw "[AetherLab FAIL-CLOSED] Owned LDPlayer index 0 processes did not exit within 15s after quit."
        }
        $ownedLdIdent = @()
        $ldLaunchAttempted = $false
    } else {
        Invoke-AetherLabEmergencyStop -Reason "LDPlayer index 0 membership changed or became unverified before quit" -By "competitor-bench"
        throw "[AetherLab FAIL-CLOSED] Refusing LDPlayer quit because current manager membership did not match owned identities; armed EMERGENCY_STOP."
    }
} else {
    $report.ldplayer14 = [ordered]@{ installed = $false }
}

$report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host "`nSaved fair competitor benchmark to $OutJson"
} finally {
    $cleanupUnresolved = $false
    if ($ownedMumuIdent.Count -gt 0 -and (Test-Path $mumuMgr)) {
        try {
            $curM = Get-MumuIndex0CurrentIdentities -MgrPath $mumuMgr
            if ($curM.Ok -and (Test-ExactMembershipEqual $ownedMumuIdent $curM.Idents)) {
                & $mumuMgr control -v 0 shutdown 2>&1 | Out-Null
                if ($LASTEXITCODE -ne 0 -or -not (Wait-OwnedIdentitiesExit $ownedMumuIdent 10)) {
                    $cleanupUnresolved = $true
                    Write-Warning "[AetherLab WARNING] MuMuPlayer cleanup shutdown returned exit=$LASTEXITCODE or timed out."
                } else {
                    $mumuLaunchAttempted = $false
                }
                & $adb disconnect "127.0.0.1:$mumuPort" 2>&1 | Out-Null
            } elseif (-not (Wait-OwnedIdentitiesExit $ownedMumuIdent 1)) {
                $cleanupUnresolved = $true
                Write-Warning "[AetherLab WARNING] Owned MuMuPlayer processes still running with mismatched manager membership; refusing blind shutdown."
            } else {
                $mumuLaunchAttempted = $false
            }
        } catch {
            $cleanupUnresolved = $true
            Write-Warning "[AetherLab WARNING] Exception during MuMuPlayer cleanup: $($_.Exception.Message)"
        }
    } elseif ($mumuLaunchAttempted) {
        $cleanupUnresolved = $true
        Write-Warning "[AetherLab WARNING] MuMuPlayer launch was attempted without resolved post-launch ownership/cleanup (P1-13)."
    }
    if ($ownedLdIdent.Count -gt 0 -and (Test-Path $ldCon)) {
        try {
            $curL = Get-LdIndex0CurrentIdentities -ConPath $ldCon
            if ($curL.Ok -and (Test-ExactMembershipEqual $ownedLdIdent $curL.Idents)) {
                & $ldCon quit --index 0 2>&1 | Out-Null
                if ($LASTEXITCODE -ne 0 -or -not (Wait-OwnedIdentitiesExit $ownedLdIdent 10)) {
                    $cleanupUnresolved = $true
                    Write-Warning "[AetherLab WARNING] LDPlayer cleanup quit returned exit=$LASTEXITCODE or timed out."
                } else {
                    $ldLaunchAttempted = $false
                }
            } elseif (-not (Wait-OwnedIdentitiesExit $ownedLdIdent 1)) {
                $cleanupUnresolved = $true
                Write-Warning "[AetherLab WARNING] Owned LDPlayer processes still running with mismatched manager membership; refusing blind quit."
            } else {
                $ldLaunchAttempted = $false
            }
        } catch {
            $cleanupUnresolved = $true
            Write-Warning "[AetherLab WARNING] Exception during LDPlayer cleanup: $($_.Exception.Message)"
        }
    } elseif ($ldLaunchAttempted) {
        $cleanupUnresolved = $true
        Write-Warning "[AetherLab WARNING] LDPlayer launch was attempted without resolved post-launch ownership/cleanup (P1-13)."
    }
    $estopConfirmed = $true
    if ($cleanupUnresolved) {
        $estopConfirmed = $false
        try {
            $null = Invoke-AetherLabEmergencyStop -Reason "Unresolved competitor emulator cleanup in run_v09x_competitor_bench.ps1" -By "competitor-bench-finally"
            $estopConfirmed = $true
        } catch {
            Write-Warning "[AetherLab CRITICAL] Failed confirming EMERGENCY_STOP after unresolved competitor cleanup; keeping GPU reservation held: $($_.Exception.Message)"
        }
    }
    # P1-13: NEVER release primary-rx9070xt exclusivity if an unresolved launch failed to confirm EMERGENCY_STOP!
    if ($gpuToken -and $estopConfirmed) {
        Exit-AetherLabHwReservation -Resource "primary-rx9070xt" -Token $gpuToken
    }
    if (-not $estopConfirmed) {
        throw "[AetherLab FAIL-CLOSED] Unresolved competitor cleanup and unconfirmed EMERGENCY_STOP; GPU reservation intentionally retained."
    }
}
