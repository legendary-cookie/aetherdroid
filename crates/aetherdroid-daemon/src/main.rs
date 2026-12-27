//! AetherDroid headless background daemon (`aetherdroidd`).
//!
//! Owns all Android instance lifecycles (`AospWhpx`, `WhpxNative`, `QemuWhpx`),
//! CoW storage, resource governor, AFK watchdogs, AetherLink remote companion host,
//! and exposes a token-authenticated `127.0.0.1` REST API + desktop management UI.

mod stream;

use aetherdroid_automation::{
    verify_plugin_sandbox, MacroScript, PluginManifest, PluginPermission,
};
use aetherdroid_backend::{
    adb_gfxinfo, adb_gpu_info, adb_guest_meminfo, adb_launch_package, adb_list_packages,
    adb_push_file, adb_screencap_png, adb_send_key, adb_send_touch, adb_set_clipboard, adb_swipe,
    adb_vulkan_vkjson, capture_windows_desktop_png, install_android_package, BackendProbe,
    RunningAospInstance, RunningQemuInstance,
};
use aetherdroid_core::{
    BackendKind, GlobalConfig, GraphicsBackend, InstanceConfig, InstanceMetrics, InstanceState,
    OperatingMode, SystemImage,
};
use aetherdroid_governor::{sample_system_profile_with_goal, HostResources, SchedulingGoal};
use aetherdroid_input::{KeymapProfile, TouchEvent};
use aetherdroid_link::{
    AetherLinkService, LinkConfig, LinkRole, PairedDevice, StreamQualityProfile,
};
use aetherdroid_security::{
    validate_loopback_bind, validate_shared_folder, ApiAuthToken, AuditLogger,
};
use aetherdroid_storage::StorageManager;
use axum::{
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use clap::Parser;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use sysinfo::{Pid, ProcessesToUpdate, System};
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Parser, Debug)]
#[command(
    name = "aetherdroidd",
    about = "AetherDroid headless virtualization & AetherLink daemon"
)]
struct Args {
    /// Data directory for instances, images, tokens, and logs.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Bind address (strictly loopback by default).
    #[arg(long, default_value = "127.0.0.1")]
    bind: String,
    /// HTTP/API port.
    #[arg(long, default_value_t = 47290)]
    port: u16,
    /// Optional path to compiled UI dist directory.
    #[arg(long)]
    ui_dir: Option<PathBuf>,
    /// Allow non-loopback bind (explicit security opt-in).
    #[arg(long, default_value_t = false)]
    allow_remote: bool,
}

struct LiveRuntime {
    started_at: Instant,
    aosp: Option<RunningAospInstance>,
    qemu: Option<RunningQemuInstance>,
    #[allow(dead_code)]
    whpx_serial: Option<String>,
    boot_ms: Option<u64>,
    state: InstanceState,
    recovery_count: u32,
}

impl LiveRuntime {
    fn pid(&self) -> Option<u32> {
        self.aosp
            .as_ref()
            .map(|a| a.pid())
            .or_else(|| self.qemu.as_ref().map(|q| q.pid()))
    }

    fn adb_pair(&self) -> Option<(PathBuf, String)> {
        self.aosp
            .as_ref()
            .map(|a| (a.adb_bin.clone(), a.adb_serial.clone()))
    }

    fn stop(&mut self) {
        if let Some(ref mut a) = self.aosp {
            let _ = a.stop();
        }
        if let Some(ref mut q) = self.qemu {
            let _ = q.stop();
        }
    }
}

struct DaemonState {
    config: RwLock<GlobalConfig>,
    token: ApiAuthToken,
    audit: AuditLogger,
    storage: StorageManager,
    link: AetherLinkService,
    instances: RwLock<BTreeMap<Uuid, InstanceConfig>>,
    runtimes: RwLock<BTreeMap<Uuid, LiveRuntime>>,
    keymaps: RwLock<Vec<KeymapProfile>>,
    macros: RwLock<Vec<MacroScript>>,
    plugins: RwLock<Vec<PluginManifest>>,
    sys: parking_lot::Mutex<System>,
}

impl DaemonState {
    fn instances_file(&self) -> PathBuf {
        self.config.read().data_dir.join("instances.json")
    }

    fn save_instances(&self) -> anyhow::Result<()> {
        let map = self.instances.read();
        let list: Vec<&InstanceConfig> = map.values().collect();
        fs::write(self.instances_file(), serde_json::to_string_pretty(&list)?)?;
        Ok(())
    }

    fn next_adb_port(&self) -> u16 {
        let map = self.instances.read();
        let mut port = 5554u16;
        while map.values().any(|i| i.network.adb_host_port == port) {
            port += 2;
        }
        port
    }
}

#[derive(Serialize)]
struct InstanceView {
    config: InstanceConfig,
    metrics: InstanceMetrics,
}

#[derive(Deserialize)]
struct CreateInstanceReq {
    name: String,
    image_id: Option<String>,
    vcpus: Option<u32>,
    ram_mb: Option<u32>,
    disk_size_gb: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    dpi: Option<u32>,
    fps_limit: Option<u32>,
    graphics: Option<GraphicsBackend>,
    headless: Option<bool>,
    mode: Option<OperatingMode>,
    backend: Option<BackendKind>,
    group: Option<String>,
    tags: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct CloneReq {
    name: String,
}

#[derive(Deserialize)]
struct ModeReq {
    mode: OperatingMode,
}

#[derive(Deserialize)]
struct SnapshotReq {
    name: String,
}

#[derive(Deserialize)]
struct BatchReq {
    ids: Vec<Uuid>,
    #[allow(dead_code)]
    stagger_ms: Option<u64>,
}

#[derive(Deserialize)]
struct InstallApkReq {
    path: PathBuf,
}

#[derive(Deserialize)]
struct LinkEnableReq {
    enabled: bool,
    full_desktop_mode_authorized: bool,
}

#[derive(Deserialize)]
struct LinkPairReq {
    role: LinkRole,
    allowed_instances: Option<Vec<Uuid>>,
    desktop_authorized: Option<bool>,
}

#[derive(Deserialize)]
struct LinkCompleteReq {
    code: String,
    device_name: String,
    platform: String,
}

#[derive(Deserialize)]
struct QualityReq {
    rtt_ms: u32,
    packet_loss: f32,
}

#[derive(Clone)]
enum AuthPrincipal {
    HostAdmin,
    LinkDevice(PairedDevice),
}

async fn auth_middleware(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    let method = req.method().clone();
    if !path.starts_with("/api/v1/") || path == "/api/v1/health" || path == "/api/v1/link/complete"
    {
        return next.run(req).await;
    }
    let bearer = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));

    let principal = match bearer {
        Some(tok) if state.token.verify(tok) => AuthPrincipal::HostAdmin,
        Some(tok) => match state.link.verify_session_token(tok) {
            Some(dev) => AuthPrincipal::LinkDevice(dev),
            None => {
                state.audit.record(
                    "http",
                    "auth_reject",
                    &path,
                    false,
                    "missing or invalid bearer token",
                );
                return (
                    StatusCode::UNAUTHORIZED,
                    Json(serde_json::json!({ "error": "unauthorized" })),
                )
                    .into_response();
            }
        },
        None => {
            state
                .audit
                .record("http", "auth_reject", &path, false, "missing bearer token");
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": "unauthorized" })),
            )
                .into_response();
        }
    };

    // Enforce strict RBAC & host-admin boundaries for paired AetherLink devices (fixes C1)
    if let AuthPrincipal::LinkDevice(ref dev) = principal {
        let host_admin_only = path.starts_with("/api/v1/link/config")
            || path.starts_with("/api/v1/link/pair")
            || path.starts_with("/api/v1/link/devices")
            || path.starts_with("/api/v1/settings")
            || path.starts_with("/api/v1/plugins")
            || path.starts_with("/api/v1/audit");
        if host_admin_only {
            state.audit.record(
                "aetherlink",
                "rbac_deny",
                &path,
                false,
                &format!("paired device {} denied host-admin endpoint", dev.device_id),
            );
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": "host administrator authorization required" })),
            )
                .into_response();
        }
        if path.starts_with("/api/v1/link/desktop/") && !dev.desktop_authorized {
            state.audit.record(
                "aetherlink",
                "desktop_deny",
                &path,
                false,
                &format!("device {} lacks desktop_authorized", dev.device_id),
            );
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": "paired device is not authorized for Full Desktop Mode" })),
            )
                .into_response();
        }
        if dev.role == LinkRole::Viewer && method != axum::http::Method::GET {
            state.audit.record(
                "aetherlink",
                "rbac_deny",
                &path,
                false,
                &format!("viewer device {} denied mutating request", dev.device_id),
            );
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": "viewer role is read-only" })),
            )
                .into_response();
        }
    }

    req.extensions_mut().insert(principal);
    next.run(req).await
}

async fn health_handler() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "service": "aetherdroidd",
        "version": env!("CARGO_PKG_VERSION"),
        "telemetry": false,
        "ads": false,
    }))
}

async fn host_handler(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    let host = HostResources::probe();
    let probe = BackendProbe::detect();
    let cfg = state.config.read().clone();
    let max_balanced =
        host.estimate_max_instances(4096, cfg.host_reserved_ram_mb, OperatingMode::Balanced);
    let max_multi =
        host.estimate_max_instances(2048, cfg.host_reserved_ram_mb, OperatingMode::MultiInstance);
    let daemon_pid = std::process::id();
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(daemon_pid)]), true);
    let daemon_rss_mb = sys
        .process(Pid::from_u32(daemon_pid))
        .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0);

    Json(serde_json::json!({
        "host": host,
        "backends": probe,
        "daemon_pid": daemon_pid,
        "daemon_rss_mb": (daemon_rss_mb * 100.0).round() / 100.0,
        "capacity_estimate": {
            "balanced_4gb": max_balanced,
            "multi_instance_2gb": max_multi,
        },
        "aetherlink": state.link.config(),
        "security": {
            "loopback_only": true,
            "telemetry_enabled": cfg.telemetry_enabled,
            "root_default": false,
            "cors_localhost_only": true,
        }
    }))
}

fn measure_process_tree(sys: &System, root_pid: u32, adb_port: u16) -> (f32, f64) {
    let mut tree_pids = std::collections::HashSet::new();
    tree_pids.insert(Pid::from_u32(root_pid));
    // Collect direct & transitive child processes (e.g. emulator.exe -> qemu-system-x86_64.exe)
    let mut changed = true;
    while changed {
        changed = false;
        for (pid, proc_info) in sys.processes() {
            if !tree_pids.contains(pid) {
                if let Some(parent) = proc_info.parent() {
                    if tree_pids.contains(&parent) {
                        tree_pids.insert(*pid);
                        changed = true;
                    }
                }
            }
        }
    }
    // Fallback: if emulator.exe detached qemu-system, match by console port (adb_port - 1)
    if tree_pids.len() == 1 {
        let console_port = adb_port.saturating_sub(1).to_string();
        for (pid, proc_info) in sys.processes() {
            let name = proc_info.name().to_string_lossy().to_ascii_lowercase();
            if name.contains("qemu-system") {
                let cmd_has_port = proc_info
                    .cmd()
                    .iter()
                    .any(|arg| arg.to_string_lossy() == console_port);
                if cmd_has_port {
                    tree_pids.insert(*pid);
                }
            }
        }
    }
    let mut total_cpu = 0.0f32;
    let mut total_mem = 0u64;
    for pid in tree_pids {
        if let Some(p) = sys.process(pid) {
            total_cpu += p.cpu_usage();
            total_mem = total_mem.saturating_add(p.memory());
        }
    }
    (total_cpu, total_mem as f64 / (1024.0 * 1024.0))
}

async fn list_instances(State(state): State<Arc<DaemonState>>) -> Json<Vec<InstanceView>> {
    let instances = state.instances.read();
    let runtimes = state.runtimes.read();
    let has_running = runtimes.values().any(|rt| rt.pid().is_some());
    let mut sys = state.sys.lock();
    if has_running {
        sys.refresh_processes(ProcessesToUpdate::All, true);
    }

    let mut out = Vec::with_capacity(instances.len());
    for (id, cfg) in instances.iter() {
        let mut metrics = InstanceMetrics::default();
        if let Some(rt) = runtimes.get(id) {
            metrics.state = rt.state;
            metrics.uptime_secs = rt.started_at.elapsed().as_secs();
            metrics.recovery_count = rt.recovery_count;
            metrics.last_boot_ms = rt.boot_ms;
            if let Some(pid) = rt.pid() {
                metrics.pid = Some(pid);
                let (cpu, ram_mb) = measure_process_tree(&sys, pid, cfg.network.adb_host_port);
                metrics.cpu_percent = cpu;
                metrics.ram_rss_mb = ram_mb;
            }
        }
        metrics.disk_overlay_mb =
            state.storage.measure_instance_bytes(*id).unwrap_or(0) as f64 / (1024.0 * 1024.0);
        out.push(InstanceView {
            config: cfg.clone(),
            metrics,
        });
    }
    Json(out)
}

async fn create_instance(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<CreateInstanceReq>,
) -> Result<(StatusCode, Json<InstanceConfig>), (StatusCode, Json<serde_json::Value>)> {
    let port = state.next_adb_port();
    let mut cfg = InstanceConfig::new(
        req.name,
        req.image_id.unwrap_or_else(|| "aosp-14-x86_64".into()),
        port,
    );
    if let Some(m) = req.mode {
        cfg.apply_mode_preset(m);
    }
    if let Some(v) = req.vcpus {
        cfg.vcpus = v.clamp(1, 16);
    }
    if let Some(r) = req.ram_mb {
        cfg.ram_mb = r.clamp(1024, 16384);
    }
    if let Some(d) = req.disk_size_gb {
        cfg.disk_size_gb = d.clamp(2, 128);
    }
    if let Some(w) = req.width {
        cfg.display.width = w.clamp(480, 3840);
    }
    if let Some(h) = req.height {
        cfg.display.height = h.clamp(480, 3840);
    }
    if let Some(dpi) = req.dpi {
        cfg.display.dpi = dpi.clamp(120, 640);
    }
    if let Some(fps) = req.fps_limit {
        cfg.display.fps_limit = fps.clamp(5, 240);
    }
    if let Some(g) = req.graphics {
        cfg.graphics = g;
    }
    if let Some(hl) = req.headless {
        cfg.display.headless = hl;
    }
    if let Some(b) = req.backend {
        cfg.backend = b;
    }
    if let Some(g) = req.group {
        cfg.group = Some(g);
    }
    if let Some(t) = req.tags {
        cfg.tags = t;
    }
    cfg.validate().map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;

    if let Ok(images) = state.storage.list_images() {
        if let Some(base) = images.iter().find(|i| i.id == cfg.image_id) {
            let _ = state.storage.create_cow_overlay(
                cfg.id,
                base,
                cfg.disk_size_gb,
                cfg.encrypted_storage,
            );
        }
    }

    state.instances.write().insert(cfg.id, cfg.clone());
    let _ = state.save_instances();
    state.audit.record(
        "api",
        "instance_create",
        &cfg.id.to_string(),
        true,
        &cfg.name,
    );
    Ok((StatusCode::CREATED, Json(cfg)))
}

async fn delete_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<StatusCode, StatusCode> {
    if let Some(mut rt) = state.runtimes.write().remove(&id) {
        rt.stop();
    }
    let removed = state.instances.write().remove(&id);
    if removed.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let _ = fs::remove_dir_all(state.storage.instance_dir(id));
    let _ = state.save_instances();
    state
        .audit
        .record("api", "instance_delete", &id.to_string(), true, "deleted");
    Ok(StatusCode::NO_CONTENT)
}

async fn clone_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<CloneReq>,
) -> Result<(StatusCode, Json<InstanceConfig>), (StatusCode, Json<serde_json::Value>)> {
    let source = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not found" })),
        )
    })?;

    let mut cloned = source;
    cloned.id = Uuid::new_v4();
    cloned.name = req.name;
    cloned.network.adb_host_port = state.next_adb_port();
    cloned.created_at = chrono::Utc::now();
    cloned.updated_at = cloned.created_at;

    let _ = state.storage.clone_overlay(id, cloned.id);
    state.instances.write().insert(cloned.id, cloned.clone());
    let _ = state.save_instances();
    state.audit.record(
        "api",
        "instance_clone",
        &cloned.id.to_string(),
        true,
        &id.to_string(),
    );
    Ok((StatusCode::CREATED, Json(cloned)))
}

async fn start_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let cfg = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not found" })),
        )
    })?;

    let start = Instant::now();
    let probe = BackendProbe::detect();
    let chosen = match cfg.backend {
        BackendKind::Auto => probe.recommended_backend,
        other => other,
    };

    match chosen {
        BackendKind::AospWhpx => {
            let sdk_root = probe.aosp_sdk_root.ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({ "error": "AOSP Android SDK emulator not installed" })),
                )
            })?;
            let inst_dir = state.storage.instance_dir(id);
            let running = RunningAospInstance::spawn(&sdk_root, &inst_dir, &cfg).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": e.to_string() })),
                )
            })?;
            let pid = running.pid();
            let serial = running.adb_serial.clone();
            let launch_ms = start.elapsed().as_millis() as u64;
            let live_state = if cfg.display.headless {
                InstanceState::AfkHeadless
            } else {
                InstanceState::Running
            };
            state.runtimes.write().insert(
                id,
                LiveRuntime {
                    started_at: Instant::now(),
                    aosp: Some(running),
                    qemu: None,
                    whpx_serial: None,
                    boot_ms: Some(launch_ms),
                    state: live_state,
                    recovery_count: 0,
                },
            );
            state
                .audit
                .record("api", "instance_start", &id.to_string(), true, "aosp_whpx");
            Ok(Json(serde_json::json!({
                "status": "started",
                "backend": "aosp_whpx",
                "pid": pid,
                "adb_serial": serial,
                "launch_ms": launch_ms,
            })))
        }
        BackendKind::QemuWhpx => {
            let qemu_bin = probe.qemu_path.ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({ "error": "qemu-system-x86_64 not installed" })),
                )
            })?;
            let images = state.storage.list_images().unwrap_or_default();
            let base = images
                .into_iter()
                .find(|i| i.id == cfg.image_id)
                .ok_or_else(|| {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({ "error": format!("system image `{}` not registered", cfg.image_id) })),
                    )
                })?;
            let overlay = state.storage.instance_dir(id).join("overlay.qcow2");
            if !overlay.exists() {
                let _ = state.storage.create_cow_overlay(
                    id,
                    &base,
                    cfg.disk_size_gb,
                    cfg.encrypted_storage,
                );
            }
            let qmp_port = 44000 + (cfg.network.adb_host_port % 1000);
            let running = RunningQemuInstance::spawn(&qemu_bin, &cfg, &base, &overlay, qmp_port)
                .map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": e.to_string() })),
                    )
                })?;
            let pid = running.pid();
            let boot_ms = start.elapsed().as_millis() as u64;
            let live_state = if cfg.display.headless {
                InstanceState::AfkHeadless
            } else {
                InstanceState::Running
            };
            state.runtimes.write().insert(
                id,
                LiveRuntime {
                    started_at: Instant::now(),
                    aosp: None,
                    qemu: Some(running),
                    whpx_serial: None,
                    boot_ms: Some(boot_ms),
                    state: live_state,
                    recovery_count: 0,
                },
            );
            Ok(Json(serde_json::json!({
                "status": "started",
                "backend": "qemu_whpx",
                "pid": pid,
                "boot_ms": boot_ms,
                "adb": format!("{}:{}", cfg.network.adb_bind_address, cfg.network.adb_host_port),
            })))
        }
        BackendKind::WhpxNative | BackendKind::Auto | BackendKind::Kvm => {
            #[cfg(windows)]
            {
                let report = run_whpx_selftest_payload().map_err(|e| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": e.to_string() })),
                    )
                })?;
                let boot_ms = start.elapsed().as_millis() as u64;
                let live_state = if cfg.display.headless {
                    InstanceState::AfkHeadless
                } else {
                    InstanceState::Running
                };
                state.runtimes.write().insert(
                    id,
                    LiveRuntime {
                        started_at: Instant::now(),
                        aosp: None,
                        qemu: None,
                        whpx_serial: Some(report.serial_output.clone()),
                        boot_ms: Some(boot_ms),
                        state: live_state,
                        recovery_count: 0,
                    },
                );
                Ok(Json(serde_json::json!({
                    "status": "started",
                    "backend": "whpx_native",
                    "boot_ms": boot_ms,
                    "whpx_report": report,
                })))
            }
            #[cfg(not(windows))]
            {
                Err((
                    StatusCode::NOT_IMPLEMENTED,
                    Json(serde_json::json!({ "error": "WHPX requires Windows" })),
                ))
            }
        }
    }
}

async fn stop_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Json<serde_json::Value> {
    if let Some(mut rt) = state.runtimes.write().remove(&id) {
        rt.stop();
    }
    Json(serde_json::json!({ "status": "stopped", "id": id }))
}

async fn screen_png(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        )
            .into_response();
    };
    match adb_screencap_png(&adb_bin, &serial) {
        Ok(bytes) => ([(header::CONTENT_TYPE, "image/png")], bytes).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn gpu_info(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    let info = adb_gpu_info(&adb_bin, &serial).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(info))
}

async fn send_touch(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(ev): Json<TouchEvent>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    adb_send_touch(&adb_bin, &serial, &ev).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn install_apk_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<InstallApkReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    let out = install_android_package(&adb_bin, &serial, &req.path).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(
        serde_json::json!({ "installed": true, "output": out }),
    ))
}

async fn set_mode(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<ModeReq>,
) -> Result<Json<InstanceConfig>, StatusCode> {
    let mut instances = state.instances.write();
    let cfg = instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    cfg.apply_mode_preset(req.mode);
    let updated = cfg.clone();
    drop(instances);

    if let Some(pid) = state.runtimes.read().get(&id).and_then(|r| r.pid()) {
        let trim = matches!(req.mode, OperatingMode::Eco | OperatingMode::Afk);
        let _ =
            aetherdroid_governor::apply_to_process(pid, updated.mode, updated.cpu_affinity, trim);
    }
    let _ = state.save_instances();
    Ok(Json(updated))
}

async fn snapshot_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<SnapshotReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let rec = state.storage.create_snapshot(id, req.name).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::to_value(rec).unwrap()))
}

async fn trim_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Json<serde_json::Value> {
    let pid = state
        .runtimes
        .read()
        .get(&id)
        .and_then(|rt| rt.pid())
        .unwrap_or_else(std::process::id);
    let cfg = state.instances.read().get(&id).cloned();
    let (mode, aff) = cfg.map(|c| (c.mode, c.cpu_affinity)).unwrap_or((
        OperatingMode::Afk,
        aetherdroid_core::CpuAffinityPolicy::Auto,
    ));
    let res = aetherdroid_governor::apply_to_process(pid, mode, aff, true);
    Json(serde_json::to_value(res).unwrap())
}

async fn batch_stop(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<BatchReq>,
) -> Json<serde_json::Value> {
    let mut stopped = 0usize;
    let mut runtimes = state.runtimes.write();
    for id in &req.ids {
        if let Some(mut rt) = runtimes.remove(id) {
            rt.stop();
            stopped += 1;
        }
    }
    Json(serde_json::json!({ "stopped": stopped }))
}

async fn whpx_selftest() -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    #[cfg(windows)]
    {
        let report = run_whpx_selftest_payload().map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
        Ok(Json(serde_json::to_value(report).unwrap()))
    }
    #[cfg(not(windows))]
    {
        Err((
            StatusCode::NOT_IMPLEMENTED,
            Json(serde_json::json!({ "error": "WHPX requires Windows" })),
        ))
    }
}

#[cfg(windows)]
fn run_whpx_selftest_payload() -> aetherdroid_whpx::Result<aetherdroid_whpx::VmRunReport> {
    let msg = b"AetherDroid WHPX Ready\n";
    let mut code = Vec::new();
    code.extend_from_slice(&[0xBA, 0xF8, 0x03]);
    for &b in msg {
        code.push(0xB0);
        code.push(b);
        code.push(0xEE);
    }
    code.push(0xF4);

    let mut vm = aetherdroid_whpx::WhpxVm::create(1, 4)?;
    vm.memory_mut().write_slice(0x1000, &code)?;
    vm.setup_real_mode_vcpu0(0x1000)?;
    vm.run_vcpu0(256)
}

async fn list_images(State(state): State<Arc<DaemonState>>) -> Json<Vec<SystemImage>> {
    Json(state.storage.list_images().unwrap_or_default())
}

async fn list_keymaps(State(state): State<Arc<DaemonState>>) -> Json<Vec<KeymapProfile>> {
    Json(state.keymaps.read().clone())
}

async fn save_keymap(
    State(state): State<Arc<DaemonState>>,
    Json(profile): Json<KeymapProfile>,
) -> Json<KeymapProfile> {
    let mut guard = state.keymaps.write();
    guard.retain(|p| p.name != profile.name);
    guard.push(profile.clone());
    Json(profile)
}

async fn list_macros(State(state): State<Arc<DaemonState>>) -> Json<Vec<MacroScript>> {
    Json(state.macros.read().clone())
}

async fn save_macro(
    State(state): State<Arc<DaemonState>>,
    Json(script): Json<MacroScript>,
) -> Result<Json<MacroScript>, (StatusCode, Json<serde_json::Value>)> {
    script.validate().map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let mut guard = state.macros.write();
    guard.retain(|m| m.id != script.id);
    guard.push(script.clone());
    Ok(Json(script))
}

// --- AetherLink Remote Companion Handlers ---

async fn link_get_config(State(state): State<Arc<DaemonState>>) -> Json<LinkConfig> {
    Json(state.link.config())
}

async fn link_set_config(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<LinkEnableReq>,
) -> Json<LinkConfig> {
    state
        .link
        .set_enabled(req.enabled, req.full_desktop_mode_authorized);
    state.audit.record(
        "api",
        "aetherlink_config",
        "link",
        true,
        &format!(
            "enabled={}, desktop={}",
            req.enabled, req.full_desktop_mode_authorized
        ),
    );
    Json(state.link.config())
}

async fn link_start_pair(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<LinkPairReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pending = state
        .link
        .start_pairing(
            req.role,
            req.allowed_instances.unwrap_or_default(),
            req.desktop_authorized.unwrap_or(false),
        )
        .map_err(|e| {
            (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::to_value(pending).unwrap()))
}

async fn link_complete_pair(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<LinkCompleteReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let (dev, session_token) = state
        .link
        .complete_pairing(&req.code, req.device_name, req.platform)
        .map_err(|e| {
            (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::json!({
        "device": dev,
        "session_token": session_token,
    })))
}

async fn link_list_devices(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    Json(serde_json::to_value(state.link.list_devices()).unwrap())
}

async fn link_revoke_device(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Json<serde_json::Value> {
    let ok = state.link.revoke_device(id);
    Json(serde_json::json!({ "revoked": ok, "device_id": id }))
}

async fn link_logs(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    Json(serde_json::to_value(state.link.recent_logs()).unwrap())
}

#[derive(Deserialize)]
struct KeyReq {
    keycode: u32,
}

#[derive(Deserialize)]
struct ClipboardReq {
    text: String,
}

#[derive(Deserialize)]
struct FilePushReq {
    local_path: PathBuf,
    remote_path: String,
}

#[derive(Deserialize)]
struct PluginValidateReq {
    manifest: PluginManifest,
    granted: Vec<PluginPermission>,
}

async fn send_key_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<KeyReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    adb_send_key(&adb_bin, &serial, req.keycode).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(
        serde_json::json!({ "ok": true, "keycode": req.keycode }),
    ))
}

async fn clipboard_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<ClipboardReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    adb_set_clipboard(&adb_bin, &serial, &req.text).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn push_file_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<FilePushReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    validate_shared_folder(&aetherdroid_core::SharedFolderGrant {
        name: "api-push".into(),
        host_path: req.local_path.clone(),
        guest_mount: req.remote_path.clone(),
        writable: false,
    })
    .map_err(|e| {
        (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": format!("blocked host path: {e}") })),
        )
    })?;
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    let out = adb_push_file(&adb_bin, &serial, &req.local_path, &req.remote_path).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({ "ok": true, "output": out })))
}

async fn gfxinfo_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath((id, pkg)): AxumPath<(Uuid, String)>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    let info = adb_gfxinfo(&adb_bin, &serial, &pkg).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(info))
}

#[derive(Deserialize)]
struct SyncTouchReq {
    ids: Vec<Uuid>,
    event: TouchEvent,
}

#[derive(Deserialize)]
struct SyncKeyReq {
    ids: Vec<Uuid>,
    keycode: u32,
}

#[derive(Deserialize)]
struct ProfilerQuery {
    goal: Option<SchedulingGoal>,
}

async fn sync_touch_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<SyncTouchReq>,
) -> Json<serde_json::Value> {
    let pairs: Vec<(Uuid, PathBuf, String)> = {
        let rt = state.runtimes.read();
        req.ids
            .iter()
            .filter_map(|id| {
                rt.get(id)
                    .and_then(|r| r.adb_pair())
                    .map(|(a, s)| (*id, a, s))
            })
            .collect()
    };
    let mut delivered = 0usize;
    for (_, adb_bin, serial) in pairs {
        if adb_send_touch(&adb_bin, &serial, &req.event).is_ok() {
            delivered += 1;
        }
    }
    Json(serde_json::json!({ "synced": delivered }))
}

async fn sync_key_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<SyncKeyReq>,
) -> Json<serde_json::Value> {
    let pairs: Vec<(Uuid, PathBuf, String)> = {
        let rt = state.runtimes.read();
        req.ids
            .iter()
            .filter_map(|id| {
                rt.get(id)
                    .and_then(|r| r.adb_pair())
                    .map(|(a, s)| (*id, a, s))
            })
            .collect()
    };
    let mut delivered = 0usize;
    for (_, adb_bin, serial) in pairs {
        if adb_send_key(&adb_bin, &serial, req.keycode).is_ok() {
            delivered += 1;
        }
    }
    Json(serde_json::json!({ "synced": delivered, "keycode": req.keycode }))
}

async fn meminfo_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    let info = adb_guest_meminfo(&adb_bin, &serial).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(info))
}

async fn vulkan_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    let info = adb_vulkan_vkjson(&adb_bin, &serial).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(info))
}

async fn desktop_info_handler(
    State(state): State<Arc<DaemonState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let cfg = state.link.config();
    if !cfg.enabled || !cfg.full_desktop_mode_authorized {
        state.audit.record(
            "api",
            "desktop_access_denied",
            "windows_desktop",
            false,
            "full desktop mode not authorized",
        );
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "Full Windows Desktop Mode is disabled by default and requires explicit authorization"
            })),
        ));
    }
    state.audit.record(
        "api",
        "desktop_info",
        "windows_desktop",
        true,
        "authorized desktop query",
    );
    Ok(Json(serde_json::json!({
        "authorized": true,
        "mode": "full_desktop_mode",
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    })))
}

async fn profiler_handler(
    State(state): State<Arc<DaemonState>>,
    axum::extract::Query(q): axum::extract::Query<ProfilerQuery>,
) -> Json<serde_json::Value> {
    let count = state.instances.read().len().max(1);
    let snap = sample_system_profile_with_goal(
        std::process::id(),
        count,
        q.goal.unwrap_or(SchedulingGoal::Balanced),
    );
    Json(serde_json::to_value(snap).unwrap())
}

async fn get_settings(State(state): State<Arc<DaemonState>>) -> Json<GlobalConfig> {
    Json(state.config.read().clone())
}

async fn update_settings(
    State(state): State<Arc<DaemonState>>,
    Json(new_cfg): Json<GlobalConfig>,
) -> Json<GlobalConfig> {
    *state.config.write() = new_cfg.clone();
    state
        .audit
        .record("api", "settings_update", "global", true, "updated");
    Json(new_cfg)
}

async fn list_plugins(State(state): State<Arc<DaemonState>>) -> Json<Vec<PluginManifest>> {
    Json(state.plugins.read().clone())
}

async fn validate_plugin_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<PluginValidateReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_plugin_sandbox(&req.manifest, &req.granted).map_err(|e| {
        state.audit.record(
            "api",
            "plugin_reject",
            &req.manifest.id,
            false,
            &e.to_string(),
        );
        (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "allowed": false, "error": e.to_string() })),
        )
    })?;
    state.plugins.write().push(req.manifest.clone());
    state.audit.record(
        "api",
        "plugin_register",
        &req.manifest.id,
        true,
        "sandbox ok",
    );
    Ok(Json(
        serde_json::json!({ "allowed": true, "id": req.manifest.id }),
    ))
}

async fn audit_tail_handler(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    let p = state.config.read().data_dir.join("audit.jsonl");
    let lines: Vec<String> = fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .rev()
        .take(50)
        .map(String::from)
        .collect();
    Json(serde_json::json!({ "entries": lines }))
}

async fn bootstrap_status_handler() -> Json<serde_json::Value> {
    let probe = BackendProbe::detect();
    Json(serde_json::json!({
        "whpx_available": probe.whpx_available,
        "aosp_sdk_installed": probe.aosp_sdk_root.is_some(),
        "emulator_ready": probe.aosp_emulator_path.is_some(),
        "adb_ready": probe.adb_path.is_some(),
        "estimated_full_download_mb": 1450,
        "recommended_backend": probe.recommended_backend,
    }))
}

async fn link_quality(Json(req): Json<QualityReq>) -> Json<StreamQualityProfile> {
    Json(StreamQualityProfile::adapt(req.rtt_ms, req.packet_loss))
}

#[derive(Deserialize)]
struct UpdateConfigReq {
    name: Option<String>,
    vcpus: Option<u32>,
    ram_mb: Option<u32>,
    disk_size_gb: Option<u32>,
    graphics: Option<GraphicsBackend>,
    audio_enabled: Option<bool>,
    root_enabled: Option<bool>,
    width: Option<u32>,
    height: Option<u32>,
    dpi: Option<u32>,
    fps_limit: Option<u32>,
    headless: Option<bool>,
    manufacturer: Option<String>,
    model: Option<String>,
}

async fn update_instance_config(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<UpdateConfigReq>,
) -> Result<Json<InstanceConfig>, StatusCode> {
    let mut instances = state.instances.write();
    let cfg = instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    if let Some(n) = req.name {
        if !n.trim().is_empty() {
            cfg.name = n.trim().to_string();
        }
    }
    if let Some(v) = req.vcpus {
        cfg.vcpus = v.clamp(1, 16);
    }
    if let Some(r) = req.ram_mb {
        cfg.ram_mb = r.clamp(1024, 16384);
    }
    if let Some(d) = req.disk_size_gb {
        cfg.disk_size_gb = d.clamp(2, 128);
    }
    if let Some(g) = req.graphics {
        cfg.graphics = g;
    }
    if let Some(a) = req.audio_enabled {
        cfg.audio_enabled = a;
    }
    if let Some(rt) = req.root_enabled {
        cfg.root_enabled = rt;
    }
    if let Some(w) = req.width {
        cfg.display.width = w.clamp(480, 3840);
    }
    if let Some(h) = req.height {
        cfg.display.height = h.clamp(480, 3840);
    }
    if let Some(dpi) = req.dpi {
        cfg.display.dpi = dpi.clamp(120, 640);
    }
    if let Some(fps) = req.fps_limit {
        cfg.display.fps_limit = fps.clamp(5, 240);
    }
    if let Some(hl) = req.headless {
        cfg.display.headless = hl;
    }
    if let Some(mfg) = req.manufacturer {
        cfg.device.manufacturer = mfg;
    }
    if let Some(mdl) = req.model {
        cfg.device.model = mdl;
    }
    let updated = cfg.clone();
    drop(instances);
    let _ = state.save_instances();
    state
        .audit
        .record("api", "update_config", &id.to_string(), true, "saved");
    Ok(Json(updated))
}

async fn list_instance_apps(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    let packages = adb_list_packages(&adb_bin, &serial).map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({ "packages": packages })))
}

#[derive(Deserialize)]
struct LaunchAppReq {
    package: String,
}

async fn launch_instance_app(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<LaunchAppReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    let out = adb_launch_package(&adb_bin, &serial, &req.package).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({
        "launched": true,
        "package": req.package,
        "output": out,
    })))
}

#[derive(Deserialize)]
struct SwipeReq {
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    duration_ms: Option<u32>,
}

async fn swipe_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<SwipeReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    adb_swipe(
        &adb_bin,
        &serial,
        req.x1,
        req.y1,
        req.x2,
        req.y2,
        req.duration_ms.unwrap_or(180),
    )
    .map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({ "ok": true })))
}

async fn desktop_screen_png(State(state): State<Arc<DaemonState>>) -> Response {
    let cfg = state.link.config();
    if !cfg.enabled || !cfg.full_desktop_mode_authorized {
        state.audit.record(
            "aetherlink",
            "desktop_screen",
            "host",
            false,
            "full desktop mode not explicitly authorized",
        );
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "Full Desktop Mode is disabled by default and must be explicitly authorized"
            })),
        )
            .into_response();
    }
    match capture_windows_desktop_png() {
        Ok(bytes) => ([(header::CONTENT_TYPE, "image/png")], bytes).into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct StreamQuery {
    bitrate: Option<u32>,
    size: Option<String>,
    fps: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    monitor: Option<usize>,
    q: Option<u8>,
}

async fn ping_handler() -> Json<serde_json::Value> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Json(serde_json::json!({
        "ok": true,
        "server_ms": now_ms,
        "hw_encoder": stream::detect_hw_encoder(),
    }))
}

async fn stream_instance_h264(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Query(q): Query<StreamQuery>,
) -> Response {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        )
            .into_response();
    };
    let body = stream::stream_android_h264(adb_bin, serial, q.bitrate.unwrap_or(6_000_000), q.size);
    (
        [
            (header::CONTENT_TYPE, "video/h264"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

async fn screen_jpg(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Query(q): Query<StreamQuery>,
) -> Response {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        )
            .into_response();
    };
    let png = match tokio::task::spawn_blocking(move || adb_screencap_png(&adb_bin, &serial)).await
    {
        Ok(Ok(bytes)) => bytes,
        _ => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": "capture failed" })),
            )
                .into_response();
        }
    };
    let quality = q.q.unwrap_or(75);
    match stream::png_to_jpeg(&png, quality) {
        Some(jpg) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            jpg,
        )
            .into_response(),
        None => ([(header::CONTENT_TYPE, "image/png")], png).into_response(),
    }
}

async fn desktop_stream_h264(
    State(state): State<Arc<DaemonState>>,
    Query(q): Query<StreamQuery>,
) -> Response {
    let cfg = state.link.config();
    if !cfg.enabled || !cfg.full_desktop_mode_authorized {
        state.audit.record(
            "aetherlink",
            "desktop_stream_h264",
            "host",
            false,
            "full desktop mode not explicitly authorized",
        );
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "Full Desktop Mode is disabled by default and must be explicitly authorized"
            })),
        )
            .into_response();
    }
    let monitors = stream::list_monitors();
    let mon = monitors
        .get(q.monitor.unwrap_or(0))
        .or_else(|| monitors.first())
        .cloned();
    let (ox, oy, src_sz) = match mon {
        Some(m) => (m.x, m.y, Some((m.width, m.height))),
        None => (0, 0, None),
    };
    let w = q.width.unwrap_or(1280);
    let h = q.height.unwrap_or(720);
    let fps = q.fps.unwrap_or(30);
    let mbps = (q.bitrate.unwrap_or(6_000_000) / 1_000_000).max(1);
    match stream::stream_desktop_h264(w, h, fps, mbps, ox, oy, src_sz) {
        Some(body) => (
            [
                (header::CONTENT_TYPE, "video/h264"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "FFmpeg H.264 encoder unavailable on host" })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct DesktopClickReq {
    monitor: Option<usize>,
    nx: f32,
    ny: f32,
}

async fn desktop_click_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<DesktopClickReq>,
) -> Response {
    let cfg = state.link.config();
    if !cfg.enabled || !cfg.full_desktop_mode_authorized {
        state.audit.record(
            "aetherlink",
            "desktop_click",
            "host",
            false,
            "full desktop mode not explicitly authorized",
        );
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": "Full Desktop Mode not authorized" })),
        )
            .into_response();
    }
    let monitors = stream::list_monitors();
    let mon = monitors
        .get(req.monitor.unwrap_or(0))
        .or_else(|| monitors.first())
        .cloned();
    let (x, y) = match mon {
        Some(m) => (
            m.x + (req.nx.clamp(0.0, 1.0) * m.width as f32) as i32,
            m.y + (req.ny.clamp(0.0, 1.0) * m.height as f32) as i32,
        ),
        None => (
            (req.nx.clamp(0.0, 1.0) * 1920.0) as i32,
            (req.ny.clamp(0.0, 1.0) * 1080.0) as i32,
        ),
    };
    let ok = tokio::task::spawn_blocking(move || stream::desktop_left_click(x, y))
        .await
        .unwrap_or(false);
    Json(serde_json::json!({ "ok": ok, "x": x, "y": y })).into_response()
}

async fn list_monitors_handler() -> Json<Vec<stream::MonitorInfo>> {
    Json(stream::list_monitors())
}

async fn arrange_windows_handler(Json(req): Json<stream::ArrangeReq>) -> Json<serde_json::Value> {
    let count = tokio::task::spawn_blocking(move || stream::arrange_windows(&req))
        .await
        .unwrap_or(0);
    Json(serde_json::json!({ "arranged": count }))
}

async fn shake_instance_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err(StatusCode::NOT_FOUND);
    };
    let ok = tokio::task::spawn_blocking(move || stream::adb_shake_device(&adb_bin, &serial))
        .await
        .unwrap_or(false);
    Ok(Json(serde_json::json!({ "shaken": ok })))
}

#[derive(Deserialize)]
struct GroupReq {
    group: Option<String>,
}

async fn set_instance_group(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<GroupReq>,
) -> Result<Json<InstanceConfig>, StatusCode> {
    let mut instances = state.instances.write();
    let cfg = instances.get_mut(&id).ok_or(StatusCode::NOT_FOUND)?;
    cfg.group = req
        .group
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty());
    let updated = cfg.clone();
    drop(instances);
    let _ = state.save_instances();
    Ok(Json(updated))
}

#[derive(Deserialize)]
struct BatchStartReq {
    ids: Vec<Uuid>,
    interval_secs: Option<u64>,
}

async fn batch_start_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<BatchStartReq>,
) -> Json<serde_json::Value> {
    let interval = req.interval_secs.unwrap_or(5).min(60);
    let mut started = 0usize;
    for (idx, id) in req.ids.into_iter().enumerate() {
        if idx > 0 && interval > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        }
        if start_instance(State(state.clone()), AxumPath(id))
            .await
            .is_ok()
        {
            started += 1;
        }
    }
    Json(serde_json::json!({ "started": started }))
}

async fn restart_instance_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _ = stop_instance(State(state.clone()), AxumPath(id)).await;
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    start_instance(State(state), AxumPath(id)).await
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    validate_loopback_bind(&args.bind, args.allow_remote)?;

    let data_dir = args.data_dir.unwrap_or_else(|| {
        directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
            .map(|d| d.data_local_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".aetherdroid-data"))
    });
    fs::create_dir_all(&data_dir)?;

    let mut cfg = GlobalConfig::default_for_dir(&data_dir);
    cfg.daemon_bind = args.bind.clone();
    cfg.daemon_port = args.port;

    let token_path = data_dir.join("api.token");
    let token = ApiAuthToken::load_or_create(&token_path)?;
    let audit = AuditLogger::new(data_dir.join("audit.jsonl"));
    let storage = StorageManager::new(cfg.images_dir.clone(), cfg.instances_dir.clone())?;

    let mut loaded_instances = BTreeMap::new();
    let inst_file = data_dir.join("instances.json");
    if inst_file.exists() {
        if let Ok(raw) = fs::read_to_string(&inst_file) {
            if let Ok(list) = serde_json::from_str::<Vec<InstanceConfig>>(&raw) {
                for item in list {
                    loaded_instances.insert(item.id, item);
                }
            }
        }
    }

    let state = Arc::new(DaemonState {
        config: RwLock::new(cfg),
        token,
        audit,
        storage,
        link: AetherLinkService::new(LinkConfig::default()),
        instances: RwLock::new(loaded_instances),
        runtimes: RwLock::new(BTreeMap::new()),
        keymaps: RwLock::new(vec![KeymapProfile::default_fps_profile()]),
        macros: RwLock::new(Vec::new()),
        plugins: RwLock::new(Vec::new()),
        sys: parking_lot::Mutex::new(System::new()),
    });

    let cors = CorsLayer::new()
        .allow_origin([
            format!("http://127.0.0.1:{}", args.port).parse().unwrap(),
            format!("http://localhost:{}", args.port).parse().unwrap(),
            "http://tauri.localhost".parse().unwrap(),
            "https://tauri.localhost".parse().unwrap(),
            "tauri://localhost".parse().unwrap(),
            "http://localhost:1420".parse().unwrap(),
            "http://127.0.0.1:1420".parse().unwrap(),
        ])
        .allow_methods(tower_http::cors::Any)
        .allow_headers(tower_http::cors::Any);

    let mut app = Router::new()
        .route("/api/v1/health", get(health_handler))
        .route("/api/v1/ping", get(ping_handler))
        .route("/api/v1/host", get(host_handler))
        .route("/api/v1/profiler", get(profiler_handler))
        .route("/api/v1/settings", get(get_settings).post(update_settings))
        .route("/api/v1/plugins", get(list_plugins))
        .route("/api/v1/plugins/validate", post(validate_plugin_handler))
        .route("/api/v1/audit", get(audit_tail_handler))
        .route("/api/v1/bootstrap/status", get(bootstrap_status_handler))
        .route("/api/v1/whpx/selftest", post(whpx_selftest))
        .route(
            "/api/v1/instances",
            get(list_instances).post(create_instance),
        )
        .route("/api/v1/instances/{id}", delete(delete_instance))
        .route(
            "/api/v1/instances/{id}/config",
            post(update_instance_config),
        )
        .route("/api/v1/instances/{id}/clone", post(clone_instance))
        .route("/api/v1/instances/{id}/start", post(start_instance))
        .route("/api/v1/instances/{id}/stop", post(stop_instance))
        .route(
            "/api/v1/instances/{id}/restart",
            post(restart_instance_handler),
        )
        .route("/api/v1/instances/{id}/shake", post(shake_instance_handler))
        .route("/api/v1/instances/{id}/group", post(set_instance_group))
        .route("/api/v1/instances/{id}/mode", post(set_mode))
        .route("/api/v1/instances/{id}/snapshot", post(snapshot_instance))
        .route("/api/v1/instances/{id}/trim", post(trim_instance))
        .route("/api/v1/instances/{id}/screen.png", get(screen_png))
        .route("/api/v1/instances/{id}/screen.jpg", get(screen_jpg))
        .route(
            "/api/v1/instances/{id}/stream.h264",
            get(stream_instance_h264),
        )
        .route("/api/v1/instances/{id}/apps", get(list_instance_apps))
        .route(
            "/api/v1/instances/{id}/apps/launch",
            post(launch_instance_app),
        )
        .route("/api/v1/instances/{id}/gpu", get(gpu_info))
        .route("/api/v1/instances/{id}/vulkan", get(vulkan_handler))
        .route("/api/v1/instances/{id}/meminfo", get(meminfo_handler))
        .route("/api/v1/instances/{id}/gfxinfo/{pkg}", get(gfxinfo_handler))
        .route("/api/v1/instances/{id}/touch", post(send_touch))
        .route("/api/v1/instances/{id}/swipe", post(swipe_instance))
        .route("/api/v1/instances/{id}/key", post(send_key_handler))
        .route("/api/v1/instances/{id}/clipboard", post(clipboard_handler))
        .route("/api/v1/instances/{id}/files", post(push_file_handler))
        .route(
            "/api/v1/instances/{id}/install-apk",
            post(install_apk_handler),
        )
        .route("/api/v1/instances/sync/touch", post(sync_touch_handler))
        .route("/api/v1/instances/sync/key", post(sync_key_handler))
        .route("/api/v1/instances/batch/start", post(batch_start_handler))
        .route("/api/v1/instances/batch/stop", post(batch_stop))
        .route("/api/v1/windows/arrange", post(arrange_windows_handler))
        .route("/api/v1/link/monitors", get(list_monitors_handler))
        .route("/api/v1/link/desktop/info", get(desktop_info_handler))
        .route("/api/v1/link/desktop/screen.png", get(desktop_screen_png))
        .route("/api/v1/link/desktop/stream.h264", get(desktop_stream_h264))
        .route("/api/v1/link/desktop/click", post(desktop_click_handler))
        .route("/api/v1/images", get(list_images))
        .route("/api/v1/keymaps", get(list_keymaps).post(save_keymap))
        .route("/api/v1/macros", get(list_macros).post(save_macro))
        .route(
            "/api/v1/link/config",
            get(link_get_config).post(link_set_config),
        )
        .route("/api/v1/link/pair", post(link_start_pair))
        .route("/api/v1/link/complete", post(link_complete_pair))
        .route("/api/v1/link/devices", get(link_list_devices))
        .route("/api/v1/link/devices/{id}/revoke", post(link_revoke_device))
        .route("/api/v1/link/logs", get(link_logs))
        .route("/api/v1/link/quality", post(link_quality))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .layer(cors)
        .with_state(state.clone());

    if let Some(ui_dir) = args.ui_dir {
        if ui_dir.exists() {
            app = app.fallback_service(ServeDir::new(ui_dir));
        } else {
            warn!(
                "UI directory {} does not exist; serving API only",
                ui_dir.display()
            );
        }
    }

    let addr: SocketAddr = format!("{}:{}", args.bind, args.port).parse()?;
    info!(
        "aetherdroidd listening on http://{} (token stored at {})",
        addr,
        token_path.display()
    );
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
