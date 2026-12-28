<#
.SYNOPSIS
    Shared PowerShell wrapper around the machine-wide `aether-lab.exe` Coordinator CLI.
    Fails closed on any safety violation, stale binary, active user game, driver hold,
    missing coordinator executable, or active EMERGENCY_STOP.
#>

function Resolve-AetherLabCli {
    param([string]$RepoRoot = (Split-Path $PSScriptRoot -Parent))
    $candidates = @(
        (Join-Path $RepoRoot "target\release\aether-lab.exe"),
        (Join-Path $RepoRoot "target\debug\aether-lab.exe"),
        (Join-Path $env:LOCALAPPDATA "aetherdroid\lab-coordinator\bin\aether-lab.exe")
    )
    foreach ($c in $candidates) {
        if (Test-Path -LiteralPath $c) { return $c }
    }
    throw "[AetherLab FAIL-CLOSED] Required aether-lab.exe not found in release/debug/coordinator paths. Build with `cargo build --release -p aetherdroid-lab` before running QA scripts."
}

function Assert-AetherLabQaPreflight {
    <#
    .SYNOPSIS
        Fail-closed preflight check for daemon-driven QA scripts. Defaults to `safe_software_qa`.
        Verifies runtime/daemon SHA-256 checksums, EMERGENCY_STOP, active user games,
        driver health holds, untracked VMs, CPU/RAM budgets, and approved hardware windows.
    #>
    param(
        [string]$AgentId = "agent-1",
        [ValidateSet("safe_software_qa", "single_instance_hardware_test", "approved_multi_instance_hardware_test")]
        [string]$PolicyMode = "safe_software_qa",
        [int]$MaxVms = 1,
        [switch]$UsesSnapshots,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent),
        [string]$RuntimeRoot = "",
        [string]$DaemonExe = ""
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    if ([string]::IsNullOrWhiteSpace($RuntimeRoot)) {
        $RuntimeRoot = Join-Path $RepoRoot "runtime\aether-runtime"
    }
    if ([string]::IsNullOrWhiteSpace($DaemonExe)) {
        $cand = Join-Path $RepoRoot "target\release\aetherdroidd.exe"
        if (Test-Path -LiteralPath $cand) { $DaemonExe = $cand }
    }

    # Check if a live daemon is listening on 47290 and inspect its ACTUAL executable path so
    # a stale daemon binary from an older branch/workspace cannot silently serve requests!
    $listeningPid = (Get-NetTCPConnection -LocalPort 47290 -State Listen -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty OwningProcess)
    if ($listeningPid) {
        $liveProc = Get-Process -Id $listeningPid -ErrorAction SilentlyContinue
        if ($liveProc -and $liveProc.Path) {
            $DaemonExe = $liveProc.Path
        }
    }

    $argsList = @(
        "preflight-qa",
        "--agent", $AgentId,
        "--mode", $PolicyMode,
        "--runtime-root", $RuntimeRoot,
        "--max-vms", $MaxVms.ToString(),
        "--json"
    )
    if (-not [string]::IsNullOrWhiteSpace($DaemonExe)) {
        $argsList += @("--daemon-exe", $DaemonExe)
    }
    if ($UsesSnapshots) {
        $argsList += "--uses-snapshots"
    }

    $output = & $cli @argsList 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED exit=$LASTEXITCODE]`n$($output -join "`n")"
    }
    $env:AETHER_GRAPHICS_POLICY = $PolicyMode
    return ($output -join "`n" | ConvertFrom-Json)
}

function Enter-AetherLabHwReservation {
    param(
        [Parameter(Mandatory)][string]$Resource,
        [string]$AgentId = "agent-1",
        [string]$Reason = "QA hardware test",
        [int]$TtlMins = 30,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $out = & $cli reserve-hw --resource $Resource --agent $AgentId --reason $Reason --ttl-mins $TtlMins --owner-pid $PID --json 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED reserve-hw '$Resource']`n$($out -join "`n")"
    }
    return ($out -join "`n" | ConvertFrom-Json)
}

function Exit-AetherLabHwReservation {
    param(
        [Parameter(Mandatory)][string]$Resource,
        [string]$AgentId = "agent-1",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    try {
        $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
        & $cli release-hw --resource $Resource --agent $AgentId 2>&1 | Out-Null
    } catch {}
}

function Assert-AetherVmNoHwVulkan {
    <#
    .SYNOPSIS
        Post-spawn loaded-DLL check proving a SafeSoftwareQa VM process did NOT load
        amdvlk64.dll or any other hardware GPU Vulkan/OpenGL ICD.
    #>
    param(
        [Parameter(Mandatory)][int]$VmPid,
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    $out = & $cli verify-no-hw-vulkan --pid $VmPid --json 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "[AetherLab FAIL-CLOSED verify-no-hw-vulkan PID=$VmPid]`n$($out -join "`n")"
    }
    return ($out -join "`n" | ConvertFrom-Json)
}

function Invoke-AetherLabEmergencyStop {
    param(
        [Parameter(Mandatory)][string]$Reason,
        [string]$By = "agent-1",
        [string]$RepoRoot = (Split-Path $PSScriptRoot -Parent)
    )
    $cli = Resolve-AetherLabCli -RepoRoot $RepoRoot
    & $cli emergency-stop --reason $Reason --by $By --json
}

Export-ModuleMember -Function Resolve-AetherLabCli, Assert-AetherLabQaPreflight, Enter-AetherLabHwReservation, Exit-AetherLabHwReservation, Assert-AetherVmNoHwVulkan, Invoke-AetherLabEmergencyStop
