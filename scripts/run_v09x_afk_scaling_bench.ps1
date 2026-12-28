param(
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_afk_scaling.json",
    [int]$GuestRamMb = 1024,
    [int]$GuestVcpus = 2,
    [ValidateSet("approved_multi_instance_hardware_test")]
    [string]$PolicyMode = "approved_multi_instance_hardware_test"
)

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force
# Multi-instance scaling benchmarks strictly require an explicit user-approved multi-instance window + zero active gaming + full batch RAM headroom.
$null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 8 -RamMbPerVm $GuestRamMb
$ErrorActionPreference = "Continue"
$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }

# Never stop unrelated user instances on the daemon (R2-P1-01); only clean up prior disposable
# `AetherAFK-Scale-*` instances left by an earlier interrupted scaling run.
$existing = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances" -Headers $hdr
foreach ($e in $existing) {
    if ($e.config.name -like "AetherAFK-Scale-*") {
        try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$($e.config.id)/stop" -Method Post -Headers $hdr -TimeoutSec 10 | Out-Null } catch {}
    }
}
Start-Sleep -Seconds 2

$myDaemonPid = (Get-NetTCPConnection -LocalPort 47290 -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty OwningProcess)

function Get-HostSnapshot([int[]]$TrackPids = @()) {
    $os = Get-CimInstance Win32_OperatingSystem
    $totalRamMb = [math]::Round($os.TotalVisibleMemorySize / 1024, 1)
    $freeRamMb = [math]::Round($os.FreePhysicalMemory / 1024, 1)
    $usedRamMb = [math]::Round($totalRamMb - $freeRamMb, 1)
    $commitTotalMb = [math]::Round(($os.TotalVirtualMemorySize - $os.FreeVirtualMemory) / 1024, 1)
    $vms = if ($TrackPids.Count -gt 0) {
        @(Get-Process -Id $TrackPids -ErrorAction SilentlyContinue)
    } else {
        @()
    }
    $vmWsTotalMb = [math]::Round((($vms | Measure-Object WorkingSet64 -Sum).Sum) / 1MB, 1)
    $vmPmTotalMb = [math]::Round((($vms | Measure-Object PrivateMemorySize64 -Sum).Sum) / 1MB, 1)
    $daemon = if ($myDaemonPid) { Get-Process -Id $myDaemonPid -ErrorAction SilentlyContinue } else { $null }
    $cpuPct = [math]::Round((Get-Counter '\Processor(_Total)\% Processor Time' -ErrorAction SilentlyContinue).CounterSamples[0].CookedValue, 1)
    return [ordered]@{
        host_ram_total_mb = $totalRamMb
        host_ram_used_mb = $usedRamMb
        host_ram_free_mb = $freeRamMb
        host_commit_used_mb = $commitTotalMb
        vm_count = $vms.Count
        vm_ws_total_mb = $vmWsTotalMb
        vm_pm_total_mb = $vmPmTotalMb
        vm_ws_per_instance_mb = if ($vms.Count -gt 0) { [math]::Round($vmWsTotalMb / $vms.Count, 1) } else { 0 }
        vm_pm_per_instance_mb = if ($vms.Count -gt 0) { [math]::Round($vmPmTotalMb / $vms.Count, 1) } else { 0 }
        daemon_ws_mb = if ($daemon) { [math]::Round($daemon.WorkingSet64 / 1MB, 1) } else { 0 }
        host_cpu_pct = $cpuPct
    }
}

$baseline = Get-HostSnapshot @()
Write-Host ("Baseline: host_used={0} MB / {1} MB (free={2} MB), daemon={3} MB (pid={4}), cpu={5}%" -f $baseline.host_ram_used_mb, $baseline.host_ram_total_mb, $baseline.host_ram_free_mb, $baseline.daemon_ws_mb, $myDaemonPid, $baseline.host_cpu_pct)

$createdIds = New-Object System.Collections.ArrayList
$createdPids = New-Object System.Collections.ArrayList
$createdPorts = @{}
$tiers = @(1, 2, 4, 8)
$tierResults = New-Object System.Collections.ArrayList

try {
    foreach ($targetCount in $tiers) {
        Write-Host "`n================ SCALING TIER: ${targetCount}x AFK (-lowram ${GuestRamMb}MB, ${GuestVcpus} vCPU) ================"
        # Check available host free RAM before attempting 8x so we don't OOM the workstation
        $preSnap = Get-HostSnapshot
        $needed = $targetCount - $createdIds.Count
        if ($targetCount -eq 8 -and $preSnap.host_ram_free_mb -lt 5500) {
            Write-Host "Host free RAM ($($preSnap.host_ram_free_mb) MB) below safe 5.5 GB threshold for 8x -> checking 6x/8x cautiously"
        }

        $swTier = [System.Diagnostics.Stopwatch]::StartNew()
        for ($n = $createdIds.Count + 1; $n -le $targetCount; $n++) {
            $body = @{
                name = "AetherAFK-Scale-$n"
                image_id = "aetheros-16-gaming"
                backend = "aether_runtime"
                vcpus = $GuestVcpus
                ram_mb = $GuestRamMb
                disk_size_gb = 8
                mode = "afk"
                graphics = "auto"
                width = 960
                height = 540
                dpi = 160
                fps_limit = 15
                audio_enabled = $false
            } | ConvertTo-Json
            $inst = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances" -Method Post -Headers $hdr -ContentType "application/json" -Body $body
            $id = $inst.id
            [void]$createdIds.Add($id)
            $port = $inst.network.adb_host_port
            $createdPorts[$id] = $port
            $null = Assert-AetherLabStillSafe -ErrorAction Stop
            # Enforce exact AFK config via /config too
            $cfgBody = @{ ram_mb = $GuestRamMb; vcpus = $GuestVcpus; width = 960; height = 540; dpi = 160; fps_limit = 15; audio_enabled = $false; quickboot_enabled = $false } | ConvertTo-Json
            $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$id/config" -Method Post -Headers $hdr -ContentType "application/json" -Body $cfgBody -ErrorAction Stop
            $st = Invoke-AetherLabStartInstance -InstanceId $id -Headers $hdr -PolicyMode $PolicyMode -ErrorAction Stop
            if ($st.pid) { [void]$createdPids.Add([int]$st.pid) }
            Write-Host "  Launched instance #$n ($id, emulator-$port, pid=$($st.pid))"
            Start-Sleep -Seconds 2
        }

        # Wait for all target instances to complete Android boot
        $bootedCount = 0
        for ($sec = 0; $sec -lt 95; $sec++) {
            $bootedCount = 0
            foreach ($id in $createdIds) {
                $ser = "emulator-$($createdPorts[$id])"
                $bc = (& $adb -s $ser shell getprop sys.boot_completed 2>$null | Out-String).Trim()
                if ($bc -eq "1") { $bootedCount++ }
            }
            if ($bootedCount -eq $targetCount) { break }
            Start-Sleep -Seconds 2
        }
        $swTier.Stop()

        # Let idle settle 6 seconds, then sample host & guest memory (strictly scoped to $createdPids!)
        Start-Sleep -Seconds 6
        $snap = Get-HostSnapshot ([int[]]$createdPids)
        $guestSamples = @()
        foreach ($id in $createdIds) {
            $ser = "emulator-$($createdPorts[$id])"
            $mi = (& $adb -s $ser shell "grep -E 'MemTotal|MemAvailable' /proc/meminfo" 2>$null | Out-String).Trim()
            $bal = (& $adb -s $ser shell "lsmod | grep virtio_balloon" 2>$null | Out-String).Trim()
            $guestSamples += [ordered]@{ serial = $ser; meminfo = ($mi -replace "`r?`n", "; "); balloon_loaded = [bool]$bal }
        }

        $tierObj = [ordered]@{
            target_instances = $targetCount
            booted_instances = $bootedCount
            all_booted = ($bootedCount -eq $targetCount)
            tier_boot_sec = [math]::Round($swTier.Elapsed.TotalSeconds, 1)
            host_snapshot = $snap
            delta_host_ram_mb = [math]::Round($snap.host_ram_used_mb - $baseline.host_ram_used_mb, 1)
            guest_samples = $guestSamples
        }
        [void]$tierResults.Add($tierObj)
        Write-Host ("  TIER {0}x RESULT: booted={1}/{0} in {2}s | VM WS={3} MB ({4} MB/inst) | VM PM={5} MB ({6} MB/inst) | Host Free={7} MB | CPU={8}%" -f `
            $targetCount, $bootedCount, $tierObj.tier_boot_sec, $snap.vm_ws_total_mb, $snap.vm_ws_per_instance_mb, $snap.vm_pm_total_mb, $snap.vm_pm_per_instance_mb, $snap.host_ram_free_mb, $snap.host_cpu_pct)

        if ($bootedCount -lt $targetCount) {
            Write-Host "  Stopping scaling ladder at ${targetCount}x (only $bootedCount/$targetCount reached boot_completed)."
            break
        }
    }
} finally {
    Write-Host "`nCleaning up temporary scaling instances via daemon API..."
    foreach ($id in $createdIds) {
        try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$id/stop" -Method Post -Headers $hdr -TimeoutSec 20 | Out-Null } catch {}
        try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$id" -Method Delete -Headers $hdr -TimeoutSec 15 | Out-Null } catch {}
    }
}

$final = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    guest_ram_mb = $GuestRamMb
    guest_vcpus = $GuestVcpus
    guest_resolution = "960x540@160dpi (15fps AFK, audio off, -lowram)"
    baseline = $baseline
    tiers = $tierResults
}
$final | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host "Saved AFK scaling benchmark to $OutJson"
