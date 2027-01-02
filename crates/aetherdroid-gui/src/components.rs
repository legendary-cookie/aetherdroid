//! AetherDroid v0.8.0 — Professional Native Rust Fluent Component System.
//!
//! Designed around MuMuPlayer/LDPlayer workflows with Windows 11 Fluent + Linear polish:
//! - True measured typography via `ui.fonts_mut` (Segoe UI Variable + Semibold)
//! - Subtle surface separation (NO boxes inside boxes, NO 4-sided borders on every row)
//! - Zero default-looking egui checkboxes, radios, sliders, comboboxes, or `"X"` buttons
//! - Consistent 32px control height, 6-8px radii, animated Fluent toggles & focus rings
//! - Includes standalone QA Component Showcase (`--component-showcase`, never shown in normal nav).

use crate::icons::{paint_icon, Icon};
use crate::theme::{semibold_font, Palette};
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Layout, Margin, Pos2, Rect, Response, RichText,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, WidgetType,
};

pub const CTRL_H: f32 = 30.0;
pub const RADIUS_SM: u8 = 5;
pub const RADIUS_MD: u8 = 6;
pub const RADIUS_LG: u8 = 8;

/// Render a high-visibility WCAG 2.4.7 keyboard focus ring around any focused Fluent control.
fn paint_focus_ring(ui: &Ui, rect: Rect, radius: u8, p: &Palette, on_accent: bool) {
    let col = if on_accent { p.text } else { p.accent };
    ui.painter().rect_stroke(
        rect.expand(2.0),
        CornerRadius::same(radius.saturating_add(2)),
        Stroke::new(2.0, col),
        StrokeKind::Outside,
    );
}

/// True when the user activates a keyboard-focused custom control via Space or Enter.
fn keyboard_activated(ui: &Ui, resp: &Response) -> bool {
    resp.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Space) || i.key_pressed(egui::Key::Enter))
}

/// Measure exact proportional text width so buttons & pills never clip or leave awkward gaps.
fn measure_text(ui: &mut Ui, text: &str, font: FontId) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    })
}

/// Hairline horizontal divider (whisper-quiet 1px separation).
pub fn hairline(ui: &mut Ui, p: &Palette) {
    let w = ui.available_width().max(1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::ZERO, p.divider);
}

/// Quiet section heading above a grouped Windows 11 Fluent settings card.
pub fn section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(semibold_font(12.5))
            .color(p.text_sec),
    );
    ui.add_space(6.0);
}

/// Primary accent button (Fluent filled CTA, 32px height, measured width, crisp hover/press/disabled).
pub fn primary_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> Response {
    let font = semibold_font(13.0);
    let tw = measure_text(ui, label, font.clone());
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new((tw + icon_w + 28.0).max(88.0), CTRL_H);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );

    let bg = if !enabled {
        p.surface_hover
    } else if resp.is_pointer_button_down_on() {
        p.accent_pressed
    } else if resp.hovered() {
        p.accent_hover
    } else {
        p.accent
    };
    let fg = if enabled { p.accent_fg } else { p.disabled };

    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    if enabled && resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, true);
    }

    let content_w = tw + icon_w;
    let mut x = rect.center().x - content_w * 0.5;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(14.5));
        paint_icon(ui.painter(), ir, ic, fg);
        x += 20.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    resp
}

/// Restrained Fluent secondary button (subtle elevated surface + quiet hairline border).
pub fn secondary_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Option<Icon>,
    label: &str,
    enabled: bool,
) -> Response {
    let font = FontId::proportional(13.0);
    let tw = measure_text(ui, label, font.clone());
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new((tw + icon_w + 24.0).max(74.0), CTRL_H);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );

    let bg = if !enabled {
        p.input_bg
    } else if resp.is_pointer_button_down_on() {
        p.surface_active
    } else if resp.hovered() {
        p.surface_hover
    } else {
        p.surface
    };
    let stroke = if enabled && resp.hovered() {
        p.border_strong
    } else {
        p.border
    };
    let fg = if enabled { p.text } else { p.disabled };

    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(RADIUS_MD),
        Stroke::new(1.0, stroke),
        StrokeKind::Inside,
    );
    if enabled && resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }

    let content_w = tw + icon_w;
    let mut x = rect.center().x - content_w * 0.5;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(14.5));
        paint_icon(
            ui.painter(),
            ir,
            ic,
            if enabled { p.text_sec } else { p.disabled },
        );
        x += 20.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    resp
}

/// Borderless subtle/ghost text button (transparent at rest, soft surface fill on hover).
pub fn subtle_button(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let font = FontId::proportional(13.0);
    let tw = measure_text(ui, label, font.clone());
    let icon_w = if icon.is_some() { 19.0 } else { 0.0 };
    let size = Vec2::new((tw + icon_w + 18.0).max(52.0), 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.is_pointer_button_down_on() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), p.surface_active);
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), p.surface_hover);
    }
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }
    let fg = if resp.hovered() { p.text } else { p.text_sec };
    let mut x = rect.left() + 9.0;
    if let Some(ic) = icon {
        paint_icon(
            ui.painter(),
            Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(14.0)),
            ic,
            fg,
        );
        x += 19.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    resp
}

/// Destructive CTA button.
pub fn danger_button(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let font = semibold_font(13.0);
    let tw = measure_text(ui, label, font.clone());
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let size = Vec2::new((tw + icon_w + 26.0).max(88.0), CTRL_H);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.hovered() {
        p.danger_hover
    } else {
        p.danger
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, true);
    }
    let content_w = tw + icon_w;
    let mut x = rect.center().x - content_w * 0.5;
    if let Some(ic) = icon {
        paint_icon(
            ui.painter(),
            Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(14.5)),
            ic,
            Color32::WHITE,
        );
        x += 20.0;
    }
    ui.painter().text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        Color32::WHITE,
    );
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    resp
}

/// Clean borderless 30x30 icon button (hover fill, optional active tint).
pub fn icon_button(ui: &mut Ui, p: &Palette, icon: Icon, active: bool, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::click());
    if active || resp.hovered() {
        let bg = if active {
            p.accent_soft
        } else if resp.is_pointer_button_down_on() {
            p.surface_active
        } else {
            p.surface_hover
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    }
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }
    let fg = if active {
        p.accent
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    paint_icon(ui.painter(), rect.shrink(7.0), icon, fg);
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), active, tooltip));
    resp.on_hover_text(tooltip)
}

/// MuMuPlayer-exact crisp 32px circular Play / Open action button.
pub fn circle_action_button(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    fill: Color32,
    fg: Color32,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
    let bg = if resp.is_pointer_button_down_on() {
        fill.linear_multiply(0.84)
    } else if resp.hovered() {
        if p.is_light {
            fill.linear_multiply(0.88)
        } else {
            Color32::from_rgba_unmultiplied(
                fill.r().saturating_add(16),
                fill.g().saturating_add(16),
                fill.b().saturating_add(16),
                fill.a().max(220),
            )
        }
    } else {
        fill
    };
    ui.painter().circle_filled(rect.center(), 16.0, bg);
    if resp.has_focus() {
        ui.painter()
            .circle_stroke(rect.center(), 18.0, Stroke::new(2.0, p.accent));
    }
    paint_icon(ui.painter(), rect.shrink(8.5), icon, fg);
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), tooltip));
    resp.on_hover_text(tooltip)
}

/// Clean dialog close vector icon button (replaces every ugly `ui.small_button("X")`).
pub fn close_icon_button(ui: &mut Ui, p: &Palette) -> Response {
    icon_button(ui, p, Icon::Close, false, "Close (Esc)")
}

/// Windows 11 Fluent animated pill toggle switch (`40x20`, smooth animated thumb + keyboard/a11y support).
pub fn toggle_switch(ui: &mut Ui, p: &Palette, value: &mut bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(40.0, 20.0), Sense::click());
    if resp.clicked() || keyboard_activated(ui, &resp) {
        *value = !*value;
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *value);
    let track_bg = if *value {
        if resp.hovered() {
            p.accent_hover
        } else {
            p.accent
        }
    } else if resp.hovered() {
        p.surface_hover
    } else {
        p.input_bg
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(10), track_bg);
    if !*value {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(
                1.0,
                if resp.hovered() {
                    p.border_strong
                } else {
                    p.border
                },
            ),
            StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        paint_focus_ring(ui, rect, 10, p, false);
    }
    let knob_r = if resp.is_pointer_button_down_on() {
        7.0
    } else {
        6.2
    };
    let cx = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), t);
    let knob_col = if *value { p.accent_fg } else { p.text_sec };
    ui.painter()
        .circle_filled(Pos2::new(cx, rect.center().y), knob_r, knob_col);
    resp.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            ui.is_enabled(),
            *value,
            if *value {
                "Toggle switch on"
            } else {
                "Toggle switch off"
            },
        )
    });
    resp
}

/// Crisp 18x18 Fluent checkbox with vector checkmark (single measured bounding box — zero collision in RTL/LTR rows!).
pub fn fluent_checkbox(
    ui: &mut Ui,
    p: &Palette,
    checked: &mut bool,
    label: Option<&str>,
) -> Response {
    let font = FontId::proportional(13.0);
    let label_w = label
        .map(|txt| measure_text(ui, txt, font.clone()) + 8.0)
        .unwrap_or(0.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(18.0 + label_w, 20.0), Sense::click());
    if resp.clicked() || keyboard_activated(ui, &resp) {
        *checked = !*checked;
    }
    let box_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - 9.0),
        Vec2::splat(18.0),
    );
    let bg = if *checked {
        if resp.hovered() {
            p.accent_hover
        } else {
            p.accent
        }
    } else if resp.hovered() {
        p.surface_hover
    } else {
        p.input_bg
    };
    let border = if *checked {
        p.accent
    } else if resp.hovered() {
        p.border_strong
    } else {
        p.border
    };
    ui.painter()
        .rect_filled(box_rect, CornerRadius::same(4), bg);
    ui.painter().rect_stroke(
        box_rect,
        CornerRadius::same(4),
        Stroke::new(1.1, border),
        StrokeKind::Inside,
    );
    if resp.has_focus() {
        paint_focus_ring(ui, box_rect, 4, p, false);
    }
    if *checked {
        paint_icon(ui.painter(), box_rect.shrink(3.0), Icon::Check, p.accent_fg);
    }
    if let Some(txt) = label {
        ui.painter().text(
            Pos2::new(box_rect.right() + 7.0, rect.center().y),
            Align2::LEFT_CENTER,
            txt,
            font,
            p.text,
        );
    }
    resp.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            ui.is_enabled(),
            *checked,
            label.unwrap_or("Select item"),
        )
    });
    resp
}

/// Clean Fluent radio option row (replaces default `ui.radio`!).
pub fn fluent_radio_row(
    ui: &mut Ui,
    p: &Palette,
    selected: bool,
    title: &str,
    subtitle: &str,
) -> Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 34.0), Sense::click());
    if selected || resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(RADIUS_MD),
            if selected { p.surface_hover } else { p.surface },
        );
    }
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }
    let cc = Pos2::new(rect.left() + 16.0, rect.center().y);
    if selected {
        ui.painter().circle_filled(cc, 7.5, p.accent);
        ui.painter().circle_filled(cc, 3.2, p.accent_fg);
    } else {
        ui.painter().circle_filled(cc, 7.5, p.input_bg);
        ui.painter().circle_stroke(
            cc,
            7.5,
            Stroke::new(
                1.2,
                if resp.hovered() {
                    p.border_strong
                } else {
                    p.border
                },
            ),
        );
    }
    let tx = rect.left() + 34.0;
    let t_font = semibold_font(13.0);
    let tw = measure_text(ui, title, t_font.clone());
    ui.painter().text(
        Pos2::new(tx, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        t_font,
        p.text,
    );
    if !subtitle.is_empty() {
        ui.painter().text(
            Pos2::new(tx + tw + 8.0, rect.center().y),
            Align2::LEFT_CENTER,
            subtitle,
            FontId::proportional(12.5),
            p.muted,
        );
    }
    resp.widget_info(|| {
        WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), selected, title)
    });
    resp
}

/// Unified segmented control track with elevated active pill inside (zero disconnected boxes).
pub fn segmented_control<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    let font = FontId::proportional(12.5);
    let widths: Vec<f32> = options
        .iter()
        .map(|(_, lbl)| (measure_text(ui, lbl, font.clone()) + 22.0).max(62.0))
        .collect();
    let total_w: f32 = widths.iter().sum::<f32>() + 6.0;
    let (outer, _) = ui.allocate_exact_size(Vec2::new(total_w, 32.0), Sense::hover());

    ui.painter()
        .rect_filled(outer, CornerRadius::same(RADIUS_LG), p.input_bg);
    ui.painter().rect_stroke(
        outer,
        CornerRadius::same(RADIUS_LG),
        Stroke::new(1.0, p.divider),
        StrokeKind::Inside,
    );

    let mut x = outer.left() + 3.0;
    for (idx, (opt, lbl)) in options.iter().enumerate() {
        let w = widths[idx];
        let seg_rect = Rect::from_min_size(Pos2::new(x, outer.top() + 3.0), Vec2::new(w, 26.0));
        let resp = ui.interact(seg_rect, ui.id().with(("seg", idx, *lbl)), Sense::click());
        let active = *value == *opt;
        if active {
            ui.painter().rect_filled(
                seg_rect,
                CornerRadius::same(RADIUS_SM),
                if p.is_light {
                    p.surface
                } else {
                    p.surface_elevated
                },
            );
            ui.painter().rect_stroke(
                seg_rect,
                CornerRadius::same(RADIUS_SM),
                Stroke::new(1.0, p.border),
                StrokeKind::Inside,
            );
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(seg_rect, CornerRadius::same(RADIUS_SM), p.surface_hover);
        }
        ui.painter().text(
            seg_rect.center(),
            Align2::CENTER_CENTER,
            *lbl,
            if active {
                semibold_font(12.5)
            } else {
                font.clone()
            },
            if active { p.text } else { p.muted },
        );
        if resp.has_focus() {
            paint_focus_ring(ui, seg_rect, RADIUS_SM, p, false);
        }
        resp.widget_info(|| {
            WidgetInfo::selected(WidgetType::RadioButton, ui.is_enabled(), active, *lbl)
        });
        if (resp.clicked() || keyboard_activated(ui, &resp)) && !active {
            *value = *opt;
            changed = true;
        }
        x += w;
    }
    changed
}

/// Slim Windows 11 Fluent track slider (4px track, accent fill, 16px circular thumb with accent core).
fn fluent_slider_f32_with_step(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
    key_step: f32,
) -> bool {
    let min = *range.start();
    let max = *range.end();
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width.max(80.0), 24.0), Sense::click_and_drag());
    let track_l = rect.left() + 8.0;
    let track_r = rect.right() - 8.0;
    let cy = rect.center().y;
    let mut changed = false;

    if resp.dragged() || resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let t = ((pos.x - track_l) / (track_r - track_l).max(1.0)).clamp(0.0, 1.0);
            let next = min + t * (max - min);
            if (next - *value).abs() > 1e-4 {
                *value = next;
                changed = true;
            }
        }
    }

    let frac = ((*value - min) / (max - min).max(1e-5)).clamp(0.0, 1.0);
    let kx = track_l + frac * (track_r - track_l);

    // Track background
    ui.painter().rect_filled(
        Rect::from_min_max(Pos2::new(track_l, cy - 2.0), Pos2::new(track_r, cy + 2.0)),
        CornerRadius::same(2),
        p.border,
    );
    // Active accent fill
    ui.painter().rect_filled(
        Rect::from_min_max(Pos2::new(track_l, cy - 2.0), Pos2::new(kx, cy + 2.0)),
        CornerRadius::same(2),
        p.accent,
    );
    // Thumb outer ring + accent inner core
    let outer_r = if resp.dragged() { 8.5 } else { 8.0 };
    let inner_r = if resp.dragged() {
        4.2
    } else if resp.hovered() {
        5.2
    } else {
        4.5
    };
    ui.painter()
        .circle_filled(Pos2::new(kx, cy), outer_r, p.surface_elevated);
    ui.painter().circle_stroke(
        Pos2::new(kx, cy),
        outer_r,
        Stroke::new(1.0, p.border_strong),
    );
    ui.painter()
        .circle_filled(Pos2::new(kx, cy), inner_r, p.accent);
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_SM, p, false);
        if ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) {
            *value = (*value + key_step).clamp(min, max);
            changed = true;
        } else if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
            *value = (*value - key_step).clamp(min, max);
            changed = true;
        }
    }
    resp.widget_info(|| WidgetInfo::slider(ui.is_enabled(), *value as f64, ""));
    let _ = id_salt;
    changed
}

/// Clean custom Fluent slider (`f32`) with 5% keyboard step.
pub fn fluent_slider_f32(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
) -> bool {
    let step = ((*range.end() - *range.start()) * 0.05).max(0.01);
    fluent_slider_f32_with_step(ui, p, id_salt, value, range, width, step)
}

/// Integer wrapper for `fluent_slider_f32` with guaranteed >= 1 integer keyboard step (P1-03).
pub fn fluent_slider_u32(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    width: f32,
) -> bool {
    let span = range.end().saturating_sub(*range.start());
    let key_step = (span / 20).max(1) as f32;
    let mut f = *value as f32;
    let changed = fluent_slider_f32_with_step(
        ui,
        p,
        id_salt,
        &mut f,
        (*range.start() as f32)..=(*range.end() as f32),
        width,
        key_step,
    );
    let rounded = f.round() as u32;
    if rounded != *value {
        *value = rounded.clamp(*range.start(), *range.end());
        true
    } else {
        changed
    }
}

/// Compact unified numeric stepper `[ - | 3 | + ]` (30px height, zero clunky giant buttons).
pub fn numeric_stepper(
    ui: &mut Ui,
    p: &Palette,
    value: &mut u32,
    min: u32,
    max: u32,
    suffix: &str,
) -> bool {
    let mut changed = false;
    let val_str = if suffix.is_empty() {
        value.to_string()
    } else {
        format!("{value} {suffix}")
    };
    let val_w = (measure_text(ui, &val_str, semibold_font(13.0)) + 20.0).max(40.0);
    let total_w = 28.0 + val_w + 28.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 30.0), Sense::hover());

    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), p.input_bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(RADIUS_MD),
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );

    let minus_rect = Rect::from_min_size(rect.min, Vec2::new(28.0, 30.0));
    let plus_rect = Rect::from_min_size(
        Pos2::new(rect.right() - 28.0, rect.top()),
        Vec2::new(28.0, 30.0),
    );
    let can_dec = *value > min;
    let can_inc = *value < max;

    let r_dec = ui.interact(
        minus_rect,
        ui.id().with(("step_dec", val_str.clone())),
        Sense::click(),
    );
    if can_dec && r_dec.hovered() {
        ui.painter().rect_filled(
            minus_rect.shrink(2.0),
            CornerRadius::same(4),
            p.surface_hover,
        );
    }
    paint_icon(
        ui.painter(),
        minus_rect.shrink(8.0),
        Icon::Minus,
        if can_dec { p.text } else { p.disabled },
    );
    if can_dec && r_dec.has_focus() {
        paint_focus_ring(ui, minus_rect.shrink(1.0), 4, p, false);
    }
    r_dec.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Button, can_dec, format!("Decrease {suffix}"))
    });
    if can_dec && (r_dec.clicked() || keyboard_activated(ui, &r_dec)) {
        *value -= 1;
        changed = true;
    }

    let r_inc = ui.interact(
        plus_rect,
        ui.id().with(("step_inc", val_str.clone())),
        Sense::click(),
    );
    if can_inc && r_inc.hovered() {
        ui.painter().rect_filled(
            plus_rect.shrink(2.0),
            CornerRadius::same(4),
            p.surface_hover,
        );
    }
    paint_icon(
        ui.painter(),
        plus_rect.shrink(8.0),
        Icon::Plus,
        if can_inc { p.text } else { p.disabled },
    );
    if can_inc && r_inc.has_focus() {
        paint_focus_ring(ui, plus_rect.shrink(1.0), 4, p, false);
    }
    r_inc.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Button, can_inc, format!("Increase {suffix}"))
    });
    if can_inc && (r_inc.clicked() || keyboard_activated(ui, &r_inc)) {
        *value += 1;
        changed = true;
    }

    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        val_str,
        semibold_font(13.0),
        p.text,
    );
    changed
}

/// Clean Fluent single-line text input with subtle bottom accent bar on focus.
pub fn fluent_text_field(
    ui: &mut Ui,
    p: &Palette,
    value: &mut String,
    placeholder: &str,
    width: f32,
) -> Response {
    let mut out_resp = None;
    egui::Frame::new()
        .fill(p.input_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_width((width - 20.0).max(80.0));
            let resp = ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text(RichText::new(placeholder).color(p.muted))
                    .frame(false)
                    .desired_width(f32::INFINITY),
            );
            if resp.has_focus() {
                let r = ui.max_rect().expand2(Vec2::new(10.0, 6.0));
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        Pos2::new(r.left() + 4.0, r.bottom() - 2.0),
                        Pos2::new(r.right() - 4.0, r.bottom()),
                    ),
                    CornerRadius::same(1),
                    p.accent,
                );
            }
            out_resp = Some(resp);
        });
    out_resp.unwrap()
}

/// Compact Fluent search bar with magnifying-glass icon on the LEFT and inline clear button.
pub fn fluent_search_field(
    ui: &mut Ui,
    p: &Palette,
    query: &mut String,
    placeholder: &str,
    width: f32,
) {
    egui::Frame::new()
        .fill(p.input_bg)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width((width - 16.0).max(110.0));
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                paint_icon(ui.painter(), ir, Icon::Search, p.muted);
                let clear_pad = if query.is_empty() { 2.0 } else { 20.0 };
                let field_w = (ui.available_width() - clear_pad).max(60.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(query)
                        .hint_text(RichText::new(placeholder).color(p.muted))
                        .frame(false)
                        .desired_width(field_w),
                );
                if !query.is_empty() {
                    let (cr, cresp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                    paint_icon(
                        ui.painter(),
                        cr.shrink(2.0),
                        Icon::Close,
                        if cresp.hovered() || cresp.has_focus() {
                            p.text
                        } else {
                            p.muted
                        },
                    );
                    if cresp.has_focus() {
                        paint_focus_ring(ui, cr, RADIUS_SM, p, false);
                    }
                    cresp.widget_info(|| {
                        WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), "Clear search")
                    });
                    if cresp.clicked() || keyboard_activated(ui, &cresp) {
                        query.clear();
                    }
                }
                if resp.has_focus() {
                    let r = ui.max_rect().expand2(Vec2::new(8.0, 5.0));
                    ui.painter().rect_filled(
                        Rect::from_min_max(
                            Pos2::new(r.left() + 4.0, r.bottom() - 2.0),
                            Pos2::new(r.right() - 4.0, r.bottom()),
                        ),
                        CornerRadius::same(1),
                        p.accent,
                    );
                }
            });
        });
}

/// Clean custom Fluent dropdown menu with vector chevron & checkmark selected state (replaces boxy ComboBox!).
pub fn fluent_dropdown<T: Clone + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    selected: &mut T,
    options: &[(T, &str)],
    width: f32,
) -> bool {
    let mut changed = false;
    let current_label = options
        .iter()
        .find(|(v, _)| v == selected)
        .map(|(_, l)| *l)
        .unwrap_or("Select");
    let popup_id = ui.make_persistent_id(id_salt);
    let is_open = ui.memory(|m| m.is_popup_open(popup_id));

    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width.max(110.0), 30.0), Sense::click());
    let bg = if is_open || resp.hovered() {
        p.surface_hover
    } else {
        p.input_bg
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(RADIUS_MD),
        Stroke::new(1.0, if is_open { p.accent } else { p.border }),
        StrokeKind::Inside,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        Align2::LEFT_CENTER,
        current_label,
        FontId::proportional(13.0),
        p.text,
    );
    paint_icon(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.right() - 14.0, rect.center().y),
            Vec2::splat(13.0),
        ),
        Icon::ChevronDown,
        p.muted,
    );
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::ComboBox,
            ui.is_enabled(),
            is_open,
            current_label,
        )
    });
    if resp.clicked() || keyboard_activated(ui, &resp) {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }

    egui::popup_below_widget(
        ui,
        popup_id,
        &resp,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(width.max(130.0));
            for (val, lbl) in options {
                let is_sel = val == selected;
                let (ir, iresp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width().max(width), 28.0),
                    Sense::click(),
                );
                if is_sel || iresp.hovered() || iresp.has_focus() {
                    ui.painter().rect_filled(
                        ir,
                        CornerRadius::same(RADIUS_SM),
                        if is_sel {
                            p.surface_active
                        } else {
                            p.surface_hover
                        },
                    );
                }
                if is_sel {
                    paint_icon(
                        ui.painter(),
                        Rect::from_center_size(
                            Pos2::new(ir.left() + 13.0, ir.center().y),
                            Vec2::splat(12.0),
                        ),
                        Icon::Check,
                        p.accent,
                    );
                }
                ui.painter().text(
                    Pos2::new(ir.left() + 26.0, ir.center().y),
                    Align2::LEFT_CENTER,
                    *lbl,
                    if is_sel {
                        semibold_font(12.5)
                    } else {
                        FontId::proportional(12.5)
                    },
                    if is_sel { p.text } else { p.text_sec },
                );
                if iresp.has_focus() {
                    paint_focus_ring(ui, ir, RADIUS_SM, p, false);
                }
                iresp.widget_info(|| {
                    WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), is_sel, *lbl)
                });
                if iresp.clicked() || keyboard_activated(ui, &iresp) {
                    if !is_sel {
                        *selected = val.clone();
                        changed = true;
                    }
                    ui.memory_mut(|m| m.close_popup());
                }
            }
        },
    );
    changed
}

/// Clean context-menu item with icon & subtle hover.
pub fn context_menu_item(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    danger: bool,
) -> Response {
    let w = ui.available_width().max(168.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(RADIUS_SM),
            if danger {
                p.danger_soft
            } else {
                p.surface_hover
            },
        );
    }
    let fg = if danger { p.danger } else { p.text };
    let ic_col = if danger { p.danger } else { p.text_sec };
    paint_icon(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 16.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        icon,
        ic_col,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 34.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.0),
        fg,
    );
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_SM, p, false);
    }
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), label));
    resp
}

/// Windows 11 Settings unified grouped container (ONE subtle rounded surface, NO boxes inside boxes!).
pub fn settings_group(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.divider))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(Margin::symmetric(0, 2))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
    ui.add_space(12.0);
}

/// Single clean row inside `settings_group` with optional subtitle and right-aligned control.
/// Reserves explicit horizontal space so long subtitles never collide with right-aligned controls.
pub fn settings_group_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: Option<&str>,
    is_last: bool,
    right: impl FnOnce(&mut Ui),
) {
    egui::Frame::new()
        .inner_margin(Margin::symmetric(14, 9))
        .show(ui, |ui| {
            let total_w = ui.available_width();
            ui.set_width(total_w);
            ui.horizontal(|ui| {
                let left_max = (total_w * 0.56).max(160.0);
                ui.vertical(|ui| {
                    ui.set_max_width(left_max);
                    ui.label(RichText::new(title).size(13.0).color(p.text));
                    if let Some(sub) = subtitle {
                        ui.label(RichText::new(sub).size(11.5).color(p.muted));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), right);
            });
        });
    if !is_last {
        let r = ui.available_rect_before_wrap();
        ui.painter().line_segment(
            [
                Pos2::new(r.left() + 14.0, r.top()),
                Pos2::new(r.right() - 14.0, r.top()),
            ],
            Stroke::new(1.0, p.divider),
        );
    }
}

/// Clean horizontal underline tab strip with Fluent 2px blue active bar.
pub fn tab_strip<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: &Palette,
    active: &mut T,
    tabs: &[(T, &str)],
) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (val, lbl) in tabs {
            let is_act = *active == *val;
            let font = if is_act {
                semibold_font(13.0)
            } else {
                FontId::proportional(13.0)
            };
            let tw = measure_text(ui, lbl, font.clone());
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(tw + 20.0, 32.0), Sense::click());
            if resp.hovered() && !is_act {
                ui.painter()
                    .rect_filled(rect, CornerRadius::same(RADIUS_SM), p.surface_hover);
            }
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                *lbl,
                font,
                if is_act { p.text } else { p.muted },
            );
            if is_act {
                ui.painter().rect_filled(
                    Rect::from_min_max(
                        Pos2::new(rect.left() + 8.0, rect.bottom() - 2.5),
                        Pos2::new(rect.right() - 8.0, rect.bottom()),
                    ),
                    CornerRadius::same(1),
                    p.accent,
                );
            }
            if resp.has_focus() {
                paint_focus_ring(ui, rect, RADIUS_SM, p, false);
            }
            resp.widget_info(|| {
                WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), is_act, *lbl)
            });
            if resp.clicked() || keyboard_activated(ui, &resp) {
                *active = *val;
            }
        }
    });
    hairline(ui, p);
}

/// Windows 11 Settings style navigation rail item with sleek 3px blue active accent pill on the left edge!
pub fn rail_nav_item(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    active: bool,
    width: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::click());
    if active || resp.hovered() {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(RADIUS_MD),
            if active { p.surface } else { p.surface_hover },
        );
    }
    if active {
        // Signature Windows 11 Fluent 3px vertical accent indicator
        let bar = Rect::from_min_size(
            Pos2::new(rect.left() + 2.0, rect.center().y - 10.0),
            Vec2::new(3.0, 20.0),
        );
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), p.accent);
    }
    let ic_col = if active {
        p.accent
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    paint_icon(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.center().x, rect.top() + 18.0),
            Vec2::splat(17.0),
        ),
        icon,
        ic_col,
    );
    ui.painter().text(
        Pos2::new(rect.center().x, rect.bottom() - 10.0),
        Align2::CENTER_CENTER,
        label,
        if active {
            semibold_font(10.5)
        } else {
            FontId::proportional(10.5)
        },
        if active { p.text } else { p.muted },
    );
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), active, label)
    });
    resp
}

/// Flat MuMuPlayer-style metadata tag (`Android 15`, `4 Cores`, `4 GB`) — zero heavy outlines!
pub fn metadata_tag(ui: &mut Ui, p: &Palette, text: &str, tinted: Option<(Color32, Color32)>) {
    let font = FontId::proportional(11.5);
    let tw = measure_text(ui, text, font.clone());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(tw + 12.0, 20.0), Sense::hover());
    let (bg, fg) = tinted.unwrap_or((p.tag_bg, p.text_sec));
    ui.painter().rect_filled(rect, CornerRadius::same(4), bg);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, text, font, fg);
}

/// Clean 7px dot + status label (never noisy bordered pills).
pub fn status_indicator(ui: &mut Ui, p: &Palette, online: bool, label: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (dr, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter()
            .circle_filled(dr.center(), 3.5, if online { p.online } else { p.muted });
        ui.label(
            RichText::new(label)
                .size(12.0)
                .color(if online { p.online } else { p.muted }),
        );
    });
}

/// Slim 4px Fluent progress bar.
pub fn progress_bar(ui: &mut Ui, p: &Palette, progress: f32, width: f32) {
    let frac = progress.clamp(0.0, 1.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(60.0), 4.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(2), p.divider);
    if frac > 0.001 {
        let fill = Rect::from_min_size(rect.min, Vec2::new(rect.width() * frac, rect.height()));
        ui.painter()
            .rect_filled(fill, CornerRadius::same(2), p.accent);
    }
}

/// Crisp animated vector loading spinner.
pub fn loading_spinner(ui: &mut Ui, p: &Palette, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let t = ui.ctx().input(|i| i.time) as f32 * 4.5;
    let c = rect.center();
    let r = size * 0.38;
    ui.painter()
        .circle_stroke(c, r, Stroke::new(2.0, p.divider));
    let pts: Vec<Pos2> = (0..12)
        .map(|i| {
            let a = t + (i as f32 / 11.0) * 2.2;
            Pos2::new(c.x + a.cos() * r, c.y + a.sin() * r)
        })
        .collect();
    ui.painter()
        .add(Shape::line(pts, Stroke::new(2.2, p.accent)));
    ui.ctx().request_repaint();
}

/// Restrained empty state block.
pub fn empty_state(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    title: &str,
    subtitle: &str,
    cta_label: Option<&str>,
) -> bool {
    let mut clicked = false;
    ui.add_space(40.0);
    ui.vertical_centered(|ui| {
        let (ir, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
        ui.painter().circle_filled(ir.center(), 22.0, p.surface);
        paint_icon(ui.painter(), ir.shrink(12.0), icon, p.muted);
        ui.add_space(12.0);
        ui.label(RichText::new(title).font(semibold_font(15.5)).color(p.text));
        ui.add_space(4.0);
        ui.label(RichText::new(subtitle).size(13.0).color(p.muted));
        if let Some(lbl) = cta_label {
            ui.add_space(14.0);
            if primary_button(ui, p, Some(Icon::Plus), lbl, true).clicked() {
                clicked = true;
            }
        }
    });
    clicked
}

/// Quiet inline error / warning / info banner.
pub fn error_banner(ui: &mut Ui, p: &Palette, is_error: bool, message: &str) {
    let (bg, fg, ic) = if is_error {
        (p.danger_soft, p.danger, Icon::AlertTriangle)
    } else {
        (p.accent_soft, p.accent, Icon::Info)
    };
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                paint_icon(ui.painter(), ir, ic, fg);
                ui.label(RichText::new(message).size(12.5).color(p.text));
            });
        });
}

/// Refined Windows 11 InfoBar-style amber banner for restart-required hardware changes.
pub fn warn_banner(ui: &mut Ui, p: &Palette, message: &str) {
    let fill = if p.is_light {
        Color32::from_rgb(254, 248, 232)
    } else {
        Color32::from_rgb(44, 37, 25)
    };
    let stroke = if p.is_light {
        Color32::from_rgb(235, 206, 138)
    } else {
        Color32::from_rgb(98, 78, 38)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(Margin::symmetric(12, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (ir, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                paint_icon(ui.painter(), ir, Icon::Restart, p.warn);
                ui.label(RichText::new(message).size(12.0).color(p.text));
            });
        });
}

/// User action returned by [`reconnect_banner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectBannerAction {
    None,
    Reconnect,
    Diagnostics,
}

/// Non-intrusive Windows 11 InfoBar reconnect banner rendered whenever `daemon_online == false`.
/// Surfaces live retry backoff countdown, concise error diagnostics, and a manual "Reconnect" CTA.
#[allow(clippy::too_many_arguments)]
pub fn reconnect_banner(
    ui: &mut Ui,
    p: &Palette,
    endpoint: &str,
    reconnecting: bool,
    retry_attempt: u32,
    next_retry_secs: Option<u64>,
    last_error: Option<&str>,
    can_reconnect: bool,
) -> ReconnectBannerAction {
    let mut act = ReconnectBannerAction::None;
    let fill = if p.is_light {
        Color32::from_rgb(254, 246, 232)
    } else {
        Color32::from_rgb(42, 34, 24)
    };
    let stroke = if p.is_light {
        Color32::from_rgb(232, 198, 132)
    } else {
        Color32::from_rgb(104, 80, 42)
    };

    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(RADIUS_MD))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if reconnecting {
                    loading_spinner(ui, p, 15.0);
                } else {
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::hover());
                    paint_icon(ui.painter(), ir, Icon::AlertTriangle, p.warn);
                }
                ui.add_space(4.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.5;
                    let title = if reconnecting {
                        format!("Reconnecting to AetherDroid daemon ({endpoint})…")
                    } else if let Some(secs) = next_retry_secs {
                        if retry_attempt > 0 {
                            format!(
                                "Daemon offline ({endpoint}) · Auto-retry #{retry_attempt} in {secs}s"
                            )
                        } else {
                            format!("Connecting to AetherDroid daemon ({endpoint}) · Retry in {secs}s")
                        }
                    } else {
                        format!("Daemon offline ({endpoint})")
                    };
                    ui.label(RichText::new(title).font(semibold_font(12.5)).color(p.text));
                    if let Some(err) = last_error {
                        let concise: String = if err.chars().count() > 110 {
                            format!("{}…", err.chars().take(109).collect::<String>())
                        } else {
                            err.to_string()
                        };
                        ui.label(RichText::new(concise).size(11.5).color(p.text_sec));
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if secondary_button(
                        ui,
                        p,
                        Some(Icon::Restart),
                        if reconnecting { "Retrying…" } else { "Reconnect" },
                        can_reconnect && !reconnecting,
                    )
                    .clicked()
                    {
                        act = ReconnectBannerAction::Reconnect;
                    }
                    if subtle_button(ui, p, Some(Icon::Info), "Diagnostics").clicked() {
                        act = ReconnectBannerAction::Diagnostics;
                    }
                });
            });
        });
    act
}

/// Quiet selectable filter pill (used for device groups & image source filters).
pub fn filter_pill(ui: &mut Ui, p: &Palette, label: &str, active: bool) -> Response {
    let font = if active {
        semibold_font(12.0)
    } else {
        FontId::proportional(12.0)
    };
    let tw = measure_text(ui, label, font.clone());
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(tw + 18.0, 26.0), Sense::click());
    let bg = if active {
        p.accent_soft
    } else if resp.hovered() {
        p.surface_hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(RADIUS_MD), bg);
    if active {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(RADIUS_MD),
            Stroke::new(
                1.0,
                Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 90),
            ),
            StrokeKind::Inside,
        );
    }
    let fg = if active {
        if p.is_light {
            p.accent
        } else {
            Color32::from_rgb(138, 208, 255)
        }
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    if resp.has_focus() {
        paint_focus_ring(ui, rect, RADIUS_MD, p, false);
    }
    resp.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), active, label)
    });
    resp
}

/// Consistent modal dialog header with Semibold title + vector close icon + hairline.
pub fn dialog_header(ui: &mut Ui, p: &Palette, title: &str, subtitle: Option<&str>) -> bool {
    let mut closed = false;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new(title).font(semibold_font(16.0)).color(p.text));
            if let Some(sub) = subtitle {
                ui.label(RichText::new(sub).size(12.0).color(p.muted));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if close_icon_button(ui, p).clicked() {
                closed = true;
            }
        });
    });
    ui.add_space(8.0);
    hairline(ui, p);
    ui.add_space(12.0);
    closed
}

/// Consistent modal dialog footer with hairline divider.
pub fn dialog_footer(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    hairline(ui, p);
    ui.add_space(10.0);
    ui.horizontal(content);
}

/// State for the standalone QA Component Showcase (`--component-showcase` CLI flag ONLY).
#[derive(Debug, Clone)]
pub struct ShowcaseState {
    pub toggle_a: bool,
    pub toggle_b: bool,
    pub check_a: bool,
    pub check_b: bool,
    pub radio: usize,
    pub seg: usize,
    pub slider_val: u32,
    pub stepper_val: u32,
    pub search: String,
    pub text_val: String,
    pub dropdown: String,
    pub tab: usize,
}

impl Default for ShowcaseState {
    fn default() -> Self {
        Self {
            toggle_a: true,
            toggle_b: false,
            check_a: true,
            check_b: false,
            radio: 0,
            seg: 0,
            slider_val: 65,
            stepper_val: 3,
            search: String::new(),
            text_val: "Gaming-15".into(),
            dropdown: "Vulkan (Recommended)".into(),
            tab: 0,
        }
    }
}

/// Standalone QA Component Showcase — rendered ONLY when launched with `--component-showcase`.
pub fn render_component_showcase(ui: &mut Ui, p: &Palette, st: &mut ShowcaseState) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label(
            RichText::new("AetherDroid Native Fluent Component System — QA Showcase")
                .font(semibold_font(17.0))
                .color(p.text),
        );
        ui.label(
            RichText::new("Design verification surface (hidden in normal consumer launch).")
                .size(12.5)
                .color(p.muted),
        );
        ui.add_space(14.0);

        section_label(ui, p, "Buttons & Actions");
        settings_group(ui, p, |ui| {
            settings_group_row(
                ui,
                p,
                "Primary, Secondary, Subtle & Danger",
                Some("32px height, measured Segoe UI Variable labels"),
                false,
                |ui| {
                    danger_button(ui, p, Some(Icon::Trash), "Delete");
                    subtle_button(ui, p, None, "Subtle");
                    secondary_button(ui, p, Some(Icon::Arrange), "Arrange", true);
                    primary_button(ui, p, Some(Icon::Plus), "New device", true);
                },
            );
            settings_group_row(
                ui,
                p,
                "Disabled & Icon Buttons",
                Some("Circular Play CTA + ghost icon buttons"),
                true,
                |ui| {
                    icon_button(ui, p, Icon::More, false, "More");
                    icon_button(ui, p, Icon::Search, true, "Active search");
                    circle_action_button(ui, p, Icon::Play, p.accent, p.accent_fg, "Start");
                    primary_button(ui, p, None, "Disabled", false);
                },
            );
        });

        section_label(ui, p, "Selection, Sliders & Numeric Controls");
        settings_group(ui, p, |ui| {
            settings_group_row(
                ui,
                p,
                "Segmented Control & Stepper",
                Some("Unified recessed track with elevated active pill"),
                false,
                |ui| {
                    numeric_stepper(ui, p, &mut st.stepper_val, 1, 8, "devices");
                    ui.add_space(10.0);
                    segmented_control(
                        ui,
                        p,
                        &mut st.seg,
                        &[(0, "Gaming"), (1, "Lite"), (2, "Developer")],
                    );
                },
            );
            settings_group_row(
                ui,
                p,
                "Toggle Switches & Checkboxes",
                Some("Animated 40x20 Fluent pill toggles"),
                false,
                |ui| {
                    fluent_checkbox(ui, p, &mut st.check_b, Some("Unchecked"));
                    fluent_checkbox(ui, p, &mut st.check_a, Some("Selected"));
                    toggle_switch(ui, p, &mut st.toggle_b);
                    toggle_switch(ui, p, &mut st.toggle_a);
                },
            );
            settings_group_row(
                ui,
                p,
                "Slider & Dropdown",
                Some("4px Fluent track + custom checkmark popup"),
                true,
                |ui| {
                    fluent_dropdown(
                        ui,
                        p,
                        "qa_dd",
                        &mut st.dropdown,
                        &[
                            ("Vulkan (Recommended)".into(), "Vulkan (Recommended)"),
                            ("Direct3D 11".into(), "Direct3D 11"),
                            ("OpenGL ES".into(), "OpenGL ES"),
                        ],
                        185.0,
                    );
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(format!("{}%", st.slider_val))
                            .size(12.5)
                            .color(p.text_sec),
                    );
                    fluent_slider_u32(ui, p, "qa_sl", &mut st.slider_val, 0..=100, 140.0);
                },
            );
        });

        section_label(ui, p, "Inputs, Tabs, Tags & Progress");
        settings_group(ui, p, |ui| {
            settings_group_row(
                ui,
                p,
                "Search & Text Fields",
                Some("Bottom accent focus indicator"),
                false,
                |ui| {
                    fluent_text_field(ui, p, &mut st.text_val, "Device name", 160.0);
                    ui.add_space(8.0);
                    fluent_search_field(ui, p, &mut st.search, "Search devices…", 180.0);
                },
            );
            settings_group_row(
                ui,
                p,
                "Metadata Tags, Status & Progress",
                Some("Flat MuMuPlayer-style spec pills + 4px progress"),
                true,
                |ui| {
                    progress_bar(ui, p, 0.68, 110.0);
                    ui.add_space(8.0);
                    status_indicator(ui, p, true, "Running");
                    metadata_tag(ui, p, "4 GB", None);
                    metadata_tag(ui, p, "4 Cores", None);
                    metadata_tag(ui, p, "Android 15", Some((p.accent_soft, p.accent)));
                },
            );
        });

        tab_strip(
            ui,
            p,
            &mut st.tab,
            &[(0, "Overview"), (1, "Editions"), (2, "Diagnostics")],
        );
        ui.add_space(10.0);
        for (i, title, sub) in [
            (0, "Gaming Edition", "Google Play Store + ARM64 translation"),
            (1, "Lite Edition", "Minimal AOSP for low-RAM AFK instances"),
        ] {
            if fluent_radio_row(ui, p, st.radio == i, title, sub).clicked() {
                st.radio = i;
            }
        }
        ui.add_space(8.0);
        section_label(ui, p, "Complete 8-State Verification Matrix");
        settings_group(ui, p, |ui| {
            settings_group_row(
                ui,
                p,
                "Normal · Selected · Disabled · Loading",
                Some("Interactive states verified for keyboard focus, contrast, and feedback"),
                false,
                |ui| {
                    loading_spinner(ui, p, 16.0);
                    ui.label(RichText::new("Loading…").size(12.0).color(p.accent));
                    ui.add_space(6.0);
                    primary_button(ui, p, None, "Disabled", false);
                    filter_pill(ui, p, "Selected", true);
                    filter_pill(ui, p, "Normal", false);
                },
            );
            settings_group_row(
                ui,
                p,
                "Focus Ring & Status Feedback",
                Some("2px high-contrast keyboard focus outline + amber/danger semantic banners"),
                true,
                |ui| {
                    let (fr, _) = ui.allocate_exact_size(Vec2::new(92.0, 28.0), Sense::hover());
                    ui.painter()
                        .rect_filled(fr, CornerRadius::same(RADIUS_MD), p.accent);
                    ui.painter().rect_stroke(
                        fr.expand(2.0),
                        CornerRadius::same(RADIUS_LG),
                        Stroke::new(2.0, p.text),
                        StrokeKind::Outside,
                    );
                    ui.painter().text(
                        fr.center(),
                        Align2::CENTER_CENTER,
                        "Focused",
                        semibold_font(12.5),
                        p.accent_fg,
                    );
                    ui.add_space(8.0);
                    let (pr, _) = ui.allocate_exact_size(Vec2::new(82.0, 28.0), Sense::hover());
                    ui.painter()
                        .rect_filled(pr, CornerRadius::same(RADIUS_MD), p.accent_pressed);
                    ui.painter().text(
                        pr.center(),
                        Align2::CENTER_CENTER,
                        "Pressed",
                        semibold_font(12.5),
                        p.accent_fg,
                    );
                    ui.add_space(8.0);
                    let (hr, _) = ui.allocate_exact_size(Vec2::new(76.0, 28.0), Sense::hover());
                    ui.painter()
                        .rect_filled(hr, CornerRadius::same(RADIUS_MD), p.accent_hover);
                    ui.painter().text(
                        hr.center(),
                        Align2::CENTER_CENTER,
                        "Hover",
                        semibold_font(12.5),
                        p.accent_fg,
                    );
                },
            );
        });
        warn_banner(
            ui,
            p,
            "Restart device to apply CPU, memory, or graphics renderer changes.",
        );
        ui.add_space(6.0);
        error_banner(
            ui,
            p,
            true,
            "Error state: Unable to reach daemon on 127.0.0.1:47290. Click Retry or check logs.",
        );
        ui.add_space(6.0);
        error_banner(
            ui,
            p,
            false,
            "Info state: AetherOS 16 image with Digitalis ARM64 is installed and ready.",
        );
    });
}
