param(
    [string]$InstanceId = "4e92409e-366c-4ac3-b20d-379a01412f95",
    [string]$Serial = "emulator-5562",
    [int]$DurationMinutes = 5,
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_stability_soak.json",
    [ValidateSet("safe_software_qa", "single_instance_hardware_test")]
    [string]$PolicyMode = "safe_software_qa"
)

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force
$null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -RamMbPerVm 2048
$ErrorActionPreference = "Continue"
$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }

$startUtc = (Get-Date).ToUniversalTime()
$swTotal = [System.Diagnostics.Stopwatch]::StartNew()
$samples = New-Object System.Collections.ArrayList
$cycles = 0
$streamChecks = 0
$streamPassed = 0
$appLaunches = 0
$appPassed = 0
$midSoakRestartVerified = $false
$errors = New-Object System.Collections.ArrayList

$myDaemonPid = (Get-NetTCPConnection -LocalPort 47290 -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty OwningProcess)
# Boot instance cleanly (never touch unrelated VMs)
try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 12 | Out-Null } catch {}
Start-Sleep -Seconds 1
$null = Assert-AetherLabStillSafe -ErrorAction Stop
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":2048,"vcpus":4,"quickboot_enabled":false}' -ErrorAction Stop
$stInit = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ErrorAction Stop
$trackedVmPid = [int]$stInit.pid
for ($i = 0; $i -lt 55; $i++) {
    if (((& $adb -s $Serial shell getprop sys.boot_completed 2>$null | Out-String).Trim()) -eq "1") { break }
    Start-Sleep -Seconds 1
}
& $adb -s $Serial shell wm dismiss-keyguard 2>$null

$rotationApps = @("io.anuke.mindustry", "com.uberspot.a2048", "com.artifex.mupdf.viewer.app", "com.agateau.tinywheels.android", "com.unciv.app")
$deadline = [DateTime]::UtcNow.AddMinutes($DurationMinutes)

Write-Host "=== Starting Real Continuous Multi-Workload Stability Soak (${DurationMinutes} min target) ==="
while ([DateTime]::UtcNow -lt $deadline) {
    $null = Assert-AetherLabStillSafe -ErrorAction Stop
    $cycles++
    $pkg = $rotationApps[($cycles - 1) % $rotationApps.Count]
    $appLaunches++
    & $adb -s $Serial shell monkey -p $pkg -c android.intent.category.LAUNCHER 1 2>&1 | Out-Null
    Start-Sleep -Seconds 4
    & $adb -s $Serial shell input tap 640 360 2>$null
    Start-Sleep -Milliseconds 500
    & $adb -s $Serial shell input swipe 320 360 920 360 150 2>$null
    Start-Sleep -Seconds 2

    $pidApp = (& $adb -s $Serial shell pidof $pkg 2>$null | Out-String).Trim()
    if ($pidApp) { $appPassed++ } else { [void]$errors.Add("Cycle ${cycles}: $pkg exited") }

    # Check live SHM v2 screen.jpg + health
    $streamChecks++
    try {
        $resp = Invoke-WebRequest -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/screen.jpg" -Headers $hdr -TimeoutSec 6
        if ($resp.StatusCode -eq 200 -and $resp.Content.Length -gt 5000) { $streamPassed++ } else { [void]$errors.Add("Cycle ${cycles}: bad screen.jpg") }
    } catch {
        [void]$errors.Add("Cycle ${cycles}: screen.jpg err $($_.Exception.Message)")
    }

    # Sample memory & process health strictly for our tracked VM & daemon PIDs
    $vm = if ($trackedVmPid -gt 0) { Get-Process -Id $trackedVmPid -ErrorAction SilentlyContinue } else { $null }
    $dm = if ($myDaemonPid) { Get-Process -Id $myDaemonPid -ErrorAction SilentlyContinue } else { $null }
    if (-not $vm) {
        [void]$errors.Add("Cycle ${cycles}: VM process died!")
        break
    }
    $sObj = [ordered]@{
        cycle = $cycles
        elapsed_sec = [math]::Round($swTotal.Elapsed.TotalSeconds, 1)
        vm_pid = $trackedVmPid
        app = $pkg
        app_alive = [bool]$pidApp
        vm_ws_mb = [math]::Round($vm.WorkingSet64 / 1MB, 1)
        vm_pm_mb = [math]::Round($vm.PrivateMemorySize64 / 1MB, 1)
        daemon_ws_mb = if ($dm) { [math]::Round($dm.WorkingSet64 / 1MB, 1) } else { 0 }
        daemon_pm_mb = if ($dm) { [math]::Round($dm.PrivateMemorySize64 / 1MB, 1) } else { 0 }
    }
    [void]$samples.Add($sObj)
    Write-Host ("  [t={0}s] cycle={1} app={2} alive={3} | VM WS={4}MB PM={5}MB | Daemon WS={6}MB" -f $sObj.elapsed_sec, $cycles, $pkg, $sObj.app_alive, $sObj.vm_ws_mb, $sObj.vm_pm_mb, $sObj.daemon_ws_mb)

    & $adb -s $Serial shell am force-stop $pkg 2>$null
    # On cycle 6, exercise a verified mid-soak clean stop + restart cycle (PID replacement + boot_completed, P1-11)!
    if ($cycles -eq 6) {
        Write-Host "  [Soak] Exercising mid-soak clean stop + restart cycle..."
        $prevPid = $trackedVmPid
        $stopOk = $false
        try {
            Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 15 | Out-Null
            $stopOk = $true
        } catch {
            [void]$errors.Add("Cycle 6 mid-soak stop failed: $($_.Exception.Message)")
        }
        Start-Sleep -Seconds 2
        $null = Assert-AetherLabStillSafe -ErrorAction Stop
        $stMid = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ErrorAction Stop
        $trackedVmPid = [int]$stMid.pid
        $rebooted = $false
        for ($i = 0; $i -lt 55; $i++) {
            if (((& $adb -s $Serial shell getprop sys.boot_completed 2>$null | Out-String).Trim()) -eq "1") {
                $rebooted = $true
                break
            }
            Start-Sleep -Seconds 1
        }
        $pidChanged = ($trackedVmPid -gt 0 -and $trackedVmPid -ne $prevPid)
        $midSoakRestartVerified = ($stopOk -and $pidChanged -and $rebooted)
        if (-not $midSoakRestartVerified) {
            [void]$errors.Add("Cycle 6 restart check incomplete: stopOk=$stopOk pidChanged=$pidChanged rebooted=$rebooted")
        }
        & $adb -s $Serial shell wm dismiss-keyguard 2>$null
    }
    Start-Sleep -Seconds 6
}
$swTotal.Stop()

# Clean stop at end
try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 12 | Out-Null } catch {}

$firstVmWs = if ($samples.Count -gt 0) { $samples[0].vm_ws_mb } else { 0 }
$lastVmWs = if ($samples.Count -gt 0) { $samples[$samples.Count - 1].vm_ws_mb } else { 0 }
$firstDmWs = if ($samples.Count -gt 0) { $samples[0].daemon_ws_mb } else { 0 }
$lastDmWs = if ($samples.Count -gt 0) { $samples[$samples.Count - 1].daemon_ws_mb } else { 0 }

$result = [ordered]@{
    started_utc = $startUtc.ToString("o")
    finished_utc = (Get-Date).ToUniversalTime().ToString("o")
    measured_elapsed_sec = [math]::Round($swTotal.Elapsed.TotalSeconds, 1)
    measured_elapsed_min = [math]::Round($swTotal.Elapsed.TotalMinutes, 2)
    cycles_completed = $cycles
    app_launches = $appLaunches
    app_passed = $appPassed
    stream_checks = $streamChecks
    stream_passed = $streamPassed
    mid_soak_restart_exercised = $midSoakRestartVerified
    vm_ws_start_mb = $firstVmWs
    vm_ws_end_mb = $lastVmWs
    vm_ws_delta_mb = [math]::Round($lastVmWs - $firstVmWs, 1)
    daemon_ws_start_mb = $firstDmWs
    daemon_ws_end_mb = $lastDmWs
    daemon_ws_delta_mb = [math]::Round($lastDmWs - $firstDmWs, 1)
    errors = $errors
    samples = $samples
}
$result | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host ("`nSOAK COMPLETE: elapsed={0}m ({1}s) | apps={2}/{3} | stream={4}/{5} | VM WS delta={6}MB | Daemon WS delta={7}MB | errors={8}" -f `
    $result.measured_elapsed_min, $result.measured_elapsed_sec, $appPassed, $appLaunches, $streamPassed, $streamChecks, $result.vm_ws_delta_mb, $result.daemon_ws_delta_mb, $errors.Count)
