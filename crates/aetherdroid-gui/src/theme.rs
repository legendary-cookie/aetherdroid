//! Unified AetherDroid v1.0 Product Design System Tokens.
//! Restrained cool-graphite surfaces, calm surface hierarchy without boxes-in-boxes,
//! native Windows 11 Segoe UI Variable + Semibold typography, and WCAG AA/AAA verified contrast.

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
            (AccentChoice::AetherBlue, false) => Color32::from_rgb(46, 155, 255), // #2E9BFF (7.18:1 w/ #081018)
            (AccentChoice::AetherBlue, true) => Color32::from_rgb(0, 102, 204), // #0066CC (5.83:1 w/ #FFFFFF)
            (AccentChoice::Indigo, false) => Color32::from_rgb(123, 139, 255),  // #7B8BFF
            (AccentChoice::Indigo, true) => Color32::from_rgb(67, 56, 202),     // #4338CA
            (AccentChoice::Emerald, false) => Color32::from_rgb(52, 211, 153),  // #34D399
            (AccentChoice::Emerald, true) => Color32::from_rgb(4, 120, 87),     // #047857
            (AccentChoice::Amber, false) => Color32::from_rgb(245, 185, 66),    // #F5B942
            (AccentChoice::Amber, true) => Color32::from_rgb(180, 83, 9),       // #B45309
            (AccentChoice::Rose, false) => Color32::from_rgb(251, 113, 133),    // #FB7185
            (AccentChoice::Rose, true) => Color32::from_rgb(190, 18, 60),       // #BE123C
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
            Density::Compact => 8,
            Density::Comfortable => 12,
        }
    }

    pub fn item_gap(self) -> f32 {
        match self {
            Density::Compact => 6.0,
            Density::Comfortable => 9.0,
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
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_hover: Color32,
    pub danger_soft: Color32,
    pub is_light: bool,
}

/// True Segoe UI Semibold font family (never faux-bold distortion).
pub fn semibold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from(FONT_SEMIBOLD)))
}

/// Detect Windows dark/light preference from HKCU Personalize registry key.
pub fn system_prefers_light() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ])
            .creation_flags(CREATE_NO_WINDOW)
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
        accent.linear_multiply(0.86)
    } else {
        Color32::from_rgb(
            accent.r().saturating_add(24),
            accent.g().saturating_add(18),
            accent.b().saturating_add(10),
        )
    };
    let accent_pressed = accent.linear_multiply(0.82);
    let accent_soft = Color32::from_rgba_unmultiplied(
        accent.r(),
        accent.g(),
        accent.b(),
        if is_light { 22 } else { 30 },
    );
    let online = if is_light {
        Color32::from_rgb(4, 120, 87) // #047857 (5.48:1 on white)
    } else {
        Color32::from_rgb(52, 211, 153) // #34D399
    };
    let online_soft = Color32::from_rgba_unmultiplied(
        online.r(),
        online.g(),
        online.b(),
        if is_light { 24 } else { 30 },
    );
    let warn = if is_light {
        Color32::from_rgb(180, 83, 9) // #B45309
    } else {
        Color32::from_rgb(245, 185, 66) // #F5B942
    };
    let warn_soft = Color32::from_rgba_unmultiplied(
        warn.r(),
        warn.g(),
        warn.b(),
        if is_light { 18 } else { 20 },
    );
    let danger = if is_light {
        Color32::from_rgb(185, 28, 28) // #B91C1C (6.47:1 w/ white)
    } else {
        Color32::from_rgb(220, 53, 69) // #DC3545
    };
    let danger_hover = if is_light {
        Color32::from_rgb(153, 27, 27)
    } else {
        Color32::from_rgb(194, 41, 56)
    };
    let danger_soft = Color32::from_rgba_unmultiplied(danger.r(), danger.g(), danger.b(), 28);

    match resolved {
        ThemeMode::Dark | ThemeMode::System => Palette {
            bg: Color32::from_rgb(18, 21, 27),   // #12151B calm graphite canvas
            rail: Color32::from_rgb(14, 17, 22), // #0E1116 quiet chrome rail
            surface: Color32::from_rgb(25, 29, 37), // #191D25 elevated group surface
            surface_elevated: Color32::from_rgb(32, 37, 48), // #202530 modals & popovers
            surface_hover: Color32::from_rgb(37, 43, 55), // #252B37 soft hover fill
            surface_active: Color32::from_rgb(44, 51, 66), // #2C3342 pressed/selected fill
            input_bg: Color32::from_rgb(20, 24, 32), // #141820 recessed input well
            tag_bg: Color32::from_rgb(34, 39, 51), // #222733 borderless pill fill
            divider: Color32::from_rgb(35, 40, 52), // #232834 whisper 1px hairline
            border: Color32::from_rgb(107, 119, 140), // #6B778C (3.86:1 on input_bg, WCAG 1.4.11 >= 3:1)
            border_strong: Color32::from_rgb(138, 152, 176), // #8A98B0 hover/focus stroke
            text: Color32::from_rgb(242, 245, 249),   // #F2F5F9 (15.1:1 on surface)
            text_sec: Color32::from_rgb(184, 194, 209), // #B8C2D1 (8.7:1 on surface)
            muted: Color32::from_rgb(135, 146, 164),  // #8792A4 (5.1:1 on surface)
            disabled: Color32::from_rgb(88, 98, 116), // #586274
            accent,
            accent_hover,
            accent_pressed,
            accent_soft,
            accent_fg: Color32::from_rgb(8, 16, 24), // #081018
            online,
            online_soft,
            warn,
            warn_soft,
            danger,
            danger_hover,
            danger_soft,
            is_light: false,
        },
        ThemeMode::Light => Palette {
            bg: Color32::from_rgb(244, 246, 249), // #F4F6F9 Fluent light canvas
            rail: Color32::from_rgb(236, 239, 244), // #ECEFF4 quiet light chrome
            surface: Color32::WHITE,              // #FFFFFF
            surface_elevated: Color32::WHITE,
            surface_hover: Color32::from_rgb(238, 242, 247), // #EEF2F7
            surface_active: Color32::from_rgb(227, 233, 242), // #E3E9F2
            input_bg: Color32::from_rgb(248, 250, 252),      // #F8FAFC
            tag_bg: Color32::from_rgb(233, 238, 245),        // #E9EEF5
            divider: Color32::from_rgb(228, 233, 240),       // #E4E9F0
            border: Color32::from_rgb(115, 126, 144), // #737E90 (3.89:1 on input_bg, WCAG 1.4.11 >= 3:1)
            border_strong: Color32::from_rgb(86, 98, 118), // #566276 hover/focus stroke
            text: Color32::from_rgb(20, 25, 35),      // #141923 (17.2:1 on white)
            text_sec: Color32::from_rgb(67, 78, 97),  // #434E61 (8.3:1 on white)
            muted: Color32::from_rgb(93, 105, 126),   // #5D697E (5.4:1 on white)
            disabled: Color32::from_rgb(154, 164, 181),
            accent,
            accent_hover,
            accent_pressed,
            accent_soft,
            accent_fg: Color32::WHITE,
            online,
            online_soft,
            warn,
            warn_soft,
            danger,
            danger_hover,
            danger_soft,
            is_light: true,
        },
        ThemeMode::HighContrast => Palette {
            bg: Color32::BLACK,
            rail: Color32::from_rgb(5, 6, 8),
            surface: Color32::from_rgb(15, 18, 24),
            surface_elevated: Color32::from_rgb(22, 27, 36),
            surface_hover: Color32::from_rgb(32, 39, 53),
            surface_active: Color32::from_rgb(42, 51, 69),
            input_bg: Color32::BLACK,
            tag_bg: Color32::from_rgb(29, 35, 48),
            divider: Color32::from_rgb(136, 150, 174),
            border: Color32::from_rgb(196, 208, 227),
            border_strong: Color32::WHITE,
            text: Color32::WHITE,
            text_sec: Color32::from_rgb(229, 236, 246),
            muted: Color32::from_rgb(204, 215, 232),
            disabled: Color32::from_rgb(154, 168, 191),
            accent: Color32::from_rgb(102, 199, 255),
            accent_hover: Color32::from_rgb(140, 214, 255),
            accent_pressed: Color32::from_rgb(72, 178, 240),
            accent_soft: Color32::from_rgba_unmultiplied(102, 199, 255, 50),
            accent_fg: Color32::BLACK,
            online: Color32::from_rgb(74, 222, 128),
            online_soft: Color32::from_rgba_unmultiplied(74, 222, 128, 46),
            warn: Color32::from_rgb(253, 224, 71),
            warn_soft: Color32::from_rgba_unmultiplied(253, 224, 71, 46),
            danger: Color32::from_rgb(248, 113, 113),
            danger_hover: Color32::from_rgb(239, 68, 68),
            danger_soft: Color32::from_rgba_unmultiplied(248, 113, 113, 46),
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

    // Semibold UI typeface for crisp titles, buttons & section headers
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
        offset: [0, 10],
        blur: 28,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_light { 34 } else { 128 }),
    };
    v.popup_shadow = egui::epaint::Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_light { 26 } else { 104 }),
    };
    v.menu_corner_radius = CornerRadius::same(8);
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.accent);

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
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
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
