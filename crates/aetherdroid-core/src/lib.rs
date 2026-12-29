//! Core domain types, instance schemas, operating modes, and configuration for AetherDroid.

pub mod shm_fb;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),
    #[error("instance not found: {0}")]
    InstanceNotFound(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, CoreError>;

/// Pluggable hypervisor/runtime backend selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BackendKind {
    /// Automatically choose the best available backend (prefers independent `AetherRuntime`).
    #[default]
    Auto,
    /// Independent source-built Qt-free Aether Runtime (`aether-vm-x86_64.exe`, WHPX + gfxstream + virtio-balloon + direct SHM framebuffer).
    AetherRuntime,
    /// Experimental native Rust Windows Hypervisor Platform (`WinHvPlatform.dll`) VMM research crate (cannot boot Android).
    WhpxNative,
    /// Legacy SDK Compatibility Backend: Google's prebuilt Android SDK `emulator.exe` (opt-in / developer compatibility only).
    AospWhpx,
    /// Upstream generic QEMU with WHPX hardware acceleration + VirtIO + QMP + ADB.
    QemuWhpx,
    /// Experimental opt-in BSD-3-Clause `crosvm` with WHPX + VirtIO + `gfxstream` (licensing transition target).
    CrosvmWhpx,
    /// Linux KVM backend (reserved for future Linux portability).
    Kvm,
}

/// Configurable rendering backend with safe fallback support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GraphicsBackend {
    #[default]
    Auto,
    Vulkan,
    Direct3d11,
    Angle,
    OpenGlEs,
    SwiftShader,
}

/// Six intelligent operating modes addressing gaming, AFK, eco, and multi-instance density.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OperatingMode {
    Performance,
    #[default]
    Balanced,
    Eco,
    Afk,
    MultiInstance,
    Custom,
}

/// CPU scheduling affinity strategy for Intel P/E cores and AMD CCDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CpuAffinityPolicy {
    #[default]
    Auto,
    PerformanceCoresOnly,
    EfficiencyCoresOnly,
    SingleCcd,
    ExplicitMask(u64),
}

/// Runtime lifecycle state of an Android instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InstanceState {
    #[default]
    Stopped,
    Starting,
    Running,
    Paused,
    AfkHeadless,
    Stopping,
    Crashed,
    Recovering,
}

/// Hardware & display configuration for an instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayConfig {
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub fps_limit: u32,
    pub background_fps_limit: u32,
    pub vsync: bool,
    pub borderless_fullscreen: bool,
    pub headless: bool,
    pub render_scale: f32,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            dpi: 240,
            fps_limit: 60,
            background_fps_limit: 10,
            vsync: true,
            borderless_fullscreen: false,
            headless: false,
            render_scale: 1.0,
        }
    }
}

/// Virtual Android device identity profile (for app compatibility & testing).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceProfile {
    pub manufacturer: String,
    pub model: String,
    pub brand: String,
    pub board: String,
    pub android_version: String,
    pub api_level: u32,
    pub abi_list: Vec<String>,
}

impl Default for DeviceProfile {
    fn default() -> Self {
        Self {
            manufacturer: "AetherDroid".to_string(),
            model: "AetherPad Pro".to_string(),
            brand: "aetherdroid".to_string(),
            board: "aether_x86_64".to_string(),
            android_version: "14".to_string(),
            api_level: 34,
            abi_list: vec![
                "x86_64".to_string(),
                "x86".to_string(),
                "arm64-v8a".to_string(),
                "armeabi-v7a".to_string(),
            ],
        }
    }
}

/// Network and ADB isolation settings (secure loopback-only defaults).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    pub adb_enabled: bool,
    pub adb_bind_address: String,
    pub adb_host_port: u16,
    pub internet_enabled: bool,
    pub isolated_lan: bool,
    pub proxy_url: Option<String>,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            adb_enabled: true,
            adb_bind_address: "127.0.0.1".to_string(),
            adb_host_port: 5555,
            internet_enabled: true,
            isolated_lan: true,
            proxy_url: None,
        }
    }
}

/// AFK and long-duration unattended reliability policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AfkPolicy {
    pub headless_when_minimized: bool,
    pub background_fps: u32,
    pub suspend_audio: bool,
    pub dynamic_cpu_throttle_percent: u8,
    pub memory_trim_interval_secs: u64,
    pub health_check_interval_secs: u64,
    pub auto_recover_on_crash: bool,
    pub max_recovery_attempts: u32,
    pub recovery_backoff_secs: u64,
    pub webhook_on_failure: Option<String>,
}

impl Default for AfkPolicy {
    fn default() -> Self {
        Self {
            headless_when_minimized: true,
            background_fps: 5,
            suspend_audio: true,
            dynamic_cpu_throttle_percent: 35,
            memory_trim_interval_secs: 60,
            health_check_interval_secs: 15,
            auto_recover_on_crash: true,
            max_recovery_attempts: 5,
            recovery_backoff_secs: 10,
            webhook_on_failure: None,
        }
    }
}

/// Explicit shared-folder permission entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedFolderGrant {
    pub name: String,
    pub host_path: PathBuf,
    pub guest_mount: String,
    pub writable: bool,
}

/// Full configuration for a single Android emulator instance.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceConfig {
    pub id: Uuid,
    pub name: String,
    pub group: Option<String>,
    pub tags: Vec<String>,
    pub backend: BackendKind,
    pub image_id: String,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub disk_size_gb: u32,
    pub encrypted_storage: bool,
    pub graphics: GraphicsBackend,
    pub mode: OperatingMode,
    pub cpu_affinity: CpuAffinityPolicy,
    pub display: DisplayConfig,
    pub device: DeviceProfile,
    pub network: NetworkConfig,
    pub afk: AfkPolicy,
    pub root_enabled: bool,
    pub audio_enabled: bool,
    pub clipboard_sync: bool,
    pub camera_passthrough: bool,
    pub microphone_passthrough: bool,
    #[serde(default)]
    pub quickboot_enabled: bool,
    pub virtual_gps: Option<(f64, f64)>,
    pub shared_folders: Vec<SharedFolderGrant>,
    pub system_properties: BTreeMap<String, String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl InstanceConfig {
    pub fn new(name: impl Into<String>, image_id: impl Into<String>, adb_port: u16) -> Self {
        let now = Utc::now();
        let net = NetworkConfig {
            adb_host_port: adb_port,
            ..Default::default()
        };
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            group: None,
            tags: Vec::new(),
            backend: BackendKind::Auto,
            image_id: image_id.into(),
            vcpus: 4,
            ram_mb: 4096,
            disk_size_gb: 32,
            encrypted_storage: false,
            graphics: GraphicsBackend::Auto,
            mode: OperatingMode::Balanced,
            cpu_affinity: CpuAffinityPolicy::Auto,
            display: DisplayConfig::default(),
            device: DeviceProfile::default(),
            network: net,
            afk: AfkPolicy::default(),
            root_enabled: false, // Secure default: root OFF
            audio_enabled: true,
            clipboard_sync: true,
            camera_passthrough: false,
            microphone_passthrough: false,
            quickboot_enabled: false,
            virtual_gps: None,
            shared_folders: Vec::new(),
            system_properties: BTreeMap::new(),
            created_at: now,
            updated_at: now,
        }
    }

    /// Apply preset tuning for a selected operating mode without locking custom overrides.
    pub fn apply_mode_preset(&mut self, mode: OperatingMode) {
        self.mode = mode;
        match mode {
            OperatingMode::Performance => {
                self.display.fps_limit = 120;
                self.display.background_fps_limit = 60;
                self.display.headless = false;
                self.cpu_affinity = CpuAffinityPolicy::PerformanceCoresOnly;
                self.audio_enabled = true;
            }
            OperatingMode::Balanced => {
                self.display.fps_limit = 60;
                self.display.background_fps_limit = 15;
                self.display.headless = false;
                self.cpu_affinity = CpuAffinityPolicy::Auto;
                self.audio_enabled = true;
            }
            OperatingMode::Eco => {
                self.display.fps_limit = 30;
                self.display.background_fps_limit = 5;
                self.cpu_affinity = CpuAffinityPolicy::EfficiencyCoresOnly;
            }
            OperatingMode::Afk => {
                self.display.fps_limit = 15;
                self.display.background_fps_limit = self.afk.background_fps.max(1);
                self.display.headless = self.afk.headless_when_minimized;
                self.audio_enabled = !self.afk.suspend_audio;
                self.cpu_affinity = CpuAffinityPolicy::EfficiencyCoresOnly;
            }
            OperatingMode::MultiInstance => {
                self.vcpus = self.vcpus.clamp(1, 2);
                self.ram_mb = self.ram_mb.clamp(1024, 2048);
                self.display.fps_limit = 30;
                self.display.background_fps_limit = 5;
                self.audio_enabled = false;
            }
            OperatingMode::Custom => {}
        }
        self.updated_at = Utc::now();
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(CoreError::InvalidConfig(
                "instance name cannot be empty".into(),
            ));
        }
        if self.vcpus == 0 || self.vcpus > 64 {
            return Err(CoreError::InvalidConfig(format!(
                "vcpus must be in 1..=64, got {}",
                self.vcpus
            )));
        }
        if self.ram_mb < 256 || self.ram_mb > 65536 {
            return Err(CoreError::InvalidConfig(format!(
                "ram_mb must be in 256..=65536, got {}",
                self.ram_mb
            )));
        }
        if self.display.width < 320 || self.display.height < 320 {
            return Err(CoreError::InvalidConfig(
                "display resolution must be at least 320x320".into(),
            ));
        }
        if self.display.fps_limit == 0 || self.display.fps_limit > 360 {
            return Err(CoreError::InvalidConfig(
                "fps_limit must be in 1..=360".into(),
            ));
        }
        if self.network.adb_host_port < 1024 {
            return Err(CoreError::InvalidConfig(
                "adb_host_port must be >= 1024".into(),
            ));
        }
        Ok(())
    }
}

/// Concrete, independently measurable operating profile targets (Gaming / Balanced / Eco / AFK).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OperatingProfileSpec {
    pub id: &'static str,
    pub mode: OperatingMode,
    pub label: &'static str,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub fps_limit: u32,
    pub background_fps_limit: u32,
    pub audio_enabled: bool,
    pub headless: bool,
    pub vm_heap_mb: u32,
    pub sdcard_mb: u32,
    pub estimated_host_runtime_overhead_mb: u32,
    pub estimated_host_private_commit_mb: u32,
    pub notes: &'static str,
}

impl OperatingProfileSpec {
    pub fn catalog() -> Vec<Self> {
        vec![
            Self {
                id: "gaming",
                mode: OperatingMode::Performance,
                label: "Gaming",
                vcpus: 4,
                ram_mb: 4096,
                width: 1920,
                height: 1080,
                dpi: 320,
                fps_limit: 120,
                background_fps_limit: 60,
                audio_enabled: true,
                headless: false,
                vm_heap_mb: 512,
                sdcard_mb: 512,
                estimated_host_runtime_overhead_mb: 1150,
                estimated_host_private_commit_mb: 5246,
                notes: "Full 1080p60-120 hardware GPU gaming on P-cores with audio enabled.",
            },
            Self {
                id: "balanced",
                mode: OperatingMode::Balanced,
                label: "Balanced",
                vcpus: 4,
                ram_mb: 3072,
                width: 1280,
                height: 720,
                dpi: 240,
                fps_limit: 60,
                background_fps_limit: 15,
                audio_enabled: true,
                headless: false,
                vm_heap_mb: 384,
                sdcard_mb: 512,
                estimated_host_runtime_overhead_mb: 1050,
                estimated_host_private_commit_mb: 4122,
                notes: "Everyday Android gaming & general apps at 720p60 with balanced commit footprint.",
            },
            Self {
                id: "eco",
                mode: OperatingMode::Eco,
                label: "Eco",
                vcpus: 2,
                ram_mb: 2048,
                width: 1280,
                height: 720,
                dpi: 240,
                fps_limit: 30,
                background_fps_limit: 5,
                audio_enabled: true,
                headless: false,
                vm_heap_mb: 256,
                sdcard_mb: 256,
                estimated_host_runtime_overhead_mb: 900,
                estimated_host_private_commit_mb: 2948,
                notes: "Lower-power 720p30 on E-cores with reduced VM heap and sdcard footprint.",
            },
            Self {
                id: "afk",
                mode: OperatingMode::Afk,
                label: "AFK",
                vcpus: 2,
                ram_mb: 1536,
                width: 960,
                height: 540,
                dpi: 180,
                fps_limit: 15,
                background_fps_limit: 5,
                audio_enabled: false,
                headless: true,
                vm_heap_mb: 192,
                sdcard_mb: 128,
                estimated_host_runtime_overhead_mb: 750,
                estimated_host_private_commit_mb: 2286,
                notes: "Headless multi-instance AFK with right-sized SHM, disabled audio/camera/Quickboot staging, and E-core pinning.",
            },
        ]
    }
}

/// Live runtime telemetry for a running instance.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstanceMetrics {
    pub pid: Option<u32>,
    pub state: InstanceState,
    pub cpu_percent: f32,
    /// Host OS Resident Working Set (MB). Trimmed by EmptyWorkingSet; NOT equivalent to Private Commit.
    pub ram_rss_mb: f64,
    /// Host OS Private Committed Memory (`PROCESS_MEMORY_COUNTERS_EX.PrivateUsage`, MB) — true commit charge.
    /// `None` when OS private-commit telemetry is unavailable (never fabricated from virtual address space).
    #[serde(default)]
    pub private_commit_mb: Option<f64>,
    pub disk_overlay_mb: f64,
    pub current_fps: f32,
    pub frame_time_ms_p99: f32,
    pub uptime_secs: u64,
    pub recovery_count: u32,
    pub last_boot_ms: Option<u64>,
}

/// Registered Android system image metadata (separated from host app binaries).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SystemImage {
    pub id: String,
    pub name: String,
    pub android_version: String,
    pub api_level: u32,
    pub arch: String,
    pub kernel_path: Option<PathBuf>,
    pub initrd_path: Option<PathBuf>,
    pub disk_path: PathBuf,
    pub sha256: String,
    pub size_bytes: u64,
    pub license: String,
    pub read_only: bool,
}

/// Point-in-time CoW snapshot metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotRecord {
    pub id: Uuid,
    pub instance_id: Uuid,
    pub name: String,
    pub created_at: DateTime<Utc>,
    pub overlay_path: PathBuf,
    pub size_bytes: u64,
}

/// Global AetherDroid platform configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GlobalConfig {
    pub data_dir: PathBuf,
    pub images_dir: PathBuf,
    pub instances_dir: PathBuf,
    pub daemon_bind: String,
    pub daemon_port: u16,
    pub telemetry_enabled: bool,
    pub theme: String,
    pub accent_color: String,
    pub compact_ui: bool,
    pub keep_running_on_ui_close: bool,
    pub host_reserved_ram_mb: u32,
    pub host_reserved_cores: u32,
}

impl GlobalConfig {
    pub fn default_for_dir(base: &Path) -> Self {
        Self {
            data_dir: base.to_path_buf(),
            images_dir: base.join("images"),
            instances_dir: base.join("instances"),
            daemon_bind: "127.0.0.1".to_string(),
            daemon_port: 47290,
            telemetry_enabled: false, // Strict privacy default
            theme: "dark".to_string(),
            accent_color: "#38bdf8".to_string(),
            compact_ui: false,
            keep_running_on_ui_close: true,
            host_reserved_ram_mb: 4096,
            host_reserved_cores: 2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_defaults_are_secure_and_valid() {
        let cfg = InstanceConfig::new("gaming-main", "android-14-x86_64", 5555);
        assert!(!cfg.root_enabled);
        assert_eq!(cfg.network.adb_bind_address, "127.0.0.1");
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn mode_presets_update_resource_targets() {
        let mut cfg = InstanceConfig::new("afk-farm-1", "android-14-x86_64", 5557);
        cfg.apply_mode_preset(OperatingMode::Afk);
        assert_eq!(cfg.mode, OperatingMode::Afk);
        assert!(cfg.display.headless);
        assert!(!cfg.audio_enabled);
        assert_eq!(cfg.cpu_affinity, CpuAffinityPolicy::EfficiencyCoresOnly);

        cfg.apply_mode_preset(OperatingMode::Performance);
        assert_eq!(cfg.display.fps_limit, 120);
        assert_eq!(cfg.cpu_affinity, CpuAffinityPolicy::PerformanceCoresOnly);
    }

    #[test]
    fn validation_rejects_bad_limits() {
        let mut cfg = InstanceConfig::new("bad", "img", 5555);
        cfg.vcpus = 0;
        assert!(cfg.validate().is_err());
        cfg.vcpus = 2;
        cfg.ram_mb = 64;
        assert!(cfg.validate().is_err());
    }
}
