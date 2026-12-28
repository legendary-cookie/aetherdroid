//! Unified optical-precision (1.5px stroke) geometric vector icon library for AetherDroid Desktop.
//! Calibrated for crisp 14–20px Windows Fluent legibility; zero emojis, zero broken Unicode glyphs.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use std::f32::consts::TAU;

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
    VolumeOff,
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
    Restore,
    Pin,
    Sort,
    ChevronDown,
    ChevronRight,
    ChevronUp,
    Check,
    Download,
    Upload,
    Minus,
    AlertTriangle,
    Info,
    Shield,
    Store,
    Feather,
    Layers,
    Sparkles,
    Eye,
    EyeOff,
}

fn arc_points(center: Pos2, radius: f32, start_rad: f32, end_rad: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps.max(1) as f32;
            let a = start_rad + (end_rad - start_rad) * t;
            Pos2::new(center.x + a.cos() * radius, center.y + a.sin() * radius)
        })
        .collect()
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = Pos2::new(rect.center().x.round(), rect.center().y.round());
    let s = rect.width().min(rect.height());
    let stroke = Stroke::new((s * 0.092).clamp(1.25, 1.75), color);

    match icon {
        Icon::BrandA => {
            // Original folded prism 'A' fallback glyph
            let left = vec![
                Pos2::new(c.x, rect.top() + s * 0.12),
                Pos2::new(rect.left() + s * 0.14, rect.bottom() - s * 0.12),
                Pos2::new(rect.left() + s * 0.30, rect.bottom() - s * 0.12),
                Pos2::new(c.x, rect.top() + s * 0.42),
            ];
            let right = vec![
                Pos2::new(c.x, rect.top() + s * 0.12),
                Pos2::new(rect.right() - s * 0.14, rect.bottom() - s * 0.12),
                Pos2::new(rect.right() - s * 0.30, rect.bottom() - s * 0.12),
                Pos2::new(c.x, rect.top() + s * 0.42),
            ];
            painter.add(Shape::convex_polygon(left, color, Stroke::NONE));
            painter.add(Shape::convex_polygon(
                right,
                color.linear_multiply(0.84),
                Stroke::NONE,
            ));
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.17, c.y + s * 0.15),
                    Pos2::new(c.x + s * 0.17, c.y + s * 0.15),
                ],
                Stroke::new((s * 0.13).max(1.8), color),
            );
        }
        Icon::Devices => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.56, s * 0.82));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.09, r.bottom() - s * 0.13),
                    Pos2::new(c.x + s * 0.09, r.bottom() - s * 0.13),
                ],
                stroke,
            );
        }
        Icon::Remote => {
            let mon = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.08, rect.top() + s * 0.18),
                Vec2::new(s * 0.62, s * 0.44),
            );
            painter.rect_stroke(mon, CornerRadius::same(2), stroke, StrokeKind::Inside);
            let ph = Rect::from_min_size(
                Pos2::new(rect.right() - s * 0.34, rect.top() + s * 0.38),
                Vec2::new(s * 0.26, s * 0.44),
            );
            painter.rect_stroke(ph, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(mon.center().x - s * 0.12, mon.bottom() + s * 0.14),
                    Pos2::new(mon.center().x + s * 0.08, mon.bottom() + s * 0.14),
                ],
                stroke,
            );
        }
        Icon::Tools | Icon::Grid => {
            let g = s * 0.29;
            let o = s * 0.21;
            for dx in [-o, o] {
                for dy in [-o, o] {
                    let r = Rect::from_center_size(Pos2::new(c.x + dx, c.y + dy), Vec2::splat(g));
                    painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
                }
            }
        }
        Icon::Plus => {
            let d = s * 0.29;
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], stroke);
            painter.line_segment([Pos2::new(c.x, c.y - d), Pos2::new(c.x, c.y + d)], stroke);
        }
        Icon::Clone => {
            let back = Rect::from_center_size(
                Pos2::new(c.x - s * 0.10, c.y - s * 0.10),
                Vec2::splat(s * 0.48),
            );
            let front = Rect::from_center_size(
                Pos2::new(c.x + s * 0.10, c.y + s * 0.10),
                Vec2::splat(s * 0.48),
            );
            painter.rect_stroke(back, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.rect_stroke(front, CornerRadius::same(2), stroke, StrokeKind::Inside);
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
                painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
            }
        }
        Icon::Search => {
            let oc = Pos2::new(c.x - s * 0.08, c.y - s * 0.08);
            painter.circle_stroke(oc, s * 0.27, stroke);
            painter.line_segment(
                [
                    Pos2::new(oc.x + s * 0.20, oc.y + s * 0.20),
                    Pos2::new(rect.right() - s * 0.14, rect.bottom() - s * 0.14),
                ],
                stroke,
            );
        }
        Icon::List => {
            for dy in [-0.25, 0.0, 0.25] {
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
            // Smooth arched notification bell dome + clapper
            let dome = arc_points(
                Pos2::new(c.x, c.y - s * 0.03),
                s * 0.25,
                std::f32::consts::PI,
                TAU,
                16,
            );
            let mut body = vec![Pos2::new(c.x - s * 0.30, c.y + s * 0.20)];
            body.push(Pos2::new(c.x - s * 0.25, c.y + s * 0.08));
            body.extend(dome);
            body.push(Pos2::new(c.x + s * 0.25, c.y + s * 0.08));
            body.push(Pos2::new(c.x + s * 0.30, c.y + s * 0.20));
            painter.add(Shape::line(body, stroke));
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.32, c.y + s * 0.20),
                    Pos2::new(c.x + s * 0.32, c.y + s * 0.20),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.33), s * 0.06, color);
        }
        Icon::Settings => {
            painter.circle_stroke(c, s * 0.16, stroke);
            painter.circle_stroke(c, s * 0.30, stroke);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * s * 0.30, c.y + a.sin() * s * 0.30),
                        Pos2::new(c.x + a.cos() * s * 0.39, c.y + a.sin() * s * 0.39),
                    ],
                    stroke,
                );
            }
        }
        Icon::Play => {
            let pts = vec![
                Pos2::new(c.x - s * 0.16, c.y - s * 0.27),
                Pos2::new(c.x + s * 0.28, c.y),
                Pos2::new(c.x - s * 0.16, c.y + s * 0.27),
            ];
            painter.add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Stop => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.46));
            painter.rect_filled(r, CornerRadius::same(2), color);
        }
        Icon::Monitor => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y - s * 0.06),
                Vec2::new(s * 0.76, s * 0.52),
            );
            painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.18, r.bottom() + s * 0.14),
                    Pos2::new(c.x + s * 0.18, r.bottom() + s * 0.14),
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
                painter.circle_filled(Pos2::new(c.x + s * dx, c.y), s * 0.072, color);
            }
        }
        Icon::Fullscreen => {
            let d = s * 0.32;
            let t = s * 0.16;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let pt = Pos2::new(c.x + sx * d, c.y + sy * d);
                painter.line_segment([pt, Pos2::new(pt.x - sx * t, pt.y)], stroke);
                painter.line_segment([pt, Pos2::new(pt.x, pt.y - sy * t)], stroke);
            }
        }
        Icon::Keyboard => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.80, s * 0.54));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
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
            painter.rect_stroke(r, CornerRadius::same(6), stroke, StrokeKind::Inside);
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
            let pts = arc_points(c, r, -0.35, 4.55, 22);
            painter.add(Shape::line(pts, stroke));
            let tip = Pos2::new(c.x + (-0.35f32).cos() * r, c.y + (-0.35f32).sin() * r);
            painter.line_segment([tip, Pos2::new(tip.x - s * 0.14, tip.y - s * 0.05)], stroke);
            painter.line_segment([tip, Pos2::new(tip.x + s * 0.03, tip.y - s * 0.15)], stroke);
        }
        Icon::Camera => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.04),
                Vec2::new(s * 0.78, s * 0.54),
            );
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.circle_stroke(Pos2::new(c.x, c.y + s * 0.04), s * 0.14, stroke);
        }
        Icon::Video => {
            let r = Rect::from_min_size(
                Pos2::new(rect.left() + s * 0.10, c.y - s * 0.22),
                Vec2::new(s * 0.54, s * 0.44),
            );
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
            let tri = vec![
                Pos2::new(r.right() + s * 0.02, c.y - s * 0.07),
                Pos2::new(rect.right() - s * 0.10, c.y - s * 0.18),
                Pos2::new(rect.right() - s * 0.10, c.y + s * 0.18),
                Pos2::new(r.right() + s * 0.02, c.y + s * 0.07),
            ];
            painter.add(Shape::closed_line(tri, stroke));
        }
        Icon::Apk => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.64));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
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
        Icon::Volume | Icon::VolumeOff => {
            let bx = rect.left() + s * 0.16;
            let cone = vec![
                Pos2::new(bx, c.y - s * 0.12),
                Pos2::new(c.x - s * 0.02, c.y - s * 0.26),
                Pos2::new(c.x - s * 0.02, c.y + s * 0.26),
                Pos2::new(bx, c.y + s * 0.12),
            ];
            painter.add(Shape::closed_line(cone, stroke));
            if icon == Icon::Volume {
                let w1 = arc_points(Pos2::new(c.x + s * 0.02, c.y), s * 0.16, -0.75, 0.75, 10);
                let w2 = arc_points(Pos2::new(c.x + s * 0.02, c.y), s * 0.28, -0.82, 0.82, 12);
                painter.add(Shape::line(w1, stroke));
                painter.add(Shape::line(w2, stroke));
            } else {
                painter.line_segment(
                    [
                        Pos2::new(c.x + s * 0.12, c.y - s * 0.14),
                        Pos2::new(c.x + s * 0.34, c.y + s * 0.14),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + s * 0.34, c.y - s * 0.14),
                        Pos2::new(c.x + s * 0.12, c.y + s * 0.14),
                    ],
                    stroke,
                );
            }
        }
        Icon::Folder => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.06),
                Vec2::new(s * 0.78, s * 0.54),
            );
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(r.left() + s * 0.04, r.top()),
                    Pos2::new(r.left() + s * 0.28, r.top() - s * 0.11),
                ],
                stroke,
            );
        }
        Icon::Macro => {
            painter.circle_stroke(c, s * 0.31, stroke);
            painter.circle_filled(c, s * 0.12, color);
        }
        Icon::Shake => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.42, s * 0.72));
            painter.rect_stroke(r, CornerRadius::same(3), stroke, StrokeKind::Inside);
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
                Vec2::new(s * 0.52, s * 0.54),
            );
            painter.rect_stroke(b, CornerRadius::same(2), stroke, StrokeKind::Inside);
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
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.48));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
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
            let base = Pos2::new(c.x, c.y + s * 0.24);
            painter.circle_filled(base, s * 0.06, color);
            for rad in [0.18, 0.32, 0.46] {
                let pts = arc_points(base, s * rad, -2.35, -0.79, 14);
                painter.add(Shape::line(pts, stroke));
            }
        }
        Icon::Disk => {
            let r = Rect::from_center_size(c, Vec2::new(s * 0.76, s * 0.44));
            painter.rect_stroke(r, CornerRadius::same(4), stroke, StrokeKind::Inside);
            painter.circle_filled(Pos2::new(r.right() - s * 0.16, c.y), s * 0.055, color);
        }
        Icon::Code => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.14, c.y - s * 0.18),
                    Pos2::new(c.x - s * 0.32, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.32, c.y),
                    Pos2::new(c.x - s * 0.14, c.y + s * 0.18),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.14, c.y - s * 0.18),
                    Pos2::new(c.x + s * 0.32, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.32, c.y),
                    Pos2::new(c.x + s * 0.14, c.y + s * 0.18),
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
            painter.circle_stroke(c, s * 0.24, stroke);
        }
        Icon::Recents => {
            let r = Rect::from_center_size(c, Vec2::splat(s * 0.46));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, StrokeKind::Inside);
        }
        Icon::Close => {
            let d = (s * 0.32).min(5.0);
            let cs = Stroke::new(1.3, color);
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                cs,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                cs,
            );
        }
        Icon::Minimize => {
            let d = (s * 0.36).min(5.5);
            let cs = Stroke::new(1.25, color);
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], cs);
        }
        Icon::Maximize => {
            let side = (s * 0.66).clamp(8.5, 10.5);
            let r = Rect::from_center_size(c, Vec2::splat(side));
            painter.rect_stroke(
                r,
                CornerRadius::same(2),
                Stroke::new(1.2, color),
                StrokeKind::Inside,
            );
        }
        Icon::Restore => {
            let side = (s * 0.56).clamp(7.5, 9.0);
            let front = Rect::from_center_size(Pos2::new(c.x - 1.2, c.y + 1.2), Vec2::splat(side));
            let back = Rect::from_center_size(Pos2::new(c.x + 1.5, c.y - 1.5), Vec2::splat(side));
            let cs = Stroke::new(1.15, color);
            painter.line_segment(
                [
                    Pos2::new(back.left(), back.top()),
                    Pos2::new(back.right(), back.top()),
                ],
                cs,
            );
            painter.line_segment(
                [
                    Pos2::new(back.right(), back.top()),
                    Pos2::new(back.right(), back.bottom()),
                ],
                cs,
            );
            painter.rect_stroke(front, CornerRadius::same(1), cs, StrokeKind::Inside);
        }
        Icon::Pin => {
            painter.circle_stroke(Pos2::new(c.x, c.y - s * 0.14), s * 0.19, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.05),
                    Pos2::new(c.x, c.y + s * 0.35),
                ],
                stroke,
            );
        }
        Icon::Sort => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.16, c.y - s * 0.25),
                    Pos2::new(c.x - s * 0.16, c.y + s * 0.25),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.27, c.y - s * 0.14),
                    Pos2::new(c.x - s * 0.16, c.y - s * 0.25),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.16, c.y - s * 0.25),
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.25),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.27, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.16, c.y + s * 0.25),
                ],
                stroke,
            );
        }
        Icon::ChevronDown => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.23, c.y - s * 0.09),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.23, c.y - s * 0.09),
                ],
                stroke,
            );
        }
        Icon::ChevronUp => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.23, c.y + s * 0.09),
                    Pos2::new(c.x, c.y - s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.23, c.y + s * 0.09),
                ],
                stroke,
            );
        }
        Icon::ChevronRight => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.09, c.y - s * 0.23),
                    Pos2::new(c.x + s * 0.14, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.14, c.y),
                    Pos2::new(c.x - s * 0.09, c.y + s * 0.23),
                ],
                stroke,
            );
        }
        Icon::Check => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.25, c.y + s * 0.02),
                    Pos2::new(c.x - s * 0.05, c.y + s * 0.22),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.05, c.y + s * 0.22),
                    Pos2::new(c.x + s * 0.27, c.y - s * 0.20),
                ],
                stroke,
            );
        }
        Icon::Download => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.28),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.17, c.y - s * 0.03),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.17, c.y - s * 0.03),
                    Pos2::new(c.x, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.27, c.y + s * 0.29),
                    Pos2::new(c.x + s * 0.27, c.y + s * 0.29),
                ],
                stroke,
            );
        }
        Icon::Upload => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.16),
                    Pos2::new(c.x, c.y - s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.17, c.y - s * 0.09),
                    Pos2::new(c.x, c.y - s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.17, c.y - s * 0.09),
                    Pos2::new(c.x, c.y - s * 0.26),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.27, c.y + s * 0.29),
                    Pos2::new(c.x + s * 0.27, c.y + s * 0.29),
                ],
                stroke,
            );
        }
        Icon::Minus => {
            let d = s * 0.28;
            painter.line_segment([Pos2::new(c.x - d, c.y), Pos2::new(c.x + d, c.y)], stroke);
        }
        Icon::AlertTriangle => {
            let pts = vec![
                Pos2::new(c.x, rect.top() + s * 0.14),
                Pos2::new(rect.right() - s * 0.12, rect.bottom() - s * 0.16),
                Pos2::new(rect.left() + s * 0.12, rect.bottom() - s * 0.16),
            ];
            painter.add(Shape::closed_line(pts, stroke));
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.07),
                    Pos2::new(c.x, c.y + s * 0.09),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.20), s * 0.045, color);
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
            let pts = vec![
                Pos2::new(c.x, rect.top() + s * 0.12),
                Pos2::new(rect.right() - s * 0.18, rect.top() + s * 0.24),
                Pos2::new(rect.right() - s * 0.20, c.y + s * 0.06),
                Pos2::new(c.x, rect.bottom() - s * 0.12),
                Pos2::new(rect.left() + s * 0.20, c.y + s * 0.06),
                Pos2::new(rect.left() + s * 0.18, rect.top() + s * 0.24),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        Icon::Store => {
            let pts = vec![
                Pos2::new(c.x - s * 0.22, c.y - s * 0.28),
                Pos2::new(c.x + s * 0.28, c.y),
                Pos2::new(c.x - s * 0.22, c.y + s * 0.28),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        Icon::Feather => {
            painter.line_segment(
                [
                    Pos2::new(rect.left() + s * 0.18, rect.bottom() - s * 0.18),
                    Pos2::new(rect.right() - s * 0.18, rect.top() + s * 0.18),
                ],
                stroke,
            );
            painter.circle_stroke(Pos2::new(c.x + s * 0.06, c.y - s * 0.06), s * 0.25, stroke);
        }
        Icon::Layers => {
            let top = vec![
                Pos2::new(c.x, c.y - s * 0.30),
                Pos2::new(c.x + s * 0.34, c.y - s * 0.12),
                Pos2::new(c.x, c.y + s * 0.06),
                Pos2::new(c.x - s * 0.34, c.y - s * 0.12),
            ];
            painter.add(Shape::closed_line(top, stroke));
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.32, c.y + s * 0.08),
                    Pos2::new(c.x, c.y + s * 0.25),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.25),
                    Pos2::new(c.x + s * 0.32, c.y + s * 0.08),
                ],
                stroke,
            );
        }
        Icon::Sparkles => {
            let pts = vec![
                Pos2::new(c.x, c.y - s * 0.34),
                Pos2::new(c.x + s * 0.09, c.y - s * 0.09),
                Pos2::new(c.x + s * 0.34, c.y),
                Pos2::new(c.x + s * 0.09, c.y + s * 0.09),
                Pos2::new(c.x, c.y + s * 0.34),
                Pos2::new(c.x - s * 0.09, c.y + s * 0.09),
                Pos2::new(c.x - s * 0.34, c.y),
                Pos2::new(c.x - s * 0.09, c.y - s * 0.09),
            ];
            painter.add(Shape::closed_line(pts, stroke));
        }
        Icon::Eye | Icon::EyeOff => {
            let top = arc_points(Pos2::new(c.x, c.y + s * 0.18), s * 0.38, -2.55, -0.59, 12);
            let bot = arc_points(Pos2::new(c.x, c.y - s * 0.18), s * 0.38, 0.59, 2.55, 12);
            painter.add(Shape::line(top, stroke));
            painter.add(Shape::line(bot, stroke));
            painter.circle_stroke(c, s * 0.12, stroke);
            if icon == Icon::EyeOff {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.28, c.y - s * 0.28),
                        Pos2::new(c.x + s * 0.28, c.y + s * 0.28),
                    ],
                    stroke,
                );
            }
        }
    }
}
