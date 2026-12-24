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
}

pub fn paint_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) * 0.36;
    let stroke = Stroke::new(1.5_f32, color);

    match icon {
        Icon::Grip => {
            let dx = s * 0.42;
            let dy = s * 0.56;
            for row in [-1.0, 0.0, 1.0] {
                for col in [-1.0, 1.0] {
                    painter.circle_filled(Pos2::new(c.x + col * dx, c.y + row * dy), 1.35, color);
                }
            }
        }
        Icon::ChevronUp => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.7, c.y + s * 0.3),
                    Pos2::new(c.x, c.y - s * 0.4),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.4),
                    Pos2::new(c.x + s * 0.7, c.y + s * 0.3),
                ],
                stroke,
            );
        }
        Icon::ChevronDown => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.7, c.y - s * 0.3),
                    Pos2::new(c.x, c.y + s * 0.4),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + s * 0.4),
                    Pos2::new(c.x + s * 0.7, c.y - s * 0.3),
                ],
                stroke,
            );
        }
        Icon::ChevronsUp => {
            for off in [-0.25, 0.35] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.65, c.y + s * (off + 0.2)),
                        Pos2::new(c.x, c.y + s * (off - 0.35)),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x, c.y + s * (off - 0.35)),
                        Pos2::new(c.x + s * 0.65, c.y + s * (off + 0.2)),
                    ],
                    stroke,
                );
            }
        }
        Icon::ChevronsDown => {
            for off in [-0.35, 0.25] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.65, c.y + s * (off - 0.2)),
                        Pos2::new(c.x, c.y + s * (off + 0.35)),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x, c.y + s * (off + 0.35)),
                        Pos2::new(c.x + s * 0.65, c.y + s * (off - 0.2)),
                    ],
                    stroke,
                );
            }
        }
        Icon::Plus => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.75, c.y),
                    Pos2::new(c.x + s * 0.75, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.75),
                    Pos2::new(c.x, c.y + s * 0.75),
                ],
                stroke,
            );
        }
        Icon::Close => {
            let d = s * 0.62;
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
            let r1 = Rect::from_center_size(
                Pos2::new(c.x + s * 0.18, c.y - s * 0.18),
                Vec2::splat(s * 1.15),
            );
            let r2 = Rect::from_center_size(
                Pos2::new(c.x - s * 0.18, c.y + s * 0.18),
                Vec2::splat(s * 1.15),
            );
            painter.rect_stroke(r1, 2.0, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(r2, 2.0, stroke, egui::StrokeKind::Middle);
        }
        Icon::Paste => {
            let body = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.12),
                Vec2::new(s * 1.25, s * 1.45),
            );
            let clip = Rect::from_center_size(
                Pos2::new(c.x, c.y - s * 0.65),
                Vec2::new(s * 0.65, s * 0.35),
            );
            painter.rect_stroke(body, 2.0, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(clip, 1.5, stroke, egui::StrokeKind::Middle);
        }
        Icon::Sort => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.8, c.y - s * 0.5),
                    Pos2::new(c.x + s * 0.8, c.y - s * 0.5),
                ],
                stroke,
            );
            painter.line_segment(
                [Pos2::new(c.x - s * 0.5, c.y), Pos2::new(c.x + s * 0.5, c.y)],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.2, c.y + s * 0.5),
                    Pos2::new(c.x + s * 0.2, c.y + s * 0.5),
                ],
                stroke,
            );
        }
        Icon::Folder => {
            let r = Rect::from_center_size(
                Pos2::new(c.x, c.y + s * 0.12),
                Vec2::new(s * 1.6, s * 1.15),
            );
            painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(r.left(), r.top()),
                    Pos2::new(r.left() + s * 0.55, r.top() - s * 0.28),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(r.left() + s * 0.55, r.top() - s * 0.28),
                    Pos2::new(r.left() + s * 0.9, r.top()),
                ],
                stroke,
            );
        }
        Icon::Undo => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.7, c.y - s * 0.15),
                    Pos2::new(c.x + s * 0.45, c.y - s * 0.15),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.45, c.y - s * 0.15),
                    Pos2::new(c.x + s * 0.65, c.y + s * 0.4),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.7, c.y - s * 0.15),
                    Pos2::new(c.x - s * 0.25, c.y - s * 0.55),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.7, c.y - s * 0.15),
                    Pos2::new(c.x - s * 0.25, c.y + s * 0.25),
                ],
                stroke,
            );
        }
        Icon::Redo => {
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.7, c.y - s * 0.15),
                    Pos2::new(c.x - s * 0.45, c.y - s * 0.15),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.45, c.y - s * 0.15),
                    Pos2::new(c.x - s * 0.65, c.y + s * 0.4),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.7, c.y - s * 0.15),
                    Pos2::new(c.x + s * 0.25, c.y - s * 0.55),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.7, c.y - s * 0.15),
                    Pos2::new(c.x + s * 0.25, c.y + s * 0.25),
                ],
                stroke,
            );
        }
        Icon::Search => {
            let center = Pos2::new(c.x - s * 0.15, c.y - s * 0.15);
            painter.circle_stroke(center, s * 0.58, stroke);
            painter.line_segment(
                [
                    Pos2::new(center.x + s * 0.42, center.y + s * 0.42),
                    Pos2::new(c.x + s * 0.8, c.y + s * 0.8),
                ],
                stroke,
            );
        }
        Icon::Trash => {
            let body =
                Rect::from_center_size(Pos2::new(c.x, c.y + s * 0.16), Vec2::new(s * 1.1, s * 1.2));
            painter.rect_stroke(body, 1.5, stroke, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.75, c.y - s * 0.44),
                    Pos2::new(c.x + s * 0.75, c.y - s * 0.44),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.25, c.y - s * 0.68),
                    Pos2::new(c.x + s * 0.25, c.y - s * 0.68),
                ],
                stroke,
            );
        }
        Icon::ExternalLink => {
            let r = Rect::from_center_size(
                Pos2::new(c.x - s * 0.1, c.y + s * 0.1),
                Vec2::splat(s * 1.2),
            );
            painter.rect_stroke(r, 1.5, stroke, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y),
                    Pos2::new(c.x + s * 0.75, c.y - s * 0.75),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.25, c.y - s * 0.75),
                    Pos2::new(c.x + s * 0.75, c.y - s * 0.75),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.75, c.y - s * 0.75),
                    Pos2::new(c.x + s * 0.75, c.y - s * 0.25),
                ],
                stroke,
            );
        }
        Icon::Play => {
            let pts = vec![
                Pos2::new(c.x - s * 0.45, c.y - s * 0.65),
                Pos2::new(c.x + s * 0.65, c.y),
                Pos2::new(c.x - s * 0.45, c.y + s * 0.65),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
        }
        Icon::Check => {
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.65, c.y + s * 0.05),
                    Pos2::new(c.x - s * 0.15, c.y + s * 0.55),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.15, c.y + s * 0.55),
                    Pos2::new(c.x + s * 0.7, c.y - s * 0.45),
                ],
                stroke,
            );
        }
        Icon::Alert => {
            let top = Pos2::new(c.x, c.y - s * 0.75);
            let left = Pos2::new(c.x - s * 0.78, c.y + s * 0.65);
            let right = Pos2::new(c.x + s * 0.78, c.y + s * 0.65);
            painter.line_segment([top, left], stroke);
            painter.line_segment([left, right], stroke);
            painter.line_segment([right, top], stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - s * 0.22),
                    Pos2::new(c.x, c.y + s * 0.22),
                ],
                stroke,
            );
            painter.circle_filled(Pos2::new(c.x, c.y + s * 0.45), 1.1, color);
        }
        Icon::Library => {
            let r1 = Rect::from_center_size(
                Pos2::new(c.x - s * 0.45, c.y),
                Vec2::new(s * 0.42, s * 1.45),
            );
            let r2 = Rect::from_center_size(
                Pos2::new(c.x + s * 0.1, c.y),
                Vec2::new(s * 0.42, s * 1.45),
            );
            painter.rect_stroke(r1, 1.0, stroke, egui::StrokeKind::Middle);
            painter.rect_stroke(r2, 1.0, stroke, egui::StrokeKind::Middle);
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.55, c.y - s * 0.68),
                    Pos2::new(c.x + s * 0.8, c.y + s * 0.68),
                ],
                stroke,
            );
        }
        Icon::Profiles => {
            painter.circle_stroke(Pos2::new(c.x, c.y - s * 0.35), s * 0.4, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.65, c.y + s * 0.7),
                    Pos2::new(c.x - s * 0.45, c.y + s * 0.25),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - s * 0.45, c.y + s * 0.25),
                    Pos2::new(c.x + s * 0.45, c.y + s * 0.25),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.45, c.y + s * 0.25),
                    Pos2::new(c.x + s * 0.65, c.y + s * 0.7),
                ],
                stroke,
            );
        }
        Icon::Settings => {
            painter.circle_stroke(c, s * 0.38, stroke);
            for i in 0..6 {
                let a = (i as f32) * std::f32::consts::TAU / 6.0;
                let p1 = Pos2::new(c.x + a.cos() * s * 0.52, c.y + a.sin() * s * 0.52);
                let p2 = Pos2::new(c.x + a.cos() * s * 0.82, c.y + a.sin() * s * 0.82);
                painter.line_segment([p1, p2], stroke);
            }
        }
        Icon::Layers => {
            for y_off in [-0.4, 0.0, 0.4] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - s * 0.75, c.y + s * y_off),
                        Pos2::new(c.x + s * 0.75, c.y + s * y_off),
                    ],
                    stroke,
                );
            }
        }
        Icon::Refresh => {
            painter.circle_stroke(c, s * 0.62, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x + s * 0.35, c.y - s * 0.65),
                    Pos2::new(c.x + s * 0.72, c.y - s * 0.3),
                ],
                stroke,
            );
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
    let size = Vec2::splat(26.0);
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
            Color32::from_rgb(55, 65, 81)
        } else if resp.hovered() {
            hover_color
        } else {
            color
        };
        if enabled && resp.hovered() {
            ui.painter()
                .rect_filled(rect, 6.0, Color32::from_rgb(32, 41, 56));
        }
        paint_icon(ui.painter(), rect, icon, fg);
    }
    resp.on_hover_text(tooltip)
}
