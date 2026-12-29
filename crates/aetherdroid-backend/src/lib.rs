//! Pluggable hypervisor/runtime backends (`AospWhpxBackend`, `WhpxNativeBackend`,
//! `QemuWhpxBackend`), native gRPC `EmulatorController` bridge (<5ms input + 60 FPS RGBA frames),
//! official Google ARM64 (`libndk_translation`) SDK image discovery/bootstrap, loopback ADB bridge,
//! GPU verification, and APK/XAPK/Split-APK installer.

pub mod aether_runtime;
pub mod crosvm_runtime;
pub mod grpc;
pub use aether_runtime::{
    aether_os_image_catalog, begin_quickboot_mode_transition,
    begin_quickboot_mode_transition_with_policy, clone_avd_userdata, compute_quickboot_fingerprint,
    create_avd_userdata_snapshot, create_avd_userdata_snapshot_with_policy, find_aether_runtime,
    invalidate_quickboot_snapshots, list_avd_snapshots, parse_validated_extra_features,
    recover_interrupted_userdata_restore, reset_quickboot_snapshots_with_policy,
    resolve_aether_os_image, restore_avd_userdata_snapshot,
    restore_avd_userdata_snapshot_with_policy, transition_quickboot_mode, validate_ini_value,
    AetherOsImageSpec, AetherRuntimePaths, QuickbootStopOutcome, QuickbootTransitionTxn,
    RunningAetherInstance, SnapshotRecord, CONSOLE_PORT_MAX, CONSOLE_PORT_MIN,
};
pub use aetherdroid_core::shm_fb::{
    self, shm_event_name, shm_mapping_name, AetherShmReader, ShmFrameMeta, ShmReadOutcome,
};
pub use crosvm_runtime::{
    find_crosvm_binary, has_colocated_gfxstream_dll, preflight_crosvm_launch,
    spawn_crosvm_instance, CrosvmGpuMode, CrosvmInstanceHandle, CrosvmLaunchSpec,
};
pub use grpc::{
    cleanup_emulator_discovery_file, discover_emulator_grpc_token, parse_discovery_ini_token,
    EmulatorGrpcClient, RawFrame, Touch as GrpcTouch,
};

use aetherdroid_core::{BackendKind, GraphicsBackend, InstanceConfig, SystemImage};
use aetherdroid_input::TouchEvent;
use aetherdroid_security::validate_adb_policy;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("security policy rejected launch: {0}")]
    Security(#[from] aetherdroid_security::SecurityError),
    #[error("aether lab coordinator blocked launch (fail-closed): {0}")]
    Lab(#[from] aetherdroid_lab::LabError),
    #[error("whpx error: {0}")]
    Whpx(#[from] aetherdroid_whpx::WhpxError),
    #[error("backend unavailable: {0}")]
    Unavailable(String),
    #[error("adb command failed: {0}")]
    AdbFailed(String),
    #[error("boot timed out after {0}s")]
    BootTimeout(u64),
    #[error("package error: {0}")]
    Package(String),
}

pub type Result<T> = std::result::Result<T, BackendError>;

/// Detected host runtime capabilities across pluggable backends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendProbe {
    pub whpx_available: bool,
    pub aether_runtime: Option<AetherRuntimePaths>,
    pub aether_os_installed: bool,
    pub aosp_sdk_root: Option<PathBuf>,
    pub aosp_emulator_path: Option<PathBuf>,
    pub qemu_path: Option<PathBuf>,
    pub crosvm_path: Option<PathBuf>,
    pub crosvm_gfxstream_ready: bool,
    pub adb_path: Option<PathBuf>,
    pub recommended_backend: BackendKind,
}

impl BackendProbe {
    pub fn detect() -> Self {
        let whpx_available = aetherdroid_whpx::query_capabilities()
            .map(|c| c.hypervisor_present)
            .unwrap_or(false);

        let aether_runtime = find_aether_runtime();
        let aether_os_installed =
            aether_os_image_catalog(aether_runtime.as_ref().map(|r| r.root_dir.as_path()))
                .iter()
                .any(|i| i.installed);

        let aosp_sdk_root = find_sdk_root();
        let aosp_emulator_path = aosp_sdk_root
            .as_ref()
            .map(|r| r.join("emulator").join("emulator.exe"))
            .filter(|p| p.exists());

        let qemu_path = find_binary(&[
            "qemu-system-x86_64.exe",
            "qemu-system-x86_64",
            r"C:\Program Files\qemu\qemu-system-x86_64.exe",
        ]);

        let adb_path = aether_runtime
            .as_ref()
            .and_then(|r| r.adb_bin.clone())
            .or_else(|| {
                aosp_sdk_root
                    .as_ref()
                    .map(|r| r.join("platform-tools").join("adb.exe"))
                    .filter(|p| p.exists())
            })
            .or_else(|| {
                let mut candidates: Vec<PathBuf> =
                    vec![PathBuf::from("adb.exe"), PathBuf::from("adb")];
                if let Ok(local) = std::env::var("LOCALAPPDATA") {
                    candidates.push(
                        PathBuf::from(local)
                            .join("Android")
                            .join("Sdk")
                            .join("platform-tools")
                            .join("adb.exe"),
                    );
                }
                if let Ok(exe) = std::env::current_exe() {
                    let mut cur = exe.parent();
                    for _ in 0..4 {
                        if let Some(d) = cur {
                            candidates
                                .push(d.join("runtime").join("platform-tools").join("adb.exe"));
                            cur = d.parent();
                        }
                    }
                }
                for cand in candidates {
                    if cand.is_absolute() && cand.is_file() {
                        return Some(cand);
                    }
                    if let Some(s) = cand.to_str() {
                        if let Some(found) = find_binary(&[s]) {
                            return Some(found);
                        }
                    }
                }
                None
            });

        // Prefer our independent source-built AetherRuntime whenever built & an AetherOS image is present.
        let recommended_backend =
            if aether_runtime.is_some() && aether_os_installed && whpx_available {
                BackendKind::AetherRuntime
            } else if aosp_emulator_path.is_some() && whpx_available {
                BackendKind::AospWhpx
            } else if qemu_path.is_some() && whpx_available {
                BackendKind::QemuWhpx
            } else {
                BackendKind::WhpxNative
            };

        let crosvm_path = find_crosvm_binary(None);
        let crosvm_gfxstream_ready = crosvm_path
            .as_deref()
            .map(has_colocated_gfxstream_dll)
            .unwrap_or(false);

        Self {
            whpx_available,
            aether_runtime,
            aether_os_installed,
            aosp_sdk_root,
            aosp_emulator_path,
            qemu_path,
            crosvm_path,
            crosvm_gfxstream_ready,
            adb_path,
            recommended_backend,
        }
    }
}

fn find_sdk_root() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(env_sdk) = std::env::var("AETHERDROID_SDK_ROOT") {
        candidates.push(PathBuf::from(env_sdk));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("runtime").join("android-sdk"));
            if let Some(p1) = dir.parent() {
                candidates.push(p1.join("runtime").join("android-sdk"));
                if let Some(p2) = p1.parent() {
                    candidates.push(p2.join("runtime").join("android-sdk"));
                }
            }
        }
    }
    if let Ok(ah) = std::env::var("ANDROID_SDK_ROOT") {
        candidates.push(PathBuf::from(ah));
    }
    if let Ok(ah) = std::env::var("ANDROID_HOME") {
        candidates.push(PathBuf::from(ah));
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("Android").join("Sdk"));
    }
    candidates
        .into_iter()
        .find(|p| p.join("emulator").join("emulator.exe").exists())
}

fn find_binary(candidates: &[&str]) -> Option<PathBuf> {
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_absolute() && p.exists() {
            return Some(p);
        }
        if let Ok(out) = Command::new("where").arg(c).output() {
            if out.status.success() {
                if let Some(first) = String::from_utf8_lossy(&out.stdout).lines().next() {
                    let found = PathBuf::from(first.trim());
                    if found.exists() {
                        return Some(found);
                    }
                }
            }
        }
    }
    None
}

/// Official Android SDK system image descriptor across the three AetherDroid Editions:
/// - **Gaming Edition** (`google_apis_playstore_tablet` / `google_apis_playstore`): Google Play Store + Play Services + ARM64 (`libndk_translation`).
/// - **Lite Edition** (`default`): Minimal AOSP x86_64 for lowest RAM & background CPU (AFK / automation).
/// - **Developer Edition** (`google_apis`): Google APIs + ARM64 + full ADB debugging & optional root (`su`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SdkImageSpec {
    pub id: String,
    pub sdk_package: String,
    pub display_name: String,
    pub android_version: String,
    pub api_level: u32,
    pub edition: String,
    pub edition_label: String,
    pub tag_id: String,
    pub tag_display: String,
    pub play_store_enabled: bool,
    pub arm64_translation: bool,
    pub root_capable: bool,
    pub recommended: bool,
    pub download_size_mb: u32,
    pub description: String,
    pub rel_sysdir: String,
    pub installed: bool,
}

/// Catalog of official AOSP / Google x86_64 system images supported by AetherDroid's user-side bootstrapper.
pub fn official_sdk_image_catalog(sdk_root: Option<&Path>) -> Vec<SdkImageSpec> {
    #[allow(clippy::type_complexity)]
    let defs: &[(&str, &str, &str, &str, u32, &str, &str, &str, &str, bool, bool, bool, bool, u32, &str, &str)] = &[
        // --- GAMING EDITION (Recommended Default — Google Play Store + ARM64) ---
        (
            "google-play-15-tablet",
            "system-images;android-35;google_apis_playstore_tablet;x86_64",
            "Android 15 · Gaming Edition (Tablet)",
            "15",
            35,
            "gaming",
            "Gaming Edition",
            "google_apis_playstore_tablet",
            "Google Play Tablet",
            true,
            true,
            false,
            true,
            1650,
            "Recommended. Official Android 15 Tablet image with Google Play Store, Play Services, and ARM64 translation.",
            "system-images/android-35/google_apis_playstore_tablet/x86_64/",
        ),
        (
            "google-play-15-arm64",
            "system-images;android-35;google_apis_playstore;x86_64",
            "Android 15 · Gaming Edition",
            "15",
            35,
            "gaming",
            "Gaming Edition",
            "google_apis_playstore",
            "Google Play",
            true,
            true,
            false,
            false,
            1580,
            "Official Android 15 Google Play Store image with ARM64 translation for mobile games.",
            "system-images/android-35/google_apis_playstore/x86_64/",
        ),
        (
            "google-play-14-arm64",
            "system-images;android-34;google_apis_playstore;x86_64",
            "Android 14 · Gaming Edition",
            "14",
            34,
            "gaming",
            "Gaming Edition",
            "google_apis_playstore",
            "Google Play",
            true,
            true,
            false,
            false,
            1480,
            "Official Android 14 Google Play Store image with broad legacy game compatibility and ARM64 translation.",
            "system-images/android-34/google_apis_playstore/x86_64/",
        ),
        (
            "google-play-16-tablet",
            "system-images;android-36;google_apis_playstore_tablet;x86_64",
            "Android 16 · Gaming Edition (Tablet)",
            "16",
            36,
            "gaming",
            "Gaming Edition",
            "google_apis_playstore_tablet",
            "Google Play Tablet",
            true,
            true,
            false,
            false,
            1720,
            "Latest Android 16 Tablet image with Google Play Store and ARM64 translation.",
            "system-images/android-36/google_apis_playstore_tablet/x86_64/",
        ),
        // --- LITE EDITION (Minimal AOSP — Lowest RAM / AFK) ---
        (
            "aosp-14-x86_64",
            "system-images;android-34;default;x86_64",
            "Android 14 · Lite Edition",
            "14",
            34,
            "lite",
            "Lite Edition",
            "default",
            "Default Android System Image",
            false,
            false,
            true,
            false,
            1050,
            "Minimal AOSP image optimized for lowest RAM and background CPU. Google Play apps are not included.",
            "system-images/android-34/default/x86_64/",
        ),
        (
            "aosp-15-x86_64",
            "system-images;android-35;default;x86_64",
            "Android 15 · Lite Edition",
            "15",
            35,
            "lite",
            "Lite Edition",
            "default",
            "Default Android System Image",
            false,
            false,
            true,
            false,
            1120,
            "Minimal Android 15 AOSP image for low-overhead AFK and automation. Google Play apps are not included.",
            "system-images/android-35/default/x86_64/",
        ),
        (
            "aosp-16-x86_64",
            "system-images;android-36;default;x86_64",
            "Android 16 · Lite Edition",
            "16",
            36,
            "lite",
            "Lite Edition",
            "default",
            "Default Android System Image",
            false,
            false,
            true,
            false,
            1180,
            "Minimal Android 16 AOSP image with lowest preinstalled footprint. Google Play apps are not included.",
            "system-images/android-36/default/x86_64/",
        ),
        // --- DEVELOPER EDITION (Google APIs + ARM64 + ADB Root Capable) ---
        (
            "google-15-arm64",
            "system-images;android-35;google_apis;x86_64",
            "Android 15 · Developer Edition",
            "15",
            35,
            "developer",
            "Developer Edition",
            "google_apis",
            "Google APIs",
            false,
            true,
            true,
            false,
            1420,
            "Android 15 with Google APIs, ARM64 translation, ADB debugging, and optional root (no Play Store).",
            "system-images/android-35/google_apis/x86_64/",
        ),
        (
            "google-14-arm64",
            "system-images;android-34;google_apis;x86_64",
            "Android 14 · Developer Edition",
            "14",
            34,
            "developer",
            "Developer Edition",
            "google_apis",
            "Google APIs",
            false,
            true,
            true,
            false,
            1360,
            "Android 14 with Google APIs, ARM64 translation, and full ADB root testing tools.",
            "system-images/android-34/google_apis/x86_64/",
        ),
        (
            "google-16-arm64",
            "system-images;android-36;google_apis;x86_64",
            "Android 16 · Developer Edition",
            "16",
            36,
            "developer",
            "Developer Edition",
            "google_apis",
            "Google APIs",
            false,
            true,
            true,
            false,
            1510,
            "Android 16 with Google APIs, ARM64 translation, and developer debugging capabilities.",
            "system-images/android-36/google_apis/x86_64/",
        ),
    ];

    defs.iter()
        .map(
            |&(
                id,
                pkg,
                name,
                ver,
                api,
                edition,
                edition_label,
                tag_id,
                tag_disp,
                ps,
                arm64,
                root_cap,
                recommended,
                size_mb,
                desc,
                rel,
            )| {
                let installed = sdk_root.is_some_and(|r| {
                    let p = r.join(rel.trim_end_matches('/'));
                    p.join("system.img").is_file()
                });
                SdkImageSpec {
                    id: id.into(),
                    sdk_package: pkg.into(),
                    display_name: name.into(),
                    android_version: ver.into(),
                    api_level: api,
                    edition: edition.into(),
                    edition_label: edition_label.into(),
                    tag_id: tag_id.into(),
                    tag_display: tag_disp.into(),
                    play_store_enabled: ps,
                    arm64_translation: arm64,
                    root_capable: root_cap,
                    recommended,
                    download_size_mb: size_mb,
                    description: desc.into(),
                    rel_sysdir: rel.into(),
                    installed,
                }
            },
        )
        .collect()
}

/// Remove an installed official SDK system image via `sdkmanager --uninstall`.
pub fn uninstall_sdk_image(sdk_root: &Path, image_id: &str) -> Result<bool> {
    let catalog = official_sdk_image_catalog(Some(sdk_root));
    let spec = catalog
        .into_iter()
        .find(|s| s.id == image_id || s.sdk_package == image_id)
        .ok_or_else(|| BackendError::Unavailable(format!("Unknown image id: {image_id}")))?;
    if !spec.installed {
        return Ok(false);
    }
    let dir = sdk_root.join(spec.rel_sysdir.trim_end_matches('/'));
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    Ok(true)
}

/// Resolve an `image_id` to an installed official SDK image, falling back to any installed image
/// if the requested alias maps cleanly.
pub fn resolve_sdk_image_spec(sdk_root: &Path, image_id: &str) -> Result<SdkImageSpec> {
    let catalog = official_sdk_image_catalog(Some(sdk_root));
    if let Some(exact) = catalog
        .iter()
        .find(|s| s.id == image_id || s.sdk_package == image_id)
    {
        if exact.installed {
            return Ok(exact.clone());
        }
        return Err(BackendError::Unavailable(format!(
            "System image '{}' ({}) is not installed. Run `aetherdroid-cli bootstrap --image {}` to install it legally via Android SDK.",
            exact.id, exact.sdk_package, exact.id
        )));
    }
    // Backwards-compatible fallback to any installed Android 14/15 image
    catalog.into_iter().find(|s| s.installed).ok_or_else(|| {
        BackendError::Unavailable(format!(
            "No installed Android SDK system images found under {}",
            sdk_root.display()
        ))
    })
}

/// Install an official Google/AOSP Android system image via local `sdkmanager` under the user's SDK license.
pub fn install_sdk_image(sdk_root: &Path, image_id: &str) -> Result<SdkImageSpec> {
    let catalog = official_sdk_image_catalog(Some(sdk_root));
    let spec = catalog
        .into_iter()
        .find(|s| s.id == image_id || s.sdk_package == image_id)
        .ok_or_else(|| BackendError::Unavailable(format!("Unknown image id: {image_id}")))?;
    if spec.installed {
        return Ok(spec);
    }
    let sm = sdk_root
        .join("cmdline-tools")
        .join("latest")
        .join("bin")
        .join(if cfg!(windows) {
            "sdkmanager.bat"
        } else {
            "sdkmanager"
        });
    if !sm.exists() {
        return Err(BackendError::Unavailable(format!(
            "sdkmanager not found at {}",
            sm.display()
        )));
    }
    let mut cmd = if cfg!(windows) {
        let mut c = Command::new("cmd");
        c.args([
            "/C",
            &format!(
                "(echo y& echo y& echo y& echo y) | \"{}\" --sdk_root=\"{}\" \"{}\"",
                sm.display(),
                sdk_root.display(),
                spec.sdk_package
            ),
        ]);
        c
    } else {
        let mut c = Command::new(&sm);
        c.args([
            &format!("--sdk_root={}", sdk_root.display()),
            &spec.sdk_package,
        ]);
        c
    };
    let status = cmd.stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if !status.success() {
        return Err(BackendError::Unavailable(format!(
            "sdkmanager failed installing {}",
            spec.sdk_package
        )));
    }
    resolve_sdk_image_spec(sdk_root, &spec.id)
}

/// Automatically install & set `AetherHome.apk` as the default tablet launcher on first boot
/// (while preserving stock AOSP Launcher3 as an in-app fallback).
pub fn provision_aether_home(adb_bin: &Path, serial: &str, apk_path: &Path) -> Result<bool> {
    if !apk_path.exists() {
        return Ok(false);
    }
    let pkg_check = Command::new(adb_bin)
        .args(["-s", serial, "shell", "pm", "path", "dev.aetherdroid.home"])
        .output()?;
    let already_installed = String::from_utf8_lossy(&pkg_check.stdout).contains("package:");
    if !already_installed {
        let out = Command::new(adb_bin)
            .args(["-s", serial, "install", "-r", &apk_path.to_string_lossy()])
            .output()?;
        if !out.status.success() {
            return Err(BackendError::AdbFailed(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
    }
    let _ = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "cmd",
            "package",
            "set-home-activity",
            "dev.aetherdroid.home/.MainActivity",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "am",
            "start",
            "-n",
            "dev.aetherdroid.home/.MainActivity",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    Ok(!already_installed)
}

/// Live handle to a running AOSP WHPX + gfxstream Android instance with native gRPC control port.
pub struct RunningAospInstance {
    pub child: Child,
    #[cfg(windows)]
    job: aether_runtime::win_job::ProcessJobObject,
    pub lease_guard: Option<aetherdroid_lab::VmLeaseGuard>,
    stopped: std::sync::atomic::AtomicBool,
    pub effective_graphics_policy: aetherdroid_lab::GraphicsPolicyMode,
    pub effective_gpu_arg: String,
    pub console_port: u16,
    pub grpc_port: u16,
    pub adb_serial: String,
    pub adb_bin: PathBuf,
    pub avd_name: String,
}

impl RunningAospInstance {
    /// Prepare an isolated per-instance AVD referencing the shared read-only Android system image
    /// and launch via the centralized Aether Lab Coordinator and Graphics Policy.
    pub fn spawn(sdk_root: &Path, instance_dir: &Path, cfg: &InstanceConfig) -> Result<Self> {
        Self::spawn_with_policy(sdk_root, instance_dir, cfg, None)
    }

    pub fn spawn_with_policy(
        sdk_root: &Path,
        instance_dir: &Path,
        cfg: &InstanceConfig,
        policy_override: Option<aetherdroid_lab::GraphicsPolicyMode>,
    ) -> Result<Self> {
        validate_adb_policy(&cfg.network, false)?;

        let emulator_bin = sdk_root.join("emulator").join("emulator.exe");
        let adb_bin = sdk_root.join("platform-tools").join("adb.exe");
        if !emulator_bin.exists() {
            return Err(BackendError::Unavailable(format!(
                "AOSP emulator binary not found at {}",
                emulator_bin.display()
            )));
        }

        let policy_mode = aetherdroid_lab::GraphicsPolicyMode::resolve_from_env(policy_override)?;
        let coordinator = aetherdroid_lab::LabCoordinator::open_default()?;
        let mut lease_guard =
            coordinator.preflight_and_acquire_vm(&aetherdroid_lab::VmLeaseRequest {
                backend: aetherdroid_lab::BackendRuntimeKind::AospSdkCompatibility,
                agent_id: std::env::var("AETHER_AGENT_ID")
                    .unwrap_or_else(|_| "aetherdroidd".into()),
                workspace_path: std::env::current_dir()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                instance_id: cfg.id.to_string(),
                mode: policy_mode,
                requested_backend: cfg.graphics,
                vcpus: cfg.vcpus.clamp(1, 16),
                ram_mb: cfg.ram_mb.clamp(1024, 16384),
                quickboot_enabled: false,
                encrypt_userdata: false,
                uses_snapshots: false,
                extra_features: Vec::new(),
                runtime_root: sdk_root.join("emulator"),
                executable_override: Some(emulator_bin.clone()),
                daemon_exe: std::env::current_exe().ok(),
                owner_pid_override: None,
                owner_identity_override: None,
                hw_reservation_token: None,
            })?;
        let graphics_plan = lease_guard.graphics_plan.clone();

        // Console port must be even in 5554..=5682; ADB port is console_port + 1 (loopback-only).
        let raw_port = cfg.network.adb_host_port.clamp(5554, 5682);
        let console_port = if raw_port.is_multiple_of(2) {
            raw_port
        } else {
            raw_port.saturating_sub(1).max(5554)
        };
        let grpc_port = 8554 + (console_port - 5554);
        let avd_name = format!(
            "aether_{}",
            cfg.id
                .to_string()
                .replace('-', "")
                .chars()
                .take(12)
                .collect::<String>()
        );
        let avd_home = instance_dir.join("avd");
        let avd_dir = avd_home.join(format!("{avd_name}.avd"));
        fs::create_dir_all(&avd_dir)?;

        let img_spec = resolve_sdk_image_spec(sdk_root, &cfg.image_id)?;

        // Write <avd_name>.ini
        let ini_content = format!(
            "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{}.avd\ntarget=android-{}\n",
            avd_dir.display(),
            avd_name,
            img_spec.api_level
        );
        fs::write(avd_home.join(format!("{avd_name}.ini")), ini_content)?;

        let orientation = if cfg.display.width < cfg.display.height {
            "portrait"
        } else {
            "landscape"
        };
        let vm_heap = match cfg.mode {
            aetherdroid_core::OperatingMode::Eco
            | aetherdroid_core::OperatingMode::Afk
            | aetherdroid_core::OperatingMode::MultiInstance => 256,
            _ => 512,
        };
        // Write <avd_name>.avd/config.ini (shared read-only system image + per-instance CoW userdata)
        let config_ini = format!(
            "AvdId={avd_name}\n\
             PlayStore.enabled={play_store}\n\
             abi.type=x86_64\n\
             avd.ini.displayname={name}\n\
             avd.ini.encoding=UTF-8\n\
             disk.dataPartition.size={disk}G\n\
             fastboot.forceColdBoot=no\n\
             hw.accelerometer=yes\n\
             hw.audioInput=yes\n\
             hw.battery=yes\n\
             hw.camera.back=emulated\n\
             hw.camera.front=emulated\n\
             hw.cpu.arch=x86_64\n\
             hw.cpu.ncore={vcpus}\n\
             hw.dPad=no\n\
             hw.device.manufacturer={mfg}\n\
             hw.device.name={model}\n\
             hw.gps=yes\n\
             hw.gpu.enabled=yes\n\
             hw.gpu.mode=auto\n\
             hw.initialOrientation={orientation}\n\
             hw.keyboard=yes\n\
             hw.lcd.density={dpi}\n\
             hw.lcd.height={height}\n\
             hw.lcd.width={width}\n\
             hw.mainKeys=no\n\
             hw.ramSize={ram}\n\
             hw.sensors.orientation=yes\n\
             hw.sensors.proximity=yes\n\
             image.sysdir.1={sys_img_rel}\n\
             runtime.network.latency=none\n\
             runtime.network.speed=full\n\
             sdcard.size=512M\n\
             showDeviceFrame=no\n\
             tag.display={tag_disp}\n\
             tag.id={tag_id}\n\
             vm.heapSize={vm_heap}\n",
            play_store = if img_spec.play_store_enabled {
                "true"
            } else {
                "false"
            },
            name = cfg.name,
            disk = cfg.disk_size_gb.clamp(2, 128),
            vcpus = cfg.vcpus.clamp(1, 16),
            mfg = cfg.device.manufacturer,
            model = cfg.device.model,
            dpi = cfg.display.dpi,
            height = cfg.display.height,
            width = cfg.display.width,
            ram = cfg.ram_mb.clamp(1024, 16384),
            sys_img_rel = img_spec.rel_sysdir,
            tag_disp = img_spec.tag_display,
            tag_id = img_spec.tag_id,
        );
        fs::write(avd_dir.join("config.ini"), config_ini)?;

        let mut args: Vec<String> = vec![
            "-avd".into(),
            avd_name.clone(),
            "-port".into(),
            console_port.to_string(),
            "-grpc".into(),
            grpc_port.to_string(),
            "-grpc-use-token".into(),
            "-gpu".into(),
            graphics_plan.gpu_arg.clone(),
            "-feature".into(),
            graphics_plan.feature_flag_csv(),
            "-cores".into(),
            cfg.vcpus.clamp(1, 16).to_string(),
            "-memory".into(),
            cfg.ram_mb.clamp(1024, 16384).to_string(),
            "-no-metrics".into(),
            "-no-boot-anim".into(),
            "-no-snapshot".into(),
        ];

        // Always suppress Google's stock Qt emulator window/toolbar/taskbar icon when running
        // under AetherDroid's native window shell (AetherDroid.exe renders frames directly).
        args.push("-no-window".into());
        if !cfg.audio_enabled {
            args.push("-no-audio".into());
        }

        let mut cmd = Command::new(&emulator_bin);
        cmd.args(&args)
            .env("ANDROID_SDK_ROOT", sdk_root)
            .env("ANDROID_HOME", sdk_root)
            .env("ANDROID_AVD_HOME", &avd_home)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for rm_key in &graphics_plan.env_remove {
            cmd.env_remove(rm_key);
        }
        for (k, v) in &graphics_plan.env_set {
            cmd.env(k, v);
        }

        #[cfg(windows)]
        let job = aether_runtime::win_job::ProcessJobObject::new().map_err(|e| {
            BackendError::Unavailable(format!("failed to create Windows Job Object: {e}"))
        })?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_0004);
        }

        let mut child = cmd.spawn()?;
        let pid = child.id();
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            if let Err(e) = job.assign(child.as_raw_handle()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BackendError::Unavailable(format!(
                    "failed to assign AOSP VM process {pid} to Job Object: {e}"
                )));
            }
        }
        // Atomic commit + pre-resume revalidation + thread resume inside ONE coordinator lock (P1-4).
        if let Err(e) = lease_guard.commit_attach_and_resume_vm(pid) {
            #[cfg(windows)]
            let _ = job.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::Lab(e));
        }
        if graphics_plan.requires_post_spawn_dll_audit {
            std::thread::sleep(Duration::from_millis(350));
            if let Err(e) = lease_guard.verify_post_spawn_software_isolation(pid, false) {
                #[cfg(windows)]
                let _ = job.terminate();
                let _ = child.kill();
                let _ = child.wait();
                return Err(BackendError::Lab(e));
            }
        }
        let _ = aetherdroid_governor::apply_to_process(pid, cfg.mode, cfg.cpu_affinity, false);

        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            lease_guard: Some(lease_guard),
            stopped: std::sync::atomic::AtomicBool::new(false),
            effective_graphics_policy: graphics_plan.policy_mode,
            effective_gpu_arg: graphics_plan.gpu_arg,
            console_port,
            grpc_port,
            adb_serial: format!("emulator-{console_port}"),
            adb_bin,
            avd_name,
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn lease_id(&self) -> Option<uuid::Uuid> {
        self.lease_guard.as_ref().map(|g| g.lease.lease_id)
    }

    /// Idempotent owned-process shutdown (NEW-P0-01 / P1-14):
    /// Only sends serial-addressed `adb emu kill` while OUR exact child handle is confirmed still alive,
    /// confirms process exit, and propagates termination/wait/release errors.
    pub fn stop(&mut self) -> Result<()> {
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        let already_exited = self.child.try_wait()?.is_some();
        if !already_exited {
            let _ = Command::new(&self.adb_bin)
                .args(["-s", &self.adb_serial, "emu", "kill"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .output();
            std::thread::sleep(Duration::from_millis(400));
            if self.child.try_wait()?.is_none() {
                #[cfg(windows)]
                let job_err = self.job.terminate().err();
                let kill_err = self.child.kill().err();
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut exited = false;
                while Instant::now() < deadline {
                    if self.child.try_wait()?.is_some() {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                if !exited {
                    #[cfg(windows)]
                    let detail = format!(
                        "AOSP VM PID {} failed to exit within 5s (job_err={:?}, kill_err={:?})",
                        self.pid(),
                        job_err,
                        kill_err
                    );
                    #[cfg(not(windows))]
                    let detail = format!(
                        "AOSP VM PID {} failed to exit within 5s (kill_err={:?})",
                        self.pid(),
                        kill_err
                    );
                    return Err(BackendError::Unavailable(detail));
                }
            }
        }
        if let Some(g) = self.lease_guard.take() {
            g.release()?;
        }
        grpc::cleanup_emulator_discovery_file(self.pid());
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for RunningAospInstance {
    fn drop(&mut self) {
        // NEVER send serial-addressed `adb emu kill` from Drop (NEW-P0-01): only terminate
        // retained owned child/Job Object handles, then release lease if confirmed dead.
        if !self.stopped.swap(true, std::sync::atomic::Ordering::SeqCst) {
            if matches!(self.child.try_wait(), Ok(None)) {
                #[cfg(windows)]
                let _ = self.job.terminate();
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            grpc::cleanup_emulator_discovery_file(self.pid());
            if let Some(g) = self.lease_guard.take() {
                let _ = g.release();
            }
        }
    }
}

/// Wait until a booted Android instance reports `sys.boot_completed == 1` over ADB.
pub fn adb_wait_for_boot(adb_bin: &Path, serial: &str, timeout_secs: u64) -> Result<u64> {
    let start = Instant::now();
    let deadline = Duration::from_secs(timeout_secs);
    while start.elapsed() < deadline {
        if let Ok(out) = Command::new(adb_bin)
            .args(["-s", serial, "shell", "getprop", "sys.boot_completed"])
            .output()
        {
            if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "1" {
                return Ok(start.elapsed().as_millis() as u64);
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err(BackendError::BootTimeout(timeout_secs))
}

/// Capture a live PNG screenshot from a booted Android instance via `adb exec-out screencap -p`.
pub fn adb_screencap_png(adb_bin: &Path, serial: &str) -> Result<Vec<u8>> {
    let out = Command::new(adb_bin)
        .args(["-s", serial, "exec-out", "screencap", "-p"])
        .output()?;
    if !out.status.success() || out.stdout.len() < 8 {
        return Err(BackendError::AdbFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(out.stdout)
}

/// Query GPU renderer & Vulkan/EGL properties inside a booted Android instance.
pub fn adb_gpu_info(adb_bin: &Path, serial: &str) -> Result<serde_json::Value> {
    let egl = adb_shell_trim(adb_bin, serial, &["getprop", "ro.hardware.egl"]);
    let vulkan = adb_shell_trim(adb_bin, serial, &["getprop", "ro.hardware.vulkan"]);
    let api = adb_shell_trim(adb_bin, serial, &["getprop", "ro.build.version.sdk"]);
    let release = adb_shell_trim(adb_bin, serial, &["getprop", "ro.build.version.release"]);
    let abi = adb_shell_trim(adb_bin, serial, &["getprop", "ro.product.cpu.abi"]);
    let gl = adb_shell_trim(
        adb_bin,
        serial,
        &[
            "sh",
            "-c",
            "dumpsys SurfaceFlinger | grep -i GLES | head -n 2",
        ],
    );
    Ok(serde_json::json!({
        "android_release": release,
        "api_level": api,
        "abi": abi,
        "egl_driver": egl,
        "vulkan_driver": vulkan,
        "surfaceflinger_gles": gl,
    }))
}

fn adb_shell_trim(adb_bin: &Path, serial: &str, args: &[&str]) -> String {
    let mut cmd = Command::new(adb_bin);
    cmd.args(["-s", serial, "shell"]).args(args);
    cmd.output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Inject an Android keyevent (e.g. HOME=3, BACK=4, ENTER=66) via loopback ADB.
pub fn adb_send_key(adb_bin: &Path, serial: &str, keycode: u32) -> Result<()> {
    let out = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "input",
            "keyevent",
            &keycode.to_string(),
        ])
        .output()?;
    if !out.status.success() {
        return Err(BackendError::AdbFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(())
}

/// Push a host file into `/sdcard/Download/` inside the guest via loopback ADB.
pub fn adb_push_file(adb_bin: &Path, serial: &str, local: &Path, remote: &str) -> Result<String> {
    if remote.contains("..") {
        return Err(BackendError::Package(
            "remote path cannot contain `..`".into(),
        ));
    }
    let out = Command::new(adb_bin)
        .args(["-s", serial, "push", &local.to_string_lossy(), remote])
        .output()?;
    if !out.status.success() {
        return Err(BackendError::AdbFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Synchronize text into the guest clipboard via `adb shell cmd clipboard` with strict shell-safe filtering.
pub fn adb_set_clipboard(adb_bin: &Path, serial: &str, text: &str) -> Result<()> {
    let safe: String = text
        .chars()
        .filter(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    ' ' | '.' | ',' | '-' | '_' | ':' | '/' | '@' | '+' | '=' | '?' | '!'
                )
        })
        .take(512)
        .collect();
    let _ = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "cmd",
            "clipboard",
            "set",
            "text",
            &safe,
        ])
        .output()?;
    Ok(())
}

/// Query real Android rendering frame-time percentiles (`dumpsys gfxinfo <pkg>`) for graphics validation.
pub fn adb_gfxinfo(adb_bin: &Path, serial: &str, package: &str) -> Result<serde_json::Value> {
    if package.is_empty()
        || !package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    {
        return Err(BackendError::Package(format!(
            "invalid Android package name `{package}`"
        )));
    }
    let raw = adb_shell_trim(adb_bin, serial, &["dumpsys", "gfxinfo", package]);
    let mut total_frames: Option<u64> = None;
    let mut janky_frames: Option<u64> = None;
    let mut p50: Option<String> = None;
    let mut p90: Option<String> = None;
    let mut p95: Option<String> = None;
    let mut p99: Option<String> = None;
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("Total frames rendered:") {
            total_frames = rest.trim().parse().ok();
        } else if let Some(rest) = t.strip_prefix("Janky frames:") {
            janky_frames = rest.split_whitespace().next().and_then(|s| s.parse().ok());
        } else if let Some(rest) = t.strip_prefix("50th percentile:") {
            p50 = Some(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("90th percentile:") {
            p90 = Some(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("95th percentile:") {
            p95 = Some(rest.trim().to_string());
        } else if let Some(rest) = t.strip_prefix("99th percentile:") {
            p99 = Some(rest.trim().to_string());
        }
    }
    Ok(serde_json::json!({
        "package": package,
        "total_frames": total_frames,
        "janky_frames": janky_frames,
        "p50": p50,
        "p90": p90,
        "p95": p95,
        "p99": p99,
    }))
}

/// Query actual guest Linux memory utilization (`/proc/meminfo`) to distinguish guest usage vs host RSS.
pub fn adb_guest_meminfo(adb_bin: &Path, serial: &str) -> Result<serde_json::Value> {
    let raw = adb_shell_trim(adb_bin, serial, &["cat", "/proc/meminfo"]);
    let mut map = serde_json::Map::new();
    for line in raw.lines() {
        for key in [
            "MemTotal:",
            "MemFree:",
            "MemAvailable:",
            "Cached:",
            "SwapTotal:",
        ] {
            if let Some(rest) = line.strip_prefix(key) {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    map.insert(
                        key.trim_end_matches(':').to_string(),
                        serde_json::json!((kb as f64 / 1024.0).round() as u64),
                    );
                }
            }
        }
    }
    Ok(serde_json::Value::Object(map))
}

/// Query real Vulkan device properties via `cmd gpu vkjson` (not just static system properties).
pub fn adb_vulkan_vkjson(adb_bin: &Path, serial: &str) -> Result<serde_json::Value> {
    let raw = adb_shell_trim(adb_bin, serial, &["cmd", "gpu", "vkjson"]);
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) {
        if let Some(dev) = parsed
            .get("devices")
            .and_then(|d| d.as_array())
            .and_then(|a| a.first())
        {
            let props = dev.get("properties");
            return Ok(serde_json::json!({
                "vulkan_verified": true,
                "device_name": props.and_then(|p| p.get("deviceName")),
                "api_version": props.and_then(|p| p.get("apiVersion")),
                "driver_version": props.and_then(|p| p.get("driverVersion")),
                "vendor_id": props.and_then(|p| p.get("vendorID")),
            }));
        }
    }
    Ok(serde_json::json!({ "vulkan_verified": false, "raw_len": raw.len() }))
}

/// List third-party installed Android packages via `pm list packages -3`.
pub fn adb_list_packages(adb_bin: &Path, serial: &str) -> Result<Vec<String>> {
    let raw = adb_shell_trim(adb_bin, serial, &["pm", "list", "packages", "-3"]);
    let mut pkgs: Vec<String> = raw
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    pkgs.sort();
    Ok(pkgs)
}

/// Launch an installed Android package using its launcher activity.
pub fn adb_launch_package(adb_bin: &Path, serial: &str, package: &str) -> Result<String> {
    if package.is_empty()
        || !package
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
    {
        return Err(BackendError::Package(format!(
            "invalid Android package name `{package}`"
        )));
    }
    let out = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "monkey",
            "-p",
            package,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ])
        .output()?;
    if !out.status.success() {
        return Err(BackendError::AdbFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Inject a smooth touch swipe gesture over ADB.
pub fn adb_swipe(
    adb_bin: &Path,
    serial: &str,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    duration_ms: u32,
) -> Result<()> {
    let out = Command::new(adb_bin)
        .args([
            "-s",
            serial,
            "shell",
            "input",
            "swipe",
            &x1.to_string(),
            &y1.to_string(),
            &x2.to_string(),
            &y2.to_string(),
            &duration_ms.clamp(20, 3000).to_string(),
        ])
        .output()?;
    if !out.status.success() {
        return Err(BackendError::AdbFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(())
}

/// Capture the Windows primary desktop as PNG bytes (gated by Full Desktop Mode authorization).
#[cfg(windows)]
pub fn capture_windows_desktop_png() -> Result<Vec<u8>> {
    let script = r#"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap($b.Width, $b.Height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$ms = New-Object System.IO.MemoryStream
$bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
[Convert]::ToBase64String($ms.ToArray())
"#;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()?;
    if !out.status.success() {
        return Err(BackendError::Unavailable(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    let b64 = String::from_utf8_lossy(&out.stdout).trim().to_string();
    decode_base64(&b64)
        .ok_or_else(|| BackendError::Unavailable("invalid desktop PNG base64".into()))
}

#[cfg(not(windows))]
pub fn capture_windows_desktop_png() -> Result<Vec<u8>> {
    Err(BackendError::Unavailable(
        "desktop screen capture is only supported on Windows hosts".into(),
    ))
}

#[cfg(windows)]
fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

/// Build the exact `qemu-system-x86_64` argument vector for a WHPX-accelerated Android instance.
pub fn build_qemu_whpx_args(
    cfg: &InstanceConfig,
    image: &SystemImage,
    overlay_path: &Path,
    qmp_port: u16,
) -> Result<Vec<String>> {
    validate_adb_policy(&cfg.network, false)?;

    let mut args = vec![
        "-name".into(),
        format!("aetherdroid-{}", cfg.name),
        "-machine".into(),
        "q35,accel=whpx,kernel-irqchip=off".into(),
        "-cpu".into(),
        "host".into(),
        "-smp".into(),
        format!("cpus={}", cfg.vcpus),
        "-m".into(),
        format!("{}M", cfg.ram_mb),
        "-device".into(),
        "virtio-balloon-pci".into(),
        "-device".into(),
        "virtio-rng-pci".into(),
        "-device".into(),
        "virtio-tablet-pci".into(),
        "-device".into(),
        "virtio-keyboard-pci".into(),
        "-drive".into(),
        format!(
            "file={},if=virtio,cache=writeback,aio=threads",
            overlay_path.display()
        ),
        "-netdev".into(),
        format!(
            "user,id=net0,hostfwd=tcp:{}:{}-:5555",
            cfg.network.adb_bind_address, cfg.network.adb_host_port
        ),
        "-device".into(),
        "virtio-net-pci,netdev=net0".into(),
        "-qmp".into(),
        format!("tcp:127.0.0.1:{qmp_port},server,nowait"),
    ];

    if let Some(ref k) = image.kernel_path {
        args.push("-kernel".into());
        args.push(k.display().to_string());
        args.push("-append".into());
        args.push(
            "console=ttyS0 androidboot.hardware=aetherdroid androidboot.selinux=permissive"
                .to_string(),
        );
    }
    if let Some(ref rd) = image.initrd_path {
        args.push("-initrd".into());
        args.push(rd.display().to_string());
    }

    if cfg.display.headless {
        args.push("-display".into());
        args.push("none".into());
        args.push("-vga".into());
        args.push("none".into());
    } else {
        let gl_flag = match cfg.graphics {
            GraphicsBackend::SwiftShader => "off",
            _ => "on",
        };
        args.push("-device".into());
        args.push(format!(
            "virtio-vga-gl,xres={},yres={}",
            cfg.display.width, cfg.display.height
        ));
        args.push("-display".into());
        args.push(format!("sdl,gl={gl_flag}"));
    }

    if !cfg.audio_enabled {
        args.push("-audiodev".into());
        args.push("none,id=snd0".into());
    }

    Ok(args)
}

/// Live handle to a running QEMU-WHPX instance.
pub struct RunningQemuInstance {
    pub child: Child,
    #[cfg(windows)]
    job: aether_runtime::win_job::ProcessJobObject,
    pub lease_guard: Option<aetherdroid_lab::VmLeaseGuard>,
    stopped: std::sync::atomic::AtomicBool,
    pub qmp_port: u16,
    pub adb_target: String,
}

impl RunningQemuInstance {
    pub fn spawn(
        qemu_bin: &Path,
        cfg: &InstanceConfig,
        image: &SystemImage,
        overlay_path: &Path,
        qmp_port: u16,
    ) -> Result<Self> {
        Self::spawn_with_policy(qemu_bin, cfg, image, overlay_path, qmp_port, None)
    }

    pub fn spawn_with_policy(
        qemu_bin: &Path,
        cfg: &InstanceConfig,
        image: &SystemImage,
        overlay_path: &Path,
        qmp_port: u16,
        policy_override: Option<aetherdroid_lab::GraphicsPolicyMode>,
    ) -> Result<Self> {
        let policy_mode = aetherdroid_lab::GraphicsPolicyMode::resolve_from_env(policy_override)?;
        let coordinator = aetherdroid_lab::LabCoordinator::open_default()?;
        let mut effective_cfg = cfg.clone();
        if policy_mode == aetherdroid_lab::GraphicsPolicyMode::SafeSoftwareQa {
            effective_cfg.display.headless = true;
            effective_cfg.graphics = GraphicsBackend::SwiftShader;
        }
        // Derive runtime_root strictly from the QEMU executable's own directory (never from another installation, P1-5).
        let runtime_root = qemu_bin.parent().map(Path::to_path_buf).ok_or_else(|| {
            BackendError::Unavailable(format!(
                "cannot determine parent directory for QEMU binary {}",
                qemu_bin.display()
            ))
        })?;
        let mut lease_guard =
            coordinator.preflight_and_acquire_vm(&aetherdroid_lab::VmLeaseRequest {
                backend: aetherdroid_lab::BackendRuntimeKind::QemuWhpx,
                agent_id: std::env::var("AETHER_AGENT_ID")
                    .unwrap_or_else(|_| "aetherdroidd".into()),
                workspace_path: std::env::current_dir()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                instance_id: cfg.id.to_string(),
                mode: policy_mode,
                requested_backend: effective_cfg.graphics,
                vcpus: cfg.vcpus.clamp(1, 16),
                ram_mb: cfg.ram_mb.clamp(1024, 16384),
                quickboot_enabled: false,
                encrypt_userdata: false,
                uses_snapshots: false,
                extra_features: Vec::new(),
                runtime_root,
                executable_override: Some(qemu_bin.to_path_buf()),
                daemon_exe: std::env::current_exe().ok(),
                owner_pid_override: None,
                owner_identity_override: None,
                hw_reservation_token: None,
            })?;
        let graphics_plan = lease_guard.graphics_plan.clone();
        let args = build_qemu_whpx_args(&effective_cfg, image, overlay_path, qmp_port)?;
        let mut cmd = Command::new(qemu_bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        for rm_key in &graphics_plan.env_remove {
            cmd.env_remove(rm_key);
        }
        for (k, v) in &graphics_plan.env_set {
            cmd.env(k, v);
        }
        #[cfg(windows)]
        let job = aether_runtime::win_job::ProcessJobObject::new().map_err(|e| {
            BackendError::Unavailable(format!("failed to create Windows Job Object: {e}"))
        })?;
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000 | 0x0000_0004);
        }
        let mut child = cmd.spawn()?;
        let pid = child.id();
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            if let Err(e) = job.assign(child.as_raw_handle()) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(BackendError::Unavailable(format!(
                    "failed to assign QEMU process {pid} to Job Object: {e}"
                )));
            }
        }
        // Atomic commit + pre-resume revalidation + thread resume inside ONE coordinator lock (P1-4).
        if let Err(e) = lease_guard.commit_attach_and_resume_vm(pid) {
            #[cfg(windows)]
            let _ = job.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::Lab(e));
        }
        let _ = aetherdroid_governor::apply_to_process(pid, cfg.mode, cfg.cpu_affinity, false);
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
            lease_guard: Some(lease_guard),
            stopped: std::sync::atomic::AtomicBool::new(false),
            qmp_port,
            adb_target: format!(
                "{}:{}",
                cfg.network.adb_bind_address, cfg.network.adb_host_port
            ),
        })
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn lease_id(&self) -> Option<uuid::Uuid> {
        self.lease_guard.as_ref().map(|g| g.lease.lease_id)
    }

    pub fn stop(&mut self) -> Result<()> {
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        if self.child.try_wait()?.is_none() {
            #[cfg(windows)]
            let job_err = self.job.terminate().err();
            let kill_err = self.child.kill().err();
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut exited = false;
            while Instant::now() < deadline {
                if self.child.try_wait()?.is_some() {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !exited {
                #[cfg(windows)]
                let detail = format!(
                    "QEMU VM PID {} failed to exit within 5s (job_err={:?}, kill_err={:?})",
                    self.pid(),
                    job_err,
                    kill_err
                );
                #[cfg(not(windows))]
                let detail = format!(
                    "QEMU VM PID {} failed to exit within 5s (kill_err={:?})",
                    self.pid(),
                    kill_err
                );
                return Err(BackendError::Unavailable(detail));
            }
        }
        if let Some(g) = self.lease_guard.take() {
            g.release()?;
        }
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

impl Drop for RunningQemuInstance {
    fn drop(&mut self) {
        if !self.stopped.swap(true, std::sync::atomic::Ordering::SeqCst) {
            if matches!(self.child.try_wait(), Ok(None)) {
                #[cfg(windows)]
                let _ = self.job.terminate();
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
            if let Some(g) = self.lease_guard.take() {
                let _ = g.release();
            }
        }
    }
}

/// Send a synthesized touch event via ADB (`input tap` / `input swipe`).
pub fn adb_send_touch(adb_bin: &Path, serial: &str, ev: &TouchEvent) -> Result<()> {
    let args: Vec<String> = match ev {
        TouchEvent::Down { x, y, .. } => vec![
            "-s".into(),
            serial.into(),
            "shell".into(),
            "input".into(),
            "tap".into(),
            x.to_string(),
            y.to_string(),
        ],
        TouchEvent::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_ms,
        } => vec![
            "-s".into(),
            serial.into(),
            "shell".into(),
            "input".into(),
            "swipe".into(),
            x1.to_string(),
            y1.to_string(),
            x2.to_string(),
            y2.to_string(),
            duration_ms.to_string(),
        ],
        TouchEvent::Move { .. } | TouchEvent::Up { .. } => return Ok(()),
    };
    let out = Command::new(adb_bin).args(&args).output()?;
    if !out.status.success() {
        return Err(BackendError::AdbFailed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    Ok(())
}

/// Install `.apk`, `.xapk`, `.apkm`, `.apks`, or a directory of split APKs via ADB.
pub fn install_android_package(
    adb_bin: &Path,
    serial: &str,
    package_path: &Path,
) -> Result<String> {
    let ext = package_path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    if ext == "apk" {
        let out = Command::new(adb_bin)
            .args([
                "-s",
                serial,
                "install",
                "-r",
                &package_path.to_string_lossy(),
            ])
            .output()?;
        if !out.status.success() {
            return Err(BackendError::AdbFailed(
                String::from_utf8_lossy(&out.stderr).to_string(),
            ));
        }
        return Ok(String::from_utf8_lossy(&out.stdout).to_string());
    }

    if matches!(ext.as_str(), "xapk" | "apkm" | "apks" | "zip") {
        let tmp = tempfile::tempdir()?;
        let f = File::open(package_path)?;
        let mut archive =
            zip::ZipArchive::new(f).map_err(|e| BackendError::Package(e.to_string()))?;
        let mut apks = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| BackendError::Package(e.to_string()))?;
            let name = entry
                .name()
                .map_err(|e| BackendError::Package(e.to_string()))?
                .to_string();
            if name.to_ascii_lowercase().ends_with(".apk") {
                let out_path = tmp.path().join(
                    Path::new(&name)
                        .file_name()
                        .unwrap_or_else(|| std::ffi::OsStr::new("split.apk")),
                );
                let mut out_file = File::create(&out_path)?;
                std::io::copy(&mut entry, &mut out_file)?;
                apks.push(out_path);
            }
        }
        if apks.is_empty() {
            return Err(BackendError::Package(
                "archive contains no .apk files".into(),
            ));
        }
        let mut cmd = Command::new(adb_bin);
        cmd.args(["-s", serial, "install-multiple", "-r"]);
        for apk in &apks {
            cmd.arg(apk);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(BackendError::AdbFailed(
                String::from_utf8_lossy(&out.stderr).to_string(),
            ));
        }
        return Ok(String::from_utf8_lossy(&out.stdout).to_string());
    }

    if package_path.is_dir() {
        let mut apks = Vec::new();
        for entry in fs::read_dir(package_path)? {
            let p = entry?.path();
            if p.extension().and_then(|s| s.to_str()) == Some("apk") {
                apks.push(p);
            }
        }
        if apks.is_empty() {
            return Err(BackendError::Package(
                "directory contains no .apk files".into(),
            ));
        }
        let mut cmd = Command::new(adb_bin);
        cmd.args(["-s", serial, "install-multiple", "-r"]);
        for apk in &apks {
            cmd.arg(apk);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(BackendError::AdbFailed(
                String::from_utf8_lossy(&out.stderr).to_string(),
            ));
        }
        return Ok(String::from_utf8_lossy(&out.stdout).to_string());
    }

    Err(BackendError::Package(format!(
        "unsupported package format: {}",
        package_path.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qemu_args_enforce_whpx_and_loopback_adb() {
        let mut cfg = InstanceConfig::new("test-1", "android-14", 5555);
        let img = SystemImage {
            id: "android-14".into(),
            name: "AOSP 14".into(),
            android_version: "14".into(),
            api_level: 34,
            arch: "x86_64".into(),
            kernel_path: None,
            initrd_path: None,
            disk_path: PathBuf::from("base.qcow2"),
            sha256: "00".into(),
            size_bytes: 1024,
            license: "Apache-2.0".into(),
            read_only: true,
        };
        let args = build_qemu_whpx_args(&cfg, &img, Path::new("overlay.qcow2"), 4444).unwrap();
        assert!(args.iter().any(|a| a.contains("accel=whpx")));
        assert!(args.iter().any(|a| a.contains("127.0.0.1:5555-:5555")));

        cfg.network.adb_bind_address = "0.0.0.0".into();
        assert!(build_qemu_whpx_args(&cfg, &img, Path::new("overlay.qcow2"), 4444).is_err());
    }
}
