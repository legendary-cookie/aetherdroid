//! Compact, restrained native controls matching the MuMuPlayer / LDPlayer blueprints.
//! Zero speedometer gauges, zero decorative graphs, locked 6-10px radii, WCAG AA/AAA contrast & focus rings.

use crate::icons::{paint_icon, Icon};
use crate::theme::Palette;
use egui::{Color32, CornerRadius, Pos2, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};

/// Primary solid accent CTA button (`#36A9F4`, 8px radius, 34px height, WCAG AA/AAA text + focus ring).
pub fn accent_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let text_w = label.len() as f32 * 7.3;
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new((text_w + icon_w + 26.0).max(96.0), 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.is_pointer_button_down_on() {
        p.accent.linear_multiply(0.84)
    } else if resp.hovered() {
        if p.is_light {
            // Darken on light theme hover so white text stays >= 7.5:1 AAA
            p.accent.linear_multiply(0.85)
        } else {
            Color32::from_rgb(
                p.accent.r().saturating_add(16),
                p.accent.g().saturating_add(16),
                p.accent.b().saturating_add(16),
            )
        }
    } else {
        p.accent
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(10),
            Stroke::new(2.0, p.text),
            egui::StrokeKind::Outside,
        );
    }

    let mut cx = rect.left() + 13.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 7.0, rect.center().y), Vec2::splat(15.0));
        paint_icon(ui.painter(), ir, ic, p.accent_fg);
        cx += 20.0;
    }
    ui.painter().text(
        Pos2::new(cx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        p.accent_fg,
    );
    resp
}

/// Restrained secondary button (`#22252B`, 1px `#343840` border, 8px radius, 34px height).
pub fn secondary_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let text_w = label.len() as f32 * 7.2;
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new((text_w + icon_w + 24.0).max(76.0), 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.hovered() {
        p.surface_hover
    } else {
        p.surface
    };
    let border = if resp.hovered() {
        p.border_strong
    } else {
        p.border
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(10),
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }

    let mut cx = rect.left() + 12.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 7.0, rect.center().y), Vec2::splat(15.0));
        paint_icon(ui.painter(), ir, ic, p.text_sec);
        cx += 20.0;
    }
    ui.painter().text(
        Pos2::new(cx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        p.text,
    );
    resp
}

/// Destructive CTA button (`#B91C1C` / `#991B1B` hover, white text >= 6.47:1 AA/AAA).
pub fn danger_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let text_w = label.len() as f32 * 7.3;
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new((text_w + icon_w + 26.0).max(96.0), 34.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.hovered() {
        p.danger_hover
    } else {
        p.danger
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(10),
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }
    let mut cx = rect.left() + 13.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 7.0, rect.center().y), Vec2::splat(15.0));
        paint_icon(ui.painter(), ir, ic, Color32::WHITE);
        cx += 20.0;
    }
    ui.painter().text(
        Pos2::new(cx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.0),
        Color32::WHITE,
    );
    resp
}

/// Compact 34x34 rounded-square icon action button (matches Device Manager Open/Play & toolbar buttons).
pub fn icon_square_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    fill: Color32,
    fg: Color32,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    let bg = if resp.hovered() {
        Color32::from_rgba_unmultiplied(
            fill.r().saturating_add(14),
            fill.g().saturating_add(14),
            fill.b().saturating_add(14),
            fill.a().max(210),
        )
    } else {
        fill
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(9),
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }
    paint_icon(ui.painter(), rect.shrink(8.5), icon, fg);
    resp.on_hover_text(tooltip)
}

/// Subtle ghost icon button (for top bar, search/view toggles, `...` menu, emulator side rail).
pub fn icon_ghost_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    active: bool,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    if active || resp.hovered() {
        let bg = if active {
            p.accent_soft
        } else {
            p.surface_hover
        };
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(6),
            Stroke::new(1.5, p.accent),
            egui::StrokeKind::Inside,
        );
    }
    let fg = if active {
        p.accent
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    paint_icon(ui.painter(), rect.shrink(7.5), icon, fg);
    resp.on_hover_text(tooltip)
}

/// MuMuPlayer-style segmented option button (Android 14/15, Landscape/Portrait, Grid/Cascade).
pub fn segment_btn(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> Response {
    let w = (label.len() as f32 * 7.6 + 24.0).max(76.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    let bg = if active {
        p.surface_hover
    } else if resp.hovered() {
        p.surface
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    if active {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.border_strong),
            egui::StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.5),
            CornerRadius::same(9),
            Stroke::new(1.5, p.accent),
            egui::StrokeKind::Outside,
        );
    }
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(13.0),
        if active { p.text } else { p.muted },
    );
    resp
}

/// Clean horizontal setting row (matches MuMuPlayer/LDPlayer Device Settings screenshot).
pub fn setting_row(ui: &mut Ui, p: &Palette, label: &str, right: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(14, 9))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(label).size(13.5).color(p.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
            });
        });
    ui.add_space(6.0);
}

/// Native-style Windows title-bar control button (Minimize / Maximize / Close).
pub fn win_control_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    is_close: bool,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(38.0, 30.0), Sense::click());
    if resp.hovered() {
        let bg = if is_close {
            Color32::from_rgb(196, 43, 28)
        } else {
            p.surface_hover
        };
        ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    }
    let fg = if resp.hovered() && is_close {
        Color32::WHITE
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    paint_icon(ui.painter(), rect.shrink2(Vec2::new(11.0, 7.0)), icon, fg);
    resp.on_hover_text(tooltip)
}

/// Clean custom 16x16 square checkbox with crisp vector checkmark (MuMu / LDPlayer polish).
pub fn compact_checkbox(ui: &mut Ui, p: &Palette, checked: &mut bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
    }
    let bg = if *checked {
        p.accent
    } else if resp.hovered() {
        p.surface_hover
    } else {
        p.bg
    };
    let border = if *checked {
        p.accent
    } else if resp.hovered() {
        p.border_strong
    } else {
        p.border
    };
    ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.2, border),
        egui::StrokeKind::Inside,
    );
    if *checked {
        let s = Stroke::new(1.8, p.accent_fg);
        let p1 = Pos2::new(rect.left() + 3.5, rect.center().y + 0.5);
        let p2 = Pos2::new(rect.center().x - 1.0, rect.bottom() - 3.8);
        let p3 = Pos2::new(rect.right() - 3.2, rect.top() + 4.2);
        ui.painter().line_segment([p1, p2], s);
        ui.painter().line_segment([p2, p3], s);
    }
    resp
}

/// Invisible 5px edge/corner resize handles for frameless `.with_decorations(false)` windows.
pub fn handle_frameless_resize(ctx: &egui::Context) {
    if ctx.input(|i| i.viewport().maximized.unwrap_or(false)) {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let rect = ctx.screen_rect();
    let m = 6.0;
    let left = pos.x <= rect.left() + m;
    let right = pos.x >= rect.right() - m;
    let top = pos.y <= rect.top() + m;
    let bottom = pos.y >= rect.bottom() - m;

    let dir = match (left, right, top, bottom) {
        (true, _, true, _) => Some((
            egui::ResizeDirection::NorthWest,
            egui::CursorIcon::ResizeNwSe,
        )),
        (_, true, true, _) => Some((
            egui::ResizeDirection::NorthEast,
            egui::CursorIcon::ResizeNeSw,
        )),
        (true, _, _, true) => Some((
            egui::ResizeDirection::SouthWest,
            egui::CursorIcon::ResizeNeSw,
        )),
        (_, true, _, true) => Some((
            egui::ResizeDirection::SouthEast,
            egui::CursorIcon::ResizeNwSe,
        )),
        (true, _, _, _) => Some((
            egui::ResizeDirection::West,
            egui::CursorIcon::ResizeHorizontal,
        )),
        (_, true, _, _) => Some((
            egui::ResizeDirection::East,
            egui::CursorIcon::ResizeHorizontal,
        )),
        (_, _, true, _) => Some((
            egui::ResizeDirection::North,
            egui::CursorIcon::ResizeVertical,
        )),
        (_, _, _, true) => Some((
            egui::ResizeDirection::South,
            egui::CursorIcon::ResizeVertical,
        )),
        _ => None,
    };

    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
        }
    }
}
