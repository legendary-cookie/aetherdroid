//! Compatibility adapter delegating widget helpers to the v1.0 Fluent Component System (`components.rs`)
//! plus native Windows 11 caption controls and frameless resize handles.

use crate::components::{
    circle_action_button, fluent_checkbox, icon_button, primary_button, secondary_button,
};
use crate::icons::{paint_icon, Icon};
use crate::theme::Palette;
use egui::{Color32, CornerRadius, Response, Sense, Ui, Vec2};

pub fn accent_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    primary_button(ui, p, icon, label, true)
}

pub fn secondary_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    secondary_button(ui, p, icon, label, true)
}

pub fn icon_square_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    fill: Color32,
    fg: Color32,
    tooltip: &str,
) -> Response {
    circle_action_button(ui, p, icon, fill, fg, tooltip)
}

pub fn icon_ghost_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    active: bool,
    tooltip: &str,
) -> Response {
    icon_button(ui, p, icon, active, tooltip)
}

/// Authentic Windows 11 caption control button (42x32 hit target, crisp 10px optical glyph).
pub fn win_control_btn(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    is_close: bool,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(42.0, 32.0), Sense::click());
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
        p.text_sec
    };
    let icon_rect = egui::Rect::from_center_size(rect.center(), Vec2::splat(14.0));
    paint_icon(ui.painter(), icon_rect, icon, fg);
    resp.on_hover_text(tooltip)
}

pub fn compact_checkbox(ui: &mut Ui, p: &Palette, checked: &mut bool) -> Response {
    fluent_checkbox(ui, p, checked, None)
}

/// Invisible 6px edge/corner resize handles for frameless `.with_decorations(false)` windows.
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
