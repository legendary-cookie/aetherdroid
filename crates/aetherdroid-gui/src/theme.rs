//! Unified AetherDroid v0.8.0 Fluent-Inspired Native Design Tokens.
//! Restrained neutral charcoal surfaces, subtle separation without boxes-in-boxes,
//! native Segoe UI Variable / Semibold typography, and WCAG AA/AAA contrast.

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, Style, Visuals,
};
use std::sync::Arc;

pub const FONT_SEMIBOLD: &str = "semibold";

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
            (AccentChoice::AetherBlue, false) => Color32::from_rgb(54, 169, 244), // #36A9F4
            (AccentChoice::AetherBlue, true) => Color32::from_rgb(0, 103, 192), // #0067C0 (Win11 Fluent Blue)
            (AccentChoice::Indigo, false) => Color32::from_rgb(129, 140, 248),
            (AccentChoice::Indigo, true) => Color32::from_rgb(79, 70, 229),
            (AccentChoice::Emerald, false) => Color32::from_rgb(52, 211, 153),
            (AccentChoice::Emerald, true) => Color32::from_rgb(5, 150, 105),
            (AccentChoice::Amber, false) => Color32::from_rgb(251, 191, 36),
            (AccentChoice::Amber, true) => Color32::from_rgb(180, 83, 9),
            (AccentChoice::Rose, false) => Color32::from_rgb(251, 113, 133),
            (AccentChoice::Rose, true) => Color32::from_rgb(225, 29, 72),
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
    pub surface_elevated: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub input_bg: Color32,
    pub tag_bg: Color32,
    pub divider: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_sec: Color32,
    pub muted: Color32,
    pub disabled: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_pressed: Color32,
    pub accent_soft: Color32,
    pub accent_fg: Color32,
    pub online: Color32,
    pub online_soft: Color32,
    pub warn: Color32,
    pub danger: Color32,
    pub danger_hover: Color32,
    pub danger_soft: Color32,
    pub is_light: bool,
}

/// Helper for true Segoe UI Semibold font family.
pub fn semibold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(FONT_SEMIBOLD)))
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
    let accent_hover = if is_light {
        accent.linear_multiply(0.88)
    } else {
        Color32::from_rgb(
            accent.r().saturating_add(18),
            accent.g().saturating_add(16),
            accent.b().saturating_add(12),
        )
    };
    let accent_pressed = accent.linear_multiply(0.80);
    let accent_soft = Color32::from_rgba_unmultiplied(
        accent.r(),
        accent.g(),
        accent.b(),
        if is_light { 24 } else { 32 },
    );
    let online = if is_light {
        Color32::from_rgb(15, 123, 15) // Windows Fluent Success Green
    } else {
        Color32::from_rgb(87, 217, 163)
    };
    let online_soft = Color32::from_rgba_unmultiplied(online.r(), online.g(), online.b(), 28);
    let warn = if is_light {
        Color32::from_rgb(157, 93, 0)
    } else {
        Color32::from_rgb(252, 225, 0)
    };
    let danger = Color32::from_rgb(196, 43, 28);
    let danger_hover = Color32::from_rgb(168, 34, 21);
    let danger_soft = Color32::from_rgba_unmultiplied(danger.r(), danger.g(), danger.b(), 28);

    match resolved {
        ThemeMode::Dark | ThemeMode::System => Palette {
            bg: Color32::from_rgb(20, 22, 27), // #14161B calm Linear/Fluent dark canvas
            rail: Color32::from_rgb(16, 18, 22), // #101216 quiet navigation rail
            surface: Color32::from_rgb(29, 32, 39), // #1D2027 elevated settings/list surface
            surface_elevated: Color32::from_rgb(35, 39, 48), // #232730 modals & popovers
            surface_hover: Color32::from_rgb(41, 45, 55), // #292D37 soft hover fill
            surface_active: Color32::from_rgb(48, 53, 65), // #303541 pressed/selected fill
            input_bg: Color32::from_rgb(24, 27, 33), // #181B21 recessed control well
            tag_bg: Color32::from_rgb(38, 42, 52), // #262A34 flat MuMu metadata chip
            divider: Color32::from_rgb(38, 42, 52), // #262A34 whisper hairline
            border: Color32::from_rgb(47, 53, 66), // #2F3542 subtle outer stroke
            border_strong: Color32::from_rgb(66, 74, 92),
            text: Color32::from_rgb(243, 245, 248), // #F3F5F8
            text_sec: Color32::from_rgb(196, 203, 214), // #C4CBD6
            muted: Color32::from_rgb(144, 153, 168), // #9099A8
            disabled: Color32::from_rgb(92, 100, 114),
            accent,
            accent_hover,
            accent_pressed,
            accent_soft,
            accent_fg: Color32::from_rgb(10, 16, 22),
            online,
            online_soft,
            warn,
            danger,
            danger_hover,
            danger_soft,
            is_light: false,
        },
        ThemeMode::Light => Palette {
            bg: Color32::from_rgb(243, 245, 248), // #F3F5F8 Fluent Mica light
            rail: Color32::from_rgb(235, 239, 245), // #EBEFF5
            surface: Color32::WHITE,
            surface_elevated: Color32::WHITE,
            surface_hover: Color32::from_rgb(240, 243, 248),
            surface_active: Color32::from_rgb(229, 235, 244),
            input_bg: Color32::from_rgb(250, 251, 253),
            tag_bg: Color32::from_rgb(238, 241, 246),
            divider: Color32::from_rgb(228, 232, 240),
            border: Color32::from_rgb(212, 219, 230),
            border_strong: Color32::from_rgb(168, 178, 194),
            text: Color32::from_rgb(24, 28, 36),
            text_sec: Color32::from_rgb(62, 70, 84),
            muted: Color32::from_rgb(100, 110, 126),
            disabled: Color32::from_rgb(156, 164, 178),
            accent,
            accent_hover,
            accent_pressed,
            accent_soft,
            accent_fg: Color32::WHITE,
            online,
            online_soft,
            warn,
            danger,
            danger_hover,
            danger_soft,
            is_light: true,
        },
        ThemeMode::HighContrast => Palette {
            bg: Color32::BLACK,
            rail: Color32::from_rgb(8, 10, 14),
            surface: Color32::from_rgb(18, 20, 26),
            surface_elevated: Color32::from_rgb(24, 27, 34),
            surface_hover: Color32::from_rgb(36, 40, 50),
            surface_active: Color32::from_rgb(46, 52, 64),
            input_bg: Color32::BLACK,
            tag_bg: Color32::from_rgb(32, 36, 46),
            divider: Color32::from_rgb(120, 132, 152),
            border: Color32::from_rgb(176, 188, 208),
            border_strong: Color32::WHITE,
            text: Color32::WHITE,
            text_sec: Color32::from_rgb(232, 238, 246),
            muted: Color32::from_rgb(206, 216, 230),
            disabled: Color32::from_rgb(138, 148, 164),
            accent: Color32::from_rgb(96, 197, 255),
            accent_hover: Color32::from_rgb(130, 212, 255),
            accent_pressed: Color32::from_rgb(66, 174, 240),
            accent_soft: Color32::from_rgba_unmultiplied(96, 197, 255, 48),
            accent_fg: Color32::BLACK,
            online: Color32::from_rgb(74, 222, 128),
            online_soft: Color32::from_rgba_unmultiplied(74, 222, 128, 44),
            warn: Color32::from_rgb(253, 224, 71),
            danger: Color32::from_rgb(220, 53, 69),
            danger_hover: Color32::from_rgb(190, 38, 52),
            danger_soft: Color32::from_rgba_unmultiplied(220, 53, 69, 44),
            is_light: false,
        },
    }
}

pub fn install_native_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    // Primary UI typeface: Segoe UI Variable (Windows 11 native) -> Segoe UI fallback
    let ui_candidates = [
        r"C:\Windows\Fonts\SegUIVar.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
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

    // Semibold UI typeface for crisp titles, buttons & section headers (never faux bold!)
    let sb_candidates = [
        r"C:\Windows\Fonts\seguisb.ttf",
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\segoeui.ttf",
    ];
    for path in sb_candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("native_sb".into(), Arc::new(FontData::from_owned(bytes)));
            fonts.families.insert(
                FontFamily::Name(Arc::from(FONT_SEMIBOLD)),
                vec!["native_sb".into(), "native_ui".into()],
            );
            break;
        }
    }

    let mono_candidates = [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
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
    v.window_fill = p.surface_elevated;
    v.faint_bg_color = p.rail;
    v.extreme_bg_color = p.input_bg;
    v.override_text_color = Some(p.text);
    v.window_corner_radius = CornerRadius::same(10);
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_light { 36 } else { 110 }),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 14,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_light { 28 } else { 96 }),
    };
    v.menu_corner_radius = CornerRadius::same(8);
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.accent);

    // Subtle non-boxy defaults for any egui internals (scrollbars, context menus, text cursors)
    v.widgets.noninteractive.bg_fill = p.surface;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.divider);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    v.widgets.inactive.bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.inactive.corner_radius = CornerRadius::same(6);

    v.widgets.hovered.bg_fill = p.surface_hover;
    v.widgets.hovered.weak_bg_fill = p.surface_hover;
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.hovered.corner_radius = CornerRadius::same(6);

    v.widgets.active.bg_fill = p.surface_active;
    v.widgets.active.weak_bg_fill = p.surface_active;
    v.widgets.active.bg_stroke = Stroke::NONE;
    v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.active.corner_radius = CornerRadius::same(6);

    v.widgets.open.bg_fill = p.surface_hover;
    v.widgets.open.weak_bg_fill = p.surface_hover;
    v.widgets.open.bg_stroke = Stroke::new(1.0, p.border);
    v.widgets.open.fg_stroke = Stroke::new(1.0, p.text);
    v.widgets.open.corner_radius = CornerRadius::same(6);

    style.visuals = v;
    style.animation_time = if reduced_motion { 0.0 } else { 0.12 };
    let gap = density.item_gap();
    style.spacing.item_spacing = egui::vec2(gap, gap);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.interact_size = egui::vec2(28.0, 28.0);
    style.spacing.menu_margin = egui::Margin::same(6);
    style.spacing.scroll = egui::style::ScrollStyle::floating();

    let sc = font_scale.clamp(0.85, 1.35);
    style.text_styles.insert(
        egui::TextStyle::Heading,
        FontId::new(17.0 * sc, FontFamily::Name(Arc::from(FONT_SEMIBOLD))),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(13.0 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::new(13.0 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        FontId::new(11.5 * sc, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        FontId::new(12.0 * sc, FontFamily::Monospace),
    );

    ctx.set_style(style);
}
