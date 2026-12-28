//! Centralized Runtime Graphics Compatibility Policy.
//!
//! Enforces verified `-gpu` options, verified `FeatureControlDef` feature names (`-GuestAngle`),
//! Vulkan loader version validation for `VK_LOADER_LAYERS_DISABLE=~implicit~`, strict software
//! ICD pinning in `SafeSoftwareQa` (`lib64/vulkan/lvp_icd.json` / `vk_swiftshader_icd.json`), and
//! clean separation between automated QA and normal consumer gaming.

use crate::manifest::RuntimeManifest;
use crate::win_probe::{parse_version_tuple, query_host_vulkan_loader_version};
use crate::{LabError, Result};
use aetherdroid_core::GraphicsBackend;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Explicit operational graphics safety modes mandated by the 2026-12-28 stability directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsPolicyMode {
    /// Default for automated QA, CI, headless testing, and compatibility sweeps.
    /// Forces CPU software Vulkan (Mesa Lavapipe 1.4.318 / SwiftShader fallback) with
    /// explicit `VK_DRIVER_FILES` + `VK_ICD_FILENAMES` + `ANDROID_EMU_VK_ICD` pinning and
    /// mandatory post-spawn DLL audit proving `amdvlk64.dll` (and other HW ICDs) are not loaded.
    SafeSoftwareQa,
    /// Controlled single-instance hardware Vulkan validation on the physical GPU.
    /// Requires an active, non-expired user-approved coordinator window, zero active user games,
    /// and zero unacknowledged driver/freeze events.
    SingleInstanceHardwareTest,
    /// Controlled multi-instance hardware Vulkan stress/benchmark mode.
    /// Strictly blocked unless a multi-instance coordinator approval window is active, zero games
    /// are running, and driver health is clear.
    ApprovedMultiInstanceHardwareTest,
    /// Normal interactive consumer gaming mode (launched by the user via desktop app).
    /// Preserves hardware Vulkan acceleration with `-GuestAngle` + `VK_LOADER_LAYERS_DISABLE=~implicit~`
    /// while still enforcing `EMERGENCY_STOP`, runtime SHA-256 verification, and coordinator locking.
    NormalConsumerGaming,
}

impl GraphicsPolicyMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SafeSoftwareQa => "safe_software_qa",
            Self::SingleInstanceHardwareTest => "single_instance_hardware_test",
            Self::ApprovedMultiInstanceHardwareTest => "approved_multi_instance_hardware_test",
            Self::NormalConsumerGaming => "normal_consumer_gaming",
        }
    }

    pub fn parse_str(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "safe_software_qa" | "software_qa" | "software" | "safe" => Ok(Self::SafeSoftwareQa),
            "single_instance_hardware_test" | "single_hw" | "hw_single" => {
                Ok(Self::SingleInstanceHardwareTest)
            }
            "approved_multi_instance_hardware_test" | "multi_hw" | "hw_multi" => {
                Ok(Self::ApprovedMultiInstanceHardwareTest)
            }
            "normal_consumer_gaming" | "consumer" | "gaming" => Ok(Self::NormalConsumerGaming),
            other => Err(LabError::GraphicsPolicy(format!(
                "unknown graphics policy mode `{other}` (expected safe_software_qa | single_instance_hardware_test | approved_multi_instance_hardware_test | normal_consumer_gaming)"
            ))),
        }
    }

    pub fn is_qa_mode(self) -> bool {
        !matches!(self, Self::NormalConsumerGaming)
    }

    pub fn uses_host_vulkan(self) -> bool {
        !matches!(self, Self::SafeSoftwareQa)
    }

    /// Resolve effective policy from optional explicit flag -> `AETHER_GRAPHICS_POLICY` env var ->
    /// fail-safe default (`SafeSoftwareQa` for headless/automated runs!).
    pub fn resolve_from_env(explicit: Option<Self>) -> Result<Self> {
        if let Some(m) = explicit {
            return Ok(m);
        }
        if let Ok(raw) = std::env::var("AETHER_GRAPHICS_POLICY") {
            if !raw.trim().is_empty() {
                return Self::parse_str(&raw);
            }
        }
        Ok(Self::SafeSoftwareQa)
    }
}

/// Verified feature flag names confirmed in `aether-runtime 37.2.10`
/// (`FeatureControlDefGuest.h` & `FeatureControlDefHost.h`).
const SUPPORTED_RUNTIME_FEATURES: &[&str] = &[
    "GuestAngle",
    "-GuestAngle",
    "VulkanBatchedDescriptorSetUpdate",
    "-VulkanBatchedDescriptorSetUpdate",
    "VulkanSnapshots",
    "-VulkanSnapshots",
    "EncryptUserData",
    "-EncryptUserData",
    "VulkanNullOptionalStrings",
    "-VulkanNullOptionalStrings",
    "VulkanIgnoredHandles",
    "-VulkanIgnoredHandles",
    "ForceLavapipe",
    "-ForceLavapipe",
    "ForceSwiftshader",
    "-ForceSwiftshader",
];

/// Validate feature tokens against verified `aether-runtime 37.2.10` feature control definitions.
pub fn validate_feature_tokens(tokens: &[String]) -> Result<()> {
    for tok in tokens {
        if !SUPPORTED_RUNTIME_FEATURES.contains(&tok.as_str()) {
            return Err(LabError::GraphicsPolicy(format!(
                "unsupported or unverified runtime feature flag `{tok}` rejected fail-closed"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct GraphicsPolicyRequest {
    pub policy_mode: GraphicsPolicyMode,
    pub requested_backend: GraphicsBackend,
    pub runtime_root: PathBuf,
    pub quickboot_enabled: bool,
    pub encrypt_userdata: bool,
    pub extra_features: Vec<String>,
    /// Override host Vulkan loader version (primarily for unit tests).
    pub vulkan_loader_version_override: Option<String>,
}

/// Fully validated, ready-to-execute runtime graphics launch plan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphicsLaunchPlan {
    pub policy_mode: GraphicsPolicyMode,
    /// Exact `-gpu` CLI value verified against `main-emugl.cpp` `allowedOptions`.
    pub gpu_arg: String,
    /// Exact `-feature` tokens verified against `FeatureControlDefGuest.h`/`Host.h`.
    pub features: Vec<String>,
    /// Process-local environment variables to set on the spawned VM process.
    pub env_set: BTreeMap<String, String>,
    /// Inherited environment variables to scrub so QA and consumer modes never cross-contaminate.
    pub env_remove: Vec<String>,
    pub uses_host_gpu: bool,
    pub requires_post_spawn_dll_audit: bool,
    pub software_icd_path: Option<PathBuf>,
    pub host_vulkan_loader_version: Option<String>,
    pub implicit_layer_shield_supported: bool,
    pub notes: Vec<String>,
}

impl GraphicsLaunchPlan {
    pub fn feature_flag_csv(&self) -> String {
        self.features.join(",")
    }
}

/// Resolve and strictly validate a `GraphicsLaunchPlan`.
///
/// Key guarantees:
/// - NEVER emits invalid `-gpu angle_indirect` (which `main-emugl.cpp` silently falls back to `auto` -> `host`).
/// - Always applies process-local `VK_LOADER_LAYERS_DISABLE=~implicit~` plus per-layer disable flags
///   and verifies the host Vulkan loader supports `~implicit~` (`>= 1.3.234`) before permitting hardware Vulkan.
/// - In `SafeSoftwareQa` (or when `GraphicsBackend::SwiftShader` is explicitly requested), pins
///   `ANDROID_EMU_VK_ICD`, `VK_DRIVER_FILES`, and `VK_ICD_FILENAMES` directly to the bundled software
///   ICD manifest (`lvp_icd.json`, fallback `vk_swiftshader_icd.json`) and fails closed if missing.
pub fn resolve_graphics_launch_plan(
    req: &GraphicsPolicyRequest,
    manifest: &RuntimeManifest,
) -> Result<GraphicsLaunchPlan> {
    validate_feature_tokens(&req.extra_features)?;

    let loader_ver = req
        .vulkan_loader_version_override
        .clone()
        .or_else(query_host_vulkan_loader_version);
    let min_ver = manifest.min_vulkan_loader_version;
    let implicit_supported = loader_ver
        .as_deref()
        .and_then(parse_version_tuple)
        .is_some_and(|v| v >= min_ver);

    let mut env_set = BTreeMap::new();
    let mut env_remove = Vec::new();
    let mut notes = Vec::new();

    // Always shield every headless VM process from host desktop overlay hooks (Steam/EOS/OBS).
    env_set.insert("VK_LOADER_LAYERS_DISABLE".into(), "~implicit~".into());
    env_set.insert("DISABLE_VK_LAYER_VALVE_steam_overlay_1".into(), "1".into());
    env_set.insert(
        "DISABLE_VK_LAYER_VALVE_steam_fossilize_1".into(),
        "1".into(),
    );
    env_set.insert("DISABLE_VK_LAYER_EOS_OVERLAY_1".into(), "1".into());
    env_set.insert("DISABLE_VK_LAYER_OBS_HOOK_1".into(), "1".into());
    env_set.insert(
        "AETHER_GRAPHICS_POLICY_EFFECTIVE".into(),
        req.policy_mode.as_str().into(),
    );

    let force_software = matches!(req.policy_mode, GraphicsPolicyMode::SafeSoftwareQa)
        || matches!(req.requested_backend, GraphicsBackend::SwiftShader);

    let encrypt_feat = if req.encrypt_userdata {
        "EncryptUserData"
    } else {
        "-EncryptUserData"
    };

    if force_software {
        let (gpu_arg, icd_name, icd_path) = resolve_software_icd(&req.runtime_root)?;
        let icd_str = icd_path.to_string_lossy().to_string();
        env_set.insert("ANDROID_EMU_VK_ICD".into(), icd_name.to_string());
        env_set.insert("VK_DRIVER_FILES".into(), icd_str.clone());
        env_set.insert("VK_ICD_FILENAMES".into(), icd_str);

        let mut features = vec![
            "-GuestAngle".to_string(),
            "-VulkanSnapshots".to_string(),
            encrypt_feat.to_string(),
        ];
        if gpu_arg == "lavapipe" {
            features.push("ForceLavapipe".to_string());
        } else {
            features.push("ForceSwiftshader".to_string());
        }
        for extra in &req.extra_features {
            if !extra.eq_ignore_ascii_case("VulkanSnapshots")
                && !features.iter().any(|f| f == extra)
            {
                features.push(extra.clone());
            }
        }
        validate_feature_tokens(&features)?;

        if !implicit_supported {
            notes.push(format!(
                "Host vulkan-1.dll version {:?} is below {:?}; relying on pinned software ICD + per-layer disable vars.",
                loader_ver, min_ver
            ));
        }
        notes.push(format!(
            "Safe software rendering enforced: -gpu {gpu_arg}, ANDROID_EMU_VK_ICD={icd_name}, VK_DRIVER_FILES={}",
            icd_path.display()
        ));

        return Ok(GraphicsLaunchPlan {
            policy_mode: req.policy_mode,
            gpu_arg: gpu_arg.to_string(),
            features,
            env_set,
            env_remove,
            uses_host_gpu: false,
            requires_post_spawn_dll_audit: true,
            software_icd_path: Some(icd_path),
            host_vulkan_loader_version: loader_ver,
            implicit_layer_shield_supported: implicit_supported,
            notes,
        });
    }

    // Hardware-accelerated path (SingleInstanceHardwareTest, ApprovedMultiInstanceHardwareTest, or NormalConsumerGaming).
    // Fail closed if host Vulkan loader does not support VK_LOADER_LAYERS_DISABLE=~implicit~.
    if !implicit_supported {
        return Err(LabError::GraphicsPolicy(format!(
            "host Vulkan loader version {:?} does not meet minimum {}.{}.{} required for VK_LOADER_LAYERS_DISABLE=~implicit~ shielding; refusing hardware Vulkan launch",
            loader_ver, min_ver[0], min_ver[1], min_ver[2]
        )));
    }

    // Scrub software ICD env vars so an inherited QA shell cannot silently downgrade consumer gaming.
    env_remove.push("VK_DRIVER_FILES".into());
    env_remove.push("VK_ICD_FILENAMES".into());
    env_remove.push("ANDROID_EMU_VK_ICD".into());

    // `main-emugl.cpp` only permits: auto, host, lavapipe, swiftshader, swangle, software.
    // `GraphicsBackend::Angle` previously emitted invalid `angle_indirect` (which fell back to `auto`).
    let gpu_arg = match req.requested_backend {
        GraphicsBackend::Angle => {
            notes.push(
                "Mapped GraphicsBackend::Angle to verified `host` with `-GuestAngle` (avoiding invalid `angle_indirect`)."
                    .into(),
            );
            "host"
        }
        GraphicsBackend::Vulkan
        | GraphicsBackend::Direct3d11
        | GraphicsBackend::Auto
        | GraphicsBackend::OpenGlEs => "host",
        GraphicsBackend::SwiftShader => unreachable!("handled in force_software branch"),
    };

    let mut features = vec![
        "-GuestAngle".to_string(),
        "VulkanBatchedDescriptorSetUpdate".to_string(),
        encrypt_feat.to_string(),
    ];
    if req.quickboot_enabled {
        features.push("VulkanSnapshots".to_string());
    }
    for extra in &req.extra_features {
        if !features.iter().any(|f| f == extra) {
            features.push(extra.clone());
        }
    }
    validate_feature_tokens(&features)?;

    notes.push(format!(
        "Hardware Vulkan enabled under {} with verified -GuestAngle and VK_LOADER_LAYERS_DISABLE=~implicit~ (loader {:?}).",
        req.policy_mode.as_str(),
        loader_ver
    ));

    Ok(GraphicsLaunchPlan {
        policy_mode: req.policy_mode,
        gpu_arg: gpu_arg.to_string(),
        features,
        env_set,
        env_remove,
        uses_host_gpu: true,
        requires_post_spawn_dll_audit: false,
        software_icd_path: None,
        host_vulkan_loader_version: loader_ver,
        implicit_layer_shield_supported: true,
        notes,
    })
}

fn resolve_software_icd(runtime_root: &Path) -> Result<(&'static str, &'static str, PathBuf)> {
    let vk_dir = runtime_root.join("lib64").join("vulkan");
    let lvp_json = vk_dir.join("lvp_icd.json");
    let lvp_dll = vk_dir.join("libvulkan_lvp.dll");
    if lvp_json.is_file() && lvp_dll.is_file() {
        return Ok(("lavapipe", "lavapipe", lvp_json));
    }
    let sw_json = vk_dir.join("vk_swiftshader_icd.json");
    let sw_dll = vk_dir.join("vk_swiftshader.dll");
    if sw_json.is_file() && sw_dll.is_file() {
        return Ok(("swiftshader", "swiftshader", sw_json));
    }
    Err(LabError::GraphicsPolicy(format!(
        "no verified bundled software Vulkan ICD found in {} (expected lvp_icd.json+libvulkan_lvp.dll or vk_swiftshader_icd.json+vk_swiftshader.dll)",
        vk_dir.display()
    )))
}
