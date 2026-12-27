//! Unified AetherDroid v0.5.0 Design System Tokens.
//! Exact blueprint palette: #17191E bg · #22252B surface · #343840 border · #36A9F4 accent · #F1F3F5 text.

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Style, Visuals};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
    System,
    HighContrast,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccentChoice {
    AetherBlue,
    Indigo,
    Emerald,
    Amber,
    Rose,
}

impl AccentChoice {
    pub const ALL: [AccentChoice; 5] = [
        AccentChoice::AetherBlue,
        AccentChoice::Indigo,
        AccentChoice::Emerald,
        AccentChoice::Amber,
        AccentChoice::Rose,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AccentChoice::AetherBlue => "Aether Blue",
            AccentChoice::Indigo => "Indigo",
            AccentChoice::Emerald => "Emerald",
            AccentChoice::Amber => "Amber",
            AccentChoice::Rose => "Rose",
        }
    }

    pub fn color(self, light: bool) -> Color32 {
        match (self, light) {
            (AccentChoice::AetherBlue, false) => Color32::from_rgb(54, 169, 244), // #36A9F4 (7.35:1 with #0B1117)
            (AccentChoice::AetherBlue, true) => Color32::from_rgb(3, 105, 161), // #0369A1 (5.93:1 AA with white)
            (AccentChoice::Indigo, false) => Color32::from_rgb(129, 140, 248),  // #818CF8
            (AccentChoice::Indigo, true) => Color32::from_rgb(79, 70, 229),     // #4F46E5
            (AccentChoice::Emerald, false) => Color32::from_rgb(52, 211, 153),  // #34D399
            (AccentChoice::Emerald, true) => Color32::from_rgb(5, 150, 105),    // #059669
            (AccentChoice::Amber, false) => Color32::from_rgb(251, 191, 36),    // #FBBF24
            (AccentChoice::Amber, true) => Color32::from_rgb(180, 83, 9),       // #B45309
            (AccentChoice::Rose, false) => Color32::from_rgb(251, 113, 133),    // #FB7185
            (AccentChoice::Rose, true) => Color32::from_rgb(225, 29, 72),       // #E11D48
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Compact,
    Comfortable,
}

impl Density {
    pub fn row_pad(self) -> i8 {
        match self {
            Density::Compact => 10,
            Density::Comfortable => 14,
        }
    }

    pub fn item_gap(self) -> f32 {
        match self {
            Density::Compact => 6.0,
            Density::Comfortable => 10.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub rail: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_sec: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_fg: Color32,
    pub online: Color32,
    pub online_soft: Color32,
    pub warn: Color32,
    pub danger: Color32,
    pub danger_hover: Color32,
    pub is_light: bool,
}

/// Detect Windows dark/light preference from HKCU Personalize registry key.
pub fn system_prefers_light() -> bool {
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ])
            .output()
        {
            let txt = String::from_utf8_lossy(&out.stdout);
            if txt.contains("0x1") {
                return true;
            }
        }
    }
    false
}

pub fn palette(mode: ThemeMode, accent_choice: AccentChoice) -> Palette {
    let resolved = match mode {
        ThemeMode::System => {
            if system_prefers_light() {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            }
        }
        other => other,
    };

    let is_light = resolved == ThemeMode::Light;
    let accent = accent_choice.color(is_light);
    let accent_soft = Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 36);
    let online = if is_light {
        Color32::from_rgb(4, 120, 87) // #047857 (5.48:1 AA on white)
    } else {
        Color32::from_rgb(52, 211, 153)
    };
    let online_soft = Color32::from_rgba_unmultiplied(online.r(), online.g(), online.b(), 34);

    match resolved {
        ThemeMode::Dark | ThemeMode::System => Palette {
            bg: Color32::from_rgb(23, 25, 30),            // #17191E
            rail: Color32::from_rgb(19, 21, 26),          // #13151A
            surface: Color32::from_rgb(34, 37, 43),       // #22252B
            surface_hover: Color32::from_rgb(44, 48, 56), // #2C3038
            border: Color32::from_rgb(52, 56, 64),        // #343840
            border_strong: Color32::from_rgb(72, 78, 90),
            text: Color32::from_rgb(241, 243, 245), // #F1F3F5
            text_sec: Color32::from_rgb(198, 205, 214),
            muted: Color32::from_rgb(154, 163, 176), // #9AA3B0 (6.2:1 on #22252B)
            accent,
            accent_soft,
            accent_fg: Color32::from_rgb(11, 17, 23), // #0B1117 (>7:1 WCAG AAA on #36A9F4)
            online,
            online_soft,
            warn: Color32::from_rgb(251, 191, 36),
            danger: Color32::from_rgb(185, 28, 28), // #B91C1C (6.47:1 AA with white)
            danger_hover: Color32::from_rgb(153, 27, 27), // #991B1B (8.31:1 AAA with white)
            is_light: false,
        },
        ThemeMode::Light => Palette {
            bg: Color32::from_rgb(244, 246, 248),   // #F4F6F8
            rail: Color32::from_rgb(235, 238, 242), // #EBEEF2
            surface: Color32::WHITE,
            surface_hover: Color32::from_rgb(238, 242, 246),
            border: Color32::from_rgb(213, 220, 228),
            border_strong: Color32::from_rgb(176, 186, 198),
            text: Color32::from_rgb(17, 24, 39),
            text_sec: Color32::from_rgb(55, 65, 81),
            muted: Color32::from_rgb(75, 85, 99),
            accent,
            accent_soft,
            accent_fg: Color32::WHITE,
            online,
            online_soft,
            warn: Color32::from_rgb(180, 83, 9),
            danger: Color32::from_rgb(185, 28, 28),
            danger_hover: Color32::from_rgb(153, 27, 27),
            is_light: true,
        },
        ThemeMode::HighContrast => Palette {
            bg: Color32::BLACK,
            rail: Color32::from_rgb(8, 10, 14),
            surface: Color32::from_rgb(16, 19, 24),
            surface_hover: Color32::from_rgb(30, 35, 44),
            border: Color32::from_rgb(148, 163, 184),
            border_strong: Color32::WHITE,
            text: Color32::WHITE,
            text_sec: Color32::from_rgb(226, 232, 240),
            muted: Color32::from_rgb(203, 213, 225),
            accent: Color32::from_rgb(96, 197, 255),
            accent_soft: Color32::from_rgba_unmultiplied(96, 197, 255, 44),
            accent_fg: Color32::BLACK,
            online: Color32::from_rgb(74, 222, 128),
            online_soft: Color32::from_rgba_unmultiplied(74, 222, 128, 44),
            warn: Color32::from_rgb(253, 224, 71),
            danger: Color32::from_rgb(185, 28, 28),
            danger_hover: Color32::from_rgb(153, 27, 27),
            is_light: false,
        },
    }
}

pub fn install_native_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let ui_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];
    for path in ui_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("native_ui".into(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "native_ui".into());
            break;
        }
    }
    let mono_candidates = [
        r"C:\Windows\Fonts\consola.ttf",
        r"C:\Windows\Fonts\CascadiaMono.ttf",
    ];
    for path in mono_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("native_mono".into(), Arc::new(FontData::from_owned(bytes)));
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "native_mono".into());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

pub fn apply_theme(
    ctx: &egui::Context,
    p: &Palette,
    density: Density,
    font_scale: f32,
    reduced_motion: bool,
) {
    let mut style = Style::default();
    let mut v = if p.is_light {
        Visuals::light()
    } else {
        Visuals::dark()
    };

    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.faint_bg_color = p.rail;
    v.extreme_bg_color = p.bg;
    v.override_text_color = Some(p.text);
    v.window_corner_radius = CornerRadius::same(10);
    v.window_stroke = Stroke::new(1.0, p.border);
    v.menu_corner_radius = CornerRadius::same(8);
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.accent);

    v.widgets.noninteractive.bg_fill = p.surface;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    v.widgets.inactive.bg_fill = p.surface;
    v.widgets.inactive.weak_bg_fill = p.surface;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.corner_radius = CornerRadius::same(6);

    v.widgets.hovered.bg_fill = p.surface_hover;
    v.widgets.hovered.weak_bg_fill = p.surface_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.corner_radius = CornerRadius::same(6);

    v.widgets.active.bg_fill = p.accent_soft;
    v.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.active.corner_radius = CornerRadius::same(6);

    style.visuals = v;
    style.animation_time = if reduced_motion { 0.0 } else { 0.10 };
    let gap = density.item_gap();
    style.spacing.item_spacing = egui::vec2(gap, gap);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    style.spacing.interact_size = egui::vec2(32.0, 30.0);

    let sc = font_scale.clamp(0.85, 1.35);
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(18.0 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(13.5 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.0 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(11.5 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new(12.0 * sc, FontFamily::Monospace),
    );

    ctx.set_style(style);
}
