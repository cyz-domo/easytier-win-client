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
    bg: Color32::from_rgb(0x0F, 0x11, 0x17),
    sidebar: Color32::from_rgb(0x14, 0x17, 0x1F),
    card: Color32::from_rgb(0x1A, 0x1E, 0x28),
    card_hi: Color32::from_rgb(0x23, 0x29, 0x37),
    input: Color32::from_rgb(0x12, 0x15, 0x1D),
    border: Color32::from_rgb(0x28, 0x2F, 0x3F),
    text: Color32::from_rgb(0xF1, 0xF5, 0xF9),
    muted: Color32::from_rgb(0x94, 0xA3, 0xB8),
    dim: Color32::from_rgb(0x64, 0x74, 0x8B),
    ok: Color32::from_rgb(0x22, 0xC5, 0x5E),
    rx: Color32::from_rgb(0x38, 0xBD, 0xF8),
    tx: Color32::from_rgb(0x34, 0xD3, 0x99),
    warn: Color32::from_rgb(0xF5, 0x9E, 0x0B),
    err: Color32::from_rgb(0xF4, 0x3F, 0x5E),
    accent: Color32::from_rgb(0x3B, 0x82, 0xF6),
    line_soft: Color32::from_rgb(0x20, 0x25, 0x32),
    hover_weak: Color32::from_rgb(0x25, 0x2C, 0x3B),
    hover_stroke: Color32::from_rgb(0x3B, 0x46, 0x5E),
    active_weak: Color32::from_rgb(0x2C, 0x34, 0x46),
    selection: Color32::from_rgb(0x1E, 0x3A, 0x6E),
    modal_rgb: (0x1B, 0x20, 0x2B),
};

const LIGHT: Palette = Palette {
    bg: Color32::from_rgb(0xF4, 0xF6, 0xF9),
    sidebar: Color32::from_rgb(0xEC, 0xF0, 0xF5),
    card: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    card_hi: Color32::from_rgb(0xF1, 0xF5, 0xF9),
    input: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    border: Color32::from_rgb(0xE2, 0xE8, 0xF0),
    text: Color32::from_rgb(0x0F, 0x17, 0x2A),
    muted: Color32::from_rgb(0x47, 0x55, 0x69),
    dim: Color32::from_rgb(0x94, 0xA3, 0xB8),
    ok: Color32::from_rgb(0x16, 0xA3, 0x4A),
    rx: Color32::from_rgb(0x02, 0x84, 0xC7),
    tx: Color32::from_rgb(0x10, 0xB9, 0x81),
    warn: Color32::from_rgb(0xD9, 0x77, 0x06),
    err: Color32::from_rgb(0xE1, 0x1D, 0x48),
    accent: Color32::from_rgb(0x25, 0x63, 0xEB),
    line_soft: Color32::from_rgb(0xED, 0xF2, 0xF7),
    hover_weak: Color32::from_rgb(0xE2, 0xE8, 0xF0),
    hover_stroke: Color32::from_rgb(0xCB, 0xD5, 0xE1),
    active_weak: Color32::from_rgb(0xDC, 0xE3, 0xEC),
    selection: Color32::from_rgb(0xDB, 0xEA, 0xFE),
    modal_rgb: (0xFF, 0xFF, 0xFF),
};

pub const FONT_XS: f32 = 10.5;
pub const FONT_SM: f32 = 11.5;
pub const FONT_BASE: f32 = 12.5;
pub const FONT_BODY: f32 = 13.5;
pub const FONT_LG: f32 = 15.5;
pub const FONT_XL: f32 = 20.0;
pub const FONT_HERO: f32 = 24.0;

pub const RADIUS_SM: u8 = 7;
pub const RADIUS: u8 = 10;
pub const RADIUS_LG: u8 = 14;

pub const CONTROL_H: f32 = 30.0;
pub const CONTROL_H_SM: f32 = 25.0;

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
    #[cfg(windows)]
    sync_titlebar_theme(light);
    ctx.request_repaint();
    light
}

#[cfg(windows)]
fn sync_titlebar_theme(light: bool) {
    use std::ffi::c_void;

    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_CAPTION_COLOR: u32 = 35;

    #[link(name = "user32")]
    extern "system" {
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> *mut c_void;
    }
    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: *mut c_void,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    let title: Vec<u16> = "EasyTier · 原生客户端"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if hwnd.is_null() {
            return;
        }
        let dark_val: i32 = if light { 0 } else { 1 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const i32 as *const c_void,
            std::mem::size_of::<i32>() as u32,
        );
        let bg = if light { LIGHT.bg } else { DARK.bg };
        let colorref: u32 =
            (bg.r() as u32) | ((bg.g() as u32) << 8) | ((bg.b() as u32) << 16);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_CAPTION_COLOR,
            &colorref as *const u32 as *const c_void,
            std::mem::size_of::<u32>() as u32,
        );
    }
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
    w.noninteractive.corner_radius = CornerRadius::same(RADIUS_SM);
    w.inactive.bg_fill = p.input;
    w.inactive.weak_bg_fill = p.card_hi;
    w.inactive.bg_stroke = Stroke::new(1.0, p.border);
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = CornerRadius::same(RADIUS_SM);
    w.hovered.bg_fill = p.input;
    w.hovered.weak_bg_fill = p.hover_weak;
    w.hovered.bg_stroke = Stroke::new(1.0, p.hover_stroke);
    w.hovered.fg_stroke = Stroke::new(1.0, p.text);
    w.hovered.corner_radius = CornerRadius::same(RADIUS_SM);
    w.active.bg_fill = p.input;
    w.active.weak_bg_fill = p.active_weak;
    w.active.fg_stroke = Stroke::new(1.0, p.text);
    w.active.corner_radius = CornerRadius::same(RADIUS_SM);
    w.open.weak_bg_fill = p.card_hi;
    w.open.corner_radius = CornerRadius::same(RADIUS_SM);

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

/// Loads system Latin + CJK fonts (regular and bold) so Chinese and Latin glyphs
/// share clean modern proportions without bundling font files.
pub fn install_cjk_font(ctx: &egui::Context) -> bool {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let font_dir = std::path::Path::new(&windir).join("Fonts");
    let mut fonts = FontDefinitions::default();
    let mut loaded = false;

    let load_font = |fonts: &mut FontDefinitions, key: &str, candidates: &[&str]| -> bool {
        for file in candidates {
            let Ok(bytes) = std::fs::read(font_dir.join(file)) else {
                continue;
            };
            let mut data = FontData::from_owned(bytes);
            data.index = 0;
            fonts.font_data.insert(key.to_owned(), Arc::new(data));
            return true;
        }
        false
    };

    let has_latin = load_font(&mut fonts, "ui_latin", &["seguivar.ttf", "segoeui.ttf"]);
    let has_latin_bold = load_font(&mut fonts, "ui_latin_bold", &["segoeuib.ttf", "seguisb.ttf"]);
    let has_cjk = load_font(
        &mut fonts,
        "cjk",
        &["msyh.ttc", "Deng.ttf", "simhei.ttf", "simsun.ttc"],
    );
    let has_cjk_bold = load_font(&mut fonts, "cjk_bold", &["msyhbd.ttc", "Dengb.ttf"]);

    if has_latin {
        if let Some(list) = fonts.families.get_mut(&FontFamily::Proportional) {
            list.insert(0, "ui_latin".to_owned());
        }
    }
    if has_cjk {
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            if let Some(list) = fonts.families.get_mut(&family) {
                list.push("cjk".to_owned());
            }
        }
        loaded = true;
    }

    let mut bold_chain = Vec::new();
    if has_latin_bold {
        bold_chain.push("ui_latin_bold".to_owned());
    } else if has_latin {
        bold_chain.push("ui_latin".to_owned());
    }
    if has_cjk_bold {
        bold_chain.push("cjk_bold".to_owned());
    } else if has_cjk {
        bold_chain.push("cjk".to_owned());
    }
    if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
        for fallback in prop {
            if !bold_chain.contains(fallback) {
                bold_chain.push(fallback.clone());
            }
        }
    }
    fonts
        .families
        .insert(FontFamily::Name(Arc::from("bold")), bold_chain);

    ctx.set_fonts(fonts);
    loaded
}

pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from("bold")))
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

pub fn txt_bold(
    p: &Painter,
    pos: Pos2,
    anchor: Align2,
    text: impl ToString,
    size: f32,
    color: Color32,
) {
    p.text(pos, anchor, text, bold_font(size), color);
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
    let rad = CornerRadius::same(RADIUS_LG);
    // Subtle layered elevation shadow (clean in light mode, grounding in dark mode).
    let (a1, a2) = if is_light() { (12, 6) } else { (34, 18) };
    p.rect_filled(
        r.translate(Vec2::new(0.0, 2.0)).expand(0.5),
        rad,
        Color32::from_black_alpha(a1),
    );
    p.rect_filled(
        r.translate(Vec2::new(0.0, 5.0)).expand(1.5),
        CornerRadius::same(RADIUS_LG + 1),
        Color32::from_black_alpha(a2),
    );
    p.rect_filled(r, rad, CARD());
    p.rect_stroke(r, rad, Stroke::new(1.0, BORDER()), StrokeKind::Inside);
    if !is_light() {
        // Delicate top specular edge in dark mode.
        let inset = RADIUS_LG as f32;
        if r.width() > inset * 2.0 {
            p.line_segment(
                [
                    Pos2::new(r.left() + inset, r.top() + 1.0),
                    Pos2::new(r.right() - inset, r.top() + 1.0),
                ],
                Stroke::new(1.0, Color32::from_white_alpha(10)),
            );
        }
    }
}

/// Elevated card with a soft ambient tint and colored accent border.
pub fn accent_card(p: &Painter, r: Rect, accent: Color32) {
    card(p, r);
    let inner = r.shrink(1.0);
    let inner_rad = CornerRadius::same(RADIUS_LG.saturating_sub(1));
    p.rect_filled(
        inner,
        inner_rad,
        accent.gamma_multiply(if is_light() { 0.045 } else { 0.08 }),
    );
    p.rect_stroke(
        r,
        CornerRadius::same(RADIUS_LG),
        Stroke::new(1.0, accent.gamma_multiply(if is_light() { 0.28 } else { 0.34 })),
        StrokeKind::Inside,
    );
    // Crisp left accent indicator pill.
    let bar = Rect::from_min_size(
        Pos2::new(r.left() + 1.0, r.top() + 16.0),
        Vec2::new(3.5, (r.height() - 32.0).max(12.0)),
    );
    p.rect_filled(bar, CornerRadius::same(2), accent);
}

pub fn pill(p: &Painter, left: Pos2, h: f32, label: &str, fg: Color32, bg: Color32) -> f32 {
    let w = text_w(label, FONT_SM) + 18.0;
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