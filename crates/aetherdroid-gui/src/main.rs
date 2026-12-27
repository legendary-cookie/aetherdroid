#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! AetherDroid — 100% Pure-Rust GPU-Accelerated Native Windows Desktop Application.
//! Zero WebView2, zero Microsoft Edge, zero Chromium, zero Electron, zero browser tabs.

mod client;
mod modals;
mod theme;

use aetherdroid_core::InstanceState;
use client::{list_local_apks, DaemonClient, InstanceView, LocalApk};
use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, TextureHandle, Vec2};
use modals::{
    create_payload_json, setting_card, show_create_device_modal, show_device_settings_modal,
    show_global_settings_modal, update_config_json, CreateDeviceState, DeviceSettingsState,
    GlobalTab, ModalAction,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};
use theme::{apply_theme, palette, pill, DensityMode, Palette, ThemeMode, ACCENT_PRESETS};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hub {
    Devices,
    Viewport,
    Library,
    MultiWall,
    Macros,
    Monitor,
    AetherLink,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Online,
    Offline,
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
    live_frame: Option<(egui::ColorImage, u64)>,
    desktop_frame: Option<egui::ColorImage>,
    toast: Option<(String, Instant)>,
}

struct AetherApp {
    client: DaemonClient,
    shared: Arc<Mutex<SharedState>>,
    hub: Hub,
    theme: ThemeMode,
    accent: Color32,
    density: DensityMode,
    filter: Filter,
    list_view: bool,
    search: String,
    selected_id: String,
    local_apks: Vec<LocalApk>,
    ram_history: Vec<f32>,
    last_ram_sample: Instant,

    // Modals
    create_modal: CreateDeviceState,
    device_modal: Option<DeviceSettingsState>,
    global_modal_open: bool,
    global_tab: GlobalTab,
    stagger_secs: u32,

    // Viewport & NoxPlayer Keymap Overlay
    live_tex: Option<TextureHandle>,
    desktop_tex: Option<TextureHandle>,
    streaming: bool,
    keymap_mode: bool,
    overlay_opacity: f32,
    pins: Vec<KeyPin>,
    dragging_pin: Option<usize>,
    sync_all: bool,
    frame_latency_ms: u64,
    drag_start: Option<(i32, i32, Instant)>,

    // AetherLink & Vulkan
    pairing_code: Option<String>,
    vulkan_proof: Option<Value>,

    // Macros
    macro_name: String,
    macro_steps: Vec<(String, String, u64)>,

    // Background stream target
    stream_target: Arc<Mutex<Option<String>>>,
}

const CURATED_GAMES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "Shattered Pixel Dungeon",
        "com.shatteredpixel.shatteredpixeldungeon",
        "OpenGL Roguelike",
        "21 ms",
        "Shattered",
    ),
    (
        "Unciv",
        "com.unciv.app",
        "4X Strategy (libGDX)",
        "44 ms",
        "Unciv",
    ),
    (
        "Pixel Wheels",
        "com.agateau.tinywheels.android",
        "2D/GL Racing",
        "Verified",
        "PixelWheels",
    ),
    (
        "2048 Open Source",
        "com.uberspot.a2048",
        "Casual Puzzle",
        "17 ms",
        "2048",
    ),
    (
        "AetherLink Companion",
        "dev.aetherdroid.link",
        "Remote Companion",
        "17 ms",
        "AetherLink",
    ),
    (
        "VLC for Android",
        "org.videolan.vlc",
        "Media & Streaming",
        "20 ms",
        "VLC",
    ),
    ("Termux", "com.termux", "Linux Terminal", "21 ms", "Termux"),
    (
        "AnkiDroid",
        "com.ichi2.anki",
        "Productivity",
        "18 ms",
        "AnkiDroid",
    ),
];

impl AetherApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let client = DaemonClient::connect_or_autostart();
        let shared = Arc::new(Mutex::new(SharedState::default()));
        let stream_target = Arc::new(Mutex::new(None::<String>));

        // Background daemon polling thread (non-blocking UI!)
        {
            let mut c = client.clone();
            let s = shared.clone();
            let ctx = cc.egui_ctx.clone();
            std::thread::spawn(move || loop {
                if c.token.is_empty() {
                    c.reload_token();
                }
                let ok = c.get_json("/api/v1/health").is_ok();
                if ok {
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

        // Dedicated GPU frame-capture thread for the Live Viewport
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
                        s.lock().live_frame = Some((img, ms));
                        ctx.request_repaint();
                    }
                    std::thread::sleep(Duration::from_millis(60));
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
            accent: ACCENT_PRESETS[0].1,
            density: DensityMode::Comfortable,
            filter: Filter::All,
            list_view: false,
            search: String::new(),
            selected_id: String::new(),
            local_apks: list_local_apks(),
            ram_history: Vec::new(),
            last_ram_sample: Instant::now(),
            create_modal: CreateDeviceState::default(),
            device_modal: None,
            global_modal_open: false,
            global_tab: GlobalTab::General,
            stagger_secs: 5,
            live_tex: None,
            desktop_tex: None,
            streaming: true,
            keymap_mode: false,
            overlay_opacity: 0.8,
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
                KeyPin {
                    label: "R".into(),
                    is_dpad: false,
                    x: 0.72,
                    y: 0.84,
                },
            ],
            dragging_pin: None,
            sync_all: false,
            frame_latency_ms: 0,
            drag_start: None,
            pairing_code: None,
            vulkan_proof: None,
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
        apply_theme(ctx, self.theme, self.accent, self.density);
        let p = palette(self.theme, self.accent);

        // Snapshot shared state without holding mutex during UI rendering
        let (
            daemon_ok,
            host,
            profiler,
            instances,
            link_cfg,
            link_devices,
            audit_logs,
            bootstrap,
            toast_txt,
        ) = {
            let mut s = self.shared.lock();
            if let Some((img, ms)) = s.live_frame.take() {
                self.frame_latency_ms = ms;
                self.live_tex =
                    Some(ctx.load_texture("android_live", img, egui::TextureOptions::LINEAR));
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
                toast_txt,
            )
        };

        if self.selected_id.is_empty() {
            if let Some(first) = instances.first() {
                self.selected_id = first.config.id.to_string();
            }
        }

        // Update GPU frame-streaming target when on Viewport tab
        let active_inst = instances
            .iter()
            .find(|i| i.config.id.to_string() == self.selected_id)
            .or_else(|| instances.first())
            .cloned();

        {
            let want_stream = self.hub == Hub::Viewport
                && self.streaming
                && active_inst
                    .as_ref()
                    .is_some_and(|i| Self::is_online(i.metrics.state));
            let mut tgt = self.stream_target.lock();
            *tgt = if want_stream {
                active_inst.as_ref().map(|i| i.config.id.to_string())
            } else {
                None
            };
        }

        let running_count = instances
            .iter()
            .filter(|i| Self::is_online(i.metrics.state))
            .count();
        let total_vm_ram = profiler
            .as_ref()
            .and_then(|v| v.get("vm_total_rss_mb"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let daemon_rss = host
            .as_ref()
            .and_then(|v| v.get("daemon_rss_mb"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);

        if self.last_ram_sample.elapsed() >= Duration::from_secs(2) {
            self.last_ram_sample = Instant::now();
            self.ram_history.push(total_vm_ram as f32);
            if self.ram_history.len() > 36 {
                self.ram_history.remove(0);
            }
        }

        // TOP COMMAND BAR (WSLUI-inspired)
        egui::TopBottomPanel::top("topbar")
            .exact_height(50.0)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .stroke(Stroke::new(1.0, p.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Brand badge
                    egui::Frame::new()
                        .fill(p.accent)
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(7, 4))
                        .show(ui, |ui| {
                            ui.label(RichText::new("AD").strong().color(p.accent_fg).size(13.0));
                        });
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("AetherDroid").strong().size(14.5));
                            pill(ui, "v0.4.0", p.accent, p.accent_soft);
                        });
                        ui.label(
                            RichText::new("NATIVE RUST MISSION CONTROL · WHPX")
                                .size(9.5)
                                .color(p.muted),
                        );
                    });
                    ui.add_space(10.0);
                    if daemon_ok {
                        pill(ui, "DAEMON ONLINE", p.ok, p.ok_soft);
                    } else {
                        pill(ui, "RECONNECTING", p.err, p.err_soft);
                    }
                    pill(ui, "WHPX + VULKAN", p.accent, p.accent_soft);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Settings").clicked() {
                            self.global_modal_open = true;
                        }
                        if ui
                            .button(if self.theme == ThemeMode::Dark {
                                "Light"
                            } else {
                                "Dark"
                            })
                            .clicked()
                        {
                            self.theme = if self.theme == ThemeMode::Dark {
                                ThemeMode::Light
                            } else {
                                ThemeMode::Dark
                            };
                        }
                        if ui
                            .add_enabled(
                                running_count > 0,
                                egui::Button::new(RichText::new("Shutdown All").color(p.err))
                                    .fill(p.err_soft),
                            )
                            .clicked()
                        {
                            let ids: Vec<_> = instances
                                .iter()
                                .filter(|i| Self::is_online(i.metrics.state))
                                .map(|i| i.config.id)
                                .collect();
                            self.spawn_post(
                                "/api/v1/instances/batch/stop".into(),
                                Some(json!({ "ids": ids })),
                                "Stopped all running instances".into(),
                            );
                        }
                        let new_btn = egui::Button::new(
                            RichText::new("+ New Device").strong().color(p.accent_fg),
                        )
                        .fill(p.accent);
                        if ui.add(new_btn).clicked() {
                            self.create_modal.open = true;
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text("Search devices or apps…")
                                .desired_width(200.0),
                        );
                    });
                });
            });

        // BOTTOM STATUS BAR (WSLUI-inspired)
        egui::TopBottomPanel::bottom("statusbar")
            .exact_height(28.0)
            .frame(egui::Frame::new().fill(p.surface).inner_margin(egui::Margin::symmetric(14, 4)).stroke(Stroke::new(1.0, p.border)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(RichText::new(format!(
                        "WHPX NATIVE   |   INSTANCES {}   |   ACTIVE {}   |   VM MEM {:.0} MB   |   DAEMON {:.0} MB",
                        instances.len(), running_count, total_vm_ram, daemon_rss
                    )).monospace().size(11.0).color(p.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (txt, col) = if daemon_ok {
                            ("OPERATIONAL  |  100% NATIVE RUST  |  ZERO ADS", p.ok)
                        } else {
                            ("DAEMON OFFLINE", p.err)
                        };
                        ui.label(RichText::new(txt).monospace().size(11.0).color(col));
                    });
                });
            });

        // LEFT NAVIGATION RAIL
        let rail_w = if self.density == DensityMode::Advanced {
            172.0
        } else {
            132.0
        };
        egui::SidePanel::left("rail")
            .exact_width(rail_w)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(8, 10))
                    .stroke(Stroke::new(1.0, p.border)),
            )
            .show(ctx, |ui| {
                for (hub, label) in [
                    (Hub::Devices, "Devices"),
                    (Hub::Viewport, "Viewport"),
                    (Hub::Library, "Library"),
                    (Hub::MultiWall, "Multi-Wall"),
                    (Hub::Macros, "Macros"),
                    (Hub::Monitor, "Monitor"),
                    (Hub::AetherLink, "AetherLink"),
                ] {
                    let active = self.hub == hub;
                    let btn = egui::Button::new(
                        RichText::new(label).size(12.5).strong().color(if active {
                            p.accent
                        } else {
                            p.text
                        }),
                    )
                    .fill(if active {
                        p.surface_3
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(if active {
                        Stroke::new(1.0, p.accent)
                    } else {
                        Stroke::NONE
                    })
                    .min_size(egui::vec2(rail_w - 16.0, 34.0));
                    if ui.add(btn).clicked() {
                        self.hub = hub;
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                    if ui
                        .add_sized([rail_w - 16.0, 32.0], egui::Button::new("Preferences"))
                        .clicked()
                    {
                        self.global_modal_open = true;
                    }
                });
            });

        // CENTRAL WORKSPACE
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(18, 14)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match self.hub {
                    Hub::Devices => self.render_devices(ui, &p, &instances, &host),
                    Hub::Viewport => self.render_viewport(ui, &p, &instances, active_inst.as_ref()),
                    Hub::Library => self.render_library(ui, &p, &instances, active_inst.as_ref()),
                    Hub::MultiWall => self.render_multi_wall(ui, &p, &instances),
                    Hub::Macros => self.render_macros(ui, &p),
                    Hub::Monitor => self.render_monitor(
                        ui,
                        &p,
                        &host,
                        total_vm_ram,
                        daemon_rss,
                        running_count,
                        active_inst.as_ref(),
                    ),
                    Hub::AetherLink => self.render_aetherlink(ui, &p, &link_cfg, &link_devices),
                });
            });

        // MODALS
        if let ModalAction::CreateDevices(st) =
            show_create_device_modal(ctx, &mut self.create_modal, &p)
        {
            let c = self.client.clone();
            let s = self.shared.clone();
            std::thread::spawn(move || {
                let mut ok_count = 0u32;
                let mut last_err = None;
                for idx in 0..st.count {
                    let nm = if st.count > 1 {
                        format!("{}-{}", st.name.trim(), idx + 1)
                    } else {
                        st.name.trim().to_string()
                    };
                    match c.post_json("/api/v1/instances", Some(create_payload_json(&st, nm))) {
                        Ok(_) => ok_count += 1,
                        Err(e) => last_err = Some(e),
                    }
                }
                let msg = match last_err {
                    None => format!("Created {ok_count} Android device(s)"),
                    Some(e) => format!("Created {ok_count}/{} device(s); error: {e}", st.count),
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
                        // Apply mode preset FIRST so custom config overrides are preserved (fixes M4)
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
                ModalAction::TrimMemory(id) => {
                    pending_trim = Some(id);
                }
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

        if let ModalAction::RunWhpxTest = show_global_settings_modal(
            ctx,
            &mut self.global_modal_open,
            &mut self.global_tab,
            &mut self.theme,
            &mut self.accent,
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
                "WHPX live self-test passed".into(),
            );
        }

        // Toast overlay
        if let Some(msg) = toast_txt {
            egui::Area::new(egui::Id::new("toast"))
                .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -38.0])
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.surface_3)
                        .stroke(Stroke::new(1.0, p.accent))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(14, 9))
                        .show(ui, |ui| {
                            ui.label(RichText::new(msg).color(p.text).size(12.5));
                        });
                });
        }
    }
}

impl AetherApp {
    fn render_devices(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        host: &Option<Value>,
    ) {
        // Filter strip
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let online_cnt = instances
                        .iter()
                        .filter(|i| Self::is_online(i.metrics.state))
                        .count();
                    ui.selectable_value(
                        &mut self.filter,
                        Filter::All,
                        format!("All ({})", instances.len()),
                    );
                    ui.selectable_value(
                        &mut self.filter,
                        Filter::Online,
                        format!("Online ({online_cnt})"),
                    );
                    ui.selectable_value(
                        &mut self.filter,
                        Filter::Offline,
                        format!("Offline ({})", instances.len() - online_cnt),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.selectable_value(&mut self.list_view, true, "List");
                        ui.selectable_value(&mut self.list_view, false, "Cards");
                        if let Some(cpu) = host
                            .as_ref()
                            .and_then(|h| h.pointer("/host/cpu_brand"))
                            .and_then(|v| v.as_str())
                        {
                            pill(ui, cpu, p.muted, p.surface_2);
                        }
                    });
                });
            });
        ui.add_space(10.0);

        let filtered: Vec<&InstanceView> = instances
            .iter()
            .filter(|i| {
                let on = Self::is_online(i.metrics.state);
                match self.filter {
                    Filter::All => true,
                    Filter::Online => on,
                    Filter::Offline => !on,
                }
            })
            .filter(|i| {
                self.search.is_empty()
                    || i.config
                        .name
                        .to_lowercase()
                        .contains(&self.search.to_lowercase())
            })
            .collect();

        if filtered.is_empty() {
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(36))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.heading("Ready to Launch Your First Android 14 Instance");
                        ui.add_space(6.0);
                        ui.label(RichText::new("Zero kernel drivers · Shared read-only Android base + sparse CoW overlays · Direct GPU rendering").color(p.muted));
                        ui.add_space(12.0);
                        if ui.add(egui::Button::new(RichText::new("+ Create Android Device").color(p.accent_fg).strong()).fill(p.accent)).clicked() {
                            self.create_modal.open = true;
                        }
                    });
                });
            return;
        }

        if self.list_view {
            for inst in filtered {
                let on = Self::is_online(inst.metrics.state);
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, if on { p.ok } else { p.border }))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&inst.config.name).strong().size(14.0));
                            pill(
                                ui,
                                &format!("Android {}", inst.config.device.android_version),
                                p.accent,
                                p.accent_soft,
                            );
                            ui.label(
                                RichText::new(format!(
                                    "{}C / {}GB · {}×{}",
                                    inst.config.vcpus,
                                    inst.config.ram_mb / 1024,
                                    inst.config.display.width,
                                    inst.config.display.height
                                ))
                                .color(p.muted),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Settings").clicked() {
                                        self.device_modal =
                                            Some(DeviceSettingsState::from_instance(inst));
                                    }
                                    let act_btn = if on {
                                        egui::Button::new(RichText::new("Stop").color(p.warn))
                                            .fill(p.warn_soft)
                                    } else {
                                        egui::Button::new(RichText::new("Launch").color(p.ok))
                                            .fill(p.ok_soft)
                                    };
                                    if ui.add(act_btn).clicked() {
                                        let id = inst.config.id;
                                        let ep = if on { "stop" } else { "start" };
                                        self.toast(format!(
                                            "{}ing {}…",
                                            if on { "Stopp" } else { "Launch" },
                                            inst.config.name
                                        ));
                                        self.spawn_post(
                                            format!("/api/v1/instances/{id}/{ep}"),
                                            None,
                                            format!(
                                                "{} {}",
                                                inst.config.name,
                                                if on { "stopped" } else { "started" }
                                            ),
                                        );
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(6.0);
            }
        } else {
            // WSLUI-Inspired Dense 3-Column Mission Control Card Grid
            let avail = ui.available_width();
            let cols = ((avail / 360.0).floor() as usize).clamp(1, 3);

            for chunk in filtered.chunks(cols) {
                ui.columns(cols, |columns| {
                    for (ci, inst) in chunk.iter().enumerate() {
                        let ui = &mut columns[ci];
                        let on = Self::is_online(inst.metrics.state);
                        egui::Frame::new()
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0, if on { p.ok.linear_multiply(0.75) } else { p.border }))
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(egui::Margin::same(14))
                            .show(ui, |ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        pill(ui, &format!("Android {}", inst.config.device.android_version), p.accent, p.accent_soft);
                                        pill(ui, &format!("{:?}", inst.config.mode), p.muted, p.surface_2);
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if on {
                                                pill(ui, "ONLINE", p.ok, p.ok_soft);
                                            } else {
                                                pill(ui, "OFFLINE", p.muted, p.surface_2);
                                            }
                                        });
                                    });
                                    ui.add_space(10.0);
                                    ui.horizontal(|ui| {
                                        let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                                        ui.painter().circle_filled(dot_r.center(), 4.5, if on { p.ok } else { p.muted });
                                        ui.label(RichText::new(&inst.config.name).strong().size(15.5).color(p.text));
                                    });
                                    ui.label(
                                        RichText::new(format!(
                                            "{} Cores · {} GB RAM · {}×{} · ADB :{}",
                                            inst.config.vcpus,
                                            inst.config.ram_mb / 1024,
                                            inst.config.display.width,
                                            inst.config.display.height,
                                            inst.config.network.adb_host_port
                                        ))
                                        .size(11.5)
                                        .color(p.muted),
                                    );
                                    ui.add_space(10.0);

                                    // Telemetry Strip (OVERLAY | MEMORY | CPU)
                                    egui::Frame::new()
                                        .fill(p.surface_2)
                                        .stroke(Stroke::new(1.0, p.border))
                                        .corner_radius(CornerRadius::same(7))
                                        .inner_margin(egui::Margin::symmetric(10, 8))
                                        .show(ui, |ui| {
                                            ui.columns(3, |tcols| {
                                                tcols[0].vertical_centered(|ui| {
                                                    ui.label(RichText::new("OVERLAY").size(9.5).color(p.muted));
                                                    ui.label(RichText::new(format!("{:.0} MB", inst.metrics.disk_overlay_mb)).monospace().strong().color(p.text));
                                                });
                                                tcols[1].vertical_centered(|ui| {
                                                    ui.label(RichText::new("MEMORY").size(9.5).color(p.muted));
                                                    ui.label(RichText::new(if on { format!("{:.0} MB", inst.metrics.ram_rss_mb) } else { "-".into() }).monospace().strong().color(p.text));
                                                });
                                                tcols[2].vertical_centered(|ui| {
                                                    ui.label(RichText::new("CPU").size(9.5).color(p.muted));
                                                    ui.label(RichText::new(if on { format!("{:.1}%", inst.metrics.cpu_percent) } else { "-".into() }).monospace().strong().color(p.text));
                                                });
                                            });
                                        });
                                    ui.add_space(10.0);

                                    ui.horizontal(|ui| {
                                        let main_btn = if on {
                                            egui::Button::new(RichText::new("Stop").strong().color(p.warn)).fill(p.warn_soft)
                                        } else {
                                            egui::Button::new(RichText::new("Launch").strong().color(p.ok)).fill(p.ok_soft)
                                        };
                                        if ui.add_sized([104.0, 30.0], main_btn).clicked() {
                                            let id = inst.config.id;
                                            let ep = if on { "stop" } else { "start" };
                                            self.toast(format!("{}ing {}…", if on { "Stopp" } else { "Launch" }, inst.config.name));
                                            self.spawn_post(format!("/api/v1/instances/{id}/{ep}"), None, format!("{} {}", inst.config.name, if on { "stopped" } else { "started" }));
                                        }
                                        if ui.add_enabled(on, egui::Button::new("View").min_size(Vec2::new(56.0, 30.0))).clicked() {
                                            self.selected_id = inst.config.id.to_string();
                                            self.hub = Hub::Viewport;
                                        }
                                        if ui.add(egui::Button::new("Settings").min_size(Vec2::new(66.0, 30.0))).clicked() {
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
                                            if ui.button("Create Snapshot").clicked() {
                                                self.spawn_post(format!("/api/v1/instances/{}/snapshot", inst.config.id), Some(json!({ "name": "snap-gui" })), format!("Snapshot created for {}", inst.config.name));
                                                ui.close_menu();
                                            }
                                            ui.separator();
                                            if ui.button(RichText::new("Delete Device").color(p.err)).clicked() {
                                                self.spawn_delete(format!("/api/v1/instances/{}", inst.config.id), format!("Deleted {}", inst.config.name));
                                                ui.close_menu();
                                            }
                                        });
                                    });
                                });
                            });
                    }
                });
                ui.add_space(10.0);
            }
        }
    }

    fn render_viewport(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        active: Option<&InstanceView>,
    ) {
        let online = active.is_some_and(|i| Self::is_online(i.metrics.state));

        // Top Gaming Toolbar (MuMuPlayer-style)
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    egui::ComboBox::from_id_salt("vp_inst")
                        .selected_text(
                            active
                                .map(|i| i.config.name.as_str())
                                .unwrap_or("No Instance"),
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
                            &format!("LIVE · {:.1} fps · {} ms", fps, self.frame_latency_ms),
                            p.ok,
                            p.ok_soft,
                        );
                    } else {
                        pill(ui, "OFFLINE", p.muted, p.surface_2);
                    }
                    ui.checkbox(&mut self.streaming, "Stream");
                    ui.checkbox(&mut self.sync_all, "Sync All");
                    if ui
                        .selectable_label(self.keymap_mode, "Keymapping")
                        .clicked()
                    {
                        self.keymap_mode = !self.keymap_mode;
                    }
                    if let Some(inst) = active {
                        let id = inst.config.id;
                        if ui.button("Back").clicked() {
                            let ep = if self.sync_all {
                                "/api/v1/instances/sync/key".into()
                            } else {
                                format!("/api/v1/instances/{id}/key")
                            };
                            self.spawn_post(ep, Some(json!({ "keycode": 4 })), "Sent Back".into());
                        }
                        if ui.button("Home").clicked() {
                            let ep = if self.sync_all {
                                "/api/v1/instances/sync/key".into()
                            } else {
                                format!("/api/v1/instances/{id}/key")
                            };
                            self.spawn_post(ep, Some(json!({ "keycode": 3 })), "Sent Home".into());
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
                                "Sent Recents".into(),
                            );
                        }
                        if ui.button("Device Settings").clicked() {
                            self.device_modal = Some(DeviceSettingsState::from_instance(inst));
                        }
                    }
                });
            });
        ui.add_space(10.0);

        ui.horizontal_top(|ui| {
            // Left: Direct GPU-Rendered Android Viewport Canvas
            let canvas_w = (ui.available_width() - 280.0).max(520.0);
            let canvas_h = 520.0;
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(canvas_w, canvas_h), Sense::click_and_drag());
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, CornerRadius::same(10), Color32::from_rgb(6, 8, 12));
            painter.rect_stroke(rect, CornerRadius::same(10), Stroke::new(1.0, p.border), egui::StrokeKind::Inside);

            if let Some(tex) = &self.live_tex {
                let tex_sz = tex.size_vec2();
                let scale = (rect.width() / tex_sz.x).min(rect.height() / tex_sz.y);
                let draw_sz = tex_sz * scale;
                let draw_rect = Rect::from_center_size(rect.center(), draw_sz);
                painter.image(tex.id(), draw_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);

                // Direct Tap / Drag-Swipe Forwarding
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
                                let dist = (((x2 - x1).pow(2) + (y2 - y1).pow(2)) as f32).sqrt();
                                if dist > 24.0 {
                                    let dur = t0.elapsed().as_millis().clamp(60, 1200) as u32;
                                    self.spawn_post(format!("/api/v1/instances/{}/swipe", inst.config.id), Some(json!({ "x1": x1, "y1": y1, "x2": x2, "y2": y2, "duration_ms": dur })), "Swipe sent".into());
                                }
                            }
                        }
                        if resp.clicked() {
                            if let Some(pos) = resp.interact_pointer_pos() {
                                let nx = ((pos.x - draw_rect.left()) / draw_rect.width()).clamp(0.0, 1.0);
                                let ny = ((pos.y - draw_rect.top()) / draw_rect.height()).clamp(0.0, 1.0);
                                let ep = if self.sync_all { "/api/v1/instances/sync/touch".into() } else { format!("/api/v1/instances/{}/touch", inst.config.id) };
                                self.spawn_post(ep, Some(json!({ "pointer_id": 0, "x": (nx * w) as i32, "y": (ny * h) as i32, "action": "tap" })), "Tap sent".into());
                            }
                        }
                    }
                }

                // NoxPlayer-Style Visual Drag-and-Drop Keymap Overlay
                if self.keymap_mode || self.overlay_opacity > 0.05 {
                    let alpha = if self.keymap_mode { 220 } else { (self.overlay_opacity * 120.0) as u8 };
                    for (idx, pin) in self.pins.iter_mut().enumerate() {
                        let center = Pos2::new(
                            draw_rect.left() + pin.x * draw_rect.width(),
                            draw_rect.top() + pin.y * draw_rect.height(),
                        );
                        let radius = if pin.is_dpad { 40.0 } else { 20.0 };
                        let fill = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), alpha / 3);
                        let stroke_c = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), alpha);
                        painter.circle(center, radius, fill, Stroke::new(2.0, stroke_c));
                        painter.text(center, egui::Align2::CENTER_CENTER, &pin.label, egui::FontId::monospace(12.0), Color32::WHITE);

                        if self.keymap_mode {
                            let pin_rect = Rect::from_center_size(center, Vec2::splat(radius * 2.0));
                            let pin_resp = ui.interact(pin_rect, egui::Id::new(("pin", idx)), Sense::drag());
                            if pin_resp.dragged() {
                                if let Some(ptr) = ui.ctx().pointer_interact_pos() {
                                    pin.x = ((ptr.x - draw_rect.left()) / draw_rect.width()).clamp(0.04, 0.96);
                                    pin.y = ((ptr.y - draw_rect.top()) / draw_rect.height()).clamp(0.04, 0.96);
                                    self.dragging_pin = Some(idx);
                                }
                            }
                        }
                    }
                }
            } else {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    if online { "Streaming live Android 14 GPU frame…" } else { "Launch an Android instance in Devices to view live screen" },
                    egui::FontId::proportional(14.0),
                    p.muted,
                );
            }

            ui.add_space(10.0);

            // Right Palette: Keymapping Editor / Quick Controls
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(244.0);
                    ui.label(RichText::new(if self.keymap_mode { "KEYMAPPING EDITOR" } else { "GAMING CONTROLS" }).size(11.0).strong().color(p.muted));
                    ui.add_space(6.0);
                    if self.keymap_mode {
                        ui.label(RichText::new("Drag pins directly over the game screen.").size(11.5).color(p.muted));
                        ui.add(egui::Slider::new(&mut self.overlay_opacity, 0.0..=1.0).text("Opacity"));
                        ui.horizontal(|ui| {
                            if ui.button("+ Tap").clicked() {
                                self.pins.push(KeyPin { label: "F".into(), is_dpad: false, x: 0.5, y: 0.5 });
                            }
                            if ui.button("+ D-Pad").clicked() {
                                self.pins.push(KeyPin { label: "WASD".into(), is_dpad: true, x: 0.2, y: 0.7 });
                            }
                        });
                        ui.add_space(6.0);
                        let mut remove_idx = None;
                        for (idx, pin) in self.pins.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut pin.label).desired_width(64.0));
                                ui.label(RichText::new(format!("{:.0}%, {:.0}%", pin.x * 100.0, pin.y * 100.0)).monospace().size(11.0).color(p.muted));
                                if ui.small_button("×").clicked() {
                                    remove_idx = Some(idx);
                                }
                            });
                        }
                        if let Some(i) = remove_idx {
                            self.pins.remove(i);
                        }
                        ui.add_space(8.0);
                        if ui.add(egui::Button::new(RichText::new("Save Keymap Profile").color(p.accent_fg).strong()).fill(p.accent)).clicked() {
                            let bindings: Vec<Value> = self.pins.iter().map(|kp| json!({ "key": kp.label, "action": { "Tap": { "x": kp.x, "y": kp.y } } })).collect();
                            self.spawn_post("/api/v1/keymaps".into(), Some(json!({ "name": "Gaming Profile", "package_name": null, "bindings": bindings })), "Keymap saved to daemon".into());
                            self.keymap_mode = false;
                        }
                    } else if let Some(inst) = active {
                        setting_card(ui, p, "Display", &format!("{}×{} @ {} FPS", inst.config.display.width, inst.config.display.height, inst.config.display.fps_limit), |_| {});
                        setting_card(ui, p, "Renderer", &format!("{:?} (GPU HW)", inst.config.graphics), |_| {});
                        if ui.add_sized([220.0, 30.0], egui::Button::new("Open Visual Keymap Editor")).clicked() {
                            self.keymap_mode = true;
                        }
                        if ui.add_sized([220.0, 30.0], egui::Button::new("Volume Up")).clicked() {
                            self.spawn_post(format!("/api/v1/instances/{}/key", inst.config.id), Some(json!({ "keycode": 24 })), "Volume Up".into());
                        }
                        if ui.add_sized([220.0, 30.0], egui::Button::new("Volume Down")).clicked() {
                            self.spawn_post(format!("/api/v1/instances/{}/key", inst.config.id), Some(json!({ "keycode": 25 })), "Volume Down".into());
                        }
                    }
                });
        });
    }

    fn render_library(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        instances: &[InstanceView],
        active: Option<&InstanceView>,
    ) {
        ui.horizontal(|ui| {
            ui.heading("Game & Application Library");
            pill(
                ui,
                &format!("{} Local APKs Ready", self.local_apks.len()),
                p.accent,
                p.accent_soft,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("lib_inst")
                    .selected_text(
                        active
                            .map(|i| i.config.name.as_str())
                            .unwrap_or("No Instance"),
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
                ui.label(RichText::new("Target Instance:").color(p.muted));
            });
        });
        ui.add_space(10.0);

        // Game Library: use ui.columns so cards stack vertically inside each column!
        let avail = ui.available_width();
        let cols = ((avail / 270.0).floor() as usize).clamp(1, 4);

        for chunk in CURATED_GAMES.chunks(cols) {
            ui.columns(cols, |columns| {
                for (ci, (name, pkg, genre, p50, hint)) in chunk.iter().enumerate() {
                    let ui = &mut columns[ci];
                    let apk = self
                        .local_apks
                        .iter()
                        .find(|a| a.name.to_lowercase().contains(&hint.to_lowercase()))
                        .cloned();
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::same(12))
                        .show(ui, |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    pill(ui, p50, p.ok, p.ok_soft);
                                    ui.label(RichText::new(*genre).size(11.0).color(p.muted));
                                });
                                ui.add_space(6.0);
                                ui.label(RichText::new(*name).strong().size(14.0).color(p.text));
                                ui.label(RichText::new(*pkg).monospace().size(10.5).color(p.muted));
                                ui.add_space(10.0);
                                ui.horizontal(|ui| {
                                    let launch_btn = egui::Button::new(
                                        RichText::new("Launch").color(p.accent_fg).strong(),
                                    )
                                    .fill(p.accent);
                                    if ui.add(launch_btn).clicked() {
                                        if let Some(inst) = active {
                                            self.spawn_post(
                                                format!(
                                                    "/api/v1/instances/{}/apps/launch",
                                                    inst.config.id
                                                ),
                                                Some(json!({ "package": pkg })),
                                                format!("Launched {name}"),
                                            );
                                            self.hub = Hub::Viewport;
                                        } else {
                                            self.toast("Launch an Android instance first");
                                        }
                                    }
                                    if let Some(a) = apk {
                                        if ui.button("Install APK").clicked() {
                                            if let Some(inst) = active {
                                                self.toast(format!("Installing {name}…"));
                                                self.spawn_post(
                                                    format!(
                                                        "/api/v1/instances/{}/install-apk",
                                                        inst.config.id
                                                    ),
                                                    Some(json!({ "path": a.path })),
                                                    format!("Installed {name}"),
                                                );
                                            } else {
                                                self.toast("Launch an Android instance first");
                                            }
                                        }
                                    }
                                });
                            });
                        });
                }
            });
            ui.add_space(8.0);
        }
    }

    fn render_multi_wall(&mut self, ui: &mut egui::Ui, p: &Palette, instances: &[InstanceView]) {
        ui.horizontal(|ui| {
            ui.heading("Multi-Instance Orchestrator & Synchronizer");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Sync Tap to All").clicked() {
                    self.spawn_post(
                        "/api/v1/instances/sync/touch".into(),
                        Some(json!({ "pointer_id": 0, "x": 640, "y": 360, "action": "tap" })),
                        "Synced center tap to all running instances".into(),
                    );
                }
                if ui
                    .add(
                        egui::Button::new(
                            RichText::new("Sync HOME to All")
                                .color(p.accent_fg)
                                .strong(),
                        )
                        .fill(p.accent),
                    )
                    .clicked()
                {
                    self.spawn_post(
                        "/api/v1/instances/sync/key".into(),
                        Some(json!({ "keycode": 3 })),
                        "Synced HOME key to all running instances".into(),
                    );
                }
            });
        });
        ui.add_space(10.0);

        for inst in instances {
            let on = Self::is_online(inst.metrics.state);
            setting_card(
                ui,
                p,
                &inst.config.name,
                &format!(
                    "Mode: {:?} · {}C / {}GB · RSS {:.0} MB",
                    inst.config.mode,
                    inst.config.vcpus,
                    inst.config.ram_mb / 1024,
                    inst.metrics.ram_rss_mb
                ),
                |ui| {
                    ui.horizontal(|ui| {
                        for m in ["performance", "balanced", "eco", "afk"] {
                            if ui.small_button(m).clicked() {
                                self.spawn_post(
                                    format!("/api/v1/instances/{}/mode", inst.config.id),
                                    Some(json!({ "mode": m })),
                                    format!("{} switched to {m}", inst.config.name),
                                );
                            }
                        }
                        if on {
                            pill(ui, "ONLINE", p.ok, p.ok_soft);
                        } else {
                            pill(ui, "OFFLINE", p.muted, p.surface_2);
                        }
                    });
                },
            );
        }
    }

    fn render_macros(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.heading("Visual Macro Editor & AFK Automation");
        ui.add_space(8.0);
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Macro Name:");
                    ui.add(egui::TextEdit::singleline(&mut self.macro_name).desired_width(260.0));
                    if ui.button("+ Add Tap").clicked() {
                        self.macro_steps.push(("Tap".into(), "640, 360".into(), 500));
                    }
                    if ui.button("+ Add Wait").clicked() {
                        self.macro_steps.push(("Wait".into(), "2000 ms".into(), 2000));
                    }
                    if ui.add(egui::Button::new(RichText::new("Save Macro").color(p.accent_fg).strong()).fill(p.accent)).clicked() {
                        let steps: Vec<Value> = self.macro_steps.iter().map(|(_, _, ms)| json!({ "SleepMs": ms })).collect();
                        self.spawn_post("/api/v1/macros".into(), Some(json!({ "id": uuid::Uuid::new_v4(), "name": self.macro_name, "loop_count": 0, "steps": steps })), format!("Saved macro '{}'", self.macro_name));
                    }
                });
                ui.add_space(8.0);
                for (idx, (act, det, ms)) in self.macro_steps.iter().enumerate() {
                    setting_card(ui, p, &format!("Step {}: {act}", idx + 1), det, |ui| {
                        pill(ui, &format!("{ms} ms"), p.accent, p.accent_soft);
                    });
                }
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_monitor(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        host: &Option<Value>,
        total_vm_ram: f64,
        daemon_rss: f64,
        running_count: usize,
        active: Option<&InstanceView>,
    ) {
        ui.heading("Performance Monitor & GPU Verification");
        ui.add_space(8.0);
        let avail_gb = host
            .as_ref()
            .and_then(|h| h.pointer("/host/available_ram_mb"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            / 1024.0;
        let total_gb = host
            .as_ref()
            .and_then(|h| h.pointer("/host/total_ram_mb"))
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            / 1024.0;
        let cap = host
            .as_ref()
            .and_then(|h| h.pointer("/capacity_estimate/multi_instance_2gb"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);

        ui.columns(4, |cols| {
            kpi_box(
                &mut cols[0],
                p,
                "DAEMON RSS",
                &format!("{daemon_rss:.1} MB"),
                "Native Rust service",
            );
            kpi_box(
                &mut cols[1],
                p,
                "ANDROID VM RSS",
                &format!("{total_vm_ram:.0} MB"),
                &format!("{running_count} active"),
            );
            kpi_box(
                &mut cols[2],
                p,
                "HOST RAM FREE",
                &format!("{avail_gb:.1} GB"),
                &format!("of {total_gb:.1} GB"),
            );
            kpi_box(
                &mut cols[3],
                p,
                "2 GB CAPACITY",
                &format!("{cap}×"),
                "Safe multi-instance ceiling",
            );
        });
        ui.add_space(12.0);

        // Live GPU-drawn Memory Sparkline
        egui::Frame::new()
            .fill(p.surface)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("LIVE ANDROID VM MEMORY TELEMETRY (MB)")
                        .size(11.0)
                        .strong()
                        .color(p.muted),
                );
                ui.add_space(6.0);
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 96.0), Sense::hover());
                let painter = ui.painter_at(rect);
                painter.rect_filled(rect, CornerRadius::same(6), p.surface_2);
                if self.ram_history.len() > 1 {
                    let max_v = self.ram_history.iter().copied().fold(1024.0f32, f32::max);
                    let pts: Vec<Pos2> = self
                        .ram_history
                        .iter()
                        .enumerate()
                        .map(|(i, &v)| {
                            let x = rect.left()
                                + 8.0
                                + (i as f32 / (self.ram_history.len() - 1) as f32)
                                    * (rect.width() - 16.0);
                            let y = rect.bottom() - 8.0 - (v / max_v) * (rect.height() - 16.0);
                            Pos2::new(x, y)
                        })
                        .collect();
                    painter.add(egui::Shape::line(pts, Stroke::new(2.2, p.accent)));
                }
            });

        ui.add_space(10.0);
        if let Some(inst) = active {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Verify Live Guest Vulkan (cmd gpu vkjson)")
                            .color(p.accent_fg)
                            .strong(),
                    )
                    .fill(p.accent),
                )
                .clicked()
            {
                let res = self
                    .client
                    .get_json(&format!("/api/v1/instances/{}/vulkan", inst.config.id));
                match res {
                    Ok(v) => {
                        self.vulkan_proof = Some(v);
                        self.toast("Verified live guest Vulkan GPU");
                    }
                    Err(e) => self.toast(format!("Vulkan check failed: {e}")),
                }
            }
        }
        if let Some(v) = &self.vulkan_proof {
            ui.add_space(6.0);
            ui.label(
                RichText::new(serde_json::to_string_pretty(v).unwrap_or_default())
                    .monospace()
                    .size(11.5),
            );
        }
    }

    fn render_aetherlink(
        &mut self,
        ui: &mut egui::Ui,
        p: &Palette,
        link_cfg: &Option<Value>,
        devices: &[Value],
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
            ui.heading("AetherLink Remote Play & Desktop");
            if enabled {
                pill(ui, "ENABLED", p.ok, p.ok_soft);
            } else {
                pill(ui, "DISABLED", p.muted, p.surface_2);
            }
        });
        ui.add_space(8.0);

        setting_card(
            ui,
            p,
            "Allow Remote Control (Emulator Mode)",
            "Stream Android instances to AetherLink on your Samsung Galaxy S22 Ultra",
            |ui| {
                let mut en = enabled;
                let lbl = if enabled { "On" } else { "Off" };
                if ui.checkbox(&mut en, lbl).changed() {
                    self.spawn_post(
                        "/api/v1/link/config".into(),
                        Some(
                            json!({ "enabled": en, "full_desktop_mode_authorized": desktop_auth }),
                        ),
                        if en {
                            "AetherLink enabled".into()
                        } else {
                            "AetherLink disabled".into()
                        },
                    );
                }
            },
        );

        setting_card(
            ui,
            p,
            "Full Windows Desktop Mode (Separate Gate)",
            "Disabled by default. Explicitly authorize full host screen streaming.",
            |ui| {
                let mut da = desktop_auth;
                let lbl = if desktop_auth {
                    "Authorized"
                } else {
                    "Blocked"
                };
                if ui.checkbox(&mut da, lbl).changed() {
                    self.spawn_post(
                        "/api/v1/link/config".into(),
                        Some(json!({ "enabled": true, "full_desktop_mode_authorized": da })),
                        if da {
                            "Full Desktop Mode authorized".into()
                        } else {
                            "Full Desktop Mode revoked".into()
                        },
                    );
                }
            },
        );

        ui.horizontal(|ui| {
            if ui
                .add(
                    egui::Button::new(
                        RichText::new("Generate 6-Digit Pairing Code")
                            .color(p.accent_fg)
                            .strong(),
                    )
                    .fill(p.accent),
                )
                .clicked()
            {
                let _ = self.client.post_json(
                    "/api/v1/link/config",
                    Some(json!({ "enabled": true, "full_desktop_mode_authorized": desktop_auth })),
                );
                match self.client.post_json(
                    "/api/v1/link/pair",
                    Some(json!({ "role": "controller", "desktop_authorized": desktop_auth })),
                ) {
                    Ok(v) => {
                        let code = v
                            .get("code")
                            .and_then(|c| c.as_str())
                            .unwrap_or("")
                            .to_string();
                        self.pairing_code = Some(code.clone());
                        self.toast(format!("Pairing code generated: {code}"));
                    }
                    Err(e) => self.toast(format!("Pair failed: {e}")),
                }
            }
            if ui.button("Preview Authorized Desktop Frame").clicked() {
                let c = self.client.clone();
                let s = self.shared.clone();
                std::thread::spawn(
                    move || match c.fetch_png("/api/v1/link/desktop/screen.png") {
                        Ok(img) => {
                            let mut l = s.lock();
                            l.desktop_frame = Some(img);
                            l.toast =
                                Some(("Captured Windows Desktop frame".into(), Instant::now()));
                        }
                        Err(e) => {
                            s.lock().toast =
                                Some((format!("Desktop capture blocked: {e}"), Instant::now()))
                        }
                    },
                );
            }
        });

        if let Some(code) = &self.pairing_code {
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(p.accent_soft)
                .stroke(Stroke::new(1.0, p.accent))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new(
                                "Enter this 6-digit code in AetherLink on your phone (valid 5 min)",
                            )
                            .color(p.muted),
                        );
                        ui.label(
                            RichText::new(code)
                                .monospace()
                                .strong()
                                .size(30.0)
                                .color(p.accent),
                        );
                    });
                });
        }

        if let Some(tex) = &self.desktop_tex {
            ui.add_space(8.0);
            ui.image((tex.id(), Vec2::new(480.0, 270.0)));
        }

        ui.add_space(10.0);
        ui.label(
            RichText::new(format!("PAIRED DEVICES ({})", devices.len()))
                .size(11.0)
                .strong()
                .color(p.muted),
        );
        for d in devices {
            let id = d.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
            let name = d
                .get("device_name")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown");
            let role = d.get("role").and_then(|v| v.as_str()).unwrap_or("Operator");
            let revoked = d.get("revoked").and_then(|v| v.as_bool()).unwrap_or(false);
            setting_card(
                ui,
                p,
                name,
                &format!("Role: {role} · ID: {}", &id[..id.len().min(8)]),
                |ui| {
                    if revoked {
                        pill(ui, "REVOKED", p.err, p.err_soft);
                    } else if ui
                        .add(
                            egui::Button::new(RichText::new("Revoke").color(p.err))
                                .fill(p.err_soft),
                        )
                        .clicked()
                    {
                        self.spawn_post(
                            format!("/api/v1/link/devices/{id}/revoke"),
                            None,
                            format!("Revoked {name}"),
                        );
                    }
                },
            );
        }
    }
}

fn kpi_box(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str, sub: &str) {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(10.0).strong().color(p.muted));
            ui.label(RichText::new(value).monospace().strong().size(20.0));
            ui.label(RichText::new(sub).size(11.0).color(p.muted));
        });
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
        .with_title("AetherDroid — Native Virtualization & AetherLink Control Center")
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([1000.0, 660.0]);
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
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
