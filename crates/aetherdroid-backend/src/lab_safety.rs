//! Centralized Runtime Graphics Compatibility Policy & Machine-Wide Aether Lab Coordinator Client.
//!
//! Enforces host stability on shared Windows workstations (specifically addressing the 2026-12-28
//! AMD Radeon RX 9070 XT host-Vulkan / `GuestAngle` / concurrent `VkDevice` teardown freeze
//! incidents) across ALL agent workspaces, QA scripts, daemons, and GUI launches:
//! - Machine-wide GPU reservation & cross-workspace resource locking (atomic lockfile + PID checks)
//! - Four explicit runtime graphics modes (`SafeSoftwareQa`, `SingleInstanceHardware`,
//!   `ApprovedMultiInstanceHardware`, `NormalConsumerGaming`) with safe software QA as default
//! - Verified software rendering isolation (`-gpu lavapipe` / `swiftshader_indirect` +
//!   `ANDROID_EMU_SKIP_GPU_CHECKS=1` + pinned `VK_DRIVER_FILES` / `VK_ICD_FILENAMES` so host
//!   `amdvlk64.dll` is never probed or loaded)
//! - `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~` enforcement on all hardware paths
//! - Runtime build metadata & SHA-256 checksum validation (stale binary fail-closed detection)
//! - CPU/RAM budgets, max concurrent VM caps, snapshot-during-gaming block, persistent session
//!   logs (`test_sessions.jsonl`), and `emergency_stop.flag` fail-closed enforcement.

use crate::aether_runtime::AetherRuntimePaths;
use crate::{BackendError, Result};
use aetherdroid_core::GraphicsBackend;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;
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
    /// Controlled single-instance hardware Vulkan validation: requires explicit opt-in
    /// (`AETHERDROID_ALLOW_HW_VULKAN=1`), machine-wide GPU reservation (max 1 HW VM), verified
    /// runtime checksums, `-GuestAngle`, and `VK_LOADER_LAYERS_DISABLE=~implicit~`.
    SingleInstanceHardware,
    /// Multi-instance hardware Vulkan testing: FAIL-CLOSED DENY by default unless a non-expired
    /// user-approved testing window manifest (`approved_multi_hw_window.json`) exists in the
    /// machine-wide Lab Coordinator directory.
    ApprovedMultiInstanceHardware,
    /// Normal interactive consumer gaming launch: `-gpu host` (or `swangle` for `Angle`),
    /// `-GuestAngle`, `VK_LOADER_LAYERS_DISABLE=~implicit~`, registers a `consumer_gaming` GPU
    /// lease so automated QA and snapshot operations fail closed while the user is gaming.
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

    pub fn uses_host_vulkan(&self) -> bool {
        !matches!(self, Self::SafeSoftwareQa)
    }

    /// Resolve effective graphics policy from environment and instance graphics preference.
    /// Automated QA (`AETHERDROID_QA_MODE=1`, `CI`, or `AETHERDROID_CONSOLE_PORT_MIN`) defaults
    /// strictly to `SafeSoftwareQa`. Unknown explicit policy values fail closed.
    pub fn resolve(requested_graphics: GraphicsBackend) -> Result<Self> {
        if let Ok(raw) = std::env::var("AETHERDROID_GRAPHICS_POLICY") {
            let norm = raw.trim().to_ascii_lowercase();
            if !norm.is_empty() {
                return match norm.as_str() {
                    "safe_software_qa" | "software_qa" | "software" => Ok(Self::SafeSoftwareQa),
                    "single_hw" | "single_instance_hardware" => Ok(Self::SingleInstanceHardware),
                    "approved_multi_hw" | "approved_multi_instance_hardware" => {
                        Ok(Self::ApprovedMultiInstanceHardware)
                    }
                    "consumer_gaming" | "normal_consumer_gaming" => Ok(Self::NormalConsumerGaming),
                    other => Err(BackendError::Unavailable(format!(
                        "Unknown AETHERDROID_GRAPHICS_POLICY `{other}`; expected one of \
                         safe_software_qa, single_hw, approved_multi_hw, consumer_gaming"
                    ))),
                };
            }
        }

        if requested_graphics == GraphicsBackend::SwiftShader {
            return Ok(Self::SafeSoftwareQa);
        }

        let is_automated_qa = std::env::var("AETHERDROID_QA_MODE")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            || std::env::var("CI").is_ok_and(|v| !v.trim().is_empty())
            || std::env::var("AETHERDROID_CONSOLE_PORT_MIN").is_ok();
        if is_automated_qa {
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
            // Belt-and-suspenders software isolation verified against `emugl_config.cpp` +
            // `hw_gpu_check.cpp` + `vulkan_dispatch.cpp`: prevents any host AMD/NVIDIA/Intel
            // ICD discovery or hardware GPU probe from loading `amdvlk64.dll`.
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
            // Note: `main-emugl.cpp:74` rejects `"angle_indirect"` and silently falls back to
            // `"auto"`. Valid options are `"host"`, `"lavapipe"`, `"swiftshader"`, `"swangle"`,
            // `"software"`, `"auto"`.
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
    pub daemon_sha256: Option<String>,
    pub metadata: Option<RuntimeBuildMetadata>,
}

/// Optional machine-wide checksum policy file (`approved_runtime_checksums.json`) written by
/// Agent 1 / lab setup to reject stale or unverified runtime binaries across all workspaces.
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveLabLease {
    pub lease_id: Uuid,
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

/// Machine-wide Aether Lab Coordinator client (interoperable cross-workspace file protocol).
#[derive(Debug, Clone)]
pub struct LabCoordinator {
    root_dir: PathBuf,
    max_total_vcpus: u32,
    max_total_ram_mb: u32,
    max_software_qa_vms: usize,
}

/// RAII lease handle held for the full lifetime of a spawned VM; releasing on `Drop` updates
/// `active_leases.json` and records a `release` entry in `test_sessions.jsonl`.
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
    /// Resolve the shared machine-wide coordinator directory (shared across ALL Git worktrees and
    /// independent clones on this workstation).
    pub fn default_machine_wide() -> Self {
        let root_dir = std::env::var_os("AETHERDROID_LAB_COORDINATOR_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("LOCALAPPDATA")
                    .map(|p| PathBuf::from(p).join("AetherDroid").join("lab-coordinator"))
            })
            .unwrap_or_else(|| std::env::temp_dir().join("aetherdroid-lab-coordinator"));
        Self::with_dir(root_dir)
    }

    pub fn with_dir(root_dir: PathBuf) -> Self {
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
        let msg = format!(
            "emergency_stop_utc={}\npid={}\nreason={reason}\n",
            Utc::now().to_rfc3339(),
            std::process::id()
        );
        fs::write(self.emergency_stop_path(), msg)?;
        Ok(())
    }

    pub fn check_emergency_stop(&self) -> Result<()> {
        let flag = self.emergency_stop_path();
        if flag.exists() {
            let reason =
                fs::read_to_string(&flag).unwrap_or_else(|_| "emergency_stop.flag present".into());
            return Err(BackendError::Unavailable(format!(
                "Aether Lab Coordinator EMERGENCY STOP active ({}): {}",
                flag.display(),
                reason.trim()
            )));
        }
        Ok(())
    }

    /// Validate runtime binary checksums and build metadata against machine-wide policy.
    pub fn verify_runtime_integrity(
        &self,
        rt: &AetherRuntimePaths,
    ) -> Result<RuntimeIntegrityDigest> {
        let vm_sha256 = sha256_file_upper(&rt.vm_executable)?;
        let gfx_path = rt.root_dir.join("lib64").join("libgfxstream_backend.dll");
        let gfxstream_sha256 = if gfx_path.is_file() {
            Some(sha256_file_upper(&gfx_path)?)
        } else {
            None
        };
        let daemon_sha256 = std::env::current_exe()
            .ok()
            .filter(|p| p.is_file())
            .and_then(|p| sha256_file_upper(&p).ok());

        if let Some(ref dsha) = daemon_sha256 {
            if dsha.eq_ignore_ascii_case(STALE_V090_DAEMON_SHA256) {
                return Err(BackendError::Unavailable(
                    "Refusing launch from known-stale pre-v0.9.1 aetherdroidd.exe binary \
                     (missing -GuestAngle and Vulkan implicit-layer shielding)"
                        .into(),
                ));
            }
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
        } else {
            None
        };

        let policy_path = self.root_dir.join("approved_runtime_checksums.json");
        if policy_path.is_file() {
            let raw = fs::read_to_string(&policy_path)?;
            let approved: ApprovedRuntimeChecksums = serde_json::from_str(&raw).map_err(|e| {
                BackendError::Unavailable(format!(
                    "Malformed approved_runtime_checksums.json (fail-closed): {e}"
                ))
            })?;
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
                        "Missing libgfxstream_backend.dll while checksum policy requires it".into(),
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
            if let Some(ref dsha) = daemon_sha256 {
                if approved
                    .blocked_daemon_sha256
                    .iter()
                    .any(|h| h.eq_ignore_ascii_case(dsha))
                {
                    return Err(BackendError::Unavailable(format!(
                        "Current executable SHA-256 `{dsha}` is blocklisted as stale in {}",
                        policy_path.display()
                    )));
                }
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

    /// Snapshot safety gate: fail closed if emergency stop is tripped OR if any active
    /// `consumer_gaming` or `host_vulkan` lease is currently held on the machine.
    pub fn check_snapshot_allowed(&self) -> Result<()> {
        self.check_emergency_stop()?;
        if !self.root_dir.exists() {
            return Ok(());
        }
        let _guard = self.acquire_file_lock()?;
        let mut reg = self.load_leases_locked()?;
        prune_dead_leases(&mut reg);
        self.save_leases_locked(&reg)?;

        if let Some(active) = reg.leases.iter().find(|l| {
            l.policy_mode == GraphicsPolicyMode::NormalConsumerGaming || l.uses_host_vulkan
        }) {
            return Err(BackendError::Unavailable(format!(
                "Snapshot operation blocked by Aether Lab Coordinator: active {:?} host-GPU \
                 workload held by PID {} (workspace `{}`, port {})",
                active.policy_mode, active.owner_pid, active.workspace, active.console_port
            )));
        }
        Ok(())
    }

    /// Acquire a machine-wide GPU/CPU/RAM reservation across all workspaces (fail-closed).
    pub fn acquire_lease(&self, req: &LabReservationRequest) -> Result<LabLease> {
        self.check_emergency_stop()?;
        fs::create_dir_all(&self.root_dir)?;
        let _guard = self.acquire_file_lock()?;

        let mut reg = self.load_leases_locked()?;
        prune_dead_leases(&mut reg);

        let deny = |reason: String| -> Result<LabLease> {
            let _ = self.append_session_record(&TestSessionRecord {
                timestamp_utc: Utc::now(),
                event: "denied".into(),
                lease_id: None,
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

        // 1. Hardware Vulkan opt-in & multi-instance approval window gates.
        let active_hw_count = reg.leases.iter().filter(|l| l.uses_host_vulkan).count();
        let active_gaming = reg
            .leases
            .iter()
            .any(|l| l.policy_mode == GraphicsPolicyMode::NormalConsumerGaming);

        match req.policy_mode {
            GraphicsPolicyMode::SafeSoftwareQa => {
                if reg.leases.len() >= self.max_software_qa_vms {
                    return deny(format!(
                        "Aether Lab Coordinator cap reached: {} active VM(s) >= max {} for SafeSoftwareQa",
                        reg.leases.len(),
                        self.max_software_qa_vms
                    ));
                }
            }
            GraphicsPolicyMode::SingleInstanceHardware => {
                let hw_opt_in = std::env::var("AETHERDROID_ALLOW_HW_VULKAN")
                    .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                if !hw_opt_in {
                    return deny(
                        "SingleInstanceHardware requires explicit AETHERDROID_ALLOW_HW_VULKAN=1 \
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
                if active_gaming {
                    return deny(
                        "ApprovedMultiInstanceHardware denied: active consumer gaming session owns the GPU"
                            .into(),
                    );
                }
                let win_path = self.root_dir.join("approved_multi_hw_window.json");
                if !win_path.is_file() {
                    return deny(format!(
                        "ApprovedMultiInstanceHardware denied fail-closed: missing user-approved \
                         window manifest at {}",
                        win_path.display()
                    ));
                }
                let raw = fs::read_to_string(&win_path)?;
                let win: ApprovedMultiHwWindow = serde_json::from_str(&raw).map_err(|e| {
                    BackendError::Unavailable(format!(
                        "Malformed approved_multi_hw_window.json (fail-closed): {e}"
                    ))
                })?;
                if win.approved_by.trim().is_empty() || Utc::now() >= win.expires_utc {
                    return deny(format!(
                        "ApprovedMultiInstanceHardware window expired or unsigned (expired {})",
                        win.expires_utc.to_rfc3339()
                    ));
                }
                if req.uses_host_vulkan && active_hw_count + 1 > win.max_hw_vms.max(1) {
                    return deny(format!(
                        "ApprovedMultiInstanceHardware limit exceeded: active={active_hw_count}, \
                         approved max_hw_vms={}",
                        win.max_hw_vms
                    ));
                }
            }
            GraphicsPolicyMode::NormalConsumerGaming => {
                // Allow interactive consumer gaming, but block concurrent host-Vulkan overlap
                // with active automated hardware tests.
                let active_qa_hw = reg.leases.iter().any(|l| {
                    l.uses_host_vulkan && l.policy_mode != GraphicsPolicyMode::NormalConsumerGaming
                });
                if req.uses_host_vulkan && active_qa_hw {
                    return deny(
                        "Host-Vulkan QA workload is currently holding the GPU; release QA lease \
                         before launching interactive hardware VM"
                            .into(),
                    );
                }
            }
        }

        // 2. Machine-wide CPU, RAM, and console-port collision budgets.
        if reg
            .leases
            .iter()
            .any(|l| l.console_port == req.console_port)
        {
            return deny(format!(
                "Console port {} is already reserved by another active lease",
                req.console_port
            ));
        }
        let used_vcpus: u32 = reg.leases.iter().map(|l| l.vcpus).sum();
        let used_ram: u32 = reg.leases.iter().map(|l| l.ram_mb).sum();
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

    pub fn release_lease(&self, lease_id: Uuid) -> Result<()> {
        if !self.root_dir.exists() {
            return Ok(());
        }
        let _guard = self.acquire_file_lock()?;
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
        if !p.is_file() {
            return Ok(LeaseRegistry::default());
        }
        let raw = fs::read_to_string(&p)?;
        serde_json::from_str(&raw).map_err(|e| {
            BackendError::Unavailable(format!(
                "Corrupt active_leases.json at {} (fail-closed): {e}",
                p.display()
            ))
        })
    }

    fn save_leases_locked(&self, reg: &LeaseRegistry) -> Result<()> {
        let p = self.leases_path();
        let tmp = self
            .root_dir
            .join(format!("active_leases.{}.tmp", Uuid::new_v4().simple()));
        fs::write(&tmp, serde_json::to_string_pretty(reg).unwrap_or_default())?;
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
        fs::rename(&tmp, &p)?;
        Ok(())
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

    fn acquire_file_lock(&self) -> Result<CoordinatorFileLock> {
        fs::create_dir_all(&self.root_dir)?;
        let lock_path = self.root_dir.join("coordinator.lock");
        for _ in 0..40 {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    return Ok(CoordinatorFileLock { path: lock_path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Reclaim lock ONLY if recorded owner PID is provably dead.
                    if let Ok(raw) = fs::read_to_string(&lock_path) {
                        if let Ok(pid) = raw.trim().parse::<u32>() {
                            if pid != 0 && !is_pid_alive(pid) {
                                let _ = fs::remove_file(&lock_path);
                                continue;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(50));
                }
                Err(e) => return Err(BackendError::Io(e)),
            }
        }
        Err(BackendError::Unavailable(format!(
            "Timed out acquiring Aether Lab Coordinator lock at {}",
            lock_path.display()
        )))
    }
}

struct CoordinatorFileLock {
    path: PathBuf,
}

impl Drop for CoordinatorFileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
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
    fn coordinator_enforces_gpu_exclusivity_emergency_stop_checksums_and_snapshot_block() {
        let coord_dir = tempdir().unwrap();
        let rt_dir = tempdir().unwrap();
        let rt = make_mock_runtime(rt_dir.path());
        let coord = LabCoordinator::with_dir(coord_dir.path().to_path_buf());
        let integrity = coord.verify_runtime_integrity(&rt).unwrap();

        // Checksum policy rejects mismatch fail-closed
        fs::write(
            coord_dir.path().join("approved_runtime_checksums.json"),
            r#"{"allowed_vm_sha256":["0000000000000000000000000000000000000000000000000000000000000000"]}"#,
        )
        .unwrap();
        assert!(coord.verify_runtime_integrity(&rt).is_err());

        // Matching checksum passes
        fs::write(
            coord_dir.path().join("approved_runtime_checksums.json"),
            serde_json::to_string(&ApprovedRuntimeChecksums {
                allowed_vm_sha256: vec![integrity.vm_sha256.clone()],
                ..Default::default()
            })
            .unwrap(),
        )
        .unwrap();
        assert!(coord.verify_runtime_integrity(&rt).is_ok());

        // ApprovedMultiInstanceHardware fails closed without approval window
        let multi_req = LabReservationRequest {
            policy_mode: GraphicsPolicyMode::ApprovedMultiInstanceHardware,
            uses_host_vulkan: true,
            console_port: 5610,
            vcpus: 2,
            ram_mb: 2048,
            workspace: "ws-test".into(),
            integrity: integrity.clone(),
        };
        assert!(coord.acquire_lease(&multi_req).is_err());

        // Consumer gaming lease blocks snapshots fail-closed until released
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
        assert!(coord.check_snapshot_allowed().is_err());
        drop(gaming_lease);
        assert!(coord.check_snapshot_allowed().is_ok());

        // SafeSoftwareQa allows up to 2 concurrent software VMs, blocks 3rd
        let sw1 = coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_vulkan: false,
                console_port: 5614,
                vcpus: 2,
                ram_mb: 2048,
                workspace: "ws-qa-1".into(),
                integrity: integrity.clone(),
            })
            .unwrap();
        let sw2 = coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_vulkan: false,
                console_port: 5616,
                vcpus: 2,
                ram_mb: 2048,
                workspace: "ws-qa-2".into(),
                integrity: integrity.clone(),
            })
            .unwrap();
        assert!(coord
            .acquire_lease(&LabReservationRequest {
                policy_mode: GraphicsPolicyMode::SafeSoftwareQa,
                uses_host_vulkan: false,
                console_port: 5618,
                vcpus: 2,
                ram_mb: 2048,
                workspace: "ws-qa-3".into(),
                integrity: integrity.clone(),
            })
            .is_err());
        drop(sw1);
        drop(sw2);

        // Emergency stop blocks both VM launches and snapshots fail-closed
        coord.trip_emergency_stop("simulated TDR").unwrap();
        assert!(coord.check_snapshot_allowed().is_err());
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
