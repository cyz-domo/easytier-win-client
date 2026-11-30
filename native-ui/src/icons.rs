use eframe::egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Plus,
    Minus,
    Clone,
    Refresh,
    Restart,
    Play,
    Stop,
    ChevronDown,
    ChevronRight,
    Copy,
    Close,
    Warning,
    Activity,
    Chart,
    Users,
    Route,
    Sliders,
    Terminal,
    Gear,
    Network,
}

fn at(c: Pos2, s: f32, x: f32, y: f32) -> Pos2 {
    Pos2::new(c.x + x * s, c.y + y * s)
}

fn arc(c: Pos2, s: f32, radius: f32, start: f32, sweep: f32, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|k| {
            let a = start + sweep * k as f32 / steps as f32;
            Pos2::new(c.x + radius * s * a.cos(), c.y + radius * s * a.sin())
        })
        .collect()
}

fn arrow_head(p: &Painter, tip: Pos2, angle: f32, size: f32, color: Color32) {
    let dir = Vec2::new(-angle.sin(), angle.cos());
    let perp = Vec2::new(-dir.y, dir.x);
    p.add(Shape::convex_polygon(
        vec![tip + dir * size, tip + perp * size * 0.55, tip - perp * size * 0.55],
        color,
        Stroke::NONE,
    ));
}

fn round_rect(p: &Painter, c: Pos2, s: f32, x: f32, y: f32, size: f32, stroke: Stroke) {
    let r = Rect::from_center_size(at(c, s, x, y), Vec2::splat(size * s));
    p.rect_stroke(r, CornerRadius::same((2.0 * s) as u8), stroke, StrokeKind::Inside);
}

pub fn draw(p: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height()) / 16.0;
    let stroke = Stroke::new(1.5, color);

    match icon {
        Icon::Plus => {
            p.line_segment([at(c, s, -5.0, 0.0), at(c, s, 5.0, 0.0)], stroke);
            p.line_segment([at(c, s, 0.0, -5.0), at(c, s, 0.0, 5.0)], stroke);
        }
        Icon::Minus => {
            p.line_segment([at(c, s, -5.0, 0.0), at(c, s, 5.0, 0.0)], stroke);
        }
        Icon::Close => {
            p.line_segment([at(c, s, -4.0, -4.0), at(c, s, 4.0, 4.0)], stroke);
            p.line_segment([at(c, s, 4.0, -4.0), at(c, s, -4.0, 4.0)], stroke);
        }
        Icon::Copy => {
            round_rect(p, c, s, -1.5, -1.5, 7.0, stroke);
            round_rect(p, c, s, 2.5, 2.5, 7.0, stroke);
        }
        Icon::Clone => {
            round_rect(p, c, s, 2.5, 2.5, 8.0, stroke);
            round_rect(p, c, s, -2.5, -2.5, 8.0, stroke);
        }
        Icon::Refresh => {
            for start in [-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2] {
                let sweep = std::f32::consts::TAU * 0.3;
                let pts = arc(c, s, 5.5, start, sweep, 14);
                p.add(Shape::line(pts, stroke));
                arrow_head(p, at(c, s, 5.5 * (start + sweep).cos(), 5.5 * (start + sweep).sin()), start + sweep, 4.0 * s, color);
            }
        }
        Icon::Restart => {
            let start = -std::f32::consts::FRAC_PI_2 + 0.45;
            let sweep = std::f32::consts::TAU * 0.72;
            let pts = arc(c, s, 5.5, start, sweep, 20);
            p.add(Shape::line(pts, stroke));
            let end = start + sweep;
            arrow_head(p, at(c, s, 5.5 * end.cos(), 5.5 * end.sin()), end, 4.0 * s, color);
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![at(c, s, -3.5, -5.0), at(c, s, 5.0, 0.0), at(c, s, -3.5, 5.0)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Stop => {
            let r = Rect::from_center_size(c, Vec2::splat(8.0 * s));
            p.rect_filled(r, CornerRadius::same((2.0 * s) as u8), color);
        }
        Icon::ChevronDown => {
            p.add(Shape::line(
                vec![at(c, s, -4.0, -1.5), at(c, s, 0.0, 2.5), at(c, s, 4.0, -1.5)],
                stroke,
            ));
        }
        Icon::ChevronRight => {
            p.add(Shape::line(
                vec![at(c, s, -1.5, -4.0), at(c, s, 2.5, 0.0), at(c, s, -1.5, 4.0)],
                stroke,
            ));
        }
        Icon::Warning => {
            let tri = [at(c, s, 0.0, -6.0), at(c, s, 6.0, 5.0), at(c, s, -6.0, 5.0)];
            p.add(Shape::line(
                vec![tri[0], tri[1], tri[2], tri[0]],
                stroke,
            ));
            p.line_segment([at(c, s, 0.0, -2.0), at(c, s, 0.0, 1.5)], stroke);
            p.circle_filled(at(c, s, 0.0, 3.4), 1.1 * s, color);
        }
        Icon::Activity => {
            p.add(Shape::line(
                vec![
                    at(c, s, -6.5, 0.0),
                    at(c, s, -3.5, 0.0),
                    at(c, s, -1.5, -5.0),
                    at(c, s, 1.5, 5.0),
                    at(c, s, 3.5, 0.0),
                    at(c, s, 6.5, 0.0),
                ],
                stroke,
            ));
        }
        Icon::Chart => {
            p.line_segment([at(c, s, -5.5, 5.0), at(c, s, 5.5, 5.0)], stroke);
            p.add(Shape::line(
                vec![
                    at(c, s, -5.0, 2.0),
                    at(c, s, -1.5, -2.5),
                    at(c, s, 1.5, 0.5),
                    at(c, s, 5.0, -4.5),
                ],
                stroke,
            ));
        }
        Icon::Users => {
            p.circle_stroke(at(c, s, -1.5, -2.5), 2.5 * s, stroke);
            let body = arc(at(c, s, -1.5, 6.0), s, 4.5, -std::f32::consts::PI * 0.85, std::f32::consts::PI * 0.7, 10);
            p.add(Shape::line(body, stroke));
            p.circle_stroke(at(c, s, 4.0, -1.8), 1.8 * s, stroke);
        }
        Icon::Route => {
            p.circle_stroke(at(c, s, -4.0, -3.5), 2.0 * s, stroke);
            p.circle_stroke(at(c, s, 4.0, 3.5), 2.0 * s, stroke);
            p.add(Shape::line(
                vec![
                    at(c, s, -2.0, -3.5),
                    at(c, s, 2.0, -3.5),
                    at(c, s, -2.0, 3.5),
                    at(c, s, 2.0, 3.5),
                ],
                stroke,
            ));
        }
        Icon::Sliders => {
            p.line_segment([at(c, s, -5.5, -3.2), at(c, s, 5.5, -3.2)], stroke);
            p.line_segment([at(c, s, -5.5, 3.2), at(c, s, 5.5, 3.2)], stroke);
            p.circle_filled(at(c, s, -1.8, -3.2), 2.0 * s, color);
            p.circle_filled(at(c, s, 2.0, 3.2), 2.0 * s, color);
        }
        Icon::Terminal => {
            let r = Rect::from_center_size(c, Vec2::new(12.0 * s, 10.0 * s));
            p.rect_stroke(r, CornerRadius::same((2.0 * s) as u8), stroke, StrokeKind::Inside);
            p.add(Shape::line(
                vec![at(c, s, -3.2, -1.8), at(c, s, -1.0, 0.2), at(c, s, -3.2, 2.2)],
                stroke,
            ));
            p.line_segment([at(c, s, 0.5, 2.2), at(c, s, 3.5, 2.2)], stroke);
        }
        Icon::Gear => {
            p.circle_stroke(c, 2.4 * s, stroke);
            p.circle_stroke(c, 5.2 * s, Stroke::new(1.3, color.gamma_multiply(0.85)));
            for k in 0..4 {
                let a = k as f32 * std::f32::consts::FRAC_PI_4;
                let dx = a.cos();
                let dy = a.sin();
                p.line_segment([at(c, s, dx * 4.8, dy * 4.8), at(c, s, dx * 6.5, dy * 6.5)], stroke);
                p.line_segment([at(c, s, -dx * 4.8, -dy * 4.8), at(c, s, -dx * 6.5, -dy * 6.5)], stroke);
            }
        }
        Icon::Network => {
            p.circle_stroke(c, 5.6 * s, stroke);
            p.line_segment([at(c, s, -5.6, 0.0), at(c, s, 5.6, 0.0)], stroke);
            p.line_segment([at(c, s, 0.0, -5.6), at(c, s, 0.0, 5.6)], stroke);
        }
    }
}