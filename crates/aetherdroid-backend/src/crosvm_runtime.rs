//! Experimental opt-in `crosvm` (BSD-3-Clause) Windows WHPX runtime backend.
//!
//! This module implements the target permissive VMM architecture selected in
//! `docs/V1_LICENSING_ARCHITECTURE_DECISION.md` (Option C: `crosvm` WHPX +
//! FFMPEG-free `gfxstream` + `ANGLE` + `virtio-balloon` free-page reporting).
//!
//! **Status:** Experimental / opt-in only. It MUST NOT become the default
//! backend until live AetherOS VirtIO boot is demonstrated end-to-end.

use crate::{BackendError, Result};
use aetherdroid_core::{GraphicsBackend, InstanceConfig};
use aetherdroid_lab::LabCoordinator;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::Arc;

/// Graphics mode selection for `crosvm` (`rutabaga_gfx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrosvmGpuMode {
    /// Native 2D software framebuffer (`backend=2d` — Cuttlefish `pastel` guest SwiftShader).
    Software2d,
    /// Software QA mode (`virglrenderer` / `llvmpipe` — zero host Vulkan).
    SoftwareVirgl,
    /// Host `gfxstream` on Lavapipe software Vulkan (`libvulkan_lvp.dll` — zero HW GPU).
    GfxstreamLavapipe,
    /// Hardware-accelerated `gfxstream` (FFMPEG-free build).
    GfxstreamVulkan,
}

/// Guest image layout for `crosvm`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrosvmGuestLayout {
    /// Legacy Goldfish/Ranchu 6-slot PCI layout.
    RanchuLegacy,
    /// Cuttlefish-native GPT `os_disk.img` layout.
    CuttlefishGpt,
}

impl CrosvmGpuMode {
    pub fn from_graphics_backend(backend: GraphicsBackend) -> Self {
        match backend {
            GraphicsBackend::SwiftShader => Self::SoftwareVirgl,
            GraphicsBackend::Auto
            | GraphicsBackend::Vulkan
            | GraphicsBackend::Direct3d11
            | GraphicsBackend::Angle
            | GraphicsBackend::OpenGlEs => Self::GfxstreamVulkan,
        }
    }

    /// Capability-based GPU backend selection that fails closed to software/Lavapipe
    /// whenever `SafeSoftwareQa` or `driver_hold_blocks_hw` is active.
    pub fn select_for_policy(
        requested: GraphicsBackend,
        effective_policy: aetherdroid_lab::GraphicsPolicyMode,
        driver_hold_blocks_hw: bool,
        prefer_lavapipe: bool,
    ) -> Self {
        if effective_policy == aetherdroid_lab::GraphicsPolicyMode::SafeSoftwareQa
            || driver_hold_blocks_hw
            || requested == GraphicsBackend::SwiftShader
        {
            if prefer_lavapipe {
                Self::GfxstreamLavapipe
            } else {
                Self::Software2d
            }
        } else {
            Self::from_graphics_backend(requested)
        }
    }

    pub fn as_crosvm_gpu_arg(self, width: u32, height: u32) -> String {
        match self {
            Self::Software2d => {
                format!(
                    "backend=2d,max-num-displays=1,displays=[[mode=windowed[{width},{height}],hidden=true]]"
                )
            }
            Self::SoftwareVirgl => {
                format!("backend=virglrenderer,width={width},height={height},egl=true,gles=true")
            }
            Self::GfxstreamLavapipe | Self::GfxstreamVulkan => {
                format!(
                    "backend=gfxstream,max-num-displays=1,displays=[[mode=windowed[{width},{height}],hidden=true]],context-types=gfxstream-gles:gfxstream-vulkan:gfxstream-composer"
                )
            }
        }
    }

    /// Preventive Vulkan-loader environment hardening applied to `crosvm.exe` at spawn time
    /// so software modes cannot implicitly probe or load host hardware GPU Vulkan ICDs.
    pub fn preventive_vulkan_env(
        self,
    ) -> (
        &'static [&'static str],
        &'static [(&'static str, &'static str)],
    ) {
        match self {
            Self::Software2d | Self::SoftwareVirgl => (
                &[
                    "VK_ICD_FILENAMES",
                    "VK_DRIVER_FILES",
                    "VK_ADD_DRIVER_FILES",
                    "VK_INSTANCE_LAYERS",
                ],
                &[
                    ("VK_LOADER_DRIVERS_DISABLE", "*"),
                    ("VK_LOADER_LAYERS_DISABLE", "*"),
                ],
            ),
            Self::GfxstreamLavapipe => (&["VK_ICD_FILENAMES", "VK_ADD_DRIVER_FILES"], &[]),
            Self::GfxstreamVulkan => (&[], &[]),
        }
    }
}

/// Security profile for `crosvm` launches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CrosvmSecurityProfile {
    /// Production default: sandbox enabled, `androidboot.selinux=enforcing`.
    Production,
    /// Experimental/headless bring-up only: `--disable-sandbox`, `androidboot.selinux=permissive`.
    ExperimentalBringup,
}

impl CrosvmSecurityProfile {
    pub fn from_env() -> Self {
        if std::env::var("AETHERDROID_CROSVM_ALLOW_EXPERIMENTAL").as_deref() == Ok("1") {
            Self::ExperimentalBringup
        } else {
            Self::Production
        }
    }
}

/// Configuration for launching an Android guest under `crosvm` WHPX.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrosvmLaunchSpec {
    pub layout: CrosvmGuestLayout,
    pub crosvm_bin: PathBuf,
    pub kernel_path: PathBuf,
    pub initrd_path: Option<PathBuf>,
    pub os_disk_img: Option<PathBuf>,
    pub rootfs_img: PathBuf,
    pub encryptionkey_img: Option<PathBuf>,
    pub userdata_img: PathBuf,
    /// Optional 4 MiB zero stub disk used to pad `ranchu` PCI slots (`vdb`, `vdd`, `vde`)
    /// so `userdata.img` lands at `vdc` (`0000:00:03.0`) and `encryptionkey.img` (`metadata`)
    /// lands at `vdf` (`0000:00:06.0`) matching `/vendor/etc/fstab.ranchu`.
    pub stub_disk_img: Option<PathBuf>,
    pub vbmeta_params: Option<String>,
    pub security_profile: CrosvmSecurityProfile,
    pub cpus: u32,
    pub mem_mb: u32,
    pub width: u32,
    pub height: u32,
    pub gpu_mode: CrosvmGpuMode,
    pub enable_balloon: bool,
    pub enable_free_page_reporting: bool,
    pub adb_port: u16,
    pub host_guid: String,
    pub shm_fb_name: Option<String>,
    pub shm_mapping: Option<String>,
    pub shm_event: Option<String>,
    pub serial_log_path: Option<PathBuf>,
    pub logcat_log_path: Option<PathBuf>,
    pub control_socket: Option<String>,
}

impl CrosvmLaunchSpec {
    pub fn from_instance(
        crosvm_bin: PathBuf,
        kernel_path: PathBuf,
        initrd_path: Option<PathBuf>,
        rootfs_img: PathBuf,
        userdata_img: PathBuf,
        config: &InstanceConfig,
        adb_port: u16,
    ) -> Self {
        let encryptionkey_img = rootfs_img
            .parent()
            .map(|p| p.join("encryptionkey.img"))
            .filter(|p| p.exists());
        let vbmeta_params = rootfs_img
            .parent()
            .map(|p| p.join("VerifiedBootParams.textproto"))
            .filter(|p| p.is_file())
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|txt| {
                txt.lines()
                    .filter_map(|l| {
                        let l = l.trim();
                        if l.starts_with("param:") {
                            l.split('"').nth(1).map(str::to_string)
                        } else {
                            None
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.is_empty());
        Self {
            layout: CrosvmGuestLayout::RanchuLegacy,
            crosvm_bin,
            kernel_path,
            initrd_path,
            os_disk_img: None,
            rootfs_img,
            encryptionkey_img,
            userdata_img,
            stub_disk_img: None,
            vbmeta_params,
            security_profile: CrosvmSecurityProfile::from_env(),
            cpus: config.vcpus.max(1),
            mem_mb: config.ram_mb.max(512),
            width: config.display.width.max(320),
            height: config.display.height.max(240),
            gpu_mode: CrosvmGpuMode::from_graphics_backend(config.graphics),
            enable_balloon: true,
            enable_free_page_reporting: true,
            adb_port,
            host_guid: config.id.to_string(),
            shm_fb_name: Some(format!("aether_crosvm_fb_{}", config.id)),
            shm_mapping: None,
            shm_event: None,
            serial_log_path: None,
            logcat_log_path: None,
            control_socket: None,
        }
    }

    /// Build a Cuttlefish-native GPT `os_disk.img` launch specification.
    pub fn from_cuttlefish_instance(
        crosvm_bin: PathBuf,
        image_dir: &Path,
        instance_os_disk_img: PathBuf,
        config: &InstanceConfig,
        adb_port: u16,
        gpu_mode: CrosvmGpuMode,
    ) -> Self {
        let kernel_path = image_dir.join("kernel");
        let initrd_path = Some(image_dir.join("ramdisk-combined.img")).filter(|p| p.is_file());
        let vbmeta_params = std::fs::read_to_string(image_dir.join("vbmeta_params.txt"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self {
            layout: CrosvmGuestLayout::CuttlefishGpt,
            crosvm_bin,
            kernel_path,
            initrd_path,
            os_disk_img: Some(instance_os_disk_img.clone()),
            rootfs_img: instance_os_disk_img.clone(),
            encryptionkey_img: None,
            userdata_img: instance_os_disk_img,
            stub_disk_img: None,
            vbmeta_params,
            security_profile: CrosvmSecurityProfile::from_env(),
            cpus: config.vcpus.max(1),
            mem_mb: config.ram_mb.max(512),
            width: config.display.width.max(320),
            height: config.display.height.max(240),
            gpu_mode,
            enable_balloon: true,
            enable_free_page_reporting: true,
            adb_port,
            host_guid: config.id.to_string(),
            shm_fb_name: Some(format!("aether_crosvm_fb_{}", config.id)),
            shm_mapping: None,
            shm_event: None,
            serial_log_path: None,
            logcat_log_path: None,
            control_socket: None,
        }
    }

    /// Build deterministic `crosvm run` CLI arguments for Windows WHPX.
    ///
    /// Omits `--gpu` when `AETHERDROID_CROSVM_ALLOW_EXPERIMENTAL=1` is set for
    /// headless bring-up against a `crosvm.exe` built without `virgl_renderer`/`gfxstream`.
    pub fn build_args(&self) -> Vec<String> {
        let include_gpu =
            std::env::var("AETHERDROID_CROSVM_ALLOW_EXPERIMENTAL").as_deref() != Ok("1");
        self.build_args_with_gpu(include_gpu)
    }

    /// Build deterministic `crosvm run` CLI arguments with explicit GPU flag control.
    pub fn build_args_with_gpu(&self, include_gpu: bool) -> Vec<String> {
        let subcmd = if cfg!(windows) { "run-mp" } else { "run" };
        let format_block = |p: &Path, ro: bool| -> String {
            format!(
                "path={},ro={},sparse=false",
                p.display(),
                if ro { "true" } else { "false" }
            )
        };
        let mut args = vec![subcmd.to_string()];
        if self.security_profile == CrosvmSecurityProfile::ExperimentalBringup {
            args.push("--disable-sandbox".to_string());
        }
        args.extend([
            "--hypervisor".to_string(),
            "whpx".to_string(),
            "--cpus".to_string(),
            self.cpus.to_string(),
            "--mem".to_string(),
            self.mem_mb.to_string(),
        ]);

        if self.layout == CrosvmGuestLayout::CuttlefishGpt {
            let disk = self.os_disk_img.as_deref().unwrap_or(&self.rootfs_img);
            args.push("--block".to_string());
            args.push(format_block(disk, false));

            if include_gpu {
                args.push("--gpu".to_string());
                args.push(self.gpu_mode.as_crosvm_gpu_arg(self.width, self.height));
            }
            if !self.enable_balloon {
                args.push("--no-balloon".to_string());
            } else if self.enable_free_page_reporting {
                args.push("--balloon-page-reporting".to_string());
            }
            if let Some(ref serial_path) = self.serial_log_path {
                args.push("--serial".to_string());
                args.push(format!(
                    "type=file,path={},console,earlycon",
                    serial_path.display()
                ));
            }
            if let Some(ref logcat_path) = self.logcat_log_path {
                args.push("--serial".to_string());
                args.push("type=sink,hardware=virtio-console,num=1".to_string());
                args.push("--serial".to_string());
                args.push("type=sink,hardware=virtio-console,num=2".to_string());
                args.push("--serial".to_string());
                args.push(format!(
                    "type=file,path={},hardware=virtio-console,num=3",
                    logcat_path.display()
                ));
            }
            if let Some(initrd) = &self.initrd_path {
                args.push("--initrd".to_string());
                args.push(initrd.display().to_string());
            }
            if let Some(sock) = &self.control_socket {
                args.push("--socket".to_string());
                args.push(sock.clone());
            }
            let vbmeta_extra = self
                .vbmeta_params
                .as_deref()
                .map(|s| format!(" {s}"))
                .unwrap_or_default();
            let selinux_mode = match self.security_profile {
                CrosvmSecurityProfile::Production => "enforcing",
                CrosvmSecurityProfile::ExperimentalBringup => "permissive",
            };
            let (egl_prop, vulkan_prop, gltransport_extra) = match self.gpu_mode {
                CrosvmGpuMode::Software2d | CrosvmGpuMode::SoftwareVirgl => ("angle", "pastel", ""),
                CrosvmGpuMode::GfxstreamLavapipe | CrosvmGpuMode::GfxstreamVulkan => (
                    "angle",
                    "ranchu",
                    " androidboot.hardware.gltransport=virtio-gpu-asg",
                ),
            };
            args.push("--params".to_string());
            args.push(format!(
                "console=ttyS0 earlycon=uart8250,io,0x3f8,115200n8 printk.devkmsg=on panic=-1 8250.nr_uarts=1 binder.impl=rust loop.max_part=7 init=/init androidboot.force_normal_boot=1{vbmeta_extra} androidboot.vendor.apex.com.android.hardware.gatekeeper=com.android.hardware.gatekeeper.nonsecure androidboot.vendor.apex.com.android.hardware.graphics.composer=com.android.hardware.graphics.composer.ranchu androidboot.vendor.apex.com.android.hardware.keymint=com.android.hardware.keymint.rust_nonsecure androidboot.vendor.apex.com.android.hardware.secure_element=com.android.hardware.secure_element androidboot.vendor.apex.com.android.hardware.strongbox=none androidboot.vendor.apex.com.google.emulated.camera.provider.hal=com.google.emulated.camera.provider.hal androidboot.hardware=cutf_cvm androidboot.fstab_suffix=cf.f2fs.hctr2 androidboot.slot_suffix=_a androidboot.boot_devices=pci0000:00/0000:00:01.0,pci0000:00/0000:00:02.0,pci0000:00/0000:00:03.0,pci0000:00/0000:00:04.0,pci0000:00/0000:00:05.0,pci0000:00/0000:00:06.0 androidboot.lcd_density=240 androidboot.hw_timeout_multiplier=3 androidboot.enable_confirmationui=0 androidboot.serialno=AETHERCROSVM01 androidboot.cpuvulkan.version=4206592 androidboot.hardware.gralloc=minigbm androidboot.hardware.hwcomposer=ranchu androidboot.hardware.hwcomposer.display_finder_mode=drm androidboot.hardware.hwcomposer.display_framebuffer_format=rgba androidboot.hardware.egl={egl_prop} androidboot.hardware.vulkan={vulkan_prop}{gltransport_extra} androidboot.opengles.version=196609 androidboot.selinux={selinux_mode}"
            ));
            args.push(self.kernel_path.display().to_string());
            return args;
        }

        // 0000:00:01.0 (vda): system.img
        args.push("--block".to_string());
        args.push(format_block(&self.rootfs_img, true));
        if let Some(stub) = &self.stub_disk_img {
            // 0000:00:02.0 (vdb): stub
            args.push("--block".to_string());
            args.push(format_block(stub, true));
        }
        // 0000:00:03.0 (vdc when stub present): userdata.img
        args.push("--block".to_string());
        args.push(format_block(&self.userdata_img, false));
        if let Some(stub) = &self.stub_disk_img {
            // 0000:00:04.0 (vdd) & 0000:00:05.0 (vde): stubs
            args.push("--block".to_string());
            args.push(format_block(stub, true));
            args.push("--block".to_string());
            args.push(format_block(stub, true));
        }
        if let Some(enc) = &self.encryptionkey_img {
            // 0000:00:06.0 (vdf when stubs present): encryptionkey.img (metadata)
            args.push("--block".to_string());
            args.push(format_block(enc, false));
        }
        args.extend([
            "--vsock".to_string(),
            format!("cid={}", 3 + (self.adb_port % 1000)),
            "--host-guid".to_string(),
            self.host_guid.clone(),
        ]);

        if include_gpu {
            args.push("--gpu".to_string());
            args.push(self.gpu_mode.as_crosvm_gpu_arg(self.width, self.height));
        }

        if !self.enable_balloon {
            args.push("--no-balloon".to_string());
        } else if self.enable_free_page_reporting {
            args.push("--balloon-page-reporting".to_string());
        }

        if let Some(initrd) = &self.initrd_path {
            args.push("--initrd".to_string());
            args.push(initrd.display().to_string());
        }

        if let Some(sock) = &self.control_socket {
            args.push("--socket".to_string());
            args.push(sock.clone());
        }

        args.push("--params".to_string());
        let vbmeta_extra = self
            .vbmeta_params
            .as_deref()
            .map(|s| format!(" {s}"))
            .unwrap_or_default();
        let selinux_mode = match self.security_profile {
            CrosvmSecurityProfile::Production => "enforcing",
            CrosvmSecurityProfile::ExperimentalBringup => "permissive",
        };
        args.push(format!(
            "console=ttyS0 earlycon=uart8250,io,0x3f8,115200n8 androidboot.hardware=ranchu androidboot.selinux={} androidboot.boot_devices=pci0000:00/0000:00:01.0,pci0000:00/0000:00:02.0,pci0000:00/0000:00:03.0,pci0000:00/0000:00:04.0,pci0000:00/0000:00:05.0,pci0000:00/0000:00:06.0 androidboot.lcd_density=240 androidboot.qemu=1 aetherdroid.width={} aetherdroid.height={}{}",
            selinux_mode, self.width, self.height, vbmeta_extra
        ));
        args.push(self.kernel_path.display().to_string());
        args
    }
}

/// Fail-closed preflight check before any `crosvm` launch:
/// 1. Verifies `crosvm.exe` and `kernel_path` exist on disk.
/// 2. Enforces `LabCoordinator` safety policy (Driver Hold / Active Games).
pub fn preflight_crosvm_launch(spec: &CrosvmLaunchSpec, instance_id: &str) -> Result<()> {
    let allow_experimental =
        std::env::var("AETHERDROID_CROSVM_ALLOW_EXPERIMENTAL").as_deref() == Ok("1");
    preflight_crosvm_launch_with_probe(spec, instance_id, allow_experimental, || {
        aetherdroid_lab::try_detect_active_gaming_processes().map_err(|e| e.to_string())
    })
}

pub fn preflight_crosvm_launch_with_probe<F>(
    spec: &CrosvmLaunchSpec,
    _instance_id: &str,
    allow_experimental: bool,
    active_games_probe: F,
) -> Result<()>
where
    F: FnOnce() -> std::result::Result<Vec<aetherdroid_lab::ObservedProcess>, String>,
{
    if !spec.crosvm_bin.exists() {
        return Err(BackendError::Unavailable(format!(
            "experimental crosvm binary not found at {}",
            spec.crosvm_bin.display()
        )));
    }
    if !spec.kernel_path.exists() {
        return Err(BackendError::Unavailable(format!(
            "crosvm guest kernel not found at {}",
            spec.kernel_path.display()
        )));
    }
    if spec.layout == CrosvmGuestLayout::CuttlefishGpt {
        let disk = spec.os_disk_img.as_deref().unwrap_or(&spec.rootfs_img);
        if !disk.is_file() {
            return Err(BackendError::Unavailable(format!(
                "crosvm Cuttlefish os_disk.img not found at {}",
                disk.display()
            )));
        }
    } else {
        if !spec.rootfs_img.is_file() {
            return Err(BackendError::Unavailable(format!(
                "crosvm guest rootfs/system image not found at {}",
                spec.rootfs_img.display()
            )));
        }
        if !spec.userdata_img.is_file() {
            return Err(BackendError::Unavailable(format!(
                "crosvm guest userdata image not found at {}",
                spec.userdata_img.display()
            )));
        }
    }

    if allow_experimental && spec.gpu_mode == CrosvmGpuMode::GfxstreamVulkan {
        return Err(BackendError::Unavailable(
            "AETHERDROID_CROSVM_ALLOW_EXPERIMENTAL=1 is restricted to software/headless bring-up (cannot force GfxstreamVulkan)"
                .to_string(),
        ));
    }
    if !allow_experimental && !has_colocated_gfxstream_dll(&spec.crosvm_bin) {
        return Err(BackendError::Unavailable(
            "crosvm.exe lacks colocated gfxstream DLL; set AETHERDROID_CROSVM_ALLOW_EXPERIMENTAL=1 only for headless bring-up"
                .to_string(),
        ));
    }
    let coordinator = LabCoordinator::open_default()?;
    let status = coordinator.status()?;
    let active_games = active_games_probe().map_err(|e| {
        BackendError::Unavailable(format!(
            "LabCoordinator active-game enumeration failed (failing closed): {e}"
        ))
    })?;
    let hw_gpu_blocked =
        spec.gpu_mode == CrosvmGpuMode::GfxstreamVulkan && status.driver_hold_blocks_hw_qa;
    if status.emergency_stop_active || hw_gpu_blocked || !active_games.is_empty() {
        return Err(BackendError::Unavailable(
            "LabCoordinator blocked crosvm launch (Emergency Stop, Driver Hold, or Active Game)"
                .to_string(),
        ));
    }
    Ok(())
}

/// Managed `crosvm.exe` child-process handle with Job Object isolation and clean Drop termination.
pub struct CrosvmInstanceHandle {
    child: std::process::Child,
    #[cfg(windows)]
    job: Option<Arc<crate::aether_runtime::win_job::ProcessJobObject>>,
    pub crosvm_bin: PathBuf,
    pub instance_id: String,
    pub effective_policy: aetherdroid_lab::GraphicsPolicyMode,
    pub pid: u32,
    pub control_pipe: String,
    pub adb_port: u16,
    pub gpu_mode: CrosvmGpuMode,
    pub mem_mb: u32,
    pub shm_fb_name: Option<String>,
    pub shm_mapping: Option<String>,
    pub shm_event: Option<String>,
    lease_guard: Option<aetherdroid_lab::VmLeaseGuard>,
}

impl CrosvmInstanceHandle {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn lease_id(&self) -> Option<uuid::Uuid> {
        self.lease_guard.as_ref().map(|g| g.lease.lease_id)
    }

    #[cfg(windows)]
    pub fn job_handle(&self) -> Option<Arc<crate::aether_runtime::win_job::ProcessJobObject>> {
        self.job.clone()
    }

    /// Returns `Ok(true)` if the `crosvm.exe` process is still running, `Ok(false)` if exited.
    pub fn is_running(&mut self) -> Result<bool> {
        match self.child.try_wait() {
            Ok(None) => Ok(true),
            Ok(Some(_)) => Ok(false),
            Err(e) => Err(BackendError::Unavailable(format!(
                "failed to query crosvm.exe status: {e}"
            ))),
        }
    }

    /// Build `crosvm balloon <target_bytes> <control_pipe>` arguments for VirtIO ballooning.
    pub fn balloon_target_args(control_pipe: &str, target_bytes: u64) -> Vec<String> {
        vec![
            "balloon".to_string(),
            target_bytes.to_string(),
            control_pipe.to_string(),
        ]
    }

    pub fn stop_args(&self) -> Vec<String> {
        vec!["stop".to_string(), self.control_pipe.clone()]
    }

    pub fn suspend_args(&self) -> Vec<String> {
        vec!["suspend".to_string(), self.control_pipe.clone()]
    }

    pub fn resume_args(&self) -> Vec<String> {
        vec!["resume".to_string(), self.control_pipe.clone()]
    }

    /// Send a VirtIO balloon target update via `crosvm balloon <target_bytes> <control_pipe>`.
    pub fn set_balloon_target(&self, target_bytes: u64) -> Result<()> {
        let args = Self::balloon_target_args(&self.control_pipe, target_bytes);
        let status = std::process::Command::new(&self.crosvm_bin)
            .args(&args)
            .status()
            .map_err(|e| {
                BackendError::Unavailable(format!("failed to invoke crosvm balloon: {e}"))
            })?;
        if !status.success() {
            return Err(BackendError::Unavailable(format!(
                "crosvm balloon exited with status {status}"
            )));
        }
        Ok(())
    }

    /// Terminate the `crosvm.exe` process gracefully via `adb shell reboot -p` first,
    /// then fall back to `kill()` with a bounded reap timeout.
    pub fn stop(&mut self) -> Result<()> {
        if self.is_running()? && self.adb_port > 0 {
            let adb_exe = self
                .crosvm_bin
                .parent()
                .and_then(|p| p.parent())
                .map(|rt| {
                    rt.join("android-sdk")
                        .join("platform-tools")
                        .join("adb.exe")
                })
                .filter(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from("adb"));
            let serial = format!("127.0.0.1:{}", self.adb_port);
            let _ = std::process::Command::new(&adb_exe)
                .args(["-s", &serial, "shell", "reboot", "-p"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
            let graceful_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while std::time::Instant::now() < graceful_deadline {
                if !self.is_running()? {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        if self.is_running()? {
            #[cfg(windows)]
            if let Some(ref job) = self.job {
                let _ = job.terminate();
            }
            let _ = self.child.kill();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let res = loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break Ok(()),
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Ok(None) => {
                    break Err(BackendError::Unavailable(
                        "timed out waiting for crosvm.exe to exit".to_string(),
                    ));
                }
                Err(e) => {
                    break Err(BackendError::Unavailable(format!(
                        "failed to reap crosvm.exe: {e}"
                    )));
                }
            }
        };
        if res.is_ok() {
            drop(self.lease_guard.take());
        }
        res
    }

    /// Reconcile a confirmed unexpected VM exit and persist GPU device-loss interlock if hardware GPU was active.
    pub fn handle_unexpected_exit(&mut self) -> Result<Option<String>> {
        let status = match self.child.try_wait() {
            Ok(Some(st)) => st,
            Ok(None) | Err(_) => {
                return Err(BackendError::Unavailable(format!(
                    "refusing unexpected-exit cleanup for crosvm PID {}: process exit is not confirmed",
                    self.pid
                )));
            }
        };
        if self.gpu_mode == CrosvmGpuMode::GfxstreamVulkan {
            let sig = "crosvm_unexpected_hardware_gpu_exit";
            match LabCoordinator::open_default().and_then(|c| {
                c.record_gpu_device_loss(
                    &self.instance_id,
                    self.pid,
                    self.effective_policy,
                    sig,
                    status.code(),
                )
            }) {
                Ok(_) => {
                    drop(self.lease_guard.take());
                    return Ok(Some(sig.to_string()));
                }
                Err(e) => {
                    if let Some(ref mut g) = self.lease_guard {
                        g.mark_unresolved_device_loss(format!("{sig}: {e}"));
                    }
                    return Err(BackendError::Lab(e));
                }
            }
        }
        drop(self.lease_guard.take());
        Ok(None)
    }
}

impl Drop for CrosvmInstanceHandle {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// Spawn a `crosvm.exe` instance after enforcing the fail-closed `preflight_crosvm_launch` gate
/// and acquiring a `LabCoordinator` VM lease + graphics-policy environment isolation.
pub fn spawn_crosvm_instance(
    spec: &CrosvmLaunchSpec,
    instance_id: &str,
    control_pipe: String,
    policy_mode: aetherdroid_lab::GraphicsPolicyMode,
    requested_backend: aetherdroid_core::GraphicsBackend,
) -> Result<CrosvmInstanceHandle> {
    preflight_crosvm_launch(spec, instance_id)?;
    let coordinator = LabCoordinator::open_default()?;
    // Unmanifested crosvm.exe intentionally uses QemuWhpx fallback policy so automated QA modes
    // fail closed until crosvm.exe is pinned in the trusted manifest.
    let mut lease_guard =
        coordinator.preflight_and_acquire_vm(&aetherdroid_lab::VmLeaseRequest {
            backend: aetherdroid_lab::BackendRuntimeKind::QemuWhpx,
            agent_id: std::env::var("AETHER_AGENT_ID").unwrap_or_else(|_| "aetherdroidd".into()),
            workspace_path: std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            instance_id: instance_id.to_string(),
            mode: policy_mode,
            requested_backend,
            vcpus: spec.cpus.clamp(1, 16),
            ram_mb: spec.mem_mb.clamp(1024, 16384),
            quickboot_enabled: false,
            encrypt_userdata: false,
            uses_snapshots: false,
            extra_features: Vec::new(),
            runtime_root: spec
                .crosvm_bin
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            executable_override: Some(spec.crosvm_bin.clone()),
            daemon_exe: std::env::current_exe().ok(),
            owner_pid_override: None,
            owner_identity_override: None,
            hw_reservation_token: None,
        })?;
    let effective_socket = spec.control_socket.clone().unwrap_or(control_pipe);
    let mut launch_spec = spec.clone();
    launch_spec.control_socket = Some(effective_socket.clone());
    let args = launch_spec.build_args();
    let mut cmd = std::process::Command::new(&spec.crosvm_bin);
    cmd.args(&args);
    if let Some(crosvm_dir) = spec.crosvm_bin.parent() {
        let mut path_parts = vec![crosvm_dir.display().to_string()];
        if let Some(runtime_dir) = crosvm_dir.parent() {
            let lib64 = runtime_dir.join("aether-runtime").join("lib64");
            for sub in [
                lib64.join("vulkan"),
                lib64.join("gles_swiftshader"),
                lib64.clone(),
            ] {
                if sub.is_dir() {
                    path_parts.push(sub.display().to_string());
                }
            }
        }
        let cur_path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("{};{cur_path}", path_parts.join(";")));
    }
    if spec.adb_port > 0 {
        cmd.env(
            "AETHERDROID_CROSVM_ADB_HOST_PORT",
            spec.adb_port.to_string(),
        );
    }
    if let (Some(map), Some(evt)) = (&spec.shm_mapping, &spec.shm_event) {
        cmd.env("AETHERDROID_CROSVM_SHM_MAP", map);
        cmd.env("AETHERDROID_CROSVM_SHM_EVT", evt);
    }
    for rm_key in &lease_guard.graphics_plan.env_remove {
        cmd.env_remove(rm_key);
    }
    for (k, v) in &lease_guard.graphics_plan.env_set {
        cmd.env(k, v);
    }
    // Apply preventive Vulkan-loader isolation AFTER graphics_plan so Software2d/SoftwareVirgl
    // can never probe host Vulkan ICDs and Lavapipe cannot inherit ambient VK_ICD_FILENAMES.
    let (vk_remove, vk_set) = spec.gpu_mode.preventive_vulkan_env();
    for rm_key in vk_remove {
        cmd.env_remove(rm_key);
    }
    for (k, v) in vk_set {
        cmd.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000 | 0x0000_0004);
    }
    let mut child = cmd.spawn().map_err(|e| {
        BackendError::Unavailable(format!(
            "failed to spawn crosvm.exe at {}: {e}",
            spec.crosvm_bin.display()
        ))
    })?;
    let pid = child.id();
    #[cfg(windows)]
    let job = {
        use std::os::windows::io::AsRawHandle;
        let j = crate::aether_runtime::win_job::ProcessJobObject::new().map_err(|e| {
            let _ = child.kill();
            let _ = child.wait();
            BackendError::Unavailable(format!("failed to create crosvm Job Object: {e}"))
        })?;
        if let Err(e) = j.assign(child.as_raw_handle()) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::Unavailable(format!(
                "failed to assign suspended crosvm PID {pid} to Job Object: {e}"
            )));
        }
        Some(Arc::new(j))
    };
    if let Err(e) = lease_guard.commit_attach_and_resume_vm(pid) {
        #[cfg(windows)]
        if let Some(ref j) = job {
            let _ = j.terminate();
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(BackendError::Lab(e));
    }
    if lease_guard.graphics_plan.requires_post_spawn_dll_audit {
        if let Err(e) = lease_guard.verify_post_spawn_software_isolation(pid, false) {
            #[cfg(windows)]
            if let Some(ref j) = job {
                let _ = j.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(BackendError::Lab(e));
        }
    }
    Ok(CrosvmInstanceHandle {
        child,
        #[cfg(windows)]
        job,
        crosvm_bin: spec.crosvm_bin.clone(),
        instance_id: instance_id.to_string(),
        effective_policy: policy_mode,
        pid,
        control_pipe: effective_socket,
        adb_port: spec.adb_port,
        gpu_mode: spec.gpu_mode,
        mem_mb: spec.mem_mb,
        shm_fb_name: spec.shm_fb_name.clone(),
        shm_mapping: spec.shm_mapping.clone(),
        shm_event: spec.shm_event.clone(),
        lease_guard: Some(lease_guard),
    })
}

/// Check whether `libgfxstream_backend.dll` or `gfxstream_backend.dll` is colocated with `crosvm_bin`
/// or present in `GFXSTREAM_PATH`.
pub fn has_colocated_gfxstream_dll(crosvm_bin: &Path) -> bool {
    if let Some(parent) = crosvm_bin.parent() {
        if parent.join("libgfxstream_backend.dll").is_file()
            || parent.join("gfxstream_backend.dll").is_file()
        {
            return true;
        }
    }
    if let Some(gfx_dir) = std::env::var_os("GFXSTREAM_PATH") {
        let p = PathBuf::from(gfx_dir);
        if p.join("libgfxstream_backend.dll").is_file() || p.join("gfxstream_backend.dll").is_file()
        {
            return true;
        }
    }
    false
}

/// Locate an optional user-provided `crosvm.exe` binary if present.
pub fn find_crosvm_binary(custom_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = custom_dir {
        let candidate = dir.join("crosvm.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    if let Some(env_bin) = std::env::var_os("AETHERDROID_CROSVM_BIN")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(env_bin);
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut cur = exe.parent();
        for _ in 0..4 {
            if let Some(d) = cur {
                roots.push(d.to_path_buf());
                cur = d.parent();
            }
        }
    }
    for root in roots {
        let runtime_cand = root.join("runtime").join("crosvm").join("crosvm.exe");
        if runtime_cand.is_file() {
            return Some(runtime_cand);
        }
        if let Some(parent) = root.parent() {
            let sibling_cand = parent
                .join("aether-crosvm-src")
                .join("target")
                .join("release")
                .join("crosvm.exe");
            if sibling_cand.is_file() {
                return Some(sibling_cand);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec(gpu_mode: CrosvmGpuMode) -> CrosvmLaunchSpec {
        CrosvmLaunchSpec {
            layout: CrosvmGuestLayout::RanchuLegacy,
            crosvm_bin: PathBuf::from(r"C:\nonexistent\crosvm.exe"),
            kernel_path: PathBuf::from(r"C:\nonexistent\kernel-ranchu"),
            initrd_path: Some(PathBuf::from(r"C:\nonexistent\ramdisk.img")),
            os_disk_img: None,
            rootfs_img: PathBuf::from(r"C:\nonexistent\system.img"),
            encryptionkey_img: None,
            userdata_img: PathBuf::from(r"C:\nonexistent\userdata.img"),
            stub_disk_img: None,
            vbmeta_params: None,
            security_profile: CrosvmSecurityProfile::Production,
            cpus: 4,
            mem_mb: 2048,
            width: 1280,
            height: 720,
            gpu_mode,
            enable_balloon: true,
            enable_free_page_reporting: true,
            adb_port: 5555,
            host_guid: "00000000-0000-0000-0000-000000000001".to_string(),
            shm_fb_name: Some("aether_crosvm_fb_test".to_string()),
            shm_mapping: None,
            shm_event: None,
            serial_log_path: None,
            logcat_log_path: None,
            control_socket: None,
        }
    }

    #[test]
    fn builds_whpx_balloon_and_software_virgl_args() {
        let args = sample_spec(CrosvmGpuMode::SoftwareVirgl).build_args_with_gpu(true);
        assert!(args.windows(2).any(|w| w == ["--hypervisor", "whpx"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--host-guid", "00000000-0000-0000-0000-000000000001"]));
        assert!(!args.contains(&"--no-balloon".to_string()));
        assert!(args.contains(&"--balloon-page-reporting".to_string()));
        assert!(args
            .iter()
            .any(|a| a.contains("path=C:\\nonexistent\\system.img,ro=true")));
        assert_eq!(
            args.last().map(String::as_str),
            Some(r"C:\nonexistent\kernel-ranchu")
        );
        assert_eq!(
            args.get(args.len() - 3).map(String::as_str),
            Some("--params")
        );
        assert!(!args.contains(&"--disable-sandbox".to_string()));
        assert!(args
            .iter()
            .any(|a| a.contains("androidboot.selinux=enforcing")));
    }

    #[test]
    fn builds_gfxstream_vulkan_args_when_requested() {
        let args = sample_spec(CrosvmGpuMode::GfxstreamVulkan).build_args_with_gpu(true);
        assert!(args
            .iter()
            .any(|a| a.contains("backend=gfxstream,max-num-displays=1,displays=[[mode=windowed[1280,720],hidden=true]],context-types=gfxstream-gles:gfxstream-vulkan:gfxstream-composer")));
        let headless = sample_spec(CrosvmGpuMode::GfxstreamVulkan).build_args_with_gpu(false);
        assert!(!headless.contains(&"--gpu".to_string()));
    }

    #[test]
    fn preflight_fails_closed_when_crosvm_binary_missing() {
        let spec = sample_spec(CrosvmGpuMode::SoftwareVirgl);
        let err = preflight_crosvm_launch(&spec, "test-inst").unwrap_err();
        assert!(err
            .to_string()
            .contains("experimental crosvm binary not found"));
    }

    #[test]
    fn preflight_fails_closed_when_active_game_probe_errors() {
        let mut spec = sample_spec(CrosvmGpuMode::SoftwareVirgl);
        let exe = std::env::current_exe().unwrap();
        spec.crosvm_bin = exe.clone();
        spec.kernel_path = exe.clone();
        spec.rootfs_img = exe.clone();
        spec.userdata_img = exe;
        let err = preflight_crosvm_launch_with_probe(&spec, "test-inst", true, || {
            Err("CreateToolhelp32Snapshot failed".to_string())
        })
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("active-game enumeration failed (failing closed)"));
    }

    #[test]
    fn select_for_policy_never_allows_hw_vulkan_under_hold_or_safe_qa() {
        assert_eq!(
            CrosvmGpuMode::select_for_policy(
                GraphicsBackend::Vulkan,
                aetherdroid_lab::GraphicsPolicyMode::SafeSoftwareQa,
                false,
                true,
            ),
            CrosvmGpuMode::GfxstreamLavapipe
        );
        assert_eq!(
            CrosvmGpuMode::select_for_policy(
                GraphicsBackend::Auto,
                aetherdroid_lab::GraphicsPolicyMode::NormalConsumerGaming,
                true,
                false,
            ),
            CrosvmGpuMode::Software2d
        );
        assert_eq!(
            CrosvmGpuMode::select_for_policy(
                GraphicsBackend::Vulkan,
                aetherdroid_lab::GraphicsPolicyMode::SingleInstanceHardwareTest,
                false,
                false,
            ),
            CrosvmGpuMode::GfxstreamVulkan
        );
    }

    #[test]
    fn balloon_target_args_and_spawn_fail_closed() {
        let args = CrosvmInstanceHandle::balloon_target_args(
            r"\\.\pipe\aether_crosvm_1",
            1024 * 1024 * 512,
        );
        assert_eq!(
            args,
            vec!["balloon", "536870912", r"\\.\pipe\aether_crosvm_1"]
        );

        let spec = sample_spec(CrosvmGpuMode::SoftwareVirgl);
        let err = spawn_crosvm_instance(
            &spec,
            "test-inst",
            r"\\.\pipe\aether_crosvm_1".to_string(),
            aetherdroid_lab::GraphicsPolicyMode::SafeSoftwareQa,
            aetherdroid_core::GraphicsBackend::SwiftShader,
        )
        .err()
        .expect("spawn_crosvm_instance must fail closed when binary is missing");
        assert!(err
            .to_string()
            .contains("experimental crosvm binary not found"));
    }

    #[test]
    fn colocated_gfxstream_dll_and_preflight_gate() {
        let dir = std::env::temp_dir().join(format!("aether_crosvm_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake_crosvm = dir.join("crosvm.exe");
        let fake_kernel = dir.join("kernel-ranchu");
        let fake_rootfs = dir.join("system.img");
        let fake_userdata = dir.join("userdata.img");
        std::fs::write(&fake_crosvm, b"stub").unwrap();
        std::fs::write(&fake_kernel, b"stub").unwrap();
        std::fs::write(&fake_rootfs, b"stub").unwrap();
        std::fs::write(&fake_userdata, b"stub").unwrap();

        assert!(!has_colocated_gfxstream_dll(&fake_crosvm));
        let mut spec = sample_spec(CrosvmGpuMode::GfxstreamVulkan);
        spec.crosvm_bin = fake_crosvm.clone();
        spec.kernel_path = fake_kernel;
        spec.rootfs_img = fake_rootfs;
        spec.userdata_img = fake_userdata;

        // Experimental override must not allow GfxstreamVulkan.
        let err_exp =
            preflight_crosvm_launch_with_probe(&spec, "test-inst", true, || Ok(Vec::new()))
                .unwrap_err();
        assert!(err_exp
            .to_string()
            .contains("restricted to software/headless bring-up"));

        // Without colocated DLL and allow_experimental=false, preflight must fail closed.
        let err = preflight_crosvm_launch_with_probe(&spec, "test-inst", false, || Ok(Vec::new()))
            .unwrap_err();
        assert!(err.to_string().contains("lacks colocated gfxstream DLL"));

        // With colocated libgfxstream_backend.dll, has_colocated_gfxstream_dll returns true
        // and preflight proceeds past the gfxstream check to the LabCoordinator gate.
        std::fs::write(dir.join("libgfxstream_backend.dll"), b"stub").unwrap();
        assert!(has_colocated_gfxstream_dll(&fake_crosvm));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preventive_vulkan_env_blocks_hw_icd_loading_in_software_modes() {
        let (rm_2d, set_2d) = CrosvmGpuMode::Software2d.preventive_vulkan_env();
        assert!(rm_2d.contains(&"VK_ICD_FILENAMES"));
        assert!(rm_2d.contains(&"VK_DRIVER_FILES"));
        assert!(rm_2d.contains(&"VK_ADD_DRIVER_FILES"));
        assert!(set_2d.contains(&("VK_LOADER_DRIVERS_DISABLE", "*")));
        assert!(set_2d.contains(&("VK_LOADER_LAYERS_DISABLE", "*")));

        let (rm_lvp, set_lvp) = CrosvmGpuMode::GfxstreamLavapipe.preventive_vulkan_env();
        assert!(rm_lvp.contains(&"VK_ICD_FILENAMES"));
        assert!(rm_lvp.contains(&"VK_ADD_DRIVER_FILES"));
        assert!(!rm_lvp.contains(&"VK_DRIVER_FILES"));
        assert!(set_lvp.is_empty());

        // Driver hold MUST force Software2d even if Vulkan was requested under a HW policy.
        assert_eq!(
            CrosvmGpuMode::select_for_policy(
                GraphicsBackend::Vulkan,
                aetherdroid_lab::GraphicsPolicyMode::SingleInstanceHardwareTest,
                true,
                false,
            ),
            CrosvmGpuMode::Software2d
        );
    }
}
