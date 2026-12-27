//! Native modals faithfully following MuMuPlayer & LDPlayer blueprints:
//! 1. Create Device Dialog (Android 14/15, Orientation, Count stepper, 4 Operating Modes, Collapsible Advanced)
//! 2. 9-Category Device Settings Modal (Performance, Display, Sound, Network, Model, Disk, Developer, Shortcuts, Other)
//! 3. Arrange Windows Modal (Grid/Cascade visual preview, per-row stepper, batch interval, monitor picker)
//! 4. Global Application Settings Modal (General, Appearance, Remote & Privacy, Diagnostics & About)

use crate::client::InstanceView;
use crate::icons::{paint_icon, Icon};
use crate::theme::{AccentChoice, Density, Palette, ThemeMode};
use crate::widgets::{accent_btn, danger_btn, secondary_btn, segment_btn, setting_row};
use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use serde_json::{json, Value};

#[derive(Debug, Clone)]
pub struct CreateDeviceState {
    pub open: bool,
    pub name: String,
    pub android_version: String, // "Android 14" | "Android 15"
    pub landscape: bool,
    pub count: u32,
    pub mode: String, // "performance" | "balanced" | "eco" | "afk"
    pub show_advanced: bool,
    pub vcpus: u32,
    pub ram_gb: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub fps_limit: u32,
    pub graphics: String,
    pub disk_gb: u32,
    pub small_disk: bool,
    pub root_enabled: bool,
}

impl Default for CreateDeviceState {
    fn default() -> Self {
        Self {
            open: false,
            name: "Android-Device".into(),
            android_version: "Android 14".into(),
            landscape: true,
            count: 1,
            mode: "balanced".into(),
            show_advanced: false,
            vcpus: 4,
            ram_gb: 4,
            width: 1280,
            height: 720,
            dpi: 240,
            fps_limit: 60,
            graphics: "auto".into(),
            disk_gb: 16,
            small_disk: true,
            root_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceTab {
    Performance,
    Display,
    Sound,
    Network,
    Model,
    Disk,
    Developer,
    Shortcuts,
    Other,
}

impl DeviceTab {
    pub const ALL: [(DeviceTab, &'static str, Icon); 9] = [
        (DeviceTab::Performance, "Performance", Icon::Cpu),
        (DeviceTab::Display, "Display", Icon::Monitor),
        (DeviceTab::Sound, "Sound", Icon::Volume),
        (DeviceTab::Network, "Network", Icon::Network),
        (DeviceTab::Model, "Model", Icon::Devices),
        (DeviceTab::Disk, "Disk", Icon::Disk),
        (DeviceTab::Developer, "Developer", Icon::Code),
        (DeviceTab::Shortcuts, "Shortcuts", Icon::Keyboard),
        (DeviceTab::Other, "Other", Icon::Sliders),
    ];
}

#[derive(Debug, Clone)]
pub struct DeviceSettingsState {
    pub open: bool,
    pub id: String,
    pub name: String,
    pub tab: DeviceTab,
    // Performance
    pub graphics: String,
    pub gpu_selection: String,
    pub mode: String,
    pub vcpus: u32,
    pub ram_gb: u32,
    pub bg_fps: u32,
    pub memory_opt: bool,
    pub shader_cache: bool,
    // Display
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub fps_limit: u32,
    pub vsync: bool,
    pub auto_rotate: bool,
    pub headless: bool,
    // Sound
    pub audio_enabled: bool,
    pub mic_enabled: bool,
    pub bg_mute: bool,
    pub volume: u32,
    // Network
    pub net_mode: String,
    pub proxy_url: String,
    // Model
    pub profile_preset: String,
    pub manufacturer: String,
    pub model: String,
    // Disk
    pub disk_gb: u32,
    pub small_disk: bool,
    // Developer
    pub adb_port: u16,
    pub root_enabled: bool,
    // Other
    pub clipboard_sync: bool,
    pub auto_recover: bool,
}

impl DeviceSettingsState {
    pub fn from_instance(inst: &InstanceView) -> Self {
        let mode = format!("{:?}", inst.config.mode).to_lowercase();
        let graphics = format!("{:?}", inst.config.graphics).to_lowercase();
        let w = inst.config.display.width;
        let h = inst.config.display.height;
        Self {
            open: true,
            id: inst.config.id.to_string(),
            name: inst.config.name.clone(),
            tab: DeviceTab::Performance,
            graphics,
            gpu_selection: "Auto-select optimal".into(),
            mode,
            vcpus: inst.config.vcpus,
            ram_gb: (inst.config.ram_mb / 1024).max(1),
            bg_fps: 15,
            memory_opt: true,
            shader_cache: true,
            width: w,
            height: h,
            dpi: inst.config.display.dpi,
            fps_limit: inst.config.display.fps_limit,
            vsync: true,
            auto_rotate: true,
            headless: inst.config.display.headless,
            audio_enabled: inst.config.audio_enabled,
            mic_enabled: false,
            bg_mute: true,
            volume: 80,
            net_mode: "NAT (Isolated)".into(),
            proxy_url: String::new(),
            profile_preset: "Custom".into(),
            manufacturer: inst.config.device.manufacturer.clone(),
            model: inst.config.device.model.clone(),
            disk_gb: inst.config.disk_size_gb,
            small_disk: true,
            adb_port: inst.config.network.adb_host_port,
            root_enabled: inst.config.root_enabled,
            clipboard_sync: true,
            auto_recover: true,
        }
    }

    pub fn restore_defaults(&mut self) {
        self.graphics = "auto".into();
        self.gpu_selection = "Auto-select optimal".into();
        self.mode = "balanced".into();
        self.vcpus = 4;
        self.ram_gb = 4;
        self.bg_fps = 15;
        self.memory_opt = true;
        self.shader_cache = true;
        self.width = 1280;
        self.height = 720;
        self.dpi = 240;
        self.fps_limit = 60;
        self.vsync = true;
        self.audio_enabled = true;
        self.bg_mute = true;
        self.root_enabled = false;
        self.disk_gb = 16;
    }
}

#[derive(Debug, Clone)]
pub struct ArrangeWindowsState {
    pub open: bool,
    pub cascade: bool,
    pub per_row: u32,
    pub batch_interval_secs: u64,
    pub auto_resize: bool,
    pub keep_in_bounds: bool,
    pub monitor_idx: usize,
}

impl Default for ArrangeWindowsState {
    fn default() -> Self {
        Self {
            open: false,
            cascade: false,
            per_row: 3,
            batch_interval_secs: 5,
            auto_resize: true,
            keep_in_bounds: true,
            monitor_idx: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalTab {
    General,
    Appearance,
    Remote,
    Diagnostics,
}

#[derive(Debug, Clone)]
pub struct GlobalPrefs {
    pub launch_on_startup: bool,
    pub close_to_tray: bool,
    pub keep_daemon_running: bool,
    pub default_android: String,
    pub default_mode: String,
    pub theme: ThemeMode,
    pub accent: AccentChoice,
    pub density: Density,
    pub font_scale: f32,
    pub reduced_motion: bool,
    pub batch_interval_secs: u64,
}

impl Default for GlobalPrefs {
    fn default() -> Self {
        Self {
            launch_on_startup: false,
            close_to_tray: true,
            keep_daemon_running: false,
            default_android: "Android 14".into(),
            default_mode: "balanced".into(),
            theme: ThemeMode::Dark,
            accent: AccentChoice::AetherBlue,
            density: Density::Compact,
            font_scale: 1.0,
            reduced_motion: false,
            batch_interval_secs: 5,
        }
    }
}

pub enum ModalAction {
    None,
    CreateDevices(CreateDeviceState),
    SaveDeviceSettings(DeviceSettingsState),
    TrimMemory(String),
    ApplyArrange(ArrangeWindowsState),
    RunWhpxTest,
}

pub fn create_payload_json(st: &CreateDeviceState, name: String) -> Value {
    let (w, h) = if st.landscape {
        (st.width.max(st.height), st.width.min(st.height))
    } else {
        (st.width.min(st.height), st.width.max(st.height))
    };
    let image_id = match st.android_version.as_str() {
        "Android 15" => "google-15-arm64",
        _ => "aosp-14-x86_64",
    };
    json!({
        "name": name,
        "image_id": image_id,
        "mode": st.mode,
        "vcpus": st.vcpus,
        "ram_mb": st.ram_gb * 1024,
        "disk_size_gb": st.disk_gb,
        "width": w,
        "height": h,
        "dpi": st.dpi,
        "fps_limit": st.fps_limit,
        "graphics": st.graphics,
        "headless": st.mode == "afk",
    })
}

pub fn update_config_json(st: &DeviceSettingsState) -> Value {
    json!({
        "name": st.name,
        "vcpus": st.vcpus,
        "ram_mb": st.ram_gb * 1024,
        "disk_size_gb": st.disk_gb,
        "graphics": st.graphics,
        "audio_enabled": st.audio_enabled,
        "root_enabled": st.root_enabled,
        "width": st.width,
        "height": st.height,
        "dpi": st.dpi,
        "fps_limit": st.fps_limit,
        "headless": st.headless,
        "manufacturer": st.manufacturer,
        "model": st.model,
    })
}

/// 1. MuMuPlayer-Inspired Create Device Modal (`media_1798391168098_a6f8f411.png`)
pub fn show_create_device_modal(
    ctx: &egui::Context,
    st: &mut CreateDeviceState,
    p: &Palette,
    host_cores: u32,
    host_ram_gb: u32,
) -> ModalAction {
    if !st.open {
        return ModalAction::None;
    }
    let mut action = ModalAction::None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Modal::new(egui::Id::new("create_device_modal")).show(ctx, |ui| {
        ui.set_width(470.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Create device").strong().size(17.0).color(p.text));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("X").clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(10.0);

        // Android version row (Android 14 AOSP + Android 15 Google APIs with ARM64 translation)
        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(136.0, 28.0), |ui| {
                ui.label(RichText::new("Android version").size(13.5).color(p.text_sec));
            });
            if segment_btn(ui, p, "Android 14", st.android_version == "Android 14").clicked() {
                st.android_version = "Android 14".into();
            }
            if segment_btn(
                ui,
                p,
                "Android 15 (ARM64)",
                st.android_version == "Android 15",
            )
            .clicked()
            {
                st.android_version = "Android 15".into();
            }
        });
        ui.add_space(8.0);

        // Orientation row
        ui.horizontal(|ui| {
            ui.allocate_ui(Vec2::new(136.0, 28.0), |ui| {
                ui.label(RichText::new("Orientation").size(13.5).color(p.text_sec));
            });
            if segment_btn(ui, p, "Landscape", st.landscape).clicked() {
                st.landscape = true;
            }
            if segment_btn(ui, p, "Portrait", !st.landscape).clicked() {
                st.landscape = false;
            }
        });
        ui.add_space(8.0);

        // Number of devices stepper
        ui.horizontal(|ui| {
            ui.label(RichText::new("Number of devices").size(13.5).color(p.text_sec));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_btn(ui, p, None, "+").clicked() && st.count < 8 {
                    st.count += 1;
                }
                ui.add_space(8.0);
                ui.label(RichText::new(st.count.to_string()).strong().size(14.0));
                ui.add_space(8.0);
                if secondary_btn(ui, p, None, "-").clicked() && st.count > 1 {
                    st.count -= 1;
                }
            });
        });
        ui.add_space(12.0);

        // Operating mode radios
        ui.label(RichText::new("Operating mode").size(13.5).color(p.text_sec));
        ui.add_space(6.0);
        for (val, title, desc, def_c, def_r, def_fps) in [
            ("performance", "Performance", "high FPS gaming", 4u32, 4u32, 120u32),
            ("balanced", "Balanced", "recommended for general use", 4, 4, 60),
            ("eco", "Power saving", "lower resource consumption", 2, 2, 30),
            ("afk", "AFK", "unattended background operation", 2, 2, 15),
        ] {
            let selected = st.mode == val;
            let resp = ui.horizontal(|ui| {
                if ui.radio(selected, "").clicked() {
                    st.mode = val.into();
                    st.vcpus = def_c.min(host_cores.max(2));
                    st.ram_gb = def_r.min((host_ram_gb / 4).max(2));
                    st.fps_limit = def_fps;
                }
                ui.label(RichText::new(title).strong().size(13.5).color(p.text));
                ui.label(RichText::new(format!("— {desc}")).size(13.0).color(p.muted));
            });
            if resp.response.clicked() {
                st.mode = val.into();
            }
            ui.add_space(3.0);
        }

        ui.add_space(8.0);
        // Collapsible Advanced options
        let adv_lbl = if st.show_advanced {
            "Advanced options ^"
        } else {
            "Advanced options v"
        };
        if ui
            .add(egui::Button::new(RichText::new(adv_lbl).color(p.accent).size(13.0)).frame(false))
            .clicked()
        {
            st.show_advanced = !st.show_advanced;
        }

        if st.show_advanced {
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(p.bg)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Device name");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(egui::TextEdit::singleline(&mut st.name).desired_width(220.0));
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("CPU cores");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(egui::Slider::new(&mut st.vcpus, 1..=host_cores.clamp(2, 16)));
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Memory (GB)");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(egui::Slider::new(&mut st.ram_gb, 2..=12));
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("FPS limit");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            for f in [15u32, 30, 60, 120] {
                                if ui.selectable_label(st.fps_limit == f, format!("{f}")).clicked()
                                {
                                    st.fps_limit = f;
                                }
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Disk allocation");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.checkbox(&mut st.small_disk, "Small disk (CoW)");
                            ui.add(egui::DragValue::new(&mut st.disk_gb).range(4..=128).suffix(" GB"));
                        });
                    });
                    ui.checkbox(&mut st.root_enabled, "Enable root access (disabled by default)");
                });
        }

        ui.add_space(8.0);
        let est_gb = st.count as f32 * if st.small_disk { 0.45 } else { st.disk_gb as f32 };
        ui.label(
            RichText::new(format!(
                "Recommended for host ({host_cores} threads, {host_ram_gb} GB RAM) · Est. storage: ~{est_gb:.1} GB CoW"
            ))
            .size(11.5)
            .color(p.muted),
        );

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let lbl = if st.count > 1 {
                    format!("Create {} devices", st.count)
                } else {
                    "Create device".into()
                };
                if accent_btn(ui, p, None, &lbl).clicked() {
                    action = ModalAction::CreateDevices(st.clone());
                    close = true;
                }
                if secondary_btn(ui, p, None, "Cancel").clicked() {
                    close = true;
                }
            });
        });
    });

    if close {
        st.open = false;
    }
    action
}

/// 2. MuMuPlayer/LDPlayer-Inspired 9-Category Device Settings Modal (`media_1798391172749_50b70a4e.png`)
pub fn show_device_settings_modal(
    ctx: &egui::Context,
    st: &mut DeviceSettingsState,
    p: &Palette,
) -> ModalAction {
    if !st.open {
        return ModalAction::None;
    }
    let mut action = ModalAction::None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Modal::new(egui::Id::new("device_settings_modal")).show(ctx, |ui| {
        ui.set_width(690.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Device settings — {}", st.name))
                    .strong()
                    .size(16.5)
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("X").clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(8.0);

        ui.horizontal_top(|ui| {
            // Left 9-category navigation rail
            ui.vertical(|ui| {
                ui.set_width(142.0);
                for (tab, label, icon) in DeviceTab::ALL {
                    let active = st.tab == tab;
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(138.0, 34.0), Sense::click());
                    if active || resp.hovered() {
                        ui.painter().rect_filled(
                            rect,
                            CornerRadius::same(6),
                            if active { p.surface_hover } else { p.surface },
                        );
                    }
                    let fg = if active { p.accent } else { p.muted };
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(
                            Pos2::new(rect.left() + 18.0, rect.center().y),
                            Vec2::splat(15.0),
                        ),
                        icon,
                        fg,
                    );
                    ui.painter().text(
                        Pos2::new(rect.left() + 34.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        label,
                        egui::FontId::proportional(13.0),
                        if active { p.text } else { p.text_sec },
                    );
                    if resp.clicked() {
                        st.tab = tab;
                    }
                    ui.add_space(2.0);
                }
            });

            // Fixed-height vertical divider (tall enough to avoid clipping any tab!)
            let (div_rect, _) = ui.allocate_exact_size(Vec2::new(1.0, 416.0), Sense::hover());
            ui.painter()
                .rect_filled(div_rect, CornerRadius::ZERO, p.border);
            ui.add_space(10.0);

            // Right category panel
            ui.vertical(|ui| {
                ui.set_width(512.0);
                egui::ScrollArea::vertical()
                    .max_height(424.0)
                    .show(ui, |ui| {
                        let heading = DeviceTab::ALL
                            .iter()
                            .find(|(t, _, _)| *t == st.tab)
                            .map(|(_, l, _)| *l)
                            .unwrap_or("Settings");
                        ui.label(RichText::new(heading).strong().size(17.0).color(p.text));
                        ui.add_space(10.0);

                        match st.tab {
                            DeviceTab::Performance => {
                                setting_row(ui, p, "Graphics renderer", |ui| {
                                    egui::ComboBox::from_id_salt("ds_gfx")
                                        .selected_text(match st.graphics.as_str() {
                                            "vulkan" => "Vulkan",
                                            "direct3d11" => "Direct3D 11",
                                            "opengles" => "OpenGL ES",
                                            "swiftshader" => "Software (SwiftShader)",
                                            _ => "Automatic",
                                        })
                                        .show_ui(ui, |ui| {
                                            for (v, l) in [
                                                ("auto", "Automatic"),
                                                ("vulkan", "Vulkan"),
                                                ("direct3d11", "Direct3D 11"),
                                                ("opengles", "OpenGL ES"),
                                                ("swiftshader", "Software (SwiftShader)"),
                                            ] {
                                                ui.selectable_value(&mut st.graphics, v.into(), l);
                                            }
                                        });
                                });
                                setting_row(ui, p, "GPU selection", |ui| {
                                    egui::ComboBox::from_id_salt("ds_gpu")
                                        .selected_text(&st.gpu_selection)
                                        .show_ui(ui, |ui| {
                                            for g in [
                                                "Auto-select optimal",
                                                "Discrete GPU",
                                                "Integrated GPU",
                                            ] {
                                                ui.selectable_value(
                                                    &mut st.gpu_selection,
                                                    g.into(),
                                                    g,
                                                );
                                            }
                                        });
                                });
                                setting_row(ui, p, "Performance preset", |ui| {
                                    egui::ComboBox::from_id_salt("ds_mode")
                                        .selected_text(match st.mode.as_str() {
                                            "performance" => "Performance",
                                            "eco" => "Power saving",
                                            "afk" => "AFK",
                                            _ => "Balanced",
                                        })
                                        .show_ui(ui, |ui| {
                                            for (v, l) in [
                                                ("performance", "Performance"),
                                                ("balanced", "Balanced"),
                                                ("eco", "Power saving"),
                                                ("afk", "AFK"),
                                            ] {
                                                ui.selectable_value(&mut st.mode, v.into(), l);
                                            }
                                        });
                                });
                                setting_row(ui, p, "CPU allocation", |ui| {
                                    egui::ComboBox::from_id_salt("ds_cpu")
                                        .selected_text(format!("{} cores", st.vcpus))
                                        .show_ui(ui, |ui| {
                                            for c in [1u32, 2, 4, 6, 8] {
                                                ui.selectable_value(
                                                    &mut st.vcpus,
                                                    c,
                                                    format!("{c} cores"),
                                                );
                                            }
                                        });
                                });
                                setting_row(ui, p, "Memory allocation", |ui| {
                                    egui::ComboBox::from_id_salt("ds_ram")
                                        .selected_text(format!("{} GB", st.ram_gb))
                                        .show_ui(ui, |ui| {
                                            for r in [2u32, 3, 4, 6, 8, 12] {
                                                ui.selectable_value(
                                                    &mut st.ram_gb,
                                                    r,
                                                    format!("{r} GB"),
                                                );
                                            }
                                        });
                                });
                                setting_row(ui, p, "Background FPS", |ui| {
                                    egui::ComboBox::from_id_salt("ds_bgfps")
                                        .selected_text(format!("{} FPS", st.bg_fps))
                                        .show_ui(ui, |ui| {
                                            for f in [5u32, 10, 15, 30] {
                                                ui.selectable_value(
                                                    &mut st.bg_fps,
                                                    f,
                                                    format!("{f} FPS"),
                                                );
                                            }
                                        });
                                });
                                setting_row(ui, p, "Memory optimization", |ui| {
                                    if secondary_btn(ui, p, None, "Trim now").clicked() {
                                        action = ModalAction::TrimMemory(st.id.clone());
                                    }
                                    ui.checkbox(&mut st.memory_opt, "Enabled");
                                });
                            }
                            DeviceTab::Display => {
                                setting_row(ui, p, "Resolution preset", |ui| {
                                    for (lbl, w, h, dpi) in [
                                        ("720p", 1280u32, 720u32, 240u32),
                                        ("1080p", 1920, 1080, 320),
                                        ("Phone", 720, 1280, 280),
                                    ] {
                                        if ui
                                            .selectable_label(st.width == w && st.height == h, lbl)
                                            .clicked()
                                        {
                                            st.width = w;
                                            st.height = h;
                                            st.dpi = dpi;
                                        }
                                    }
                                });
                                setting_row(ui, p, "Custom resolution", |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut st.height)
                                            .range(480..=2160)
                                            .prefix("H "),
                                    );
                                    ui.add(
                                        egui::DragValue::new(&mut st.width)
                                            .range(480..=3840)
                                            .prefix("W "),
                                    );
                                });
                                setting_row(ui, p, "DPI", |ui| {
                                    ui.add(egui::DragValue::new(&mut st.dpi).range(120..=640));
                                });
                                setting_row(ui, p, "Maximum FPS", |ui| {
                                    for f in [30u32, 60, 90, 120] {
                                        if ui
                                            .selectable_label(st.fps_limit == f, format!("{f}"))
                                            .clicked()
                                        {
                                            st.fps_limit = f;
                                        }
                                    }
                                });
                                setting_row(ui, p, "VSync & Rotation", |ui| {
                                    ui.checkbox(&mut st.auto_rotate, "Auto-rotate");
                                    ui.checkbox(&mut st.vsync, "VSync");
                                });
                                setting_row(ui, p, "Headless AFK mode", |ui| {
                                    ui.checkbox(&mut st.headless, "Run without OS window");
                                });
                            }
                            DeviceTab::Sound => {
                                setting_row(ui, p, "Audio output", |ui| {
                                    ui.checkbox(&mut st.audio_enabled, "Enabled");
                                });
                                setting_row(ui, p, "Microphone input", |ui| {
                                    ui.checkbox(&mut st.mic_enabled, "Pass through host mic");
                                });
                                setting_row(ui, p, "Mute when minimized", |ui| {
                                    ui.checkbox(&mut st.bg_mute, "Background mute");
                                });
                                setting_row(ui, p, "Volume", |ui| {
                                    ui.add(egui::Slider::new(&mut st.volume, 0..=100).suffix("%"));
                                });
                            }
                            DeviceTab::Network => {
                                setting_row(ui, p, "Network mode", |ui| {
                                    egui::ComboBox::from_id_salt("ds_net")
                                        .selected_text(&st.net_mode)
                                        .show_ui(ui, |ui| {
                                            for m in ["NAT (Isolated)", "Bridged (Host LAN)"] {
                                                ui.selectable_value(&mut st.net_mode, m.into(), m);
                                            }
                                        });
                                });
                                setting_row(ui, p, "HTTP Proxy (optional)", |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut st.proxy_url)
                                            .hint_text("http://127.0.0.1:8080")
                                            .desired_width(220.0),
                                    );
                                });
                            }
                            DeviceTab::Model => {
                                setting_row(ui, p, "Device profile preset", |ui| {
                                    for (lbl, mfg, mdl) in [
                                        ("Pixel 8 Pro", "Google", "Pixel 8 Pro"),
                                        ("Galaxy S24", "Samsung", "SM-S928B"),
                                        ("ROG Phone 8", "ASUS", "AI2401"),
                                    ] {
                                        if ui.selectable_label(st.model == mdl, lbl).clicked() {
                                            st.profile_preset = lbl.into();
                                            st.manufacturer = mfg.into();
                                            st.model = mdl.into();
                                        }
                                    }
                                });
                                setting_row(ui, p, "Manufacturer", |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut st.manufacturer)
                                            .desired_width(210.0),
                                    );
                                });
                                setting_row(ui, p, "Model", |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut st.model)
                                            .desired_width(210.0),
                                    );
                                });
                            }
                            DeviceTab::Disk => {
                                setting_row(ui, p, "Disk capacity", |ui| {
                                    ui.add(
                                        egui::Slider::new(&mut st.disk_gb, 4..=128).suffix(" GB"),
                                    );
                                });
                                setting_row(ui, p, "Small disk mode", |ui| {
                                    ui.checkbox(
                                        &mut st.small_disk,
                                        "Dynamic CoW overlay (shared base image)",
                                    );
                                });
                            }
                            DeviceTab::Developer => {
                                setting_row(ui, p, "ADB loopback endpoint", |ui| {
                                    ui.label(
                                        RichText::new(format!("127.0.0.1:{}", st.adb_port))
                                            .monospace()
                                            .color(p.text_sec),
                                    );
                                });
                                setting_row(ui, p, "Root access", |ui| {
                                    ui.checkbox(
                                        &mut st.root_enabled,
                                        "Allow su (disabled by default)",
                                    );
                                });
                            }
                            DeviceTab::Shortcuts => {
                                for (act, key) in [
                                    ("Screenshot", "F9"),
                                    ("Fullscreen toggle", "F11"),
                                    ("Android Back", "Esc"),
                                    ("Android Home", "Ctrl + H"),
                                    ("Keymapping overlay", "Ctrl + K"),
                                    ("Hide / show toolbar", "Ctrl + T"),
                                ] {
                                    setting_row(ui, p, act, |ui| {
                                        ui.label(RichText::new(key).monospace().color(p.accent));
                                    });
                                }
                            }
                            DeviceTab::Other => {
                                setting_row(ui, p, "Device name", |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut st.name)
                                            .desired_width(220.0),
                                    );
                                });
                                setting_row(ui, p, "Clipboard sync", |ui| {
                                    ui.checkbox(
                                        &mut st.clipboard_sync,
                                        "Sync Windows and Android clipboard",
                                    );
                                });
                                setting_row(ui, p, "Auto-recovery", |ui| {
                                    ui.checkbox(
                                        &mut st.auto_recover,
                                        "Automatically restart on crash",
                                    );
                                });
                            }
                        }

                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Some changes may require restarting the device.")
                                .size(12.0)
                                .color(p.muted),
                        );
                    });
            });
        });

        ui.add_space(10.0);
        ui.separator();
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if secondary_btn(ui, p, None, "Restore defaults").clicked() {
                st.restore_defaults();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if accent_btn(ui, p, None, "Save settings").clicked() {
                    action = ModalAction::SaveDeviceSettings(st.clone());
                    close = true;
                }
                if secondary_btn(ui, p, None, "Cancel").clicked() {
                    close = true;
                }
            });
        });
    });

    if close {
        st.open = false;
    }
    action
}

/// 3. LDPlayer-Inspired Arrange Windows Modal (`media_1798391198834_c8097f48.png`)
pub fn show_arrange_windows_modal(
    ctx: &egui::Context,
    st: &mut ArrangeWindowsState,
    monitors: &[String],
    p: &Palette,
) -> ModalAction {
    if !st.open {
        return ModalAction::None;
    }
    let mut action = ModalAction::None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Modal::new(egui::Id::new("arrange_windows_modal")).show(ctx, |ui| {
        ui.set_width(450.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Arrange windows")
                    .strong()
                    .size(16.5)
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("X").clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            if segment_btn(ui, p, "Grid", !st.cascade).clicked() {
                st.cascade = false;
            }
            if segment_btn(ui, p, "Cascade", st.cascade).clicked() {
                st.cascade = true;
            }
        });
        ui.add_space(10.0);

        // Interactive visual layout preview box
        let (preview_rect, _) = ui.allocate_exact_size(Vec2::new(426.0, 178.0), Sense::hover());
        let painter = ui.painter_at(preview_rect);
        painter.rect_filled(preview_rect, CornerRadius::same(8), p.bg);
        painter.rect_stroke(
            preview_rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.border),
            egui::StrokeKind::Inside,
        );
        let fill = Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 38);
        let stroke = Stroke::new(1.2, p.accent);
        if st.cascade {
            for i in 0..4 {
                let r = Rect::from_min_size(
                    Pos2::new(
                        preview_rect.left() + 20.0 + i as f32 * 38.0,
                        preview_rect.top() + 18.0 + i as f32 * 18.0,
                    ),
                    Vec2::new(190.0, 96.0),
                );
                painter.rect_filled(r, CornerRadius::same(6), fill);
                painter.rect_stroke(r, CornerRadius::same(6), stroke, egui::StrokeKind::Inside);
            }
        } else {
            let cols = st.per_row.clamp(1, 4) as usize;
            let rows = 2usize;
            let pad = 16.0;
            let gap = 8.0;
            let cw = (preview_rect.width() - pad * 2.0 - gap * (cols - 1) as f32) / cols as f32;
            let ch = (preview_rect.height() - pad * 2.0 - gap * (rows - 1) as f32) / rows as f32;
            for r in 0..rows {
                for c in 0..cols {
                    let rect = Rect::from_min_size(
                        Pos2::new(
                            preview_rect.left() + pad + c as f32 * (cw + gap),
                            preview_rect.top() + pad + r as f32 * (ch + gap),
                        ),
                        Vec2::new(cw, ch),
                    );
                    painter.rect_filled(rect, CornerRadius::same(6), fill);
                    painter.rect_stroke(
                        rect,
                        CornerRadius::same(6),
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Windows per row")
                    .size(13.5)
                    .color(p.text_sec),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_sized(
                        [30.0, 28.0],
                        egui::Button::new("+").corner_radius(CornerRadius::same(6)),
                    )
                    .clicked()
                    && st.per_row < 6
                {
                    st.per_row += 1;
                }
                ui.add_space(6.0);
                ui.label(RichText::new(st.per_row.to_string()).strong().size(14.0));
                ui.add_space(6.0);
                if ui
                    .add_sized(
                        [30.0, 28.0],
                        egui::Button::new("-").corner_radius(CornerRadius::same(6)),
                    )
                    .clicked()
                    && st.per_row > 1
                {
                    st.per_row -= 1;
                }
            });
        });
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Batch startup interval")
                    .size(13.5)
                    .color(p.text_sec),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{} seconds", st.batch_interval_secs)).color(p.text),
                );
            });
        });
        ui.spacing_mut().slider_width = 418.0;
        ui.add(egui::Slider::new(&mut st.batch_interval_secs, 0..=30).show_value(false));
        ui.add_space(6.0);

        ui.checkbox(&mut st.auto_resize, "Automatically resize windows");
        ui.checkbox(
            &mut st.keep_in_bounds,
            "Keep windows within screen boundaries",
        );
        ui.add_space(8.0);

        let mon_lbl = monitors
            .get(st.monitor_idx)
            .cloned()
            .unwrap_or_else(|| "Primary monitor".into());
        ui.horizontal(|ui| {
            ui.label(RichText::new("Monitor").size(13.5).color(p.text_sec));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("arr_mon")
                    .selected_text(mon_lbl)
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        for (idx, name) in monitors.iter().enumerate() {
                            ui.selectable_value(&mut st.monitor_idx, idx, name);
                        }
                    });
            });
        });
        ui.add_space(14.0);

        // Full-width Apply arrangement button
        ui.vertical_centered_justified(|ui| {
            if accent_btn(ui, p, None, "Apply arrangement").clicked() {
                action = ModalAction::ApplyArrange(st.clone());
                close = true;
            }
        });
    });

    if close {
        st.open = false;
    }
    action
}

/// 4. Global Application Settings Modal
#[allow(clippy::too_many_arguments)]
pub fn show_global_settings_modal(
    ctx: &egui::Context,
    open: &mut bool,
    tab: &mut GlobalTab,
    prefs: &mut GlobalPrefs,
    audit_logs: &[Value],
    hw_encoder: &str,
    p: &Palette,
) -> ModalAction {
    if !*open {
        return ModalAction::None;
    }
    let mut action = ModalAction::None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Modal::new(egui::Id::new("global_settings_modal")).show(ctx, |ui| {
        ui.set_width(640.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Application settings")
                    .strong()
                    .size(16.5)
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("X").clicked() {
                    close = true;
                }
            });
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(8.0);

        ui.horizontal(|ui| {
            for (t, lbl) in [
                (GlobalTab::General, "General"),
                (GlobalTab::Appearance, "Appearance"),
                (GlobalTab::Remote, "Privacy & Remote"),
                (GlobalTab::Diagnostics, "Diagnostics & About"),
            ] {
                if segment_btn(ui, p, lbl, *tab == t).clicked() {
                    *tab = t;
                }
            }
        });
        ui.add_space(12.0);

        match *tab {
            GlobalTab::General => {
                setting_row(ui, p, "Launch on Windows startup", |ui| {
                    ui.checkbox(&mut prefs.launch_on_startup, "Optional");
                });
                setting_row(ui, p, "Close button behavior", |ui| {
                    ui.checkbox(&mut prefs.close_to_tray, "Minimize to system tray");
                });
                setting_row(ui, p, "When all instances are stopped", |ui| {
                    ui.checkbox(
                        &mut prefs.keep_daemon_running,
                        "Keep background daemon running",
                    );
                });
                setting_row(ui, p, "Default Android version", |ui| {
                    for v in ["Android 14", "Android 15"] {
                        if ui.selectable_label(prefs.default_android == v, v).clicked() {
                            prefs.default_android = v.into();
                        }
                    }
                });
                setting_row(ui, p, "Default operating mode", |ui| {
                    for (v, l) in [
                        ("performance", "Performance"),
                        ("balanced", "Balanced"),
                        ("eco", "Eco"),
                        ("afk", "AFK"),
                    ] {
                        if ui.selectable_label(prefs.default_mode == v, l).clicked() {
                            prefs.default_mode = v.into();
                        }
                    }
                });
                setting_row(ui, p, "Batch startup interval", |ui| {
                    ui.add(egui::Slider::new(&mut prefs.batch_interval_secs, 0..=30).suffix(" s"));
                });
            }
            GlobalTab::Appearance => {
                setting_row(ui, p, "Theme", |ui| {
                    for (m, lbl) in [
                        (ThemeMode::Dark, "Dark"),
                        (ThemeMode::Light, "Light"),
                        (ThemeMode::System, "System"),
                        (ThemeMode::HighContrast, "High Contrast"),
                    ] {
                        if ui.selectable_label(prefs.theme == m, lbl).clicked() {
                            prefs.theme = m;
                        }
                    }
                });
                setting_row(ui, p, "Accent color", |ui| {
                    for a in AccentChoice::ALL {
                        let c = a.color(p.is_light);
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                        ui.painter().circle_filled(r.center(), 9.0, c);
                        if prefs.accent == a {
                            ui.painter()
                                .circle_stroke(r.center(), 11.0, Stroke::new(1.8, p.text));
                        }
                        if resp.on_hover_text(a.label()).clicked() {
                            prefs.accent = a;
                        }
                    }
                });
                setting_row(ui, p, "Interface density", |ui| {
                    if ui
                        .selectable_label(prefs.density == Density::Compact, "Compact")
                        .clicked()
                    {
                        prefs.density = Density::Compact;
                    }
                    if ui
                        .selectable_label(prefs.density == Density::Comfortable, "Comfortable")
                        .clicked()
                    {
                        prefs.density = Density::Comfortable;
                    }
                });
                setting_row(ui, p, "Font scale", |ui| {
                    ui.add(egui::Slider::new(&mut prefs.font_scale, 0.9..=1.3).step_by(0.05));
                });
                setting_row(ui, p, "Reduced motion", |ui| {
                    ui.checkbox(
                        &mut prefs.reduced_motion,
                        "Disable UI transition animations",
                    );
                });
            }
            GlobalTab::Remote => {
                setting_row(ui, p, "Telemetry & ads", |ui| {
                    ui.label(RichText::new("Disabled (Zero telemetry, zero ads)").color(p.online));
                });
                setting_row(ui, p, "Local API binding", |ui| {
                    ui.label(
                        RichText::new("127.0.0.1:17420 (Bearer token required)")
                            .monospace()
                            .color(p.text_sec),
                    );
                });
                setting_row(ui, p, "Hardware video encoder", |ui| {
                    ui.label(RichText::new(hw_encoder).monospace().color(p.accent));
                });
            }
            GlobalTab::Diagnostics => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(
                            "AetherDroid v0.7.0 — Native Rust Desktop + gRPC/WHPX/AOSP Engine",
                        )
                        .strong(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary_btn(ui, p, None, "Run WHPX Self-Test").clicked() {
                            action = ModalAction::RunWhpxTest;
                        }
                    });
                });
                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .max_height(210.0)
                    .show(ui, |ui| {
                        for entry in audit_logs.iter().rev().take(25) {
                            let line = format!(
                                "{} · {} · {}",
                                entry
                                    .get("actor")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("daemon"),
                                entry.get("action").and_then(|v| v.as_str()).unwrap_or("-"),
                                entry.get("detail").and_then(|v| v.as_str()).unwrap_or(""),
                            );
                            ui.label(RichText::new(line).monospace().size(11.5).color(p.muted));
                        }
                    });
            }
        }

        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if accent_btn(ui, p, None, "Done").clicked() {
                    close = true;
                }
            });
        });
    });

    if close {
        *open = false;
    }
    action
}

/// 5. Blocking Delete Confirmation Modal
pub fn show_delete_modal(
    ctx: &egui::Context,
    target: &mut Option<(String, String)>,
    p: &Palette,
) -> Option<(String, String)> {
    let (del_id, del_name) = target.clone()?;
    let mut confirmed = None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Modal::new(egui::Id::new("confirm_delete_modal")).show(ctx, |ui| {
        ui.set_width(400.0);
        ui.label(
            RichText::new("Delete device")
                .strong()
                .size(16.5)
                .color(p.text),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!("Permanently delete \"{del_name}\"?"))
                .strong()
                .size(14.0),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "This removes its CoW disk overlay and snapshots. This action cannot be undone.",
            )
            .size(13.0)
            .color(p.muted),
        );
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            if secondary_btn(ui, p, None, "Cancel").clicked() {
                close = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if danger_btn(ui, p, Some(Icon::Trash), "Delete").clicked() {
                    confirmed = Some((del_id.clone(), del_name.clone()));
                    close = true;
                }
            });
        });
    });

    if close {
        *target = None;
    }
    confirmed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_payload_swaps_dimensions_for_portrait_and_marks_afk_headless() {
        let st = CreateDeviceState {
            landscape: false,
            width: 1280,
            height: 720,
            mode: "afk".into(),
            ram_gb: 3,
            ..Default::default()
        };
        let payload = create_payload_json(&st, "AFK-1".into());
        assert_eq!(payload["width"], 720);
        assert_eq!(payload["height"], 1280);
        assert_eq!(payload["ram_mb"], 3072);
        assert_eq!(payload["headless"], true);
    }

    #[test]
    fn restore_defaults_resets_device_settings_safely() {
        let mut st = DeviceSettingsState {
            open: true,
            id: "id-1".into(),
            name: "Dev".into(),
            tab: DeviceTab::Performance,
            graphics: "swiftshader".into(),
            gpu_selection: "Integrated GPU".into(),
            mode: "afk".into(),
            vcpus: 1,
            ram_gb: 2,
            bg_fps: 5,
            memory_opt: false,
            shader_cache: false,
            width: 800,
            height: 600,
            dpi: 160,
            fps_limit: 15,
            vsync: false,
            auto_rotate: false,
            headless: true,
            audio_enabled: false,
            mic_enabled: true,
            bg_mute: false,
            volume: 10,
            net_mode: "Bridged".into(),
            proxy_url: "http://x".into(),
            profile_preset: "Custom".into(),
            manufacturer: "X".into(),
            model: "Y".into(),
            disk_gb: 64,
            small_disk: false,
            adb_port: 5555,
            root_enabled: true,
            clipboard_sync: false,
            auto_recover: false,
        };
        st.restore_defaults();
        assert_eq!(st.mode, "balanced");
        assert_eq!(st.vcpus, 4);
        assert_eq!(st.ram_gb, 4);
        assert_eq!(st.width, 1280);
        assert_eq!(st.height, 720);
        assert!(!st.root_enabled);
        let cfg = update_config_json(&st);
        assert_eq!(cfg["ram_mb"], 4096);
        assert_eq!(cfg["root_enabled"], false);
    }
}
