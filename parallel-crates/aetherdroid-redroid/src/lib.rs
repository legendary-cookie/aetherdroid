//! Optional experimental **ReDroid** Android container backend implementing
//! `aetherdroid_contracts::RuntimeBackend`.
//!
//! Designed strictly for high-density headless AFK, CI testing, and local AI agent farms
//! on Linux hosts or dedicated Linux VMs (never mandatory; never modifies production
//! TrueNAS or Proxmox host OS packages).

use aetherdroid_contracts::{
    BackendHealth, BackendInstanceHandle, BackendLaunchSpec, ContractError, ContractResult,
    RuntimeBackend, RuntimeCapabilities,
};
use aetherdroid_core::{GraphicsBackend, InstanceState};
use chrono::Utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

pub const MANAGED_LABEL: &str = "managed-by=aetherdroid-redroid";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerEngine {
    Docker,
    Podman,
}

impl ContainerEngine {
    pub fn binary(self) -> &'static str {
        match self {
            ContainerEngine::Docker => "docker",
            ContainerEngine::Podman => "podman",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReDroidHostProbe {
    pub host_os: String,
    pub engine: Option<ContainerEngine>,
    pub binderfs_present: bool,
    pub dri_render_node: Option<String>,
    pub overlayfs_supported: bool,
    pub ready_for_live_containers: bool,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReDroidRunSpec {
    pub engine: ContainerEngine,
    pub container_name: String,
    pub image_ref: String,
    pub adb_loopback_port: u16,
    pub argv: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DensityComparison {
    pub host_usable_ram_mb: u64,
    pub estimated_whpx_vms: usize,
    pub estimated_redroid_containers: usize,
    pub density_multiplier: f32,
}

pub const DEFAULT_ALLOWED_IMAGE_PREFIXES: &[&str] = &["redroid/redroid:"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReDroidConfig {
    pub engine: ContainerEngine,
    /// When `true`, `launch()` validates & records specs without spawning real containers (safe CI/dry-run).
    pub dry_run: bool,
    pub shared_data_base_dir: Option<PathBuf>,
    pub docker_network: String,
    pub pids_limit: u32,
    pub allow_privileged: bool,
    /// Strict OCI image prefixes permitted for privileged container launches (default: `["redroid/redroid:"]`).
    pub allowed_image_prefixes: Vec<String>,
}

impl Default for ReDroidConfig {
    fn default() -> Self {
        Self {
            engine: ContainerEngine::Docker,
            dry_run: true,
            shared_data_base_dir: None,
            docker_network: "bridge".into(),
            pids_limit: 512,
            allow_privileged: false, // Explicit opt-in required!
            allowed_image_prefixes: DEFAULT_ALLOWED_IMAGE_PREFIXES
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }
}

fn validate_network_name(net: &str) -> ContractResult<&str> {
    let trimmed = net.trim();
    let lower = trimmed.to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || lower == "host"
        || lower.starts_with("container:")
        || lower.starts_with("ns:")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(ContractError::PermissionDenied(format!(
            "Disallowed container network `{trimmed}`: host/container namespace sharing defeats loopback ADB isolation"
        )));
    }
    Ok(trimmed)
}

fn validate_oci_image_ref(image_ref: &str, allowed_prefixes: &[String]) -> ContractResult<()> {
    let trimmed = image_ref.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '_' | '-' | '@'))
    {
        return Err(ContractError::PermissionDenied(format!(
            "Invalid OCI image reference `{trimmed}`"
        )));
    }
    if !allowed_prefixes
        .iter()
        .any(|prefix| !prefix.is_empty() && trimmed.starts_with(prefix.as_str()))
    {
        return Err(ContractError::PermissionDenied(format!(
            "OCI image `{trimmed}` is not in ReDroidConfig::allowed_image_prefixes"
        )));
    }
    Ok(())
}

pub struct ReDroidBackend {
    config: ReDroidConfig,
    running: RwLock<BTreeMap<Uuid, (BackendInstanceHandle, ReDroidRunSpec)>>,
}

impl ReDroidBackend {
    pub fn new(config: ReDroidConfig) -> Self {
        Self {
            config,
            running: RwLock::new(BTreeMap::new()),
        }
    }

    /// Strictly read-only environment capability probe (never mutates host OS or kernel modules).
    pub fn probe_host() -> ReDroidHostProbe {
        let host_os = std::env::consts::OS.to_string();
        let mut diagnostics = Vec::new();

        let engine = if command_available("docker") {
            Some(ContainerEngine::Docker)
        } else if command_available("podman") {
            Some(ContainerEngine::Podman)
        } else {
            diagnostics.push("Neither `docker` nor `podman` CLI found on PATH.".into());
            None
        };

        let binderfs_present =
            Path::new("/dev/binderfs").exists() || Path::new("/dev/binder").exists();
        if !binderfs_present {
            if host_os == "windows" {
                diagnostics.push("Native Windows host cannot mount Linux `binderfs` directly; deploy ReDroid inside a dedicated Linux VM or custom-kernel WSL2.".into());
            } else {
                diagnostics.push("Missing `/dev/binderfs` or `/dev/binder`; load `binder_linux` kernel module on a dedicated Linux host/VM.".into());
            }
        }

        let dri_render_node = if Path::new("/dev/dri/renderD128").exists() {
            Some("/dev/dri/renderD128".into())
        } else {
            diagnostics.push("No `/dev/dri/renderD128` DRI GPU node found; ReDroid will default to software (`guest`) GPU mode.".into());
            None
        };

        let overlayfs_supported = host_os == "linux";
        let ready = host_os == "linux" && engine.is_some() && binderfs_present;

        ReDroidHostProbe {
            host_os,
            engine,
            binderfs_present,
            dri_render_node,
            overlayfs_supported,
            ready_for_live_containers: ready,
            diagnostics,
        }
    }

    /// Estimate sustainable multi-instance density comparing WHPX VMs vs ReDroid containers.
    pub fn estimate_density(
        host_total_ram_mb: u64,
        host_reserved_ram_mb: u64,
    ) -> DensityComparison {
        let usable = host_total_ram_mb.saturating_sub(host_reserved_ram_mb);
        // Measured WHPX Android 15 VM ~2200 MB host RSS in Multi-Instance mode vs ReDroid ~600 MB RSS
        let vms = (usable / 2200).max(1) as usize;
        let containers = (usable / 600).max(1) as usize;
        DensityComparison {
            host_usable_ram_mb: usable,
            estimated_whpx_vms: vms,
            estimated_redroid_containers: containers,
            density_multiplier: (containers as f32 / vms as f32 * 10.0).round() / 10.0,
        }
    }

    /// Build a hardened `docker run` / `podman run` argv vector with loopback-only ADB,
    /// memory/CPU/PID caps, `use_memfd=1`, optional `overlayfs` shared `/data-base`,
    /// and strict AetherDroid ownership labels.
    pub fn build_run_spec(&self, spec: &BackendLaunchSpec) -> ContractResult<ReDroidRunSpec> {
        if !self.config.allow_privileged {
            return Err(ContractError::PermissionDenied(
                "ReDroid requires explicit `allow_privileged = true` acknowledgement (recommend isolated Linux VM only)".into(),
            ));
        }

        let bind_addr = spec.config.network.adb_bind_address.trim();
        if bind_addr != "127.0.0.1" && bind_addr != "localhost" {
            return Err(ContractError::PermissionDenied(format!(
                "Refusing non-loopback ReDroid ADB bind `{bind_addr}`; public ADB exposure compromises host container security"
            )));
        }

        let network = validate_network_name(&self.config.docker_network)?;
        let image_ref = spec.manifest.oci_image_ref.clone().unwrap_or_else(|| {
            format!(
                "redroid/redroid:{}.0.0-latest",
                spec.manifest.android_version
            )
        });
        validate_oci_image_ref(&image_ref, &self.config.allowed_image_prefixes)?;
        let short_id: String = spec
            .config
            .id
            .to_string()
            .replace('-', "")
            .chars()
            .take(12)
            .collect();
        let container_name = format!("aetherdroid-redroid-{short_id}");
        let port = spec.config.network.adb_host_port.clamp(5554, 65000);
        let data_diff = spec.instance_dir.join("redroid-data");

        let gpu_mode = match spec.config.graphics {
            GraphicsBackend::SwiftShader => "guest",
            GraphicsBackend::Auto => "auto",
            _ => "host",
        };

        let mut warnings = Vec::new();
        let mut argv = vec![
            "run".into(),
            "-d".into(),
            "--rm".into(),
            "--privileged".into(),
            "--name".into(),
            container_name.clone(),
            "--label".into(),
            MANAGED_LABEL.into(),
            "--label".into(),
            format!("aetherdroid.instance={}", spec.config.id),
            "--network".into(),
            network.to_string(),
            "--memory".into(),
            format!("{}m", spec.config.ram_mb.clamp(512, 16384)),
            "--cpus".into(),
            format!("{}", spec.config.vcpus.clamp(1, 16)),
            "--pids-limit".into(),
            self.config.pids_limit.clamp(128, 4096).to_string(),
            "-p".into(),
            format!("127.0.0.1:{port}:5555"),
        ];

        if let Some(ref base) = self.config.shared_data_base_dir {
            argv.push("-v".into());
            argv.push(format!("{}:/data-base:ro", base.display()));
            argv.push("-v".into());
            argv.push(format!("{}:/data-diff:rw", data_diff.display()));
        } else {
            argv.push("-v".into());
            argv.push(format!("{}:/data:rw", data_diff.display()));
        }

        argv.push(image_ref.clone());
        argv.push(format!(
            "androidboot.redroid_width={}",
            spec.config.display.width
        ));
        argv.push(format!(
            "androidboot.redroid_height={}",
            spec.config.display.height
        ));
        argv.push(format!(
            "androidboot.redroid_dpi={}",
            spec.config.display.dpi
        ));
        argv.push(format!(
            "androidboot.redroid_fps={}",
            spec.config.display.fps_limit.clamp(5, 120)
        ));
        argv.push(format!("androidboot.redroid_gpu_mode={gpu_mode}"));
        argv.push("androidboot.use_memfd=1".into());
        if self.config.shared_data_base_dir.is_some() {
            argv.push("androidboot.use_redroid_overlayfs=1".into());
        } else {
            warnings
                .push("shared_data_base_dir unset; running without overlayfs base sharing.".into());
        }

        Ok(ReDroidRunSpec {
            engine: self.config.engine,
            container_name,
            image_ref,
            adb_loopback_port: port,
            argv,
            warnings,
        })
    }

    pub fn last_run_spec(&self, instance_id: Uuid) -> Option<ReDroidRunSpec> {
        self.running
            .read()
            .get(&instance_id)
            .map(|(_, s)| s.clone())
    }
}

impl RuntimeBackend for ReDroidBackend {
    fn id(&self) -> &'static str {
        "redroid_container"
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        RuntimeCapabilities::redroid_container_default()
    }

    fn is_available(&self) -> bool {
        self.config.dry_run || Self::probe_host().ready_for_live_containers
    }

    fn launch(&self, spec: &BackendLaunchSpec) -> ContractResult<BackendInstanceHandle> {
        let run_spec = self.build_run_spec(spec)?;
        let container_ref = if self.config.dry_run {
            format!("dryrun:{}", run_spec.container_name)
        } else {
            let out = Command::new(run_spec.engine.binary())
                .args(&run_spec.argv)
                .output()?;
            if !out.status.success() {
                return Err(ContractError::Internal(
                    String::from_utf8_lossy(&out.stderr).trim().to_string(),
                ));
            }
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        let handle = BackendInstanceHandle {
            instance_id: spec.config.id,
            backend_id: self.id().into(),
            runtime_ref: container_ref,
            adb_serial: Some(format!("127.0.0.1:{}", run_spec.adb_loopback_port)),
            grpc_port: None,
            shm_mapping: None,
            state: InstanceState::Running,
            started_at: Utc::now(),
        };
        self.running
            .write()
            .insert(spec.config.id, (handle.clone(), run_spec));
        Ok(handle)
    }

    fn stop(&self, instance_id: Uuid) -> ContractResult<()> {
        let (handle, run_spec) = {
            let map = self.running.read();
            map.get(&instance_id)
                .cloned()
                .ok_or(ContractError::InstanceNotFound(instance_id))?
        };
        if !self.config.dry_run {
            // Verify ownership via immutable container ID + AetherDroid ownership labels
            // before issuing destructive removal.
            let target_ref =
                if !handle.runtime_ref.is_empty() && !handle.runtime_ref.starts_with("dryrun:") {
                    handle.runtime_ref.as_str()
                } else {
                    run_spec.container_name.as_str()
                };
            let verify = Command::new(run_spec.engine.binary())
                .args([
                    "inspect",
                    "--format",
                    "{{index .Config.Labels \"managed-by\"}}|{{index .Config.Labels \"aetherdroid.instance\"}}",
                    target_ref,
                ])
                .output()?;
            if !verify.status.success() {
                return Err(ContractError::Internal(format!(
                    "refusing stop: failed to inspect container ownership for `{target_ref}`: {}",
                    String::from_utf8_lossy(&verify.stderr).trim()
                )));
            }
            let expected = format!("aetherdroid-redroid|{instance_id}");
            let observed = String::from_utf8_lossy(&verify.stdout).trim().to_string();
            if observed != expected {
                return Err(ContractError::PermissionDenied(format!(
                    "refusing destructive removal: container `{target_ref}` ownership labels `{observed}` != `{expected}`"
                )));
            }

            let out = Command::new(run_spec.engine.binary())
                .args(["rm", "-f", target_ref])
                .output()?;
            if !out.status.success() {
                // Keep instance tracked when removal fails so caller never loses lifecycle control!
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(ContractError::Internal(format!(
                    "failed to remove container `{target_ref}`: {err}"
                )));
            }
        }
        self.running.write().remove(&instance_id);
        Ok(())
    }

    fn health(&self, instance_id: Uuid) -> ContractResult<BackendHealth> {
        let (handle, run_spec) = {
            let map = self.running.read();
            map.get(&instance_id)
                .cloned()
                .ok_or(ContractError::InstanceNotFound(instance_id))?
        };
        let uptime = (Utc::now() - handle.started_at).num_seconds().max(0) as u64;
        if self.config.dry_run {
            return Ok(BackendHealth {
                instance_id,
                state: handle.state,
                boot_completed: false,
                cpu_percent: 0.0,
                ram_rss_mb: 0.0,
                uptime_secs: uptime,
                detail: "redroid dry-run (no live container spawned)".into(),
            });
        }

        // Observe real live container state via `<engine> inspect` and `<engine> stats --no-stream`.
        let inspect = Command::new(run_spec.engine.binary())
            .args([
                "inspect",
                "--format",
                "{{.State.Running}}",
                &run_spec.container_name,
            ])
            .output()?;
        if !inspect.status.success() {
            return Err(ContractError::Internal(format!(
                "container inspect failed for `{}`: {}",
                run_spec.container_name,
                String::from_utf8_lossy(&inspect.stderr).trim()
            )));
        }
        let running = String::from_utf8_lossy(&inspect.stdout)
            .trim()
            .eq_ignore_ascii_case("true");
        let state = if running {
            InstanceState::Running
        } else {
            InstanceState::Stopped
        };

        let boot_completed = running
            && Command::new(run_spec.engine.binary())
                .args([
                    "exec",
                    &run_spec.container_name,
                    "getprop",
                    "sys.boot_completed",
                ])
                .output()
                .is_ok_and(|o| {
                    o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "1"
                });

        let (cpu_percent, ram_rss_mb) = if running {
            probe_container_stats(run_spec.engine.binary(), &run_spec.container_name)
                .unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };

        Ok(BackendHealth {
            instance_id,
            state,
            boot_completed,
            cpu_percent,
            ram_rss_mb,
            uptime_secs: uptime,
            detail: format!(
                "observed live container running={running} boot_completed={boot_completed}"
            ),
        })
    }

    fn list_running(&self) -> Vec<BackendInstanceHandle> {
        self.running
            .read()
            .values()
            .map(|(h, _)| h.clone())
            .collect()
    }
}

fn probe_container_stats(bin: &str, container_name: &str) -> Option<(f32, f64)> {
    let out = Command::new(bin)
        .args([
            "stats",
            "--no-stream",
            "--format",
            "{{.CPUPerc}}|{{.MemUsage}}",
            container_name,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let (cpu_raw, mem_raw) = line.trim().split_once('|')?;
    let cpu = cpu_raw.trim().trim_end_matches('%').parse::<f32>().ok()?;
    let used = mem_raw.split('/').next()?.trim();
    let ram_mb = parse_mem_to_mb(used)?;
    Some((cpu, ram_mb))
}

fn parse_mem_to_mb(raw: &str) -> Option<f64> {
    let lower = raw.trim().to_ascii_lowercase();
    if let Some(n) = lower
        .strip_suffix("gib")
        .or_else(|| lower.strip_suffix("gb"))
    {
        return n.trim().parse::<f64>().ok().map(|v| v * 1024.0);
    }
    if let Some(n) = lower
        .strip_suffix("mib")
        .or_else(|| lower.strip_suffix("mb"))
    {
        return n.trim().parse::<f64>().ok();
    }
    if let Some(n) = lower
        .strip_suffix("kib")
        .or_else(|| lower.strip_suffix("kb"))
    {
        return n.trim().parse::<f64>().ok().map(|v| v / 1024.0);
    }
    None
}

fn command_available(bin: &str) -> bool {
    Command::new(bin)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aetherdroid_contracts::{
        AndroidImageManifest, GmsStatus, ImageEdition, ImageSourceKind, NativeBridgeKind,
        SecuritySupportStatus,
    };
    use aetherdroid_core::InstanceConfig;

    fn sample_manifest() -> AndroidImageManifest {
        AndroidImageManifest {
            schema_version: 1,
            id: "redroid-12-multilib".into(),
            display_name: "ReDroid 12".into(),
            android_version: "12".into(),
            api_level: 31,
            source_kind: ImageSourceKind::RedroidContainer,
            edition: ImageEdition::Container,
            supported_backends: vec!["redroid_container".into()],
            abis: vec!["x86_64".into(), "arm64-v8a".into(), "armeabi-v7a".into()],
            arm64_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            arm32_bridge: NativeBridgeKind::GoogleSdkNdkTranslation,
            min_kernel: "5.15".into(),
            graphics_hal: "Mesa DRI".into(),
            default_graphics: GraphicsBackend::Auto,
            min_ram_mb: 512,
            recommended_ram_mb: 1024,
            max_ram_mb: None,
            required_runtime_features: vec![],
            requires_icc_profile_for_sim: false,
            blocks_low_target_sdk_installs: false,
            gms_status: GmsStatus::NoneCleanRoom,
            security_status: SecuritySupportStatus::EndOfLife,
            download_url: None,
            oci_image_ref: Some("redroid/redroid:12.0.0-latest".into()),
            sdk_package: None,
            sha256: None,
            download_size_mb: 720,
            license: "Apache-2.0".into(),
            compatibility_warnings: vec![],
        }
    }

    #[test]
    fn enforces_explicit_privileged_opt_in_and_loopback_adb_binding() {
        let mut cfg = InstanceConfig::new("redroid-ci-1", "redroid-12-multilib", 5654);
        let spec = BackendLaunchSpec {
            config: cfg.clone(),
            manifest: sample_manifest(),
            instance_dir: PathBuf::from("runtime-data/inst1"),
            extra_features: vec![],
        };

        // Default allow_privileged = false MUST fail safely
        let default_be = ReDroidBackend::new(ReDroidConfig::default());
        assert!(default_be.launch(&spec).is_err());

        // Non-loopback ADB MUST be rejected even when privileged is acknowledged
        cfg.network.adb_bind_address = "0.0.0.0".into();
        let bad_spec = BackendLaunchSpec {
            config: cfg.clone(),
            manifest: sample_manifest(),
            instance_dir: PathBuf::from("runtime-data/inst1"),
            extra_features: vec![],
        };
        let opt_in = ReDroidBackend::new(ReDroidConfig {
            allow_privileged: true,
            dry_run: true,
            shared_data_base_dir: Some(PathBuf::from("/srv/redroid-base")),
            ..Default::default()
        });
        assert!(opt_in.launch(&bad_spec).is_err());

        // Valid loopback dry-run launch generates hardened overlayfs + memfd argv
        let handle = opt_in.launch(&spec).unwrap();
        assert_eq!(handle.adb_serial.as_deref(), Some("127.0.0.1:5654"));
        let run = opt_in.last_run_spec(spec.config.id).unwrap();
        assert!(run.argv.contains(&"127.0.0.1:5654:5555".to_string()));
        assert!(run.argv.contains(&"androidboot.use_memfd=1".to_string()));
        assert!(run
            .argv
            .contains(&"androidboot.use_redroid_overlayfs=1".to_string()));
        assert!(run.argv.contains(&MANAGED_LABEL.to_string()));

        opt_in.stop(spec.config.id).unwrap();
        assert!(opt_in.list_running().is_empty());

        // Host networking MUST be rejected even with privileged opt-in
        let host_net = ReDroidBackend::new(ReDroidConfig {
            allow_privileged: true,
            dry_run: true,
            docker_network: "host".into(),
            ..Default::default()
        });
        assert!(host_net.launch(&spec).is_err());

        // Untrusted OCI image reference MUST be rejected
        let mut evil_manifest = sample_manifest();
        evil_manifest.oci_image_ref = Some("attacker.registry/rootkit:latest".into());
        let evil_spec = BackendLaunchSpec {
            config: InstanceConfig::new("redroid-ci-2", "redroid-12-multilib", 5656),
            manifest: evil_manifest,
            instance_dir: PathBuf::from("runtime-data/inst2"),
            extra_features: vec![],
        };
        assert!(opt_in.launch(&evil_spec).is_err());
    }

    #[test]
    fn density_planner_reports_higher_container_density() {
        let d = ReDroidBackend::estimate_density(32_768, 6_144);
        assert!(d.estimated_redroid_containers > d.estimated_whpx_vms * 2);
        let probe = ReDroidBackend::probe_host();
        assert!(!probe.host_os.is_empty());
    }
}
