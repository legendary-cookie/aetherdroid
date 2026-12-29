//! Centralized Runtime Graphics Compatibility Policy.
//!
//! Enforces verified `-gpu` options, verified `FeatureControlDef` feature names (`-GuestAngle`),
//! reserved policy-only feature exclusivity (P2-17), Vulkan loader version validation for
//! `VK_LOADER_LAYERS_DISABLE=~implicit~`, strict software ICD pinning in `SafeSoftwareQa`
//! (`lib64/vulkan/lvp_icd.json` / `vk_swiftshader_icd.json`), and clean separation between
//! automated QA and normal consumer gaming.

use crate::manifest::RuntimeManifest;
use crate::win_probe::{
    parse_version_tuple, query_host_vulkan_loader_version, query_vulkan_loader_version,
};
use crate::{LabError, Result};
use aetherdroid_core::GraphicsBackend;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Explicit operational graphics safety modes mandated by the 2026-12-28 stability directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsPolicyMode {
    SafeSoftwareQa,
    SingleInstanceHardwareTest,
    ApprovedMultiInstanceHardwareTest,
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
    /// fail-safe default (`SafeSoftwareQa` for headless/automated runs).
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

/// Policy-controlled feature stems that external callers (`AETHER_EMU_EXTRA_FEATURES`) are NEVER
/// permitted to set or contradict (P2-17).
const RESERVED_POLICY_FEATURE_STEMS: &[&str] = &[
    "GuestAngle",
    "VulkanBatchedDescriptorSetUpdate",
    "VulkanSnapshots",
    "EncryptUserData",
    "ForceLavapipe",
    "ForceSwiftshader",
];

fn feature_stem(token: &str) -> &str {
    token.strip_prefix('-').unwrap_or(token)
}

/// Validate complete resolved feature token list for supported names & zero opposing contradictions.
pub fn validate_feature_tokens(tokens: &[String]) -> Result<()> {
    let mut seen_stems: BTreeMap<&str, &str> = BTreeMap::new();
    for tok in tokens {
        if !SUPPORTED_RUNTIME_FEATURES.contains(&tok.as_str()) {
            return Err(LabError::GraphicsPolicy(format!(
                "unsupported or unverified runtime feature flag `{tok}` rejected fail-closed"
            )));
        }
        let stem = feature_stem(tok);
        if let Some(prev) = seen_stems.insert(stem, tok.as_str()) {
            if prev != tok.as_str() {
                return Err(LabError::GraphicsPolicy(format!(
                    "contradictory runtime feature tokens `{prev}` and `{tok}` rejected fail-closed"
                )));
            }
        }
    }
    Ok(())
}

/// Validate optional developer extra feature tokens, strictly rejecting any token attempting to
/// override or contradict safety-controlled policy features (P2-17).
pub fn validate_extra_feature_tokens(tokens: &[String]) -> Result<()> {
    validate_feature_tokens(tokens)?;
    let mut seen_stems = BTreeSet::new();
    for tok in tokens {
        let stem = feature_stem(tok);
        if RESERVED_POLICY_FEATURE_STEMS.contains(&stem) {
            return Err(LabError::GraphicsPolicy(format!(
                "feature `{tok}` is reserved exclusively for centralized GraphicsPolicy and cannot be overridden via extra features"
            )));
        }
        if !seen_stems.insert(stem.to_string()) {
            return Err(LabError::GraphicsPolicy(format!(
                "duplicate or conflicting extra feature stem `{stem}` rejected"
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
    #[cfg(test)]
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
    pub bundled_vulkan_loader_present: bool,
    pub bundled_vulkan_loader_version: Option<String>,
    pub effective_vulkan_loader_path: Option<PathBuf>,
    pub host_vulkan_loader_version: Option<String>,
    pub implicit_layer_shield_supported: bool,
    pub notes: Vec<String>,
}

impl GraphicsLaunchPlan {
    pub fn feature_flag_csv(&self) -> String {
        self.features.join(",")
    }
}

pub fn resolve_graphics_launch_plan(
    req: &GraphicsPolicyRequest,
    manifest: &RuntimeManifest,
) -> Result<GraphicsLaunchPlan> {
    validate_extra_feature_tokens(&req.extra_features)?;

    #[cfg(test)]
    let loader_ver = req
        .vulkan_loader_version_override
        .clone()
        .or_else(query_host_vulkan_loader_version);
    #[cfg(not(test))]
    let loader_ver = query_host_vulkan_loader_version();

    let min_ver = manifest.min_vulkan_loader_version;
    let host_implicit_supported = loader_ver
        .as_deref()
        .and_then(parse_version_tuple)
        .is_some_and(|v| v >= min_ver);
    let bundled_loader_path = req
        .runtime_root
        .join("lib64")
        .join("vulkan")
        .join("vulkan-1.dll");
    let bundled_loader = bundled_loader_path.is_file();
    let bundled_loader_ver = if bundled_loader {
        #[cfg(test)]
        let ov = req.vulkan_loader_version_override.clone();
        #[cfg(not(test))]
        let ov: Option<String> = None;
        ov.or_else(|| query_vulkan_loader_version(&bundled_loader_path))
    } else {
        None
    };
    let bundled_implicit_supported = if bundled_loader {
        bundled_loader_ver
            .as_deref()
            .and_then(parse_version_tuple)
            .is_some_and(|v| v >= min_ver)
    } else {
        true
    };
    let effective_vulkan_loader_path = if bundled_loader {
        Some(bundled_loader_path.clone())
    } else if cfg!(windows) {
        Some(PathBuf::from(r"C:\Windows\System32\vulkan-1.dll"))
    } else {
        None
    };
    let implicit_supported = host_implicit_supported && bundled_implicit_supported;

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
            if !features.iter().any(|f| f == extra) {
                features.push(extra.clone());
            }
        }
        validate_feature_tokens(&features)?;

        if !implicit_supported {
            let mut failing = Vec::new();
            if !host_implicit_supported {
                failing.push(format!("System32 vulkan-1.dll ({:?})", loader_ver));
            }
            if !bundled_implicit_supported {
                failing.push(format!(
                    "bundled lib64/vulkan/vulkan-1.dll ({:?})",
                    bundled_loader_ver
                ));
            }
            notes.push(format!(
                "Vulkan loader(s) below minimum {:?}: {}; relying on pinned software ICD + per-layer disable vars.",
                min_ver,
                failing.join(", ")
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
            bundled_vulkan_loader_present: bundled_loader,
            bundled_vulkan_loader_version: bundled_loader_ver,
            effective_vulkan_loader_path,
            host_vulkan_loader_version: loader_ver,
            implicit_layer_shield_supported: implicit_supported,
            notes,
        });
    }

    // Hardware-accelerated path: fail closed if either System32 or pinned bundled Vulkan loader
    // cannot enforce VK_LOADER_LAYERS_DISABLE=~implicit~ (P2-18).
    if !implicit_supported {
        return Err(LabError::GraphicsPolicy(format!(
            "Vulkan loader version check failed (System32={:?}, bundled={:?} present={bundled_loader}) against minimum {}.{}.{} required for VK_LOADER_LAYERS_DISABLE=~implicit~ shielding; refusing hardware Vulkan launch",
            loader_ver, bundled_loader_ver, min_ver[0], min_ver[1], min_ver[2]
        )));
    }

    // Scrub software ICD env vars so an inherited QA shell cannot silently downgrade consumer gaming.
    env_remove.push("VK_DRIVER_FILES".into());
    env_remove.push("VK_ICD_FILENAMES".into());
    env_remove.push("ANDROID_EMU_VK_ICD".into());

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
    } else {
        features.push("-VulkanSnapshots".to_string());
    }
    for extra in &req.extra_features {
        if !features.iter().any(|f| f == extra) {
            features.push(extra.clone());
        }
    }
    validate_feature_tokens(&features)?;

    notes.push(format!(
        "Hardware Vulkan enabled under {} with verified -GuestAngle and VK_LOADER_LAYERS_DISABLE=~implicit~ (System32={:?}, bundled={:?} present={bundled_loader}).",
        req.policy_mode.as_str(),
        loader_ver,
        bundled_loader_ver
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
        bundled_vulkan_loader_present: bundled_loader,
        bundled_vulkan_loader_version: bundled_loader_ver,
        effective_vulkan_loader_path,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_features_cannot_contradict_or_override_policy_features() {
        assert!(validate_extra_feature_tokens(&["GuestAngle".into()]).is_err());
        assert!(validate_extra_feature_tokens(&["-GuestAngle".into()]).is_err());
        assert!(validate_extra_feature_tokens(&["VulkanSnapshots".into()]).is_err());
        assert!(validate_extra_feature_tokens(&["ForceLavapipe".into()]).is_err());
        assert!(validate_extra_feature_tokens(&["EncryptUserData".into()]).is_err());
        assert!(validate_extra_feature_tokens(&[
            "VulkanNullOptionalStrings".into(),
            "-VulkanNullOptionalStrings".into()
        ])
        .is_err());
        assert!(validate_extra_feature_tokens(&["VulkanNullOptionalStrings".into()]).is_ok());
    }
}
