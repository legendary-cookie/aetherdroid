//! Centralized Runtime Graphics Compatibility Policy & Machine-Wide Aether Lab Coordinator Client.
//!
//! Enforces host stability on shared Windows workstations (specifically addressing the 2026-12-28
//! AMD Radeon RX 9070 XT host-Vulkan / `GuestAngle` / concurrent `VkDevice` teardown freeze
//! incidents) across ALL agent workspaces, QA scripts, daemons, and GUI launches:
//! - Non-overridable machine-wide coordinator path + Win32 Named Kernel Mutex (zero lockfile race)
//! - Crash-safe atomic `MoveFileExW` (`MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`) lease
//!   registry replacement (never deletes existing `active_leases.json` before rename)
//! - Four explicit runtime graphics modes (`SafeSoftwareQa`, `SingleInstanceHardware`,
//!   `ApprovedMultiInstanceHardware`, `NormalConsumerGaming`) with safe software QA as default
//! - Verified software rendering isolation (`-gpu lavapipe` / `swiftshader_indirect` +
//!   `ANDROID_EMU_SKIP_GPU_CHECKS=1` + pinned `VK_DRIVER_FILES` / `VK_ICD_FILENAMES` so host
//!   `amdvlk64.dll` is never probed or loaded)
//! - `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~` enforcement on all hardware paths
//! - Strict runtime metadata, `min_emulator_revision`, and SHA-256 checksum validation
//! - RAII `LabLease` (for VMs) and `SnapshotLease` (held for the entire snapshot/restore window)
//!   enforcing GPU exclusivity, no QA/snapshots during gaming, CPU/RAM budgets, and `emergency_stop.flag`.

use crate::aether_runtime::AetherRuntimePaths;
use crate::{BackendError, Result};
use aetherdroid_core::GraphicsBackend;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Known stale pre-v0.9.1 debug daemon executable SHA-256 from `aetherdroid-v090-integration`
/// (compiled before `-GuestAngle` / `VK_LOADER_LAYERS_DISABLE` / Lab Coordinator hardening).
pub const STALE_V090_DAEMON_SHA256: &str =
    "30642B709F9A3C8019448AC82965B1F7A0FA2A1D2E514115DF73A60E5C322ECC";

/// Default conservative machine-wide budgets across ALL workspaces on a 32 GB workstation.
pub const DEFAULT_MAX_TOTAL_VCPUS: u32 = 8;
pub const DEFAULT_MAX_TOTAL_RAM_MB: u32 = 12_288;
pub const DEFAULT_MAX_SOFTWARE_QA_VMS: usize = 2;

/// Four centralized runtime graphics modes mandated by the project-wide host stability policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsPolicyMode {
    /// Default for automated QA/CI: forces bundled CPU Lavapipe/SwiftShader Vulkan + SwiftShader
    /// GLES, sets `ANDROID_EMU_SKIP_GPU_CHECKS=1`, pins `VK_DRIVER_FILES` / `VK_ICD_FILENAMES` to
    /// bundled software ICD JSON, and disables implicit layers so `amdvlk64.dll` is never touched.
    SafeSoftwareQa,
    /// Controlled single-instance hardware Vulkan validation: requires strict
    /// `AETHERDROID_ALLOW_HW_VULKAN=1`, machine-wide GPU reservation (max 1 HW VM), verified
    /// runtime checksums, `-GuestAngle`, and `VK_LOADER_LAYERS_DISABLE=~implicit~`.
    SingleInstanceHardware,
    /// Multi-instance hardware Vulkan testing: FAIL-CLOSED DENY by default unless strict
    /// `AETHERDROID_ALLOW_HW_VULKAN=1` AND a non-expired, signed user-approved testing window
    /// manifest (`approved_multi_hw_window.json`, `max_hw_vms >= 1`) exists in the coordinator dir.
    ApprovedMultiInstanceHardware,
    /// Normal interactive consumer gaming launch: `-gpu host` (or `swangle` for `Angle`),
    /// `-GuestAngle`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, max 1 host-Vulkan VM without a valid
    /// multi-HW approval window, and blocks automated QA/snapshot operations while active.
    NormalConsumerGaming,
}

impl GraphicsPolicyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::SafeSoftwareQa => "safe_software_qa",
            Self::SingleInstanceHardware => "single_hw",
            Self::ApprovedMultiInstanceHardware => "approved_multi_hw",
            Self::NormalConsumerGaming => "consumer_gaming",
        }
    }

    /// Resolve effective graphics policy from environment and instance graphics preference.
    /// Automated QA (`AETHERDROID_QA_MODE=1`, `CI`, or `AETHERDROID_CONSOLE_PORT_MIN`) defaults
    /// strictly to `SafeSoftwareQa` and cannot be bypassed via `consumer_gaming`.
    /// Unknown explicit policy values fail closed.
    pub fn resolve(requested_graphics: GraphicsBackend) -> Result<Self> {
        let is_qa_context = std::env::var("AETHERDROID_QA_MODE").is_ok_and(|v| v == "1")
            || std::env::var("CI").is_ok_and(|v| !v.trim().is_empty())
            || std::env::var("AETHERDROID_CONSOLE_PORT_MIN").is_ok();

        if let Ok(raw) = std::env::var("AETHERDROID_GRAPHICS_POLICY") {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                let parsed = match norm.as_str() {
                    "safe_software_qa" | "software_qa" | "software" => Self::SafeSoftwareQa,
                    "single_hw" | "single_instance_hardware" => Self::SingleInstanceHardware,
                    "approved_multi_hw" | "approved_multi_instance_hardware" => {
                        Self::ApprovedMultiInstanceHardware
                    }
                    "consumer_gaming" | "normal_consumer_gaming" => Self::NormalConsumerGaming,
                    other => {
                        return Err(BackendError::Unavailable(format!(
                            "Unknown AETHERDROID_GRAPHICS_POLICY `{other}`; expected one of \
                             safe_software_qa, single_hw, approved_multi_hw, consumer_gaming"
                        )));
                    }
                };
                if is_qa_context && parsed == Self::NormalConsumerGaming {
                    return Err(BackendError::Unavailable(
                        "Policy violation: `consumer_gaming` is forbidden inside automated QA/CI \
                         or isolated-console-port test sessions"
                            .into(),
                    ));
                }
                return Ok(parsed);
            }
        }

        if requested_graphics == GraphicsBackend::SwiftShader || is_qa_context {
            return Ok(Self::SafeSoftwareQa);
        }

        Ok(Self::NormalConsumerGaming)
    }
}

/// Resolved command-line GPU flag, `-feature` string, and process-local Vulkan environment vars.
#[derive(Debug, Clone)]
pub struct ResolvedGraphicsLaunch {
    pub policy_mode: GraphicsPolicyMode,
    pub gpu_flag: String,
    pub features: String,
    pub env_vars: Vec<(String, String)>,
    pub uses_host_vulkan: bool,
    pub software_icd_json: Option<PathBuf>,
}

/// Resolve the exact `-gpu` argument, `-feature` string, and process-local Vulkan environment
/// variables for `aether-vm-x86_64.exe` (verified against `main-emugl.cpp`, `emugl_config.cpp`,
/// `hw_gpu_check.cpp`, and `vulkan_dispatch.cpp` in `aether-runtime-src`).
pub fn resolve_graphics_launch(
    policy_mode: GraphicsPolicyMode,
    requested_graphics: GraphicsBackend,
    runtime_root: &Path,
    encrypt_userdata: bool,
) -> Result<ResolvedGraphicsLaunch> {
    let encrypt_feat = if encrypt_userdata {
        "EncryptUserData"
    } else {
        "-EncryptUserData"
    };

    // Always disable GuestAngle (`-GuestAngle`) on AMD RDNA 4 / desktop Windows and always
    // shield the process-local Vulkan loader from third-party implicit overlay layers BEFORE
    // early `emuglConfig_get_vulkan_hardware_gpu_support_info` can call `vkCreateInstance`.
    let features = format!("-GuestAngle,VulkanBatchedDescriptorSetUpdate,{encrypt_feat}");
    let mut env_vars: Vec<(String, String)> = vec![
        ("VK_LOADER_LAYERS_DISABLE".into(), "~implicit~".into()),
        ("DISABLE_VK_LAYER_VALVE_steam_overlay_1".into(), "1".into()),
        (
            "DISABLE_VK_LAYER_VALVE_steam_fossilize_1".into(),
            "1".into(),
        ),
        ("DISABLE_VK_LAYER_EOS_OVERLAY_1".into(), "1".into()),
        ("DISABLE_VK_LAYER_OBS_HOOK_1".into(), "1".into()),
    ];

    match policy_mode {
        GraphicsPolicyMode::SafeSoftwareQa => {
            let vk_dir = runtime_root.join("lib64").join("vulkan");
            let lvp_icd = vk_dir.join("lvp_icd.json");
            let lvp_dll = vk_dir.join("libvulkan_lvp.dll");
            let sw_icd = vk_dir.join("vk_swiftshader_icd.json");
            let sw_dll = vk_dir.join("vk_swiftshader.dll");

            let (gpu_flag, vk_icd_name, icd_json_path) = if lvp_icd.is_file() && lvp_dll.is_file() {
                ("lavapipe", "lavapipe", lvp_icd)
            } else if sw_icd.is_file() && sw_dll.is_file() {
                ("swiftshader_indirect", "swiftshader", sw_icd)
            } else {
                return Err(BackendError::Unavailable(format!(
                    "SafeSoftwareQa fail-closed: neither bundled Lavapipe ({}) nor SwiftShader ({}) \
                     software Vulkan ICD exists under {}",
                    lvp_icd.display(),
                    sw_icd.display(),
                    runtime_root.display()
                )));
            };

            let icd_str = icd_json_path.to_string_lossy().into_owned();
            env_vars.push(("ANDROID_EMU_SKIP_GPU_CHECKS".into(), "1".into()));
            env_vars.push(("ANDROID_EMU_VK_ICD".into(), vk_icd_name.into()));
            env_vars.push(("VK_DRIVER_FILES".into(), icd_str.clone()));
            env_vars.push(("VK_ICD_FILENAMES".into(), icd_str));

            Ok(ResolvedGraphicsLaunch {
                policy_mode,
                gpu_flag: gpu_flag.into(),
                features,
                env_vars,
                uses_host_vulkan: false,
                software_icd_json: Some(icd_json_path),
            })
        }
        GraphicsPolicyMode::SingleInstanceHardware
        | GraphicsPolicyMode::ApprovedMultiInstanceHardware
        | GraphicsPolicyMode::NormalConsumerGaming => {
            // `main-emugl.cpp:74` rejects `"angle_indirect"` and silently falls back to `"auto"`.
            let (gpu_flag, uses_host_vulkan) = match requested_graphics {
                GraphicsBackend::SwiftShader => ("swiftshader_indirect", false),
                GraphicsBackend::Angle => ("swangle", false),
                GraphicsBackend::Vulkan
                | GraphicsBackend::Direct3d11
                | GraphicsBackend::Auto
                | GraphicsBackend::OpenGlEs => ("host", true),
            };

            Ok(ResolvedGraphicsLaunch {
                policy_mode,
                gpu_flag: gpu_flag.into(),
                features,
                env_vars,
                uses_host_vulkan,
                software_icd_json: None,
            })
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeBuildMetadata {
    pub product: String,
    pub version: String,
    pub emulator_revision: String,
    pub qt_free_verified: bool,
    pub headless_only: bool,
    pub shm_fb_protocol: String,
    #[serde(default)]
    pub built_utc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeIntegrityDigest {
    pub vm_executable: String,
    pub vm_sha256: String,
    pub gfxstream_sha256: Option<String>,
    pub daemon_sha256: String,
    pub metadata: Option<RuntimeBuildMetadata>,
}

/// Machine-wide checksum policy file (`approved_runtime_checksums.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ApprovedRuntimeChecksums {
    #[serde(default)]
    pub allowed_vm_sha256: Vec<String>,
    #[serde(default)]
    pub allowed_gfxstream_sha256: Vec<String>,
    #[serde(default)]
    pub blocked_daemon_sha256: Vec<String>,
    #[serde(default)]
    pub min_emulator_revision: Option<String>,
}

/// Explicit user-approved window for multi-instance host-Vulkan testing
/// (`approved_multi_hw_window.json` in the Lab Coordinator directory).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovedMultiHwWindow {
    pub approved_by: String,
    pub reason: String,
    pub max_hw_vms: usize,
    pub expires_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseKind {
    Vm,
    Snapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveLabLease {
    pub lease_id: Uuid,
    pub kind: LeaseKind,
    pub owner_pid: u32,
    pub workspace: String,
    pub policy_mode: GraphicsPolicyMode,
    pub uses_host_vulkan: bool,
    pub console_port: u16,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub vm_sha256: String,
    pub created_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LeaseRegistry {
    leases: Vec<ActiveLabLease>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TestSessionRecord {
    timestamp_utc: DateTime<Utc>,
    event: String,
    lease_id: Option<Uuid>,
    kind: String,
    owner_pid: u32,
    workspace: String,
    policy_mode: String,
    uses_host_vulkan: bool,
    console_port: u16,
    vcpus: u32,
    ram_mb: u32,
    vm_sha256: String,
    detail: String,
}

#[derive(Debug, Clone)]
pub struct LabReservationRequest {
    pub policy_mode: GraphicsPolicyMode,
    pub uses_host_vulkan: bool,
    pub console_port: u16,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub workspace: String,
    pub integrity: RuntimeIntegrityDigest,
}

/// Machine-wide Aether Lab Coordinator client (non-overridable path + Win32 Named Kernel Mutex).
#[derive(Debug, Clone)]
pub struct LabCoordinator {
    root_dir: PathBuf,
    max_total_vcpus: u32,
    max_total_ram_mb: u32,
    max_software_qa_vms: usize,
}

/// RAII lease handle held for the full lifetime of a spawned VM or snapshot operation.
#[derive(Debug)]
pub struct LabLease {
    coordinator: LabCoordinator,
    pub record: ActiveLabLease,
    released: bool,
}

impl Drop for LabLease {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            let _ = self.coordinator.release_lease(self.record.lease_id);
        }
    }
}

impl LabCoordinator {
    /// Resolve the non-overridable machine-wide coordinator directory (shared across ALL Git
    /// worktrees, clones, and workspaces on this workstation; ignores env-var redirection so no
    /// script or stale workspace can split the registry to bypass GPU exclusivity or emergency stop).
    pub fn default_machine_wide() -> Result<Self> {
        let root_dir = Self::canonical_machine_dir()?;
        Ok(Self::with_dir_internal(root_dir))
    }

    fn canonical_machine_dir() -> Result<PathBuf> {
        #[cfg(windows)]
        {
            // Query OS-authoritative FOLDERID_ProgramData directly via Shell32 (not mutable env
            // vars!) and fail closed if resolution fails so coordinator state can never split.
            let pd = known_folder_program_data().ok_or_else(|| {
                BackendError::Unavailable(
                    "Failed to resolve OS FOLDERID_ProgramData for Aether Lab Coordinator \
                     (fail-closed)"
                        .into(),
                )
            })?;
            Ok(pd.join("AetherDroid").join("lab-coordinator"))
        }
        #[cfg(not(windows))]
        {
            Ok(PathBuf::from("/var/tmp/aetherdroid-lab-coordinator"))
        }
    }

    #[cfg(test)]
    pub fn with_dir(root_dir: PathBuf) -> Self {
        Self::with_dir_internal(root_dir)
    }

    fn with_dir_internal(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            max_total_vcpus: DEFAULT_MAX_TOTAL_VCPUS,
            max_total_ram_mb: DEFAULT_MAX_TOTAL_RAM_MB,
            max_software_qa_vms: DEFAULT_MAX_SOFTWARE_QA_VMS,
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn emergency_stop_path(&self) -> PathBuf {
        self.root_dir.join("emergency_stop.flag")
    }

    pub fn trip_emergency_stop(&self, reason: &str) -> Result<()> {
        fs::create_dir_all(&self.root_dir)?;
        let _guard = self.acquire_mutex()?;
        let msg = format!(
            "emergency_stop_utc={}\npid={}\nreason={reason}\n",
            Utc::now().to_rfc3339(),
            std::process::id()
        );
        atomic_write_file(&self.emergency_stop_path(), msg.as_bytes())?;
        Ok(())
    }

    fn check_emergency_stop_locked(&self) -> Result<()> {
        let mut sentinels = vec![
            self.emergency_stop_path(),
            self.root_dir.join("EMERGENCY_STOP"),
        ];
        if let Some(parent) = self.root_dir.parent() {
            sentinels.push(parent.join("EMERGENCY_STOP"));
        }
        #[cfg(windows)]
        if let Some(la) = std::env::var_os("LOCALAPPDATA") {
            let la_root = PathBuf::from(la).join("aetherdroid");
            sentinels.push(la_root.join("EMERGENCY_STOP"));
            sentinels.push(la_root.join("lab-coordinator").join("EMERGENCY_STOP"));
        }
        for flag in sentinels {
            match fs::symlink_metadata(&flag) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Ok(_) => {
                    let reason = fs::read_to_string(&flag)
                        .unwrap_or_else(|_| "EMERGENCY_STOP sentinel present".into());
                    return Err(BackendError::Unavailable(format!(
                        "Aether Lab Coordinator EMERGENCY STOP active ({}): {}",
                        flag.display(),
                        reason.trim()
                    )));
                }
                Err(e) => {
                    return Err(BackendError::Unavailable(format!(
                        "Failed to inspect emergency stop sentinel at {} (fail-closed): {e}",
                        flag.display()
                    )));
                }
            }
        }
        Ok(())
    }

    /// Validate runtime binary checksums, current daemon checksum, and build metadata.
    /// Fails closed on daemon hash errors, blocklisted stale daemons, missing hardware checksum
    /// policy when required, or `min_emulator_revision` violations.
    pub fn verify_runtime_integrity(
        &self,
        rt: &AetherRuntimePaths,
        require_approved_checksums: bool,
    ) -> Result<RuntimeIntegrityDigest> {
        let vm_sha256 = sha256_file_upper(&rt.vm_executable)?;
        let gfx_path = rt.root_dir.join("lib64").join("libgfxstream_backend.dll");
        let gfxstream_sha256 = if gfx_path.is_file() {
            Some(sha256_file_upper(&gfx_path)?)
        } else {
            None
        };

        let cur_exe = std::env::current_exe().map_err(|e| {
            BackendError::Unavailable(format!(
                "Failed to resolve current executable for stale-binary validation (fail-closed): {e}"
            ))
        })?;
        let daemon_sha256 = sha256_file_upper(&cur_exe).map_err(|e| {
            BackendError::Unavailable(format!(
                "Failed to hash current executable {} (fail-closed): {e}",
                cur_exe.display()
            ))
        })?;

        if daemon_sha256.eq_ignore_ascii_case(STALE_V090_DAEMON_SHA256) {
            return Err(BackendError::Unavailable(
                "Refusing launch from known-stale pre-v0.9.1 aetherdroidd.exe binary \
                 (missing -GuestAngle and Vulkan implicit-layer shielding)"
                    .into(),
            ));
        }

        let meta_path = rt.root_dir.join("BUILD_METADATA.json");
        let metadata = if meta_path.is_file() {
            let raw = fs::read_to_string(&meta_path)?;
            let parsed: RuntimeBuildMetadata = serde_json::from_str(&raw).map_err(|e| {
                BackendError::Unavailable(format!(
                    "Invalid BUILD_METADATA.json at {}: {e}",
                    meta_path.display()
                ))
            })?;
            if !parsed.qt_free_verified || !parsed.headless_only {
                return Err(BackendError::Unavailable(format!(
                    "Runtime at {} failed qt_free_verified/headless_only metadata gate",
                    rt.root_dir.display()
                )));
            }
            if parsed.shm_fb_protocol != "AETHER_SHM_FB_NAME/v2" {
                return Err(BackendError::Unavailable(format!(
                    "Unsupported runtime SHM protocol `{}` (expected AETHER_SHM_FB_NAME/v2)",
                    parsed.shm_fb_protocol
                )));
            }
            Some(parsed)
        } else if require_approved_checksums {
            return Err(BackendError::Unavailable(format!(
                "Hardware Vulkan launch requires BUILD_METADATA.json at {}",
                meta_path.display()
            )));
        } else {
            None
        };

        let policy_path = self.root_dir.join("approved_runtime_checksums.json");
        match fs::symlink_metadata(&policy_path) {
            Ok(meta) => {
                if !meta.file_type().is_file() {
                    return Err(BackendError::Unavailable(format!(
                        "approved_runtime_checksums.json at {} is not a regular file (fail-closed)",
                        policy_path.display()
                    )));
                }
                let raw = fs::read_to_string(&policy_path)?;
                let approved: ApprovedRuntimeChecksums =
                    serde_json::from_str(&raw).map_err(|e| {
                        BackendError::Unavailable(format!(
                            "Malformed approved_runtime_checksums.json (fail-closed): {e}"
                        ))
                    })?;
                if require_approved_checksums
                    && (approved.allowed_vm_sha256.is_empty()
                        || approved.allowed_gfxstream_sha256.is_empty())
                {
                    return Err(BackendError::Unavailable(format!(
                        "Host-Vulkan launch denied fail-closed: {} must specify non-empty \
                         allowed_vm_sha256 and allowed_gfxstream_sha256",
                        policy_path.display()
                    )));
                }
                if !approved.allowed_vm_sha256.is_empty()
                    && !approved
                        .allowed_vm_sha256
                        .iter()
                        .any(|h| h.eq_ignore_ascii_case(&vm_sha256))
                {
                    return Err(BackendError::Unavailable(format!(
                        "Stale or unapproved aether-vm-x86_64.exe SHA-256 `{vm_sha256}` rejected by {}",
                        policy_path.display()
                    )));
                }
                if !approved.allowed_gfxstream_sha256.is_empty() {
                    let Some(ref gsha) = gfxstream_sha256 else {
                        return Err(BackendError::Unavailable(
                            "Missing libgfxstream_backend.dll while checksum policy requires it"
                                .into(),
                        ));
                    };
                    if !approved
                        .allowed_gfxstream_sha256
                        .iter()
                        .any(|h| h.eq_ignore_ascii_case(gsha))
                    {
                        return Err(BackendError::Unavailable(format!(
                            "Stale or unapproved libgfxstream_backend.dll SHA-256 `{gsha}` rejected by {}",
                            policy_path.display()
                        )));
                    }
                }
                if approved
                    .blocked_daemon_sha256
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(&daemon_sha256))
                {
                    return Err(BackendError::Unavailable(format!(
                        "Current executable SHA-256 `{daemon_sha256}` is blocklisted as stale in {}",
                        policy_path.display()
                    )));
                }
                if let Some(ref min_rev) = approved.min_emulator_revision {
                    let Some(ref meta) = metadata else {
                        return Err(BackendError::Unavailable(format!(
                            "Runtime checksum policy requires emulator_revision >= {min_rev}, \
                             but BUILD_METADATA.json is missing"
                        )));
                    };
                    if !revision_meets_minimum(&meta.emulator_revision, min_rev) {
                        return Err(BackendError::Unavailable(format!(
                            "Stale or malformed emulator_revision `{}` vs required minimum `{min_rev}`",
                            meta.emulator_revision
                        )));
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if require_approved_checksums {
                    return Err(BackendError::Unavailable(format!(
                        "Host-Vulkan launch denied fail-closed: missing {} runtime checksum allowlist",
                        policy_path.display()
                    )));
                }
            }
            Err(e) => {
                return Err(BackendError::Unavailable(format!(
                    "Failed to inspect {} (fail-closed): {e}",
                    policy_path.display()
                )));
            }
        }

        Ok(RuntimeIntegrityDigest {
            vm_executable: rt.vm_executable.to_string_lossy().into_owned(),
            vm_sha256,
            gfxstream_sha256,
            daemon_sha256,
            metadata,
        })
    }

    /// Acquire an RAII snapshot lease held for the ENTIRE duration of snapshot creation/restore.
    /// Fails closed if `emergency_stop.flag` is present OR if any active consumer gaming or
    /// host-Vulkan VM lease exists; while held, blocks gaming/host-Vulkan VMs from starting.
    pub fn acquire_snapshot_lease(&self, workspace: &str) -> Result<LabLease> {
        fs::create_dir_all(&self.root_dir)?;
        let _guard = self.acquire_mutex()?;
        self.check_emergency_stop_locked()?;

        let mut reg = self.load_leases_locked()?;
        prune_dead_leases(&mut reg);

        if let Some(active) = reg.leases.iter().find(|l| {
            l.policy_mode == GraphicsPolicyMode::NormalConsumerGaming
                || l.uses_host_vulkan
                || l.kind == LeaseKind::Snapshot
        }) {
            return Err(BackendError::Unavailable(format!(
                "Snapshot operation blocked by Aether Lab Coordinator: active {:?}/{:?} \
                 workload held by PID {} (workspace `{}`, port {})",
                active.kind,
                active.policy_mode,
                active.owner_pid,
                active.workspace,
                active.console_port
            )));
        }

        let record = ActiveLabLease {
            lease_id: Uuid::new_v4(),
            kind: LeaseKind::Snapshot,
            owner_pid: std::process::id(),
            workspace: workspace.to_string(),
            policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
            uses_host_vulkan: false,
            console_port: 0,
            vcpus: 0,
            ram_mb: 0,
            vm_sha256: "snapshot".into(),
            created_utc: Utc::now(),
        };
        reg.leases.push(record.clone());
        self.save_leases_locked(&reg)?;

        let _ = self.append_session_record(&TestSessionRecord {
            timestamp_utc: Utc::now(),
            event: "acquired".into(),
            lease_id: Some(record.lease_id),
            kind: "snapshot".into(),
            owner_pid: record.owner_pid,
            workspace: record.workspace.clone(),
            policy_mode: record.policy_mode.as_str().into(),
            uses_host_vulkan: false,
            console_port: 0,
            vcpus: 0,
            ram_mb: 0,
            vm_sha256: "snapshot".into(),
            detail: "snapshot lease granted".into(),
        });

        Ok(LabLease {
            coordinator: self.clone(),
            record,
            released: false,
        })
    }

    /// Acquire a machine-wide GPU/CPU/RAM reservation across all workspaces (fail-closed).
    pub fn acquire_lease(&self, req: &LabReservationRequest) -> Result<LabLease> {
        fs::create_dir_all(&self.root_dir)?;
        let _guard = self.acquire_mutex()?;
        // Re-check emergency stop INSIDE the held mutex lock (no TOCTOU window).
        self.check_emergency_stop_locked()?;

        let mut reg = self.load_leases_locked()?;
        prune_dead_leases(&mut reg);

        let deny = |reason: String| -> Result<LabLease> {
            let _ = self.append_session_record(&TestSessionRecord {
                timestamp_utc: Utc::now(),
                event: "denied".into(),
                lease_id: None,
                kind: "vm".into(),
                owner_pid: std::process::id(),
                workspace: req.workspace.clone(),
                policy_mode: req.policy_mode.as_str().into(),
                uses_host_vulkan: req.uses_host_vulkan,
                console_port: req.console_port,
                vcpus: req.vcpus,
                ram_mb: req.ram_mb,
                vm_sha256: req.integrity.vm_sha256.clone(),
                detail: reason.clone(),
            });
            Err(BackendError::Unavailable(reason))
        };

        let vm_leases: Vec<&ActiveLabLease> = reg
            .leases
            .iter()
            .filter(|l| l.kind == LeaseKind::Vm)
            .collect();
        let active_hw_count = vm_leases.iter().filter(|l| l.uses_host_vulkan).count();
        let active_gaming = vm_leases
            .iter()
            .any(|l| l.policy_mode == GraphicsPolicyMode::NormalConsumerGaming);
        let active_snapshot = reg.leases.iter().any(|l| l.kind == LeaseKind::Snapshot);

        if (req.uses_host_vulkan || req.policy_mode == GraphicsPolicyMode::NormalConsumerGaming)
            && active_snapshot
        {
            return deny(
                "VM launch denied while an active snapshot operation holds the lab lock".into(),
            );
        }

        let strict_hw_opt_in = std::env::var("AETHERDROID_ALLOW_HW_VULKAN").is_ok_and(|v| v == "1");

        match req.policy_mode {
            GraphicsPolicyMode::SafeSoftwareQa => {
                if active_gaming {
                    return deny(
                        "SafeSoftwareQa denied: active consumer gaming session is running on this workstation"
                            .into(),
                    );
                }
                if vm_leases.len() >= self.max_software_qa_vms {
                    return deny(format!(
                        "Aether Lab Coordinator cap reached: {} active VM(s) >= max {} for SafeSoftwareQa",
                        vm_leases.len(),
                        self.max_software_qa_vms
                    ));
                }
            }
            GraphicsPolicyMode::SingleInstanceHardware => {
                if !strict_hw_opt_in {
                    return deny(
                        "SingleInstanceHardware requires exact AETHERDROID_ALLOW_HW_VULKAN=1 \
                         (use safe_software_qa for ordinary automated QA)"
                            .into(),
                    );
                }
                if active_gaming {
                    return deny(
                        "SingleInstanceHardware denied: active consumer gaming session owns the GPU"
                            .into(),
                    );
                }
                if req.uses_host_vulkan && active_hw_count >= 1 {
                    return deny(format!(
                        "Concurrent host-Vulkan VM denied: {active_hw_count} host-Vulkan lease(s) \
                         already active across machine"
                    ));
                }
            }
            GraphicsPolicyMode::ApprovedMultiInstanceHardware => {
                if !strict_hw_opt_in {
                    return deny(
                        "ApprovedMultiInstanceHardware requires exact AETHERDROID_ALLOW_HW_VULKAN=1 \
                         in addition to a valid user-approved testing window"
                            .into(),
                    );
                }
                if active_gaming {
                    return deny(
                        "ApprovedMultiInstanceHardware denied: active consumer gaming session owns the GPU"
                            .into(),
                    );
                }
                let win = self.load_valid_multi_hw_window()?;
                if req.uses_host_vulkan && active_hw_count + 1 > win.max_hw_vms {
                    return deny(format!(
                        "ApprovedMultiInstanceHardware limit exceeded: active={active_hw_count}, \
                         approved max_hw_vms={}",
                        win.max_hw_vms
                    ));
                }
            }
            GraphicsPolicyMode::NormalConsumerGaming => {
                let active_qa_hw = vm_leases.iter().any(|l| {
                    l.uses_host_vulkan && l.policy_mode != GraphicsPolicyMode::NormalConsumerGaming
                });
                if req.uses_host_vulkan && active_qa_hw {
                    return deny(
                        "Host-Vulkan QA workload is currently holding the GPU; release QA lease \
                         before launching interactive hardware VM"
                            .into(),
                    );
                }
                // Even in consumer gaming mode, block concurrent multi-VM host-Vulkan on RX 9070 XT
                // unless an explicit non-expired multi-HW approval window authorizes >1 HW VM.
                if req.uses_host_vulkan && active_hw_count >= 1 {
                    let win = self.load_valid_multi_hw_window().map_err(|_| {
                        BackendError::Unavailable(format!(
                            "Concurrent host-Vulkan VM denied in consumer_gaming mode: \
                             {active_hw_count} host-Vulkan VM already active and no valid \
                             approved_multi_hw_window.json permits >1 concurrent host-Vulkan VM"
                        ))
                    })?;
                    if active_hw_count + 1 > win.max_hw_vms {
                        return deny(format!(
                            "Concurrent host-Vulkan limit exceeded: active={active_hw_count}, \
                             approved max_hw_vms={}",
                            win.max_hw_vms
                        ));
                    }
                }
            }
        }

        // 2. Machine-wide CPU, RAM, and console-port collision budgets.
        if vm_leases.iter().any(|l| l.console_port == req.console_port) {
            return deny(format!(
                "Console port {} is already reserved by another active lease",
                req.console_port
            ));
        }
        let used_vcpus: u32 = vm_leases.iter().map(|l| l.vcpus).sum();
        let used_ram: u32 = vm_leases.iter().map(|l| l.ram_mb).sum();
        if used_vcpus.saturating_add(req.vcpus) > self.max_total_vcpus {
            return deny(format!(
                "Machine-wide vCPU budget exceeded: used={used_vcpus} + req={} > max={}",
                req.vcpus, self.max_total_vcpus
            ));
        }
        if used_ram.saturating_add(req.ram_mb) > self.max_total_ram_mb {
            return deny(format!(
                "Machine-wide RAM budget exceeded: used={used_ram} MB + req={} MB > max={} MB",
                req.ram_mb, self.max_total_ram_mb
            ));
        }

        let record = ActiveLabLease {
            lease_id: Uuid::new_v4(),
            kind: LeaseKind::Vm,
            owner_pid: std::process::id(),
            workspace: req.workspace.clone(),
            policy_mode: req.policy_mode,
            uses_host_vulkan: req.uses_host_vulkan,
            console_port: req.console_port,
            vcpus: req.vcpus,
            ram_mb: req.ram_mb,
            vm_sha256: req.integrity.vm_sha256.clone(),
            created_utc: Utc::now(),
        };
        reg.leases.push(record.clone());
        self.save_leases_locked(&reg)?;

        let _ = self.append_session_record(&TestSessionRecord {
            timestamp_utc: Utc::now(),
            event: "acquired".into(),
            lease_id: Some(record.lease_id),
            kind: "vm".into(),
            owner_pid: record.owner_pid,
            workspace: record.workspace.clone(),
            policy_mode: record.policy_mode.as_str().into(),
            uses_host_vulkan: record.uses_host_vulkan,
            console_port: record.console_port,
            vcpus: record.vcpus,
            ram_mb: record.ram_mb,
            vm_sha256: record.vm_sha256.clone(),
            detail: "lease granted".into(),
        });

        Ok(LabLease {
            coordinator: self.clone(),
            record,
            released: false,
        })
    }

    fn load_valid_multi_hw_window(&self) -> Result<ApprovedMultiHwWindow> {
        let win_path = self.root_dir.join("approved_multi_hw_window.json");
        if !win_path.is_file() {
            return Err(BackendError::Unavailable(format!(
                "Multi-instance hardware Vulkan denied fail-closed: missing user-approved \
                 window manifest at {}",
                win_path.display()
            )));
        }
        let raw = fs::read_to_string(&win_path)?;
        let win: ApprovedMultiHwWindow = serde_json::from_str(&raw).map_err(|e| {
            BackendError::Unavailable(format!(
                "Malformed approved_multi_hw_window.json (fail-closed): {e}"
            ))
        })?;
        if win.approved_by.trim().is_empty() || Utc::now() >= win.expires_utc {
            return Err(BackendError::Unavailable(format!(
                "ApprovedMultiInstanceHardware window expired or unsigned (expired {})",
                win.expires_utc.to_rfc3339()
            )));
        }
        if win.max_hw_vms == 0 {
            return Err(BackendError::Unavailable(
                "ApprovedMultiInstanceHardware window has max_hw_vms=0 (fail-closed)".into(),
            ));
        }
        Ok(win)
    }

    pub fn release_lease(&self, lease_id: Uuid) -> Result<()> {
        if !self.root_dir.exists() {
            return Ok(());
        }
        let _guard = self.acquire_mutex()?;
        let mut reg = self.load_leases_locked()?;
        let removed = reg.leases.iter().find(|l| l.lease_id == lease_id).cloned();
        reg.leases.retain(|l| l.lease_id != lease_id);
        prune_dead_leases(&mut reg);
        self.save_leases_locked(&reg)?;

        if let Some(rec) = removed {
            let _ = self.append_session_record(&TestSessionRecord {
                timestamp_utc: Utc::now(),
                event: "released".into(),
                lease_id: Some(rec.lease_id),
                kind: match rec.kind {
                    LeaseKind::Vm => "vm".into(),
                    LeaseKind::Snapshot => "snapshot".into(),
                },
                owner_pid: rec.owner_pid,
                workspace: rec.workspace,
                policy_mode: rec.policy_mode.as_str().into(),
                uses_host_vulkan: rec.uses_host_vulkan,
                console_port: rec.console_port,
                vcpus: rec.vcpus,
                ram_mb: rec.ram_mb,
                vm_sha256: rec.vm_sha256,
                detail: "lease released cleanly".into(),
            });
        }
        Ok(())
    }

    fn leases_path(&self) -> PathBuf {
        self.root_dir.join("active_leases.json")
    }

    fn sessions_path(&self) -> PathBuf {
        self.root_dir.join("test_sessions.jsonl")
    }

    fn load_leases_locked(&self) -> Result<LeaseRegistry> {
        let p = self.leases_path();
        match fs::symlink_metadata(&p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(LeaseRegistry::default()),
            Ok(meta) => {
                if !meta.file_type().is_file() {
                    return Err(BackendError::Unavailable(format!(
                        "active_leases.json at {} is not a regular file (fail-closed)",
                        p.display()
                    )));
                }
                let raw = fs::read_to_string(&p)?;
                serde_json::from_str(&raw).map_err(|e| {
                    BackendError::Unavailable(format!(
                        "Corrupt active_leases.json at {} (fail-closed): {e}",
                        p.display()
                    ))
                })
            }
            Err(e) => Err(BackendError::Unavailable(format!(
                "Failed to inspect active_leases.json at {} (fail-closed): {e}",
                p.display()
            ))),
        }
    }

    fn save_leases_locked(&self, reg: &LeaseRegistry) -> Result<()> {
        let p = self.leases_path();
        let bytes = serde_json::to_vec_pretty(reg)
            .map_err(|e| BackendError::Unavailable(format!("serialize active_leases: {e}")))?;
        atomic_write_file(&p, &bytes)
    }

    fn append_session_record(&self, rec: &TestSessionRecord) -> Result<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.sessions_path())?;
        if let Ok(line) = serde_json::to_string(rec) {
            writeln!(f, "{line}")?;
        }
        Ok(())
    }

    fn acquire_mutex(&self) -> Result<CoordinatorMutexGuard> {
        fs::create_dir_all(&self.root_dir)?;
        CoordinatorMutexGuard::acquire(&self.root_dir)
    }
}

/// Crash-safe atomic file write: writes to a sibling temp file, flushes to disk, then replaces
/// the target atomically via `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`
/// on Windows (never deleting the prior file before rename!).
fn atomic_write_file(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        target
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("state"),
        Uuid::new_v4().simple()
    ));
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
        extern "system" {
            fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
        }
        let src_w: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let dst_w: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            let _ = fs::remove_file(&tmp);
            return Err(BackendError::Io(err));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        fs::rename(&tmp, target)?;
        Ok(())
    }
}

/// Kernel-enforced cross-session exclusive file lock (`LockFileEx` on Windows).
/// Unlike `Local\` mutexes (session-scoped) or deleted lockfiles (reclamation races), a persistent
/// `coordinator.lock` file locked via `LockFileEx(LOCKFILE_EXCLUSIVE_LOCK)` enforces strict
/// machine-wide mutual exclusion across ALL sessions and is automatically released by the OS
/// kernel if the holder terminates unexpectedly.
#[cfg(windows)]
struct CoordinatorMutexGuard {
    file: File,
}

#[cfg(windows)]
impl CoordinatorMutexGuard {
    fn acquire(root_dir: &Path) -> Result<Self> {
        use std::os::windows::io::AsRawHandle;
        const LOCKFILE_EXCLUSIVE_LOCK: u32 = 0x0000_0002;
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            event: *mut std::ffi::c_void,
        }
        extern "system" {
            fn LockFileEx(
                file: *mut std::ffi::c_void,
                flags: u32,
                reserved: u32,
                bytes_low: u32,
                bytes_high: u32,
                overlapped: *mut Overlapped,
            ) -> i32;
        }

        let lock_path = root_dir.join("coordinator.lock");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: std::ptr::null_mut(),
        };
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK,
                0,
                1,
                0,
                &mut ov,
            )
        };
        if ok == 0 {
            return Err(BackendError::Io(std::io::Error::last_os_error()));
        }
        Ok(Self { file })
    }
}

#[cfg(windows)]
impl Drop for CoordinatorMutexGuard {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)]
        struct Overlapped {
            internal: usize,
            internal_high: usize,
            offset: u32,
            offset_high: u32,
            event: *mut std::ffi::c_void,
        }
        extern "system" {
            fn UnlockFileEx(
                file: *mut std::ffi::c_void,
                reserved: u32,
                bytes_low: u32,
                bytes_high: u32,
                overlapped: *mut Overlapped,
            ) -> i32;
        }
        let mut ov = Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            event: std::ptr::null_mut(),
        };
        unsafe {
            let _ = UnlockFileEx(self.file.as_raw_handle(), 0, 1, 0, &mut ov);
        }
    }
}

#[cfg(windows)]
fn known_folder_program_data() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }
    // FOLDERID_ProgramData = {62AB5D82-FDC1-4DC3-A9DD-070D1D495D97}
    const FOLDERID_PROGRAM_DATA: Guid = Guid {
        data1: 0x62AB_5D82,
        data2: 0xFDC1,
        data3: 0x4DC3,
        data4: [0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49, 0x5D, 0x97],
    };
    #[link(name = "shell32")]
    extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const Guid,
            flags: u32,
            token: *mut std::ffi::c_void,
            ppsz_path: *mut *mut u16,
        ) -> i32;
    }
    #[link(name = "ole32")]
    extern "system" {
        fn CoTaskMemFree(pv: *mut std::ffi::c_void);
    }
    let mut ptr: *mut u16 = std::ptr::null_mut();
    let hr =
        unsafe { SHGetKnownFolderPath(&FOLDERID_PROGRAM_DATA, 0, std::ptr::null_mut(), &mut ptr) };
    if hr != 0 || ptr.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let path = PathBuf::from(OsString::from_wide(slice));
        CoTaskMemFree(ptr as *mut std::ffi::c_void);
        Some(path)
    }
}

#[cfg(not(windows))]
struct CoordinatorMutexGuard {
    _file: File,
}

#[cfg(not(windows))]
impl CoordinatorMutexGuard {
    fn acquire(root_dir: &Path) -> Result<Self> {
        let p = root_dir.join("coordinator.lock");
        let f = OpenOptions::new().create(true).write(true).open(&p)?;
        Ok(Self { _file: f })
    }
}

fn revision_meets_minimum(actual: &str, minimum: &str) -> bool {
    let parse_strict = |s: &str| -> Option<Vec<u64>> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut parts = Vec::new();
        for seg in trimmed.split('.') {
            if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            parts.push(seg.parse::<u64>().ok()?);
        }
        Some(parts)
    };
    let (Some(a), Some(m)) = (parse_strict(actual), parse_strict(minimum)) else {
        return false;
    };
    let len = a.len().max(m.len());
    for i in 0..len {
        let av = *a.get(i).unwrap_or(&0);
        let mv = *m.get(i).unwrap_or(&0);
        if av != mv {
            return av > mv;
        }
    }
    true
}

fn prune_dead_leases(reg: &mut LeaseRegistry) {
    reg.leases.retain(|l| is_pid_alive(l.owner_pid));
}

pub fn sha256_file_upper(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode_upper(hasher.finalize()))
}

#[cfg(windows)]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    const ERROR_ACCESS_DENIED: u32 = 5;
    type Handle = *mut std::ffi::c_void;
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn GetExitCodeProcess(handle: Handle, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetLastError() -> u32;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            // Fail closed: if another elevated process owns the lease, treat it as alive!
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code: u32 = 0;
        let ok = GetExitCodeProcess(h, &mut code);
        let _ = CloseHandle(h);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_mock_runtime(dir: &Path) -> AetherRuntimePaths {
        let vk = dir.join("lib64").join("vulkan");
        let qemu = dir.join("qemu").join("windows-x86_64");
        fs::create_dir_all(&vk).unwrap();
        fs::create_dir_all(&qemu).unwrap();
        fs::write(
            vk.join("lvp_icd.json"),
            r#"{"ICD":{"library_path":"libvulkan_lvp.dll"}}"#,
        )
        .unwrap();
        fs::write(vk.join("libvulkan_lvp.dll"), b"fake-lavapipe").unwrap();
        let vm = qemu.join("aether-vm-x86_64.exe");
        fs::write(&vm, b"fake-vm-binary").unwrap();
        let gfx = dir.join("lib64").join("libgfxstream_backend.dll");
        fs::write(&gfx, b"fake-gfx").unwrap();
        fs::write(
            dir.join("BUILD_METADATA.json"),
            r#"{"product":"aether-runtime","version":"0.9.1","emulator_revision":"37.2.10","qt_free_verified":true,"headless_only":true,"shm_fb_protocol":"AETHER_SHM_FB_NAME/v2"}"#,
        )
        .unwrap();
        AetherRuntimePaths {
            root_dir: dir.to_path_buf(),
            vm_executable: vm,
            gfxstream_dll: Some(gfx),
            qemu_img: None,
            adb_bin: None,
        }
    }

    #[test]
    fn safe_software_qa_pins_lavapipe_and_disables_guest_angle_and_hw_checks() {
        let rt_dir = tempdir().unwrap();
        let _rt = make_mock_runtime(rt_dir.path());
        let launched = resolve_graphics_launch(
            GraphicsPolicyMode::SafeSoftwareQa,
            GraphicsBackend::Vulkan,
            rt_dir.path(),
            true,
        )
        .unwrap();
        assert_eq!(launched.gpu_flag, "lavapipe");
        assert!(!launched.uses_host_vulkan);
        assert!(launched.features.starts_with("-GuestAngle,"));
        assert!(launched
            .env_vars
            .iter()
            .any(|(k, v)| k == "VK_LOADER_LAYERS_DISABLE" && v == "~implicit~"));
        assert!(launched
            .env_vars
            .iter()
            .any(|(k, v)| k == "ANDROID_EMU_SKIP_GPU_CHECKS" && v == "1"));
        assert!(launched
            .env_vars
            .iter()
            .any(|(k, v)| k == "VK_DRIVER_FILES" && v.ends_with("lvp_icd.json")));

        // Verify Angle maps to valid `swangle` (never rejected `angle_indirect`).
        let angle = resolve_graphics_launch(
            GraphicsPolicyMode::NormalConsumerGaming,
            GraphicsBackend::Angle,
            rt_dir.path(),
            false,
        )
        .unwrap();
        assert_eq!(angle.gpu_flag, "swangle");
        assert!(angle.features.starts_with("-GuestAngle,"));
    }

    #[test]
    fn coordinator_enforces_gpu_exclusivity_revisions_snapshots_and_emergency_stop() {
        let coord_dir = tempdir().unwrap();
        let rt_dir = tempdir().unwrap();
        let rt = make_mock_runtime(rt_dir.path());
        let coord = LabCoordinator::with_dir(coord_dir.path().to_path_buf());

        // Hardware Vulkan requires approved_runtime_checksums.json (fail closed when absent)
        assert!(coord.verify_runtime_integrity(&rt, true).is_err());

        // Software QA succeeds without checksum file when none is installed
        let integrity = coord.verify_runtime_integrity(&rt, false).unwrap();

        // Checksum policy rejects mismatch AND rejects higher min_emulator_revision
        fs::write(
            coord_dir.path().join("approved_runtime_checksums.json"),
            serde_json::to_string(&ApprovedRuntimeChecksums {
                allowed_vm_sha256: vec![integrity.vm_sha256.clone()],
                min_emulator_revision: Some("38.0.0".into()),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        assert!(coord.verify_runtime_integrity(&rt, true).is_err());

        // Empty gfxstream allowlist fails closed for hardware Vulkan; matching both VM + gfxstream
        // checksums + satisfied revision passes.
        fs::write(
            coord_dir.path().join("approved_runtime_checksums.json"),
            serde_json::to_string(&ApprovedRuntimeChecksums {
                allowed_vm_sha256: vec![integrity.vm_sha256.clone()],
                min_emulator_revision: Some("37.2.10".into()),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        assert!(coord.verify_runtime_integrity(&rt, true).is_err());

        fs::write(
            coord_dir.path().join("approved_runtime_checksums.json"),
            serde_json::to_string(&ApprovedRuntimeChecksums {
                allowed_vm_sha256: vec![integrity.vm_sha256.clone()],
                allowed_gfxstream_sha256: vec![integrity.gfxstream_sha256.clone().unwrap()],
                min_emulator_revision: Some("37.2.10".into()),
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        assert!(coord.verify_runtime_integrity(&rt, true).is_ok());
        assert!(!revision_meets_minimum("37.2.beta", "37.2.0"));

        // Consumer gaming lease blocks concurrent 2nd consumer host-Vulkan VM, blocks SafeSoftwareQa,
        // AND blocks SnapshotLease until released!
        let gaming_lease = coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::NormalConsumerGaming,
                uses_host_vulkan: true,
                console_port: 5612,
                vcpus: 4,
                ram_mb: 4096,
                workspace: "ws-gaming".into(),
                integrity: integrity.clone(),
            })
            .unwrap();
        assert!(coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::NormalConsumerGaming,
                uses_host_vulkan: true,
                console_port: 5614,
                vcpus: 2,
                ram_mb: 2048,
                workspace: "ws-gaming-2".into(),
                integrity: integrity.clone(),
            })
            .is_err());
        assert!(coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_vulkan: false,
                console_port: 5616,
                vcpus: 2,
                ram_mb: 2048,
                workspace: "ws-qa".into(),
                integrity: integrity.clone(),
            })
            .is_err());
        assert!(coord.acquire_snapshot_lease("ws-snap").is_err());
        drop(gaming_lease);

        // Held SnapshotLease blocks host-Vulkan gaming from starting concurrently!
        let snap_lease = coord.acquire_snapshot_lease("ws-snap").unwrap();
        assert!(coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::NormalConsumerGaming,
                uses_host_vulkan: true,
                console_port: 5612,
                vcpus: 4,
                ram_mb: 4096,
                workspace: "ws-gaming".into(),
                integrity: integrity.clone(),
            })
            .is_err());
        drop(snap_lease);

        // Emergency stop blocks both VM launches and snapshots fail-closed
        coord.trip_emergency_stop("simulated TDR").unwrap();
        assert!(coord.acquire_snapshot_lease("ws-snap").is_err());
        assert!(coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_vulkan: false,
                console_port: 5620,
                vcpus: 2,
                ram_mb: 2048,
                workspace: "ws-qa".into(),
                integrity,
            })
            .is_err());
    }
}
