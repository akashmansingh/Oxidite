//! Visual system for the native console: Render-style tokens, system fonts and vector icons.
//!
//! The icons are painted from line segments instead of font glyphs, so they never render as
//! missing-glyph boxes regardless of which system fonts are installed.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Painter,
    Pos2, Rect, Shape, Stroke, StrokeKind, Ui, Vec2,
};
use std::sync::Arc;

pub const TOPBAR_H: f32 = 48.0;
pub const SIDEBAR_W: f32 = 220.0;
pub const RAIL_W: f32 = 56.0;
pub const RADIUS: u8 = 4;

#[derive(Debug, Clone)]
pub struct Palette {
    /// Top bar and sidebar chrome.
    pub bg_topbar: Color32,
    pub bg_sidebar: Color32,
    /// Main canvas.
    pub bg_detail: Color32,
    pub bg_card: Color32,
    pub bg_card_hover: Color32,
    pub bg_input: Color32,
    pub bg_btn: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    /// Brand emerald, used as a fill; pair with `accent_text` for labels on top of it.
    pub accent: Color32,
    pub accent_text: Color32,
    /// Active nav pill background and the accent used for text/icons on the canvas.
    pub accent_tint: Color32,
    pub accent_fg: Color32,
    pub green: Color32,
    pub green_soft: Color32,
    pub amber: Color32,
    pub amber_soft: Color32,
    pub red: Color32,
    pub red_soft: Color32,
    pub idle_bg: Color32,
    pub idle_fg: Color32,
    pub row_hover: Color32,
    pub switch_track: Color32,
    pub toast_bg: Color32,
    pub toast_fg: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            bg_topbar: Color32::from_rgb(0x0F, 0x0F, 0x12),
            bg_sidebar: Color32::from_rgb(0x0F, 0x0F, 0x12),
            bg_detail: Color32::from_rgb(0x0A, 0x0A, 0x0A),
            bg_card: Color32::from_rgb(0x11, 0x11, 0x14),
            bg_card_hover: Color32::from_rgb(0x1A, 0x1A, 0x1F),
            bg_input: Color32::from_rgb(0x0F, 0x0F, 0x12),
            bg_btn: Color32::from_rgb(0x11, 0x11, 0x14),
            border: Color32::from_rgb(0x26, 0x26, 0x2C),
            text: Color32::WHITE,
            text_secondary: Color32::from_rgb(0xC3, 0xC6, 0xCD),
            text_muted: Color32::from_rgb(0x8E, 0x92, 0x9B),
            accent: Color32::from_rgb(0x00, 0xED, 0x9B),
            accent_text: Color32::from_rgb(0x04, 0x14, 0x0D),
            accent_tint: Color32::from_rgb(0x0D, 0x2B, 0x22),
            accent_fg: Color32::from_rgb(0x00, 0xED, 0x9B),
            green: Color32::from_rgb(0x34, 0xD3, 0x99),
            green_soft: Color32::from_rgb(0x13, 0x3A, 0x2A),
            amber: Color32::from_rgb(0xFB, 0xBF, 0x24),
            amber_soft: Color32::from_rgb(0x3A, 0x2C, 0x0D),
            red: Color32::from_rgb(0xFF, 0x7A, 0x8C),
            red_soft: Color32::from_rgb(0x3D, 0x18, 0x20),
            idle_bg: Color32::from_rgb(0x1B, 0x1B, 0x21),
            idle_fg: Color32::from_rgb(0xB4, 0xB8, 0xC1),
            row_hover: Color32::from_rgb(0x15, 0x15, 0x18),
            switch_track: Color32::from_rgb(0x1B, 0x1B, 0x21),
            toast_bg: Color32::WHITE,
            toast_fg: Color32::from_rgb(0x0A, 0x0A, 0x0A),
        }
    }

    pub fn light() -> Self {
        Self {
            bg_topbar: Color32::WHITE,
            bg_sidebar: Color32::from_rgb(0xF7, 0xF8, 0xFA),
            bg_detail: Color32::WHITE,
            bg_card: Color32::WHITE,
            bg_card_hover: Color32::from_rgb(0xEC, 0xEF, 0xF3),
            bg_input: Color32::WHITE,
            bg_btn: Color32::WHITE,
            border: Color32::from_rgb(0xD0, 0xD5, 0xDD),
            text: Color32::from_rgb(0x09, 0x0D, 0x14),
            text_secondary: Color32::from_rgb(0x34, 0x40, 0x54),
            text_muted: Color32::from_rgb(0x5B, 0x65, 0x77),
            accent: Color32::from_rgb(0x00, 0xED, 0x9B),
            accent_text: Color32::from_rgb(0x04, 0x14, 0x0D),
            accent_tint: Color32::from_rgb(0xD9, 0xF7, 0xEA),
            accent_fg: Color32::from_rgb(0x0A, 0x6B, 0x49),
            green: Color32::from_rgb(0x0A, 0x6B, 0x49),
            green_soft: Color32::from_rgb(0xD8, 0xF5, 0xE6),
            amber: Color32::from_rgb(0x8A, 0x52, 0x00),
            amber_soft: Color32::from_rgb(0xFD, 0xF0, 0xD2),
            red: Color32::from_rgb(0xB4, 0x18, 0x2A),
            red_soft: Color32::from_rgb(0xFD, 0xE4, 0xE7),
            idle_bg: Color32::from_rgb(0xEE, 0xF0, 0xF4),
            idle_fg: Color32::from_rgb(0x47, 0x54, 0x67),
            row_hover: Color32::from_rgb(0xF7, 0xF8, 0xFA),
            switch_track: Color32::from_rgb(0xD0, 0xD5, 0xDD),
            toast_bg: Color32::from_rgb(0x09, 0x0D, 0x14),
            toast_fg: Color32::WHITE,
        }
    }
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

const BOLD_FAMILY: &str = "oxidite-bold";

/// Semibold family used for titles, tile headings and buttons.
pub fn bold() -> FontFamily {
    FontFamily::Name(BOLD_FAMILY.into())
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, bold())
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

fn first_readable(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

/// Loads the platform UI font (Segoe UI Variable / Segoe UI, SF, Inter) at runtime. Nothing is
/// bundled, so there is no licensing impact; if no candidate exists the egui defaults are kept.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let regular = first_readable(&[
        r"C:\Windows\Fonts\segoeui.ttf",
        "/usr/share/fonts/truetype/inter/Inter-Regular.ttf",
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ]);
    let semibold = first_readable(&[
        r"C:\Windows\Fonts\seguisb.ttf",
        "/usr/share/fonts/truetype/inter/Inter-SemiBold.ttf",
        "/usr/share/fonts/opentype/inter/Inter-SemiBold.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
    ]);
    let mono = first_readable(&[
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\consola.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ]);

    if let Some(bytes) = regular {
        fonts
            .font_data
            .insert("ui-regular".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "ui-regular".into());
    }
    if let Some(bytes) = mono {
        fonts
            .font_data
            .insert("ui-mono".into(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "ui-mono".into());
    }

    // The bold family falls back to the proportional stack so text never disappears.
    let mut bold_stack: Vec<String> = Vec::new();
    if let Some(bytes) = semibold {
        fonts
            .font_data
            .insert("ui-semibold".into(), Arc::new(FontData::from_owned(bytes)));
        bold_stack.push("ui-semibold".into());
    }
    bold_stack.extend(
        fonts
            .families
            .get(&FontFamily::Proportional)
            .cloned()
            .unwrap_or_default(),
    );
    fonts.families.insert(bold(), bold_stack);

    ctx.set_fonts(fonts);
}

pub fn apply_visuals(ctx: &egui::Context, dark: bool) {
    let p = if dark {
        Palette::dark()
    } else {
        Palette::light()
    };
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.bg_detail;
    v.window_fill = p.bg_card;
    v.extreme_bg_color = p.bg_input;
    v.faint_bg_color = p.row_hover;
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = p.accent_tint;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent_fg);
    v.hyperlink_color = p.accent_fg;
    v.window_corner_radius = CornerRadius::same(6);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.window_shadow = egui::Shadow::NONE;
    v.popup_shadow = egui::Shadow::NONE;
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = CornerRadius::same(RADIUS);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.inactive.bg_fill = p.bg_btn;
    v.widgets.inactive.weak_bg_fill = p.bg_btn;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.hovered.bg_fill = p.bg_card_hover;
    v.widgets.hovered.weak_bg_fill = p.bg_card_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.text_muted);
    v.widgets.active.bg_fill = p.bg_card_hover;
    v.widgets.active.weak_bg_fill = p.bg_card_hover;
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, p.accent);
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.scroll.bar_width = 8.0;
        s.spacing.scroll.floating = true;
    });
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

pub fn text_size(ui: &Ui, text: &str, font: &FontId) -> Vec2 {
    ui.fonts(|f| {
        f.layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE)
            .size()
    })
}

/// Shortens `text` with an ellipsis so it fits `max_w` points.
pub fn fit_text(ui: &Ui, text: &str, font: &FontId, max_w: f32) -> String {
    if max_w <= 0.0 {
        return String::new();
    }
    if text_size(ui, text, font).x <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        let candidate: String = chars[..mid].iter().collect::<String>() + "…";
        if text_size(ui, &candidate, font).x <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    chars[..lo].iter().collect::<String>() + "…"
}

// ---------------------------------------------------------------------------
// Shapes
// ---------------------------------------------------------------------------

pub fn rect_border(painter: &Painter, rect: Rect, radius: u8, fill: Color32, border: Color32) {
    painter.rect_filled(rect, CornerRadius::same(radius), fill);
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius),
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );
}

pub fn dashed_rect(painter: &Painter, rect: Rect, color: Color32) {
    let stroke = Stroke::new(1.0_f32, color);
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    for pair in corners.windows(2) {
        painter.extend(Shape::dashed_line(pair, stroke, 4.0, 3.0));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Warn,
    Err,
    Idle,
}

impl Tone {
    pub fn colors(self, p: &Palette) -> (Color32, Color32) {
        match self {
            Tone::Ok => (p.green_soft, p.green),
            Tone::Warn => (p.amber_soft, p.amber),
            Tone::Err => (p.red_soft, p.red),
            Tone::Idle => (p.idle_bg, p.idle_fg),
        }
    }
}

/// Measures a status chip (optionally with a leading check mark).
pub fn chip_size(ui: &Ui, text: &str, check: bool) -> Vec2 {
    let w = text_size(ui, text, &font(12.0)).x;
    Vec2::new(w + 18.0 + if check { 19.0 } else { 0.0 }, 22.0)
}

/// Paints a status chip with its top-left corner at `pos`; returns its rect.
pub fn paint_chip(
    painter: &Painter,
    ui: &Ui,
    pos: Pos2,
    text: &str,
    tone: Tone,
    check: bool,
    p: &Palette,
) -> Rect {
    let (bg, fg) = tone.colors(p);
    let rect = Rect::from_min_size(pos, chip_size(ui, text, check));
    painter.rect_filled(rect, CornerRadius::same(RADIUS), bg);
    let mut x = rect.min.x + 9.0;
    if check {
        paint_icon(
            painter,
            Icon::Check,
            Pos2::new(x + 6.0, rect.center().y),
            12.0,
            fg,
            2.0,
        );
        x += 19.0;
    }
    painter.text(
        Pos2::new(x, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        font(12.0),
        fg,
    );
    rect
}

// ---------------------------------------------------------------------------
// Icons (24x24 line icons, painted)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Terminal,
    Grid,
    Devices,
    Globe,
    Nodes,
    Pulse,
    Checklist,
    Power,
    Copy,
    ChevronsLeft,
    ChevronsRight,
    Plus,
    Check,
    Search,
    Sun,
    Moon,
    Phone,
    Refresh,
    Close,
}

fn arc(cx: f32, cy: f32, r: f32, from_deg: f32, to_deg: f32, steps: usize) -> Vec<(f32, f32)> {
    (0..=steps)
        .map(|i| {
            let a = (from_deg + (to_deg - from_deg) * i as f32 / steps as f32).to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        })
        .collect()
}

fn quad(a: (f32, f32), c: (f32, f32), b: (f32, f32), steps: usize) -> Vec<(f32, f32)> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let u = 1.0 - t;
            (
                u * u * a.0 + 2.0 * u * t * c.0 + t * t * b.0,
                u * u * a.1 + 2.0 * u * t * c.1 + t * t * b.1,
            )
        })
        .collect()
}

/// Paints `icon` centred on `center`, `size` points square, in `color`.
pub fn paint_icon(
    painter: &Painter,
    icon: Icon,
    center: Pos2,
    size: f32,
    color: Color32,
    width: f32,
) {
    let s = size / 24.0;
    let map = |x: f32, y: f32| Pos2::new(center.x + (x - 12.0) * s, center.y + (y - 12.0) * s);
    let stroke = Stroke::new(width, color);
    let line = |pts: &[(f32, f32)]| {
        let pts: Vec<Pos2> = pts.iter().map(|&(x, y)| map(x, y)).collect();
        painter.add(Shape::line(pts, stroke));
    };
    let seg = |a: (f32, f32), b: (f32, f32)| {
        painter.line_segment([map(a.0, a.1), map(b.0, b.1)], stroke);
    };
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        painter.rect_stroke(
            Rect::from_two_pos(map(x0, y0), map(x1, y1)),
            CornerRadius::same((r * s).round() as u8),
            stroke,
            StrokeKind::Middle,
        );
    };
    let circle = |cx: f32, cy: f32, r: f32| {
        painter.circle_stroke(map(cx, cy), r * s, stroke);
    };

    match icon {
        Icon::Terminal => {
            line(&[(4.0, 17.0), (10.0, 11.0), (4.0, 5.0)]);
            seg((12.0, 19.0), (20.0, 19.0));
        }
        Icon::Grid => {
            rect(3.0, 3.0, 10.0, 10.0, 1.0);
            rect(14.0, 3.0, 21.0, 10.0, 1.0);
            rect(3.0, 14.0, 10.0, 21.0, 1.0);
            rect(14.0, 14.0, 21.0, 21.0, 1.0);
        }
        Icon::Devices => {
            rect(2.0, 4.0, 15.0, 15.0, 2.0);
            seg((6.0, 19.0), (11.0, 19.0));
            seg((8.5, 15.0), (8.5, 19.0));
            rect(17.0, 9.0, 22.0, 20.0, 2.0);
        }
        Icon::Globe => {
            circle(12.0, 12.0, 9.0);
            seg((3.0, 12.0), (21.0, 12.0));
            let mut ellipse = Vec::new();
            for i in 0..=24 {
                let a = (i as f32 / 24.0) * std::f32::consts::TAU;
                ellipse.push((12.0 + 4.2 * a.cos(), 12.0 + 9.0 * a.sin()));
            }
            line(&ellipse);
        }
        Icon::Nodes => {
            circle(6.0, 18.0, 2.6);
            circle(18.0, 18.0, 2.6);
            circle(12.0, 6.0, 2.6);
            seg((7.6, 15.9), (10.6, 8.3));
            seg((16.4, 15.9), (13.4, 8.3));
            seg((8.6, 18.0), (15.4, 18.0));
        }
        Icon::Pulse => {
            line(&[
                (22.0, 12.0),
                (18.0, 12.0),
                (15.0, 21.0),
                (9.0, 3.0),
                (6.0, 12.0),
                (2.0, 12.0),
            ]);
        }
        Icon::Checklist => {
            line(&[(3.0, 6.0), (5.0, 8.0), (9.0, 4.0)]);
            line(&[(3.0, 14.0), (5.0, 16.0), (9.0, 12.0)]);
            seg((13.0, 6.0), (21.0, 6.0));
            seg((13.0, 14.0), (21.0, 14.0));
            seg((3.0, 20.0), (21.0, 20.0));
        }
        Icon::Power => {
            line(&arc(12.0, 13.0, 8.0, -52.0, 232.0, 24));
            seg((12.0, 3.0), (12.0, 12.0));
        }
        Icon::Copy => {
            rect(9.0, 9.0, 20.0, 20.0, 2.0);
            line(&[
                (5.0, 15.0),
                (4.0, 15.0),
                (4.0, 4.0),
                (15.0, 4.0),
                (15.0, 5.0),
            ]);
        }
        Icon::ChevronsLeft => {
            line(&[(11.0, 17.0), (6.0, 12.0), (11.0, 7.0)]);
            line(&[(18.0, 17.0), (13.0, 12.0), (18.0, 7.0)]);
        }
        Icon::ChevronsRight => {
            line(&[(13.0, 17.0), (18.0, 12.0), (13.0, 7.0)]);
            line(&[(6.0, 17.0), (11.0, 12.0), (6.0, 7.0)]);
        }
        Icon::Plus => {
            seg((12.0, 5.0), (12.0, 19.0));
            seg((5.0, 12.0), (19.0, 12.0));
        }
        Icon::Check => {
            line(&[(20.0, 6.0), (9.0, 17.0), (4.0, 12.0)]);
        }
        Icon::Search => {
            circle(11.0, 11.0, 7.0);
            seg((21.0, 21.0), (16.2, 16.2));
        }
        Icon::Sun => {
            circle(12.0, 12.0, 4.0);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                seg(
                    (12.0 + 7.0 * a.cos(), 12.0 + 7.0 * a.sin()),
                    (12.0 + 9.5 * a.cos(), 12.0 + 9.5 * a.sin()),
                );
            }
        }
        Icon::Moon => {
            let mut pts = arc(12.0, 12.0, 9.0, 5.0, 265.0, 28);
            pts.extend(quad((11.21, 3.0), (12.5, 12.5), (21.0, 12.79), 12));
            line(&pts);
        }
        Icon::Phone => {
            rect(6.0, 2.0, 18.0, 22.0, 2.0);
            seg((11.0, 18.0), (13.0, 18.0));
        }
        Icon::Refresh => {
            line(&arc(12.0, 12.0, 8.0, -40.0, 250.0, 24));
            line(&[(20.0, 3.0), (20.0, 8.5), (14.5, 8.5)]);
        }
        Icon::Close => {
            seg((6.0, 6.0), (18.0, 18.0));
            seg((18.0, 6.0), (6.0, 18.0));
        }
    }
}

/// Cell Crisp brand mark (a stepped chevron on a 24-unit grid), flat teal that reads on light and
/// dark chrome. Drawn as five rectangles because the outline is concave.
pub fn paint_brand_mark(painter: &Painter, center: Pos2, size: f32) {
    let s = size / 24.0;
    let color = Color32::from_rgb(0x0E, 0x9C, 0x72);
    let map = |x: f32, y: f32| Pos2::new(center.x + (x - 12.0) * s, center.y + (y - 12.0) * s);
    for (x0, y0, x1, y1) in [
        (6.0, 3.0, 12.0, 6.0),
        (9.0, 6.0, 15.0, 9.0),
        (12.0, 9.0, 18.0, 15.0),
        (9.0, 15.0, 15.0, 18.0),
        (6.0, 18.0, 12.0, 21.0),
    ] {
        // A hair of overlap hides anti-aliasing seams between the steps.
        let r = Rect::from_two_pos(map(x0, y0 - 0.05), map(x1, y1 + 0.05));
        painter.rect_filled(r, CornerRadius::ZERO, color);
    }
}
