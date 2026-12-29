param(
    [string]$InstanceId = "4e92409e-366c-4ac3-b20d-379a01412f95",
    [string]$VmSerial = "emulator-5562",
    [string]$PhoneSerial = "R5CT43RHBYV",
    [int]$StreamDurationSec = 185,
    [string]$OutJson = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\benchmarks\v09x_s22ultra_e2e.json",
    [ValidateSet("safe_software_qa", "single_instance_hardware_test")]
    [string]$PolicyMode = "safe_software_qa"
)

$ErrorActionPreference = "Stop"
Import-Module (Join-Path $PSScriptRoot "AetherLabCoordinator.psm1") -Force
$null = Assert-AetherLabQaPreflight -AgentId "agent-1" -PolicyMode $PolicyMode -MaxVms 1 -RamMbPerVm 2048
$s22Token = ""
$adb = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\runtime\platform-tools\adb.exe"
$tok = (Get-Content "$env:LOCALAPPDATA\aetherdroid\AetherDroid\data\api.token" -Raw).Trim()
$hdr = @{ Authorization = "Bearer $tok" }

$myDaemonPid = (Get-NetTCPConnection -LocalPort 47290 -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty OwningProcess)
if (-not $myDaemonPid) { throw "aetherdroidd.exe is not listening on 127.0.0.1:47290" }

function Count-DaemonFfmpegChildren([int]$DaemonPid) {
    return @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$DaemonPid AND Name='ffmpeg.exe'" -ErrorAction SilentlyContinue).Count
}

# Stateful Annex-B NAL scanner preserving a 4-byte rolling carry across HTTP read boundaries (R3-P2-04).
function Count-AnnexBNals([byte[]]$Buf, [int]$Len, [byte[]]$CarryIn) {
    $carryLen = if ($CarryIn) { $CarryIn.Length } else { 0 }
    $combinedLen = $carryLen + $Len
    $combined = New-Object byte[] $combinedLen
    if ($carryLen -gt 0) { [Array]::Copy($CarryIn, 0, $combined, 0, $carryLen) }
    if ($Len -gt 0) { [Array]::Copy($Buf, 0, $combined, $carryLen, $Len) }

    $starts = 0; $sps = 0; $idr = 0
    $i = 0
    $limit = $combinedLen - 4
    while ($i -lt $limit) {
        if ($combined[$i] -eq 0 -and $combined[$i+1] -eq 0) {
            if ($combined[$i+2] -eq 0 -and $combined[$i+3] -eq 1) {
                $starts++
                $nt = $combined[$i+4] -band 0x1F
                if ($nt -eq 7) { $sps++ } elseif ($nt -eq 5) { $idr++ }
                $i += 4
                continue
            } elseif ($combined[$i+2] -eq 1) {
                $starts++
                $nt = $combined[$i+3] -band 0x1F
                if ($nt -eq 7) { $sps++ } elseif ($nt -eq 5) { $idr++ }
                $i += 3
                continue
            }
        }
        $i++
    }
    $remLen = $combinedLen - $i
    $carryOut = New-Object byte[] $remLen
    if ($remLen -gt 0) { [Array]::Copy($combined, $i, $carryOut, 0, $remLen) }
    return @{ start_codes = $starts; sps = $sps; idr = $idr; carry = $carryOut }
}

# Terminal flush for any trailing complete 3-byte Annex-B start code (`00 00 01 <nal>`) left in carry at EOF (R4-P2-02).
function Flush-AnnexBCarry([byte[]]$CarryIn) {
    $starts = 0; $sps = 0; $idr = 0
    if ($CarryIn -and $CarryIn.Length -ge 4 -and $CarryIn[0] -eq 0 -and $CarryIn[1] -eq 0 -and $CarryIn[2] -eq 1) {
        $starts++
        $nt = $CarryIn[3] -band 0x1F
        if ($nt -eq 7) { $sps++ } elseif ($nt -eq 5) { $idr++ }
    }
    return @{ start_codes = $starts; sps = $sps; idr = $idr }
}

function Test-HasAnnexBStartCode([byte[]]$Buf, [int]$Len) {
    for ($i = 0; $i -lt ($Len - 3); $i++) {
        if ($Buf[$i] -eq 0 -and $Buf[$i+1] -eq 0) {
            if (($Buf[$i+2] -eq 1) -or ($Buf[$i+2] -eq 0 -and $Buf[$i+3] -eq 1)) { return $true }
        }
    }
    return $false
}

$vmStarted = $false
$reverseAdded = $false
$client = $null; $respMsg = $null; $netStream = $null
$revocationError = $null

try {
$s22Res = Enter-AetherLabHwReservation -Resource "s22-ultra" -AgentId "agent-1" -Reason "S22 Ultra stream E2E" -TtlMins 25
$s22Token = [string]$s22Res.reservation_token
Write-Host "=== 1. Boot dedicated AetherOS 16 test instance on daemon PID $myDaemonPid ($PolicyMode) ==="
try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 15 | Out-Null } catch {}
Start-Sleep -Seconds 1
$null = Assert-AetherLabStillSafe
$null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/config" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"graphics":"auto","ram_mb":2048,"vcpus":4,"quickboot_enabled":false}'
$st = Invoke-AetherLabStartInstance -InstanceId $InstanceId -Headers $hdr -PolicyMode $PolicyMode
$vmStarted = $true
$vmPid = [int]$st.pid
$booted = $false
for ($i = 0; $i -lt 60; $i++) {
    if (((& $adb -s $VmSerial shell getprop sys.boot_completed 2>$null | Out-String).Trim()) -eq "1") {
        $booted = $true; break
    }
    Start-Sleep -Seconds 1
}
if (-not $booted) { throw "Test instance $InstanceId did not complete boot" }
& $adb -s $VmSerial shell wm dismiss-keyguard 2>$null | Out-Null
& $adb -s $VmSerial shell monkey -p com.uberspot.a2048 -c android.intent.category.LAUNCHER 1 2>&1 | Out-Null
Start-Sleep -Seconds 2

$ping = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/ping" -Headers $hdr
Write-Host "  VM booted (PID=$vmPid) | daemon hw_encoder=$($ping.hw_encoder)"

Write-Host "`n=== 2. Physical Samsung Galaxy S22 Ultra ($PhoneSerial) validation ==="
$phoneModel = (& $adb -s $PhoneSerial shell getprop ro.product.model 2>$null | Out-String).Trim()
$phoneVer   = (& $adb -s $PhoneSerial shell getprop ro.build.version.release 2>$null | Out-String).Trim()
$phonePatch = (& $adb -s $PhoneSerial shell getprop ro.build.version.security_patch 2>$null | Out-String).Trim()
$phoneSelinux = (& $adb -s $PhoneSerial shell getenforce 2>$null | Out-String).Trim()
$battRaw = (& $adb -s $PhoneSerial shell dumpsys battery 2>$null | Out-String)
$battLevel = if ($battRaw -match "level:\s*(\d+)") { [int]$Matches[1] } else { $null }
$battTempC = if ($battRaw -match "temperature:\s*(\d+)") { [math]::Round([int]$Matches[1] / 10.0, 1) } else { $null }

# Launch native companion app (explicitly tracked separately from HTTP curl stream capture!)
& $adb -s $PhoneSerial shell monkey -p dev.aetherdroid.link -c android.intent.category.LAUNCHER 1 2>&1 | Out-Null
Start-Sleep -Seconds 2
$compPid = (& $adb -s $PhoneSerial shell pidof dev.aetherdroid.link 2>$null | Out-String).Trim()

# Wire adb reverse tcp:47290 (tracked for outer finally cleanup, R5-P2-02)
& $adb -s $PhoneSerial reverse tcp:47290 tcp:47290 | Out-Null
$reverseAdded = ($LASTEXITCODE -eq 0)

# S22 Ultra -> health
$swH = [System.Diagnostics.Stopwatch]::StartNew()
$phoneHealth = (& $adb -s $PhoneSerial shell "curl -sS -w '\nHTTP:%{http_code}' http://127.0.0.1:47290/api/v1/health" 2>$null | Out-String).Trim()
$swH.Stop()
$phoneHealthMs = [math]::Round($swH.Elapsed.TotalMilliseconds, 2)

# S22 Ultra -> SHM v2 screen.jpg
$swJ = [System.Diagnostics.Stopwatch]::StartNew()
$phoneJpgMeta = (& $adb -s $PhoneSerial shell "curl -sS -o /dev/null -w '%{http_code} %{size_download} %{time_total}' -H 'Authorization: Bearer $tok' http://127.0.0.1:47290/api/v1/instances/$InstanceId/screen.jpg" 2>$null | Out-String).Trim()
$swJ.Stop()
$jpgParts = $phoneJpgMeta -split "\s+"
$phoneJpgCode = if ($jpgParts.Count -ge 1) { [int]$jpgParts[0] } else { 0 }
$phoneJpgBytes = if ($jpgParts.Count -ge 2) { [int]$jpgParts[1] } else { 0 }
$phoneJpgMs = if ($jpgParts.Count -ge 3) { [math]::Round([double]$jpgParts[2] * 1000.0, 2) } else { [math]::Round($swJ.Elapsed.TotalMilliseconds, 2) }

# S22 Ultra -> 6s HTTP curl H.264 capture with headers verified on-device
$phoneH264Out = (& $adb -s $PhoneSerial shell "curl -sS -m 6 -D /data/local/tmp/aether_h.txt -o /data/local/tmp/aether_s.h264 -H 'Authorization: Bearer $tok' 'http://127.0.0.1:47290/api/v1/instances/$InstanceId/stream.h264?width=1280&height=720&bitrate=4000000' || true; echo ---HEADERS---; cat /data/local/tmp/aether_h.txt; echo ---SIZE---; stat -c %s /data/local/tmp/aether_s.h264; rm -f /data/local/tmp/aether_h.txt /data/local/tmp/aether_s.h264" 2>$null | Out-String)
$s22Transport = if ($phoneH264Out -match "x-aether-stream-transport:\s*([^\r\n]+)") { $Matches[1].Trim() } else { "missing" }
$s22Encoder   = if ($phoneH264Out -match "x-aether-stream-encoder:\s*([^\r\n]+)") { $Matches[1].Trim() } else { "missing" }
$s22StreamBytes = if ($phoneH264Out -match "---SIZE---\s*(\d+)") { [int]$Matches[1] } else { 0 }
Write-Host "  S22 Ultra ($phoneModel Android $phoneVer): compPid=$compPid | health=${phoneHealthMs}ms | jpg=${phoneJpgBytes}B/${phoneJpgMs}ms | curl_h264=${s22StreamBytes}B transport=$s22Transport encoder=$s22Encoder"

Write-Host "`n=== 3. Sustained ${StreamDurationSec}s continuous SHM v2 -> h264_amf stream + live input + rotation + disconnect ==="
Add-Type -AssemblyName System.Net.Http
$handler = New-Object System.Net.Http.HttpClientHandler
$client = New-Object System.Net.Http.HttpClient($handler)
$client.Timeout = [TimeSpan]::FromSeconds($StreamDurationSec + 30)
$client.DefaultRequestHeaders.Authorization = New-Object System.Net.Http.Headers.AuthenticationHeaderValue("Bearer", $tok)

$streamUrl = "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stream.h264?width=1280&height=720&bitrate=4000000"
$reqMsg = New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Get, $streamUrl)
$respMsg = $client.SendAsync($reqMsg, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
$sustainedHttp = [int]$respMsg.StatusCode
$sustainedTransport = ($respMsg.Headers.GetValues("X-Aether-Stream-Transport") | Select-Object -First 1)
$sustainedEncoder   = ($respMsg.Headers.GetValues("X-Aether-Stream-Encoder")   | Select-Object -First 1)
Write-Host "  Stream opened: HTTP $sustainedHttp | transport=$sustainedTransport | encoder=$sustainedEncoder"

$netStream = $respMsg.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
$buf = New-Object byte[] 65536
$swS = [System.Diagnostics.Stopwatch]::StartNew()
$totalBytes = 0L
$totalStarts = 0; $totalSps = 0; $totalIdr = 0
[byte[]]$nalCarry = New-Object byte[] 0
$intervals = New-Object System.Collections.ArrayList
$bucketBytes = 0L
$nextBucketSec = 15
$didInput = $false; $inputOk = $false
$didRotatePortrait = $false; $didRotateLandscape = $false
$bytesAfterPortrait = 0L; $bytesAfterLandscape = 0L

while ($swS.Elapsed.TotalSeconds -lt $StreamDurationSec) {
    $readTask = $netStream.ReadAsync($buf, 0, $buf.Length)
    if (-not $readTask.Wait(3000)) {
        throw "Stream stalled for >3s at t=$([math]::Round($swS.Elapsed.TotalSeconds, 1))s!"
    }
    $n = $readTask.Result
    if ($n -le 0) {
        throw "Stream hit unexpected EOF at t=$([math]::Round($swS.Elapsed.TotalSeconds, 1))s!"
    }
    $totalBytes += $n
    $bucketBytes += $n
    $nals = Count-AnnexBNals -Buf $buf -Len $n -CarryIn $nalCarry
    $nalCarry = $nals.carry
    $totalStarts += $nals.start_codes
    $totalSps += $nals.sps
    $totalIdr += $nals.idr
    if ($didRotatePortrait -and -not $didRotateLandscape) { $bytesAfterPortrait += $n }
    if ($didRotateLandscape) { $bytesAfterLandscape += $n }

    $elSec = $swS.Elapsed.TotalSeconds
    if (-not $didInput -and $elSec -ge 25) {
        $didInput = $true
        try {
            $tResp = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/touch" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"pointer_id":0,"x":640,"y":360,"action":"tap"}'
            $sResp = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/swipe" -Method Post -Headers $hdr -ContentType "application/json" -Body '{"x1":320,"y1":360,"x2":920,"y2":360,"duration_ms":150}'
            $inputOk = [bool]($tResp.ok -and $sResp.ok)
            Write-Host "  [t=$([math]::Round($elSec,1))s] Live touch+swipe input during stream: ok=$inputOk (touch_transport=$($tResp.transport) swipe_transport=$($sResp.transport))"
        } catch {
            Write-Host "  [t=$([math]::Round($elSec,1))s] Live input error: $($_.Exception.Message)"
        }
    }
    if (-not $didRotatePortrait -and $elSec -ge 65) {
        $didRotatePortrait = $true
        & $adb -s $VmSerial shell "settings put system accelerometer_rotation 0; settings put system user_rotation 1" 2>$null | Out-Null
        Write-Host "  [t=$([math]::Round($elSec,1))s] Triggered guest portrait rotation (user_rotation=1)"
    }
    if (-not $didRotateLandscape -and $elSec -ge 110) {
        $didRotateLandscape = $true
        & $adb -s $VmSerial shell "settings put system user_rotation 0" 2>$null | Out-Null
        Write-Host "  [t=$([math]::Round($elSec,1))s] Restored guest landscape rotation (user_rotation=0)"
    }
    if ($elSec -ge $nextBucketSec) {
        [void]$intervals.Add([ordered]@{
            t_sec = [math]::Round($elSec, 1)
            interval_bytes = $bucketBytes
            cumulative_bytes = $totalBytes
        })
        Write-Host ("  [t={0,5:N1}s] +{1,9:N0} B (total={2,11:N0} B | NALs={3} | SPS={4} | IDR={5})" -f $elSec, $bucketBytes, $totalBytes, $totalStarts, $totalSps, $totalIdr)
        $bucketBytes = 0L
        $nextBucketSec += 15
    }
}
$swS.Stop()
$tailNals = Flush-AnnexBCarry -CarryIn $nalCarry
$totalStarts += $tailNals.start_codes
$totalSps += $tailNals.sps
$totalIdr += $tailNals.idr
$sustainedSec = [math]::Round($swS.Elapsed.TotalSeconds, 2)
$netStream.Dispose(); $netStream = $null
$respMsg.Dispose(); $respMsg = $null
$client.Dispose(); $client = $null

Start-Sleep -Seconds 2
$ffmpegAfterDisconnect = Count-DaemonFfmpegChildren -DaemonPid $myDaemonPid
Write-Host "  Sustained stream closed after ${sustainedSec}s (${totalBytes} B, NALs=$totalStarts, SPS=$totalSps, IDR=$totalIdr) | residual ffmpeg children=$ffmpegAfterDisconnect"

Write-Host "`n=== 4. Live paired-device session revocation & stream teardown check ==="
$origLinkCfg = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/config" -Headers $hdr
$revocationTeardownMs = $null
$revocationStreamClosed = $false
$revocationApiConfirmed = $false
$revocationHttpStatus = 0
$revocationTransport = ""
$revocationEncoder = ""
$revocationAnnexBVerified = $false
$ffmpegAfterRevoke = -1
$devId = $null
$devRevoked = $false
$c2 = $null; $r2 = $null; $s2 = $null
try {
    $enableBody = @{ enabled = $true; full_desktop_mode_authorized = $false; port = $origLinkCfg.port; max_bitrate_mbps = $origLinkCfg.max_bitrate_mbps; lan_bind = $origLinkCfg.lan_bind } | ConvertTo-Json
    $null = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/config" -Method Post -Headers $hdr -ContentType "application/json" -Body $enableBody
    $pairStart = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/pair" -Method Post -Headers $hdr -ContentType "application/json" -Body ('{"role":"controller","allowed_instances":["' + $InstanceId + '"],"desktop_authorized":false}')
    $pairDone = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/complete" -Method Post -ContentType "application/json" -Body (@{ code = $pairStart.code; device_name = "v09x-revoke-e2e"; platform = "android" } | ConvertTo-Json)
    $devId = $pairDone.device.device_id
    $devTok = $pairDone.session_token

    $c2 = New-Object System.Net.Http.HttpClient
    $c2.Timeout = [TimeSpan]::FromSeconds(15)
    $c2.DefaultRequestHeaders.Authorization = New-Object System.Net.Http.Headers.AuthenticationHeaderValue("Bearer", $devTok)
    $r2 = $c2.SendAsync((New-Object System.Net.Http.HttpRequestMessage([System.Net.Http.HttpMethod]::Get, $streamUrl)), [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
    # Strictly verify HTTP 200, exact video/h264 Content-Type, transport/encoder headers, and bounded-deadline initial Annex-B start code BEFORE revoking (R3-P1-06).
    $revocationHttpStatus = [int]$r2.StatusCode
    if ($revocationHttpStatus -ne 200) { throw "Paired device stream returned HTTP $revocationHttpStatus instead of 200" }
    $ct2 = if ($r2.Content.Headers.ContentType) { $r2.Content.Headers.ContentType.MediaType } else { "" }
    if ($ct2 -ne "video/h264") { throw "Unexpected paired stream Content-Type: '$ct2' (expected exact 'video/h264')" }
    $tVals = $null; $eVals = $null
    if ($r2.Headers.TryGetValues("X-Aether-Stream-Transport", [ref]$tVals)) { $revocationTransport = ($tVals | Select-Object -First 1) }
    if ($r2.Headers.TryGetValues("X-Aether-Stream-Encoder", [ref]$eVals)) { $revocationEncoder = ($eVals | Select-Object -First 1) }
    if ([string]::IsNullOrWhiteSpace($revocationTransport) -or [string]::IsNullOrWhiteSpace($revocationEncoder)) {
        throw "Paired stream missing X-Aether-Stream-Transport/Encoder headers (transport='$revocationTransport' encoder='$revocationEncoder')"
    }

    $s2 = $r2.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
    $b2 = New-Object byte[] 16384
    $initReadTask = $s2.ReadAsync($b2, 0, $b2.Length)
    if (-not $initReadTask.Wait(5000)) { throw "Paired device stream timed out (>5s) waiting for initial H.264 bytes" }
    $firstN = $initReadTask.Result
    if ($firstN -le 0) { throw "Paired device stream did not emit initial bytes" }
    $revocationAnnexBVerified = Test-HasAnnexBStartCode -Buf $b2 -Len $firstN
    if (-not $revocationAnnexBVerified) { throw "Paired device initial payload lacked H.264 Annex-B start code ($firstN bytes)" }

    # Revoke paired device WHILE verified H.264 stream is open, assert API `revoked == true`, and time EOF teardown with a SINGLE exact remaining-time deadline (R5-P2-01)!
    $swRev = [System.Diagnostics.Stopwatch]::StartNew()
    $revResp = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/devices/$devId/revoke" -Method Post -Headers $hdr -TimeoutSec 5
    $revocationApiConfirmed = [bool]($revResp -and $revResp.revoked)
    if (-not $revocationApiConfirmed) { throw "Revoke endpoint did not return revoked=true for device $devId" }
    $devRevoked = $true

    $revokeDeadlineMs = 5000
    while ($true) {
        $remMs = [int]($revokeDeadlineMs - $swRev.ElapsedMilliseconds)
        if ($remMs -le 0) { break }
        $rt = $s2.ReadAsync($b2, 0, $b2.Length)
        if (-not $rt.Wait($remMs)) { break }
        if ($rt.Result -le 0) {
            if ($swRev.ElapsedMilliseconds -le $revokeDeadlineMs) { $revocationStreamClosed = $true }
            break
        }
    }
    $swRev.Stop()
    if (-not $revocationStreamClosed) {
        $revocationTeardownMs = $null
        $revocationError = "Paired device H.264 stream did not close within ${revokeDeadlineMs}ms after confirmed revocation"
        Write-Warning $revocationError
    } else {
        $revocationTeardownMs = [math]::Round($swRev.Elapsed.TotalMilliseconds, 1)
    }
    # Sample residual FFmpeg children BEFORE disposing client socket so client disconnect cannot confound revocation teardown (R3-P1-06).
    Start-Sleep -Milliseconds 500
    $ffmpegAfterRevoke = Count-DaemonFfmpegChildren -DaemonPid $myDaemonPid
    Write-Host "  Revocation teardown: http=$revocationHttpStatus ct=$ct2 transport=$revocationTransport encoder=$revocationEncoder revoked=$revocationApiConfirmed closed=$revocationStreamClosed in ${revocationTeardownMs}ms | ffmpeg children (pre-dispose EOF+500ms)=$ffmpegAfterRevoke"
} finally {
    if ($s2) { try { $s2.Dispose() } catch {} }
    if ($r2) { try { $r2.Dispose() } catch {} }
    if ($c2) { try { $c2.Dispose() } catch {} }
    # Best-effort revoke of any temporary paired controller if stream prechecks threw early (R4-P1-04).
    if ($devId -and -not $devRevoked) {
        try {
            $finRev = Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/devices/$devId/revoke" -Method Post -Headers $hdr -TimeoutSec 5
            if (-not ($finRev -and $finRev.revoked)) { Write-Warning "Cleanup revoke returned revoked=false for $devId" }
        } catch {
            Write-Warning "Failed to revoke temporary paired device $devId in finally: $($_.Exception.Message)"
        }
    }
    $restoreBody = @{ enabled = [bool]$origLinkCfg.enabled; full_desktop_mode_authorized = [bool]$origLinkCfg.full_desktop_mode_authorized; port = $origLinkCfg.port; max_bitrate_mbps = $origLinkCfg.max_bitrate_mbps; lan_bind = [bool]$origLinkCfg.lan_bind } | ConvertTo-Json
    try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/link/config" -Method Post -Headers $hdr -ContentType "application/json" -Body $restoreBody -TimeoutSec 5 | Out-Null } catch {}
}

$report = [ordered]@{
    timestamp_utc = (Get-Date).ToUniversalTime().ToString("o")
    host = "AMD Ryzen 7 9700X | AMD Radeon RX 9070 XT 16 GB | 32 GB DDR5 | Windows 11"
    daemon_hw_encoder = $ping.hw_encoder
    phone = [ordered]@{
        serial = $PhoneSerial
        model = $phoneModel
        android_version = $phoneVer
        security_patch = $phonePatch
        selinux = $phoneSelinux
        battery_pct = $battLevel
        battery_temp_c = $battTempC
        companion_app_package = "dev.aetherdroid.link"
        companion_app_launched_pid = $compPid
        companion_app_video_decoder_verified = $false
        companion_app_note = "Native companion app launched cleanly on S22 Ultra; raw H.264 stream measurements below were collected via HTTP curl/HttpClient clients (not in-app MediaCodec playback)."
    }
    s22_adb_reverse_http_checks = [ordered]@{
        health_ms = $phoneHealthMs
        health_response = $phoneHealth
        shm_screen_jpg_http = $phoneJpgCode
        shm_screen_jpg_bytes = $phoneJpgBytes
        shm_screen_jpg_ms = $phoneJpgMs
        curl_6s_h264_bytes = $s22StreamBytes
        curl_6s_header_transport = $s22Transport
        curl_6s_header_encoder = $s22Encoder
    }
    sustained_stream_over_180s = [ordered]@{
        target_sec = $StreamDurationSec
        measured_elapsed_sec = $sustainedSec
        http_status = $sustainedHttp
        header_transport = $sustainedTransport
        header_encoder = $sustainedEncoder
        total_bytes = $totalBytes
        avg_bitrate_kbps = [math]::Round(($totalBytes * 8.0) / ($sustainedSec * 1000.0), 1)
        annexb_start_codes = $totalStarts
        sps_nal_count = $totalSps
        idr_nal_count = $totalIdr
        live_input_during_stream_ok = $inputOk
        portrait_rotation_bytes_after = $bytesAfterPortrait
        landscape_restore_bytes_after = $bytesAfterLandscape
        ffmpeg_children_after_disconnect = $ffmpegAfterDisconnect
        interval_samples = $intervals
    }
    live_auth_revocation_check = [ordered]@{
        http_status = $revocationHttpStatus
        header_transport = $revocationTransport
        header_encoder = $revocationEncoder
        initial_annexb_verified = $revocationAnnexBVerified
        revoke_api_confirmed = $revocationApiConfirmed
        stream_closed_on_revoke = $revocationStreamClosed
        teardown_eof_ms = $revocationTeardownMs
        ffmpeg_children_after_revoke_500ms = $ffmpegAfterRevoke
        error = $revocationError
    }
}

$report | ConvertTo-Json -Depth 6 | Set-Content -Path $OutJson -Encoding UTF8
Write-Host "`nSaved complete S22 Ultra + >180s SHM->AMF E2E report to $OutJson"
if ($revocationError) {
    throw $revocationError
}
} finally {
    # Outer finally guarantees sustained HTTP handles, temporary adb reverse, and test VM are cleaned up on ANY failure (R5-P2-02).
    if ($netStream) { try { $netStream.Dispose() } catch {} }
    if ($respMsg)   { try { $respMsg.Dispose() } catch {} }
    if ($client)    { try { $client.Dispose() } catch {} }
    if ($reverseAdded) {
        try { & $adb -s $PhoneSerial reverse --remove tcp:47290 2>$null | Out-Null } catch {}
    }
    if ($vmStarted) {
        try { Invoke-RestMethod -Uri "http://127.0.0.1:47290/api/v1/instances/$InstanceId/stop" -Method Post -Headers $hdr -TimeoutSec 15 | Out-Null } catch {}
    }
    if ($s22Token) {
        Exit-AetherLabHwReservation -Resource "s22-ultra" -Token $s22Token
    }
}
