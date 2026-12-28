//! Machine-wide **Aether Lab Coordinator** and centralized **Runtime Graphics Compatibility Policy**.
//!
//! Designed to protect the shared physical workstation across multiple Git worktrees,
//! background daemons, desktop GUI sessions, and parallel QA agents (Agents 1–4):
//! - OS-level exclusive cross-process locking (`LockFileEx` on Windows) over a single
//!   machine-wide directory (`%LOCALAPPDATA%\aetherdroid\lab-coordinator`).
//! - Runtime build/revision and full 64-char SHA-256 checksum validation against a pinned
//!   manifest plus quarantined stale-binary denylist.
//! - Centralized `GraphicsPolicyMode` (`SafeSoftwareQa`, `SingleInstanceHardwareTest`,
//!   `ApprovedMultiInstanceHardwareTest`, `NormalConsumerGaming`) with verified `-gpu` options,
//!   verified `-feature` flags (`-GuestAngle`), `VK_LOADER_LAYERS_DISABLE=~implicit~` loader
//!   version verification, explicit software Vulkan ICD pinning (`lvp_icd.json` / `vk_swiftshader_icd.json`),
//!   and post-spawn Win32 loaded-module verification (`verify_process_no_hw_vulkan`).
//! - Active user gaming detection, Windows Event Log GPU/freeze health scanning, CPU/RAM budgets,
//!   named shared hardware reservations, PID+start-time-verified owned-process cleanup,
//!   persistent JSONL session history, and instant machine-wide `EMERGENCY_STOP`.

pub mod coordinator;
pub mod graphics_policy;
pub mod manifest;
pub mod win_probe;

pub use coordinator::{
    CoordinatorState, CoordinatorStatusReport, DriverHealthHold, EmergencyStopState,
    HardwareReservation, HwApprovalWindow, LabCoordinator, SnapshotPreflightRequest, VmLease,
    VmLeaseGuard, VmLeaseRequest,
};
pub use graphics_policy::{
    resolve_graphics_launch_plan, validate_feature_tokens, GraphicsLaunchPlan, GraphicsPolicyMode,
    GraphicsPolicyRequest,
};
pub use manifest::{
    default_embedded_manifest, scan_workspaces_for_binaries, sha256_file_hex,
    verify_binary_not_quarantined, verify_runtime_directory, ApprovedFileEntry, BinaryAuditRecord,
    BinaryClassification, RuntimeManifest, RuntimeVerificationReport,
};
pub use win_probe::{
    detect_active_gaming_processes, detect_running_emulator_vms, list_process_loaded_modules,
    parse_version_tuple, query_host_vulkan_loader_version, scan_recent_driver_events,
    verify_process_no_hw_vulkan, DriverEventRecord, ObservedProcess, ProcessDllAudit,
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
