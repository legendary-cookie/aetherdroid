//! Pure GPU-painted crisp vector icon library (zero emojis, zero missing Unicode boxes).

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};

#[derive(Clone, Copy)]
#[allow(dead_code)]
pub enum Icon {
    Home,
    Devices,
    Viewport,
    Library,
    MultiWall,
    Macros,
    Remote,
    Settings,
    Play,
    Stop,
    Plus,
    Cpu,
    Memory,
    Storage,
    Gpu,
    Sliders,
    Sun,
    Moon,
}

/// Paint the official AetherDroid geometric 'A' monogram (Indigo #818CF8 + Cyan #38BDF8 crossbar).
pub fn paint_aether_logo(painter: &Painter, rect: Rect) {
    painter.rect_filled(
        rect,
        CornerRadius::same((rect.width() * 0.24) as u8),
        Color32::from_rgb(22, 27, 37),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same((rect.width() * 0.24) as u8),
        Stroke::new(1.0, Color32::from_rgb(45, 55, 75)),
        egui::StrokeKind::Inside,
    );

    let cx = rect.center().x;
    let top = rect.top() + rect.height() * 0.20;
    let bot = rect.bottom() + rect.height() * -0.20;
    let left = rect.left() + rect.width() * 0.24;
    let right = rect.right() - rect.width() * 0.24;
    let w = (rect.width() * 0.13).max(2.2);

    let indigo = Color32::from_rgb(129, 140, 248);
    let cyan = Color32::from_rgb(56, 189, 248);

    // Left & right legs of 'A'
    painter.line_segment(
        [Pos2::new(cx, top), Pos2::new(left, bot)],
        Stroke::new(w, indigo),
    );
    painter.line_segment(
        [Pos2::new(cx, top), Pos2::new(right, bot)],
        Stroke::new(w, indigo),
    );
    // Glowing cyan crossbar
    let bar_y = rect.top() + rect.height() * 0.64;
    painter.line_segment(
        [
            Pos2::new(rect.left() + rect.width() * 0.32, bar_y),
            Pos2::new(rect.right() - rect.width() * 0.32, bar_y),
        ],
        Stroke::new((w * 0.85).max(2.0), cyan),
    );
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let s = Stroke::new(1.75, color);
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.38;

    match icon {
        Icon::Home => {
            let roof = vec![
                Pos2::new(c.x - r, c.y - r * 0.1),
                Pos2::new(c.x, c.y - r),
                Pos2::new(c.x + r, c.y - r * 0.1),
            ];
            painter.add(Shape::line(roof, s));
            let body = Rect::from_min_max(
                Pos2::new(c.x - r * 0.72, c.y - r * 0.1),
                Pos2::new(c.x + r * 0.72, c.y + r * 0.9),
            );
            painter.rect_stroke(body, CornerRadius::same(2), s, egui::StrokeKind::Inside);
        }
        Icon::Devices => {
            let phone = Rect::from_center_size(c, Vec2::new(r * 1.35, r * 1.95));
            painter.rect_stroke(phone, CornerRadius::same(3), s, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.28, phone.bottom() - 3.0),
                    Pos2::new(c.x + r * 0.28, phone.bottom() - 3.0),
                ],
                s,
            );
        }
        Icon::Viewport => {
            let mon = Rect::from_center_size(
                Pos2::new(c.x, c.y - r * 0.15),
                Vec2::new(r * 2.0, r * 1.45),
            );
            painter.rect_stroke(mon, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.45, c.y + r * 0.9),
                    Pos2::new(c.x + r * 0.45, c.y + r * 0.9),
                ],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x, mon.bottom()), Pos2::new(c.x, c.y + r * 0.9)],
                s,
            );
        }
        Icon::Library => {
            let b = Rect::from_center_size(c, Vec2::new(r * 1.8, r * 1.6));
            painter.rect_stroke(b, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(b.left() + r * 0.55, b.top()),
                    Pos2::new(b.left() + r * 0.55, b.bottom()),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(b.left() + r * 1.1, b.top()),
                    Pos2::new(b.left() + r * 1.1, b.bottom()),
                ],
                s,
            );
        }
        Icon::MultiWall => {
            let g = r * 0.85;
            for (dx, dy) in [
                (-g * 0.55, -g * 0.55),
                (g * 0.55, -g * 0.55),
                (-g * 0.55, g * 0.55),
                (g * 0.55, g * 0.55),
            ] {
                painter.rect_stroke(
                    Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(g * 0.82)),
                    CornerRadius::same(2),
                    s,
                    egui::StrokeKind::Inside,
                );
            }
        }
        Icon::Macros => {
            let pts = vec![
                Pos2::new(c.x + r * 0.15, c.y - r),
                Pos2::new(c.x - r * 0.55, c.y + r * 0.08),
                Pos2::new(c.x + r * 0.05, c.y + r * 0.08),
                Pos2::new(c.x - r * 0.15, c.y + r),
                Pos2::new(c.x + r * 0.6, c.y - r * 0.08),
                Pos2::new(c.x, c.y - r * 0.08),
            ];
            painter.add(Shape::closed_line(pts, s));
        }
        Icon::Remote => {
            painter.circle_filled(Pos2::new(c.x, c.y + r * 0.45), 2.2, color);
            for rad in [r * 0.55, r * 1.0] {
                let mut arc = Vec::new();
                for i in 0..=8 {
                    let a = -std::f32::consts::FRAC_PI_4
                        - (i as f32 / 8.0) * std::f32::consts::FRAC_PI_2;
                    arc.push(Pos2::new(
                        c.x + a.cos() * rad,
                        c.y + r * 0.45 + a.sin() * rad,
                    ));
                }
                painter.add(Shape::line(arc, s));
            }
        }
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.45, s);
            for i in 0..6 {
                let a = (i as f32) * std::f32::consts::TAU / 6.0;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * r * 0.62, c.y + a.sin() * r * 0.62),
                        Pos2::new(c.x + a.cos() * r * 0.95, c.y + a.sin() * r * 0.95),
                    ],
                    s,
                );
            }
        }
        Icon::Play => {
            let tri = vec![
                Pos2::new(c.x - r * 0.55, c.y - r * 0.72),
                Pos2::new(c.x + r * 0.75, c.y),
                Pos2::new(c.x - r * 0.55, c.y + r * 0.72),
            ];
            painter.add(Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        Icon::Stop => {
            painter.rect_filled(
                Rect::from_center_size(c, Vec2::splat(r * 1.25)),
                CornerRadius::same(2),
                color,
            );
        }
        Icon::Plus => {
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y),
                    Pos2::new(c.x + r * 0.75, c.y),
                ],
                s,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - r * 0.75),
                    Pos2::new(c.x, c.y + r * 0.75),
                ],
                s,
            );
        }
        Icon::Cpu => {
            let b = Rect::from_center_size(c, Vec2::splat(r * 1.25));
            painter.rect_stroke(b, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            for d in [-r * 0.3, r * 0.3] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + d, b.top() - 3.0),
                        Pos2::new(c.x + d, b.top()),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + d, b.bottom()),
                        Pos2::new(c.x + d, b.bottom() + 3.0),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        Pos2::new(b.left() - 3.0, c.y + d),
                        Pos2::new(b.left(), c.y + d),
                    ],
                    s,
                );
                painter.line_segment(
                    [
                        Pos2::new(b.right(), c.y + d),
                        Pos2::new(b.right() + 3.0, c.y + d),
                    ],
                    s,
                );
            }
        }
        Icon::Memory => {
            let b = Rect::from_center_size(c, Vec2::new(r * 1.9, r * 1.1));
            painter.rect_stroke(b, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            for d in [-r * 0.45, 0.0, r * 0.45] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + d, b.top() + 3.0),
                        Pos2::new(c.x + d, b.bottom() - 3.0),
                    ],
                    s,
                );
            }
        }
        Icon::Storage => {
            let b = Rect::from_center_size(c, Vec2::new(r * 1.85, r * 1.35));
            painter.rect_stroke(b, CornerRadius::same(3), s, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(b.left(), c.y + r * 0.15),
                    Pos2::new(b.right(), c.y + r * 0.15),
                ],
                s,
            );
            painter.circle_filled(Pos2::new(b.right() - 4.0, b.bottom() - 4.0), 1.5, color);
        }
        Icon::Gpu => {
            let b = Rect::from_center_size(c, Vec2::new(r * 2.0, r * 1.25));
            painter.rect_stroke(b, CornerRadius::same(2), s, egui::StrokeKind::Inside);
            painter.circle_stroke(Pos2::new(c.x - r * 0.35, c.y), r * 0.32, s);
            painter.circle_stroke(Pos2::new(c.x + r * 0.35, c.y), r * 0.32, s);
        }
        Icon::Sliders => {
            for (dy, kx) in [(-r * 0.5, -r * 0.2), (0.0, r * 0.35), (r * 0.5, -r * 0.3)] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - r * 0.85, c.y + dy),
                        Pos2::new(c.x + r * 0.85, c.y + dy),
                    ],
                    s,
                );
                painter.circle_filled(Pos2::new(c.x + kx, c.y + dy), 2.4, color);
            }
        }
        Icon::Sun => {
            painter.circle_filled(c, r * 0.42, color);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::TAU / 8.0;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * r * 0.68, c.y + a.sin() * r * 0.68),
                        Pos2::new(c.x + a.cos() * r * 0.98, c.y + a.sin() * r * 0.98),
                    ],
                    s,
                );
            }
        }
        Icon::Moon => {
            painter.circle_stroke(c, r * 0.75, s);
            painter.circle_filled(
                Pos2::new(c.x + r * 0.35, c.y - r * 0.25),
                r * 0.55,
                Color32::from_rgb(22, 27, 37),
            );
        }
    }
}
