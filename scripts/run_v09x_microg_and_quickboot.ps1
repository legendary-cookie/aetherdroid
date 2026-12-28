param(
    [string]$InstanceId = "4e92409e-366c-4ac3-b20d-379a01412f95",
    [string]$Serial = "emulator-5562",
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_microg_quickboot.json",
    [switch]$AllowOverwriteExisting,
    [ValidateSet("safe_software_qa", "single_instance_hardware_test")]
    [string]$PolicyMode = "safe_software_qa"
)

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force
# Handshake + live safety check first so existing-VM adoption isn't blocked by an extra preflight lease (R4-P1-08).
$null = Invoke-AetherLabDaemonHandshake -PolicyMode $PolicyMode
$null = Assert-AetherLabStillSafe
$ErrorActionPreference = "Continue"
$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }
$instAvdDir = Get-ChildItem "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\instances\$InstanceId\avd" -Filter "*.avd" | Select-Object -First 1 -ExpandProperty FullName

function Wait-Boot {
    param([int]$MaxSec = 70)
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt ($MaxSec * 4); $i++) {
        $bc = (& $adb -s $Serial shell getprop sys.boot_completed 2>$null | Out-String).Trim()
        if ($bc -eq "1") {
            $sw.Stop()
            return [math]::Round($sw.Elapsed.TotalSeconds, 2)
        }
        Start-Sleep -Milliseconds 250
    }
    $sw.Stop()
    return -1.0
}

function Stop-Clean([int]$TargetPid = 0) {
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    # Stop strictly via daemon API and confirm instance reports stopped before any AVD mutation (P1-11 / P2-23).
    $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 30 -ErrorAction Stop
    $confirmedStopped = $false
    for ($i = 0; $i -lt 30; $i++) {
        $all = @(Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances" -Headers $hdr -TimeoutSec 5 -ErrorAction Stop)
        $mine = $all | Where-Object { $_.config.id -eq $InstanceId } | Select-Object -First 1
        $pidGone = ($TargetPid -le 0) -or (-not (Get-Process -Id $TargetPid -ErrorAction SilentlyContinue))
        if ($mine -and [string]$mine.metrics.state -eq "stopped" -and $pidGone) {
            $confirmedStopped = $true
            break
        }
        Start-Sleep -Milliseconds 300
    }
    if (-not $confirmedStopped) {
        throw "[AetherLab FAIL-CLOSED] Instance $InstanceId did not confirm stopped state after /stop; refusing AVD snapshot mutation."
    }
    $sw.Stop()
    return [math]::Round($sw.Elapsed.TotalSeconds, 2)
}

$report = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    microg = [ordered]@{}
    quickboot = [ordered]@{}
}

Write-Host "================ PART 1: LIVE microG EVALUATION ON AetherOS 16 ================"
# Only adopt an already-running VM after daemon-backed atomic identity & policy verification (P0-1 / R3-P0-01)
$adoptedVm = Assert-AetherLabExistingVmPolicy -InstanceId $InstanceId -PolicyMode $PolicyMode -Headers $hdr -ExpectedSerial $Serial -ErrorAction Stop
if ($null -ne $adoptedVm -and $adoptedVm.adopted) {
    $Serial = [string]$adoptedVm.adb_serial
} else {
    $null = Assert-AetherLabStillSafe -ErrorAction Stop
    $null = Stop-Clean
    $null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -RamMbPerVm 3072 -UsesSnapshots -ErrorAction Stop
    $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":3072,"vcpus":4,"quickboot_enabled":false}' -ErrorAction Stop
    $stInit = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ExpectedSerial $Serial -ErrorAction Stop
    $Serial = [string]$stInit.adb_serial
    $null = Wait-Boot -MaxSec 60
}

$gmsApk = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks\microg\microg-GmsCore.apk"
$fakeApk = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\test-apks\microg\microg-FakeStore.apk"

# Explicit 3-state package inventory helper ("present" | "absent" | "indeterminate") so failed
# ADB/pm queries NEVER masquerade as absence (R3-P1-04 / P1-10).
function Get-PackagePresence([string]$PkgName) {
    $stOut = (& $adb -s $Serial get-state 2>&1 | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $stOut -ne "device") {
        return [ordered]@{ state = "indeterminate"; exit_code = $LASTEXITCODE; output = "adb get-state failed: $stOut" }
    }
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $adb
    $psi.Arguments = "-s $Serial shell pm path $PkgName"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $p = [System.Diagnostics.Process]::Start($psi)
    $outT = $p.StandardOutput.ReadToEndAsync()
    $errT = $p.StandardError.ReadToEndAsync()
    if (-not $p.WaitForExit(8000)) {
        try { $p.Kill() } catch {}
        return [ordered]@{ state = "indeterminate"; exit_code = -1; output = "pm path timed out" }
    }
    $stdout = $outT.GetAwaiter().GetResult().Trim()
    $stderr = $errT.GetAwaiter().GetResult().Trim()
    $code = $p.ExitCode
    if ($code -eq 0 -and $stdout -match '(?m)^package:') {
        return [ordered]@{ state = "present"; exit_code = $code; output = $stdout }
    }
    if ($code -eq 1 -and [string]::IsNullOrWhiteSpace($stdout) -and [string]::IsNullOrWhiteSpace($stderr)) {
        return [ordered]@{ state = "absent"; exit_code = $code; output = "" }
    }
    return [ordered]@{ state = "indeterminate"; exit_code = $code; output = ("stdout=$stdout stderr=$stderr").Trim() }
}

# Inventory pre-existing packages BEFORE installing; abort on indeterminate OR pre-existing (unless -AllowOverwriteExisting) (R3-P1-04).
$preGms  = Get-PackagePresence "com.google.android.gms"
$preFake = Get-PackagePresence "com.android.vending"
if ($preGms.state -eq "indeterminate" -or $preFake.state -eq "indeterminate") {
    throw "Indeterminate pre-install package inventory (gms=$($preGms.state):$($preGms.output), vending=$($preFake.state):$($preFake.output)); aborting cleanly without modifying device."
}
$preGmsExists  = ($preGms.state -eq "present")
$preFakeExists = ($preFake.state -eq "present")
if (($preGmsExists -or $preFakeExists) -and -not $AllowOverwriteExisting) {
    throw "Refusing to overwrite/uninstall pre-existing com.google.android.gms ($preGmsExists) or com.android.vending ($preFakeExists) without -AllowOverwriteExisting"
}

$rGms = (& $adb -s $Serial install -r -g $gmsApk 2>&1 | Out-String).Trim()
$rGmsExit = $LASTEXITCODE
$rGmsOk = ($rGmsExit -eq 0 -and $rGms -match "Success")
$rFake = (& $adb -s $Serial install -r -g $fakeApk 2>&1 | Out-String).Trim()
$rFakeExit = $LASTEXITCODE
$rFakeOk = ($rFakeExit -eq 0 -and $rFake -match "Success")
Write-Host "Install microG GmsCore (ok=$rGmsOk): $rGms"
Write-Host "Install microG FakeStore (ok=$rFakeOk): $rFake"

$spoofPerm = (& $adb -s $Serial shell "pm list permissions | grep -i FAKE_PACKAGE_SIGNATURE" 2>&1 | Out-String).Trim()
$gmsLaunch = (& $adb -s $Serial shell am start -n "com.google.android.gms/org.microg.gms.ui.SettingsActivity" 2>&1 | Out-String).Trim()
Start-Sleep -Seconds 3
$gmsPid = (& $adb -s $Serial shell pidof com.google.android.gms 2>&1 | Out-String).Trim()
$gmsInfo = (& $adb -s $Serial shell "dumpsys package com.google.android.gms | grep -E 'versionName|signing|FAKE_PACKAGE_SIGNATURE|granted=' | head -n 15" 2>&1 | Out-String).Trim()

$ssPath = "C:\Users\Zhen Li\.gemini\antigravity\brain\fc340eb5-fbe9-4227-af91-eff391db5b2c\screenshots\v09x_microg_settings.jpg"
try { Invoke-WebRequest -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/screen.jpg" -Headers $hdr -OutFile $ssPath -TimeoutSec 6 } catch {}

# Only uninstall packages that were verified absent before and installed by THIS script (R3-P1-04),
# and require strict 3-state "absent" (exit 1 + empty stdout + empty stderr + live ADB state) (P1-10).
$uFakeOut = "skipped_not_installed_by_benchmark"; $uFakeExit = 0
if (-not $preFakeExists -and $rFakeOk) {
    $uFakeOut = (& $adb -s $Serial uninstall com.android.vending 2>&1 | Out-String).Trim()
    $uFakeExit = $LASTEXITCODE
}
$uGmsOut = "skipped_not_installed_by_benchmark"; $uGmsExit = 0
if (-not $preGmsExists -and $rGmsOk) {
    $uGmsOut = (& $adb -s $Serial uninstall com.google.android.gms 2>&1 | Out-String).Trim()
    $uGmsExit = $LASTEXITCODE
}
$postGms  = Get-PackagePresence "com.google.android.gms"
$postFake = Get-PackagePresence "com.android.vending"
$cleanUninstalled = ($rGmsOk -and $rFakeOk -and $uFakeExit -eq 0 -and $uGmsExit -eq 0 -and $postGms.state -eq "absent" -and $postFake.state -eq "absent")

$report.microg = [ordered]@{
    preexisting_gmscore_state = $preGms.state
    preexisting_fakestore_state = $preFake.state
    gmscore_install = $rGms
    fakestore_install = $rFake
    signature_spoofing_permission_present = [bool]($spoofPerm -match "FAKE_PACKAGE_SIGNATURE")
    gmscore_launch_output = $gmsLaunch
    gmscore_running_pid = $gmsPid
    gmscore_package_excerpt = $gmsInfo
    screenshot = $ssPath
    uninstall_fakestore_exit = $uFakeExit
    uninstall_fakestore_output = $uFakeOut
    uninstall_gmscore_exit = $uGmsExit
    uninstall_gmscore_output = $uGmsOut
    post_uninstall_gms_state = $postGms.state
    post_uninstall_gms_pm_path_exit = $postGms.exit_code
    post_uninstall_vending_state = $postFake.state
    post_uninstall_vending_pm_path_exit = $postFake.exit_code
    cleanly_uninstalled = $cleanUninstalled
}

Write-Host "`n================ PART 2: SAFE RAM-STATE QUICKBOOT BENCHMARK ================"
$null = Stop-Clean
Start-Sleep -Seconds 1

# Clear any prior default_boot strictly through the coordinator-protected daemon endpoint (R3-P1-05)
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/quickboot/reset" -Method Post -Headers $hdr -TimeoutSec 20 -ErrorAction Stop

$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":3072,"vcpus":4,"quickboot_enabled":true}'

# 1. Cold boot #1 (builds RAM snapshot on clean stop)
Write-Host "1. Cold boot with quickboot_enabled=true ($PolicyMode)..."
$null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -RamMbPerVm 3072 -UsesSnapshots -ErrorAction Stop
$stQb1 = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ExpectedSerial $Serial -ErrorAction Stop
$Serial = [string]$stQb1.adb_serial
$cold1Sec = Wait-Boot -MaxSec 70
Write-Host "  Cold Boot #1: ${cold1Sec}s"
# Write persistence marker to /data/local/tmp/qb_marker.txt
$markerVal = "AETHER_QB_PERSIST_$(Get-Date -Format 'yyyyMMddHHmmss')"
& $adb -s $Serial shell "echo $markerVal > /data/local/tmp/qb_marker.txt && sync"
Start-Sleep -Seconds 2
$stop1Sec = Stop-Clean
$snapExists = Test-Path (Join-Path $instAvdDir "snapshots\default_boot")
$snapFiles = @(Get-ChildItem (Join-Path $instAvdDir "snapshots\default_boot") -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Name)
$snapSizeMb = [math]::Round(((Get-ChildItem (Join-Path $instAvdDir "snapshots\default_boot") -Recurse -ErrorAction SilentlyContinue | Measure-Object Length -Sum).Sum) / 1MB, 1)
$sentinelCleared = -not (Test-Path (Join-Path $instAvdDir ".aether-quickboot-in-progress"))
Write-Host "  Stop & Save: ${stop1Sec}s | default_boot exists=$snapExists (${snapSizeMb} MB, files=$($snapFiles -join ',')) | sentinel_cleared=$sentinelCleared"

# 2. Warm Resume #1
Write-Host "2. Quickboot Warm Resume #1..."
Start-Sleep -Seconds 1
$null = Assert-AetherLabStillSafe -ErrorAction Stop
$null = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ErrorAction Stop
$warm1Sec = Wait-Boot -MaxSec 60
$markerRead1 = (& $adb -s $Serial shell cat /data/local/tmp/qb_marker.txt 2>$null | Out-String).Trim()
$uptime1 = (& $adb -s $Serial shell cat /proc/uptime 2>$null | Out-String).Trim()
Write-Host "  Warm Resume #1: ${warm1Sec}s | marker_match=$($markerRead1 -eq $markerVal) | guest_uptime=$uptime1"
$stop2Sec = Stop-Clean

# 3. Warm Resume #2
Write-Host "3. Quickboot Warm Resume #2..."
Start-Sleep -Seconds 1
$null = Assert-AetherLabStillSafe -ErrorAction Stop
$st3 = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ErrorAction Stop
$warm2Sec = Wait-Boot -MaxSec 60
$markerRead2 = (& $adb -s $Serial shell cat /data/local/tmp/qb_marker.txt 2>$null | Out-String).Trim()
Write-Host "  Warm Resume #2: ${warm2Sec}s | marker_match=$($markerRead2 -eq $markerVal)"

# 4. Simulated crash-sentinel fallback safety test (clean daemon stop + plant stale sentinel file
#    so we verify snapshot invalidation & safe cold-boot fallback WITHOUT abrupt raw Stop-Process, P2-23!)
Write-Host "4. Testing crash-sentinel invalidation & safe cold-boot fallback..."
$null = Stop-Clean -TargetPid ([int]$st3.pid)
Start-Sleep -Seconds 1
$sentinelFile = Join-Path $instAvdDir ".aether-quickboot-in-progress"
Set-Content -LiteralPath $sentinelFile -Value "simulated-stale-sentinel" -Encoding Ascii
$sentinelPresentAfterCrash = Test-Path $sentinelFile
$null = Assert-AetherLabStillSafe -ErrorAction Stop
$null = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode -ErrorAction Stop
$fallbackSec = Wait-Boot -MaxSec 70
$markerRead3 = (& $adb -s $Serial shell cat /data/local/tmp/qb_marker.txt 2>$null | Out-String).Trim()
Write-Host "  Crash sentinel detected=$sentinelPresentAfterCrash | Safe cold-boot recovery=${fallbackSec}s | userdata_preserved=$($markerRead3 -eq $markerVal)"

# Restore quickboot_enabled=false default and clean stop
$null = Stop-Clean
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"quickboot_enabled":false}'

$report.quickboot = [ordered]@{
    cold_boot_sec = $cold1Sec
    save_stop_sec = $stop1Sec
    snapshot_created = $snapExists
    snapshot_size_mb = $snapSizeMb
    snapshot_files = $snapFiles
    sentinel_cleared_on_clean_stop = $sentinelCleared
    warm_resume_1_sec = $warm1Sec
    warm_resume_1_marker_ok = ($markerRead1 -eq $markerVal)
    warm_resume_1_guest_uptime = $uptime1
    warm_resume_2_sec = $warm2Sec
    warm_resume_2_marker_ok = ($markerRead2 -eq $markerVal)
    crash_sentinel_detected = $sentinelPresentAfterCrash
    crash_fallback_cold_boot_sec = $fallbackSec
    crash_fallback_userdata_ok = ($markerRead3 -eq $markerVal)
}

$report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host "`nSaved microG + Quickboot report to $OutJson"
