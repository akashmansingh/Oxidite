//! Resolution-independent vector icons transcoded from `web/src/icons.ts` plus agent logos.

use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Vec2,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconName {
    Split,
    Diff,
    SidebarLeft,
    SidebarRight,
    GitDiff,
    JumpTop,
    JumpBottom,
    Expand,
    Devices,
    Sessions,
    Folder,
    Branch,
    File,
    Prompt,
    Refresh,
    ChevronDown,
    ChevronRight,
    Close,
    ResizeDiag,
    Play,
    Pause,
    SettingsGear,
}

fn pt(rect: Rect, grid: f32, x: f32, y: f32) -> Pos2 {
    Pos2::new(
        rect.left() + (x / grid) * rect.width(),
        rect.top() + (y / grid) * rect.height(),
    )
}

fn sample_cubic(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let u = 1.0 - t;
            let w0 = u * u * u;
            let w1 = 3.0 * u * u * t;
            let w2 = 3.0 * u * t * t;
            let w3 = t * t * t;
            Pos2::new(
                w0 * p0.x + w1 * p1.x + w2 * p2.x + w3 * p3.x,
                w0 * p0.y + w1 * p1.y + w2 * p2.y + w3 * p3.y,
            )
        })
        .collect()
}

/// Paints any vector icon from `web/src/icons.ts` cleanly inside `rect`.
pub fn draw_icon(painter: &Painter, rect: Rect, kind: IconName, color: Color32) {
    let scale = (rect.width().min(rect.height()) / 16.0).max(0.75);
    let sw = 1.5 * scale;
    let stroke = Stroke::new(sw, color);
    let p16 = |x: f32, y: f32| pt(rect, 16.0, x, y);
    let p24 = |x: f32, y: f32| pt(rect, 24.0, x, y);
    let r16 = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_max(p16(x, y), p16(x + w, y + h));

    match kind {
        IconName::Split => {
            painter.rect_stroke(
                r16(2.0, 3.0, 12.0, 10.0),
                CornerRadius::same((2.0 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p16(8.0, 3.0), p16(8.0, 13.0)], stroke);
        }
        IconName::Diff => {
            painter.rect_stroke(
                r16(2.0, 3.0, 12.0, 10.0),
                CornerRadius::same((2.0 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p16(10.0, 3.0), p16(10.0, 13.0)], stroke);
        }
        IconName::SidebarLeft => {
            painter.rect_stroke(
                r16(2.0, 3.0, 12.0, 10.0),
                CornerRadius::same((2.0 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p16(5.5, 3.0), p16(5.5, 13.0)], stroke);
        }
        IconName::SidebarRight => {
            painter.rect_stroke(
                r16(2.0, 2.5, 12.0, 11.0),
                CornerRadius::same((2.0 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p16(2.0, 5.5), p16(14.0, 5.5)], stroke);
            painter.line_segment([p16(10.5, 5.5), p16(10.5, 13.5)], stroke);
        }
        IconName::GitDiff => {
            let sw24 = 1.6 * (rect.width().min(rect.height()) / 24.0).max(0.65);
            let s24 = Stroke::new(sw24, color);
            let mut left = vec![p24(6.75, 5.25), p24(6.75, 10.5)];
            left.extend(sample_cubic(
                p24(6.75, 10.5),
                p24(6.75, 14.5),
                p24(7.8, 17.25),
                p24(13.5, 17.25),
                10,
            ));
            painter.add(Shape::line(left, s24));
            painter.line_segment([p24(11.25, 15.0), p24(13.5, 17.25)], s24);
            painter.line_segment([p24(13.5, 17.25), p24(11.25, 19.5)], s24);

            let mut right = vec![p24(17.25, 18.75), p24(17.25, 13.5)];
            right.extend(sample_cubic(
                p24(17.25, 13.5),
                p24(17.25, 9.5),
                p24(16.2, 6.75),
                p24(10.5, 6.75),
                10,
            ));
            painter.add(Shape::line(right, s24));
            painter.line_segment([p24(12.75, 4.5), p24(10.5, 6.75)], s24);
            painter.line_segment([p24(10.5, 6.75), p24(12.75, 9.0)], s24);

            let rad = 1.6 * (rect.width() / 24.0);
            painter.circle_filled(p24(6.75, 5.25), rad, color);
            painter.circle_filled(p24(17.25, 18.75), rad, color);
        }
        IconName::JumpTop => {
            painter.rect_filled(Rect::from_min_max(p24(4.0, 3.0), p24(20.0, 5.0)), 0, color);
            painter.add(Shape::convex_polygon(
                vec![
                    p24(12.0, 7.0),
                    p24(16.5, 11.5),
                    p24(13.2, 11.5),
                    p24(13.2, 21.0),
                    p24(10.8, 21.0),
                    p24(10.8, 11.5),
                    p24(7.5, 11.5),
                ],
                color,
                Stroke::NONE,
            ));
        }
        IconName::JumpBottom => {
            painter.add(Shape::convex_polygon(
                vec![
                    p24(10.8, 3.0),
                    p24(13.2, 3.0),
                    p24(13.2, 12.5),
                    p24(16.5, 12.5),
                    p24(12.0, 17.0),
                    p24(7.5, 12.5),
                    p24(10.8, 12.5),
                ],
                color,
                Stroke::NONE,
            ));
            painter.rect_filled(
                Rect::from_min_max(p24(4.0, 19.0), p24(20.0, 21.0)),
                0,
                color,
            );
        }
        IconName::Expand => {
            painter.add(Shape::line(
                vec![p16(9.5, 2.5), p16(13.5, 2.5), p16(13.5, 6.5)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p16(6.5, 13.5), p16(2.5, 13.5), p16(2.5, 9.5)],
                stroke,
            ));
            painter.line_segment([p16(13.5, 2.5), p16(9.0, 7.0)], stroke);
            painter.line_segment([p16(2.5, 13.5), p16(7.0, 9.0)], stroke);
        }
        IconName::Devices => {
            painter.rect_stroke(
                r16(2.0, 3.0, 12.0, 8.0),
                CornerRadius::same((1.5 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line_segment([p16(5.5, 14.0), p16(10.5, 14.0)], stroke);
            painter.line_segment([p16(8.0, 11.0), p16(8.0, 14.0)], stroke);
        }
        IconName::Sessions => {
            painter.line_segment([p16(2.5, 4.0), p16(13.5, 4.0)], stroke);
            painter.line_segment([p16(2.5, 8.0), p16(13.5, 8.0)], stroke);
            painter.line_segment([p16(2.5, 12.0), p16(9.5, 12.0)], stroke);
        }
        IconName::Folder => {
            painter.add(Shape::closed_line(
                vec![
                    p16(2.0, 4.0),
                    p16(6.0, 4.0),
                    p16(7.5, 5.5),
                    p16(14.0, 5.5),
                    p16(14.0, 12.5),
                    p16(2.0, 12.5),
                ],
                stroke,
            ));
        }
        IconName::Branch => {
            let r = 1.5 * scale;
            painter.circle_stroke(p16(4.5, 3.5), r, stroke);
            painter.circle_stroke(p16(4.5, 12.5), r, stroke);
            painter.circle_stroke(p16(11.5, 6.0), r, stroke);
            painter.line_segment([p16(4.5, 5.0), p16(4.5, 11.0)], stroke);
            let curve = sample_cubic(
                p16(11.5, 7.5),
                p16(11.5, 10.0),
                p16(8.5, 10.0),
                p16(5.0, 11.0),
                8,
            );
            painter.add(Shape::line(curve, stroke));
        }
        IconName::File => {
            painter.add(Shape::closed_line(
                vec![
                    p16(4.0, 2.0),
                    p16(9.0, 2.0),
                    p16(12.0, 5.0),
                    p16(12.0, 14.0),
                    p16(4.0, 14.0),
                ],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p16(9.0, 2.0), p16(9.0, 5.0), p16(12.0, 5.0)],
                stroke,
            ));
        }
        IconName::Prompt => {
            painter.add(Shape::line(
                vec![p16(4.0, 4.5), p16(8.5, 8.0), p16(4.0, 11.5)],
                stroke,
            ));
            painter.line_segment([p16(9.5, 12.0), p16(12.5, 12.0)], stroke);
        }
        IconName::Refresh => {
            let center = p16(8.0, 8.0);
            let radius = 5.5 * (rect.width() / 16.0);
            let mut arc = Vec::with_capacity(20);
            // Sweep ~300 deg leaving open gap top-right just like web's SVG arc.
            for i in 0..=18 {
                let a = -0.55 + (i as f32 / 18.0) * 5.25;
                arc.push(Pos2::new(
                    center.x + radius * a.cos(),
                    center.y + radius * a.sin(),
                ));
            }
            painter.add(Shape::line(arc, stroke));
            painter.add(Shape::line(
                vec![p16(13.5, 2.5), p16(13.5, 5.5), p16(10.5, 5.5)],
                stroke,
            ));
        }
        IconName::ChevronDown => {
            painter.add(Shape::line(
                vec![p16(4.0, 6.0), p16(8.0, 10.0), p16(12.0, 6.0)],
                stroke,
            ));
        }
        IconName::ChevronRight => {
            painter.add(Shape::line(
                vec![p16(6.0, 4.0), p16(10.0, 8.0), p16(6.0, 12.0)],
                stroke,
            ));
        }
        IconName::Close => {
            painter.line_segment([p16(4.0, 4.0), p16(12.0, 12.0)], stroke);
            painter.line_segment([p16(12.0, 4.0), p16(4.0, 12.0)], stroke);
        }
        IconName::ResizeDiag => {
            painter.add(Shape::line(
                vec![p16(9.5, 3.5), p16(12.5, 3.5), p16(12.5, 6.5)],
                stroke,
            ));
            painter.add(Shape::line(
                vec![p16(6.5, 12.5), p16(3.5, 12.5), p16(3.5, 9.5)],
                stroke,
            ));
            painter.line_segment([p16(12.5, 3.5), p16(9.0, 7.0)], stroke);
            painter.line_segment([p16(3.5, 12.5), p16(7.0, 9.0)], stroke);
        }
        IconName::Play => {
            painter.add(Shape::convex_polygon(
                vec![p16(5.0, 3.5), p16(13.0, 8.0), p16(5.0, 12.5)],
                color,
                Stroke::NONE,
            ));
        }
        IconName::Pause => {
            painter.line_segment([p16(5.5, 3.5), p16(5.5, 12.5)], stroke);
            painter.line_segment([p16(10.5, 3.5), p16(10.5, 12.5)], stroke);
        }
        IconName::SettingsGear => {
            let c = p16(8.0, 8.0);
            let outer_r = 5.8 * (rect.width() / 16.0);
            let inner_ring_r = 4.2 * (rect.width() / 16.0);
            let bore_r = 2.0 * (rect.width() / 16.0);
            painter.circle_stroke(c, inner_ring_r, stroke);
            painter.circle_stroke(c, bore_r, stroke);
            for i in 0..8 {
                let a = (i as f32) * std::f32::consts::FRAC_PI_4;
                let a_lo = Pos2::new(c.x + inner_ring_r * a.cos(), c.y + inner_ring_r * a.sin());
                let a_hi = Pos2::new(c.x + outer_r * a.cos(), c.y + outer_r * a.sin());
                painter.line_segment([a_lo, a_hi], Stroke::new(sw * 1.35, color));
            }
        }
    }
}

/// Flat icon button matching `.ib` and `.ib[aria-pressed="true"]` from `web/src/style.css`.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon_name: IconName,
    btn_size: Vec2,
    icon_px: f32,
    pressed: bool,
    palette: &UiPalette,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(btn_size, Sense::click());
    let bg = if pressed {
        Color32::from_rgba_unmultiplied(palette.acc.r, palette.acc.g, palette.acc.b, 36)
    } else if resp.hovered() {
        palette.bg3_32()
    } else {
        Color32::TRANSPARENT
    };
    let fg = if pressed {
        palette.acc32()
    } else if resp.hovered() {
        palette.fg32()
    } else {
        palette.mute32()
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_px));
    draw_icon(ui.painter(), icon_rect, icon_name, fg);
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TextureIconStyle {
    pub btn_size: Vec2,
    pub icon_px: f32,
    pub pressed: bool,
    pub tint_fg: bool,
}

/// Texture-backed icon button matching `/icons/setting.ico` and `/icons/console.ico`.
pub fn texture_icon_button(
    ui: &mut egui::Ui,
    tex: &egui::TextureHandle,
    style: TextureIconStyle,
    palette: &UiPalette,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(style.btn_size, Sense::click());
    let bg = if style.pressed {
        Color32::from_rgba_unmultiplied(palette.acc.r, palette.acc.g, palette.acc.b, 36)
    } else if resp.hovered() {
        palette.bg3_32()
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    }
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(style.icon_px));
    let tint = if style.tint_fg {
        if style.pressed {
            palette.acc32()
        } else if resp.hovered() {
            palette.fg32()
        } else {
            palette.mute32()
        }
    } else if style.pressed || resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 200)
    };
    ui.painter().image(
        tex.id(),
        icon_rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        tint,
    );
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct BoxedPlusStyle {
    pub size: Vec2,
    pub fill: Color32,
    pub border: Color32,
    pub pressed: bool,
}

/// Square rounded-border `+` button matching `#new` and `.addtab` in `web/src/style.css`.
pub fn bordered_plus_button(
    ui: &mut egui::Ui,
    style: BoxedPlusStyle,
    palette: &UiPalette,
    tooltip: &str,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(style.size, Sense::click());
    let active = style.pressed || resp.hovered();
    let fill = if style.pressed {
        Color32::from_rgba_unmultiplied(palette.acc.r, palette.acc.g, palette.acc.b, 32)
    } else if resp.hovered() {
        palette.bg3_32()
    } else {
        style.fill
    };
    let border = if active {
        palette.acc32()
    } else {
        style.border
    };
    let fg = if active {
        palette.acc32()
    } else {
        palette.fg32()
    };

    if fill != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0_f32, border),
        egui::StrokeKind::Inside,
    );
    // Crisp, bolder pixel-aligned cross bars matching CSS `#new::before` / `.addtab::before`.
    let c = Pos2::new(rect.center().x.round(), rect.center().y.round());
    let span = (rect.width().min(rect.height()) * 0.54)
        .clamp(14.0, 16.0)
        .round();
    let thick = 2.0_f32;
    ui.painter().rect_filled(
        Rect::from_center_size(c, Vec2::new(span, thick)),
        CornerRadius::same(1),
        fg,
    );
    ui.painter().rect_filled(
        Rect::from_center_size(c, Vec2::new(thick, span)),
        CornerRadius::same(1),
        fg,
    );
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Paints a crisp 16x16 agent or shell badge icon in tab headers and session cards.
pub fn draw_agent_badge(
    painter: &Painter,
    rect: Rect,
    agent_id: Option<&str>,
    shell_kind: Option<&str>,
    is_ssh: bool,
    palette: &UiPalette,
) {
    let key = agent_id.unwrap_or("").to_ascii_lowercase();
    let fg = palette.fg32();
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.44;
    let sw = (r * 0.22).max(1.2);
    let s = Stroke::new(sw, fg);

    if key.contains("codex") || key.contains("openai") {
        // Stylized OpenAI/Codex knot ring + diagonal inner facets
        painter.circle_stroke(c, r * 0.86, Stroke::new(sw * 1.15, fg));
        for i in 0..6 {
            let a = (i as f32) * std::f32::consts::FRAC_PI_3;
            let p1 = Pos2::new(c.x + r * 0.34 * a.cos(), c.y + r * 0.34 * a.sin());
            let p2 = Pos2::new(
                c.x + r * 0.82 * (a + 0.55).cos(),
                c.y + r * 0.82 * (a + 0.55).sin(),
            );
            painter.line_segment([p1, p2], Stroke::new(sw * 0.9, fg));
        }
        return;
    }

    if key.contains("antigravity") || key.contains("agy") || key.contains("gemini") {
        // Vibrant Antigravity triangular A mark matching the screenshot logo
        let top = Pos2::new(c.x, c.y - r * 0.85);
        let bl = Pos2::new(c.x - r * 0.78, c.y + r * 0.78);
        let br = Pos2::new(c.x + r * 0.78, c.y + r * 0.78);
        let arch_l = Pos2::new(c.x - r * 0.32, c.y + r * 0.22);
        let arch_r = Pos2::new(c.x + r * 0.32, c.y + r * 0.22);
        painter.line_segment([bl, top], Stroke::new(sw * 1.35, palette.acc2_32()));
        painter.line_segment([top, br], Stroke::new(sw * 1.35, palette.acc32()));
        painter.line_segment([arch_l, arch_r], Stroke::new(sw * 1.2, palette.addbar32()));
        return;
    }

    if key.contains("claude") {
        // Claude starburst mark matching `web/public/logos/claude.svg`
        let col = Color32::from_rgb(0xd9, 0x77, 0x57);
        painter.circle_filled(c, r * 0.25, col);
        for i in 0..12 {
            let a = (i as f32) * (std::f32::consts::TAU / 12.0) + 0.14;
            let outer = if i % 2 == 0 { 0.92 } else { 0.72 };
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.24 * a.cos(), c.y + r * 0.24 * a.sin()),
                    Pos2::new(c.x + r * outer * a.cos(), c.y + r * outer * a.sin()),
                ],
                Stroke::new((sw * 0.9).max(1.1), col),
            );
        }
        return;
    }

    if key.contains("cursor") || key.contains("devin") {
        let letter = if key.contains("cursor") { "Cu" } else { "Dv" };
        painter.rect_filled(rect.shrink(1.0), CornerRadius::same(4), palette.bg3_32());
        painter.rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(4),
            Stroke::new(1.0_f32, palette.acc32()),
            egui::StrokeKind::Middle,
        );
        painter.text(
            c,
            egui::Align2::CENTER_CENTER,
            letter,
            egui::FontId::proportional(rect.height() * 0.56),
            palette.fg32(),
        );
        return;
    }

    if is_ssh {
        draw_icon(
            painter,
            rect.shrink(1.0),
            IconName::Devices,
            palette.acc2_32(),
        );
        return;
    }

    if shell_kind.is_some_and(|k| k.eq_ignore_ascii_case("powershell")) {
        painter.rect_filled(
            rect.shrink(1.0),
            CornerRadius::same(3),
            Color32::from_rgb(0x1b, 0x4b, 0x8a),
        );
        painter.add(Shape::line(
            vec![
                Pos2::new(c.x - r * 0.35, c.y - r * 0.35),
                Pos2::new(c.x + r * 0.25, c.y),
                Pos2::new(c.x - r * 0.35, c.y + r * 0.35),
            ],
            Stroke::new(sw, Color32::WHITE),
        ));
        return;
    }

    let _ = s;
    draw_icon(
        painter,
        rect.shrink(1.0),
        IconName::Prompt,
        palette.mute32(),
    );
}
