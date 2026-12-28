//! Backend-agnostic integration contracts for the AetherDroid ecosystem.
//!
//! Defines the nine core interoperability boundaries so gaming features, AI automation,
//! multi-version Android image management, container backends, launcher integration,
//! and remote streaming operate cleanly across:
//! - Independent source-built **Aether Runtime** (`aether-vm-x86_64` + Win32 SHM + AetherOS 16)
//! - Official **SDK Compatibility** backend (`emulator.exe` + gRPC `MMAP`)
//! - Optional experimental **ReDroid** Linux/VM container backend
//! - Future KVM / Android versions and deterministic in-memory test doubles.

pub mod remote;
pub use remote::AdaptiveRemoteProvider;

use aetherdroid_core::{
    CpuAffinityPolicy, GraphicsBackend, InstanceConfig, InstanceState, OperatingMode,
};
use aetherdroid_link::StreamQualityProfile;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum ContractError {
    #[error("backend unavailable: {0}")]
    Unavailable(String),
    #[error("unsupported capability: {0}")]
    Unsupported(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("instance not found: {0}")]
    InstanceNotFound(Uuid),
    #[error("operation timed out: {0}")]
    Timeout(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("internal provider error: {0}")]
    Internal(String),
}

pub type ContractResult<T> = std::result::Result<T, ContractError>;

// ============================================================================
// 1. RuntimeCapabilities & RuntimeBackend
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccelerationKind {
    Whpx,
    Kvm,
    LinuxContainer,
    SoftwareTcg,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeBridgeKind {
    None,
    DigitalisBerberisArm64,
    GoogleSdkNdkTranslation,
    QemuUserMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameTransportKind {
    /// Hardened quad-buffered Win32 Named Shared Memory v2 (`Local\AetherDroidFB_<port>_<nonce>`).
    Win32ShmRing,
    /// gRPC `EmulatorController` `ImageTransport::MMAP` shared-memory stream.
    GrpcMmap,
    /// Persistent guest virtual-display video stream (e.g., scrcpy/WebRTC).
    GuestVideoStream,
    /// Loopback ADB `exec-out screencap -p` fallback.
    AdbScreencap,
}

/// Machine-readable capability matrix advertised by every `RuntimeBackend`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCapabilities {
    pub backend_id: String,
    pub display_name: String,
    pub acceleration: AccelerationKind,
    pub supported_abis: Vec<String>,
    pub arm64_bridge: NativeBridgeKind,
    pub arm32_bridge: NativeBridgeKind,
    pub supports_vulkan: bool,
    pub supports_gles32: bool,
    pub supports_angle: bool,
    pub supports_virtio_balloon: bool,
    pub supports_qcow2_snapshots: bool,
    pub supports_overlayfs: bool,
    pub supports_quick_boot: bool,
    pub preferred_frame_transport: FrameTransportKind,
    pub shm_version: u32,
    pub max_touch_slots: u8,
    pub supports_persistent_grpc_input: bool,
    pub requires_privileged_container: bool,
    pub process_license: String,
}

impl RuntimeCapabilities {
    /// Reference capabilities for the independent source-built Qt-free Aether Runtime + AetherOS 16.
    pub fn aether_runtime_default() -> Self {
        Self {
            backend_id: "aether_runtime".into(),
            display_name: "Aether Runtime (Source-Built Qt-Free WHPX)".into(),
            acceleration: AccelerationKind::Whpx,
            supported_abis: vec!["x86_64".into(), "arm64-v8a".into()],
            arm64_bridge: NativeBridgeKind::DigitalisBerberisArm64,
            arm32_bridge: NativeBridgeKind::None,
            supports_vulkan: true,
            supports_gles32: true,
            supports_angle: true,
            supports_virtio_balloon: true,
            supports_qcow2_snapshots: true,
            supports_overlayfs: false,
            supports_quick_boot: true,
            preferred_frame_transport: FrameTransportKind::Win32ShmRing,
            shm_version: aetherdroid_core::shm_fb::AETHER_SHM_VERSION,
            max_touch_slots: 10,
            supports_persistent_grpc_input: true,
            requires_privileged_container: false,
            process_license: "GPL-2.0-only (isolated worker process via IPC)".into(),
        }
    }

    /// Reference capabilities for the explicit Google Android SDK Compatibility backend.
    pub fn sdk_compatibility_default() -> Self {
        Self {
            backend_id: "sdk_compatibility".into(),
            display_name: "Google Android SDK Compatibility (WHPX)".into(),
            acceleration: AccelerationKind::Whpx,
            supported_abis: vec![
                "x86_64".into(),
                "x86".into(),
                "arm64-v8a".into(),
                "armeabi-v7a".into(),
            ],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            supports_vulkan: true,
            supports_gles32: true,
            supports_angle: true,
            supports_virtio_balloon: false,
            supports_qcow2_snapshots: true,
            supports_overlayfs: false,
            supports_quick_boot: true,
            preferred_frame_transport: FrameTransportKind::GrpcMmap,
            shm_version: 0,
            max_touch_slots: 10,
            supports_persistent_grpc_input: true,
            requires_privileged_container: false,
            process_license: "Google Android SDK License (user-downloaded)".into(),
        }
    }

    /// Reference capabilities for the optional experimental ReDroid Linux container backend.
    pub fn redroid_container_default() -> Self {
        Self {
            backend_id: "redroid_container".into(),
            display_name: "ReDroid Experimental Container Backend (Linux/VM)".into(),
            acceleration: AccelerationKind::LinuxContainer,
            supported_abis: vec![
                "x86_64".into(),
                "x86".into(),
                "arm64-v8a".into(),
                "armeabi-v7a".into(),
            ],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            supports_vulkan: true,
            supports_gles32: true,
            supports_angle: false,
            supports_virtio_balloon: false,
            supports_qcow2_snapshots: false,
            supports_overlayfs: true,
            supports_quick_boot: false,
            preferred_frame_transport: FrameTransportKind::GuestVideoStream,
            shm_version: 0,
            max_touch_slots: 10,
            supports_persistent_grpc_input: false,
            requires_privileged_container: true,
            process_license: "Apache-2.0 (userspace) / GPL-2.0 (Linux binderfs)".into(),
        }
    }

    pub fn supports_abi(&self, abi: &str) -> bool {
        self.supported_abis.iter().any(|a| a == abi)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendInstanceHandle {
    pub instance_id: Uuid,
    pub backend_id: String,
    pub runtime_ref: String, // PID string, container ID, or handle tag
    pub adb_serial: Option<String>,
    pub grpc_port: Option<u16>,
    pub shm_mapping: Option<String>,
    pub state: InstanceState,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendHealth {
    pub instance_id: Uuid,
    pub state: InstanceState,
    pub boot_completed: bool,
    pub cpu_percent: f32,
    pub ram_rss_mb: f64,
    pub uptime_secs: u64,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendLaunchSpec {
    pub config: InstanceConfig,
    pub manifest: AndroidImageManifest,
    pub instance_dir: PathBuf,
    pub extra_features: Vec<String>,
}

/// Primary lifecycle contract implemented by every emulator/container runtime backend.
pub trait RuntimeBackend: Send + Sync {
    fn id(&self) -> &'static str;
    fn capabilities(&self) -> RuntimeCapabilities;
    fn is_available(&self) -> bool;
    fn launch(&self, spec: &BackendLaunchSpec) -> ContractResult<BackendInstanceHandle>;
    fn stop(&self, instance_id: Uuid) -> ContractResult<()>;
    fn health(&self, instance_id: Uuid) -> ContractResult<BackendHealth>;
    fn list_running(&self) -> Vec<BackendInstanceHandle>;
}

// ============================================================================
// 2. AndroidImageManifest (Multi-Version Compatibility Contract)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSourceKind {
    AetherOsSourceBuilt,
    GoogleSdkOfficial,
    RedroidContainer,
    BlissOsReference,
    OfflineImported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageEdition {
    Gaming,
    Lite,
    Developer,
    Legacy,
    Container,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GmsStatus {
    NoneCleanRoom,
    UserDownloadedPlayStore,
    UserDownloadedGoogleApis,
    UserInstalledMicroG,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecuritySupportStatus {
    Active,
    SecurityPatchesOnly,
    EndOfLife,
}

/// Declarative version-specific manifest describing an Android guest image across all backends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AndroidImageManifest {
    pub schema_version: u32,
    pub id: String,
    pub display_name: String,
    pub android_version: String,
    pub api_level: u32,
    pub source_kind: ImageSourceKind,
    pub edition: ImageEdition,
    pub supported_backends: Vec<String>,
    pub abis: Vec<String>,
    pub arm64_bridge: NativeBridgeKind,
    pub arm32_bridge: NativeBridgeKind,
    pub min_kernel: String,
    pub graphics_hal: String,
    pub default_graphics: GraphicsBackend,
    pub min_ram_mb: u32,
    pub recommended_ram_mb: u32,
    pub max_ram_mb: Option<u32>,
    pub required_runtime_features: Vec<String>,
    pub requires_icc_profile_for_sim: bool,
    pub blocks_low_target_sdk_installs: bool,
    pub gms_status: GmsStatus,
    pub security_status: SecuritySupportStatus,
    pub download_url: Option<String>,
    pub oci_image_ref: Option<String>,
    pub sdk_package: Option<String>,
    pub sha256: Option<String>,
    pub download_size_mb: u32,
    pub license: String,
    pub compatibility_warnings: Vec<String>,
}

// ============================================================================
// 3. InputProvider
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Down,
    Move,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MultiTouchPoint {
    pub pointer_id: u8,
    pub x: i32,
    pub y: i32,
    pub pressure: u16,
    pub phase: TouchPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SensorTilt {
    /// Lateral tilt in `[-1.0, 1.0]`.
    pub roll: f32,
    /// Longitudinal tilt in `[-1.0, 1.0]`.
    pub pitch: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButtonKind {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputCommand {
    TouchBatch {
        points: Vec<MultiTouchPoint>,
    },
    Swipe {
        x1: i32,
        y1: i32,
        x2: i32,
        y2: i32,
        duration_ms: u32,
    },
    Key {
        keycode: u32,
        down: bool,
    },
    TypeText {
        text: String,
    },
    MouseMove {
        x: i32,
        y: i32,
    },
    MouseClick {
        x: i32,
        y: i32,
        button: MouseButtonKind,
        down: bool,
    },
    MouseScroll {
        x: i32,
        y: i32,
        delta_x: i32,
        delta_y: i32,
    },
    Tilt(SensorTilt),
    ReleaseAll,
}

/// Backend-agnostic input delivery seam (gRPC, virtio-input, scrcpy control socket, or ADB).
pub trait InputProvider: Send + Sync {
    fn send_input(&self, instance_id: Uuid, cmd: InputCommand) -> ContractResult<()>;
    fn release_all(&self, instance_id: Uuid) -> ContractResult<()> {
        self.send_input(instance_id, InputCommand::ReleaseAll)
    }
}

// ============================================================================
// 4. DisplayProvider
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    Rgba8888,
    Bgra8888,
    Rgb888,
    PngEncoded,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayFrame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub sequence: u64,
    pub timestamp_us: u64,
    pub transport: FrameTransportKind,
    pub data: Vec<u8>,
}

/// Frame acquisition seam compatible with Win32 SHM (`AetherShmReader`), gRPC `MMAP`, and ADB screencap.
pub trait DisplayProvider: Send + Sync {
    fn capture_frame(&self, instance_id: Uuid) -> ContractResult<DisplayFrame>;
    fn viewport_dimensions(&self, instance_id: Uuid) -> ContractResult<(u32, u32)>;
}

// ============================================================================
// 5. AutomationProvider & GuestIntegrationProvider
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiBounds {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl UiBounds {
    /// Overflow-safe midpoint calculation using `i64` arithmetic.
    pub fn center(&self) -> (i32, i32) {
        let cx = ((self.left as i64) + (self.right as i64)) / 2;
        let cy = ((self.top as i64) + (self.bottom as i64)) / 2;
        (cx as i32, cy as i32)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiNode {
    pub text: String,
    pub content_desc: String,
    pub resource_id: String,
    pub class_name: String,
    pub package_name: String,
    pub clickable: bool,
    pub enabled: bool,
    pub focused: bool,
    pub bounds: UiBounds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppHealthStatus {
    RunningForeground,
    RunningBackground,
    Stopped,
    Crashed,
    NotResponding,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppHealthReport {
    pub package_name: String,
    pub status: AppHealthStatus,
    pub pid: Option<u32>,
    pub crash_signal: Option<String>,
    pub checked_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledAppInfo {
    pub package_name: String,
    pub label: Option<String>,
    pub is_system: bool,
    pub version_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuestNotification {
    pub package_name: String,
    pub app_label: String,
    pub title: String,
    pub text: String,
    pub posted_at_ms: i64,
}

/// Contract for authorized automation inspection & recovery operations.
pub trait AutomationProvider: Send + Sync {
    fn dump_accessibility_xml(&self, instance_id: Uuid) -> ContractResult<String>;
    fn check_app_health(
        &self,
        instance_id: Uuid,
        package_name: &str,
    ) -> ContractResult<AppHealthReport>;
    fn restart_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()>;
}

/// Contract for Android guest OS integration (packages, launcher, clipboard, notifications).
pub trait GuestIntegrationProvider: Send + Sync {
    fn list_apps(&self, instance_id: Uuid) -> ContractResult<Vec<InstalledAppInfo>>;
    fn install_apk(&self, instance_id: Uuid, apk_path: &Path) -> ContractResult<String>;
    fn launch_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()>;
    fn stop_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()>;
    fn foreground_app(&self, instance_id: Uuid) -> ContractResult<Option<String>>;
    fn set_clipboard(&self, instance_id: Uuid, text: &str) -> ContractResult<()>;
    fn poll_notifications(&self, instance_id: Uuid) -> ContractResult<Vec<GuestNotification>>;
}

// ============================================================================
// 6. ResourceGovernor
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernorPolicy {
    pub mode: OperatingMode,
    pub affinity: CpuAffinityPolicy,
    pub fps_cap: u32,
    pub background_fps_cap: u32,
    pub trim_working_set: bool,
    pub balloon_reclaim_mb: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernorAppliedState {
    pub instance_id: Uuid,
    pub pid: Option<u32>,
    pub priority_applied: bool,
    pub affinity_mask: u64,
    pub working_set_trimmed: bool,
}

pub trait ResourceGovernor: Send + Sync {
    fn apply_policy(
        &self,
        instance_id: Uuid,
        pid: u32,
        policy: &GovernorPolicy,
    ) -> ContractResult<GovernorAppliedState>;
    fn request_memory_reclaim(&self, instance_id: Uuid, pid: u32) -> ContractResult<bool>;
}

// ============================================================================
// 7. RemoteSessionProvider
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionTrack {
    VideoH264,
    VideoHevc,
    AudioOpus48kStereo,
    ControlChannel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "target", rename_all = "snake_case")]
pub enum RemoteTarget {
    AndroidInstance {
        instance_id: Uuid,
    },
    HostDesktop {
        monitor_index: u32,
    },
    MultiInstanceGrid {
        instance_ids: Vec<Uuid>,
        tile_fps: u32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteSessionHandle {
    pub session_id: Uuid,
    pub target: RemoteTarget,
    pub tracks: Vec<SessionTrack>,
    pub active_profile: StreamQualityProfile,
    pub started_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum RemoteControlCommand {
    RequestIdr,
    InvalidateRefFrames {
        first_frame: u32,
        last_frame: u32,
    },
    LossStats {
        rtt_ms: u32,
        loss_ratio: f32,
        decode_ms: f32,
    },
    SetBitrate {
        kbps: u32,
    },
    Pointer {
        x_norm: f32,
        y_norm: f32,
        buttons: u32,
    },
    Key {
        scancode: u32,
        down: bool,
    },
    Gamepad {
        controller_id: u8,
        buttons: u16,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u8,
        rt: u8,
    },
}

pub trait RemoteSessionProvider: Send + Sync {
    fn provider_id(&self) -> &'static str;
    fn supported_tracks(&self) -> Vec<SessionTrack>;
    fn start_session(
        &self,
        target: RemoteTarget,
        initial_profile: StreamQualityProfile,
    ) -> ContractResult<RemoteSessionHandle>;
    fn send_control(&self, session_id: Uuid, cmd: RemoteControlCommand) -> ContractResult<()>;
    fn stop_session(&self, session_id: Uuid) -> ContractResult<()>;
}

// ============================================================================
// 8. Deterministic In-Memory Mock Harness (for Cross-Crate Tests)
// ============================================================================

#[derive(Debug, Default)]
struct MockState {
    running: BTreeMap<Uuid, BackendInstanceHandle>,
    inputs: Vec<(Uuid, InputCommand)>,
    apps: BTreeMap<Uuid, Vec<InstalledAppInfo>>,
    foreground: BTreeMap<Uuid, String>,
    health_overrides: BTreeMap<(Uuid, String), AppHealthStatus>,
    xml_tree: BTreeMap<Uuid, String>,
    frames: BTreeMap<Uuid, DisplayFrame>,
    clipboard: BTreeMap<Uuid, String>,
    notifications: BTreeMap<Uuid, Vec<GuestNotification>>,
}

/// Deterministic in-memory test double implementing all core runtime/guest/input/display/automation traits.
pub struct MockRuntimeHarness {
    state: Mutex<MockState>,
}

impl Default for MockRuntimeHarness {
    fn default() -> Self {
        Self::new()
    }
}

impl MockRuntimeHarness {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MockState::default()),
        }
    }

    pub fn seed_instance(&self, id: Uuid, serial: &str, width: u32, height: u32) {
        let mut s = self.state.lock();
        s.running.insert(
            id,
            BackendInstanceHandle {
                instance_id: id,
                backend_id: "mock_runtime".into(),
                runtime_ref: format!("mock-pid-{}", serial),
                adb_serial: Some(serial.into()),
                grpc_port: Some(8554),
                shm_mapping: Some(format!("Local\\AetherDroidFB_Mock_{id}")),
                state: InstanceState::Running,
                started_at: Utc::now(),
            },
        );
        s.apps.insert(
            id,
            vec![
                InstalledAppInfo {
                    package_name: "dev.aetherdroid.home".into(),
                    label: Some("Aether Home".into()),
                    is_system: true,
                    version_name: Some("0.9.0".into()),
                },
                InstalledAppInfo {
                    package_name: "com.example.game".into(),
                    label: Some("Sample Game".into()),
                    is_system: false,
                    version_name: Some("1.2.0".into()),
                },
            ],
        );
        s.foreground.insert(id, "dev.aetherdroid.home".into());
        let mut pixels = vec![32u8; (width * height * 4) as usize];
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
        s.frames.insert(
            id,
            DisplayFrame {
                width,
                height,
                format: PixelFormat::Rgba8888,
                sequence: 1,
                timestamp_us: 1000,
                transport: FrameTransportKind::Win32ShmRing,
                data: pixels,
            },
        );
        s.xml_tree.insert(
            id,
            r#"<hierarchy rotation="0"><node index="0" text="Play Game" resource-id="com.example.game:id/play_btn" class="android.widget.Button" package="com.example.game" content-desc="Start playing" clickable="true" enabled="true" focused="false" bounds="[440,300][840,420]" /><node index="1" text="Settings" resource-id="dev.aetherdroid.home:id/settings" class="android.widget.ImageButton" package="dev.aetherdroid.home" content-desc="Settings" clickable="true" enabled="true" focused="false" bounds="[1160,24][1256,88]" /></hierarchy>"#.into(),
        );
    }

    pub fn set_frame(&self, id: Uuid, frame: DisplayFrame) {
        self.state.lock().frames.insert(id, frame);
    }

    pub fn set_accessibility_xml(&self, id: Uuid, xml: String) {
        self.state.lock().xml_tree.insert(id, xml);
    }

    pub fn set_app_health(&self, id: Uuid, package: &str, status: AppHealthStatus) {
        self.state
            .lock()
            .health_overrides
            .insert((id, package.to_string()), status);
    }

    pub fn recorded_inputs(&self) -> Vec<(Uuid, InputCommand)> {
        self.state.lock().inputs.clone()
    }

    pub fn clear_inputs(&self) {
        self.state.lock().inputs.clear();
    }
}

impl RuntimeBackend for MockRuntimeHarness {
    fn id(&self) -> &'static str {
        "mock_runtime"
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::aether_runtime_default()
    }

    fn is_available(&self) -> bool {
        true
    }

    fn launch(&self, spec: &BackendLaunchSpec) -> ContractResult<BackendInstanceHandle> {
        self.seed_instance(
            spec.config.id,
            &format!("emulator-{}", spec.config.network.adb_host_port),
            spec.config.display.width,
            spec.config.display.height,
        );
        self.state
            .lock()
            .running
            .get(&spec.config.id)
            .cloned()
            .ok_or(ContractError::InstanceNotFound(spec.config.id))
    }

    fn stop(&self, instance_id: Uuid) -> ContractResult<()> {
        self.state
            .lock()
            .running
            .remove(&instance_id)
            .map(|_| ())
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }

    fn health(&self, instance_id: Uuid) -> ContractResult<BackendHealth> {
        let s = self.state.lock();
        let h = s
            .running
            .get(&instance_id)
            .ok_or(ContractError::InstanceNotFound(instance_id))?;
        Ok(BackendHealth {
            instance_id,
            state: h.state,
            boot_completed: true,
            cpu_percent: 4.5,
            ram_rss_mb: 512.0,
            uptime_secs: (Utc::now() - h.started_at).num_seconds().max(0) as u64,
            detail: "mock healthy".into(),
        })
    }

    fn list_running(&self) -> Vec<BackendInstanceHandle> {
        self.state.lock().running.values().cloned().collect()
    }
}

impl InputProvider for MockRuntimeHarness {
    fn send_input(&self, instance_id: Uuid, cmd: InputCommand) -> ContractResult<()> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        s.inputs.push((instance_id, cmd));
        Ok(())
    }
}

impl DisplayProvider for MockRuntimeHarness {
    fn capture_frame(&self, instance_id: Uuid) -> ContractResult<DisplayFrame> {
        self.state
            .lock()
            .frames
            .get(&instance_id)
            .cloned()
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }

    fn viewport_dimensions(&self, instance_id: Uuid) -> ContractResult<(u32, u32)> {
        self.state
            .lock()
            .frames
            .get(&instance_id)
            .map(|f| (f.width, f.height))
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }
}

impl AutomationProvider for MockRuntimeHarness {
    fn dump_accessibility_xml(&self, instance_id: Uuid) -> ContractResult<String> {
        self.state
            .lock()
            .xml_tree
            .get(&instance_id)
            .cloned()
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }

    fn check_app_health(
        &self,
        instance_id: Uuid,
        package_name: &str,
    ) -> ContractResult<AppHealthReport> {
        let s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        let status = s
            .health_overrides
            .get(&(instance_id, package_name.to_string()))
            .copied()
            .unwrap_or_else(|| {
                if s.foreground
                    .get(&instance_id)
                    .is_some_and(|p| p == package_name)
                {
                    AppHealthStatus::RunningForeground
                } else {
                    AppHealthStatus::Stopped
                }
            });
        Ok(AppHealthReport {
            package_name: package_name.to_string(),
            status,
            pid: if matches!(
                status,
                AppHealthStatus::RunningForeground | AppHealthStatus::RunningBackground
            ) {
                Some(4242)
            } else {
                None
            },
            crash_signal: if status == AppHealthStatus::Crashed {
                Some("SIGSEGV".into())
            } else {
                None
            },
            checked_at: Utc::now(),
        })
    }

    fn restart_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        s.health_overrides.insert(
            (instance_id, package_name.to_string()),
            AppHealthStatus::RunningForeground,
        );
        s.foreground.insert(instance_id, package_name.to_string());
        Ok(())
    }
}

impl GuestIntegrationProvider for MockRuntimeHarness {
    fn list_apps(&self, instance_id: Uuid) -> ContractResult<Vec<InstalledAppInfo>> {
        self.state
            .lock()
            .apps
            .get(&instance_id)
            .cloned()
            .ok_or(ContractError::InstanceNotFound(instance_id))
    }

    fn install_apk(&self, instance_id: Uuid, apk_path: &Path) -> ContractResult<String> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        let stem = apk_path
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or("unknown");
        let pkg = format!("com.installed.{}", stem.to_ascii_lowercase());
        s.apps
            .entry(instance_id)
            .or_default()
            .push(InstalledAppInfo {
                package_name: pkg.clone(),
                label: Some(stem.to_string()),
                is_system: false,
                version_name: Some("1.0.0".into()),
            });
        Ok(pkg)
    }

    fn launch_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        s.foreground.insert(instance_id, package_name.to_string());
        s.health_overrides.insert(
            (instance_id, package_name.to_string()),
            AppHealthStatus::RunningForeground,
        );
        Ok(())
    }

    fn stop_app(&self, instance_id: Uuid, package_name: &str) -> ContractResult<()> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        if s.foreground
            .get(&instance_id)
            .is_some_and(|p| p == package_name)
        {
            s.foreground
                .insert(instance_id, "dev.aetherdroid.home".into());
        }
        s.health_overrides.insert(
            (instance_id, package_name.to_string()),
            AppHealthStatus::Stopped,
        );
        Ok(())
    }

    fn foreground_app(&self, instance_id: Uuid) -> ContractResult<Option<String>> {
        let s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        Ok(s.foreground.get(&instance_id).cloned())
    }

    fn set_clipboard(&self, instance_id: Uuid, text: &str) -> ContractResult<()> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        s.clipboard.insert(instance_id, text.to_string());
        Ok(())
    }

    fn poll_notifications(&self, instance_id: Uuid) -> ContractResult<Vec<GuestNotification>> {
        let mut s = self.state.lock();
        if !s.running.contains_key(&instance_id) {
            return Err(ContractError::InstanceNotFound(instance_id));
        }
        Ok(s.notifications.remove(&instance_id).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_descriptors_capture_exact_arm32_arm64_and_transport_boundaries() {
        let aether = RuntimeCapabilities::aether_runtime_default();
        assert_eq!(
            aether.arm64_bridge,
            NativeBridgeKind::DigitalisBerberisArm64
        );
        assert_eq!(aether.arm32_bridge, NativeBridgeKind::None);
        assert_eq!(
            aether.preferred_frame_transport,
            FrameTransportKind::Win32ShmRing
        );
        assert!(aether.supports_abi("arm64-v8a"));
        assert!(!aether.supports_abi("armeabi-v7a"));

        let sdk = RuntimeCapabilities::sdk_compatibility_default();
        assert!(sdk.supports_abi("armeabi-v7a"));
        assert_eq!(sdk.preferred_frame_transport, FrameTransportKind::GrpcMmap);

        let redroid = RuntimeCapabilities::redroid_container_default();
        assert!(redroid.supports_overlayfs);
        assert!(redroid.requires_privileged_container);
    }

    #[test]
    fn mock_harness_satisfies_all_provider_contracts() {
        let harness = MockRuntimeHarness::new();
        let id = Uuid::new_v4();
        harness.seed_instance(id, "emulator-5554", 1280, 720);

        assert_eq!(harness.list_running().len(), 1);
        assert_eq!(harness.viewport_dimensions(id).unwrap(), (1280, 720));
        let frame = harness.capture_frame(id).unwrap();
        assert_eq!(frame.data.len(), 1280 * 720 * 4);

        harness.launch_app(id, "com.example.game").unwrap();
        assert_eq!(
            harness.foreground_app(id).unwrap().as_deref(),
            Some("com.example.game")
        );

        harness.set_app_health(id, "com.example.game", AppHealthStatus::Crashed);
        let rep = harness.check_app_health(id, "com.example.game").unwrap();
        assert_eq!(rep.status, AppHealthStatus::Crashed);
        harness.restart_app(id, "com.example.game").unwrap();
        assert_eq!(
            harness
                .check_app_health(id, "com.example.game")
                .unwrap()
                .status,
            AppHealthStatus::RunningForeground
        );

        harness.release_all(id).unwrap();
        assert_eq!(harness.recorded_inputs().len(), 1);
        harness.stop(id).unwrap();
        assert!(harness.list_running().is_empty());
    }
}
