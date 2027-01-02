//! AetherDroid headless background daemon (`aetherdroidd`).
//!
//! Owns all Android instance lifecycles (`AospWhpx`, `WhpxNative`, `QemuWhpx`),
//! CoW storage, resource governor, AFK watchdogs, AetherLink remote companion host,
//! and exposes a token-authenticated `127.0.0.1` REST API + desktop management UI.

mod audio;
mod integrated_api;
mod runtime_adapter;
mod stream;
mod tls;

use aetherdroid_automation::{
    verify_plugin_sandbox, MacroScript, PluginManifest, PluginPermission,
};
use aetherdroid_backend::{
    adb_gfxinfo, adb_gpu_info, adb_guest_meminfo, adb_launch_package, adb_list_packages,
    adb_push_file, adb_screencap_png, adb_send_key, adb_send_touch, adb_set_clipboard, adb_swipe,
    adb_vulkan_vkjson, aether_os_image_catalog, begin_quickboot_mode_transition_with_policy,
    capture_windows_desktop_png, clone_avd_userdata, create_avd_userdata_snapshot_with_policy,
    install_android_package, install_sdk_image, list_avd_snapshots, official_sdk_image_catalog,
    provision_aether_home, reset_quickboot_snapshots_with_policy, resolve_aether_os_image,
    restore_avd_userdata_snapshot_with_policy, uninstall_sdk_image, BackendProbe,
    EmulatorGrpcClient, GrpcTouch, RunningAetherInstance, RunningAospInstance, RunningQemuInstance,
    CONSOLE_PORT_MAX, CONSOLE_PORT_MIN,
};
use aetherdroid_core::{
    BackendKind, GlobalConfig, GraphicsBackend, InstanceConfig, InstanceMetrics, InstanceState,
    OperatingMode,
};
use aetherdroid_governor::{sample_system_profile_with_goal, HostResources, SchedulingGoal};
use aetherdroid_input::{KeymapProfile, TouchEvent};
use aetherdroid_lab::{
    verify_binary_not_quarantined, verify_process_tree_no_hw_vulkan, GraphicsPolicyMode,
    LabCoordinator, SnapshotPreflightRequest,
};
use aetherdroid_link::{
    AetherLinkService, LinkConfig, LinkRole, PairedDevice, StreamQualityProfile,
};
use aetherdroid_security::{
    acquire_exclusive_data_dir_lock, harden_secret_file_permissions, validate_file_push_source,
    validate_loopback_bind, ApiAuthToken, AuditLogger, DataDirLock,
};
use aetherdroid_storage::StorageManager;
use axum::{
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Extension, Json, Router,
};
use clap::Parser;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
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
    /// Explicit unsafe opt-in to bind plaintext HTTP on a non-loopback address alongside/instead
    /// of HTTPS TLS. Disabled by default so `--allow-remote` keeps plaintext HTTP loopback-only
    /// while serving remote AetherLink strictly over pinned HTTPS TLS (P1-02).
    #[arg(long, default_value_t = false)]
    allow_insecure_remote_http: bool,
    /// Optional HTTPS TLS port with built-in self-signed ECDSA P-256 cert + SHA-256 pinning (DEF-LINK-002).
    /// When omitted and `--allow-remote` is set, defaults automatically to `port + 1`.
    #[arg(long)]
    tls_port: Option<u16>,
    /// Centralized graphics compatibility policy (`safe_software_qa` | `single_instance_hardware_test` | `approved_multi_instance_hardware_test` | `normal_consumer_gaming`).
    #[arg(long)]
    graphics_policy: Option<String>,
    /// Enable optional Aether Agent subsystem (`/agent/v1/*`, disabled by default).
    #[arg(long, default_value_t = false)]
    enable_agent: bool,
    /// Approved host directory for Aether Agent `install_apk` staging (unset = disabled).
    #[arg(long)]
    approved_apk_root: Option<PathBuf>,
}

pub(crate) struct LiveRuntime {
    pub(crate) generation: u64,
    pub(crate) started_at: Instant,
    effective_policy: GraphicsPolicyMode,
    aether: Option<RunningAetherInstance>,
    aosp: Option<RunningAospInstance>,
    qemu: Option<RunningQemuInstance>,
    crosvm: Option<aetherdroid_backend::CrosvmInstanceHandle>,
    #[allow(dead_code)]
    whpx_serial: Option<String>,
    boot_ms: Option<u64>,
    pub(crate) state: InstanceState,
    recovery_count: u32,
}

impl LiveRuntime {
    pub(crate) fn pid(&self) -> Option<u32> {
        self.aether
            .as_ref()
            .map(|a| a.pid())
            .or_else(|| self.aosp.as_ref().map(|a| a.pid()))
            .or_else(|| self.qemu.as_ref().map(|q| q.pid()))
            .or_else(|| self.crosvm.as_ref().map(|c| c.pid()))
    }

    pub(crate) fn adb_pair(&self) -> Option<(PathBuf, String)> {
        self.aether
            .as_ref()
            .map(|a| (a.adb_bin.clone(), a.adb_serial.clone()))
            .or_else(|| {
                self.aosp
                    .as_ref()
                    .map(|a| (a.adb_bin.clone(), a.adb_serial.clone()))
            })
            .or_else(|| {
                self.crosvm.as_ref().filter(|c| c.adb_port > 0).map(|c| {
                    let adb_bin = c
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
                    (adb_bin, format!("127.0.0.1:{}", c.adb_port))
                })
            })
    }

    pub(crate) fn grpc_port(&self) -> Option<u16> {
        self.aether
            .as_ref()
            .map(|a| a.grpc_port)
            .or_else(|| self.aosp.as_ref().map(|a| a.grpc_port))
    }

    pub(crate) fn shm_names(&self) -> Option<(String, String)> {
        self.aether
            .as_ref()
            .map(|a| (a.shm_mapping_name.clone(), a.shm_event_name.clone()))
            .or_else(|| {
                self.crosvm.as_ref().and_then(|c| {
                    c.shm_mapping
                        .as_ref()
                        .zip(c.shm_event.as_ref())
                        .map(|(m, e)| (m.clone(), e.clone()))
                })
            })
    }

    fn console_port(&self) -> Option<u16> {
        self.aether
            .as_ref()
            .map(|a| a.console_port)
            .or_else(|| self.aosp.as_ref().map(|a| a.console_port))
    }

    fn lease_id(&self) -> Option<Uuid> {
        self.aether
            .as_ref()
            .and_then(|a| a.lease_id())
            .or_else(|| self.aosp.as_ref().and_then(|a| a.lease_id()))
            .or_else(|| self.qemu.as_ref().and_then(|q| q.lease_id()))
            .or_else(|| self.crosvm.as_ref().and_then(|c| c.lease_id()))
    }

    /// Non-blocking liveness poll: treats uncertain `try_wait()` errors conservatively as ALIVE so
    /// reconciliation NEVER cleans up or releases leases without confirmed exit (R7-P1-01).
    fn is_alive(&mut self) -> bool {
        if let Some(ref mut a) = self.aether {
            return a.is_alive();
        }
        if let Some(ref mut a) = self.aosp {
            return !matches!(a.child.try_wait(), Ok(Some(_)));
        }
        if let Some(ref mut q) = self.qemu {
            return !matches!(q.child.try_wait(), Ok(Some(_)));
        }
        if let Some(ref mut c) = self.crosvm {
            return c.is_running().unwrap_or(true);
        }
        true
    }

    fn handle_confirmed_unexpected_exit(&mut self, id: Uuid) {
        if let Some(ref mut a) = self.aether {
            match a.handle_unexpected_exit() {
                Ok(Some(sig)) => warn!(
                    instance_id = %id,
                    signature = %sig,
                    "persisted GPU device-loss / abnormal hardware VM exit interlock in LabCoordinator"
                ),
                Ok(None) => {}
                Err(e) => warn!(
                    instance_id = %id,
                    error = %e,
                    "CRITICAL: failed persisting GPU device-loss interlock on unexpected VM exit"
                ),
            }
        } else if let Some(ref mut c) = self.crosvm {
            match c.handle_unexpected_exit() {
                Ok(Some(sig)) => warn!(
                    instance_id = %id,
                    signature = %sig,
                    "persisted crosvm GPU device-loss / abnormal hardware VM exit interlock in LabCoordinator"
                ),
                Ok(None) => {}
                Err(e) => warn!(
                    instance_id = %id,
                    error = %e,
                    "CRITICAL: failed persisting crosvm GPU device-loss interlock on unexpected VM exit"
                ),
            }
        }
    }

    pub(crate) fn backend_label(&self) -> &'static str {
        if self.aether.is_some() {
            "aether_runtime"
        } else if self.aosp.is_some() {
            "sdk_compatibility"
        } else if self.qemu.is_some() {
            "qemu_whpx"
        } else if self.crosvm.is_some() {
            "crosvm_whpx"
        } else {
            "whpx_native"
        }
    }

    pub(crate) fn stop(&mut self) -> anyhow::Result<()> {
        if let Some(ref mut a) = self.aether {
            a.stop()?;
        }
        if let Some(ref mut a) = self.aosp {
            a.stop()?;
        }
        if let Some(ref mut q) = self.qemu {
            q.stop()?;
        }
        if let Some(ref mut c) = self.crosvm {
            c.stop()?;
        }
        Ok(())
    }
}

/// Owned `'static` per-instance lifecycle reservation that can be moved into blocking stop tasks
/// so HTTP cancellation can NEVER release the lock while a VM is still terminating (P1-04).
pub(crate) struct LifecycleGuard {
    set: Arc<parking_lot::Mutex<HashSet<Uuid>>>,
    id: Uuid,
}

impl Drop for LifecycleGuard {
    fn drop(&mut self) {
        self.set.lock().remove(&self.id);
    }
}

pub(crate) type GamepadSlotTable = BTreeMap<u8, (u8, i32, i32)>;

pub(crate) struct DaemonState {
    pub(crate) config: RwLock<GlobalConfig>,
    token: ApiAuthToken,
    pub(crate) audit: AuditLogger,
    storage: StorageManager,
    pub(crate) link: AetherLinkService,
    pub(crate) catalog: parking_lot::Mutex<aetherdroid_catalog::ImageCatalogManager>,
    coordinator: LabCoordinator,
    graphics_policy: GraphicsPolicyMode,
    daemon_sha256: String,
    pub(crate) instances: RwLock<BTreeMap<Uuid, InstanceConfig>>,
    persist_lock: parking_lot::Mutex<()>,
    pub(crate) runtimes: RwLock<BTreeMap<Uuid, LiveRuntime>>,
    next_runtime_gen: AtomicU64,
    mutating: Arc<parking_lot::Mutex<HashSet<Uuid>>>,
    grpc_clients: tokio::sync::RwLock<BTreeMap<Uuid, (u64, EmulatorGrpcClient)>>,
    _data_dir_lock: DataDirLock,
    pub(crate) keymaps: RwLock<Vec<KeymapProfile>>,
    macros: RwLock<Vec<MacroScript>>,
    pub(crate) visual_macros: RwLock<Vec<aetherdroid_gaming::VisualMacro>>,
    pub(crate) macro_stops: RwLock<BTreeMap<String, (Uuid, Arc<std::sync::atomic::AtomicBool>)>>,
    pub(crate) gamepad_slots: parking_lot::Mutex<BTreeMap<Uuid, GamepadSlotTable>>,
    pub(crate) input_locks: parking_lot::Mutex<BTreeMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) agent_coordinator: RwLock<
        Option<Arc<aetherdroid_agent::AgentCoordinator<runtime_adapter::DaemonRuntimeAdapter>>>,
    >,
    plugins: RwLock<Vec<PluginManifest>>,
    pub(crate) sys: parking_lot::Mutex<System>,
    tls_port: Option<u16>,
    tls_fingerprint_sha256: Option<String>,
    http_loopback_only: bool,
    tls_loopback_only: bool,
    remote_tls_required: bool,
}

/// Atomically select an unused even console port strictly inside `5554..=5682` (or configured
/// disjoint `AETHERDROID_CONSOLE_PORT_MIN..=AETHERDROID_CONSOLE_PORT_MAX`), checking host TCP availability.
fn allocate_console_port_locked(
    instances: &BTreeMap<Uuid, InstanceConfig>,
) -> Result<u16, (StatusCode, Json<serde_json::Value>)> {
    let base = std::env::var("AETHERDROID_CONSOLE_PORT_MIN")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .map(|p| {
            let clamped = p.clamp(CONSOLE_PORT_MIN, CONSOLE_PORT_MAX);
            if clamped.is_multiple_of(2) {
                clamped
            } else {
                clamped.saturating_add(1).min(CONSOLE_PORT_MAX)
            }
        })
        .unwrap_or(CONSOLE_PORT_MIN);
    let max_port = std::env::var("AETHERDROID_CONSOLE_PORT_MAX")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .map(|p| p.clamp(base, CONSOLE_PORT_MAX))
        .unwrap_or(CONSOLE_PORT_MAX);
    allocate_console_port_range(instances, base, max_port, true)
}

fn host_console_slot_free(port: u16) -> bool {
    let grpc_port = 8554 + (port - CONSOLE_PORT_MIN);
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
        && std::net::TcpListener::bind(("127.0.0.1", port + 1)).is_ok()
        && std::net::TcpListener::bind(("127.0.0.1", grpc_port)).is_ok()
}

fn ensure_host_console_slot_free(port: u16) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if !host_console_slot_free(port) {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!(
                    "console/ADB/gRPC port slot {port} is already bound on 127.0.0.1 by another process; configure a disjoint AETHERDROID_CONSOLE_PORT_MIN..MAX range"
                )
            })),
        ));
    }
    Ok(())
}

fn allocate_console_port_range(
    instances: &BTreeMap<Uuid, InstanceConfig>,
    start_port: u16,
    max_port: u16,
    check_host_ports: bool,
) -> Result<u16, (StatusCode, Json<serde_json::Value>)> {
    let mut port = start_port;
    while port <= max_port {
        let in_registry = instances.values().any(|i| i.network.adb_host_port == port);
        let host_free = !check_host_ports || host_console_slot_free(port);
        if !in_registry && host_free {
            return Ok(port);
        }
        port = port.saturating_add(2);
    }
    Err((
        StatusCode::CONFLICT,
        Json(serde_json::json!({
            "error": format!(
                "console port pool exhausted ({start_port}..={max_port}); delete an unused instance first"
            )
        })),
    ))
}

impl DaemonState {
    pub(crate) fn alloc_runtime_gen(&self) -> u64 {
        self.next_runtime_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn input_lock(&self, id: Uuid) -> Arc<tokio::sync::Mutex<()>> {
        self.input_locks
            .lock()
            .entry(id)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub(crate) fn stop_macros_for_instance(&self, id: Uuid) -> usize {
        let stops = self.macro_stops.read();
        let mut stopped = 0usize;
        for (target_id, flag) in stops.values() {
            if *target_id == id {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
                stopped += 1;
            }
        }
        stopped
    }

    pub(crate) fn try_lock_instance(
        &self,
        id: Uuid,
    ) -> Result<LifecycleGuard, (StatusCode, Json<serde_json::Value>)> {
        let mut set = self.mutating.lock();
        if !set.insert(id) {
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "another lifecycle operation (start/stop/snapshot/restore/delete/clone) is already in progress for this instance"
                })),
            ));
        }
        Ok(LifecycleGuard {
            set: Arc::clone(&self.mutating),
            id,
        })
    }

    /// Reap any VM runtimes whose child process is CONFIRMED exited, performing blocking log,
    /// Quickboot, and LabCoordinator cleanup strictly OUTSIDE `runtimes.write()` (R7-P2-04 / R7-P1-01).
    pub(crate) fn reconcile_dead_runtimes(&self) {
        let mut dead_ids = Vec::new();
        let mut removed_handles = Vec::new();
        {
            let mut runtimes = self.runtimes.write();
            for (id, rt) in runtimes.iter_mut() {
                if !rt.is_alive() {
                    dead_ids.push(*id);
                }
            }
            for id in &dead_ids {
                warn!("reaping confirmed-exited VM runtime for instance {id}");
                if let Some(handle) = runtimes.remove(id) {
                    removed_handles.push((*id, handle));
                }
            }
        }
        if !dead_ids.is_empty() {
            if let Ok(mut clients) = self.grpc_clients.try_write() {
                for id in dead_ids {
                    clients.remove(&id);
                }
            }
        }
        for (id, mut handle) in removed_handles {
            handle.handle_confirmed_unexpected_exit(id);
        }
    }

    fn instances_file(&self) -> PathBuf {
        self.config.read().data_dir.join("instances.json")
    }

    #[allow(dead_code)]
    fn save_instances(&self) -> anyhow::Result<()> {
        let _persist = self.persist_lock.lock();
        let map = self.instances.read();
        let list: Vec<&InstanceConfig> = map.values().collect();
        save_instances_list(&self.instances_file(), &list).map(|_| ())
    }

    /// Return a persistent pooled authenticated gRPC client bound strictly to the current
    /// runtime generation (DEF-SEC-001 / P2-6). Revalidates generation INSIDE the `grpc_clients`
    /// write lock so concurrent stop/reap invalidation can never race with publication.
    pub(crate) async fn get_or_connect_grpc(&self, id: Uuid) -> Option<EmulatorGrpcClient> {
        let (current_gen, port, pid) = {
            let rt = self.runtimes.read();
            let r = rt.get(&id)?;
            (r.generation, r.grpc_port()?, r.pid())
        };
        if let Some((cached_gen, existing)) = self.grpc_clients.read().await.get(&id).cloned() {
            if cached_gen == current_gen {
                return Some(existing);
            }
        }
        let client = match pid {
            Some(p) => EmulatorGrpcClient::connect_for_pid(port, p).await.ok()?,
            None => EmulatorGrpcClient::connect(port).await.ok()?,
        };
        let mut cache = self.grpc_clients.write().await;
        // Lock order: `grpc_clients` -> `runtimes` (never held across `.await`).
        // Keep `runtimes` read guard held across `cache.insert` so stop/reap cannot remove the
        // runtime between the generation check and publication (P2-6).
        let runtimes = self.runtimes.read();
        let still_current = runtimes
            .get(&id)
            .is_some_and(|r| r.generation == current_gen);
        if !still_current {
            cache.remove(&id);
            return None;
        }
        cache.insert(id, (current_gen, client.clone()));
        drop(runtimes);
        Some(client)
    }

    pub(crate) async fn drop_grpc_client(&self, id: Uuid) {
        self.grpc_clients.write().await.remove(&id);
    }
}

/// Atomically persist `instances.json` and update its verified recovery backup `instances.json.bak`.
/// Returns `Ok(true)` when BOTH primary commit and `.bak` readback verification succeed;
/// `Ok(false)` when primary commit succeeded but `.bak` verification degraded (logged loudly via `warn!`
/// without rolling back or diverging committed disk vs. in-memory state, P1-NEW / P2-5);
/// `Err(e)` ONLY when the primary `instances.json` commit itself failed (leaving disk & memory unchanged).
fn save_instances_list(path: &Path, list: &[&InstanceConfig]) -> anyhow::Result<bool> {
    // Explicitly honor read-only file attribute/permissions on Windows & Unix (DEF-DATA-002).
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            anyhow::bail!(
                "refusing to overwrite symlinked instances registry {}",
                path.display()
            );
        }
        if meta.permissions().readonly() {
            anyhow::bail!("instances registry {} is read-only", path.display());
        }
    }
    let body = serde_json::to_string_pretty(list)?;
    let tmp = path.with_extension(format!("json.{}.tmp", Uuid::new_v4().simple()));
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(body.as_bytes())?;
        f.flush()?;
        f.sync_all()?;
    }

    let mut rename_err = None;
    for attempt in 0..5 {
        match fs::rename(&tmp, path) {
            Ok(()) => {
                rename_err = None;
                break;
            }
            Err(e) => {
                let is_ro = fs::symlink_metadata(path)
                    .map(|m| m.permissions().readonly())
                    .unwrap_or(false);
                if is_ro || attempt == 4 {
                    rename_err = Some(e);
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
        }
    }
    if let Some(e) = rename_err {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }

    // Verified atomic recovery backup copy (`instances.json.bak`) with readback check (DEF-DATA-002 / P1-NEW / P2-5).
    // Because the primary commit above has already succeeded, surface backup degradation loudly via
    // `Ok(false)` + warning rather than returning `Err` and causing callers to diverge in-memory state.
    let bak = path.with_extension("json.bak");
    let bak_tmp = path.with_extension(format!("json.bak.{}.tmp", Uuid::new_v4().simple()));
    let bak_res: anyhow::Result<()> = (|| {
        let mut bf = fs::File::create(&bak_tmp)?;
        bf.write_all(body.as_bytes())?;
        bf.flush()?;
        bf.sync_all()?;
        drop(bf);
        fs::rename(&bak_tmp, &bak)?;
        let readback = fs::read(&bak)?;
        if readback != body.as_bytes() {
            anyhow::bail!("recovery backup readback mismatch at {}", bak.display());
        }
        Ok(())
    })();
    if let Err(e) = bak_res {
        let _ = fs::remove_file(&bak_tmp);
        warn!(
            "DEGRADED RECOVERY BACKUP: instances.json committed cleanly, but verified recovery backup {} failed: {e}",
            bak.display()
        );
        return Ok(false);
    }
    Ok(true)
}

/// Load `instances.json` strictly fail-closed, returning `(instances, registry_present)` derived
/// from the single load operation (DEF-DATA-002 / P0-NEW / P2-5):
/// - Missing file -> `Ok((empty, false))`.
/// - Unreadable, symlinked, vanished mid-read, truncated, duplicate-UUID, or corrupt JSON ->
///   preserves original untouched, quarantines a `.corrupt.<ts>` copy when readable, and returns `Err`.
fn load_instances_fail_closed_with_presence(
    inst_file: &Path,
) -> anyhow::Result<(BTreeMap<Uuid, InstanceConfig>, bool)> {
    match fs::symlink_metadata(inst_file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((BTreeMap::new(), false)),
        Err(e) => {
            anyhow::bail!(
                "failed to stat instances registry {}: {e}",
                inst_file.display()
            );
        }
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                anyhow::bail!(
                    "instances registry {} is not a regular file",
                    inst_file.display()
                );
            }
        }
    }

    let raw_bytes = fs::read(inst_file).map_err(|e| {
        anyhow::anyhow!(
            "failed to read instances registry {}: {e}",
            inst_file.display()
        )
    })?;
    match serde_json::from_slice::<Vec<InstanceConfig>>(&raw_bytes) {
        Ok(list) => {
            let mut map = BTreeMap::new();
            for item in list {
                let dup_id = item.id;
                if map.insert(dup_id, item).is_some() {
                    let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
                    let uniq = &Uuid::new_v4().simple().to_string()[..8];
                    let quarantine = inst_file.with_extension(format!("json.corrupt.{ts}-{uniq}"));
                    let _ = fs::write(&quarantine, &raw_bytes);
                    anyhow::bail!(
                        "instances registry {} contains duplicate instance UUID {dup_id}; quarantined copy at {} — refusing to boot fail-open",
                        inst_file.display(),
                        quarantine.display()
                    );
                }
            }
            Ok((map, true))
        }
        Err(parse_err) => {
            let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
            let uniq = &Uuid::new_v4().simple().to_string()[..8];
            let quarantine = inst_file.with_extension(format!("json.corrupt.{ts}-{uniq}"));
            let _ = fs::write(&quarantine, &raw_bytes);
            let bak = inst_file.with_extension("json.bak");
            let bak_hint = if bak.is_file() {
                format!("; verified recovery backup available at {}", bak.display())
            } else {
                String::new()
            };
            anyhow::bail!(
                "corrupted instances registry {} ({parse_err}); preserved original and quarantined copy at {}{bak_hint} — refusing to boot fail-open",
                inst_file.display(),
                quarantine.display()
            );
        }
    }
}

fn find_aether_home_apk() -> Option<PathBuf> {
    let mut cands = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            cands.push(dir.join("AetherHome.apk"));
            if let Some(p1) = dir.parent() {
                cands.push(p1.join("AetherHome.apk"));
                if let Some(p2) = p1.parent() {
                    cands.push(
                        p2.join("aether-home")
                            .join("app")
                            .join("build")
                            .join("outputs")
                            .join("apk")
                            .join("debug")
                            .join("app-debug.apk"),
                    );
                    cands.push(p2.join("dist").join("AetherHome-0.6.0.apk"));
                }
            }
        }
    }
    cands.into_iter().find(|p| p.is_file())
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
    #[serde(alias = "apk_path")]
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
    instance_id: Option<Uuid>,
    rtt_ms: u32,
    packet_loss: f32,
}

#[derive(Clone)]
pub(crate) enum AuthPrincipal {
    HostAdmin,
    LinkDevice(PairedDevice),
}

/// Enforce per-instance RBAC authorization on request-body target UUIDs (leader, followers,
/// macro target, quality telemetry target) so scoped Admin/Controller devices can NEVER reach
/// unauthorized instances via body payloads (P0-01).
pub(crate) fn verify_principal_instances(
    principal: &AuthPrincipal,
    target_ids: &[Uuid],
) -> Result<(), (StatusCode, Json<serde_json::Value>)> {
    if let AuthPrincipal::LinkDevice(dev) = principal {
        let is_unscoped_admin = dev.role == LinkRole::Admin && dev.allowed_instances.is_empty();
        if !is_unscoped_admin {
            for id in target_ids {
                if !dev.allowed_instances.contains(id) {
                    return Err((
                        StatusCode::FORBIDDEN,
                        Json(serde_json::json!({
                            "error": format!("paired device is not authorized for instance {id}")
                        })),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Persist a secret token file atomically with restrictive owner-only Win32/POSIX ACLs (DEF-SEC-007).
pub(crate) fn write_owner_only_token(path: &Path, token: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("token.{}.tmp", Uuid::new_v4().simple()));
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        harden_secret_file_permissions(&tmp).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            std::io::Error::other(e.to_string())
        })?;
        f.write_all(token.as_bytes())?;
        f.flush()?;
        f.sync_all()?;
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    harden_secret_file_permissions(path).map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(())
}

#[derive(Clone)]
struct AuthSessionToken(Option<String>);

/// Centralized HTTP RBAC & instance-isolation check for paired AetherLink devices (P0-01).
fn check_link_device_http_auth(
    dev: &PairedDevice,
    method: &axum::http::Method,
    path: &str,
) -> Result<(), (StatusCode, &'static str)> {
    // 1. Host-admin-only control plane, restore, & host reconnaissance endpoints are never accessible by paired remote devices (DEF-SEC-004 / P0-3)
    let is_backup_restore = path.starts_with("/api/v1/instances/")
        && (path.ends_with("/restore") || path.ends_with("/backup/restore"));
    let host_admin_only = is_backup_restore
        || path.starts_with("/api/v1/link/config")
        || path.starts_with("/api/v1/link/pair")
        || path.starts_with("/api/v1/link/devices")
        || path.starts_with("/api/v1/link/logs")
        || path.starts_with("/api/v1/link/relay")
        || path.starts_with("/api/v1/agent/")
        || path.starts_with("/api/v1/catalog")
        || path.starts_with("/api/v1/apks/")
        || path.starts_with("/api/v1/capabilities")
        || path.starts_with("/api/v1/host")
        || path.starts_with("/api/v1/profiler")
        || path.starts_with("/api/v1/bootstrap/")
        || path.starts_with("/api/v1/settings")
        || path.starts_with("/api/v1/plugins")
        || path.starts_with("/api/v1/audit")
        || path.starts_with("/api/v1/whpx")
        || path.starts_with("/api/v1/lab/")
        || path.starts_with("/api/v1/images")
        || path.starts_with("/api/v1/runtime/images");
    if host_admin_only {
        return Err((
            StatusCode::FORBIDDEN,
            "host administrator authorization required",
        ));
    }

    // 2. Full Desktop Mode & host monitor enumeration require explicit per-device desktop authorization (DEF-SEC-004).
    // Host desktop audio additionally requires Admin or Controller role (never Viewer).
    if (path.starts_with("/api/v1/link/desktop/") || path.starts_with("/api/v1/link/monitors"))
        && !dev.desktop_authorized
    {
        return Err((
            StatusCode::FORBIDDEN,
            "paired device is not authorized for Full Desktop Mode",
        ));
    }
    if path == "/api/v1/link/desktop/stream.audio"
        && !matches!(dev.role, LinkRole::Admin | LinkRole::Controller)
    {
        return Err((
            StatusCode::FORBIDDEN,
            "host desktop audio requires Admin or Controller role",
        ));
    }

    // 3. Viewer role is strictly read-only across all endpoints
    if dev.role == LinkRole::Viewer && *method != axum::http::Method::GET {
        return Err((StatusCode::FORBIDDEN, "viewer role is read-only"));
    }

    // 4. Instance-level scoping & Admin-only destructive/administrative actions
    if let Some(rest) = path.strip_prefix("/api/v1/instances") {
        let is_admin_only_route = (rest.is_empty() && *method == axum::http::Method::POST)
            || rest.starts_with("/batch/")
            || rest.starts_with("/sync/")
            || *method == axum::http::Method::DELETE
            || rest.ends_with("/clone")
            || rest.ends_with("/backup")
            || rest.ends_with("/backup/restore")
            || rest.ends_with("/config")
            || rest.ends_with("/mode")
            || rest.ends_with("/group")
            || rest.ends_with("/install-apk")
            || rest.ends_with("/files")
            || rest.ends_with("/snapshot")
            || rest.ends_with("/snapshot/restore")
            || rest.ends_with("/restore")
            || rest.ends_with("/trim")
            || rest.ends_with("/display-transport")
            || rest.ends_with("/quickboot/reset");

        if is_admin_only_route && dev.role != LinkRole::Admin {
            return Err((
                StatusCode::FORBIDDEN,
                "admin role required for destructive or administrative instance operations",
            ));
        }

        // Enforce `allowed_instances` isolation fail-closed on every `/api/v1/instances/{uuid}...` route (P1-1).
        // Reject percent-encoded, non-canonical, or unparseable instance segments instead of failing open!
        if let Some(seg) = rest.strip_prefix('/').and_then(|s| s.split('/').next()) {
            if !seg.is_empty() && seg != "batch" && seg != "sync" {
                if seg.contains('%') {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "encoded or non-canonical instance identifier rejected",
                    ));
                }
                let Ok(target_id) = Uuid::parse_str(seg) else {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "invalid instance identifier rejected by authorization middleware",
                    ));
                };
                let is_unscoped_admin =
                    dev.role == LinkRole::Admin && dev.allowed_instances.is_empty();
                if !is_unscoped_admin && !dev.allowed_instances.contains(&target_id) {
                    return Err((
                        StatusCode::FORBIDDEN,
                        "paired device is not authorized for this instance",
                    ));
                }
            }
        }
    }

    // 5. Window arrangement, macros, visual-macros, keymaps mutations require Admin role
    if (*method != axum::http::Method::GET)
        && (path.starts_with("/api/v1/windows/")
            || path.starts_with("/api/v1/macros")
            || path.starts_with("/api/v1/visual-macros")
            || path.starts_with("/api/v1/keymaps"))
        && dev.role != LinkRole::Admin
    {
        return Err((
            StatusCode::FORBIDDEN,
            "admin role required for host management mutation",
        ));
    }

    Ok(())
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

    let (principal, link_tok) = match bearer {
        Some(tok) if state.token.verify(tok) => (AuthPrincipal::HostAdmin, None),
        Some(tok) => match state.link.verify_session_token(tok) {
            Some(dev) => (AuthPrincipal::LinkDevice(dev), Some(tok.to_string())),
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

    // Enforce centralized RBAC, per-instance isolation, rate limit, and optional replay-nonce check for paired AetherLink devices (P0-01 / DEF-SEC-003)
    if path == "/api/v1/link/desktop/stream.audio"
        && !can_access_desktop_audio(&principal, &state.link.config())
    {
        let reason =
            "host desktop audio requires global desktop authorization and Admin/Controller role";
        state
            .audit
            .record("aetherlink", "rbac_deny", &path, false, reason);
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({ "error": reason })),
        )
            .into_response();
    }
    if let AuthPrincipal::LinkDevice(ref dev) = principal {
        if let Err((status, reason)) = check_link_device_http_auth(dev, &method, &path) {
            state.audit.record(
                "aetherlink",
                "rbac_deny",
                &path,
                false,
                &format!("device {}: {reason}", dev.device_id),
            );
            return (status, Json(serde_json::json!({ "error": reason }))).into_response();
        }
        let req_nonce = headers.get("x-aether-nonce").and_then(|v| v.to_str().ok());
        if let Err(e) = state
            .link
            .check_http_rate_and_nonce(dev.device_id, req_nonce, &path)
        {
            let status = match e {
                aetherdroid_link::LinkError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
                aetherdroid_link::LinkError::ReplayDetected(_) => StatusCode::CONFLICT,
                _ => StatusCode::FORBIDDEN,
            };
            return (status, Json(serde_json::json!({ "error": e.to_string() }))).into_response();
        }
    }

    req.extensions_mut().insert(principal);
    req.extensions_mut().insert(AuthSessionToken(link_tok));
    next.run(req).await
}

async fn health_handler(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "status": "ok",
        "service": "aetherdroidd",
        "version": env!("CARGO_PKG_VERSION"),
        "telemetry": false,
        "ads": false,
        "tls_port": state.tls_port,
        "tls_fingerprint_sha256": state.tls_fingerprint_sha256,
        "audio_streaming": true,
    }))
}

async fn host_handler(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    let host = HostResources::probe();
    let probe = BackendProbe::detect();
    let cfg = state.config.read().clone();
    let daemon_pid = std::process::id();
    let host_commit = aetherdroid_governor::query_host_commit_charge();
    let max_balanced = host.estimate_max_instances_with_commit(
        4096,
        cfg.host_reserved_ram_mb,
        OperatingMode::Balanced,
        Some(&host_commit),
    );
    let max_multi = host.estimate_max_instances_with_commit(
        2048,
        cfg.host_reserved_ram_mb,
        OperatingMode::MultiInstance,
        Some(&host_commit),
    );
    let daemon_mem = aetherdroid_governor::query_process_memory(daemon_pid);
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::Some(&[Pid::from_u32(daemon_pid)]), true);
    let daemon_rss_mb = daemon_mem.map(|m| m.working_set_mb).unwrap_or_else(|| {
        sys.process(Pid::from_u32(daemon_pid))
            .map(|p| p.memory() as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0)
    });
    let daemon_private_commit_mb =
        daemon_mem.map(|m| (m.private_commit_mb * 100.0).round() / 100.0);

    Json(serde_json::json!({
        "host": host,
        "host_commit": host_commit,
        "backends": probe,
        "daemon_pid": daemon_pid,
        "daemon_rss_mb": (daemon_rss_mb * 100.0).round() / 100.0,
        "daemon_private_commit_mb": daemon_private_commit_mb,
        "capacity_estimate": {
            "balanced_4gb": max_balanced,
            "multi_instance_2gb": max_multi,
            "basis": "private_commit_charge_and_system_commit_headroom",
            "estimate_status": "unvalidated_heuristic",
        },
        "aetherlink": state.link.config(),
        "security": {
            "loopback_only": state.http_loopback_only && state.tls_loopback_only,
            "http_loopback_only": state.http_loopback_only,
            "tls_loopback_only": state.tls_loopback_only,
            "tls_enabled": state.tls_port.is_some(),
            "remote_tls_required": state.remote_tls_required,
            "telemetry_enabled": cfg.telemetry_enabled,
            "root_default": false,
            "cors_localhost_only": true,
        }
    }))
}

async fn profiles_handler() -> Json<Vec<aetherdroid_core::OperatingProfileSpec>> {
    Json(aetherdroid_core::OperatingProfileSpec::catalog())
}

pub(crate) fn measure_process_tree_detailed(
    sys: &System,
    root_pid: u32,
    adb_port: u16,
) -> (f32, f64, Option<f64>) {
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
            if name.contains("aether-vm") || name.contains("qemu-system") {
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
    let mut total_ws_mb = 0.0f64;
    let mut total_priv_mb = 0.0f64;
    let mut all_priv_measured = true;
    let mut any_proc = false;
    for pid in tree_pids {
        if let Some(p) = sys.process(pid) {
            any_proc = true;
            total_cpu += p.cpu_usage();
            if let Some(exact) = aetherdroid_governor::query_process_memory(pid.as_u32()) {
                total_ws_mb += exact.working_set_mb;
                total_priv_mb += exact.private_commit_mb;
            } else {
                total_ws_mb += p.memory() as f64 / (1024.0 * 1024.0);
                all_priv_measured = false;
            }
        }
    }
    let priv_out = if any_proc && all_priv_measured {
        Some((total_priv_mb * 100.0).round() / 100.0)
    } else {
        None
    };
    (total_cpu, (total_ws_mb * 100.0).round() / 100.0, priv_out)
}

pub(crate) fn measure_process_tree(sys: &System, root_pid: u32, adb_port: u16) -> (f32, f64) {
    let (cpu, ws, _priv_c) = measure_process_tree_detailed(sys, root_pid, adb_port);
    (cpu, ws)
}

async fn list_instances(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
) -> Json<Vec<InstanceView>> {
    state.reconcile_dead_runtimes();
    let instances = state.instances.read();
    let runtimes = state.runtimes.read();
    let has_running = runtimes.values().any(|rt| rt.pid().is_some());
    let mut sys = state.sys.lock();
    if has_running {
        sys.refresh_processes(ProcessesToUpdate::All, true);
    }

    let mut out = Vec::with_capacity(instances.len());
    for (id, cfg) in instances.iter() {
        // Enforce instance visibility isolation for scoped AetherLink devices (P0-01)
        if let AuthPrincipal::LinkDevice(ref dev) = principal {
            let unscoped_admin = dev.role == LinkRole::Admin && dev.allowed_instances.is_empty();
            if !unscoped_admin && !dev.allowed_instances.contains(id) {
                continue;
            }
        }
        let mut metrics = InstanceMetrics::default();
        if let Some(rt) = runtimes.get(id) {
            metrics.state = rt.state;
            metrics.uptime_secs = rt.started_at.elapsed().as_secs();
            metrics.recovery_count = rt.recovery_count;
            metrics.last_boot_ms = rt.boot_ms;
            if let Some(pid) = rt.pid() {
                metrics.pid = Some(pid);
                let (cpu, ram_mb, priv_mb) =
                    measure_process_tree_detailed(&sys, pid, cfg.network.adb_host_port);
                metrics.cpu_percent = cpu;
                metrics.ram_rss_mb = ram_mb;
                metrics.private_commit_mb = priv_mb;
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

async fn get_instance(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<InstanceView>, (StatusCode, Json<serde_json::Value>)> {
    if let AuthPrincipal::LinkDevice(ref dev) = principal {
        let unscoped_admin = dev.role == LinkRole::Admin && dev.allowed_instances.is_empty();
        if !unscoped_admin && !dev.allowed_instances.contains(&id) {
            return Err((
                StatusCode::FORBIDDEN,
                Json(
                    serde_json::json!({ "error": "paired device is not authorized for this instance" }),
                ),
            ));
        }
    }
    state.reconcile_dead_runtimes();
    let cfg = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        )
    })?;
    let mut metrics = InstanceMetrics::default();
    if let Some(rt) = state.runtimes.read().get(&id) {
        metrics.state = rt.state;
        metrics.uptime_secs = rt.started_at.elapsed().as_secs();
        metrics.recovery_count = rt.recovery_count;
        metrics.last_boot_ms = rt.boot_ms;
        if let Some(pid) = rt.pid() {
            metrics.pid = Some(pid);
            let mut sys = state.sys.lock();
            sys.refresh_processes(ProcessesToUpdate::All, true);
            let (cpu, ram_mb, priv_mb) =
                measure_process_tree_detailed(&sys, pid, cfg.network.adb_host_port);
            metrics.cpu_percent = cpu;
            metrics.ram_rss_mb = ram_mb;
            metrics.private_commit_mb = priv_mb;
        }
    }
    metrics.disk_overlay_mb =
        state.storage.measure_instance_bytes(id).unwrap_or(0) as f64 / (1024.0 * 1024.0);
    Ok(Json(InstanceView {
        config: cfg,
        metrics,
    }))
}

async fn create_instance(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<CreateInstanceReq>,
) -> Result<(StatusCode, Json<InstanceConfig>), (StatusCode, Json<serde_json::Value>)> {
    let mut cfg = InstanceConfig::new(
        req.name,
        req.image_id.unwrap_or_else(|| "aosp-14-x86_64".into()),
        CONSOLE_PORT_MIN,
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
    aetherdroid_backend::validate_ini_value("instance.name", &cfg.name).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;

    // Atomic port reservation + candidate-first disk persistence under persist_lock -> instances write lock (P0-03 / DEF-DATA-002).
    {
        let _persist = state.persist_lock.lock();
        let mut map = state.instances.write();
        cfg.network.adb_host_port = allocate_console_port_locked(&map)?;
        let mut candidate_list: Vec<&InstanceConfig> = map.values().collect();
        candidate_list.push(&cfg);
        save_instances_list(&state.instances_file(), &candidate_list).map_err(|e| {
            state.audit.record(
                "api",
                "instance_create",
                &cfg.id.to_string(),
                false,
                &format!("persist failed: {e}"),
            );
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("failed to persist instances registry: {e}") })),
            )
        })?;
        map.insert(cfg.id, cfg.clone());
    }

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
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<StatusCode, StatusCode> {
    if verify_principal_instances(&principal, &[id]).is_err() {
        return Err(StatusCode::FORBIDDEN);
    }
    // Enforce machine-wide EMERGENCY_STOP on destructive instance deletion (P1-14).
    if state.coordinator.check_emergency_stop_only().is_err() {
        return Err(StatusCode::LOCKED);
    }
    let guard = state
        .try_lock_instance(id)
        .map_err(|_| StatusCode::CONFLICT)?;
    // Remove from `runtimes` BEFORE invalidating `grpc_clients` so concurrent `get_or_connect_grpc`
    // (which locks `grpc_clients` -> `runtimes`) can never publish a stale client after removal (P2-6).
    let rt = state.runtimes.write().remove(&id);
    state.drop_grpc_client(id).await;
    let st = state.clone();
    // Keep the SAME owned LifecycleGuard continuously held across stop + disk/config removal
    // with zero release-and-reacquire gap (resolves P1-04 / P2-5).
    let del_res = tokio::task::spawn_blocking(move || -> Result<StatusCode, StatusCode> {
        let _guard = guard;
        if let Some(mut rt) = rt {
            if rt.stop().is_err() {
                if rt.is_alive() {
                    st.runtimes.write().insert(id, rt);
                }
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
        }
        if !st.instances.read().contains_key(&id) {
            return Err(StatusCode::NOT_FOUND);
        }
        // P0-NEW: Stage live instance directory into a reversible sibling tombstone BEFORE
        // committing registry removal so a persistence failure NEVER destroys live instance data!
        let inst_dir = st.storage.instance_dir(id);
        let tombstone = if inst_dir.exists() {
            let Some(parent) = inst_dir.parent() else {
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            };
            let tomb = parent.join(format!(".deleting-{id}-{}", Uuid::new_v4().simple()));
            if let Err(e) = fs::rename(&inst_dir, &tomb) {
                st.audit.record(
                    "api",
                    "instance_delete",
                    &id.to_string(),
                    false,
                    &format!("staging rename failed for {}: {e}", inst_dir.display()),
                );
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
            Some(tomb)
        } else {
            None
        };
        let bak_ok = {
            let _persist = st.persist_lock.lock();
            let mut map = st.instances.write();
            if !map.contains_key(&id) {
                if let Some(ref tomb) = tombstone {
                    let _ = fs::rename(tomb, &inst_dir);
                }
                return Err(StatusCode::NOT_FOUND);
            }
            let candidate_list: Vec<&InstanceConfig> = map
                .iter()
                .filter(|(k, _)| **k != id)
                .map(|(_, v)| v)
                .collect();
            match save_instances_list(&st.instances_file(), &candidate_list) {
                Ok(bak_verified) => {
                    map.remove(&id);
                    bak_verified
                }
                Err(e) => {
                    // Roll back staged tombstone back to live `inst_dir` so ZERO user data is lost!
                    if let Some(ref tomb) = tombstone {
                        if let Err(rb_err) = fs::rename(tomb, &inst_dir) {
                            st.audit.record(
                                "api",
                                "instance_delete",
                                &id.to_string(),
                                false,
                                &format!(
                                    "persist failed ({e}) AND rollback rename from {} failed ({rb_err})",
                                    tomb.display()
                                ),
                            );
                            return Err(StatusCode::INTERNAL_SERVER_ERROR);
                        }
                    }
                    st.audit.record(
                        "api",
                        "instance_delete",
                        &id.to_string(),
                        false,
                        &format!("persist failed (instance directory preserved intact): {e}"),
                    );
                    return Err(StatusCode::INTERNAL_SERVER_ERROR);
                }
            }
        };
        if let Some(tomb) = tombstone {
            let mut cleanup_err = None;
            for attempt in 0..3 {
                match fs::remove_dir_all(&tomb) {
                    Ok(()) => {
                        cleanup_err = None;
                        break;
                    }
                    Err(e) => {
                        cleanup_err = Some(e);
                        if attempt < 2 {
                            std::thread::sleep(std::time::Duration::from_millis(75));
                        }
                    }
                }
            }
            if let Some(e) = cleanup_err {
                st.audit.record(
                    "api",
                    "instance_delete",
                    &id.to_string(),
                    false,
                    &format!(
                        "instance unregistered from registry, but tombstone disk cleanup failed at {}: {e}",
                        tomb.display()
                    ),
                );
                return Err(StatusCode::INTERNAL_SERVER_ERROR);
            }
        }
        let detail = if bak_ok {
            "deleted"
        } else {
            "deleted (recovery backup degraded)"
        };
        st.audit
            .record("api", "instance_delete", &id.to_string(), true, detail);
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    del_res
}

async fn clone_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<CloneReq>,
) -> Result<(StatusCode, Json<InstanceConfig>), (StatusCode, Json<serde_json::Value>)> {
    let guard = state.try_lock_instance(id)?;
    state.reconcile_dead_runtimes();
    if state.runtimes.read().contains_key(&id) {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "stop the source instance before cloning its disk"
            })),
        ));
    }
    aetherdroid_backend::validate_ini_value("instance.name", &req.name).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let source = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not found" })),
        )
    })?;

    // Cancellation-safe offline cloning: hold owned `guard` inside spawn_blocking AND only register
    // the destination instance AFTER disk cloning succeeds (resolves P1-05).
    let dst_id = Uuid::new_v4();
    let dst_name = req.name;
    let st = state.clone();
    let cloned = tokio::task::spawn_blocking(
        move || -> Result<InstanceConfig, (StatusCode, Json<serde_json::Value>)> {
            let _guard = guard;
            let src_dir = st.storage.instance_dir(id);
            let dst_dir = st.storage.instance_dir(dst_id);

            let copy_res: anyhow::Result<()> =
                if source.backend != BackendKind::QemuWhpx || src_dir.join("avd").is_dir() {
                    clone_avd_userdata(&src_dir, &dst_dir, dst_id).map_err(|e| anyhow::anyhow!(e))
                } else {
                    st.storage
                        .clone_overlay(id, dst_id)
                        .map(|_| ())
                        .map_err(|e| anyhow::anyhow!(e))
                };
            if let Err(e) = copy_res {
                let _ = fs::remove_dir_all(&dst_dir);
                return Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({ "error": format!("clone userdata failed: {e}") })),
                ));
            }

            let cloned = {
                // Global lock order: ALWAYS `persist_lock` -> `instances` to prevent AB-BA deadlocks (R3-P1-05).
                let _persist = st.persist_lock.lock();
                let mut map = st.instances.write();
                let port = match allocate_console_port_locked(&map) {
                    Ok(p) => p,
                    Err(err) => {
                        let _ = fs::remove_dir_all(&dst_dir);
                        return Err(err);
                    }
                };
                let mut c = source;
                c.id = dst_id;
                c.name = dst_name;
                c.network.adb_host_port = port;
                c.created_at = chrono::Utc::now();
                c.updated_at = c.created_at;

                // Persist candidate map while STILL holding persist_lock + write lock BEFORE inserting `c` (P1-05 / R3-P1-05).
                let mut candidate_list: Vec<&InstanceConfig> = map.values().collect();
                candidate_list.push(&c);
                if let Err(e) = save_instances_list(&st.instances_file(), &candidate_list) {
                    let _ = fs::remove_dir_all(&dst_dir);
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": format!("persist cloned instance failed: {e}") })),
                    ));
                }
                map.insert(c.id, c.clone());
                c
            };

            st.audit.record(
                "api",
                "instance_clone",
                &cloned.id.to_string(),
                true,
                &id.to_string(),
            );
            Ok(cloned)
        },
    )
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("clone task failed: {e}") })),
        )
    })??;
    Ok((StatusCode::CREATED, Json(cloned)))
}

#[derive(Deserialize, Default)]
struct StartInstanceReq {
    graphics_policy: Option<String>,
    hw_reservation_token: Option<Uuid>,
    /// Deterministic zero-VM contract/preflight validation mode (`R8-P1-02`): validates payload
    /// schema, RBAC, instance existence, policy parsing, and Lab Coordinator gate WITHOUT ever
    /// spawning a VM process.
    #[serde(default)]
    validate_only: bool,
}

/// Resolve server-side effective policy for a start/restart request (P0-1 / NEW-P1-02):
/// - QA daemons NEVER permit escalation to `normal_consumer_gaming`.
/// - Consumer daemons ALWAYS honor an explicit QA policy request (`safe_software_qa` etc.)
///   so QA scripts can never silently run hardware Vulkan through a GUI-launched consumer daemon.
fn resolve_effective_start_policy(
    daemon_policy: GraphicsPolicyMode,
    requested: Option<&str>,
) -> Result<GraphicsPolicyMode, (StatusCode, Json<serde_json::Value>)> {
    let Some(raw) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(daemon_policy);
    };
    let parsed = GraphicsPolicyMode::parse_str(raw).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    if daemon_policy.is_qa_mode() && parsed == GraphicsPolicyMode::NormalConsumerGaming {
        return Err((
            StatusCode::LOCKED,
            Json(serde_json::json!({
                "error": format!(
                    "daemon running in QA policy `{}` refuses escalation to `normal_consumer_gaming`",
                    daemon_policy.as_str()
                )
            })),
        ));
    }
    Ok(parsed)
}

/// Protocol-v2 QA-specific start endpoint (`POST /api/v1/lab/instances/{id}/start`, P0-1):
/// Unavailable (HTTP 404) on legacy pre-coordinator daemons; requires explicit `graphics_policy`
/// and returns verified `daemon_pid`, `daemon_sha256`, `graphics_policy`, and `lease_id`.
async fn lab_start_instance_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<StartInstanceReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let raw_policy = req
        .graphics_policy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "explicit graphics_policy is required on /api/v1/lab/instances/{id}/start"
                })),
            )
        })?;
    let effective_policy = resolve_effective_start_policy(state.graphics_policy, Some(raw_policy))?;
    if req.validate_only {
        let inst_exists = state.instances.read().contains_key(&id);
        if !inst_exists {
            return Err((
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "instance not found" })),
            ));
        }
        let coord_status = aetherdroid_lab::LabCoordinator::open_default()
            .and_then(|c| c.status())
            .map_err(|e| {
                (
                    StatusCode::LOCKED,
                    Json(serde_json::json!({
                        "validated_only": true,
                        "vm_launched": false,
                        "block_reason": "coordinator_unavailable",
                        "error": format!("Lab Coordinator unavailable (fail-closed): {e}")
                    })),
                )
            })?;
        if coord_status.emergency_stop_active {
            return Err((
                StatusCode::LOCKED,
                Json(serde_json::json!({
                    "validated_only": true,
                    "vm_launched": false,
                    "graphics_policy": effective_policy.as_str(),
                    "block_reason": "emergency_stop",
                    "error": "EMERGENCY_STOP active"
                })),
            ));
        }
        if !coord_status.active_gaming_processes.is_empty() {
            return Err((
                StatusCode::LOCKED,
                Json(serde_json::json!({
                    "validated_only": true,
                    "vm_launched": false,
                    "graphics_policy": effective_policy.as_str(),
                    "block_reason": "active_host_gaming",
                    "error": "active user gaming process detected on host"
                })),
            ));
        }
        if effective_policy.uses_host_vulkan()
            && (coord_status.driver_hold_blocks_hw_qa
                || coord_status
                    .state
                    .driver_health_hold
                    .runtime_device_loss_active)
        {
            return Err((
                StatusCode::LOCKED,
                Json(serde_json::json!({
                    "validated_only": true,
                    "vm_launched": false,
                    "graphics_policy": effective_policy.as_str(),
                    "block_reason": "driver_health_hold",
                    "error": "driver_health_hold / runtime device-loss interlock active"
                })),
            ));
        }
        return Ok(Json(serde_json::json!({
            "validated_only": true,
            "vm_launched": false,
            "instance_id": id,
            "graphics_policy": effective_policy.as_str(),
            "block_reason": serde_json::Value::Null,
        })));
    }
    start_instance_with_policy(state, id, effective_policy, req.hw_reservation_token).await
}

async fn start_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let req: StartInstanceReq = if body.is_empty() {
        StartInstanceReq::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": format!("invalid start payload: {e}") })),
            )
        })?
    };
    let effective_policy =
        resolve_effective_start_policy(state.graphics_policy, req.graphics_policy.as_deref())?;
    start_instance_with_policy(state, id, effective_policy, req.hw_reservation_token).await
}

async fn start_instance_with_policy(
    state: Arc<DaemonState>,
    id: Uuid,
    effective_policy: GraphicsPolicyMode,
    hw_reservation_token: Option<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let guard = state.try_lock_instance(id)?;
    start_instance_holding_guard(state, id, effective_policy, hw_reservation_token, &guard).await
}

async fn start_instance_holding_guard(
    state: Arc<DaemonState>,
    id: Uuid,
    effective_policy: GraphicsPolicyMode,
    hw_reservation_token: Option<Uuid>,
    _guard: &LifecycleGuard,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    state.reconcile_dead_runtimes();

    let cfg = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "not found" })),
        )
    })?;

    // Reject duplicate starts and console-port collisions against live VMs (P0-03, P1-05).
    {
        let runtimes = state.runtimes.read();
        if runtimes.contains_key(&id) {
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": "instance is already running" })),
            ));
        }
        if runtimes
            .values()
            .any(|rt| rt.console_port() == Some(cfg.network.adb_host_port))
        {
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!("console port {} is already active on another running instance", cfg.network.adb_host_port)
                })),
            ));
        }
    }

    let start = Instant::now();
    let probe = BackendProbe::detect();
    let chosen = match cfg.backend {
        BackendKind::Auto => probe.recommended_backend,
        other => other,
    };

    match chosen {
        BackendKind::AetherRuntime => {
            let rt = probe.aether_runtime.ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({
                        "error": "Independent source-built Aether Runtime (aether-vm-x86_64.exe) is not installed"
                    })),
                )
            })?;
            let os_img =
                resolve_aether_os_image(Some(&rt.root_dir), &cfg.image_id).map_err(|e| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({ "error": e.to_string() })),
                    )
                })?;
            let inst_dir = state.storage.instance_dir(id);
            ensure_host_console_slot_free(cfg.network.adb_host_port)?;
            let running = RunningAetherInstance::spawn_with_policy_and_token(
                &rt,
                &os_img.image_dir,
                os_img.api_level,
                &os_img.edition,
                &inst_dir,
                &cfg,
                Some(effective_policy),
                hw_reservation_token,
            )
            .map_err(|e| {
                let code = match &e {
                    aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (code, Json(serde_json::json!({ "error": e.to_string() })))
            })?;
            let pid = running.pid();
            let expected_lease_id = running.lease_id();
            let eff_policy = running.effective_graphics_policy;
            let eff_gpu = running.effective_gpu_arg.clone();
            let serial = running.adb_serial.clone();
            let grpc_port = running.grpc_port;
            let shm_map = running.shm_mapping_name.clone();
            let shm_evt = running.shm_event_name.clone();
            let adb_bin_bg = running.adb_bin.clone();
            let serial_bg = serial.clone();
            let launch_ms = start.elapsed().as_millis() as u64;
            let live_state = if cfg.display.headless {
                InstanceState::AfkHeadless
            } else {
                InstanceState::Running
            };
            state.runtimes.write().insert(
                id,
                LiveRuntime {
                    generation: state.alloc_runtime_gen(),
                    started_at: Instant::now(),
                    effective_policy: eff_policy,
                    aether: Some(running),
                    aosp: None,
                    qemu: None,
                    crosvm: None,
                    whpx_serial: None,
                    boot_ms: Some(launch_ms),
                    state: live_state,
                    recovery_count: 0,
                },
            );
            let st_bg = state.clone();
            tokio::spawn(async move {
                // Bounded 45s deadline for positive SafeSoftwareQa DLL tree verification (P1-8)
                // bound strictly to `expected_lease_id` (P2-21 / P2-21A). Note: RunningAetherInstance
                // ALSO runs an independent OS watchdog thread directly inside the backend lifecycle!
                let audit_deadline = Instant::now() + std::time::Duration::from_secs(45);
                let mut sw_icd_verified = eff_policy != GraphicsPolicyMode::SafeSoftwareQa;
                let mut last_post_verify_audit = Instant::now();
                let is_sw_qa = eff_policy == GraphicsPolicyMode::SafeSoftwareQa;
                let mut launcher_provisioned = false;
                loop {
                    let same_lease = st_bg
                        .runtimes
                        .read()
                        .get(&id)
                        .is_some_and(|r| r.lease_id() == expected_lease_id);
                    if !same_lease {
                        return;
                    }

                    let should_audit = !sw_icd_verified
                        || (is_sw_qa
                            && last_post_verify_audit.elapsed()
                                >= std::time::Duration::from_secs(1));
                    if should_audit {
                        if sw_icd_verified {
                            last_post_verify_audit = Instant::now();
                        }
                        let coord = st_bg.coordinator.clone();
                        let require_sw_icd = !sw_icd_verified;
                        let audit_res = tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            tokio::task::spawn_blocking(move || {
                                let manifest = coord.load_manifest().map_err(|e| e.to_string())?;
                                Ok::<_, String>(verify_process_tree_no_hw_vulkan(
                                    pid,
                                    &manifest.blocked_hw_vulkan_dlls_in_software_mode,
                                    require_sw_icd,
                                ))
                            }),
                        )
                        .await;
                        let flattened = match audit_res {
                            Ok(Ok(inner)) => inner,
                            Ok(Err(e)) => Err(format!("task join failure: {e}")),
                            Err(_) => Err("DLL audit timed out after 3s (fail-closed)".into()),
                        };
                        let violation: Option<(String, bool)> = match evaluate_daemon_sw_audit(
                            sw_icd_verified,
                            Instant::now(),
                            audit_deadline,
                            flattened,
                        ) {
                            DaemonSwAuditDecision::InitialVerified => {
                                sw_icd_verified = true;
                                None
                            }
                            DaemonSwAuditDecision::Continue => None,
                            DaemonSwAuditDecision::Violation {
                                reason,
                                arm_global_estop,
                            } => Some((
                                format!("SafeSoftwareQa VM PID {pid}: {reason}"),
                                arm_global_estop,
                            )),
                        };
                        if let Some((reason, arm_global_estop)) = violation {
                            // Acquire LifecycleGuard & revalidate lease identity BEFORE stopping (P1-7 / P2-21A)
                            // so concurrent backup/restore/delete can NEVER observe an offline slot while terminating.
                            let mut acquired_guard = None;
                            for _ in 0..100 {
                                if let Ok(g) = st_bg.try_lock_instance(id) {
                                    acquired_guard = Some(g);
                                    break;
                                }
                                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            }
                            let still_matches = st_bg
                                .runtimes
                                .read()
                                .get(&id)
                                .is_some_and(|r| r.lease_id() == expected_lease_id);
                            if still_matches {
                                warn!("CRITICAL {reason}");
                                if arm_global_estop {
                                    let _ = st_bg
                                        .coordinator
                                        .trigger_emergency_stop(&reason, "aetherdroidd-sw-audit");
                                }
                                if let Some(guard) = acquired_guard {
                                    let _ =
                                        stop_instance_with_guard(st_bg.clone(), id, guard).await;
                                } else {
                                    // Lifecycle lock was held continuously >5s; arm EStop defensively rather than unsafely detaching runtime.
                                    let _ = st_bg.coordinator.trigger_emergency_stop(
                                        &format!(
                                            "{reason} (lifecycle lock busy during forced stop)"
                                        ),
                                        "aetherdroidd-sw-audit",
                                    );
                                }
                            }
                            return;
                        }
                    }

                    if !launcher_provisioned {
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_secs(3),
                            st_bg.get_or_connect_grpc(id),
                        )
                        .await;
                        let adb_c = adb_bin_bg.clone();
                        let ser_c = serial_bg.clone();
                        let booted = tokio::task::spawn_blocking(move || {
                            run_command_bounded_stdout(
                                &adb_c,
                                &["-s", &ser_c, "shell", "getprop", "sys.boot_completed"],
                                std::time::Duration::from_secs(5),
                            )
                            .is_some_and(|out| out.trim() == "1")
                        })
                        .await
                        .unwrap_or(false);
                        if booted && sw_icd_verified {
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(3),
                                st_bg.get_or_connect_grpc(id),
                            )
                            .await;
                            if let Some(apk) = find_aether_home_apk() {
                                let adb_p = adb_bin_bg.clone();
                                let ser_p = serial_bg.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    provision_aether_home(&adb_p, &ser_p, &apk)
                                })
                                .await;
                            }
                            launcher_provisioned = true;
                            if !is_sw_qa {
                                return;
                            }
                        }
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            });
            state.audit.record(
                "api",
                "instance_start",
                &id.to_string(),
                true,
                &format!(
                    "aether_runtime policy={} gpu={}",
                    eff_policy.as_str(),
                    eff_gpu
                ),
            );
            Ok(Json(serde_json::json!({
                "status": "started",
                "backend": "aether_runtime",
                "instance_id": id,
                "graphics_policy": eff_policy.as_str(),
                "gpu_mode": eff_gpu,
                "lease_id": expected_lease_id,
                "daemon_pid": std::process::id(),
                "daemon_sha256": state.daemon_sha256,
                "image": os_img.id,
                "native_bridge": os_img.native_bridge,
                "pid": pid,
                "adb_serial": serial,
                "grpc_port": grpc_port,
                "shm_mapping": shm_map,
                "shm_event": shm_evt,
                "launch_ms": launch_ms,
            })))
        }
        BackendKind::AospWhpx => {
            let sdk_root = probe.aosp_sdk_root.ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({ "error": "AOSP Android SDK emulator not installed" })),
                )
            })?;
            let inst_dir = state.storage.instance_dir(id);
            ensure_host_console_slot_free(cfg.network.adb_host_port)?;
            let running = RunningAospInstance::spawn_with_policy(
                &sdk_root,
                &inst_dir,
                &cfg,
                Some(effective_policy),
            )
            .map_err(|e| {
                let code = match &e {
                    aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (code, Json(serde_json::json!({ "error": e.to_string() })))
            })?;
            let pid = running.pid();
            let aosp_lease_id = running.lease_id();
            let aosp_policy = running.effective_graphics_policy;
            let serial = running.adb_serial.clone();
            let grpc_port = running.grpc_port;
            let adb_bin_bg = running.adb_bin.clone();
            let serial_bg = serial.clone();
            let launch_ms = start.elapsed().as_millis() as u64;
            let live_state = if cfg.display.headless {
                InstanceState::AfkHeadless
            } else {
                InstanceState::Running
            };
            state.runtimes.write().insert(
                id,
                LiveRuntime {
                    generation: state.alloc_runtime_gen(),
                    started_at: Instant::now(),
                    effective_policy: aosp_policy,
                    aether: None,
                    aosp: Some(running),
                    qemu: None,
                    crosvm: None,
                    whpx_serial: None,
                    boot_ms: Some(launch_ms),
                    state: live_state,
                    recovery_count: 0,
                },
            );
            // Background post-boot hook: pre-warm persistent gRPC channel + auto-provision AetherHome.apk
            let st_bg = state.clone();
            tokio::spawn(async move {
                for _ in 0..90 {
                    if !st_bg.runtimes.read().contains_key(&id) {
                        return;
                    }
                    // Pre-warm persistent gRPC channel as soon as emulator opens -grpc port
                    let _ = st_bg.get_or_connect_grpc(id).await;
                    let adb_c = adb_bin_bg.clone();
                    let ser_c = serial_bg.clone();
                    let booted = tokio::task::spawn_blocking(move || {
                        std::process::Command::new(&adb_c)
                            .args(["-s", &ser_c, "shell", "getprop", "sys.boot_completed"])
                            .output()
                            .ok()
                            .is_some_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "1")
                    })
                    .await
                    .unwrap_or(false);
                    if booted {
                        let _ = st_bg.get_or_connect_grpc(id).await;
                        if let Some(apk) = find_aether_home_apk() {
                            let adb_p = adb_bin_bg.clone();
                            let ser_p = serial_bg.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                provision_aether_home(&adb_p, &ser_p, &apk)
                            })
                            .await;
                        }
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            });
            state
                .audit
                .record("api", "instance_start", &id.to_string(), true, "aosp_whpx");
            Ok(Json(serde_json::json!({
                "status": "started",
                "backend": "aosp_whpx",
                "instance_id": id,
                "graphics_policy": aosp_policy.as_str(),
                "lease_id": aosp_lease_id,
                "daemon_pid": std::process::id(),
                "daemon_sha256": state.daemon_sha256,
                "pid": pid,
                "adb_serial": serial,
                "grpc_port": grpc_port,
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
            let running = RunningQemuInstance::spawn_with_policy(
                &qemu_bin,
                &cfg,
                &base,
                &overlay,
                qmp_port,
                Some(effective_policy),
            )
            .map_err(|e| {
                let code = match &e {
                    aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (code, Json(serde_json::json!({ "error": e.to_string() })))
            })?;
            let pid = running.pid();
            let qemu_lease_id = running.lease_id();
            let boot_ms = start.elapsed().as_millis() as u64;
            let live_state = if cfg.display.headless {
                InstanceState::AfkHeadless
            } else {
                InstanceState::Running
            };
            state.runtimes.write().insert(
                id,
                LiveRuntime {
                    generation: state.alloc_runtime_gen(),
                    started_at: Instant::now(),
                    effective_policy,
                    aether: None,
                    aosp: None,
                    qemu: Some(running),
                    crosvm: None,
                    whpx_serial: None,
                    boot_ms: Some(boot_ms),
                    state: live_state,
                    recovery_count: 0,
                },
            );
            Ok(Json(serde_json::json!({
                "status": "started",
                "backend": "qemu_whpx",
                "instance_id": id,
                "graphics_policy": effective_policy.as_str(),
                "lease_id": qemu_lease_id,
                "daemon_pid": std::process::id(),
                "daemon_sha256": state.daemon_sha256,
                "pid": pid,
                "boot_ms": boot_ms,
                "adb": format!("{}:{}", cfg.network.adb_bind_address, cfg.network.adb_host_port),
            })))
        }
        BackendKind::CrosvmWhpx => {
            let crosvm_bin = probe.crosvm_path.clone().ok_or_else(|| {
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(serde_json::json!({
                        "error": "crosvm.exe not found (place in runtime/crosvm/crosvm.exe or set AETHERDROID_CROSVM_BIN)"
                    })),
                )
            })?;
            let inst_dir = state.storage.instance_dir(id);
            std::fs::create_dir_all(&inst_dir).map_err(|e| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(serde_json::json!({
                        "error": format!("failed to create instance directory {}: {e}", inst_dir.display())
                    })),
                )
            })?;
            let os_dir = aetherdroid_backend::resolve_aether_os_image(
                probe.aether_runtime.as_ref().map(|r| r.root_dir.as_path()),
                &cfg.image_id,
            )
            .ok()
            .filter(|img| img.installed)
            .map(|img| img.image_dir);
            let resolve_ro = |name: &str| -> Option<std::path::PathBuf> {
                let p_inst = inst_dir.join(name);
                if p_inst.is_file() {
                    return Some(p_inst);
                }
                os_dir
                    .as_ref()
                    .map(|d| d.join(name))
                    .filter(|p| p.is_file())
                    .or_else(|| {
                        probe
                            .aether_runtime
                            .as_ref()
                            .map(|r| r.root_dir.join(name))
                            .filter(|p| p.is_file())
                    })
            };
            let cf_dir = os_dir
                .clone()
                .filter(|d| d.join("os_disk.img").is_file() && d.join("kernel").is_file())
                .or_else(|| {
                    crosvm_bin
                        .parent()
                        .and_then(|p| p.parent())
                        .map(|rt| rt.join("aether-os").join("aetheros-16-crosvm"))
                        .filter(|d| d.join("os_disk.img").is_file() && d.join("kernel").is_file())
                })
                .or_else(|| {
                    probe
                        .aether_runtime
                        .as_ref()
                        .and_then(|r| r.root_dir.parent())
                        .map(|rt| rt.join("aether-os").join("aetheros-16-crosvm"))
                        .filter(|d| d.join("os_disk.img").is_file() && d.join("kernel").is_file())
                });

            // Fail closed on driver_health_hold & LabCoordinator active-game/estop gates BEFORE
            // provisioning a 17 GB per-instance os_disk.img copy so blocked starts return 423 in <5ms.
            let lab_status = state.coordinator.status().map_err(|e| {
                (
                    StatusCode::LOCKED,
                    Json(serde_json::json!({
                        "error": format!("LabCoordinator status unavailable (failing closed): {e}")
                    })),
                )
            })?;
            let driver_hold_blocks_hw = lab_status.driver_hold_blocks_hw_qa;
            let gpu_mode = aetherdroid_backend::CrosvmGpuMode::select_for_policy(
                cfg.graphics,
                effective_policy,
                driver_hold_blocks_hw,
                false,
            );
            let active_games = aetherdroid_lab::try_detect_active_gaming_processes().map_err(|e| {
                (
                    StatusCode::LOCKED,
                    Json(serde_json::json!({
                        "error": format!("LabCoordinator active-game enumeration failed (failing closed): {e}")
                    })),
                )
            })?;
            let hw_gpu_blocked = gpu_mode == aetherdroid_backend::CrosvmGpuMode::GfxstreamVulkan
                && driver_hold_blocks_hw;
            if lab_status.emergency_stop_active || hw_gpu_blocked || !active_games.is_empty() {
                let game_names: Vec<&str> = active_games.iter().map(|g| g.name.as_str()).collect();
                return Err((
                    StatusCode::LOCKED,
                    Json(serde_json::json!({
                        "error": format!(
                            "LabCoordinator blocked CrosvmWhpx launch (emergency_stop={}, driver_hold={}, active_games={:?})",
                            lab_status.emergency_stop_active, hw_gpu_blocked, game_names
                        )
                    })),
                ));
            }

            let mut spec = if let Some(ref cf_img_dir) = cf_dir {
                let inst_os_disk = inst_dir.join("os_disk.img");
                if !inst_os_disk.is_file() {
                    let src_disk = cf_img_dir.join("os_disk.img");
                    let partial_disk = inst_dir.join("os_disk.img.partial");
                    let dst_disk = inst_os_disk.clone();
                    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                        let _ = std::fs::remove_file(&partial_disk);
                        if let Err(e) = std::fs::copy(&src_disk, &partial_disk) {
                            let _ = std::fs::remove_file(&partial_disk);
                            return Err(e);
                        }
                        if let Err(e) = std::fs::rename(&partial_disk, &dst_disk) {
                            let _ = std::fs::remove_file(&partial_disk);
                            return Err(e);
                        }
                        Ok(())
                    })
                    .await
                    .map_err(|e| {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(serde_json::json!({
                                "error": format!("os_disk.img provisioning task failed: {e}")
                            })),
                        )
                    })?
                    .map_err(|e| {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(serde_json::json!({
                                "error": format!("failed to provision per-instance os_disk.img: {e}")
                            })),
                        )
                    })?;
                }
                let mut s = aetherdroid_backend::CrosvmLaunchSpec::from_cuttlefish_instance(
                    crosvm_bin,
                    cf_img_dir,
                    inst_os_disk,
                    &cfg,
                    cfg.network.adb_host_port,
                    gpu_mode,
                );
                s.serial_log_path = Some(inst_dir.join("crosvm_serial.log"));
                s.logcat_log_path = Some(inst_dir.join("crosvm_logcat.log"));
                s
            } else {
                let kernel_path = resolve_ro("kernel-ranchu").ok_or_else(|| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({
                            "error": "crosvm guest kernel (kernel-ranchu or aetheros-16-crosvm) not found"
                        })),
                    )
                })?;
                let initrd_path = resolve_ro("ramdisk.img");
                let rootfs_img = resolve_ro("system.img").ok_or_else(|| {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(serde_json::json!({
                            "error": "crosvm guest system.img not found in AetherOS image or instance directory"
                        })),
                    )
                })?;
                let userdata_img = inst_dir.join("userdata.img");
                if !userdata_img.is_file() {
                    if let Some(src_ud) = resolve_ro("userdata.img") {
                        let _ = std::fs::copy(&src_ud, &userdata_img);
                    }
                }
                let enc_img = inst_dir.join("encryptionkey.img");
                if !enc_img.is_file() {
                    if let Some(src_enc) = resolve_ro("encryptionkey.img") {
                        let _ = std::fs::copy(&src_enc, &enc_img);
                    }
                }
                let mut s = aetherdroid_backend::CrosvmLaunchSpec::from_instance(
                    crosvm_bin,
                    kernel_path,
                    initrd_path,
                    rootfs_img,
                    userdata_img,
                    &cfg,
                    cfg.network.adb_host_port,
                );
                if enc_img.is_file() {
                    s.encryptionkey_img = Some(enc_img);
                }
                s.gpu_mode = gpu_mode;
                s
            };
            let nonce = uuid::Uuid::new_v4().simple().to_string();
            spec.shm_mapping = Some(aetherdroid_core::shm_fb::shm_mapping_name(
                cfg.network.adb_host_port,
                &nonce,
            ));
            spec.shm_event = Some(aetherdroid_core::shm_fb::shm_event_name(
                cfg.network.adb_host_port,
                &nonce,
            ));
            let control_pipe = format!(r"\\.\pipe\aether_crosvm_{}", id);
            let handle = aetherdroid_backend::spawn_crosvm_instance(
                &spec,
                &id.to_string(),
                control_pipe,
                effective_policy,
                cfg.graphics,
            )
            .map_err(|e| {
                let code = match e {
                    aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
                    aetherdroid_backend::BackendError::Unavailable(_) => {
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (code, Json(serde_json::json!({ "error": e.to_string() })))
            })?;
            let pid = handle.pid();
            let crosvm_lease_id = handle.lease_id();
            #[cfg(windows)]
            let crosvm_job = handle.job_handle();
            let crosvm_require_sw_vulkan =
                spec.gpu_mode == aetherdroid_backend::CrosvmGpuMode::GfxstreamLavapipe;
            let enforce_sw_watchdog = effective_policy == GraphicsPolicyMode::SafeSoftwareQa
                || driver_hold_blocks_hw
                || spec.gpu_mode != aetherdroid_backend::CrosvmGpuMode::GfxstreamVulkan;
            let boot_ms = start.elapsed().as_millis() as u64;
            let live_state = if cfg.display.headless {
                InstanceState::AfkHeadless
            } else {
                InstanceState::Running
            };
            state.runtimes.write().insert(
                id,
                LiveRuntime {
                    generation: state.alloc_runtime_gen(),
                    started_at: Instant::now(),
                    effective_policy,
                    aether: None,
                    aosp: None,
                    qemu: None,
                    crosvm: Some(handle),
                    whpx_serial: None,
                    boot_ms: Some(boot_ms),
                    state: live_state,
                    recovery_count: 0,
                },
            );
            if enforce_sw_watchdog {
                let st_bg = state.clone();
                let expected_lease_id = crosvm_lease_id;
                tokio::spawn(async move {
                    let audit_deadline = Instant::now() + std::time::Duration::from_secs(45);
                    let mut sw_verified = false;
                    let mut last_post_verify_audit = Instant::now();
                    loop {
                        let same_lease = st_bg
                            .runtimes
                            .read()
                            .get(&id)
                            .is_some_and(|r| r.lease_id() == expected_lease_id);
                        if !same_lease {
                            return;
                        }
                        let should_audit = !sw_verified
                            || last_post_verify_audit.elapsed()
                                >= std::time::Duration::from_secs(1);
                        if should_audit {
                            if sw_verified {
                                last_post_verify_audit = Instant::now();
                            }
                            let coord = st_bg.coordinator.clone();
                            let require_sw_icd = crosvm_require_sw_vulkan && !sw_verified;
                            let audit_res = tokio::time::timeout(
                                std::time::Duration::from_secs(3),
                                tokio::task::spawn_blocking(move || {
                                    let manifest =
                                        coord.load_manifest().map_err(|e| e.to_string())?;
                                    Ok::<_, String>(verify_process_tree_no_hw_vulkan(
                                        pid,
                                        &manifest.blocked_hw_vulkan_dlls_in_software_mode,
                                        require_sw_icd,
                                    ))
                                }),
                            )
                            .await;
                            let flattened = match audit_res {
                                Ok(Ok(inner)) => inner,
                                Ok(Err(e)) => Err(format!("task join failure: {e}")),
                                Err(_) => Err("DLL audit timed out after 3s (fail-closed)".into()),
                            };
                            let violation = match evaluate_crosvm_sw_audit(
                                crosvm_require_sw_vulkan,
                                sw_verified,
                                Instant::now(),
                                audit_deadline,
                                flattened,
                            ) {
                                DaemonSwAuditDecision::InitialVerified => {
                                    sw_verified = true;
                                    None
                                }
                                DaemonSwAuditDecision::Continue => None,
                                DaemonSwAuditDecision::Violation {
                                    reason,
                                    arm_global_estop,
                                } => Some((
                                    format!("SafeSoftwareQa CrosvmWhpx PID {pid}: {reason}"),
                                    arm_global_estop,
                                )),
                            };
                            if let Some((reason, arm_global_estop)) = violation {
                                // Immediate fail-closed termination via Job Object BEFORE taking
                                // any lifecycle lock so the offending process tree cannot execute
                                // for up to 5s while waiting on lock contention.
                                warn!("CRITICAL {reason} — terminating Job Object immediately");
                                #[cfg(windows)]
                                if let Some(ref job) = crosvm_job {
                                    let _ = job.terminate();
                                }
                                if arm_global_estop {
                                    let _ = st_bg.coordinator.trigger_emergency_stop(
                                        &reason,
                                        "aetherdroidd-crosvm-sw-audit",
                                    );
                                }
                                let mut acquired_guard = None;
                                for _ in 0..100 {
                                    if let Ok(g) = st_bg.try_lock_instance(id) {
                                        acquired_guard = Some(g);
                                        break;
                                    }
                                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                }
                                let still_matches = st_bg
                                    .runtimes
                                    .read()
                                    .get(&id)
                                    .is_some_and(|r| r.lease_id() == expected_lease_id);
                                if still_matches {
                                    if let Some(guard) = acquired_guard {
                                        let _ = stop_instance_with_guard(st_bg.clone(), id, guard)
                                            .await;
                                    } else {
                                        let _ = st_bg.coordinator.trigger_emergency_stop(
                                            &format!(
                                                "{reason} (lifecycle lock busy during forced stop)"
                                            ),
                                            "aetherdroidd-crosvm-sw-audit",
                                        );
                                    }
                                }
                                return;
                            }
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(1000)).await;
                    }
                });
            }
            Ok(Json(serde_json::json!({
                "status": "started",
                "backend": "crosvm_whpx",
                "instance_id": id,
                "graphics_policy": effective_policy.as_str(),
                "lease_id": crosvm_lease_id,
                "daemon_pid": std::process::id(),
                "daemon_sha256": state.daemon_sha256,
                "pid": pid,
                "adb_serial": format!("127.0.0.1:{}", cfg.network.adb_host_port),
                "shm_mapping": spec.shm_mapping,
                "shm_event": spec.shm_event,
                "boot_ms": boot_ms,
            })))
        }
        BackendKind::WhpxNative | BackendKind::Auto | BackendKind::Kvm => {
            // Hold exclusive coordinator WHPX execution guard continuously across partition execution (P1-4).
            let _whpx_guard = state
                .coordinator
                .acquire_whpx_execution_guard()
                .map_err(|e| {
                    (
                        StatusCode::LOCKED,
                        Json(serde_json::json!({ "error": e.to_string() })),
                    )
                })?;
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
                        generation: state.alloc_runtime_gen(),
                        started_at: Instant::now(),
                        effective_policy,
                        aether: None,
                        aosp: None,
                        qemu: None,
                        crosvm: None,
                        whpx_serial: Some(report.serial_output.clone()),
                        boot_ms: Some(boot_ms),
                        state: live_state,
                        recovery_count: 0,
                    },
                );
                Ok(Json(serde_json::json!({
                    "status": "started",
                    "backend": "whpx_native",
                    "instance_id": id,
                    "graphics_policy": effective_policy.as_str(),
                    "daemon_pid": std::process::id(),
                    "daemon_sha256": state.daemon_sha256,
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
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let guard = state.try_lock_instance(id)?;
    stop_instance_with_guard(state, id, guard).await?;
    Ok(Json(serde_json::json!({ "status": "stopped", "id": id })))
}

/// Stop an instance while holding an owned `LifecycleGuard`, returning the guard back to the caller
/// so multi-step operations like `restart_instance_handler` NEVER release the per-instance lock
/// between policy capture, stop, and restart (R3-P1-10).
async fn stop_instance_with_guard(
    state: Arc<DaemonState>,
    id: Uuid,
    guard: LifecycleGuard,
) -> Result<LifecycleGuard, (StatusCode, Json<serde_json::Value>)> {
    let rt = state.runtimes.write().remove(&id);
    state.drop_grpc_client(id).await;
    if let Some(mut rt) = rt {
        let st = state.clone();
        // Move owned LifecycleGuard into spawn_blocking so HTTP cancellation cannot release
        // the reservation while the VM is still terminating (resolves P1-04 / R3-P1-10).
        let (guard, res) = tokio::task::spawn_blocking(move || {
            let stop_res = rt.stop();
            if stop_res.is_err() && rt.is_alive() {
                st.runtimes.write().insert(id, rt);
            }
            (guard, stop_res)
        })
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("stop task failed: {e}") })),
            )
        })?;
        if let Err(e) = res {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("failed to stop VM cleanly: {e}") })),
            ));
        }
        return Ok(guard);
    }
    Ok(guard)
}

async fn screen_png(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    if let Err(err) = verify_principal_instances(&principal, &[id]) {
        return err.into_response();
    }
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

#[derive(Deserialize)]
struct TouchPointInput {
    pointer_id: Option<i32>,
    x: i32,
    y: i32,
    action: Option<String>, // "down" | "move" | "up" | "tap"
    pressure: Option<i32>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TouchInputPayload {
    /// Simultaneous multi-pointer touch batch over gRPC (`{ "touches": [ ... ] }`)
    Multi { touches: Vec<TouchPointInput> },
    /// Single pointer (`{ "pointer_id": 0, "x": 640, "y": 360, "action": "down"|"move"|"up"|"tap" }`)
    Single(TouchPointInput),
    /// Legacy tagged `TouchEvent` enum
    Legacy(TouchEvent),
}

fn split_grpc_touch_batches(touches: &[TouchPointInput]) -> Vec<Vec<GrpcTouch>> {
    let mut batches: Vec<Vec<GrpcTouch>> = Vec::new();
    let mut current: Vec<GrpcTouch> = Vec::new();
    let mut seen: HashSet<i32> = HashSet::new();
    for t in touches {
        let id = t.pointer_id.unwrap_or(0).clamp(0, 9);
        if !current.is_empty() && seen.contains(&id) {
            batches.push(std::mem::take(&mut current));
            seen.clear();
        }
        seen.insert(id);
        let is_up = t.action.as_deref() == Some("up");
        current.push(GrpcTouch {
            x: t.x,
            y: t.y,
            identifier: id,
            pressure: if is_up { 0 } else { t.pressure.unwrap_or(1024) },
            touch_major: if is_up { 0 } else { 16 },
            touch_minor: if is_up { 0 } else { 16 },
            expiration: 0,
            orientation: 0,
        });
    }
    if !current.is_empty() {
        batches.push(current);
    }
    batches
}

async fn send_touch(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(payload): Json<TouchInputPayload>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let input_lock = state.input_lock(id);
    let _input_guard = input_lock.lock().await;

    // 1. Primary path: persistent loopback gRPC `EmulatorController::sendTouch` (<5 ms, true multi-touch!)
    if let Some(mut grpc) = state.get_or_connect_grpc(id).await {
        let mut partial_batch_sent = false;
        let grpc_res = match &payload {
            TouchInputPayload::Multi { touches } => {
                let batches = split_grpc_touch_batches(touches);
                let mut res = Ok(());
                for (idx, batch) in batches.into_iter().enumerate() {
                    if idx > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(12)).await;
                    }
                    if let Err(e) = grpc.send_touch(batch).await {
                        res = Err(e);
                        break;
                    }
                    partial_batch_sent = true;
                }
                if res.is_err() && partial_batch_sent {
                    let _ = grpc.release_all_touches().await;
                }
                res
            }
            TouchInputPayload::Single(t) => match t.action.as_deref().unwrap_or("tap") {
                "down" | "move" => {
                    grpc.send_touch(vec![GrpcTouch {
                        x: t.x,
                        y: t.y,
                        identifier: t.pointer_id.unwrap_or(0).clamp(0, 9),
                        pressure: t.pressure.unwrap_or(1024),
                        touch_major: 16,
                        touch_minor: 16,
                        expiration: 0,
                        orientation: 0,
                    }])
                    .await
                }
                "up" => {
                    grpc.send_touch(vec![GrpcTouch {
                        x: t.x,
                        y: t.y,
                        identifier: t.pointer_id.unwrap_or(0).clamp(0, 9),
                        pressure: 0,
                        touch_major: 0,
                        touch_minor: 0,
                        expiration: 0,
                        orientation: 0,
                    }])
                    .await
                }
                _ => grpc.send_tap(t.pointer_id.unwrap_or(0), t.x, t.y).await,
            },
            TouchInputPayload::Legacy(ev) => match *ev {
                TouchEvent::Down { pointer_id, x, y } | TouchEvent::Move { pointer_id, x, y } => {
                    grpc.send_touch(vec![GrpcTouch {
                        x,
                        y,
                        identifier: (pointer_id as i32).clamp(0, 9),
                        pressure: 1024,
                        touch_major: 16,
                        touch_minor: 16,
                        expiration: 0,
                        orientation: 0,
                    }])
                    .await
                }
                TouchEvent::Up { pointer_id, x, y } => {
                    grpc.send_touch(vec![GrpcTouch {
                        x,
                        y,
                        identifier: (pointer_id as i32).clamp(0, 9),
                        pressure: 0,
                        touch_major: 0,
                        touch_minor: 0,
                        expiration: 0,
                        orientation: 0,
                    }])
                    .await
                }
                TouchEvent::Swipe {
                    x1,
                    y1,
                    x2,
                    y2,
                    duration_ms,
                } => grpc.send_swipe(x1, y1, x2, y2, duration_ms).await,
            },
        };
        match grpc_res {
            Ok(()) => return Ok(Json(serde_json::json!({ "ok": true, "transport": "grpc" }))),
            Err(e) => {
                state.drop_grpc_client(id).await;
                if partial_batch_sent {
                    return Err((
                        StatusCode::BAD_GATEWAY,
                        Json(serde_json::json!({
                            "error": format!("partial multi-touch gRPC failure after Down batch (released, not replayed): {e}")
                        })),
                    ));
                }
            }
        }
    }

    // 2. Fallback: ADB subprocess when gRPC is unavailable
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    let ev = match payload {
        TouchInputPayload::Legacy(e) => e,
        TouchInputPayload::Single(t) => TouchEvent::Down {
            pointer_id: t.pointer_id.unwrap_or(0) as u8,
            x: t.x,
            y: t.y,
        },
        TouchInputPayload::Multi { touches } => {
            if let Some(first) = touches.first() {
                TouchEvent::Down {
                    pointer_id: first.pointer_id.unwrap_or(0) as u8,
                    x: first.x,
                    y: first.y,
                }
            } else {
                return Ok(Json(serde_json::json!({ "ok": true, "transport": "noop" })));
            }
        }
    };
    tokio::task::spawn_blocking(move || adb_send_touch(&adb_bin, &serial, &ev))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::json!({ "ok": true, "transport": "adb" })))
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
    let abi_report = aetherdroid_catalog::inspect_apk_file(&req.path).ok();
    let out = install_android_package(&adb_bin, &serial, &req.path).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": e.to_string(),
                "abi_report": abi_report,
            })),
        )
    })?;
    Ok(Json(serde_json::json!({
        "installed": true,
        "output": out,
        "abi_report": abi_report,
    })))
}

async fn set_mode(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<ModeReq>,
) -> Result<Json<InstanceConfig>, StatusCode> {
    // Serialize with update_instance_config / set_instance_group via per-instance LifecycleGuard
    // and candidate-first persist_lock -> instances write lock to prevent lost updates (R4-P1-01).
    let _lifecycle_guard = state.try_lock_instance(id).map_err(|(st, _)| st)?;
    let updated = {
        let _persist = state.persist_lock.lock();
        let mut instances = state.instances.write();
        let mut candidate = instances.get(&id).cloned().ok_or(StatusCode::NOT_FOUND)?;
        candidate.apply_mode_preset(req.mode);
        let candidate_list: Vec<&InstanceConfig> = instances
            .iter()
            .map(|(k, v)| if *k == id { &candidate } else { v })
            .collect();
        save_instances_list(&state.instances_file(), &candidate_list)
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
        instances.insert(id, candidate.clone());
        candidate
    };

    if let Some(pid) = state.runtimes.read().get(&id).and_then(|r| r.pid()) {
        let trim = matches!(req.mode, OperatingMode::Eco | OperatingMode::Afk);
        let _ =
            aetherdroid_governor::apply_to_process(pid, updated.mode, updated.cpu_affinity, trim);
    }
    Ok(Json(updated))
}

async fn snapshot_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<SnapshotReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.try_lock_instance(id)?;
    state.reconcile_dead_runtimes();

    let cfg = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        )
    })?;
    if state.runtimes.read().contains_key(&id) {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "stop the instance before creating an offline QCOW2 disk snapshot"
            })),
        ));
    }

    let inst_dir = state.storage.instance_dir(id);
    let qimg = BackendProbe::detect()
        .aether_runtime
        .and_then(|r| r.qemu_img);

    // Fail closed for AetherRuntime / AOSP AVD instances: shared backend holds SnapshotLeaseGuard
    // and verifies pinned `aether-qemu-img.exe` SHA-256 across the full transaction (P0-05 / P1-12).
    if cfg.backend != BackendKind::QemuWhpx || inst_dir.join("avd").is_dir() {
        let rec = create_avd_userdata_snapshot_with_policy(
            &inst_dir,
            &req.name,
            qimg.as_deref(),
            state.graphics_policy,
        )
        .map_err(|e| {
            let code = match &e {
                aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
                _ => StatusCode::BAD_REQUEST,
            };
            (code, Json(serde_json::json!({ "error": e.to_string() })))
        })?;
        state.audit.record(
            "api",
            "snapshot_create",
            &id.to_string(),
            true,
            &rec.id.to_string(),
        );
        return Ok(Json(serde_json::json!({
            "id": rec.id,
            "instance_id": id,
            "name": rec.name,
            "filename": rec.filename,
            "format": rec.format,
            "size_bytes": rec.size_bytes,
            "created_at": rec.created_utc,
            "kind": "avd_qcow2_userdata",
        })));
    }

    let _snap_lease = state
        .coordinator
        .acquire_snapshot_lease(&SnapshotPreflightRequest {
            agent_id: "aetherdroidd".into(),
            instance_id: id.to_string(),
            policy_mode: state.graphics_policy,
            operation: "qemu_storage_snapshot".into(),
            qemu_img_path: qimg,
            is_quickboot_save: false,
            owning_vm_lease_id: None,
            owning_vm_owner_token: None,
        })
        .map_err(|e| {
            (
                StatusCode::LOCKED,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    let rec = state.storage.create_snapshot(id, req.name).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::to_value(rec).unwrap()))
}

async fn list_snapshots_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if !state.instances.read().contains_key(&id) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        ));
    }
    let inst_dir = state.storage.instance_dir(id);
    let list = list_avd_snapshots(&inst_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(
        serde_json::json!({ "instance_id": id, "snapshots": list }),
    ))
}

#[derive(Deserialize)]
struct RestoreSnapshotReq {
    /// Preferred: registered snapshot UUID from `GET /api/v1/instances/{id}/snapshots`.
    snapshot_id: Option<String>,
    /// Legacy alias: matched strictly against registered manifest filename/name (never arbitrary paths).
    path: Option<String>,
}

async fn restore_snapshot_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<RestoreSnapshotReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let _guard = state.try_lock_instance(id)?;
    state.reconcile_dead_runtimes();

    if !state.instances.read().contains_key(&id) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        ));
    }
    if state.runtimes.read().contains_key(&id) {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "stop instance before restoring snapshot" })),
        ));
    }
    let snap_key = req
        .snapshot_id
        .or_else(|| {
            req.path.and_then(|p| {
                PathBuf::from(&p)
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
            })
        })
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "snapshot_id is required" })),
            )
        })?;
    let inst_dir = state.storage.instance_dir(id);
    let qimg = BackendProbe::detect()
        .aether_runtime
        .and_then(|r| r.qemu_img);
    let rec = restore_avd_userdata_snapshot_with_policy(
        &inst_dir,
        &snap_key,
        qimg.as_deref(),
        state.graphics_policy,
    )
    .map_err(|e| {
        let code = match &e {
            aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
            _ => StatusCode::BAD_REQUEST,
        };
        (code, Json(serde_json::json!({ "error": e.to_string() })))
    })?;
    state.audit.record(
        "api",
        "snapshot_restore",
        &id.to_string(),
        true,
        &rec.id.to_string(),
    );
    Ok(Json(serde_json::json!({
        "restored": true,
        "snapshot_id": rec.id,
        "name": rec.name,
        "filename": rec.filename,
    })))
}

async fn display_transport_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    state.reconcile_dead_runtimes();
    let runtimes = state.runtimes.read();
    let Some(rt) = runtimes.get(&id) else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    let (shm_mapping, shm_event) = match rt.shm_names() {
        Some((m, e)) => (Some(m), Some(e)),
        None => (None, None),
    };
    let pid_val = if rt.crosvm.is_some() {
        serde_json::Value::Null
    } else {
        serde_json::json!(rt.pid())
    };
    Ok(Json(serde_json::json!({
        "backend": rt.backend_label(),
        "pid": pid_val,
        "grpc_port": rt.grpc_port(),
        "shm_mapping": shm_mapping,
        "shm_event": shm_event,
    })))
}

async fn runtime_images_handler() -> Json<serde_json::Value> {
    let probe = BackendProbe::detect();
    let aether_os =
        aether_os_image_catalog(probe.aether_runtime.as_ref().map(|r| r.root_dir.as_path()));
    let sdk_compat = official_sdk_image_catalog(probe.aosp_sdk_root.as_deref());
    Json(serde_json::json!({
        "aether_runtime_installed": probe.aether_runtime.is_some(),
        "recommended_backend": probe.recommended_backend,
        "aether_os_images": aether_os,
        "sdk_compatibility_images": sdk_compat,
    }))
}

async fn trim_instance(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    state.reconcile_dead_runtimes();
    let cfg = state.instances.read().get(&id).cloned().ok_or_else(|| {
        (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        )
    })?;
    // Strictly require a live VM PID — NEVER fall back to trimming `aetherdroidd` itself (DEF-SEC-004).
    let Some(pid) = state.runtimes.read().get(&id).and_then(|rt| rt.pid()) else {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "instance is not running" })),
        ));
    };
    let before = aetherdroid_governor::query_process_memory(pid);
    let res = aetherdroid_governor::apply_to_process(pid, cfg.mode, cfg.cpu_affinity, true);
    let after = aetherdroid_governor::query_process_memory(pid);
    let mut val = serde_json::to_value(res).unwrap();
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "working_set_before_mb".into(),
            serde_json::json!(before.map(|m| m.working_set_mb)),
        );
        obj.insert(
            "working_set_after_mb".into(),
            serde_json::json!(after.map(|m| m.working_set_mb)),
        );
        obj.insert(
            "private_commit_before_mb".into(),
            serde_json::json!(before.map(|m| m.private_commit_mb)),
        );
        obj.insert(
            "private_commit_after_mb".into(),
            serde_json::json!(after.map(|m| m.private_commit_mb)),
        );
        let commit_delta: Option<f64> = match (before, after) {
            (Some(b), Some(a)) => {
                Some(((b.private_commit_mb - a.private_commit_mb) * 100.0).round() / 100.0)
            }
            _ => None,
        };
        obj.insert(
            "private_commit_delta_mb".into(),
            serde_json::json!(commit_delta),
        );
        obj.insert(
            "note".into(),
            serde_json::json!(
                "EmptyWorkingSet trims Windows Working Set (Standby/Modified lists); true guest Private Commit reduction requires active virtio-balloon free-page reporting."
            ),
        );
    }
    Ok(Json(val))
}

async fn batch_stop(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<BatchReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &req.ids)?;
    let mut stopped = 0usize;
    let mut failed = 0usize;
    for id in &req.ids {
        let Ok(guard) = state.try_lock_instance(*id) else {
            failed += 1;
            continue;
        };
        let rt = state.runtimes.write().remove(id);
        state.drop_grpc_client(*id).await;
        if let Some(mut rt) = rt {
            let st = state.clone();
            let target_id = *id;
            let res = tokio::task::spawn_blocking(move || {
                let _guard = guard;
                let stop_res = rt.stop();
                if stop_res.is_err() && rt.is_alive() {
                    st.runtimes.write().insert(target_id, rt);
                }
                stop_res
            })
            .await;
            if matches!(res, Ok(Ok(()))) {
                stopped += 1;
            } else {
                failed += 1;
            }
        }
    }
    Ok(Json(
        serde_json::json!({ "stopped": stopped, "failed": failed }),
    ))
}

async fn whpx_selftest(
    State(state): State<Arc<DaemonState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    // Hold exclusive coordinator WHPX execution guard continuously across partition execution (P1-4).
    let _whpx_guard = state
        .coordinator
        .acquire_whpx_execution_guard()
        .map_err(|e| {
            (
                StatusCode::LOCKED,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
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

async fn list_images(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    let probe = BackendProbe::detect();
    let mut out: Vec<serde_json::Value> = Vec::new();
    // 1. Primary source-built AetherOS 16 + Digitalis ARM64 editions first
    for os_img in
        aether_os_image_catalog(probe.aether_runtime.as_ref().map(|r| r.root_dir.as_path()))
    {
        let mut v = serde_json::to_value(&os_img).unwrap();
        if let Some(obj) = v.as_object_mut() {
            let rt_label = if os_img.id == "aetheros-16-crosvm" {
                "crosvm_whpx"
            } else {
                "aether_runtime"
            };
            obj.insert("runtime".into(), serde_json::json!(rt_label));
            obj.insert(
                "download_size_mb".into(),
                serde_json::json!(os_img.size_mb.max(1200)),
            );
            obj.insert("play_store_enabled".into(), serde_json::json!(false));
            obj.insert(
                "arm64_translation".into(),
                serde_json::json!(os_img.arm64_digitalis),
            );
        }
        out.push(v);
    }
    // 2. Explicitly labeled SDK Compatibility images (optional Google SDK prebuilts)
    let sdk_catalog = official_sdk_image_catalog(probe.aosp_sdk_root.as_deref());
    for s in sdk_catalog {
        let mut v = serde_json::to_value(s).unwrap();
        if let Some(obj) = v.as_object_mut() {
            obj.insert("runtime".into(), serde_json::json!("sdk_compatibility"));
        }
        out.push(v);
    }
    let registered = state.storage.list_images().unwrap_or_default();
    for img in registered {
        if !out
            .iter()
            .any(|v| v.get("id").and_then(|x| x.as_str()) == Some(img.id.as_str()))
        {
            out.push(serde_json::to_value(img).unwrap());
        }
    }
    Json(serde_json::Value::Array(out))
}

#[derive(Deserialize)]
struct InstallImageReq {
    image_id: String,
}

async fn install_image_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<InstallImageReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let probe = BackendProbe::detect();
    let Some(sdk_root) = probe.aosp_sdk_root else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "Android SDK root not found" })),
        ));
    };
    let img_id = req.image_id.clone();
    let spec = tokio::task::spawn_blocking(move || install_sdk_image(&sdk_root, &img_id))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    state
        .audit
        .record("api", "install_image", &spec.id, true, &spec.sdk_package);
    Ok(Json(serde_json::to_value(spec).unwrap()))
}

async fn uninstall_image_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<InstallImageReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    // Reject removal if any existing instance references this image (P1-01)
    let in_use_name = {
        state
            .instances
            .read()
            .values()
            .find(|i| i.image_id == req.image_id)
            .map(|i| i.name.clone())
    };
    if let Some(name) = in_use_name {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": format!("image '{}' is still used by instance '{}'", req.image_id, name)
            })),
        ));
    }
    let probe = BackendProbe::detect();
    let Some(sdk_root) = probe.aosp_sdk_root else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "Android SDK root not found" })),
        ));
    };
    let img_id = req.image_id.clone();
    let removed = tokio::task::spawn_blocking(move || uninstall_sdk_image(&sdk_root, &img_id))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    state.audit.record(
        "api",
        "uninstall_image",
        &req.image_id,
        removed,
        "sdk_image",
    );
    Ok(Json(
        serde_json::json!({ "removed": removed, "image_id": req.image_id }),
    ))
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

async fn link_get_config(State(state): State<Arc<DaemonState>>) -> Json<serde_json::Value> {
    let mut val = serde_json::to_value(state.link.config()).unwrap();
    if let Some(obj) = val.as_object_mut() {
        obj.insert("tls_port".into(), serde_json::json!(state.tls_port));
        obj.insert(
            "tls_fingerprint_sha256".into(),
            serde_json::json!(state.tls_fingerprint_sha256),
        );
        obj.insert("audio_streaming".into(), serde_json::json!(true));
    }
    Json(val)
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

fn detect_local_lan_ipv4() -> Option<String> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_loopback() => Some(ip.to_string()),
        _ => None,
    }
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
    let mut val = serde_json::to_value(&pending).unwrap();
    if let Some(obj) = val.as_object_mut() {
        obj.insert("tls_port".into(), serde_json::json!(state.tls_port));
        obj.insert(
            "tls_fingerprint_sha256".into(),
            serde_json::json!(state.tls_fingerprint_sha256),
        );
        if let (Some(tls_port), Some(fp)) = (state.tls_port, state.tls_fingerprint_sha256.as_ref())
        {
            let host_name = std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "AetherDroid-PC".to_string());
            let payload = aetherdroid_link::discovery::PairingQrPayload {
                host: detect_local_lan_ipv4().unwrap_or_else(|| "127.0.0.1".to_string()),
                tls_port,
                code: pending.code.clone(),
                cert_sha256: fp.clone(),
                host_name,
            };
            obj.insert("pairing_uri".into(), serde_json::json!(payload.to_uri()));
        }
    }
    Ok(Json(val))
}

async fn link_complete_pair(
    State(state): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    // P1-01: Atomically reserve a single-use PairingAttemptPermit BEFORE deserializing untrusted JSON!
    let permit = state.link.reserve_pairing_attempt_slot().map_err(|e| {
        let status = match e {
            aetherdroid_link::LinkError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            aetherdroid_link::LinkError::Disabled => StatusCode::FORBIDDEN,
            _ => StatusCode::UNAUTHORIZED,
        };
        (status, Json(serde_json::json!({ "error": e.to_string() })))
    })?;
    let ct_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| {
            let media = s.split(';').next().unwrap_or("").trim();
            media.eq_ignore_ascii_case("application/json")
        })
        .unwrap_or(false);
    if !ct_ok {
        state.link.log_malformed_pairing_payload(permit);
        return Err((
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(serde_json::json!({ "error": "Content-Type must be application/json" })),
        ));
    }
    let req: LinkCompleteReq = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(_) => {
            state.link.log_malformed_pairing_payload(permit);
            return Err((
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "invalid pairing payload" })),
            ));
        }
    };
    let (dev, session_token) = state
        .link
        .complete_pairing_with_reserved_slot(permit, &req.code, req.device_name, req.platform)
        .map_err(|e| {
            let status = match e {
                aetherdroid_link::LinkError::RateLimited => StatusCode::TOO_MANY_REQUESTS,
                aetherdroid_link::LinkError::Disabled => StatusCode::FORBIDDEN,
                _ => StatusCode::UNAUTHORIZED,
            };
            (status, Json(serde_json::json!({ "error": e.to_string() })))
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
    keycode: Option<u32>,
    key: Option<String>,
    text: Option<String>,
    /// "keydown" | "keyup" | "keypress" (default)
    event_type: Option<String>,
}

#[derive(Deserialize)]
struct MouseReq {
    x: i32,
    y: i32,
    buttons: i32,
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
    // 1. Primary path: persistent gRPC `EmulatorController::sendKey` (<5 ms!)
    if let Some(mut grpc) = state.get_or_connect_grpc(id).await {
        let ev_type = match req.event_type.as_deref() {
            Some("keydown") => 0,
            Some("keyup") => 1,
            _ => 2,
        };
        let sent = if let Some(ref k) = req.key {
            grpc.send_key(k.clone(), ev_type).await.is_ok()
        } else if let Some(ref t) = req.text {
            grpc.send_text(t.clone()).await.is_ok()
        } else if let Some(kc) = req.keycode {
            grpc.send_android_keycode(kc).await.unwrap_or(false)
        } else {
            false
        };
        if sent {
            return Ok(Json(serde_json::json!({ "ok": true, "transport": "grpc" })));
        }
    }

    // 2. Fallback: ADB subprocess
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    let kc = req.keycode.unwrap_or(0);
    tokio::task::spawn_blocking(move || adb_send_key(&adb_bin, &serial, kc))
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(
        serde_json::json!({ "ok": true, "keycode": kc, "transport": "adb" }),
    ))
}

async fn send_mouse_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<MouseReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let Some(mut grpc) = state.get_or_connect_grpc(id).await else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(
                serde_json::json!({ "error": "gRPC EmulatorController unavailable for instance" }),
            ),
        ));
    };
    grpc.send_mouse(req.x, req.y, req.buttons)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::json!({ "ok": true, "transport": "grpc" })))
}

async fn clipboard_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<ClipboardReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if let Some(mut grpc) = state.get_or_connect_grpc(id).await {
        if grpc.set_clipboard(req.text.clone()).await.is_ok() {
            return Ok(Json(serde_json::json!({ "ok": true, "transport": "grpc" })));
        }
    }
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
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<FilePushReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &[id])?;
    let data_dir = state.config.read().data_dir.clone();
    // Strictly require a canonical regular non-symlink file outside blocked roots so recursive
    // `adb push` on a parent directory cannot sweep up credentials or daemon secrets (P0-2).
    let canon_file = validate_file_push_source(&req.local_path, &req.remote_path, &[data_dir])
        .map_err(|e| {
            (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({ "error": format!("blocked host file path: {e}") })),
            )
        })?;
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        ));
    };
    let out = adb_push_file(&adb_bin, &serial, &canon_file, &req.remote_path).map_err(|e| {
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
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<SyncTouchReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &req.ids)?;
    let cmd = match req.event {
        TouchEvent::Down { pointer_id, x, y } => aetherdroid_contracts::InputCommand::TouchBatch {
            points: vec![aetherdroid_contracts::MultiTouchPoint {
                pointer_id,
                x,
                y,
                pressure: 1024,
                phase: aetherdroid_contracts::TouchPhase::Down,
            }],
        },
        TouchEvent::Move { pointer_id, x, y } => aetherdroid_contracts::InputCommand::TouchBatch {
            points: vec![aetherdroid_contracts::MultiTouchPoint {
                pointer_id,
                x,
                y,
                pressure: 1024,
                phase: aetherdroid_contracts::TouchPhase::Move,
            }],
        },
        TouchEvent::Up { pointer_id, x, y } => aetherdroid_contracts::InputCommand::TouchBatch {
            points: vec![aetherdroid_contracts::MultiTouchPoint {
                pointer_id,
                x,
                y,
                pressure: 0,
                phase: aetherdroid_contracts::TouchPhase::Up,
            }],
        },
        TouchEvent::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_ms,
        } => aetherdroid_contracts::InputCommand::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_ms,
        },
    };
    let rt_handle = tokio::runtime::Handle::current();
    let adapter = runtime_adapter::DaemonRuntimeAdapter::new(state.clone(), rt_handle);
    let ids = req.ids;
    let delivered = tokio::task::spawn_blocking(move || {
        use aetherdroid_contracts::InputProvider;
        ids.iter()
            .filter(|id| adapter.send_input(**id, cmd.clone()).is_ok())
            .count()
    })
    .await
    .unwrap_or(0);
    Ok(Json(
        serde_json::json!({ "synced": delivered, "transport": "grpc_preferred" }),
    ))
}

async fn sync_key_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<SyncKeyReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &req.ids)?;
    let rt_handle = tokio::runtime::Handle::current();
    let adapter = runtime_adapter::DaemonRuntimeAdapter::new(state.clone(), rt_handle);
    let ids = req.ids;
    let kc = req.keycode;
    let delivered = tokio::task::spawn_blocking(move || {
        use aetherdroid_contracts::InputProvider;
        ids.iter()
            .filter(|id| {
                let d_ok = adapter
                    .send_input(
                        **id,
                        aetherdroid_contracts::InputCommand::Key {
                            keycode: kc,
                            down: true,
                        },
                    )
                    .is_ok();
                let u_ok = adapter
                    .send_input(
                        **id,
                        aetherdroid_contracts::InputCommand::Key {
                            keycode: kc,
                            down: false,
                        },
                    )
                    .is_ok();
                d_ok && u_ok
            })
            .count()
    })
    .await
    .unwrap_or(0);
    Ok(Json(
        serde_json::json!({ "synced": delivered, "keycode": kc, "transport": "grpc_preferred" }),
    ))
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
) -> Result<Json<GlobalConfig>, (StatusCode, Json<serde_json::Value>)> {
    let mut guard = state.config.write();
    // Reject runtime mutation of security-critical directories or daemon bind/port (DEF-SEC-009).
    if new_cfg.data_dir != guard.data_dir
        || new_cfg.images_dir != guard.images_dir
        || new_cfg.instances_dir != guard.instances_dir
        || new_cfg.daemon_bind != guard.daemon_bind
        || new_cfg.daemon_port != guard.daemon_port
    {
        state.audit.record(
            "api",
            "settings_update",
            "global",
            false,
            "rejected immutable path/bind mutation",
        );
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "data_dir, images_dir, instances_dir, daemon_bind, and daemon_port are immutable at runtime"
            })),
        ));
    }
    *guard = new_cfg.clone();
    state
        .audit
        .record("api", "settings_update", "global", true, "updated");
    Ok(Json(new_cfg))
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
        "aether_runtime_installed": probe.aether_runtime.is_some(),
        "aether_os_installed": probe.aether_os_installed,
        "aosp_sdk_installed": probe.aosp_sdk_root.is_some(),
        "emulator_ready": probe.aether_runtime.is_some() || probe.aosp_emulator_path.is_some(),
        "adb_ready": probe.adb_path.is_some(),
        "estimated_full_download_mb": 1450,
        "recommended_backend": probe.recommended_backend,
    }))
}

async fn link_p2p_info(State(state): State<Arc<DaemonState>>) -> impl IntoResponse {
    let cfg = state.link.config();
    let relays = state.link.active_relays();
    let mut lan_ips = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(addr) = sock.local_addr() {
                let ip = addr.ip();
                if !ip.is_loopback() && !aetherdroid_link::p2p::is_cgnat_range(ip) {
                    lan_ips.push(ip.to_string());
                }
            }
        }
    }
    let tailscale = aetherdroid_link::p2p::detect_tailscale_status();
    let stun_reflexive_addr = std::net::UdpSocket::bind("0.0.0.0:0")
        .ok()
        .and_then(|sock| {
            cfg.stun_servers.first().and_then(|s| {
                aetherdroid_link::p2p::discover_on_bound_socket(
                    &sock,
                    s,
                    std::time::Duration::from_millis(800),
                )
                .map(|a| a.to_string())
            })
        });
    Json(aetherdroid_link::p2p::P2pConnectivityInfo {
        lan_ips,
        tailscale,
        stun_reflexive_addr,
        stun_servers: cfg.stun_servers,
        configured_relays: relays,
        direct_free_no_account: true,
    })
}

async fn link_quality(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<QualityReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if let Some(inst_id) = req.instance_id {
        verify_principal_instances(&principal, &[inst_id])?;
        if !state.instances.read().contains_key(&inst_id) {
            return Err((
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "instance not found" })),
            ));
        }
        let decision = state
            .link
            .record_stream_telemetry(inst_id, req.rtt_ms, req.packet_loss);
        return Ok(Json(serde_json::json!({
            "label": decision.recommended_profile.label,
            "width": decision.recommended_profile.width,
            "height": decision.recommended_profile.height,
            "fps": decision.recommended_profile.fps,
            "bitrate_kbps": decision.target_bitrate_kbps,
            "codec": decision.recommended_profile.codec,
            "request_idr": decision.request_idr,
            "ewma_rtt_ms": decision.ewma_rtt_ms,
            "ewma_loss": decision.ewma_loss,
        })));
    }
    let profile = StreamQualityProfile::adapt(req.rtt_ms, req.packet_loss);
    Ok(Json(serde_json::to_value(profile).unwrap()))
}

#[derive(Deserialize)]
struct UpdateConfigReq {
    name: Option<String>,
    backend: Option<BackendKind>,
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
    quickboot_enabled: Option<bool>,
    manufacturer: Option<String>,
    model: Option<String>,
}

async fn update_instance_config(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<UpdateConfigReq>,
) -> Result<Json<InstanceConfig>, StatusCode> {
    // Serialize config updates with start/stop/clone lifecycle guard so Quickboot transitions
    // can never overlap an active stop() or concurrent update rollback (P1-03 / P2-04).
    let _lifecycle_guard = state.try_lock_instance(id).map_err(|(st, _)| st)?;

    let prev_cfg = state
        .instances
        .read()
        .get(&id)
        .cloned()
        .ok_or(StatusCode::NOT_FOUND)?;

    // Explicit offline Quickboot mode transition gate (P1-03):
    // Refuse toggling Quickboot while running; when offline, start a recoverable transaction that
    // invalidates RAM snapshots and flattens QCOW2 userdata back to sparse raw (committed ONLY
    // after `save_instances()` succeeds).
    let mut qb_txn = None;
    if let Some(new_qb) = req.quickboot_enabled {
        if new_qb != prev_cfg.quickboot_enabled {
            if state.runtimes.read().contains_key(&id) {
                state.audit.record(
                    "api",
                    "update_config",
                    &id.to_string(),
                    false,
                    "cannot toggle quickboot while instance is running",
                );
                return Err(StatusCode::CONFLICT);
            }
            let inst_dir = state.storage.instance_dir(id);
            let qimg = BackendProbe::detect()
                .aether_runtime
                .and_then(|r| r.qemu_img);
            match begin_quickboot_mode_transition_with_policy(
                &inst_dir,
                new_qb,
                qimg.as_deref(),
                state.graphics_policy,
                None,
            ) {
                Ok(txn) => qb_txn = Some(txn),
                Err(e) => {
                    tracing::error!(instance = %id, error = %e, "quickboot mode transition rejected");
                    state.audit.record(
                        "api",
                        "update_config",
                        &id.to_string(),
                        false,
                        &format!("quickboot transition failed: {e}"),
                    );
                    return Err(match e {
                        aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
                        _ => StatusCode::CONFLICT,
                    });
                }
            }
        }
    }

    // Serialize instances.json persistence across all instances, merge requested fields against the
    // latest live config under persist_lock -> instances write lock (verifying no concurrent Quickboot
    // mode conflict), and persist the candidate snapshot BEFORE mutating memory (R3-P1-05 / R4-P1-01).
    let persist_res: Result<InstanceConfig, (StatusCode, String)> = {
        let _persist = state.persist_lock.lock();
        let mut instances = state.instances.write();
        match instances.get(&id).cloned() {
            None => Err((StatusCode::NOT_FOUND, "instance not found".into())),
            Some(cur) if cur.quickboot_enabled != prev_cfg.quickboot_enabled => Err((
                StatusCode::CONFLICT,
                "quickboot_enabled changed concurrently during transition".into(),
            )),
            Some(mut merged) => {
                if let Some(n) = req.name {
                    if !n.trim().is_empty() {
                        merged.name = n.trim().to_string();
                    }
                }
                if let Some(b) = req.backend {
                    merged.backend = b;
                }
                if let Some(v) = req.vcpus {
                    merged.vcpus = v.clamp(1, 16);
                }
                if let Some(r) = req.ram_mb {
                    merged.ram_mb = r.clamp(1024, 16384);
                }
                if let Some(d) = req.disk_size_gb {
                    merged.disk_size_gb = d.clamp(2, 128);
                }
                if let Some(g) = req.graphics {
                    merged.graphics = g;
                }
                if let Some(a) = req.audio_enabled {
                    merged.audio_enabled = a;
                }
                if let Some(rt) = req.root_enabled {
                    merged.root_enabled = rt;
                }
                if let Some(w) = req.width {
                    merged.display.width = w.clamp(480, 3840);
                }
                if let Some(h) = req.height {
                    merged.display.height = h.clamp(480, 3840);
                }
                if let Some(dpi) = req.dpi {
                    merged.display.dpi = dpi.clamp(120, 640);
                }
                if let Some(fps) = req.fps_limit {
                    merged.display.fps_limit = fps.clamp(5, 240);
                }
                if let Some(hl) = req.headless {
                    merged.display.headless = hl;
                }
                if let Some(qb) = req.quickboot_enabled {
                    merged.quickboot_enabled = qb;
                }
                if let Some(mfg) = req.manufacturer {
                    merged.device.manufacturer = mfg;
                }
                if let Some(mdl) = req.model {
                    merged.device.model = mdl;
                }
                let candidate_list: Vec<&InstanceConfig> = instances
                    .iter()
                    .map(|(k, v)| if *k == id { &merged } else { v })
                    .collect();
                match save_instances_list(&state.instances_file(), &candidate_list) {
                    Ok(_) => {
                        instances.insert(id, merged.clone());
                        Ok(merged)
                    }
                    Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
                }
            }
        }
    };

    let updated = match persist_res {
        Ok(u) => u,
        Err((status, e)) => {
            // Live `state.instances` was never mutated; explicitly roll back any staged disk transition
            // and surface rollback errors loudly in logs and audit records (P1-03 / P2-04 / R3-P1-05).
            let mut audit_detail = format!("persist failed: {e}");
            if let Some(txn) = qb_txn {
                if let Err(rb_err) = txn.rollback() {
                    tracing::error!(instance = %id, error = %rb_err, "disk rollback failed after config persistence error");
                    audit_detail =
                        format!("persist failed: {e}; disk rollback ALSO failed: {rb_err}");
                }
            }
            tracing::error!(instance = %id, error = %e, "failed to persist instance config update");
            state.audit.record(
                "api",
                "update_config",
                &id.to_string(),
                false,
                &audit_detail,
            );
            return Err(status);
        }
    };
    if let Some(txn) = qb_txn {
        txn.commit();
    }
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
    let input_lock = state.input_lock(id);
    let _input_guard = input_lock.lock().await;
    let dur = req.duration_ms.unwrap_or(180);
    if let Some(mut grpc) = state.get_or_connect_grpc(id).await {
        if grpc
            .send_swipe(req.x1, req.y1, req.x2, req.y2, dur)
            .await
            .is_ok()
        {
            return Ok(Json(serde_json::json!({ "ok": true, "transport": "grpc" })));
        }
    }
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let Some((adb_bin, serial)) = pair else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        ));
    };
    tokio::task::spawn_blocking(move || {
        adb_swipe(&adb_bin, &serial, req.x1, req.y1, req.x2, req.y2, dur)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?
    .map_err(|e| {
        (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::json!({ "ok": true, "transport": "adb" })))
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
        "hw_encoder": stream::cached_hw_encoder(),
    }))
}

async fn release_inputs_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Json<serde_json::Value> {
    let input_lock = state.input_lock(id);
    let _input_guard = input_lock.lock().await;
    let macros_stopped = state.stop_macros_for_instance(id);
    state.gamepad_slots.lock().remove(&id);
    if let Some(mut grpc) = state.get_or_connect_grpc(id).await {
        let ok = grpc.release_all_touches().await.is_ok();
        return Json(serde_json::json!({
            "released": ok,
            "macros_stopped": macros_stopped,
            "transport": "grpc"
        }));
    }
    Json(serde_json::json!({
        "released": false,
        "macros_stopped": macros_stopped,
        "transport": "none"
    }))
}

async fn stream_instance_rgba(
    State(state): State<Arc<DaemonState>>,
    Extension(sess_tok): Extension<AuthSessionToken>,
    AxumPath(id): AxumPath<Uuid>,
    Query(q): Query<StreamQuery>,
) -> Response {
    let Some((grpc_port, vm_pid)) = state
        .runtimes
        .read()
        .get(&id)
        .and_then(|r| Some((r.grpc_port()?, r.pid())))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance gRPC display bridge not available" })),
        )
            .into_response();
    };
    let (def_w, def_h) = state
        .instances
        .read()
        .get(&id)
        .map(|c| (c.display.width, c.display.height))
        .unwrap_or((1280, 720));
    let w = q.width.unwrap_or(def_w);
    let h = q.height.unwrap_or(def_h);
    let st_chk = state.clone();
    let tok_chk = sess_tok.0;
    let is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(move || match &tok_chk {
            None => true,
            Some(t) => {
                if !st_chk.link.config().enabled {
                    return false;
                }
                match st_chk.link.verify_session_token(t) {
                    Some(dev) => {
                        (dev.role == LinkRole::Admin && dev.allowed_instances.is_empty())
                            || dev.allowed_instances.contains(&id)
                    }
                    None => false,
                }
            }
        });
    let body = stream::stream_android_rgba_grpc(grpc_port, vm_pid, w, h, is_still_authorized);
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

async fn stream_instance_h264(
    State(state): State<Arc<DaemonState>>,
    Extension(sess_tok): Extension<AuthSessionToken>,
    AxumPath(id): AxumPath<Uuid>,
    Query(q): Query<StreamQuery>,
) -> Response {
    let grpc_port = state.runtimes.read().get(&id).and_then(|r| r.grpc_port());
    let pair = state.runtimes.read().get(&id).and_then(|r| r.adb_pair());
    let st_chk = state.clone();
    let tok_chk = sess_tok.0;
    let is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        match &tok_chk {
            None => true, // Local HostAdmin API token
            Some(t) => {
                if !st_chk.link.config().enabled {
                    return false;
                }
                match st_chk.link.verify_session_token(t) {
                    Some(dev) => {
                        (dev.role == LinkRole::Admin && dev.allowed_instances.is_empty())
                            || dev.allowed_instances.contains(&id)
                    }
                    None => false,
                }
            }
        }
    });

    let (def_w, def_h) = state
        .instances
        .read()
        .get(&id)
        .map(|c| (c.display.width, c.display.height))
        .unwrap_or((1280, 720));
    let (req_w, req_h) = q
        .size
        .as_deref()
        .and_then(|s| s.split_once('x'))
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        .unwrap_or((q.width.unwrap_or(def_w), q.height.unwrap_or(def_h)));
    let bitrate = q.bitrate.unwrap_or(6_000_000);

    let session_key = format!("inst:{id}");

    // 0. Fastest path (independent AetherRuntime): direct Win32 SHM v2 -> host GPU H.264 encoder!
    // Awaits verified startup handshake before committing HTTP 200 so failures fall through cleanly (P1-07).
    #[cfg(windows)]
    {
        let shm_info = state
            .runtimes
            .read()
            .get(&id)
            .and_then(|r| Some((r.shm_names()?, r.pid()?)));
        if let Some(((shm_map, shm_evt), pid)) = shm_info {
            match stream::stream_android_h264_from_shm(
                session_key.clone(),
                shm_map,
                shm_evt,
                pid,
                req_w,
                req_h,
                bitrate,
                is_still_authorized.clone(),
            )
            .await
            {
                Ok(Some(res)) => {
                    let clock = audio::stream_clock_us().to_string();
                    return (
                        [
                            (header::CONTENT_TYPE, "video/h264".to_string()),
                            (header::CACHE_CONTROL, "no-store".to_string()),
                            (
                                header::HeaderName::from_static("x-aether-stream-transport"),
                                res.transport.to_string(),
                            ),
                            (
                                header::HeaderName::from_static("x-aether-stream-encoder"),
                                res.encoder.to_string(),
                            ),
                            (
                                header::HeaderName::from_static("x-aether-stream-clock-us"),
                                clock,
                            ),
                        ],
                        res.body,
                    )
                        .into_response();
                }
                Err(stream::StreamStartError::TooManySessions) => {
                    return (
                        StatusCode::TOO_MANY_REQUESTS,
                        Json(serde_json::json!({
                            "error": "Concurrent H.264 streaming session limit exceeded"
                        })),
                    )
                        .into_response();
                }
                Ok(None) => {
                    tracing::warn!(instance = %id, "SHM H.264 startup failed; falling back to gRPC/ADB");
                }
            }
        }
    }

    // 1. Secondary path: hitch-free host-GPU H.264 fed by authenticated EmulatorController gRPC RGBA stream
    let grpc_vm_pid = state.runtimes.read().get(&id).and_then(|r| r.pid());
    if let Some(port) = grpc_port {
        match stream::stream_android_h264_from_grpc(
            session_key.clone(),
            port,
            grpc_vm_pid,
            req_w,
            req_h,
            bitrate,
            is_still_authorized.clone(),
        )
        .await
        {
            Ok(Some(res)) => {
                let clock = audio::stream_clock_us().to_string();
                return (
                    [
                        (header::CONTENT_TYPE, "video/h264".to_string()),
                        (header::CACHE_CONTROL, "no-store".to_string()),
                        (
                            header::HeaderName::from_static("x-aether-stream-transport"),
                            res.transport.to_string(),
                        ),
                        (
                            header::HeaderName::from_static("x-aether-stream-encoder"),
                            res.encoder.to_string(),
                        ),
                        (
                            header::HeaderName::from_static("x-aether-stream-clock-us"),
                            clock,
                        ),
                    ],
                    res.body,
                )
                    .into_response();
            }
            Err(stream::StreamStartError::TooManySessions) => {
                return (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(serde_json::json!({
                        "error": "Concurrent H.264 streaming session limit exceeded"
                    })),
                )
                    .into_response();
            }
            Ok(None) => {
                tracing::warn!(instance = %id, "gRPC H.264 startup failed; falling back to ADB screenrecord");
            }
        }
    }

    // 2. Fallback: in-guest ADB screenrecord H.264 stream (enforces same concurrency limit, P0-02)
    let Some((adb_bin, serial)) = pair else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running on ADB-capable backend" })),
        )
            .into_response();
    };
    let body = match stream::stream_android_h264(
        session_key,
        adb_bin,
        serial,
        q.bitrate.unwrap_or(6_000_000),
        q.size,
        is_still_authorized,
    ) {
        Ok(b) => b,
        Err(stream::StreamStartError::TooManySessions) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Json(serde_json::json!({
                    "error": "Concurrent H.264 streaming session limit exceeded"
                })),
            )
                .into_response();
        }
    };
    let clock = audio::stream_clock_us().to_string();
    (
        [
            (header::CONTENT_TYPE, "video/h264".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (
                header::HeaderName::from_static("x-aether-stream-transport"),
                "adb_screenrecord".to_string(),
            ),
            (
                header::HeaderName::from_static("x-aether-stream-encoder"),
                "guest_screenrecord".to_string(),
            ),
            (
                header::HeaderName::from_static("x-aether-stream-clock-us"),
                clock,
            ),
        ],
        body,
    )
        .into_response()
}

async fn screen_jpg(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
    Query(q): Query<StreamQuery>,
) -> Response {
    if let Err(err) = verify_principal_instances(&principal, &[id]) {
        return err.into_response();
    }
    state.reconcile_dead_runtimes();
    let quality = q.q.unwrap_or(75);
    // 0. Fastest path: direct Win32 SHM v2 framebuffer snapshot (checks producer liveness + generation, P1-04)
    #[cfg(windows)]
    {
        let shm_pair = state
            .runtimes
            .read()
            .get(&id)
            .and_then(|r| Some((r.shm_names()?, r.pid())));
        if let Some(((shm_map, shm_evt), rt_pid)) = shm_pair {
            if let Some(jpg) = tokio::task::spawn_blocking(move || {
                let mut reader = aetherdroid_core::shm_fb::AetherShmReader::open_for_pid(
                    &shm_map, &shm_evt, rt_pid,
                )
                .ok()?;
                if !reader.is_producer_alive() {
                    return None;
                }
                let mut rgba = Vec::new();
                match reader.wait_and_read_outcome(&mut rgba, std::time::Duration::from_millis(25))
                {
                    aetherdroid_core::shm_fb::ShmReadOutcome::Frame(meta) => {
                        stream::rgba_to_jpeg(&rgba, meta.width, meta.height, quality)
                    }
                    _ => None,
                }
            })
            .await
            .ok()
            .flatten()
            {
                return (
                    [
                        (header::CONTENT_TYPE, "image/jpeg"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    jpg,
                )
                    .into_response();
            }
        }
    }
    // 1. Primary path: zero-PNG gRPC RGBA screenshot -> JPEG (~5x faster than adb screencap!)
    if let Some(mut grpc) = state.get_or_connect_grpc(id).await {
        if let Ok(frame) = grpc.get_screenshot_rgba(640, 360).await {
            if let Some(jpg) = tokio::task::spawn_blocking(move || {
                stream::rgba_to_jpeg(&frame.rgba, frame.width, frame.height, quality)
            })
            .await
            .ok()
            .flatten()
            {
                return (
                    [
                        (header::CONTENT_TYPE, "image/jpeg"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    jpg,
                )
                    .into_response();
            }
        }
    }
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
    Extension(sess_tok): Extension<AuthSessionToken>,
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
    let st_chk = state.clone();
    let tok_chk = sess_tok.0;
    let is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        let c = st_chk.link.config();
        if !c.enabled || !c.full_desktop_mode_authorized {
            return false;
        }
        match &tok_chk {
            None => true,
            Some(t) => st_chk
                .link
                .verify_session_token(t)
                .is_some_and(|dev| dev.desktop_authorized),
        }
    });
    match stream::stream_desktop_h264(w, h, fps, mbps, ox, oy, src_sz, is_still_authorized).await {
        Ok(Some(res)) => {
            let clock = audio::stream_clock_us().to_string();
            (
                [
                    (header::CONTENT_TYPE, "video/h264".to_string()),
                    (header::CACHE_CONTROL, "no-store".to_string()),
                    (
                        header::HeaderName::from_static("x-aether-stream-transport"),
                        res.transport.to_string(),
                    ),
                    (
                        header::HeaderName::from_static("x-aether-stream-encoder"),
                        res.encoder.to_string(),
                    ),
                    (
                        header::HeaderName::from_static("x-aether-stream-clock-us"),
                        clock,
                    ),
                ],
                res.body,
            )
                .into_response()
        }
        Err(stream::StreamStartError::TooManySessions) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "error": "Concurrent desktop H.264 streaming session limit exceeded"
            })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "FFmpeg H.264 encoder unavailable on host" })),
        )
            .into_response(),
    }
}

fn matches_runtime_binding(
    actual: Option<(u64, u32)>,
    expected_generation: u64,
    expected_pid: u32,
) -> bool {
    actual == Some((expected_generation, expected_pid))
}

fn is_runtime_bound_to_generation_and_pid(
    runtimes: &BTreeMap<Uuid, LiveRuntime>,
    id: Uuid,
    expected_generation: u64,
    expected_pid: u32,
) -> bool {
    let actual = runtimes
        .get(&id)
        .and_then(|r| r.pid().map(|pid| (r.generation, pid)));
    matches_runtime_binding(actual, expected_generation, expected_pid)
}

fn can_access_desktop_audio(principal: &AuthPrincipal, cfg: &aetherdroid_link::LinkConfig) -> bool {
    if !cfg.enabled || !cfg.full_desktop_mode_authorized {
        return false;
    }
    match principal {
        AuthPrincipal::HostAdmin => true,
        AuthPrincipal::LinkDevice(dev) => {
            dev.desktop_authorized && matches!(dev.role, LinkRole::Admin | LinkRole::Controller)
        }
    }
}

fn is_desktop_audio_session_authorized(
    link: &aetherdroid_link::AetherLinkService,
    sess_tok: Option<&str>,
) -> bool {
    let c = link.config();
    if !c.enabled || !c.full_desktop_mode_authorized {
        return false;
    }
    match sess_tok {
        None => true,
        Some(t) => link.verify_session_token(t).is_some_and(|dev| {
            dev.desktop_authorized && matches!(dev.role, LinkRole::Admin | LinkRole::Controller)
        }),
    }
}

async fn stream_instance_audio(
    State(state): State<Arc<DaemonState>>,
    Extension(sess_tok): Extension<AuthSessionToken>,
    AxumPath(id): AxumPath<Uuid>,
) -> Response {
    state.reconcile_dead_runtimes();
    let Some((runtime_gen, vm_pid)) = state
        .runtimes
        .read()
        .get(&id)
        .and_then(|r| r.pid().map(|pid| (r.generation, pid)))
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not running" })),
        )
            .into_response();
    };
    let st_chk = state.clone();
    let tok_chk = sess_tok.0;
    let is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        if !is_runtime_bound_to_generation_and_pid(&st_chk.runtimes.read(), id, runtime_gen, vm_pid)
        {
            return false;
        }
        match &tok_chk {
            None => true,
            Some(t) => {
                if !st_chk.link.config().enabled {
                    return false;
                }
                match st_chk.link.verify_session_token(t) {
                    Some(dev) => {
                        (dev.role == LinkRole::Admin && dev.allowed_instances.is_empty())
                            || dev.allowed_instances.contains(&id)
                    }
                    None => false,
                }
            }
        }
    });

    match audio::start_audio_stream(
        format!("audio-inst:{id}"),
        audio::AudioCaptureTarget::GuestProcess(vm_pid),
        is_still_authorized,
    )
    .await
    {
        Ok(res) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.aetherdroid.audio-pcm".to_string(),
                ),
                (header::CACHE_CONTROL, "no-store".to_string()),
                (
                    header::HeaderName::from_static("x-aether-audio-format"),
                    "pcm_s16le".to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-sample-rate"),
                    audio::AUDIO_SAMPLE_RATE.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-channels"),
                    audio::AUDIO_CHANNELS.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-frame-ms"),
                    audio::AUDIO_FRAME_MS.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-source"),
                    res.source_label.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-stream-clock-us"),
                    res.clock_us.to_string(),
                ),
            ],
            res.body,
        )
            .into_response(),
        Err(audio::AudioStartError::TooManySessions) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "error": "Concurrent audio streaming session limit exceeded"
            })),
        )
            .into_response(),
        Err(audio::AudioStartError::WorkerUnavailable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "Host audio capture worker thread unavailable"
            })),
        )
            .into_response(),
    }
}

async fn desktop_stream_audio(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Extension(sess_tok): Extension<AuthSessionToken>,
) -> Response {
    let cfg = state.link.config();
    if !can_access_desktop_audio(&principal, &cfg) {
        state.audit.record(
            "aetherlink",
            "desktop_stream_audio",
            "host",
            false,
            "full desktop audio requires explicit desktop authorization and Admin/Controller role",
        );
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "Full Desktop Mode audio is disabled by default and requires Admin or Controller authorization"
            })),
        )
            .into_response();
    }
    let st_chk = state.clone();
    let tok_chk = sess_tok.0;
    let is_still_authorized: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(move || is_desktop_audio_session_authorized(&st_chk.link, tok_chk.as_deref()));

    match audio::start_audio_stream(
        "audio-desktop".to_string(),
        audio::AudioCaptureTarget::Desktop,
        is_still_authorized,
    )
    .await
    {
        Ok(res) => (
            [
                (
                    header::CONTENT_TYPE,
                    "application/vnd.aetherdroid.audio-pcm".to_string(),
                ),
                (header::CACHE_CONTROL, "no-store".to_string()),
                (
                    header::HeaderName::from_static("x-aether-audio-format"),
                    "pcm_s16le".to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-sample-rate"),
                    audio::AUDIO_SAMPLE_RATE.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-channels"),
                    audio::AUDIO_CHANNELS.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-frame-ms"),
                    audio::AUDIO_FRAME_MS.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-audio-source"),
                    res.source_label.to_string(),
                ),
                (
                    header::HeaderName::from_static("x-aether-stream-clock-us"),
                    res.clock_us.to_string(),
                ),
            ],
            res.body,
        )
            .into_response(),
        Err(audio::AudioStartError::TooManySessions) => (
            StatusCode::TOO_MANY_REQUESTS,
            Json(serde_json::json!({
                "error": "Concurrent desktop audio streaming session limit exceeded"
            })),
        )
            .into_response(),
        Err(audio::AudioStartError::WorkerUnavailable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({
                "error": "Host audio capture worker thread unavailable"
            })),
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

#[derive(Deserialize)]
struct DesktopInputReq {
    monitor: Option<usize>,
    action: String, // "left_click" | "right_click" | "double_click" | "scroll" | "drag" | "keys"
    nx: Option<f32>,
    ny: Option<f32>,
    nx2: Option<f32>,
    ny2: Option<f32>,
    #[serde(alias = "delta")]
    wheel_delta: Option<i32>,
    text: Option<String>,
    #[serde(alias = "key")]
    hotkey: Option<String>,
}

fn is_valid_desktop_mouse_action(action: &str) -> bool {
    matches!(
        action,
        "move" | "left_click" | "right_click" | "double_click" | "scroll" | "drag"
    )
}

async fn desktop_input_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<DesktopInputReq>,
) -> Response {
    let cfg = state.link.config();
    if !cfg.enabled || !cfg.full_desktop_mode_authorized {
        state.audit.record(
            "aetherlink",
            "desktop_input",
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
    if req.action == "keys" {
        if req.text.is_none() && req.hotkey.is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "keys action requires text or hotkey" })),
            )
                .into_response();
        }
        let ok = tokio::task::spawn_blocking(move || {
            stream::desktop_send_keys(req.text.as_deref(), req.hotkey.as_deref())
        })
        .await
        .unwrap_or(false);
        return Json(serde_json::json!({ "ok": ok })).into_response();
    }
    // Strictly reject unknown actions (never default unknown action to left_click! — P1-03)
    if !is_valid_desktop_mouse_action(&req.action) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": format!("unsupported desktop action: {}", req.action) })),
        )
            .into_response();
    }
    let monitors = stream::list_monitors();
    let mon = monitors
        .get(req.monitor.unwrap_or(0))
        .or_else(|| monitors.first())
        .cloned();
    let map_pt = |nx: f32, ny: f32| match &mon {
        Some(m) => (
            m.x + (nx.clamp(0.0, 1.0) * m.width as f32) as i32,
            m.y + (ny.clamp(0.0, 1.0) * m.height as f32) as i32,
        ),
        None => (
            (nx.clamp(0.0, 1.0) * 1920.0) as i32,
            (ny.clamp(0.0, 1.0) * 1080.0) as i32,
        ),
    };
    let (x, y) = map_pt(req.nx.unwrap_or(0.5), req.ny.unwrap_or(0.5));
    let (x2, y2) = map_pt(req.nx2.unwrap_or(0.5), req.ny2.unwrap_or(0.5));
    let act = req.action.clone();
    let delta = req.wheel_delta.unwrap_or(0);
    let ok = tokio::task::spawn_blocking(move || {
        stream::desktop_mouse_action(&act, x, y, x2, y2, delta)
    })
    .await
    .unwrap_or(false);
    Json(serde_json::json!({ "ok": ok, "x": x, "y": y })).into_response()
}

async fn batch_restart_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<BatchStartReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &req.ids)?;
    let explicit_policy = match req.graphics_policy.as_deref() {
        Some(raw) if !raw.trim().is_empty() => Some(resolve_effective_start_policy(
            state.graphics_policy,
            Some(raw),
        )?),
        _ => None,
    };
    let interval = req.interval_secs.unwrap_or(3).min(60);
    let mut restarted = 0usize;
    let mut locked_failures = 0usize;
    let mut results = Vec::new();
    for (idx, id) in req.ids.into_iter().enumerate() {
        if idx > 0 && interval > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        }
        let body = explicit_policy
            .map(|p| {
                axum::body::Bytes::from(
                    serde_json::json!({ "graphics_policy": p.as_str() }).to_string(),
                )
            })
            .unwrap_or_default();
        match restart_instance_handler(State(state.clone()), AxumPath(id), body).await {
            Ok(_) => {
                restarted += 1;
                results.push(serde_json::json!({ "id": id, "ok": true, "status": 200 }));
            }
            Err((code, Json(err_body))) => {
                if code == StatusCode::LOCKED {
                    locked_failures += 1;
                }
                results.push(serde_json::json!({
                    "id": id,
                    "ok": false,
                    "status": code.as_u16(),
                    "error": err_body.get("error").cloned().unwrap_or(err_body),
                }));
            }
        }
    }
    let payload = serde_json::json!({
        "restarted": restarted,
        "failed": results.len().saturating_sub(restarted),
        "results": results,
    });
    if restarted == 0 && locked_failures > 0 {
        return Err((StatusCode::LOCKED, Json(payload)));
    }
    Ok(Json(payload))
}

async fn backup_instance_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let guard = state.try_lock_instance(id)?;
    state.reconcile_dead_runtimes();
    if !state.instances.read().contains_key(&id) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        ));
    }
    if state.runtimes.read().contains_key(&id) {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "stop the instance before creating a backup archive"
            })),
        ));
    }
    let backups_dir = state.config.read().data_dir.join("backups");
    fs::create_dir_all(&backups_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("failed to create backups dir: {e}") })),
        )
    })?;
    let ts = chrono::Utc::now().format("%Y%m%d-%H%M%S");
    let uniq = &Uuid::new_v4().simple().to_string()[..8];
    let out_zip = backups_dir.join(format!("instance_{id}_{ts}_{uniq}.zip"));
    let st = state.clone();
    let out_clone = out_zip.clone();
    // Hold owned LifecycleGuard across atomic backup export so concurrent backups never clobber (DEF-DATA-001).
    let res = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        st.storage.export_instance_backup(id, &out_clone)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    match res {
        Ok(bytes) => {
            state.audit.record(
                "api",
                "backup_instance",
                &id.to_string(),
                true,
                &out_zip.display().to_string(),
            );
            Ok(Json(serde_json::json!({
                "ok": true,
                "path": out_zip.display().to_string(),
                "bytes": bytes
            })))
        }
        Err(e) => Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )),
    }
}

#[derive(Deserialize)]
struct RestoreBackupReq {
    #[serde(alias = "backup_path", alias = "zip_path")]
    path: PathBuf,
}

/// Atomically restore an instance directory from a verified backup `.zip` inside `data_dir/backups` (DEF-DATA-003 / P0-3 / P1-14).
async fn restore_instance_backup_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<RestoreBackupReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if !matches!(principal, AuthPrincipal::HostAdmin) {
        return Err((
            StatusCode::FORBIDDEN,
            Json(
                serde_json::json!({ "error": "host administrator authorization required for backup restore" }),
            ),
        ));
    }
    state.coordinator.check_emergency_stop_only().map_err(|e| {
        (
            StatusCode::LOCKED,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    let guard = state.try_lock_instance(id)?;
    state.reconcile_dead_runtimes();
    if !state.instances.read().contains_key(&id) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        ));
    }
    if state.runtimes.read().contains_key(&id) {
        return Err((
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "stop the instance before restoring a backup archive"
            })),
        ));
    }
    let backups_dir = state.config.read().data_dir.join("backups");
    fs::create_dir_all(&backups_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("failed to prepare backups dir: {e}") })),
        )
    })?;
    let canon_backups = fs::canonicalize(&backups_dir).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("cannot resolve backups dir: {e}") })),
        )
    })?;
    let candidate = if req.path.is_absolute() {
        req.path.clone()
    } else {
        backups_dir.join(&req.path)
    };
    let canon_zip = fs::canonicalize(&candidate).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": format!("backup archive not found: {e}") })),
        )
    })?;
    if !canon_zip.starts_with(&canon_backups) || !canon_zip.is_file() {
        return Err((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "backup restore path must be a regular archive inside the instance backups directory"
            })),
        ));
    }
    let st = state.clone();
    let zip_clone = canon_zip.clone();
    let res = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        st.storage.restore_instance_backup(id, &zip_clone)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    match res {
        Ok(files) => {
            state.audit.record(
                "api",
                "backup_restore",
                &id.to_string(),
                true,
                &canon_zip.display().to_string(),
            );
            Ok(Json(serde_json::json!({
                "ok": true,
                "restored_files": files,
                "path": canon_zip.display().to_string(),
            })))
        }
        Err(e) => {
            state.audit.record(
                "api",
                "backup_restore",
                &id.to_string(),
                false,
                &e.to_string(),
            );
            Err((
                StatusCode::BAD_REQUEST,
                Json(
                    serde_json::json!({ "error": format!("corrupt or invalid backup archive: {e}") }),
                ),
            ))
        }
    }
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
    // Serialize with update_instance_config / set_mode via per-instance LifecycleGuard
    // and candidate-first persist_lock -> instances write lock to prevent lost updates (R4-P1-01).
    let _lifecycle_guard = state.try_lock_instance(id).map_err(|(st, _)| st)?;
    let _persist = state.persist_lock.lock();
    let mut instances = state.instances.write();
    let mut candidate = instances.get(&id).cloned().ok_or(StatusCode::NOT_FOUND)?;
    candidate.group = req
        .group
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty());
    let candidate_list: Vec<&InstanceConfig> = instances
        .iter()
        .map(|(k, v)| if *k == id { &candidate } else { v })
        .collect();
    save_instances_list(&state.instances_file(), &candidate_list)
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    instances.insert(id, candidate.clone());
    Ok(Json(candidate))
}

#[derive(Deserialize)]
struct BatchStartReq {
    ids: Vec<Uuid>,
    interval_secs: Option<u64>,
    graphics_policy: Option<String>,
    hw_reservation_token: Option<Uuid>,
}

async fn batch_start_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<BatchStartReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &req.ids)?;
    let effective_policy =
        resolve_effective_start_policy(state.graphics_policy, req.graphics_policy.as_deref())?;
    if req.ids.len() > 1
        && effective_policy.is_qa_mode()
        && effective_policy != GraphicsPolicyMode::ApprovedMultiInstanceHardwareTest
    {
        return Err((
            StatusCode::LOCKED,
            Json(serde_json::json!({
                "error": format!(
                    "multi-instance batch start ({} VMs) blocked under graphics policy `{}`",
                    req.ids.len(),
                    effective_policy.as_str()
                )
            })),
        ));
    }
    let interval = req.interval_secs.unwrap_or(5).min(60);
    let mut started = 0usize;
    let mut locked_failures = 0usize;
    let mut results = Vec::new();
    for (idx, id) in req.ids.into_iter().enumerate() {
        if idx > 0 && interval > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(interval)).await;
        }
        match start_instance_with_policy(
            state.clone(),
            id,
            effective_policy,
            req.hw_reservation_token,
        )
        .await
        {
            Ok(_) => {
                started += 1;
                results.push(serde_json::json!({ "id": id, "ok": true, "status": 200 }));
            }
            Err((code, Json(err_body))) => {
                if code == StatusCode::LOCKED {
                    locked_failures += 1;
                }
                results.push(serde_json::json!({
                    "id": id,
                    "ok": false,
                    "status": code.as_u16(),
                    "error": err_body.get("error").cloned().unwrap_or(err_body),
                }));
            }
        }
    }
    let payload = serde_json::json!({
        "started": started,
        "failed": results.len().saturating_sub(started),
        "results": results,
    });
    if started == 0 && locked_failures > 0 {
        return Err((StatusCode::LOCKED, Json(payload)));
    }
    Ok(Json(payload))
}

#[derive(Deserialize)]
struct EmergencyStopReq {
    reason: String,
    by: Option<String>,
}

async fn lab_status_handler(
    State(state): State<Arc<DaemonState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let coord = state.coordinator.clone();
    let policy = state.graphics_policy;
    let sha = state.daemon_sha256.clone();
    let report = tokio::task::spawn_blocking(move || coord.status())
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::json!({
        "protocol_version": 2,
        "daemon_pid": std::process::id(),
        "daemon_graphics_policy": policy.as_str(),
        "daemon_sha256": sha,
        "coordinator": report,
    })))
}

async fn lab_emergency_stop_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<EmergencyStopReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let by = req.by.unwrap_or_else(|| "daemon-admin".into());
    let res = state
        .coordinator
        .trigger_emergency_stop(&req.reason, &by)
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    state.audit.record(
        "api",
        "lab_emergency_stop",
        "coordinator",
        true,
        &req.reason,
    );
    Ok(Json(serde_json::to_value(res).unwrap()))
}

async fn lab_clear_emergency_stop_handler(
    State(state): State<Arc<DaemonState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let rem = state
        .coordinator
        .clear_emergency_stop("daemon-admin")
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    state.audit.record(
        "api",
        "lab_clear_emergency_stop",
        "coordinator",
        true,
        "cleared",
    );
    Ok(Json(
        serde_json::json!({ "cleared": rem.is_empty(), "remaining_sentinels": rem }),
    ))
}

#[derive(Deserialize)]
struct AdoptInstanceReq {
    expected_policy: String,
    expected_serial: Option<String>,
}

/// Daemon-backed atomic existing-VM adoption verifier (`POST /api/v1/lab/instances/{id}/adopt`, R3-P0-01):
/// verifies daemon runtime liveness, effective policy, exact ADB serial, coordinator Committed lease,
/// daemon owner PID, and live OS process identity (`pid`, `creation_filetime`, `image_path`).
async fn lab_adopt_instance_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    Json(req): Json<AdoptInstanceReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let expected_policy = GraphicsPolicyMode::parse_str(&req.expected_policy).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    // Serialize adoption with the per-instance lifecycle guard so concurrent /stop cannot race (R4-P0-01).
    let _guard = state.try_lock_instance(id)?;

    let mut exited_handle = None;
    let adopt_res = {
        let mut runtimes = state.runtimes.write();
        let Some(rt) = runtimes.get_mut(&id) else {
            return Err((
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "adopted": false, "error": "instance is not running" })),
            ));
        };
        if !rt.is_alive() {
            exited_handle = runtimes.remove(&id);
            Err((
                StatusCode::CONFLICT,
                Json(
                    serde_json::json!({ "adopted": false, "error": "instance process has exited" }),
                ),
            ))
        } else {
            Ok((rt.pid(), rt.lease_id(), rt.effective_policy, rt.adb_pair()))
        }
    };
    if let Some(mut dead_rt) = exited_handle {
        if let Ok(mut clients) = state.grpc_clients.try_write() {
            clients.remove(&id);
        }
        dead_rt.handle_confirmed_unexpected_exit(id);
    }
    let (pid_opt, lid_opt, effective_policy, adb_opt) = adopt_res?;
    let Some(vm_pid) = pid_opt else {
        return Err((
            StatusCode::LOCKED,
            Json(serde_json::json!({ "adopted": false, "error": "runtime has no tracked VM PID" })),
        ));
    };
    let Some(lease_id) = lid_opt else {
        return Err((
            StatusCode::LOCKED,
            Json(
                serde_json::json!({ "adopted": false, "error": "runtime has no active coordinator lease" }),
            ),
        ));
    };
    let Some((_, adb_serial)) = adb_opt else {
        return Err((
            StatusCode::LOCKED,
            Json(
                serde_json::json!({ "adopted": false, "error": "runtime has no authoritative ADB serial" }),
            ),
        ));
    };
    if adb_serial.trim().is_empty() {
        return Err((
            StatusCode::LOCKED,
            Json(serde_json::json!({ "adopted": false, "error": "runtime has empty ADB serial" })),
        ));
    }

    if effective_policy != expected_policy {
        return Err((
            StatusCode::LOCKED,
            Json(serde_json::json!({
                "adopted": false,
                "error": format!(
                    "running instance policy `{}` != requested `{}`",
                    effective_policy.as_str(),
                    expected_policy.as_str()
                )
            })),
        ));
    }
    if let Some(ref exp_serial) = req.expected_serial {
        if !exp_serial.is_empty() && adb_serial != *exp_serial {
            return Err((
                StatusCode::LOCKED,
                Json(serde_json::json!({
                    "adopted": false,
                    "error": format!(
                        "running instance ADB serial `{adb_serial}` != expected `{exp_serial}`"
                    )
                })),
            ));
        }
    }

    let coord = state.coordinator.clone();
    let inst_str = id.to_string();
    let daemon_pid = std::process::id();
    let adopted = tokio::task::spawn_blocking(move || {
        coord.verify_committed_vm_lease(lease_id, &inst_str, vm_pid, expected_policy, daemon_pid)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "adopted": false, "error": e.to_string() })),
        )
    })?
    .map_err(|e| {
        (
            StatusCode::LOCKED,
            Json(serde_json::json!({ "adopted": false, "error": e.to_string() })),
        )
    })?;

    Ok(Json(serde_json::json!({
        "adopted": true,
        "instance_id": id,
        "lease_id": adopted.lease_id,
        "vm_pid": adopted.vm_pid,
        "vm_creation_filetime": adopted.vm_creation_filetime,
        "vm_image_path": adopted.vm_image_path,
        "adb_serial": adb_serial,
        "graphics_policy": adopted.mode.as_str(),
        "daemon_pid": daemon_pid,
        "daemon_sha256": state.daemon_sha256,
    })))
}

/// Protected offline Quickboot snapshot reset (`POST /api/v1/instances/{id}/quickboot/reset`, R3-P1-05).
async fn reset_quickboot_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let guard = state.try_lock_instance(id)?;
    state.reconcile_dead_runtimes();
    if state.runtimes.read().contains_key(&id) {
        return Err((
            StatusCode::CONFLICT,
            Json(
                serde_json::json!({ "error": "stop the instance before resetting Quickboot snapshots" }),
            ),
        ));
    }
    if !state.instances.read().contains_key(&id) {
        return Err((
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "instance not found" })),
        ));
    }
    let inst_dir = state.storage.instance_dir(id);
    let policy = state.graphics_policy;
    let removed = tokio::task::spawn_blocking(move || {
        let _guard = guard;
        reset_quickboot_snapshots_with_policy(&inst_dir, policy)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?
    .map_err(|e| {
        let code = match e {
            aetherdroid_backend::BackendError::Lab(_) => StatusCode::LOCKED,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (code, Json(serde_json::json!({ "error": e.to_string() })))
    })?;
    state.audit.record(
        "api",
        "quickboot_reset",
        &id.to_string(),
        true,
        &format!("removed={removed}"),
    );
    Ok(Json(serde_json::json!({ "ok": true, "removed": removed })))
}

/// Restart an instance while strictly holding ONE lifecycle guard across policy capture -> stop -> start,
/// preserving its prior effective QA policy AND propagating any stop failure (NEW-P1-02 / R3-P1-10).
async fn restart_instance_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<Uuid>,
    body: axum::body::Bytes,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let req: StartInstanceReq = if body.is_empty() {
        StartInstanceReq::default()
    } else {
        serde_json::from_slice(&body).map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": format!("invalid restart payload: {e}") })),
            )
        })?
    };
    let guard = state.try_lock_instance(id)?;
    let prev_policy = state.runtimes.read().get(&id).map(|r| r.effective_policy);
    let baseline_policy = prev_policy.unwrap_or(state.graphics_policy);
    let effective_policy =
        resolve_effective_start_policy(baseline_policy, req.graphics_policy.as_deref())?;
    let guard = stop_instance_with_guard(state.clone(), id, guard).await?;
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    start_instance_holding_guard(
        state,
        id,
        effective_policy,
        req.hw_reservation_token,
        &guard,
    )
    .await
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

    let coordinator = LabCoordinator::open_default()?;
    let manifest = coordinator.load_manifest()?;
    let self_exe = std::env::current_exe()?;
    let daemon_sha256 = verify_binary_not_quarantined(&self_exe, &manifest)?;
    let graphics_policy = match args.graphics_policy.as_deref() {
        Some(raw) => GraphicsPolicyMode::parse_str(raw)?,
        None => GraphicsPolicyMode::resolve_from_env(None)?,
    };
    info!(
        "Aether Lab Coordinator active at {} | graphics_policy={} | daemon_sha256={}",
        coordinator.root_dir().display(),
        graphics_policy.as_str(),
        &daemon_sha256[..16.min(daemon_sha256.len())]
    );

    let data_dir = args.data_dir.unwrap_or_else(|| {
        directories::ProjectDirs::from("dev", "aetherdroid", "AetherDroid")
            .map(|d| d.data_local_dir().to_path_buf())
            .unwrap_or_else(|| PathBuf::from(".aetherdroid-data"))
    });
    fs::create_dir_all(&data_dir)?;
    // Acquire an exclusive lifetime-held OS lock on the canonical data directory BEFORE reading
    // credentials or registry state so a second daemon cannot overwrite mutations or operate on
    // live instances owned by another daemon process (P0-4).
    let data_dir_lock = acquire_exclusive_data_dir_lock(&data_dir)?;

    let mut cfg = GlobalConfig::default_for_dir(&data_dir);
    cfg.daemon_bind = args.bind.clone();
    cfg.daemon_port = args.port;

    let token_path = data_dir.join("api.token");
    let token = ApiAuthToken::load_or_create(&token_path)?;
    let audit = AuditLogger::new(data_dir.join("audit.jsonl"));
    let storage = StorageManager::new(cfg.images_dir.clone(), cfg.instances_dir.clone())?;

    let inst_file = data_dir.join("instances.json");
    let (loaded_instances, registry_present) =
        load_instances_fail_closed_with_presence(&inst_file)?;
    // P0-NEW: Reconcile any interrupted `.deleting-{uuid}-{nonce}` tombstones against the single
    // load operation's `(loaded_instances, registry_present)` while holding the exclusive `data_dir` OS lock.
    let registered_ids: HashSet<Uuid> = loaded_instances.keys().copied().collect();
    let recovered_deletions =
        storage.recover_interrupted_deletions(&registered_ids, registry_present)?;
    if recovered_deletions > 0 {
        info!("Reconciled {recovered_deletions} interrupted deletion tombstone(s) at startup");
    }

    let bindings = resolve_listener_bindings(
        &args.bind,
        args.port,
        args.tls_port,
        args.allow_remote,
        args.allow_insecure_remote_http,
    )?;
    let effective_tls_port = bindings.tls_addr.map(|a| a.port());
    let tls_identity = if effective_tls_port.is_some() {
        Some(tls::TlsIdentity::load_or_create(&data_dir.join("tls"))?)
    } else {
        None
    };

    let catalog = integrated_api::init_catalog(&data_dir)?;
    let state = Arc::new(DaemonState {
        config: RwLock::new(cfg),
        token,
        audit,
        storage,
        link: AetherLinkService::new(LinkConfig::default()),
        catalog: parking_lot::Mutex::new(catalog),
        coordinator,
        graphics_policy,
        daemon_sha256,
        instances: RwLock::new(loaded_instances),
        persist_lock: parking_lot::Mutex::new(()),
        runtimes: RwLock::new(BTreeMap::new()),
        next_runtime_gen: AtomicU64::new(0),
        mutating: Arc::new(parking_lot::Mutex::new(HashSet::new())),
        grpc_clients: tokio::sync::RwLock::new(BTreeMap::new()),
        _data_dir_lock: data_dir_lock,
        keymaps: RwLock::new(vec![KeymapProfile::default_fps_profile()]),
        macros: RwLock::new(Vec::new()),
        visual_macros: RwLock::new(Vec::new()),
        macro_stops: RwLock::new(BTreeMap::new()),
        gamepad_slots: parking_lot::Mutex::new(BTreeMap::new()),
        input_locks: parking_lot::Mutex::new(BTreeMap::new()),
        agent_coordinator: RwLock::new(None),
        plugins: RwLock::new(Vec::new()),
        sys: parking_lot::Mutex::new(System::new()),
        tls_port: effective_tls_port,
        tls_fingerprint_sha256: tls_identity.as_ref().map(|t| t.fingerprint_sha256.clone()),
        http_loopback_only: bindings.http_loopback_only,
        tls_loopback_only: bindings.tls_loopback_only,
        remote_tls_required: bindings.remote_tls_required,
    });

    let _lan_discovery_stop = if let (Some(tls_port), Some(fp)) =
        (state.tls_port, state.tls_fingerprint_sha256.clone())
    {
        if !state.tls_loopback_only {
            let state_disc = state.clone();
            let bind_addr = format!(
                "0.0.0.0:{}",
                aetherdroid_link::discovery::LAN_DISCOVERY_PORT
            );
            match aetherdroid_link::discovery::spawn_lan_discovery_responder(
                &bind_addr,
                move || {
                    let host_name = std::env::var("COMPUTERNAME")
                        .or_else(|_| std::env::var("HOSTNAME"))
                        .unwrap_or_else(|_| "AetherDroid-PC".to_string());
                    aetherdroid_link::discovery::LanDiscoveryBeacon {
                        host_name,
                        tls_port,
                        cert_sha256: fp.clone(),
                        version: env!("CARGO_PKG_VERSION").to_string(),
                        instance_count: state_disc.instances.read().len(),
                    }
                },
            ) {
                Ok(stop) => Some(stop),
                Err(e) => {
                    tracing::warn!("LAN discovery responder disabled ({bind_addr}): {e}");
                    None
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    // Initialize opt-in Aether Agent coordinator (strictly disabled by default unless `--enable-agent`).
    let agent_adapter = Arc::new(runtime_adapter::DaemonRuntimeAdapter::new(
        state.clone(),
        tokio::runtime::Handle::current(),
    ));
    let agent_cfg = aetherdroid_agent::AgentConfig {
        enabled: args.enable_agent,
        audit_log_path: Some(data_dir.join("agent-audit.jsonl")),
        approved_apk_root: args.approved_apk_root.clone(),
        ..Default::default()
    };
    let agent_coord = Arc::new(aetherdroid_agent::AgentCoordinator::new(
        agent_cfg,
        agent_adapter,
    ));
    let agent_token_path = data_dir.join("agent.token");
    if args.enable_agent {
        let bytes: [u8; 32] = rand::random();
        let raw_tok = format!("aether_agent_{}", hex::encode(bytes));
        write_owner_only_token(&agent_token_path, &raw_tok)?;
        let grant = aetherdroid_agent::AgentTokenGrant::from_raw_token(
            "local-owner-admin",
            &raw_tok,
            [
                aetherdroid_agent::AgentScope::Observe,
                aetherdroid_agent::AgentScope::Input,
                aetherdroid_agent::AgentScope::AppManage,
                aetherdroid_agent::AgentScope::AutomationRun,
                aetherdroid_agent::AgentScope::Admin,
            ],
            vec![],
        );
        agent_coord.replace_token(&raw_tok, grant);
        info!(
            "Aether Agent enabled (opt-in) on /agent/v1/* (owner-only token at {})",
            agent_token_path.display()
        );
    }
    *state.agent_coordinator.write() = Some(agent_coord.clone());
    let agent_router = aetherdroid_agent::build_agent_router(agent_coord);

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
        .route("/api/v1/profiles", get(profiles_handler))
        .route(
            "/api/v1/capabilities",
            get(integrated_api::capabilities_handler),
        )
        .route("/api/v1/catalog", get(integrated_api::list_catalog_handler))
        .route(
            "/api/v1/catalog/import",
            post(integrated_api::import_catalog_zip_handler),
        )
        .route(
            "/api/v1/catalog/validate-launch",
            post(integrated_api::validate_catalog_launch_handler),
        )
        .route(
            "/api/v1/catalog/{id}",
            delete(integrated_api::remove_catalog_image_handler),
        )
        .route(
            "/api/v1/apks/inspect",
            post(integrated_api::inspect_apk_handler),
        )
        .route(
            "/api/v1/agent/config",
            get(integrated_api::agent_get_config_handler)
                .post(integrated_api::agent_set_config_handler),
        )
        .route("/api/v1/profiler", get(profiler_handler))
        .route("/api/v1/settings", get(get_settings).post(update_settings))
        .route("/api/v1/plugins", get(list_plugins))
        .route("/api/v1/plugins/validate", post(validate_plugin_handler))
        .route("/api/v1/audit", get(audit_tail_handler))
        .route("/api/v1/bootstrap/status", get(bootstrap_status_handler))
        .route("/api/v1/lab/status", get(lab_status_handler))
        .route(
            "/api/v1/lab/instances/{id}/start",
            post(lab_start_instance_handler),
        )
        .route(
            "/api/v1/lab/instances/{id}/adopt",
            post(lab_adopt_instance_handler),
        )
        .route(
            "/api/v1/lab/emergency-stop",
            post(lab_emergency_stop_handler),
        )
        .route(
            "/api/v1/lab/clear-emergency-stop",
            post(lab_clear_emergency_stop_handler),
        )
        .route("/api/v1/whpx/selftest", post(whpx_selftest))
        .route(
            "/api/v1/instances",
            get(list_instances).post(create_instance),
        )
        .route(
            "/api/v1/instances/{id}",
            get(get_instance).delete(delete_instance),
        )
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
        .route(
            "/api/v1/instances/{id}/snapshots",
            get(list_snapshots_handler),
        )
        .route(
            "/api/v1/instances/{id}/snapshot/restore",
            post(restore_snapshot_instance),
        )
        .route(
            "/api/v1/instances/{id}/quickboot/reset",
            post(reset_quickboot_handler),
        )
        .route(
            "/api/v1/instances/{id}/display-transport",
            get(display_transport_handler),
        )
        .route("/api/v1/runtime/images", get(runtime_images_handler))
        .route(
            "/api/v1/instances/{id}/backup",
            post(backup_instance_handler),
        )
        .route(
            "/api/v1/instances/{id}/restore",
            post(restore_instance_backup_handler),
        )
        .route(
            "/api/v1/instances/{id}/backup/restore",
            post(restore_instance_backup_handler),
        )
        .route("/api/v1/instances/{id}/trim", post(trim_instance))
        .route("/api/v1/instances/{id}/screen.png", get(screen_png))
        .route("/api/v1/instances/{id}/screen.jpg", get(screen_jpg))
        .route(
            "/api/v1/instances/{id}/stream.rgba",
            get(stream_instance_rgba),
        )
        .route(
            "/api/v1/instances/{id}/stream.h264",
            get(stream_instance_h264),
        )
        .route(
            "/api/v1/instances/{id}/stream.audio",
            get(stream_instance_audio),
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
        .route("/api/v1/instances/{id}/mouse", post(send_mouse_handler))
        .route(
            "/api/v1/instances/{id}/release-inputs",
            post(release_inputs_handler),
        )
        .route("/api/v1/instances/{id}/clipboard", post(clipboard_handler))
        .route("/api/v1/instances/{id}/files", post(push_file_handler))
        .route(
            "/api/v1/instances/{id}/install-apk",
            post(install_apk_handler),
        )
        .route(
            "/api/v1/instances/{id}/gamepad",
            post(integrated_api::instance_gamepad_handler),
        )
        .route("/api/v1/instances/sync/touch", post(sync_touch_handler))
        .route("/api/v1/instances/sync/key", post(sync_key_handler))
        .route(
            "/api/v1/instances/sync/batch",
            post(integrated_api::sync_batch_handler),
        )
        .route(
            "/api/v1/instances/sync/release-all",
            post(integrated_api::sync_release_all_handler),
        )
        .route("/api/v1/instances/batch/start", post(batch_start_handler))
        .route(
            "/api/v1/instances/batch/restart",
            post(batch_restart_handler),
        )
        .route("/api/v1/instances/batch/stop", post(batch_stop))
        .route("/api/v1/windows/arrange", post(arrange_windows_handler))
        .route("/api/v1/link/monitors", get(list_monitors_handler))
        .route("/api/v1/link/desktop/info", get(desktop_info_handler))
        .route("/api/v1/link/desktop/screen.png", get(desktop_screen_png))
        .route("/api/v1/link/desktop/stream.h264", get(desktop_stream_h264))
        .route(
            "/api/v1/link/desktop/stream.audio",
            get(desktop_stream_audio),
        )
        .route("/api/v1/link/desktop/click", post(desktop_click_handler))
        .route("/api/v1/link/desktop/input", post(desktop_input_handler))
        .route("/api/v1/images", get(list_images))
        .route("/api/v1/images/install", post(install_image_handler))
        .route("/api/v1/images/uninstall", post(uninstall_image_handler))
        .route("/api/v1/keymaps", get(list_keymaps).post(save_keymap))
        .route(
            "/api/v1/keymaps/templates",
            get(integrated_api::keymap_templates_handler),
        )
        .route(
            "/api/v1/keymaps/import",
            post(integrated_api::import_keymap_handler),
        )
        .route("/api/v1/macros", get(list_macros).post(save_macro))
        .route(
            "/api/v1/visual-macros",
            get(integrated_api::list_visual_macros_handler)
                .post(integrated_api::save_visual_macro_handler),
        )
        .route(
            "/api/v1/visual-macros/{name}/run",
            post(integrated_api::run_visual_macro_handler),
        )
        .route(
            "/api/v1/visual-macros/{name}/stop",
            post(integrated_api::stop_visual_macro_handler),
        )
        .route(
            "/api/v1/link/relay",
            get(integrated_api::link_list_relays_handler)
                .post(integrated_api::link_register_relay_handler),
        )
        .route(
            "/api/v1/link/config",
            get(link_get_config).post(link_set_config),
        )
        .route("/api/v1/link/pair", post(link_start_pair))
        .route(
            "/api/v1/link/complete",
            post(link_complete_pair).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route("/api/v1/link/devices", get(link_list_devices))
        .route("/api/v1/link/devices/{id}/revoke", post(link_revoke_device))
        .route("/api/v1/link/logs", get(link_logs))
        .route("/api/v1/link/quality", post(link_quality))
        .route("/api/v1/link/p2p/info", get(link_p2p_info))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            auth_middleware,
        ))
        .layer(cors)
        .with_state(state.clone())
        .merge(agent_router);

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

    stream::warm_hw_encoder_async();
    let addr = bindings.http_addr;
    info!(
        "aetherdroidd plaintext HTTP listening on http://{} (loopback_only={}, token stored at {})",
        addr,
        bindings.http_loopback_only,
        token_path.display()
    );
    if let (Some(tls_addr), Some(id)) = (bindings.tls_addr, tls_identity) {
        let tls_listener = tokio::net::TcpListener::bind(tls_addr).await?;
        info!(
            "aetherdroidd HTTPS pinned-TLS listening on https://{} (sha256={})",
            tls_addr, id.fingerprint_sha256
        );
        let tls_app = app.clone();
        tokio::spawn(tls::serve_https(tls_listener, id.acceptor, tls_app));
    }
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListenerBindings {
    http_addr: SocketAddr,
    tls_addr: Option<SocketAddr>,
    http_loopback_only: bool,
    tls_loopback_only: bool,
    remote_tls_required: bool,
}

/// Resolve HTTP and HTTPS listener bind addresses enforcing TLS-only remote exposure by default (P1-02).
/// - Loopback bind: HTTP binds to `<bind>:<port>`, optional HTTPS binds to `<bind>:<tls_port>`.
/// - Remote bind (`--allow-remote` with non-loopback `--bind`): plaintext HTTP is pinned strictly to
///   `127.0.0.1:<port>` (local desktop GUI/CLI only) while HTTPS pinned-TLS binds to `<bind>:<tls_port>`.
/// - Disabling TLS on a remote bind (`--allow-remote --tls-port 0`) fails closed unless
///   `--allow-insecure-remote-http` is explicitly set.
fn resolve_listener_bindings(
    bind: &str,
    port: u16,
    tls_port: Option<u16>,
    allow_remote: bool,
    allow_insecure_remote_http: bool,
) -> anyhow::Result<ListenerBindings> {
    let bind_ip: std::net::IpAddr = if bind == "localhost" {
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    } else {
        bind.parse()
            .map_err(|_| anyhow::anyhow!("invalid --bind IP address: {bind}"))?
    };
    let bind_is_loopback = bind_ip.is_loopback();
    if !bind_is_loopback && !allow_remote {
        anyhow::bail!("non-loopback --bind {bind} requires --allow-remote");
    }

    let effective_tls_port = match tls_port {
        Some(0) => None,
        Some(p) => Some(p),
        None if allow_remote || !bind_is_loopback => Some(
            port.checked_add(1)
                .ok_or_else(|| anyhow::anyhow!("--port {port} overflowed default --tls-port"))?,
        ),
        None => None,
    };

    if !bind_is_loopback && effective_tls_port.is_none() && !allow_insecure_remote_http {
        anyhow::bail!(
            "refusing non-loopback plaintext HTTP on {bind}:{port} with TLS disabled; omit `--tls-port 0` to serve remote clients over pinned HTTPS TLS (or pass `--allow-insecure-remote-http` explicitly)"
        );
    }

    let http_ip = if !bind_is_loopback && !allow_insecure_remote_http {
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    } else {
        bind_ip
    };
    let http_addr = SocketAddr::new(http_ip, port);
    let tls_addr = effective_tls_port.map(|p| SocketAddr::new(bind_ip, p));
    let http_loopback_only = http_ip.is_loopback();
    let tls_loopback_only = tls_addr.map(|a| a.ip().is_loopback()).unwrap_or(true);
    let remote_tls_required = !bind_is_loopback && http_loopback_only && tls_addr.is_some();

    Ok(ListenerBindings {
        http_addr,
        tls_addr,
        http_loopback_only,
        tls_loopback_only,
        remote_tls_required,
    })
}

#[cfg(test)]
fn load_instances_fail_closed(inst_file: &Path) -> anyhow::Result<BTreeMap<Uuid, InstanceConfig>> {
    load_instances_fail_closed_with_presence(inst_file).map(|(map, _)| map)
}

fn run_command_bounded_stdout(
    bin: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Option<String> {
    const MAX_STDOUT_BYTES: usize = 64 * 1024;
    let mut child = std::process::Command::new(bin)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            use std::io::Read;
            let mut collected = Vec::new();
            let mut chunk = [0u8; 4096];
            while collected.len() < MAX_STDOUT_BYTES {
                match out.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let remaining = MAX_STDOUT_BYTES - collected.len();
                        collected.extend_from_slice(&chunk[..n.min(remaining)]);
                    }
                }
            }
            String::from_utf8_lossy(&collected).into_owned()
        })
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let text = stdout_handle
                    .and_then(|h| h.join().ok())
                    .unwrap_or_default();
                return status.success().then_some(text);
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(None) | Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                return None;
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DaemonSwAuditDecision {
    Continue,
    InitialVerified,
    Violation {
        reason: String,
        arm_global_estop: bool,
    },
}

fn evaluate_daemon_sw_audit(
    sw_icd_verified: bool,
    now: Instant,
    audit_deadline: Instant,
    audit_res: std::result::Result<aetherdroid_lab::ProcessDllAudit, String>,
) -> DaemonSwAuditDecision {
    let audit = match audit_res {
        Ok(a) => a,
        Err(e) => {
            return DaemonSwAuditDecision::Violation {
                reason: format!("audit manifest/coordinator failure: {e}"),
                arm_global_estop: true,
            };
        }
    };
    if !audit.blocked_hw_vulkan_dlls_loaded.is_empty() {
        return DaemonSwAuditDecision::Violation {
            reason: format!(
                "loaded blocked HW GPU DLLs: {:?}",
                audit.blocked_hw_vulkan_dlls_loaded
            ),
            arm_global_estop: true,
        };
    }
    if !sw_icd_verified {
        if now >= audit_deadline {
            return DaemonSwAuditDecision::Violation {
                reason: format!(
                    "failed positive SW Vulkan ICD audit within 45s deadline: errors={:?}",
                    audit.errors
                ),
                arm_global_estop: false,
            };
        }
        if audit.passed {
            return DaemonSwAuditDecision::InitialVerified;
        }
    } else if (audit.alive && (audit.total_modules_inspected == 0 || !audit.errors.is_empty()))
        || (!audit.alive && !audit.errors.is_empty())
    {
        return DaemonSwAuditDecision::Violation {
            reason: format!(
                "post-verify DLL enumeration failed (alive={}, modules={}, errors={:?})",
                audit.alive, audit.total_modules_inspected, audit.errors
            ),
            arm_global_estop: true,
        };
    }
    DaemonSwAuditDecision::Continue
}

fn evaluate_crosvm_sw_audit(
    require_sw_vulkan: bool,
    sw_icd_verified: bool,
    now: Instant,
    audit_deadline: Instant,
    audit_res: std::result::Result<aetherdroid_lab::ProcessDllAudit, String>,
) -> DaemonSwAuditDecision {
    if require_sw_vulkan {
        return evaluate_daemon_sw_audit(sw_icd_verified, now, audit_deadline, audit_res);
    }
    let audit = match audit_res {
        Ok(a) => a,
        Err(e) => {
            return DaemonSwAuditDecision::Violation {
                reason: format!("crosvm audit manifest/coordinator failure: {e}"),
                arm_global_estop: true,
            };
        }
    };
    if !audit.blocked_hw_vulkan_dlls_loaded.is_empty() {
        return DaemonSwAuditDecision::Violation {
            reason: format!(
                "crosvm loaded blocked HW GPU DLLs: {:?}",
                audit.blocked_hw_vulkan_dlls_loaded
            ),
            arm_global_estop: true,
        };
    }
    let non_vk_errors: Vec<&String> = audit
        .errors
        .iter()
        .filter(|e| !e.contains("no expected software Vulkan ICD"))
        .collect();
    if (audit.alive && (audit.total_modules_inspected == 0 || !non_vk_errors.is_empty()))
        || (!audit.alive && !non_vk_errors.is_empty())
    {
        return DaemonSwAuditDecision::Violation {
            reason: format!(
                "crosvm software-2d DLL audit failed (alive={}, modules={}, errors={:?})",
                audit.alive, audit.total_modules_inspected, non_vk_errors
            ),
            arm_global_estop: true,
        };
    }
    if !sw_icd_verified && audit.alive && audit.total_modules_inspected > 0 {
        return DaemonSwAuditDecision::InitialVerified;
    }
    DaemonSwAuditDecision::Continue
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Method;

    #[test]
    fn crosvm_sw_audit_enforces_2d_and_lavapipe_lifetime_isolation() {
        let start = Instant::now();
        let deadline = start + std::time::Duration::from_secs(45);
        let after_45s = deadline + std::time::Duration::from_secs(30);

        // Software2d: zero host Vulkan DLL is expected & allowed, still inspects full process tree.
        let sw2d_ok = aetherdroid_lab::ProcessDllAudit {
            root_pid: 200,
            alive: true,
            inspected_pids: vec![200, 201],
            total_modules_inspected: 393,
            require_sw_icd_loaded: false,
            software_vulkan_dlls_loaded: vec![],
            blocked_hw_vulkan_dlls_loaded: vec![],
            passed: false,
            errors: vec!["no expected software Vulkan ICD (libvulkan_lvp.dll / vk_swiftshader.dll) observed yet".into()],
        };
        assert_eq!(
            evaluate_crosvm_sw_audit(false, false, start, deadline, Ok(sw2d_ok.clone())),
            DaemonSwAuditDecision::InitialVerified
        );
        assert_eq!(
            evaluate_crosvm_sw_audit(false, true, after_45s, deadline, Ok(sw2d_ok)),
            DaemonSwAuditDecision::Continue
        );

        // Late HW Vulkan DLL loaded after 45s MUST trigger Violation + global E-stop.
        let late_hw = aetherdroid_lab::ProcessDllAudit {
            root_pid: 200,
            alive: true,
            inspected_pids: vec![200, 201],
            total_modules_inspected: 400,
            require_sw_icd_loaded: false,
            software_vulkan_dlls_loaded: vec![],
            blocked_hw_vulkan_dlls_loaded: vec!["amdvlk64.dll (pid=201)".into()],
            passed: false,
            errors: vec![],
        };
        assert!(matches!(
            evaluate_crosvm_sw_audit(false, true, after_45s, deadline, Ok(late_hw)),
            DaemonSwAuditDecision::Violation {
                arm_global_estop: true,
                ..
            }
        ));

        // Dead process with non-Vulkan enumeration error MUST fail closed.
        let dead_err = aetherdroid_lab::ProcessDllAudit {
            root_pid: 200,
            alive: false,
            inspected_pids: vec![200],
            total_modules_inspected: 0,
            require_sw_icd_loaded: false,
            software_vulkan_dlls_loaded: vec![],
            blocked_hw_vulkan_dlls_loaded: vec![],
            passed: false,
            errors: vec!["OpenProcess failed: access denied".into()],
        };
        assert!(matches!(
            evaluate_crosvm_sw_audit(false, true, after_45s, deadline, Ok(dead_err)),
            DaemonSwAuditDecision::Violation {
                arm_global_estop: true,
                ..
            }
        ));

        // Clean process exit with zero non-Vulkan errors continues cleanly (lease loop exits).
        let clean_exit = aetherdroid_lab::ProcessDllAudit {
            root_pid: 200,
            alive: false,
            inspected_pids: vec![],
            total_modules_inspected: 0,
            require_sw_icd_loaded: false,
            software_vulkan_dlls_loaded: vec![],
            blocked_hw_vulkan_dlls_loaded: vec![],
            passed: false,
            errors: vec![],
        };
        assert_eq!(
            evaluate_crosvm_sw_audit(false, true, after_45s, deadline, Ok(clean_exit)),
            DaemonSwAuditDecision::Continue
        );

        // GfxstreamLavapipe mode delegates strictly to evaluate_daemon_sw_audit (requires SW ICD).
        let lvp_missing = aetherdroid_lab::ProcessDllAudit {
            root_pid: 200,
            alive: true,
            inspected_pids: vec![200],
            total_modules_inspected: 400,
            require_sw_icd_loaded: true,
            software_vulkan_dlls_loaded: vec![],
            blocked_hw_vulkan_dlls_loaded: vec![],
            passed: false,
            errors: vec!["no expected software Vulkan ICD".into()],
        };
        assert!(matches!(
            evaluate_crosvm_sw_audit(true, false, after_45s, deadline, Ok(lvp_missing)),
            DaemonSwAuditDecision::Violation {
                arm_global_estop: false,
                ..
            }
        ));
    }

    #[test]
    fn daemon_sw_audit_survives_past_45s_and_catches_late_hw_dll_and_manifest_err() {
        let start = Instant::now();
        let deadline = start + std::time::Duration::from_secs(45);
        let after_45s = deadline + std::time::Duration::from_secs(20);
        let ok_audit = aetherdroid_lab::ProcessDllAudit {
            root_pid: 100,
            alive: true,
            inspected_pids: vec![100],
            total_modules_inspected: 8,
            require_sw_icd_loaded: true,
            software_vulkan_dlls_loaded: vec!["libvulkan_lvp.dll".into()],
            blocked_hw_vulkan_dlls_loaded: vec![],
            passed: true,
            errors: vec![],
        };
        assert_eq!(
            evaluate_daemon_sw_audit(false, start, deadline, Ok(ok_audit.clone())),
            DaemonSwAuditDecision::InitialVerified
        );
        // Post-45s audit when already verified MUST Continue
        assert_eq!(
            evaluate_daemon_sw_audit(true, after_45s, deadline, Ok(ok_audit)),
            DaemonSwAuditDecision::Continue
        );
        // Delayed prohibited HW DLL after 45s MUST trigger Violation + EStop
        let late_hw = aetherdroid_lab::ProcessDllAudit {
            root_pid: 100,
            alive: true,
            inspected_pids: vec![100],
            total_modules_inspected: 8,
            require_sw_icd_loaded: false,
            software_vulkan_dlls_loaded: vec!["libvulkan_lvp.dll".into()],
            blocked_hw_vulkan_dlls_loaded: vec!["amdvlk64.dll".into()],
            passed: false,
            errors: vec![],
        };
        assert!(matches!(
            evaluate_daemon_sw_audit(true, after_45s, deadline, Ok(late_hw)),
            DaemonSwAuditDecision::Violation {
                arm_global_estop: true,
                ..
            }
        ));
        // Manifest failure after 45s MUST trigger Violation + EStop
        assert!(matches!(
            evaluate_daemon_sw_audit(true, after_45s, deadline, Err("manifest missing".into())),
            DaemonSwAuditDecision::Violation {
                arm_global_estop: true,
                ..
            }
        ));
    }

    #[test]
    fn bounded_command_kills_and_reaps_timed_out_child() {
        #[cfg(windows)]
        let res = run_command_bounded_stdout(
            Path::new("cmd.exe"),
            &["/C", "ping -n 5 127.0.0.1 > nul"],
            std::time::Duration::from_millis(80),
        );
        #[cfg(not(windows))]
        let res = run_command_bounded_stdout(
            Path::new("sleep"),
            &["5"],
            std::time::Duration::from_millis(80),
        );
        assert!(res.is_none());
    }

    fn sample_dev(role: LinkRole, allowed: Vec<Uuid>, desktop: bool) -> PairedDevice {
        PairedDevice {
            device_id: Uuid::new_v4(),
            device_name: "TestPhone".into(),
            platform: "android".into(),
            role,
            allowed_instances: allowed,
            desktop_authorized: desktop,
            token_hash: "deadbeef".into(),
            paired_at: chrono::Utc::now(),
            expires_at: chrono::Utc::now() + chrono::Duration::days(7),
            revoked: false,
        }
    }

    #[test]
    fn http_rbac_enforces_instance_isolation_and_admin_only_destructive_ops() {
        let allowed_id = Uuid::new_v4();
        let other_id = Uuid::new_v4();
        let ctrl = sample_dev(LinkRole::Controller, vec![allowed_id], false);

        // Controller can touch allowed instance
        assert!(check_link_device_http_auth(
            &ctrl,
            &Method::POST,
            &format!("/api/v1/instances/{allowed_id}/touch")
        )
        .is_ok());

        // Controller CANNOT touch or stream an unscoped instance (P0-01)
        assert!(check_link_device_http_auth(
            &ctrl,
            &Method::POST,
            &format!("/api/v1/instances/{other_id}/touch")
        )
        .is_err());
        assert!(check_link_device_http_auth(
            &ctrl,
            &Method::GET,
            &format!("/api/v1/instances/{other_id}/stream.h264")
        )
        .is_err());

        // Controller CANNOT delete, backup, clone, or batch-stop even allowed instances (P0-01)
        assert!(check_link_device_http_auth(
            &ctrl,
            &Method::DELETE,
            &format!("/api/v1/instances/{allowed_id}")
        )
        .is_err());
        assert!(check_link_device_http_auth(
            &ctrl,
            &Method::POST,
            &format!("/api/v1/instances/{allowed_id}/backup")
        )
        .is_err());
        assert!(
            check_link_device_http_auth(&ctrl, &Method::POST, "/api/v1/instances/batch/stop")
                .is_err()
        );

        // Viewer cannot mutate even allowed instance
        let viewer = sample_dev(LinkRole::Viewer, vec![allowed_id], false);
        assert!(check_link_device_http_auth(
            &viewer,
            &Method::GET,
            &format!("/api/v1/instances/{allowed_id}/stream.h264")
        )
        .is_ok());
        assert!(check_link_device_http_auth(
            &viewer,
            &Method::POST,
            &format!("/api/v1/instances/{allowed_id}/touch")
        )
        .is_err());

        // Unscoped Admin can delete/backup instances, but NEVER access host-admin config
        let admin = sample_dev(LinkRole::Admin, vec![], false);
        assert!(check_link_device_http_auth(
            &admin,
            &Method::DELETE,
            &format!("/api/v1/instances/{other_id}")
        )
        .is_ok());
        assert!(check_link_device_http_auth(&admin, &Method::POST, "/api/v1/link/config").is_err());
        assert!(
            check_link_device_http_auth(&admin, &Method::POST, "/api/v1/link/desktop/input")
                .is_err()
        );
        // Paired remote devices must NEVER access or tamper with host Aether Lab Coordinator safety gates.
        assert_eq!(
            check_link_device_http_auth(&admin, &Method::GET, "/api/v1/lab/status")
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            check_link_device_http_auth(&admin, &Method::POST, "/api/v1/lab/clear-emergency-stop")
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn desktop_input_strictly_rejects_unknown_mouse_actions() {
        assert!(is_valid_desktop_mouse_action("move"));
        assert!(is_valid_desktop_mouse_action("left_click"));
        assert!(is_valid_desktop_mouse_action("right_click"));
        assert!(is_valid_desktop_mouse_action("double_click"));
        assert!(is_valid_desktop_mouse_action("scroll"));
        assert!(is_valid_desktop_mouse_action("drag"));
        assert!(!is_valid_desktop_mouse_action("key"));
        assert!(!is_valid_desktop_mouse_action("keys"));
        assert!(!is_valid_desktop_mouse_action("evil_unknown"));

        // P1-01 regression test: paired Controller must NEVER be allowed to uninstall SDK images
        let ctrl = sample_dev(LinkRole::Controller, vec![], true);
        assert_eq!(
            check_link_device_http_auth(
                &ctrl,
                &axum::http::Method::POST,
                "/api/v1/images/uninstall"
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
    }

    #[test]
    fn console_port_pool_rejects_exhaustion_after_65_slots() {
        let mut map = BTreeMap::new();
        for idx in 0..65usize {
            let port = allocate_console_port_range(&map, CONSOLE_PORT_MIN, CONSOLE_PORT_MAX, false)
                .expect("slot available");
            assert_eq!(port, CONSOLE_PORT_MIN + (idx as u16) * 2);
            let cfg = InstanceConfig::new(format!("inst-{idx}"), "aetheros-16-gaming", port);
            map.insert(cfg.id, cfg);
        }
        let err = allocate_console_port_range(&map, CONSOLE_PORT_MIN, CONSOLE_PORT_MAX, false)
            .expect_err("66th slot must be rejected");
        assert_eq!(err.0, StatusCode::CONFLICT);
    }

    #[test]
    fn lifecycle_guard_prevents_concurrent_mutations() {
        let set = Arc::new(parking_lot::Mutex::new(HashSet::new()));
        let id = Uuid::new_v4();
        assert!(set.lock().insert(id));
        let g = LifecycleGuard {
            set: Arc::clone(&set),
            id,
        };
        assert!(!set.lock().insert(id));
        drop(g);
        assert!(set.lock().insert(id));
    }

    #[test]
    fn rbac_blocks_viewer_host_recon_and_controller_trim_restore() {
        let allowed_id = Uuid::new_v4();
        let viewer = sample_dev(LinkRole::Viewer, vec![allowed_id], false);
        for p in [
            "/api/v1/link/logs",
            "/api/v1/link/monitors",
            "/api/v1/host",
            "/api/v1/profiler",
            "/api/v1/images",
            "/api/v1/runtime/images",
            "/api/v1/bootstrap/status",
        ] {
            assert_eq!(
                check_link_device_http_auth(&viewer, &Method::GET, p)
                    .unwrap_err()
                    .0,
                StatusCode::FORBIDDEN,
                "viewer must be denied {p}"
            );
        }

        // Desktop-authorized viewer can inspect monitors
        let desktop_viewer = sample_dev(LinkRole::Viewer, vec![allowed_id], true);
        assert!(check_link_device_http_auth(
            &desktop_viewer,
            &Method::GET,
            "/api/v1/link/monitors"
        )
        .is_ok());

        // Controller cannot call /trim, /restore, /backup/restore, or /display-transport
        let ctrl = sample_dev(LinkRole::Controller, vec![allowed_id], false);
        for suffix in ["trim", "restore", "backup/restore", "display-transport"] {
            let route = format!("/api/v1/instances/{allowed_id}/{suffix}");
            assert_eq!(
                check_link_device_http_auth(&ctrl, &Method::POST, &route)
                    .unwrap_err()
                    .0,
                StatusCode::FORBIDDEN,
                "controller must be denied {route}"
            );
        }
    }

    #[test]
    fn instances_registry_fails_closed_on_corrupt_and_readonly_files() {
        let dir = std::env::temp_dir().join(format!("aether-reg-test-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let reg = dir.join("instances.json");
        let cfg = InstanceConfig::new("RegTest", "aetheros-16-gaming", 5554);

        // Save creates both instances.json and instances.json.bak
        save_instances_list(&reg, &[&cfg]).unwrap();
        assert!(reg.is_file());
        assert!(dir.join("instances.json.bak").is_file());
        let loaded = load_instances_fail_closed(&reg).unwrap();
        assert_eq!(loaded.len(), 1);

        // Read-only registry rejects writes deterministically without mutating disk
        let mut perms = fs::metadata(&reg).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&reg, perms).unwrap();
        let cfg2 = InstanceConfig::new("ShouldNotPersist", "aetheros-16-gaming", 5556);
        assert!(save_instances_list(&reg, &[&cfg, &cfg2]).is_err());
        let mut perms = fs::metadata(&reg).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        fs::set_permissions(&reg, perms).unwrap();
        assert_eq!(load_instances_fail_closed(&reg).unwrap().len(), 1);

        // Truncated JSON fails closed, preserves original, and creates quarantine copy
        let trunc = b"[{\"id\":\"truncated";
        fs::write(&reg, trunc).unwrap();
        assert!(load_instances_fail_closed(&reg).is_err());
        assert_eq!(fs::read(&reg).unwrap(), trunc);
        let quar_count = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt."))
            .count();
        assert!(quar_count >= 1, "must create quarantine copy on corruption");

        // Binary garbage also fails closed
        fs::write(&reg, b"\x00\xff\xfe\x89PNG\r\nCORRUPT").unwrap();
        assert!(load_instances_fail_closed(&reg).is_err());

        // P2-5: Duplicate instance UUID in instances.json fails closed instead of silently dropping earlier entry
        let dup_json = serde_json::to_string_pretty(&vec![&cfg, &cfg]).unwrap();
        fs::write(&reg, dup_json).unwrap();
        assert!(load_instances_fail_closed(&reg).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rbac_rejects_encoded_instance_segments_and_restore_from_paired_admin() {
        let allowed_id = Uuid::new_v4();
        let other_id = Uuid::new_v4();
        let scoped_admin = sample_dev(LinkRole::Admin, vec![allowed_id], false);
        let unscoped_admin = sample_dev(LinkRole::Admin, vec![], false);

        // P1-1: Percent-encoded UUID segment MUST be rejected fail-closed instead of bypassing allowed_instances
        let encoded_other = format!(
            "/api/v1/instances/%3{}%30/screen.png",
            &other_id.to_string()[2..]
        );
        assert_eq!(
            check_link_device_http_auth(&scoped_admin, &Method::GET, &encoded_other)
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            check_link_device_http_auth(
                &scoped_admin,
                &Method::GET,
                "/api/v1/instances/not-a-uuid/screen.png"
            )
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );

        // P0-3: Even an unscoped paired Admin is denied /restore and /backup/restore (HostAdmin only)
        for suffix in ["restore", "backup/restore"] {
            let route = format!("/api/v1/instances/{allowed_id}/{suffix}");
            assert_eq!(
                check_link_device_http_auth(&unscoped_admin, &Method::POST, &route)
                    .unwrap_err()
                    .0,
                StatusCode::FORBIDDEN
            );
        }
    }

    #[test]
    fn verify_principal_instances_and_owner_token_and_multitouch_batching() {
        let owned = Uuid::new_v4();
        let other = Uuid::new_v4();
        assert!(verify_principal_instances(&AuthPrincipal::HostAdmin, &[owned, other]).is_ok());
        let scoped = AuthPrincipal::LinkDevice(sample_dev(LinkRole::Controller, vec![owned], true));
        assert!(verify_principal_instances(&scoped, &[owned]).is_ok());
        assert_eq!(
            verify_principal_instances(&scoped, &[owned, other])
                .unwrap_err()
                .0,
            StatusCode::FORBIDDEN
        );

        let tmp = std::env::temp_dir().join(format!("aetherdroid-tok-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();
        let tok_path = tmp.join("agent.token");
        write_owner_only_token(&tok_path, "tok_first_secret_1234567890").unwrap();
        assert_eq!(
            fs::read_to_string(&tok_path).unwrap(),
            "tok_first_secret_1234567890"
        );
        write_owner_only_token(&tok_path, "tok_rotated_secret_0987654321").unwrap();
        assert_eq!(
            fs::read_to_string(&tok_path).unwrap(),
            "tok_rotated_secret_0987654321"
        );
        let _ = fs::remove_dir_all(&tmp);

        let pts = vec![
            TouchPointInput {
                pointer_id: Some(1),
                x: 100,
                y: 200,
                action: Some("down".into()),
                pressure: Some(1024),
            },
            TouchPointInput {
                pointer_id: Some(1),
                x: 100,
                y: 200,
                action: Some("up".into()),
                pressure: Some(0),
            },
        ];
        assert_eq!(split_grpc_touch_batches(&pts).len(), 2);
    }

    #[test]
    fn remote_bind_keeps_plaintext_http_loopback_only_and_requires_tls() {
        // Default loopback bind: HTTP on loopback, no TLS unless requested
        let local = resolve_listener_bindings("127.0.0.1", 47290, None, false, false).unwrap();
        assert!(local.http_loopback_only);
        assert!(local.tls_loopback_only);
        assert_eq!(local.http_addr.to_string(), "127.0.0.1:47290");
        assert!(local.tls_addr.is_none());

        // Remote bind: plaintext HTTP MUST stay pinned to 127.0.0.1 while HTTPS binds to 0.0.0.0:47291!
        let remote = resolve_listener_bindings("0.0.0.0", 47290, None, true, false).unwrap();
        assert_eq!(remote.http_addr.to_string(), "127.0.0.1:47290");
        assert_eq!(remote.tls_addr.unwrap().to_string(), "0.0.0.0:47291");
        assert!(remote.http_loopback_only);
        assert!(!remote.tls_loopback_only);
        assert!(remote.remote_tls_required);

        // Disabling TLS on remote bind MUST fail closed unless --allow-insecure-remote-http is set
        assert!(resolve_listener_bindings("0.0.0.0", 47290, Some(0), true, false).is_err());

        // Explicit insecure opt-in permits plaintext remote bind and accurately reports http_loopback_only=false
        let insecure = resolve_listener_bindings("0.0.0.0", 47290, Some(0), true, true).unwrap();
        assert_eq!(insecure.http_addr.to_string(), "0.0.0.0:47290");
        assert!(!insecure.http_loopback_only);
        assert!(!insecure.remote_tls_required);
    }
}
