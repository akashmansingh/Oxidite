//! Pure-Rust headless `egui` tessellation -> RGBA software rasterizer and golden screenshot scenes.
//!
//! Used both by `cargo test -p oxidite-app` pixel-invariant assertions and by
//! `oxidite --dump-visual-snapshots <dir>` across Windows and Linux CI runners without requiring
//! a GPU, display server, or Xvfb.

use crate::blocks::{BlockMeta, CommandBlockList};
use crate::composer::{ComposerContext, ComposerEvent, ComposerState};
use crate::core_state::ActivityItem;
use crate::core_state::TabMeta;
use crate::design_system;
use crate::diff_pane::{self, FileViewMode, FileViewerState};
use crate::git_dock::{GitDockEvent, GitDockState};
use crate::icons::{self, IconAtlas};
use crate::keybinding_editor::Recorder;
use crate::keymap::AppAction;
use crate::overlays::{self, StatusBarModel};
use crate::settings_view::{SettingsSection, SettingsViewState};
use crate::smart_tabs;
use crate::split_tree::{PaneId, SplitAxis, SplitNode};
use crate::terminal_view::TerminalCanvas;
use crate::theme_sync::{self, DesktopPrefs};
use crate::top_ribbon::TabAlert;
use crate::top_ribbon::{self, TabChipModel, TopRibbonModel};
use crate::web_themes::{self, UiPalette};
use eframe::egui::{
    self, Align, Color32, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, TextureHandle, Vec2,
};
use image::{ImageBuffer, Rgba, RgbaImage};
use oxidite_client::{
    CompletionItem, FsReadResponse, GitBranchesResponse, GitChangesResponse, GitCommitSummary,
    GitFileChange, LinkState, ProjectReport, ShellProfileInfo,
};
use oxidite_vt::terminal::{Progress, ProgressKind};
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

pub const SNAPSHOT_WIDTH: u32 = 1280;
pub const SNAPSHOT_HEIGHT: u32 = 800;
const SNAPSHOT_ZOOM: f32 = 0.70;

pub const SNAPSHOT_FILES: &[&str] = &[
    "01_empty_stage_onyx.png",
    "02_workspace_blocks_composer.png",
    "03_autocomplete_popup_multiline.png",
    "04_markdown_tables_and_image.png",
    "05_split_panes.png",
    "06_light_theme_solarized.png",
    "07_shell_profile_menu.png",
    "08_settings_appearance.png",
    "09_settings_shortcuts.png",
    "10_smart_tabs.png",
    "11_file_editor.png",
    "12_agent_find_github_issues.png",
    "13_new_session_profiles.png",
    "14_block_context_menu.png",
];

#[derive(Clone)]
struct SoftwareTexture {
    width: usize,
    height: usize,
    /// Premultiplied sRGBA `[r, g, b, a]` texels matching `epaint::Color32`.
    pixels: Vec<[u8; 4]>,
}

impl SoftwareTexture {
    fn sample_bilinear(&self, uv: Pos2) -> [f32; 4] {
        if self.width == 0 || self.height == 0 || self.pixels.is_empty() {
            return [1.0, 1.0, 1.0, 1.0];
        }
        let u = uv.x.clamp(0.0, 1.0);
        let v = uv.y.clamp(0.0, 1.0);
        let fx = (u * self.width as f32 - 0.5).clamp(0.0, (self.width - 1) as f32);
        let fy = (v * self.height as f32 - 0.5).clamp(0.0, (self.height - 1) as f32);
        let x0 = fx.floor() as usize;
        let y0 = fy.floor() as usize;
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let p00 = self.pixels[y0 * self.width + x0];
        let p10 = self.pixels[y0 * self.width + x1];
        let p01 = self.pixels[y1 * self.width + x0];
        let p11 = self.pixels[y1 * self.width + x1];

        let mut out = [0.0_f32; 4];
        for c in 0..4 {
            let a = f32::from(p00[c]) * (1.0 - tx) + f32::from(p10[c]) * tx;
            let b = f32::from(p01[c]) * (1.0 - tx) + f32::from(p11[c]) * tx;
            out[c] = (a * (1.0 - ty) + b * ty) / 255.0;
        }
        out
    }
}

struct SoftwareRenderer {
    textures: HashMap<egui::TextureId, SoftwareTexture>,
}

impl SoftwareRenderer {
    fn new() -> Self {
        Self {
            textures: HashMap::new(),
        }
    }

    fn apply_textures_delta(&mut self, delta: &egui::TexturesDelta) {
        for (id, img_delta) in &delta.set {
            let (w, h, src_pixels) = match &img_delta.image {
                egui::ImageData::Color(c) => (
                    c.size[0],
                    c.size[1],
                    c.pixels.iter().map(|px| px.to_array()).collect::<Vec<_>>(),
                ),
                egui::ImageData::Font(f) => (
                    f.size[0],
                    f.size[1],
                    f.srgba_pixels(None)
                        .map(|px| px.to_array())
                        .collect::<Vec<_>>(),
                ),
            };
            if let Some([ox, oy]) = img_delta.pos {
                if let Some(existing) = self.textures.get_mut(id) {
                    for row in 0..h {
                        let dy = oy + row;
                        if dy >= existing.height {
                            continue;
                        }
                        for col in 0..w {
                            let dx = ox + col;
                            if dx < existing.width {
                                existing.pixels[dy * existing.width + dx] =
                                    src_pixels[row * w + col];
                            }
                        }
                    }
                }
            } else {
                self.textures.insert(
                    *id,
                    SoftwareTexture {
                        width: w,
                        height: h,
                        pixels: src_pixels,
                    },
                );
            }
        }
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    fn rasterize(&self, clipped: &[egui::ClippedPrimitive], ppp: f32, clear: Color32) -> RgbaImage {
        let width = SNAPSHOT_WIDTH as usize;
        let height = SNAPSHOT_HEIGHT as usize;
        let bg = clear.to_array();
        let mut fb = vec![
            [
                f32::from(bg[0]) / 255.0,
                f32::from(bg[1]) / 255.0,
                f32::from(bg[2]) / 255.0,
                1.0_f32,
            ];
            width * height
        ];

        for cp in clipped {
            let egui::epaint::Primitive::Mesh(mesh) = &cp.primitive else {
                continue;
            };
            let min_x = (cp.clip_rect.left() * ppp).floor().max(0.0) as usize;
            let min_y = (cp.clip_rect.top() * ppp).floor().max(0.0) as usize;
            let max_x = (cp.clip_rect.right() * ppp).ceil().min(width as f32) as usize;
            let max_y = (cp.clip_rect.bottom() * ppp).ceil().min(height as f32) as usize;
            if min_x >= max_x || min_y >= max_y {
                continue;
            }
            let tex = self.textures.get(&mesh.texture_id);

            for tri in mesh.indices.as_chunks::<3>().0 {
                let v0 = &mesh.vertices[tri[0] as usize];
                let mut v1 = &mesh.vertices[tri[1] as usize];
                let mut v2 = &mesh.vertices[tri[2] as usize];
                let p0 = Pos2::new(v0.pos.x * ppp, v0.pos.y * ppp);
                let mut p1 = Pos2::new(v1.pos.x * ppp, v1.pos.y * ppp);
                let mut p2 = Pos2::new(v2.pos.x * ppp, v2.pos.y * ppp);

                let mut area = edge_fn(p0, p1, p2);
                if area.abs() < 1e-6 {
                    continue;
                }
                if area < 0.0 {
                    std::mem::swap(&mut v1, &mut v2);
                    std::mem::swap(&mut p1, &mut p2);
                    area = -area;
                }
                let inv_area = 1.0 / area;

                let bx0 = (p0.x.min(p1.x).min(p2.x).floor() as isize).max(min_x as isize) as usize;
                let by0 = (p0.y.min(p1.y).min(p2.y).floor() as isize).max(min_y as isize) as usize;
                let bx1 = (p0.x.max(p1.x).max(p2.x).ceil() as usize).min(max_x);
                let by1 = (p0.y.max(p1.y).max(p2.y).ceil() as usize).min(max_y);
                if bx0 >= bx1 || by0 >= by1 {
                    continue;
                }

                let c0 = v0.color.to_array();
                let c1 = v1.color.to_array();
                let c2 = v2.color.to_array();

                for py in by0..by1 {
                    let cy = py as f32 + 0.5;
                    for px in bx0..bx1 {
                        let pt = Pos2::new(px as f32 + 0.5, cy);
                        let e0 = edge_fn(p1, p2, pt);
                        let e1 = edge_fn(p2, p0, pt);
                        let e2 = edge_fn(p0, p1, pt);
                        if !inside_edge(e0, p1, p2)
                            || !inside_edge(e1, p2, p0)
                            || !inside_edge(e2, p0, p1)
                        {
                            continue;
                        }
                        let w0 = e0 * inv_area;
                        let w1 = e1 * inv_area;
                        let w2 = (e2 * inv_area).max(0.0);

                        let vr =
                            (w0 * f32::from(c0[0]) + w1 * f32::from(c1[0]) + w2 * f32::from(c2[0]))
                                / 255.0;
                        let vg =
                            (w0 * f32::from(c0[1]) + w1 * f32::from(c1[1]) + w2 * f32::from(c2[1]))
                                / 255.0;
                        let vb =
                            (w0 * f32::from(c0[2]) + w1 * f32::from(c1[2]) + w2 * f32::from(c2[2]))
                                / 255.0;
                        let va =
                            (w0 * f32::from(c0[3]) + w1 * f32::from(c1[3]) + w2 * f32::from(c2[3]))
                                / 255.0;

                        let uv = Pos2::new(
                            w0 * v0.uv.x + w1 * v1.uv.x + w2 * v2.uv.x,
                            w0 * v0.uv.y + w1 * v1.uv.y + w2 * v2.uv.y,
                        );
                        let ts = tex.map_or([1.0, 1.0, 1.0, 1.0], |t| t.sample_bilinear(uv));

                        let sr = ts[0] * vr;
                        let sg = ts[1] * vg;
                        let sb = ts[2] * vb;
                        let sa = (ts[3] * va).clamp(0.0, 1.0);
                        let inv_sa = 1.0 - sa;

                        let dst = &mut fb[py * width + px];
                        dst[0] = (sr + dst[0] * inv_sa).clamp(0.0, 1.0);
                        dst[1] = (sg + dst[1] * inv_sa).clamp(0.0, 1.0);
                        dst[2] = (sb + dst[2] * inv_sa).clamp(0.0, 1.0);
                    }
                }
            }
        }

        let mut img: RgbaImage = ImageBuffer::new(SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT);
        for (i, px) in img.pixels_mut().enumerate() {
            let c = fb[i];
            *px = Rgba([
                (c[0] * 255.0).round().clamp(0.0, 255.0) as u8,
                (c[1] * 255.0).round().clamp(0.0, 255.0) as u8,
                (c[2] * 255.0).round().clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
        img
    }
}

#[inline]
fn edge_fn(a: Pos2, b: Pos2, c: Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

#[inline]
fn inside_edge(e: f32, a: Pos2, b: Pos2) -> bool {
    e > 0.0 || (e == 0.0 && ((a.y == b.y && a.x > b.x) || a.y < b.y))
}

struct Assets {
    dot_grid_tex: TextureHandle,
    setting_tex: TextureHandle,
    logo_tex: TextureHandle,
    icon_atlas: IconAtlas,
}

impl Assets {
    fn load(ctx: &egui::Context) -> Self {
        let setting_rgba = include_bytes!("../icons/setting-32.rgba");
        let setting_img = egui::ColorImage::from_rgba_unmultiplied([32, 32], setting_rgba);
        let setting_tex = ctx.load_texture(
            "oxidite-setting-icon",
            setting_img,
            egui::TextureOptions::LINEAR,
        );
        Self {
            dot_grid_tex: design_system::create_dot_grid_texture(ctx),
            setting_tex,
            logo_tex: ctx.load_texture(
                "oxidite-brand-logo",
                egui::ColorImage::from_rgba_unmultiplied(
                    [64, 64],
                    include_bytes!("../icons/icon-64.rgba"),
                ),
                egui::TextureOptions::LINEAR,
            ),
            icon_atlas: IconAtlas::load(ctx),
        }
    }
}

fn render_headless_ui(
    palette: &UiPalette,
    mut build_ui: impl FnMut(&egui::Context, &Assets),
) -> RgbaImage {
    let ctx = egui::Context::default();
    theme_sync::install_fonts(&ctx);
    ctx.set_zoom_factor(SNAPSHOT_ZOOM);
    theme_sync::apply_web_palette_visuals(&ctx, palette);
    let assets = Assets::load(&ctx);
    let mut renderer = SoftwareRenderer::new();

    let logical_w = SNAPSHOT_WIDTH as f32 / SNAPSHOT_ZOOM;
    let logical_h = SNAPSHOT_HEIGHT as f32 / SNAPSHOT_ZOOM;
    let mut last_clipped = Vec::new();
    let mut last_ppp = SNAPSHOT_ZOOM;

    for pass in 0..2 {
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(logical_w, logical_h),
            )),
            viewports: std::iter::once((
                egui::ViewportId::ROOT,
                egui::ViewportInfo {
                    native_pixels_per_point: Some(1.0),
                    focused: Some(true),
                    ..Default::default()
                },
            ))
            .collect(),
            time: Some(f64::from(pass) * 0.05),
            ..Default::default()
        };
        let output = ctx.run(raw_input, |ctx| {
            build_ui(ctx, &assets);
        });
        renderer.apply_textures_delta(&output.textures_delta);
        last_ppp = output.pixels_per_point;
        last_clipped = ctx.tessellate(output.shapes, output.pixels_per_point);
    }

    renderer.rasterize(&last_clipped, last_ppp, palette.bg32())
}

fn sample_project_report() -> ProjectReport {
    ProjectReport {
        wordmark: "OXIDITE".to_string(),
        name: "Oxidite".to_string(),
        path: "/home/akash/Projects/Oxidite".to_string(),
        git_branch: Some("feat/native-desktop-app".to_string()),
        language: Some("Rust".to_string()),
        languages: vec![
            "Rust".to_string(),
            "TypeScript".to_string(),
            "CSS".to_string(),
            "Python".to_string(),
        ],
        frameworks: vec!["egui".to_string(), "Axum".to_string(), "Tokio".to_string()],
        databases: vec!["PostgreSQL".to_string(), "SQLite".to_string()],
        pkg_manager: Some("cargo".to_string()),
        prod_deps: Some(84),
        dev_deps: Some(14),
        files: 342,
        directories: 66,
        truncated: false,
        scan_time_ms: 19,
    }
}

fn sample_activity_log() -> VecDeque<ActivityItem> {
    let mut q = VecDeque::new();
    q.push_back(ActivityItem {
        session_id: Some("s1".to_string()),
        title: "Oxidite".to_string(),
        detail: "Running · zsh".to_string(),
        state_kind: "Running".to_string(),
    });
    q.push_back(ActivityItem {
        session_id: Some("s2".to_string()),
        title: "prod-web-01".to_string(),
        detail: "Reconnecting (#1)".to_string(),
        state_kind: "Reconnecting".to_string(),
    });
    q
}

fn populate_sample_git_dock() -> GitDockState {
    let mut github = crate::github_panel::GithubPanel::default();
    github.set_sample_overview(
        "s1",
        oxidite_client::rest::GithubOverview {
            available: true,
            message: String::new(),
            branch: Some("feat/native-desktop-app".to_string()),
            repo_url: Some("https://github.com/akashmansingh/Oxidite".to_string()),
            create_pr_url: Some(
                "https://github.com/akashmansingh/Oxidite/compare/feat/native-desktop-app?expand=1"
                    .to_string(),
            ),
            pull_request: Some(oxidite_client::rest::GithubItem {
                number: 894,
                title: "Add native desktop editor, GitHub issues drawer & agent bar".to_string(),
                url: "https://github.com/akashmansingh/Oxidite/pull/894".to_string(),
                state: "OPEN".to_string(),
                labels: Vec::new(),
                author: None,
                updated_at: "2026-12-28T05:00:00Z".to_string(),
                body: String::new(),
            }),
            issues: vec![
                oxidite_client::rest::GithubItem {
                    number: 35,
                    title: "scripts/e2e/run.sh can test against an occupied port".to_string(),
                    url: "https://github.com/akashmansingh/Oxidite/issues/35".to_string(),
                    state: "OPEN".to_string(),
                    labels: vec![
                        oxidite_client::rest::GithubLabel {
                            name: "bug".to_string(),
                            color: "d73a4a".to_string(),
                            description: "Something isn't working".to_string(),
                        },
                        oxidite_client::rest::GithubLabel {
                            name: "area/ci".to_string(),
                            color: "0e8a16".to_string(),
                            description: String::new(),
                        },
                    ],
                    author: Some(oxidite_client::rest::GithubAuthor {
                        login: "akashmansingh".to_string(),
                        name: String::new(),
                    }),
                    updated_at: "2026-12-25T11:42:16Z".to_string(),
                    body: "Check child process liveness alongside /health readiness.".to_string(),
                },
                oxidite_client::rest::GithubItem {
                    number: 34,
                    title: "Valid POSIX filenames containing ':' are rejected by file endpoints"
                        .to_string(),
                    url: "https://github.com/akashmansingh/Oxidite/issues/34".to_string(),
                    state: "OPEN".to_string(),
                    labels: vec![oxidite_client::rest::GithubLabel {
                        name: "security".to_string(),
                        color: "fbca04".to_string(),
                        description: String::new(),
                    }],
                    author: Some(oxidite_client::rest::GithubAuthor {
                        login: "akashmansingh".to_string(),
                        name: String::new(),
                    }),
                    updated_at: "2026-12-25T11:40:00Z".to_string(),
                    body: "Only apply ADS colons filter on Windows.".to_string(),
                },
            ],
        },
    );
    GitDockState {
        github,
        changes: GitChangesResponse {
            is_repo: true,
            folder: Some("/home/akash/Projects/Oxidite".to_string()),
            branch: "feat/native-desktop-app".to_string(),
            ahead: 2,
            behind: 0,
            files: vec![
                GitFileChange {
                    path: "crates/oxidite-app/src/design_system.rs".to_string(),
                    add: 96,
                    del: 0,
                    staged: true,
                },
                GitFileChange {
                    path: "crates/oxidite-app/src/visual_verify.rs".to_string(),
                    add: 410,
                    del: 0,
                    staged: false,
                },
                GitFileChange {
                    path: "crates/oxidite-app/src/app.rs".to_string(),
                    add: 34,
                    del: 112,
                    staged: false,
                },
            ],
        },
        branches: GitBranchesResponse {
            is_repo: true,
            current: "feat/native-desktop-app".to_string(),
            branches: vec!["feat/native-desktop-app".to_string(), "main".to_string()],
        },
        history: vec![
            GitCommitSummary {
                hash: "43fcc4b".to_string(),
                subject:
                    "refactor(core): separate pure WorkspaceCore state and mode policies from UI"
                        .to_string(),
            },
            GitCommitSummary {
                hash: "b628dae".to_string(),
                subject:
                    "refactor(ui): port top_ribbon and overlays into standalone view-model modules"
                        .to_string(),
            },
        ],
        ..Default::default()
    }
}

fn sample_blocks_and_canvas() -> (CommandBlockList, TerminalCanvas) {
    let mut canvas = TerminalCanvas::new(100, 32);
    let mut blocks = CommandBlockList::default();
    let meta = BlockMeta {
        folder: Some("~/Projects/Oxidite".to_string()),
        branch: Some("feat/native-desktop-app".to_string()),
        files: 3,
        add: 540,
        del: 112,
    };
    blocks.start_command("git status --short".to_string(), meta.clone(), &canvas);
    canvas.feed_bytes(
        b"\x1b[32mA \x1b[0m crates/oxidite-app/src/design_system.rs\r\n\x1b[33mM \x1b[0m crates/oxidite-app/src/app.rs\r\n",
    );
    blocks.sync_from_terminal(&canvas);
    blocks.start_command("cargo test -p oxidite-app".to_string(), meta, &canvas);
    canvas.feed_bytes(b"\x1b[1;32mtest result:\x1b[0m ok. 31 passed; 0 failed; 0 ignored\r\n");
    blocks.sync_from_terminal(&canvas);
    (blocks, canvas)
}

fn draw_sample_left_sidebar(
    ctx: &egui::Context,
    p: &UiPalette,
    activity_log: &VecDeque<ActivityItem>,
    atlas: &crate::icons::IconAtlas,
) {
    egui::SidePanel::left("oxidite-side")
        .resizable(false)
        .exact_width(240.0)
        .frame(design_system::panel_frame(p.bg32()))
        .show(ctx, |ui| {
            let sr = ui.max_rect();
            design_system::hairline_v(ui.painter(), sr.right(), sr.top(), sr.bottom(), p);
            let avail_h = ui.available_height();
            let act_reserve = (avail_h * 0.36).clamp(108.0, 175.0);
            let body_h = (avail_h - act_reserve).max(96.0);
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), body_h),
                Layout::top_down(Align::LEFT),
                |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let (hr, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
                    ui.painter().rect_filled(hr, 0, p.bg2_32());
                    design_system::hairline_h(ui.painter(), hr, hr.bottom(), p);
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(hr.shrink2(Vec2::new(8.0, 0.0))),
                        |ui| {
                            ui.horizontal_centered(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let _ = icons::texture_icon_button(
                                    ui,
                                    &atlas.rail_workspaces,
                                    icons::TextureIconStyle {
                                        btn_size: Vec2::splat(26.0),
                                        icon_px: 17.0,
                                        pressed: true,
                                        tint_fg: true,
                                    },
                                    p,
                                    "Workspaces",
                                );
                                let _ = icons::texture_icon_button(
                                    ui,
                                    &atlas.rail_files,
                                    icons::TextureIconStyle {
                                        btn_size: Vec2::splat(26.0),
                                        icon_px: 17.0,
                                        pressed: false,
                                        tint_fg: true,
                                    },
                                    p,
                                    "Files / Worktree",
                                );
                                let _ = icons::texture_icon_button(
                                    ui,
                                    &atlas.rail_devices,
                                    icons::TextureIconStyle {
                                        btn_size: Vec2::splat(26.0),
                                        icon_px: 17.0,
                                        pressed: false,
                                        tint_fg: true,
                                    },
                                    p,
                                    "Machines & paired devices",
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let _ = icons::bordered_plus_button(
                                        ui,
                                        icons::BoxedPlusStyle {
                                            size: Vec2::splat(26.0),
                                            fill: Color32::TRANSPARENT,
                                            border: p.mute32(),
                                            pressed: false,
                                        },
                                        p,
                                        "New session",
                                    );
                                });
                            });
                        },
                    );
                    Frame::new()
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Oxidite (local · zsh)")
                                    .strong()
                                    .size(12.5)
                                    .color(p.fg32()),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("~/Projects/Oxidite")
                                    .monospace()
                                    .size(11.0)
                                    .color(p.mute32()),
                            );
                        });
                },
            );
            let _ = overlays::show_activity_sidebar(ui, p, activity_log);
        });
}

fn encode_test_png_banner() -> Vec<u8> {
    let mut img: RgbaImage = ImageBuffer::new(160, 64);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let accent = if (x + y) % 16 < 8 {
            Rgba([0x28, 0xc8, 0x80, 0xff])
        } else {
            Rgba([0x3b, 0x82, 0xf6, 0xff])
        };
        *px = accent;
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png)
        .expect("encode test PNG");
    buf.into_inner()
}

fn sample_shell_profiles() -> Vec<ShellProfileInfo> {
    vec![
        ShellProfileInfo {
            id: "pwsh".into(),
            label: "PowerShell".into(),
            kind: "powershell".into(),
            shortcut: Some("Ctrl+Alt+1".into()),
            is_default: true,
        },
        ShellProfileInfo {
            id: "cmd".into(),
            label: "Command Prompt".into(),
            kind: "cmd".into(),
            shortcut: Some("Ctrl+Alt+2".into()),
            is_default: false,
        },
        ShellProfileInfo {
            id: "git-bash".into(),
            label: "Git Bash".into(),
            kind: "bash".into(),
            shortcut: Some("Ctrl+Alt+3".into()),
            is_default: false,
        },
        ShellProfileInfo {
            id: "vs-cmd:VisualStudio/17.0".into(),
            label: "Developer Command Prompt for VS 2022".into(),
            kind: "cmd".into(),
            shortcut: Some("Ctrl+Alt+4".into()),
            is_default: false,
        },
        ShellProfileInfo {
            id: "vs-ps:VisualStudio/17.0".into(),
            label: "Developer PowerShell for VS 2022".into(),
            kind: "powershell".into(),
            shortcut: Some("Ctrl+Alt+5".into()),
            is_default: false,
        },
        ShellProfileInfo {
            id: "azure-cli".into(),
            label: "Azure CLI (az)".into(),
            kind: "azure".into(),
            shortcut: Some("Ctrl+Alt+6".into()),
            is_default: false,
        },
        ShellProfileInfo {
            id: "wsl:Ubuntu".into(),
            label: "Ubuntu".into(),
            kind: "ubuntu".into(),
            shortcut: Some("Ctrl+Alt+7".into()),
            is_default: false,
        },
        ShellProfileInfo {
            id: "wsl:kali-linux".into(),
            label: "kali-linux".into(),
            kind: "kali".into(),
            shortcut: Some("Ctrl+Alt+8".into()),
            is_default: false,
        },
    ]
}

pub fn render_scene(name: &str, rt: &Runtime) -> Result<RgbaImage, String> {
    let activity = sample_activity_log();
    let sample_profs = sample_shell_profiles();
    let (_comp_tx, _) = std_mpsc::channel::<ComposerEvent>();
    let (comp_tx, _comp_rx) = std_mpsc::channel::<ComposerEvent>();
    let (git_tx, _git_rx) = std_mpsc::channel::<GitDockEvent>();

    match name {
        "01_empty_stage_onyx.png"
        | "07_shell_profile_menu.png"
        | "08_settings_appearance.png"
        | "09_settings_shortcuts.png" => {
            let p = web_themes::palette_by_id("onyx");
            let show_profile_menu = name == "07_shell_profile_menu.png";
            let show_shortcuts = name == "09_settings_shortcuts.png";
            let show_settings = show_shortcuts || name == "08_settings_appearance.png";
            let mut settings = SettingsViewState {
                open: show_settings,
                section: if show_shortcuts {
                    SettingsSection::Shortcuts
                } else {
                    SettingsSection::Appearance
                },
                recorder: show_shortcuts.then(|| Recorder::new(AppAction::NewTab)),
                ..Default::default()
            };
            let mut prefs = DesktopPrefs::default();
            if show_shortcuts {
                prefs
                    .keymap
                    .insert("new_tab".into(), vec!["Ctrl+A C".into()]);
            }
            let (settings_tx, _settings_rx) = std_mpsc::channel();
            Ok(render_headless_ui(p, |ctx, assets| {
                let mut rib_more = false;
                let mut prof_menu = show_profile_menu;
                let mut model = TopRibbonModel {
                    show_sidebar: true,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &[],
                    shell_profiles: &sample_profs,
                    find_open: false,
                    composer_visible: true,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "down",
                        target_lbl: "host",
                        msg_txt: "No session open",
                        kib: 0,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                draw_sample_left_sidebar(ctx, p, &activity, &assets.icon_atlas);
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        overlays::show_empty_stage(ui, p, &assets.dot_grid_tex);
                    });
                let _ = settings.show(
                    ctx,
                    p,
                    &p.to_theme_tokens(),
                    &assets.logo_tex,
                    &mut prefs,
                    rt,
                    None,
                    "http://127.0.0.1:3030",
                    "",
                    &settings_tx,
                    &assets.icon_atlas,
                );
            }))
        }
        "11_file_editor.png" => {
            let p = web_themes::palette_by_id("onyx");
            let file = FsReadResponse {
                path: "/work/oxidite/src/main.rs".into(),
                name: "main.rs".into(),
                content: "// Entry point\nfn main() {\n    let port = 7878;\n    println!(\"listening on {port}\");\n}\n".into(),
                truncated: false,
                lossy: false,
            };
            let mut editor = crate::file_editor::Editor::from_file("demo".into(), &file);
            editor.buffer.text.push_str("// edited\n");
            let rt = tokio::runtime::Builder::new_current_thread()
                .build()
                .map_err(|e| e.to_string())?;
            Ok(render_headless_ui(p, |ctx, assets| {
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                let _ = editor.show(ui, p, &assets.icon_atlas, &rt, None);
                            });
                    });
            }))
        }
        "12_agent_find_github_issues.png" => {
            let p = web_themes::palette_by_id("onyx");
            let vt_theme = p.to_oxidite_theme();
            let (_blocks, mut canvas) = sample_blocks_and_canvas();
            canvas.feed_bytes(
                b"\x1b[1;36mClaude Code\x1b[0m  Checking workspace diff and PR #894...\r\n",
            );
            let mut dock = populate_sample_git_dock();
            dock.github.issues_panel_open = true;
            let (git_tx, _git_rx) = std_mpsc::channel::<GitDockEvent>();
            let agent_ctx = ComposerContext {
                folder: Some("C:\\Work\\Projects\\Oxidite".to_string()),
                branch: Some("feat/native-desktop-app".to_string()),
                pr: dock.github.pull_request().cloned(),
                files: 3,
                add: 540,
                del: 112,
                branches: Vec::new(),
                compact: false,
            };
            Ok(render_headless_ui(p, |ctx, assets| {
                let mut rib_more = false;
                let mut prof_menu = false;
                let chips = [TabChipModel {
                    title: "Claude",
                    link: LinkState::Connected,
                    is_active: true,
                    active_agent: Some("claude"),
                    shell_kind: Some("bash"),
                    is_ssh: false,
                    alert: None,
                    progress: None,
                    meta: Default::default(),
                    process: "claude".into(),
                }];
                let mut model = TopRibbonModel {
                    show_sidebar: false,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &chips,
                    shell_profiles: &sample_profs,
                    find_open: true,
                    composer_visible: false,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "ok",
                        target_lbl: "Oxidite",
                        msg_txt: "Running",
                        kib: 18,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                egui::SidePanel::right("oxidite-chg")
                    .resizable(false)
                    .exact_width(275.0)
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let cr = ui.max_rect();
                        design_system::hairline_v(
                            ui.painter(),
                            cr.left(),
                            cr.top(),
                            cr.bottom(),
                            p,
                        );
                        let _ = dock.show(
                            ui,
                            p,
                            &assets.icon_atlas,
                            Some("s1"),
                            rt,
                            None,
                            &git_tx,
                            ctx,
                        );
                    });
                egui::SidePanel::right("oxidite-github-issues")
                    .resizable(false)
                    .exact_width(310.0)
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let ir = ui.max_rect();
                        design_system::hairline_v(
                            ui.painter(),
                            ir.left(),
                            ir.top(),
                            ir.bottom(),
                            p,
                        );
                        dock.github.show_issues_side_panel(
                            ui,
                            p,
                            &assets.icon_atlas,
                            Some("s1"),
                            rt,
                            None,
                            ctx,
                        );
                    });
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let rem = ui.available_rect_before_wrap();
                        ui.allocate_rect(rem, Sense::hover());
                        let split_y = (rem.bottom() - 32.0).max(rem.top() + 80.0);
                        let stage_rect =
                            Rect::from_min_max(rem.min, Pos2::new(rem.right(), split_y));
                        let bar_rect = Rect::from_min_max(Pos2::new(rem.left(), split_y), rem.max);
                        let mut stage_ui =
                            ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
                        stage_ui.set_clip_rect(stage_rect);
                        let _ = canvas.show(
                            &mut stage_ui,
                            &vt_theme,
                            crate::terminal_view::TerminalRenderOpts {
                                pane_id_salt: 1,
                                font_size: 14.0,
                                line_height: 1.25,
                                focused: true,
                                is_active_pane: true,
                                dim_inactive_panes: false,
                                auto_copy_selection: false,
                                word_delimiters: "",
                                copy_formats: "text",
                                ime: false,
                                trim_block_selection: true,
                                cursor_style: "block",
                                cursor_blink: false,
                                detect_urls: true,
                                right_click_paste: true,
                                search_query: "PR #894",
                                palette: p,
                                atlas: &assets.icon_atlas,
                            },
                        );
                        let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(bar_rect));
                        bar_ui.set_clip_rect(bar_rect);
                        let _ = crate::composer::show_agent_bottom_bar(
                            &mut bar_ui,
                            p,
                            &assets.icon_atlas,
                            "claude",
                            &agent_ctx,
                        );
                        let mut fq = "PR #894".to_string();
                        let mut fi = false;
                        let _ = overlays::show_pane_find_bar(
                            ctx, p, stage_rect, &mut fq, &mut fi, 0, 1,
                        );
                    });
            }))
        }
        "13_new_session_profiles.png" => {
            let p = web_themes::palette_by_id("onyx");
            let mut modal = crate::ssh_modal::NewSessionModalState {
                open: true,
                local_available: true,
                create_worktree: true,
                shell_profiles: vec![
                    ShellProfileInfo {
                        id: "SystemPowerShell".into(),
                        label: "Windows PowerShell".into(),
                        kind: "powershell".into(),
                        shortcut: Some("Ctrl+Alt+1".into()),
                        is_default: true,
                    },
                    ShellProfileInfo {
                        id: "cmd".into(),
                        label: "Command Prompt".into(),
                        kind: "cmd".into(),
                        shortcut: Some("Ctrl+Alt+2".into()),
                        is_default: false,
                    },
                    ShellProfileInfo {
                        id: "git-bash".into(),
                        label: "Git Bash".into(),
                        kind: "bash".into(),
                        shortcut: Some("Ctrl+Alt+3".into()),
                        is_default: false,
                    },
                    ShellProfileInfo {
                        id: "vs-cmd:1".into(),
                        label: "Developer Command Prompt for VS 2022".into(),
                        kind: "cmd".into(),
                        shortcut: None,
                        is_default: false,
                    },
                    ShellProfileInfo {
                        id: "vs-ps:1".into(),
                        label: "Developer PowerShell for VS 2022".into(),
                        kind: "powershell".into(),
                        shortcut: None,
                        is_default: false,
                    },
                    ShellProfileInfo {
                        id: "wsl:Ubuntu".into(),
                        label: "Ubuntu".into(),
                        kind: "ubuntu".into(),
                        shortcut: None,
                        is_default: false,
                    },
                ],
                agent_clis: vec![
                    oxidite_proto::AgentCliInfo {
                        id: "claude".into(),
                        label: "Claude".into(),
                        command: "claude".into(),
                        installed: true,
                        source: "builtin".into(),
                    },
                    oxidite_proto::AgentCliInfo {
                        id: "codex".into(),
                        label: "Codex".into(),
                        command: "codex".into(),
                        installed: true,
                        source: "builtin".into(),
                    },
                    oxidite_proto::AgentCliInfo {
                        id: "antigravity".into(),
                        label: "Antigravity".into(),
                        command: "agy".into(),
                        installed: true,
                        source: "builtin".into(),
                    },
                    oxidite_proto::AgentCliInfo {
                        id: "opencode".into(),
                        label: "OpenCode".into(),
                        command: "opencode".into(),
                        installed: true,
                        source: "builtin".into(),
                    },
                    oxidite_proto::AgentCliInfo {
                        id: "hermes".into(),
                        label: "Hermes".into(),
                        command: "hermes".into(),
                        installed: true,
                        source: "builtin".into(),
                    },
                    oxidite_proto::AgentCliInfo {
                        id: "aider".into(),
                        label: "Aider".into(),
                        command: "aider".into(),
                        installed: true,
                        source: "builtin".into(),
                    },
                    oxidite_proto::AgentCliInfo {
                        id: "cline".into(),
                        label: "Cline".into(),
                        command: "cline".into(),
                        installed: false,
                        source: "builtin".into(),
                    },
                ],
                ..Default::default()
            };
            Ok(render_headless_ui(p, |ctx, assets| {
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        overlays::show_empty_stage(ui, p, &assets.dot_grid_tex);
                    });
                let _ = modal.show(ctx, p, &assets.icon_atlas);
            }))
        }
        "10_smart_tabs.png" => {
            let p = web_themes::palette_by_id("onyx");
            Ok(render_headless_ui(p, |ctx, assets| {
                let chip = |title, meta: TabMeta, alert, percent| TabChipModel {
                    title,
                    link: LinkState::Connected,
                    is_active: false,
                    active_agent: None,
                    shell_kind: Some("bash"),
                    is_ssh: false,
                    alert,
                    progress: percent,
                    meta,
                    process: "cargo".into(),
                };
                let colored = TabMeta {
                    color: Some(3),
                    notify_done: true,
                    ..Default::default()
                };
                let chips = [
                    chip(
                        "build",
                        colored.clone(),
                        None,
                        Some(Progress {
                            kind: ProgressKind::Normal,
                            percent: 60,
                        }),
                    ),
                    chip("tests", TabMeta::default(), Some(TabAlert::Done), None),
                    chip("logs", TabMeta::default(), Some(TabAlert::Output), None),
                ];
                let _ = top_ribbon::show_tab_strip(
                    ctx,
                    top_ribbon::TabSide::Bottom,
                    p,
                    &assets.icon_atlas,
                    &chips,
                );
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        egui::Frame::popup(ui.style()).show(ui, |ui| {
                            ui.set_max_width(230.0);
                            let _ = smart_tabs::context_menu(ui, p, &colored, "cargo");
                        });
                    });
            }))
        }
        "02_workspace_blocks_composer.png" | "14_block_context_menu.png" => {
            let p = web_themes::palette_by_id("onyx");
            let vt_theme = p.to_oxidite_theme();
            let report = sample_project_report();
            let (mut blocks, _canvas) = sample_blocks_and_canvas();
            if name == "14_block_context_menu.png" {
                blocks.open_context_menu_at(0, Pos2::new(460.0, 180.0));
            }
            let mut dock = populate_sample_git_dock();
            let mut composer = ComposerState {
                buffer: "git diff --stat".to_string(),
                ..Default::default()
            };
            let comp_ctx = ComposerContext {
                branches: Vec::new(),
                compact: false,
                folder: Some("~/Projects/Oxidite".to_string()),
                branch: Some("feat/native-desktop-app".to_string()),
                pr: dock.github.pull_request().cloned(),
                files: 3,
                add: 540,
                del: 112,
            };
            Ok(render_headless_ui(p, |ctx, assets| {
                let mut rib_more = false;
                let chips = [
                    TabChipModel {
                        title: "Oxidite",
                        link: LinkState::Connected,
                        is_active: true,
                        active_agent: None,
                        shell_kind: Some("zsh"),
                        is_ssh: false,
                        alert: None,
                        progress: None,
                        meta: Default::default(),
                        process: "bash".into(),
                    },
                    TabChipModel {
                        title: "prod-web-01",
                        link: LinkState::Retrying { attempt: 1 },
                        is_active: false,
                        active_agent: Some("claude"),
                        shell_kind: None,
                        is_ssh: true,
                        alert: None,
                        progress: None,
                        meta: Default::default(),
                        process: "bash".into(),
                    },
                ];
                let mut prof_menu = false;
                let mut model = TopRibbonModel {
                    show_sidebar: true,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &chips,
                    shell_profiles: &sample_profs,
                    find_open: false,
                    composer_visible: true,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "ok",
                        target_lbl: "Oxidite",
                        msg_txt: "Running",
                        kib: 14,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                draw_sample_left_sidebar(ctx, p, &activity, &assets.icon_atlas);
                egui::SidePanel::right("oxidite-chg")
                    .resizable(false)
                    .exact_width(275.0)
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let cr = ui.max_rect();
                        design_system::hairline_v(
                            ui.painter(),
                            cr.left(),
                            cr.top(),
                            cr.bottom(),
                            p,
                        );
                        let _ = dock.show(
                            ui,
                            p,
                            &assets.icon_atlas,
                            Some("s1"),
                            rt,
                            None,
                            &git_tx,
                            ctx,
                        );
                    });
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let rem_rect = ui.available_rect_before_wrap();
                        ui.allocate_rect(rem_rect, Sense::hover());
                        let comp_reserve = composer
                            .last_height
                            .clamp(74.0, (rem_rect.height() * 0.42).max(90.0));
                        let split_y = (rem_rect.bottom() - comp_reserve).max(rem_rect.top() + 90.0);
                        let stage_rect =
                            Rect::from_min_max(rem_rect.min, Pos2::new(rem_rect.right(), split_y));
                        let comp_rect =
                            Rect::from_min_max(Pos2::new(rem_rect.left(), split_y), rem_rect.max);
                        let mut stage_ui =
                            ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
                        stage_ui.set_clip_rect(stage_rect);
                        let _ = blocks.show(
                            &mut stage_ui,
                            1,
                            p,
                            &vt_theme,
                            &assets.icon_atlas,
                            14.0,
                            Some(&report),
                            false,
                            Some("/home/akash/Projects/Oxidite"),
                            false,
                            "",
                            false,
                            false,
                            true,
                        );
                        let mut comp_ui = ui.new_child(egui::UiBuilder::new().max_rect(comp_rect));
                        comp_ui.set_clip_rect(comp_rect);
                        let _ = composer.show(
                            &mut comp_ui,
                            1,
                            p,
                            &assets.icon_atlas,
                            &comp_ctx,
                            Some("s1"),
                            true,
                            true,
                            rt,
                            None,
                            &comp_tx,
                            ctx,
                        );
                    });
            }))
        }
        "03_autocomplete_popup_multiline.png" => {
            let p = web_themes::palette_by_id("onyx");
            let vt_theme = p.to_oxidite_theme();
            let report = sample_project_report();
            let (mut blocks, _canvas) = sample_blocks_and_canvas();
            let mut composer = ComposerState {
                buffer: "git add crates/\ncargo ".to_string(),
                request_focus: true,
                completions: vec![
                    CompletionItem {
                        value: "test".to_string(),
                        display: "cargo test --locked".to_string(),
                        kind: "history".to_string(),
                    },
                    CompletionItem {
                        value: "clippy".to_string(),
                        display: "cargo clippy --all-targets".to_string(),
                        kind: "git".to_string(),
                    },
                    CompletionItem {
                        value: "fmt".to_string(),
                        display: "cargo fmt --all -- --check".to_string(),
                        kind: "file".to_string(),
                    },
                    CompletionItem {
                        value: "build".to_string(),
                        display: "cargo build --release".to_string(),
                        kind: "command".to_string(),
                    },
                ],
                ..Default::default()
            };
            let comp_ctx = ComposerContext {
                branches: Vec::new(),
                compact: false,
                folder: Some("~/Projects/Oxidite".to_string()),
                branch: Some("feat/native-desktop-app".to_string()),
                pr: None,
                files: 3,
                add: 540,
                del: 112,
            };
            Ok(render_headless_ui(p, |ctx, assets| {
                let mut rib_more = false;
                let chips = [TabChipModel {
                    title: "Oxidite",
                    link: LinkState::Connected,
                    is_active: true,
                    active_agent: None,
                    shell_kind: Some("bash"),
                    is_ssh: false,
                    alert: None,
                    progress: None,
                    meta: Default::default(),
                    process: "bash".into(),
                }];
                let mut prof_menu = false;
                let mut model = TopRibbonModel {
                    show_sidebar: false,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &chips,
                    shell_profiles: &sample_profs,
                    find_open: false,
                    composer_visible: true,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "ok",
                        target_lbl: "Oxidite",
                        msg_txt: "Running",
                        kib: 14,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let rem_rect = ui.available_rect_before_wrap();
                        ui.allocate_rect(rem_rect, Sense::hover());
                        let comp_reserve = composer
                            .last_height
                            .clamp(92.0, (rem_rect.height() * 0.42).max(110.0));
                        let split_y = (rem_rect.bottom() - comp_reserve).max(rem_rect.top() + 90.0);
                        let stage_rect =
                            Rect::from_min_max(rem_rect.min, Pos2::new(rem_rect.right(), split_y));
                        let comp_rect =
                            Rect::from_min_max(Pos2::new(rem_rect.left(), split_y), rem_rect.max);
                        let mut stage_ui =
                            ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
                        stage_ui.set_clip_rect(stage_rect);
                        let _ = blocks.show(
                            &mut stage_ui,
                            2,
                            p,
                            &vt_theme,
                            &assets.icon_atlas,
                            14.0,
                            Some(&report),
                            false,
                            Some("/home/akash/Projects/Oxidite"),
                            false,
                            "",
                            true,
                            false,
                            true,
                        );
                        let mut comp_ui = ui.new_child(egui::UiBuilder::new().max_rect(comp_rect));
                        comp_ui.set_clip_rect(comp_rect);
                        let _ = composer.show(
                            &mut comp_ui,
                            2,
                            p,
                            &assets.icon_atlas,
                            &comp_ctx,
                            Some("s1"),
                            true,
                            true,
                            rt,
                            None,
                            &comp_tx,
                            ctx,
                        );
                    });
            }))
        }
        "04_markdown_tables_and_image.png" => {
            let p = web_themes::palette_by_id("onyx");
            let mut dock = populate_sample_git_dock();
            let png_bytes = encode_test_png_banner();
            let md_text = "# Oxidite Verification\n\n\
                ![Preview Banner](docs/banner.png)\n\n\
                | Layer | Status | Guarantee |\n\
                |---|---|---|\n\
                | Protocol | Active | Offset replay |\n\
                | SSH | Healthy | Keepalive + tmux |\n";
            let mut viewer = FileViewerState {
                open: true,
                loading: false,
                preview: Some(FsReadResponse {
                    path: "/workspace/README.md".to_string(),
                    name: "README.md".to_string(),
                    content: md_text.to_string(),
                    truncated: false,
                    lossy: false,
                }),
                image_path: None,
                images: Default::default(),
                mode: FileViewMode::Rendered,
                error: None,
            };
            let img_key = crate::markdown::resolve_local_image_path(
                "/workspace/README.md",
                "docs/banner.png",
            )
            .unwrap_or_else(|| "/workspace/docs/banner.png".to_string());
            let mut seeded_img = false;

            Ok(render_headless_ui(p, |ctx, assets| {
                if !seeded_img {
                    viewer
                        .images
                        .insert_result(ctx, img_key.clone(), Ok(png_bytes.clone()));
                    seeded_img = true;
                }
                let mut rib_more = false;
                let mut prof_menu = false;
                let chips = [TabChipModel {
                    title: "Oxidite",
                    link: LinkState::Connected,
                    is_active: true,
                    active_agent: None,
                    shell_kind: Some("zsh"),
                    is_ssh: false,
                    alert: None,
                    progress: None,
                    meta: Default::default(),
                    process: "bash".into(),
                }];
                let mut model = TopRibbonModel {
                    show_sidebar: false,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &chips,
                    shell_profiles: &sample_profs,
                    find_open: false,
                    composer_visible: true,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "ok",
                        target_lbl: "Oxidite",
                        msg_txt: "Running",
                        kib: 18,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                egui::SidePanel::right("oxidite-chg")
                    .resizable(false)
                    .exact_width(275.0)
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let cr = ui.max_rect();
                        design_system::hairline_v(
                            ui.painter(),
                            cr.left(),
                            cr.top(),
                            cr.bottom(),
                            p,
                        );
                        let _ = dock.show(
                            ui,
                            p,
                            &assets.icon_atlas,
                            Some("s1"),
                            rt,
                            None,
                            &git_tx,
                            ctx,
                        );
                    });
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let _ = diff_pane::show_center_pane(
                            ui,
                            p,
                            None,
                            &[],
                            &mut viewer,
                            None,
                            &assets.icon_atlas,
                        );
                    });
            }))
        }
        "05_split_panes.png" => {
            let p = web_themes::palette_by_id("onyx");
            let vt_theme = p.to_oxidite_theme();
            let (mut blocks_left, _) = sample_blocks_and_canvas();
            let mut right_canvas = TerminalCanvas::new(72, 28);
            right_canvas.feed_bytes(
                b"\x1b[1;36m[oxidite-server]\x1b[0m listening on 127.0.0.1:7842\r\n\
                \x1b[32mOK\x1b[0m attached session s1\r\n\
                \x1b[33mkeepalive:\x1b[0m healthy (rtt 2ms)\r\n\
                \x1b[34mtmux:\x1b[0m session oxidite-s1 synchronized\r\n\
                akash@host:~/deploy/gateway$ ",
            );
            let mut blocks_right = CommandBlockList::default();
            blocks_right.start_command(
                "tail -n 4 /var/log/oxidite.log".into(),
                BlockMeta {
                    folder: Some("~/deploy/gateway".into()),
                    branch: Some("main".into()),
                    files: 0,
                    add: 0,
                    del: 0,
                },
                &right_canvas,
            );
            blocks_right.sync_from_terminal(&right_canvas);
            let mut comp_left = ComposerState {
                buffer: "cargo test -p oxidite-app".into(),
                request_focus: false,
                ..ComposerState::default()
            };
            let comp_ctx_left = ComposerContext {
                branches: Vec::new(),
                compact: false,
                folder: Some("~/Projects/Oxidite".into()),
                branch: Some("feat/native-desktop-app".into()),
                pr: None,
                files: 2,
                add: 18,
                del: 4,
            };
            let mut comp_right = ComposerState {
                buffer: "systemctl status oxidited".into(),
                request_focus: false,
                ..ComposerState::default()
            };
            let comp_ctx_right = ComposerContext {
                branches: Vec::new(),
                compact: false,
                folder: Some("~/deploy/gateway".into()),
                branch: Some("main".into()),
                pr: None,
                files: 0,
                add: 0,
                del: 0,
            };
            let split = SplitNode::Branch {
                axis: SplitAxis::Horizontal,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf(1)),
                second: Box::new(SplitNode::Leaf(2)),
            };
            Ok(render_headless_ui(p, |ctx, assets| {
                let mut rib_more = false;
                let mut prof_menu = false;
                let chips = [TabChipModel {
                    title: "Oxidite (split)",
                    link: LinkState::Connected,
                    is_active: true,
                    active_agent: None,
                    shell_kind: Some("ubuntu"),
                    is_ssh: false,
                    alert: None,
                    progress: None,
                    meta: Default::default(),
                    process: "bash".into(),
                }];
                let mut model = TopRibbonModel {
                    show_sidebar: false,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &chips,
                    shell_profiles: &sample_profs,
                    find_open: false,
                    composer_visible: true,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "ok",
                        target_lbl: "Oxidite",
                        msg_txt: "Running",
                        kib: 22,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        let full = ui.available_rect_before_wrap();
                        let mut pane_rects: Vec<(PaneId, Rect)> = Vec::new();
                        let mut dividers = Vec::new();
                        split.layout(full, 1, 4.0, &mut pane_rects, &mut dividers);
                        for div in dividers {
                            ui.painter().rect_filled(div.rect, 0, p.line32());
                        }
                        for (pid, prect) in pane_rects {
                            let chrome = overlays::show_split_pane_chrome(
                                ui,
                                p,
                                &assets.icon_atlas,
                                overlays::SplitPaneChromeSpec {
                                    pane_id: pid,
                                    rect: prect,
                                    title: if pid == 1 {
                                        "~/Projects/Oxidite"
                                    } else {
                                        "gateway-server"
                                    },
                                    is_active: pid == 1,
                                    is_zoomed: false,
                                    active_agent: if pid == 1 { Some("claude") } else { None },
                                    shell_kind: Some("zsh"),
                                    is_ssh: pid == 2,
                                    broadcasting: false,
                                },
                            );
                            let comp_reserve = if pid == 1 {
                                comp_left
                                    .last_height
                                    .clamp(74.0, (chrome.inner_rect.height() * 0.44).max(88.0))
                            } else {
                                comp_right
                                    .last_height
                                    .clamp(74.0, (chrome.inner_rect.height() * 0.44).max(88.0))
                            };
                            let split_y = (chrome.inner_rect.bottom() - comp_reserve)
                                .max(chrome.inner_rect.top() + 80.0);
                            let pane_stage_rect = Rect::from_min_max(
                                chrome.inner_rect.min,
                                Pos2::new(chrome.inner_rect.right(), split_y),
                            );
                            let pane_comp_rect = Rect::from_min_max(
                                Pos2::new(chrome.inner_rect.left(), split_y),
                                chrome.inner_rect.max,
                            );
                            let mut p_ui =
                                ui.new_child(egui::UiBuilder::new().max_rect(pane_stage_rect));
                            p_ui.set_clip_rect(pane_stage_rect);
                            if pid == 1 {
                                let _ = blocks_left.show(
                                    &mut p_ui,
                                    1,
                                    p,
                                    &vt_theme,
                                    &assets.icon_atlas,
                                    14.0,
                                    None,
                                    false,
                                    Some("/home/akash/Projects/Oxidite"),
                                    false,
                                    "",
                                    true,
                                    false,
                                    true,
                                );
                                let mut c_ui =
                                    ui.new_child(egui::UiBuilder::new().max_rect(pane_comp_rect));
                                c_ui.set_clip_rect(pane_comp_rect);
                                let _ = comp_left.show(
                                    &mut c_ui,
                                    1,
                                    p,
                                    &assets.icon_atlas,
                                    &comp_ctx_left,
                                    Some("s1"),
                                    true,
                                    false,
                                    rt,
                                    None,
                                    &comp_tx,
                                    ctx,
                                );
                            } else {
                                let _ = blocks_right.show(
                                    &mut p_ui,
                                    2,
                                    p,
                                    &vt_theme,
                                    &assets.icon_atlas,
                                    14.0,
                                    None,
                                    false,
                                    Some("/home/akash/deploy/gateway"),
                                    true,
                                    "gateway-server",
                                    true,
                                    false,
                                    false,
                                );
                                let mut c_ui =
                                    ui.new_child(egui::UiBuilder::new().max_rect(pane_comp_rect));
                                c_ui.set_clip_rect(pane_comp_rect);
                                let _ = comp_right.show(
                                    &mut c_ui,
                                    2,
                                    p,
                                    &assets.icon_atlas,
                                    &comp_ctx_right,
                                    Some("s2"),
                                    true,
                                    false,
                                    rt,
                                    None,
                                    &comp_tx,
                                    ctx,
                                );
                            }
                        }
                    });
            }))
        }
        "06_light_theme_solarized.png" => {
            let p = web_themes::palette_by_id("solarized-light");
            Ok(render_headless_ui(p, |ctx, assets| {
                let mut rib_more = false;
                let mut prof_menu = false;
                let mut model = TopRibbonModel {
                    show_sidebar: true,
                    focus_mode: false,
                    settings_open: false,
                    settings_section: SettingsSection::Appearance,
                    new_modal_open: false,
                    always_show_tabs: true,
                    tab_side: top_ribbon::TabSide::Top,
                    tabs: &[],
                    shell_profiles: &sample_profs,
                    find_open: false,
                    composer_visible: true,
                    help_open: false,
                    rib_more_open: &mut rib_more,
                    profile_menu_open: &mut prof_menu,
                };
                let _ = top_ribbon::show_top_ribbon(
                    ctx,
                    p,
                    &assets.icon_atlas,
                    &assets.setting_tex,
                    &mut model,
                );
                let _ = overlays::show_status_bar(
                    ctx,
                    p,
                    &StatusBarModel {
                        a_state: "ok",
                        b_state: "down",
                        target_lbl: "host",
                        msg_txt: "Solarized Light parity",
                        kib: 0,
                        viewer_mode: false,
                        viewers_cnt: 0,
                        can_reclaim: false,
                        ui_zoom: SNAPSHOT_ZOOM,
                        pending_keys: None,
                    },
                );
                draw_sample_left_sidebar(ctx, p, &activity, &assets.icon_atlas);
                egui::CentralPanel::default()
                    .frame(design_system::panel_frame(p.bg32()))
                    .show(ctx, |ui| {
                        overlays::show_empty_stage(ui, p, &assets.dot_grid_tex);
                    });
            }))
        }
        other => Err(format!("Unknown visual snapshot scene: {other}")),
    }
}

/// Renders all 8 golden desktop screenshots to `out_dir` as `1280x800` RGBA PNGs.
pub fn generate_all_snapshots(out_dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create_dir_all failed: {e}"))?;
    let rt = Runtime::new().map_err(|e| format!("tokio runtime init failed: {e}"))?;
    let mut written = Vec::with_capacity(SNAPSHOT_FILES.len());
    for file_name in SNAPSHOT_FILES {
        let img = render_scene(file_name, &rt)?;
        let out_path = out_dir.join(file_name);
        img.save_with_format(&out_path, image::ImageFormat::Png)
            .map_err(|e| format!("failed to write {}: {e}", out_path.display()))?;
        written.push(out_path);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luma(px: &Rgba<u8>) -> u32 {
        (u32::from(px[0]) * 299 + u32::from(px[1]) * 587 + u32::from(px[2]) * 114) / 1000
    }

    #[test]
    fn empty_stage_renders_flush_top_bar_dot_matrix_and_prompt_text() {
        let rt = Runtime::new().unwrap();
        let img = render_scene("01_empty_stage_onyx.png", &rt).unwrap();
        assert_eq!(img.dimensions(), (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT));

        let p = web_themes::palette_by_id("onyx");
        // Top ribbon strip sits cleanly at y=10 (no light/grey border)
        let top_px = img.get_pixel(300, 10);
        assert_eq!(
            [top_px[0], top_px[1], top_px[2]],
            [p.bg2.r, p.bg2.g, p.bg2.b]
        );

        // Stage region has dark background AND dotted grid pixels AND bright prompt text on the left
        let mut bg_hits = 0usize;
        let mut dot_or_text_hits = 0usize;
        for y in 180..480 {
            for x in 300..900 {
                let px = img.get_pixel(x, y);
                if [px[0], px[1], px[2]] == [p.bg.r, p.bg.g, p.bg.b] {
                    bg_hits += 1;
                } else if luma(px) > 15 {
                    dot_or_text_hits += 1;
                }
            }
        }
        assert!(bg_hits > 100_000);
        assert!(dot_or_text_hits > 200);
    }

    #[test]
    fn composer_stage_is_pitch_black_without_blue_bar() {
        let rt = Runtime::new().unwrap();
        let img = render_scene("02_workspace_blocks_composer.png", &rt).unwrap();
        // Check composer input prompt strip (below pills, above bottom status bar): never emit a bright blue vertical accent line
        for y in 728..770 {
            for x in 170..192 {
                let px = img.get_pixel(x, y);
                assert!(
                    !(px[2] > 180 && px[0] < 90),
                    "unexpected blue bar pixel at ({x},{y}): {px:?}"
                );
            }
        }
    }

    #[test]
    fn autocomplete_popup_renders_above_composer() {
        let rt = Runtime::new().unwrap();
        let img = render_scene("03_autocomplete_popup_multiline.png", &rt).unwrap();
        let mut popup_pixels = 0usize;
        for y in 580..715 {
            for x in 8..340 {
                let px = img.get_pixel(x, y);
                // Elevated popup surface (#141821-family slate, blended against pitch black stage)
                if u16::from(px[2]) > u16::from(px[0]) + 4 && luma(px) >= 16 {
                    popup_pixels += 1;
                }
            }
        }
        assert!(
            popup_pixels > 4_000,
            "expected popup surface above composer, got {popup_pixels}"
        );
    }

    #[test]
    fn markdown_preview_renders_table_and_decoded_banner_image() {
        let rt = Runtime::new().unwrap();
        let img = render_scene("04_markdown_tables_and_image.png", &rt).unwrap();
        let mut colored_banner_pixels = 0usize;
        for y in 80..220 {
            for x in 10..260 {
                let px = img.get_pixel(x, y);
                if (px[1] > 150 && px[0] < 90) || (px[2] > 200 && px[0] < 90) {
                    colored_banner_pixels += 1;
                }
            }
        }
        assert!(
            colored_banner_pixels > 1_500,
            "expected decoded PNG banner image pixels inside markdown view"
        );
        // Verify all 3 columns of the Markdown table render text across left, middle, and right regions
        let mut col1_text = 0usize;
        let mut col2_text = 0usize;
        let mut col3_text = 0usize;
        for y in 160..320 {
            for x in 12..340 {
                if luma(img.get_pixel(x, y)) > 140 {
                    col1_text += 1;
                }
            }
            for x in 360..700 {
                if luma(img.get_pixel(x, y)) > 140 {
                    col2_text += 1;
                }
            }
            for x in 715..1060 {
                if luma(img.get_pixel(x, y)) > 140 {
                    col3_text += 1;
                }
            }
        }
        assert!(
            col1_text > 30 && col2_text > 30 && col3_text > 30,
            "expected all 3 markdown table columns visible: ({col1_text}, {col2_text}, {col3_text})"
        );
    }

    #[test]
    fn split_panes_render_both_halves_and_light_theme_has_high_luminance() {
        let rt = Runtime::new().unwrap();
        let split_img = render_scene("05_split_panes.png", &rt).unwrap();
        let mut left_text = 0usize;
        let mut right_text = 0usize;
        for y in 60..760 {
            for x in 20..620 {
                if luma(split_img.get_pixel(x, y)) > 70 {
                    left_text += 1;
                }
            }
            for x in 660..1240 {
                if luma(split_img.get_pixel(x, y)) > 70 {
                    right_text += 1;
                }
            }
        }
        assert!(left_text > 300 && right_text > 200);
        // Active split pane top border draws accent stroke cleanly below the top ribbon
        let p_onyx = web_themes::palette_by_id("onyx");
        let mut active_border_px = 0usize;
        for x in 10..620 {
            for y in 28..38 {
                let px = split_img.get_pixel(x, y);
                if u16::from(px[2]) > u16::from(px[0]) + 40
                    && [px[0], px[1], px[2]] != [p_onyx.bg2.r, p_onyx.bg2.g, p_onyx.bg2.b]
                {
                    active_border_px += 1;
                }
            }
        }
        assert!(
            active_border_px > 200,
            "expected rounded accent border on active split pane, got {active_border_px}"
        );
        // Verify BOTH split panes render their own bottom per-pane Composer prompts
        let mut left_comp_px = 0usize;
        let mut right_comp_px = 0usize;
        for y in 660..760 {
            for x in 20..610 {
                if luma(split_img.get_pixel(x, y)) > 75 {
                    left_comp_px += 1;
                }
            }
            for x in 670..1250 {
                if luma(split_img.get_pixel(x, y)) > 75 {
                    right_comp_px += 1;
                }
            }
        }
        assert!(
            left_comp_px > 120 && right_comp_px > 120,
            "expected independent per-pane composers in both split panes: ({left_comp_px}, {right_comp_px})"
        );

        let light_img = render_scene("06_light_theme_solarized.png", &rt).unwrap();
        let p = web_themes::palette_by_id("solarized-light");
        let top_luma = luma(&Rgba([p.bg2.r, p.bg2.g, p.bg2.b, 255]));
        assert!(top_luma > 200);
        // Centered modal surface sits over dark scrim and renders in bright Solarized Light cream
        let modal_bg_px = light_img.get_pixel(640, 420);
        assert!(
            luma(modal_bg_px) > 220,
            "expected bright light-mode modal surface, got {modal_bg_px:?}"
        );
    }

    #[test]
    fn profile_menu_and_settings_scenes_draw_over_the_empty_stage() {
        let rt = Runtime::new().unwrap();
        let base = render_scene("01_empty_stage_onyx.png", &rt).unwrap();
        for name in ["07_shell_profile_menu.png", "08_settings_appearance.png"] {
            let img = render_scene(name, &rt).unwrap();
            let changed = img
                .pixels()
                .zip(base.pixels())
                .filter(|(a, b)| a != b)
                .count();
            assert!(changed > 20_000, "{name}: only {changed} pixels changed");
        }
    }

    #[test]
    fn agent_bar_top_right_find_github_issues_and_profiles_render_cleanly() {
        let rt = Runtime::new().unwrap();
        let agent_img = render_scene("12_agent_find_github_issues.png", &rt).unwrap();
        assert_eq!(agent_img.dimensions(), (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT));

        // Top-right floating Find bar sits inside the active stage (x in 380..680, y in 42..95)
        let mut find_box_px = 0usize;
        for y in 44..94 {
            for x in 360..690 {
                let px = agent_img.get_pixel(x, y);
                if px[0] >= 22 && px[2] >= 28 {
                    find_box_px += 1;
                }
            }
        }
        assert!(
            find_box_px > 500,
            "expected top-right find capsule, got {find_box_px}"
        );

        // Issues side panel renders rich label pills & titles (x in 700..1000, y in 90..600)
        let mut issue_ui_px = 0usize;
        for y in 90..600 {
            for x in 700..1000 {
                if luma(agent_img.get_pixel(x, y)) > 40 {
                    issue_ui_px += 1;
                }
            }
        }
        assert!(
            issue_ui_px > 2_000,
            "expected issues panel pixels, got {issue_ui_px}"
        );

        let prof_img = render_scene("13_new_session_profiles.png", &rt).unwrap();
        assert_eq!(prof_img.dimensions(), (SNAPSHOT_WIDTH, SNAPSHOT_HEIGHT));
        // Modal content sits around center
        let mut modal_text = 0usize;
        for y in 200..650 {
            for x in 420..860 {
                if luma(prof_img.get_pixel(x, y)) > 120 {
                    modal_text += 1;
                }
            }
        }
        assert!(
            modal_text > 2_500,
            "expected profile modal content, got {modal_text}"
        );
    }
}
