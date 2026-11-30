use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Id, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use crate::icons::{self, Icon};
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    Ghost,
    Danger,
    DangerSolid,
}

pub struct Btn<'a> {
    label: &'a str,
    kind: BtnKind,
    icon: Option<Icon>,
    enabled: bool,
    width: Option<f32>,
    height: f32,
    tip: Option<&'a str>,
}

impl<'a> Btn<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            kind: BtnKind::Secondary,
            icon: None,
            enabled: true,
            width: None,
            height: theme::CONTROL_H,
            tip: None,
        }
    }

    pub fn kind(mut self, kind: BtnKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    pub fn tip(mut self, tip: &'a str) -> Self {
        self.tip = Some(tip);
        self
    }

    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    fn natural_width(&self) -> f32 {
        let icon = if self.icon.is_some() { 22.0 } else { 0.0 };
        self.width
            .unwrap_or_else(|| theme::text_w(self.label, theme::FONT_BASE) + 24.0 + icon)
    }
}

struct Look {
    fill: Option<Color32>,
    fg: Color32,
    stroke: Option<Color32>,
}

fn look(kind: BtnKind, enabled: bool, hovered: bool, pressed: bool) -> Look {
    if !enabled {
        return match kind {
            BtnKind::Primary | BtnKind::DangerSolid => Look {
                fill: Some(theme::CARD()),
                fg: theme::DIM(),
                stroke: Some(theme::BORDER()),
            },
            _ => Look {
                fill: None,
                fg: theme::DIM(),
                stroke: None,
            },
        };
    }
    match kind {
        BtnKind::Primary => {
            let fill = theme::ACCENT().gamma_multiply(if pressed {
                0.76
            } else if hovered {
                0.88
            } else {
                1.0
            });
            Look {
                fill: Some(fill),
                fg: Color32::WHITE,
                stroke: Some(fill),
            }
        }
        BtnKind::DangerSolid => {
            let fill = theme::ERR().gamma_multiply(if pressed {
                0.76
            } else if hovered {
                0.88
            } else {
                1.0
            });
            Look {
                fill: Some(fill),
                fg: Color32::WHITE,
                stroke: Some(fill),
            }
        }
        BtnKind::Secondary => Look {
            fill: Some(if pressed {
                theme::ACTIVE_WEAK()
            } else if hovered {
                theme::CARD_HI()
            } else {
                theme::CARD()
            }),
            fg: theme::TEXT(),
            stroke: Some(if hovered {
                theme::HOVER_STROKE()
            } else {
                theme::BORDER()
            }),
        },
        BtnKind::Ghost => Look {
            fill: if pressed {
                Some(theme::tint(18))
            } else if hovered {
                Some(theme::tint(10))
            } else {
                Some(Color32::TRANSPARENT)
            },
            fg: if hovered {
                theme::TEXT()
            } else {
                theme::MUTED()
            },
            stroke: None,
        },
        BtnKind::Danger => Look {
            fill: if pressed {
                Some(theme::ERR().gamma_multiply(0.22))
            } else if hovered {
                Some(theme::ERR().gamma_multiply(0.14))
            } else {
                Some(Color32::TRANSPARENT)
            },
            fg: theme::ERR(),
            stroke: if hovered {
                Some(theme::ERR().gamma_multiply(0.5))
            } else {
                None
            },
        },
    }
}

fn paint_button(ui: &Ui, rect: Rect, b: &Btn<'_>, resp: &Response) {
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let l = look(b.kind, b.enabled, hovered, pressed);
    let radius = CornerRadius::same(theme::RADIUS);
    let body = if pressed {
        rect.translate(Vec2::new(0.0, 1.0))
    } else {
        rect
    };
    let p = ui.painter();
    let is_solid = matches!(b.kind, BtnKind::Primary | BtnKind::DangerSolid) && b.enabled;
    if is_solid && !pressed {
        p.rect_filled(
            body.translate(Vec2::new(0.0, 2.0)),
            radius,
            l.fill.unwrap_or(Color32::TRANSPARENT).gamma_multiply(0.28),
        );
    }
    if let Some(fill) = l.fill {
        p.rect_filled(body, radius, fill);
    }
    if is_solid {
        let inset = theme::RADIUS as f32 * 0.8;
        if body.width() > inset * 2.0 {
            p.line_segment(
                [
                    Pos2::new(body.left() + inset, body.top() + 1.0),
                    Pos2::new(body.right() - inset, body.top() + 1.0),
                ],
                Stroke::new(1.0, Color32::from_white_alpha(48)),
            );
        }
    }
    if let Some(col) = l.stroke {
        p.rect_stroke(body, radius, Stroke::new(1.0, col), StrokeKind::Inside);
    }
    let font = if is_solid {
        theme::bold_font(theme::FONT_BASE)
    } else {
        FontId::proportional(theme::FONT_BASE)
    };
    let label = b.label;
    match b.icon {
        Some(icon) => {
            let content = 15.0 + 6.0 + theme::text_w(label, theme::FONT_BASE);
            let x = body.center().x - content / 2.0;
            let ir = Rect::from_min_size(
                Pos2::new(x, body.center().y - 7.5),
                Vec2::splat(15.0),
            );
            icons::draw(p, icon, ir, l.fg);
            p.text(
                Pos2::new(ir.right() + 6.0, body.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
                l.fg,
            );
        }
        None => {
            p.text(
                body.center(),
                Align2::CENTER_CENTER,
                label,
                font,
                l.fg,
            );
        }
    }
    if resp.has_focus() {
        p.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(theme::RADIUS + 2),
            Stroke::new(1.0, theme::ACCENT()),
            StrokeKind::Outside,
        );
    }
}

pub fn button_at(ui: &mut Ui, id: Id, rect: Rect, b: Btn<'_>) -> Response {
    let sense = if b.enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);
    let resp = if let Some(tip) = b.tip {
        resp.on_hover_text(tip)
    } else {
        resp
    };
    if resp.hovered() && b.enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    paint_button(ui, rect, &b, &resp);
    resp
}

pub fn button(ui: &mut Ui, b: Btn<'_>) -> Response {
    let (rect, allocated) =
        ui.allocate_exact_size(Vec2::new(b.natural_width(), b.height), Sense::hover());
    // Reuse the allocation's id: ui.next_auto_id() is the id the *next*
    // allocation will claim, so using it here lets the following widget
    // overwrite this button's click registration.
    button_at(ui, allocated.id, rect, b)
}

pub fn icon_button_at(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    icon: Icon,
    tip: &str,
    enabled: bool,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense).on_hover_text(tip);
    if resp.hovered() && enabled {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let hovered = resp.hovered();
    let pressed = resp.is_pointer_button_down_on();
    let l = look(BtnKind::Secondary, enabled, hovered, pressed);
    let radius = CornerRadius::same(theme::RADIUS);
    let p = ui.painter();
    if let Some(fill) = l.fill {
        p.rect_filled(rect, radius, fill);
    }
    if let Some(col) = l.stroke {
        p.rect_stroke(rect, radius, Stroke::new(1.0, col), StrokeKind::Inside);
    }
    let ir = Rect::from_center_size(rect.center(), Vec2::splat(16.0));
    icons::draw(p, icon, ir, if hovered && enabled { theme::ACCENT() } else { l.fg });
    if resp.has_focus() {
        p.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(theme::RADIUS + 2),
            Stroke::new(1.0, theme::ACCENT()),
            StrokeKind::Outside,
        );
    }
    resp
}

pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str, enabled: bool) -> Response {
    let (rect, allocated) =
        ui.allocate_exact_size(Vec2::new(theme::CONTROL_H, theme::CONTROL_H), Sense::hover());
    icon_button_at(ui, allocated.id, rect, icon, tip, enabled)
}

pub fn chip(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(theme::RADIUS_SM))
        .inner_margin(egui::Margin::symmetric(7, 1))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .size(theme::FONT_SM)
                    .color(fg),
            );
        });
}

#[allow(dead_code)]
pub fn tab_bar_width(labels: &[&str]) -> f32 {
    labels
        .iter()
        .map(|label| theme::text_w(label, theme::FONT_BASE) + 26.0)
        .sum::<f32>()
        + 2.0 * (labels.len().saturating_sub(1) as f32)
        + 8.0
}

pub fn tab_bar_icons_width(items: &[(Icon, &str)]) -> f32 {
    items
        .iter()
        .map(|(_, label)| 14.0 + 5.0 + theme::text_w(label, theme::FONT_SM) + 20.0)
        .sum::<f32>()
        + 2.0 * (items.len().saturating_sub(1) as f32)
        + 8.0
}

#[allow(dead_code)]
pub fn tab_bar_at(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    labels: &[&str],
    selected: usize,
) -> Option<usize> {
    let p = ui.painter().clone();
    let track_fill = if theme::is_light() {
        theme::CARD_HI()
    } else {
        theme::INPUT()
    };
    p.rect_filled(rect, CornerRadius::same(theme::RADIUS), track_fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS),
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );
    let n = labels.len();
    let gap = 2.0;
    if n == 0 {
        return None;
    }
    let seg_w = (rect.width() - 8.0 - gap * (n - 1) as f32) / n as f32;
    let target_x = rect.left() + 4.0 + selected.min(n - 1) as f32 * (seg_w + gap);
    let anim_x = ui.ctx().animate_value_with_time(Id::new((id, "pill-x")), target_x, 0.16);
    let active_pill = Rect::from_min_size(
        Pos2::new(anim_x, rect.top() + 3.0),
        Vec2::new(seg_w, rect.height() - 6.0),
    );
    let pill_fill = if theme::is_light() {
        theme::CARD()
    } else {
        theme::CARD_HI()
    };
    p.rect_filled(active_pill, CornerRadius::same(theme::RADIUS_SM), pill_fill);
    p.rect_stroke(
        active_pill,
        CornerRadius::same(theme::RADIUS_SM),
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );

    let mut chosen = None;
    let mut x = rect.left() + 4.0;
    for (i, label) in labels.iter().enumerate() {
        let seg = Rect::from_min_size(
            Pos2::new(x, rect.top() + 3.0),
            Vec2::new(seg_w, rect.height() - 6.0),
        );
        let resp = ui.interact(seg, Id::new((id, i)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let active = i == selected;
        if !active && resp.hovered() {
            p.rect_filled(seg, CornerRadius::same(theme::RADIUS_SM), theme::tint(10));
        }
        p.text(
            seg.center(),
            Align2::CENTER_CENTER,
            *label,
            if active {
                theme::bold_font(theme::FONT_BASE)
            } else {
                FontId::proportional(theme::FONT_BASE)
            },
            if active { theme::TEXT() } else { theme::MUTED() },
        );
        if resp.clicked() {
            chosen = Some(i);
        }
        x += seg_w + gap;
    }
    chosen
}

pub fn tab_bar_icons_at(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    items: &[(Icon, &str)],
    selected: usize,
) -> Option<usize> {
    let p = ui.painter().clone();
    let track_fill = if theme::is_light() {
        theme::CARD_HI()
    } else {
        theme::INPUT()
    };
    p.rect_filled(rect, CornerRadius::same(theme::RADIUS), track_fill);
    p.rect_stroke(
        rect,
        CornerRadius::same(theme::RADIUS),
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );
    let n = items.len();
    let gap = 2.0;
    if n == 0 {
        return None;
    }
    let seg_w = (rect.width() - 8.0 - gap * (n - 1) as f32) / n as f32;
    let target_x = rect.left() + 4.0 + selected.min(n - 1) as f32 * (seg_w + gap);
    let anim_x = ui.ctx().animate_value_with_time(Id::new((id, "pill-x")), target_x, 0.16);
    let active_pill = Rect::from_min_size(
        Pos2::new(anim_x, rect.top() + 3.0),
        Vec2::new(seg_w, rect.height() - 6.0),
    );
    let pill_fill = if theme::is_light() {
        theme::CARD()
    } else {
        theme::CARD_HI()
    };
    p.rect_filled(
        active_pill.translate(Vec2::new(0.0, 1.0)),
        CornerRadius::same(theme::RADIUS_SM),
        Color32::from_black_alpha(if theme::is_light() { 14 } else { 28 }),
    );
    p.rect_filled(active_pill, CornerRadius::same(theme::RADIUS_SM), pill_fill);
    p.rect_stroke(
        active_pill,
        CornerRadius::same(theme::RADIUS_SM),
        Stroke::new(1.0, theme::BORDER()),
        StrokeKind::Inside,
    );

    let mut chosen = None;
    let mut x = rect.left() + 4.0;
    for (i, (icon, label)) in items.iter().enumerate() {
        let seg = Rect::from_min_size(
            Pos2::new(x, rect.top() + 3.0),
            Vec2::new(seg_w, rect.height() - 6.0),
        );
        let resp = ui.interact(seg, Id::new((id, i)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let active = i == selected;
        if !active && resp.hovered() {
            p.rect_filled(seg, CornerRadius::same(theme::RADIUS_SM), theme::tint(10));
        }
        let fg = if active { theme::TEXT() } else { theme::MUTED() };
        let icon_fg = if active { theme::ACCENT() } else { theme::MUTED() };
        let content_w = 13.0 + 5.0 + theme::text_w(label, theme::FONT_SM);
        let start_x = seg.center().x - content_w / 2.0;
        let ir = Rect::from_min_size(
            Pos2::new(start_x, seg.center().y - 6.5),
            Vec2::splat(13.0),
        );
        icons::draw(&p, *icon, ir, icon_fg);
        p.text(
            Pos2::new(ir.right() + 5.0, seg.center().y),
            Align2::LEFT_CENTER,
            *label,
            if active {
                theme::bold_font(theme::FONT_SM)
            } else {
                FontId::proportional(theme::FONT_SM)
            },
            fg,
        );
        if resp.clicked() {
            chosen = Some(i);
        }
        x += seg_w + gap;
    }
    chosen
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}

pub fn switch(ui: &mut Ui, on: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(42.0, 22.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let t = ui.ctx().animate_bool_with_time(resp.id, on, 0.14);
    let p = ui.painter();
    let radius = CornerRadius::same(11);
    let off_col = if theme::is_light() {
        theme::BORDER()
    } else {
        theme::CARD_HI()
    };
    let track_col = lerp_color(off_col, theme::OK(), t);
    p.rect_filled(rect, radius, track_col);
    if resp.hovered() {
        p.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::tint(35)),
            StrokeKind::Inside,
        );
    }
    let left_x = rect.left() + 11.0;
    let right_x = rect.right() - 11.0;
    let knob_x = left_x + (right_x - left_x) * t;
    p.circle_filled(
        Pos2::new(knob_x, rect.center().y + 1.0),
        8.2,
        Color32::from_black_alpha(38),
    );
    p.circle_filled(Pos2::new(knob_x, rect.center().y), 8.0, Color32::WHITE);
    if resp.has_focus() {
        p.rect_stroke(
            rect.expand(2.0),
            CornerRadius::same(13),
            Stroke::new(1.0, theme::ACCENT()),
            StrokeKind::Outside,
        );
    }
    resp.clicked()
}

pub fn segmented(
    ui: &mut Ui,
    id: &str,
    options: &[&str],
    selected: usize,
) -> Option<usize> {
    let widths: Vec<f32> = options
        .iter()
        .map(|label| theme::text_w(label, theme::FONT_SM) + 22.0)
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0;
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(total, theme::CONTROL_H),
        Sense::hover(),
    );
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::CARD_HI());
    let mut chosen = None;
    let mut x = rect.left() + 2.0;
    for (i, label) in options.iter().enumerate() {
        let seg = Rect::from_min_size(
            Pos2::new(x, rect.top() + 2.0),
            Vec2::new(widths[i], theme::CONTROL_H - 4.0),
        );
        let resp = ui.interact(seg, Id::new((id, i)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if i == selected {
            p.rect_filled(
                seg,
                CornerRadius::same(theme::RADIUS_SM),
                theme::selection_fill(),
            );
        } else if resp.hovered() {
            p.rect_filled(seg, CornerRadius::same(theme::RADIUS_SM), theme::tint(8));
        }
        p.text(
            seg.center(),
            Align2::CENTER_CENTER,
            *label,
            FontId::proportional(theme::FONT_SM),
            if i == selected {
                theme::TEXT()
            } else {
                theme::MUTED()
            },
        );
        if resp.clicked() {
            chosen = Some(i);
        }
        x += widths[i];
    }
    chosen
}

pub fn status_color(observed: &str) -> Color32 {
    match observed {
        "running" => theme::OK(),
        "starting" | "stopping" => theme::WARN(),
        "failed" => theme::ERR(),
        _ => theme::DIM(),
    }
}

pub fn status_dot(p: &egui::Painter, center: Pos2, radius: f32, observed: &str, time: f64) {
    let mut color = status_color(observed);
    let mut halo_mul = match observed {
        "running" => 0.22,
        "failed" => 0.24,
        "starting" | "stopping" => {
            let wave = (time * 3.2).sin() * 0.5 + 0.5;
            color = color.gamma_multiply(0.55 + 0.45 * wave as f32);
            0.15 + 0.22 * wave as f32
        }
        _ => 0.0,
    };
    if halo_mul > 0.0 {
        if theme::is_light() {
            halo_mul *= 0.85;
        }
        p.circle_filled(center, radius * 2.1, color.gamma_multiply(halo_mul));
    }
    p.circle_filled(center, radius, color);
}