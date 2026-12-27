//! AetherDroid v0.6.0 — Native Pure-Rust Windows Desktop Application.
//! Built directly to the MuMuPlayer + LDPlayer 3-experience architecture:
//!   1. Compact Single-Chrome Device Manager (default window — zero duplicate title bars, zero fake telemetry)
//!   2. Independent Frameless Native OS Emulator Windows (`show_viewport_immediate`, H.264 stream, Fit/1:1/Int/Fill)
//!   3. Consistent Modal Dialogs (Create Device, 9-Category Device Settings, Arrange Windows, Global Settings) & Tools

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod client;
mod emulator_window;
mod icons;
mod modals;
mod theme;
mod widgets;

use aetherdroid_core::InstanceState;
use client::{list_local_apks, DaemonClient, InstanceView, LocalApk};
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
use theme::{apply_theme, install_native_fonts, palette, Palette, ThemeMode};
use widgets::{
    accent_btn, compact_checkbox, handle_frameless_resize, icon_ghost_btn, icon_square_btn,
    secondary_btn, segment_btn, setting_row, win_control_btn,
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
    // Auto-open flags for QA / shortcuts
    auto_open_emu: Option<String>,
    auto_open_done: bool,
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
            auto_open_emu,
            auto_open_done: false,
        }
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

        for (id, emu) in self.open_emulators.iter_mut() {
            match emu.show_viewport(ctx, &p) {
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
                EmulatorAction::None => {}
            }
        }
        for id in to_close {
            self.open_emulators.remove(&id);
        }
        for (ep, body, msg) in emu_posts {
            self.spawn_post(ep, body, msg);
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

        // 1. SINGLE CLEAN 40px FRAMELESS TITLE BAR (No duplicate OS title bar!)
        egui::TopBottomPanel::top("header_bar")
            .exact_height(40.0)
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(12, 4)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if let Some(ref tex) = self.brand_tex {
                        ui.add(
                            egui::Image::new(tex)
                                .fit_to_exact_size(Vec2::splat(22.0))
                                .corner_radius(CornerRadius::same(5)),
                        );
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                        paint_icon(ui.painter(), r, Icon::BrandA, p.accent);
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("AetherDroid")
                            .strong()
                            .size(14.5)
                            .color(p.text),
                    );
                    if !daemon_online {
                        ui.add_space(6.0);
                        ui.label(RichText::new("Connecting…").size(12.0).color(p.warn));
                    }

                    // Native frameless drag-to-move & double-click maximize spacer
                    let drag_w = (ui.available_width() - 210.0).max(24.0);
                    let (_dr, drag_resp) =
                        ui.allocate_exact_size(Vec2::new(drag_w, 30.0), Sense::click_and_drag());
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

        // 2. NARROW LEFT RAIL (`68px` — 3 clean items: Devices, Remote, Tools)
        egui::SidePanel::left("nav_rail")
            .exact_width(68.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.rail)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(6, 12)),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    for (tab, icon, label) in [
                        (RailTab::Devices, Icon::Devices, "Devices"),
                        (RailTab::Remote, Icon::Remote, "Remote"),
                        (RailTab::Tools, Icon::Tools, "Tools"),
                    ] {
                        let active = self.rail == tab;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(54.0, 52.0), Sense::click());
                        if active || resp.hovered() {
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(8),
                                if active { p.surface } else { p.surface_hover },
                            );
                        }
                        if active {
                            ui.painter().rect_stroke(
                                rect,
                                CornerRadius::same(8),
                                Stroke::new(1.0, p.border),
                                egui::StrokeKind::Inside,
                            );
                        }
                        let fg = if active { p.accent } else { p.muted };
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(
                                Pos2::new(rect.center().x, rect.top() + 19.0),
                                Vec2::splat(18.0),
                            ),
                            icon,
                            fg,
                        );
                        ui.painter().text(
                            Pos2::new(rect.center().x, rect.bottom() - 12.0),
                            egui::Align2::CENTER_CENTER,
                            label,
                            egui::FontId::proportional(11.0),
                            if active { p.text } else { p.muted },
                        );
                        if resp.clicked() {
                            self.rail = tab;
                        }
                        ui.add_space(6.0);
                    }
                });
            });

        // 3. FOOTER STATUS BAR (`34px` — "3 devices · 1 running" | "Manage groups")
        egui::TopBottomPanel::bottom("footer_bar")
            .exact_height(34.0)
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(egui::Margin::symmetric(16, 6)),
            )
            .show(ctx, |ui| {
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
                        .size(12.5)
                        .color(p.muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Manage groups").size(12.5).color(p.text_sec),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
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
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| match self.rail {
                RailTab::Devices => self.render_device_manager(ui, &p, &instances),
                RailTab::Remote => {
                    self.render_remote(ui, &p, &link_cfg, &link_devices, &pairing_code)
                }
                RailTab::Tools => {
                    self.render_tools(ui, &p, &instances, &host, &images, &audit_logs)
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

        if let ModalAction::CreateDevices(st) =
            show_create_device_modal(ctx, &mut self.create_modal, &p, host_cores, host_ram_gb)
        {
            let c = self.client.clone();
            let s = self.shared.clone();
            std::thread::spawn(move || {
                let mut ok = 0u32;
                let mut err = None;
                for idx in 0..st.count {
                    let base = if st.name.trim().is_empty() {
                        &st.android_version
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
            self.prefs.batch_interval_secs = st.batch_interval_secs;
            let layout = if st.cascade { "cascade" } else { "grid" };
            self.spawn_post(
                "/api/v1/windows/arrange".into(),
                Some(json!({
                    "layout": layout,
                    "per_row": st.per_row,
                    "auto_resize": st.auto_resize,
                    "keep_in_bounds": st.keep_in_bounds,
                    "monitor": st.monitor_idx,
                    "spacing": 8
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
            let mut close = false;
            egui::Modal::new(egui::Id::new("rename_modal")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(RichText::new("Rename device").strong().size(16.0));
                ui.add_space(8.0);
                ui.add(egui::TextEdit::singleline(&mut new_name).desired_width(330.0));
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if secondary_btn(ui, &p, None, "Cancel").clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if accent_btn(ui, &p, None, "Save").clicked() && !new_name.trim().is_empty()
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
            let mut close = false;
            egui::Modal::new(egui::Id::new("group_modal")).show(ctx, |ui| {
                ui.set_width(360.0);
                ui.label(RichText::new("Move to group").strong().size(16.0));
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::singleline(&mut gname)
                        .hint_text("e.g. Gaming, AFK Farm")
                        .desired_width(330.0),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if secondary_btn(ui, &p, None, "Cancel").clicked() {
                        close = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if accent_btn(ui, &p, None, "Save").clicked() {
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
            let mut close = false;
            egui::Modal::new(egui::Id::new("manage_groups_modal")).show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(RichText::new("Device groups").strong().size(16.0));
                ui.add_space(8.0);
                let mut groups: BTreeSet<String> = BTreeSet::new();
                for i in &instances {
                    if let Some(ref g) = i.config.group {
                        groups.insert(g.clone());
                    }
                }
                if groups.is_empty() {
                    ui.label(
                        RichText::new(
                            "No groups yet. Use the ... menu on any device -> Move to group.",
                        )
                        .color(p.muted),
                    );
                } else {
                    if ui
                        .selectable_label(self.active_group.is_none(), "All devices")
                        .clicked()
                    {
                        self.active_group = None;
                        close = true;
                    }
                    for g in groups {
                        if ui
                            .selectable_label(self.active_group.as_deref() == Some(g.as_str()), &g)
                            .clicked()
                        {
                            self.active_group = Some(g);
                            close = true;
                        }
                    }
                }
                ui.add_space(12.0);
                if accent_btn(ui, &p, None, "Done").clicked() {
                    close = true;
                }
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
                        Some(json!({ "new_name": format!("{}-Copy", inst.config.name) })),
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
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("Search devices…")
                            .desired_width(170.0),
                    );
                }
            });
        });

        // Optional active group filter chip
        if let Some(ref grp) = self.active_group.clone() {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Group: {grp}"))
                        .size(12.5)
                        .color(p.accent),
                );
                if ui.small_button("Show all").clicked() {
                    self.active_group = None;
                }
            });
        }

        ui.add_space(12.0);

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
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("No Android devices yet").strong().size(16.0));
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Create an Android 14 device to start playing or automating.")
                        .color(p.muted),
                );
                ui.add_space(14.0);
                if accent_btn(ui, p, Some(Icon::Plus), "New device").clicked() {
                    self.create_modal.open = true;
                }
            });
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            if self.grid_view {
                let cols = ((ui.available_width() / 270.0) as usize).clamp(2, 4);
                egui::Grid::new("dev_grid")
                    .num_columns(cols)
                    .spacing([12.0, 12.0])
                    .show(ui, |ui| {
                        for (idx, inst) in filtered.iter().enumerate() {
                            self.render_device_grid_card(ui, p, inst);
                            if (idx + 1) % cols == 0 {
                                ui.end_row();
                            }
                        }
                    });
            } else {
                for inst in &filtered {
                    self.render_device_row(ui, p, inst);
                    ui.add_space(self.prefs.density.item_gap());
                }
            }
        });
    }

    fn render_device_row(&mut self, ui: &mut egui::Ui, p: &Palette, inst: &InstanceView) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        let pad = self.prefs.density.row_pad();

        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, pad))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // 1. Custom crisp 16x16 multi-select checkbox
                    let mut checked = self.selected_ids.contains(&id);
                    if compact_checkbox(ui, p, &mut checked).clicked() {
                        if checked {
                            self.selected_ids.insert(id.clone());
                        } else {
                            self.selected_ids.remove(&id);
                        }
                    }
                    ui.add_space(6.0);

                    // 2. Clean 60x40 preview thumbnail or subtle device icon
                    let (trect, tresp) =
                        ui.allocate_exact_size(Vec2::new(60.0, 40.0), Sense::click());
                    ui.painter().rect_filled(trect, CornerRadius::same(6), p.bg);
                    ui.painter().rect_stroke(
                        trect,
                        CornerRadius::same(6),
                        Stroke::new(1.0, p.border),
                        egui::StrokeKind::Inside,
                    );
                    if running {
                        if let Some(tex) = self.thumb_tex.get(&id) {
                            ui.painter().image(
                                tex.id(),
                                trect.shrink(1.0),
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
                            Rect::from_center_size(trect.center(), Vec2::splat(18.0)),
                            Icon::Devices,
                            p.muted,
                        );
                    }
                    if tresp.clicked() && running {
                        self.open_emulator_window(inst);
                    }

                    ui.add_space(10.0);

                    // 3. Name + concise specs + honest status (ZERO fake metrics when stopped!)
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(&inst.config.name)
                                .strong()
                                .size(14.5)
                                .color(p.text),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} cores · {} GB · Android 14",
                                inst.config.vcpus,
                                inst.config.ram_mb / 1024
                            ))
                            .size(12.0)
                            .color(p.muted),
                        );
                        ui.label(
                            RichText::new(if running { "Running" } else { "Stopped" })
                                .size(12.0)
                                .color(if running { p.online } else { p.muted }),
                        );
                    });

                    // 4. Right primary Open/Start icon button + `...` Context Menu
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let menu_resp = icon_ghost_btn(ui, p, Icon::More, false, "More actions");
                        menu_resp.context_menu(|ui| self.render_device_context_menu(ui, inst));
                        if menu_resp.clicked() {
                            ui.memory_mut(|m| m.open_popup(menu_resp.id));
                        }
                        egui::popup_below_widget(
                            ui,
                            menu_resp.id,
                            &menu_resp,
                            egui::PopupCloseBehavior::CloseOnClick,
                            |ui| {
                                ui.set_min_width(176.0);
                                self.render_device_context_menu(ui, inst);
                            },
                        );

                        ui.add_space(4.0);
                        if running {
                            if icon_square_btn(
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
                        } else if icon_square_btn(
                            ui,
                            p,
                            Icon::Play,
                            p.accent_soft,
                            p.accent,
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
    }

    fn render_device_grid_card(&mut self, ui: &mut egui::Ui, p: &Palette, inst: &InstanceView) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(240.0);
                let (trect, tresp) =
                    ui.allocate_exact_size(Vec2::new(220.0, 124.0), Sense::click());
                ui.painter().rect_filled(trect, CornerRadius::same(6), p.bg);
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
                            Rect::from_center_size(trect.center(), Vec2::splat(26.0)),
                            Icon::Devices,
                            p.accent,
                        );
                    }
                } else {
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(trect.center(), Vec2::splat(26.0)),
                        Icon::Devices,
                        p.muted,
                    );
                }
                if tresp.clicked() && running {
                    self.open_emulator_window(inst);
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&inst.config.name).strong().size(13.5));
                        ui.label(
                            RichText::new(if running { "Running" } else { "Stopped" })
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
                            p.accent_soft,
                            p.accent,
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

    fn render_device_context_menu(&mut self, ui: &mut egui::Ui, inst: &InstanceView) {
        let id = inst.config.id.to_string();
        let running = is_online(inst.metrics.state);
        if running && ui.button("Open window").clicked() {
            self.open_emulator_window(inst);
            ui.close_menu();
        }
        if ui.button(if running { "Stop" } else { "Start" }).clicked() {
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
        if running && ui.button("Restart").clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/restart"),
                None,
                format!("Restarting {}…", inst.config.name),
            );
            ui.close_menu();
        }
        ui.separator();
        if ui.button("Settings").clicked() {
            self.device_modal = Some(DeviceSettingsState::from_instance(inst));
            ui.close_menu();
        }
        if ui.button("Rename").clicked() {
            self.rename_modal = Some((id.clone(), inst.config.name.clone()));
            ui.close_menu();
        }
        if ui.button("Clone").clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/clone"),
                Some(json!({ "new_name": format!("{}-Copy", inst.config.name) })),
                format!("Cloned {}", inst.config.name),
            );
            ui.close_menu();
        }
        if ui.button("Snapshot").clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/snapshot"),
                Some(json!({ "name": "manual" })),
                format!("Snapshot created for {}", inst.config.name),
            );
            ui.close_menu();
        }
        if ui.button("Backup device").clicked() {
            self.spawn_post(
                format!("/api/v1/instances/{id}/backup"),
                None,
                format!("Backup created for {}", inst.config.name),
            );
            ui.close_menu();
        }
        if ui.button("Move to group").clicked() {
            self.group_modal = Some((id.clone(), inst.config.group.clone().unwrap_or_default()));
            ui.close_menu();
        }
        if ui.button("Open storage location").clicked() {
            let dir = self.client.data_dir.join("instances").join(&id);
            let _ = std::process::Command::new("explorer").arg(dir).spawn();
            ui.close_menu();
        }
        ui.separator();
        if ui
            .button(RichText::new("Delete").color(Color32::from_rgb(248, 113, 113)))
            .clicked()
        {
            self.confirm_delete = Some((id, inst.config.name.clone()));
            ui.close_menu();
        }
    }

    /// B. Clean AetherLink Remote Control Tab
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

        ui.label(RichText::new("AetherLink Remote").strong().size(18.0));
        ui.label(RichText::new("Stream Android instances or your Windows desktop to AetherLink on Android over LAN or Tailscale.").size(13.0).color(p.muted));
        ui.add_space(12.0);

        setting_row(ui, p, "Enable AetherLink remote access", |ui| {
            let mut en = enabled;
            if ui
                .checkbox(&mut en, if enabled { "Active" } else { "Off" })
                .changed()
            {
                self.spawn_post(
                    "/api/v1/link/config".into(),
                    Some(json!({ "enabled": en, "full_desktop_mode_authorized": desktop_auth })),
                    if en {
                        "AetherLink enabled".into()
                    } else {
                        "AetherLink disabled".into()
                    },
                );
            }
        });
        setting_row(
            ui,
            p,
            "Full Windows Desktop Mode (separate authorization)",
            |ui| {
                let mut da = desktop_auth;
                if ui
                    .checkbox(
                        &mut da,
                        if desktop_auth {
                            "Authorized"
                        } else {
                            "Protected"
                        },
                    )
                    .changed()
                {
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

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if accent_btn(ui, p, Some(Icon::Remote), "Generate pairing code").clicked() {
                let c = self.client.clone();
                let s = self.shared.clone();
                std::thread::spawn(move || {
                    let _ = c.post_json("/api/v1/link/config", Some(json!({ "enabled": true, "full_desktop_mode_authorized": desktop_auth })));
                    match c.post_json("/api/v1/link/pair", Some(json!({ "role": "controller", "desktop_authorized": desktop_auth }))) {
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
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.accent))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("6-digit pairing code:").color(p.muted));
                        ui.label(
                            RichText::new(code)
                                .monospace()
                                .strong()
                                .size(18.0)
                                .color(p.accent),
                        );
                    });
                });
        }

        ui.add_space(14.0);
        ui.label(
            RichText::new(format!("Paired devices ({})", devices.len()))
                .strong()
                .size(14.5),
        );
        ui.add_space(6.0);
        for d in devices {
            let name = d
                .get("device_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Android Device");
            let role = d
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("controller");
            let dev_id = d.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
            setting_row(ui, p, &format!("{name}  ({role})"), |ui| {
                if secondary_btn(ui, p, None, "Revoke").clicked() {
                    self.spawn_post(
                        format!("/api/v1/link/devices/{dev_id}/revoke"),
                        None,
                        format!("Revoked {name}"),
                    );
                }
            });
        }
    }

    /// C. Advanced Tools Workspace (LDMultiplayer Table, Performance Monitor, Macros, Storage, APKs, Logs, Plugins)
    fn render_tools(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        host: &Option<Value>,
        images: &[Value],
        audit_logs: &[Value],
    ) {
        ui.horizontal_wrapped(|ui| {
            for (t, lbl) in [
                (ToolSubTab::MultiInstance, "Multi-instance"),
                (ToolSubTab::Performance, "Performance"),
                (ToolSubTab::Macros, "Macros"),
                (ToolSubTab::Storage, "Storage"),
                (ToolSubTab::ImagesApks, "Images & APKs"),
                (ToolSubTab::Logs, "Logs"),
                (ToolSubTab::Plugins, "Plugins"),
            ] {
                if segment_btn(ui, p, lbl, self.tool_tab == t).clicked() {
                    self.tool_tab = t;
                }
            }
        });
        ui.add_space(12.0);

        egui::ScrollArea::vertical().show(ui, |ui| match self.tool_tab {
            // Exact LDMultiplayer-style table (`media_1798391189062_7233c6f6.png`)
            ToolSubTab::MultiInstance => {
                ui.horizontal(|ui| {
                    if accent_btn(ui, p, Some(Icon::Plus), "Add instance").clicked() {
                        self.create_modal.open = true;
                    }
                    if secondary_btn(ui, p, None, "Arrange windows").clicked() {
                        self.arrange_modal.open = true;
                    }
                    if secondary_btn(ui, p, None, "Stop all").clicked() {
                        self.spawn_post("/api/v1/instances/batch/stop".into(), None, "Stopping all running instances".into());
                    }
                });
                ui.add_space(12.0);

                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::Grid::new("ld_multi_tbl")
                            .num_columns(5)
                            .min_col_width(120.0)
                            .striped(false)
                            .spacing([20.0, 10.0])
                            .show(ui, |ui| {
                                ui.label(RichText::new("").strong());
                                ui.label(RichText::new("Instance").strong().color(p.muted));
                                ui.label(RichText::new("Resources").strong().color(p.muted));
                                ui.label(RichText::new("Status").strong().color(p.muted));
                                ui.label(RichText::new("Action").strong().color(p.muted));
                                ui.end_row();

                                for inst in instances {
                                    let id = inst.config.id.to_string();
                                    let running = is_online(inst.metrics.state);
                                    let mut chk = self.selected_ids.contains(&id);
                                    if ui.checkbox(&mut chk, "").changed() {
                                        if chk { self.selected_ids.insert(id.clone()); } else { self.selected_ids.remove(&id); }
                                    }
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(&inst.config.name).strong().color(p.text));
                                        ui.label(RichText::new("Android 14").size(11.5).color(p.muted));
                                    });
                                    ui.label(format!("{}C / {} GB", inst.config.vcpus, inst.config.ram_mb / 1024));
                                    ui.label(
                                        RichText::new(if running { "Running" } else { "Stopped" })
                                            .color(if running { p.online } else { p.muted }),
                                    );
                                    ui.horizontal(|ui| {
                                        if running {
                                            if icon_ghost_btn(ui, p, Icon::Stop, false, "Stop").clicked() {
                                                self.open_emulators.remove(&id);
                                                self.spawn_post(format!("/api/v1/instances/{id}/stop"), None, format!("Stopped {}", inst.config.name));
                                            }
                                            if icon_ghost_btn(ui, p, Icon::Monitor, false, "Open window").clicked() {
                                                self.open_emulator_window(inst);
                                            }
                                        } else if icon_ghost_btn(ui, p, Icon::Play, false, "Start").clicked() {
                                            self.spawn_post(format!("/api/v1/instances/{id}/start"), None, format!("Starting {}…", inst.config.name));
                                        }
                                        if icon_ghost_btn(ui, p, Icon::Settings, false, "Settings").clicked() {
                                            self.device_modal = Some(DeviceSettingsState::from_instance(inst));
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                    });
            }
            // Honest live performance monitor (tucked cleanly under Tools, never cluttering Device Manager!)
            ToolSubTab::Performance => {
                let cpu = host.as_ref().and_then(|v| v.pointer("/host/cpu_brand")).and_then(|v| v.as_str()).unwrap_or("Host CPU");
                let daemon_rss = host.as_ref().and_then(|v| v.get("daemon_rss_mb")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                setting_row(ui, p, "Host processor", |ui| {
                    ui.label(RichText::new(cpu).color(p.text_sec));
                });
                setting_row(ui, p, "Daemon memory footprint", |ui| {
                    ui.label(RichText::new(format!("{daemon_rss:.1} MB")).monospace().color(p.online));
                });
                ui.add_space(6.0);
                for inst in instances {
                    let running = is_online(inst.metrics.state);
                    let detail = if running {
                        format!(
                            "CPU {:.1}% · VM RAM {:.2} GB · Overlay {:.0} MB",
                            inst.metrics.cpu_percent,
                            inst.metrics.ram_rss_mb / 1024.0,
                            inst.metrics.disk_overlay_mb
                        )
                    } else {
                        "Stopped".into()
                    };
                    setting_row(ui, p, &inst.config.name, |ui| {
                        ui.label(RichText::new(detail).monospace().color(if running { p.text } else { p.muted }));
                    });
                }
            }
            ToolSubTab::Macros => {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.macro_name).desired_width(220.0));
                    if secondary_btn(ui, p, None, "+ Tap").clicked() {
                        self.macro_steps.push(("Tap".into(), "640, 360".into(), 500));
                    }
                    if secondary_btn(ui, p, None, "+ Wait").clicked() {
                        self.macro_steps.push(("Wait".into(), "2000 ms".into(), 2000));
                    }
                    if accent_btn(ui, p, None, "Save macro").clicked() {
                        let steps: Vec<Value> = self.macro_steps.iter().map(|(act, det, ms)| {
                            if act == "Tap" {
                                let mut parts = det.split(',').filter_map(|s| s.trim().parse::<i32>().ok());
                                json!({ "op": "tap", "x": parts.next().unwrap_or(640), "y": parts.next().unwrap_or(360) })
                            } else {
                                json!({ "op": "wait_ms", "ms": *ms })
                            }
                        }).collect();
                        self.spawn_post(
                            "/api/v1/macros".into(),
                            Some(json!({ "id": uuid::Uuid::new_v4(), "name": self.macro_name, "description": "AetherDroid macro", "steps": steps })),
                            format!("Saved macro '{}'", self.macro_name),
                        );
                    }
                });
                ui.add_space(10.0);
                for (i, (act, det, ms)) in self.macro_steps.iter().enumerate() {
                    setting_row(ui, p, &format!("Step {} — {act} ({det})", i + 1), |ui| {
                        ui.label(RichText::new(format!("{ms} ms")).monospace().color(p.muted));
                    });
                }
            }
            ToolSubTab::Storage => {
                for inst in instances {
                    let id = inst.config.id.to_string();
                    setting_row(
                        ui,
                        p,
                        &format!("{} — {:.0} MB CoW overlay / {} GB max", inst.config.name, inst.metrics.disk_overlay_mb, inst.config.disk_size_gb),
                        |ui| {
                            if secondary_btn(ui, p, None, "Snapshot").clicked() {
                                self.spawn_post(format!("/api/v1/instances/{id}/snapshot"), Some(json!({ "name": "manual" })), "Snapshot saved".into());
                            }
                        },
                    );
                }
            }
            ToolSubTab::ImagesApks => {
                ui.label(RichText::new("Android system images").strong().size(14.5));
                ui.add_space(6.0);
                for img in images {
                    let id = img.get("id").and_then(|v| v.as_str()).unwrap_or("aosp-14-x86_64");
                    let ver = img.get("android_version").and_then(|v| v.as_str()).unwrap_or("14");
                    setting_row(ui, p, &format!("{id} (Android {ver})"), |ui| {
                        ui.label(RichText::new("Installed").color(p.online));
                    });
                }
                ui.add_space(12.0);
                ui.label(RichText::new("Local APK packages (drag & drop onto window to install)").strong().size(14.5));
                ui.add_space(6.0);
                let running = instances.iter().find(|i| is_online(i.metrics.state));
                for apk in &self.local_apks {
                    let path = apk.path.clone();
                    let name = apk.name.clone();
                    setting_row(ui, p, &name, |ui| {
                        if let Some(inst) = running {
                            if secondary_btn(ui, p, Some(Icon::Apk), "Install").clicked() {
                                self.spawn_post(
                                    format!("/api/v1/instances/{}/install-apk", inst.config.id),
                                    Some(json!({ "apk_path": path })),
                                    format!("Installed {name} on {}", inst.config.name),
                                );
                            }
                        } else {
                            ui.label(RichText::new("Start a device to install").color(p.muted));
                        }
                    });
                }
            }
            ToolSubTab::Logs => {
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
            ToolSubTab::Plugins => {
                setting_row(ui, p, "Plugin sandbox", |ui| {
                    ui.label(RichText::new("Active — Explicit manifest permissions required").color(p.online));
                });
            }
        });
    }
}

fn main() -> eframe::Result<()> {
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
