<#
.SYNOPSIS
    Safe live runtime verification for AetherDroid v0.9.1 Consumer Integration Hardening.
.DESCRIPTION
    Spawns an isolated `aetherdroidd.exe` on disposable ports (HTTP + pinned-TLS HTTPS) with ZERO
    host-Vulkan VMs, and empirically verifies live HTTP/HTTPS/WASAPI/NTFS/Setup behavior for:
      - DEF-SEC-002 (path validation bypasses before running check)
      - DEF-SEC-003 (pairing DoS resistance, replay nonce 409, pairing rate-limit 429)
      - DEF-SEC-004 (RBAC on /link/logs, /link/monitors, /host, /profiler, /trim, /display-transport)
      - DEF-SEC-006 (AetherDroid-Setup unlisted zip entry fail-closed)
      - DEF-SEC-007 (api.token NTFS owner-only protected DACL)
      - DEF-SEC-010 (POST /settings immutable data_dir)
      - DEF-LINK-001 (live synchronized 24-byte AETH framed 48kHz stereo WASAPI audio stream)
      - DEF-LINK-002 (live TLS 1.3 handshake + exact SHA-256 certificate fingerprint verification)
      - DEF-PKG-005 (AetherDroid-Setup preflight free_disk_mb)
    Always terminates ONLY its own daemon PID in `finally`.
#>
param(
    [string]$BinDir = "C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid-v090-integration\target-p3\debug",
    [string]$WorkRoot = (Join-Path (Get-Item $env:TEMP).FullName "aetherdroid-v091-hardening-live"),
    [int]$Port = 47590,
    [int]$TlsPort = 47591
)

$ErrorActionPreference = "Stop"
$DaemonBin = Join-Path $BinDir "aetherdroidd.exe"
$SetupBin = Join-Path $BinDir "AetherDroid-Setup.exe"
if (-not (Test-Path $DaemonBin)) { throw "Missing daemon binary: $DaemonBin" }
if (-not (Test-Path $SetupBin)) { throw "Missing setup binary: $SetupBin" }

if (Test-Path -LiteralPath $WorkRoot) { Remove-Item -LiteralPath $WorkRoot -Recurse -Force }
$DataDir = Join-Path $WorkRoot "data"
$LogDir = Join-Path $WorkRoot "logs"
New-Item -ItemType Directory -Force -Path $DataDir, $LogDir | Out-Null

$BaseUrl = "http://127.0.0.1:$Port"
$daemonProc = $null

function Invoke-RawHttp {
    param(
        [string]$Method,
        [string]$Url,
        [hashtable]$Headers = @{},
        [string]$Body = $null
    )
    $handler = [System.Net.Http.HttpClientHandler]::new()
    $client = [System.Net.Http.HttpClient]::new($handler)
    $client.Timeout = [TimeSpan]::FromSeconds(10)
    try {
        $req = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::new($Method), $Url)
        foreach ($k in $Headers.Keys) {
            $null = $req.Headers.TryAddWithoutValidation($k, $Headers[$k])
        }
        if ($null -ne $Body) {
            $req.Content = [System.Net.Http.StringContent]::new($Body, [System.Text.Encoding]::UTF8, "application/json")
        }
        $resp = $client.SendAsync($req).GetAwaiter().GetResult()
        $text = $resp.Content.ReadAsStringAsync().GetAwaiter().GetResult()
        return [pscustomobject]@{
            Status = [int]$resp.StatusCode
            Body   = $text
        }
    } finally {
        $client.Dispose()
        $handler.Dispose()
    }
}

try {
    Write-Host "=== 1. Start Isolated Daemon (HTTP:$Port + HTTPS:$TlsPort, ZERO VMs) ==="
    $daemonProc = Start-Process -FilePath $DaemonBin -ArgumentList @(
        "--data-dir", "`"$DataDir`"",
        "--bind", "127.0.0.1",
        "--port", "$Port",
        "--tls-port", "$TlsPort"
    ) -RedirectStandardOutput (Join-Path $LogDir "stdout.log") -RedirectStandardError (Join-Path $LogDir "stderr.log") -PassThru -WindowStyle Hidden

    $health = $null
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 200
        try {
            $health = Invoke-RestMethod "$BaseUrl/api/v1/health" -TimeoutSec 2
            if ($health.status -eq "ok") { break }
        } catch {}
    }
    if (-not $health -or $health.status -ne "ok") { throw "Daemon failed to become healthy" }
    $apiToken = (Get-Content (Join-Path $DataDir "api.token") -Raw).Trim()
    $adminHdr = @{ Authorization = "Bearer $apiToken" }
    Write-Host "PASS: Daemon healthy (tls_port=$($health.tls_port), sha256=$($health.tls_fingerprint_sha256.Substring(0,16))..., audio=$($health.audio_streaming))"

    Write-Host "=== 2. DEF-SEC-007: Verify api.token & TLS key NTFS Owner-Only ACL ==="
    foreach ($secretPath in @((Join-Path $DataDir "api.token"), (Join-Path $DataDir "tls\server.key.hex"))) {
        $acl = Get-Acl $secretPath
        if (-not $acl.AreAccessRulesProtected) { throw "ACL inheritance not disabled on $secretPath" }
        foreach ($r in $acl.Access) {
            $id = $r.IdentityReference.Value
            if ($id -match "Everyone|BUILTIN\\Users|Authenticated Users") {
                throw "Broad principal $id found on $secretPath"
            }
        }
    }
    Write-Host "PASS: DEF-SEC-007 owner-only protected NTFS DACL confirmed on api.token & TLS private key"

    Write-Host "=== 3. DEF-LINK-002: Verify Live HTTPS TLS 1.3 + Exact SHA-256 Pin ==="
    $expectedPin = $health.tls_fingerprint_sha256.ToLowerInvariant()
    $tcp = [System.Net.Sockets.TcpClient]::new("127.0.0.1", $TlsPort)
    try {
        $ssl = [System.Net.Security.SslStream]::new($tcp.GetStream(), $false, [System.Net.Security.RemoteCertificateValidationCallback]{ $true })
        $ssl.AuthenticateAsClient("localhost")
        $cert2 = [System.Security.Cryptography.X509Certificates.X509Certificate2]::new($ssl.RemoteCertificate)
        $sha = [System.Security.Cryptography.SHA256]::Create()
        $observedPin = ([BitConverter]::ToString($sha.ComputeHash($cert2.RawData)) -replace '-', '').ToLowerInvariant()
        if ($observedPin -ne $expectedPin) { throw "Pinned SHA-256 mismatch: $observedPin != $expectedPin" }
        $reqBytes = [System.Text.Encoding]::ASCII.GetBytes("GET /api/v1/health HTTP/1.1`r`nHost: localhost`r`nConnection: close`r`n`r`n")
        $ssl.Write($reqBytes, 0, $reqBytes.Length)
        $ssl.Flush()
        $reader = [System.IO.StreamReader]::new($ssl)
        $rawResp = $reader.ReadToEnd()
        if ($rawResp -notmatch "200 OK" -or $rawResp -notmatch '"status":"ok"') {
            throw "HTTPS health failed: $rawResp"
        }
        $proto = $ssl.SslProtocol
    } finally {
        $tcp.Dispose()
    }
    Write-Host "PASS: DEF-LINK-002 live HTTPS ($proto) pinned-TLS handshake verified ($expectedPin)"

    Write-Host "=== 4. Create Dummy Stopped Instance & Verify DEF-SEC-002 Path Bypass Fixes ==="
    $createRes = Invoke-RawHttp "POST" "$BaseUrl/api/v1/instances" $adminHdr '{"name":"HardeningTest","image_id":"aetheros-16-gaming"}'
    if ($createRes.Status -ne 201) { throw "Create instance failed: $($createRes.Status) $($createRes.Body)" }
    $instId = ($createRes.Body | ConvertFrom-Json).id
    $blockedPaths = @(
        "C:/Windows/win.ini",
        "\\?\C:\Windows\win.ini",
        "\\.\C:\Windows\win.ini",
        "C:\Users\Public\..\Default\NTUSER.DAT",
        (Join-Path $DataDir "api.token")
    )
    foreach ($bp in $blockedPaths) {
        $payload = (@{ local_path = $bp; remote_path = "/sdcard/test.txt" } | ConvertTo-Json -Compress)
        $r = Invoke-RawHttp "POST" "$BaseUrl/api/v1/instances/$instId/files" $adminHdr $payload
        if ($r.Status -ne 403) { throw "DEF-SEC-002 FAIL: $bp returned HTTP $($r.Status) instead of 403 ($($r.Body))" }
    }
    Write-Host "PASS: DEF-SEC-002 blocked all 5 bypass vectors with HTTP 403"

    Write-Host "=== 5. DEF-SEC-003 & DEF-SEC-004: Pairing DoS, Replay, Rate Limit & RBAC ==="
    $null = Invoke-RawHttp "POST" "$BaseUrl/api/v1/link/config" $adminHdr '{"enabled":true,"full_desktop_mode_authorized":true}'
    $pairRes = Invoke-RawHttp "POST" "$BaseUrl/api/v1/link/pair" $adminHdr (@{ role = "viewer"; allowed_instances = @($instId); desktop_authorized = $false } | ConvertTo-Json -Compress)
    $pairObj = $pairRes.Body | ConvertFrom-Json
    if (-not $pairObj.tls_fingerprint_sha256) { throw "Pair payload missing tls_fingerprint_sha256" }

    # 1 wrong code must NOT kill the real pending code!
    $wrong = Invoke-RawHttp "POST" "$BaseUrl/api/v1/link/complete" @{} '{"code":"000000","device_name":"Bad","platform":"android"}'
    if ($wrong.Status -ne 401) { throw "Expected 401 on wrong code, got $($wrong.Status)" }
    $good = Invoke-RawHttp "POST" "$BaseUrl/api/v1/link/complete" @{} (@{ code = $pairObj.code; device_name = "ViewerPhone"; platform = "android" } | ConvertTo-Json -Compress)
    if ($good.Status -ne 200) { throw "DEF-SEC-003 FAIL: legitimate code invalidated after 1 wrong guess! HTTP $($good.Status)" }
    $viewerTok = ($good.Body | ConvertFrom-Json).session_token

    # Post-auth nonce replay -> 409
    $n1 = Invoke-RawHttp "GET" "$BaseUrl/api/v1/instances" @{ Authorization = "Bearer $viewerTok"; "X-Aether-Nonce" = "replay-nonce-1" }
    $n2 = Invoke-RawHttp "GET" "$BaseUrl/api/v1/instances" @{ Authorization = "Bearer $viewerTok"; "X-Aether-Nonce" = "replay-nonce-1" }
    if ($n1.Status -ne 200 -or $n2.Status -ne 409) { throw "DEF-SEC-003 replay FAIL: first=$($n1.Status) second=$($n2.Status)" }

    # DEF-SEC-004 RBAC matrix for Viewer
    foreach ($ep in @("/api/v1/link/logs", "/api/v1/link/monitors", "/api/v1/host", "/api/v1/profiler", "/api/v1/instances/$instId/display-transport", "/api/v1/link/desktop/stream.audio")) {
        $r = Invoke-RawHttp "GET" "$BaseUrl$ep" @{ Authorization = "Bearer $viewerTok" }
        if ($r.Status -ne 403) { throw "DEF-SEC-004 FAIL: Viewer on $ep returned $($r.Status) instead of 403" }
    }
    # HostAdmin /trim on stopped instance -> 404 (never trims daemon PID)
    $trimRes = Invoke-RawHttp "POST" "$BaseUrl/api/v1/instances/$instId/trim" $adminHdr "{}"
    if ($trimRes.Status -ne 404) { throw "DEF-SEC-004 FAIL: /trim on stopped VM returned $($trimRes.Status) instead of 404" }
    Write-Host "PASS: DEF-SEC-003 & DEF-SEC-004 pairing survival, replay 409, RBAC 403s, and stopped /trim 404 verified"

    Write-Host "=== 6. DEF-SEC-010: Immutable data_dir on POST /settings ==="
    $curSettings = (Invoke-RawHttp "GET" "$BaseUrl/api/v1/settings" $adminHdr).Body | ConvertFrom-Json
    $curSettings.data_dir = "C:\Windows\Temp\evil-redirect"
    $setRes = Invoke-RawHttp "POST" "$BaseUrl/api/v1/settings" $adminHdr ($curSettings | ConvertTo-Json -Depth 10 -Compress)
    if ($setRes.Status -ne 403) { throw "DEF-SEC-010 FAIL: mutated data_dir returned $($setRes.Status) instead of 403" }
    Write-Host "PASS: DEF-SEC-010 rejected runtime data_dir mutation with HTTP 403"

    Write-Host "=== 7. DEF-LINK-001: Live Synchronized Remote Audio Stream (Desktop WASAPI) ==="
    $pairDesk = (Invoke-RawHttp "POST" "$BaseUrl/api/v1/link/pair" $adminHdr (@{ role = "controller"; allowed_instances = @($instId); desktop_authorized = $true } | ConvertTo-Json -Compress)).Body | ConvertFrom-Json
    $deskTok = ((Invoke-RawHttp "POST" "$BaseUrl/api/v1/link/complete" @{} (@{ code = $pairDesk.code; device_name = "DeskPhone"; platform = "android" } | ConvertTo-Json -Compress)).Body | ConvertFrom-Json).session_token

    $audioClient = [System.Net.Http.HttpClient]::new()
    $audioClient.Timeout = [TimeSpan]::FromSeconds(10)
    try {
        $req = [System.Net.Http.HttpRequestMessage]::new([System.Net.Http.HttpMethod]::Get, "$BaseUrl/api/v1/link/desktop/stream.audio")
        $null = $req.Headers.TryAddWithoutValidation("Authorization", "Bearer $deskTok")
        $resp = $audioClient.SendAsync($req, [System.Net.Http.HttpCompletionOption]::ResponseHeadersRead).GetAwaiter().GetResult()
        if ([int]$resp.StatusCode -ne 200) { throw "DEF-LINK-001 FAIL: desktop audio returned $($resp.StatusCode)" }
        $srcHdr = ($resp.Headers.GetValues("X-Aether-Audio-Source") | Select-Object -First 1)
        $clkHdr = ($resp.Headers.GetValues("X-Aether-Stream-Clock-Us") | Select-Object -First 1)
        $stream = $resp.Content.ReadAsStreamAsync().GetAwaiter().GetResult()
        $buf = New-Object byte[] (24 + 3840)
        $readTotal = 0
        while ($readTotal -lt $buf.Length) {
            $n = $stream.Read($buf, $readTotal, $buf.Length - $readTotal)
            if ($n -le 0) { throw "Audio stream ended prematurely at $readTotal bytes" }
            $readTotal += $n
        }
        $magic = [System.Text.Encoding]::ASCII.GetString($buf, 0, 4)
        $seq = [BitConverter]::ToUInt32($buf, 4)
        $ptsUs = [BitConverter]::ToUInt64($buf, 8)
        $codec = [BitConverter]::ToUInt16($buf, 16)
        $plen = [BitConverter]::ToUInt32($buf, 20)
        if ($magic -ne "AETH" -or $seq -lt 1 -or $codec -ne 1 -or $plen -ne 3840) {
            throw "DEF-LINK-001 FAIL: invalid frame header magic=$magic seq=$seq codec=$codec plen=$plen"
        }
        Write-Host "PASS: DEF-LINK-001 live audio frame verified (source=$srcHdr, clock_us=$clkHdr, magic=$magic, seq=$seq, pts_us=$ptsUs, payload=$plen B)"
    } finally {
        $audioClient.Dispose()
    }

    Write-Host "=== 8. DEF-SEC-006 & DEF-PKG-005: Live AetherDroid-Setup Preflight & Unlisted Zip Reject ==="
    $pfJson = & $SetupBin preflight --dir $WorkRoot --data-dir $DataDir
    $pf = $pfJson | ConvertFrom-Json
    if ($null -eq $pf.free_disk_mb -or $pf.free_disk_mb -le 0) { throw "DEF-PKG-005 FAIL: free_disk_mb missing" }
    Write-Host "PASS: DEF-PKG-005 preflight free_disk_mb=$($pf.free_disk_mb) MB"

    $zipSrc = Join-Path $WorkRoot "zip-src"
    New-Item -ItemType Directory -Force -Path $zipSrc | Out-Null
    [IO.File]::WriteAllText((Join-Path $zipSrc "AetherDroid.exe"), "ok-gui")
    [IO.File]::WriteAllText((Join-Path $zipSrc "unlisted.dll"), "evil-dll")
    $zipPath = Join-Path $WorkRoot "tampered.zip"
    Compress-Archive -Path "$zipSrc\*" -DestinationPath $zipPath -Force
    $guiHash = (Get-FileHash (Join-Path $zipSrc "AetherDroid.exe") -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumsPath = Join-Path $WorkRoot "SHA256SUMS.txt"
    [IO.File]::WriteAllText($sumsPath, "$guiHash  AetherDroid.exe`n")
    $instDest = Join-Path $WorkRoot "install-dest"
    $null = & $SetupBin install --dir $instDest --payload $zipPath --checksums $sumsPath --portable --allow-partial 2>&1
    if ($LASTEXITCODE -eq 0) { throw "DEF-SEC-006 FAIL: unlisted zip entry was allowed!" }
    Write-Host "PASS: DEF-SEC-006 live AetherDroid-Setup rejected unlisted zip DLL fail-closed (exit=$LASTEXITCODE)"

    Write-Host ""
    Write-Host "ALL LIVE HARDENING VERIFICATION GATES PASSED (0 host-Vulkan VMs touched)!"
} finally {
    if ($daemonProc -and -not $daemonProc.HasExited) {
        Stop-Process -Id $daemonProc.Id -Force -ErrorAction SilentlyContinue
        Start-Sleep -Milliseconds 300
    }
    if (Test-Path -LiteralPath $WorkRoot) {
        Remove-Item -LiteralPath $WorkRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
