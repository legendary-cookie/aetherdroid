//! AetherDroid v0.8.0 — Fluent-Refined Native Modals (MuMuPlayer & LDPlayer structure + Windows 11 Settings polish).
//! Zero boxes-in-boxes, zero default egui controls, consistent header/footer geometry & real SDK Edition support.

use crate::client::InstanceView;
use crate::components::{
    danger_button, dialog_footer, dialog_header, error_banner, fluent_dropdown, fluent_radio_row,
    fluent_slider_f32, fluent_slider_u32, fluent_text_field, loading_spinner, metadata_tag,
    numeric_stepper, primary_button, secondary_button, section_label, segmented_control,
    settings_group, settings_group_row, subtle_button, tab_strip, toggle_switch, warn_banner,
};
use crate::icons::{paint_icon, Icon};
use crate::theme::{semibold_font, AccentChoice, Density, Palette, ThemeMode};
use egui::{Align, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineChoice {
    /// Target v1.0 BSD-3-Clause Windows WHPX `crosvm.exe` backend + Cuttlefish-native AetherOS 16.
    CrosvmWhpx,
    /// Legacy local fallback Qt-free Aether Runtime (`aether-vm-x86_64.exe` + AetherOS 16 + Digitalis ARM64).
    AetherRuntime,
    /// Optional legacy compatibility backend (user-supplied Google Android SDK `emulator.exe` + Play images).
    SdkCompatibility,
}

impl EngineChoice {
    pub fn summary(self) -> &'static str {
        match self {
            EngineChoice::CrosvmWhpx => {
                "Native crosvm WHPX + AetherOS 16 (BSD-3-Clause, Cuttlefish GPT, SHM v2)"
            }
            EngineChoice::AetherRuntime => {
                "Legacy local Aether Runtime + AetherOS 16 (Digitalis ARM64, virtio-balloon, SHM)"
            }
            EngineChoice::SdkCompatibility => {
                "Opt-in user-supplied Google Android SDK backend (Play Store / SDK testing)"
            }
        }
    }

    pub fn backend_str(self) -> &'static str {
        match self {
            EngineChoice::CrosvmWhpx => "crosvm_whpx",
            EngineChoice::AetherRuntime => "aether_runtime",
            EngineChoice::SdkCompatibility => "aosp_whpx",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidEdition {
    Gaming,
    Lite,
    Developer,
}

impl AndroidEdition {
    pub fn summary_for(self, engine: EngineChoice) -> &'static str {
        match (engine, self) {
            (EngineChoice::CrosvmWhpx, AndroidEdition::Gaming) => {
                "AetherOS 16 Cuttlefish-native · crosvm WHPX + SHM v2 + Lavapipe/2D fallback"
            }
            (EngineChoice::CrosvmWhpx, AndroidEdition::Lite) => {
                "AetherOS 16 Cuttlefish-native · crosvm WHPX tuned for AFK / low RAM"
            }
            (EngineChoice::CrosvmWhpx, AndroidEdition::Developer) => {
                "AetherOS 16 Cuttlefish-native · crosvm WHPX + loopback ADB & serial logs"
            }
            (EngineChoice::AetherRuntime, AndroidEdition::Gaming) => {
                "AetherOS 16 · Digitalis ARM64 + ANGLE/Vulkan + Aether Home"
            }
            (EngineChoice::AetherRuntime, AndroidEdition::Lite) => {
                "AetherOS 16 Lite · Minimal AOSP + Digitalis + virtio-balloon (AFK)"
            }
            (EngineChoice::AetherRuntime, AndroidEdition::Developer) => {
                "AetherOS 16 Developer · Digitalis ARM64 + ADB root & profiling"
            }
            (EngineChoice::SdkCompatibility, AndroidEdition::Gaming) => {
                "Google Play Store + libndk_translation (SDK Compatibility)"
            }
            (EngineChoice::SdkCompatibility, AndroidEdition::Lite) => {
                "Minimal AOSP SDK image · lowest RAM (no Play)"
            }
            (EngineChoice::SdkCompatibility, AndroidEdition::Developer) => {
                "Google APIs + ARM64 + ADB root (SDK Compatibility)"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidVer {
    A14,
    A15,
    A16,
}

impl AndroidVer {
    pub fn label(self) -> &'static str {
        match self {
            AndroidVer::A14 => "Android 14",
            AndroidVer::A15 => "Android 15",
            AndroidVer::A16 => "Android 16",
        }
    }
}

/// Resolve canonical image ID for an (EngineChoice, AndroidVer, AndroidEdition, landscape) selection.
pub fn resolve_image_id_for_engine(
    engine: EngineChoice,
    ver: AndroidVer,
    edition: AndroidEdition,
    landscape: bool,
) -> &'static str {
    match engine {
        EngineChoice::CrosvmWhpx => "aetheros-16-crosvm",
        EngineChoice::AetherRuntime => match edition {
            AndroidEdition::Gaming => "aetheros-16-gaming",
            AndroidEdition::Lite => "aetheros-16-lite",
            AndroidEdition::Developer => "aetheros-16-dev",
        },
        EngineChoice::SdkCompatibility => resolve_image_id(ver, edition, landscape),
    }
}

/// Resolve canonical SDK image ID for an (AndroidVer, AndroidEdition, landscape) selection.
pub fn resolve_image_id(ver: AndroidVer, edition: AndroidEdition, landscape: bool) -> &'static str {
    match (ver, edition) {
        (AndroidVer::A15, AndroidEdition::Gaming) if landscape => "google-play-15-tablet",
        (AndroidVer::A15, AndroidEdition::Gaming) => "google-play-15-arm64",
        (AndroidVer::A14, AndroidEdition::Gaming) => "google-play-14-arm64",
        (AndroidVer::A16, AndroidEdition::Gaming) => "google-play-16-tablet",
        (AndroidVer::A14, AndroidEdition::Lite) => "aosp-14-x86_64",
        (AndroidVer::A15, AndroidEdition::Lite) => "aosp-15-x86_64",
        (AndroidVer::A16, AndroidEdition::Lite) => "aosp-16-x86_64",
        (AndroidVer::A14, AndroidEdition::Developer) => "google-14-arm64",
        (AndroidVer::A15, AndroidEdition::Developer) => "google-15-arm64",
        (AndroidVer::A16, AndroidEdition::Developer) => "google-16-arm64",
    }
}

#[derive(Debug, Clone)]
pub struct CreateDeviceState {
    pub open: bool,
    pub name: String,
    pub engine: EngineChoice,
    pub edition: AndroidEdition,
    pub android_ver: AndroidVer,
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
            name: "AetherOS-16".into(),
            engine: EngineChoice::CrosvmWhpx,
            edition: AndroidEdition::Gaming,
            android_ver: AndroidVer::A16,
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
    pub image_id: String,
    pub tab: DeviceTab,
    // Performance
    pub graphics: String,
    pub gpu_selection: String,
    pub mode: String,
    pub vcpus: u32,
    pub ram_gb: u32,
    pub bg_fps: u32,
    // Display
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub fps_limit: u32,
    pub vsync: bool,
    pub headless: bool,
    // Sound
    pub audio_enabled: bool,
    pub volume: u32,
    // Network
    pub net_mode: String,
    // Model
    pub manufacturer: String,
    pub model: String,
    // Disk
    pub disk_gb: u32,
    pub small_disk: bool,
    // Developer
    pub adb_port: u16,
    pub root_enabled: bool,
    // Baseline snapshot for honest "Restart required" dirty detection
    pub orig_graphics: String,
    pub orig_vcpus: u32,
    pub orig_ram_gb: u32,
    pub orig_width: u32,
    pub orig_height: u32,
    pub orig_dpi: u32,
    pub orig_disk_gb: u32,
    pub orig_root_enabled: bool,
}

impl DeviceSettingsState {
    pub fn needs_restart(&self) -> bool {
        self.graphics != self.orig_graphics
            || self.vcpus != self.orig_vcpus
            || self.ram_gb != self.orig_ram_gb
            || self.width != self.orig_width
            || self.height != self.orig_height
            || self.dpi != self.orig_dpi
            || self.disk_gb != self.orig_disk_gb
            || self.root_enabled != self.orig_root_enabled
    }

    pub fn from_instance(inst: &InstanceView) -> Self {
        let mode = serde_json::to_value(inst.config.mode)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "balanced".into());
        let graphics = serde_json::to_value(inst.config.graphics)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "auto".into());
        let w = inst.config.display.width;
        let h = inst.config.display.height;
        let ram_gb = (inst.config.ram_mb / 1024).max(1);
        Self {
            open: true,
            id: inst.config.id.to_string(),
            name: inst.config.name.clone(),
            image_id: inst.config.image_id.clone(),
            tab: DeviceTab::Performance,
            graphics: graphics.clone(),
            gpu_selection: "Auto-select optimal".into(),
            mode,
            vcpus: inst.config.vcpus,
            ram_gb,
            bg_fps: inst.config.display.background_fps_limit,
            width: w,
            height: h,
            dpi: inst.config.display.dpi,
            fps_limit: inst.config.display.fps_limit,
            vsync: inst.config.display.vsync,
            headless: inst.config.display.headless,
            audio_enabled: inst.config.audio_enabled,
            volume: 80,
            net_mode: "NAT (Isolated)".into(),
            manufacturer: inst.config.device.manufacturer.clone(),
            model: inst.config.device.model.clone(),
            disk_gb: inst.config.disk_size_gb,
            small_disk: true,
            adb_port: inst.config.network.adb_host_port,
            root_enabled: inst.config.root_enabled,
            orig_graphics: graphics,
            orig_vcpus: inst.config.vcpus,
            orig_ram_gb: ram_gb,
            orig_width: w,
            orig_height: h,
            orig_dpi: inst.config.display.dpi,
            orig_disk_gb: inst.config.disk_size_gb,
            orig_root_enabled: inst.config.root_enabled,
        }
    }

    pub fn restore_defaults(&mut self) {
        self.graphics = "auto".into();
        self.gpu_selection = "Auto-select optimal".into();
        self.mode = "balanced".into();
        self.vcpus = 4;
        self.ram_gb = 4;
        self.bg_fps = 15;
        self.width = 1280;
        self.height = 720;
        self.dpi = 240;
        self.fps_limit = 60;
        self.vsync = true;
        self.audio_enabled = true;
        self.root_enabled = false;
        self.disk_gb = 16;
    }
}

#[derive(Debug, Clone)]
pub struct ArrangeWindowsState {
    pub open: bool,
    pub cascade: bool,
    pub per_row: u32,
    pub spacing: u32,
    pub batch_interval_secs: u32,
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
            spacing: 8,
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
    pub default_edition: AndroidEdition,
    pub default_android: AndroidVer,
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
            default_edition: AndroidEdition::Gaming,
            default_android: AndroidVer::A15,
            theme: ThemeMode::Dark,
            accent: AccentChoice::AetherBlue,
            density: Density::Compact,
            font_scale: 1.0,
            reduced_motion: false,
            batch_interval_secs: 5,
        }
    }
}

#[derive(Debug, Clone)]
pub struct DaemonDiagnostics {
    pub online: bool,
    pub endpoint: String,
    pub retry_attempt: u32,
    pub next_retry_secs: Option<u64>,
    pub reconnecting: bool,
    pub last_error: Option<String>,
    pub last_connected_secs_ago: Option<u64>,
    pub can_reconnect: bool,
}

#[allow(clippy::large_enum_variant)]
pub enum ModalAction {
    None,
    CreateDevices(CreateDeviceState),
    DownloadImage(String),
    SaveDeviceSettings(DeviceSettingsState),
    TrimMemory(String),
    ApplyArrange(ArrangeWindowsState),
    RunWhpxTest,
    ReconnectDaemon,
}

pub fn create_payload_json(st: &CreateDeviceState, name: String) -> Value {
    let (w, h) = if st.landscape {
        (st.width.max(st.height), st.width.min(st.height))
    } else {
        (st.width.min(st.height), st.width.max(st.height))
    };
    let image_id = resolve_image_id_for_engine(st.engine, st.android_ver, st.edition, st.landscape);
    let root = st.edition != AndroidEdition::Gaming && st.root_enabled;
    json!({
        "name": name,
        "backend": st.engine.backend_str(),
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
        "root_enabled": root,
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
        "background_fps_limit": st.bg_fps,
        "vsync": st.vsync,
        "headless": st.headless,
        "manufacturer": st.manufacturer,
        "model": st.model,
    })
}

/// 1. Compact Fluent Create Device Modal (with Gaming / Lite / Developer Editions + Live Download)
#[allow(clippy::too_many_arguments)]
pub fn show_create_device_modal(
    ctx: &egui::Context,
    st: &mut CreateDeviceState,
    images: &[Value],
    installing_image: Option<&str>,
    p: &Palette,
    host_cores: u32,
    host_ram_gb: u32,
) -> ModalAction {
    if !st.open {
        return ModalAction::None;
    }
    let mut action = ModalAction::None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    let target_img_id =
        resolve_image_id_for_engine(st.engine, st.android_ver, st.edition, st.landscape);
    let img_meta = images
        .iter()
        .find(|v| v.get("id").and_then(|x| x.as_str()) == Some(target_img_id));
    let is_installed = img_meta
        .and_then(|v| v.get("installed"))
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let size_mb = img_meta
        .and_then(|v| v.get("download_size_mb"))
        .and_then(|x| x.as_u64())
        .unwrap_or(1500);
    let is_downloading = installing_image == Some(target_img_id);

    egui::Modal::new(egui::Id::new("create_device_modal")).show(ctx, |ui| {
        ui.set_width(520.0);
        if dialog_header(
            ui,
            p,
            "Create Android device",
            Some("Choose Native crosvm WHPX (recommended), legacy Aether Runtime, or SDK Compat."),
        ) {
            close = true;
        }

        let max_scroll_h = (ctx.screen_rect().height() - 210.0).clamp(240.0, 460.0);
        egui::ScrollArea::vertical()
            .max_height(max_scroll_h)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Device name", None, false, |ui| {
                        fluent_text_field(ui, p, &mut st.name, "AetherOS-16", 220.0);
                    });

                    settings_group_row(
                        ui,
                        p,
                        "Engine runtime",
                        Some(st.engine.summary()),
                        false,
                        |ui| {
                            segmented_control(
                                ui,
                                p,
                                &mut st.engine,
                                &[
                                    (EngineChoice::CrosvmWhpx, "Crosvm WHPX"),
                                    (EngineChoice::AetherRuntime, "Legacy QEMU"),
                                    (EngineChoice::SdkCompatibility, "SDK Compat"),
                                ],
                            );
                        },
                    );

                    settings_group_row(
                        ui,
                        p,
                        "Android edition",
                        Some(st.edition.summary_for(st.engine)),
                        false,
                        |ui| {
                            if segmented_control(
                                ui,
                                p,
                                &mut st.edition,
                                &[
                                    (AndroidEdition::Gaming, "Gaming"),
                                    (AndroidEdition::Lite, "Lite"),
                                    (AndroidEdition::Developer, "Developer"),
                                ],
                            ) && st.edition == AndroidEdition::Gaming
                            {
                                st.root_enabled = false;
                            }
                        },
                    );

                    if st.engine == EngineChoice::SdkCompatibility {
                        settings_group_row(ui, p, "Android version", None, false, |ui| {
                            segmented_control(
                                ui,
                                p,
                                &mut st.android_ver,
                                &[
                                    (AndroidVer::A14, "Android 14"),
                                    (AndroidVer::A15, "Android 15"),
                                    (AndroidVer::A16, "Android 16"),
                                ],
                            );
                        });
                    }

                    // Live image availability + download action
                    let img_sub = if is_installed {
                        match st.engine {
                            EngineChoice::CrosvmWhpx => format!(
                                "AetherOS 16 Cuttlefish-native ready · crosvm WHPX · ~{:.1} GB",
                                size_mb as f32 / 1024.0
                            ),
                            EngineChoice::AetherRuntime => format!(
                                "Source-built AetherOS 16 ready · Digitalis ARM64 · ~{:.1} GB",
                                size_mb as f32 / 1024.0
                            ),
                            EngineChoice::SdkCompatibility => format!(
                                "Ready locally · ~{:.1} GB SDK base image",
                                size_mb as f32 / 1024.0
                            ),
                        }
                    } else if is_downloading {
                        "Downloading official Android SDK image…".into()
                    } else if st.engine == EngineChoice::CrosvmWhpx {
                        "Stage AetherOS 16 Cuttlefish GPT image under runtime/aether-os/aetheros-16-crosvm".into()
                    } else if st.engine == EngineChoice::AetherRuntime {
                        "Build or install AetherOS 16 image via aether-os (or switch to Crosvm WHPX)".into()
                    } else {
                        format!(
                            "Official SDK download required (~{:.1} GB)",
                            size_mb as f32 / 1024.0
                        )
                    };
                    settings_group_row(ui, p, "System image", Some(&img_sub), false, |ui| {
                        if is_installed {
                            metadata_tag(ui, p, "Installed", Some((p.online_soft, p.online)));
                        } else if is_downloading {
                            ui.label(RichText::new("Downloading…").size(12.0).color(p.accent));
                            loading_spinner(ui, p, 16.0);
                        } else if st.engine == EngineChoice::SdkCompatibility {
                            if secondary_button(ui, p, Some(Icon::Download), "Download", true)
                                .clicked()
                            {
                                action = ModalAction::DownloadImage(target_img_id.into());
                            }
                        } else {
                            metadata_tag(ui, p, "Build required", Some((p.surface_hover, p.muted)));
                        }
                    });

                    settings_group_row(ui, p, "Orientation", None, false, |ui| {
                        segmented_control(
                            ui,
                            p,
                            &mut st.landscape,
                            &[(true, "Landscape"), (false, "Portrait")],
                        );
                    });

                    settings_group_row(ui, p, "Device count", None, true, |ui| {
                        numeric_stepper(ui, p, &mut st.count, 1, 8, "");
                    });
                });

                section_label(ui, p, "Operating mode");
                settings_group(ui, p, |ui| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(8, 4))
                        .show(ui, |ui| {
                            for (val, title, desc, def_c, def_r, def_fps) in [
                                ("performance", "Performance", "Maximum FPS for 3D gaming", 4u32, 4u32, 120u32),
                                ("balanced", "Balanced", "Recommended for everyday apps & games", 4, 4, 60),
                                ("eco", "Power saving", "Reduced CPU & RAM usage", 2, 2, 30),
                                ("afk", "AFK", "Unattended low-power background runs", 2, 2, 15),
                            ] {
                                if fluent_radio_row(ui, p, st.mode == val, title, desc).clicked() {
                                    st.mode = val.into();
                                    st.vcpus = def_c.min(host_cores.max(2));
                                    st.ram_gb = def_r.min((host_ram_gb / 4).max(2));
                                    st.fps_limit = def_fps;
                                }
                            }
                        });
                });

                // Collapsible Advanced Configuration
                let adv_icon = if st.show_advanced {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                };
                if subtle_button(ui, p, Some(adv_icon), "Advanced hardware options").clicked() {
                    st.show_advanced = !st.show_advanced;
                }

                if st.show_advanced {
                    ui.add_space(6.0);
                    settings_group(ui, p, |ui| {
                        settings_group_row(ui, p, "CPU cores", None, false, |ui| {
                            ui.label(
                                RichText::new(format!("{} cores", st.vcpus))
                                    .size(12.5)
                                    .color(p.text_sec),
                            );
                            fluent_slider_u32(
                                ui,
                                p,
                                "cd_cpu",
                                &mut st.vcpus,
                                1..=host_cores.clamp(2, 16),
                                150.0,
                            );
                        });
                        settings_group_row(ui, p, "Memory", None, false, |ui| {
                            ui.label(
                                RichText::new(format!("{} GB", st.ram_gb))
                                    .size(12.5)
                                    .color(p.text_sec),
                            );
                            fluent_slider_u32(ui, p, "cd_ram", &mut st.ram_gb, 2..=12, 150.0);
                        });
                        settings_group_row(ui, p, "FPS limit", None, false, |ui| {
                            segmented_control(
                                ui,
                                p,
                                &mut st.fps_limit,
                                &[(15, "15"), (30, "30"), (60, "60"), (120, "120")],
                            );
                        });
                        settings_group_row(
                            ui,
                            p,
                            "Copy-on-Write small disk",
                            Some("Shares read-only base image across instances"),
                            st.edition == AndroidEdition::Gaming,
                            |ui| {
                                toggle_switch(ui, p, &mut st.small_disk);
                            },
                        );
                        if st.edition != AndroidEdition::Gaming {
                            settings_group_row(
                                ui,
                                p,
                                "Root access (su)",
                                Some("Only available on Lite and Developer Editions"),
                                true,
                                |ui| {
                                    toggle_switch(ui, p, &mut st.root_enabled);
                                },
                            );
                        }
                    });
                }

                let est_gb = st.count as f32 * if st.small_disk { 0.45 } else { st.disk_gb as f32 };
                ui.label(
                    RichText::new(format!(
                        "Host capacity: {host_cores} threads · {host_ram_gb} GB RAM · Est. overlay storage: ~{est_gb:.1} GB"
                    ))
                    .size(11.5)
                    .color(p.muted),
                );
            });

        dialog_footer(ui, p, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let lbl = if st.count > 1 {
                    format!("Create {} devices", st.count)
                } else {
                    "Create device".into()
                };
                if primary_button(ui, p, None, &lbl, is_installed && !is_downloading).clicked() {
                    action = ModalAction::CreateDevices(st.clone());
                    close = true;
                }
                if secondary_button(ui, p, None, "Cancel", true).clicked() {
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

/// 2. Windows 11 Settings-Inspired 9-Category Device Settings Modal (ZERO boxes inside boxes!)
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
    let is_play_store_img =
        st.image_id.contains("playstore") || st.image_id.contains("google-play");

    egui::Modal::new(egui::Id::new("device_settings_modal")).show(ctx, |ui| {
        let avail_w = (ctx.screen_rect().width() - 32.0).max(460.0);
        let modal_w = avail_w.min(740.0);
        let nav_w = if modal_w < 580.0 { 126.0 } else { 148.0 };
        let banner_h = if st.needs_restart() { 44.0 } else { 22.0 };
        let avail_h = (ctx.screen_rect().height() - 148.0 - banner_h).max(120.0);
        let body_h = avail_h.min(450.0);
        ui.set_width(modal_w);
        if dialog_header(ui, p, &format!("Settings — {}", st.name), None) {
            close = true;
        }

        ui.horizontal_top(|ui| {
            // Left navigation list with Windows 11 Fluent 3px blue accent indicator (scrollable at 200% DPI)
            ui.vertical(|ui| {
                ui.set_width(nav_w);
                egui::ScrollArea::vertical()
                    .id_salt("dev_settings_nav_scroll")
                    .max_height(body_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (tab, label, icon) in DeviceTab::ALL {
                            let active = st.tab == tab;
                            let (rect, resp) = ui
                                .allocate_exact_size(Vec2::new(nav_w - 4.0, 30.0), Sense::click());
                            if active || resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(6),
                                    if active { p.surface } else { p.surface_hover },
                                );
                            }
                            if active {
                                let bar = Rect::from_min_size(
                                    Pos2::new(rect.left() + 2.0, rect.center().y - 7.5),
                                    Vec2::new(3.0, 15.0),
                                );
                                ui.painter().rect_filled(bar, CornerRadius::same(2), p.accent);
                            }
                            let fg = if active { p.accent } else { p.muted };
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(
                                    Pos2::new(rect.left() + 19.0, rect.center().y),
                                    Vec2::splat(14.0),
                                ),
                                icon,
                                fg,
                            );
                            ui.painter().text(
                                Pos2::new(rect.left() + 34.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                label,
                                if active {
                                    semibold_font(12.5)
                                } else {
                                    egui::FontId::proportional(12.5)
                                },
                                if active { p.text } else { p.text_sec },
                            );
                            if resp.clicked() {
                                st.tab = tab;
                            }
                            ui.add_space(2.0);
                        }
                    });
            });

            // Quiet 1px vertical hairline
            let (div_rect, _) = ui.allocate_exact_size(Vec2::new(1.0, body_h), Sense::hover());
            ui.painter()
                .rect_filled(div_rect, CornerRadius::ZERO, p.divider);
            ui.add_space(12.0);

            // Right grouped Fluent settings area
            ui.vertical(|ui| {
                ui.set_width((modal_w - nav_w - 28.0).max(280.0));
                egui::ScrollArea::vertical()
                    .id_salt("dev_settings_body_scroll")
                    .max_height(body_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let heading = DeviceTab::ALL
                            .iter()
                            .find(|(t, _, _)| *t == st.tab)
                            .map(|(_, l, _)| *l)
                            .unwrap_or("Settings");
                        ui.label(RichText::new(heading).font(semibold_font(16.0)).color(p.text));
                        ui.add_space(10.0);

                        match st.tab {
                            DeviceTab::Performance => {
                                section_label(ui, p, "Graphics & Compute");
                                settings_group(ui, p, |ui| {
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Graphics renderer",
                                        Some("Auto/Vulkan/D3D11/GLES use host GPU (-GuestAngle + implicit-layer shield); SwiftShader uses software QA path"),
                                        false,
                                        |ui| {
                                            fluent_dropdown(
                                                ui,
                                                p,
                                                "ds_gfx",
                                                &mut st.graphics,
                                                &[
                                                    ("auto".into(), "Automatic (Host GPU)"),
                                                    ("vulkan".into(), "Vulkan (Host GPU)"),
                                                    ("direct3d11".into(), "Direct3D 11 (Host GPU)"),
                                                    ("angle".into(), "ANGLE (Indirect)"),
                                                    ("open_gl_es".into(), "OpenGL ES (Host GPU)"),
                                                    ("swift_shader".into(), "Software (SwiftShader)"),
                                                ],
                                                205.0,
                                            );
                                        },
                                    );
                                    settings_group_row(
                                        ui,
                                        p,
                                        "GPU preference",
                                        Some("Selected automatically by the host graphics runtime"),
                                        false,
                                        |ui| {
                                            metadata_tag(ui, p, &st.gpu_selection, None);
                                        },
                                    );
                                    settings_group_row(ui, p, "Performance preset", None, false, |ui| {
                                        fluent_dropdown(
                                            ui,
                                            p,
                                            "ds_mode",
                                            &mut st.mode,
                                            &[
                                                ("performance".into(), "Performance"),
                                                ("balanced".into(), "Balanced"),
                                                ("eco".into(), "Power saving"),
                                                ("afk".into(), "AFK"),
                                            ],
                                            190.0,
                                        );
                                    });
                                    settings_group_row(ui, p, "CPU cores", None, false, |ui| {
                                        numeric_stepper(ui, p, &mut st.vcpus, 1, 12, "cores");
                                    });
                                    settings_group_row(ui, p, "Memory allocation", None, true, |ui| {
                                        numeric_stepper(ui, p, &mut st.ram_gb, 2, 16, "GB");
                                    });
                                });

                                section_label(ui, p, "Background & Memory");
                                settings_group(ui, p, |ui| {
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Background FPS cap",
                                        Some("Managed by the selected performance preset"),
                                        false,
                                        |ui| {
                                            metadata_tag(
                                                ui,
                                                p,
                                                &format!("{} FPS (Preset)", st.bg_fps),
                                                None,
                                            );
                                        },
                                    );
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Host working-set trim",
                                        Some("Trims Windows OS working set (EmptyWorkingSet); does not shrink guest private commit"),
                                        true,
                                        |ui| {
                                            if secondary_button(ui, p, None, "Trim working set", true)
                                                .clicked()
                                            {
                                                action = ModalAction::TrimMemory(st.id.clone());
                                            }
                                        },
                                    );
                                });
                            }
                            DeviceTab::Display => {
                                settings_group(ui, p, |ui| {
                                    let mut preset = match (st.width, st.height) {
                                        (1280, 720) => 0u8,
                                        (1920, 1080) => 1u8,
                                        (720, 1280) => 2u8,
                                        _ => 3u8,
                                    };
                                    settings_group_row(ui, p, "Resolution preset", None, false, |ui| {
                                        if segmented_control(
                                            ui,
                                            p,
                                            &mut preset,
                                            &[(0, "720p"), (1, "1080p"), (2, "Phone")],
                                        ) {
                                            match preset {
                                                0 => { st.width = 1280; st.height = 720; st.dpi = 240; }
                                                1 => { st.width = 1920; st.height = 1080; st.dpi = 320; }
                                                2 => { st.width = 720; st.height = 1280; st.dpi = 280; }
                                                _ => {}
                                            }
                                        }
                                    });
                                    settings_group_row(ui, p, "DPI scaling", None, false, |ui| {
                                        ui.label(
                                            RichText::new(format!("{} DPI", st.dpi))
                                                .size(12.5)
                                                .color(p.text_sec),
                                        );
                                        fluent_slider_u32(ui, p, "ds_dpi", &mut st.dpi, 160..=480, 160.0);
                                    });
                                    settings_group_row(ui, p, "Maximum FPS", None, false, |ui| {
                                        segmented_control(
                                            ui,
                                            p,
                                            &mut st.fps_limit,
                                            &[(30, "30"), (60, "60"), (90, "90"), (120, "120")],
                                        );
                                    });
                                    settings_group_row(
                                        ui,
                                        p,
                                        "VSync & frame pacing",
                                        Some("Synchronize frame presentation with display refresh"),
                                        false,
                                        |ui| {
                                            toggle_switch(ui, p, &mut st.vsync);
                                        },
                                    );
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Headless AFK mode",
                                        Some("Run instance without creating a host OS window"),
                                        true,
                                        |ui| {
                                            toggle_switch(ui, p, &mut st.headless);
                                        },
                                    );
                                });
                            }
                            DeviceTab::Sound => {
                                settings_group(ui, p, |ui| {
                                    settings_group_row(ui, p, "Audio output", None, false, |ui| {
                                        toggle_switch(ui, p, &mut st.audio_enabled);
                                    });
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Microphone & per-device mixer",
                                        Some("Host audio routing (daemon audio API pending)"),
                                        true,
                                        |ui| {
                                            metadata_tag(
                                                ui,
                                                p,
                                                &format!("System · {}%", st.volume),
                                                None,
                                            );
                                        },
                                    );
                                });
                            }
                            DeviceTab::Network => {
                                settings_group(ui, p, |ui| {
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Network mode",
                                        Some("Isolated virtual NAT with loopback ADB"),
                                        true,
                                        |ui| {
                                            metadata_tag(ui, p, &st.net_mode, None);
                                        },
                                    );
                                });
                            }
                            DeviceTab::Model => {
                                settings_group(ui, p, |ui| {
                                    let mut prof = match st.model.as_str() {
                                        "Pixel 8 Pro" => 0u8,
                                        "SM-S928B" => 1u8,
                                        "AI2401" => 2u8,
                                        _ => 3u8,
                                    };
                                    settings_group_row(ui, p, "Preset profile", None, false, |ui| {
                                        if segmented_control(
                                            ui,
                                            p,
                                            &mut prof,
                                            &[(0, "Pixel 8 Pro"), (1, "Galaxy S24"), (2, "ROG 8")],
                                        ) {
                                            match prof {
                                                0 => { st.manufacturer = "Google".into(); st.model = "Pixel 8 Pro".into(); }
                                                1 => { st.manufacturer = "Samsung".into(); st.model = "SM-S928B".into(); }
                                                2 => { st.manufacturer = "ASUS".into(); st.model = "AI2401".into(); }
                                                _ => {}
                                            }
                                        }
                                    });
                                    settings_group_row(ui, p, "Manufacturer", None, false, |ui| {
                                        fluent_text_field(ui, p, &mut st.manufacturer, "Google", 200.0);
                                    });
                                    settings_group_row(ui, p, "Model identifier", None, true, |ui| {
                                        fluent_text_field(ui, p, &mut st.model, "Pixel 8 Pro", 200.0);
                                    });
                                });
                            }
                            DeviceTab::Disk => {
                                settings_group(ui, p, |ui| {
                                    settings_group_row(ui, p, "Virtual disk capacity", None, false, |ui| {
                                        ui.label(
                                            RichText::new(format!("{} GB", st.disk_gb))
                                                .size(12.5)
                                                .color(p.text_sec),
                                        );
                                        fluent_slider_u32(ui, p, "ds_dsk", &mut st.disk_gb, 4..=128, 170.0);
                                    });
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Dynamic CoW overlay",
                                        Some("Shared read-only Android base image across devices"),
                                        true,
                                        |ui| {
                                            metadata_tag(
                                                ui,
                                                p,
                                                if st.small_disk { "Enabled" } else { "Full" },
                                                None,
                                            );
                                        },
                                    );
                                });
                            }
                            DeviceTab::Developer => {
                                settings_group(ui, p, |ui| {
                                    settings_group_row(ui, p, "ADB loopback endpoint", None, false, |ui| {
                                        ui.label(
                                            RichText::new(format!("127.0.0.1:{}", st.adb_port))
                                                .monospace()
                                                .size(12.5)
                                                .color(p.text_sec),
                                        );
                                    });
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Root access (su)",
                                        Some(if is_play_store_img {
                                            "Not available on release-signed Google Play Gaming Edition"
                                        } else {
                                            "Disabled by default for security"
                                        }),
                                        true,
                                        |ui| {
                                            if is_play_store_img {
                                                metadata_tag(ui, p, "Release-signed", None);
                                            } else {
                                                toggle_switch(ui, p, &mut st.root_enabled);
                                            }
                                        },
                                    );
                                });
                            }
                            DeviceTab::Shortcuts => {
                                settings_group(ui, p, |ui| {
                                    let rows = [
                                        ("Screenshot", "F9"),
                                        ("Fullscreen toggle", "F11"),
                                        ("Android Back", "Esc"),
                                        ("Android Home", "Ctrl + H"),
                                        ("Keymapping overlay", "Ctrl + K"),
                                        ("Hide / show toolbar", "Ctrl + T"),
                                    ];
                                    for (idx, (act, key)) in rows.iter().enumerate() {
                                        settings_group_row(ui, p, act, None, idx + 1 == rows.len(), |ui| {
                                            metadata_tag(ui, p, key, Some((p.accent_soft, p.accent)));
                                        });
                                    }
                                });
                            }
                            DeviceTab::Other => {
                                settings_group(ui, p, |ui| {
                                    settings_group_row(ui, p, "Device name", None, false, |ui| {
                                        fluent_text_field(ui, p, &mut st.name, "Android-Device", 210.0);
                                    });
                                    settings_group_row(
                                        ui,
                                        p,
                                        "Clipboard & crash recovery",
                                        Some("Managed by the local daemon runtime"),
                                        true,
                                        |ui| {
                                            metadata_tag(ui, p, "Active", None);
                                        },
                                    );
                                });
                            }
                        }
                    });
            });
        });

        ui.add_space(8.0);
        if st.needs_restart() {
            warn_banner(
                ui,
                p,
                "Restart required to apply hardware, display, or root changes.",
            );
        } else {
            ui.label(
                RichText::new("Hardware changes take effect the next time the device starts.")
                    .size(11.5)
                    .color(p.muted),
            );
        }

        dialog_footer(ui, p, |ui| {
            if secondary_button(ui, p, None, "Restore defaults", true).clicked() {
                st.restore_defaults();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, p, None, "Save settings", true).clicked() {
                    action = ModalAction::SaveDeviceSettings(st.clone());
                    close = true;
                }
                if secondary_button(ui, p, None, "Cancel", true).clicked() {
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

/// 3. LDPlayer-Inspired Arrange Windows Modal with Fluent Live Preview & Custom Sliders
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
        ui.set_width(464.0);
        if dialog_header(ui, p, "Arrange windows", None) {
            close = true;
        }

        ui.horizontal(|ui| {
            ui.label(RichText::new("Layout mode").size(13.0).color(p.text_sec));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                segmented_control(
                    ui,
                    p,
                    &mut st.cascade,
                    &[(false, "Grid"), (true, "Cascade")],
                );
            });
        });
        ui.add_space(10.0);

        // Live numbered layout preview (exact full modal width, fits 620px window cleanly)
        let preview_w = ui.available_width();
        let (preview_rect, _) = ui.allocate_exact_size(Vec2::new(preview_w, 120.0), Sense::hover());
        let painter = ui.painter_at(preview_rect);
        painter.rect_filled(preview_rect, CornerRadius::same(8), p.input_bg);
        painter.rect_stroke(
            preview_rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.divider),
            StrokeKind::Inside,
        );
        let fill = p.accent_soft;
        let stroke = Stroke::new(1.1, p.accent);
        if st.cascade {
            for i in 0..4 {
                let r = Rect::from_min_size(
                    Pos2::new(
                        preview_rect.left() + 18.0 + i as f32 * 40.0,
                        preview_rect.top() + 12.0 + i as f32 * 12.0,
                    ),
                    Vec2::new(188.0, 66.0),
                );
                painter.rect_filled(r, CornerRadius::same(5), fill);
                painter.rect_stroke(r, CornerRadius::same(5), stroke, StrokeKind::Inside);
                painter.text(
                    Pos2::new(r.left() + 8.0, r.top() + 12.0),
                    egui::Align2::LEFT_CENTER,
                    format!("#{}", i + 1),
                    semibold_font(11.0),
                    p.accent,
                );
            }
        } else {
            let cols = st.per_row.clamp(1, 4) as usize;
            let rows = 2usize;
            let pad = 12.0;
            let gap = (st.spacing as f32 * 0.5).clamp(3.0, 14.0);
            let cw = (preview_rect.width() - pad * 2.0 - gap * (cols - 1) as f32) / cols as f32;
            let ch = (preview_rect.height() - pad * 2.0 - gap * (rows - 1) as f32) / rows as f32;
            let mut num = 1;
            for r in 0..rows {
                for c in 0..cols {
                    let rect = Rect::from_min_size(
                        Pos2::new(
                            preview_rect.left() + pad + c as f32 * (cw + gap),
                            preview_rect.top() + pad + r as f32 * (ch + gap),
                        ),
                        Vec2::new(cw, ch),
                    );
                    painter.rect_filled(rect, CornerRadius::same(5), fill);
                    painter.rect_stroke(rect, CornerRadius::same(5), stroke, StrokeKind::Inside);
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("#{num}"),
                        semibold_font(11.5),
                        p.accent,
                    );
                    num += 1;
                }
            }
        }
        ui.add_space(10.0);

        let arr_scroll_h = (ctx.screen_rect().height() - 335.0).clamp(180.0, 290.0);
        egui::ScrollArea::vertical()
            .max_height(arr_scroll_h)
            .show(ui, |ui| {
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Windows per row", None, false, |ui| {
                        numeric_stepper(ui, p, &mut st.per_row, 1, 6, "");
                    });
                    settings_group_row(ui, p, "Window spacing", None, false, |ui| {
                        ui.label(
                            RichText::new(format!("{} px", st.spacing))
                                .size(12.5)
                                .color(p.text_sec),
                        );
                        fluent_slider_u32(ui, p, "arr_sp", &mut st.spacing, 0..=24, 150.0);
                    });
                    settings_group_row(ui, p, "Batch startup interval", None, false, |ui| {
                        ui.label(
                            RichText::new(format!("{} s", st.batch_interval_secs))
                                .size(12.5)
                                .color(p.text_sec),
                        );
                        fluent_slider_u32(
                            ui,
                            p,
                            "arr_int",
                            &mut st.batch_interval_secs,
                            0..=30,
                            150.0,
                        );
                    });
                    settings_group_row(ui, p, "Automatically resize windows", None, false, |ui| {
                        toggle_switch(ui, p, &mut st.auto_resize);
                    });
                    settings_group_row(ui, p, "Keep inside screen bounds", None, false, |ui| {
                        toggle_switch(ui, p, &mut st.keep_in_bounds);
                    });
                    let mon_opts: Vec<(usize, &str)> = monitors
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (i, s.as_str()))
                        .collect();
                    settings_group_row(ui, p, "Target monitor", None, true, |ui| {
                        fluent_dropdown(ui, p, "arr_mon", &mut st.monitor_idx, &mon_opts, 210.0);
                    });
                });
            });

        dialog_footer(ui, p, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, p, None, "Apply arrangement", true).clicked() {
                    action = ModalAction::ApplyArrange(st.clone());
                    close = true;
                }
                if secondary_button(ui, p, None, "Cancel", true).clicked() {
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

/// 4. Global Application Settings Modal (Fluent Tabs + Grouped Rows)
#[allow(clippy::too_many_arguments)]
pub fn show_global_settings_modal(
    ctx: &egui::Context,
    open: &mut bool,
    tab: &mut GlobalTab,
    prefs: &mut GlobalPrefs,
    audit_logs: &[Value],
    hw_encoder: &str,
    diag: &DaemonDiagnostics,
    p: &Palette,
) -> ModalAction {
    if !*open {
        return ModalAction::None;
    }
    let mut action = ModalAction::None;
    let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));

    egui::Modal::new(egui::Id::new("global_settings_modal")).show(ctx, |ui| {
        ui.set_width(640.0);
        if dialog_header(ui, p, "Application settings", None) {
            close = true;
        }

        tab_strip(
            ui,
            p,
            tab,
            &[
                (GlobalTab::General, "General"),
                (GlobalTab::Appearance, "Appearance"),
                (GlobalTab::Remote, "Privacy & Remote"),
                (GlobalTab::Diagnostics, "Diagnostics & About"),
            ],
        );
        ui.add_space(12.0);

        match *tab {
            GlobalTab::General => {
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Launch on Windows startup", None, false, |ui| {
                        toggle_switch(ui, p, &mut prefs.launch_on_startup);
                    });
                    settings_group_row(
                        ui,
                        p,
                        "Minimize to system tray on close",
                        None,
                        false,
                        |ui| {
                            toggle_switch(ui, p, &mut prefs.close_to_tray);
                        },
                    );
                    settings_group_row(
                        ui,
                        p,
                        "Keep daemon running when idle",
                        Some("Allows AetherLink remote wake while the desktop UI is closed"),
                        false,
                        |ui| {
                            toggle_switch(ui, p, &mut prefs.keep_daemon_running);
                        },
                    );
                    settings_group_row(ui, p, "Default Android edition", None, false, |ui| {
                        segmented_control(
                            ui,
                            p,
                            &mut prefs.default_edition,
                            &[
                                (AndroidEdition::Gaming, "Gaming"),
                                (AndroidEdition::Lite, "Lite"),
                                (AndroidEdition::Developer, "Developer"),
                            ],
                        );
                    });
                    settings_group_row(ui, p, "Default Android version", None, true, |ui| {
                        segmented_control(
                            ui,
                            p,
                            &mut prefs.default_android,
                            &[
                                (AndroidVer::A14, "Android 14"),
                                (AndroidVer::A15, "Android 15"),
                                (AndroidVer::A16, "Android 16"),
                            ],
                        );
                    });
                });
            }
            GlobalTab::Appearance => {
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Theme", None, false, |ui| {
                        segmented_control(
                            ui,
                            p,
                            &mut prefs.theme,
                            &[
                                (ThemeMode::Dark, "Dark"),
                                (ThemeMode::Light, "Light"),
                                (ThemeMode::System, "System"),
                                (ThemeMode::HighContrast, "Contrast"),
                            ],
                        );
                    });
                    settings_group_row(ui, p, "Accent color", None, false, |ui| {
                        for a in AccentChoice::ALL {
                            let c = a.color(p.is_light);
                            let (r, resp) =
                                ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
                            ui.painter().circle_filled(r.center(), 8.5, c);
                            if prefs.accent == a {
                                ui.painter().circle_stroke(
                                    r.center(),
                                    10.5,
                                    Stroke::new(1.8, p.text),
                                );
                            }
                            if resp.on_hover_text(a.label()).clicked() {
                                prefs.accent = a;
                            }
                        }
                    });
                    settings_group_row(ui, p, "Interface density", None, false, |ui| {
                        segmented_control(
                            ui,
                            p,
                            &mut prefs.density,
                            &[
                                (Density::Compact, "Compact"),
                                (Density::Comfortable, "Comfortable"),
                            ],
                        );
                    });
                    settings_group_row(ui, p, "Font scale", None, false, |ui| {
                        ui.label(
                            RichText::new(format!("{:.0}%", prefs.font_scale * 100.0))
                                .size(12.5)
                                .color(p.text_sec),
                        );
                        fluent_slider_f32(ui, p, "g_fs", &mut prefs.font_scale, 0.9..=1.25, 160.0);
                    });
                    settings_group_row(ui, p, "Reduced motion", None, true, |ui| {
                        toggle_switch(ui, p, &mut prefs.reduced_motion);
                    });
                });
            }
            GlobalTab::Remote => {
                settings_group(ui, p, |ui| {
                    settings_group_row(ui, p, "Telemetry & advertising", None, false, |ui| {
                        metadata_tag(ui, p, "Disabled (None)", Some((p.online_soft, p.online)));
                    });
                    settings_group_row(ui, p, "Local daemon API", None, false, |ui| {
                        ui.label(
                            RichText::new("127.0.0.1:47290 · Bearer auth")
                                .monospace()
                                .size(12.0)
                                .color(p.text_sec),
                        );
                    });
                    settings_group_row(ui, p, "Hardware video encoder", None, true, |ui| {
                        metadata_tag(ui, p, hw_encoder, Some((p.accent_soft, p.accent)));
                    });
                });
            }
            GlobalTab::Diagnostics => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(
                            "AetherDroid v0.9.0 · Native Rust Desktop + Aether Runtime (SHM v2)",
                        )
                        .font(semibold_font(13.5))
                        .color(p.text),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary_button(ui, p, None, "Run WHPX Self-Test", diag.online)
                            .clicked()
                        {
                            action = ModalAction::RunWhpxTest;
                        }
                    });
                });
                ui.add_space(8.0);
                settings_group(ui, p, |ui| {
                    let status_sub = if diag.online {
                        match diag.last_connected_secs_ago {
                            Some(s) if s <= 3 => format!("{} · Healthy heartbeat", diag.endpoint),
                            Some(s) => format!("{} · Last heartbeat {s}s ago", diag.endpoint),
                            None => diag.endpoint.clone(),
                        }
                    } else if diag.reconnecting {
                        format!("{} · Attempting reconnection…", diag.endpoint)
                    } else if let Some(next_s) = diag.next_retry_secs {
                        format!(
                            "{} · Auto-retry #{} in {}s",
                            diag.endpoint, diag.retry_attempt, next_s
                        )
                    } else {
                        format!("{} · Disconnected", diag.endpoint)
                    };
                    settings_group_row(
                        ui,
                        p,
                        "Daemon connection",
                        Some(&status_sub),
                        diag.last_error.is_none(),
                        |ui| {
                            if !diag.online
                                && secondary_button(
                                    ui,
                                    p,
                                    Some(Icon::Restart),
                                    if diag.reconnecting {
                                        "Retrying…"
                                    } else {
                                        "Reconnect"
                                    },
                                    diag.can_reconnect && !diag.reconnecting,
                                )
                                .clicked()
                            {
                                action = ModalAction::ReconnectDaemon;
                            }
                            if diag.reconnecting {
                                loading_spinner(ui, p, 14.0);
                            }
                            metadata_tag(
                                ui,
                                p,
                                if diag.online { "Online" } else { "Offline" },
                                if diag.online {
                                    Some((p.online_soft, p.online))
                                } else {
                                    Some((p.warn_soft, p.warn))
                                },
                            );
                        },
                    );
                    if let Some(ref err) = diag.last_error {
                        settings_group_row(
                            ui,
                            p,
                            "Last connection diagnostic",
                            Some(err),
                            true,
                            |ui| {
                                metadata_tag(
                                    ui,
                                    p,
                                    &format!("Retry #{}", diag.retry_attempt),
                                    Some((p.danger_soft, p.danger)),
                                );
                            },
                        );
                    }
                });
                egui::Frame::new()
                    .fill(p.input_bg)
                    .stroke(Stroke::new(1.0, p.divider))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(150.0)
                            .show(ui, |ui| {
                                if audit_logs.is_empty() {
                                    error_banner(ui, p, false, "No audit events recorded yet.");
                                } else {
                                    for entry in audit_logs.iter().rev().take(25) {
                                        let line = format!(
                                            "{} · {} · {}",
                                            entry
                                                .get("actor")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("daemon"),
                                            entry
                                                .get("action")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("-"),
                                            entry
                                                .get("detail")
                                                .and_then(|v| v.as_str())
                                                .unwrap_or(""),
                                        );
                                        ui.label(
                                            RichText::new(line)
                                                .monospace()
                                                .size(11.5)
                                                .color(p.muted),
                                        );
                                    }
                                }
                            });
                    });
            }
        }

        dialog_footer(ui, p, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary_button(ui, p, None, "Done", true).clicked() {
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
        if dialog_header(ui, p, "Delete device", None) {
            close = true;
        }
        ui.label(
            RichText::new(format!("Permanently delete \"{del_name}\"?"))
                .font(semibold_font(14.0))
                .color(p.text),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(
                "This removes its disk overlay and snapshots. This action cannot be undone.",
            )
            .size(12.5)
            .color(p.muted),
        );
        dialog_footer(ui, p, |ui| {
            if secondary_button(ui, p, None, "Cancel", true).clicked() {
                close = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if danger_button(ui, p, Some(Icon::Trash), "Delete").clicked() {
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
    fn create_payload_swaps_dimensions_for_portrait_and_resolves_editions() {
        let st_sdk = CreateDeviceState {
            engine: EngineChoice::SdkCompatibility,
            edition: AndroidEdition::Gaming,
            android_ver: AndroidVer::A15,
            landscape: false,
            width: 1280,
            height: 720,
            mode: "afk".into(),
            ram_gb: 3,
            root_enabled: true, // Gaming Edition must never enable root
            ..Default::default()
        };
        let payload = create_payload_json(&st_sdk, "AFK-1".into());
        assert_eq!(payload["width"], 720);
        assert_eq!(payload["height"], 1280);
        assert_eq!(payload["ram_mb"], 3072);
        assert_eq!(payload["headless"], true);
        assert_eq!(payload["backend"], "aosp_whpx");
        assert_eq!(payload["image_id"], "google-play-15-arm64");
        assert_eq!(payload["root_enabled"], false);

        let st_crosvm = CreateDeviceState::default();
        let p_crosvm = create_payload_json(&st_crosvm, "Aether-Crosvm".into());
        assert_eq!(p_crosvm["backend"], "crosvm_whpx");
        assert_eq!(p_crosvm["image_id"], "aetheros-16-crosvm");

        let st_aether = CreateDeviceState {
            engine: EngineChoice::AetherRuntime,
            edition: AndroidEdition::Lite,
            graphics: "swift_shader".into(),
            ..Default::default()
        };
        let p2 = create_payload_json(&st_aether, "Aether-Lite".into());
        assert_eq!(p2["backend"], "aether_runtime");
        assert_eq!(p2["image_id"], "aetheros-16-lite");
        assert_eq!(
            serde_json::from_value::<aetherdroid_core::GraphicsBackend>(p2["graphics"].clone())
                .expect("swift_shader must deserialize cleanly on daemon"),
            aetherdroid_core::GraphicsBackend::SwiftShader
        );
        assert_eq!(
            serde_json::from_value::<aetherdroid_core::GraphicsBackend>(json!("open_gl_es"))
                .expect("open_gl_es must deserialize cleanly on daemon"),
            aetherdroid_core::GraphicsBackend::OpenGlEs
        );
    }

    #[test]
    fn restore_defaults_resets_device_settings_safely() {
        let mut st = DeviceSettingsState {
            open: true,
            id: "id-1".into(),
            name: "Dev".into(),
            image_id: "google-15-arm64".into(),
            tab: DeviceTab::Performance,
            graphics: "swift_shader".into(),
            gpu_selection: "Integrated GPU".into(),
            mode: "afk".into(),
            vcpus: 1,
            ram_gb: 2,
            bg_fps: 5,
            width: 800,
            height: 600,
            dpi: 160,
            fps_limit: 15,
            vsync: false,
            headless: true,
            audio_enabled: false,
            volume: 10,
            net_mode: "Bridged".into(),
            manufacturer: "X".into(),
            model: "Y".into(),
            disk_gb: 64,
            small_disk: false,
            adb_port: 5555,
            root_enabled: true,
            orig_graphics: "swift_shader".into(),
            orig_vcpus: 1,
            orig_ram_gb: 2,
            orig_width: 800,
            orig_height: 600,
            orig_dpi: 160,
            orig_disk_gb: 64,
            orig_root_enabled: true,
        };
        assert!(!st.needs_restart());
        st.restore_defaults();
        assert!(st.needs_restart());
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
