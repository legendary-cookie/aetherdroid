#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! AetherDroid — Commercial-Grade Pure-Rust Native Windows Desktop Application.
//! Zero WebView2, zero Edge, zero Chromium, zero Electron.
//! Brand Palette: Base #0B0D12 · Surface #161B25 · Primary #818CF8 · Accent #38BDF8 · Online #34D399.

mod client;
mod icons;
mod modals;
mod theme;
mod widgets;

use aetherdroid_core::InstanceState;
use client::{list_local_apks, DaemonClient, InstanceView, LocalApk};
use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2};
use icons::{paint_aether_logo, paint_icon, Icon};
use modals::{
    create_payload_json, setting_card, show_create_device_modal, show_device_settings_modal,
    show_global_settings_modal, update_config_json, CreateDeviceState, DeviceSettingsState,
    GlobalTab, ModalAction,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::{
    apply_theme, install_native_fonts, palette, pill, DensityMode, Palette, ThemeMode,
    PRIMARY_PRESETS,
};
use widgets::{
    danger_btn, epic_game_card, mini_area_chart, primary_btn, progress_bar, radial_gauge_card,
    secondary_btn,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hub {
    Devices,
    Library,
    Viewport,
    MultiWall,
    Macros,
    Remote,
}

#[derive(Clone)]
struct KeyPin {
    label: String,
    is_dpad: bool,
    x: f32,
    y: f32,
}

#[derive(Default)]
struct SharedState {
    daemon_ok: bool,
    host: Option<Value>,
    profiler: Option<Value>,
    instances: Vec<InstanceView>,
    link_cfg: Option<Value>,
    link_devices: Vec<Value>,
    audit_logs: Vec<String>,
    bootstrap: Option<Value>,
    live_frame: Option<(String, egui::ColorImage, u64)>,
    desktop_frame: Option<egui::ColorImage>,
    pairing_code: Option<String>,
    vulkan_proof: Option<Value>,
    toast: Option<(String, Instant)>,
}

struct AetherApp {
    client: DaemonClient,
    shared: Arc<Mutex<SharedState>>,
    hub: Hub,
    theme: ThemeMode,
    primary: Color32,
    density: DensityMode,
    search: String,
    selected_id: String,
    local_apks: Vec<LocalApk>,

    // Telemetry histories for live area charts
    cpu_hist: Vec<f32>,
    ram_hist: Vec<f32>,
    gpu_hist: Vec<f32>,
    last_sample: Instant,

    // Modals
    create_modal: CreateDeviceState,
    device_modal: Option<DeviceSettingsState>,
    confirm_delete: Option<(String, String)>,
    global_modal_open: bool,
    global_tab: GlobalTab,
    stagger_secs: u32,

    // Live Viewport & NoxPlayer Keymap Editor
    live_tex: Option<(String, TextureHandle)>,
    desktop_tex: Option<TextureHandle>,
    streaming: bool,
    keymap_mode: bool,
    show_vp_toolbar: bool,
    overlay_opacity: f32,
    pins: Vec<KeyPin>,
    sync_all: bool,
    frame_latency_ms: u64,
    drag_start: Option<(i32, i32, Instant)>,

    // Macros
    macro_name: String,
    macro_steps: Vec<(String, String, u64)>,

    stream_target: Arc<Mutex<Option<String>>>,
}

const CURATED_GAMES: &[(&str, &str, &str, &str, Color32, &str, &str)] = &[
    (
        "Shattered Pixel Dungeon",
        "com.shatteredpixel.shatteredpixeldungeon",
        "Roguelike",
        "21 ms",
        Color32::from_rgb(30, 58, 95),
        "SP",
        "Shattered",
    ),
    (
        "Unciv",
        "com.unciv.app",
        "4X Strategy",
        "44 ms",
        Color32::from_rgb(27, 67, 50),
        "UC",
        "Unciv",
    ),
    (
        "Pixel Wheels",
        "com.agateau.tinywheels.android",
        "Racing",
        "60 FPS",
        Color32::from_rgb(107, 45, 45),
        "PW",
        "PixelWheels",
    ),
    (
        "2048 Open Source",
        "com.uberspot.a2048",
        "Puzzle",
        "17 ms",
        Color32::from_rgb(102, 82, 30),
        "2K",
        "2048",
    ),
    (
        "VLC for Android",
        "org.videolan.vlc",
        "Media",
        "20 ms",
        Color32::from_rgb(124, 58, 20),
        "VL",
        "VLC",
    ),
    (
        "Termux",
        "com.termux",
        "Developer",
        "21 ms",
        Color32::from_rgb(31, 41, 55),
        "TX",
        "Termux",
    ),
    (
        "AnkiDroid",
        "com.ichi2.anki",
        "Productivity",
        "18 ms",
        Color32::from_rgb(30, 58, 138),
        "AK",
        "AnkiDroid",
    ),
    (
        "AetherLink",
        "dev.aetherdroid.link",
        "Companion",
        "17 ms",
        Color32::from_rgb(49, 46, 129),
        "AL",
        "AetherLink",
    ),
];

impl AetherApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_native_fonts(&cc.egui_ctx);
        let client = DaemonClient::connect_or_autostart();
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let stream_target = Arc::new(Mutex::new(None::<String>));

        // Background daemon state poller (event-driven, non-blocking)
        {
            let mut c = client.clone();
            let s = shared.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || loop {
                if c.token.is_empty() {
                    c.reload_token();
                }
                if c.get_json("/api/v1/health").is_ok() {
                    let host = c.get_json("/api/v1/host").ok();
                    let profiler = c.get_json("/api/v1/profiler").ok();
                    let instances = c.get_instances().unwrap_or_default();
                    let link_cfg = c.get_json("/api/v1/link/config").ok();
                    let link_devices = c
                        .get_json("/api/v1/link/devices")
                        .ok()
                        .and_then(|v| v.as_array().cloned())
                        .unwrap_or_default();
                    let audit_logs = c
                        .get_json("/api/v1/audit")
                        .ok()
                        .and_then(|v| {
                            v.get("lines").and_then(|l| l.as_array()).map(|a| {
                                a.iter()
                                    .filter_map(|x| x.as_str().map(String::from))
                                    .collect()
                            })
                        })
                        .unwrap_or_default();
                    let bootstrap = c.get_json("/api/v1/bootstrap/status").ok();

                    let mut lock = s.lock();
                    lock.daemon_ok = true;
                    lock.host = host;
                    lock.profiler = profiler;
                    lock.instances = instances;
                    lock.link_cfg = link_cfg;
                    lock.link_devices = link_devices;
                    lock.audit_logs = audit_logs;
                    lock.bootstrap = bootstrap;
                } else {
                    s.lock().daemon_ok = false;
                }
                ctx.request_repaint();
                std::thread::sleep(Duration::from_millis(1600));
            });
        }

        // Dedicated live-frame GPU stream worker (only active when viewing a running instance!)
        {
            let c = client.clone();
            let s = shared.clone();
            let target = stream_target.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || loop {
                let maybe_id = target.lock().clone();
                if let Some(id) = maybe_id {
                    let t0 = Instant::now();
                    if let Ok(img) = c.fetch_png(&format!("/api/v1/instances/{id}/screen.png")) {
                        let ms = t0.elapsed().as_millis() as u64;
                        s.lock().live_frame = Some((id, img, ms));
                        ctx.request_repaint();
                    }
                    std::thread::sleep(Duration::from_millis(75));
                } else {
                    std::thread::sleep(Duration::from_millis(250));
                }
            });
        }

        Self {
            client,
            shared,
            hub: Hub::Devices,
            theme: ThemeMode::Dark,
            primary: PRIMARY_PRESETS[0].1, // #818CF8 Aether Indigo
            density: DensityMode::Comfortable,
            search: String::new(),
            selected_id: String::new(),
            local_apks: list_local_apks(),
            cpu_hist: vec![4.0, 5.2, 4.8, 6.1, 5.5, 4.9, 5.3, 4.6],
            ram_hist: vec![18.0, 19.0, 19.2, 20.1, 19.8, 20.4, 20.2, 20.5],
            gpu_hist: vec![12.0, 14.0, 11.5, 16.0, 15.2, 13.8, 14.5, 14.0],
            last_sample: Instant::now(),
            create_modal: CreateDeviceState::default(),
            device_modal: None,
            confirm_delete: None,
            global_modal_open: false,
            global_tab: GlobalTab::General,
            stagger_secs: 5,
            live_tex: None,
            desktop_tex: None,
            streaming: true,
            keymap_mode: false,
            show_vp_toolbar: true,
            overlay_opacity: 0.78,
            pins: vec![
                KeyPin {
                    label: "WASD".into(),
                    is_dpad: true,
                    x: 0.16,
                    y: 0.74,
                },
                KeyPin {
                    label: "Space".into(),
                    is_dpad: false,
                    x: 0.84,
                    y: 0.76,
                },
                KeyPin {
                    label: "Q".into(),
                    is_dpad: false,
                    x: 0.75,
                    y: 0.64,
                },
                KeyPin {
                    label: "E".into(),
                    is_dpad: false,
                    x: 0.88,
                    y: 0.56,
                },
            ],
            sync_all: false,
            frame_latency_ms: 0,
            drag_start: None,
            macro_name: "AFK Auto-Collect Loop".into(),
            macro_steps: vec![
                ("Tap".into(), "960, 540".into(), 600),
                ("Wait".into(), "5000 ms".into(), 5000),
                ("Tap".into(), "1620, 920".into(), 400),
            ],
            stream_target,
        }
    }

    fn toast(&self, msg: impl Into<String>) {
        self.shared.lock().toast = Some((msg.into(), Instant::now()));
    }

    fn spawn_post(&self, path: String, body: Option<Value>, ok_msg: String) {
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || match c.post_json(&path, body) {
            Ok(_) => s.lock().toast = Some((ok_msg, Instant::now())),
            Err(e) => s.lock().toast = Some((format!("Error: {e}"), Instant::now())),
        });
    }

    fn spawn_delete(&self, path: String, ok_msg: String) {
        let c = self.client.clone();
        let s = self.shared.clone();
        std::thread::spawn(move || match c.delete(&path) {
            Ok(_) => s.lock().toast = Some((ok_msg, Instant::now())),
            Err(e) => s.lock().toast = Some((format!("Delete failed: {e}"), Instant::now())),
        });
    }

    fn is_online(st: InstanceState) -> bool {
        matches!(st, InstanceState::Running | InstanceState::AfkHeadless)
    }
}

impl eframe::App for AetherApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        apply_theme(ctx, self.theme, self.primary, self.density);
        let p = palette(self.theme, self.primary);

        let (
            daemon_ok,
            host,
            profiler,
            instances,
            link_cfg,
            link_devices,
            audit_logs,
            bootstrap,
            pairing_code,
            vulkan_proof,
            toast_txt,
        ) = {
            let mut s = self.shared.lock();
            if let Some((fid, img, ms)) = s.live_frame.take() {
                if fid == self.selected_id {
                    self.frame_latency_ms = ms;
                    let tex = ctx.load_texture("android_live", img, egui::TextureOptions::LINEAR);
                    self.live_tex = Some((fid, tex));
                }
            }
            if let Some(dimg) = s.desktop_frame.take() {
                self.desktop_tex =
                    Some(ctx.load_texture("desktop_live", dimg, egui::TextureOptions::LINEAR));
            }
            let toast_txt = s
                .toast
                .as_ref()
                .filter(|(_, t)| t.elapsed() < Duration::from_secs(4))
                .map(|(m, _)| m.clone());
            (
                s.daemon_ok,
                s.host.clone(),
                s.profiler.clone(),
                s.instances.clone(),
                s.link_cfg.clone(),
                s.link_devices.clone(),
                s.audit_logs.clone(),
                s.bootstrap.clone(),
                s.pairing_code.clone(),
                s.vulkan_proof.clone(),
                toast_txt,
            )
        };

        if self.selected_id.is_empty()
            || !instances
                .iter()
                .any(|i| i.config.id.to_string() == self.selected_id)
        {
            if let Some(first) = instances
                .iter()
                .find(|i| Self::is_online(i.metrics.state))
                .or_else(|| instances.first())
            {
                self.selected_id = first.config.id.to_string();
            }
        }

        let active_inst = instances
            .iter()
            .find(|i| i.config.id.to_string() == self.selected_id)
            .or_else(|| instances.first())
            .cloned();

        // Update GPU frame capture target (only when on Devices or Viewport AND selected instance is running)
        {
            let want_stream = (self.hub == Hub::Viewport || self.hub == Hub::Devices)
                && self.streaming
                && active_inst
                    .as_ref()
                    .is_some_and(|i| Self::is_online(i.metrics.state));
            *self.stream_target.lock() = if want_stream {
                active_inst.as_ref().map(|i| i.config.id.to_string())
            } else {
                None
            };
        }

        // Update live telemetry series every 2s
        if self.last_sample.elapsed() >= Duration::from_secs(2) {
            self.last_sample = Instant::now();
            let cpu = active_inst
                .as_ref()
                .map(|i| i.metrics.cpu_percent)
                .unwrap_or(0.0)
                .max(2.0);
            let ram_pct = active_inst
                .as_ref()
                .map(|i| (i.metrics.ram_rss_mb as f32 / i.config.ram_mb.max(1024) as f32) * 100.0)
                .unwrap_or(0.0);
            let vm_total = profiler
                .as_ref()
                .and_then(|v| v.get("vm_total_rss_mb"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32;
            self.cpu_hist.push(cpu);
            self.ram_hist
                .push(ram_pct.max((vm_total / 327.68).clamp(4.0, 95.0)));
            self.gpu_hist.push(
                if active_inst
                    .as_ref()
                    .is_some_and(|i| Self::is_online(i.metrics.state))
                {
                    34.0
                } else {
                    4.0
                },
            );
            for h in [&mut self.cpu_hist, &mut self.ram_hist, &mut self.gpu_hist] {
                if h.len() > 28 {
                    h.remove(0);
                }
            }
        }

        // CLEAN TOP HEADER BAR (No promo slogans, no clutter)
        egui::TopBottomPanel::top("header")
            .exact_height(56.0)
            .frame(
                egui::Frame::new()
                    .fill(p.base)
                    .inner_margin(egui::Margin::symmetric(16, 10))
                    .stroke(Stroke::new(1.0, p.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let (lr, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
                    paint_aether_logo(ui.painter(), lr);
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("AetherDroid")
                            .strong()
                            .size(17.0)
                            .color(p.text),
                    );
                    ui.label(RichText::new("v0.4.0").size(12.0).color(p.muted));
                    ui.add_space(10.0);
                    if daemon_ok {
                        pill(ui, "Online", p.online, p.online_soft);
                    } else {
                        pill(ui, "Connecting…", p.warn, p.warn_soft);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Settings icon button
                        let (sr, sresp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        ui.painter().rect_filled(
                            sr,
                            CornerRadius::same(8),
                            if sresp.hovered() {
                                p.surface_hover
                            } else {
                                p.surface
                            },
                        );
                        paint_icon(ui.painter(), sr.shrink(8.0), Icon::Settings, p.text_sec);
                        if sresp.on_hover_text("Preferences").clicked() {
                            self.global_modal_open = true;
                        }

                        // Theme toggle icon button
                        let (tr, tresp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
                        ui.painter().rect_filled(
                            tr,
                            CornerRadius::same(8),
                            if tresp.hovered() {
                                p.surface_hover
                            } else {
                                p.surface
                            },
                        );
                        paint_icon(
                            ui.painter(),
                            tr.shrink(8.0),
                            if self.theme == ThemeMode::Dark {
                                Icon::Sun
                            } else {
                                Icon::Moon
                            },
                            p.text_sec,
                        );
                        if tresp
                            .on_hover_text("Cycle Dark / Light / High Contrast")
                            .clicked()
                        {
                            self.theme = match self.theme {
                                ThemeMode::Dark => ThemeMode::Light,
                                ThemeMode::Light => ThemeMode::HighContrast,
                                ThemeMode::HighContrast => ThemeMode::Dark,
                            };
                        }

                        if primary_btn(ui, &p, Some(Icon::Plus), "New device").clicked() {
                            self.create_modal.open = true;
                        }

                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text("Search devices or games…")
                                .desired_width(220.0),
                        );
                    });
                });
            });

        // SLIM 58px VECTOR ICON RAIL (ExHyperV / Concept Hybrid style)
        egui::SidePanel::left("icon_rail")
            .exact_width(58.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.base)
                    .inner_margin(egui::Margin::symmetric(9, 12))
                    .stroke(Stroke::new(1.0, p.border)),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    for (hub, icon, tip) in [
                        (Hub::Devices, Icon::Devices, "Devices"),
                        (Hub::Library, Icon::Library, "Game Library"),
                        (Hub::Viewport, Icon::Viewport, "Live Viewport"),
                        (Hub::MultiWall, Icon::MultiWall, "Multi-Instance"),
                        (Hub::Macros, Icon::Macros, "Automation & Macros"),
                        (Hub::Remote, Icon::Remote, "AetherLink Remote"),
                    ] {
                        let active = self.hub == hub;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::splat(40.0), Sense::click());
                        if active {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(10), p.primary_soft);
                            // Crisp left indigo indicator pill
                            let bar = Rect::from_min_size(
                                Pos2::new(rect.left() - 9.0, rect.top() + 8.0),
                                Vec2::new(3.0, 24.0),
                            );
                            ui.painter()
                                .rect_filled(bar, CornerRadius::same(2), p.primary);
                        } else if resp.hovered() {
                            ui.painter()
                                .rect_filled(rect, CornerRadius::same(10), p.surface);
                        }
                        paint_icon(
                            ui.painter(),
                            rect.shrink(10.0),
                            icon,
                            if active { p.primary } else { p.muted },
                        );
                        if resp.on_hover_text(tip).clicked() {
                            self.hub = hub;
                        }
                        ui.add_space(6.0);
                    }
                });
            });

        // MASTER INSTANCE SIDEBAR (shown on Devices hub — ExHyperV / Concept Hybrid!)
        if self.hub == Hub::Devices {
            egui::SidePanel::left("instances_master")
                .exact_width(256.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(p.base)
                        .inner_margin(egui::Margin::same(14))
                        .stroke(Stroke::new(1.0, p.border)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("INSTANCES")
                                .size(11.5)
                                .strong()
                                .color(p.muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let (pr, presp) =
                                ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                            ui.painter().rect_filled(
                                pr,
                                CornerRadius::same(6),
                                if presp.hovered() {
                                    p.surface_hover
                                } else {
                                    p.surface
                                },
                            );
                            paint_icon(ui.painter(), pr.shrink(6.0), Icon::Plus, p.text_sec);
                            if presp.on_hover_text("Create Android Device").clicked() {
                                self.create_modal.open = true;
                            }
                        });
                    });
                    ui.add_space(10.0);

                    egui::ScrollArea::vertical()
                        .id_salt("master_list")
                        .show(ui, |ui| {
                            for inst in &instances {
                                if !self.search.is_empty()
                                    && !inst
                                        .config
                                        .name
                                        .to_lowercase()
                                        .contains(&self.search.to_lowercase())
                                {
                                    continue;
                                }
                                let selected = inst.config.id.to_string() == self.selected_id;
                                let on = Self::is_online(inst.metrics.state);
                                let resp = egui::Frame::new()
                                    .fill(if selected { p.surface_elev } else { p.surface })
                                    .stroke(Stroke::new(
                                        if selected { 1.5 } else { 1.0 },
                                        if selected { p.primary } else { p.border },
                                    ))
                                    .corner_radius(CornerRadius::same(11))
                                    .inner_margin(egui::Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&inst.config.name)
                                                    .strong()
                                                    .size(14.0)
                                                    .color(p.text),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let (dr, _) = ui.allocate_exact_size(
                                                        Vec2::splat(10.0),
                                                        Sense::hover(),
                                                    );
                                                    ui.painter().circle_filled(
                                                        dr.center(),
                                                        4.2,
                                                        if on { p.online } else { p.muted },
                                                    );
                                                },
                                            );
                                        });
                                        ui.add_space(3.0);
                                        ui.label(
                                            RichText::new(format!(
                                                "{} · Android {}",
                                                if on { "Online" } else { "Offline" },
                                                inst.config.device.android_version
                                            ))
                                            .size(12.0)
                                            .color(if on { p.online } else { p.muted }),
                                        );
                                        ui.label(
                                            RichText::new(format!(
                                                "{} vCPU · {} GB · {} FPS",
                                                inst.config.vcpus,
                                                inst.config.ram_mb / 1024,
                                                inst.config.display.fps_limit
                                            ))
                                            .size(11.5)
                                            .color(p.muted),
                                        );
                                    })
                                    .response
                                    .interact(Sense::click());
                                if resp.clicked() {
                                    self.selected_id = inst.config.id.to_string();
                                }
                                ui.add_space(8.0);
                            }
                        });

                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        let online_cnt = instances
                            .iter()
                            .filter(|i| Self::is_online(i.metrics.state))
                            .count();
                        ui.label(
                            RichText::new(format!(
                                "{} instances · {} online",
                                instances.len(),
                                online_cnt
                            ))
                            .size(11.5)
                            .color(p.muted),
                        );
                    });
                });
        }

        // CENTRAL WORKSPACE
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.base)
                    .inner_margin(egui::Margin::same(20)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match self.hub {
                    Hub::Devices => self.render_devices_detail(
                        ui,
                        &p,
                        active_inst.as_ref(),
                        &host,
                        &vulkan_proof,
                    ),
                    Hub::Library => self.render_library(ui, &p, &instances, active_inst.as_ref()),
                    Hub::Viewport => self.render_viewport(ui, &p, &instances, active_inst.as_ref()),
                    Hub::MultiWall => self.render_multi_wall(ui, &p, &instances),
                    Hub::Macros => self.render_macros(ui, &p),
                    Hub::Remote => {
                        self.render_remote(ui, &p, &link_cfg, &link_devices, &pairing_code)
                    }
                });
            });

        // MODALS
        if let ModalAction::CreateDevices(st) =
            show_create_device_modal(ctx, &mut self.create_modal, &p)
        {
            let c = self.client.clone();
            let s = self.shared.clone();
            std::thread::spawn(move || {
                let mut ok = 0u32;
                let mut err = None;
                for idx in 0..st.count {
                    let nm = if st.count > 1 {
                        format!("{}-{}", st.name.trim(), idx + 1)
                    } else {
                        st.name.trim().to_string()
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
                s.lock().toast = Some((msg, Instant::now()));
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
                        s.lock().toast = Some((msg, Instant::now()));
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
                "Smart memory trim applied".into(),
            );
        }

        if let Some((del_id, del_name)) = self.confirm_delete.clone() {
            let mut close_del = false;
            egui::Modal::new(egui::Id::new("confirm_delete_modal")).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(RichText::new("Confirm Device Deletion").strong().size(17.0));
                ui.add_space(6.0);
                ui.label(
                    RichText::new(format!("Permanently delete \"{del_name}\"?"))
                        .strong()
                        .size(14.0),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "This removes the device's CoW disk overlay and snapshots. This cannot be undone.",
                    )
                    .color(p.muted),
                );
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if secondary_btn(ui, &p, None, "Cancel").clicked() {
                        close_del = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if danger_btn(ui, &p, None, "Delete permanently").clicked() {
                            self.spawn_delete(
                                format!("/api/v1/instances/{del_id}"),
                                format!("Deleted {del_name}"),
                            );
                            close_del = true;
                        }
                    });
                });
            });
            if close_del {
                self.confirm_delete = None;
            }
        }

        if let ModalAction::RunWhpxTest = show_global_settings_modal(
            ctx,
            &mut self.global_modal_open,
            &mut self.global_tab,
            &mut self.theme,
            &mut self.primary,
            &mut self.density,
            &mut self.stagger_secs,
            &instances,
            &audit_logs,
            &bootstrap,
            &p,
        ) {
            self.spawn_post(
                "/api/v1/whpx/selftest".into(),
                None,
                "Hypervisor self-test passed".into(),
            );
        }

        if let Some(msg) = toast_txt {
            egui::Area::new(egui::Id::new("toast"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-20.0, -20.0])
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_elev)
                        .stroke(Stroke::new(1.0, p.primary))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).color(p.text).size(13.0));
                        });
                });
        }
    }
}

impl AetherApp {
    /// ExHyperV + IQON Hybrid Master-Detail Workspace (zero wasted space!)
    fn render_devices_detail(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        active: Option<&InstanceView>,
        host: &Option<Value>,
        vulkan_proof: &Option<Value>,
    ) {
        let Some(inst) = active else {
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::same(48))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new("Welcome to AetherDroid").strong().size(22.0));
                        ui.add_space(6.0);
                        ui.label(RichText::new("Play. Automate. Connect. Create your first Android device to get started.").color(p.muted));
                        ui.add_space(16.0);
                        if primary_btn(ui, p, Some(Icon::Plus), "Create Android Device").clicked() {
                            self.create_modal.open = true;
                        }
                    });
                });
            return;
        };

        let on = Self::is_online(inst.metrics.state);
        let cpu_name = host
            .as_ref()
            .and_then(|h| h.pointer("/host/cpu_brand"))
            .and_then(|v| v.as_str())
            .unwrap_or("Host Processor");

        // 1. HERO INSTANCE HEADER CARD (matches concept_desktop_hybrid!)
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    // 16:10 Live Preview Thumbnail
                    let (thumb_r, thumb_resp) = ui.allocate_exact_size(Vec2::new(208.0, 124.0), Sense::click());
                    ui.painter().rect_filled(thumb_r, CornerRadius::same(10), p.base);
                    if on {
                        if let Some((tid, tex)) = &self.live_tex {
                            if tid == &inst.config.id.to_string() {
                                ui.painter().image(
                                    tex.id(),
                                    thumb_r,
                                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                    Color32::WHITE,
                                );
                            }
                        }
                        // Live badge in top-left corner of thumbnail
                        let br = Rect::from_min_size(thumb_r.min + Vec2::new(8.0, 8.0), Vec2::new(66.0, 20.0));
                        ui.painter().rect_filled(br, CornerRadius::same(6), Color32::from_rgba_unmultiplied(11, 13, 18, 210));
                        ui.painter().circle_filled(Pos2::new(br.left() + 10.0, br.center().y), 3.5, p.online);
                        ui.painter().text(Pos2::new(br.left() + 19.0, br.center().y), egui::Align2::LEFT_CENTER, "LIVE", egui::FontId::proportional(10.5), p.text);
                    } else {
                        paint_icon(ui.painter(), Rect::from_center_size(thumb_r.center() - Vec2::new(0.0, 8.0), Vec2::splat(28.0)), Icon::Devices, p.muted);
                        ui.painter().text(thumb_r.center() + Vec2::new(0.0, 20.0), egui::Align2::CENTER_CENTER, "Powered Off", egui::FontId::proportional(12.0), p.muted);
                    }
                    ui.painter().rect_stroke(thumb_r, CornerRadius::same(10), Stroke::new(1.0, p.border_strong), egui::StrokeKind::Inside);
                    if thumb_resp.clicked() && on {
                        self.hub = Hub::Viewport;
                    }

                    ui.add_space(16.0);

                    // Center Identity & Spec Chips
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&inst.config.name).strong().size(22.0).color(p.text));
                            ui.add_space(6.0);
                            if on {
                                pill(ui, "Running", p.online, p.online_soft);
                            } else {
                                pill(ui, "Standby", p.muted, p.surface_elev);
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "{} vCPU · {} GB RAM · {}×{} @ {} FPS · {:?}",
                                inst.config.vcpus,
                                inst.config.ram_mb / 1024,
                                inst.config.display.width,
                                inst.config.display.height,
                                inst.config.display.fps_limit,
                                inst.config.graphics
                            ))
                            .size(13.0)
                            .color(p.text_sec),
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            pill(ui, &format!("Android {}", inst.config.device.android_version), p.primary, p.primary_soft);
                            pill(ui, &format!("{:?}", inst.config.mode), p.accent, p.accent_soft);
                            pill(ui, &format!("ADB :{}", inst.config.network.adb_host_port), p.muted, p.surface_elev);
                        });
                    });

                    // Right Action Buttons
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                if on {
                                    if danger_btn(ui, p, Some(Icon::Stop), "Stop").clicked() {
                                        self.toast(format!("Stopping {}…", inst.config.name));
                                        self.spawn_post(format!("/api/v1/instances/{}/stop", inst.config.id), None, format!("Stopped {}", inst.config.name));
                                    }
                                } else if primary_btn(ui, p, Some(Icon::Play), "Launch instance").clicked() {
                                    self.toast(format!("Launching {}…", inst.config.name));
                                    self.spawn_post(format!("/api/v1/instances/{}/start", inst.config.id), None, format!("Started {}", inst.config.name));
                                }
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if secondary_btn(ui, p, Some(Icon::Viewport), "Viewport").clicked() {
                                    self.hub = Hub::Viewport;
                                }
                                if secondary_btn(ui, p, Some(Icon::Settings), "Configure").clicked() {
                                    self.device_modal = Some(DeviceSettingsState::from_instance(inst));
                                }
                                ui.menu_button("...", |ui| {
                                    if ui.button("Smart Memory Trim").clicked() {
                                        self.spawn_post(format!("/api/v1/instances/{}/trim", inst.config.id), None, format!("Trimmed {}", inst.config.name));
                                        ui.close_menu();
                                    }
                                    if ui.button("Clone Device").clicked() {
                                        self.spawn_post(format!("/api/v1/instances/{}/clone", inst.config.id), Some(json!({ "name": format!("{}-Copy", inst.config.name) })), format!("Cloned {}", inst.config.name));
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    if ui.button(RichText::new("Delete Device").color(p.danger)).clicked() {
                                        self.confirm_delete = Some((inst.config.id.to_string(), inst.config.name.clone()));
                                        ui.close_menu();
                                    }
                                });
                            });
                        });
                    });
                });
            });

        ui.add_space(16.0);

        // 2. IQON-STYLE RADIAL TELEMETRY GAUGES (2x2 or 4-col depending on width)
        let ram_gb = inst.metrics.ram_rss_mb / 1024.0;
        let ram_max_gb = inst.config.ram_mb as f64 / 1024.0;
        let ram_frac = if on {
            (ram_gb / ram_max_gb.max(1.0)) as f32
        } else {
            0.0
        };
        let cpu_frac = if on {
            (inst.metrics.cpu_percent / 100.0).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let disk_gb = inst.metrics.disk_overlay_mb / 1024.0;
        let disk_cap = inst.config.disk_size_gb.max(3) as f64;
        let disk_frac = (disk_gb / disk_cap) as f32;

        ui.columns(2, |cols| {
            radial_gauge_card(
                &mut cols[0],
                p,
                Icon::Cpu,
                "Processor",
                cpu_name,
                &if on {
                    format!("{:.1}%", inst.metrics.cpu_percent)
                } else {
                    "Idle".into()
                },
                &format!("{} vCPU Assigned", inst.config.vcpus),
                cpu_frac,
                p.primary,
            );
            radial_gauge_card(
                &mut cols[1],
                p,
                Icon::Memory,
                "Memory",
                &format!("{:.0} GB Guest Limit", ram_max_gb),
                &if on {
                    format!("{:.1} GB", ram_gb)
                } else {
                    "Standby".into()
                },
                "Working Set",
                ram_frac,
                p.accent,
            );
        });

        ui.add_space(12.0);

        // 3. EXHYPERV-STYLE EXPANDABLE STORAGE & GPU AREA-CHART CARDS
        ui.columns(2, |cols| {
            // Storage Card
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::same(16))
                .show(&mut cols[0], |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                        paint_icon(ui.painter(), ir, Icon::Storage, p.accent);
                        ui.label(RichText::new("Storage Overlay").strong().size(15.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{:.2} GB / {:.0} GB", disk_gb, disk_cap))
                                    .color(p.text_sec),
                            );
                        });
                    });
                    ui.add_space(8.0);
                    progress_bar(ui, p, disk_frac, p.accent);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Shared read-only Android 14 base + CoW overlay")
                                .size(12.0)
                                .color(p.muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Clone").clicked() {
                                self.spawn_post(
                                    format!("/api/v1/instances/{}/clone", inst.config.id),
                                    Some(json!({ "name": format!("{}-Copy", inst.config.name) })),
                                    format!("Cloned {}", inst.config.name),
                                );
                            }
                            if ui.small_button("Snapshot").clicked() {
                                self.spawn_post(
                                    format!("/api/v1/instances/{}/snapshot", inst.config.id),
                                    Some(json!({ "name": "snap-gui" })),
                                    "Snapshot saved".into(),
                                );
                            }
                        });
                    });
                });

            // Graphics & GPU Live Area Chart Card
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::same(16))
                .show(&mut cols[1], |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (ir, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                        paint_icon(ui.painter(), ir, Icon::Gpu, p.online);
                        ui.label(RichText::new("Graphics Engine").strong().size(15.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("Verify Vulkan").clicked() {
                                let c = self.client.clone();
                                let s = self.shared.clone();
                                let id = inst.config.id;
                                std::thread::spawn(move || {
                                    match c.get_json(&format!("/api/v1/instances/{id}/vulkan")) {
                                        Ok(v) => {
                                            let mut l = s.lock();
                                            l.vulkan_proof = Some(v);
                                            l.toast = Some((
                                                "Verified hardware Vulkan GPU".into(),
                                                Instant::now(),
                                            ));
                                        }
                                        Err(e) => {
                                            s.lock().toast =
                                                Some((format!("Vulkan check: {e}"), Instant::now()))
                                        }
                                    }
                                });
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let gpu_label = vulkan_proof
                        .as_ref()
                        .and_then(|v| v.get("device_name"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Vulkan Hardware Pass-Through");
                    mini_area_chart(
                        ui,
                        p,
                        gpu_label,
                        if on { "Active" } else { "Standby" },
                        &self.gpu_hist,
                        p.online,
                    );
                });
        });

        ui.add_space(12.0);

        // 4. LIVE CPU & MEMORY TREND ROW
        ui.columns(2, |cols| {
            mini_area_chart(
                &mut cols[0],
                p,
                "CPU Trend",
                &if on {
                    format!("{:.1}%", inst.metrics.cpu_percent)
                } else {
                    "Standby".into()
                },
                &self.cpu_hist,
                p.primary,
            );
            mini_area_chart(
                &mut cols[1],
                p,
                "Memory Trend",
                &if on {
                    format!("{:.0} MB", inst.metrics.ram_rss_mb)
                } else {
                    "Standby".into()
                },
                &self.ram_hist,
                p.accent,
            );
        });
    }

    /// Epic Games-Inspired Game Library
    fn render_library(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        active: Option<&InstanceView>,
    ) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Game Library").strong().size(22.0));
            ui.add_space(8.0);
            pill(
                ui,
                &format!("{} Verified Packages", self.local_apks.len()),
                p.primary,
                p.primary_soft,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("lib_target")
                    .selected_text(
                        active
                            .map(|i| i.config.name.as_str())
                            .unwrap_or("Select Instance"),
                    )
                    .show_ui(ui, |ui| {
                        for i in instances {
                            ui.selectable_value(
                                &mut self.selected_id,
                                i.config.id.to_string(),
                                &i.config.name,
                            );
                        }
                    });
                ui.label(RichText::new("Run on:").color(p.muted));
            });
        });
        ui.add_space(14.0);

        let cols = ((ui.available_width() / 360.0).floor() as usize).clamp(1, 3);
        for chunk in CURATED_GAMES.chunks(cols) {
            ui.columns(cols, |columns| {
                for (ci, (name, pkg, genre, p50, col, mono, hint)) in chunk.iter().enumerate() {
                    let apk = self
                        .local_apks
                        .iter()
                        .find(|a| a.name.to_lowercase().contains(&hint.to_lowercase()))
                        .cloned();
                    let (launch, install) = epic_game_card(
                        &mut columns[ci],
                        p,
                        name,
                        genre,
                        p50,
                        *col,
                        mono,
                        apk.is_some(),
                    );
                    if launch {
                        if let Some(inst) = active {
                            self.spawn_post(
                                format!("/api/v1/instances/{}/apps/launch", inst.config.id),
                                Some(json!({ "package": pkg })),
                                format!("Launched {name}"),
                            );
                            self.hub = Hub::Viewport;
                        } else {
                            self.toast("Launch an Android device first");
                        }
                    }
                    if install {
                        if let (Some(inst), Some(a)) = (active, apk) {
                            self.toast(format!("Installing {name}…"));
                            self.spawn_post(
                                format!("/api/v1/instances/{}/install-apk", inst.config.id),
                                Some(json!({ "path": a.path })),
                                format!("Installed {name}"),
                            );
                        } else {
                            self.toast("Launch an Android device first");
                        }
                    }
                }
            });
            ui.add_space(12.0);
        }
    }

    /// Immersive Gaming Viewport with Hideable Side Toolbar & NoxPlayer Keymap Overlay
    fn render_viewport(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        active: Option<&InstanceView>,
    ) {
        let online = active.is_some_and(|i| Self::is_online(i.metrics.state));

        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(egui::Margin::symmetric(14, 9))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("vp_sel")
                        .selected_text(
                            active
                                .map(|i| i.config.name.as_str())
                                .unwrap_or("No Device"),
                        )
                        .show_ui(ui, |ui| {
                            for i in instances {
                                ui.selectable_value(
                                    &mut self.selected_id,
                                    i.config.id.to_string(),
                                    &i.config.name,
                                );
                            }
                        });
                    if online {
                        let fps = if self.frame_latency_ms > 0 {
                            1000.0 / self.frame_latency_ms as f32
                        } else {
                            0.0
                        };
                        pill(
                            ui,
                            &format!("Live · {:.0} fps · {} ms", fps, self.frame_latency_ms),
                            p.online,
                            p.online_soft,
                        );
                    } else {
                        pill(ui, "Standby", p.muted, p.surface_elev);
                    }
                    ui.checkbox(&mut self.streaming, "Live");
                    ui.checkbox(&mut self.sync_all, "Sync All");
                    if ui
                        .selectable_label(self.keymap_mode, "Keymapping")
                        .clicked()
                    {
                        self.keymap_mode = !self.keymap_mode;
                    }
                    let panel_lbl = if self.show_vp_toolbar {
                        "Hide Panel"
                    } else {
                        "Show Panel"
                    };
                    if ui
                        .selectable_label(self.show_vp_toolbar, panel_lbl)
                        .clicked()
                    {
                        self.show_vp_toolbar = !self.show_vp_toolbar;
                    }

                    if let Some(inst) = active {
                        let id = inst.config.id;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Configure").clicked() {
                                self.device_modal = Some(DeviceSettingsState::from_instance(inst));
                            }
                            if ui.button("Recents").clicked() {
                                let ep = if self.sync_all {
                                    "/api/v1/instances/sync/key".into()
                                } else {
                                    format!("/api/v1/instances/{id}/key")
                                };
                                self.spawn_post(
                                    ep,
                                    Some(json!({ "keycode": 187 })),
                                    "Recents".into(),
                                );
                            }
                            if ui.button("Home").clicked() {
                                let ep = if self.sync_all {
                                    "/api/v1/instances/sync/key".into()
                                } else {
                                    format!("/api/v1/instances/{id}/key")
                                };
                                self.spawn_post(ep, Some(json!({ "keycode": 3 })), "Home".into());
                            }
                            if ui.button("Back").clicked() {
                                let ep = if self.sync_all {
                                    "/api/v1/instances/sync/key".into()
                                } else {
                                    format!("/api/v1/instances/{id}/key")
                                };
                                self.spawn_post(ep, Some(json!({ "keycode": 4 })), "Back".into());
                            }
                        });
                    }
                });
            });
        ui.add_space(12.0);

        ui.horizontal_top(|ui| {
            let side_w = if self.show_vp_toolbar { 268.0 } else { 0.0 };
            let canvas_w = (ui.available_width() - side_w - if self.show_vp_toolbar { 12.0 } else { 0.0 }).max(480.0);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(canvas_w, 560.0), Sense::click_and_drag());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(14), Color32::from_rgb(7, 9, 13));
            painter.rect_stroke(rect, CornerRadius::same(14), Stroke::new(1.0, p.border), egui::StrokeKind::Inside);

            if let Some((tid, tex)) = &self.live_tex {
                if active.is_some_and(|i| i.config.id.to_string() == *tid) {
                    let sz = tex.size_vec2();
                    let scale = (rect.width() / sz.x).min(rect.height() / sz.y);
                    let draw_rect = Rect::from_center_size(rect.center(), sz * scale);
                    painter.image(tex.id(), draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);

                    if !self.keymap_mode {
                        if let Some(inst) = active {
                            let w = inst.config.display.width as f32;
                            let h = inst.config.display.height as f32;
                            if resp.drag_started() {
                                if let Some(pos) = resp.interact_pointer_pos() {
                                    let nx = ((pos.x - draw_rect.left()) / draw_rect.width()).clamp(0.0, 1.0);
                                    let ny = ((pos.y - draw_rect.top()) / draw_rect.height()).clamp(0.0, 1.0);
                                    self.drag_start = Some(((nx * w) as i32, (ny * h) as i32, Instant::now()));
                                }
                            }
                            if resp.drag_stopped() {
                                if let (Some((x1, y1, t0)), Some(pos)) = (self.drag_start.take(), resp.interact_pointer_pos()) {
                                    let nx = ((pos.x - draw_rect.left()) / draw_rect.width()).clamp(0.0, 1.0);
                                    let ny = ((pos.y - draw_rect.top()) / draw_rect.height()).clamp(0.0, 1.0);
                                    let x2 = (nx * w) as i32;
                                    let y2 = (ny * h) as i32;
                                    if (((x2 - x1).pow(2) + (y2 - y1).pow(2)) as f32).sqrt() > 24.0 {
                                        let dur = t0.elapsed().as_millis().clamp(60, 1200) as u32;
                                        self.spawn_post(format!("/api/v1/instances/{}/swipe", inst.config.id), Some(json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2, "duration_ms": dur })), "Swipe".into());
                                    }
                                }
                            }
                            if resp.clicked() {
                                if let Some(pos) = resp.interact_pointer_pos() {
                                    let nx = ((pos.x - draw_rect.left()) / draw_rect.width()).clamp(0.0, 1.0);
                                    let ny = ((pos.y - draw_rect.top()) / draw_rect.height()).clamp(0.0, 1.0);
                                    let ep = if self.sync_all { "/api/v1/instances/sync/touch".into() } else { format!("/api/v1/instances/{}/touch", inst.config.id) };
                                    self.spawn_post(ep, Some(json!({ "pointer_id": 0, "x": (nx * w) as i32, "y": (ny * h) as i32, "action": "tap" })), "Tap".into());
                                }
                            }
                        }
                    }

                    // NoxPlayer-Style Drag-and-Drop Keymap Overlay
                    if self.keymap_mode || self.overlay_opacity > 0.05 {
                        let alpha = if self.keymap_mode { 225 } else { (self.overlay_opacity * 110.0) as u8 };
                        for (idx, pin) in self.pins.iter_mut().enumerate() {
                            let center = Pos2::new(draw_rect.left() + pin.x * draw_rect.width(), draw_rect.top() + pin.y * draw_rect.height());
                            let radius = if pin.is_dpad { 40.0 } else { 20.0 };
                            painter.circle(
                                center,
                                radius,
                                Color32::from_rgba_unmultiplied(p.primary.r(), p.primary.g(), p.primary.b(), alpha / 3),
                                Stroke::new(2.0, Color32::from_rgba_unmultiplied(p.primary.r(), p.primary.g(), p.primary.b(), alpha)),
                            );
                            painter.text(center, egui::Align2::CENTER_CENTER, &pin.label, egui::FontId::proportional(12.0), Color32::WHITE);
                            if self.keymap_mode {
                                let pr = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
                                if ui.interact(pr, egui::Id::new(("kp", idx)), Sense::drag()).dragged() {
                                    if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                        pin.x = ((ptr.x - draw_rect.left()) / draw_rect.width()).clamp(0.04, 0.96);
                                        pin.y = ((ptr.y - draw_rect.top()) / draw_rect.height()).clamp(0.04, 0.96);
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if online { "Connecting to live Android display…" } else { "Launch an instance to start playing" },
                    egui::FontId::proportional(15.0),
                    p.muted,
                );
            }

            if self.show_vp_toolbar {
                ui.add_space(12.0);
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(240.0);
                        ui.label(RichText::new(if self.keymap_mode { "Keymapping Editor" } else { "Controls" }).strong().size(15.0));
                        ui.add_space(8.0);
                        if self.keymap_mode {
                            ui.label(RichText::new("Drag controls directly onto the game screen.").size(12.0).color(p.muted));
                            ui.add(egui::Slider::new(&mut self.overlay_opacity, 0.0..=1.0).text("Opacity"));
                            ui.horizontal(|ui| {
                                if ui.button("+ Tap").clicked() { self.pins.push(KeyPin { label: "F".into(), is_dpad: false, x: 0.5, y: 0.5 }); }
                                if ui.button("+ D-Pad").clicked() { self.pins.push(KeyPin { label: "WASD".into(), is_dpad: true, x: 0.2, y: 0.7 }); }
                            });
                            ui.add_space(8.0);
                            if primary_btn(ui, p, None, "Save profile").clicked() {
                                let bindings: Vec<Value> = self.pins.iter().map(|kp| {
                                    if kp.is_dpad {
                                        json!({
                                            "type": "dpad",
                                            "up": "W",
                                            "down": "S",
                                            "left": "A",
                                            "right": "D",
                                            "center": { "x": kp.x, "y": kp.y },
                                            "radius": 0.12
                                        })
                                    } else {
                                        json!({
                                            "type": "tap",
                                            "key": kp.label,
                                            "pos": { "x": kp.x, "y": kp.y }
                                        })
                                    }
                                }).collect();
                                self.spawn_post(
                                    "/api/v1/keymaps".into(),
                                    Some(json!({
                                        "name": "Gaming Profile",
                                        "package_name": null,
                                        "mouse_sensitivity": 1.0,
                                        "stick_deadzone": 0.12,
                                        "vibration_enabled": true,
                                        "bindings": bindings,
                                        "gamepad_map": {}
                                    })),
                                    "Keymap saved".into(),
                                );
                                self.keymap_mode = false;
                            }
                        } else if let Some(inst) = active {
                            setting_card(ui, p, "Resolution", &format!("{}×{} @ {} FPS", inst.config.display.width, inst.config.display.height, inst.config.display.fps_limit), |_| {});
                            if primary_btn(ui, p, Some(Icon::Sliders), "Edit keymaps").clicked() {
                                self.keymap_mode = true;
                            }
                        }
                    });
            }
        });
    }

    fn render_multi_wall(&mut self, ui: &mut egui::Ui, p: &Palette, instances: &[InstanceView]) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Multi-Instance Manager").strong().size(22.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_btn(ui, p, None, "Sync Tap").clicked() {
                    self.spawn_post(
                        "/api/v1/instances/sync/touch".into(),
                        Some(json!({ "pointer_id": 0, "x": 640, "y": 360, "action": "tap" })),
                        "Synced tap across running instances".into(),
                    );
                }
                if primary_btn(ui, p, None, "Sync Home").clicked() {
                    self.spawn_post(
                        "/api/v1/instances/sync/key".into(),
                        Some(json!({ "keycode": 3 })),
                        "Synced Home across running instances".into(),
                    );
                }
            });
        });
        ui.add_space(12.0);
        for inst in instances {
            let on = Self::is_online(inst.metrics.state);
            setting_card(
                ui,
                p,
                &inst.config.name,
                &format!(
                    "{} · {} vCPU · {} GB · {:?}",
                    if on { "Online" } else { "Standby" },
                    inst.config.vcpus,
                    inst.config.ram_mb / 1024,
                    inst.config.mode
                ),
                |ui| {
                    ui.horizontal(|ui| {
                        for m in ["performance", "balanced", "eco", "afk"] {
                            if ui.small_button(m).clicked() {
                                self.spawn_post(
                                    format!("/api/v1/instances/{}/mode", inst.config.id),
                                    Some(json!({ "mode": m })),
                                    format!("Switched {} to {m}", inst.config.name),
                                );
                            }
                        }
                    });
                },
            );
        }
    }

    fn render_macros(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.label(RichText::new("Automation & Macros").strong().size(22.0));
        ui.add_space(10.0);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.macro_name).desired_width(260.0));
                    if ui.button("+ Tap").clicked() {
                        self.macro_steps
                            .push(("Tap".into(), "640, 360".into(), 500));
                    }
                    if ui.button("+ Wait").clicked() {
                        self.macro_steps
                            .push(("Wait".into(), "2000 ms".into(), 2000));
                    }
                    if primary_btn(ui, p, None, "Save macro").clicked() {
                        let steps: Vec<Value> = self
                            .macro_steps
                            .iter()
                            .map(|(act, det, ms)| {
                                if act == "Tap" {
                                    let mut parts =
                                        det.split(',').filter_map(|s| s.trim().parse::<i32>().ok());
                                    let x = parts.next().unwrap_or(640);
                                    let y = parts.next().unwrap_or(360);
                                    json!({ "op": "tap", "x": x, "y": y })
                                } else {
                                    json!({ "op": "wait_ms", "ms": *ms })
                                }
                            })
                            .collect();
                        self.spawn_post(
                            "/api/v1/macros".into(),
                            Some(json!({
                                "id": uuid::Uuid::new_v4(),
                                "name": self.macro_name,
                                "description": "Created in AetherDroid Studio",
                                "steps": steps
                            })),
                            format!("Saved macro '{}'", self.macro_name),
                        );
                    }
                });
                ui.add_space(10.0);
                for (i, (act, det, ms)) in self.macro_steps.iter().enumerate() {
                    setting_card(ui, p, &format!("Step {} — {act}", i + 1), det, |ui| {
                        pill(ui, &format!("{ms} ms"), p.accent, p.accent_soft);
                    });
                }
            });
    }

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

        ui.horizontal(|ui| {
            ui.label(RichText::new("AetherLink Remote").strong().size(22.0));
            ui.add_space(8.0);
            if enabled {
                pill(ui, "Active", p.online, p.online_soft);
            } else {
                pill(ui, "Disabled", p.muted, p.surface_elev);
            }
        });
        ui.add_space(12.0);

        setting_card(
            ui,
            p,
            "Allow Remote Play",
            "Connect AetherLink on Android over LAN or Tailscale",
            |ui| {
                let mut en = enabled;
                let lbl = if enabled { "Enabled" } else { "Off" };
                if ui.checkbox(&mut en, lbl).changed() {
                    self.spawn_post(
                        "/api/v1/link/config".into(),
                        Some(
                            json!({ "enabled": en, "full_desktop_mode_authorized": desktop_auth }),
                        ),
                        if en {
                            "Remote Play enabled".into()
                        } else {
                            "Remote Play disabled".into()
                        },
                    );
                }
            },
        );

        setting_card(
            ui,
            p,
            "Full Windows Desktop Mode",
            "Disabled by default — separately authorize host screen streaming",
            |ui| {
                let mut da = desktop_auth;
                let lbl = if desktop_auth {
                    "Authorized"
                } else {
                    "Protected"
                };
                if ui.checkbox(&mut da, lbl).changed() {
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

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if primary_btn(ui, p, Some(Icon::Remote), "Generate pairing code").clicked() {
                let c = self.client.clone();
                let s = self.shared.clone();
                std::thread::spawn(move || {
                    let _ = c.post_json("/api/v1/link/config", Some(json!({ "enabled": true, "full_desktop_mode_authorized": desktop_auth })));
                    match c.post_json("/api/v1/link/pair", Some(json!({ "role": "controller", "desktop_authorized": desktop_auth }))) {
                        Ok(v) => {
                            let code = v.get("code").and_then(|x| x.as_str()).unwrap_or("").to_string();
                            let mut l = s.lock();
                            l.pairing_code = Some(code.clone());
                            l.toast = Some((format!("Pairing code: {code}"), Instant::now()));
                        }
                        Err(e) => s.lock().toast = Some((format!("Pair error: {e}"), Instant::now())),
                    }
                });
            }
            if secondary_btn(ui, p, Some(Icon::Viewport), "Preview desktop").clicked() {
                let c = self.client.clone();
                let s = self.shared.clone();
                std::thread::spawn(move || match c.fetch_png("/api/v1/link/desktop/screen.png") {
                    Ok(img) => {
                        let mut l = s.lock();
                        l.desktop_frame = Some(img);
                        l.toast = Some(("Desktop preview captured".into(), Instant::now()));
                    }
                    Err(e) => s.lock().toast = Some((format!("Desktop blocked: {e}"), Instant::now())),
                });
            }
        });

        if let Some(code) = pairing_code {
            ui.add_space(10.0);
            egui::Frame::new()
                .fill(p.primary_soft)
                .stroke(Stroke::new(1.0, p.primary))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("Enter this 6-digit code in AetherLink on your phone")
                                .color(p.text_sec),
                        );
                        ui.label(
                            RichText::new(code)
                                .monospace()
                                .strong()
                                .size(32.0)
                                .color(p.primary),
                        );
                    });
                });
        }

        if let Some(tex) = &self.desktop_tex {
            ui.add_space(10.0);
            ui.image((tex.id(), Vec2::new(512.0, 288.0)));
        }

        ui.add_space(14.0);
        ui.label(
            RichText::new(format!("Paired Devices ({})", devices.len()))
                .strong()
                .size(14.0),
        );
        ui.add_space(6.0);
        for d in devices {
            let id = d.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
            let name = d
                .get("device_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Device");
            let role = d
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("controller");
            let revoked = d.get("revoked").and_then(|v| v.as_bool()).unwrap_or(false);
            setting_card(ui, p, name, &format!("Role: {role}"), |ui| {
                if revoked {
                    pill(ui, "Revoked", p.danger, p.danger_soft);
                } else if ui.small_button("Revoke").clicked() {
                    self.spawn_post(
                        format!("/api/v1/link/devices/{id}/revoke"),
                        None,
                        format!("Revoked {name}"),
                    );
                }
            });
        }
    }
}

fn load_app_icon() -> Option<egui::IconData> {
    let bytes = include_bytes!("../../../desktop/src-tauri/icons/icon.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    })
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("AetherDroid")
        .with_inner_size([1380.0, 860.0])
        .with_min_inner_size([1024.0, 680.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    eframe::run_native(
        "AetherDroid",
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(AetherApp::new(cc)))),
    )
}
