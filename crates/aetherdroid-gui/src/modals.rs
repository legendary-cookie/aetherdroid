//! MuMuPlayer 12 & LDPlayer 14 inspired native modals (Create Device, 7-Tab Device Settings, Global Preferences).

use crate::client::{open_data_folder, InstanceView};
use crate::theme::{pill, DensityMode, Palette, ThemeMode, PRIMARY_PRESETS};
use egui::{Color32, CornerRadius, RichText, Stroke};
use serde_json::{json, Value};

#[derive(Clone)]
pub struct CreateDeviceState {
    pub open: bool,
    pub name: String,
    pub image_id: String,
    pub portrait: bool,
    pub count: u32,
    pub mode: String,
    pub small_disk: bool,
    pub show_adv: bool,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub backend: String,
    pub headless: bool,
}

impl Default for CreateDeviceState {
    fn default() -> Self {
        Self {
            open: false,
            name: "Android-Gaming".into(),
            image_id: "aosp-14-x86_64".into(),
            portrait: false,
            count: 1,
            mode: "balanced".into(),
            small_disk: true,
            show_adv: false,
            vcpus: 4,
            ram_mb: 4096,
            backend: "aosp_whpx".into(),
            headless: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DeviceTab {
    Performance,
    Display,
    Sound,
    Network,
    Model,
    Developer,
    Others,
}

#[derive(Clone)]
pub struct DeviceSettingsState {
    pub open: bool,
    pub id: String,
    pub tab: DeviceTab,
    pub name: String,
    pub graphics: String,
    pub vcpus: u32,
    pub ram_mb: u32,
    pub mode: String,
    pub disk_gb: u32,
    pub width: u32,
    pub height: u32,
    pub dpi: u32,
    pub fps_limit: u32,
    pub headless: bool,
    pub audio_enabled: bool,
    pub root_enabled: bool,
    pub manufacturer: String,
    pub model: String,
    pub adb_addr: String,
    pub adb_port: u16,
}

impl DeviceSettingsState {
    pub fn from_instance(inst: &InstanceView) -> Self {
        let c = &inst.config;
        Self {
            open: true,
            id: c.id.to_string(),
            tab: DeviceTab::Performance,
            name: c.name.clone(),
            graphics: format!("{:?}", c.graphics).to_ascii_lowercase(),
            vcpus: c.vcpus,
            ram_mb: c.ram_mb,
            mode: serde_json::to_value(c.mode)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "balanced".into()),
            disk_gb: c.disk_size_gb.max(2),
            width: c.display.width,
            height: c.display.height,
            dpi: c.display.dpi,
            fps_limit: c.display.fps_limit,
            headless: c.display.headless,
            audio_enabled: c.audio_enabled,
            root_enabled: c.root_enabled,
            manufacturer: c.device.manufacturer.clone(),
            model: c.device.model.clone(),
            adb_addr: c.network.adb_bind_address.clone(),
            adb_port: c.network.adb_host_port,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GlobalTab {
    General,
    MultiInstance,
    Appearance,
    Shortcuts,
    AdbPorts,
    Security,
    Diagnostics,
}

pub enum ModalAction {
    None,
    CreateDevices(CreateDeviceState),
    SaveDeviceSettings(DeviceSettingsState),
    TrimMemory(String),
    RunWhpxTest,
}

pub fn show_create_device_modal(
    ctx: &egui::Context,
    st: &mut CreateDeviceState,
    p: &Palette,
) -> ModalAction {
    let mut action = ModalAction::None;
    if !st.open {
        return action;
    }

    egui::Window::new("Create Android Device")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([520.0, 420.0])
        .show(ctx, |ui| {
            ui.add_space(4.0);
            ui.label(RichText::new("Device Name").color(p.muted).size(11.5));
            ui.add(egui::TextEdit::singleline(&mut st.name).desired_width(f32::INFINITY));

            ui.add_space(8.0);
            ui.label(
                RichText::new("Android Version (Shared Read-Only Base Image)")
                    .color(p.muted)
                    .size(11.5),
            );
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(
                        st.image_id == "aosp-14-x86_64",
                        "Android 14 (API 34 · Ready)",
                    )
                    .clicked()
                {
                    st.image_id = "aosp-14-x86_64".into();
                }
                if ui
                    .selectable_label(st.image_id == "aosp-15-x86_64", "Android 15 (Preview)")
                    .clicked()
                {
                    st.image_id = "aosp-15-x86_64".into();
                }
            });

            ui.add_space(8.0);
            ui.label(
                RichText::new("Screen Orientation")
                    .color(p.muted)
                    .size(11.5),
            );
            ui.horizontal(|ui| {
                if ui
                    .selectable_label(!st.portrait, "Landscape (1920 × 1080)")
                    .clicked()
                {
                    st.portrait = false;
                }
                if ui
                    .selectable_label(st.portrait, "Portrait (1080 × 1920)")
                    .clicked()
                {
                    st.portrait = true;
                }
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Number of devices:").color(p.muted));
                ui.add(egui::DragValue::new(&mut st.count).range(1..=8));
                ui.add_space(16.0);
                ui.checkbox(&mut st.small_disk, "Small disk mode (3 GB sparse CoW)");
            });

            ui.add_space(8.0);
            ui.label(RichText::new("Operation Mode").color(p.muted).size(11.5));
            ui.horizontal_wrapped(|ui| {
                for (id, label, c, r) in [
                    ("performance", "Performance", 4u32, 4096u32),
                    ("balanced", "Balanced", 4, 3072),
                    ("eco", "Eco", 2, 2048),
                    ("afk", "AFK Headless", 2, 2048),
                    ("multi_instance", "Multi-Instance", 2, 2048),
                ] {
                    if ui.selectable_label(st.mode == id, label).clicked() {
                        st.mode = id.into();
                        st.vcpus = c;
                        st.ram_mb = r;
                        st.headless = id == "afk";
                    }
                }
            });

            ui.add_space(6.0);
            ui.checkbox(
                &mut st.show_adv,
                "Advanced options (CPU, RAM, Backend, Headless)",
            );
            if st.show_adv {
                ui.horizontal(|ui| {
                    ui.label("CPU Cores:");
                    ui.add(egui::DragValue::new(&mut st.vcpus).range(1..=16));
                    ui.label("RAM (MB):");
                    ui.add(
                        egui::DragValue::new(&mut st.ram_mb)
                            .speed(256)
                            .range(1024..=16384),
                    );
                    ui.checkbox(&mut st.headless, "Headless (-no-window)");
                });
            }

            ui.add_space(14.0);
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    st.open = false;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let btn = egui::Button::new(
                        RichText::new(if st.count > 1 {
                            format!("Create {} Devices", st.count)
                        } else {
                            "Create Device".into()
                        })
                        .color(p.primary_fg)
                        .strong(),
                    )
                    .fill(p.accent);
                    if ui.add(btn).clicked() {
                        action = ModalAction::CreateDevices(st.clone());
                        st.open = false;
                    }
                });
            });
        });

    action
}

pub fn show_device_settings_modal(
    ctx: &egui::Context,
    st: &mut DeviceSettingsState,
    p: &Palette,
) -> ModalAction {
    let mut action = ModalAction::None;
    if !st.open {
        return action;
    }

    egui::Window::new(format!("Device Settings — {}", st.name))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([680.0, 450.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                // Left 7-tab rail (MuMuPlayer / LDPlayer style)
                ui.vertical(|ui| {
                    ui.set_width(142.0);
                    for (t, label) in [
                        (DeviceTab::Performance, "Performance"),
                        (DeviceTab::Display, "Display"),
                        (DeviceTab::Sound, "Sound"),
                        (DeviceTab::Network, "Network"),
                        (DeviceTab::Model, "Model"),
                        (DeviceTab::Developer, "Developer"),
                        (DeviceTab::Others, "Others"),
                    ] {
                        let sel = st.tab == t;
                        if ui
                            .add_sized([136.0, 30.0], egui::SelectableLabel::new(sel, label))
                            .clicked()
                        {
                            st.tab = t;
                        }
                    }
                });

                ui.separator();

                ui.vertical(|ui| {
                    ui.set_min_width(490.0);
                    match st.tab {
                        DeviceTab::Performance => {
                            ui.heading("Performance & Graphics");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Graphics Renderer",
                                "Vulkan Host GPU or ANGLE/SwiftShader fallback",
                                |ui| {
                                    egui::ComboBox::from_id_salt("gfx_sel")
                                        .selected_text(&st.graphics)
                                        .show_ui(ui, |ui| {
                                            for g in ["vulkan", "angle", "opengl_es", "swiftshader"]
                                            {
                                                ui.selectable_value(&mut st.graphics, g.into(), g);
                                            }
                                        });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "CPU & RAM Allocation",
                                "Presets or custom vCPU / guest memory",
                                |ui| {
                                    ui.horizontal(|ui| {
                                        if ui.small_button("Low 2C/2G").clicked() {
                                            st.vcpus = 2;
                                            st.ram_mb = 2048;
                                            st.mode = "eco".into();
                                        }
                                        if ui.small_button("Med 4C/4G").clicked() {
                                            st.vcpus = 4;
                                            st.ram_mb = 4096;
                                            st.mode = "balanced".into();
                                        }
                                        if ui.small_button("High 6C/8G").clicked() {
                                            st.vcpus = 6;
                                            st.ram_mb = 8192;
                                            st.mode = "performance".into();
                                        }
                                    });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Custom Cores & Memory",
                                "Fine-tune host allocation",
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::DragValue::new(&mut st.vcpus)
                                                .range(1..=16)
                                                .suffix(" cores"),
                                        );
                                        ui.add(
                                            egui::DragValue::new(&mut st.ram_mb)
                                                .speed(256)
                                                .range(1024..=16384)
                                                .suffix(" MB"),
                                        );
                                    });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Smart Memory Optimization",
                                "Reclaim idle working-set pages at runtime",
                                |ui| {
                                    if ui.button("Trim Memory Now").clicked() {
                                        action = ModalAction::TrimMemory(st.id.clone());
                                    }
                                },
                            );
                        }
                        DeviceTab::Display => {
                            ui.heading("Display & Frame Pacing");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Resolution Preset",
                                "Tablet, Phone, or QHD gaming",
                                |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.small_button("1280×720").clicked() {
                                            st.width = 1280;
                                            st.height = 720;
                                            st.dpi = 240;
                                        }
                                        if ui.small_button("1920×1080").clicked() {
                                            st.width = 1920;
                                            st.height = 1080;
                                            st.dpi = 280;
                                        }
                                        if ui.small_button("1080×1920").clicked() {
                                            st.width = 1080;
                                            st.height = 1920;
                                            st.dpi = 420;
                                        }
                                        if ui.small_button("2560×1440").clicked() {
                                            st.width = 2560;
                                            st.height = 1440;
                                            st.dpi = 320;
                                        }
                                    });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Max FPS Cap",
                                "Standard 60, Esports 120–240, or AFK 15 FPS",
                                |ui| {
                                    ui.add(
                                        egui::Slider::new(&mut st.fps_limit, 15..=240)
                                            .suffix(" FPS"),
                                    );
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Headless AFK Mode (-no-window)",
                                "Run without desktop window for background farming",
                                |ui| {
                                    ui.checkbox(&mut st.headless, "Headless");
                                },
                            );
                        }
                        DeviceTab::Sound => {
                            ui.heading("Audio");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Virtual Audio Hardware",
                                "Disable sound in multi-instance mode to reduce CPU overhead",
                                |ui| {
                                    let lbl = if st.audio_enabled {
                                        "Enabled"
                                    } else {
                                        "Muted (-no-audio)"
                                    };
                                    ui.checkbox(&mut st.audio_enabled, lbl);
                                },
                            );
                        }
                        DeviceTab::Network => {
                            ui.heading("Network Isolation");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Zero-Driver User-Mode NAT",
                                "No unsigned NDIS kernel driver required",
                                |ui| {
                                    pill(ui, "LOOPBACK SAFE", p.online, p.online_soft);
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "ADB Loopback Endpoint",
                                "Bound strictly to 127.0.0.1",
                                |ui| {
                                    pill(
                                        ui,
                                        &format!("{}:{}", st.adb_addr, st.adb_port),
                                        p.accent,
                                        p.accent_soft,
                                    );
                                },
                            );
                        }
                        DeviceTab::Model => {
                            ui.heading("Device Profile");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Preset Device Model",
                                "For legitimate app compatibility testing",
                                |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        for (lbl, mfg, mdl) in [
                                            ("Galaxy S24 Ultra", "Samsung", "SM-S928B"),
                                            ("ROG Phone 8", "ASUS", "ASUS_AI2401"),
                                            ("Pixel 8 Pro", "Google", "Pixel 8 Pro"),
                                        ] {
                                            if ui.small_button(lbl).clicked() {
                                                st.manufacturer = mfg.into();
                                                st.model = mdl.into();
                                            }
                                        }
                                    });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Manufacturer / Model",
                                "Custom device identity",
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.manufacturer)
                                                .desired_width(110.0),
                                        );
                                        ui.add(
                                            egui::TextEdit::singleline(&mut st.model)
                                                .desired_width(140.0),
                                        );
                                    });
                                },
                            );
                        }
                        DeviceTab::Developer => {
                            ui.heading("Developer & Storage");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Root Access",
                                "Disabled by default for security",
                                |ui| {
                                    ui.checkbox(&mut st.root_enabled, "Enable Root");
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Shared Read-Only Base + CoW Disk",
                                "Per-instance sparse overlay capacity (3 GB = Small Disk Mode)",
                                |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut st.disk_gb)
                                            .range(2..=128)
                                            .suffix(" GB"),
                                    );
                                },
                            );
                        }
                        DeviceTab::Others => {
                            ui.heading("General");
                            ui.add_space(6.0);
                            setting_card(
                                ui,
                                p,
                                "Instance Name",
                                "Shown in Mission Control and AetherLink",
                                |ui| {
                                    ui.add(
                                        egui::TextEdit::singleline(&mut st.name)
                                            .desired_width(200.0),
                                    );
                                },
                            );
                        }
                    }
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    st.open = false;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let save_btn = egui::Button::new(
                        RichText::new("Save Settings").color(p.primary_fg).strong(),
                    )
                    .fill(p.accent);
                    if ui.add(save_btn).clicked() {
                        action = ModalAction::SaveDeviceSettings(st.clone());
                        st.open = false;
                    }
                });
            });
        });

    action
}

#[allow(clippy::too_many_arguments)]
pub fn show_global_settings_modal(
    ctx: &egui::Context,
    open: &mut bool,
    tab: &mut GlobalTab,
    theme: &mut ThemeMode,
    accent: &mut Color32,
    density: &mut DensityMode,
    stagger_secs: &mut u32,
    instances: &[InstanceView],
    audit_logs: &[String],
    bootstrap: &Option<Value>,
    p: &Palette,
) -> ModalAction {
    let mut action = ModalAction::None;
    if !*open {
        return action;
    }

    egui::Window::new("AetherDroid Preferences & System")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .fixed_size([700.0, 460.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(142.0);
                    for (t, label) in [
                        (GlobalTab::General, "Start / Close"),
                        (GlobalTab::MultiInstance, "Multi-Instance"),
                        (GlobalTab::Appearance, "Appearance"),
                        (GlobalTab::Shortcuts, "Shortcuts"),
                        (GlobalTab::AdbPorts, "ADB Ports"),
                        (GlobalTab::Security, "Security"),
                        (GlobalTab::Diagnostics, "Diagnostics"),
                    ] {
                        if ui
                            .add_sized([136.0, 30.0], egui::SelectableLabel::new(*tab == t, label))
                            .clicked()
                        {
                            *tab = t;
                        }
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.set_min_width(510.0);
                    match tab {
                        GlobalTab::General => {
                            ui.heading("Start / Close & Storage");
                            setting_card(
                                ui,
                                p,
                                "Headless Background Daemon",
                                "Closing this native GUI keeps running AFK instances alive",
                                |ui| {
                                    pill(ui, "HEADLESS SAFE", p.online, p.online_soft);
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Local Data & Overlay Directory",
                                "Open AetherDroid data folder in Windows Explorer",
                                |ui| {
                                    if ui.button("Open Data Folder").clicked() {
                                        open_data_folder();
                                    }
                                },
                            );
                        }
                        GlobalTab::MultiInstance => {
                            ui.heading("Multi-Instance Orchestration");
                            setting_card(
                                ui,
                                p,
                                "Batch Start Interval",
                                "Stagger delay between instance boots",
                                |ui| {
                                    ui.add(
                                        egui::DragValue::new(stagger_secs)
                                            .range(1..=60)
                                            .suffix(" sec"),
                                    );
                                },
                            );
                        }
                        GlobalTab::Appearance => {
                            ui.heading("Theme, Accent & Density");
                            setting_card(
                                ui,
                                p,
                                "Color Theme",
                                "Native GPU-accelerated dark or daylight theme",
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.selectable_value(theme, ThemeMode::Dark, "Dark");
                                        ui.selectable_value(theme, ThemeMode::Light, "Light");
                                    });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Accent Color",
                                "Single cohesive highlight across active controls",
                                |ui| {
                                    ui.horizontal(|ui| {
                                        for (name, col) in PRIMARY_PRESETS {
                                            let btn = egui::Button::new(" ")
                                                .fill(*col)
                                                .stroke(if *accent == *col {
                                                    Stroke::new(2.0, p.text)
                                                } else {
                                                    Stroke::NONE
                                                })
                                                .min_size(egui::vec2(22.0, 22.0));
                                            if ui.add(btn).on_hover_text(*name).clicked() {
                                                *accent = *col;
                                            }
                                        }
                                    });
                                },
                            );
                            setting_card(
                                ui,
                                p,
                                "Layout Density",
                                "Compact, Comfortable, or Advanced",
                                |ui| {
                                    ui.horizontal(|ui| {
                                        ui.selectable_value(
                                            density,
                                            DensityMode::Compact,
                                            "Compact",
                                        );
                                        ui.selectable_value(
                                            density,
                                            DensityMode::Comfortable,
                                            "Comfortable",
                                        );
                                        ui.selectable_value(
                                            density,
                                            DensityMode::Advanced,
                                            "Advanced",
                                        );
                                    });
                                },
                            );
                        }
                        GlobalTab::Shortcuts => {
                            ui.heading("Keyboard Shortcuts");
                            for (act, key) in [
                                ("Android Back / Home", "Esc / Home"),
                                ("Full-Screen Viewport", "F11"),
                                ("Quick Screenshot", "F9"),
                                ("Boss Key", "Alt + Q"),
                            ] {
                                setting_card(ui, p, act, "", |ui| {
                                    pill(ui, key, p.accent, p.accent_soft);
                                });
                            }
                        }
                        GlobalTab::AdbPorts => {
                            ui.heading("Loopback ADB Ports (127.0.0.1 Only)");
                            for i in instances {
                                setting_card(
                                    ui,
                                    p,
                                    &i.config.name,
                                    &format!("State: {:?}", i.metrics.state),
                                    |ui| {
                                        pill(
                                            ui,
                                            &format!(
                                                "{}:{}",
                                                i.config.network.adb_bind_address,
                                                i.config.network.adb_host_port
                                            ),
                                            p.accent,
                                            p.accent_soft,
                                        );
                                    },
                                );
                            }
                        }
                        GlobalTab::Security => {
                            ui.heading("Security & Audit Log");
                            setting_card(
                                ui,
                                p,
                                "Zero Ads · Zero Telemetry · Zero Kernel Drivers",
                                "Signed Microsoft WHPX + CFG (/guard:cf) hardened binaries",
                                |ui| {
                                    pill(ui, "VERIFIED", p.online, p.online_soft);
                                },
                            );
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    for line in audit_logs.iter().rev().take(15) {
                                        ui.label(
                                            RichText::new(line)
                                                .monospace()
                                                .size(11.0)
                                                .color(p.muted),
                                        );
                                    }
                                });
                        }
                        GlobalTab::Diagnostics => {
                            ui.heading("Diagnostics & Runtime Provisioning");
                            if ui.button("Run Live WHPX Self-Test").clicked() {
                                action = ModalAction::RunWhpxTest;
                            }
                            ui.add_space(6.0);
                            egui::ScrollArea::vertical()
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    let txt = bootstrap
                                        .as_ref()
                                        .and_then(|v| serde_json::to_string_pretty(v).ok())
                                        .unwrap_or_else(|| "Loading runtime status…".into());
                                    ui.label(RichText::new(txt).monospace().size(11.0));
                                });
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Close").clicked() {
                    *open = false;
                }
            });
        });

    action
}

pub fn setting_card(
    ui: &mut egui::Ui,
    p: &Palette,
    title: &str,
    desc: &str,
    right: impl FnOnce(&mut egui::Ui),
) {
    egui::Frame::new()
        .fill(p.surface_elev)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(egui::Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).strong().size(13.0));
                    if !desc.is_empty() {
                        ui.label(RichText::new(desc).color(p.muted).size(11.5));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
            });
        });
    ui.add_space(5.0);
}

pub fn create_payload_json(st: &CreateDeviceState, name: String) -> Value {
    let (w, h, dpi) = if st.portrait {
        (1080, 1920, 420)
    } else {
        (1920, 1080, 280)
    };
    json!({
        "name": name,
        "image_id": st.image_id,
        "vcpus": st.vcpus,
        "ram_mb": st.ram_mb,
        "disk_size_gb": if st.small_disk { 3 } else { 16 },
        "width": w,
        "height": h,
        "dpi": dpi,
        "mode": st.mode,
        "backend": st.backend,
        "headless": st.headless,
    })
}

pub fn update_config_json(st: &DeviceSettingsState) -> Value {
    json!({
        "name": st.name,
        "vcpus": st.vcpus,
        "ram_mb": st.ram_mb,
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
