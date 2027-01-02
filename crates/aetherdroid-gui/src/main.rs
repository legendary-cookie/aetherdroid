//! AetherDroid v1.0 — Native Pure-Rust Windows Desktop Application (Direction C Hybrid).
//! Built to MuMuPlayer + LDPlayer workflows with authentic Windows 11 DWM rounded chrome:
//!   1. Compact Device Manager (zero chip-soup, zero heavy row boxes, contextual batch bar, list & grid views)
//!   2. First-Class Android Image Manager (honest separation of AetherOS 16 vs SDK Compatibility)
//!   3. Independent Native OS Emulator Windows (customizable auto-hide toolbar, SHM v2 60 FPS)
//!   4. Viewport-Safe Fluent Modals & Progressive-Disclosure Gaming / Macro / Opt-In Aether Agent Tools

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod client;
mod components;
mod emulator_window;
mod icons;
mod lab_safety;
mod modals;
mod qa_fixture;
mod theme;
mod widgets;
mod win32_dwm;

use aetherdroid_core::{GraphicsBackend, InstanceState};
use client::{find_daemon_binary, list_local_apks, DaemonClient, InstanceView, LocalApk};
use components::{
    circle_action_button, context_menu_item, dialog_footer, dialog_header, empty_state,
    error_banner, filter_pill, fluent_checkbox, fluent_dropdown, fluent_search_field,
    fluent_slider_f32, fluent_text_field, loading_spinner, metadata_tag, numeric_stepper,
    primary_button, rail_nav_item, reconnect_banner, render_component_showcase, secondary_button,
    section_label, segmented_control, settings_group, settings_group_row, subtle_button, tab_strip,
    toggle_switch, warn_banner, ReconnectBannerAction, ShowcaseState,
};
use egui::{
    Color32, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, Vec2,
};
use emulator_window::{
    build_keymap_profile_payload, parse_keymap_profile_json, EmulatorAction, EmulatorWindowState,
    KeyPin, PinKind, STANDARD_GAMEPAD_BUTTONS,
};
use icons::{paint_icon, Icon};
use lab_safety::{
    backend_uses_host_gpu, short_sha, CoordinatorStatus, GraphicsExecutionMode, LabSafetySnapshot,
};
use modals::{
    create_payload_json, show_arrange_windows_modal, show_create_device_modal, show_delete_modal,
    show_device_settings_modal, show_global_settings_modal, update_config_json,
    ArrangeWindowsState, CreateDeviceState, DaemonDiagnostics, DeviceSettingsState, GlobalPrefs,
    GlobalTab, ModalAction,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::{apply_theme, install_native_fonts, palette, semibold_font, Palette, ThemeMode};
use widgets::{
    accent_btn, compact_checkbox, handle_frameless_resize, icon_ghost_btn, icon_square_btn,
    secondary_btn, win_control_btn,
};
use win32_dwm::apply_windows11_chrome;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SortBy {
    Name,
    Status,
    Memory,
}

impl SortBy {
    fn label(self) -> &'static str {
        match self {
            SortBy::Name => "Name",
            SortBy::Status => "Running first",
            SortBy::Memory => "Memory",
        }
    }

    fn next(self) -> Self {
        match self {
            SortBy::Name => SortBy::Status,
            SortBy::Status => SortBy::Memory,
            SortBy::Memory => SortBy::Name,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct PersistedUiState {
    width: f32,
    height: f32,
    pos_x: Option<f32>,
    pos_y: Option<f32>,
    grid_view: bool,
    sort_by: String,
    theme: String,
    #[serde(default = "default_accent_str")]
    accent: String,
    #[serde(default = "default_density_str")]
    density: String,
    #[serde(default = "default_font_scale")]
    font_scale: f32,
    #[serde(default)]
    reduced_motion: bool,
    #[serde(default = "default_batch_interval")]
    batch_interval_secs: u64,
    #[serde(default)]
    active_keymaps_by_package: BTreeMap<String, String>,
    #[serde(default)]
    deleted_keymap_names: BTreeSet<String>,
}

fn default_accent_str() -> String {
    "blue".into()
}
fn default_density_str() -> String {
    "compact".into()
}
fn default_font_scale() -> f32 {
    1.0
}
fn default_batch_interval() -> u64 {
    5
}

impl Default for PersistedUiState {
    fn default() -> Self {
        Self {
            width: 920.0,
            height: 620.0,
            pos_x: None,
            pos_y: None,
            grid_view: false,
            sort_by: "name".into(),
            theme: "dark".into(),
            accent: default_accent_str(),
            density: default_density_str(),
            font_scale: default_font_scale(),
            reduced_motion: false,
            batch_interval_secs: default_batch_interval(),
            active_keymaps_by_package: BTreeMap::new(),
            deleted_keymap_names: BTreeSet::new(),
        }
    }
}

/// Unified app state path inside `client::default_data_dir()` (eliminates split directories — DEF-UI-005).
fn ui_state_path() -> std::path::PathBuf {
    client::default_data_dir().join("ui_state.json")
}

fn load_ui_state() -> PersistedUiState {
    let primary = ui_state_path();
    if let Ok(txt) = std::fs::read_to_string(&primary) {
        if let Ok(st) = serde_json::from_str(&txt) {
            return st;
        }
    }
    if let Ok(la) = std::env::var("LOCALAPPDATA") {
        let legacy = std::path::PathBuf::from(la)
            .join("AetherDroid")
            .join("ui_state.json");
        if let Ok(txt) = std::fs::read_to_string(legacy) {
            if let Ok(st) = serde_json::from_str(&txt) {
                return st;
            }
        }
    }
    PersistedUiState::default()
}

fn save_ui_state(st: &PersistedUiState) {
    let path = ui_state_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(st) {
        let _ = std::fs::write(path, json);
    }
}

/// DEF-UI-003: Daemon `/api/v1/audit` returns `{"entries": [...]}` (with legacy array fallback).
pub(crate) fn parse_audit_entries(val: &Value) -> Vec<Value> {
    if let Some(arr) = val.get("entries").and_then(|v| v.as_array()) {
        return arr.clone();
    }
    val.as_array().cloned().unwrap_or_default()
}

/// DEF-UI-007: Daemon `/api/v1/instances/batch/stop` requires `{"ids": [...]}`.
pub(crate) fn build_batch_stop_payload(ids: &[String]) -> Value {
    json!({ "ids": ids })
}

/// DEF-UI-008: Daemon `InstallApkReq` requires `{"path": "..."}` (NOT `"apk_path"`).
pub(crate) fn build_install_apk_payload(path: &str) -> Value {
    json!({ "path": path })
}

/// DEF-UI-010: Daemon `/api/v1/link/pair` requires explicit `allowed_instances` for non-Admin roles.
pub(crate) fn build_pair_payload(
    role: &str,
    desktop_authorized: bool,
    allowed_instances: &[String],
) -> Value {
    json!({
        "role": role,
        "desktop_authorized": desktop_authorized,
        "allowed_instances": allowed_instances,
    })
}

/// Percent-encode a single URL path segment (RFC 3986 unreserved set) and reject empty or dot segments.
pub(crate) fn encode_path_segment(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Invalid name: must not be empty or a dot segment ('.' / '..')".into());
    }
    let mut out = String::with_capacity(trimmed.len());
    for b in trimmed.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(*b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    Ok(out)
}

/// Build a lossless strongly-typed `aetherdroid_gaming::VisualMacro` for `POST /api/v1/visual-macros`.
pub(crate) fn build_visual_macro_payload(
    name: &str,
    speed: f32,
    loops: u32,
    gap_ms: u64,
    actions: &[aetherdroid_gaming::MacroAction],
) -> aetherdroid_gaming::VisualMacro {
    aetherdroid_gaming::VisualMacro {
        name: name.trim().to_string(),
        speed: speed.clamp(0.1, 4.0),
        loops: loops.clamp(1, 500),
        gap_ms: gap_ms.min(60_000),
        actions: actions.to_vec(),
    }
}

/// Build `ImportKeymapReq` payload for `POST /api/v1/keymaps/import`.
pub(crate) fn build_import_keymap_payload(format: &str, name: &str, json_body: &str) -> Value {
    json!({
        "format": format,
        "name": name,
        "json_body": json_body,
    })
}

/// Build `AgentConfigReq` payload for `POST /api/v1/agent/config`.
pub(crate) fn build_agent_config_payload(enabled: bool, emergency_stop: Option<bool>) -> Value {
    match emergency_stop {
        Some(stop) => json!({ "enabled": enabled, "emergency_stop": stop }),
        None => json!({ "enabled": enabled }),
    }
}

/// Stepped exponential backoff schedule (in seconds) for automatic daemon reconnection.
pub(crate) fn reconnect_backoff_secs(attempt: u32) -> u64 {
    match attempt {
        0 | 1 => 1,
        2 => 2,
        3 => 4,
        4 => 8,
        5 => 15,
        _ => 30,
    }
}

/// Deterministic stable UUID derived from macro name so saving to `/api/v1/macros`
/// updates the existing `MacroScript` entry in place instead of duplicating it.
pub(crate) fn deterministic_macro_uuid(name: &str) -> uuid::Uuid {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for (i, b) in name.trim().as_bytes().iter().enumerate() {
        h1 ^= (*b as u64).wrapping_add(i as u64);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 ^= (*b as u64).rotate_left(((i * 7) % 64) as u32);
        h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&h1.to_be_bytes());
    bytes[8..].copy_from_slice(&h2.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes)
}

/// Convert a visual macro + playback parameters into a valid daemon `/api/v1/macros` `MacroScript` JSON payload.
pub(crate) fn build_macro_script_payload(
    name: &str,
    loops: u32,
    gap_ms: u64,
    speed: f32,
    actions: &[aetherdroid_gaming::MacroAction],
    width: u32,
    height: u32,
) -> Value {
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;
    let spd = speed.clamp(0.1, 4.0);
    let mut body: Vec<Value> = Vec::new();
    for act in actions {
        match act {
            aetherdroid_gaming::MacroAction::Tap { x_norm, y_norm } => {
                body.push(json!({
                    "op": "tap",
                    "x": (x_norm.clamp(0.0, 1.0) * w).round() as i32,
                    "y": (y_norm.clamp(0.0, 1.0) * h).round() as i32,
                }));
            }
            aetherdroid_gaming::MacroAction::Hold {
                x_norm,
                y_norm,
                duration_ms,
            } => {
                body.push(json!({
                    "op": "tap",
                    "x": (x_norm.clamp(0.0, 1.0) * w).round() as i32,
                    "y": (y_norm.clamp(0.0, 1.0) * h).round() as i32,
                }));
                let ms = ((*duration_ms as f32) / spd).round().max(10.0) as u64;
                body.push(json!({ "op": "wait_ms", "ms": ms }));
            }
            aetherdroid_gaming::MacroAction::Swipe {
                x1_norm,
                y1_norm,
                x2_norm,
                y2_norm,
                duration_ms,
            } => {
                let dur = ((*duration_ms as f32) / spd).round().max(40.0) as u32;
                body.push(json!({
                    "op": "swipe",
                    "x1": (x1_norm.clamp(0.0, 1.0) * w).round() as i32,
                    "y1": (y1_norm.clamp(0.0, 1.0) * h).round() as i32,
                    "x2": (x2_norm.clamp(0.0, 1.0) * w).round() as i32,
                    "y2": (y2_norm.clamp(0.0, 1.0) * h).round() as i32,
                    "duration_ms": dur,
                }));
            }
            aetherdroid_gaming::MacroAction::Key { keycode } => {
                body.push(json!({ "op": "key", "keycode": keycode }));
            }
            aetherdroid_gaming::MacroAction::WaitMs { ms } => {
                let scaled = ((*ms as f32) / spd).round().max(1.0) as u64;
                body.push(json!({ "op": "wait_ms", "ms": scaled }));
            }
            aetherdroid_gaming::MacroAction::IfAreaMatches { .. }
            | aetherdroid_gaming::MacroAction::RepeatUntilAreaMatches { .. }
            | aetherdroid_gaming::MacroAction::WaitForStill { .. } => {}
        }
    }

    let clamped_loops = loops.clamp(1, 500);
    let clamped_gap = gap_ms.min(60_000);
    let steps = if clamped_loops > 1 {
        if clamped_gap > 0 {
            body.push(json!({ "op": "wait_ms", "ms": clamped_gap }));
        }
        vec![json!({
            "op": "loop",
            "iterations": clamped_loops,
            "body": body,
        })]
    } else {
        body
    };

    let trimmed = name.trim();
    json!({
        "id": deterministic_macro_uuid(trimmed),
        "name": trimmed,
        "description": format!(
            "{} step(s) · {:.1}x · {} loop(s) · {} ms interval",
            actions.len(),
            spd,
            clamped_loops,
            clamped_gap
        ),
        "steps": steps,
    })
}

/// Convert a daemon `/api/v1/macros` `MacroScript` JSON entry into a playable `VisualMacro`.
pub(crate) fn macro_script_to_visual_macro(
    script: &Value,
    width: u32,
    height: u32,
) -> Option<aetherdroid_gaming::VisualMacro> {
    let name = script.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let steps = script.get("steps")?.as_array()?;
    let w = width.max(1) as f32;
    let h = height.max(1) as f32;

    let (loops, inner_steps) =
        if steps.len() == 1 && steps[0].get("op").and_then(|v| v.as_str()) == Some("loop") {
            let iters = steps[0]
                .get("iterations")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .clamp(1, 500) as u32;
            let body = steps[0]
                .get("body")
                .and_then(|v| v.as_array())
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            (iters, body)
        } else {
            (1u32, steps.as_slice())
        };

    let mut actions = Vec::new();
    for step in inner_steps {
        match step.get("op").and_then(|v| v.as_str()).unwrap_or("") {
            "tap" => {
                let x = step.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let y = step.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                actions.push(aetherdroid_gaming::MacroAction::Tap {
                    x_norm: (x / w).clamp(0.0, 1.0),
                    y_norm: (y / h).clamp(0.0, 1.0),
                });
            }
            "swipe" => {
                let x1 = step.get("x1").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let y1 = step.get("y1").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let x2 = step.get("x2").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let y2 = step.get("y2").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let dur = step
                    .get("duration_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(160) as u32;
                actions.push(aetherdroid_gaming::MacroAction::Swipe {
                    x1_norm: (x1 / w).clamp(0.0, 1.0),
                    y1_norm: (y1 / h).clamp(0.0, 1.0),
                    x2_norm: (x2 / w).clamp(0.0, 1.0),
                    y2_norm: (y2 / h).clamp(0.0, 1.0),
                    duration_ms: dur.max(40),
                });
            }
            "key" => {
                let kc = step.get("keycode").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                actions.push(aetherdroid_gaming::MacroAction::Key { keycode: kc });
            }
            "wait_ms" => {
                let ms = step.get("ms").and_then(|v| v.as_u64()).unwrap_or(100);
                actions.push(aetherdroid_gaming::MacroAction::WaitMs { ms });
            }
            _ => {}
        }
    }

    let mut gap_ms = 0u64;
    if loops > 1 && actions.len() > 1 {
        if let Some(aetherdroid_gaming::MacroAction::WaitMs { ms }) = actions.last() {
            gap_ms = *ms;
            actions.pop();
        }
    }

    Some(aetherdroid_gaming::VisualMacro {
        name: name.to_string(),
        speed: 1.0,
        loops,
        gap_ms,
        actions,
    })
}

/// Build exact daemon `SyncReleaseReq` payload for `POST /api/v1/instances/sync/release-all`.
pub(crate) fn build_sync_release_payload(leader_id: &str, follower_ids: &[String]) -> Value {
    json!({
        "leader_id": leader_id,
        "follower_ids": follower_ids,
    })
}

/// Build exact daemon `SyncBatchReq` payload for `POST /api/v1/instances/sync/batch`.
pub(crate) fn build_sync_batch_payload(
    leader_id: &str,
    follower_ids: &[String],
    command: &aetherdroid_contracts::InputCommand,
) -> Value {
    json!({
        "leader_id": leader_id,
        "follower_ids": follower_ids,
        "paused_followers": [],
        "command": command,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RailTab {
    Devices,
    Images,
    Remote,
    Tools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageSourceFilter {
    All,
    AetherOs,
    SdkCompat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolSubTab {
    MultiInstance,
    Keymapping,
    Macros,
    AetherAgent,
    Storage,
    Performance,
    Logs,
}

struct SharedState {
    daemon_online: bool,
    daemon_ever_connected: bool,
    daemon_last_error: Option<String>,
    daemon_retry_attempt: u32,
    daemon_next_retry_at: Option<Instant>,
    daemon_reconnecting: bool,
    daemon_last_connected_at: Option<Instant>,
    daemon_recovered_just_now: bool,
    instances: Vec<InstanceView>,
    host: Option<Value>,
    link_cfg: Option<Value>,
    link_devices: Vec<Value>,
    audit_logs: Vec<Value>,
    images: Vec<Value>,
    monitors: Vec<String>,
    hw_encoder: String,
    pairing_code: Option<String>,
    pairing_uri: Option<String>,
    thumbs: BTreeMap<String, ColorImage>,
    thumbs_dirty: BTreeSet<String>,
    desktop_frame: Option<ColorImage>,
    notifications: Vec<String>,
    toast: Option<(String, Instant)>,
    snapshots: BTreeMap<String, Vec<String>>,
    agent_cfg: Option<Value>,
    macros: Vec<Value>,
    visual_macros: Vec<aetherdroid_gaming::VisualMacro>,
    running_macros: BTreeSet<String>,
    keymaps: Vec<Value>,
    keymap_templates: Vec<Value>,
    installed_apps: BTreeMap<String, Vec<String>>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            daemon_online: false,
            daemon_ever_connected: false,
            daemon_last_error: None,
            daemon_retry_attempt: 0,
            daemon_next_retry_at: None,
            daemon_reconnecting: false,
            daemon_last_connected_at: None,
            daemon_recovered_just_now: false,
            instances: Vec::new(),
            host: None,
            link_cfg: None,
            link_devices: Vec::new(),
            audit_logs: Vec::new(),
            images: Vec::new(),
            monitors: vec!["Primary monitor".into()],
            hw_encoder: "auto".into(),
            pairing_code: None,
            pairing_uri: None,
            thumbs: BTreeMap::new(),
            thumbs_dirty: BTreeSet::new(),
            desktop_frame: None,
            notifications: Vec::new(),
            toast: None,
            snapshots: BTreeMap::new(),
            agent_cfg: None,
            macros: Vec::new(),
            visual_macros: Vec::new(),
            running_macros: BTreeSet::new(),
            keymaps: Vec::new(),
            keymap_templates: Vec::new(),
            installed_apps: BTreeMap::new(),
        }
    }
}

struct AetherApp {
    client: DaemonClient,
    shared: Arc<Mutex<SharedState>>,
    rail: RailTab,
    image_filter: ImageSourceFilter,
    tool_tab: ToolSubTab,
    grid_view: bool,
    sort_by: SortBy,
    search_open: bool,
    search_query: String,
    active_group: Option<String>,
    selected_ids: BTreeSet<String>,
    show_notifications: bool,
    inline_error: Option<String>,
    lab_safety: LabSafetySnapshot,
    last_safety_refresh: Instant,
    last_dwm_dark: Option<bool>,
    last_saved_ui: Instant,
    brand_tex: Option<TextureHandle>,
    thumb_tex: BTreeMap<String, TextureHandle>,
    desktop_tex: Option<TextureHandle>,
    local_apks: Vec<LocalApk>,
    // Independent native OS emulator windows
    open_emulators: BTreeMap<String, EmulatorWindowState>,
    qa_emu_solo: Option<EmulatorWindowState>,
    // Modals
    prefs: GlobalPrefs,
    global_modal_open: bool,
    global_tab: GlobalTab,
    create_modal: CreateDeviceState,
    device_modal: Option<DeviceSettingsState>,
    arrange_modal: ArrangeWindowsState,
    confirm_delete: Option<(String, String)>,
    rename_modal: Option<(String, String)>,
    group_modal: Option<(String, String)>,
    manage_groups_open: bool,
    // Gaming, Macros & Multi-Instance Synchronizer state (Agent 2 Phase 3 integrated)
    keymap_show_advanced: bool,
    active_keymaps_by_package: BTreeMap<String, String>,
    deleted_keymap_names: BTreeSet<String>,
    keymap_package_filter: String,
    keymap_edit_name: String,
    keymap_edit_package: String,
    keymap_edit_deadzone: f32,
    keymap_edit_sensitivity: f32,
    keymap_edit_vibration: bool,
    keymap_edit_pins: Vec<KeyPin>,
    keymap_edit_gamepad: BTreeMap<String, (f32, f32)>,
    keymap_add_gp_btn: String,
    macro_name: String,
    macro_actions: Vec<aetherdroid_gaming::MacroAction>,
    macro_speed: f32,
    macro_loops: u32,
    macro_gap_ms: u64,
    macro_target_instance: Option<String>,
    macro_add_keycode: u32,
    sync_master: Option<String>,
    sync_followers: BTreeSet<String>,
    sync_paused: bool,
    // Explicit per-device pairing scope for AetherLink (DEF-UI-010)
    pair_allowed_instances: BTreeSet<String>,
    pair_scope_customized: bool,
    // Opt-in Aether Agent state (strictly disabled by default)
    agent_enabled: bool,
    // Auto-open flags for QA / shortcuts
    auto_open_emu: Option<String>,
    auto_open_done: bool,
    qa_fixture_mode: bool,
    qa_screenshot_path: Option<String>,
    qa_frame_count: u32,
    // Standalone QA Component Showcase (`--component-showcase` CLI flag ONLY)
    showcase_mode: bool,
    showcase_state: ShowcaseState,
    // Active background SDK image download ID
    installing_image: Arc<Mutex<Option<String>>>,
    // Strictly ordered FIFO input queue (never drops release/touch-up events — P1-02!)
    input_tx: std::sync::mpsc::Sender<(String, Option<Value>)>,
    // Immediate wakeup channel for manual "Reconnect" action in the daemon poller
    reconnect_tx: std::sync::mpsc::Sender<()>,
    // Atomic UI-side in-flight VM launch/restart reservations `(backend, timestamp, was_online)`
    // so rapid clicks cannot exceed GPU limits or fire duplicate restarts before daemon poll refreshes (P1-01).
    pending_starts: BTreeMap<String, (GraphicsBackend, Instant, bool)>,
}

fn is_guarded_lifecycle_endpoint(path: &str) -> bool {
    path.ends_with("/start")
        || path.ends_with("/restart")
        || path.ends_with("/stop")
        || path.ends_with("/batch/start")
        || path.ends_with("/batch/restart")
        || path.ends_with("/batch/stop")
        || path.ends_with("/snapshot")
        || path.ends_with("/snapshot/restore")
        || path.ends_with("/restore")
        || path.ends_with("/backup/restore")
        || path.ends_with("/quickboot/reset")
        || path.contains("/whpx/")
}

fn daemon_port_from_base_url(base_url: &str) -> u16 {
    base_url
        .rsplit(':')
        .next()
        .and_then(|p| p.parse::<u16>().ok())
        .unwrap_or(47290)
}

impl AetherApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_native_fonts(&cc.egui_ctx);
        let args: Vec<String> = std::env::args().collect();
        let showcase_mode = args.iter().any(|a| a == "--component-showcase");
        // P2-03: Fail closed for ANY `--qa-fixture` flag (including trailing/malformed invocations)
        // so offline QA fixture launches NEVER fall through to `connect_or_autostart()`.
        let is_qa_fixture_launch = args
            .iter()
            .any(|a| a == "--qa-fixture" || a.starts_with("--qa-fixture="));
        let client = if is_qa_fixture_launch || showcase_mode {
            DaemonClient::offline_stub()
        } else {
            DaemonClient::connect_or_autostart()
        };
        let shared = Arc::new(Mutex::new(SharedState::default()));

        // Parse optional launch flags (--theme light | --modal create|settings|arrange | --tab tools | --open-emulator <name>)
        let saved_ui = load_ui_state();
        let mut prefs = GlobalPrefs {
            theme: match saved_ui.theme.as_str() {
                "light" => ThemeMode::Light,
                "system" => ThemeMode::System,
                "hc" => ThemeMode::HighContrast,
                _ => ThemeMode::Dark,
            },
            accent: match saved_ui.accent.as_str() {
                "indigo" => theme::AccentChoice::Indigo,
                "emerald" => theme::AccentChoice::Emerald,
                "amber" => theme::AccentChoice::Amber,
                "rose" => theme::AccentChoice::Rose,
                _ => theme::AccentChoice::AetherBlue,
            },
            density: if saved_ui.density == "comfortable" {
                theme::Density::Comfortable
            } else {
                theme::Density::Compact
            },
            font_scale: saved_ui.font_scale.clamp(0.85, 1.35),
            reduced_motion: saved_ui.reduced_motion,
            batch_interval_secs: saved_ui.batch_interval_secs.clamp(1, 30),
            ..Default::default()
        };
        let sort_by = match saved_ui.sort_by.as_str() {
            "status" => SortBy::Status,
            "memory" => SortBy::Memory,
            _ => SortBy::Name,
        };
        let grid_view = saved_ui.grid_view;
        let mut create_modal = CreateDeviceState::default();
        let mut arrange_modal = ArrangeWindowsState::default();
        let mut rail = RailTab::Devices;
        let mut tool_tab = ToolSubTab::MultiInstance;
        let mut auto_open_emu = None;
        let mut open_settings_first = false;

        let mut qa_fixture_arg: Option<String> = None;
        let mut qa_screenshot_path: Option<String> = None;
        let mut dpi_override: Option<f32> = None;
        let mut grid_view = grid_view;
        let lab_safety = LabSafetySnapshot::inspect(find_daemon_binary().as_deref());
        if lab_safety.graphics_mode == GraphicsExecutionMode::SafeSoftwareQa {
            create_modal.graphics = "swift_shader".into();
        }
        let mut inline_error: Option<String> = if is_qa_fixture_launch || showcase_mode {
            None
        } else {
            client.autostart_block_reason.clone()
        };
        for w in args.windows(2) {
            match w[0].as_str() {
                "--theme" => match w[1].as_str() {
                    "light" => prefs.theme = ThemeMode::Light,
                    "system" => prefs.theme = ThemeMode::System,
                    "hc" => prefs.theme = ThemeMode::HighContrast,
                    _ => prefs.theme = ThemeMode::Dark,
                },
                "--tab" => match w[1].as_str() {
                    "images" => rail = RailTab::Images,
                    "remote" => rail = RailTab::Remote,
                    "tools" => rail = RailTab::Tools,
                    "agent" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::AetherAgent;
                    }
                    "keymap" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::Keymapping;
                    }
                    "macros" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::Macros;
                    }
                    "multi" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::MultiInstance;
                    }
                    "storage" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::Storage;
                    }
                    "perf" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::Performance;
                    }
                    "logs" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::Logs;
                    }
                    _ => rail = RailTab::Devices,
                },
                "--modal" => match w[1].as_str() {
                    "create" => create_modal.open = true,
                    "arrange" => arrange_modal.open = true,
                    "settings" => open_settings_first = true,
                    _ => {}
                },
                "--open-emulator" => auto_open_emu = Some(w[1].clone()),
                "--qa-fixture" => qa_fixture_arg = Some(w[1].clone()),
                "--screenshot" => qa_screenshot_path = Some(w[1].clone()),
                "--scale" => {
                    if let Ok(sc) = w[1].parse::<f32>() {
                        dpi_override = Some(sc.clamp(0.75, 2.5));
                    }
                }
                "--density" => {
                    if w[1] == "comfortable" {
                        prefs.density = theme::Density::Comfortable;
                    }
                }
                _ => {}
            }
        }
        if let Some(sc) = dpi_override {
            cc.egui_ctx.set_pixels_per_point(sc);
        }
        if args.iter().any(|a| a == "--grid") {
            grid_view = true;
        }
        let qa_fixture_mode = qa_fixture_arg.is_some();

        let brand_tex = image::load_from_memory(include_bytes!(
            "../../../assets/brand/aetherdroid_icon_256.png"
        ))
        .ok()
        .map(|img| {
            let rgba = img.to_rgba8();
            let sz = [rgba.width() as usize, rgba.height() as usize];
            cc.egui_ctx.load_texture(
                "brand_logo",
                ColorImage::from_rgba_unmultiplied(sz, rgba.as_raw()),
                egui::TextureOptions::LINEAR,
            )
        });

        // Strictly opt-in offline visual QA fixture population (never active in normal launch)
        let open_emulators = BTreeMap::new();
        let mut qa_emu_solo = None;
        let mut device_modal = None;
        if let Some(ref mode) = qa_fixture_arg {
            let mut g = shared.lock();
            g.daemon_online = mode != "error";
            g.images = qa_fixture::sample_images();
            g.hw_encoder = "h264_amf".into();
            g.host = Some(json!({
                "host": { "cpu_brand": "AMD Ryzen 7 9700X", "logical_cores": 16, "total_ram_mb": 32768 },
                "daemon_rss_mb": 24.8
            }));
            g.link_cfg = Some(json!({ "enabled": true, "full_desktop_mode_authorized": false }));
            g.link_devices = vec![json!({
                "device_id": "s22-ultra",
                "device_name": "Galaxy S22 Ultra",
                "role": "Controller"
            })];
            if mode == "empty" {
                g.instances = Vec::new();
            } else {
                g.instances = qa_fixture::sample_instances();
                if let Some(preview) = qa_fixture::load_horizon_preview_image() {
                    let first_id = g.instances[0].config.id.to_string();
                    g.thumbs.insert(first_id.clone(), preview.clone());
                    g.thumbs_dirty.insert(first_id);
                    if mode == "emulator" || mode == "emulator-keymap" {
                        let mut emu =
                            EmulatorWindowState::open_qa_preview(&g.instances[0], preview);
                        if mode == "emulator-keymap" {
                            emu.keymap_mode = true;
                        }
                        qa_emu_solo = Some(emu);
                    }
                }
                if mode == "error" {
                    let msg = "Unable to reach local AetherDroid daemon on 127.0.0.1:47290. Start the daemon or click Reconnect.".to_string();
                    g.daemon_last_error = Some(msg.clone());
                    g.daemon_retry_attempt = 2;
                    inline_error = Some(msg);
                }
                if open_settings_first || mode == "settings" {
                    let mut dm = DeviceSettingsState::from_instance(&g.instances[0]);
                    dm.vcpus = 6; // Demonstrates honest "Restart required" notice cleanly
                    device_modal = Some(dm);
                }
            }
        }

        // Background daemon poller with stepped auto-retry backoff + instant manual Reconnect wakeup.
        // Disabled completely when startup daemon trust verification failed (P0-1: never poll an untrusted listener).
        let (reconnect_tx, reconnect_rx) = std::sync::mpsc::channel::<()>();
        if !qa_fixture_mode && client.autostart_block_reason.is_none() {
            let mut c = client.clone();
            let s = shared.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                let mut tick: u64 = 0;
                let mut prev_online = false;
                let mut need_full_sync = true;
                let mut retry_attempt: u32 = 0;
                let mut prev_sig = String::new();
                loop {
                    if c.token.is_empty() {
                        c.reload_token();
                    }
                    match c.get_instances() {
                        Ok(list) => {
                            let sig: String = list
                                .iter()
                                .map(|i| {
                                    format!(
                                        "{}:{:?}:{}:{}",
                                        i.config.id,
                                        i.metrics.state,
                                        i.config.name,
                                        i.config.ram_mb
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join("|");
                            let online_ids: Vec<String> = list
                                .iter()
                                .filter(|i| is_online(i.metrics.state))
                                .map(|i| i.config.id.to_string())
                                .collect();
                            let just_reconnected = !prev_online;
                            let mut changed = just_reconnected || sig != prev_sig;
                            prev_online = true;
                            retry_attempt = 0;
                            prev_sig = sig;
                            if just_reconnected {
                                need_full_sync = true;
                            }
                            {
                                let mut g = s.lock();
                                let was_ever_connected = g.daemon_ever_connected;
                                g.daemon_online = true;
                                g.daemon_ever_connected = true;
                                g.daemon_reconnecting = false;
                                g.daemon_retry_attempt = 0;
                                g.daemon_next_retry_at = None;
                                g.daemon_last_error = None;
                                g.daemon_last_connected_at = Some(Instant::now());
                                g.instances = list;
                                if just_reconnected && was_ever_connected {
                                    g.daemon_recovered_just_now = true;
                                    let msg = "Reconnected to AetherDroid daemon".to_string();
                                    g.notifications.push(msg.clone());
                                    g.toast = Some((msg, Instant::now()));
                                }
                            }
                            if need_full_sync || tick.is_multiple_of(4) {
                                if let Ok(h) = c.get_json("/api/v1/host") {
                                    s.lock().host = Some(h);
                                }
                                if let Ok(p) = c.get_json("/api/v1/ping") {
                                    if let Some(enc) = p.get("hw_encoder").and_then(|v| v.as_str())
                                    {
                                        s.lock().hw_encoder = enc.into();
                                    }
                                }
                                if let Ok(lc) = c.get_json("/api/v1/link/config") {
                                    s.lock().link_cfg = Some(lc);
                                }
                                if let Ok(ld) = c.get_json("/api/v1/link/devices") {
                                    if let Some(arr) = ld.as_array() {
                                        s.lock().link_devices = arr.clone();
                                    }
                                }
                                if let Ok(al) = c.get_json("/api/v1/audit") {
                                    s.lock().audit_logs = parse_audit_entries(&al);
                                }
                                if let Ok(imgs) = c.get_json("/api/v1/images") {
                                    if let Some(arr) = imgs.as_array() {
                                        s.lock().images = arr.clone();
                                    }
                                }
                                if let Ok(ac) = c.get_json("/api/v1/agent/config") {
                                    s.lock().agent_cfg = Some(ac);
                                }
                                if let Ok(vm) = c.get_json("/api/v1/visual-macros") {
                                    if let Ok(list) = serde_json::from_value::<
                                        Vec<aetherdroid_gaming::VisualMacro>,
                                    >(vm)
                                    {
                                        s.lock().visual_macros = list;
                                    }
                                }
                                if let Ok(mc) = c.get_json("/api/v1/macros") {
                                    if let Some(arr) = mc.as_array() {
                                        s.lock().macros = arr.clone();
                                    }
                                }
                                if let Ok(km) = c.get_json("/api/v1/keymaps") {
                                    if let Some(arr) = km.as_array() {
                                        s.lock().keymaps = arr.clone();
                                    }
                                }
                                changed = true;
                            }
                            if need_full_sync {
                                if let Ok(kt) = c.get_json("/api/v1/keymaps/templates") {
                                    if let Some(arr) =
                                        kt.get("templates").and_then(|v| v.as_array())
                                    {
                                        s.lock().keymap_templates = arr.clone();
                                        changed = true;
                                    }
                                }
                                if let Ok(m) = c.get_json("/api/v1/link/monitors") {
                                    if let Some(arr) = m.as_array() {
                                        let names: Vec<String> = arr
                                            .iter()
                                            .enumerate()
                                            .map(|(idx, v)| {
                                                let w = v
                                                    .get("width")
                                                    .and_then(|x| x.as_u64())
                                                    .unwrap_or(1920);
                                                let h = v
                                                    .get("height")
                                                    .and_then(|x| x.as_u64())
                                                    .unwrap_or(1080);
                                                let pri = v
                                                    .get("primary")
                                                    .and_then(|x| x.as_bool())
                                                    .unwrap_or(false);
                                                if pri {
                                                    format!("Primary monitor ({w}×{h})")
                                                } else {
                                                    format!("Display {} ({w}×{h})", idx + 1)
                                                }
                                            })
                                            .collect();
                                        if !names.is_empty() {
                                            s.lock().monitors = names;
                                            changed = true;
                                        }
                                    }
                                }
                                need_full_sync = false;
                            }
                            // Adaptive low-frequency JPEG thumbnails ONLY for running instances (every ~6s)
                            if tick.is_multiple_of(3) && !online_ids.is_empty() {
                                for id in online_ids {
                                    if let Ok(img) = c.fetch_image(&format!(
                                        "/api/v1/instances/{id}/screen.jpg?q=65"
                                    )) {
                                        let mut g = s.lock();
                                        g.thumbs.insert(id.clone(), img);
                                        g.thumbs_dirty.insert(id);
                                        changed = true;
                                    }
                                }
                            }
                            if changed {
                                ctx.request_repaint();
                            }
                            tick = tick.wrapping_add(1);
                            if reconnect_rx
                                .recv_timeout(Duration::from_millis(2000))
                                .is_ok()
                            {
                                while reconnect_rx.try_recv().is_ok() {}
                                need_full_sync = true;
                            }
                        }
                        Err(err) => {
                            prev_online = false;
                            retry_attempt = retry_attempt.saturating_add(1);
                            let backoff_secs = reconnect_backoff_secs(retry_attempt);
                            {
                                let mut g = s.lock();
                                g.daemon_online = false;
                                g.daemon_reconnecting = false;
                                g.daemon_retry_attempt = retry_attempt;
                                g.daemon_next_retry_at =
                                    Some(Instant::now() + Duration::from_secs(backoff_secs));
                                g.daemon_last_error = Some(err);
                            }
                            ctx.request_repaint();
                            c.reload_token();
                            if reconnect_rx
                                .recv_timeout(Duration::from_secs(backoff_secs))
                                .is_ok()
                            {
                                while reconnect_rx.try_recv().is_ok() {}
                                retry_attempt = 0;
                            }
                            {
                                let mut g = s.lock();
                                g.daemon_reconnecting = true;
                                g.daemon_next_retry_at = None;
                            }
                            ctx.request_repaint();
                        }
                    }
                }
            });
        }

        // Dedicated single-threaded FIFO worker for ordered touch/key/mouse/release-inputs (never drops touch-up!)
        let (input_tx, input_rx) = std::sync::mpsc::channel::<(String, Option<Value>)>();
        {
            let c = client.clone();
            std::thread::spawn(move || {
                while let Ok((ep, body)) = input_rx.recv() {
                    let _ = c.post_json(&ep, body);
                }
            });
        }

        Self {
            client,
            shared,
            rail,
            image_filter: ImageSourceFilter::All,
            tool_tab,
            grid_view,
            sort_by,
            search_open: false,
            search_query: String::new(),
            active_group: None,
            selected_ids: BTreeSet::new(),
            show_notifications: false,
            inline_error,
            lab_safety,
            last_safety_refresh: Instant::now(),
            last_dwm_dark: None,
            last_saved_ui: Instant::now(),
            brand_tex,
            thumb_tex: BTreeMap::new(),
            desktop_tex: None,
            local_apks: list_local_apks(),
            open_emulators,
            qa_emu_solo,
            prefs,
            global_modal_open: false,
            global_tab: GlobalTab::General,
            create_modal,
            device_modal,
            arrange_modal,
            confirm_delete: None,
            rename_modal: None,
            group_modal: None,
            manage_groups_open: false,
            keymap_show_advanced: false,
            active_keymaps_by_package: saved_ui.active_keymaps_by_package,
            deleted_keymap_names: saved_ui.deleted_keymap_names,
            keymap_package_filter: String::new(),
            keymap_edit_name: "Default Shooter / Action".into(),
            keymap_edit_package: String::new(),
            keymap_edit_deadzone: 0.15,
            keymap_edit_sensitivity: 1.0,
            keymap_edit_vibration: true,
            keymap_edit_pins: vec![
                KeyPin {
                    label: "WASD".into(),
                    kind: PinKind::Dpad,
                    x: 0.16,
                    y: 0.72,
                },
                KeyPin {
                    label: "Space".into(),
                    kind: PinKind::Tap,
                    x: 0.85,
                    y: 0.78,
                },
            ],
            keymap_edit_gamepad: BTreeMap::from([
                ("A".into(), (0.86, 0.78)),
                ("B".into(), (0.92, 0.68)),
                ("RT".into(), (0.88, 0.36)),
            ]),
            keymap_add_gp_btn: "X".into(),
            macro_name: if qa_fixture_mode {
                "Daily Claim Loop".into()
            } else {
                String::new()
            },
            macro_actions: if qa_fixture_mode {
                vec![
                    aetherdroid_gaming::MacroAction::Tap {
                        x_norm: 0.5,
                        y_norm: 0.5,
                    },
                    aetherdroid_gaming::MacroAction::WaitMs { ms: 2000 },
                ]
            } else {
                Vec::new()
            },
            macro_speed: 1.0,
            macro_loops: 1,
            macro_gap_ms: 0,
            macro_target_instance: None,
            macro_add_keycode: 62,
            sync_master: None,
            sync_followers: BTreeSet::new(),
            sync_paused: false,
            pair_allowed_instances: BTreeSet::new(),
            pair_scope_customized: false,
            agent_enabled: false,
            auto_open_emu,
            auto_open_done: false,
            qa_fixture_mode,
            qa_screenshot_path,
            qa_frame_count: 0,
            showcase_mode,
            showcase_state: ShowcaseState::default(),
            installing_image: Arc::new(Mutex::new(None)),
            input_tx,
            reconnect_tx,
            pending_starts: BTreeMap::new(),
        }
    }

    fn show_toast(&self, msg: impl Into<String>) {
        let m = msg.into();
        let mut g = self.shared.lock();
        g.notifications.push(m.clone());
        if g.notifications.len() > 25 {
            g.notifications.remove(0);
        }
        g.toast = Some((m, Instant::now()));
    }

    fn trigger_manual_reconnect(&mut self) {
        if self.qa_fixture_mode {
            self.show_toast("Offline QA fixture mode — simulated daemon reconnect");
            return;
        }
        if self.client.autostart_block_reason.is_some() {
            self.show_toast(
                "Reconnect blocked: daemon binary or listener failed trust verification",
            );
            return;
        }
        {
            let mut g = self.shared.lock();
            g.daemon_reconnecting = true;
            g.daemon_retry_attempt = 0;
            g.daemon_next_retry_at = None;
        }
        self.show_toast("Reconnecting to AetherDroid daemon…");
        let _ = self.reconnect_tx.send(());
    }

    fn save_macro_to_daemon(
        &self,
        mac: aetherdroid_gaming::VisualMacro,
        ref_w: u32,
        ref_h: u32,
        toast_prefix: &str,
    ) {
        let script_payload = build_macro_script_payload(
            &mac.name,
            mac.loops,
            mac.gap_ms,
            mac.speed,
            &mac.actions,
            ref_w,
            ref_h,
        );
        if self.qa_fixture_mode {
            {
                let mut g = self.shared.lock();
                g.visual_macros.retain(|m| m.name != mac.name);
                g.visual_macros.push(mac.clone());
                g.macros
                    .retain(|m| m.get("name").and_then(|v| v.as_str()) != Some(mac.name.as_str()));
                g.macros.push(script_payload);
            }
            self.show_toast(format!(
                "Offline QA fixture mode — {toast_prefix} '{}'",
                mac.name
            ));
            return;
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        let prefix = toast_prefix.to_string();
        std::thread::spawn(move || {
            let r_script = c.post_json("/api/v1/macros", Some(script_payload));
            let r_vis = c.post_json("/api/v1/visual-macros", serde_json::to_value(&mac).ok());
            if let Ok(vm) = c.get_json("/api/v1/visual-macros") {
                if let Ok(list) = serde_json::from_value::<Vec<aetherdroid_gaming::VisualMacro>>(vm)
                {
                    s.lock().visual_macros = list;
                }
            }
            if let Ok(mc) = c.get_json("/api/v1/macros") {
                if let Some(arr) = mc.as_array() {
                    s.lock().macros = arr.clone();
                }
            }
            let msg = match (r_script, r_vis) {
                (Ok(_), Ok(_)) => format!("{prefix} '{}' ({} steps)", mac.name, mac.actions.len()),
                (Err(e), _) | (_, Err(e)) => format!("Macro save failed: {e}"),
            };
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn run_macro_on_instance(
        &self,
        mac: aetherdroid_gaming::VisualMacro,
        inst_id: uuid::Uuid,
        inst_name: String,
        ref_w: u32,
        ref_h: u32,
        save_before_run: bool,
    ) {
        let Ok(enc_name) = encode_path_segment(&mac.name) else {
            self.show_toast("Invalid macro name");
            return;
        };
        if self.qa_fixture_mode {
            self.show_toast(format!(
                "Offline QA fixture mode — simulated run of '{}' on {inst_name}",
                mac.name
            ));
            return;
        }
        let script_payload = build_macro_script_payload(
            &mac.name,
            mac.loops,
            mac.gap_ms,
            mac.speed,
            &mac.actions,
            ref_w,
            ref_h,
        );
        {
            let mut g = self.shared.lock();
            if g.running_macros.contains(&mac.name) {
                g.toast = Some((
                    format!("Macro '{}' is already running", mac.name),
                    Instant::now(),
                ));
                return;
            }
            g.running_macros.insert(mac.name.clone());
            g.toast = Some((
                format!(
                    "Running '{}' on {inst_name} ({} loop(s), {} ms interval)…",
                    mac.name, mac.loops, mac.gap_ms
                ),
                Instant::now(),
            ));
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let mname = mac.name.clone();
            let prep = if save_before_run {
                let _ = c.post_json("/api/v1/macros", Some(script_payload));
                c.post_json("/api/v1/visual-macros", serde_json::to_value(&mac).ok())
            } else {
                // Ensure the visual macro exists on daemon before calling `/run`
                c.post_json("/api/v1/visual-macros", serde_json::to_value(&mac).ok())
            };
            let msg = match prep {
                Err(e) => format!("Macro save failed: {e}"),
                Ok(_) => {
                    if let Ok(vm) = c.get_json("/api/v1/visual-macros") {
                        if let Ok(list) =
                            serde_json::from_value::<Vec<aetherdroid_gaming::VisualMacro>>(vm)
                        {
                            s.lock().visual_macros = list;
                        }
                    }
                    if let Ok(mc) = c.get_json("/api/v1/macros") {
                        if let Some(arr) = mc.as_array() {
                            s.lock().macros = arr.clone();
                        }
                    }
                    let run_ep = format!("/api/v1/visual-macros/{enc_name}/run");
                    match c.post_json(
                        &run_ep,
                        Some(json!({
                            "instance_id": inst_id,
                            "speed": mac.speed,
                            "repeat_count": mac.loops,
                            "gap_ms": mac.gap_ms,
                        })),
                    ) {
                        Ok(v) if v.get("aborted").and_then(|x| x.as_bool()) == Some(true) => {
                            format!("Stopped '{mname}' on {inst_name}")
                        }
                        Ok(v) => {
                            let done = v
                                .get("loops_completed")
                                .and_then(|x| x.as_u64())
                                .unwrap_or(mac.loops as u64);
                            format!("Completed '{mname}' on {inst_name} ({done} loop(s))")
                        }
                        Err(e) => format!("Macro run failed: {e}"),
                    }
                }
            };
            let mut g = s.lock();
            g.running_macros.remove(&mname);
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn stop_macro_on_daemon(&self, macro_name: String) {
        let Ok(enc) = encode_path_segment(&macro_name) else {
            return;
        };
        if self.qa_fixture_mode {
            self.shared.lock().running_macros.remove(&macro_name);
            self.show_toast(format!(
                "Offline QA fixture mode — simulated stop of '{macro_name}'"
            ));
            return;
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let ep = format!("/api/v1/visual-macros/{enc}/stop");
            let msg = match c.post_json(&ep, None) {
                Ok(v) if v.get("stopped").and_then(|x| x.as_bool()) == Some(false) => {
                    format!("'{macro_name}' was not running")
                }
                Ok(_) => format!("Stopped macro '{macro_name}'"),
                Err(e) => format!("Stop failed: {e}"),
            };
            let mut g = s.lock();
            g.running_macros.remove(&macro_name);
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn save_keymap_profile(&mut self, payload: Value, ok_msg: String) {
        let saved_name = payload
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Profile")
            .to_string();
        let pkg_key = payload
            .get("package_name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("__global__")
            .to_string();
        self.deleted_keymap_names.remove(&saved_name);
        self.active_keymaps_by_package
            .insert(pkg_key, saved_name.clone());
        for emu in self.open_emulators.values_mut() {
            if emu.active_profile_name.as_deref() == Some(saved_name.as_str()) {
                emu.apply_keymap_profile(&payload);
            }
        }
        if self.qa_fixture_mode {
            let mut g = self.shared.lock();
            g.keymaps
                .retain(|k| k.get("name").and_then(|v| v.as_str()) != Some(saved_name.as_str()));
            g.keymaps.push(payload);
            drop(g);
            self.show_toast(format!("Offline QA fixture mode — {ok_msg}"));
            return;
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let msg = match c.post_json("/api/v1/keymaps", Some(payload)) {
                Ok(_) => {
                    if let Ok(km) = c.get_json("/api/v1/keymaps") {
                        if let Some(arr) = km.as_array() {
                            s.lock().keymaps = arr.clone();
                        }
                    }
                    ok_msg
                }
                Err(e) => format!("Keymap save failed: {e}"),
            };
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn delete_keymap_profile(&mut self, profile_name: String) {
        self.deleted_keymap_names.insert(profile_name.clone());
        self.active_keymaps_by_package
            .retain(|_, v| v != &profile_name);
        for emu in self.open_emulators.values_mut() {
            if emu.active_profile_name.as_deref() == Some(profile_name.as_str()) {
                emu.active_profile_name = None;
            }
        }
        if self.qa_fixture_mode {
            self.shared
                .lock()
                .keymaps
                .retain(|k| k.get("name").and_then(|v| v.as_str()) != Some(profile_name.as_str()));
            self.show_toast(format!("Deleted keymap profile '{profile_name}'"));
            return;
        }
        self.shared
            .lock()
            .keymaps
            .retain(|k| k.get("name").and_then(|v| v.as_str()) != Some(profile_name.as_str()));
        let Ok(enc) = encode_path_segment(&profile_name) else {
            self.show_toast(format!("Removed keymap profile '{profile_name}'"));
            return;
        };
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let msg = match c.delete(&format!("/api/v1/keymaps/{enc}")) {
                Ok(()) => {
                    if let Ok(km) = c.get_json("/api/v1/keymaps") {
                        if let Some(arr) = km.as_array() {
                            s.lock().keymaps = arr.clone();
                        }
                    }
                    format!("Deleted keymap profile '{profile_name}'")
                }
                Err(e) if e.contains("404") || e.contains("405") => {
                    format!("Removed keymap profile '{profile_name}'")
                }
                Err(e) => format!("Removed '{profile_name}' locally ({e})"),
            };
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn load_profile_into_editor(&mut self, val: &Value) {
        let parsed = parse_keymap_profile_json(val);
        self.keymap_edit_name = parsed.name;
        self.keymap_edit_package = parsed.package_name;
        self.keymap_edit_deadzone = parsed.stick_deadzone;
        self.keymap_edit_sensitivity = parsed.mouse_sensitivity;
        self.keymap_edit_vibration = parsed.vibration_enabled;
        self.keymap_edit_pins = parsed.pins;
        self.keymap_edit_gamepad = parsed.gamepad_bindings;
    }

    fn fetch_installed_apps_for_instance(&self, inst_id: String, inst_name: String) {
        if self.qa_fixture_mode {
            self.shared.lock().installed_apps.insert(
                inst_id,
                vec![
                    "com.riotgames.league.wildrift".into(),
                    "com.miHoYo.GenshinImpact".into(),
                    "com.activision.callofduty.shooter".into(),
                ],
            );
            self.show_toast(format!("Loaded sample game packages for {inst_name}"));
            return;
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let msg = match c.get_json(&format!("/api/v1/instances/{inst_id}/apps")) {
                Ok(v) => {
                    let mut pkgs: Vec<String> = v
                        .get("packages")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|p| p.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    pkgs.sort();
                    let cnt = pkgs.len();
                    s.lock().installed_apps.insert(inst_id, pkgs);
                    format!("Detected {cnt} package(s) on {inst_name}")
                }
                Err(e) => format!("Could not list apps on {inst_name}: {e}"),
            };
            s.lock().toast = Some((msg, Instant::now()));
        });
    }

    fn refresh_lab_safety(&mut self) {
        let daemon_bin = find_daemon_binary();
        self.lab_safety = LabSafetySnapshot::inspect(daemon_bin.as_deref());
        self.last_safety_refresh = Instant::now();
    }

    fn report_safety_block(&mut self, reason: String) {
        self.inline_error = Some(reason.clone());
        let mut g = self.shared.lock();
        g.notifications.push(reason.clone());
        g.toast = Some((reason, Instant::now()));
    }

    fn try_start_instance(&mut self, inst: &InstanceView) {
        self.refresh_lab_safety();
        let all_instances = self.shared.lock().instances.clone();
        let targets = vec![(inst.config.id.to_string(), inst.config.graphics)];
        if let Err(reason) = gate_and_reserve_vm_starts(
            &self.lab_safety,
            &all_instances,
            &mut self.pending_starts,
            &targets,
            Instant::now(),
        ) {
            self.report_safety_block(reason);
            return;
        }
        self.spawn_post(
            format!("/api/v1/instances/{}/start", inst.config.id),
            None,
            format!("Starting {}…", inst.config.name),
        );
    }

    fn try_restart_instance(&mut self, inst: &InstanceView) {
        self.refresh_lab_safety();
        let all_instances = self.shared.lock().instances.clone();
        let targets = vec![(inst.config.id.to_string(), inst.config.graphics)];
        if let Err(reason) = gate_and_reserve_vm_starts(
            &self.lab_safety,
            &all_instances,
            &mut self.pending_starts,
            &targets,
            Instant::now(),
        ) {
            self.report_safety_block(reason);
            return;
        }
        self.spawn_post(
            format!("/api/v1/instances/{}/restart", inst.config.id),
            None,
            format!("Restarting {}…", inst.config.name),
        );
    }

    fn try_batch_start(&mut self, ids: Vec<String>, all_instances: &[InstanceView]) {
        self.refresh_lab_safety();
        let targets: Vec<(String, GraphicsBackend)> = all_instances
            .iter()
            .filter(|i| {
                ids.iter().any(|id| *id == i.config.id.to_string()) && !is_online(i.metrics.state)
            })
            .map(|i| (i.config.id.to_string(), i.config.graphics))
            .collect();
        if let Err(reason) = gate_and_reserve_vm_starts(
            &self.lab_safety,
            all_instances,
            &mut self.pending_starts,
            &targets,
            Instant::now(),
        ) {
            self.report_safety_block(reason);
            return;
        }
        let count = ids.len();
        self.spawn_post(
            "/api/v1/instances/batch/start".into(),
            Some(json!({ "ids": ids, "interval_secs": self.prefs.batch_interval_secs })),
            format!("Starting {count} device(s)…"),
        );
    }

    fn try_batch_restart(&mut self, ids: Vec<String>, all_instances: &[InstanceView]) {
        self.refresh_lab_safety();
        let targets: Vec<(String, GraphicsBackend)> = ids
            .iter()
            .map(|id| {
                let backend = all_instances
                    .iter()
                    .find(|i| i.config.id.to_string() == *id)
                    .map(|i| i.config.graphics)
                    // Fail-closed: unknown instance ID treated as host-GPU backend.
                    .unwrap_or(GraphicsBackend::Vulkan);
                (id.clone(), backend)
            })
            .collect();
        if let Err(reason) = gate_and_reserve_vm_starts(
            &self.lab_safety,
            all_instances,
            &mut self.pending_starts,
            &targets,
            Instant::now(),
        ) {
            self.report_safety_block(reason);
            return;
        }
        let count = ids.len();
        self.spawn_post(
            "/api/v1/instances/batch/restart".into(),
            Some(json!({ "ids": ids, "interval_secs": self.prefs.batch_interval_secs })),
            format!("Restarting {count} device(s)…"),
        );
    }

    fn try_create_snapshot(&mut self, id: String) {
        self.refresh_lab_safety();
        if let Err(reason) = self.lab_safety.evaluate_snapshot_gate() {
            self.report_safety_block(reason);
            return;
        }
        self.spawn_post(
            format!("/api/v1/instances/{id}/snapshot"),
            Some(json!({ "name": "manual" })),
            "Snapshot saved".into(),
        );
    }

    fn spawn_install_image(&self, image_id: String) {
        let mut guard = self.installing_image.lock();
        if guard.is_some() {
            return;
        }
        *guard = Some(image_id.clone());
        drop(guard);
        let c = self.client.clone();
        let s = self.shared.clone();
        let inst_arc = self.installing_image.clone();
        std::thread::spawn(move || {
            let msg = match c.post_json(
                "/api/v1/images/install",
                Some(json!({ "image_id": image_id })),
            ) {
                Ok(_) => format!("Installed Android image {image_id}"),
                Err(e) => format!("Image install failed: {e}"),
            };
            if let Ok(imgs) = c.get_json("/api/v1/images") {
                if let Some(arr) = imgs.as_array() {
                    s.lock().images = arr.clone();
                }
            }
            *inst_arc.lock() = None;
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn spawn_post(&self, path: String, body: Option<Value>, ok_msg: String) {
        if self.qa_fixture_mode {
            let mut g = self.shared.lock();
            let msg = format!("Offline QA fixture mode — simulated: {ok_msg}");
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
            return;
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let msg = if is_guarded_lifecycle_endpoint(&path) {
                let port = daemon_port_from_base_url(c.base_url());
                if let Err(reason) = client::verify_listening_daemon_identity(port) {
                    format!("Blocked unsafe daemon action: {reason}")
                } else {
                    match c.post_json(&path, body) {
                        Ok(_) => ok_msg,
                        Err(e) => format!("Failed: {e}"),
                    }
                }
            } else {
                match c.post_json(&path, body) {
                    Ok(_) => ok_msg,
                    Err(e) => format!("Failed: {e}"),
                }
            };
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            if g.notifications.len() > 25 {
                g.notifications.remove(0);
            }
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn spawn_delete(&self, path: String, ok_msg: String) {
        if self.qa_fixture_mode {
            let mut g = self.shared.lock();
            let msg = format!("Offline QA fixture mode — simulated: {ok_msg}");
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
            return;
        }
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let port = daemon_port_from_base_url(c.base_url());
            let msg = if let Err(reason) = client::verify_listening_daemon_identity(port) {
                format!("Blocked unsafe daemon delete: {reason}")
            } else {
                match c.delete(&path) {
                    Ok(()) => ok_msg,
                    Err(e) => format!("Delete failed: {e}"),
                }
            };
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn open_emulator_window(&mut self, inst: &InstanceView, ctx: &egui::Context) {
        let id = inst.config.id.to_string();
        if !self.open_emulators.contains_key(&id) {
            let mut win = if self.qa_fixture_mode {
                if let Some(preview) = qa_fixture::load_horizon_preview_image() {
                    EmulatorWindowState::open_qa_preview(inst, preview)
                } else {
                    EmulatorWindowState::open(inst, self.client.clone(), ctx.clone())
                }
            } else {
                EmulatorWindowState::open(inst, self.client.clone(), ctx.clone())
            };
            // Auto-apply the active global (or first selected) keymap profile to the newly opened window.
            let active_name = self
                .active_keymaps_by_package
                .get("__global__")
                .or_else(|| self.active_keymaps_by_package.values().next())
                .cloned();
            if let Some(prof_name) = active_name {
                let maybe_prof = self
                    .shared
                    .lock()
                    .keymaps
                    .iter()
                    .find(|v| v.get("name").and_then(|x| x.as_str()) == Some(prof_name.as_str()))
                    .cloned();
                if let Some(prof) = maybe_prof {
                    win.apply_keymap_profile(&prof);
                }
            }
            self.open_emulators.insert(id, win);
        }
    }
}

fn is_online(st: InstanceState) -> bool {
    matches!(
        st,
        InstanceState::Running | InstanceState::Starting | InstanceState::AfkHeadless
    )
}

impl eframe::App for AetherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let p = palette(self.prefs.theme, self.prefs.accent);
        apply_theme(
            ctx,
            &p,
            self.prefs.density,
            self.prefs.font_scale,
            self.prefs.reduced_motion,
        );
        handle_frameless_resize(ctx);
        if self.last_dwm_dark != Some(!p.is_light) {
            apply_windows11_chrome(!p.is_light, p.border);
            self.last_dwm_dark = Some(!p.is_light);
        }

        if let Some(ref mut emu) = self.qa_emu_solo {
            let _ = emu.render_viewport_ui(ctx, &p);
            if let Some(ref out_path) = self.qa_screenshot_path.clone() {
                self.qa_frame_count += 1;
                if self.qa_frame_count == 4 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::UserData::default(),
                    ));
                }
                if self.qa_frame_count <= 12 {
                    ctx.request_repaint();
                }
                let captured = ctx.input(|i| {
                    i.events.iter().find_map(|ev| match ev {
                        egui::Event::Screenshot { image, .. } => Some(image.clone()),
                        _ => None,
                    })
                });
                if let Some(img) = captured {
                    let rgba: Vec<u8> = img.pixels.iter().flat_map(|px| px.to_array()).collect();
                    let _ = image::save_buffer(
                        out_path,
                        &rgba,
                        img.size[0] as u32,
                        img.size[1] as u32,
                        image::ColorType::Rgba8,
                    );
                    self.qa_screenshot_path = None;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            return;
        }

        // Global keyboard navigation shortcuts (Ctrl+N, Ctrl+F, Esc)
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::N)) {
            self.create_modal.open = true;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::F)) {
            self.rail = RailTab::Devices;
            self.search_open = true;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_notifications = false;
            self.rename_modal = None;
            self.group_modal = None;
            self.manage_groups_open = false;
        }

        // Persist window geometry + preferences every 4s (or on close) — skipped during offline QA fixture runs
        let closing = ctx.input(|i| i.viewport().close_requested());
        if !self.qa_fixture_mode && (closing || self.last_saved_ui.elapsed().as_secs() >= 4) {
            self.last_saved_ui = Instant::now();
            let rect = ctx.input(|i| i.viewport().outer_rect);
            let inner = ctx.screen_rect();
            let theme_s = match self.prefs.theme {
                ThemeMode::Light => "light",
                ThemeMode::System => "system",
                ThemeMode::HighContrast => "hc",
                ThemeMode::Dark => "dark",
            };
            let sort_s = match self.sort_by {
                SortBy::Name => "name",
                SortBy::Status => "status",
                SortBy::Memory => "memory",
            };
            let accent_s = match self.prefs.accent {
                theme::AccentChoice::AetherBlue => "blue",
                theme::AccentChoice::Indigo => "indigo",
                theme::AccentChoice::Emerald => "emerald",
                theme::AccentChoice::Amber => "amber",
                theme::AccentChoice::Rose => "rose",
            };
            let density_s = match self.prefs.density {
                theme::Density::Compact => "compact",
                theme::Density::Comfortable => "comfortable",
            };
            save_ui_state(&PersistedUiState {
                width: inner.width().max(720.0),
                height: inner.height().max(480.0),
                pos_x: rect.map(|r| r.left()),
                pos_y: rect.map(|r| r.top()),
                grid_view: self.grid_view,
                sort_by: sort_s.into(),
                theme: theme_s.into(),
                accent: accent_s.into(),
                density: density_s.into(),
                font_scale: self.prefs.font_scale,
                reduced_motion: self.prefs.reduced_motion,
                batch_interval_secs: self.prefs.batch_interval_secs,
                active_keymaps_by_package: self.active_keymaps_by_package.clone(),
                deleted_keymap_names: self.deleted_keymap_names.clone(),
            });
        }

        // Snapshot shared state once per frame
        let (
            daemon_online,
            daemon_reconnecting,
            daemon_retry_attempt,
            daemon_next_retry_at,
            daemon_last_error,
            daemon_last_connected_at,
            daemon_recovered_just_now,
            instances,
            host,
            link_cfg,
            link_devices,
            audit_logs,
            images,
            monitors,
            hw_encoder,
            pairing_code,
            pairing_uri,
            notifications,
            toast_txt,
            visible_keymaps,
        ) = {
            let mut g = self.shared.lock();
            let recovered = std::mem::take(&mut g.daemon_recovered_just_now);
            let dirty: Vec<String> = std::mem::take(&mut g.thumbs_dirty).into_iter().collect();
            for id in dirty {
                if let Some(img) = g.thumbs.get(&id).cloned() {
                    match self.thumb_tex.get_mut(&id) {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => {
                            let h = ctx.load_texture(
                                format!("thumb_{id}"),
                                img,
                                egui::TextureOptions::LINEAR,
                            );
                            self.thumb_tex.insert(id, h);
                        }
                    }
                }
            }
            if let Some(df) = g.desktop_frame.take() {
                match &mut self.desktop_tex {
                    Some(t) => t.set(df, egui::TextureOptions::LINEAR),
                    None => {
                        self.desktop_tex = Some(ctx.load_texture(
                            "desktop_preview",
                            df,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
            }
            let toast = g
                .toast
                .as_ref()
                .filter(|(_, ts)| ts.elapsed().as_secs() < 4)
                .map(|(m, _)| m.clone());
            let vis_km: Vec<Value> = g
                .keymaps
                .iter()
                .filter(|k| {
                    k.get("name")
                        .and_then(|v| v.as_str())
                        .is_none_or(|n| !self.deleted_keymap_names.contains(n))
                })
                .cloned()
                .collect();
            (
                g.daemon_online,
                g.daemon_reconnecting,
                g.daemon_retry_attempt,
                g.daemon_next_retry_at,
                g.daemon_last_error.clone(),
                g.daemon_last_connected_at,
                recovered,
                g.instances.clone(),
                g.host.clone(),
                g.link_cfg.clone(),
                g.link_devices.clone(),
                g.audit_logs.clone(),
                g.images.clone(),
                g.monitors.clone(),
                g.hw_encoder.clone(),
                g.pairing_code.clone(),
                g.pairing_uri.clone(),
                g.notifications.clone(),
                toast,
                vis_km,
            )
        };
        if daemon_recovered_just_now && self.client.autostart_block_reason.is_none() {
            self.inline_error = None;
        }
        let daemon_endpoint = self
            .client
            .base_url()
            .trim_start_matches("http://")
            .to_string();
        let next_retry_secs = daemon_next_retry_at
            .map(|t| t.saturating_duration_since(Instant::now()).as_secs().max(1));
        let daemon_diag = DaemonDiagnostics {
            online: daemon_online,
            endpoint: daemon_endpoint.clone(),
            retry_attempt: daemon_retry_attempt,
            next_retry_secs,
            reconnecting: daemon_reconnecting,
            last_error: daemon_last_error
                .clone()
                .or_else(|| self.client.autostart_block_reason.clone()),
            last_connected_secs_ago: daemon_last_connected_at.map(|t| t.elapsed().as_secs()),
            can_reconnect: !self.qa_fixture_mode && self.client.autostart_block_reason.is_none(),
        };

        // Optional --open-emulator auto-launch once instances load
        if !self.auto_open_done && !instances.is_empty() {
            if let Some(ref target_name) = self.auto_open_emu.clone() {
                if let Some(inst) = instances
                    .iter()
                    .find(|i| i.config.name.eq_ignore_ascii_case(target_name))
                    .or_else(|| instances.first())
                {
                    self.open_emulator_window(inst, ctx);
                    self.auto_open_done = true;
                }
            }
            // Optional --modal settings auto-open on first device
            if std::env::args().any(|a| a == "settings") && self.device_modal.is_none() {
                if let Some(first) = instances.first() {
                    self.device_modal = Some(DeviceSettingsState::from_instance(first));
                }
                self.auto_open_done = true;
            }
        }

        // Render all open Independent Native OS Emulator Windows
        let active_followers: Vec<String> = self
            .sync_followers
            .iter()
            .filter(|fid| self.sync_master.as_deref() != Some(fid.as_str()))
            .cloned()
            .collect();
        let mut to_close = Vec::new();
        let mut emu_posts = Vec::new();
        let mut emu_open_settings = None;
        let mut emu_switch_rail = None;
        let mut emu_switch_tool = None;
        let mut emu_recorded_macros: Vec<(String, u32, u32, aetherdroid_gaming::VisualMacro)> =
            Vec::new();
        let mut emu_record_started: Vec<String> = Vec::new();
        let mut emu_record_discarded = false;
        let mut emu_select_keymap: Vec<String> = Vec::new();
        let mut emu_delete_keymap: Vec<String> = Vec::new();
        let mut emu_toggle_sync: Vec<String> = Vec::new();
        let mut emu_sync_cmds: Vec<(String, aetherdroid_contracts::InputCommand)> = Vec::new();

        for (id, emu) in self.open_emulators.iter_mut() {
            emu.available_profiles = visible_keymaps.clone();
            emu.sync_all = !self.sync_paused
                && self.sync_master.as_deref() == Some(id.as_str())
                && !active_followers.is_empty();
            emu.sync_follower = !self.sync_paused
                && self.sync_master.is_some()
                && self.sync_followers.contains(id)
                && self.sync_master.as_deref() != Some(id.as_str());
            emu.sync_follower_count = active_followers.len();
            match emu.show_viewport(ctx, &p) {
                EmulatorAction::CloseWindow => to_close.push(id.clone()),
                EmulatorAction::OpenSettings(sid) => emu_open_settings = Some(sid),
                EmulatorAction::OpenApksTab => {
                    emu_switch_rail = Some(RailTab::Images);
                }
                EmulatorAction::OpenRemoteTab => emu_switch_rail = Some(RailTab::Remote),
                EmulatorAction::OpenMacrosTab => {
                    emu_switch_rail = Some(RailTab::Tools);
                    emu_switch_tool = Some(ToolSubTab::Macros);
                }
                EmulatorAction::SaveScreenshot(sid, name) => {
                    let c = self.client.clone();
                    let s = self.shared.clone();
                    let out_dir = self.client.data_dir.join("screenshots");
                    std::thread::spawn(move || {
                        let _ = std::fs::create_dir_all(&out_dir);
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        let out_path = out_dir.join(format!("{name}_{ts}.png"));
                        let msg = match c
                            .fetch_image(&format!("/api/v1/instances/{sid}/screen.jpg?q=95"))
                        {
                            Ok(img) => {
                                let rgba: Vec<u8> =
                                    img.pixels.iter().flat_map(|px| px.to_array()).collect();
                                match image::save_buffer(
                                    &out_path,
                                    &rgba,
                                    img.size[0] as u32,
                                    img.size[1] as u32,
                                    image::ColorType::Rgba8,
                                ) {
                                    Ok(()) => format!("Saved screenshot: {}", out_path.display()),
                                    Err(e) => format!("Screenshot write error: {e}"),
                                }
                            }
                            Err(e) => format!("Screenshot failed: {e}"),
                        };
                        s.lock().toast = Some((msg, Instant::now()));
                    });
                }
                EmulatorAction::OpenSharedFolder(sid) => {
                    let dir = self.client.data_dir.join("instances").join(&sid);
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("explorer").arg(dir).spawn();
                }
                EmulatorAction::ApiPost(ep, body, msg) => emu_posts.push((ep, body, msg)),
                EmulatorAction::MacroRecorded(mac) => {
                    emu_recorded_macros.push((id.clone(), emu.width, emu.height, mac));
                }
                EmulatorAction::MacroRecordStarted(title) => emu_record_started.push(title),
                EmulatorAction::MacroRecordDiscarded => emu_record_discarded = true,
                EmulatorAction::SelectKeymapProfile(name) => emu_select_keymap.push(name),
                EmulatorAction::DeleteKeymapProfile(name) => emu_delete_keymap.push(name),
                EmulatorAction::ToggleSyncMaster(sid) => emu_toggle_sync.push(sid),
                EmulatorAction::SyncTouch { x, y, phase } => {
                    let pressure = if phase == aetherdroid_contracts::TouchPhase::Up {
                        0
                    } else {
                        1024
                    };
                    emu_sync_cmds.push((
                        id.clone(),
                        aetherdroid_contracts::InputCommand::TouchBatch {
                            points: vec![aetherdroid_contracts::MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure,
                                phase,
                            }],
                        },
                    ));
                }
                EmulatorAction::SyncTap { x, y } => {
                    emu_sync_cmds.push((
                        id.clone(),
                        aetherdroid_contracts::InputCommand::TouchBatch {
                            points: vec![aetherdroid_contracts::MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure: 1024,
                                phase: aetherdroid_contracts::TouchPhase::Down,
                            }],
                        },
                    ));
                    emu_sync_cmds.push((
                        id.clone(),
                        aetherdroid_contracts::InputCommand::TouchBatch {
                            points: vec![aetherdroid_contracts::MultiTouchPoint {
                                pointer_id: 0,
                                x,
                                y,
                                pressure: 0,
                                phase: aetherdroid_contracts::TouchPhase::Up,
                            }],
                        },
                    ));
                }
                EmulatorAction::SyncKey { keycode } => {
                    emu_sync_cmds.push((
                        id.clone(),
                        aetherdroid_contracts::InputCommand::Key {
                            keycode,
                            down: true,
                        },
                    ));
                    emu_sync_cmds.push((
                        id.clone(),
                        aetherdroid_contracts::InputCommand::Key {
                            keycode,
                            down: false,
                        },
                    ));
                }
                EmulatorAction::None => {}
            }
        }
        for (leader_id, cmd) in emu_sync_cmds {
            if !active_followers.is_empty() {
                let _ = self.input_tx.send((
                    "/api/v1/instances/sync/batch".into(),
                    Some(build_sync_batch_payload(
                        &leader_id,
                        &active_followers,
                        &cmd,
                    )),
                ));
            }
        }
        for title in emu_record_started {
            self.show_toast(format!("Recording clicks & keys on {title}…"));
        }
        if emu_record_discarded {
            self.show_toast("Macro recording discarded (no steps captured)");
        }
        for (_inst_id, ref_w, ref_h, mut mac) in emu_recorded_macros {
            mac.speed = self.macro_speed;
            mac.loops = self.macro_loops;
            mac.gap_ms = self.macro_gap_ms;
            self.macro_name = mac.name.clone();
            self.macro_actions = mac.actions.clone();
            self.save_macro_to_daemon(mac, ref_w, ref_h, "Recorded & saved macro");
        }
        for prof_name in emu_select_keymap {
            if let Some(found) = visible_keymaps
                .iter()
                .find(|v| v.get("name").and_then(|x| x.as_str()) == Some(prof_name.as_str()))
            {
                let pkg_key = found
                    .get("package_name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("__global__")
                    .to_string();
                self.active_keymaps_by_package
                    .insert(pkg_key, prof_name.clone());
                self.load_profile_into_editor(found);
            }
            self.show_toast(format!("Loaded keymap profile '{prof_name}'"));
        }
        for prof_name in emu_delete_keymap {
            self.delete_keymap_profile(prof_name);
        }
        for sid in emu_toggle_sync {
            let dev_name = instances
                .iter()
                .find(|i| i.config.id.to_string() == sid)
                .map(|i| i.config.name.clone())
                .unwrap_or_else(|| "Device".into());
            if self.sync_master.as_deref() == Some(sid.as_str()) {
                self.sync_master = None;
                self.show_toast(format!("Synchronizer disabled for {dev_name}"));
            } else {
                self.sync_master = Some(sid.clone());
                self.sync_followers.remove(&sid);
                self.sync_paused = false;
                if self.sync_followers.is_empty() {
                    for other in instances
                        .iter()
                        .filter(|i| is_online(i.metrics.state) && i.config.id.to_string() != sid)
                    {
                        self.sync_followers.insert(other.config.id.to_string());
                    }
                }
                let fcnt = self.sync_followers.len();
                self.show_toast(format!(
                    "Sync master set to {dev_name} ({fcnt} follower(s))"
                ));
            }
        }
        for id in to_close {
            self.open_emulators.remove(&id);
            if self.qa_fixture_mode
                && self.open_emulators.is_empty()
                && std::env::args().any(|a| a == "--screenshot-emu")
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        for (ep, body, msg) in emu_posts {
            if ep == "/api/v1/keymaps" {
                if let Some(payload) = body {
                    self.save_keymap_profile(payload, msg);
                }
            } else if ep.ends_with("/touch")
                || ep.ends_with("/swipe")
                || ep.ends_with("/key")
                || ep.ends_with("/mouse")
                || ep.ends_with("/release-inputs")
            {
                let _ = self.input_tx.send((ep, body));
            } else if let Some(sid) = extract_instance_action_id(&ep, "/restart") {
                if let Some(inst) = instances.iter().find(|i| i.config.id.to_string() == sid) {
                    self.try_restart_instance(inst);
                } else {
                    self.refresh_lab_safety();
                    let targets = vec![(sid.to_string(), GraphicsBackend::Vulkan)];
                    if let Err(reason) = gate_and_reserve_vm_starts(
                        &self.lab_safety,
                        &instances,
                        &mut self.pending_starts,
                        &targets,
                        Instant::now(),
                    ) {
                        self.report_safety_block(reason);
                    } else {
                        self.spawn_post(ep, body, msg);
                    }
                }
            } else if let Some(sid) = extract_instance_action_id(&ep, "/start") {
                if let Some(inst) = instances.iter().find(|i| i.config.id.to_string() == sid) {
                    self.try_start_instance(inst);
                } else {
                    self.refresh_lab_safety();
                    let targets = vec![(sid.to_string(), GraphicsBackend::Vulkan)];
                    if let Err(reason) = gate_and_reserve_vm_starts(
                        &self.lab_safety,
                        &instances,
                        &mut self.pending_starts,
                        &targets,
                        Instant::now(),
                    ) {
                        self.report_safety_block(reason);
                    } else {
                        self.spawn_post(ep, body, msg);
                    }
                }
            } else if let Some(sid) = extract_instance_action_id(&ep, "/snapshot") {
                self.try_create_snapshot(sid.to_string());
            } else {
                self.spawn_post(ep, body, msg);
            }
        }
        if let Some(sid) = emu_open_settings {
            if let Some(inst) = instances.iter().find(|i| i.config.id.to_string() == sid) {
                self.device_modal = Some(DeviceSettingsState::from_instance(inst));
            }
        }
        if let Some(r) = emu_switch_rail {
            self.rail = r;
        }
        if let Some(t) = emu_switch_tool {
            self.tool_tab = t;
        }

        // Drag-and-drop APK installation onto Device Manager
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for f in dropped {
            if let Some(path) = f.path {
                if path.extension().is_some_and(|e| {
                    e.eq_ignore_ascii_case("apk") || e.eq_ignore_ascii_case("xapk")
                }) {
                    if let Some(running) = instances.iter().find(|i| is_online(i.metrics.state)) {
                        self.spawn_post(
                            format!("/api/v1/instances/{}/install-apk", running.config.id),
                            Some(build_install_apk_payload(&path.to_string_lossy())),
                            format!("Installed APK on {}", running.config.name),
                        );
                    }
                }
            }
        }

        // 1. SINGLE CLEAN 40px FRAMELESS TITLE BAR (whisper hairline bottom divider, NO 4-sided box!)
        egui::TopBottomPanel::top("header_bar")
            .exact_height(40.0)
            .frame(
                egui::Frame::new()
                    .fill(p.rail)
                    .inner_margin(egui::Margin::symmetric(14, 4)),
            )
            .show(ctx, |ui| {
                let hr = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(hr.left() - 14.0, hr.bottom() + 4.0),
                        Pos2::new(hr.right() + 14.0, hr.bottom() + 4.0),
                    ],
                    Stroke::new(1.0, p.divider),
                );
                ui.horizontal_centered(|ui| {
                    if let Some(ref tex) = self.brand_tex {
                        ui.add(
                            egui::Image::new(tex)
                                .fit_to_exact_size(Vec2::splat(20.0))
                                .corner_radius(CornerRadius::same(5)),
                        );
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                        paint_icon(ui.painter(), r, Icon::BrandA, p.accent);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("AetherDroid")
                            .font(semibold_font(13.5))
                            .color(p.text),
                    );
                    if self.qa_fixture_mode && !self.showcase_mode {
                        ui.add_space(8.0);
                        metadata_tag(
                            ui,
                            &p,
                            "Offline QA fixture",
                            Some((p.accent_soft, p.accent)),
                        );
                    } else if !daemon_online && !self.showcase_mode {
                        ui.add_space(8.0);
                        metadata_tag(
                            ui,
                            &p,
                            if self.inline_error.is_some() {
                                "Daemon offline"
                            } else {
                                "Connecting…"
                            },
                            Some((p.warn_soft, p.warn)),
                        );
                    }

                    // Native frameless drag-to-move & double-click maximize spacer
                    let drag_w = (ui.available_width() - 215.0).max(24.0);
                    let (_dr, drag_resp) =
                        ui.allocate_exact_size(Vec2::new(drag_w, 30.0), Sense::click_and_drag());
                    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    if drag_resp.double_clicked() {
                        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                    }

                    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if win_control_btn(ui, &p, Icon::Close, true, "Close").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if win_control_btn(
                            ui,
                            &p,
                            if is_max {
                                Icon::Restore
                            } else {
                                Icon::Maximize
                            },
                            false,
                            if is_max { "Restore" } else { "Maximize" },
                        )
                        .clicked()
                        {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                        }
                        if win_control_btn(ui, &p, Icon::Minimize, false, "Minimize").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                        }
                        ui.add_space(4.0);
                        if icon_ghost_btn(
                            ui,
                            &p,
                            Icon::Settings,
                            self.global_modal_open,
                            "Application settings",
                        )
                        .clicked()
                        {
                            self.global_modal_open = true;
                        }
                        if icon_ghost_btn(
                            ui,
                            &p,
                            Icon::Bell,
                            self.show_notifications,
                            "Notifications",
                        )
                        .clicked()
                        {
                            self.show_notifications = !self.show_notifications;
                        }
                    });
                });
            });

        // 2. NARROW WINDOWS 11 FLUENT LEFT RAIL (`64px`, 4 clean destinations, 3px blue active bar)
        if !self.showcase_mode {
            egui::SidePanel::left("nav_rail")
                .exact_width(64.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(p.rail)
                        .inner_margin(egui::Margin::symmetric(6, 10)),
                )
                .show(ctx, |ui| {
                    let rr = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            Pos2::new(rr.right() + 6.0, rr.top() - 10.0),
                            Pos2::new(rr.right() + 6.0, rr.bottom() + 10.0),
                        ],
                        Stroke::new(1.0, p.divider),
                    );
                    ui.vertical_centered(|ui| {
                        for (tab, icon, label) in [
                            (RailTab::Devices, Icon::Devices, "Devices"),
                            (RailTab::Images, Icon::Layers, "Images"),
                            (RailTab::Remote, Icon::Remote, "Remote"),
                            (RailTab::Tools, Icon::Tools, "Tools"),
                        ] {
                            if rail_nav_item(ui, &p, icon, label, self.rail == tab, 52.0).clicked()
                            {
                                self.rail = tab;
                            }
                            ui.add_space(4.0);
                        }
                    });
                });
        }

        // 3. QUIET FOOTER STATUS BAR (`32px`, single top hairline — NO 4-sided box!)
        egui::TopBottomPanel::bottom("footer_bar")
            .exact_height(32.0)
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(16, 4)),
            )
            .show(ctx, |ui| {
                let fr = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(fr.left() - 16.0, fr.top() - 4.0),
                        Pos2::new(fr.right() + 16.0, fr.top() - 4.0),
                    ],
                    Stroke::new(1.0, p.divider),
                );
                ui.horizontal_centered(|ui| {
                    let running_cnt = instances
                        .iter()
                        .filter(|i| is_online(i.metrics.state))
                        .count();
                    let dev_word = if instances.len() == 1 {
                        "device"
                    } else {
                        "devices"
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} {dev_word} · {running_cnt} running",
                            instances.len()
                        ))
                        .size(12.0)
                        .color(p.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if subtle_button(ui, &p, None, "Manage groups").clicked() {
                            self.manage_groups_open = true;
                        }
                    });
                });
            });

        // 4. CENTRAL WORKSPACE
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                if self.showcase_mode {
                    render_component_showcase(ui, &p, &mut self.showcase_state);
                    return;
                }
                // Non-intrusive global daemon disconnection recovery banner whenever daemon_online == false
                if !daemon_online {
                    if !self.qa_fixture_mode && next_retry_secs.is_some() {
                        ctx.request_repaint_after(Duration::from_millis(500));
                    }
                    match reconnect_banner(
                        ui,
                        &p,
                        &daemon_diag.endpoint,
                        daemon_diag.reconnecting,
                        daemon_diag.retry_attempt,
                        daemon_diag.next_retry_secs,
                        daemon_diag.last_error.as_deref(),
                        daemon_diag.can_reconnect,
                    ) {
                        ReconnectBannerAction::Reconnect => self.trigger_manual_reconnect(),
                        ReconnectBannerAction::Diagnostics => {
                            self.global_tab = GlobalTab::Diagnostics;
                            self.global_modal_open = true;
                        }
                        ReconnectBannerAction::None => {}
                    }
                    ui.add_space(10.0);
                }
                match self.rail {
                    RailTab::Devices => self.render_device_manager(ui, ctx, &p, &instances),
                    RailTab::Images => self.render_images_manager(ui, &p, &instances, &images),
                    RailTab::Remote => self.render_remote(
                        ui,
                        &p,
                        &instances,
                        &link_cfg,
                        &link_devices,
                        &pairing_code,
                        &pairing_uri,
                    ),
                    RailTab::Tools => {
                        self.render_tools(ui, ctx, &p, &instances, &host, &audit_logs)
                    }
                }
            });

        // Notification popover
        if self.show_notifications {
            egui::Area::new(egui::Id::new("notif_popover"))
                .anchor(egui::Align2::RIGHT_TOP, [-14.0, 50.0])
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.border_strong))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_width(300.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Notifications").strong().size(13.5));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("Close").clicked() {
                                            self.show_notifications = false;
                                        }
                                    },
                                );
                            });
                            ui.separator();
                            if notifications.is_empty() {
                                ui.label(
                                    RichText::new("No recent activity.")
                                        .size(12.5)
                                        .color(p.muted),
                                );
                            } else {
                                for n in notifications.iter().rev().take(8) {
                                    ui.label(RichText::new(n).size(12.5).color(p.text_sec));
                                }
                            }
                        });
                });
        }

        // MODALS
        let host_cores = host
            .as_ref()
            .and_then(|v| v.pointer("/host/logical_cores"))
            .and_then(|v| v.as_u64())
            .unwrap_or(8) as u32;
        let host_ram_gb = host
            .as_ref()
            .and_then(|v| v.pointer("/host/total_ram_mb"))
            .and_then(|v| v.as_u64())
            .unwrap_or(16384) as u32
            / 1024;

        let active_dl = self.installing_image.lock().clone();
        match show_create_device_modal(
            ctx,
            &mut self.create_modal,
            &images,
            active_dl.as_deref(),
            &p,
            host_cores,
            host_ram_gb,
        ) {
            ModalAction::CreateDevices(st) => {
                let c = self.client.clone();
                let s = self.shared.clone();
                std::thread::spawn(move || {
                    let mut ok = 0u32;
                    let mut err = None;
                    for idx in 0..st.count {
                        let base = if st.name.trim().is_empty() {
                            st.android_ver.label()
                        } else {
                            st.name.trim()
                        };
                        let nm = if st.count > 1 {
                            format!("{base}-{}", idx + 1)
                        } else {
                            base.to_string()
                        };
                        match c.post_json("/api/v1/instances", Some(create_payload_json(&st, nm))) {
                            Ok(_) => ok += 1,
                            Err(e) => err = Some(e),
                        }
                    }
                    let msg = match err {
                        None => format!("Created {ok} device(s)"),
                        Some(e) => format!("Created {ok}/{}; error: {e}", st.count),
                    };
                    let mut g = s.lock();
                    g.notifications.push(msg.clone());
                    g.toast = Some((msg, Instant::now()));
                });
            }
            ModalAction::DownloadImage(img_id) => {
                self.spawn_install_image(img_id);
            }
            _ => {}
        }

        let mut pending_trim: Option<String> = None;
        if let Some(ref mut dm) = self.device_modal {
            match show_device_settings_modal(ctx, dm, &p) {
                ModalAction::SaveDeviceSettings(st) => {
                    let id = st.id.clone();
                    let patch = update_config_json(&st);
                    let mode = st.mode.clone();
                    let c = self.client.clone();
                    let s = self.shared.clone();
                    std::thread::spawn(move || {
                        let r1 = c.post_json(
                            &format!("/api/v1/instances/{id}/mode"),
                            Some(json!({ "mode": mode })),
                        );
                        let r2 =
                            c.post_json(&format!("/api/v1/instances/{id}/config"), Some(patch));
                        let msg = match (r1, r2) {
                            (Ok(_), Ok(_)) => "Device settings saved".into(),
                            (Err(e), _) | (_, Err(e)) => format!("Save failed: {e}"),
                        };
                        let mut g = s.lock();
                        g.notifications.push(msg.clone());
                        g.toast = Some((msg, Instant::now()));
                    });
                }
                ModalAction::TrimMemory(id) => pending_trim = Some(id),
                _ => {}
            }
            if !dm.open {
                self.device_modal = None;
            }
        }
        if let Some(id) = pending_trim {
            self.spawn_post(
                format!("/api/v1/instances/{id}/trim"),
                None,
                "Memory optimization applied".into(),
            );
        }

        if let ModalAction::ApplyArrange(st) =
            show_arrange_windows_modal(ctx, &mut self.arrange_modal, &monitors, &p)
        {
            self.prefs.batch_interval_secs = st.batch_interval_secs as u64;
            let layout = if st.cascade { "cascade" } else { "grid" };
            let detail = if st.cascade {
                "Arranged emulator windows (cascade)".to_string()
            } else {
                format!(
                    "Arranged emulator windows (grid · {}/row · {}px gap)",
                    st.per_row, st.spacing
                )
            };
            self.show_toast(format!("Arranging emulator windows ({layout})…"));
            self.spawn_post(
                "/api/v1/windows/arrange".into(),
                Some(json!({
                    "layout": layout,
                    "per_row": st.per_row,
                    "auto_resize": st.auto_resize,
                    "keep_in_bounds": st.keep_in_bounds,
                    "monitor": st.monitor_idx,
                    "spacing": st.spacing
                })),
                detail,
            );
        }

        if let Some((del_id, del_name)) = show_delete_modal(ctx, &mut self.confirm_delete, &p) {
            self.open_emulators.remove(&del_id);
            self.selected_ids.remove(&del_id);
            self.spawn_delete(
                format!("/api/v1/instances/{del_id}"),
                format!("Deleted {del_name}"),
            );
        }

        if let Some((ren_id, mut new_name)) = self.rename_modal.clone() {
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            egui::Modal::new(egui::Id::new("rename_modal")).show(ctx, |ui| {
                ui.set_width(370.0);
                if dialog_header(ui, &p, "Rename device", None) {
                    close = true;
                }
                fluent_text_field(ui, &p, &mut new_name, "Device name", 346.0);
                dialog_footer(ui, &p, |ui| {
                    if secondary_button(ui, &p, None, "Cancel", true).clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, &p, None, "Save", !new_name.trim().is_empty())
                            .clicked()
                        {
                            self.spawn_post(
                                format!("/api/v1/instances/{ren_id}/config"),
                                Some(json!({ "name": new_name.trim() })),
                                format!("Renamed to {}", new_name.trim()),
                            );
                            close = true;
                        }
                    });
                });
            });
            self.rename_modal = if close {
                None
            } else {
                Some((ren_id, new_name))
            };
        }

        if let Some((gid, mut gname)) = self.group_modal.clone() {
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            egui::Modal::new(egui::Id::new("group_modal")).show(ctx, |ui| {
                ui.set_width(370.0);
                if dialog_header(ui, &p, "Move to group", None) {
                    close = true;
                }
                fluent_text_field(ui, &p, &mut gname, "e.g. Gaming, AFK Farm", 346.0);
                dialog_footer(ui, &p, |ui| {
                    if secondary_button(ui, &p, None, "Cancel", true).clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, &p, None, "Save", true).clicked() {
                            let val = if gname.trim().is_empty() {
                                Value::Null
                            } else {
                                json!(gname.trim())
                            };
                            self.spawn_post(
                                format!("/api/v1/instances/{gid}/group"),
                                Some(json!({ "group": val })),
                                "Updated device group".into(),
                            );
                            close = true;
                        }
                    });
                });
            });
            self.group_modal = if close { None } else { Some((gid, gname)) };
        }

        if self.manage_groups_open {
            let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            egui::Modal::new(egui::Id::new("manage_groups_modal")).show(ctx, |ui| {
                ui.set_width(380.0);
                if dialog_header(ui, &p, "Device groups", None) {
                    close = true;
                }
                let mut groups: BTreeSet<String> = BTreeSet::new();
                for i in &instances {
                    if let Some(ref g) = i.config.group {
                        groups.insert(g.clone());
                    }
                }
                if groups.is_empty() {
                    ui.label(
                        RichText::new("No groups yet. Use a device's ... menu to assign one.")
                            .size(12.5)
                            .color(p.muted),
                    );
                } else {
                    if subtle_button(ui, &p, None, "All devices").clicked() {
                        self.active_group = None;
                        close = true;
                    }
                    for g in groups {
                        if subtle_button(ui, &p, None, &g).clicked() {
                            self.active_group = Some(g);
                            close = true;
                        }
                    }
                }
                dialog_footer(ui, &p, |ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, &p, None, "Done", true).clicked() {
                            close = true;
                        }
                    });
                });
            });
            if close {
                self.manage_groups_open = false;
            }
        }

        match show_global_settings_modal(
            ctx,
            &mut self.global_modal_open,
            &mut self.global_tab,
            &mut self.prefs,
            &audit_logs,
            &hw_encoder,
            &daemon_diag,
            &p,
        ) {
            ModalAction::RunWhpxTest => {
                self.spawn_post(
                    "/api/v1/whpx/selftest".into(),
                    None,
                    "WHPX hypervisor self-test passed".into(),
                );
            }
            ModalAction::ReconnectDaemon => {
                self.trigger_manual_reconnect();
            }
            _ => {}
        }

        if let Some(msg) = toast_txt {
            egui::Area::new(egui::Id::new("toast"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-16.0, -44.0])
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.accent))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(14, 8))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).color(p.text).size(13.0));
                        });
                });
        }

        // Native GPU framebuffer capture for deterministic visual QA (`--screenshot <path.png>`)
        if let Some(ref out_path) = self.qa_screenshot_path.clone() {
            let live_ready = self.qa_fixture_mode
                || self.showcase_mode
                || (daemon_online
                    && (!instances.is_empty() || !images.is_empty())
                    && !self.shared.lock().keymap_templates.is_empty());
            if live_ready || self.qa_frame_count >= 180 {
                self.qa_frame_count = self.qa_frame_count.max(200) + 1;
                if self.qa_frame_count == 204 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                        egui::UserData::default(),
                    ));
                }
                if self.qa_frame_count <= 212 {
                    ctx.request_repaint();
                }
            } else {
                self.qa_frame_count += 1;
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            let captured = ctx.input(|i| {
                i.events.iter().find_map(|ev| match ev {
                    egui::Event::Screenshot { image, .. } => Some(image.clone()),
                    _ => None,
                })
            });
            if let Some(img) = captured {
                let rgba: Vec<u8> = img.pixels.iter().flat_map(|px| px.to_array()).collect();
                let _ = image::save_buffer(
                    out_path,
                    &rgba,
                    img.size[0] as u32,
                    img.size[1] as u32,
                    image::ColorType::Rgba8,
                );
                self.qa_screenshot_path = None;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }
}

impl AetherApp {
    /// A. Direction C Hybrid Device Manager (MuMuPlayer calmness + LDPlayer power + Win11 Fluent craft)
    fn render_device_manager(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        instances: &[InstanceView],
    ) {
        if let Some((is_err, msg)) = self.lab_safety.active_banner_message() {
            if is_err {
                error_banner(ui, p, true, &msg);
            } else {
                warn_banner(ui, p, &msg);
            }
            ui.add_space(8.0);
        }
        if let Some(ref err_msg) = self.inline_error.clone() {
            let daemon_online = self.shared.lock().daemon_online;
            let dup_with_reconnect = !daemon_online
                && self.shared.lock().daemon_last_error.as_deref() == Some(err_msg.as_str());
            if !dup_with_reconnect {
                error_banner(ui, p, true, err_msg);
                ui.add_space(10.0);
            }
        }

        // 1. Clean single-row Action Toolbar (always-available search on wide windows)
        ui.horizontal(|ui| {
            if accent_btn(ui, p, Some(Icon::Plus), "New device").clicked() {
                self.create_modal.open = true;
            }
            if secondary_button(ui, p, Some(Icon::Clone), "Clone", !instances.is_empty()).clicked()
            {
                let target = self
                    .selected_ids
                    .iter()
                    .next()
                    .and_then(|sid| instances.iter().find(|i| i.config.id.to_string() == *sid))
                    .or_else(|| instances.first());
                if let Some(inst) = target {
                    let copy_name = format!("{}-Copy", inst.config.name);
                    self.show_toast(format!("Cloning {} → {copy_name}…", inst.config.name));
                    self.spawn_post(
                        format!("/api/v1/instances/{}/clone", inst.config.id),
                        Some(json!({ "name": copy_name })),
                        format!("Cloned {} → {}-Copy", inst.config.name, inst.config.name),
                    );
                }
            }
            if secondary_btn(ui, p, Some(Icon::Arrange), "Arrange").clicked() {
                self.arrange_modal.open = true;
            }

            let wide = ui.available_width() > 360.0;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_ghost_btn(ui, p, Icon::Grid, self.grid_view, "Preview grid view").clicked()
                {
                    self.grid_view = true;
                }
                if icon_ghost_btn(ui, p, Icon::List, !self.grid_view, "Compact list view").clicked()
                {
                    self.grid_view = false;
                }
                if icon_ghost_btn(
                    ui,
                    p,
                    Icon::Sort,
                    self.sort_by != SortBy::Name,
                    &format!("Sort: {} (click to cycle)", self.sort_by.label()),
                )
                .clicked()
                {
                    self.sort_by = self.sort_by.next();
                }
                if wide || self.search_open {
                    fluent_search_field(ui, p, &mut self.search_query, "Search devices…", 184.0);
                } else if icon_ghost_btn(ui, p, Icon::Search, self.search_open, "Search (Ctrl+F)")
                    .clicked()
                {
                    self.search_open = !self.search_open;
                }
            });
        });

        // 2. Quiet Group Filter Strip (shown whenever any device belongs to a group)
        let mut groups: BTreeSet<String> = BTreeSet::new();
        for inst in instances {
            if let Some(ref g) = inst.config.group {
                if !g.trim().is_empty() {
                    groups.insert(g.clone());
                }
            }
        }
        if !groups.is_empty() {
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if filter_pill(ui, p, "All", self.active_group.is_none()).clicked() {
                    self.active_group = None;
                }
                for grp in &groups {
                    let active = self.active_group.as_deref() == Some(grp.as_str());
                    if filter_pill(ui, p, grp, active).clicked() {
                        self.active_group = if active { None } else { Some(grp.clone()) };
                    }
                }
            });
        }

        // 3. Contextual Batch Action Bar (appears smoothly ONLY when >=1 device is checked)
        if !self.selected_ids.is_empty() {
            ui.add_space(8.0);
            let ids: Vec<String> = self.selected_ids.iter().cloned().collect();
            let count = ids.len();
            egui::Frame::new()
                .fill(p.accent_soft)
                .corner_radius(CornerRadius::same(7))
                .inner_margin(egui::Margin::symmetric(12, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!("{count} selected"))
                                .font(semibold_font(12.5))
                                .color(p.text),
                        );
                        ui.add_space(6.0);
                        if secondary_button(ui, p, Some(Icon::Play), "Start", true).clicked() {
                            self.try_batch_start(ids.clone(), instances);
                        }
                        if secondary_button(ui, p, Some(Icon::Restart), "Restart", true).clicked() {
                            self.try_batch_restart(ids.clone(), instances);
                        }
                        if secondary_button(ui, p, Some(Icon::Stop), "Stop", true).clicked() {
                            for id in &ids {
                                self.open_emulators.remove(id);
                            }
                            self.show_toast(format!("Stopping {count} selected device(s)…"));
                            self.spawn_post(
                                "/api/v1/instances/batch/stop".into(),
                                Some(build_batch_stop_payload(&ids)),
                                format!("Stopped {count} selected device(s)"),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if subtle_button(ui, p, None, "Clear").clicked() {
                                self.selected_ids.clear();
                            }
                        });
                    });
                });
        }

        ui.add_space(10.0);

        let q = self.search_query.to_lowercase();
        let mut filtered: Vec<&InstanceView> = instances
            .iter()
            .filter(|i| {
                let q_ok = q.is_empty() || i.config.name.to_lowercase().contains(&q);
                let g_ok = self.active_group.is_none() || i.config.group == self.active_group;
                q_ok && g_ok
            })
            .collect();
        match self.sort_by {
            SortBy::Name => filtered.sort_by(|a, b| {
                a.config
                    .name
                    .to_lowercase()
                    .cmp(&b.config.name.to_lowercase())
            }),
            SortBy::Status => filtered.sort_by(|a, b| {
                is_online(b.metrics.state)
                    .cmp(&is_online(a.metrics.state))
                    .then_with(|| {
                        a.config
                            .name
                            .to_lowercase()
                            .cmp(&b.config.name.to_lowercase())
                    })
            }),
            SortBy::Memory => filtered.sort_by(|a, b| b.config.ram_mb.cmp(&a.config.ram_mb)),
        }

        if filtered.is_empty() {
            let daemon_online = self.shared.lock().daemon_online;
            let (title, sub, cta) = if !daemon_online && instances.is_empty() {
                (
                    "Connecting to AetherDroid service…",
                    "Starting local virtualization daemon. Your devices will appear automatically.",
                    None,
                )
            } else if instances.is_empty() {
                (
                    "No Android devices yet",
                    "Create your first AetherOS 16 device to launch Android apps and games.",
                    Some("New device"),
                )
            } else {
                (
                    "No matching devices",
                    "Try a different search query or clear the active group filter.",
                    None,
                )
            };
            if empty_state(ui, p, Icon::Devices, title, sub, cta) {
                self.create_modal.open = true;
            }
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.grid_view {
                let cols = ((ui.available_width() / 252.0) as usize).clamp(2, 4);
                egui::Grid::new("dev_grid")
                    .num_columns(cols)
                    .spacing([12.0, 12.0])
                    .show(ui, |ui| {
                        for (idx, inst) in filtered.iter().enumerate() {
                            self.render_device_grid_card(ui, ctx, p, idx, inst);
                            if (idx + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
            } else {
                for (idx, inst) in filtered.iter().enumerate() {
                    self.render_device_row(ui, ctx, p, idx, inst, idx + 1 == filtered.len());
                }
            }
        });
    }

    fn render_device_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        idx: usize,
        inst: &InstanceView,
        is_last: bool,
    ) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        let selected = self.selected_ids.contains(&id);
        let pad = self.prefs.density.row_pad();
        let (android_tag, edition_tag) = edition_badges(&inst.config.image_id);

        // Full-bleed subtle hover tint without 4-sided row borders!
        let row_rect_id = ui.make_persistent_id(("dev_row_hover", &id));
        let prev_hovered = ui.data(|d| d.get_temp::<bool>(row_rect_id).unwrap_or(false));
        let frame_fill = if selected {
            p.surface_active
        } else if prev_hovered {
            p.surface_hover
        } else {
            Color32::TRANSPARENT
        };

        let frame_resp = egui::Frame::new()
            .fill(frame_fill)
            .corner_radius(CornerRadius::same(7))
            .inner_margin(egui::Margin::symmetric(10, pad))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // 1. Clean 18x18 Fluent checkbox
                    let mut checked = selected;
                    if compact_checkbox(ui, p, &mut checked).clicked() {
                        if checked {
                            self.selected_ids.insert(id.clone());
                        } else {
                            self.selected_ids.remove(&id);
                        }
                    }
                    ui.add_space(8.0);

                    // 2. Refined 84x48 16:9 thumbnail (ZERO black `#0 / Powered Off` debug box!)
                    let (trect, tresp) =
                        ui.allocate_exact_size(Vec2::new(84.0, 48.0), Sense::click());
                    ui.painter().rect_filled(
                        trect,
                        CornerRadius::same(6),
                        if running {
                            p.surface_elevated
                        } else {
                            p.surface
                        },
                    );
                    if running {
                        if let Some(tex) = self.thumb_tex.get(&id) {
                            ui.painter().image(
                                tex.id(),
                                trect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(trect.center(), Vec2::splat(18.0)),
                                Icon::Devices,
                                p.accent,
                            );
                        }
                    } else {
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(trect.center(), Vec2::splat(17.0)),
                            Icon::Devices,
                            p.muted,
                        );
                    }
                    ui.painter().rect_stroke(
                        trect,
                        CornerRadius::same(6),
                        Stroke::new(1.0, p.divider),
                        StrokeKind::Inside,
                    );
                    // Crisp live corner indicator dot ONLY when running
                    if running {
                        let dot_c = Pos2::new(trect.right() - 7.0, trect.bottom() - 7.0);
                        ui.painter().circle_filled(dot_c, 4.8, p.rail);
                        ui.painter().circle_filled(dot_c, 3.4, p.online);
                    }
                    if tresp.clicked() && running {
                        self.open_emulator_window(inst, ctx);
                    }

                    ui.add_space(12.0);

                    // 3. Clean 2-line typographic metadata (ZERO 4-pill chip-soup!)
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            ui.label(
                                RichText::new(&inst.config.name)
                                    .font(semibold_font(14.0))
                                    .color(p.text),
                            );
                            let (dr, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
                            ui.painter().circle_filled(
                                dr.center(),
                                3.0,
                                if running { p.online } else { p.disabled },
                            );
                            let state_txt = if running {
                                if inst.metrics.current_fps > 1.0 {
                                    format!("Running · {:.0} FPS", inst.metrics.current_fps)
                                } else {
                                    "Running".into()
                                }
                            } else {
                                "Stopped".into()
                            };
                            ui.label(RichText::new(state_txt).size(12.0).color(if running {
                                p.online
                            } else {
                                p.muted
                            }));
                            if let Some(ref grp) = inst.config.group {
                                if !grp.trim().is_empty() {
                                    ui.label(
                                        RichText::new(format!("· {grp}")).size(11.5).color(p.muted),
                                    );
                                }
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            let is_aether = inst.config.image_id.starts_with("aetheros-");
                            let badge_fg = if is_aether {
                                if p.is_light {
                                    p.accent
                                } else {
                                    Color32::from_rgb(138, 208, 255)
                                }
                            } else {
                                p.text_sec
                            };
                            let badge_label = match edition_tag {
                                Some(ed) => format!("{android_tag} · {ed}"),
                                None => android_tag.to_string(),
                            };
                            metadata_tag(
                                ui,
                                p,
                                &badge_label,
                                if is_aether {
                                    Some((p.accent_soft, badge_fg))
                                } else {
                                    None
                                },
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{} cores · {} GB · {}×{}",
                                    inst.config.vcpus,
                                    (inst.config.ram_mb / 1024).max(1),
                                    inst.config.display.width,
                                    inst.config.display.height
                                ))
                                .size(12.0)
                                .color(p.muted),
                            );
                        });
                    });

                    // 4. Right actions: subtle quick Settings + circular Play/Open + overflow menu
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let menu_resp = icon_ghost_btn(ui, p, Icon::More, false, "More actions");
                        menu_resp
                            .context_menu(|ui| self.render_device_context_menu(ui, ctx, p, inst));
                        if menu_resp.clicked() {
                            ui.memory_mut(|m| m.open_popup(menu_resp.id));
                        }
                        egui::popup_below_widget(
                            ui,
                            menu_resp.id,
                            &menu_resp,
                            egui::PopupCloseBehavior::CloseOnClick,
                            |ui| {
                                ui.set_min_width(184.0);
                                self.render_device_context_menu(ui, ctx, p, inst);
                            },
                        );

                        ui.add_space(4.0);
                        if running {
                            if circle_action_button(
                                ui,
                                p,
                                Icon::Monitor,
                                p.online_soft,
                                p.online,
                                "Open emulator window",
                            )
                            .clicked()
                            {
                                self.open_emulator_window(inst, ctx);
                            }
                        } else if circle_action_button(
                            ui,
                            p,
                            Icon::Play,
                            if p.is_light {
                                Color32::from_rgb(226, 232, 240)
                            } else {
                                p.surface_elevated
                            },
                            p.text,
                            "Start device",
                        )
                        .clicked()
                        {
                            self.try_start_instance(inst);
                        }

                        if prev_hovered {
                            ui.add_space(4.0);
                            if icon_ghost_btn(ui, p, Icon::Settings, false, "Device settings")
                                .clicked()
                            {
                                self.device_modal = Some(DeviceSettingsState::from_instance(inst));
                            }
                        }
                    });
                });
            });

        let now_hovered = ui.rect_contains_pointer(frame_resp.response.rect);
        ui.data_mut(|d| d.insert_temp(row_rect_id, now_hovered));
        let _ = idx;

        if !is_last {
            let r = ui.available_rect_before_wrap();
            ui.painter().line_segment(
                [
                    Pos2::new(r.left() + 10.0, r.top()),
                    Pos2::new(r.right() - 10.0, r.top()),
                ],
                Stroke::new(1.0, p.divider),
            );
        }
    }

    fn render_device_grid_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        _idx: usize,
        inst: &InstanceView,
    ) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        let (android_tag, _) = edition_badges(&inst.config.image_id);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.divider))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(228.0);
                    let (trect, tresp) =
                        ui.allocate_exact_size(Vec2::new(228.0, 128.0), Sense::click());
                    ui.painter()
                        .rect_filled(trect, CornerRadius::same(6), p.input_bg);
                    if running {
                        if let Some(tex) = self.thumb_tex.get(&id) {
                            ui.painter().image(
                                tex.id(),
                                trect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );
                        } else {
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(trect.center(), Vec2::splat(24.0)),
                                Icon::Devices,
                                p.accent,
                            );
                        }
                        let pill = Rect::from_min_size(
                            Pos2::new(trect.left() + 7.0, trect.bottom() - 23.0),
                            Vec2::new(56.0, 17.0),
                        );
                        ui.painter().rect_filled(
                            pill,
                            CornerRadius::same(4),
                            Color32::from_black_alpha(175),
                        );
                        ui.painter().text(
                            pill.center(),
                            egui::Align2::CENTER_CENTER,
                            "● LIVE",
                            semibold_font(9.5),
                            p.online,
                        );
                    } else {
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(trect.center(), Vec2::splat(22.0)),
                            Icon::Devices,
                            p.muted,
                        );
                    }
                    if tresp.clicked() && running {
                        self.open_emulator_window(inst, ctx);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new(&inst.config.name)
                                    .font(semibold_font(13.5))
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{android_tag} · {} GB",
                                    (inst.config.ram_mb / 1024).max(1)
                                ))
                                .size(11.5)
                                .color(p.muted),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if running {
                                if icon_square_btn(
                                    ui,
                                    p,
                                    Icon::Monitor,
                                    p.online_soft,
                                    p.online,
                                    "Open window",
                                )
                                .clicked()
                                {
                                    self.open_emulator_window(inst, ctx);
                                }
                            } else if icon_square_btn(
                                ui,
                                p,
                                Icon::Play,
                                p.surface_hover,
                                p.text,
                                "Start",
                            )
                            .clicked()
                            {
                                self.try_start_instance(inst);
                            }
                        });
                    });
                });
            });
    }

    fn render_device_context_menu(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        inst: &InstanceView,
    ) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        if running && context_menu_item(ui, p, Icon::Monitor, "Open window", false).clicked() {
            self.open_emulator_window(inst, ctx);
            ui.close_menu();
        }
        if context_menu_item(
            ui,
            p,
            if running { Icon::Stop } else { Icon::Play },
            if running { "Shut down" } else { "Start" },
            false,
        )
        .clicked()
        {
            if running {
                self.open_emulators.remove(&id);
                self.spawn_post(
                    format!("/api/v1/instances/{id}/stop"),
                    None,
                    format!("Stopped {}", inst.config.name),
                );
            } else {
                self.try_start_instance(inst);
            }
            ui.close_menu();
        }
        if running && context_menu_item(ui, p, Icon::Restart, "Restart", false).clicked() {
            self.try_restart_instance(inst);
            ui.close_menu();
        }
        ui.separator();
        if context_menu_item(ui, p, Icon::Settings, "Device settings", false).clicked() {
            self.device_modal = Some(DeviceSettingsState::from_instance(inst));
            ui.close_menu();
        }
        if context_menu_item(ui, p, Icon::Sliders, "Rename", false).clicked() {
            self.rename_modal = Some((id.clone(), inst.config.name.clone()));
            ui.close_menu();
        }
        if context_menu_item(ui, p, Icon::Clone, "Clone", false).clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/clone"),
                Some(json!({ "name": format!("{}-Copy", inst.config.name) })),
                format!("Cloned {}", inst.config.name),
            );
            ui.close_menu();
        }
        if context_menu_item(ui, p, Icon::Layers, "Snapshot", false).clicked() {
            self.try_create_snapshot(id.clone());
            ui.close_menu();
        }
        if context_menu_item(ui, p, Icon::Disk, "Backup device", false).clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/backup"),
                None,
                format!("Backup created for {}", inst.config.name),
            );
            ui.close_menu();
        }
        if context_menu_item(ui, p, Icon::Folder, "Move to group", false).clicked() {
            self.group_modal = Some((id.clone(), inst.config.group.clone().unwrap_or_default()));
            ui.close_menu();
        }
        if context_menu_item(ui, p, Icon::Folder, "Open folder", false).clicked() {
            let dir = self.client.data_dir.join("instances").join(&id);
            let _ = std::process::Command::new("explorer").arg(dir).spawn();
            ui.close_menu();
        }
        ui.separator();
        if context_menu_item(ui, p, Icon::Trash, "Delete", true).clicked() {
            self.confirm_delete = Some((id, inst.config.name.clone()));
            ui.close_menu();
        }
    }

    /// B. Dedicated Android Image Manager (honest separation of AetherOS 16 vs SDK Compatibility)
    fn render_images_manager(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        images: &[Value],
    ) {
        let active_dl = self.installing_image.lock().clone();
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Android Images")
                        .font(semibold_font(17.0))
                        .color(p.text),
                );
                ui.label(
                    RichText::new("Manage independent source-built AetherOS images and external SDK compatibility images.")
                        .size(12.5)
                        .color(p.muted),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                segmented_control(
                    ui,
                    p,
                    &mut self.image_filter,
                    &[
                        (ImageSourceFilter::All, "All"),
                        (ImageSourceFilter::AetherOs, "AetherOS"),
                        (ImageSourceFilter::SdkCompat, "SDK Compat"),
                    ],
                );
            });
        });
        ui.add_space(12.0);

        let filtered: Vec<&Value> = images
            .iter()
            .filter(|img| {
                let rt = img
                    .get("runtime")
                    .and_then(|v| v.as_str())
                    .unwrap_or("sdk_compatibility");
                let is_aether = rt == "aether_runtime" || rt == "crosvm_whpx";
                match self.image_filter {
                    ImageSourceFilter::All => true,
                    ImageSourceFilter::AetherOs => is_aether,
                    ImageSourceFilter::SdkCompat => !is_aether,
                }
            })
            .collect();

        egui::ScrollArea::vertical().show(ui, |ui| {
            if filtered.is_empty() {
                empty_state(
                    ui,
                    p,
                    Icon::Layers,
                    "No Android images in this category",
                    "Connect to the AetherDroid daemon to view installed AetherOS 16 and SDK compatibility images.",
                    None,
                );
            } else {
                settings_group(ui, p, |ui| {
                    for (idx, img) in filtered.iter().enumerate() {
                        let id = img.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let name = img.get("display_name").and_then(|v| v.as_str()).unwrap_or(id);
                        let api = img.get("api_level").and_then(|v| v.as_u64());
                        let installed = img.get("installed").and_then(|v| v.as_bool()).unwrap_or(false);
                        let avail = img
                            .get("availability")
                            .and_then(|v| v.as_str())
                            .unwrap_or(if installed { "installed" } else { "downloadable" });
                        let play = img.get("play_store_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
                        let arm64 = img.get("arm64_translation").and_then(|v| v.as_bool()).unwrap_or(false);
                        let arm32 = img.get("arm32_supported").and_then(|v| v.as_bool()).unwrap_or(false);
                        let root = img.get("root_supported").and_then(|v| v.as_bool()).unwrap_or(false);
                        let runtime = img.get("runtime").and_then(|v| v.as_str()).unwrap_or("sdk_compatibility");
                        let is_aether_os = runtime == "aether_runtime" || runtime == "crosvm_whpx";
                        let dl_mb = img.get("download_size_mb").and_then(|v| v.as_u64()).unwrap_or(1500);
                        let patch = img.get("security_patch").and_then(|v| v.as_str()).unwrap_or("—");
                        let is_dl = active_dl.as_deref() == Some(id);

                        let api_txt = api.map(|a| format!("API {a}")).unwrap_or_else(|| "AOSP".into());
                        let arch_txt = match (arm64, arm32) {
                            (true, true) => "x86_64 · ARM64 · ARM32",
                            (true, false) => "x86_64 · ARM64",
                            _ => "x86_64",
                        };
                        let play_txt = if play { "Google Play" } else { "No Google Play" };
                        let root_txt = if root { "Rootable" } else { "Release-signed" };
                        let sub = format!(
                            "{api_txt} · {arch_txt} · {play_txt} · {root_txt} · {:.1} GB · Patch {patch}",
                            dl_mb as f32 / 1024.0
                        );

                        settings_group_row(ui, p, name, Some(&sub), idx + 1 == filtered.len(), |ui| {
                            if is_dl {
                                ui.label(RichText::new("Downloading…").size(12.0).color(p.accent));
                                loading_spinner(ui, p, 15.0);
                            } else if installed {
                                if !is_aether_os && secondary_button(ui, p, None, "Remove", true).clicked() {
                                    self.spawn_post(
                                        "/api/v1/images/uninstall".into(),
                                        Some(json!({ "image_id": id })),
                                        format!("Removed image {id}"),
                                    );
                                }
                                metadata_tag(ui, p, "Installed", Some((p.online_soft, p.online)));
                            } else if avail == "manual_sdk_download" {
                                metadata_tag(ui, p, "Manual SDK", Some((p.warn_soft, p.warn)));
                            } else if !is_aether_os
                                && secondary_button(ui, p, Some(Icon::Download), "Download", active_dl.is_none()).clicked()
                            {
                                self.spawn_install_image(id.to_string());
                            } else if is_aether_os {
                                metadata_tag(ui, p, "Source build", None);
                            }
                            if is_aether_os {
                                metadata_tag(ui, p, "AetherOS", Some((p.accent_soft, p.accent)));
                            } else {
                                metadata_tag(ui, p, "SDK Compat", None);
                            }
                        });
                    }
                });
            }

            section_label(ui, p, "Local APK Packages (64-bit x86_64 + ARM64 Digitalis only)");
            ui.label(
                RichText::new(
                    "Note: AetherOS 16 supports 64-bit x86_64 and ARM64 (Digitalis) APKs. Legacy 32-bit-only ARM32/x86-32 APKs are unsupported.",
                )
                .size(11.5)
                .color(p.muted),
            );
            ui.add_space(6.0);
            let running = instances.iter().find(|i| is_online(i.metrics.state));
            if self.local_apks.is_empty() {
                ui.label(
                    RichText::new("Drop any .apk or .xapk file onto AetherDroid to install into a running device.")
                        .size(12.5)
                        .color(p.muted),
                );
            } else {
                settings_group(ui, p, |ui| {
                    for (idx, apk) in self.local_apks.iter().enumerate() {
                        let path = apk.path.clone();
                        let name = apk.name.clone();
                        settings_group_row(ui, p, &name, None, idx + 1 == self.local_apks.len(), |ui| {
                            if let Some(inst) = running {
                                if secondary_btn(ui, p, Some(Icon::Apk), "Install").clicked() {
                                    self.spawn_post(
                                        format!("/api/v1/instances/{}/install-apk", inst.config.id),
                                        Some(build_install_apk_payload(&path)),
                                        format!("Installed {name} on {}", inst.config.name),
                                    );
                                }
                            } else {
                                ui.label(
                                    RichText::new("Start a device to install")
                                        .size(12.0)
                                        .color(p.muted),
                                );
                            }
                        });
                    }
                });
            }
        });
    }

    /// C. Clean Fluent AetherLink Remote Control Tab (DEF-UI-010: explicit instance-scope checkboxes!)
    #[allow(clippy::too_many_arguments)]
    fn render_remote(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        link_cfg: &Option<Value>,
        devices: &[Value],
        pairing_code: &Option<String>,
        pairing_uri: &Option<String>,
    ) {
        let enabled = link_cfg
            .as_ref()
            .and_then(|v| v.get("enabled"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let desktop_auth = link_cfg
            .as_ref()
            .and_then(|v| v.get("full_desktop_mode_authorized"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        ui.label(
            RichText::new("AetherLink Remote")
                .font(semibold_font(17.0))
                .color(p.text),
        );
        ui.label(
            RichText::new("Connect AetherLink on Android over local Wi-Fi, USB, or Tailscale.")
                .size(12.5)
                .color(p.muted),
        );
        ui.add_space(14.0);

        settings_group(ui, p, |ui| {
            settings_group_row(
                ui,
                p,
                "AetherLink remote access",
                Some("Allow paired mobile devices to view and control running instances"),
                false,
                |ui| {
                    let mut en = enabled;
                    if toggle_switch(ui, p, &mut en).clicked() {
                        self.spawn_post(
                            "/api/v1/link/config".into(),
                            Some(json!({ "enabled": en, "full_desktop_mode_authorized": desktop_auth })),
                            if en { "AetherLink enabled".into() } else { "AetherLink disabled".into() },
                        );
                    }
                },
            );
            settings_group_row(
                ui,
                p,
                "Full Windows desktop mode",
                Some("Separately authorized remote desktop streaming and input"),
                true,
                |ui| {
                    let mut da = desktop_auth;
                    if toggle_switch(ui, p, &mut da).clicked() {
                        self.spawn_post(
                            "/api/v1/link/config".into(),
                            Some(json!({ "enabled": enabled, "full_desktop_mode_authorized": da })),
                            if da {
                                "Desktop Mode authorized".into()
                            } else {
                                "Desktop Mode revoked".into()
                            },
                        );
                    }
                },
            );
        });

        // DEF-UI-010: Explicit allowed_instances scope selector so paired controllers never hit 403 Forbidden
        if !self.pair_scope_customized
            && !instances.is_empty()
            && self.pair_allowed_instances.is_empty()
        {
            for inst in instances {
                self.pair_allowed_instances
                    .insert(inst.config.id.to_string());
            }
        }
        if !instances.is_empty() {
            section_label(ui, p, "Devices accessible to paired phone");
            settings_group(ui, p, |ui| {
                for (idx, inst) in instances.iter().enumerate() {
                    let id = inst.config.id.to_string();
                    let mut allowed = self.pair_allowed_instances.contains(&id);
                    settings_group_row(
                        ui,
                        p,
                        &inst.config.name,
                        Some(if is_online(inst.metrics.state) {
                            "Running · Ready for remote control"
                        } else {
                            "Stopped · Can be started remotely"
                        }),
                        idx + 1 == instances.len(),
                        |ui| {
                            if fluent_checkbox(ui, p, &mut allowed, Some("Allow")).clicked() {
                                self.pair_scope_customized = true;
                                if allowed {
                                    self.pair_allowed_instances.insert(id.clone());
                                } else {
                                    self.pair_allowed_instances.remove(&id);
                                }
                            }
                        },
                    );
                }
            });
        }

        let allowed_ids: Vec<String> = self.pair_allowed_instances.iter().cloned().collect();
        ui.horizontal(|ui| {
            let can_pair = !allowed_ids.is_empty() || desktop_auth;
            if primary_button(ui, p, Some(Icon::Remote), "Generate pairing code", can_pair)
                .clicked()
            {
                let c = self.client.clone();
                let s = self.shared.clone();
                let pair_body = build_pair_payload("controller", desktop_auth, &allowed_ids);
                std::thread::spawn(move || {
                    let _ = c.post_json(
                        "/api/v1/link/config",
                        Some(json!({ "enabled": true, "full_desktop_mode_authorized": desktop_auth })),
                    );
                    match c.post_json("/api/v1/link/pair", Some(pair_body)) {
                        Ok(v) => {
                            let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let uri = v
                                .get("pairing_uri")
                                .and_then(|x| x.as_str())
                                .map(|x| x.to_string());
                            let mut g = s.lock();
                            g.pairing_code = Some(code.clone());
                            g.pairing_uri = uri;
                            g.toast = Some((format!("Pairing code: {code}"), Instant::now()));
                        }
                        Err(e) => s.lock().toast = Some((format!("Pair error: {e}"), Instant::now())),
                    }
                });
            }
            if secondary_btn(ui, p, Some(Icon::Monitor), "Test desktop capture").clicked() {
                let c = self.client.clone();
                let s = self.shared.clone();
                std::thread::spawn(move || match c.fetch_image("/api/v1/link/desktop/screen.png") {
                    Ok(img) => {
                        let mut g = s.lock();
                        g.desktop_frame = Some(img);
                        g.toast = Some(("Desktop preview captured".into(), Instant::now()));
                    }
                    Err(e) => s.lock().toast = Some((format!("Desktop blocked: {e}"), Instant::now())),
                });
            }
        });

        let tls_port = link_cfg
            .as_ref()
            .and_then(|v| v.get("tls_port"))
            .and_then(|v| v.as_u64());
        let tls_fingerprint = link_cfg
            .as_ref()
            .and_then(|v| v.get("tls_fingerprint_sha256"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());

        if pairing_code.is_some() || tls_fingerprint.is_some() || pairing_uri.is_some() {
            ui.add_space(12.0);
            settings_group(ui, p, |ui| {
                if let Some(code) = pairing_code {
                    settings_group_row(
                        ui,
                        p,
                        "One-time pairing code",
                        Some("Enter this 6-digit code in AetherLink on Android"),
                        tls_fingerprint.is_none() && pairing_uri.is_none(),
                        |ui| {
                            ui.label(
                                RichText::new(code)
                                    .monospace()
                                    .strong()
                                    .size(20.0)
                                    .color(p.accent),
                            );
                        },
                    );
                }
                if let Some(uri) = pairing_uri {
                    settings_group_row(
                        ui,
                        p,
                        "Quick-pair URI & QR",
                        Some("Scan with AetherLink or paste into Quick pair URI for 1-step setup"),
                        tls_fingerprint.is_none(),
                        |ui| {
                            ui.horizontal(|ui| {
                                if let Ok(code) = qrcode::QrCode::new(uri.as_bytes()) {
                                    let w = code.width();
                                    let quiet = 2usize;
                                    let total = w + quiet * 2;
                                    let cell = 3.0f32;
                                    let size = total as f32 * cell;
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(size, size),
                                        egui::Sense::hover(),
                                    );
                                    let painter = ui.painter();
                                    painter.rect_filled(rect, 4.0, egui::Color32::WHITE);
                                    for y in 0..w {
                                        for x in 0..w {
                                            if code[(x, y)] == qrcode::Color::Dark {
                                                let min = rect.min
                                                    + egui::vec2(
                                                        (x + quiet) as f32 * cell,
                                                        (y + quiet) as f32 * cell,
                                                    );
                                                painter.rect_filled(
                                                    egui::Rect::from_min_size(
                                                        min,
                                                        egui::vec2(cell, cell),
                                                    ),
                                                    0.0,
                                                    egui::Color32::BLACK,
                                                );
                                            }
                                        }
                                    }
                                }
                                if secondary_btn(ui, p, None, "Copy URI").clicked() {
                                    ui.ctx().copy_text(uri.clone());
                                    self.shared.lock().toast = Some((
                                        "Copied AetherLink quick-pair URI".into(),
                                        Instant::now(),
                                    ));
                                }
                            });
                        },
                    );
                }
                if let Some(fp) = tls_fingerprint {
                    let sub = match tls_port {
                        Some(port) => {
                            format!("LAN HTTPS port {port} · paste into AetherLink TLS pin")
                        }
                        None => "Paste into AetherLink TLS SHA-256 fingerprint field".to_string(),
                    };
                    let short_fp = if fp.len() > 24 {
                        format!("{}…{}", &fp[..12], &fp[fp.len() - 8..])
                    } else {
                        fp.to_string()
                    };
                    settings_group_row(ui, p, "TLS SHA-256 fingerprint", Some(&sub), true, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(short_fp)
                                    .monospace()
                                    .size(11.5)
                                    .color(p.muted),
                            );
                            if secondary_btn(ui, p, None, "Copy").clicked() {
                                ui.ctx().copy_text(fp.to_string());
                                self.shared.lock().toast =
                                    Some(("Copied TLS SHA-256 fingerprint".into(), Instant::now()));
                            }
                        });
                    });
                }
            });
        }

        ui.add_space(14.0);
        section_label(ui, p, &format!("Paired devices ({})", devices.len()));
        if devices.is_empty() {
            ui.label(
                RichText::new("No mobile devices paired yet.")
                    .size(12.5)
                    .color(p.muted),
            );
        } else {
            settings_group(ui, p, |ui| {
                for (i, d) in devices.iter().enumerate() {
                    let name = d
                        .get("device_name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Android Device");
                    let role = d
                        .get("role")
                        .and_then(|v| v.as_str())
                        .unwrap_or("controller");
                    let dev_id = d.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
                    settings_group_row(ui, p, name, Some(role), i + 1 == devices.len(), |ui| {
                        if secondary_btn(ui, p, None, "Revoke").clicked() {
                            self.spawn_post(
                                format!("/api/v1/link/devices/{dev_id}/revoke"),
                                None,
                                format!("Revoked {name}"),
                            );
                        }
                    });
                }
            });
        }
    }

    /// D. Advanced Tools Workspace (Progressive Disclosure: Multi-Instance, Keymapping, Macros, Opt-In Aether Agent)
    fn render_tools(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &Palette,
        instances: &[InstanceView],
        host: &Option<Value>,
        audit_logs: &[Value],
    ) {
        tab_strip(
            ui,
            p,
            &mut self.tool_tab,
            &[
                (ToolSubTab::MultiInstance, "Multi-instance"),
                (ToolSubTab::Keymapping, "Keymapping"),
                (ToolSubTab::Macros, "Macros"),
                (ToolSubTab::AetherAgent, "Aether Agent"),
                (ToolSubTab::Storage, "Storage"),
                (ToolSubTab::Performance, "Performance"),
                (ToolSubTab::Logs, "Logs"),
            ],
        );
        ui.add_space(14.0);

        egui::ScrollArea::vertical().show(ui, |ui| match self.tool_tab {
            ToolSubTab::MultiInstance => {
                // Streamlined Multi-Instance Operations & Synchronizer
                // (No duplicated single-instance cards or basic per-device settings/start/stop from Device Manager)
                let running_ids: Vec<String> = instances
                    .iter()
                    .filter(|i| is_online(i.metrics.state))
                    .map(|i| i.config.id.to_string())
                    .collect();
                let stopped_ids: Vec<String> = instances
                    .iter()
                    .filter(|i| !is_online(i.metrics.state))
                    .map(|i| i.config.id.to_string())
                    .collect();
                let clone_target = self
                    .selected_ids
                    .iter()
                    .next()
                    .and_then(|sid| instances.iter().find(|i| i.config.id.to_string() == *sid))
                    .or_else(|| {
                        self.sync_master.as_deref().and_then(|mid| {
                            instances.iter().find(|i| i.config.id.to_string() == mid)
                        })
                    })
                    .or_else(|| instances.first());

                section_label(ui, p, "Batch Operations & Window Arrangement");
                settings_group(ui, p, |ui| {
                    let fleet_sub = format!(
                        "{} total · {} running · {} stopped · {}s startup stagger",
                        instances.len(),
                        running_ids.len(),
                        stopped_ids.len(),
                        self.prefs.batch_interval_secs
                    );
                    settings_group_row(ui, p, "Fleet controls", Some(&fleet_sub), false, |ui| {
                        if secondary_button(
                            ui,
                            p,
                            Some(Icon::Arrange),
                            "Arrange",
                            !instances.is_empty(),
                        )
                        .clicked()
                        {
                            self.arrange_modal.open = true;
                        }
                        if secondary_button(
                            ui,
                            p,
                            Some(Icon::Clone),
                            "Clone",
                            clone_target.is_some(),
                        )
                        .clicked()
                        {
                            if let Some(inst) = clone_target {
                                let copy_name = format!("{}-Copy", inst.config.name);
                                self.show_toast(format!(
                                    "Cloning {} → {copy_name}…",
                                    inst.config.name
                                ));
                                self.spawn_post(
                                    format!("/api/v1/instances/{}/clone", inst.config.id),
                                    Some(json!({ "name": copy_name })),
                                    format!(
                                        "Cloned {} → {}-Copy",
                                        inst.config.name, inst.config.name
                                    ),
                                );
                            }
                        }
                        if secondary_button(
                            ui,
                            p,
                            Some(Icon::Stop),
                            "Stop all",
                            !running_ids.is_empty(),
                        )
                        .clicked()
                        {
                            for id in &running_ids {
                                self.open_emulators.remove(id);
                            }
                            let cnt = running_ids.len();
                            self.show_toast(format!("Stopping {cnt} running instance(s)…"));
                            self.spawn_post(
                                "/api/v1/instances/batch/stop".into(),
                                Some(build_batch_stop_payload(&running_ids)),
                                format!("Stopped {cnt} running instance(s)"),
                            );
                        }
                        if primary_button(
                            ui,
                            p,
                            Some(Icon::Play),
                            "Start all",
                            !stopped_ids.is_empty(),
                        )
                        .clicked()
                        {
                            self.try_batch_start(stopped_ids.clone(), instances);
                        }
                    });
                    settings_group_row(
                        ui,
                        p,
                        "Batch startup stagger",
                        Some("Delay between sequential VM launches during Start all / Batch restart"),
                        true,
                        |ui| {
                            let mut iv = self.prefs.batch_interval_secs.clamp(1, 30) as u32;
                            if numeric_stepper(ui, p, &mut iv, 1, 30, "s") {
                                self.prefs.batch_interval_secs = iv as u64;
                                self.arrange_modal.batch_interval_secs = iv;
                                self.show_toast(format!("Batch startup stagger set to {iv}s"));
                            }
                        },
                    );
                });

                // Multi-Instance Synchronizer (Master -> Followers)
                section_label(ui, p, "Multi-Instance Input Synchronizer");
                let active_follower_ids: Vec<String> = self
                    .sync_followers
                    .iter()
                    .filter(|fid| self.sync_master.as_deref() != Some(fid.as_str()))
                    .cloned()
                    .collect();
                let follower_cnt = active_follower_ids.len();
                let master_name = self.sync_master.as_deref().and_then(|mid| {
                    instances
                        .iter()
                        .find(|i| i.config.id.to_string() == mid)
                        .map(|i| i.config.name.as_str())
                });
                let sync_sub = match (master_name, self.sync_paused) {
                    (Some(m), true) => format!("Paused · Master: {m} · {follower_cnt} follower(s)"),
                    (Some(m), false) if follower_cnt > 0 => {
                        format!("Active · Broadcasting {m} → {follower_cnt} follower(s) via /api/v1/instances/sync/batch")
                    }
                    (Some(m), false) => format!("Master: {m} · Assign 1+ followers below"),
                    (None, _) => {
                        "Choose a Master device below to broadcast scaled touch & key inputs to Followers"
                            .into()
                    }
                };
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Synchronizer status", Some(&sync_sub), false, |ui| {
                        let has_sync = self.sync_master.is_some() && follower_cnt > 0;
                        if secondary_button(ui, p, Some(Icon::Stop), "Release all", has_sync)
                            .clicked()
                        {
                            if let Some(ref leader_id) = self.sync_master.clone() {
                                self.sync_paused = true;
                                self.show_toast(format!(
                                    "Releasing held inputs across master + {follower_cnt} follower(s)…"
                                ));
                                self.spawn_post(
                                    "/api/v1/instances/sync/release-all".into(),
                                    Some(build_sync_release_payload(leader_id, &active_follower_ids)),
                                    format!(
                                        "Released all synchronized inputs ({follower_cnt} follower(s))"
                                    ),
                                );
                            }
                        }
                        if secondary_button(
                            ui,
                            p,
                            None,
                            if self.sync_paused { "Resume" } else { "Pause" },
                            has_sync,
                        )
                        .clicked()
                        {
                            self.sync_paused = !self.sync_paused;
                            if self.sync_paused {
                                self.show_toast("Synchronizer paused");
                            } else {
                                self.show_toast(format!(
                                    "Synchronizer resumed ({follower_cnt} follower(s))"
                                ));
                            }
                        }
                        if subtle_button(ui, p, None, "Sync running").clicked() {
                            if let Some(first_run) = running_ids.first() {
                                let master = self
                                    .sync_master
                                    .clone()
                                    .filter(|m| running_ids.contains(m))
                                    .unwrap_or_else(|| first_run.clone());
                                self.sync_master = Some(master.clone());
                                self.sync_followers = running_ids
                                    .iter()
                                    .filter(|id| *id != &master)
                                    .cloned()
                                    .collect();
                                self.sync_paused = false;
                                let cnt = self.sync_followers.len();
                                self.show_toast(format!(
                                    "Synchronizing running fleet ({cnt} follower(s))"
                                ));
                            } else {
                                self.show_toast("Start 2+ devices to synchronize running fleet");
                            }
                        }
                        if (self.sync_master.is_some() || !self.sync_followers.is_empty())
                            && subtle_button(ui, p, None, "Clear").clicked()
                        {
                            self.sync_master = None;
                            self.sync_followers.clear();
                            self.sync_paused = false;
                            self.show_toast("Cleared sync roles");
                        }
                    });

                    if instances.is_empty() {
                        settings_group_row(
                            ui,
                            p,
                            "No devices configured",
                            Some("Create devices in the Devices tab to assign Master & Follower sync roles"),
                            true,
                            |_| {},
                        );
                    } else {
                        for (idx, inst) in instances.iter().enumerate() {
                            let id = inst.config.id.to_string();
                            let running = is_online(inst.metrics.state);
                            let is_master = self.sync_master.as_deref() == Some(id.as_str());
                            let mut is_follower = self.sync_followers.contains(&id) && !is_master;
                            let role_sub = format!(
                                "{} · {}×{}",
                                if running { "Running" } else { "Stopped" },
                                inst.config.display.width,
                                inst.config.display.height
                            );
                            settings_group_row(
                                ui,
                                p,
                                &inst.config.name,
                                Some(&role_sub),
                                idx + 1 == instances.len(),
                                |ui| {
                                    if !is_master {
                                        if fluent_checkbox(
                                            ui,
                                            p,
                                            &mut is_follower,
                                            Some("Follower"),
                                        )
                                        .clicked()
                                        {
                                            if is_follower {
                                                self.sync_followers.insert(id.clone());
                                                self.show_toast(format!(
                                                    "Added {} as sync follower",
                                                    inst.config.name
                                                ));
                                            } else {
                                                self.sync_followers.remove(&id);
                                                self.show_toast(format!(
                                                    "Removed {} from sync followers",
                                                    inst.config.name
                                                ));
                                            }
                                        }
                                    } else {
                                        metadata_tag(
                                            ui,
                                            p,
                                            "Active Master",
                                            Some((p.accent_soft, p.accent)),
                                        );
                                    }
                                    if secondary_button(
                                        ui,
                                        p,
                                        Some(Icon::Sync),
                                        if is_master {
                                            "Unset master"
                                        } else {
                                            "Set master"
                                        },
                                        true,
                                    )
                                    .clicked()
                                    {
                                        if is_master {
                                            self.sync_master = None;
                                            self.show_toast(format!(
                                                "Cleared sync master ({})",
                                                inst.config.name
                                            ));
                                        } else {
                                            self.sync_master = Some(id.clone());
                                            self.sync_followers.remove(&id);
                                            self.sync_paused = false;
                                            self.show_toast(format!(
                                                "Sync master set to {}",
                                                inst.config.name
                                            ));
                                        }
                                    }
                                },
                            );
                        }
                    }
                });
            }
            ToolSubTab::Keymapping => {
                let (all_saved_keymaps, keymap_templates, installed_apps_map) = {
                    let g = self.shared.lock();
                    (
                        g.keymaps.clone(),
                        g.keymap_templates.clone(),
                        g.installed_apps.clone(),
                    )
                };
                let saved_keymaps: Vec<Value> = all_saved_keymaps
                    .into_iter()
                    .filter(|km| {
                        km.get("name")
                            .and_then(|v| v.as_str())
                            .is_none_or(|n| !self.deleted_keymap_names.contains(n))
                    })
                    .collect();
                let running_inst = instances.iter().find(|i| is_online(i.metrics.state));

                // Collect known game packages from profiles + detected installed apps
                let mut known_packages: BTreeSet<String> = BTreeSet::new();
                for km in &saved_keymaps {
                    if let Some(pkg) = km
                        .get("package_name")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                    {
                        known_packages.insert(pkg.trim().to_string());
                    }
                }
                for pkgs in installed_apps_map.values() {
                    for pkg in pkgs {
                        known_packages.insert(pkg.clone());
                    }
                }

                section_label(ui, p, "Per-Game Control Profiles & Switching");
                settings_group(ui, p, |ui| {
                    settings_group_row(
                        ui,
                        p,
                        "Filter by game package",
                        Some("Select a package to view or assign its active keyboard & gamepad profile"),
                        false,
                        |ui| {
                            if let Some(inst) = running_inst {
                                if secondary_button(ui, p, Some(Icon::Search), "Detect apps", true)
                                    .clicked()
                                {
                                    self.fetch_installed_apps_for_instance(
                                        inst.config.id.to_string(),
                                        inst.config.name.clone(),
                                    );
                                }
                            }
                            let mut filter_opts_owned: Vec<(String, String)> = vec![
                                (String::new(), "All packages".into()),
                                ("__global__".into(), "Global profiles".into()),
                            ];
                            for pkg in &known_packages {
                                filter_opts_owned.push((pkg.clone(), pkg.clone()));
                            }
                            let filter_opts: Vec<(String, &str)> = filter_opts_owned
                                .iter()
                                .map(|(k, l)| (k.clone(), l.as_str()))
                                .collect();
                            fluent_dropdown(
                                ui,
                                p,
                                "km_pkg_filter",
                                &mut self.keymap_package_filter,
                                &filter_opts,
                                210.0,
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Visual keymapping & gamepad overlay",
                        Some("Open running window and press Ctrl+K to drag keyboard and GP:* gamepad pins"),
                        true,
                        |ui| {
                            if secondary_button(
                                ui,
                                p,
                                Some(Icon::Keyboard),
                                "Open overlay",
                                running_inst.is_some(),
                            )
                            .clicked()
                            {
                                if let Some(inst) = running_inst {
                                    self.open_emulator_window(inst, ctx);
                                    if let Some(emu) =
                                        self.open_emulators.get_mut(&inst.config.id.to_string())
                                    {
                                        emu.keymap_mode = true;
                                        emu.keymap_advanced = true;
                                    }
                                }
                            }
                        },
                    );
                });

                // Filtered Saved Profiles List with Load / Select / Overlay / Delete
                let filtered_keymaps: Vec<&Value> = saved_keymaps
                    .iter()
                    .filter(|km| {
                        let pkg = km
                            .get("package_name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or("");
                        match self.keymap_package_filter.as_str() {
                            "" => true,
                            "__global__" => pkg.is_empty(),
                            wanted => pkg == wanted,
                        }
                    })
                    .collect();

                section_label(
                    ui,
                    p,
                    &format!("Saved profiles ({})", filtered_keymaps.len()),
                );
                let mut select_profile: Option<(String, String, Value)> = None;
                let mut edit_profile: Option<Value> = None;
                let mut delete_profile: Option<String> = None;
                settings_group(ui, p, |ui| {
                    if filtered_keymaps.is_empty() {
                        settings_group_row(
                            ui,
                            p,
                            "No saved profiles for this filter",
                            Some("Import a genre template or save a profile in the editor below"),
                            true,
                            |_| {},
                        );
                    } else {
                        for (idx, km) in filtered_keymaps.iter().enumerate() {
                            let kname = km
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Profile")
                                .to_string();
                            let pkg_raw = km
                                .get("package_name")
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .unwrap_or("");
                            let pkg_key = if pkg_raw.is_empty() {
                                "__global__".to_string()
                            } else {
                                pkg_raw.to_string()
                            };
                            let bind_cnt = km
                                .get("bindings")
                                .and_then(|v| v.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            let gp_cnt = km
                                .get("gamepad_map")
                                .and_then(|v| v.as_object())
                                .map(|m| m.len())
                                .unwrap_or(0);
                            let dz = km
                                .get("stick_deadzone")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.15)
                                * 100.0;
                            let is_active = self
                                .active_keymaps_by_package
                                .get(&pkg_key)
                                .is_some_and(|cur| cur == &kname);
                            let sub = format!(
                                "{} · {} key binding(s) · {} pad button(s) · deadzone {:.0}%",
                                if pkg_raw.is_empty() {
                                    "Global"
                                } else {
                                    pkg_raw
                                },
                                bind_cnt,
                                gp_cnt,
                                dz
                            );
                            settings_group_row(
                                ui,
                                p,
                                &kname,
                                Some(&sub),
                                idx + 1 == filtered_keymaps.len(),
                                |ui| {
                                    if icon_ghost_btn(ui, p, Icon::Trash, false, "Delete profile")
                                        .clicked()
                                    {
                                        delete_profile = Some(kname.clone());
                                    }
                                    if secondary_btn(ui, p, None, "Edit").clicked() {
                                        edit_profile = Some((*km).clone());
                                    }
                                    if is_active {
                                        metadata_tag(
                                            ui,
                                            p,
                                            "Active",
                                            Some((p.online_soft, p.online)),
                                        );
                                    } else if secondary_btn(ui, p, Some(Icon::Check), "Select")
                                        .clicked()
                                    {
                                        select_profile =
                                            Some((pkg_key.clone(), kname.clone(), (*km).clone()));
                                    }
                                },
                            );
                        }
                    }
                });
                if let Some((pkg_key, kname, km_val)) = select_profile {
                    self.active_keymaps_by_package
                        .insert(pkg_key, kname.clone());
                    self.load_profile_into_editor(&km_val);
                    for emu in self.open_emulators.values_mut() {
                        emu.apply_keymap_profile(&km_val);
                    }
                    self.show_toast(format!("Selected active profile '{kname}'"));
                }
                if let Some(km_val) = edit_profile {
                    let nm = km_val
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Profile")
                        .to_string();
                    self.load_profile_into_editor(&km_val);
                    self.show_toast(format!("Loaded '{nm}' into editor"));
                }
                if let Some(del_name) = delete_profile {
                    self.delete_keymap_profile(del_name);
                }

                // Inline Gamepad Mapping & Per-Game Profile Editor (persists directly to /api/v1/keymaps)
                section_label(ui, p, "Gamepad Mapping & Profile Editor");
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Profile name", None, false, |ui| {
                        fluent_text_field(
                            ui,
                            p,
                            &mut self.keymap_edit_name,
                            "e.g. Wild Rift Pro",
                            220.0,
                        );
                    });
                    settings_group_row(
                        ui,
                        p,
                        "Game package (optional)",
                        Some("Leave blank for Global, or bind to an Android package like com.game.pkg"),
                        false,
                        |ui| {
                            fluent_text_field(
                                ui,
                                p,
                                &mut self.keymap_edit_package,
                                "com.game.package",
                                220.0,
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Gamepad analog stick deadzone",
                        Some("Persisted as `stick_deadzone` via /api/v1/keymaps (filters stick drift)"),
                        false,
                        |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{:.0}%",
                                    self.keymap_edit_deadzone * 100.0
                                ))
                                .monospace()
                                .size(12.0)
                                .color(p.text_sec),
                            );
                            fluent_slider_f32(
                                ui,
                                p,
                                "tool_km_dz",
                                &mut self.keymap_edit_deadzone,
                                0.05..=0.40,
                                150.0,
                            );
                        },
                    );
                    settings_group_row(ui, p, "Mouse-look sensitivity", None, false, |ui| {
                        ui.label(
                            RichText::new(format!("{:.1}×", self.keymap_edit_sensitivity))
                                .monospace()
                                .size(12.0)
                                .color(p.text_sec),
                        );
                        fluent_slider_f32(
                            ui,
                            p,
                            "tool_km_sens",
                            &mut self.keymap_edit_sensitivity,
                            0.2..=3.0,
                            150.0,
                        );
                    });
                    settings_group_row(
                        ui,
                        p,
                        "Controller rumble / vibration",
                        Some("Persisted as `vibration_enabled` via /api/v1/keymaps"),
                        false,
                        |ui| {
                            toggle_switch(ui, p, &mut self.keymap_edit_vibration);
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Add gamepad button binding",
                        Some("Maps XInput / USB controller buttons to normalized screen touch targets"),
                        false,
                        |ui| {
                            if secondary_btn(ui, p, Some(Icon::Plus), "Bind button").clicked() {
                                let btn = self.keymap_add_gp_btn.clone();
                                let default_pos = STANDARD_GAMEPAD_BUTTONS
                                    .iter()
                                    .find(|&&(b, _, _)| b == btn)
                                    .map(|&(_, x, y)| (x, y))
                                    .unwrap_or((0.5, 0.5));
                                self.keymap_edit_gamepad.entry(btn.clone()).or_insert(default_pos);
                                self.show_toast(format!("Bound gamepad button {btn}"));
                            }
                            let btn_opts: Vec<(String, &str)> = STANDARD_GAMEPAD_BUTTONS
                                .iter()
                                .map(|&(b, _, _)| (b.to_string(), b))
                                .collect();
                            fluent_dropdown(
                                ui,
                                p,
                                "km_gp_add_dd",
                                &mut self.keymap_add_gp_btn,
                                &btn_opts,
                                115.0,
                            );
                        },
                    );

                    let gp_btns: Vec<String> = self.keymap_edit_gamepad.keys().cloned().collect();
                    let mut remove_gp: Option<String> = None;
                    for btn in gp_btns {
                        if let Some((gx, gy)) = self.keymap_edit_gamepad.get_mut(&btn) {
                            let sub = format!("Touch target: X {:.2}, Y {:.2}", *gx, *gy);
                            settings_group_row(
                                ui,
                                p,
                                &format!("Gamepad {btn}"),
                                Some(&sub),
                                false,
                                |ui| {
                                    if icon_ghost_btn(
                                        ui,
                                        p,
                                        Icon::Trash,
                                        false,
                                        "Unbind gamepad button",
                                    )
                                    .clicked()
                                    {
                                        remove_gp = Some(btn.clone());
                                    }
                                    ui.label(RichText::new("Y").size(11.0).color(p.muted));
                                    fluent_slider_f32(
                                        ui,
                                        p,
                                        ("gp_y", &btn),
                                        gy,
                                        0.04..=0.96,
                                        72.0,
                                    );
                                    ui.label(RichText::new("X").size(11.0).color(p.muted));
                                    fluent_slider_f32(
                                        ui,
                                        p,
                                        ("gp_x", &btn),
                                        gx,
                                        0.04..=0.96,
                                        72.0,
                                    );
                                },
                            );
                        }
                    }
                    if let Some(rm) = remove_gp {
                        self.keymap_edit_gamepad.remove(&rm);
                        self.show_toast(format!("Removed gamepad binding {rm}"));
                    }

                    let can_save_km = !self.keymap_edit_name.trim().is_empty();
                    settings_group_row(
                        ui,
                        p,
                        "Persist profile to daemon",
                        Some("Saves deadzone, sensitivity, keyboard pins & gamepad bindings to /api/v1/keymaps"),
                        true,
                        |ui| {
                            if primary_button(
                                ui,
                                p,
                                Some(Icon::Check),
                                "Save profile",
                                can_save_km,
                            )
                            .clicked()
                            {
                                let payload = build_keymap_profile_payload(
                                    &self.keymap_edit_name,
                                    &self.keymap_edit_package,
                                    self.keymap_edit_sensitivity,
                                    self.keymap_edit_deadzone,
                                    self.keymap_edit_vibration,
                                    &self.keymap_edit_pins,
                                    &self.keymap_edit_gamepad,
                                );
                                let msg = format!(
                                    "Saved profile '{}' (deadzone {:.0}%, {} pad bindings)",
                                    self.keymap_edit_name.trim(),
                                    self.keymap_edit_deadzone * 100.0,
                                    self.keymap_edit_gamepad.len()
                                );
                                self.save_keymap_profile(payload, msg);
                            }
                            if secondary_button(
                                ui,
                                p,
                                Some(Icon::Gamepad),
                                "Edit on screen",
                                running_inst.is_some(),
                            )
                            .clicked()
                            {
                                if let Some(inst) = running_inst {
                                    let payload = build_keymap_profile_payload(
                                        &self.keymap_edit_name,
                                        &self.keymap_edit_package,
                                        self.keymap_edit_sensitivity,
                                        self.keymap_edit_deadzone,
                                        self.keymap_edit_vibration,
                                        &self.keymap_edit_pins,
                                        &self.keymap_edit_gamepad,
                                    );
                                    self.open_emulator_window(inst, ctx);
                                    if let Some(emu) =
                                        self.open_emulators.get_mut(&inst.config.id.to_string())
                                    {
                                        emu.apply_keymap_profile(&payload);
                                        emu.keymap_mode = true;
                                        emu.keymap_advanced = true;
                                    }
                                }
                            }
                        },
                    );
                });

                section_label(
                    ui,
                    p,
                    &format!("Built-in genre templates ({})", keymap_templates.len()),
                );
                settings_group(ui, p, |ui| {
                    if keymap_templates.is_empty() {
                        settings_group_row(
                            ui,
                            p,
                            "Connect to daemon to load genre templates",
                            Some("Served live from /api/v1/keymaps/templates (Shooter, MOBA, Racing, Platformer, Runner)"),
                            true,
                            |_| {},
                        );
                    } else {
                        for (idx, tpl) in keymap_templates.iter().enumerate() {
                            let tname = tpl
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Template");
                            let cnt = tpl
                                .get("controls")
                                .or_else(|| tpl.get("bindings"))
                                .and_then(|v| v.as_array())
                                .map(|a| a.len())
                                .unwrap_or(0);
                            let sub = if cnt == 1 {
                                "1 mapped control".into()
                            } else {
                                format!("{cnt} mapped controls")
                            };
                            settings_group_row(
                                ui,
                                p,
                                tname,
                                Some(&sub),
                                idx + 1 == keymap_templates.len(),
                                |ui| {
                                    if secondary_btn(ui, p, None, "Import to profiles").clicked() {
                                        self.deleted_keymap_names.remove(tname);
                                        let payload_str =
                                            serde_json::to_string(tpl).unwrap_or_default();
                                        let imp_body = build_import_keymap_payload(
                                            "aetherdroid",
                                            tname,
                                            &payload_str,
                                        );
                                        if self.qa_fixture_mode {
                                            self.show_toast(format!(
                                                "Offline QA fixture mode — imported '{tname}'"
                                            ));
                                        } else {
                                            let c = self.client.clone();
                                            let s = self.shared.clone();
                                            let tn = tname.to_string();
                                            std::thread::spawn(move || {
                                                let msg = match c.post_json(
                                                    "/api/v1/keymaps/import",
                                                    Some(imp_body),
                                                ) {
                                                    Ok(_) => {
                                                        if let Ok(km) = c.get_json("/api/v1/keymaps")
                                                        {
                                                            if let Some(arr) = km.as_array() {
                                                                s.lock().keymaps = arr.clone();
                                                            }
                                                        }
                                                        format!("Imported keymap '{tn}'")
                                                    }
                                                    Err(e) => format!("Import failed: {e}"),
                                                };
                                                let mut g = s.lock();
                                                g.notifications.push(msg.clone());
                                                g.toast = Some((msg, Instant::now()));
                                            });
                                        }
                                    }
                                },
                            );
                        }
                    }
                });

                if subtle_button(
                    ui,
                    p,
                    Some(if self.keymap_show_advanced {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    }),
                    "Advanced input tuning",
                )
                .clicked()
                {
                    self.keymap_show_advanced = !self.keymap_show_advanced;
                }
                if self.keymap_show_advanced {
                    ui.add_space(6.0);
                    settings_group(ui, p, |ui| {
                        settings_group_row(
                            ui,
                            p,
                            "Pointer slot isolation",
                            Some("Mouse (0) · Keyboard keymap (1–5) · Gamepad overlay (6–9)"),
                            true,
                            |ui| {
                                metadata_tag(ui, p, "10-slot SHM v2", Some((p.accent_soft, p.accent)));
                            },
                        );
                    });
                }
            }
            ToolSubTab::Macros => {
                let (saved_visual_macros, saved_script_macros, running_macros) = {
                    let g = self.shared.lock();
                    (
                        g.visual_macros.clone(),
                        g.macros.clone(),
                        g.running_macros.clone(),
                    )
                };
                let running_instances: Vec<&InstanceView> = instances
                    .iter()
                    .filter(|i| is_online(i.metrics.state))
                    .collect();

                // Maintain valid selected target running instance
                let active_running = self
                    .macro_target_instance
                    .as_deref()
                    .and_then(|tid| {
                        running_instances
                            .iter()
                            .copied()
                            .find(|i| i.config.id.to_string() == tid)
                    })
                    .or_else(|| running_instances.first().copied());
                if let Some(inst) = active_running {
                    let id_s = inst.config.id.to_string();
                    if self.macro_target_instance.as_deref() != Some(id_s.as_str()) {
                        self.macro_target_instance = Some(id_s);
                    }
                }
                let (ref_w_u32, ref_h_u32) = active_running
                    .map(|i| (i.config.display.width, i.config.display.height))
                    .unwrap_or((1280, 720));
                let (ref_w, ref_h) = (ref_w_u32 as f32, ref_h_u32 as f32);

                // Merge daemon `/api/v1/visual-macros` + `/api/v1/macros` (deduplicated by name)
                let mut merged_macros: Vec<(aetherdroid_gaming::VisualMacro, &'static str)> =
                    saved_visual_macros
                        .iter()
                        .cloned()
                        .map(|vm| (vm, "Synced"))
                        .collect();
                for sc in &saved_script_macros {
                    if let Some(vm) = macro_script_to_visual_macro(sc, ref_w_u32, ref_h_u32) {
                        if !merged_macros.iter().any(|(existing, _)| existing.name == vm.name) {
                            merged_macros.push((vm, "Script"));
                        }
                    }
                }

                // Check if target emulator window is actively recording
                let target_id_opt = active_running.map(|i| i.config.id.to_string());
                let is_recording = target_id_opt
                    .as_deref()
                    .and_then(|id| self.open_emulators.get(id))
                    .is_some_and(|e| e.is_recording_macro());
                let rec_steps = target_id_opt
                    .as_deref()
                    .and_then(|id| self.open_emulators.get(id))
                    .map(|e| e.recorded_macro_steps())
                    .unwrap_or(0);

                let trimmed_name = self.macro_name.trim().to_string();
                let valid_name = encode_path_segment(&trimmed_name).is_ok();
                let can_save = valid_name && !self.macro_actions.is_empty();
                let can_run = active_running.is_some()
                    && can_save
                    && !running_macros.contains(&trimmed_name);

                // 1. Live Macro Recorder & Target Selection Bar
                section_label(ui, p, "Live Macro Recorder");
                settings_group(ui, p, |ui| {
                    settings_group_row(
                        ui,
                        p,
                        "Target device",
                        Some("Clicks, swipes & keypresses in the target window are captured with real timestamps"),
                        false,
                        |ui| {
                            if running_instances.is_empty() {
                                metadata_tag(
                                    ui,
                                    p,
                                    "Start a device to record or play",
                                    Some((p.warn_soft, p.warn)),
                                );
                            } else {
                                let mut chosen = self
                                    .macro_target_instance
                                    .clone()
                                    .unwrap_or_else(|| running_instances[0].config.id.to_string());
                                let opts: Vec<(String, &str)> = running_instances
                                    .iter()
                                    .map(|i| (i.config.id.to_string(), i.config.name.as_str()))
                                    .collect();
                                if fluent_dropdown(
                                    ui,
                                    p,
                                    "macro_target_dd",
                                    &mut chosen,
                                    &opts,
                                    195.0,
                                ) {
                                    self.macro_target_instance = Some(chosen);
                                }
                            }
                        },
                    );
                    let rec_sub = if is_recording {
                        format!(
                            "Recording live clicks, swipes & keys ({rec_steps} step(s) captured)…"
                        )
                    } else {
                        "Click Record to open the target window and capture timestamped actions"
                            .into()
                    };
                    settings_group_row(ui, p, "Capture controls", Some(&rec_sub), true, |ui| {
                        if is_recording {
                            if primary_button(
                                ui,
                                p,
                                Some(Icon::Stop),
                                &format!("Stop & Save ({rec_steps})"),
                                true,
                            )
                            .clicked()
                            {
                                if let Some(tid) = target_id_opt.as_deref() {
                                    if let Some(emu) = self.open_emulators.get_mut(tid) {
                                        if let Some(mut mac) = emu.stop_macro_recording() {
                                            if !trimmed_name.is_empty() {
                                                mac.name = trimmed_name.clone();
                                            }
                                            mac.speed = self.macro_speed;
                                            mac.loops = self.macro_loops;
                                            mac.gap_ms = self.macro_gap_ms;
                                            self.macro_name = mac.name.clone();
                                            self.macro_actions = mac.actions.clone();
                                            self.save_macro_to_daemon(
                                                mac,
                                                ref_w_u32,
                                                ref_h_u32,
                                                "Recorded & saved macro",
                                            );
                                        } else {
                                            self.show_toast(
                                                "Stopped recording (no clicks or keys captured)",
                                            );
                                        }
                                    }
                                }
                            }
                        } else if primary_button(
                            ui,
                            p,
                            Some(Icon::Video),
                            "Record macro",
                            active_running.is_some(),
                        )
                        .clicked()
                        {
                            if let Some(inst) = active_running {
                                let tid = inst.config.id.to_string();
                                let rec_name = if trimmed_name.is_empty() {
                                    format!("{} Macro {}", inst.config.name, merged_macros.len() + 1)
                                } else {
                                    trimmed_name.clone()
                                };
                                self.macro_name = rec_name.clone();
                                self.open_emulator_window(inst, ctx);
                                if let Some(emu) = self.open_emulators.get_mut(&tid) {
                                    emu.start_macro_recording(Some(&rec_name));
                                }
                                self.show_toast(format!(
                                    "Recording clicks & keys on {}…",
                                    inst.config.name
                                ));
                            }
                        }
                    });
                });

                // 2. Editor Toolbar & Configurable Speed / Repeat Count / Interval
                ui.horizontal(|ui| {
                    fluent_text_field(ui, p, &mut self.macro_name, "Macro name…", 190.0);
                    if secondary_btn(ui, p, None, "+ Tap").clicked() {
                        self.macro_actions.push(aetherdroid_gaming::MacroAction::Tap {
                            x_norm: 0.5,
                            y_norm: 0.5,
                        });
                    }
                    if secondary_btn(ui, p, None, "+ Wait").clicked() {
                        self.macro_actions
                            .push(aetherdroid_gaming::MacroAction::WaitMs { ms: 1000 });
                    }
                    if secondary_btn(ui, p, None, "+ Key").clicked() {
                        self.macro_actions.push(aetherdroid_gaming::MacroAction::Key {
                            keycode: self.macro_add_keycode,
                        });
                    }
                    if !self.macro_actions.is_empty()
                        && subtle_button(ui, p, None, "Clear").clicked()
                    {
                        self.macro_actions.clear();
                    }
                    if secondary_button(ui, p, Some(Icon::Play), "Save & Run", can_run).clicked() {
                        if let Some(inst) = active_running {
                            let mac = build_visual_macro_payload(
                                &trimmed_name,
                                self.macro_speed,
                                self.macro_loops,
                                self.macro_gap_ms,
                                &self.macro_actions,
                            );
                            self.run_macro_on_instance(
                                mac,
                                inst.config.id,
                                inst.config.name.clone(),
                                ref_w_u32,
                                ref_h_u32,
                                true,
                            );
                        }
                    }
                    if primary_button(ui, p, None, "Save macro", can_save).clicked() {
                        let mac = build_visual_macro_payload(
                            &trimmed_name,
                            self.macro_speed,
                            self.macro_loops,
                            self.macro_gap_ms,
                            &self.macro_actions,
                        );
                        self.save_macro_to_daemon(mac, ref_w_u32, ref_h_u32, "Saved macro");
                    }
                });
                ui.add_space(8.0);
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Playback speed", None, false, |ui| {
                        let mut spd_idx: u8 = if self.macro_speed < 0.8 {
                            0
                        } else if self.macro_speed > 1.3 {
                            2
                        } else {
                            1
                        };
                        if segmented_control(
                            ui,
                            p,
                            &mut spd_idx,
                            &[(0, "0.5×"), (1, "1.0×"), (2, "2.0×")],
                        ) {
                            self.macro_speed = match spd_idx {
                                0 => 0.5,
                                2 => 2.0,
                                _ => 1.0,
                            };
                        }
                    });
                    settings_group_row(ui, p, "Repeat count", None, false, |ui| {
                        let unit = if self.macro_loops == 1 { "loop" } else { "loops" };
                        numeric_stepper(ui, p, &mut self.macro_loops, 1, 500, unit);
                    });
                    settings_group_row(
                        ui,
                        p,
                        "Repeat interval",
                        Some("Delay inserted between macro repetitions (persisted to /api/v1/macros)"),
                        true,
                        |ui| {
                            let mut gap_steps = (self.macro_gap_ms / 100).min(600) as u32;
                            if numeric_stepper(ui, p, &mut gap_steps, 0, 600, "×100ms") {
                                self.macro_gap_ms = gap_steps as u64 * 100;
                            }
                            let mut preset = match self.macro_gap_ms {
                                0 => 0u8,
                                500 => 1u8,
                                1000 => 2u8,
                                5000 => 3u8,
                                _ => 4u8,
                            };
                            if segmented_control(
                                ui,
                                p,
                                &mut preset,
                                &[(0, "0ms"), (1, "500ms"), (2, "1s"), (3, "5s")],
                            ) {
                                self.macro_gap_ms = match preset {
                                    0 => 0,
                                    1 => 500,
                                    2 => 1000,
                                    3 => 5000,
                                    _ => self.macro_gap_ms,
                                };
                            }
                        },
                    );
                });

                // 3. Recorded / Editable Steps
                let mut remove_idx = None;
                let mut swap_steps: Option<(usize, usize)> = None;
                let total_wait_ms: u64 = self
                    .macro_actions
                    .iter()
                    .map(|a| match a {
                        aetherdroid_gaming::MacroAction::WaitMs { ms } => *ms,
                        aetherdroid_gaming::MacroAction::Hold { duration_ms, .. } => *duration_ms,
                        aetherdroid_gaming::MacroAction::Swipe { duration_ms, .. } => {
                            *duration_ms as u64
                        }
                        _ => 0,
                    })
                    .sum();
                section_label(
                    ui,
                    p,
                    &format!(
                        "Steps ({} · {:.1}s total)",
                        self.macro_actions.len(),
                        total_wait_ms as f32 / 1000.0
                    ),
                );
                let step_len = self.macro_actions.len();
                settings_group(ui, p, |ui| {
                    if self.macro_actions.is_empty() {
                        settings_group_row(
                            ui,
                            p,
                            "No steps in editor",
                            Some("Click Record macro above to capture live clicks & keys, or add steps manually"),
                            true,
                            |_| {},
                        );
                    } else {
                        for (i, action) in self.macro_actions.iter_mut().enumerate() {
                            let (kind, detail, timing) = match action {
                                aetherdroid_gaming::MacroAction::Tap { x_norm, y_norm } => (
                                    "Tap",
                                    format!(
                                        "{}, {} ({:.2}, {:.2})",
                                        (*x_norm * ref_w).round() as i32,
                                        (*y_norm * ref_h).round() as i32,
                                        *x_norm,
                                        *y_norm
                                    ),
                                    "instant".to_string(),
                                ),
                                aetherdroid_gaming::MacroAction::Hold {
                                    x_norm,
                                    y_norm,
                                    duration_ms,
                                } => (
                                    "Hold",
                                    format!(
                                        "{}, {}",
                                        (*x_norm * ref_w).round() as i32,
                                        (*y_norm * ref_h).round() as i32
                                    ),
                                    format!("{duration_ms} ms"),
                                ),
                                aetherdroid_gaming::MacroAction::WaitMs { ms } => {
                                    ("Wait", format!("{ms} ms delay"), format!("{ms} ms"))
                                }
                                aetherdroid_gaming::MacroAction::Swipe {
                                    x1_norm,
                                    y1_norm,
                                    x2_norm,
                                    y2_norm,
                                    duration_ms,
                                } => (
                                    "Swipe",
                                    format!(
                                        "{},{} → {},{}",
                                        (*x1_norm * ref_w).round() as i32,
                                        (*y1_norm * ref_h).round() as i32,
                                        (*x2_norm * ref_w).round() as i32,
                                        (*y2_norm * ref_h).round() as i32
                                    ),
                                    format!("{duration_ms} ms"),
                                ),
                                aetherdroid_gaming::MacroAction::Key { keycode } => {
                                    ("Key", format!("Android keycode {keycode}"), "press".into())
                                }
                                aetherdroid_gaming::MacroAction::IfAreaMatches { .. } => (
                                    "IfAreaMatches",
                                    "Conditional visual match (preserved losslessly)".into(),
                                    "cond".into(),
                                ),
                                aetherdroid_gaming::MacroAction::RepeatUntilAreaMatches {
                                    max_iterations,
                                    ..
                                } => (
                                    "RepeatUntil",
                                    format!("Up to {max_iterations} iterations (preserved losslessly)"),
                                    "loop".into(),
                                ),
                                aetherdroid_gaming::MacroAction::WaitForStill { .. } => (
                                    "WaitForStill",
                                    "Wait for frame stillness (preserved losslessly)".into(),
                                    "wait".into(),
                                ),
                            };
                            settings_group_row(
                                ui,
                                p,
                                &format!("Step {} — {kind}", i + 1),
                                Some(&detail),
                                i + 1 == step_len,
                                |ui| {
                                    if icon_ghost_btn(ui, p, Icon::Trash, false, "Remove step")
                                        .clicked()
                                    {
                                        remove_idx = Some(i);
                                    }
                                    if i + 1 < step_len
                                        && icon_ghost_btn(
                                            ui,
                                            p,
                                            Icon::ChevronDown,
                                            false,
                                            "Move step down",
                                        )
                                        .clicked()
                                    {
                                        swap_steps = Some((i, i + 1));
                                    }
                                    if i > 0
                                        && icon_ghost_btn(
                                            ui,
                                            p,
                                            Icon::ChevronUp,
                                            false,
                                            "Move step up",
                                        )
                                        .clicked()
                                    {
                                        swap_steps = Some((i, i - 1));
                                    }
                                    if let aetherdroid_gaming::MacroAction::WaitMs { ms } = action {
                                        let mut ms_hundreds = (*ms / 100).clamp(1, 300) as u32;
                                        if numeric_stepper(ui, p, &mut ms_hundreds, 1, 300, "×100ms")
                                        {
                                            *ms = ms_hundreds as u64 * 100;
                                        }
                                    } else {
                                        ui.label(
                                            RichText::new(timing)
                                                .monospace()
                                                .size(12.0)
                                                .color(p.muted),
                                        );
                                    }
                                },
                            );
                        }
                    }
                });
                if let Some((a, b)) = swap_steps {
                    self.macro_actions.swap(a, b);
                }
                if let Some(rm) = remove_idx {
                    self.macro_actions.remove(rm);
                }

                // 4. Saved Daemon Macros (`/api/v1/macros` + `/api/v1/visual-macros`)
                section_label(
                    ui,
                    p,
                    &format!("Saved daemon macros ({})", merged_macros.len()),
                );
                settings_group(ui, p, |ui| {
                    if merged_macros.is_empty() {
                        settings_group_row(
                            ui,
                            p,
                            "No saved macros on daemon",
                            Some("Recorded and saved macros persist via /api/v1/macros and /api/v1/visual-macros"),
                            true,
                            |_| {},
                        );
                    } else {
                        for (idx, (vm, src_badge)) in merged_macros.iter().enumerate() {
                            let is_playing = running_macros.contains(&vm.name);
                            let sub = format!(
                                "{} step(s) · {:.1}× · {} loop(s){}",
                                vm.actions.len(),
                                vm.speed,
                                vm.loops,
                                if vm.gap_ms > 0 {
                                    format!(" · {} ms interval", vm.gap_ms)
                                } else {
                                    String::new()
                                }
                            );
                            let enc_ok = encode_path_segment(&vm.name).is_ok();
                            settings_group_row(
                                ui,
                                p,
                                &vm.name,
                                Some(&sub),
                                idx + 1 == merged_macros.len(),
                                |ui| {
                                    if secondary_button(
                                        ui,
                                        p,
                                        Some(Icon::Stop),
                                        "Stop",
                                        active_running.is_some() && enc_ok,
                                    )
                                    .clicked()
                                    {
                                        self.stop_macro_on_daemon(vm.name.clone());
                                    }
                                    if is_playing {
                                        loading_spinner(ui, p, 15.0);
                                        metadata_tag(
                                            ui,
                                            p,
                                            "Running",
                                            Some((p.online_soft, p.online)),
                                        );
                                    } else if secondary_button(
                                        ui,
                                        p,
                                        Some(Icon::Play),
                                        "Run",
                                        active_running.is_some() && enc_ok,
                                    )
                                    .clicked()
                                    {
                                        if let Some(inst) = active_running {
                                            self.run_macro_on_instance(
                                                vm.clone(),
                                                inst.config.id,
                                                inst.config.name.clone(),
                                                ref_w_u32,
                                                ref_h_u32,
                                                *src_badge == "Script",
                                            );
                                        }
                                    }
                                    if secondary_btn(ui, p, None, "Load").clicked() {
                                        self.macro_name = vm.name.clone();
                                        self.macro_speed = vm.speed;
                                        self.macro_loops = vm.loops;
                                        self.macro_gap_ms = vm.gap_ms;
                                        self.macro_actions = vm.actions.clone();
                                        self.show_toast(format!("Loaded macro '{}'", vm.name));
                                    }
                                    metadata_tag(ui, p, src_badge, None);
                                },
                            );
                        }
                    }
                });
            }
            ToolSubTab::AetherAgent => {
                let agent_cfg = self.shared.lock().agent_cfg.clone();
                let live_enabled = agent_cfg
                    .as_ref()
                    .and_then(|v| v.get("enabled"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(self.agent_enabled);
                let estop_active = agent_cfg
                    .as_ref()
                    .and_then(|v| v.get("emergency_stop_active"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let token_present = agent_cfg
                    .as_ref()
                    .and_then(|v| v.get("token_file"))
                    .is_some_and(|v| !v.is_null());
                self.agent_enabled = live_enabled;

                section_label(ui, p, "Opt-In Automation & Permissions (Sandboxed)");
                settings_group(ui, p, |ui| {
                    settings_group_row(
                        ui,
                        p,
                        "Aether Agent local automation API",
                        Some("Disabled by default · Loopback 127.0.0.1 /agent/v1 · Owner-only rotated agent.token"),
                        false,
                        |ui| {
                            let mut en = live_enabled;
                            if toggle_switch(ui, p, &mut en).clicked() {
                                self.agent_enabled = en;
                                self.spawn_post(
                                    "/api/v1/agent/config".into(),
                                    Some(build_agent_config_payload(en, None)),
                                    if en {
                                        "Aether Agent enabled (agent.token rotated)".into()
                                    } else {
                                        "Aether Agent disabled (agent.token revoked)".into()
                                    },
                                );
                            }
                            ui.add_space(8.0);
                            metadata_tag(
                                ui,
                                p,
                                if live_enabled { "Enabled" } else { "Disabled" },
                                if live_enabled {
                                    Some((p.online_soft, p.online))
                                } else {
                                    None
                                },
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Agent credential",
                        Some(if token_present {
                            "Owner-only agent.token active in AetherDroid data directory"
                        } else {
                            "No active agent.token (enable above to generate an owner-only token)"
                        }),
                        false,
                        |ui| {
                            metadata_tag(
                                ui,
                                p,
                                if token_present { "Token active" } else { "Revoked" },
                                if token_present {
                                    Some((p.accent_soft, p.accent))
                                } else {
                                    None
                                },
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Emergency stop",
                        Some("Immediately halts all active agent workflows and flushes held touch/key inputs"),
                        true,
                        |ui| {
                            if estop_active {
                                if secondary_button(ui, p, Some(Icon::Restart), "Reset stop", true)
                                    .clicked()
                                {
                                    self.spawn_post(
                                        "/api/v1/agent/config".into(),
                                        Some(build_agent_config_payload(false, Some(false))),
                                        "Aether Agent emergency stop cleared".into(),
                                    );
                                }
                            } else if secondary_button(
                                ui,
                                p,
                                Some(Icon::Stop),
                                "Emergency stop",
                                true,
                            )
                            .clicked()
                            {
                                self.agent_enabled = false;
                                self.spawn_post(
                                    "/api/v1/agent/config".into(),
                                    Some(build_agent_config_payload(false, Some(true))),
                                    "Aether Agent emergency stop engaged".into(),
                                );
                            }
                        },
                    );
                });
                if estop_active {
                    error_banner(
                        ui,
                        p,
                        true,
                        "Aether Agent emergency stop is active. Reset stop above before re-enabling agent workflows.",
                    );
                }
            }
            ToolSubTab::Storage => {
                let snapshots_map = self.shared.lock().snapshots.clone();
                settings_group(ui, p, |ui| {
                    for (idx, inst) in instances.iter().enumerate() {
                        let id = inst.config.id.to_string();
                        let snap_list = snapshots_map.get(&id).cloned().unwrap_or_default();
                        let sub = format!(
                            "{:.0} MB CoW overlay / {} GB max · {} snapshot(s)",
                            inst.metrics.disk_overlay_mb,
                            inst.config.disk_size_gb,
                            snap_list.len()
                        );
                        settings_group_row(
                            ui,
                            p,
                            &inst.config.name,
                            Some(&sub),
                            idx + 1 == instances.len(),
                            |ui| {
                                if let Some(latest) = snap_list.last() {
                                    if secondary_btn(ui, p, Some(Icon::Restart), "Restore")
                                        .clicked()
                                    {
                                        self.refresh_lab_safety();
                                        if let Err(reason) =
                                            self.lab_safety.evaluate_snapshot_gate()
                                        {
                                            self.report_safety_block(reason);
                                        } else {
                                            self.spawn_post(
                                                format!(
                                                    "/api/v1/instances/{id}/snapshot/restore"
                                                ),
                                                Some(json!({ "name": latest })),
                                                format!("Restored snapshot '{latest}'"),
                                            );
                                        }
                                    }
                                }
                                if secondary_btn(ui, p, None, "List").clicked() {
                                    let c = self.client.clone();
                                    let s = self.shared.clone();
                                    let id_bg = id.clone();
                                    std::thread::spawn(move || {
                                        if let Ok(v) = c.get_json(&format!(
                                            "/api/v1/instances/{id_bg}/snapshots"
                                        )) {
                                            let names: Vec<String> = v
                                                .as_array()
                                                .or_else(|| {
                                                    v.get("snapshots").and_then(|x| x.as_array())
                                                })
                                                .map(|arr| {
                                                    arr.iter()
                                                        .filter_map(|item| {
                                                            item.as_str()
                                                                .or_else(|| {
                                                                    item.get("name")
                                                                        .and_then(|n| n.as_str())
                                                                })
                                                                .map(str::to_string)
                                                        })
                                                        .collect()
                                                })
                                                .unwrap_or_default();
                                            let cnt = names.len();
                                            let mut g = s.lock();
                                            g.snapshots.insert(id_bg, names);
                                            g.toast = Some((
                                                format!("Loaded {cnt} snapshot(s)"),
                                                Instant::now(),
                                            ));
                                        }
                                    });
                                }
                                if secondary_btn(ui, p, None, "Snapshot").clicked() {
                                    self.try_create_snapshot(id.clone());
                                }
                            },
                        );
                    }
                });
            }
            ToolSubTab::Performance => {
                let cpu = host
                    .as_ref()
                    .and_then(|v| v.pointer("/host/cpu_brand"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Host CPU");
                let daemon_rss = host
                    .as_ref()
                    .and_then(|v| v.get("daemon_rss_mb"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                section_label(ui, p, "Host Safety & Runtime Integrity");
                let safety = self.lab_safety.clone();
                let running_total = instances
                    .iter()
                    .filter(|i| is_online(i.metrics.state))
                    .count();
                let running_hw = instances
                    .iter()
                    .filter(|i| {
                        is_online(i.metrics.state) && backend_uses_host_gpu(i.config.graphics)
                    })
                    .count();
                let max_hw = safety
                    .policy
                    .max_concurrent_hw_vms
                    .unwrap_or_else(|| safety.graphics_mode.max_hw_vms_default());
                settings_group(ui, p, |ui| {
                    settings_group_row(
                        ui,
                        p,
                        "Aether Lab Coordinator",
                        safety
                            .coordinator_dir
                            .as_ref()
                            .map(|d| d.display().to_string())
                            .as_deref(),
                        false,
                        |ui| {
                            let badge = match safety.status {
                                CoordinatorStatus::EmergencyStop
                                | CoordinatorStatus::FailClosedError(_) => {
                                    Some((p.danger_soft, p.danger))
                                }
                                CoordinatorStatus::CoordinatorActive => {
                                    Some((p.accent_soft, p.accent))
                                }
                                CoordinatorStatus::StandaloneConsumer => None,
                            };
                            metadata_tag(ui, p, safety.status.label(), badge);
                            if secondary_button(ui, p, None, "Re-check", true).clicked() {
                                self.refresh_lab_safety();
                            }
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Runtime graphics policy",
                        Some("Mitigations: -GuestAngle + VK_LOADER_LAYERS_DISABLE=~implicit~ (runtime-verified)"),
                        false,
                        |ui| {
                            metadata_tag(
                                ui,
                                p,
                                safety.graphics_mode.label(),
                                Some((p.accent_soft, p.accent)),
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Host GPU VM budget",
                        safety
                            .policy
                            .gpu_reservation_owner
                            .as_deref()
                            .map(|o| format!("GPU reservation owner: {o}"))
                            .as_deref(),
                        false,
                        |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{running_hw}/{max_hw} HW GPU · {running_total} total running"
                                ))
                                .monospace()
                                .size(12.0)
                                .color(p.text_sec),
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "GUI executable SHA-256",
                        Some(&safety.gui_binary_path),
                        false,
                        |ui| {
                            metadata_tag(
                                ui,
                                p,
                                &short_sha(safety.gui_sha256.as_deref()),
                                if safety.gui_checksum_mismatch {
                                    Some((p.danger_soft, p.danger))
                                } else {
                                    None
                                },
                            );
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Daemon executable verification",
                        safety.daemon_binary_path.as_deref().or(Some(
                            "No local aetherdroidd.exe resolved (isolated GUI / remote daemon)",
                        )),
                        true,
                        |ui| {
                            let (lbl, tint) = if safety.daemon_checksum_mismatch {
                                ("Checksum mismatch — Blocked".into(), Some((p.danger_soft, p.danger)))
                            } else if safety.daemon_sha256.is_some() {
                                (
                                    format!("SHA-256 {}", short_sha(safety.daemon_sha256.as_deref())),
                                    Some((p.online_soft, p.online)),
                                )
                            } else {
                                ("Not resolved".into(), None)
                            };
                            metadata_tag(ui, p, &lbl, tint);
                        },
                    );
                });

                section_label(ui, p, "Host");
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Processor", None, false, |ui| {
                        ui.label(RichText::new(cpu).size(12.5).color(p.text_sec));
                    });
                    settings_group_row(ui, p, "Daemon memory", None, true, |ui| {
                        ui.label(
                            RichText::new(format!("{daemon_rss:.1} MB"))
                                .monospace()
                                .size(12.5)
                                .color(p.online),
                        );
                    });
                });
                section_label(ui, p, "Instances");
                settings_group(ui, p, |ui| {
                    for (idx, inst) in instances.iter().enumerate() {
                        let running = is_online(inst.metrics.state);
                        let detail = if running {
                            format!(
                                "CPU {:.1}% · VM RAM {:.2} GB · Overlay {:.0} MB",
                                inst.metrics.cpu_percent,
                                inst.metrics.ram_rss_mb / 1024.0,
                                inst.metrics.disk_overlay_mb
                            )
                        } else {
                            "Offline".into()
                        };
                        settings_group_row(
                            ui,
                            p,
                            &inst.config.name,
                            None,
                            idx + 1 == instances.len(),
                            |ui| {
                                ui.label(
                                    RichText::new(detail)
                                        .monospace()
                                        .size(12.0)
                                        .color(if running { p.text } else { p.muted }),
                                );
                            },
                        );
                    }
                });
            }
            ToolSubTab::Logs => {
                egui::Frame::new()
                    .fill(p.input_bg)
                    .stroke(Stroke::new(1.0, p.divider))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if audit_logs.is_empty() {
                            ui.label(
                                RichText::new("No audit entries recorded yet.")
                                    .size(12.0)
                                    .color(p.muted),
                            );
                        } else {
                            for entry in audit_logs.iter().rev().take(40) {
                                let line = format!(
                                    "{}  {:10}  {:16}  {}",
                                    entry.get("timestamp").and_then(|v| v.as_str()).unwrap_or(""),
                                    entry.get("actor").and_then(|v| v.as_str()).unwrap_or(""),
                                    entry.get("action").and_then(|v| v.as_str()).unwrap_or(""),
                                    entry.get("detail").and_then(|v| v.as_str()).unwrap_or(""),
                                );
                                ui.label(RichText::new(line).monospace().size(11.5).color(p.muted));
                            }
                        }
                    });
            }
        });
    }
}

/// Extract `{id}` from `/api/v1/instances/{id}<suffix>` so emulator-window actions cannot bypass
/// `lab_safety` start/restart/snapshot gates.
fn extract_instance_action_id<'a>(endpoint: &'a str, suffix: &str) -> Option<&'a str> {
    let rest = endpoint.strip_prefix("/api/v1/instances/")?;
    let id = rest.strip_suffix(suffix)?;
    if !id.is_empty() && !id.contains('/') {
        Some(id)
    } else {
        None
    }
}

/// Atomic UI-side VM start/restart gate with in-flight pending reservation tracking (P0-01 / P1-01).
/// Prunes stale (>15s) or already-online reservations, enforces full `evaluate_start_gate`
/// (Emergency Stop, Fail-Closed, binary checksums, HW Vulkan policy, concurrency limits),
/// and reserves approved targets immediately before the 2s daemon poll refreshes.
fn gate_and_reserve_vm_starts(
    safety: &LabSafetySnapshot,
    all_instances: &[InstanceView],
    pending: &mut BTreeMap<String, (GraphicsBackend, Instant, bool)>,
    targets: &[(String, GraphicsBackend)],
    now: Instant,
) -> Result<(), String> {
    const PENDING_TTL: Duration = Duration::from_secs(15);
    let online_ids: BTreeSet<String> = all_instances
        .iter()
        .filter(|i| is_online(i.metrics.state))
        .map(|i| i.config.id.to_string())
        .collect();

    // Prune expired reservations. Only prune on `online_ids` for fresh starts (`!was_online`);
    // restart reservations (`was_online == true`) are preserved for the full TTL across stale
    // cached online polls so rapid double-restarts cannot bypass the reservation (P1-01).
    pending.retain(|id, (_, ts, was_online)| {
        now.saturating_duration_since(*ts) <= PENDING_TTL
            && (*was_online || !online_ids.contains(id))
    });

    if targets.is_empty() {
        return Ok(());
    }

    let target_ids: BTreeSet<&str> = targets.iter().map(|(id, _)| id.as_str()).collect();
    for (id, _) in targets {
        if pending.contains_key(id) {
            return Err(
                "Launch or restart already in progress for this device; wait before retrying."
                    .into(),
            );
        }
    }

    let mut other_running_total = all_instances
        .iter()
        .filter(|i| {
            let id = i.config.id.to_string();
            is_online(i.metrics.state) && !target_ids.contains(id.as_str())
        })
        .count();
    let mut other_running_hw = all_instances
        .iter()
        .filter(|i| {
            let id = i.config.id.to_string();
            is_online(i.metrics.state)
                && !target_ids.contains(id.as_str())
                && backend_uses_host_gpu(i.config.graphics)
        })
        .count();

    for (pid, (backend, _, _)) in pending.iter() {
        if !online_ids.contains(pid) {
            other_running_total += 1;
            if backend_uses_host_gpu(*backend) {
                other_running_hw += 1;
            }
        }
    }

    let target_backends: Vec<GraphicsBackend> = targets.iter().map(|(_, b)| *b).collect();
    safety.evaluate_start_gate(&target_backends, other_running_total, other_running_hw)?;

    for (id, backend) in targets {
        let was_online = online_ids.contains(id);
        pending.insert(id.clone(), (*backend, now, was_online));
    }
    Ok(())
}

fn edition_badges(image_id: &str) -> (&'static str, Option<&'static str>) {
    if image_id.starts_with("aetheros-") {
        let ed = if image_id.contains("lite") {
            Some("Lite")
        } else if image_id.contains("dev") {
            Some("Developer")
        } else {
            Some("Digitalis")
        };
        return ("AetherOS 16", ed);
    }
    let ver = if image_id.contains("16") || image_id.contains("36") {
        "Android 16"
    } else if image_id.contains("15") || image_id.contains("35") {
        "Android 15"
    } else {
        "Android 14"
    };
    let ed = if image_id.contains("play") {
        Some("SDK Play")
    } else if image_id.contains("google") {
        Some("SDK Dev")
    } else {
        Some("SDK Lite")
    };
    (ver, ed)
}

fn parse_cli_overrides() {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if let Some(p) = arg.strip_prefix("--port=") {
            if p.parse::<u16>().is_ok() {
                std::env::set_var("AETHERDROID_DAEMON_PORT", p);
            }
        } else if arg == "--port" {
            if let Some(p) = args.next() {
                if p.parse::<u16>().is_ok() {
                    std::env::set_var("AETHERDROID_DAEMON_PORT", p);
                }
            }
        } else if let Some(d) = arg.strip_prefix("--data-dir=") {
            if !d.trim().is_empty() {
                std::env::set_var("AETHERDROID_DATA_DIR", d);
            }
        } else if arg == "--data-dir" {
            if let Some(d) = args.next() {
                if !d.trim().is_empty() {
                    std::env::set_var("AETHERDROID_DATA_DIR", d);
                }
            }
        }
    }
}

fn main() -> eframe::Result<()> {
    parse_cli_overrides();
    let icon = image::load_from_memory(include_bytes!(
        "../../../assets/brand/aetherdroid_icon_256.png"
    ))
    .ok()
    .map(|img| {
        let rgba = img.to_rgba8();
        egui::IconData {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
        }
    });

    let saved = load_ui_state();
    let args: Vec<String> = std::env::args().collect();
    let mut init_w = saved.width.clamp(740.0, 2560.0);
    let mut init_h = saved.height.clamp(480.0, 1440.0);
    let mut explicit_size = false;
    for w in args.windows(2) {
        if w[0] == "--size" {
            if let Some((sw, sh)) = w[1].split_once('x') {
                if let (Ok(pw), Ok(ph)) = (sw.parse::<f32>(), sh.parse::<f32>()) {
                    init_w = pw.clamp(740.0, 2560.0);
                    init_h = ph.clamp(480.0, 1440.0);
                    explicit_size = true;
                }
            }
        }
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AetherDroid")
        .with_decorations(false)
        .with_inner_size([init_w, init_h])
        .with_min_inner_size([740.0, 480.0]);
    if !explicit_size {
        if let (Some(x), Some(y)) = (saved.pos_x, saved.pos_y) {
            if (-50.0..=3000.0).contains(&x) && (-20.0..=1800.0).contains(&y) {
                viewport = viewport.with_position([x, y]);
            }
        }
    }
    if let Some(ic) = icon {
        viewport = viewport.with_icon(Arc::new(ic));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "AetherDroid",
        options,
        Box::new(|cc| Ok(Box::new(AetherApp::new(cc)))),
    )
}

#[cfg(test)]
mod agent4_defect_contract_tests {
    use super::*;

    #[test]
    fn def_ui_003_parses_wrapped_entries_and_legacy_array() {
        let wrapped = json!({
            "entries": [
                { "timestamp": "2026-12-28T12:00:00Z", "actor": "host", "action": "start", "detail": "ok" }
            ]
        });
        assert_eq!(parse_audit_entries(&wrapped).len(), 1);
        let legacy = json!([{ "action": "stop" }, { "action": "pair" }]);
        assert_eq!(parse_audit_entries(&legacy).len(), 2);
    }

    #[test]
    fn def_ui_007_batch_stop_payload_contains_ids() {
        let ids = vec!["11111111-1111-4111-8111-111111111101".into()];
        let body = build_batch_stop_payload(&ids);
        assert_eq!(body["ids"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn def_ui_008_install_apk_uses_path_key_not_apk_path() {
        let body = build_install_apk_payload(r"C:\Apps\sample.apk");
        assert_eq!(body["path"], r"C:\Apps\sample.apk");
        assert!(body.get("apk_path").is_none());
    }

    #[test]
    fn def_ui_010_pair_payload_includes_allowed_instances() {
        let ids = vec!["11111111-1111-4111-8111-111111111101".into()];
        let body = build_pair_payload("controller", false, &ids);
        assert_eq!(body["role"], "controller");
        assert_eq!(body["allowed_instances"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn def_ui_005_ui_state_path_lives_inside_unified_data_dir() {
        let p = ui_state_path();
        assert_eq!(p.parent().unwrap(), client::default_data_dir());
    }

    #[test]
    fn codex_p0_p1_atomic_pending_start_and_restart_safety_gates() {
        let mut safety = LabSafetySnapshot::inspect(None);
        safety.status = CoordinatorStatus::CoordinatorActive;
        safety.graphics_mode = GraphicsExecutionMode::SingleInstanceHwTest;
        safety.policy.emergency_stop = false;
        safety.policy.driver_fault_detected = false;
        safety.policy.user_gaming_active = false;
        safety.policy.allow_hw_vulkan = Some(true);
        safety.policy.max_concurrent_vms = Some(2);
        safety.policy.max_concurrent_hw_vms = Some(1);
        safety.daemon_checksum_mismatch = false;
        safety.gui_checksum_mismatch = false;

        let mut pending = BTreeMap::new();
        let now = Instant::now();
        // Rapid click 1: HW Vulkan VM A succeeds and reserves the single HW GPU slot.
        assert!(gate_and_reserve_vm_starts(
            &safety,
            &[],
            &mut pending,
            &[("vm-a".into(), GraphicsBackend::Vulkan)],
            now,
        )
        .is_ok());

        // Rapid click 2 (before daemon poll refreshes): HW Vulkan VM B is immediately blocked!
        let err = gate_and_reserve_vm_starts(
            &safety,
            &[],
            &mut pending,
            &[("vm-b".into(), GraphicsBackend::Vulkan)],
            now,
        )
        .unwrap_err();
        assert!(err.to_lowercase().contains("hardware") || err.to_lowercase().contains("limit"));

        // Duplicate click on VM A while in-flight is also rejected.
        assert!(gate_and_reserve_vm_starts(
            &safety,
            &[],
            &mut pending,
            &[("vm-a".into(), GraphicsBackend::Vulkan)],
            now,
        )
        .is_err());

        // Rapid double-restart against the same cached online instance must be rejected
        // (restart reservation is NOT prematurely pruned by stale cached online state).
        let online_vm = qa_fixture::sample_instances()
            .into_iter()
            .find(|i| is_online(i.metrics.state))
            .expect("fixture has running instance");
        let online_id = online_vm.config.id.to_string();
        let single_online = vec![online_vm.clone()];
        let mut restart_pending = BTreeMap::new();
        assert!(gate_and_reserve_vm_starts(
            &safety,
            &single_online,
            &mut restart_pending,
            &[(online_id.clone(), online_vm.config.graphics)],
            now,
        )
        .is_ok());
        assert!(gate_and_reserve_vm_starts(
            &safety,
            &single_online,
            &mut restart_pending,
            &[(online_id.clone(), online_vm.config.graphics)],
            now + Duration::from_millis(150),
        )
        .is_err());

        // Checksum mismatch blocks restart/start even for software VMs.
        safety.daemon_checksum_mismatch = true;
        assert!(gate_and_reserve_vm_starts(
            &safety,
            &[],
            &mut pending,
            &[("vm-sw".into(), GraphicsBackend::SwiftShader)],
            now,
        )
        .is_err());

        // Emulator-window action path extraction catches restart/start/snapshot endpoints.
        assert_eq!(
            extract_instance_action_id("/api/v1/instances/abc-123/restart", "/restart"),
            Some("abc-123")
        );
        assert_eq!(
            extract_instance_action_id("/api/v1/instances/abc-123/snapshot", "/snapshot"),
            Some("abc-123")
        );
        // R4-P1-06: Guarded lifecycle endpoints cover start, restart, stop, batch/stop, snapshot, restore, and quickboot reset.
        for p in [
            "/api/v1/instances/abc/start",
            "/api/v1/instances/abc/restart",
            "/api/v1/instances/abc/stop",
            "/api/v1/instances/batch/stop",
            "/api/v1/instances/abc/snapshot",
            "/api/v1/instances/abc/restore",
            "/api/v1/instances/abc/backup/restore",
            "/api/v1/instances/abc/quickboot/reset",
        ] {
            assert!(is_guarded_lifecycle_endpoint(p), "must guard {p}");
        }
        assert!(!is_guarded_lifecycle_endpoint(
            "/api/v1/instances/abc/touch"
        ));
    }

    #[test]
    fn unified_rc_visual_macro_and_agent_config_contracts() {
        let mac = build_visual_macro_payload(
            "Farm Loop",
            1.5,
            3,
            250,
            &[
                aetherdroid_gaming::MacroAction::Tap {
                    x_norm: 0.5,
                    y_norm: 0.5,
                },
                aetherdroid_gaming::MacroAction::WaitMs { ms: 1500 },
                aetherdroid_gaming::MacroAction::WaitForStill {
                    tolerance: 0.02,
                    consecutive_checks: 3,
                    max_polls: 10,
                },
            ],
        );
        let json = serde_json::to_value(&mac).expect("VisualMacro serializes");
        let rt: aetherdroid_gaming::VisualMacro =
            serde_json::from_value(json).expect("VisualMacro deserializes cleanly");
        assert_eq!(rt.name, "Farm Loop");
        assert_eq!(rt.loops, 3);
        assert_eq!(rt.gap_ms, 250);
        assert_eq!(rt.actions.len(), 3);
        assert!(matches!(
            rt.actions[2],
            aetherdroid_gaming::MacroAction::WaitForStill { .. }
        ));

        assert_eq!(
            encode_path_segment("Daily Quest/1?x#y%20").unwrap(),
            "Daily%20Quest%2F1%3Fx%23y%2520"
        );
        assert!(encode_path_segment("").is_err());
        assert!(encode_path_segment(".").is_err());
        assert!(encode_path_segment("..").is_err());

        let cfg_on = build_agent_config_payload(true, None);
        assert_eq!(cfg_on["enabled"], true);
        assert!(cfg_on.get("emergency_stop").is_none());

        let cfg_estop = build_agent_config_payload(false, Some(true));
        assert_eq!(cfg_estop["enabled"], false);
        assert_eq!(cfg_estop["emergency_stop"], true);

        let km_imp = build_import_keymap_payload("aetherdroid", "Shooter", "{}");
        assert_eq!(km_imp["format"], "aetherdroid");
        assert_eq!(km_imp["name"], "Shooter");
        assert_eq!(km_imp["json_body"], "{}");

        // Offline fixture client must fail closed on every live daemon call without loading tokens.
        let stub = DaemonClient::offline_stub();
        assert!(stub.token.is_empty());
        assert!(stub.post_json("/api/v1/instances", None).is_err());
        assert!(stub.delete("/api/v1/instances/abc").is_err());
    }

    #[test]
    fn macro_script_roundtrip_preserves_repeat_count_interval_and_steps() {
        let actions = vec![
            aetherdroid_gaming::MacroAction::Tap {
                x_norm: 0.5,
                y_norm: 0.25,
            },
            aetherdroid_gaming::MacroAction::WaitMs { ms: 400 },
            aetherdroid_gaming::MacroAction::Key { keycode: 62 },
            aetherdroid_gaming::MacroAction::Swipe {
                x1_norm: 0.2,
                y1_norm: 0.5,
                x2_norm: 0.8,
                y2_norm: 0.5,
                duration_ms: 150,
            },
        ];
        let payload = build_macro_script_payload("Boss Farm", 5, 1000, 1.0, &actions, 1280, 720);
        assert_eq!(payload["name"], "Boss Farm");
        assert_eq!(payload["steps"][0]["op"], "loop");
        assert_eq!(payload["steps"][0]["iterations"], 5);
        assert_eq!(
            deterministic_macro_uuid("Boss Farm"),
            deterministic_macro_uuid("Boss Farm")
        );

        let rt = macro_script_to_visual_macro(&payload, 1280, 720)
            .expect("script converts back to VisualMacro");
        assert_eq!(rt.name, "Boss Farm");
        assert_eq!(rt.loops, 5);
        assert_eq!(rt.gap_ms, 1000);
        assert_eq!(rt.actions.len(), 4);
    }

    #[test]
    fn reconnect_backoff_and_sync_payload_contracts() {
        assert_eq!(reconnect_backoff_secs(0), 1);
        assert_eq!(reconnect_backoff_secs(1), 1);
        assert_eq!(reconnect_backoff_secs(2), 2);
        assert_eq!(reconnect_backoff_secs(3), 4);
        assert_eq!(reconnect_backoff_secs(4), 8);
        assert_eq!(reconnect_backoff_secs(5), 15);
        assert_eq!(reconnect_backoff_secs(6), 30);
        assert_eq!(reconnect_backoff_secs(99), 30);

        let leader = "11111111-1111-4111-8111-111111111101";
        let followers = vec!["11111111-1111-4111-8111-111111111102".to_string()];
        let rel = build_sync_release_payload(leader, &followers);
        assert_eq!(rel["leader_id"], leader);
        assert_eq!(rel["follower_ids"].as_array().unwrap().len(), 1);
        assert!(rel.get("ids").is_none());

        let cmd = aetherdroid_contracts::InputCommand::Key {
            keycode: 62,
            down: true,
        };
        let batch = build_sync_batch_payload(leader, &followers, &cmd);
        assert_eq!(batch["leader_id"], leader);
        assert_eq!(batch["command"]["kind"], "key");
        assert_eq!(batch["command"]["keycode"], 62);
    }
}
