//! Unified Aether Brand Design System for the pure-Rust native AetherDroid desktop app.
//! Exact palette: Base #0B0D12 · Surface #161B25 · Primary #818CF8 · Accent #38BDF8 · Online #34D399.

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Style, TextStyle,
    Visuals,
};
use std::fs;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
    HighContrast,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DensityMode {
    Compact,
    Comfortable,
    Advanced,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub base: Color32,
    pub surface: Color32,
    pub surface_elev: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_sec: Color32,
    pub muted: Color32,
    pub primary: Color32,
    pub primary_soft: Color32,
    pub primary_fg: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub online: Color32,
    pub online_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
}

pub const PRIMARY_PRESETS: &[(&str, Color32)] = &[
    ("Aether Indigo", Color32::from_rgb(129, 140, 248)), // #818CF8
    ("Sky Cyan", Color32::from_rgb(56, 189, 248)),       // #38BDF8
    ("Mint Emerald", Color32::from_rgb(52, 211, 153)),   // #34D399
    ("Electric Blue", Color32::from_rgb(96, 165, 250)),
    ("Rose Coral", Color32::from_rgb(251, 113, 133)),
];

pub fn palette(mode: ThemeMode, primary: Color32) -> Palette {
    let primary_soft = Color32::from_rgba_unmultiplied(primary.r(), primary.g(), primary.b(), 34);
    let accent = Color32::from_rgb(56, 189, 248); // #38BDF8
    let accent_soft = Color32::from_rgba_unmultiplied(56, 189, 248, 30);
    let online = Color32::from_rgb(52, 211, 153); // #34D399
    let online_soft = Color32::from_rgba_unmultiplied(52, 211, 153, 30);
    let warn = Color32::from_rgb(251, 191, 36);
    let warn_soft = Color32::from_rgba_unmultiplied(251, 191, 36, 30);
    let danger = Color32::from_rgb(248, 113, 113);
    let danger_soft = Color32::from_rgba_unmultiplied(248, 113, 113, 30);

    match mode {
        ThemeMode::Dark => Palette {
            base: Color32::from_rgb(11, 13, 18),         // #0B0D12
            surface: Color32::from_rgb(22, 27, 37),      // #161B25
            surface_elev: Color32::from_rgb(28, 35, 48), // #1C2330
            surface_hover: Color32::from_rgb(36, 45, 62),
            border: Color32::from_rgb(35, 43, 58),
            border_strong: Color32::from_rgb(53, 65, 88),
            text: Color32::from_rgb(241, 245, 249),
            text_sec: Color32::from_rgb(176, 189, 208),
            muted: Color32::from_rgb(122, 136, 158),
            primary,
            primary_soft,
            primary_fg: Color32::from_rgb(11, 13, 18),
            accent,
            accent_soft,
            online,
            online_soft,
            warn,
            warn_soft,
            danger,
            danger_soft,
        },
        ThemeMode::HighContrast => Palette {
            base: Color32::BLACK,
            surface: Color32::from_rgb(14, 17, 24),
            surface_elev: Color32::from_rgb(24, 29, 40),
            surface_hover: Color32::from_rgb(36, 44, 60),
            border: Color32::from_rgb(120, 134, 160),
            border_strong: Color32::WHITE,
            text: Color32::WHITE,
            text_sec: Color32::from_rgb(226, 232, 240),
            muted: Color32::from_rgb(180, 194, 214),
            primary,
            primary_soft,
            primary_fg: Color32::BLACK,
            accent,
            accent_soft,
            online,
            online_soft,
            warn,
            warn_soft,
            danger,
            danger_soft,
        },
        ThemeMode::Light => Palette {
            base: Color32::from_rgb(244, 246, 250),
            surface: Color32::WHITE,
            surface_elev: Color32::from_rgb(248, 250, 252),
            surface_hover: Color32::from_rgb(236, 241, 248),
            border: Color32::from_rgb(218, 225, 236),
            border_strong: Color32::from_rgb(182, 194, 214),
            text: Color32::from_rgb(15, 23, 42),
            text_sec: Color32::from_rgb(51, 65, 85),
            muted: Color32::from_rgb(100, 116, 139),
            primary: Color32::from_rgb(99, 102, 241),
            primary_soft: Color32::from_rgba_unmultiplied(99, 102, 241, 26),
            primary_fg: Color32::WHITE,
            accent: Color32::from_rgb(2, 132, 199),
            accent_soft: Color32::from_rgba_unmultiplied(2, 132, 199, 24),
            online: Color32::from_rgb(5, 150, 105),
            online_soft: Color32::from_rgba_unmultiplied(5, 150, 105, 24),
            warn: Color32::from_rgb(217, 119, 6),
            warn_soft: Color32::from_rgba_unmultiplied(217, 119, 6, 24),
            danger: Color32::from_rgb(220, 38, 38),
            danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
        },
    }
}

/// Load crisp native Windows Segoe UI + Consolas fonts into egui once at startup.
pub fn install_native_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    if let Ok(bytes) = fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
        fonts
            .font_data
            .insert("segoe_ui".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe_ui".into());
    }
    if let Ok(bytes) = fs::read(r"C:\Windows\Fonts\consola.ttf") {
        fonts
            .font_data
            .insert("consolas".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "consolas".into());
    }
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode, primary: Color32, density: DensityMode) {
    let p = palette(mode, primary);
    let mut visuals = match mode {
        ThemeMode::Light => Visuals::light(),
        ThemeMode::Dark | ThemeMode::HighContrast => Visuals::dark(),
    };

    visuals.panel_fill = p.base;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.base;
    visuals.faint_bg_color = p.surface_elev;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.primary_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.primary);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0, p.border_strong);

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_elev;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.surface_elev;
    visuals.widgets.inactive.weak_bg_fill = p.surface_elev;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = p.primary_soft;
    visuals.widgets.active.weak_bg_fill = p.primary_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.primary);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    let mut style = Style {
        visuals,
        ..Default::default()
    };

    // Clean, legible consumer typography scale (no tiny 9.5px labels!)
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(21.0));
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(13.5));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(11.5));
    style
        .text_styles
        .insert(TextStyle::Monospace, FontId::monospace(12.0));

    match density {
        DensityMode::Compact => {
            style.spacing.item_spacing = egui::vec2(8.0, 7.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
        }
        DensityMode::Comfortable => {
            style.spacing.item_spacing = egui::vec2(10.0, 9.0);
            style.spacing.button_padding = egui::vec2(12.0, 7.0);
        }
        DensityMode::Advanced => {
            style.spacing.item_spacing = egui::vec2(9.0, 8.0);
            style.spacing.button_padding = egui::vec2(11.0, 6.0);
        }
    }
    ctx.set_style(style);
}

pub fn pill(ui: &mut egui::Ui, label: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(11.5).strong().color(fg));
        });
}
