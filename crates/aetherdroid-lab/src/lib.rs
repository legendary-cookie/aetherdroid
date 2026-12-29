//! Machine-wide **Aether Lab Coordinator** and centralized **Runtime Graphics Compatibility Policy**.
//!
//! Enforces a single machine-wide safety boundary (`C:\ProgramData\aetherdroid\lab-coordinator`)
//! across all workspaces, Git worktrees, daemons, desktop GUI launches, and QA agents (Agents 1–4):
//! - Exclusive cross-process OS locking (`LockFileEx` on Windows; fail-closed on unsupported OSes).
//! - Two-phase `Pending -> Committed` VM lease admission with final pre-resume revalidation.
//! - Authenticated, immutable VM process attachment with exact Win32 64-bit `FILETIME` creation
//!   timestamps, canonical image paths, and same-handle verified process termination.
//! - Immutable manifest integrity floor + runtime SHA-256 verification + quarantined stale binary denylist.
//! - Symmetric multi-mode GPU exclusion matrix + persistent snapshot operation leases.
//! - Freshness-enforced Windows Event Log driver/freeze holds & incident-bound acknowledgements.
//! - Centralized `GraphicsPolicyMode` with reserved policy features, Vulkan loader verification,
//!   software ICD pinning, and fail-closed Win32 Toolhelp32 process-tree DLL auditing.

pub mod coordinator;
pub mod graphics_policy;
pub mod manifest;
pub mod win_probe;

pub use coordinator::{
    detect_gpu_device_loss_signature, AdoptedVmIdentity, BackendRuntimeKind, CoordinatorState,
    CoordinatorStatusReport, DriverHealthHold, EmergencyStopState, HardwareReservation,
    HwApprovalWindow, LabCoordinator, SnapshotLeaseGuard, SnapshotOperationLease,
    SnapshotPreflightRequest, VmLease, VmLeaseGuard, VmLeasePhase, VmLeaseRequest,
    WhpxExecutionGuard, AUTHORITATIVE_DRIVER_SCAN_HOURS, DEFAULT_GPU_LIFECYCLE_COOLDOWN_MS,
    PRIMARY_GPU_RESOURCE,
};
pub use graphics_policy::{
    resolve_graphics_launch_plan, validate_extra_feature_tokens, validate_feature_tokens,
    GraphicsLaunchPlan, GraphicsPolicyMode, GraphicsPolicyRequest,
};
pub use manifest::{
    default_embedded_manifest, load_manifest_with_floor, scan_workspaces_for_binaries,
    sha256_bytes_hex, sha256_file_hex, verify_binary_not_quarantined, verify_qemu_img_binary,
    verify_runtime_directory, ApprovedFileEntry, BinaryAuditRecord, BinaryClassification,
    RuntimeManifest, RuntimeVerificationReport,
};
pub use win_probe::{
    detect_active_gaming_processes, detect_running_emulator_vms,
    detect_running_emulator_vms_strict, is_approved_vm_executable_name,
    list_process_loaded_modules, list_process_tree_pids, parse_version_tuple,
    query_exact_process_identity, query_host_vulkan_loader_version, query_listening_pid_for_port,
    query_process_liveness, query_process_parent_pid, query_vulkan_loader_version,
    resolve_windows_local_app_data_dir, resolve_windows_program_data_dir, resume_suspended_process,
    scan_recent_driver_events, terminate_verified_process_handle,
    try_detect_active_gaming_processes, verify_direct_parent_process,
    verify_process_tree_no_hw_vulkan, DriverEventRecord, ObservedProcess, ProcessDllAudit,
    ProcessLiveness, WinProcessIdentity,
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum LabError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("coordinator lock failed (fail-closed): {0}")]
    LockFailed(String),
    #[error("EMERGENCY_STOP active (fail-closed): {0}")]
    EmergencyStop(String),
    #[error("safety gate rejected operation (fail-closed): {0}")]
    SafetyBlocked(String),
    #[error("runtime binary verification failed (fail-closed): {0}")]
    BinaryVerification(String),
    #[error("graphics policy rejected configuration (fail-closed): {0}")]
    GraphicsPolicy(String),
    #[error("resource reservation conflict: {0}")]
    ReservationConflict(String),
    #[error("invalid state or input: {0}")]
    InvalidState(String),
}

pub type Result<T> = std::result::Result<T, LabError>;
