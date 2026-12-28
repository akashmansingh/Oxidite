//! Centralized Oxidite visual design system: spacing, radii, typography roles, semantic
//! surfaces, hairline strokes, glowing accent pill tokens, and the CSS-matched dotted stage tile.

use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, Frame, Margin, Pos2, Rect, Stroke, TextureHandle,
    TextureOptions, Vec2,
};
use oxidite_theme::Rgb;

/// Layout geometry, spacing, and corner-radius tokens shared across desktop modules.
pub struct DesignTokens;

impl DesignTokens {
    pub const TOP_RIBBON_H: f32 = 40.0;
    pub const SB_TOGGLE_W: f32 = 40.0;
    pub const STATUS_BAR_H: f32 = 28.0;
    pub const EMPTY_DOT_STEP: f32 = 18.0;
    pub const HAIRLINE_W: f32 = 1.0;

    pub const RADIUS_SM: u8 = 4;
    pub const RADIUS_MD: u8 = 5;
    pub const RADIUS_LG: u8 = 8;
}

/// Resolved foreground, translucent fill, and hairline border colors for glowing accent chips.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PillColors {
    pub fg: Color32,
    pub fill: Color32,
    pub border: Color32,
}

/// Computes crisp readable foreground text for an accent color on dark or light surfaces.
#[must_use]
pub fn semantic_fg(p: &UiPalette, accent: Rgb, dark_mix: f32) -> Color32 {
    if p.is_dark {
        UiPalette::mix(accent, p.fg, dark_mix)
    } else {
        UiPalette::c32(accent)
    }
}

/// Computes translucent pill fill + glowing border colors matching `accent`.
#[cfg(test)]
#[must_use]
pub fn accent_pill_colors(p: &UiPalette, accent: Rgb, dark_mix: f32) -> PillColors {
    let fg = semantic_fg(p, accent, dark_mix);
    let fill = Color32::from_rgba_unmultiplied(accent.r, accent.g, accent.b, 28);
    let border = Color32::from_rgba_unmultiplied(accent.r, accent.g, accent.b, 125);
    PillColors { fg, fill, border }
}

/// Neutral bordered card colors (`bg3` fill + `line` border) for composer metadata chips.
#[must_use]
pub const fn composer_chip_colors(p: &UiPalette) -> PillColors {
    PillColors {
        fg: p.fg32(),
        fill: p.bg3_32(),
        border: p.line32(),
    }
}

/// Floating popup/popover surface fill (elevated deep surface on dark themes, `bg2` on light).
#[must_use]
pub fn elevated_popup_bg(p: &UiPalette) -> Color32 {
    if p.is_dark {
        Color32::from_rgb(0x0b, 0x0e, 0x15)
    } else {
        p.bg2_32()
    }
}

/// Crisp accent-tinted hairline border for floating popups & completion menus.
#[must_use]
pub fn elevated_popup_stroke(p: &UiPalette) -> Stroke {
    Stroke::new(
        DesignTokens::HAIRLINE_W,
        Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 90),
    )
}

/// Standard flat side-panel / top-bar surface frame with zero outer stroke.
pub fn panel_frame(fill: Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .inner_margin(Margin::ZERO)
        .stroke(Stroke::NONE)
}

/// Centered modal / dialog surface frame.
pub fn modal_frame(p: &UiPalette) -> Frame {
    Frame::new()
        .fill(p.bg32())
        .stroke(Stroke::new(DesignTokens::HAIRLINE_W, p.line32()))
        .corner_radius(CornerRadius::same(DesignTokens::RADIUS_LG))
        .inner_margin(Margin::same(14))
}

/// Paints a 1px hairline horizontal divider across `rect.left()..=rect.right()` at `y`.
pub fn hairline_h(painter: &egui::Painter, rect: Rect, y: f32, p: &UiPalette) {
    painter.line_segment(
        [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
        Stroke::new(DesignTokens::HAIRLINE_W, p.line32()),
    );
}

/// Paints a 1px hairline vertical divider across `top..=bottom` at `x`.
pub fn hairline_v(painter: &egui::Painter, x: f32, top: f32, bottom: f32, p: &UiPalette) {
    painter.line_segment(
        [Pos2::new(x, top), Pos2::new(x, bottom)],
        Stroke::new(DesignTokens::HAIRLINE_W, p.line32()),
    );
}

/// Builds the repeatable `18x18` RGBA radial-dot tile texture.
pub fn create_dot_grid_texture(ctx: &egui::Context) -> TextureHandle {
    const STEP: usize = 18;
    let mut dot_pixels = vec![Color32::TRANSPARENT; STEP * STEP];
    for y in 8..=9 {
        for x in 8..=9 {
            dot_pixels[y * STEP + x] = Color32::WHITE;
        }
    }
    let dot_img = ColorImage {
        size: [STEP, STEP],
        pixels: dot_pixels,
    };
    ctx.load_texture(
        "oxidite-empty-dots",
        dot_img,
        TextureOptions {
            magnification: egui::TextureFilter::Nearest,
            minification: egui::TextureFilter::Nearest,
            wrap_mode: egui::TextureWrapMode::Repeat,
            mipmap_mode: None,
        },
    )
}

/// Fills `rect` with `p.bg32()` and overlays the `18x18` dot matrix tinted with `p.line32()`.
pub fn paint_dotted_stage(
    painter: &egui::Painter,
    rect: Rect,
    dot_tex: &TextureHandle,
    p: &UiPalette,
) {
    let clipped = painter.with_clip_rect(rect);
    clipped.rect_filled(rect, CornerRadius::ZERO, p.bg32());
    let uv_rect = Rect::from_min_max(
        Pos2::ZERO,
        Pos2::new(
            (rect.width() / DesignTokens::EMPTY_DOT_STEP).max(1.0),
            (rect.height() / DesignTokens::EMPTY_DOT_STEP).max(1.0),
        ),
    );
    clipped.image(dot_tex.id(), rect, uv_rect, p.line32());
}

/// Uniform column-2 rounded-square checkbox with a pitch-black active surface and crisp white
/// checkmark (or thick dark rounded outline when unchecked).
pub fn oxidite_checkbox(
    ui: &mut egui::Ui,
    p: &UiPalette,
    checked: &mut bool,
    label: impl Into<egui::WidgetText>,
) -> egui::Response {
    let widget_text: egui::WidgetText = label.into();
    let box_sz = 17.0_f32;
    let gap = 8.0_f32;
    let wrap_w = (ui.available_width() - box_sz - gap).max(60.0);
    let galley = widget_text.into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        wrap_w,
        egui::TextStyle::Body,
    );
    let h = box_sz.max(galley.size().y);
    let w = (box_sz + gap + galley.size().x).min(ui.available_width().max(box_sz));
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }

    let box_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - box_sz * 0.5),
        Vec2::splat(box_sz),
    );
    let rounding = CornerRadius::same(DesignTokens::RADIUS_SM);
    let pitch_black = if p.is_dark {
        Color32::from_rgb(0x04, 0x05, 0x08)
    } else {
        Color32::from_rgb(0x0D, 0x11, 0x18)
    };

    if *checked {
        ui.painter().rect_filled(box_rect, rounding, pitch_black);
        let border = if resp.hovered() || resp.has_focus() {
            p.acc32()
        } else if p.is_dark {
            Color32::from_rgb(0x30, 0x36, 0x44)
        } else {
            pitch_black
        };
        ui.painter().rect_stroke(
            box_rect,
            rounding,
            Stroke::new(1.5_f32, border),
            egui::StrokeKind::Inside,
        );
        let c = box_rect.center();
        let pts = vec![
            Pos2::new(c.x - 4.0, c.y + 0.3),
            Pos2::new(c.x - 1.1, c.y + 3.2),
            Pos2::new(c.x + 4.3, c.y - 3.0),
        ];
        ui.painter()
            .add(egui::Shape::line(pts, Stroke::new(2.0_f32, Color32::WHITE)));
    } else {
        let fill = if p.is_dark {
            Color32::from_rgb(0x06, 0x07, 0x0B)
        } else {
            Color32::WHITE
        };
        let border = if resp.hovered() || resp.has_focus() {
            p.fg32()
        } else if p.is_dark {
            Color32::from_rgb(0x6C, 0x74, 0x84)
        } else {
            pitch_black
        };
        ui.painter().rect_filled(box_rect, rounding, fill);
        ui.painter().rect_stroke(
            box_rect,
            rounding,
            Stroke::new(1.75_f32, border),
            egui::StrokeKind::Inside,
        );
    }

    let text_pos = Pos2::new(
        box_rect.right() + gap,
        rect.center().y - galley.size().y * 0.5,
    );
    ui.painter().galley(text_pos, galley, p.fg32());
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_themes::palette_by_id;

    #[test]
    fn pill_colors_preserve_visibility_on_dark_and_light_palettes() {
        let dark = palette_by_id("onyx");
        let light = palette_by_id("solarized-light");

        let dark_pill = accent_pill_colors(dark, dark.acc, 0.72);
        let light_pill = accent_pill_colors(light, light.acc, 0.72);

        assert_ne!(dark_pill.fg, dark.bg32());
        assert_ne!(light_pill.fg, light.bg32());
        assert_eq!(elevated_popup_bg(dark), Color32::from_rgb(0x0b, 0x0e, 0x15));
        assert_eq!(elevated_popup_bg(light), light.bg2_32());
    }
}
