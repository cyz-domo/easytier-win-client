use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter,
    Pos2, Rect, Stroke, StrokeKind, Vec2,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    System,
    Dark,
    Light,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::System => "跟随系统",
            Mode::Dark => "深色",
            Mode::Light => "浅色",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::System => "system",
            Mode::Dark => "dark",
            Mode::Light => "light",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text.trim().to_lowercase().as_str() {
            "dark" => Mode::Dark,
            "light" => Mode::Light,
            _ => Mode::System,
        }
    }
}

struct Palette {
    bg: Color32,
    sidebar: Color32,
    card: Color32,
    card_hi: Color32,
    input: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    dim: Color32,
    ok: Color32,
    rx: Color32,
    tx: Color32,
    warn: Color32,
    err: Color32,
    accent: Color32,
    line_soft: Color32,
    hover_weak: Color32,
    hover_stroke: Color32,
    active_weak: Color32,
    selection: Color32,
    modal_rgb: (u8, u8, u8),
}

const DARK: Palette = Palette {
    bg: Color32::from_rgb(0x17, 0x19, 0x1D),
    sidebar: Color32::from_rgb(0x1E, 0x21, 0x26),
    card: Color32::from_rgb(0x23, 0x26, 0x2C),
    card_hi: Color32::from_rgb(0x2B, 0x2F, 0x36),
    input: Color32::from_rgb(0x1A, 0x1D, 0x22),
    border: Color32::from_rgb(0x32, 0x37, 0x40),
    text: Color32::from_rgb(0xE8, 0xEA, 0xEE),
    muted: Color32::from_rgb(0x8B, 0x92, 0x9E),
    dim: Color32::from_rgb(0x6F, 0x77, 0x83),
    ok: Color32::from_rgb(0x5A, 0xC8, 0x7E),
    rx: Color32::from_rgb(0x5B, 0x9B, 0xFF),
    tx: Color32::from_rgb(0x5A, 0xC8, 0x7E),
    warn: Color32::from_rgb(0xE0, 0xA4, 0x58),
    err: Color32::from_rgb(0xE0, 0x6C, 0x75),
    accent: Color32::from_rgb(0x4C, 0x8D, 0xFF),
    line_soft: Color32::from_rgb(0x26, 0x2A, 0x30),
    hover_weak: Color32::from_rgb(0x33, 0x38, 0x40),
    hover_stroke: Color32::from_rgb(0x44, 0x4B, 0x57),
    active_weak: Color32::from_rgb(0x3A, 0x40, 0x49),
    selection: Color32::from_rgb(0x2C, 0x4A, 0x7A),
    modal_rgb: (0x24, 0x28, 0x2F),
};

const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xF3, 0xF2, 0xEB),
    sidebar: Color32::from_rgb(0xEB, 0xE9, 0xE1),
    card: Color32::from_rgb(0xFC, 0xFB, 0xF6),
    card_hi: Color32::from_rgb(0xF0, 0xEE, 0xE6),
    input: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    border: Color32::from_rgb(0xD8, 0xD5, 0xCA),
    text: Color32::from_rgb(0x1C, 0x1B, 0x18),
    muted: Color32::from_rgb(0x67, 0x65, 0x5E),
    dim: Color32::from_rgb(0x8B, 0x88, 0x7C),
    ok: Color32::from_rgb(0x3E, 0x7A, 0x4C),
    rx: Color32::from_rgb(0x2C, 0x6B, 0xB0),
    tx: Color32::from_rgb(0x3E, 0x7A, 0x4C),
    warn: Color32::from_rgb(0xA3, 0x61, 0x0D),
    err: Color32::from_rgb(0xB2, 0x3A, 0x34),
    accent: Color32::from_rgb(0x2C, 0x6B, 0xB0),
    line_soft: Color32::from_rgb(0xE4, 0xE1, 0xD6),
    hover_weak: Color32::from_rgb(0xE9, 0xE6, 0xDC),
    hover_stroke: Color32::from_rgb(0xC9, 0xC6, 0xBA),
    active_weak: Color32::from_rgb(0xE2, 0xDF, 0xD5),
    selection: Color32::from_rgb(0xCD, 0xDC, 0xF0),
    modal_rgb: (0xFC, 0xFB, 0xF6),
};

pub const FONT_XS: f32 = 10.0;
pub const FONT_SM: f32 = 11.0;
pub const FONT_BASE: f32 = 12.0;
pub const FONT_BODY: f32 = 13.0;
pub const FONT_LG: f32 = 15.0;
pub const FONT_XL: f32 = 19.0;
pub const FONT_HERO: f32 = 24.0;

pub const RADIUS_SM: u8 = 6;
pub const RADIUS: u8 = 8;
pub const RADIUS_LG: u8 = 12;

pub const CONTROL_H: f32 = 28.0;
pub const CONTROL_H_SM: f32 = 24.0;

pub const GAP_XS: f32 = 4.0;
pub const GAP_SM: f32 = 8.0;
pub const GAP: f32 = 12.0;
pub const GAP_LG: f32 = 16.0;

static LIGHT_MODE: AtomicBool = AtomicBool::new(false);

fn pal() -> &'static Palette {
    if is_light() {
        &LIGHT
    } else {
        &DARK
    }
}

pub fn is_light() -> bool {
    LIGHT_MODE.load(Ordering::Relaxed)
}

pub fn resolved_light(ctx: &egui::Context, mode: Mode) -> bool {
    match mode {
        Mode::Light => true,
        Mode::Dark => false,
        Mode::System => ctx.theme() == egui::Theme::Light,
    }
}

/// Applies `mode`, stores the resolved palette, and registers per-theme styles
/// so windows/tooltips built by egui itself use the same colors as the app.
pub fn apply(
    ctx: &egui::Context,
    mode: Mode,
    dark_style: &egui::Style,
    light_style: &egui::Style,
) -> bool {
    let pref = match mode {
        Mode::System => egui::ThemePreference::System,
        Mode::Dark => egui::ThemePreference::Dark,
        Mode::Light => egui::ThemePreference::Light,
    };
    ctx.set_theme(pref);
    let light = resolved_light(ctx, mode);
    LIGHT_MODE.store(light, Ordering::Relaxed);
    ctx.set_style_of(egui::Theme::Dark, dark_style.clone());
    ctx.set_style_of(egui::Theme::Light, light_style.clone());
    ctx.request_repaint();
    light
}

#[allow(non_snake_case)]
pub fn BG() -> Color32 {
    pal().bg
}

#[allow(non_snake_case)]
pub fn SIDEBAR() -> Color32 {
    pal().sidebar
}

#[allow(non_snake_case)]
pub fn CARD() -> Color32 {
    pal().card
}

#[allow(non_snake_case)]
pub fn CARD_HI() -> Color32 {
    pal().card_hi
}

#[allow(non_snake_case)]
pub fn INPUT() -> Color32 {
    pal().input
}

#[allow(non_snake_case)]
pub fn BORDER() -> Color32 {
    pal().border
}

#[allow(non_snake_case)]
pub fn TEXT() -> Color32 {
    pal().text
}

#[allow(non_snake_case)]
pub fn MUTED() -> Color32 {
    pal().muted
}

#[allow(non_snake_case)]
pub fn DIM() -> Color32 {
    pal().dim
}

#[allow(non_snake_case)]
pub fn OK() -> Color32 {
    pal().ok
}

#[allow(non_snake_case)]
pub fn RX() -> Color32 {
    pal().rx
}

#[allow(non_snake_case)]
pub fn TX() -> Color32 {
    pal().tx
}

#[allow(non_snake_case)]
pub fn WARN() -> Color32 {
    pal().warn
}

#[allow(non_snake_case)]
pub fn ERR() -> Color32 {
    pal().err
}

#[allow(non_snake_case)]
pub fn ACCENT() -> Color32 {
    pal().accent
}

pub fn line_soft() -> Color32 {
    pal().line_soft
}

pub fn HOVER_WEAK() -> Color32 {
    pal().hover_weak
}

pub fn HOVER_STROKE() -> Color32 {
    pal().hover_stroke
}

pub fn ACTIVE_WEAK() -> Color32 {
    pal().active_weak
}

pub fn modal_fill() -> Color32 {
    let (r, g, b) = pal().modal_rgb;
    Color32::from_rgba_unmultiplied(r, g, b, 246)
}

pub fn selection_fill() -> Color32 {
    pal().selection
}

/// Subtle overlay that reads as "lighter" on dark and "darker" on light.
pub fn tint(alpha: u8) -> Color32 {
    if is_light() {
        Color32::from_black_alpha(alpha)
    } else {
        Color32::from_white_alpha(alpha)
    }
}

pub fn setup(ctx: &egui::Context) -> (bool, egui::Style, egui::Style) {
    let loaded = install_cjk_font(ctx);
    (loaded, build_style(false), build_style(true))
}

fn build_style(light: bool) -> egui::Style {
    let p = if light { &LIGHT } else { &DARK };
    let mut style = egui::Style::default();
    style.visuals = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    style.visuals.panel_fill = Color32::TRANSPARENT;
    style.visuals.window_fill = p.bg;
    style.visuals.window_stroke = Stroke::new(1.0, p.border);
    style.visuals.extreme_bg_color = p.input;
    style.visuals.faint_bg_color = p.card;
    style.visuals.override_text_color = Some(p.text);
    style.visuals.selection.bg_fill = p.selection;
    style.visuals.selection.stroke = Stroke::new(1.0, p.accent);
    style.visuals.hyperlink_color = p.accent;
    style.visuals.warn_fg_color = p.warn;
    style.visuals.error_fg_color = p.err;

    let w = &mut style.visuals.widgets;
    w.noninteractive.bg_fill = p.card;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.muted);
    w.inactive.bg_fill = p.input;
    w.inactive.weak_bg_fill = p.card_hi;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.bg_fill = p.input;
    w.hovered.weak_bg_fill = p.hover_weak;
    w.hovered.bg_stroke = Stroke::new(1.0, p.hover_stroke);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text);
    w.active.bg_fill = p.input;
    w.active.weak_bg_fill = p.active_weak;
    w.active.fg_stroke = Stroke::new(1.0, p.text);
    w.open.weak_bg_fill = p.card_hi;

    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.interact_size = Vec2::new(36.0, 26.0);
    style
        .text_styles
        .insert(egui::TextStyle::Body, FontId::proportional(FONT_BODY));
    style
        .text_styles
        .insert(egui::TextStyle::Button, FontId::proportional(FONT_BODY));
    style
        .text_styles
        .insert(egui::TextStyle::Small, FontId::proportional(FONT_SM));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, FontId::proportional(FONT_XL));
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, FontId::monospace(12.0));

    style
}

/// Loads a system CJK font so Chinese glyphs render without bundling a font file.
pub fn install_cjk_font(ctx: &egui::Context) -> bool {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let mut fonts = FontDefinitions::default();
    let mut loaded = false;

    for file in ["msyh.ttc", "msyhbd.ttc", "Deng.ttf", "simhei.ttf", "simsun.ttc"] {
        let path = std::path::Path::new(&windir).join("Fonts").join(file);
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let mut data = FontData::from_owned(bytes);
        data.index = 0;
        fonts.font_data.insert("cjk".to_owned(), Arc::new(data));
        // Keep egui's crisp Latin faces first; YaHei only fills CJK glyphs.
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                list.push("cjk".to_owned());
            }
        }
        loaded = true;
        break;
    }

    ctx.set_fonts(fonts);
    loaded
}

pub fn text_w(s: &str, size: f32) -> f32 {
    s.chars()
        .map(|c| {
            let wide = matches!(c as u32, 0x1100..=0x115F | 0x2E80..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6);
            if wide {
                size
            } else {
                size * 0.56
            }
        })
        .sum()
}

pub fn txt(
    p: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: impl ToString,
    size: f32,
    color: Color32,
) {
    p.text(pos, anchor, text, FontId::proportional(size), color);
}

pub fn mono(
    p: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: impl ToString,
    size: f32,
    color: Color32,
) {
    p.text(pos, anchor, text, FontId::monospace(size), color);
}

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CARD())
        .stroke(Stroke::new(1.0, BORDER()))
        .corner_radius(CornerRadius::same(RADIUS_LG))
        .inner_margin(egui::Margin::same(GAP_LG as i8))
}

pub fn card(p: &Painter, r: Rect) {
    p.rect_filled(r, CornerRadius::same(RADIUS_LG), CARD());
    p.rect_stroke(
        r,
        CornerRadius::same(RADIUS_LG),
        Stroke::new(1.0, BORDER()),
        StrokeKind::Inside,
    );
}

pub fn pill(p: &Painter, left: Pos2, h: f32, label: &str, fg: Color32, bg: Color32) -> f32 {
    let w = text_w(label, FONT_SM) + 16.0;
    let r = Rect::from_min_size(left, Vec2::new(w, h));
    p.rect_filled(r, CornerRadius::same((h / 2.0) as u8), bg);
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(FONT_SM),
        fg,
    );
    w
}