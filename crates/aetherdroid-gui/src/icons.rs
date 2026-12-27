//! Unified thin-stroke (1.5px) geometric vector icon library for AetherDroid Desktop.
//! Zero emojis, zero broken Unicode symbols.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Icon {
    BrandA,
    Devices,
    Remote,
    Tools,
    Plus,
    Clone,
    Arrange,
    Search,
    List,
    Grid,
    Bell,
    Settings,
    Play,
    Stop,
    Monitor,
    More,
    Fullscreen,
    Keyboard,
    Gamepad,
    Rotate,
    Camera,
    Video,
    Apk,
    Volume,
    Folder,
    Macro,
    Sync,
    Shake,
    Restart,
    Trash,
    Cpu,
    Network,
    Disk,
    Code,
    Sliders,
    Back,
    Home,
    Recents,
    Close,
    Minimize,
    Maximize,
    Pin,
    Sort,
    ChevronDown,
    ChevronRight,
    Check,
    Download,
    Minus,
    AlertTriangle,
    Info,
    Shield,
    Store,
    Feather,
    Layers,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let stroke = Stroke::new((s * 0.095).clamp(1.25, 1.85), color);

    match icon {
        Icon::BrandA => {
            let p_top = Pos2::new(c.x, rect.top() + s * 0.14);
            let p_bl = Pos2::new(rect.left() + s * 0.18, rect.bottom() - s * 0.14);
            let p_br = Pos2::new(rect.right() - s * 0.18, rect.bottom() - s * 0.14);
            let sw = Stroke::new((s * 0.16).max(2.0), color);
            painter.line_segment([p_bl, p_top], sw);
            painter.line_segment([p_top, p_br], sw);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.16, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.12),
                ],
                Stroke::new((s * 0.13).max(1.8), color),
            );
        }
        Icon::Devices => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.56, s * 0.84));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.08, r.bottom() - s * 0.12),
                    Pos2::new(c.x + s * 0.08, r.bottom() - s * 0.12),
                ],
                stroke,
            );
        }
        Icon::Remote => {
            let mon = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.08, rect.top() + s * 0.18),
                Vec2::new(s * 0.62, s * 0.44),
            );
            painter.rect_stroke(mon, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            let ph = Rect::from_min_size(
                Pos2::new(rect.right() - s * 0.34, rect.top() + s * 0.38),
                Vec2::new(s * 0.26, s * 0.44),
            );
            painter.rect_stroke(ph, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(mon.center().x - s * 0.12, mon.bottom() + s * 0.14),
                    Pos2::new(mon.center().x + s * 0.10, mon.bottom() + s * 0.14),
                ],
                stroke,
            );
        }
        Icon::Tools | Icon::Grid => {
            let g = s * 0.28;
            let o = s * 0.21;
            for dx in [-o, o] {
                for dy in [-o, o] {
                    let r = Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(g));
                    painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
                }
            }
        }
        Icon::Plus => {
            let d = s * 0.30;
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], stroke);
            painter.line_segment([Pos2::new(c.x, c.y - d), Pos2::new(c.x, c.y + d)], stroke);
        }
        Icon::Clone => {
            let back = Rect::from_center_size(
                Pos2::new(c.x - s * 0.10, c.y - s * 0.10),
                Vec2::splat(s * 0.50),
            );
            let front = Rect::from_center_size(
                Pos2::new(c.x + s * 0.10, c.y + s * 0.10),
                Vec2::splat(s * 0.50),
            );
            painter.rect_stroke(
                back,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
            painter.rect_stroke(
                front,
                CornerRadius::same(2),
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Icon::Arrange => {
            let r1 = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.12, rect.top() + s * 0.14),
                Vec2::new(s * 0.34, s * 0.72),
            );
            let r2 = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.54, rect.top() + s * 0.14),
                Vec2::new(s * 0.34, s * 0.32),
            );
            let r3 = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.54, rect.top() + s * 0.54),
                Vec2::new(s * 0.34, s * 0.32),
            );
            for r in [r1, r2, r3] {
                painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            }
        }
        Icon::Search => {
            let oc = Pos2::new(c.x - s * 0.08, c.y - s * 0.08);
            painter.circle_stroke(oc, s * 0.27, stroke);
            painter.line_segment(
                [
                    Pos2::new(oc.x + s * 0.19, oc.y + s * 0.19),
                    Pos2::new(rect.right() - s * 0.14, rect.bottom() - s * 0.14),
                ],
                stroke,
            );
        }
        Icon::List => {
            for dy in [-0.26, 0.0, 0.26] {
                let y = c.y + s * dy;
                painter.circle_filled(Pos2::new(rect.left() + s * 0.16, y), s * 0.055, color);
                painter.line_segment(
                    [
                        Pos2::new(rect.left() + s * 0.30, y),
                        Pos2::new(rect.right() - s * 0.12, y),
                    ],
                    stroke,
                );
            }
        }
        Icon::Bell => {
            painter.circle_stroke(Pos2::new(c.x, c.y - s * 0.06), s * 0.26, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.32, c.y + s * 0.22),
                    Pos2::new(c.x + s * 0.32, c.y + s * 0.22),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.34), s * 0.06, color);
        }
        Icon::Settings => {
            painter.circle_stroke(c, s * 0.20, stroke);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * s * 0.27, c.y + a.sin() * s * 0.27),
                        Pos2::new(c.x + a.cos() * s * 0.38, c.y + a.sin() * s * 0.38),
                    ],
                    stroke,
                );
            }
        }
        Icon::Play => {
            let pts = vec![
                Pos2::new(c.x - s * 0.18, c.y - s * 0.28),
                Pos2::new(c.x + s * 0.28, c.y),
                Pos2::new(c.x - s * 0.18, c.y + s * 0.28),
            ];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Stop => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.46));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
        }
        Icon::Monitor => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y - s * 0.06),
                Vec2::new(s * 0.76, s * 0.54),
            );
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.20, r.bottom() + s * 0.14),
                    Pos2::new(c.x + s * 0.20, r.bottom() + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, r.bottom()),
                    Pos2::new(c.x, r.bottom() + s * 0.14),
                ],
                stroke,
            );
        }
        Icon::More => {
            for dx in [-0.26, 0.0, 0.26] {
                painter.circle_filled(Pos2::new(c.x + s * dx, c.y), s * 0.07, color);
            }
        }
        Icon::Fullscreen => {
            let d = s * 0.32;
            let t = s * 0.16;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let p = Pos2::new(c.x + sx * d, c.y + sy * d);
                painter.line_segment([p, Pos2::new(p.x - sx * t, p.y)], stroke);
                painter.line_segment([p, Pos2::new(p.x, p.y - sy * t)], stroke);
            }
        }
        Icon::Keyboard => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.80, s * 0.54));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            for dx in [-0.20, 0.0, 0.20] {
                painter.circle_filled(Pos2::new(c.x + s * dx, c.y - s * 0.07), s * 0.045, color);
            }
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.18, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.18, c.y + s * 0.12),
                ],
                stroke,
            );
        }
        Icon::Gamepad => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.82, s * 0.52));
            painter.rect_stroke(r, CornerRadius::same(6), stroke, egui::StrokeKind::Inside);
            let lx = c.x - s * 0.18;
            painter.line_segment(
                [Pos2::new(lx - s * 0.09, c.y), Pos2::new(lx + s * 0.09, c.y)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(lx, c.y - s * 0.09), Pos2::new(lx, c.y + s * 0.09)],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x + s * 0.16, c.y - s * 0.05), s * 0.05, color);
            painter.circle_filled(Pos2::new(c.x + s * 0.24, c.y + s * 0.05), s * 0.05, color);
        }
        Icon::Rotate | Icon::Restart | Icon::Sync => {
            let r = s * 0.30;
            let pts: Vec<Pos2> = (0..18)
                .map(|i| {
                    let a = -0.3 + (i as f32 / 17.0) * 4.8;
                    Pos2::new(c.x + a.cos() * r, c.y + a.sin() * r)
                })
                .collect();
            painter.add(Shape::line(pts, stroke));
            let tip = Pos2::new(c.x + (-0.3f32).cos() * r, c.y + (-0.3f32).sin() * r);
            painter.line_segment([tip, Pos2::new(tip.x - s * 0.14, tip.y - s * 0.06)], stroke);
            painter.line_segment([tip, Pos2::new(tip.x + s * 0.04, tip.y - s * 0.15)], stroke);
        }
        Icon::Camera => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.04),
                Vec2::new(s * 0.78, s * 0.54),
            );
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            painter.circle_stroke(Pos2::new(c.x, c.y + s * 0.04), s * 0.15, stroke);
        }
        Icon::Video => {
            let r = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.10, c.y - s * 0.22),
                Vec2::new(s * 0.54, s * 0.44),
            );
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(r.right(), c.y - s * 0.06),
                    Pos2::new(rect.right() - s * 0.10, c.y - s * 0.18),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(r.right(), c.y + s * 0.06),
                    Pos2::new(rect.right() - s * 0.10, c.y + s * 0.18),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(rect.right() - s * 0.10, c.y - s * 0.18),
                    Pos2::new(rect.right() - s * 0.10, c.y + s * 0.18),
                ],
                stroke,
            );
        }
        Icon::Apk => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.64));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x, r.top() + s * 0.12),
                    Pos2::new(c.x, r.bottom() - s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.12, c.y + s * 0.04),
                    Pos2::new(c.x, r.bottom() - s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.12, c.y + s * 0.04),
                    Pos2::new(c.x, r.bottom() - s * 0.14),
                ],
                stroke,
            );
        }
        Icon::Volume => {
            let bx = rect.left() + s * 0.18;
            painter.line_segment(
                [Pos2::new(bx, c.y - s * 0.12), Pos2::new(bx, c.y + s * 0.12)],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(bx, c.y - s * 0.12),
                    Pos2::new(c.x + s * 0.02, c.y - s * 0.28),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(bx, c.y + s * 0.12),
                    Pos2::new(c.x + s * 0.02, c.y + s * 0.28),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.02, c.y - s * 0.28),
                    Pos2::new(c.x + s * 0.02, c.y + s * 0.28),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.18, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.18, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.30, c.y - s * 0.22),
                    Pos2::new(c.x + s * 0.30, c.y + s * 0.22),
                ],
                stroke,
            );
        }
        Icon::Folder => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.06),
                Vec2::new(s * 0.78, s * 0.56),
            );
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(r.left() + s * 0.04, r.top()),
                    Pos2::new(r.left() + s * 0.30, r.top() - s * 0.12),
                ],
                stroke,
            );
        }
        Icon::Macro => {
            painter.circle_stroke(c, s * 0.32, stroke);
            painter.circle_filled(c, s * 0.12, color);
        }
        Icon::Shake => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.42, s * 0.72));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(rect.left() + s * 0.12, c.y - s * 0.16),
                    Pos2::new(rect.left() + s * 0.12, c.y + s * 0.16),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(rect.right() - s * 0.12, c.y - s * 0.16),
                    Pos2::new(rect.right() - s * 0.12, c.y + s * 0.16),
                ],
                stroke,
            );
        }
        Icon::Trash => {
            let b = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.08),
                Vec2::new(s * 0.54, s * 0.56),
            );
            painter.rect_stroke(b, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.34, b.top()),
                    Pos2::new(c.x + s * 0.34, b.top()),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.12, b.top() - s * 0.10),
                    Pos2::new(c.x + s * 0.12, b.top() - s * 0.10),
                ],
                stroke,
            );
        }
        Icon::Cpu => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.50));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            for o in [-s * 0.12, s * 0.12] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + o, r.top() - s * 0.14),
                        Pos2::new(c.x + o, r.top()),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + o, r.bottom()),
                        Pos2::new(c.x + o, r.bottom() + s * 0.14),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(r.left() - s * 0.14, c.y + o),
                        Pos2::new(r.left(), c.y + o),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(r.right(), c.y + o),
                        Pos2::new(r.right() + s * 0.14, c.y + o),
                    ],
                    stroke,
                );
            }
        }
        Icon::Network => {
            for r in [0.12, 0.24, 0.36] {
                painter.circle_stroke(Pos2::new(c.x, c.y + s * 0.18), s * r, stroke);
            }
        }
        Icon::Disk => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.76, s * 0.44));
            painter.rect_stroke(r, CornerRadius::same(4), stroke, egui::StrokeKind::Inside);
            painter.circle_filled(Pos2::new(r.right() - s * 0.16, c.y), s * 0.055, color);
        }
        Icon::Code => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.16, c.y - s * 0.18),
                    Pos2::new(c.x - s * 0.34, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.34, c.y),
                    Pos2::new(c.x - s * 0.16, c.y + s * 0.18),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.16, c.y - s * 0.18),
                    Pos2::new(c.x + s * 0.34, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.34, c.y),
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.18),
                ],
                stroke,
            );
        }
        Icon::Sliders => {
            for (dy, kx) in [(-0.22, -0.10), (0.0, 0.14), (0.22, -0.04)] {
                let y = c.y + s * dy;
                painter.line_segment(
                    [
                        Pos2::new(rect.left() + s * 0.14, y),
                        Pos2::new(rect.right() - s * 0.14, y),
                    ],
                    stroke,
                );
                painter.circle_filled(Pos2::new(c.x + s * kx, y), s * 0.08, color);
            }
        }
        Icon::Back => {
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.14, c.y - s * 0.24),
                    Pos2::new(c.x - s * 0.16, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.16, c.y),
                    Pos2::new(c.x + s * 0.14, c.y + s * 0.24),
                ],
                stroke,
            );
        }
        Icon::Home => {
            painter.circle_filled(c, s * 0.24, color);
        }
        Icon::Recents => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.48));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
        }
        Icon::Close => {
            let d = s * 0.24;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                stroke,
            );
        }
        Icon::Minimize => {
            let d = s * 0.28;
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], stroke);
        }
        Icon::Maximize => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.50));
            painter.rect_stroke(r, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
        }
        Icon::Pin => {
            painter.circle_stroke(Pos2::new(c.x, c.y - s * 0.14), s * 0.20, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.06),
                    Pos2::new(c.x, c.y + s * 0.36),
                ],
                stroke,
            );
        }
        Icon::Sort => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.16, c.y - s * 0.26),
                    Pos2::new(c.x - s * 0.16, c.y + s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.28, c.y - s * 0.14),
                    Pos2::new(c.x - s * 0.16, c.y - s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.16, c.y - s * 0.26),
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.28, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.26),
                ],
                stroke,
            );
        }
        Icon::ChevronDown => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.24, c.y - s * 0.10),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.24, c.y - s * 0.10),
                ],
                stroke,
            );
        }
        Icon::ChevronRight => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.10, c.y - s * 0.24),
                    Pos2::new(c.x + s * 0.14, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.14, c.y),
                    Pos2::new(c.x - s * 0.10, c.y + s * 0.24),
                ],
                stroke,
            );
        }
        Icon::Check => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.26, c.y + s * 0.02),
                    Pos2::new(c.x - s * 0.06, c.y + s * 0.22),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.06, c.y + s * 0.22),
                    Pos2::new(c.x + s * 0.28, c.y - s * 0.20),
                ],
                stroke,
            );
        }
        Icon::Download => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.30),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.18, c.y - s * 0.04),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.18, c.y - s * 0.04),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.28, c.y + s * 0.30),
                    Pos2::new(c.x + s * 0.28, c.y + s * 0.30),
                ],
                stroke,
            );
        }
        Icon::Minus => {
            let d = s * 0.28;
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], stroke);
        }
        Icon::AlertTriangle => {
            let top = Pos2::new(c.x, rect.top() + s * 0.14);
            let bl = Pos2::new(rect.left() + s * 0.12, rect.bottom() - s * 0.16);
            let br = Pos2::new(rect.right() - s * 0.12, rect.bottom() - s * 0.16);
            painter.line_segment([top, bl], stroke);
            painter.line_segment([bl, br], stroke);
            painter.line_segment([br, top], stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.08),
                    Pos2::new(c.x, c.y + s * 0.10),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.21), s * 0.045, color);
        }
        Icon::Info => {
            painter.circle_stroke(c, s * 0.34, stroke);
            painter.circle_filled(Pos2::new(c.x, c.y - s * 0.14), s * 0.045, color);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.02),
                    Pos2::new(c.x, c.y + s * 0.18),
                ],
                stroke,
            );
        }
        Icon::Shield => {
            let top = Pos2::new(c.x, rect.top() + s * 0.12);
            let tl = Pos2::new(rect.left() + s * 0.18, rect.top() + s * 0.24);
            let tr = Pos2::new(rect.right() - s * 0.18, rect.top() + s * 0.24);
            let ml = Pos2::new(rect.left() + s * 0.20, c.y + s * 0.06);
            let mr = Pos2::new(rect.right() - s * 0.20, c.y + s * 0.06);
            let bot = Pos2::new(c.x, rect.bottom() - s * 0.12);
            painter.add(Shape::line(vec![top, tr, mr, bot, ml, tl, top], stroke));
        }
        Icon::Store => {
            let pts = vec![
                Pos2::new(c.x - s * 0.22, c.y - s * 0.30),
                Pos2::new(c.x + s * 0.30, c.y),
                Pos2::new(c.x - s * 0.22, c.y + s * 0.30),
            ];
            painter.add(Shape::closed_line(pts, stroke));
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.22, c.y - s * 0.30),
                    Pos2::new(c.x + s * 0.08, c.y + s * 0.14),
                ],
                Stroke::new(stroke.width * 0.85, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.22, c.y + s * 0.30),
                    Pos2::new(c.x + s * 0.08, c.y - s * 0.14),
                ],
                Stroke::new(stroke.width * 0.85, color),
            );
        }
        Icon::Feather => {
            painter.line_segment(
                [
                    Pos2::new(rect.left() + s * 0.18, rect.bottom() - s * 0.18),
                    Pos2::new(rect.right() - s * 0.18, rect.top() + s * 0.18),
                ],
                stroke,
            );
            painter.circle_stroke(Pos2::new(c.x + s * 0.06, c.y - s * 0.06), s * 0.26, stroke);
        }
        Icon::Layers => {
            let top = vec![
                Pos2::new(c.x, c.y - s * 0.32),
                Pos2::new(c.x + s * 0.34, c.y - s * 0.12),
                Pos2::new(c.x, c.y + s * 0.08),
                Pos2::new(c.x - s * 0.34, c.y - s * 0.12),
            ];
            painter.add(Shape::closed_line(top, stroke));
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.32, c.y + s * 0.08),
                    Pos2::new(c.x, c.y + s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.26),
                    Pos2::new(c.x + s * 0.32, c.y + s * 0.08),
                ],
                stroke,
            );
        }
    }
}
