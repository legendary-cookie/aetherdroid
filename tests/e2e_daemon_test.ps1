# Live E2E Runtime Smoke Test for AetherDroid Daemon, CLI, WHPX, Multi-Instance & Security
param(
    [string]$BinDir = "$PSScriptRoot\..\target\release"
)

$ErrorActionPreference = "Stop"
$daemon = Join-Path $BinDir "aetherdroidd.exe"
$cli = Join-Path $BinDir "aetherdroid.exe"
$uiDir = Resolve-Path "$PSScriptRoot\..\ui\dist"

$tmpData = Join-Path $env:TEMP ("aetherdroid-e2e-" + [guid]::NewGuid().ToString("N"))
$port = 47412
$baseUrl = "http://127.0.0.1:$port"

Write-Host "=== E2E: Starting aetherdroidd on $baseUrl ==="
$proc = Start-Process -FilePath $daemon -ArgumentList "--data-dir `"$tmpData`" --bind 127.0.0.1 --port $port --ui-dir `"$uiDir`"" -PassThru -WindowStyle Hidden

try {
    Start-Sleep -Milliseconds 700
    $token = (Get-Content (Join-Path $tmpData "api.token") -Raw).Trim()
    if ($token.Length -lt 64) { throw "Generated token too short" }
    $headers = @{ Authorization = "Bearer $token" }

    # 1. Verify UI serves HTTP 200
    $uiResp = Invoke-WebRequest "$baseUrl/"
    if ($uiResp.StatusCode -ne 200 -or $uiResp.Content -notmatch "AetherDroid") {
        throw "UI failed to serve cleanly"
    }
    Write-Host "[PASS] Static UI served HTTP 200 ($($uiResp.RawContentLength) bytes)"

    # 2. Verify unauthenticated API request is rejected with 401
    $rejected = $false
    try {
        Invoke-WebRequest "$baseUrl/api/v1/instances" -ErrorAction Stop | Out-Null
    } catch {
        if ([int]$_.Exception.Response.StatusCode -eq 401) { $rejected = $true }
    }
    if (-not $rejected) { throw "Unauthenticated API request was NOT rejected with 401" }
    Write-Host "[PASS] Unauthenticated API request rejected with HTTP 401"

    # 3. Verify live WHPX hardware self-test via REST API
    $whpx = Invoke-RestMethod -Method Post "$baseUrl/api/v1/whpx/selftest" -Headers $headers
    if (-not $whpx.halted_cleanly -or $whpx.serial_output -notmatch "AetherDroid WHPX Ready") {
        throw "WHPX selftest failed: $($whpx | ConvertTo-Json -Compress)"
    }
    Write-Host "[PASS] Live WHPX selftest via API: exits=$($whpx.vm_exits), serial='$($whpx.serial_output.Trim())'"

    # 4. Multi-instance CRUD, modes, cloning, WHPX start, trim, batch stop
    $i1 = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances" -Headers $headers -ContentType "application/json" -Body (@{ name="gaming-1"; mode="performance"; backend="whpx_native" } | ConvertTo-Json)
    $i2 = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances" -Headers $headers -ContentType "application/json" -Body (@{ name="afk-farm-1"; mode="afk"; backend="whpx_native" } | ConvertTo-Json)
    if ($i1.root_enabled -ne $false -or $i2.display.headless -ne $true -or $i2.audio_enabled -ne $false) {
        throw "Instance defaults or AFK mode preset mismatch"
    }
    Write-Host "[PASS] Created instances (gaming-1 port=$($i1.network.adb_host_port), afk-farm-1 port=$($i2.network.adb_host_port), root=false)"

    $i3 = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$($i1.id)/clone" -Headers $headers -ContentType "application/json" -Body (@{ name="gaming-1-clone" } | ConvertTo-Json)
    if ($i3.network.adb_host_port -eq $i1.network.adb_host_port) { throw "Clone reused ADB port" }
    Write-Host "[PASS] Cloned instance with unique loopback ADB port=$($i3.network.adb_host_port)"

    $startRes = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$($i2.id)/start" -Headers $headers
    if ($startRes.status -ne "started" -or $startRes.backend -ne "whpx_native") {
        throw "Failed to start instance via WHPX native backend"
    }
    Write-Host "[PASS] Started AFK instance via WHPX native backend in $($startRes.boot_ms) ms"

    $trimRes = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/$($i2.id)/trim" -Headers $headers
    if (-not $trimRes.working_set_trimmed) { throw "Working-set RAM trim failed" }
    Write-Host "[PASS] Governor trimmed working-set RAM (affinity=0x$('{0:X}' -f $trimRes.affinity_mask))"

    $batchStop = Invoke-RestMethod -Method Post "$baseUrl/api/v1/instances/batch/stop" -Headers $headers -ContentType "application/json" -Body (@{ ids=@($i2.id) } | ConvertTo-Json)
    if ($batchStop.stopped -ne 1) { throw "Batch stop count mismatch" }
    Write-Host "[PASS] Batch stop terminated $($batchStop.stopped) running instance"

    # 5. CLI doctor & status check against live daemon
    $cliStatus = & $cli --daemon $baseUrl status | ConvertFrom-Json
    if ($cliStatus.status -ne "ok" -or $cliStatus.ads -ne $false -or $cliStatus.telemetry -ne $false) {
        throw "CLI status verification failed"
    }
    Write-Host "[PASS] CLI status verified against live daemon (ads=false, telemetry=false)"

    # 6. Verify audit log recorded events
    $auditLines = (Get-Content (Join-Path $tmpData "audit.jsonl")).Count
    if ($auditLines -lt 3) { throw "Expected >=3 audit events, got $auditLines" }
    Write-Host "[PASS] Security audit log recorded $auditLines events"

    Write-Host "`nALL LIVE E2E TESTS PASSED!"
} finally {
    if (-not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 150
    try { if ([IO.Directory]::Exists($tmpData)) { [IO.Directory]::Delete($tmpData, $true) } } catch {}
}
