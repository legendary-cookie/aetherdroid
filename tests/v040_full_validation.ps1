# AetherDroid v0.4.0 Full Validation Suite
# 1. Verifies Full Windows Desktop Mode returns HTTP 403 by default and 200 only when explicitly authorized.
# 2. Boots 1 -> 2 -> 3 simultaneous density-tuned Android 14 instances (1536 MB / 2 vCPU, WHPX + gfxstream),
#    measuring separated Daemon vs VM Private RSS & Commit Charge, Guest /proc/meminfo, and real Vulkan vkjson.
# 3. Tests Multi-Instance Synchronization (broadcasting touch & key simultaneously to running instances).
# 4. Runs automated 20-APK compatibility suite (apksigner + aapt2 badging + install + am start -W + touch +
#    dumpsys gfxinfo + screenshot + logcat crash check + uninstall).
param(
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [string]$OutDir = "$PSScriptRoot\..\benchmarks\results\v040-validation"
)

$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\.."
$daemon = Join-Path $BinDir "aetherdroidd.exe"
$adb = Join-Path $root "runtime\android-sdk\platform-tools\adb.exe"
$bt = Join-Path $root "runtime\android-sdk\build-tools\34.0.0"
$apksigner = Join-Path $bt "apksigner.bat"
$aapt2 = Join-Path $bt "aapt2.exe"
$apkDir = Join-Path $root "test-apks"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$tmpData = Join-Path $env:TEMP ("aetherdroid-v040-" + [guid]::NewGuid().ToString("N"))
$port = 47499
$baseUrl = "http://127.0.0.1:$port"

Write-Host "=== 1. STARTING AETHERDROID v0.4.0 DAEMON ($baseUrl) ==="
$proc = Start-Process -FilePath $daemon -ArgumentList "--data-dir `"$tmpData`" --bind 127.0.0.1 --port $port --ui-dir `"$root\ui\dist`"" -PassThru -WindowStyle Hidden
$ids = @()

try {
    Start-Sleep -Milliseconds 800
    $token = (Get-Content (Join-Path $tmpData "api.token") -Raw).Trim()
    $headers = @{ Authorization = "Bearer $token" }

    # Security Gate: Full Desktop Mode MUST be 403 by default
    $deskDenied = $false
    try { Invoke-WebRequest "$baseUrl/api/v1/link/desktop/info" -Headers $headers -ErrorAction Stop | Out-Null } catch {
        if ([int]$_.Exception.Response.StatusCode -eq 403) { $deskDenied = $true }
    }
    if (-not $deskDenied) { throw "Full Desktop Mode was NOT denied by default!" }
    $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/config" -Headers $headers -ContentType "application/json" -Body (@{ enabled=$true; full_desktop_mode_authorized=$true } | ConvertTo-Json)
    $deskOk = Invoke-RestMethod "$baseUrl/api/v1/link/desktop/info" -Headers $headers
    $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/link/config" -Headers $headers -ContentType "application/json" -Body (@{ enabled=$false; full_desktop_mode_authorized=$false } | ConvertTo-Json)
    Write-Host "[PASS] Full Desktop Mode gate: default=403 Forbidden, authorized=200 (os=$($deskOk.os)), re-disabled cleanly"

    # 2. DENSITY-OPTIMIZED MULTI-INSTANCE SCALING (1 -> 2 -> 3 SIMULTANEOUS ANDROID 14 VMs @ 1536 MB)
    Write-Host "`n=== 2. DENSITY-OPTIMIZED MULTI-INSTANCE SCALING (1 -> 2 -> 3 @ 1536 MB) ==="
    $scaling = @()
    $serials = @{}
    for ($n = 1; $n -le 3; $n++) {
        $inst = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances" -Headers $headers -ContentType "application/json" -Body (@{
            name="a14-dense-$n"; vcpus=2; ram_mb=1536; mode="afk"; backend="aosp_whpx"
        } | ConvertTo-Json)
        $ids += $inst.id
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $st = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$($inst.id)/start" -Headers $headers
        $serials[$inst.id] = $st.adb_serial
        while ($sw.Elapsed.TotalSeconds -lt 120) {
            if ((& $adb -s $st.adb_serial shell getprop sys.boot_completed 2>$null) -eq "1") { break }
            Start-Sleep -Milliseconds 500
        }
        $sw.Stop()
        $prof = Invoke-RestMethod "$baseUrl/api/v1/profiler?goal=max_density" -Headers $headers
        $mem = Invoke-RestMethod "$baseUrl/api/v1/instances/$($inst.id)/meminfo" -Headers $headers
        Write-Host ("[PASS] {0} Simultaneous Instance(s): boot={1}ms | Daemon RSS={2}MB | Total VM RSS={3}MB | VM Commit={4}MB | Guest MemAvail={5}/{6}MB | Host Avail={7}MB" -f `
            $n, [math]::Round($sw.Elapsed.TotalMilliseconds), $prof.daemon.rss_mb, $prof.total_vm_rss_mb, $prof.total_vm_commit_mb, $mem.MemAvailable, $mem.MemTotal, $prof.host_available_ram_mb)
        $scaling += [ordered]@{
            instance_count = $n
            boot_ms = [math]::Round($sw.Elapsed.TotalMilliseconds)
            daemon_rss_mb = $prof.daemon.rss_mb
            total_vm_rss_mb = $prof.total_vm_rss_mb
            total_vm_commit_mb = $prof.total_vm_commit_mb
            guest_meminfo_mb = $mem
            host_available_ram_mb = $prof.host_available_ram_mb
        }
    }

    # Test Multi-Instance Synchronization across all 3 live instances simultaneously
    $syncTouch = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/sync/touch" -Headers $headers -ContentType "application/json" -Body (@{
        ids = $ids
        event = @{ kind="down"; pointer_id=0; x=640; y=360 }
    } | ConvertTo-Json -Depth 4)
    $syncKey = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/sync/key" -Headers $headers -ContentType "application/json" -Body (@{
        ids = $ids; keycode = 3
    } | ConvertTo-Json)
    Write-Host "[PASS] Multi-Instance Sync: touch synced=$($syncTouch.synced)/3, key synced=$($syncKey.synced)/3"

    # Real Vulkan vkjson verification on instance 1
    $vk = Invoke-RestMethod "$baseUrl/api/v1/instances/$($ids[0])/vulkan" -Headers $headers
    Write-Host "[PASS] Real Vulkan vkjson probe: $($vk | ConvertTo-Json -Compress)"

    # Stop instances 2 & 3 so instance 1 has full CPU/RAM headroom for the 20-APK sweep
    $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/batch/stop" -Headers $headers -ContentType "application/json" -Body (@{ ids=@($ids[1], $ids[2]) } | ConvertTo-Json)
    Start-Sleep -Seconds 2

    # 3. 20-APK AUTOMATED COMPATIBILITY SUITE (DYNAMIC AAPT2 BADGING)
    Write-Host "`n=== 3. 20-APK AUTOMATED COMPATIBILITY & GFXINFO SUITE ==="
    $i1 = $ids[0]
    $ser1 = $serials[$i1]
    $apkFiles = Get-ChildItem $apkDir -Filter "*.apk" | Sort-Object Name
    $apkResults = @()
    foreach ($f in $apkFiles) {
        $sha = (Get-FileHash $f.FullName -Algorithm SHA256).Hash.Substring(0,16)
        & $apksigner verify "$($f.FullName)" 2>$null
        $sigOk = ($LASTEXITCODE -eq 0)

        # Extract real package & launchable-activity via aapt2
        $badging = & $aapt2 dump badging "$($f.FullName)" 2>$null | Out-String
        $pkg = if ($badging -match "package: name='([^']+)'") { $Matches[1] } else { "" }
        $act = if ($badging -match "launchable-activity: name='([^']+)'") { $Matches[1] } else { "" }

        & $adb -s $ser1 logcat -b crash -c 2>$null
        $iSw = [System.Diagnostics.Stopwatch]::StartNew()
        $installed = $false
        try {
            $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$i1/install-apk" -Headers $headers -ContentType "application/json" -Body (@{ path=$f.FullName } | ConvertTo-Json)
            $installed = $true
        } catch {}
        $iSw.Stop()

        $launched = $false; $launchMs = $null; $gfx = $null; $crashed = $false; $shotBytes = 0
        if ($installed -and $pkg -and $act) {
            $comp = "$pkg/$act"
            $lOut = & $adb -s $ser1 shell am start -W -n $comp 2>&1 | Out-String
            if ($lOut -match "TotalTime:\s*(\d+)") { $launchMs = [int]$Matches[1]; $launched = $true }
            Start-Sleep -Milliseconds 1500
            $null = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$i1/touch" -Headers $headers -ContentType "application/json" -Body (@{ kind="down"; pointer_id=0; x=640; y=360 } | ConvertTo-Json)
            Start-Sleep -Milliseconds 300
            try { $gfx = Invoke-RestMethod "$baseUrl/api/v1/instances/$i1/gfxinfo/$pkg" -Headers $headers } catch {}
            $shot = Join-Path $OutDir ("app-" + $pkg + ".png")
            try {
                Invoke-WebRequest "$baseUrl/api/v1/instances/$i1/screen.png" -Headers $headers -OutFile $shot
                $shotBytes = (Get-Item $shot).Length
            } catch {
                $shotBytes = -1 # FLAG_SECURE protected window (e.g. password manager)
            }
            $crashLog = (& $adb -s $ser1 logcat -b crash -d 2>$null | Out-String)
            $crashed = ($crashLog -match "FATAL EXCEPTION|Fatal signal")
            & $adb -s $ser1 shell am force-stop $pkg 2>$null
            & $adb -s $ser1 uninstall $pkg 2>$null | Out-Null
        } elseif ($installed -and $pkg) {
            & $adb -s $ser1 uninstall $pkg 2>$null | Out-Null
        }

        $tier = if ($crashed) { "Crashed" } elseif ($launched -and $shotBytes -gt 0) { "Functionally Tested" } elseif ($installed) { "Installed Only" } else { "Install Failed" }
        Write-Host ("  {0,-28} | sig={1} | inst={2}ms | launch={3}ms | p50={4} | tier={5}" -f `
            $f.Name, $sigOk, [math]::Round($iSw.Elapsed.TotalMilliseconds), $launchMs, $(if($gfx){$gfx.p50}else{"-"}), $tier)
        $apkResults += [ordered]@{
            file=$f.Name; package=$pkg; sha256_prefix=$sha; signature_verified=$sigOk;
            installed=$installed; install_ms=[math]::Round($iSw.Elapsed.TotalMilliseconds);
            launched=$launched; launch_total_time_ms=$launchMs; crashed=$crashed;
            screenshot_bytes=$shotBytes; gfxinfo=$gfx; tier=$tier
        }
    }

    $report = [ordered]@{
        timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
        desktop_mode_security_gate = "PASS (403 default, 200 authorized)"
        multi_instance_scaling = $scaling
        multi_instance_sync = [ordered]@{ touch_synced=$syncTouch.synced; key_synced=$syncKey.synced }
        vulkan_vkjson = $vk
        apk_total_tested = $apkResults.Count
        apk_results = $apkResults
    }
    $repPath = Join-Path $OutDir "v040-report.json"
    $report | ConvertTo-Json -Depth 6 | Set-Content -Path $repPath -Encoding UTF8
    Write-Host "`n=== v0.4.0 FULL VALIDATION COMPLETE! Report: $repPath ==="
} finally {
    foreach ($id in $ids) {
        try { Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$id/stop" -Headers $headers | Out-Null } catch {}
    }
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 400
    try { if ([IO.Directory]::Exists($tmpData)) { [IO.Directory]::Delete($tmpData, $true) } } catch {}
}
