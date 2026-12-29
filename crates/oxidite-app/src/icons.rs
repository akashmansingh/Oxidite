//! Resolution-independent vector icons plus agent logos.

use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke,
    TextureHandle, Vec2,
};

/// Embedded high-DPI icon textures generated from official SVG/PNG brand and UI assets.
#[derive(Clone)]
pub struct IconAtlas {
    pub claude: TextureHandle,
    pub codex: TextureHandle,
    pub antigravity: TextureHandle,
    pub devin: TextureHandle,
    pub cursor: TextureHandle,
    pub powershell: TextureHandle,
    pub shell_bash: TextureHandle,
    pub shell_ubuntu: TextureHandle,
    pub shell_fedora: TextureHandle,
    pub shell_debian: TextureHandle,
    pub shell_kali: TextureHandle,
    pub shell_arch: TextureHandle,
    pub play: TextureHandle,
    pub pause: TextureHandle,
    pub jump_top: TextureHandle,
    pub jump_bottom: TextureHandle,
    pub attach: TextureHandle,
    pub search: TextureHandle,
    pub pane_max: TextureHandle,
    pub pane_min: TextureHandle,
    pub vscode: TextureHandle,
    pub neovim: TextureHandle,
    pub opencode: TextureHandle,
    pub github: TextureHandle,
}

use crate::icon_render::load as load_rgba_tex;

impl IconAtlas {
    #[must_use]
    pub fn load(ctx: &egui::Context) -> Self {
        Self {
            claude: load_rgba_tex(
                ctx,
                "oxidite-agent-claude",
                48,
                include_bytes!("../icons/agent-claude.rgba"),
            ),
            codex: load_rgba_tex(
                ctx,
                "oxidite-agent-codex",
                48,
                include_bytes!("../icons/agent-codex.rgba"),
            ),
            antigravity: load_rgba_tex(
                ctx,
                "oxidite-agent-antigravity",
                48,
                include_bytes!("../icons/agent-antigravity.rgba"),
            ),
            devin: load_rgba_tex(
                ctx,
                "oxidite-agent-devin",
                48,
                include_bytes!("../icons/agent-devin.rgba"),
            ),
            cursor: load_rgba_tex(
                ctx,
                "oxidite-agent-cursor",
                48,
                include_bytes!("../icons/agent-cursor.rgba"),
            ),
            powershell: load_rgba_tex(
                ctx,
                "oxidite-agent-powershell",
                48,
                include_bytes!("../icons/agent-powershell.rgba"),
            ),
            shell_bash: load_rgba_tex(
                ctx,
                "oxidite-shell-bash",
                48,
                include_bytes!("../icons/shell-bash.rgba"),
            ),
            shell_ubuntu: load_rgba_tex(
                ctx,
                "oxidite-shell-ubuntu",
                48,
                include_bytes!("../icons/shell-ubuntu.rgba"),
            ),
            shell_fedora: load_rgba_tex(
                ctx,
                "oxidite-shell-fedora",
                48,
                include_bytes!("../icons/shell-fedora.rgba"),
            ),
            shell_debian: load_rgba_tex(
                ctx,
                "oxidite-shell-debian",
                48,
                include_bytes!("../icons/shell-debian.rgba"),
            ),
            shell_kali: load_rgba_tex(
                ctx,
                "oxidite-shell-kali",
                48,
                include_bytes!("../icons/shell-kali.rgba"),
            ),
            shell_arch: load_rgba_tex(
                ctx,
                "oxidite-shell-arch",
                48,
                include_bytes!("../icons/shell-arch.rgba"),
            ),
            play: load_rgba_tex(
                ctx,
                "oxidite-ico-play",
                32,
                include_bytes!("../icons/ico-play.rgba"),
            ),
            pause: load_rgba_tex(
                ctx,
                "oxidite-ico-pause",
                32,
                include_bytes!("../icons/ico-pause.rgba"),
            ),
            jump_top: load_rgba_tex(
                ctx,
                "oxidite-ico-jump-top",
                32,
                include_bytes!("../icons/ico-jump-top.rgba"),
            ),
            jump_bottom: load_rgba_tex(
                ctx,
                "oxidite-ico-jump-bottom",
                32,
                include_bytes!("../icons/ico-jump-bottom.rgba"),
            ),
            attach: load_rgba_tex(
                ctx,
                "oxidite-ico-attach",
                48,
                include_bytes!("../icons/ico-attach.rgba"),
            ),
            search: load_rgba_tex(
                ctx,
                "oxidite-ico-search",
                48,
                include_bytes!("../icons/ico-search.rgba"),
            ),
            pane_max: load_rgba_tex(
                ctx,
                "oxidite-ico-pane-max",
                32,
                include_bytes!("../icons/ico-pane-max.rgba"),
            ),
            pane_min: load_rgba_tex(
                ctx,
                "oxidite-ico-pane-min",
                32,
                include_bytes!("../icons/ico-pane-min.rgba"),
            ),
            vscode: load_rgba_tex(
                ctx,
                "oxidite-logo-vscode",
                128,
                include_bytes!("../icons/logo-vscode.rgba"),
            ),
            neovim: load_rgba_tex(
                ctx,
                "oxidite-logo-neovim",
                128,
                include_bytes!("../icons/logo-neovim.rgba"),
            ),
            opencode: load_rgba_tex(
                ctx,
                "oxidite-logo-opencode",
                128,
                include_bytes!("../icons/logo-opencode.rgba"),
            ),
            github: load_rgba_tex(
                ctx,
                "oxidite-logo-github",
                128,
                include_bytes!("../icons/logo-github.rgba"),
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconName {
    Check,
    RailWorkspaces,
    RailFiles,
    RailDevices,
    SidebarLeft,
    GitDiff,
    Expand,
    Devices,
    Folder,
    Branch,
    File,
    Prompt,
    Cmd,
    Refresh,
    ChevronUp,
    ChevronDown,
    ChevronRight,
    Close,
    ResizeDiag,
    Mic,
    Settings,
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

/// The three left rail icons, drawn from the geometry of their 512 unit source artwork.
#[derive(Clone, Copy)]
enum RailArt {
    Workspaces,
    Files,
    Devices,
}

/// A stroke that covers a whole number of device pixels and never fades below 1.25 points.
fn crisp_width(points: f32, pixels_per_point: f32) -> f32 {
    (points.max(1.25) * pixels_per_point).round().max(1.0) / pixels_per_point
}

impl RailArt {
    fn of(kind: IconName) -> Option<Self> {
        match kind {
            IconName::RailWorkspaces => Some(Self::Workspaces),
            IconName::RailFiles => Some(Self::Files),
            IconName::RailDevices => Some(Self::Devices),
            _ => None,
        }
    }

    fn paint(self, painter: &Painter, rect: Rect, color: Color32) {
        let ppp = painter.ctx().pixels_per_point();
        // The part of the artwork the glyph occupies: its center and longest side.
        let (center, side, stroke_units) = match self {
            Self::Workspaces => (Pos2::new(256.0, 256.0), 320.0, 16.0),
            Self::Files => (Pos2::new(264.0, 256.0), 432.0, 32.0),
            Self::Devices => (Pos2::new(256.0, 267.0), 458.0, 32.0),
        };
        let unit = rect.width() / side;
        let width = crisp_width(stroke_units * unit, ppp);
        let stroke = Stroke::new(width, color);
        // Odd pixel widths are centered on a pixel, even ones on a pixel edge.
        let odd = (width * ppp).round() as i32 % 2 == 1;
        let shift = if odd { 0.5 } else { 0.0 };
        let align = |v: f32| ((v * ppp - shift).round() + shift) / ppp;
        let at = |x: f32, y: f32| {
            Pos2::new(
                align(rect.center().x + (x - center.x) * unit),
                align(rect.center().y + (y - center.y) * unit),
            )
        };
        let outline = |x0: f32, y0: f32, x1: f32, y1: f32, radius: f32| {
            painter.rect_stroke(
                Rect::from_min_max(at(x0, y0), at(x1, y1)),
                CornerRadius::same((radius * unit).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
        };
        let fill = |points: &[(f32, f32)]| {
            painter.add(Shape::convex_polygon(
                points.iter().map(|&(x, y)| at(x, y)).collect(),
                color,
                Stroke::NONE,
            ));
        };
        match self {
            Self::Workspaces => {
                outline(104.0, 104.0, 232.0, 280.0, 16.0);
                outline(272.0, 104.0, 400.0, 200.0, 16.0);
                outline(104.0, 312.0, 232.0, 408.0, 16.0);
                outline(272.0, 232.0, 400.0, 408.0, 16.0);
            }
            Self::Files => {
                // Front folder: tab and body, each convex.
                fill(&[(48.0, 144.0), (185.0, 144.0), (245.0, 194.0), (48.0, 194.0)]);
                fill(&[(48.0, 192.0), (416.0, 192.0), (416.0, 432.0), (48.0, 432.0)]);
                painter.add(Shape::line(
                    [
                        (128.0, 144.0),
                        (128.0, 96.0),
                        (235.0, 96.0),
                        (308.0, 144.0),
                        (464.0, 144.0),
                        (464.0, 352.0),
                        (416.0, 352.0),
                    ]
                    .map(|(x, y)| at(x, y))
                    .to_vec(),
                    stroke,
                ));
            }
            Self::Devices => {
                outline(43.0, 86.0, 469.0, 384.0, 43.0);
                fill(&[
                    (212.0, 384.0),
                    (300.0, 384.0),
                    (320.0, 440.0),
                    (192.0, 440.0),
                ]);
                painter.line_segment([at(149.0, 448.0), at(363.0, 448.0)], stroke);
            }
        }
    }
}

/// Paints any vector icon cleanly inside `rect`.
pub fn draw_icon(painter: &Painter, rect: Rect, kind: IconName, color: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    let rect = crate::icon_render::snap(rect, ppp);
    if let Some(art) = RailArt::of(kind) {
        art.paint(painter, rect, color);
        return;
    }
    let scale = (rect.width().min(rect.height()) / 16.0).max(0.75);
    let sw = 1.5 * scale;
    let stroke = Stroke::new(sw, color);
    let p16 = |x: f32, y: f32| pt(rect, 16.0, x, y);
    let p24 = |x: f32, y: f32| pt(rect, 24.0, x, y);
    let r16 = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_max(p16(x, y), p16(x + w, y + h));

    match kind {
        IconName::RailWorkspaces | IconName::RailFiles | IconName::RailDevices => {}
        IconName::Check => {
            painter.add(Shape::line(
                vec![p16(3.0, 8.5), p16(6.5, 12.0), p16(13.0, 4.5)],
                stroke,
            ));
        }
        IconName::Mic => {
            painter.rect_stroke(
                r16(6.0, 2.0, 4.0, 7.5),
                CornerRadius::same((2.0 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.line(
                vec![
                    p16(3.8, 7.5),
                    p16(4.8, 10.5),
                    p16(8.0, 11.8),
                    p16(11.2, 10.5),
                    p16(12.2, 7.5),
                ],
                stroke,
            );
            painter.line_segment([p16(8.0, 11.8), p16(8.0, 14.0)], stroke);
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
        IconName::Expand => {
            // Pixel-snapped opposing diagonal arrows + crisp arrowheads for any DPI/zoom.
            let cw = crisp_width(1.65 * scale, ppp);
            let st = Stroke::new(cw, color);
            let odd = (cw * ppp).round() as i32 % 2 == 1;
            let shift = if odd { 0.5 } else { 0.0 };
            let snap_pt = |x: f32, y: f32| {
                let pt_raw = p16(x, y);
                Pos2::new(
                    ((pt_raw.x * ppp - shift).round() + shift) / ppp,
                    ((pt_raw.y * ppp - shift).round() + shift) / ppp,
                )
            };
            let tr = snap_pt(13.25, 2.75);
            let bl = snap_pt(2.75, 13.25);
            painter.add(Shape::line(
                vec![snap_pt(9.0, 2.75), tr, snap_pt(13.25, 7.0)],
                st,
            ));
            painter.line_segment([tr, snap_pt(8.75, 7.25)], st);
            painter.add(Shape::line(
                vec![snap_pt(7.0, 13.25), bl, snap_pt(2.75, 9.0)],
                st,
            ));
            painter.line_segment([bl, snap_pt(7.25, 8.75)], st);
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
        IconName::Cmd => {
            painter.rect_stroke(
                r16(1.8, 2.8, 12.4, 10.4),
                CornerRadius::same((2.0 * scale).round() as u8),
                stroke,
                egui::StrokeKind::Middle,
            );
            painter.add(Shape::line(
                vec![p16(4.2, 5.5), p16(7.2, 8.0), p16(4.2, 10.5)],
                stroke,
            ));
            painter.line_segment([p16(8.4, 10.5), p16(11.6, 10.5)], stroke);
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
        IconName::ChevronUp => {
            painter.add(Shape::line(
                vec![p16(4.0, 10.0), p16(8.0, 6.0), p16(12.0, 10.0)],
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
        IconName::Settings => {
            // Crisp vector 8-tooth cog + hub ring snapped to device pixels.
            let cw = crisp_width(1.55 * scale, ppp);
            let st = Stroke::new(cw, color);
            let r_outer = rect.width().min(rect.height()) * 0.305;
            let r_tip = rect.width().min(rect.height()) * 0.435;
            let r_hub = rect.width().min(rect.height()) * 0.135;
            let c = Pos2::new(
                (rect.center().x * ppp).round() / ppp,
                (rect.center().y * ppp).round() / ppp,
            );
            painter.circle_stroke(c, r_outer, st);
            painter.circle_stroke(c, r_hub, st);
            let tooth_st = Stroke::new(crisp_width(2.05 * scale, ppp), color);
            for i in 0..8 {
                let angle = (i as f32) * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = angle.sin_cos();
                let inner = Pos2::new(c.x + cos * r_outer, c.y + sin * r_outer);
                let outer = Pos2::new(c.x + cos * r_tip, c.y + sin * r_tip);
                painter.line_segment([inner, outer], tooth_st);
            }
        }
    }
}

/// Flat icon button.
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
    crate::icon_render::paint(ui.painter(), icon_rect, tex.id(), tint);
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

/// Square rounded-border `+` button.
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

/// Draws a pre-rendered texture icon centered inside `rect` with full UV range.
pub fn draw_tex_icon(painter: &Painter, rect: Rect, tex: &TextureHandle, tint: Color32) {
    crate::icon_render::paint(painter, rect, tex.id(), tint);
}

fn draw_agent_monogram(painter: &Painter, rect: Rect, letter: &str, tint: Color32, fg: Color32) {
    let r = rect.shrink(1.0);
    painter.rect_filled(r, CornerRadius::same(4), tint.gamma_multiply(0.18));
    painter.rect_stroke(
        r,
        CornerRadius::same(4),
        Stroke::new(1.0_f32, tint),
        egui::StrokeKind::Inside,
    );
    painter.text(
        r.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        egui::FontId::monospace(9.5),
        fg,
    );
}

/// Paints a crisp agent or shell logo texture inside `rect` (falling back to vector icons for
/// generic local shells and SSH sessions).
pub fn draw_agent_badge(
    painter: &Painter,
    rect: Rect,
    atlas: &IconAtlas,
    agent_id: Option<&str>,
    shell_kind: Option<&str>,
    is_ssh: bool,
    palette: &UiPalette,
) {
    let key = agent_id.unwrap_or("").to_ascii_lowercase();
    let fg = palette.fg32();

    if key.contains("claude") {
        draw_tex_icon(painter, rect, &atlas.claude, Color32::WHITE);
        return;
    }
    if key.contains("codex") || key.contains("openai") {
        draw_tex_icon(painter, rect, &atlas.codex, fg);
        return;
    }
    if key.contains("antigravity") || key.contains("agy") || key.contains("gemini") {
        draw_tex_icon(painter, rect, &atlas.antigravity, Color32::WHITE);
        return;
    }
    if key.contains("devin") {
        draw_tex_icon(painter, rect, &atlas.devin, fg);
        return;
    }
    if key.contains("cursor") {
        draw_tex_icon(painter, rect, &atlas.cursor, Color32::WHITE);
        return;
    }
    if key.contains("opencode") {
        draw_tex_icon(painter, rect, &atlas.opencode, Color32::WHITE);
        return;
    }
    if key.contains("hermes") {
        draw_agent_monogram(painter, rect, "H", Color32::from_rgb(245, 158, 11), fg);
        return;
    }
    if key.contains("aider") {
        draw_agent_monogram(painter, rect, "A", Color32::from_rgb(34, 197, 94), fg);
        return;
    }
    if key.contains("cline") {
        draw_agent_monogram(painter, rect, "C", Color32::from_rgb(56, 189, 248), fg);
        return;
    }
    if key.contains("goose") {
        draw_agent_monogram(painter, rect, "G", Color32::from_rgb(168, 85, 247), fg);
        return;
    }
    if key.contains("amp") {
        draw_agent_monogram(painter, rect, "M", Color32::from_rgb(244, 63, 94), fg);
        return;
    }
    if key.contains("qwen") {
        draw_agent_monogram(painter, rect, "Q", Color32::from_rgb(99, 102, 241), fg);
        return;
    }
    if let Some(ch) = agent_id
        .and_then(|raw| raw.trim().chars().find(char::is_ascii_alphanumeric))
        .map(|c| c.to_ascii_uppercase())
    {
        draw_agent_monogram(painter, rect, &ch.to_string(), palette.acc32(), fg);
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
    if let Some(sk) = shell_kind {
        match sk.to_ascii_lowercase().as_str() {
            "powershell" => {
                draw_tex_icon(painter, rect, &atlas.powershell, Color32::WHITE);
                return;
            }
            "bash" | "git-bash" | "msys2" | "cygwin" => {
                draw_tex_icon(painter, rect, &atlas.shell_bash, Color32::WHITE);
                return;
            }
            "ubuntu" => {
                draw_tex_icon(painter, rect, &atlas.shell_ubuntu, Color32::WHITE);
                return;
            }
            "fedora" => {
                draw_tex_icon(painter, rect, &atlas.shell_fedora, Color32::WHITE);
                return;
            }
            "debian" => {
                draw_tex_icon(painter, rect, &atlas.shell_debian, Color32::WHITE);
                return;
            }
            "kali" => {
                draw_tex_icon(painter, rect, &atlas.shell_kali, Color32::WHITE);
                return;
            }
            "arch" => {
                draw_tex_icon(painter, rect, &atlas.shell_arch, Color32::WHITE);
                return;
            }
            "azure" => {
                draw_agent_monogram(painter, rect, "Az", Color32::from_rgb(0, 120, 212), fg);
                return;
            }
            "gcloud" => {
                draw_agent_monogram(painter, rect, "Gc", Color32::from_rgb(66, 133, 244), fg);
                return;
            }
            "cmd" => {
                draw_icon(painter, rect.shrink(0.5), IconName::Cmd, palette.fg32());
                return;
            }
            "zsh" | "fish" | "sh" | "wsl" | "nu" | "elvish" | "dash" | "ksh" | "tcsh" => {
                draw_icon(painter, rect.shrink(0.5), IconName::Prompt, palette.acc32());
                return;
            }
            _ => {}
        }
    }

    draw_icon(
        painter,
        rect.shrink(1.0),
        IconName::Prompt,
        palette.mute32(),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_cover_whole_pixels_at_every_scale() {
        for ppp in [1.0, 1.25, 1.5, 2.0, 3.0] {
            let pixels = crisp_width(0.5, ppp) * ppp;
            assert!(pixels >= 1.0 && (pixels - pixels.round()).abs() < 1e-3);
        }
    }
}
