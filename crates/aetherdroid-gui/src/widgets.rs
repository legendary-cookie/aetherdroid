//! Commercial-grade custom GPU-painted widgets inspired by ExHyperV, IQON, Epic Games & Aether Brand Sheet.

use crate::icons::{paint_icon, Icon};
use crate::theme::Palette;
use egui::{Color32, CornerRadius, Pos2, Rect, Response, RichText, Sense, Shape, Stroke, Ui, Vec2};

/// Solid Indigo/Primary CTA button with crisp vector icon (matches user's AetherDroid brand card).
pub fn primary_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let text_w = label.len() as f32 * 7.6;
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = Vec2::new((text_w + icon_w + 26.0).max(108.0), 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.is_pointer_button_down_on() {
        p.primary.linear_multiply(0.88)
    } else if resp.hovered() {
        Color32::from_rgb(
            p.primary.r().saturating_add(14),
            p.primary.g().saturating_add(14),
            p.primary.b().saturating_add(14),
        )
    } else {
        p.primary
    };
    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(11),
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }

    let mut cx = rect.left() + 14.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 7.0, rect.center().y), Vec2::splat(16.0));
        paint_icon(ui.painter(), ir, ic, p.primary_fg);
        cx += 22.0;
    }
    ui.painter().text(
        Pos2::new(cx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        p.primary_fg,
    );
    resp
}

/// Restrained dark surface secondary button with 1px subtle border (matches 'Configure' in brand card).
pub fn secondary_btn(ui: &mut Ui, p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let text_w = label.len() as f32 * 7.4;
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = Vec2::new((text_w + icon_w + 24.0).max(96.0), 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.hovered() {
        p.surface_hover
    } else {
        p.surface_elev
    };
    let border = if resp.hovered() {
        p.border_strong
    } else {
        p.border
    };
    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(11),
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }

    let mut cx = rect.left() + 13.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 7.0, rect.center().y), Vec2::splat(16.0));
        paint_icon(ui.painter(), ir, ic, p.text_sec);
        cx += 22.0;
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

/// Soft danger button (e.g. Stop / Shutdown).
pub fn danger_btn(ui: &mut Ui, _p: &Palette, icon: Option<Icon>, label: &str) -> Response {
    let text_w = label.len() as f32 * 7.5;
    let icon_w = if icon.is_some() { 22.0 } else { 0.0 };
    let size = Vec2::new((text_w + icon_w + 26.0).max(100.0), 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if resp.hovered() {
        Color32::from_rgb(153, 27, 27)
    } else {
        Color32::from_rgb(185, 28, 28)
    };
    ui.painter().rect_filled(rect, CornerRadius::same(9), bg);
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(11),
            Stroke::new(2.0, _p.accent),
            egui::StrokeKind::Outside,
        );
    }
    let mut cx = rect.left() + 14.0;
    if let Some(ic) = icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 7.0, rect.center().y), Vec2::splat(15.0));
        paint_icon(ui.painter(), ir, ic, Color32::WHITE);
        cx += 22.0;
    }
    ui.painter().text(
        Pos2::new(cx, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(13.5),
        Color32::WHITE,
    );
    resp
}

/// IQON-inspired radial tick-arc gauge card painted natively on GPU.
#[allow(clippy::too_many_arguments)]
pub fn radial_gauge_card(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    title: &str,
    subtitle: &str,
    value_text: &str,
    unit_label: &str,
    fraction: f32,
    active_color: Color32,
) {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // Left column: icon + title + hardware subtitle
                ui.vertical(|ui| {
                    ui.set_width(132.0);
                    let (ir, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    ui.painter()
                        .rect_filled(ir, CornerRadius::same(8), p.surface_elev);
                    paint_icon(ui.painter(), ir.shrink(7.0), icon, active_color);
                    ui.add_space(10.0);
                    ui.label(RichText::new(title).strong().size(16.0).color(p.text));
                    ui.label(RichText::new(subtitle).size(11.5).color(p.muted));
                });

                // Right: Radial tick-arc gauge
                let (rect, _) = ui.allocate_exact_size(Vec2::new(160.0, 114.0), Sense::hover());
                let painter = ui.painter_at(rect);
                let center = Pos2::new(rect.center().x, rect.bottom() - 16.0);
                let r_outer = 66.0f32;
                let r_inner = 51.0f32;
                let ticks = 29;
                let lit = ((fraction.clamp(0.0, 1.0)) * ticks as f32).round() as usize;

                for i in 0..ticks {
                    let t = i as f32 / (ticks - 1) as f32;
                    let angle = std::f32::consts::PI * (1.08 - t * 1.16);
                    let p0 = Pos2::new(
                        center.x + angle.cos() * r_inner,
                        center.y - angle.sin() * r_inner,
                    );
                    let p1 = Pos2::new(
                        center.x + angle.cos() * r_outer,
                        center.y - angle.sin() * r_outer,
                    );
                    let col = if i < lit {
                        active_color
                    } else {
                        p.border_strong
                    };
                    painter.line_segment([p0, p1], Stroke::new(2.4, col));
                }

                painter.text(
                    Pos2::new(center.x, center.y - 26.0),
                    egui::Align2::CENTER_CENTER,
                    value_text,
                    egui::FontId::proportional(24.0),
                    p.text,
                );
                painter.text(
                    Pos2::new(center.x, center.y - 4.0),
                    egui::Align2::CENTER_CENTER,
                    unit_label,
                    egui::FontId::proportional(11.5),
                    p.muted,
                );
            });
        });
}

/// ExHyperV-inspired GPU telemetry tile with translucent area fill + crisp stroke.
pub fn mini_area_chart(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    value_text: &str,
    samples: &[f32],
    color: Color32,
) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 86.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), p.base);
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );

    // Subtle gridlines
    for frac in [0.33, 0.66] {
        let y = rect.top() + rect.height() * frac;
        painter.line_segment(
            [
                Pos2::new(rect.left() + 1.0, y),
                Pos2::new(rect.right() - 1.0, y),
            ],
            Stroke::new(0.6, p.border),
        );
    }

    if samples.len() >= 2 {
        let max_v = samples.iter().copied().fold(100.0f32, f32::max).max(1.0);
        let mut pts = Vec::with_capacity(samples.len());
        for (i, &v) in samples.iter().enumerate() {
            let x =
                rect.left() + 4.0 + (i as f32 / (samples.len() - 1) as f32) * (rect.width() - 8.0);
            let y = rect.bottom() - 4.0 - (v.clamp(0.0, max_v) / max_v) * (rect.height() - 28.0);
            pts.push(Pos2::new(x, y));
        }
        // Soft translucent fill under curve
        let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 34);
        for pair in pts.windows(2) {
            let quad = vec![
                pair[0],
                pair[1],
                Pos2::new(pair[1].x, rect.bottom() - 2.0),
                Pos2::new(pair[0].x, rect.bottom() - 2.0),
            ];
            painter.add(Shape::convex_polygon(quad, fill, Stroke::NONE));
        }
        painter.add(Shape::line(pts, Stroke::new(2.0, color)));
    }

    painter.text(
        Pos2::new(rect.left() + 10.0, rect.top() + 12.0),
        egui::Align2::LEFT_CENTER,
        title,
        egui::FontId::proportional(11.0),
        p.muted,
    );
    painter.text(
        Pos2::new(rect.center().x, rect.center().y + 6.0),
        egui::Align2::CENTER_CENTER,
        value_text,
        egui::FontId::proportional(17.0),
        p.text,
    );
}

/// ExHyperV-inspired horizontal storage/memory usage bar.
pub fn progress_bar(ui: &mut Ui, p: &Palette, fraction: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), Sense::hover());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(4), p.base);
    let fill_w = (rect.width() * fraction.clamp(0.02, 1.0)).max(6.0);
    let fill_r = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
    ui.painter()
        .rect_filled(fill_r, CornerRadius::same(4), color);
}

/// Epic Games-inspired horizontal game card with poster badge & circular Play CTA.
#[allow(clippy::too_many_arguments)]
pub fn epic_game_card(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    genre: &str,
    p50: &str,
    poster_col: Color32,
    monogram: &str,
    has_apk: bool,
) -> (bool, bool) {
    let mut launch = false;
    let mut install = false;

    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                // Left poster tile
                let (pr, _) = ui.allocate_exact_size(Vec2::new(78.0, 96.0), Sense::hover());
                ui.painter()
                    .rect_filled(pr, CornerRadius::same(10), poster_col);
                ui.painter().text(
                    pr.center(),
                    egui::Align2::CENTER_CENTER,
                    monogram,
                    egui::FontId::proportional(24.0),
                    Color32::WHITE,
                );

                ui.add_space(10.0);

                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 4.0).max(120.0));
                    ui.label(RichText::new(title).strong().size(15.0).color(p.text));
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        crate::theme::pill(ui, genre, p.text_sec, p.surface_elev);
                        crate::theme::pill(ui, p50, p.online, p.online_soft);
                    });
                    ui.add_space(18.0);
                    ui.horizontal(|ui| {
                        if has_apk && ui.small_button("Install APK").clicked() {
                            install = true;
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Crisp circular Play button (Epic Games style!)
                            let (br, bresp) =
                                ui.allocate_exact_size(Vec2::splat(32.0), Sense::click());
                            let fill = if bresp.hovered() {
                                p.primary
                            } else {
                                Color32::WHITE
                            };
                            let ic_col = if bresp.hovered() {
                                Color32::WHITE
                            } else {
                                p.base
                            };
                            ui.painter().circle_filled(br.center(), 16.0, fill);
                            paint_icon(ui.painter(), br.shrink(7.0), Icon::Play, ic_col);
                            if bresp.clicked() {
                                launch = true;
                            }
                        });
                    });
                });
            });
        });

    (launch, install)
}
