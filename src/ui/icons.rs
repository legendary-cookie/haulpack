use eframe::egui::{self, Color32, Painter, Pos2, Rect, Response, Sense, Stroke, Vec2};

#[allow(dead_code)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Grip,
    ChevronUp,
    ChevronDown,
    ChevronsUp,
    ChevronsDown,
    Plus,
    Copy,
    Paste,
    Sort,
    Folder,
    Undo,
    Redo,
    Search,
    Close,
    Trash,
    ExternalLink,
    Play,
    Check,
    Alert,
    Library,
    Profiles,
    Settings,
    Layers,
    Refresh,
    Download,
    Shield,
    Sun,
    Moon,
    BoxCube,
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.38;
    let stroke = Stroke::new(1.6_f32, color);
    let thin = Stroke::new(1.35_f32, color);

    match icon {
        Icon::Grip => {
            let dx = s * 0.4;
            let dy = s * 0.56;
            for row in [-1.0, 0.0, 1.0] {
                for col in [-1.0, 1.0] {
                    painter.circle_filled(Pos2::new(c.x + col * dx, c.y + row * dy), 1.3, color);
                }
            }
        }
        Icon::ChevronUp => {
            let pts = [
                Pos2::new(c.x - s * 0.65, c.y + s * 0.28),
                Pos2::new(c.x, c.y - s * 0.36),
                Pos2::new(c.x + s * 0.65, c.y + s * 0.28),
            ];
            painter.line_segment([pts[0], pts[1]], stroke);
            painter.line_segment([pts[1], pts[2]], stroke);
        }
        Icon::ChevronDown => {
            let pts = [
                Pos2::new(c.x - s * 0.65, c.y - s * 0.28),
                Pos2::new(c.x, c.y + s * 0.36),
                Pos2::new(c.x + s * 0.65, c.y - s * 0.28),
            ];
            painter.line_segment([pts[0], pts[1]], stroke);
            painter.line_segment([pts[1], pts[2]], stroke);
        }
        Icon::ChevronsUp => {
            for off in [-0.26, 0.32] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.6, c.y + s * (off + 0.22)),
                        Pos2::new(c.x, c.y + s * (off - 0.32)),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x, c.y + s * (off - 0.32)),
                        Pos2::new(c.x + s * 0.6, c.y + s * (off + 0.22)),
                    ],
                    stroke,
                );
            }
        }
        Icon::ChevronsDown => {
            for off in [-0.32, 0.26] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.6, c.y + s * (off - 0.22)),
                        Pos2::new(c.x, c.y + s * (off + 0.32)),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x, c.y + s * (off + 0.32)),
                        Pos2::new(c.x + s * 0.6, c.y + s * (off - 0.22)),
                    ],
                    stroke,
                );
            }
        }
        Icon::Plus => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.72, c.y),
                    Pos2::new(c.x + s * 0.72, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.72),
                    Pos2::new(c.x, c.y + s * 0.72),
                ],
                stroke,
            );
        }
        Icon::Close => {
            let d = s * 0.56;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                stroke,
            );
        }
        Icon::Copy => {
            let back = Rect::from_center_size(
                Pos2::new(c.x + s * 0.2, c.y - s * 0.2),
                Vec2::new(s * 1.05, s * 1.15),
            );
            let front = Rect::from_center_size(
                Pos2::new(c.x - s * 0.2, c.y + s * 0.2),
                Vec2::new(s * 1.05, s * 1.15),
            );
            painter.rect_stroke(back, 2.2, thin, egui::StrokeKind::Middle);
            painter.rect_stroke(front, 2.2, stroke, egui::StrokeKind::Middle);
        }
        Icon::Paste => {
            let body = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.14),
                Vec2::new(s * 1.24, s * 1.38),
            );
            let clip = Rect::from_center_size(
                Pos2::new(c.x, c.y - s * 0.62),
                Vec2::new(s * 0.62, s * 0.32),
            );
            painter.rect_stroke(body, 2.5, stroke, egui::StrokeKind::Middle);
            painter.rect_filled(clip, 1.5, color);
        }
        Icon::Sort => {
            // Clean staggered ascending priority bars + up chevron
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.78, c.y - s * 0.48),
                    Pos2::new(c.x + s * 0.22, c.y - s * 0.48),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.78, c.y),
                    Pos2::new(c.x + s * 0.02, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.78, c.y + s * 0.48),
                    Pos2::new(c.x - s * 0.18, c.y + s * 0.48),
                ],
                stroke,
            );
            // Up arrow on right
            let ax = c.x + s * 0.56;
            painter.line_segment(
                [Pos2::new(ax, c.y - s * 0.52), Pos2::new(ax, c.y + s * 0.54)],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(ax - s * 0.26, c.y - s * 0.24),
                    Pos2::new(ax, c.y - s * 0.54),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(ax + s * 0.26, c.y - s * 0.24),
                    Pos2::new(ax, c.y - s * 0.54),
                ],
                stroke,
            );
        }
        Icon::Folder => {
            let l = c.x - s * 0.78;
            let r = c.x + s * 0.78;
            let t = c.y - s * 0.58;
            let mid_y = c.y - s * 0.26;
            let b = c.y + s * 0.62;
            let pts = [
                Pos2::new(l, b),
                Pos2::new(l, t),
                Pos2::new(l + s * 0.58, t),
                Pos2::new(l + s * 0.76, mid_y),
                Pos2::new(r, mid_y),
                Pos2::new(r, b),
                Pos2::new(l, b),
            ];
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], stroke);
            }
        }
        Icon::Undo => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.65, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.35, c.y - s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.35, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.62, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.62, c.y + s * 0.14),
                    Pos2::new(c.x + s * 0.35, c.y + s * 0.44),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.65, c.y - s * 0.14),
                    Pos2::new(c.x - s * 0.26, c.y - s * 0.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.65, c.y - s * 0.14),
                    Pos2::new(c.x - s * 0.26, c.y + s * 0.22),
                ],
                stroke,
            );
        }
        Icon::Redo => {
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.65, c.y - s * 0.14),
                    Pos2::new(c.x - s * 0.35, c.y - s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.35, c.y - s * 0.14),
                    Pos2::new(c.x - s * 0.62, c.y + s * 0.14),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.62, c.y + s * 0.14),
                    Pos2::new(c.x - s * 0.35, c.y + s * 0.44),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.65, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.26, c.y - s * 0.5),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.65, c.y - s * 0.14),
                    Pos2::new(c.x + s * 0.26, c.y + s * 0.22),
                ],
                stroke,
            );
        }
        Icon::Search => {
            let center = Pos2::new(c.x - s * 0.16, c.y - s * 0.16);
            painter.circle_stroke(center, s * 0.56, stroke);
            painter.line_segment(
                [
                    Pos2::new(center.x + s * 0.4, center.y + s * 0.4),
                    Pos2::new(c.x + s * 0.78, c.y + s * 0.78),
                ],
                stroke,
            );
        }
        Icon::Trash => {
            let body = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.18),
                Vec2::new(s * 1.06, s * 1.12),
            );
            painter.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.72, c.y - s * 0.38),
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.38),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.26, c.y - s * 0.64),
                    Pos2::new(c.x + s * 0.26, c.y - s * 0.64),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.18, c.y - s * 0.1),
                    Pos2::new(c.x - s * 0.18, c.y + s * 0.44),
                ],
                thin,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.18, c.y - s * 0.1),
                    Pos2::new(c.x + s * 0.18, c.y + s * 0.44),
                ],
                thin,
            );
        }
        Icon::ExternalLink => {
            let r = Rect::from_center_size(
                Pos2::new(c.x - s * 0.12, c.y + s * 0.12),
                Vec2::splat(s * 1.12),
            );
            painter.rect_stroke(r, 2.0, thin, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.05, c.y + s * 0.05),
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.72),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.26, c.y - s * 0.72),
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.72),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.72),
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.26),
                ],
                stroke,
            );
        }
        Icon::Play => {
            let pts = vec![
                Pos2::new(c.x - s * 0.42, c.y - s * 0.62),
                Pos2::new(c.x + s * 0.66, c.y),
                Pos2::new(c.x - s * 0.42, c.y + s * 0.62),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Check => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.62, c.y + s * 0.04),
                    Pos2::new(c.x - s * 0.14, c.y + s * 0.52),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.14, c.y + s * 0.52),
                    Pos2::new(c.x + s * 0.68, c.y - s * 0.46),
                ],
                stroke,
            );
        }
        Icon::Alert => {
            let top = Pos2::new(c.x, c.y - s * 0.76);
            let left = Pos2::new(c.x - s * 0.8, c.y + s * 0.66);
            let right = Pos2::new(c.x + s * 0.8, c.y + s * 0.66);
            painter.line_segment([top, left], stroke);
            painter.line_segment([left, right], stroke);
            painter.line_segment([right, top], stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.24),
                    Pos2::new(c.x, c.y + s * 0.22),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.46), 1.2, color);
        }
        Icon::Library => {
            // Crisp 2x2 geometric grid representing mod library
            let gap = s * 0.16;
            let cell = s * 0.62;
            for ry in [-1.0, 1.0] {
                for rx in [-1.0, 1.0] {
                    let center = Pos2::new(
                        c.x + rx * (cell * 0.5 + gap * 0.5),
                        c.y + ry * (cell * 0.5 + gap * 0.5),
                    );
                    painter.rect_stroke(
                        Rect::from_center_size(center, Vec2::splat(cell)),
                        1.8,
                        stroke,
                        egui::StrokeKind::Middle,
                    );
                }
            }
        }
        Icon::Profiles => {
            // Crisp driver silhouette
            painter.circle_stroke(Pos2::new(c.x, c.y - s * 0.34), s * 0.36, stroke);
            let arc_pts = [
                Pos2::new(c.x - s * 0.68, c.y + s * 0.68),
                Pos2::new(c.x - s * 0.56, c.y + s * 0.34),
                Pos2::new(c.x - s * 0.26, c.y + s * 0.2),
                Pos2::new(c.x + s * 0.26, c.y + s * 0.2),
                Pos2::new(c.x + s * 0.56, c.y + s * 0.34),
                Pos2::new(c.x + s * 0.68, c.y + s * 0.68),
            ];
            for w in arc_pts.windows(2) {
                painter.line_segment([w[0], w[1]], stroke);
            }
        }
        Icon::Settings => {
            // Precision 8-tooth gear
            painter.circle_stroke(c, s * 0.34, stroke);
            painter.circle_stroke(c, s * 0.6, thin);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::TAU / 8.0;
                let p1 = Pos2::new(c.x + a.cos() * s * 0.6, c.y + a.sin() * s * 0.6);
                let p2 = Pos2::new(c.x + a.cos() * s * 0.84, c.y + a.sin() * s * 0.84);
                painter.line_segment([p1, p2], stroke);
            }
        }
        Icon::Layers => {
            // Stacked diamond layers
            let top = [
                Pos2::new(c.x, c.y - s * 0.72),
                Pos2::new(c.x + s * 0.78, c.y - s * 0.24),
                Pos2::new(c.x, c.y + s * 0.22),
                Pos2::new(c.x - s * 0.78, c.y - s * 0.24),
            ];
            for i in 0..4 {
                painter.line_segment([top[i], top[(i + 1) % 4]], stroke);
            }
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.74, c.y + s * 0.22),
                    Pos2::new(c.x, c.y + s * 0.68),
                ],
                thin,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.68),
                    Pos2::new(c.x + s * 0.74, c.y + s * 0.22),
                ],
                thin,
            );
        }
        Icon::Refresh => {
            let r = s * 0.6;
            let segments = 14;
            for i in 0..11 {
                let a0 = -0.5 + (i as f32) * std::f32::consts::TAU / (segments as f32);
                let a1 = -0.5 + ((i + 1) as f32) * std::f32::consts::TAU / (segments as f32);
                painter.line_segment(
                    [
                        Pos2::new(c.x + a0.cos() * r, c.y + a0.sin() * r),
                        Pos2::new(c.x + a1.cos() * r, c.y + a1.sin() * r),
                    ],
                    stroke,
                );
            }
            let tip = Pos2::new(c.x + (-0.5_f32).cos() * r, c.y + (-0.5_f32).sin() * r);
            painter.line_segment([tip, Pos2::new(tip.x - s * 0.34, tip.y - s * 0.06)], stroke);
            painter.line_segment([tip, Pos2::new(tip.x + s * 0.02, tip.y - s * 0.36)], stroke);
        }
        Icon::Download => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.68),
                    Pos2::new(c.x, c.y + s * 0.32),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.42, c.y - s * 0.08),
                    Pos2::new(c.x, c.y + s * 0.36),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.42, c.y - s * 0.08),
                    Pos2::new(c.x, c.y + s * 0.36),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.68, c.y + s * 0.66),
                    Pos2::new(c.x + s * 0.68, c.y + s * 0.66),
                ],
                stroke,
            );
        }
        Icon::Shield => {
            let pts = [
                Pos2::new(c.x, c.y - s * 0.78),
                Pos2::new(c.x + s * 0.66, c.y - s * 0.48),
                Pos2::new(c.x + s * 0.56, c.y + s * 0.24),
                Pos2::new(c.x, c.y + s * 0.78),
                Pos2::new(c.x - s * 0.56, c.y + s * 0.24),
                Pos2::new(c.x - s * 0.66, c.y - s * 0.48),
            ];
            for i in 0..pts.len() {
                painter.line_segment([pts[i], pts[(i + 1) % pts.len()]], stroke);
            }
        }
        Icon::Sun => {
            painter.circle_stroke(c, s * 0.36, stroke);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::TAU / 8.0;
                painter.line_segment(
                    [
                        Pos2::new(c.x + a.cos() * s * 0.58, c.y + a.sin() * s * 0.58),
                        Pos2::new(c.x + a.cos() * s * 0.84, c.y + a.sin() * s * 0.84),
                    ],
                    thin,
                );
            }
        }
        Icon::Moon => {
            let r = s * 0.64;
            let pts: Vec<Pos2> = (0..12)
                .map(|i| {
                    let a = -0.9 + (i as f32) * 3.8 / 11.0;
                    Pos2::new(c.x + a.cos() * r, c.y + a.sin() * r)
                })
                .collect();
            for w in pts.windows(2) {
                painter.line_segment([w[0], w[1]], stroke);
            }
            painter.line_segment([pts[0], Pos2::new(c.x - s * 0.08, c.y - s * 0.04)], thin);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.08, c.y - s * 0.04),
                    *pts.last().unwrap(),
                ],
                thin,
            );
        }
        Icon::BoxCube => {
            let pts = [
                Pos2::new(c.x, c.y - s * 0.76),
                Pos2::new(c.x + s * 0.72, c.y - s * 0.36),
                Pos2::new(c.x + s * 0.72, c.y + s * 0.38),
                Pos2::new(c.x, c.y + s * 0.78),
                Pos2::new(c.x - s * 0.72, c.y + s * 0.38),
                Pos2::new(c.x - s * 0.72, c.y - s * 0.36),
            ];
            for i in 0..6 {
                painter.line_segment([pts[i], pts[(i + 1) % 6]], stroke);
            }
            painter.line_segment([pts[5], c], thin);
            painter.line_segment([pts[1], c], thin);
            painter.line_segment([c, pts[3]], thin);
        }
    }
}

pub fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    tooltip: &str,
    color: Color32,
    hover_color: Color32,
    enabled: bool,
) -> Response {
    let p = crate::ui::theme::palette(ui.ctx());
    let size = Vec2::splat(28.0);
    let (rect, resp) = ui.allocate_exact_size(
        size,
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if ui.is_rect_visible(rect) {
        let fg = if !enabled {
            p.text_disabled
        } else if resp.hovered() {
            hover_color
        } else {
            color
        };
        if enabled && resp.hovered() {
            ui.painter().rect_filled(rect, 7.0, p.hover);
            ui.painter().rect_stroke(
                rect,
                7.0,
                Stroke::new(1.0_f32, p.border),
                egui::StrokeKind::Inside,
            );
        }
        paint_icon(ui.painter(), rect, icon, fg);
    }
    resp.on_hover_text(tooltip)
}
