//! Multi-version Android image manifest registry (`Android 9, 11, 12, 12L, 13, 14, 15, 16`
//! plus targeted `8.1` ReDroid container tier), launch compatibility validator, SHA-256
//! integrity verifier, offline archive importer, and reference-counted removal.

use aetherdroid_contracts::{
    AndroidImageManifest, GmsStatus, ImageEdition, ImageSourceKind, NativeBridgeKind,
    SecuritySupportStatus,
};
use aetherdroid_core::GraphicsBackend;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

pub const MAX_IMAGE_ARCHIVE_ENTRIES: usize = 1_024;
pub const MAX_IMAGE_SINGLE_FILE_BYTES: u64 = 8 * 1024 * 1024 * 1024; // 8 GiB
pub const MAX_IMAGE_TOTAL_BYTES: u64 = 16 * 1024 * 1024 * 1024; // 16 GiB

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("image manifest not found: {0}")]
    NotFound(String),
    #[error("integrity mismatch for {id}: expected {expected}, got {actual}")]
    IntegrityMismatch {
        id: String,
        expected: String,
        actual: String,
    },
    #[error("image `{id}` is in use by {active_instances} active instance(s)")]
    ImageInUse { id: String, active_instances: usize },
    #[error("invalid offline archive: {0}")]
    InvalidArchive(String),
}

pub type CatalogResult<T> = std::result::Result<T, CatalogError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkloadKind {
    FlagshipGaming,
    PlayStoreGaming,
    LegacyArm32Gaming,
    UltraDenseAfk,
    DeveloperDebug,
    ContainerAutomation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchValidation {
    pub valid: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub effective_ram_mb: u32,
    pub required_features: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageAvailability {
    /// Image is physically present and ready to boot on this machine.
    Installed,
    /// Supported for one-click download via the backend's official Google SDK installer.
    DownloadableOfficialSdk,
    /// Official Android SDK package exists upstream, but is not wired for one-click download;
    /// requires manual `sdkmanager` installation or offline ZIP import.
    ManualSdkDownload,
    /// Manifest & compatibility rules exist, but no hosted binary download is published yet;
    /// requires local source build or offline ZIP import.
    RequiresSourceBuild,
    /// Experimental Linux/VM OCI container image (requires host `binderfs`; disabled by default).
    ExperimentalContainer,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntryView {
    pub manifest: AndroidImageManifest,
    pub availability: ImageAvailability,
    pub installed: bool,
    pub install_dir: Option<PathBuf>,
    pub installed_size_mb: Option<u64>,
    pub availability_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledImageRecord {
    pub manifest: AndroidImageManifest,
    pub install_dir: PathBuf,
    pub verified_sha256: String,
    pub installed_bytes: u64,
    pub installed_at: DateTime<Utc>,
    pub read_only: bool,
}

/// Curated multi-version manifest catalog covering Android 9 through 16 across
/// AetherOS (source-built), Google SDK Compatibility, and experimental ReDroid containers.
pub fn builtin_android_manifests() -> Vec<AndroidImageManifest> {
    vec![
        // ---- Android 16 (API 36) — Primary Agent's Source-Built AetherOS + Digitalis ARM64 ----
        AndroidImageManifest {
            schema_version: 1,
            id: "aetheros-16-gaming".into(),
            display_name: "AetherOS 16 · Gaming Edition (Digitalis ARM64)".into(),
            android_version: "16".into(),
            api_level: 36,
            source_kind: ImageSourceKind::AetherOsSourceBuilt,
            edition: ImageEdition::Gaming,
            supported_backends: vec!["aether_runtime".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::DigitalisBerberisArm64,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "6.12".into(),
            graphics_hal: "gfxstream Vulkan 1.3 + ANGLE GLES 3.2".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 2048,
            recommended_ram_mb: 4096,
            max_ram_mb: None,
            required_runtime_features: vec![
                "GuestAngle".into(),
                "VulkanBatchedDescriptorSetUpdate".into(),
            ],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: true,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::Active,
            download_url: None,
            oci_image_ref: None,
            sdk_package: None,
            sha256: None,
            download_size_mb: 1650,
            license: "Apache-2.0 (AOSP + Digitalis) / GPL-2.0 (Linux GKI kernel)".into(),
            compatibility_warnings: vec![
                "ARM64-only native bridge (Digitalis); 32-bit-only `armeabi-v7a` APKs require Android 11–13 Compatibility.".into(),
            ],
        },
        AndroidImageManifest {
            schema_version: 1,
            id: "aetheros-16-lite".into(),
            display_name: "AetherOS 16 · Lite Edition (AFK / Multi-Instance)".into(),
            android_version: "16".into(),
            api_level: 36,
            source_kind: ImageSourceKind::AetherOsSourceBuilt,
            edition: ImageEdition::Lite,
            supported_backends: vec!["aether_runtime".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::DigitalisBerberisArm64,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "6.12".into(),
            graphics_hal: "gfxstream Vulkan 1.3 + virtio_balloon".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 1536,
            recommended_ram_mb: 2048,
            max_ram_mb: None,
            required_runtime_features: vec!["GuestAngle".into()],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: true,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::Active,
            download_url: None,
            oci_image_ref: None,
            sdk_package: None,
            sha256: None,
            download_size_mb: 1220,
            license: "Apache-2.0 (AOSP + Digitalis) / GPL-2.0 (Linux GKI kernel)".into(),
            compatibility_warnings: vec![],
        },
        AndroidImageManifest {
            schema_version: 1,
            id: "aetheros-12l-tablet".into(),
            display_name: "AetherOS 12L · Lightweight Tablet (SourceBuildRequired)".into(),
            android_version: "12L".into(),
            api_level: 32,
            source_kind: ImageSourceKind::AetherOsSourceBuilt,
            edition: ImageEdition::Lite,
            supported_backends: vec!["aether_runtime".into()],
            abis: vec!["x86_64".into(), "x86".into()],
            arm64_bridge: NativeBridgeKind::None,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "5.10".into(),
            graphics_hal: "VirtIO-GPU + gfxstream GLES 3.1 / Vulkan 1.1".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 1536,
            recommended_ram_mb: 2048,
            max_ram_mb: None,
            required_runtime_features: vec!["GuestAngle".into()],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: None,
            sdk_package: None,
            sha256: None,
            download_size_mb: 1850,
            license: "Apache-2.0 (AOSP) / GPL-2.0 (Linux 5.10 GKI kernel)".into(),
            compatibility_warnings: vec![
                "SourceBuildRequired: planned Android 12L target; not yet built or booted.".into(),
                "EOL Security Warning: Android 12L upstream security patches are EOL.".into(),
            ],
        },
        AndroidImageManifest {
            schema_version: 1,
            id: "aetheros-11-legacy-afk".into(),
            display_name: "AetherOS 11 · Legacy AFK (SourceBuildRequired)".into(),
            android_version: "11".into(),
            api_level: 30,
            source_kind: ImageSourceKind::AetherOsSourceBuilt,
            edition: ImageEdition::Legacy,
            supported_backends: vec!["aether_runtime".into()],
            abis: vec!["x86_64".into(), "x86".into()],
            arm64_bridge: NativeBridgeKind::None,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "5.4".into(),
            graphics_hal: "Goldfish GLES 3.0 / gfxstream".into(),
            default_graphics: GraphicsBackend::OpenGlEs,
            min_ram_mb: 1024,
            recommended_ram_mb: 1536,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: None,
            sdk_package: None,
            sha256: None,
            download_size_mb: 1450,
            license: "Apache-2.0 (AOSP) / GPL-2.0 (Linux 5.4 GKI kernel)".into(),
            compatibility_warnings: vec![
                "SourceBuildRequired: planned Android 11 legacy target; not yet built or booted.".into(),
                "EOL Security Warning: Android 11 upstream security patches are EOL.".into(),
            ],
        },
        // ---- Android 16 Google Play Compatibility ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-16-play-tablet".into(),
            display_name: "Android 16 · Play Store Tablet (SDK Compatibility)".into(),
            android_version: "16".into(),
            api_level: 36,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Gaming,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "6.12".into(),
            graphics_hal: "gfxstream Vulkan 1.3 + ANGLE".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 2048,
            recommended_ram_mb: 4096,
            max_ram_mb: None,
            required_runtime_features: vec!["GuestAngle".into()],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: true,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::Active,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-36;google_apis_playstore_tablet;x86_64".into()),
            sha256: None,
            download_size_mb: 1720,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![],
        },
        // ---- Android 15 (API 35) — Validated v0.8.0 Play Store Tablet ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-15-play-tablet".into(),
            display_name: "Android 15 · Play Store Tablet (Validated Gaming)".into(),
            android_version: "15".into(),
            api_level: 35,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Gaming,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "6.6".into(),
            graphics_hal: "gfxstream Vulkan 1.3 + ANGLE GLES 3.2".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 2048,
            recommended_ram_mb: 4096,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: true,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::Active,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-35;google_apis_playstore_tablet;x86_64".into()),
            sha256: None,
            download_size_mb: 1650,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![],
        },
        // ---- Android 14 (API 34) ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-14-play".into(),
            display_name: "Android 14 · Play Store (Broad Modern Compat)".into(),
            android_version: "14".into(),
            api_level: 34,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Gaming,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "6.1".into(),
            graphics_hal: "gfxstream Vulkan 1.3 + ANGLE".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 2048,
            recommended_ram_mb: 3072,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: true,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::SecurityPatchesOnly,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-34;google_apis_playstore;x86_64".into()),
            sha256: None,
            download_size_mb: 1480,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![
                "Android 14+ blocks APKs with targetSdk < 23 unless installed with `--bypass-low-target-sdk-block`.".into(),
            ],
        },
        // ---- Android 13 (API 33) — Multilib ARM32 + ARM64 Bridge ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-13-play-multilib".into(),
            display_name: "Android 13 · Multilib Play Store (ARM32 + ARM64)".into(),
            android_version: "13".into(),
            api_level: 33,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Gaming,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec![
                "x86_64".into(),
                "x86".into(),
                "arm64-v8a".into(),
                "armeabi-v7a".into(),
            ],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            min_kernel: "5.15".into(),
            graphics_hal: "gfxstream Vulkan 1.1 + GLES 3.2".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 1536,
            recommended_ram_mb: 3072,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-33;google_apis_playstore;x86_64".into()),
            sha256: None,
            download_size_mb: 1410,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![
                "Android 13 reached security EOL in March 2026; isolate network for untrusted workloads.".into(),
            ],
        },
        // ---- Android 12L (API 32) — Tablet Multitasking & Multilib ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-12l-play-tablet".into(),
            display_name: "Android 12L · Tablet Multilib (ARM32 + ARM64)".into(),
            android_version: "12L".into(),
            api_level: 32,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Legacy,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec![
                "x86_64".into(),
                "x86".into(),
                "arm64-v8a".into(),
                "armeabi-v7a".into(),
            ],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            min_kernel: "5.10".into(),
            graphics_hal: "gfxstream Vulkan 1.1 + GLES 3.1".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 1536,
            recommended_ram_mb: 2048,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: true,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-32;google_apis_playstore;x86_64".into()),
            sha256: None,
            download_size_mb: 1350,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![
                "Android 12L is security EOL (Mar 2025). Recommended for mid-era tablet & 32-bit compatibility only.".into(),
            ],
        },
        // ---- Android 12 (API 31) — ReDroid Container Standard ----
        AndroidImageManifest {
            schema_version: 1,
            id: "redroid-12-multilib".into(),
            display_name: "ReDroid 12 · High-Density Linux Container (Multilib)".into(),
            android_version: "12".into(),
            api_level: 31,
            source_kind: ImageSourceKind::RedroidContainer,
            edition: ImageEdition::Container,
            supported_backends: vec!["redroid_container".into()],
            abis: vec![
                "x86_64".into(),
                "x86".into(),
                "arm64-v8a".into(),
                "armeabi-v7a".into(),
            ],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            min_kernel: "5.15 (binderfs + memfd)".into(),
            graphics_hal: "Mesa DRI host GPU or SwiftShader guest".into(),
            default_graphics: GraphicsBackend::Auto,
            min_ram_mb: 512,
            recommended_ram_mb: 1024,
            max_ram_mb: None,
            required_runtime_features: vec![
                "androidboot.use_memfd=1".into(),
                "androidboot.use_redroid_overlayfs=1".into(),
            ],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: Some("redroid/redroid:12.0.0-latest".into()),
            sdk_package: None,
            sha256: None,
            download_size_mb: 720,
            license: "Apache-2.0 (ReDroid userspace) / GPL-2.0 (Linux binderfs)".into(),
            compatibility_warnings: vec![
                "Requires Linux host or dedicated Linux VM with `binderfs`; never expose container ADB port publicly.".into(),
            ],
        },
        // ---- Android 11 (API 30) — #1 Legacy ARM32 Gaming Tier ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-11-play-legacy-arm32".into(),
            display_name: "Android 11 · Legacy ARM32 & Classic Games (Multilib)".into(),
            android_version: "11".into(),
            api_level: 30,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Legacy,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec![
                "x86_64".into(),
                "x86".into(),
                "arm64-v8a".into(),
                "armeabi-v7a".into(),
            ],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            min_kernel: "5.4".into(),
            graphics_hal: "Host GLES 3.0/3.1 (requires GLESDynamicVersion) + Vulkan 1.1".into(),
            default_graphics: GraphicsBackend::Vulkan,
            min_ram_mb: 1024,
            recommended_ram_mb: 2048,
            max_ram_mb: None,
            required_runtime_features: vec!["GLESDynamicVersion".into()],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-30;google_apis_playstore;x86_64".into()),
            sha256: None,
            download_size_mb: 1180,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![
                "Android 11 is security EOL (Feb 2024). Launch MUST pass `-feature GLESDynamicVersion` so GLES 3.0 games appear on Play Store.".into(),
            ],
        },
        // ---- Android 9 (API 28) — Ultra-Low-RAM 32-Bit x86 Legacy Tier ----
        AndroidImageManifest {
            schema_version: 1,
            id: "sdk-9-legacy-x86".into(),
            display_name: "Android 9 · Ultra-Light Legacy x86 (32-bit RAM-capped)".into(),
            android_version: "9".into(),
            api_level: 28,
            source_kind: ImageSourceKind::GoogleSdkOfficial,
            edition: ImageEdition::Legacy,
            supported_backends: vec!["sdk_compatibility".into()],
            abis: vec!["x86".into()],
            arm64_bridge: NativeBridgeKind::None,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "4.14".into(),
            graphics_hal: "Legacy Host GLES 3.0".into(),
            default_graphics: GraphicsBackend::OpenGlEs,
            min_ram_mb: 768,
            recommended_ram_mb: 1536,
            max_ram_mb: Some(3072), // Verified 32-bit boot-hang limit!
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::UserDownloadedPlayStore,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: None,
            sdk_package: Some("system-images;android-28;google_apis_playstore;x86".into()),
            sha256: None,
            download_size_mb: 890,
            license: "Google Android SDK License (user-downloaded)".into(),
            compatibility_warnings: vec![
                "Android 9 is severely EOL (Jan 2022) and stock Google API 28 images lack ARM translation. RAM is hard-capped at 3072 MB to prevent 32-bit boot hangs.".into(),
            ],
        },
        // ---- ReDroid 16 (API 36) — Modern Container Automation ----
        AndroidImageManifest {
            schema_version: 1,
            id: "redroid-16-64only".into(),
            display_name: "ReDroid 16 · Modern Container (64-bit Only)".into(),
            android_version: "16".into(),
            api_level: 36,
            source_kind: ImageSourceKind::RedroidContainer,
            edition: ImageEdition::Container,
            supported_backends: vec!["redroid_container".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "6.1 (binderfs + memfd + dmabuf)".into(),
            graphics_hal: "Mesa DRI host GPU or SwiftShader guest".into(),
            default_graphics: GraphicsBackend::Auto,
            min_ram_mb: 768,
            recommended_ram_mb: 1536,
            max_ram_mb: None,
            required_runtime_features: vec![
                "androidboot.use_memfd=1".into(),
                "androidboot.use_redroid_overlayfs=1".into(),
            ],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: true,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::Active,
            download_url: None,
            oci_image_ref: Some("redroid/redroid:16.0.0_64only-latest".into()),
            sdk_package: None,
            sha256: None,
            download_size_mb: 880,
            license: "Apache-2.0 (ReDroid userspace) / GPL-2.0 (Linux binderfs)".into(),
            compatibility_warnings: vec![
                "Experimental Linux/VM container backend; requires host `binderfs`.".into(),
            ],
        },
    ]
}

/// Manages the multi-version manifest catalog, local installed registry, offline imports,
/// integrity checks, and reference-counted image removal.
pub struct ImageCatalogManager {
    store_dir: PathBuf,
    manifests: BTreeMap<String, AndroidImageManifest>,
}

impl ImageCatalogManager {
    pub fn new(store_dir: PathBuf) -> CatalogResult<Self> {
        fs::create_dir_all(&store_dir)?;
        let mut manifests = BTreeMap::new();
        for m in builtin_android_manifests() {
            manifests.insert(m.id.clone(), m);
        }
        let mut mgr = Self {
            store_dir,
            manifests,
        };
        // Restore offline-imported manifests from persisted catalog index so restarts preserve them.
        if let Ok(records) = mgr.list_installed() {
            for rec in records {
                if rec.manifest.source_kind == ImageSourceKind::OfflineImported {
                    mgr.manifests.insert(rec.manifest.id.clone(), rec.manifest);
                }
            }
        }
        Ok(mgr)
    }

    pub fn list_manifests(&self) -> Vec<&AndroidImageManifest> {
        self.manifests.values().collect()
    }

    pub fn get_manifest(&self, id: &str) -> CatalogResult<&AndroidImageManifest> {
        self.manifests
            .get(id)
            .ok_or_else(|| CatalogError::NotFound(id.to_string()))
    }

    pub fn recommend_for_workload(&self, workload: WorkloadKind) -> Option<&AndroidImageManifest> {
        let target_id = match workload {
            WorkloadKind::FlagshipGaming => "aetheros-16-gaming",
            WorkloadKind::PlayStoreGaming => "sdk-15-play-tablet",
            WorkloadKind::LegacyArm32Gaming => "sdk-11-play-legacy-arm32",
            WorkloadKind::UltraDenseAfk => "aetheros-16-lite",
            WorkloadKind::DeveloperDebug => "sdk-14-play",
            WorkloadKind::ContainerAutomation => "redroid-12-multilib",
        };
        self.manifests.get(target_id)
    }

    /// Validate an instance launch configuration against version-specific constraints
    /// (32-bit 3072 MB RAM cap, backend compatibility, EOL security warnings, required flags).
    pub fn validate_launch(
        &self,
        manifest_id: &str,
        backend_id: &str,
        requested_ram_mb: u32,
        host_free_ram_mb: u64,
    ) -> CatalogResult<LaunchValidation> {
        let m = self.get_manifest(manifest_id)?;
        let mut errors = Vec::new();
        let mut warnings = m.compatibility_warnings.clone();
        let mut effective_ram = requested_ram_mb;

        if !m.supported_backends.iter().any(|b| b == backend_id) {
            errors.push(format!(
                "Image `{}` does not support backend `{backend_id}` (supported: {})",
                m.id,
                m.supported_backends.join(", ")
            ));
        }

        if requested_ram_mb < m.min_ram_mb {
            errors.push(format!(
                "Requested RAM ({requested_ram_mb} MB) is below Android {} minimum ({} MB).",
                m.android_version, m.min_ram_mb
            ));
        }

        if let Some(max_ram) = m.max_ram_mb {
            if requested_ram_mb > max_ram {
                warnings.push(format!(
                    "Clamping RAM from {requested_ram_mb} MB to {max_ram} MB to avoid 32-bit guest boot hang."
                ));
                effective_ram = max_ram;
            }
        }

        if effective_ram as u64 > host_free_ram_mb {
            warnings.push(format!(
                "Effective guest RAM ({effective_ram} MB) exceeds currently available host RAM ({host_free_ram_mb} MB)."
            ));
        }

        if m.security_status == SecuritySupportStatus::EndOfLife
            && !warnings.iter().any(|w| w.contains("EOL"))
        {
            warnings.push(format!(
                "Android {} (API {}) is past security End-of-Life.",
                m.android_version, m.api_level
            ));
        }

        Ok(LaunchValidation {
            valid: errors.is_empty(),
            errors,
            warnings,
            effective_ram_mb: effective_ram,
            required_features: m.required_runtime_features.clone(),
        })
    }

    fn installed_index_path(&self) -> PathBuf {
        self.store_dir.join("installed_catalog.json")
    }

    pub fn list_installed(&self) -> CatalogResult<Vec<InstalledImageRecord>> {
        let p = self.installed_index_path();
        if !p.is_file() {
            return Ok(Vec::new());
        }
        Ok(serde_json::from_str(&fs::read_to_string(p)?)?)
    }

    fn save_installed(&self, records: &[InstalledImageRecord]) -> CatalogResult<()> {
        fs::write(
            self.installed_index_path(),
            serde_json::to_string_pretty(records)?,
        )?;
        Ok(())
    }

    /// Stream-hash any file and optionally verify against an expected SHA-256 hex digest.
    pub fn verify_file_sha256(
        id: &str,
        file_path: &Path,
        expected_sha256: Option<&str>,
    ) -> CatalogResult<(String, u64)> {
        let mut f = File::open(file_path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 65536];
        let mut total = 0u64;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            total += n as u64;
        }
        let actual = hex::encode(hasher.finalize());
        if let Some(exp) = expected_sha256 {
            if !actual.eq_ignore_ascii_case(exp) {
                return Err(CatalogError::IntegrityMismatch {
                    id: id.to_string(),
                    expected: exp.to_string(),
                    actual,
                });
            }
        }
        Ok((actual, total))
    }

    /// Strict lowercase ASCII bijective image identifier validator — prevents lossy sanitization
    /// collisions, Windows case-insensitive filesystem collisions (`Foo` vs `foo`), reserved
    /// catalog metadata filenames (`installed_catalog.json`), and path traversal tokens.
    pub fn validate_image_id(id: &str) -> CatalogResult<&str> {
        if id.is_empty()
            || id.len() > 64
            || id.starts_with('-')
            || id.starts_with('_')
            || id == "installed_catalog"
            || !id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
        {
            return Err(CatalogError::InvalidArchive(format!(
                "invalid image id `{id}`: must be 1..=64 lowercase ASCII `[a-z0-9_-]` with no dots or leading punctuation"
            )));
        }
        Ok(id)
    }

    /// Import an offline Android system image `.zip` archive transactionally into the shared
    /// read-only catalog store, enforcing explicit active-instance protection, symlink/reparse checks,
    /// aggregate extraction byte limits, and atomic rollback if catalog metadata persistence fails.
    pub fn import_offline_zip(
        &mut self,
        id: &str,
        zip_path: &Path,
        expected_zip_sha256: Option<&str>,
        active_instance_base_ids: &[String],
    ) -> CatalogResult<InstalledImageRecord> {
        self.import_offline_zip_checked(id, zip_path, expected_zip_sha256, active_instance_base_ids)
    }

    pub fn import_offline_zip_checked(
        &mut self,
        id: &str,
        zip_path: &Path,
        expected_zip_sha256: Option<&str>,
        active_instance_base_ids: &[String],
    ) -> CatalogResult<InstalledImageRecord> {
        let valid_id = Self::validate_image_id(id)?.to_string();
        let active_refs = active_instance_base_ids
            .iter()
            .filter(|a| a.as_str() == valid_id)
            .count();
        if active_refs > 0 {
            return Err(CatalogError::ImageInUse {
                id: valid_id,
                active_instances: active_refs,
            });
        }

        let (zip_hash, _) = Self::verify_file_sha256(&valid_id, zip_path, expected_zip_sha256)?;
        let canonical_store = fs::canonicalize(&self.store_dir)?;
        if is_symlink_or_reparse(&fs::symlink_metadata(&canonical_store)?) {
            return Err(CatalogError::InvalidArchive(
                "catalog store root is a symlink or reparse point".into(),
            ));
        }

        // Stage into a fresh temporary directory inside store_dir BEFORE touching any existing image!
        let stage = tempfile::Builder::new()
            .prefix(".aetherdroid-img-stage-")
            .tempdir_in(&canonical_store)?;
        let stage_root = stage.path().to_path_buf();

        let file = File::open(zip_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        if archive.len() > MAX_IMAGE_ARCHIVE_ENTRIES {
            return Err(CatalogError::InvalidArchive(format!(
                "archive exceeds max entry limit ({MAX_IMAGE_ARCHIVE_ENTRIES})"
            )));
        }

        let mut total_bytes = 0u64;
        for i in 0..archive.len() {
            let entry = archive.by_index(i)?;
            if entry.is_symlink()
                || entry
                    .unix_mode()
                    .is_some_and(|mode| (mode & 0o170000) == 0o120000)
            {
                return Err(CatalogError::InvalidArchive(
                    "archive contains symlink entry".into(),
                ));
            }
            let Some(rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                return Err(CatalogError::InvalidArchive(
                    "archive contains path traversal entry".into(),
                ));
            };
            let out = join_safe_under(&stage_root, &rel)?;
            if entry.is_dir() {
                fs::create_dir_all(&out)?;
            } else {
                if let Some(parent) = out.parent() {
                    fs::create_dir_all(parent)?;
                }
                let remaining = MAX_IMAGE_TOTAL_BYTES.saturating_sub(total_bytes);
                let cap = remaining.min(MAX_IMAGE_SINGLE_FILE_BYTES);
                let mut dst = OpenOptions::new().write(true).create_new(true).open(&out)?;
                let mut limited = entry.take(cap.saturating_add(1));
                let written = std::io::copy(&mut limited, &mut dst)?;
                if written > cap {
                    return Err(CatalogError::InvalidArchive(format!(
                        "archive extraction exceeded safety byte cap ({MAX_IMAGE_TOTAL_BYTES} bytes)"
                    )));
                }
                total_bytes = total_bytes.saturating_add(written);
            }
        }

        if !stage_root.join("system.img").is_file() || !stage_root.join("build.prop").is_file() {
            return Err(CatalogError::InvalidArchive(
                "offline image zip must contain `system.img` and `build.prop`".into(),
            ));
        }

        let props = parse_build_prop(&stage_root.join("build.prop"));
        let version = props
            .get("ro.build.version.release")
            .cloned()
            .unwrap_or_else(|| "16".into());
        let api = props
            .get("ro.build.version.sdk")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(36);
        let abis: Vec<String> = props
            .get("ro.product.cpu.abilist")
            .map(|s| s.split(',').map(|p| p.trim().to_string()).collect())
            .unwrap_or_else(|| vec!["x86_64".into()]);

        // Transactional swap: preserve prior installation until new staged image is in place.
        let target_dir = canonical_store.join(&valid_id);
        if let Ok(meta) = fs::symlink_metadata(&target_dir) {
            if is_symlink_or_reparse(&meta) {
                return Err(CatalogError::InvalidArchive(
                    "existing target image path is a symlink or reparse point".into(),
                ));
            }
        }

        let backup_dir = canonical_store.join(format!(
            ".aetherdroid-img-bak-{}-{}",
            valid_id,
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let had_existing = target_dir.exists();
        if had_existing {
            fs::rename(&target_dir, &backup_dir)?;
        }
        let stage_path = stage.keep();
        if let Err(err) = fs::rename(&stage_path, &target_dir) {
            let _ = fs::remove_dir_all(&stage_path);
            if had_existing && backup_dir.exists() {
                let _ = fs::rename(&backup_dir, &target_dir);
            }
            return Err(CatalogError::Io(err));
        }

        let manifest = AndroidImageManifest {
            schema_version: 1,
            id: valid_id.clone(),
            display_name: format!("Offline Imported Android {version} ({valid_id})"),
            android_version: version,
            api_level: api,
            source_kind: ImageSourceKind::OfflineImported,
            edition: ImageEdition::Developer,
            supported_backends: vec!["aether_runtime".into(), "sdk_compatibility".into()],
            abis,
            arm64_bridge: NativeBridgeKind::None,
            arm32_bridge: NativeBridgeKind::None,
            min_kernel: "custom".into(),
            graphics_hal: "user-supplied".into(),
            default_graphics: GraphicsBackend::Auto,
            min_ram_mb: 1024,
            recommended_ram_mb: 2048,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: api >= 31,
            blocks_low_target_sdk_installs: api >= 34,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: if api >= 34 {
                SecuritySupportStatus::Active
            } else {
                SecuritySupportStatus::EndOfLife
            },
            download_url: None,
            oci_image_ref: None,
            sdk_package: None,
            sha256: Some(zip_hash.clone()),
            download_size_mb: (total_bytes / (1024 * 1024)) as u32,
            license: "User-supplied offline image".into(),
            compatibility_warnings: vec![],
        };

        let rec = InstalledImageRecord {
            manifest: manifest.clone(),
            install_dir: target_dir.clone(),
            verified_sha256: zip_hash,
            installed_bytes: total_bytes,
            installed_at: Utc::now(),
            read_only: true,
        };
        let mut records = self.list_installed()?;
        records.retain(|r| r.manifest.id != valid_id);
        records.push(rec.clone());
        // Persist catalog metadata BEFORE discarding the backup so metadata failure rolls back cleanly!
        if let Err(err) = self.save_installed(&records) {
            let _ = fs::remove_dir_all(&target_dir);
            if had_existing && backup_dir.exists() {
                let _ = fs::rename(&backup_dir, &target_dir);
            }
            return Err(err);
        }
        if had_existing && backup_dir.exists() {
            let _ = fs::remove_dir_all(&backup_dir);
        }
        self.manifests.insert(manifest.id.clone(), manifest);
        Ok(rec)
    }

    /// Remove an installed shared base image with root-confined deletion (never trusting
    /// arbitrary `install_dir` paths stored in JSON) and consistent in-memory cleanup.
    pub fn remove_installed(
        &mut self,
        image_id: &str,
        active_instance_base_ids: &[String],
    ) -> CatalogResult<()> {
        let valid_id = Self::validate_image_id(image_id)?;
        let refs = active_instance_base_ids
            .iter()
            .filter(|id| id.as_str() == valid_id)
            .count();
        if refs > 0 {
            return Err(CatalogError::ImageInUse {
                id: valid_id.to_string(),
                active_instances: refs,
            });
        }
        let mut records = self.list_installed()?;
        let Some(pos) = records.iter().position(|r| r.manifest.id == valid_id) else {
            return Err(CatalogError::NotFound(valid_id.to_string()));
        };
        let removed = records.remove(pos);

        // Compute deletion target strictly under canonical `store_dir`; NEVER trust JSON `install_dir`!
        let canonical_store = fs::canonicalize(&self.store_dir)?;
        let confined_target = canonical_store.join(valid_id);
        if let Ok(meta) = fs::symlink_metadata(&confined_target) {
            if is_symlink_or_reparse(&meta) {
                return Err(CatalogError::InvalidArchive(
                    "refusing to delete symlink or reparse point inside catalog store".into(),
                ));
            }
            let canonical_target = fs::canonicalize(&confined_target)?;
            if !canonical_target.starts_with(&canonical_store)
                || canonical_target == canonical_store
            {
                return Err(CatalogError::InvalidArchive(
                    "image directory escaped catalog root".into(),
                ));
            }
            fs::remove_dir_all(&canonical_target)?;
        }

        if removed.manifest.source_kind == ImageSourceKind::OfflineImported {
            self.manifests.remove(valid_id);
        }
        self.save_installed(&records)?;
        Ok(())
    }

    /// Return honest live availability for every manifest in the Android 9–16 catalog,
    /// strictly distinguishing locally installed images from downloadable official SDK images,
    /// source-build-only manifests, and experimental container images.
    pub fn live_catalog_views(
        &self,
        installed_aetheros_ids: &[String],
        installed_sdk_packages: &[String],
        downloadable_sdk_packages: &[String],
    ) -> CatalogResult<Vec<CatalogEntryView>> {
        let local_records = self.list_installed()?;
        let mut out = Vec::with_capacity(self.manifests.len());
        for m in self.manifests.values() {
            // Verify actual on-disk presence before trusting catalog JSON records (P1-08).
            let local_rec = local_records
                .iter()
                .find(|r| r.manifest.id == m.id && r.install_dir.join("system.img").is_file());
            // Exact ID match only: generic `aetheros-16` never falsely marks both Gaming and Lite installed.
            let aetheros_present = m.source_kind == ImageSourceKind::AetherOsSourceBuilt
                && installed_aetheros_ids
                    .iter()
                    .any(|id| id.eq_ignore_ascii_case(&m.id));
            let sdk_present = m
                .sdk_package
                .as_ref()
                .is_some_and(|pkg| installed_sdk_packages.iter().any(|p| p == pkg));
            let sdk_downloadable = m
                .sdk_package
                .as_ref()
                .is_some_and(|pkg| downloadable_sdk_packages.iter().any(|p| p == pkg));

            let (availability, installed, install_dir, installed_size_mb, note) = if let Some(rec) =
                local_rec
            {
                (
                    ImageAvailability::Installed,
                    true,
                    Some(rec.install_dir.clone()),
                    Some(rec.installed_bytes / (1024 * 1024)),
                    "Installed and verified on disk in local offline catalog store.".into(),
                )
            } else if aetheros_present {
                (
                    ImageAvailability::Installed,
                    true,
                    None,
                    Some(m.download_size_mb as u64),
                    "Installed locally in AetherOS runtime images directory.".into(),
                )
            } else if sdk_present {
                (
                    ImageAvailability::Installed,
                    true,
                    None,
                    Some(m.download_size_mb as u64),
                    "Installed locally via Android SDK Manager.".into(),
                )
            } else {
                match m.source_kind {
                        ImageSourceKind::GoogleSdkOfficial if sdk_downloadable => (
                            ImageAvailability::DownloadableOfficialSdk,
                            false,
                            None,
                            None,
                            format!(
                                "Not installed yet. Downloadable via Google SDK package `{}` (requires SDK compatibility backend).",
                                m.sdk_package.as_deref().unwrap_or("unknown")
                            ),
                        ),
                        ImageSourceKind::GoogleSdkOfficial => (
                            ImageAvailability::ManualSdkDownload,
                            false,
                            None,
                            None,
                            format!(
                                "Compatibility manifest only (`{}`). Not wired in one-click installer; install manually via `sdkmanager` or offline ZIP import.",
                                m.sdk_package.as_deref().unwrap_or("unknown")
                            ),
                        ),
                        ImageSourceKind::AetherOsSourceBuilt => (
                            ImageAvailability::RequiresSourceBuild,
                            false,
                            None,
                            None,
                            "Manifest ready; build from `aether-os` source or import an offline ZIP image.".into(),
                        ),
                        ImageSourceKind::RedroidContainer => (
                            ImageAvailability::ExperimentalContainer,
                            false,
                            None,
                            None,
                            format!(
                                "Experimental Linux/VM container (`{}`); requires host kernel `binderfs` and explicit opt-in.",
                                m.oci_image_ref.as_deref().unwrap_or("redroid")
                            ),
                        ),
                        ImageSourceKind::OfflineImported | ImageSourceKind::BlissOsReference => (
                            ImageAvailability::RequiresSourceBuild,
                            false,
                            None,
                            None,
                            "Offline/reference image archive not currently present on disk.".into(),
                        ),
                    }
            };

            out.push(CatalogEntryView {
                manifest: m.clone(),
                availability,
                installed,
                install_dir,
                installed_size_mb,
                availability_note: note,
            });
        }
        Ok(out)
    }

    /// Compare installed SHA-256 digests against updated manifest expectations to detect available updates.
    pub fn detect_updates(&self) -> CatalogResult<Vec<String>> {
        let installed = self.list_installed()?;
        let mut outdated = BTreeSet::new();
        for rec in installed {
            if let Some(m) = self.manifests.get(&rec.manifest.id) {
                if let Some(ref latest_sha) = m.sha256 {
                    if !latest_sha.eq_ignore_ascii_case(&rec.verified_sha256) {
                        outdated.insert(rec.manifest.id);
                    }
                }
            }
        }
        Ok(outdated.into_iter().collect())
    }
}

fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn join_safe_under(root: &Path, rel: &Path) -> CatalogResult<PathBuf> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                cur.push(part);
                if let Ok(meta) = fs::symlink_metadata(&cur) {
                    if is_symlink_or_reparse(&meta) {
                        return Err(CatalogError::InvalidArchive(
                            "symlink/reparse encountered inside staging".into(),
                        ));
                    }
                }
            }
            _ => {
                return Err(CatalogError::InvalidArchive(
                    "archive contains non-normal path component".into(),
                ));
            }
        }
    }
    Ok(cur)
}

fn parse_build_prop(path: &Path) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(txt) = fs::read_to_string(path) {
        for line in txt.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn catalog_covers_android_9_through_16_and_enforces_version_rules() {
        let tmp = tempdir().unwrap();
        let mgr = ImageCatalogManager::new(tmp.path().to_path_buf()).unwrap();

        for ver in ["9", "11", "12", "12L", "13", "14", "15", "16"] {
            assert!(
                mgr.list_manifests()
                    .iter()
                    .any(|m| m.android_version == ver),
                "missing manifest for Android {ver}"
            );
        }

        // Android 9 32-bit must clamp 4096 MB -> 3072 MB and warn about EOL
        let v9 = mgr
            .validate_launch("sdk-9-legacy-x86", "sdk_compatibility", 4096, 16384)
            .unwrap();
        assert!(v9.valid);
        assert_eq!(v9.effective_ram_mb, 3072);
        assert!(v9.warnings.iter().any(|w| w.contains("3072")));

        // Android 11 must advertise GLESDynamicVersion
        let v11 = mgr
            .validate_launch("sdk-11-play-legacy-arm32", "sdk_compatibility", 2048, 16384)
            .unwrap();
        assert!(v11.valid);
        assert!(v11
            .required_features
            .contains(&"GLESDynamicVersion".to_string()));

        // Wrong backend must be rejected
        let bad = mgr
            .validate_launch("aetheros-16-gaming", "redroid_container", 4096, 16384)
            .unwrap();
        assert!(!bad.valid);
    }

    #[test]
    fn offline_zip_import_integrity_verify_and_refcount_guarded_remove() {
        let tmp = tempdir().unwrap();
        let zip_path = tmp.path().join("custom-a13.zip");
        {
            let f = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("system.img", opts).unwrap();
            zw.write_all(b"fake-system-image-bytes").unwrap();
            zw.start_file("build.prop", opts).unwrap();
            zw.write_all(
                b"ro.build.version.release=13\nro.build.version.sdk=33\nro.product.cpu.abilist=x86_64,arm64-v8a,armeabi-v7a\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }

        let (sha, _) = ImageCatalogManager::verify_file_sha256("test", &zip_path, None).unwrap();
        let mut mgr = ImageCatalogManager::new(tmp.path().join("store")).unwrap();

        // Wrong checksum fails cleanly
        assert!(mgr
            .import_offline_zip("custom-a13", &zip_path, Some("0000"), &[])
            .is_err());

        // Invalid, uppercase (Windows case-collision), and reserved metadata filename IDs rejected
        assert!(mgr
            .import_offline_zip("custom/a13", &zip_path, Some(&sha), &[])
            .is_err());
        assert!(mgr
            .import_offline_zip("Custom-A13", &zip_path, Some(&sha), &[])
            .is_err());
        assert!(mgr
            .import_offline_zip("installed_catalog.json", &zip_path, Some(&sha), &[])
            .is_err());

        // Matching checksum imports and parses build.prop
        let rec = mgr
            .import_offline_zip("custom-a13", &zip_path, Some(&sha), &[])
            .unwrap();
        assert_eq!(rec.manifest.api_level, 33);
        assert!(rec.manifest.abis.contains(&"armeabi-v7a".to_string()));

        // Restarting ImageCatalogManager preserves offline-imported manifest!
        let mut mgr_reloaded = ImageCatalogManager::new(tmp.path().join("store")).unwrap();
        assert!(mgr_reloaded.get_manifest("custom-a13").is_ok());

        // Invalid replacement archive MUST preserve the existing installed image transactionally!
        let bad_zip = tmp.path().join("broken.zip");
        {
            let f = File::create(&bad_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("readme.txt", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"missing system.img").unwrap();
            zw.finish().unwrap();
        }
        assert!(mgr_reloaded
            .import_offline_zip("custom-a13", &bad_zip, None, &[])
            .is_err());
        assert!(tmp
            .path()
            .join("store")
            .join("custom-a13")
            .join("system.img")
            .is_file());

        // Replacing an active image is refused
        assert!(matches!(
            mgr_reloaded.import_offline_zip_checked(
                "custom-a13",
                &zip_path,
                Some(&sha),
                &["custom-a13".to_string()]
            ),
            Err(CatalogError::ImageInUse {
                active_instances: 1,
                ..
            })
        ));

        // Poisoning `install_dir` in installed_catalog.json MUST NOT delete outside catalog root!
        let outside_dir = tmp.path().join("do-not-delete");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("precious.txt"), b"keep").unwrap();
        let idx_path = tmp.path().join("store").join("installed_catalog.json");
        let mut idx_recs: Vec<InstalledImageRecord> =
            serde_json::from_str(&fs::read_to_string(&idx_path).unwrap()).unwrap();
        idx_recs[0].install_dir = outside_dir.clone();
        fs::write(&idx_path, serde_json::to_string_pretty(&idx_recs).unwrap()).unwrap();

        // Removal refused while referenced by an active instance
        assert!(matches!(
            mgr_reloaded.remove_installed("custom-a13", &["custom-a13".to_string()]),
            Err(CatalogError::ImageInUse {
                active_instances: 1,
                ..
            })
        ));
        // Removal deletes ONLY store/custom-a13, preserves outside_dir, and clears in-memory manifest!
        mgr_reloaded.remove_installed("custom-a13", &[]).unwrap();
        assert!(outside_dir.join("precious.txt").is_file());
        assert!(mgr_reloaded.list_installed().unwrap().is_empty());
        assert!(mgr_reloaded.get_manifest("custom-a13").is_err());
    }

    #[test]
    fn live_catalog_views_honestly_distinguish_installed_downloadable_source_and_experimental() {
        let tmp = tempdir().unwrap();
        let mgr = ImageCatalogManager::new(tmp.path().to_path_buf()).unwrap();
        let downloadable =
            vec!["system-images;android-35;google_apis_playstore_tablet;x86_64".to_string()];
        let views = mgr
            .live_catalog_views(&["aetheros-16-gaming".to_string()], &[], &downloadable)
            .unwrap();
        let a16 = views
            .iter()
            .find(|v| v.manifest.id == "aetheros-16-gaming")
            .unwrap();
        assert_eq!(a16.availability, ImageAvailability::Installed);
        assert!(a16.installed);

        let a16_lite = views
            .iter()
            .find(|v| v.manifest.id == "aetheros-16-lite")
            .unwrap();
        assert_eq!(
            a16_lite.availability,
            ImageAvailability::RequiresSourceBuild
        );
        assert!(!a16_lite.installed);

        let a15 = views
            .iter()
            .find(|v| v.manifest.id == "sdk-15-play-tablet")
            .unwrap();
        assert_eq!(a15.availability, ImageAvailability::DownloadableOfficialSdk);
        assert!(!a15.installed);

        let a11 = views
            .iter()
            .find(|v| v.manifest.id == "sdk-11-play-legacy-arm32")
            .unwrap();
        assert_eq!(a11.availability, ImageAvailability::ManualSdkDownload);
        assert!(!a11.installed);

        let rd = views
            .iter()
            .find(|v| v.manifest.id == "redroid-12-multilib")
            .unwrap();
        assert_eq!(rd.availability, ImageAvailability::ExperimentalContainer);
        assert!(!rd.installed);

        let views_empty = mgr.live_catalog_views(&[], &[], &[]).unwrap();
        let a16_missing = views_empty
            .iter()
            .find(|v| v.manifest.id == "aetheros-16-gaming")
            .unwrap();
        assert_eq!(
            a16_missing.availability,
            ImageAvailability::RequiresSourceBuild
        );
        assert!(!a16_missing.installed);
    }
}
