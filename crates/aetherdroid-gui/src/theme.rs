//! Commercial dark/light visual design system for the pure-Rust native AetherDroid GUI.

use egui::{Color32, CornerRadius, Stroke, Style, Visuals};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DensityMode {
    Compact,
    Comfortable,
    Advanced,
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub surface_3: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_fg: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub err: Color32,
    pub err_soft: Color32,
}

pub const ACCENT_PRESETS: &[(&str, Color32)] = &[
    ("Aether Cyan", Color32::from_rgb(14, 165, 233)),
    ("Emerald", Color32::from_rgb(16, 185, 129)),
    ("Amber Gold", Color32::from_rgb(245, 158, 11)),
    ("Electric Blue", Color32::from_rgb(59, 130, 246)),
    ("Coral Red", Color32::from_rgb(244, 63, 94)),
];

pub fn palette(mode: ThemeMode, accent: Color32) -> Palette {
    let accent_soft = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 36);
    match mode {
        ThemeMode::Dark => Palette {
            bg: Color32::from_rgb(12, 14, 18),
            surface: Color32::from_rgb(19, 22, 29),
            surface_2: Color32::from_rgb(25, 29, 39),
            surface_3: Color32::from_rgb(34, 40, 54),
            border: Color32::from_rgb(37, 44, 59),
            border_strong: Color32::from_rgb(54, 65, 86),
            text: Color32::from_rgb(238, 242, 248),
            muted: Color32::from_rgb(130, 143, 166),
            accent,
            accent_soft,
            accent_fg: Color32::from_rgb(3, 19, 29),
            ok: Color32::from_rgb(34, 197, 94),
            ok_soft: Color32::from_rgba_unmultiplied(34, 197, 94, 34),
            warn: Color32::from_rgb(245, 158, 11),
            warn_soft: Color32::from_rgba_unmultiplied(245, 158, 11, 34),
            err: Color32::from_rgb(239, 68, 68),
            err_soft: Color32::from_rgba_unmultiplied(239, 68, 68, 34),
        },
        ThemeMode::Light => Palette {
            bg: Color32::from_rgb(243, 245, 248),
            surface: Color32::WHITE,
            surface_2: Color32::from_rgb(246, 248, 252),
            surface_3: Color32::from_rgb(232, 238, 246),
            border: Color32::from_rgb(213, 221, 232),
            border_strong: Color32::from_rgb(184, 196, 214),
            text: Color32::from_rgb(15, 23, 42),
            muted: Color32::from_rgb(100, 116, 139),
            accent,
            accent_soft,
            accent_fg: Color32::WHITE,
            ok: Color32::from_rgb(22, 163, 74),
            ok_soft: Color32::from_rgba_unmultiplied(22, 163, 74, 28),
            warn: Color32::from_rgb(217, 119, 6),
            warn_soft: Color32::from_rgba_unmultiplied(217, 119, 6, 28),
            err: Color32::from_rgb(220, 38, 38),
            err_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 28),
        },
    }
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode, accent: Color32, density: DensityMode) {
    let p = palette(mode, accent);
    let mut visuals = match mode {
        ThemeMode::Dark => Visuals::dark(),
        ThemeMode::Light => Visuals::light(),
    };

    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.surface_2;
    visuals.faint_bg_color = p.surface_2;
    visuals.override_text_color = Some(p.text);
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.window_stroke = Stroke::new(1.0, p.border_strong);

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface_2;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = p.surface_2;
    visuals.widgets.inactive.weak_bg_fill = p.surface_2;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = p.surface_3;
    visuals.widgets.hovered.weak_bg_fill = p.surface_3;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = p.accent_soft;
    visuals.widgets.active.weak_bg_fill = p.accent_soft;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    let mut style = Style {
        visuals,
        ..Default::default()
    };
    match density {
        DensityMode::Compact => {
            style.spacing.item_spacing = egui::vec2(6.0, 6.0);
            style.spacing.button_padding = egui::vec2(8.0, 4.0);
        }
        DensityMode::Comfortable => {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(10.0, 6.0);
        }
        DensityMode::Advanced => {
            style.spacing.item_spacing = egui::vec2(8.0, 7.0);
            style.spacing.button_padding = egui::vec2(10.0, 5.0);
        }
    }
    ctx.set_style(style);
}

pub fn pill(ui: &mut egui::Ui, label: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, fg.linear_multiply(0.55)))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(label).size(11.0).strong().color(fg));
        });
}
