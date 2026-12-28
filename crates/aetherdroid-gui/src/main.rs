//! AetherDroid v0.8.0 — Native Pure-Rust Windows Desktop Application.
//! Built directly to the MuMuPlayer + LDPlayer 3-experience architecture with Windows 11 Fluent polish:
//!   1. Compact Single-Chrome Device Manager (flat subtle rows, zero duplicate title bars, zero boxes-in-boxes)
//!   2. Independent Frameless Native OS Emulator Windows (`show_viewport_immediate`, MMAP/gRPC 60 FPS RGBA)
//!   3. Consistent Fluent Modal Dialogs (Create Device with 3 Editions, Grouped Device Settings, Arrange Windows, Global Settings)

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod client;
mod components;
mod emulator_window;
mod icons;
mod modals;
mod theme;
mod widgets;

use aetherdroid_core::InstanceState;
use client::{list_local_apks, DaemonClient, InstanceView, LocalApk};
use components::{
    circle_action_button, context_menu_item, dialog_footer, dialog_header, empty_state,
    fluent_checkbox, fluent_search_field, fluent_slider_f32, fluent_text_field, loading_spinner,
    metadata_tag, primary_button, rail_nav_item, render_component_showcase, secondary_button,
    section_label, segmented_control, settings_group, settings_group_row, subtle_button, tab_strip,
    toggle_switch, ShowcaseState,
};
use egui::{
    Color32, ColorImage, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2,
};
use emulator_window::{EmulatorAction, EmulatorWindowState};
use icons::{paint_icon, Icon};
use modals::{
    create_payload_json, show_arrange_windows_modal, show_create_device_modal, show_delete_modal,
    show_device_settings_modal, show_global_settings_modal, update_config_json,
    ArrangeWindowsState, CreateDeviceState, DeviceSettingsState, GlobalPrefs, GlobalTab,
    ModalAction,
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
        }
    }
}

fn ui_state_path() -> std::path::PathBuf {
    let base = std::env::var("AETHERDROID_DATA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::env::var("LOCALAPPDATA")
                .map(|p| std::path::PathBuf::from(p).join("AetherDroid"))
                .unwrap_or_else(|_| std::path::PathBuf::from(".").join("AetherDroid"))
        });
    base.join("ui_state.json")
}

fn load_ui_state() -> PersistedUiState {
    std::fs::read_to_string(ui_state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RailTab {
    Devices,
    Remote,
    Tools,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolSubTab {
    MultiInstance,
    Performance,
    Macros,
    Storage,
    ImagesApks,
    Logs,
    Plugins,
}

struct SharedState {
    daemon_online: bool,
    instances: Vec<InstanceView>,
    host: Option<Value>,
    link_cfg: Option<Value>,
    link_devices: Vec<Value>,
    audit_logs: Vec<Value>,
    images: Vec<Value>,
    catalog_entries: Vec<Value>,
    visual_macros: Vec<Value>,
    agent_cfg: Option<Value>,
    apk_audits: BTreeMap<String, Value>,
    monitors: Vec<String>,
    hw_encoder: String,
    pairing_code: Option<String>,
    thumbs: BTreeMap<String, ColorImage>,
    thumbs_dirty: BTreeSet<String>,
    desktop_frame: Option<ColorImage>,
    notifications: Vec<String>,
    toast: Option<(String, Instant)>,
}

impl Default for SharedState {
    fn default() -> Self {
        Self {
            daemon_online: false,
            instances: Vec::new(),
            host: None,
            link_cfg: None,
            link_devices: Vec::new(),
            audit_logs: Vec::new(),
            images: Vec::new(),
            catalog_entries: Vec::new(),
            visual_macros: Vec::new(),
            agent_cfg: None,
            apk_audits: BTreeMap::new(),
            monitors: vec!["Primary monitor".into()],
            hw_encoder: "auto".into(),
            pairing_code: None,
            thumbs: BTreeMap::new(),
            thumbs_dirty: BTreeSet::new(),
            desktop_frame: None,
            notifications: Vec::new(),
            toast: None,
        }
    }
}

type InputQueue = Arc<(
    std::sync::Mutex<std::collections::VecDeque<(String, Option<Value>)>>,
    std::sync::Condvar,
)>;

struct AetherApp {
    client: DaemonClient,
    shared: Arc<Mutex<SharedState>>,
    rail: RailTab,
    tool_tab: ToolSubTab,
    grid_view: bool,
    sort_by: SortBy,
    search_open: bool,
    search_query: String,
    active_group: Option<String>,
    selected_ids: BTreeSet<String>,
    show_notifications: bool,
    last_saved_ui: Instant,
    brand_tex: Option<TextureHandle>,
    thumb_tex: BTreeMap<String, TextureHandle>,
    desktop_tex: Option<TextureHandle>,
    local_apks: Vec<LocalApk>,
    // Independent native OS emulator windows
    open_emulators: BTreeMap<String, EmulatorWindowState>,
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
    // Macros editor state
    macro_name: String,
    macro_steps: Vec<(String, String, u64)>,
    macro_speed: f32,
    macro_loops: u32,
    macro_gap_ms: u64,
    // Multi-instance synchronizer state (Master -> Followers with per-instance resolution scaling)
    sync_master: Option<String>,
    sync_followers: BTreeSet<String>,
    sync_paused: bool,
    // Auto-open flags for QA / shortcuts
    auto_open_emu: Option<String>,
    auto_open_done: bool,
    // Standalone QA Component Showcase (`--component-showcase` CLI flag ONLY)
    showcase_mode: bool,
    showcase_state: ShowcaseState,
    // Active background SDK image download ID
    installing_image: Arc<Mutex<Option<String>>>,
    // Strictly ordered FIFO input queue (flushes pending Down/Move before `/release-inputs` — P1-05!)
    input_queue: InputQueue,
}

impl AetherApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_native_fonts(&cc.egui_ctx);
        let client = DaemonClient::connect_or_autostart();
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

        let args: Vec<String> = std::env::args().collect();
        let showcase_mode = args.iter().any(|a| a == "--component-showcase");
        for w in args.windows(2) {
            match w[0].as_str() {
                "--theme" => match w[1].as_str() {
                    "light" => prefs.theme = ThemeMode::Light,
                    "system" => prefs.theme = ThemeMode::System,
                    "hc" => prefs.theme = ThemeMode::HighContrast,
                    _ => prefs.theme = ThemeMode::Dark,
                },
                "--tab" => match w[1].as_str() {
                    "remote" => rail = RailTab::Remote,
                    "tools" => rail = RailTab::Tools,
                    "images" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::ImagesApks;
                    }
                    "macros" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::Macros;
                    }
                    "multi" => {
                        rail = RailTab::Tools;
                        tool_tab = ToolSubTab::MultiInstance;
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
                _ => {}
            }
        }
        let _ = open_settings_first;

        let brand_tex =
            image::load_from_memory(include_bytes!("../../../desktop/src-tauri/icons/icon.png"))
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

        // Background daemon poller (strictly zero polling of screenshots for stopped devices!)
        {
            let mut c = client.clone();
            let s = shared.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || {
                let mut tick: u64 = 0;
                loop {
                    if c.token.is_empty() {
                        c.reload_token();
                    }
                    match c.get_instances() {
                        Ok(list) => {
                            let online_ids: Vec<String> = list
                                .iter()
                                .filter(|i| is_online(i.metrics.state))
                                .map(|i| i.config.id.to_string())
                                .collect();
                            {
                                let mut g = s.lock();
                                g.daemon_online = true;
                                g.instances = list;
                            }
                            if tick.is_multiple_of(4) {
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
                                    if let Some(arr) = al.as_array() {
                                        s.lock().audit_logs = arr.clone();
                                    }
                                }
                                if let Ok(imgs) = c.get_json("/api/v1/images") {
                                    if let Some(arr) = imgs.as_array() {
                                        s.lock().images = arr.clone();
                                    }
                                }
                                if let Ok(cat) = c.get_json("/api/v1/catalog") {
                                    if let Some(arr) = cat.get("entries").and_then(|v| v.as_array())
                                    {
                                        s.lock().catalog_entries = arr.clone();
                                    }
                                }
                                if let Ok(vm) = c.get_json("/api/v1/visual-macros") {
                                    if let Some(arr) = vm.as_array() {
                                        s.lock().visual_macros = arr.clone();
                                    }
                                }
                                if let Ok(ac) = c.get_json("/api/v1/agent/config") {
                                    s.lock().agent_cfg = Some(ac);
                                }
                            }
                            if tick == 0 {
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
                                        }
                                    }
                                }
                            }
                            // Adaptive low-frequency JPEG thumbnails ONLY for running instances (every ~6s)
                            if tick.is_multiple_of(3) {
                                for id in online_ids {
                                    if let Ok(img) = c.fetch_image(&format!(
                                        "/api/v1/instances/{id}/screen.jpg?q=65"
                                    )) {
                                        let mut g = s.lock();
                                        g.thumbs.insert(id.clone(), img);
                                        g.thumbs_dirty.insert(id);
                                    }
                                }
                            }
                            ctx.request_repaint();
                        }
                        Err(_) => {
                            s.lock().daemon_online = false;
                            c.reload_token();
                        }
                    }
                    tick = tick.wrapping_add(1);
                    std::thread::sleep(Duration::from_millis(2000));
                }
            });
        }

        // Dedicated single-threaded FIFO worker for ordered touch/key/mouse/release-inputs (P1-05)
        let input_queue: InputQueue = Arc::new((
            std::sync::Mutex::new(std::collections::VecDeque::with_capacity(64)),
            std::sync::Condvar::new(),
        ));
        {
            let c = client.clone();
            let iq = input_queue.clone();
            std::thread::spawn(move || loop {
                let item = {
                    let (lock, cv) = &*iq;
                    let mut q = match lock.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    while q.is_empty() {
                        q = match cv.wait(q) {
                            Ok(g) => g,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                    }
                    q.pop_front()
                };
                if let Some((ep, body)) = item {
                    let _ = c.post_json(&ep, body);
                }
            });
        }

        Self {
            client,
            shared,
            rail,
            tool_tab,
            grid_view,
            sort_by,
            search_open: false,
            search_query: String::new(),
            active_group: None,
            selected_ids: BTreeSet::new(),
            show_notifications: false,
            last_saved_ui: Instant::now(),
            brand_tex,
            thumb_tex: BTreeMap::new(),
            desktop_tex: None,
            local_apks: list_local_apks(),
            open_emulators: BTreeMap::new(),
            prefs,
            global_modal_open: false,
            global_tab: GlobalTab::General,
            create_modal,
            device_modal: None,
            arrange_modal,
            confirm_delete: None,
            rename_modal: None,
            group_modal: None,
            manage_groups_open: false,
            macro_name: "AFK Loop".into(),
            macro_steps: vec![
                ("Tap".into(), "640, 360".into(), 500),
                ("Wait".into(), "2000 ms".into(), 2000),
            ],
            macro_speed: 1.0,
            macro_loops: 1,
            macro_gap_ms: 250,
            sync_master: None,
            sync_followers: BTreeSet::new(),
            sync_paused: false,
            auto_open_emu,
            auto_open_done: false,
            showcase_mode,
            showcase_state: ShowcaseState::default(),
            installing_image: Arc::new(Mutex::new(None)),
            input_queue,
        }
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
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let msg = match c.post_json(&path, body) {
                Ok(_) => ok_msg,
                Err(e) => format!("Failed: {e}"),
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
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || {
            let msg = match c.delete(&path) {
                Ok(()) => ok_msg,
                Err(e) => format!("Delete failed: {e}"),
            };
            let mut g = s.lock();
            g.notifications.push(msg.clone());
            g.toast = Some((msg, Instant::now()));
        });
    }

    fn open_emulator_window(&mut self, inst: &InstanceView) {
        let id = inst.config.id.to_string();
        if !self.open_emulators.contains_key(&id) {
            self.open_emulators
                .insert(id, EmulatorWindowState::open(inst, self.client.clone()));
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

        // Escape dismisses popovers and lightweight inline dialogs cleanly
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.show_notifications = false;
            self.rename_modal = None;
            self.group_modal = None;
            self.manage_groups_open = false;
        }

        // Persist window geometry + preferences every 4s (or on close)
        let closing = ctx.input(|i| i.viewport().close_requested());
        if closing || self.last_saved_ui.elapsed().as_secs() >= 4 {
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
            save_ui_state(&PersistedUiState {
                width: inner.width().max(720.0),
                height: inner.height().max(480.0),
                pos_x: rect.map(|r| r.left()),
                pos_y: rect.map(|r| r.top()),
                grid_view: self.grid_view,
                sort_by: sort_s.into(),
                theme: theme_s.into(),
            });
        }

        // Snapshot shared state once per frame
        let (
            daemon_online,
            instances,
            host,
            link_cfg,
            link_devices,
            audit_logs,
            images,
            monitors,
            hw_encoder,
            pairing_code,
            notifications,
            toast_txt,
        ) = {
            let mut g = self.shared.lock();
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
            (
                g.daemon_online,
                g.instances.clone(),
                g.host.clone(),
                g.link_cfg.clone(),
                g.link_devices.clone(),
                g.audit_logs.clone(),
                g.images.clone(),
                g.monitors.clone(),
                g.hw_encoder.clone(),
                g.pairing_code.clone(),
                g.notifications.clone(),
                toast,
            )
        };

        // Optional --open-emulator auto-launch once instances load
        if !self.auto_open_done && !instances.is_empty() {
            if let Some(ref target_name) = self.auto_open_emu.clone() {
                if let Some(inst) = instances
                    .iter()
                    .find(|i| i.config.name.eq_ignore_ascii_case(target_name))
                    .or_else(|| instances.first())
                {
                    self.open_emulator_window(inst);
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
        let mut to_close = Vec::new();
        let mut emu_posts = Vec::new();
        let mut emu_open_settings = None;
        let mut emu_switch_rail = None;
        let mut emu_switch_tool = None;

        let active_sync_master = if self.sync_paused {
            None
        } else {
            self.sync_master.clone()
        };
        let active_sync_followers: Vec<String> = self
            .sync_followers
            .iter()
            .filter(|fid| active_sync_master.as_deref() != Some(fid.as_str()))
            .cloned()
            .collect();
        for (id, emu) in self.open_emulators.iter_mut() {
            if active_sync_master.as_deref() == Some(id.as_str()) {
                emu.sync_all = !active_sync_followers.is_empty();
                emu.sync_followers = active_sync_followers.clone();
            } else {
                emu.sync_all = false;
                emu.sync_followers.clear();
            }
            for act in emu.show_viewport(ctx, &p) {
                match act {
                    EmulatorAction::CloseWindow => to_close.push(id.clone()),
                    EmulatorAction::OpenSettings(sid) => emu_open_settings = Some(sid),
                    EmulatorAction::OpenApksTab => {
                        emu_switch_rail = Some(RailTab::Tools);
                        emu_switch_tool = Some(ToolSubTab::ImagesApks);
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
                                        Ok(()) => {
                                            format!("Saved screenshot: {}", out_path.display())
                                        }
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
                }
            }
        }
        for id in to_close {
            self.open_emulators.remove(&id);
        }
        for (ep, body, msg) in emu_posts {
            // High-priority safety release flushes ONLY pending non-release inputs for THIS
            // instance on the SAME single-threaded FIFO worker so other instances' Up events
            // are preserved and no stale Down/Move can execute after release (P1-05).
            if ep.ends_with("/release-inputs") {
                let target_prefix = ep.trim_end_matches("release-inputs");
                let target_id = target_prefix
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or("");
                let (lock, cv) = &*self.input_queue;
                let mut q = match lock.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                // Strip target_id from multi-instance sync payloads in-place so we NEVER drop
                // pending Up/key events belonging to other instances; if a sync batch still needs
                // to run for followers, this release-inputs stays queued AFTER it on the FIFO.
                for (queued_ep, queued_body) in q.iter_mut() {
                    if target_id.is_empty() {
                        break;
                    }
                    if queued_ep.ends_with("/sync/batch") {
                        if let Some(b) = queued_body.as_mut() {
                            if let Some(arr) =
                                b.get_mut("follower_ids").and_then(|v| v.as_array_mut())
                            {
                                arr.retain(|x| x.as_str() != Some(target_id));
                            }
                        }
                    } else if queued_ep.ends_with("/sync/key") {
                        if let Some(b) = queued_body.as_mut() {
                            if let Some(arr) = b.get_mut("ids").and_then(|v| v.as_array_mut()) {
                                arr.retain(|x| x.as_str() != Some(target_id));
                            }
                        }
                    }
                }
                q.retain(|(queued_ep, queued_body)| {
                    if queued_ep.ends_with("/release-inputs") {
                        return true;
                    }
                    if queued_ep.starts_with(target_prefix) {
                        return false;
                    }
                    if !target_id.is_empty() && queued_ep.ends_with("/sync/batch") {
                        let only_target = queued_body.as_ref().is_some_and(|b| {
                            b.get("leader_id").and_then(|v| v.as_str()) == Some(target_id)
                                && b.get("follower_ids")
                                    .and_then(|v| v.as_array())
                                    .is_none_or(|arr| arr.is_empty())
                        });
                        if only_target {
                            return false;
                        }
                    }
                    if !target_id.is_empty() && queued_ep.ends_with("/sync/key") {
                        let empty_ids = queued_body.as_ref().is_some_and(|b| {
                            b.get("ids")
                                .and_then(|v| v.as_array())
                                .is_some_and(|arr| arr.is_empty())
                        });
                        if empty_ids {
                            return false;
                        }
                    }
                    true
                });
                q.push_back((ep, body));
                cv.notify_one();
                if !msg.is_empty() {
                    self.shared.lock().toast = Some((msg, Instant::now()));
                }
            } else if ep.ends_with("/touch")
                || ep.ends_with("/swipe")
                || ep.ends_with("/key")
                || ep.ends_with("/mouse")
                || ep.ends_with("/gamepad")
                || ep.ends_with("/sync/batch")
                || ep.ends_with("/sync/key")
            {
                let (lock, cv) = &*self.input_queue;
                let mut q = match lock.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let is_move_only = body.as_ref().is_some_and(|b| {
                    b.get("action").and_then(|v| v.as_str()) == Some("move")
                        || b.pointer("/command/points")
                            .and_then(|v| v.as_array())
                            .is_some_and(|pts| {
                                !pts.is_empty()
                                    && pts.iter().all(|p| {
                                        p.get("phase").and_then(|v| v.as_str()) == Some("move")
                                    })
                            })
                });
                if q.len() < 64 || !is_move_only {
                    q.push_back((ep, body));
                    cv.notify_one();
                }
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
                            Some(json!({ "apk_path": path.to_string_lossy() })),
                            format!("Installed APK on {}", running.config.name),
                        );
                    }
                }
            }
        }

        // 1. SINGLE CLEAN 42px FRAMELESS TITLE BAR (whisper hairline bottom divider, NO 4-sided box!)
        egui::TopBottomPanel::top("header_bar")
            .exact_height(42.0)
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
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
                            .font(semibold_font(14.0))
                            .color(p.text),
                    );
                    if !daemon_online {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Connecting…").size(12.0).color(p.warn));
                    }

                    // Native frameless drag-to-move & double-click maximize spacer
                    let drag_w = (ui.available_width() - 210.0).max(24.0);
                    let (_dr, drag_resp) =
                        ui.allocate_exact_size(Vec2::new(drag_w, 32.0), Sense::click_and_drag());
                    if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    }
                    if drag_resp.double_clicked() {
                        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if win_control_btn(ui, &p, Icon::Close, true, "Close").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        if win_control_btn(ui, &p, Icon::Maximize, false, "Maximize / Restore")
                            .clicked()
                        {
                            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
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

        // 2. NARROW WINDOWS 11 FLUENT LEFT RAIL (`68px`, 3px blue active accent pill, single right hairline)
        if !self.showcase_mode {
            egui::SidePanel::left("nav_rail")
                .exact_width(68.0)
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
                            (RailTab::Remote, Icon::Remote, "Remote"),
                            (RailTab::Tools, Icon::Tools, "Tools"),
                        ] {
                            if rail_nav_item(ui, &p, icon, label, self.rail == tab, 54.0).clicked()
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
                match self.rail {
                    RailTab::Devices => self.render_device_manager(ui, &p, &instances),
                    RailTab::Remote => {
                        self.render_remote(ui, &p, &link_cfg, &link_devices, &pairing_code)
                    }
                    RailTab::Tools => {
                        self.render_tools(ui, &p, &instances, &host, &images, &audit_logs)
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
                format!("Arranged emulator windows ({layout})"),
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

        if let ModalAction::RunWhpxTest = show_global_settings_modal(
            ctx,
            &mut self.global_modal_open,
            &mut self.global_tab,
            &mut self.prefs,
            &audit_logs,
            &hw_encoder,
            &p,
        ) {
            self.spawn_post(
                "/api/v1/whpx/selftest".into(),
                None,
                "WHPX hypervisor self-test passed".into(),
            );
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
    }
}

impl AetherApp {
    /// A. Compact MuMuPlayer / LDPlayer Device Manager (`media_1798391161765_5ff1bbd9.png`)
    fn render_device_manager(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
    ) {
        // Action toolbar
        ui.horizontal(|ui| {
            if accent_btn(ui, p, Some(Icon::Plus), "New device").clicked() {
                self.create_modal.open = true;
            }
            if secondary_btn(ui, p, None, "Clone").clicked() {
                let target = self
                    .selected_ids
                    .iter()
                    .next()
                    .and_then(|sid| instances.iter().find(|i| i.config.id.to_string() == *sid))
                    .or_else(|| instances.first());
                if let Some(inst) = target {
                    self.spawn_post(
                        format!("/api/v1/instances/{}/clone", inst.config.id),
                        Some(json!({ "name": format!("{}-Copy", inst.config.name) })),
                        format!("Cloned {}", inst.config.name),
                    );
                }
            }
            if secondary_btn(ui, p, None, "Arrange").clicked() {
                self.arrange_modal.open = true;
            }

            if !self.selected_ids.is_empty() {
                let ids: Vec<String> = self.selected_ids.iter().cloned().collect();
                let count = ids.len();
                ui.menu_button(format!("Batch ({count})"), |ui| {
                    if ui.button("Start selected").clicked() {
                        self.spawn_post(
                            "/api/v1/instances/batch/start".into(),
                            Some(json!({ "ids": ids, "interval_secs": self.prefs.batch_interval_secs })),
                            format!("Starting {count} device(s)…"),
                        );
                        ui.close_menu();
                    }
                    if ui.button("Restart selected").clicked() {
                        self.spawn_post(
                            "/api/v1/instances/batch/restart".into(),
                            Some(json!({ "ids": ids, "interval_secs": self.prefs.batch_interval_secs })),
                            format!("Restarting {count} device(s)…"),
                        );
                        ui.close_menu();
                    }
                    if ui.button("Stop all running").clicked() {
                        self.spawn_post("/api/v1/instances/batch/stop".into(), None, "Stopping running devices…".into());
                        ui.close_menu();
                    }
                    if ui.button("Clear selection").clicked() {
                        self.selected_ids.clear();
                        ui.close_menu();
                    }
                });
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_ghost_btn(ui, p, Icon::Grid, self.grid_view, "Grid view").clicked() {
                    self.grid_view = true;
                }
                if icon_ghost_btn(ui, p, Icon::List, !self.grid_view, "List view").clicked() {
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
                if icon_ghost_btn(ui, p, Icon::Search, self.search_open, "Search devices").clicked() {
                    self.search_open = !self.search_open;
                    if !self.search_open {
                        self.search_query.clear();
                    }
                }
                if self.search_open {
                    fluent_search_field(ui, p, &mut self.search_query, "Search devices…", 190.0);
                }
            });
        });

        // Optional active group filter chip
        if let Some(ref grp) = self.active_group.clone() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                metadata_tag(
                    ui,
                    p,
                    &format!("Group: {grp}"),
                    Some((p.accent_soft, p.accent)),
                );
                if subtle_button(ui, p, None, "Show all").clicked() {
                    self.active_group = None;
                }
            });
        }

        ui.add_space(14.0);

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
            if empty_state(
                ui,
                p,
                Icon::Devices,
                "No Android devices yet",
                "Create a Gaming, Lite, or Developer Edition device to get started.",
                Some("New device"),
            ) {
                self.create_modal.open = true;
            }
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.grid_view {
                let cols = ((ui.available_width() / 264.0) as usize).clamp(2, 4);
                egui::Grid::new("dev_grid")
                    .num_columns(cols)
                    .spacing([12.0, 12.0])
                    .show(ui, |ui| {
                        for (idx, inst) in filtered.iter().enumerate() {
                            self.render_device_grid_card(ui, p, idx, inst);
                            if (idx + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
            } else {
                // MuMuPlayer + Windows 11 Fluent flat list container (subtle surface, NO boxed cards!)
                for (idx, inst) in filtered.iter().enumerate() {
                    self.render_device_row(ui, p, idx, inst, idx + 1 == filtered.len());
                }
            }
        });
    }

    fn render_device_row(
        &mut self,
        ui: &mut egui::Ui,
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

        let frame_fill = if selected {
            p.surface_hover
        } else {
            Color32::TRANSPARENT
        };
        let resp = egui::Frame::new()
            .fill(frame_fill)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(10, pad))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // 1. Clean Fluent 18x18 checkbox
                    let mut checked = selected;
                    if compact_checkbox(ui, p, &mut checked).clicked() {
                        if checked {
                            self.selected_ids.insert(id.clone());
                        } else {
                            self.selected_ids.remove(&id);
                        }
                    }
                    ui.add_space(8.0);

                    // 2. MuMuPlayer-proportioned 124x70 16:9 thumbnail with `# idx` badge & bottom status bar
                    let (trect, tresp) =
                        ui.allocate_exact_size(Vec2::new(124.0, 70.0), Sense::click());
                    ui.painter()
                        .rect_filled(trect, CornerRadius::same(7), p.surface);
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
                                Rect::from_center_size(
                                    trect.center() - Vec2::new(0.0, 6.0),
                                    Vec2::splat(20.0),
                                ),
                                Icon::Devices,
                                p.accent,
                            );
                        }
                    } else {
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(
                                trect.center() - Vec2::new(0.0, 8.0),
                                Vec2::splat(20.0),
                            ),
                            Icon::Devices,
                            p.muted,
                        );
                    }
                    // Subtle `# 0` index badge in top-left of thumbnail (exact MuMu detail)
                    let idx_badge =
                        Rect::from_min_size(trect.min + Vec2::new(5.0, 5.0), Vec2::new(26.0, 16.0));
                    ui.painter().rect_filled(
                        idx_badge,
                        CornerRadius::same(4),
                        Color32::from_black_alpha(150),
                    );
                    ui.painter().text(
                        idx_badge.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("#{idx}"),
                        egui::FontId::proportional(10.0),
                        Color32::from_gray(235),
                    );
                    // Bottom translucent status ribbon inside thumbnail
                    let bar = Rect::from_min_max(
                        Pos2::new(trect.left(), trect.bottom() - 20.0),
                        trect.max,
                    );
                    ui.painter().rect_filled(
                        bar,
                        CornerRadius {
                            nw: 0,
                            ne: 0,
                            sw: 7,
                            se: 7,
                        },
                        Color32::from_black_alpha(if running { 145 } else { 175 }),
                    );
                    ui.painter().text(
                        bar.center(),
                        egui::Align2::CENTER_CENTER,
                        if running { "Running" } else { "Powered Off" },
                        semibold_font(10.5),
                        if running {
                            Color32::from_rgb(87, 217, 163)
                        } else {
                            Color32::from_gray(225)
                        },
                    );
                    ui.painter().rect_stroke(
                        trect,
                        CornerRadius::same(7),
                        Stroke::new(1.0, p.divider),
                        egui::StrokeKind::Inside,
                    );
                    if tresp.clicked() && running {
                        self.open_emulator_window(inst);
                    }

                    ui.add_space(14.0);

                    // 3. Semibold title + single clean edition badge + quiet dot-separated tabular spec line
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(
                                RichText::new(&inst.config.name)
                                    .font(semibold_font(15.0))
                                    .color(p.text),
                            );
                            let badge_fg = if p.is_light {
                                Color32::from_rgb(3, 105, 161)
                            } else {
                                Color32::from_rgb(125, 211, 252)
                            };
                            let combined = match edition_tag {
                                Some(ed) => format!("{android_tag} · {ed}"),
                                None => android_tag.to_string(),
                            };
                            metadata_tag(ui, p, &combined, Some((p.accent_soft, badge_fg)));
                        });
                        ui.label(
                            RichText::new(format!(
                                "{} Cores · {} GB · {} × {} · {} DPI",
                                inst.config.vcpus,
                                (inst.config.ram_mb / 1024).max(1),
                                inst.config.display.width,
                                inst.config.display.height,
                                inst.config.display.dpi
                            ))
                            .size(12.0)
                            .color(p.muted),
                        );
                    });

                    // 4. Right MuMu-style circular Play / Open button + `...` vector context menu
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let menu_resp = icon_ghost_btn(ui, p, Icon::More, false, "More actions");
                        menu_resp.context_menu(|ui| self.render_device_context_menu(ui, p, inst));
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
                                self.render_device_context_menu(ui, p, inst);
                            },
                        );

                        ui.add_space(6.0);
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
                                self.open_emulator_window(inst);
                            }
                        } else if circle_action_button(
                            ui,
                            p,
                            Icon::Play,
                            if p.is_light {
                                Color32::from_rgb(226, 232, 240)
                            } else {
                                p.surface_hover
                            },
                            p.text,
                            "Start device",
                        )
                        .clicked()
                        {
                            self.spawn_post(
                                format!("/api/v1/instances/{id}/start"),
                                None,
                                format!("Starting {}…", inst.config.name),
                            );
                        }
                    });
                });
            });
        let _ = resp;
        if !is_last {
            let r = ui.available_rect_before_wrap();
            ui.painter().line_segment(
                [
                    Pos2::new(r.left() + 8.0, r.top()),
                    Pos2::new(r.right() - 8.0, r.top()),
                ],
                Stroke::new(1.0, p.divider),
            );
        }
    }

    fn render_device_grid_card(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        idx: usize,
        inst: &InstanceView,
    ) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.divider))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(236.0);
                let (trect, tresp) =
                    ui.allocate_exact_size(Vec2::new(216.0, 122.0), Sense::click());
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
                } else {
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(trect.center(), Vec2::splat(24.0)),
                        Icon::Devices,
                        p.muted,
                    );
                }
                let idx_badge =
                    Rect::from_min_size(trect.min + Vec2::new(6.0, 6.0), Vec2::new(26.0, 16.0));
                ui.painter().rect_filled(
                    idx_badge,
                    CornerRadius::same(4),
                    Color32::from_black_alpha(150),
                );
                ui.painter().text(
                    idx_badge.center(),
                    egui::Align2::CENTER_CENTER,
                    format!("#{idx}"),
                    egui::FontId::proportional(10.0),
                    Color32::from_gray(235),
                );
                if tresp.clicked() && running {
                    self.open_emulator_window(inst);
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
                            RichText::new(if running { "Running" } else { "Powered Off" })
                                .size(11.5)
                                .color(if running { p.online } else { p.muted }),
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
                                self.open_emulator_window(inst);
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
                            self.spawn_post(
                                format!("/api/v1/instances/{id}/start"),
                                None,
                                format!("Starting {}…", inst.config.name),
                            );
                        }
                    });
                });
            });
    }

    fn render_device_context_menu(&mut self, ui: &mut egui::Ui, p: &Palette, inst: &InstanceView) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        if running && context_menu_item(ui, p, Icon::Monitor, "Open window", false).clicked() {
            self.open_emulator_window(inst);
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
                self.spawn_post(
                    format!("/api/v1/instances/{id}/start"),
                    None,
                    format!("Starting {}…", inst.config.name),
                );
            }
            ui.close_menu();
        }
        if running && context_menu_item(ui, p, Icon::Restart, "Restart", false).clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/restart"),
                None,
                format!("Restarting {}…", inst.config.name),
            );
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
            self.spawn_post(
                format!("/api/v1/instances/{id}/snapshot"),
                Some(json!({ "name": "manual" })),
                format!("Snapshot created for {}", inst.config.name),
            );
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

    /// B. Clean Fluent AetherLink Remote Control Tab
    fn render_remote(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        link_cfg: &Option<Value>,
        devices: &[Value],
        pairing_code: &Option<String>,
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

        ui.horizontal(|ui| {
            if accent_btn(ui, p, Some(Icon::Remote), "Generate pairing code").clicked() {
                let c = self.client.clone();
                let s = self.shared.clone();
                let allowed_instances: Vec<String> = self
                    .shared
                    .lock()
                    .instances
                    .iter()
                    .map(|i| i.config.id.to_string())
                    .collect();
                std::thread::spawn(move || {
                    let _ = c.post_json("/api/v1/link/config", Some(json!({ "enabled": true, "full_desktop_mode_authorized": desktop_auth })));
                    match c.post_json(
                        "/api/v1/link/pair",
                        Some(json!({
                            "role": "controller",
                            "allowed_instances": allowed_instances,
                            "desktop_authorized": desktop_auth,
                        })),
                    ) {
                        Ok(v) => {
                            let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let mut g = s.lock();
                            g.pairing_code = Some(code.clone());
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

        if let Some(code) = pairing_code {
            ui.add_space(12.0);
            settings_group(ui, p, |ui| {
                settings_group_row(
                    ui,
                    p,
                    "One-time pairing code",
                    Some("Enter this 6-digit code in AetherLink on Android"),
                    true,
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

    /// C. Advanced Tools Workspace (Clean Fluent Underline Tabs + Full 3-Edition Android Image Manager)
    fn render_tools(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        host: &Option<Value>,
        images: &[Value],
        audit_logs: &[Value],
    ) {
        tab_strip(
            ui,
            p,
            &mut self.tool_tab,
            &[
                (ToolSubTab::MultiInstance, "Multi-instance"),
                (ToolSubTab::ImagesApks, "Images & APKs"),
                (ToolSubTab::Performance, "Performance"),
                (ToolSubTab::Macros, "Macros & Agent"),
                (ToolSubTab::Storage, "Storage"),
                (ToolSubTab::Logs, "Logs"),
                (ToolSubTab::Plugins, "Plugins"),
            ],
        );
        ui.add_space(14.0);

        egui::ScrollArea::vertical().show(ui, |ui| match self.tool_tab {
            ToolSubTab::MultiInstance => {
                let running_list: Vec<&InstanceView> =
                    instances.iter().filter(|i| is_online(i.metrics.state)).collect();
                ui.horizontal(|ui| {
                    if accent_btn(ui, p, Some(Icon::Plus), "Add instance").clicked() {
                        self.create_modal.open = true;
                    }
                    if secondary_btn(ui, p, Some(Icon::Arrange), "Arrange windows").clicked() {
                        self.arrange_modal.open = true;
                    }
                    if secondary_btn(ui, p, Some(Icon::Stop), "Stop all").clicked() {
                        self.spawn_post("/api/v1/instances/batch/stop".into(), None, "Stopping all running instances".into());
                    }
                });
                ui.add_space(12.0);

                // Clean MuMuPlayer/LDPlayer-style Synchronizer control section
                section_label(ui, p, "Multi-Instance Synchronizer");
                settings_group(ui, p, |ui| {
                    let follower_cnt = self
                        .sync_followers
                        .iter()
                        .filter(|fid| self.sync_master.as_deref() != Some(fid.as_str()))
                        .count();
                    let status_sub = match (&self.sync_master, self.sync_paused) {
                        (Some(_), true) => format!("Paused · {follower_cnt} follower(s) selected"),
                        (Some(_), false) if follower_cnt > 0 => format!(
                            "Active · Master broadcasting with automatic coordinate scaling to {follower_cnt} follower(s)"
                        ),
                        (Some(_), false) => "Select one or more Follower checkboxes below".into(),
                        (None, _) => "Pick a running Master instance below to mirror inputs across followers".into(),
                    };
                    settings_group_row(ui, p, "Input synchronization", Some(&status_sub), true, |ui| {
                        let has_sync = self.sync_master.is_some() && follower_cnt > 0;
                        if has_sync {
                            let pause_lbl = if self.sync_paused { "Resume" } else { "Pause" };
                            if secondary_btn(ui, p, None, pause_lbl).clicked() {
                                self.sync_paused = !self.sync_paused;
                            }
                            if secondary_btn(ui, p, Some(Icon::Stop), "Release all").clicked() {
                                if let Some(mid) = self.sync_master.clone() {
                                    let fids: Vec<String> = self
                                        .sync_followers
                                        .iter()
                                        .filter(|f| *f != &mid)
                                        .cloned()
                                        .collect();
                                    self.spawn_post(
                                        "/api/v1/instances/sync/release-all".into(),
                                        Some(json!({ "leader_id": mid, "follower_ids": fids })),
                                        "Released synchronized inputs on master & followers".into(),
                                    );
                                }
                            }
                            metadata_tag(
                                ui,
                                p,
                                if self.sync_paused { "Paused" } else { "Syncing" },
                                if self.sync_paused { None } else { Some((p.online_soft, p.online)) },
                            );
                        } else {
                            ui.label(RichText::new(format!("{} running", running_list.len())).size(12.0).color(p.muted));
                        }
                    });
                });
                ui.add_space(10.0);

                settings_group(ui, p, |ui| {
                    for (idx, inst) in instances.iter().enumerate() {
                        let id = inst.config.id.to_string();
                        let running = is_online(inst.metrics.state);
                        let is_master = self.sync_master.as_deref() == Some(id.as_str());
                        let (ver_tag, ed_tag) = edition_badges(&inst.config.image_id);
                        let sub = format!(
                            "{ver_tag}{} · {}×{} · {} cores · {} GB",
                            ed_tag.map(|e| format!(" {e}")).unwrap_or_default(),
                            inst.config.display.width,
                            inst.config.display.height,
                            inst.config.vcpus,
                            inst.config.ram_mb / 1024
                        );
                        settings_group_row(ui, p, &inst.config.name, Some(&sub), idx + 1 == instances.len(), |ui| {
                            if running {
                                if secondary_btn(
                                    ui,
                                    p,
                                    None,
                                    if is_master { "Master ✓" } else { "Set Master" },
                                )
                                .clicked()
                                {
                                    if is_master {
                                        self.sync_master = None;
                                    } else {
                                        self.sync_master = Some(id.clone());
                                        self.sync_followers.remove(&id);
                                        self.sync_paused = false;
                                    }
                                }
                                if !is_master {
                                    let mut follow = self.sync_followers.contains(&id);
                                    if fluent_checkbox(ui, p, &mut follow, Some("Follow")).clicked() {
                                        if follow {
                                            self.sync_followers.insert(id.clone());
                                        } else {
                                            self.sync_followers.remove(&id);
                                        }
                                    }
                                }
                            }
                            if icon_ghost_btn(ui, p, Icon::Settings, false, "Settings").clicked() {
                                self.device_modal = Some(DeviceSettingsState::from_instance(inst));
                            }
                            if running {
                                if icon_ghost_btn(ui, p, Icon::Monitor, false, "Open window").clicked() {
                                    self.open_emulator_window(inst);
                                }
                                if icon_ghost_btn(ui, p, Icon::Stop, false, "Stop").clicked() {
                                    self.open_emulators.remove(&id);
                                    if self.sync_master.as_deref() == Some(id.as_str()) {
                                        self.sync_master = None;
                                    }
                                    self.sync_followers.remove(&id);
                                    self.spawn_post(format!("/api/v1/instances/{id}/stop"), None, format!("Stopped {}", inst.config.name));
                                }
                            } else if icon_ghost_btn(ui, p, Icon::Play, false, "Start").clicked() {
                                self.spawn_post(format!("/api/v1/instances/{id}/start"), None, format!("Starting {}…", inst.config.name));
                            }
                            metadata_tag(
                                ui,
                                p,
                                if running { "Running" } else { "Stopped" },
                                if running { Some((p.online_soft, p.online)) } else { None },
                            );
                        });
                    }
                });
            }
            ToolSubTab::Performance => {
                let cpu = host.as_ref().and_then(|v| v.pointer("/host/cpu_brand")).and_then(|v| v.as_str()).unwrap_or("Host CPU");
                let daemon_rss = host.as_ref().and_then(|v| v.get("daemon_rss_mb")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                section_label(ui, p, "Host");
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Processor", None, false, |ui| {
                        ui.label(RichText::new(cpu).size(12.5).color(p.text_sec));
                    });
                    settings_group_row(ui, p, "Daemon memory", None, true, |ui| {
                        ui.label(RichText::new(format!("{daemon_rss:.1} MB")).monospace().size(12.5).color(p.online));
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
                        settings_group_row(ui, p, &inst.config.name, None, idx + 1 == instances.len(), |ui| {
                            ui.label(RichText::new(detail).monospace().size(12.0).color(if running { p.text } else { p.muted }));
                        });
                    }
                });
            }
            ToolSubTab::Macros => {
                let (visual_macros, agent_cfg) = {
                    let g = self.shared.lock();
                    (g.visual_macros.clone(), g.agent_cfg.clone())
                };
                let running_inst = instances.iter().find(|i| is_online(i.metrics.state));

                section_label(ui, p, "Visual Macro Editor");
                ui.horizontal(|ui| {
                    fluent_text_field(ui, p, &mut self.macro_name, "Macro name", 190.0);
                    if secondary_btn(ui, p, None, "+ Tap").clicked() {
                        self.macro_steps.push(("Tap".into(), "640, 360".into(), 0));
                    }
                    if secondary_btn(ui, p, None, "+ Swipe").clicked() {
                        self.macro_steps.push(("Swipe".into(), "640,560 -> 640,220".into(), 220));
                    }
                    if secondary_btn(ui, p, None, "+ Key").clicked() {
                        self.macro_steps.push(("Key".into(), "3 (Home)".into(), 0));
                    }
                    if secondary_btn(ui, p, None, "+ Wait").clicked() {
                        self.macro_steps.push(("Wait".into(), "1500 ms".into(), 1500));
                    }
                    if accent_btn(ui, p, None, "Save macro").clicked() {
                        let actions: Vec<Value> = self.macro_steps.iter().map(|(act, det, ms)| {
                            match act.as_str() {
                                "Tap" => {
                                    let mut parts = det.split(',').filter_map(|s| s.trim().parse::<f32>().ok());
                                    let x = (parts.next().unwrap_or(640.0) / 1280.0).clamp(0.0, 1.0);
                                    let y = (parts.next().unwrap_or(360.0) / 720.0).clamp(0.0, 1.0);
                                    json!({ "op": "tap", "x_norm": x, "y_norm": y })
                                }
                                "Swipe" => {
                                    json!({ "op": "swipe", "x1_norm": 0.5, "y1_norm": 0.78, "x2_norm": 0.5, "y2_norm": 0.30, "duration_ms": (*ms).max(120) as u32 })
                                }
                                "Key" => {
                                    let kc = det.split_whitespace().next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(3);
                                    json!({ "op": "key", "keycode": kc })
                                }
                                _ => json!({ "op": "wait_ms", "ms": *ms }),
                            }
                        }).collect();
                        self.spawn_post(
                            "/api/v1/visual-macros".into(),
                            Some(json!({
                                "name": self.macro_name,
                                "speed": self.macro_speed,
                                "loops": self.macro_loops,
                                "gap_ms": self.macro_gap_ms,
                                "actions": actions
                            })),
                            format!("Saved visual macro '{}'", self.macro_name),
                        );
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Speed").size(12.0).color(p.muted));
                    fluent_slider_f32(ui, p, "macro_speed_slider", &mut self.macro_speed, 0.5..=2.0, 110.0);
                    ui.label(
                        RichText::new(format!("{:.1}×", self.macro_speed))
                            .monospace()
                            .size(12.0)
                            .color(p.text_sec),
                    );
                    ui.add_space(10.0);
                    ui.label(RichText::new("Loops").size(12.0).color(p.muted));
                    segmented_control(
                        ui,
                        p,
                        &mut self.macro_loops,
                        &[(1, "1×"), (3, "3×"), (5, "5×"), (10, "10×")],
                    );
                    ui.add_space(10.0);
                    ui.label(RichText::new(format!("Gap {}ms", self.macro_gap_ms)).size(12.0).color(p.muted));
                    if secondary_btn(ui, p, None, "Export JSON").clicked() {
                        let exported = json!({
                            "name": self.macro_name,
                            "speed": self.macro_speed,
                            "loops": self.macro_loops,
                            "gap_ms": self.macro_gap_ms,
                            "steps": self.macro_steps,
                        });
                        if let Ok(s) = serde_json::to_string_pretty(&exported) {
                            ui.ctx().copy_text(s);
                            self.shared.lock().toast = Some(("Copied macro JSON to clipboard".into(), Instant::now()));
                        }
                    }
                });
                ui.add_space(8.0);
                let mut remove_step: Option<usize> = None;
                settings_group(ui, p, |ui| {
                    for (i, (act, det, ms)) in self.macro_steps.iter().enumerate() {
                        settings_group_row(ui, p, &format!("Step {} — {act}", i + 1), Some(det), i + 1 == self.macro_steps.len(), |ui| {
                            ui.label(RichText::new(format!("{ms} ms")).monospace().size(12.0).color(p.muted));
                            if icon_ghost_btn(ui, p, Icon::Close, false, "Remove step").clicked() {
                                remove_step = Some(i);
                            }
                        });
                    }
                });
                if let Some(rm) = remove_step {
                    self.macro_steps.remove(rm);
                }

                section_label(ui, p, &format!("Saved Visual Macros ({})", visual_macros.len()));
                if visual_macros.is_empty() {
                    ui.label(RichText::new("Record a macro inside any running emulator window or save one above.").size(12.5).color(p.muted));
                } else {
                    settings_group(ui, p, |ui| {
                        for (idx, m) in visual_macros.iter().enumerate() {
                            let mname = m.get("name").and_then(|v| v.as_str()).unwrap_or("Macro").to_string();
                            let count = m.get("actions").and_then(|v| v.as_array()).map(|a| a.len()).unwrap_or(0);
                            settings_group_row(ui, p, &mname, Some(&format!("{count} action(s)")), idx + 1 == visual_macros.len(), |ui| {
                                if let Some(inst) = running_inst {
                                    if secondary_btn(ui, p, Some(Icon::Stop), "Stop").clicked() {
                                        self.spawn_post(
                                            format!("/api/v1/visual-macros/{mname}/stop"),
                                            None,
                                            format!("Stopping macro '{mname}'"),
                                        );
                                    }
                                    if accent_btn(ui, p, Some(Icon::Play), "Run").clicked() {
                                        self.spawn_post(
                                            format!("/api/v1/visual-macros/{mname}/run"),
                                            Some(json!({ "instance_id": inst.config.id })),
                                            format!("Running macro '{mname}' on {}", inst.config.name),
                                        );
                                    }
                                } else {
                                    ui.label(RichText::new("Start a device to run").size(12.0).color(p.muted));
                                }
                            });
                        }
                    });
                }

                section_label(ui, p, "Aether Agent (Opt-In Local AI Automation — Disabled by Default)");
                let ag_enabled = agent_cfg.as_ref().and_then(|v| v.get("enabled")).and_then(|v| v.as_bool()).unwrap_or(false);
                let ag_stopped = agent_cfg.as_ref().and_then(|v| v.get("emergency_stop_active")).and_then(|v| v.as_bool()).unwrap_or(false);
                let ag_tok_path = agent_cfg.as_ref().and_then(|v| v.get("token_file")).and_then(|v| v.as_str()).unwrap_or("Not generated yet");
                settings_group(ui, p, |ui| {
                    settings_group_row(
                        ui,
                        p,
                        "Enable Aether Agent API (/agent/v1/*)",
                        Some("Scoped bearer auth, per-instance serialization, rate limits, audit log, and emergency stop"),
                        false,
                        |ui| {
                            let mut en = ag_enabled;
                            if toggle_switch(ui, p, &mut en).clicked() {
                                self.spawn_post(
                                    "/api/v1/agent/config".into(),
                                    Some(json!({ "enabled": en })),
                                    if en { "Aether Agent enabled".into() } else { "Aether Agent disabled".into() },
                                );
                            }
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Emergency Stop kill switch",
                        Some(if ag_stopped {
                            "ACTIVE — all agent workflows halted & inputs released"
                        } else {
                            ag_tok_path
                        }),
                        true,
                        |ui| {
                            if ag_stopped {
                                if secondary_btn(ui, p, None, "Reset stop").clicked() {
                                    self.spawn_post(
                                        "/api/v1/agent/config".into(),
                                        Some(json!({ "enabled": ag_enabled, "emergency_stop": false })),
                                        "Emergency stop reset".into(),
                                    );
                                }
                            } else if secondary_btn(ui, p, Some(Icon::Stop), "Emergency Stop").clicked() {
                                self.spawn_post(
                                    "/api/v1/agent/config".into(),
                                    Some(json!({ "enabled": ag_enabled, "emergency_stop": true })),
                                    "Aether Agent Emergency Stop triggered".into(),
                                );
                            }
                        },
                    );
                });
            }
            ToolSubTab::Storage => {
                settings_group(ui, p, |ui| {
                    for (idx, inst) in instances.iter().enumerate() {
                        let id = inst.config.id.to_string();
                        let sub = format!("{:.0} MB CoW overlay / {} GB max", inst.metrics.disk_overlay_mb, inst.config.disk_size_gb);
                        settings_group_row(ui, p, &inst.config.name, Some(&sub), idx + 1 == instances.len(), |ui| {
                            if secondary_btn(ui, p, None, "Snapshot").clicked() {
                                self.spawn_post(format!("/api/v1/instances/{id}/snapshot"), Some(json!({ "name": "manual" })), "Snapshot saved".into());
                            }
                        });
                    }
                });
            }
            ToolSubTab::ImagesApks => {
                let active_dl = self.installing_image.lock().clone();
                section_label(ui, p, "Android System Images (AetherOS 16 Independent & SDK Compatibility)");
                settings_group(ui, p, |ui| {
                    for (idx, img) in images.iter().enumerate() {
                        let id = img.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let name = img.get("display_name").and_then(|v| v.as_str()).unwrap_or(id);
                        let desc = img.get("description").and_then(|v| v.as_str()).unwrap_or("");
                        let installed = img.get("installed").and_then(|v| v.as_bool()).unwrap_or(false);
                        let play = img.get("play_store_enabled").and_then(|v| v.as_bool()).unwrap_or(false);
                        let arm64 = img.get("arm64_translation").and_then(|v| v.as_bool()).unwrap_or(false);
                        let runtime = img.get("runtime").and_then(|v| v.as_str()).unwrap_or("sdk_compatibility");
                        let is_aether_os = runtime == "aether_runtime";
                        let size_mb = img.get("download_size_mb").and_then(|v| v.as_u64()).unwrap_or(1400);
                        let is_dl = active_dl.as_deref() == Some(id);

                        let rt_lbl = if is_aether_os { "Aether Runtime" } else { "SDK Compat" };
                        let mut tags = vec![rt_lbl];
                        if arm64 {
                            tags.push(if is_aether_os { "Digitalis ARM64" } else { "ARM64" });
                        }
                        if play {
                            tags.push("Play Store");
                        }
                        let sub = format!("{} · ~{:.1} GB — {desc}", tags.join(" · "), size_mb as f32 / 1024.0);
                        settings_group_row(ui, p, name, Some(&sub), idx + 1 == images.len(), |ui| {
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
                            } else if !is_aether_os && secondary_button(ui, p, Some(Icon::Download), "Download", active_dl.is_none()).clicked() {
                                self.spawn_install_image(id.to_string());
                            } else if is_aether_os {
                                metadata_tag(ui, p, "Source build", None);
                            }
                        });
                    }
                });

                let (catalog_entries, apk_audits) = {
                    let g = self.shared.lock();
                    (g.catalog_entries.clone(), g.apk_audits.clone())
                };
                if !catalog_entries.is_empty() {
                    section_label(ui, p, "Multi-Version Android 9–16 Compatibility Catalog (Honest Live Availability)");
                    settings_group(ui, p, |ui| {
                        for (idx, entry) in catalog_entries.iter().enumerate() {
                            let m = entry.get("manifest");
                            let name = m.and_then(|v| v.get("display_name")).and_then(|v| v.as_str()).unwrap_or("Android Image");
                            let avail = entry.get("availability").and_then(|v| v.as_str()).unwrap_or("requires_source_build");
                            let note = entry.get("availability_note").and_then(|v| v.as_str()).unwrap_or("");
                            let abis: Vec<&str> = m
                                .and_then(|v| v.get("abis"))
                                .and_then(|v| v.as_array())
                                .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                                .unwrap_or_default();
                            let sub = format!("ABIs: {} · {note}", abis.join(", "));
                            let (badge_lbl, badge_colors) = match avail {
                                "installed" => ("Installed", Some((p.online_soft, p.online))),
                                "downloadable_official_sdk" => ("Downloadable SDK", Some((p.accent_soft, p.accent))),
                                "manual_sdk_download" => ("Manual SDK", None),
                                "experimental_container" => ("Experimental", None),
                                _ => ("Source Build", None),
                            };
                            settings_group_row(ui, p, name, Some(&sub), idx + 1 == catalog_entries.len(), |ui| {
                                metadata_tag(ui, p, badge_lbl, badge_colors);
                            });
                        }
                    });
                }

                section_label(ui, p, "Local APK Packages (with ELF32/ELF64 ABI Compatibility Audit)");
                let running = instances.iter().find(|i| is_online(i.metrics.state));
                if self.local_apks.is_empty() {
                    ui.label(RichText::new("No local APK files found in test-apks/.").size(12.5).color(p.muted));
                } else {
                    settings_group(ui, p, |ui| {
                        for (idx, apk) in self.local_apks.iter().enumerate() {
                            let path = apk.path.clone();
                            let name = apk.name.clone();
                            let audit_sub = apk_audits.get(&path).map(|rep| {
                                let tier = rep.get("tier").and_then(|v| v.as_str()).unwrap_or("unknown");
                                let abis: Vec<&str> = rep.get("abis").and_then(|v| v.as_array())
                                    .map(|a| a.iter().filter_map(|x| x.as_str()).collect())
                                    .unwrap_or_default();
                                format!("ABI: {} ({tier})", if abis.is_empty() { "pure-dex".into() } else { abis.join(", ") })
                            });
                            settings_group_row(ui, p, &name, audit_sub.as_deref(), idx + 1 == self.local_apks.len(), |ui| {
                                if let Some(inst) = running {
                                    if secondary_btn(ui, p, Some(Icon::Apk), "Install").clicked() {
                                        self.spawn_post(
                                            format!("/api/v1/instances/{}/install-apk", inst.config.id),
                                            Some(json!({ "path": path })),
                                            format!("Installed {name} on {}", inst.config.name),
                                        );
                                    }
                                }
                                if secondary_btn(ui, p, None, "Audit ABI").clicked() {
                                    let c = self.client.clone();
                                    let s = self.shared.clone();
                                    let p_clone = path.clone();
                                    let n_clone = name.clone();
                                    std::thread::spawn(move || {
                                        match c.post_json("/api/v1/apks/inspect", Some(json!({ "path": p_clone }))) {
                                            Ok(rep) => {
                                                let mut g = s.lock();
                                                g.apk_audits.insert(p_clone, rep);
                                                g.toast = Some((format!("ABI audit complete for {n_clone}"), Instant::now()));
                                            }
                                            Err(e) => {
                                                s.lock().toast = Some((format!("ABI audit failed: {e}"), Instant::now()));
                                            }
                                        }
                                    });
                                }
                            });
                        }
                    });
                }
            }
            ToolSubTab::Logs => {
                egui::Frame::new()
                    .fill(p.input_bg)
                    .stroke(Stroke::new(1.0, p.divider))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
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
                    });
            }
            ToolSubTab::Plugins => {
                settings_group(ui, p, |ui| {
                    settings_group_row(
                        ui,
                        p,
                        "Plugin sandbox",
                        Some("Explicit manifest permission allowlist enforced on every plugin"),
                        true,
                        |ui| {
                            metadata_tag(ui, p, "Active", Some((p.online_soft, p.online)));
                        },
                    );
                });
            }
        });
    }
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
        Some("SDK Gaming")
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
    let icon = image::load_from_memory(include_bytes!("../../../desktop/src-tauri/icons/icon.png"))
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
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AetherDroid")
        .with_decorations(false)
        .with_inner_size([
            saved.width.clamp(720.0, 1920.0),
            saved.height.clamp(480.0, 1200.0),
        ])
        .with_min_inner_size([720.0, 480.0]);
    if let (Some(x), Some(y)) = (saved.pos_x, saved.pos_y) {
        if (-50.0..=3000.0).contains(&x) && (-20.0..=1800.0).contains(&y) {
            viewport = viewport.with_position([x, y]);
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
