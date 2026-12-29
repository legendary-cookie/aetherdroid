//! `aether-lab` — Machine-Wide Aether Lab Coordinator CLI for Agents 1–4, scripts, and operators.

use aetherdroid_core::GraphicsBackend;
use aetherdroid_lab::{
    resolve_graphics_launch_plan, scan_workspaces_for_binaries, verify_binary_not_quarantined,
    verify_process_tree_no_hw_vulkan, verify_runtime_directory, BackendRuntimeKind,
    BinaryClassification, GraphicsPolicyMode, GraphicsPolicyRequest, LabCoordinator,
    SnapshotPreflightRequest, VmLeaseRequest,
};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(
    name = "aether-lab",
    about = "Machine-wide Aether Lab Coordinator, binary validator, and graphics policy CLI"
)]
struct Cli {
    /// Emit compact machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Show machine-wide coordinator status, active leases, gaming guard, and host headroom.
    Status,
    /// Verify runtime directory SHA-256 checksums and optional daemon binary against manifest.
    CheckBinaries {
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long)]
        daemon_exe: Option<PathBuf>,
    },
    /// Read-only scan of workspaces (e.g. scratch/) for stale/quarantined executables.
    ScanWorkspaces {
        #[arg(long)]
        root: PathBuf,
    },
    /// Read-only Windows Event Log scan for GPU TDR / unexpected shutdowns / crash faults.
    CheckDriverEvents {
        #[arg(long, default_value_t = 24)]
        hours: u32,
        #[arg(long, default_value_t = false)]
        arm_hold: bool,
    },
    /// Resolve & validate effective runtime graphics arguments and env vars for a policy mode.
    ResolveGraphics {
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long, default_value_t = false)]
        quickboot: bool,
    },
    /// Acquire a fail-closed machine-wide Pending VM lease (requires persistent --owner-pid).
    AcquireVm {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        workspace: String,
        #[arg(long)]
        instance: String,
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long)]
        daemon_exe: Option<PathBuf>,
        #[arg(long, default_value_t = 2)]
        vcpus: u32,
        #[arg(long, default_value_t = 2048)]
        ram_mb: u32,
        #[arg(long, default_value_t = false)]
        quickboot: bool,
        #[arg(long, default_value_t = false)]
        uses_snapshots: bool,
        /// Optional direct parent PID owning the detached lease (defaults to direct parent; MUST equal exact direct parent, R3-P0-02).
        #[arg(long)]
        owner_pid: Option<u32>,
        /// Optional hardware reservation token authorizing GPU reuse (P1-15).
        #[arg(long)]
        hw_reservation_token: Option<Uuid>,
    },
    /// Non-acquiring fail-closed preflight check for daemon-driven QA scripts (checks full batch size & RAM).
    PreflightQa {
        #[arg(long)]
        agent: String,
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        runtime_root: PathBuf,
        #[arg(long)]
        daemon_exe: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        max_vms: usize,
        #[arg(long, default_value_t = 2048)]
        ram_mb_per_vm: u32,
        #[arg(long, default_value_t = false)]
        uses_snapshots: bool,
        #[arg(long)]
        hw_reservation_token: Option<Uuid>,
    },
    /// Immutably attach & commit a spawned child VM PID (requires owner_token + parent-child ownership).
    AttachVmPid {
        #[arg(long)]
        lease_id: Uuid,
        #[arg(long)]
        owner_token: Uuid,
        #[arg(long)]
        pid: u32,
        #[arg(long)]
        hw_reservation_token: Option<Uuid>,
        /// Resume suspended child threads inside the same coordinator-locked critical section (mandatory for new VM leases, P1-4 / P1-6).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        resume: bool,
        /// Run process-tree SW DLL audit after commit (mandatory automatically for safe_software_qa leases, R3-P1-04).
        #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
        verify_software_dlls: bool,
        /// Allow immediate pre-init audit without requiring software ICD loaded yet (default: require SW ICD!).
        #[arg(long, default_value_t = false)]
        allow_uninitialized: bool,
    },
    /// Release a VM lease by UUID + owner_token (refuses if attached VM is still alive!).
    ReleaseVm {
        #[arg(long)]
        lease_id: Uuid,
        #[arg(long)]
        owner_token: Uuid,
    },
    /// Inspect a live VM process tree's loaded DLLs to verify positive SW ICD & zero hardware GPU ICDs.
    VerifyNoHwVulkan {
        #[arg(long)]
        pid: u32,
        /// Allow early pre-init audit before Vulkan ICD initialization completes (default: require SW ICD!).
        #[arg(long, default_value_t = false)]
        allow_uninitialized: bool,
    },
    /// Preflight check for snapshot create/restore operations (fails closed while gaming or unapproved).
    PreflightSnapshot {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        instance: String,
        #[arg(long, default_value = "safe_software_qa")]
        mode: String,
        #[arg(long)]
        qemu_img: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        quickboot: bool,
        #[arg(long)]
        owning_vm_lease_id: Option<Uuid>,
        #[arg(long)]
        owning_vm_owner_token: Option<Uuid>,
    },
    /// Reserve a named shared hardware target with an authenticated token (bound strictly to direct parent PID, R3-P0-02).
    ReserveHw {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        agent: String,
        #[arg(long)]
        reason: String,
        #[arg(long, default_value_t = 30)]
        ttl_mins: u32,
        #[arg(long)]
        owner_pid: Option<u32>,
    },
    /// Revalidate an existing hardware reservation token + host GPU readiness before launching a competitor step (P1-15).
    VerifyHwReservation {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        token: Uuid,
        #[arg(long, default_value = "single_instance_hardware_test")]
        mode: String,
    },
    /// Release a named hardware reservation using its unique reservation_token.
    ReleaseHw {
        #[arg(long)]
        resource: String,
        #[arg(long)]
        token: Uuid,
    },
    /// Same-handle verified termination of ONLY the owned VM process for a lease and release.
    CleanupOwned {
        #[arg(long)]
        lease_id: Uuid,
        #[arg(long)]
        owner_token: Uuid,
    },
    /// Operator-only resolution of a CleanupRequired lease whose owner and VM processes are both dead.
    ResolveDeadLease {
        #[arg(long)]
        lease_id: Uuid,
        #[arg(long, default_value = "operator")]
        by: String,
        #[arg(long)]
        reason: String,
    },
    /// Arm machine-wide EMERGENCY_STOP immediately across all workspaces.
    EmergencyStop {
        #[arg(long)]
        reason: String,
        #[arg(long, default_value = "operator")]
        by: String,
    },
    /// Clear machine-wide EMERGENCY_STOP.
    ClearEmergencyStop {
        #[arg(long, default_value = "operator")]
        by: String,
    },
    /// Grant a time-bounded user-approved hardware-Vulkan testing window.
    GrantHwWindow {
        #[arg(long)]
        mode: String,
        #[arg(long, default_value_t = 1)]
        max_vms: usize,
        #[arg(long, default_value_t = 30)]
        ttl_mins: u32,
        #[arg(long)]
        approved_by: String,
        #[arg(long)]
        reason: String,
        #[arg(long, default_value_t = false)]
        allow_snapshots: bool,
    },
    /// Revoke any active hardware-Vulkan testing window.
    RevokeHwWindow,
    /// Acknowledge driver health hold for a bounded duration after review.
    AckDriverHold {
        #[arg(long)]
        by: String,
        #[arg(long, default_value_t = 12)]
        ttl_hours: u32,
    },
    /// Sync canonical crates/aetherdroid-lab/runtime-manifest.json into machine-wide coordinator storage.
    SyncManifest {
        #[arg(long)]
        source: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("[aether-lab FAIL-CLOSED] {err}");
            ExitCode::from(90)
        }
    }
}

fn print_out<T: serde::Serialize>(json_mode: bool, val: &T, human: &str) {
    if json_mode {
        println!(
            "{}",
            serde_json::to_string_pretty(val).unwrap_or_else(|_| "{}".into())
        );
    } else {
        println!("{human}");
    }
}

fn run(cli: Cli) -> aetherdroid_lab::Result<ExitCode> {
    let coord = LabCoordinator::open_default()?;
    match cli.cmd {
        Cmd::Status => {
            let st = coord.status()?;
            let human = format!(
                "Coordinator Dir : {}\nEmergency Stop  : {}\nDriver Hold     : {} ({:?})\nActive Games    : {}\nActive Leases   : {} (reserved {} vCPU, {} MB RAM, {} MB pending)\nUntracked VMs   : {}\n3rd-Party Emus  : {}\nHost Headroom   : CPU {:.1}%, Free RAM {} MB / {} MB",
                st.coordinator_dir.display(),
                st.emergency_stop_active,
                st.driver_hold_blocks_hw_qa,
                st.driver_hold_block_reason,
                st.active_gaming_processes.len(),
                st.state.vm_leases.len(),
                st.reserved_vcpus,
                st.reserved_ram_mb,
                st.pending_reserved_ram_mb,
                st.untracked_aether_vms.len(),
                st.running_third_party_emulators.len(),
                st.host_cpu_pct,
                st.host_available_ram_mb,
                st.host_total_ram_mb,
            );
            print_out(cli.json, &st, &human);
            Ok(ExitCode::SUCCESS)
        }
        Cmd::CheckBinaries {
            runtime_root,
            daemon_exe,
        } => {
            let manifest = coord.load_manifest()?;
            let rt_report = verify_runtime_directory(&runtime_root, &manifest);
            let daemon_check = daemon_exe
                .as_deref()
                .map(|p| verify_binary_not_quarantined(p, &manifest));
            let daemon_ok = daemon_check.as_ref().map(|r| r.is_ok()).unwrap_or(true);
            let payload = serde_json::json!({
                "passed": rt_report.passed && daemon_ok,
                "runtime": rt_report,
                "daemon_sha256": daemon_check.as_ref().and_then(|r| r.as_ref().ok()),
                "daemon_error": daemon_check.as_ref().and_then(|r| r.as_ref().err().map(|e| e.to_string())),
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Runtime check: {} | Daemon check: {}",
                    if rt_report.passed { "PASS" } else { "FAIL" },
                    if daemon_ok { "PASS" } else { "FAIL" }
                ),
            );
            if rt_report.passed && daemon_ok {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(91))
            }
        }
        Cmd::ScanWorkspaces { root } => {
            let manifest = coord.load_manifest()?;
            let records = scan_workspaces_for_binaries(&root, &manifest);
            let quarantined = records
                .iter()
                .filter(|r| {
                    matches!(
                        r.classification,
                        BinaryClassification::QuarantinedStale
                            | BinaryClassification::RuntimeHashMismatch
                    )
                })
                .count();
            let payload = serde_json::json!({
                "root": root,
                "total_binaries_scanned": records.len(),
                "stale_or_mismatched_count": quarantined,
                "records": records,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Scanned {} binaries under {}: {} stale/mismatched flagged",
                    records.len(),
                    root.display(),
                    quarantined
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::CheckDriverEvents { hours, arm_hold } => {
            let (events, hold) = coord.check_and_record_driver_events(hours, arm_hold)?;
            let payload = serde_json::json!({
                "lookback_hours": hours,
                "events_count": events.len(),
                "driver_health_hold": hold,
                "events": events,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Driver/freeze events in last {hours}h: {} | driver_health_hold.active={}",
                    events.len(),
                    hold.active
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ResolveGraphics {
            mode,
            runtime_root,
            quickboot,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let manifest = coord.load_manifest()?;
            let plan = resolve_graphics_launch_plan(
                &GraphicsPolicyRequest {
                    policy_mode: parsed,
                    requested_backend: GraphicsBackend::Auto,
                    runtime_root,
                    quickboot_enabled: quickboot,
                    encrypt_userdata: false,
                    extra_features: vec![],
                },
                &manifest,
            )?;
            print_out(
                cli.json,
                &plan,
                &format!(
                    "Mode={} -> -gpu {} -feature {} (uses_host_gpu={}, sw_dll_audit={})",
                    plan.policy_mode.as_str(),
                    plan.gpu_arg,
                    plan.feature_flag_csv(),
                    plan.uses_host_gpu,
                    plan.requires_post_spawn_dll_audit
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AcquireVm {
            agent,
            workspace,
            instance,
            mode,
            runtime_root,
            daemon_exe,
            vcpus,
            ram_mb,
            quickboot,
            uses_snapshots,
            owner_pid,
            hw_reservation_token,
        } => {
            let self_pid = std::process::id();
            let resolved_owner_pid = match owner_pid {
                Some(p) => p,
                None => aetherdroid_lab::query_process_parent_pid(self_pid)?,
            };
            // Authenticate that owner_pid is a genuine live ancestor of this CLI process (R3-P0-02).
            let verified_owner =
                aetherdroid_lab::verify_direct_parent_process(resolved_owner_pid, self_pid)?;
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let guard = coord.preflight_and_acquire_vm(&VmLeaseRequest {
                backend: BackendRuntimeKind::AetherRuntime,
                agent_id: agent,
                workspace_path: workspace,
                instance_id: instance,
                mode: parsed,
                requested_backend: GraphicsBackend::Auto,
                vcpus,
                ram_mb,
                quickboot_enabled: quickboot,
                encrypt_userdata: false,
                uses_snapshots: uses_snapshots || quickboot,
                extra_features: vec![],
                runtime_root,
                executable_override: None,
                daemon_exe,
                owner_pid_override: Some(verified_owner.pid),
                owner_identity_override: Some(verified_owner),
                hw_reservation_token,
            })?;
            let lease = guard.lease.clone();
            let owner_token = guard.owner_token;
            let plan = guard.graphics_plan.clone();
            std::mem::forget(guard);
            let payload = serde_json::json!({
                "lease": lease,
                "owner_token": owner_token,
                "graphics_plan": plan,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Granted Pending VM lease {} (owner_token={owner_token})",
                    lease.lease_id
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::PreflightQa {
            agent,
            mode,
            runtime_root,
            daemon_exe,
            max_vms,
            ram_mb_per_vm,
            uses_snapshots,
            hw_reservation_token,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            if max_vms > 1 && parsed != GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest {
                return Err(aetherdroid_lab::LabError::SafetyBlocked(format!(
                    "multi-instance QA ({max_vms} VMs) requires mode=approved_multi_instance_hardware_test with an explicit coordinator approval window (requested mode `{}`)",
                    parsed.as_str()
                )));
            }
            let guard = coord.preflight_and_acquire_vm_batch(
                &VmLeaseRequest {
                    backend: BackendRuntimeKind::AetherRuntime,
                    agent_id: agent,
                    workspace_path: std::env::current_dir()
                        .map(|p| p.display().to_string())
                        .unwrap_or_default(),
                    instance_id: "preflight-check".into(),
                    mode: parsed,
                    requested_backend: GraphicsBackend::Auto,
                    vcpus: 2,
                    ram_mb: ram_mb_per_vm.clamp(1024, 16384),
                    quickboot_enabled: false,
                    encrypt_userdata: false,
                    uses_snapshots,
                    extra_features: vec![],
                    runtime_root,
                    executable_override: None,
                    daemon_exe,
                    owner_pid_override: None,
                    owner_identity_override: None,
                    hw_reservation_token,
                },
                max_vms.max(1),
            )?;
            let plan = guard.graphics_plan.clone();
            guard.release()?;
            let payload = serde_json::json!({
                "allowed": true,
                "mode": parsed.as_str(),
                "max_vms_validated": max_vms.max(1),
                "graphics_plan": plan,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Preflight QA passed for mode={} max_vms={} (-gpu {})",
                    parsed.as_str(),
                    max_vms.max(1),
                    plan.gpu_arg
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AttachVmPid {
            lease_id,
            owner_token,
            pid,
            hw_reservation_token,
            resume,
            verify_software_dlls,
            allow_uninitialized,
        } => {
            if !resume {
                return Err(aetherdroid_lab::LabError::SafetyBlocked(
                    "attach-vm-pid requires --resume=true for coordinator-controlled suspended VM admission; use daemon /api/v1/lab/instances/{id}/adopt for existing live VMs (P1-6)"
                        .into(),
                ));
            }
            if allow_uninitialized {
                return Err(aetherdroid_lab::LabError::SafetyBlocked(
                    "detached CLI attach-vm-pid refuses --allow-uninitialized without a persistent deadline-enforced supervisor; omit --allow-uninitialized so the CLI enforces the bounded 45s positive SW ICD deadline directly (R4-P1-04)"
                        .into(),
                ));
            }
            let committed = match coord.commit_attach_and_resume_vm_pid(
                lease_id,
                owner_token,
                pid,
                hw_reservation_token,
                true,
            ) {
                Ok(c) => c,
                Err(e) => {
                    // P1-6: ONLY clean up if THIS call transitioned the lease to CleanupRequired
                    // (e.g. ResumeThread failure). NEVER terminate an already-Committed healthy VM
                    // on a duplicate attach-vm-pid invocation!
                    if matches!(
                        coord.lease_phase(lease_id),
                        Ok(Some(aetherdroid_lab::VmLeasePhase::CleanupRequired))
                    ) {
                        if let Err(clean_err) = coord.cleanup_owned_lease(lease_id, owner_token) {
                            eprintln!(
                                "ERROR: failed cleaning up CleanupRequired lease {lease_id}: {clean_err}"
                            );
                        }
                    }
                    return Err(e);
                }
            };
            // Mandatory bounded-deadline process-tree SW DLL audit with independent pure-timer
            // deadline supervisor + fail-closed EMERGENCY_STOP confirmation BEFORE cleanup (R4-P1-04 / P1-5).
            let must_audit_sw =
                verify_software_dlls || committed.mode == GraphicsPolicyMode::SafeSoftwareQa;
            if must_audit_sw && committed.mode == GraphicsPolicyMode::SafeSoftwareQa {
                let vm_ft = committed.vm_creation_filetime.unwrap_or(0);
                let verified_ok = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let verified_bg = std::sync::Arc::clone(&verified_ok);
                let coord_bg = coord.clone();

                let arm_estop_then_cleanup =
                    move |c: &LabCoordinator,
                          reason: &str,
                          actor: &str|
                          -> std::result::Result<(), String> {
                        // P1-5: Confirm EMERGENCY_STOP activation BEFORE removing/mutating the lease.
                        // Never silently discard emergency-stop errors and delete the lease unprotected!
                        let mut armed = match c.trigger_emergency_stop_if_committed_lease(
                            lease_id, pid, vm_ft, reason, actor,
                        ) {
                            Ok(Some(_)) => true,
                            Ok(None) => return Ok(()), // Lease already exited/released; no action needed.
                            Err(e1) => {
                                eprintln!(
                                "WARN: conditional emergency-stop failed ({e1}); retrying direct fail-closed EMERGENCY_STOP"
                            );
                                false
                            }
                        };
                        if !armed {
                            match c.trigger_emergency_stop(reason, actor) {
                                Ok(_) => armed = true,
                                Err(e2) => {
                                    // Last-resort direct sentinel file creation before refusing lease cleanup
                                    let sentinel = c.root_dir().join("EMERGENCY_STOP");
                                    if std::fs::write(&sentinel, format!("{actor}: {reason}\n"))
                                        .is_ok()
                                    {
                                        armed = true;
                                    } else {
                                        return Err(format!(
                                        "CRITICAL: failed to confirm EMERGENCY_STOP ({e2}); refusing to delete lease {lease_id}"
                                    ));
                                    }
                                }
                            }
                        }
                        if armed {
                            c.cleanup_owned_lease(lease_id, owner_token).map_err(|ce| {
                                format!("cleanup_owned_lease failed after EMERGENCY_STOP: {ce}")
                            })?;
                        }
                        Ok(())
                    };

                // Independent hard-deadline thread that fires even if synchronous Toolhelp32/manifest I/O stalls (P1-5).
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(45));
                    if !verified_bg.load(std::sync::atomic::Ordering::Acquire) {
                        let msg = format!(
                            "CLI SW audit hard 45s timer expired without positive SW ICD confirmation for PID {pid}"
                        );
                        if let Err(err) =
                            arm_estop_then_cleanup(&coord_bg, &msg, "aether-lab-cli-deadline")
                        {
                            eprintln!("ERROR: {err}");
                        }
                        eprintln!("ERROR: {msg}");
                        std::process::exit(92);
                    }
                });

                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
                let fail_and_cleanup = |reason: &str| {
                    if let Err(err) =
                        arm_estop_then_cleanup(&coord, reason, "aether-lab-cli-attach")
                    {
                        eprintln!("ERROR: {err}");
                    }
                };
                loop {
                    let manifest = match coord.load_manifest() {
                        Ok(m) => m,
                        Err(e) => {
                            let msg = format!("CLI SW audit manifest failure for PID {pid}: {e}");
                            fail_and_cleanup(&msg);
                            return Err(aetherdroid_lab::LabError::SafetyBlocked(msg));
                        }
                    };
                    let audit = verify_process_tree_no_hw_vulkan(
                        pid,
                        &manifest.blocked_hw_vulkan_dlls_in_software_mode,
                        true,
                    );
                    if !audit.blocked_hw_vulkan_dlls_loaded.is_empty() {
                        let msg = format!(
                            "CLI SW audit detected blocked HW GPU DLLs in PID {pid}: {:?}",
                            audit.blocked_hw_vulkan_dlls_loaded
                        );
                        fail_and_cleanup(&msg);
                        print_out(cli.json, &audit, &msg);
                        return Ok(ExitCode::from(92));
                    }
                    if std::time::Instant::now() >= deadline {
                        let msg = format!(
                            "CLI SW audit timed out after 45s without positive SW ICD confirmation for PID {pid}"
                        );
                        fail_and_cleanup(&msg);
                        print_out(cli.json, &audit, &msg);
                        return Ok(ExitCode::from(92));
                    }
                    if audit.passed {
                        verified_ok.store(true, std::sync::atomic::Ordering::Release);
                        print_out(
                            cli.json,
                            &audit,
                            &format!(
                                "Committed PID {pid} to {lease_id} | SW DLL tree audit passed=true"
                            ),
                        );
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(400));
                }
            } else {
                print_out(
                    cli.json,
                    &committed,
                    &format!("Committed PID {pid} to lease {lease_id}"),
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ReleaseVm {
            lease_id,
            owner_token,
        } => {
            let removed = coord.release_vm_lease(lease_id, owner_token)?;
            let payload = serde_json::json!({ "lease_id": lease_id, "released": removed });
            print_out(
                cli.json,
                &payload,
                &format!("Release lease {lease_id}: removed={removed}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::VerifyNoHwVulkan {
            pid,
            allow_uninitialized,
        } => {
            let manifest = coord.load_manifest()?;
            let audit = verify_process_tree_no_hw_vulkan(
                pid,
                &manifest.blocked_hw_vulkan_dlls_in_software_mode,
                !allow_uninitialized,
            );
            print_out(
                cli.json,
                &audit,
                &format!(
                    "PID {pid} tree={:?} modules={} sw={:?} blocked_hw={:?} errors={:?} passed={}",
                    audit.inspected_pids,
                    audit.total_modules_inspected,
                    audit.software_vulkan_dlls_loaded,
                    audit.blocked_hw_vulkan_dlls_loaded,
                    audit.errors,
                    audit.passed
                ),
            );
            if audit.passed {
                Ok(ExitCode::SUCCESS)
            } else {
                Ok(ExitCode::from(92))
            }
        }
        Cmd::PreflightSnapshot {
            agent,
            instance,
            mode,
            qemu_img,
            quickboot,
            owning_vm_lease_id,
            owning_vm_owner_token,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let guard = coord.acquire_snapshot_lease(&SnapshotPreflightRequest {
                agent_id: agent,
                instance_id: instance,
                policy_mode: parsed,
                operation: "cli_preflight".into(),
                qemu_img_path: qemu_img,
                is_quickboot_save: quickboot,
                owning_vm_lease_id,
                owning_vm_owner_token,
            })?;
            guard.release()?;
            let payload = serde_json::json!({ "allowed": true });
            print_out(cli.json, &payload, "Snapshot preflight allowed");
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ReserveHw {
            resource,
            agent,
            reason,
            ttl_mins,
            owner_pid,
        } => {
            let self_pid = std::process::id();
            let resolved_owner_pid = match owner_pid {
                Some(p) => p,
                None => aetherdroid_lab::query_process_parent_pid(self_pid)?,
            };
            let verified_owner =
                aetherdroid_lab::verify_direct_parent_process(resolved_owner_pid, self_pid)?;
            let (res, token) = coord.reserve_hardware_with_identity(
                &resource,
                &agent,
                &reason,
                ttl_mins,
                Some(verified_owner),
            )?;
            let payload = serde_json::json!({
                "reservation": res,
                "reservation_token": token,
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Reserved {} for {} until {} (token={token})",
                    res.resource, res.agent_id, res.expires_utc
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::VerifyHwReservation {
            resource,
            token,
            mode,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            coord.verify_hardware_reservation_and_hw_ready(&resource, token, parsed)?;
            let payload = serde_json::json!({
                "resource": resource,
                "verified": true,
                "mode": parsed.as_str(),
            });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "Hardware reservation `{resource}` verified ready for {}",
                    parsed.as_str()
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ReleaseHw { resource, token } => {
            let ok = coord.release_hardware(&resource, token)?;
            let payload = serde_json::json!({ "resource": resource, "released": ok });
            print_out(cli.json, &payload, &format!("Released {resource}: {ok}"));
            Ok(ExitCode::SUCCESS)
        }
        Cmd::CleanupOwned {
            lease_id,
            owner_token,
        } => {
            let killed = coord.cleanup_owned_lease(lease_id, owner_token)?;
            let payload = serde_json::json!({ "lease_id": lease_id, "terminated": killed });
            print_out(
                cli.json,
                &payload,
                &format!("Cleanup owned lease {lease_id}: terminated={killed}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ResolveDeadLease {
            lease_id,
            by,
            reason,
        } => {
            let resolved = coord.resolve_dead_cleanup_required_lease(lease_id, &by, &reason)?;
            let payload = serde_json::json!({ "lease_id": lease_id, "resolved": resolved });
            print_out(
                cli.json,
                &payload,
                &format!("Resolve dead CleanupRequired lease {lease_id}: resolved={resolved}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::EmergencyStop { reason, by } => {
            let st = coord.trigger_emergency_stop(&reason, &by)?;
            print_out(
                cli.json,
                &st,
                &format!("EMERGENCY_STOP ARMED by {by}: {reason}"),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::ClearEmergencyStop { by } => {
            let rem = coord.clear_emergency_stop(&by)?;
            let payload = serde_json::json!({ "cleared_by": by, "remaining_sentinels": rem });
            print_out(
                cli.json,
                &payload,
                &format!(
                    "EMERGENCY_STOP cleared by {by} (remaining sentinels: {})",
                    rem.len()
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::GrantHwWindow {
            mode,
            max_vms,
            ttl_mins,
            approved_by,
            reason,
            allow_snapshots,
        } => {
            let parsed = GraphicsPolicyMode::parse_str(&mode)?;
            let win = coord.grant_hw_approval_window(
                parsed,
                max_vms,
                ttl_mins,
                &approved_by,
                &reason,
                allow_snapshots,
            )?;
            print_out(
                cli.json,
                &win,
                &format!(
                    "Granted HW window mode={} max_vms={} snapshots={} until {}",
                    win.mode.as_str(),
                    win.max_vms,
                    win.allow_snapshots,
                    win.expires_utc
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::RevokeHwWindow => {
            coord.revoke_hw_approval_window()?;
            let payload = serde_json::json!({ "revoked": true });
            print_out(cli.json, &payload, "Hardware approval window revoked");
            Ok(ExitCode::SUCCESS)
        }
        Cmd::AckDriverHold { by, ttl_hours } => {
            let hold = coord.acknowledge_driver_hold(&by, ttl_hours)?;
            print_out(
                cli.json,
                &hold,
                &format!(
                    "Driver health hold acknowledged by {by} until {:?}",
                    hold.acknowledged_until_utc
                ),
            );
            Ok(ExitCode::SUCCESS)
        }
        Cmd::SyncManifest { source } => {
            let dest = coord.sync_manifest_from(&source)?;
            let payload = serde_json::json!({ "synced_to": dest });
            print_out(
                cli.json,
                &payload,
                &format!("Manifest synced to {}", dest.display()),
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}
