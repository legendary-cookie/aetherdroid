//! Integrated v0.9.0 parallel workstream API handlers for `aetherdroidd`:
//! - Runtime capability discovery (`/api/v1/capabilities`)
//! - Multi-version Android 9–16 catalog, offline import, launch validation, APK ABI audit
//! - AndroidBox/QtScrcpy keymap import & genre templates
//! - Persistent gRPC resolution-scaled multi-instance sync & emergency release
//! - Live visual macro playback (`MacroPlayer` over SHM v2 + gRPC) & cancellation
//! - Opt-in Aether Agent host-admin toggle & scoped token provisioning
//! - AetherLink v2 anti-SSRF relay allowlist & binary/JSON gamepad transport

use crate::runtime_adapter::DaemonRuntimeAdapter;
use crate::{verify_principal_instances, write_owner_only_token, AuthPrincipal, DaemonState};
use aetherdroid_agent::{AgentScope, AgentTokenGrant};
use aetherdroid_backend::{aether_os_image_catalog, official_sdk_image_catalog, BackendProbe};
use aetherdroid_catalog::{inspect_apk_file, ImageCatalogManager};
use aetherdroid_contracts::{InputCommand, MultiTouchPoint, RuntimeCapabilities, TouchPhase};
use aetherdroid_gaming::{
    FollowerTarget, GenreTemplate, KeymapLayout, MacroPlayer, MacroRunConfig, SyncInputBroadcaster,
    VisualMacro,
};
use aetherdroid_link::streaming::BinaryGamepadPacket;
use aetherdroid_redroid::ReDroidBackend;
use axum::{
    extract::{Path as AxumPath, State},
    http::StatusCode,
    Extension, Json,
};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use uuid::Uuid;

pub async fn capabilities_handler(
    State(state): State<Arc<DaemonState>>,
) -> Json<serde_json::Value> {
    let probe = BackendProbe::detect();
    let redroid_probe = ReDroidBackend::probe_host();
    let agent_enabled = state
        .agent_coordinator
        .read()
        .as_ref()
        .is_some_and(|c| c.is_enabled());
    let agent_stopped = state
        .agent_coordinator
        .read()
        .as_ref()
        .is_some_and(|c| c.emergency_stop_active());
    Json(serde_json::json!({
        "aether_runtime": {
            "available": probe.aether_runtime.is_some(),
            "aether_os_installed": probe.aether_os_installed,
            "capabilities": RuntimeCapabilities::aether_runtime_default(),
        },
        "sdk_compatibility": {
            "available": probe.aosp_emulator_path.is_some(),
            "capabilities": RuntimeCapabilities::sdk_compatibility_default(),
        },
        "redroid_container": {
            "experimental": true,
            "disabled_by_default": true,
            "capabilities": RuntimeCapabilities::redroid_container_default(),
            "host_probe": redroid_probe,
        },
        "agent": {
            "enabled": agent_enabled,
            "disabled_by_default": true,
            "emergency_stop_active": agent_stopped,
            "base_path": "/agent/v1",
        }
    }))
}

pub async fn list_catalog_handler(
    State(state): State<Arc<DaemonState>>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let probe = BackendProbe::detect();
    let installed_aetheros: Vec<String> =
        aether_os_image_catalog(probe.aether_runtime.as_ref().map(|r| r.root_dir.as_path()))
            .into_iter()
            .filter(|i| i.installed)
            .map(|i| i.id)
            .collect();
    let sdk_catalog = official_sdk_image_catalog(probe.aosp_sdk_root.as_deref());
    let installed_sdk_pkgs: Vec<String> = sdk_catalog
        .iter()
        .filter(|i| i.installed)
        .map(|i| i.sdk_package.clone())
        .collect();
    let downloadable_sdk_pkgs: Vec<String> =
        sdk_catalog.iter().map(|i| i.sdk_package.clone()).collect();

    let views = state
        .catalog
        .lock()
        .live_catalog_views(
            &installed_aetheros,
            &installed_sdk_pkgs,
            &downloadable_sdk_pkgs,
        )
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::json!({ "entries": views })))
}

#[derive(Deserialize)]
pub struct CatalogImportReq {
    pub id: String,
    pub zip_path: PathBuf,
    pub expected_sha256: Option<String>,
}

pub async fn import_catalog_zip_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<CatalogImportReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let active_ids: Vec<String> = state
        .instances
        .read()
        .values()
        .map(|i| i.image_id.clone())
        .collect();
    let st = state.clone();
    let id = req.id.clone();
    let res = tokio::task::spawn_blocking(move || {
        st.catalog.lock().import_offline_zip_checked(
            &req.id,
            &req.zip_path,
            req.expected_sha256.as_deref(),
            &active_ids,
        )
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
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    state
        .audit
        .record("api", "catalog_import", &id, true, &res.verified_sha256);
    Ok(Json(serde_json::to_value(res).unwrap()))
}

pub async fn remove_catalog_image_handler(
    State(state): State<Arc<DaemonState>>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let active_ids: Vec<String> = state
        .instances
        .read()
        .values()
        .map(|i| i.image_id.clone())
        .collect();
    state
        .catalog
        .lock()
        .remove_installed(&id, &active_ids)
        .map_err(|e| {
            (
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    state
        .audit
        .record("api", "catalog_remove", &id, true, "removed");
    Ok(Json(serde_json::json!({ "removed": true, "id": id })))
}

#[derive(Deserialize)]
pub struct ValidateLaunchReq {
    pub manifest_id: String,
    pub backend_id: String,
    pub requested_ram_mb: u32,
}

pub async fn validate_catalog_launch_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<ValidateLaunchReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let host = aetherdroid_governor::HostResources::probe();
    let res = state
        .catalog
        .lock()
        .validate_launch(
            &req.manifest_id,
            &req.backend_id,
            req.requested_ram_mb,
            host.available_ram_mb,
        )
        .map_err(|e| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(serde_json::to_value(res).unwrap()))
}

#[derive(Deserialize)]
pub struct InspectApkReq {
    pub path: PathBuf,
}

pub async fn inspect_apk_handler(
    Json(req): Json<InspectApkReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let report = tokio::task::spawn_blocking(move || inspect_apk_file(&req.path))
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
    Ok(Json(serde_json::to_value(report).unwrap()))
}

pub async fn keymap_templates_handler() -> Json<serde_json::Value> {
    let templates = vec![
        KeymapLayout::from_template(GenreTemplate::Shooter),
        KeymapLayout::from_template(GenreTemplate::Moba),
        KeymapLayout::from_template(GenreTemplate::RacingTilt),
        KeymapLayout::from_template(GenreTemplate::ActionPlatformer),
        KeymapLayout::from_template(GenreTemplate::EndlessRunner),
    ];
    Json(serde_json::json!({ "templates": templates }))
}

#[derive(Deserialize)]
pub struct ImportKeymapReq {
    /// "androidbox" | "qtscrcpy" | "aetherdroid"
    pub format: String,
    pub name: String,
    pub json_body: String,
}

pub async fn import_keymap_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<ImportKeymapReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let mut layout = match req.format.to_ascii_lowercase().as_str() {
        "androidbox" => KeymapLayout::import_androidbox_json(&req.json_body)
            .map_err(|e| e.to_string()),
        "qtscrcpy" => KeymapLayout::import_qtscrcpy_json(&req.name, &req.json_body)
            .map_err(|e| e.to_string()),
        "aetherdroid" => serde_json::from_str::<KeymapLayout>(&req.json_body)
            .map_err(|e| e.to_string()),
        other => {
            return Err((
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("unsupported keymap format `{other}` (use androidbox, qtscrcpy, or aetherdroid)")
                })),
            ));
        }
    }
    .map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": e })),
        )
    })?;
    if !req.name.trim().is_empty() {
        layout.name = req.name.trim().to_string();
    }

    let legacy = layout.to_legacy_profile();
    {
        let mut guard = state.keymaps.write();
        guard.retain(|p| p.name != legacy.name);
        guard.push(legacy.clone());
    }
    Ok(Json(serde_json::json!({
        "imported": true,
        "layout": layout,
        "legacy_profile": legacy,
    })))
}

#[derive(Deserialize)]
pub struct SyncBatchReq {
    pub leader_id: Uuid,
    pub follower_ids: Vec<Uuid>,
    #[serde(default)]
    pub paused_followers: Vec<Uuid>,
    pub command: InputCommand,
}

pub async fn sync_batch_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<SyncBatchReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let mut all_targets = Vec::with_capacity(1 + req.follower_ids.len());
    all_targets.push(req.leader_id);
    all_targets.extend_from_slice(&req.follower_ids);
    verify_principal_instances(&principal, &all_targets)?;
    let (lw, lh, followers) = {
        let map = state.instances.read();
        let (lw, lh) = map
            .get(&req.leader_id)
            .map(|c| (c.display.width, c.display.height))
            .ok_or_else(|| {
                (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({ "error": "leader instance not found" })),
                )
            })?;
        let mut flist = Vec::new();
        for fid in &req.follower_ids {
            if let Some(cfg) = map.get(fid) {
                flist.push(FollowerTarget {
                    instance_id: *fid,
                    width: cfg.display.width,
                    height: cfg.display.height,
                    paused: req.paused_followers.contains(fid),
                });
            }
        }
        (lw, lh, flist)
    };

    let rt_handle = tokio::runtime::Handle::current();
    let adapter = DaemonRuntimeAdapter::new(state.clone(), rt_handle);
    let report = tokio::task::spawn_blocking(move || {
        let mut broadcaster = SyncInputBroadcaster::new(req.leader_id, lw, lh);
        for f in followers {
            broadcaster.add_follower(f);
        }
        broadcaster.broadcast(&adapter, &req.command)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;

    Ok(Json(serde_json::to_value(report).unwrap()))
}

#[derive(Deserialize)]
pub struct SyncReleaseReq {
    pub leader_id: Uuid,
    pub follower_ids: Vec<Uuid>,
}

pub async fn sync_release_all_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    Json(req): Json<SyncReleaseReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let mut all_targets = Vec::with_capacity(1 + req.follower_ids.len());
    all_targets.push(req.leader_id);
    all_targets.extend_from_slice(&req.follower_ids);
    verify_principal_instances(&principal, &all_targets)?;
    let (lw, lh, followers) = {
        let map = state.instances.read();
        let (lw, lh) = map
            .get(&req.leader_id)
            .map(|c| (c.display.width, c.display.height))
            .unwrap_or((1280, 720));
        let flist: Vec<FollowerTarget> = req
            .follower_ids
            .iter()
            .map(|fid| {
                let (w, h) = map
                    .get(fid)
                    .map(|c| (c.display.width, c.display.height))
                    .unwrap_or((1280, 720));
                FollowerTarget {
                    instance_id: *fid,
                    width: w,
                    height: h,
                    paused: false,
                }
            })
            .collect();
        (lw, lh, flist)
    };
    let rt_handle = tokio::runtime::Handle::current();
    let adapter = DaemonRuntimeAdapter::new(state.clone(), rt_handle);
    let report = tokio::task::spawn_blocking(move || {
        let mut broadcaster = SyncInputBroadcaster::new(req.leader_id, lw, lh);
        for f in followers {
            broadcaster.add_follower(f);
        }
        broadcaster.release_all_instances(&adapter)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
    })?;
    Ok(Json(serde_json::to_value(report).unwrap()))
}

pub async fn list_visual_macros_handler(
    State(state): State<Arc<DaemonState>>,
) -> Json<Vec<VisualMacro>> {
    Json(state.visual_macros.read().clone())
}

pub async fn save_visual_macro_handler(
    State(state): State<Arc<DaemonState>>,
    Json(mac): Json<VisualMacro>,
) -> Json<VisualMacro> {
    let mut guard = state.visual_macros.write();
    guard.retain(|m| m.name != mac.name);
    guard.push(mac.clone());
    Json(mac)
}

#[derive(Deserialize)]
pub struct RunVisualMacroReq {
    pub instance_id: Uuid,
    pub speed: Option<f32>,
    pub repeat_count: Option<u32>,
    pub gap_ms: Option<u64>,
    pub max_actions: Option<usize>,
}

pub async fn run_visual_macro_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(macro_name): AxumPath<String>,
    Json(req): Json<RunVisualMacroReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    verify_principal_instances(&principal, &[req.instance_id])?;

    let mut mac = state
        .visual_macros
        .read()
        .iter()
        .find(|m| m.name == macro_name)
        .cloned()
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "visual macro not found" })),
            )
        })?;
    if let Some(s) = req.speed {
        mac.speed = s.clamp(0.1, 4.0);
    }
    if let Some(l) = req.repeat_count {
        mac.loops = l.clamp(1, 500);
    }
    if let Some(g) = req.gap_ms {
        mac.gap_ms = g.min(60_000);
    }

    // Atomically reject overlapping runs of the same macro name so stop flags never collide (P1-03).
    let stop_flag = Arc::new(AtomicBool::new(false));
    {
        let mut stops = state.macro_stops.write();
        if stops.contains_key(&macro_name) {
            return Err((
                StatusCode::CONFLICT,
                Json(
                    serde_json::json!({ "error": format!("visual macro `{macro_name}` is already running") }),
                ),
            ));
        }
        stops.insert(macro_name.clone(), (req.instance_id, stop_flag.clone()));
    }

    let cfg = MacroRunConfig {
        max_total_steps: req.max_actions.unwrap_or(2_000).clamp(1, 20_000),
        skip_sleeps: false,
    };
    let rt_handle = tokio::runtime::Handle::current();
    let adapter =
        DaemonRuntimeAdapter::with_cancel_flag(state.clone(), rt_handle, stop_flag.clone());
    let st_cleanup = state.clone();
    let name_cleanup = macro_name.clone();
    let flag_cleanup = stop_flag.clone();
    let report = tokio::task::spawn_blocking(move || {
        let mut player = MacroPlayer::new(&adapter, &adapter, stop_flag);
        let res = player.run(req.instance_id, &mac, &cfg);
        let mut stops = st_cleanup.macro_stops.write();
        if stops
            .get(&name_cleanup)
            .is_some_and(|(_, cur)| Arc::ptr_eq(cur, &flag_cleanup))
        {
            stops.remove(&name_cleanup);
        }
        res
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

    Ok(Json(serde_json::to_value(report).unwrap()))
}

pub async fn stop_visual_macro_handler(
    State(state): State<Arc<DaemonState>>,
    Extension(principal): Extension<AuthPrincipal>,
    AxumPath(macro_name): AxumPath<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let target = state
        .macro_stops
        .read()
        .get(&macro_name)
        .map(|(tid, flag)| (*tid, flag.clone()));
    let stopped = if let Some((target_id, flag)) = target {
        verify_principal_instances(&principal, &[target_id])?;
        flag.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
    Ok(Json(
        serde_json::json!({ "stopped": stopped, "macro_name": macro_name }),
    ))
}

// --- Opt-In Aether Agent Host-Admin Control ---

pub async fn agent_get_config_handler(
    State(state): State<Arc<DaemonState>>,
) -> Json<serde_json::Value> {
    let token_path = state.config.read().data_dir.join("agent.token");
    let coord = state.agent_coordinator.read();
    let (enabled, emergency_stop_active) = coord
        .as_ref()
        .map(|c| (c.is_enabled(), c.emergency_stop_active()))
        .unwrap_or((false, false));
    Json(serde_json::json!({
        "enabled": enabled,
        "disabled_by_default": true,
        "emergency_stop_active": emergency_stop_active,
        "token_file": if token_path.is_file() { Some(token_path) } else { None },
        "base_path": "/agent/v1",
    }))
}

#[derive(Deserialize)]
pub struct AgentConfigReq {
    pub enabled: bool,
    pub emergency_stop: Option<bool>,
}

pub async fn agent_set_config_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<AgentConfigReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let coord = state.agent_coordinator.read().clone().ok_or_else(|| {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "agent coordinator not initialized" })),
        )
    })?;

    let token_path = state.config.read().data_dir.join("agent.token");
    if req.enabled {
        // Rotate & replace credential atomically with owner-only permissions on enable (P1-01).
        let raw_bytes: [u8; 32] = rand::random();
        let raw_tok = format!("aether_agent_{}", hex::encode(raw_bytes));
        write_owner_only_token(&token_path, &raw_tok).map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("failed to persist owner-only agent token: {e}") })),
            )
        })?;
        let grant = AgentTokenGrant::from_raw_token(
            "local-owner-admin",
            &raw_tok,
            [
                AgentScope::Observe,
                AgentScope::Input,
                AgentScope::AppManage,
                AgentScope::AutomationRun,
                AgentScope::Admin,
            ],
            vec![],
        );
        coord.replace_token(&raw_tok, grant);
        coord.set_enabled(true);
    } else {
        coord.set_enabled(false);
        let _ = std::fs::remove_file(&token_path);
    }

    if let Some(stop) = req.emergency_stop {
        let admin_grant = AgentTokenGrant::from_raw_token(
            "daemon-host-admin",
            "internal_host_admin_action",
            [AgentScope::Admin],
            vec![],
        );
        let res = if stop {
            coord.trigger_emergency_stop(&admin_grant, None).await
        } else {
            coord.reset_emergency_stop(&admin_grant)
        };
        if let Err(err) = res {
            return Err((
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({
                    "error": format!("emergency stop operation failed: {err}"),
                    "emergency_stop_active": coord.emergency_stop_active(),
                })),
            ));
        }
    }

    state.audit.record(
        "api",
        "agent_config",
        "aether_agent",
        true,
        &format!("enabled={}", req.enabled),
    );
    Ok(Json(serde_json::json!({
        "enabled": coord.is_enabled(),
        "emergency_stop_active": coord.emergency_stop_active(),
        "token_file": if token_path.is_file() { Some(token_path) } else { None },
    })))
}

// --- AetherLink v2 Relay Allowlist & Binary Gamepad Endpoint ---

#[derive(Deserialize)]
pub struct RelayRegisterReq {
    pub endpoint: String,
}

pub async fn link_list_relays_handler(
    State(state): State<Arc<DaemonState>>,
) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "relays": state.link.active_relays(),
        "ssrf_guard": "public_literal_ip_only",
    }))
}

pub async fn link_register_relay_handler(
    State(state): State<Arc<DaemonState>>,
    Json(req): Json<RelayRegisterReq>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    if !state.link.register_relay(&req.endpoint) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "relay rejected by anti-SSRF guard (requires globally routable public literal IP:port)"
            })),
        ));
    }
    Ok(Json(serde_json::json!({
        "registered": true,
        "endpoint": req.endpoint.trim(),
        "relays": state.link.active_relays(),
    })))
}

pub async fn instance_gamepad_handler(
    State(state): State<Arc<DaemonState>>,
    axum::Extension(principal): axum::Extension<crate::AuthPrincipal>,
    AxumPath(id): AxumPath<Uuid>,
    Json(pkt): Json<BinaryGamepadPacket>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    crate::verify_principal_instances(&principal, &[id])?;
    let (w, h) = state
        .instances
        .read()
        .get(&id)
        .map(|c| (c.display.width as f32, c.display.height as f32))
        .ok_or_else(|| {
            (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({ "error": "instance not found" })),
            )
        })?;

    // Acquire per-instance input_lock BEFORE computing/mutating gamepad_slots AND hold across
    // delivery so releases and concurrent manual touches never interleave or leave stale slots (P1-02).
    let input_lock = state.input_lock(id);
    let _input_guard = input_lock.lock().await;

    let points = {
        let mut all_slots = state.gamepad_slots.lock();
        let active = all_slots.entry(id).or_default();
        compute_gamepad_touch_points(active, &pkt, w, h)
    };

    if points.is_empty() {
        return Ok(Json(serde_json::json!({
            "ok": true,
            "sequence": pkt.sequence,
            "controller_id": pkt.controller_id,
        })));
    }

    let rt_handle = tokio::runtime::Handle::current();
    let adapter = DaemonRuntimeAdapter::new(state.clone(), rt_handle);
    adapter
        .send_input_locked(id, InputCommand::TouchBatch { points })
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
        })?;

    Ok(Json(serde_json::json!({
        "ok": true,
        "sequence": pkt.sequence,
        "controller_id": pkt.controller_id,
    })))
}

/// Pure gamepad-to-multitouch translator reserving pointer slots `6..=9` exclusively for
/// gamepad virtual touches and emitting `Up` ONLY on active-to-inactive transitions (P1-06).
pub(crate) fn compute_gamepad_touch_points(
    active: &mut crate::GamepadSlotTable,
    pkt: &BinaryGamepadPacket,
    w: f32,
    h: f32,
) -> Vec<MultiTouchPoint> {
    const GP_SLOT_MIN: u8 = 6;
    const GP_SLOT_MAX: u8 = 9;

    let mut desired: Vec<(u8, i32, i32)> = Vec::new();
    let lx = (pkt.lx as f32 / 32767.0).clamp(-1.0, 1.0);
    let ly = (pkt.ly as f32 / 32767.0).clamp(-1.0, 1.0);
    if lx.hypot(ly) > 0.15 {
        let cx = ((0.16 + lx * 0.08).clamp(0.02, 0.98) * w).round() as i32;
        let cy = ((0.74 - ly * 0.12).clamp(0.02, 0.98) * h).round() as i32;
        desired.push((1, cx, cy));
    }

    let rx = (pkt.rx as f32 / 32767.0).clamp(-1.0, 1.0);
    let ry = (pkt.ry as f32 / 32767.0).clamp(-1.0, 1.0);
    if rx.hypot(ry) > 0.15 {
        let cx = ((0.64 + rx * 0.10).clamp(0.02, 0.98) * w).round() as i32;
        let cy = ((0.48 - ry * 0.14).clamp(0.02, 0.98) * h).round() as i32;
        desired.push((2, cx, cy));
    }

    let btn_specs: &[(u16, u8, f32, f32)] = &[
        (0x1000, 3, 0.84, 0.78),
        (0x2000, 4, 0.91, 0.68),
        (0x4000, 5, 0.77, 0.68),
        (0x8000, 6, 0.84, 0.58),
    ];
    for &(mask, ctrl_id, nx, ny) in btn_specs {
        if (pkt.buttons & mask) != 0 {
            desired.push((ctrl_id, (nx * w) as i32, (ny * h) as i32));
        }
    }

    for &(val, ctrl_id, nx, ny) in &[
        (pkt.lt, 7u8, 0.18f32, 0.24f32),
        (pkt.rt, 8u8, 0.82f32, 0.24f32),
    ] {
        if val >= 40 {
            desired.push((ctrl_id, (nx * w) as i32, (ny * h) as i32));
        }
    }

    let mut points = Vec::new();
    let desired_ids: std::collections::BTreeSet<u8> =
        desired.iter().map(|(cid, _, _)| *cid).collect();
    let released: Vec<u8> = active
        .keys()
        .copied()
        .filter(|cid| !desired_ids.contains(cid))
        .collect();
    for cid in released {
        if let Some((slot, lx_prev, ly_prev)) = active.remove(&cid) {
            points.push(MultiTouchPoint {
                pointer_id: slot,
                x: lx_prev,
                y: ly_prev,
                pressure: 0,
                phase: TouchPhase::Up,
            });
        }
    }

    for (cid, cx, cy) in desired {
        if let Some(entry) = active.get_mut(&cid) {
            entry.1 = cx;
            entry.2 = cy;
            points.push(MultiTouchPoint {
                pointer_id: entry.0,
                x: cx,
                y: cy,
                pressure: 1024,
                phase: TouchPhase::Move,
            });
        } else {
            let used: std::collections::BTreeSet<u8> =
                active.values().map(|(slot, _, _)| *slot).collect();
            if let Some(free_slot) = (GP_SLOT_MIN..=GP_SLOT_MAX).find(|s| !used.contains(s)) {
                active.insert(cid, (free_slot, cx, cy));
                points.push(MultiTouchPoint {
                    pointer_id: free_slot,
                    x: cx,
                    y: cy,
                    pressure: 1024,
                    phase: TouchPhase::Down,
                });
            }
        }
    }
    points
}

pub fn init_catalog(data_dir: &std::path::Path) -> anyhow::Result<ImageCatalogManager> {
    Ok(ImageCatalogManager::new(data_dir.join("catalog"))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gamepad_slots_stay_in_6_to_9_and_emit_transition_only_up() {
        let mut slots = crate::GamepadSlotTable::new();
        let idle = BinaryGamepadPacket {
            sequence: 1,
            controller_id: 0,
            buttons: 0,
            lx: 0,
            ly: 0,
            rx: 0,
            ry: 0,
            lt: 0,
            rt: 0,
            client_ts_ms: 0,
        };
        // Neutral gamepad MUST NOT emit phantom Up events that could cancel keymap slots!
        assert!(compute_gamepad_touch_points(&mut slots, &idle, 1280.0, 720.0).is_empty());

        // Press Left Stick + Right Stick + A + RT simultaneously (4 controls -> slots 6..=9)
        let active_pkt = BinaryGamepadPacket {
            sequence: 2,
            controller_id: 0,
            buttons: 0x1000,
            lx: 20_000,
            ly: 0,
            rx: -18_000,
            ry: 8_000,
            lt: 0,
            rt: 45,
            client_ts_ms: 10,
        };
        let pts = compute_gamepad_touch_points(&mut slots, &active_pkt, 1280.0, 720.0);
        assert_eq!(pts.len(), 4);
        assert!(pts
            .iter()
            .all(|p| (6..=9).contains(&p.pointer_id) && p.phase == TouchPhase::Down));

        // Subtle trigger release 45 -> 35 releases ONLY RT's slot while keeping other 3 moving!
        let rel_rt = BinaryGamepadPacket {
            rt: 35,
            sequence: 3,
            ..active_pkt
        };
        let pts2 = compute_gamepad_touch_points(&mut slots, &rel_rt, 1280.0, 720.0);
        let ups: Vec<_> = pts2.iter().filter(|p| p.phase == TouchPhase::Up).collect();
        let moves: Vec<_> = pts2
            .iter()
            .filter(|p| p.phase == TouchPhase::Move)
            .collect();
        assert_eq!(ups.len(), 1);
        assert_eq!(moves.len(), 3);
        assert!((6..=9).contains(&ups[0].pointer_id));
    }

    #[test]
    fn sdk_image_installed_requires_system_img_not_source_properties() {
        let tmp = std::env::temp_dir().join(format!("aetherdroid-sdk-test-{}", Uuid::new_v4()));
        let img_dir = tmp
            .join("system-images")
            .join("android-34")
            .join("google_apis_playstore")
            .join("x86_64");
        std::fs::create_dir_all(&img_dir).unwrap();
        std::fs::write(img_dir.join("source.properties"), "Pkg.Revision=1\n").unwrap();

        let specs_incomplete = aetherdroid_backend::official_sdk_image_catalog(Some(&tmp));
        let a14_inc = specs_incomplete
            .iter()
            .find(|s| s.api_level == 34 && s.play_store_enabled)
            .expect("android 14 play store spec present");
        assert!(
            !a14_inc.installed,
            "source.properties alone must NOT mark SDK image installed (P1-08)"
        );

        std::fs::write(img_dir.join("system.img"), b"stub-img").unwrap();
        let specs_ready = aetherdroid_backend::official_sdk_image_catalog(Some(&tmp));
        let a14_ok = specs_ready
            .iter()
            .find(|s| s.api_level == 34 && s.play_store_enabled)
            .unwrap();
        assert!(a14_ok.installed);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
