//! Pluggable hypervisor/runtime backends (`WhpxNativeBackend`, `QemuWhpxBackend`),
//! loopback ADB bridge, and APK / Split-APK / XAPK / APKM package installer.

use aetherdroid_core::{BackendKind, GraphicsBackend, InstanceConfig, SystemImage};
use aetherdroid_input::TouchEvent;
use aetherdroid_security::validate_adb_policy;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum BackendError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("security policy rejected launch: {0}")]
    Security(#[from] aetherdroid_security::SecurityError),
    #[error("whpx error: {0}")]
    Whpx(#[from] aetherdroid_whpx::WhpxError),
    #[error("backend unavailable: {0}")]
    Unavailable(String),
    #[error("adb command failed: {0}")]
    AdbFailed(String),
    #[error("package error: {0}")]
    Package(String),
}

pub type Result<T> = std::result::Result<T, BackendError>;

/// Detected host runtime capabilities across pluggable backends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendProbe {
    pub whpx_available: bool,
    pub qemu_path: Option<PathBuf>,
    pub adb_path: Option<PathBuf>,
    pub recommended_backend: BackendKind,
}

impl BackendProbe {
    pub fn detect() -> Self {
        let whpx_available = aetherdroid_whpx::query_capabilities()
            .map(|c| c.hypervisor_present)
            .unwrap_or(false);
        let qemu_path = find_binary(&[
            "qemu-system-x86_64.exe",
            "qemu-system-x86_64",
            r"C:\Program Files\qemu\qemu-system-x86_64.exe",
        ]);
        let adb_path = find_binary(&[
            "adb.exe",
            "adb",
            r"C:\Users\Zhen Li\.gemini\antigravity\scratch\aetherdroid\tools\platform-tools\adb.exe",
            r"C:\Users\Zhen Li\AppData\Local\Android\Sdk\platform-tools\adb.exe",
        ]);
        let recommended_backend = if qemu_path.is_some() && whpx_available {
            BackendKind::QemuWhpx
        } else if whpx_available {
            BackendKind::WhpxNative
        } else {
            BackendKind::QemuWhpx
        };
        Self {
            whpx_available,
            qemu_path,
            adb_path,
            recommended_backend,
        }
    }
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
        // Copy-on-Write QCOW2 disk overlay over shared read-only base image
        "-drive".into(),
        format!(
            "file={},if=virtio,cache=writeback,aio=threads",
            overlay_path.display()
        ),
        // Localhost-only ADB forwarding (never 0.0.0.0)
        "-netdev".into(),
        format!(
            "user,id=net0,hostfwd=tcp:{}:{}-:5555",
            cfg.network.adb_bind_address, cfg.network.adb_host_port
        ),
        "-device".into(),
        "virtio-net-pci,netdev=net0".into(),
        // Localhost QMP control socket for pause/resume/ballooning/screenshots
        "-qmp".into(),
        format!("tcp:127.0.0.1:{qmp_port},server,nowait"),
    ];

    // Direct kernel boot if provided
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

    // Graphics & headless AFK configuration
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
        let args = build_qemu_whpx_args(cfg, image, overlay_path, qmp_port)?;
        let child = Command::new(qemu_bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let pid = child.id();
        // Immediately apply governor affinity & priority policy
        let _ = aetherdroid_governor::apply_to_process(pid, cfg.mode, cfg.cpu_affinity, false);
        Ok(Self {
            child,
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

    pub fn stop(&mut self) -> Result<()> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        Ok(())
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

/// Install `.apk`, `.xapk`, `.apkm`, or a directory of split APKs via ADB.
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

    if ext == "xapk" || ext == "apkm" || ext == "zip" {
        let tmp = tempfile::tempdir()?;
        let f = File::open(package_path)?;
        let mut archive =
            zip::ZipArchive::new(f).map_err(|e| BackendError::Package(e.to_string()))?;
        let mut apks = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive
                .by_index(i)
                .map_err(|e| BackendError::Package(e.to_string()))?;
            let name = entry.name().to_string();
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

        // Wildcard ADB bind must be rejected by security policy
        cfg.network.adb_bind_address = "0.0.0.0".into();
        assert!(build_qemu_whpx_args(&cfg, &img, Path::new("overlay.qcow2"), 4444).is_err());
    }
}
