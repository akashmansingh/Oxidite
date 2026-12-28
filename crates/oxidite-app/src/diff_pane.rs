//! Side-by-side syntax-tinted Git Diff viewer and File previewer.

use crate::file_editor::{self, Tool};
use crate::icons::IconAtlas;
use crate::icons::{self, IconName};
use crate::markdown::{MdImageCache, MdImageEntry};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, RichText, ScrollArea,
    Stroke, Vec2,
    text::{LayoutJob, TextFormat},
};
use oxidite_client::{ClientError, FsReadResponse, RestClient};
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

const MAX_RENDERED_ROWS: usize = 20_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRow {
    Hunk(String),
    Pair {
        lnum: Option<usize>,
        left: Option<String>,
        rnum: Option<usize>,
        right: Option<String>,
        context: bool,
    },
    Notice(String),
}

/// Converts unified diff text into paired side-by-side rows.
#[must_use]
pub fn parse_side_by_side_diff(unified: &str) -> Vec<DiffRow> {
    let mut rows: Vec<DiffRow> = Vec::new();
    let mut l: usize = 0;
    let mut r: usize = 0;
    let mut dels: Vec<String> = Vec::new();
    let mut adds: Vec<String> = Vec::new();
    let mut in_hunk = false;
    let mut truncated = false;

    let flush = |rows: &mut Vec<DiffRow>,
                 dels: &mut Vec<String>,
                 adds: &mut Vec<String>,
                 l: &mut usize,
                 r: &mut usize,
                 truncated: &mut bool| {
        let count = dels.len().max(adds.len());
        for i in 0..count {
            if rows.len() >= MAX_RENDERED_ROWS {
                *truncated = true;
                break;
            }
            let left = dels.get(i).cloned();
            let right = adds.get(i).cloned();
            let lnum = if left.is_some() {
                *l += 1;
                Some(*l)
            } else {
                None
            };
            let rnum = if right.is_some() {
                *r += 1;
                Some(*r)
            } else {
                None
            };
            rows.push(DiffRow::Pair {
                lnum,
                left,
                rnum,
                right,
                context: false,
            });
        }
        dels.clear();
        adds.clear();
    };

    for line in unified.lines() {
        if rows.len() >= MAX_RENDERED_ROWS {
            truncated = true;
            break;
        }
        if let Some((nl, nr)) = parse_hunk_header(line) {
            flush(
                &mut rows,
                &mut dels,
                &mut adds,
                &mut l,
                &mut r,
                &mut truncated,
            );
            in_hunk = true;
            l = nl.saturating_sub(1);
            r = nr.saturating_sub(1);
            rows.push(DiffRow::Hunk(line.to_string()));
            continue;
        }
        if !in_hunk {
            continue;
        }
        if let Some(rest) = line.strip_prefix('-') {
            dels.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix('+') {
            adds.push(rest.to_string());
        } else if let Some(rest) = line.strip_prefix(' ') {
            flush(
                &mut rows,
                &mut dels,
                &mut adds,
                &mut l,
                &mut r,
                &mut truncated,
            );
            if rows.len() >= MAX_RENDERED_ROWS {
                truncated = true;
                break;
            }
            l += 1;
            r += 1;
            rows.push(DiffRow::Pair {
                lnum: Some(l),
                left: Some(rest.to_string()),
                rnum: Some(r),
                right: Some(rest.to_string()),
                context: true,
            });
        }
    }
    flush(
        &mut rows,
        &mut dels,
        &mut adds,
        &mut l,
        &mut r,
        &mut truncated,
    );
    if truncated {
        rows.push(DiffRow::Notice(format!(
            "Diff too large — showing first {MAX_RENDERED_ROWS} rows."
        )));
    }
    rows
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let space = rest.find(' ')?;
    let left_part = &rest[..space];
    let left_num_str = left_part.split(',').next()?;
    let l: usize = left_num_str.parse().ok()?;

    let after_space = &rest[space + 1..];
    let plus_rest = after_space.strip_prefix('+')?;
    let r_end = plus_rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(plus_rest.len());
    let r: usize = plus_rest[..r_end].parse().ok()?;
    Some((l, r))
}

fn is_keyword(tok: &str) -> bool {
    matches!(
        tok,
        "fn" | "let"
            | "mut"
            | "pub"
            | "use"
            | "mod"
            | "impl"
            | "struct"
            | "enum"
            | "trait"
            | "match"
            | "if"
            | "else"
            | "for"
            | "while"
            | "loop"
            | "return"
            | "const"
            | "static"
            | "async"
            | "await"
            | "import"
            | "from"
            | "export"
            | "default"
            | "function"
            | "class"
            | "new"
            | "try"
            | "catch"
            | "throw"
            | "def"
            | "self"
            | "None"
            | "True"
            | "False"
            | "true"
            | "false"
            | "null"
            | "undefined"
            | "type"
            | "interface"
            | "extends"
            | "as"
            | "in"
            | "of"
            | "yield"
            | "package"
            | "func"
            | "var"
            | "where"
            | "ref"
            | "move"
            | "dyn"
            | "crate"
            | "super"
    )
}

/// Builds a lightweight syntax-highlighted `LayoutJob`.
#[must_use]
pub fn highlight_code_job(text: &str, font: &FontId, p: &UiPalette) -> LayoutJob {
    let mut job = LayoutJob::default();
    let base_fmt = TextFormat {
        font_id: font.clone(),
        color: p.fg32(),
        ..Default::default()
    };
    let comment_fmt = TextFormat {
        font_id: font.clone(),
        color: p.mute32(),
        italics: true,
        ..Default::default()
    };
    let string_fmt = TextFormat {
        font_id: font.clone(),
        color: UiPalette::c32(p.ts),
        ..Default::default()
    };
    let number_fmt = TextFormat {
        font_id: font.clone(),
        color: UiPalette::c32(p.tn),
        ..Default::default()
    };
    let kw_fmt = TextFormat {
        font_id: font.clone(),
        color: UiPalette::c32(p.tk),
        ..Default::default()
    };
    let type_fmt = TextFormat {
        font_id: font.clone(),
        color: UiPalette::c32(p.tt),
        ..Default::default()
    };

    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut plain_start = 0usize;

    let flush_plain = |job: &mut LayoutJob, start: usize, end: usize| {
        if end > start {
            job.append(&text[start..end], 0.0, base_fmt.clone());
        }
    };

    while i < len {
        // Line comment (`//` or `#` except `#[`)
        if (i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/')
            || (bytes[i] == b'#' && (i + 1 >= len || bytes[i + 1] != b'['))
        {
            flush_plain(&mut job, plain_start, i);
            job.append(&text[i..], 0.0, comment_fmt.clone());
            return job;
        }

        // String literal ("...", '...', `...`)
        if matches!(bytes[i], b'"' | b'\'' | b'`') {
            flush_plain(&mut job, plain_start, i);
            let quote = bytes[i];
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            job.append(&text[start..i], 0.0, string_fmt.clone());
            plain_start = i;
            continue;
        }

        // Word token (identifier or number)
        if bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                if bytes[i] == b'.' && !bytes[start].is_ascii_digit() {
                    break;
                }
                i += 1;
            }
            let tok = &text[start..i];
            let fmt = if bytes[start].is_ascii_digit() {
                Some(&number_fmt)
            } else if is_keyword(tok) {
                Some(&kw_fmt)
            } else if bytes[start].is_ascii_uppercase() {
                Some(&type_fmt)
            } else {
                None
            };
            if let Some(f) = fmt {
                flush_plain(&mut job, plain_start, start);
                job.append(tok, 0.0, f.clone());
                plain_start = i;
            }
            continue;
        }

        // Non-ASCII char step cleanly on UTF-8 char boundary
        let ch_len = text[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    flush_plain(&mut job, plain_start, len);
    job
}

fn draw_diagonal_hatch(painter: &egui::Painter, rect: Rect, color: Color32) {
    let clipped = painter.with_clip_rect(rect);
    let step = 6.0_f32;
    let h = rect.height();
    let stroke = Stroke::new(1.0_f32, color);
    let mut x = rect.left() - h;
    while x < rect.right() + step {
        clipped.line_segment(
            [Pos2::new(x, rect.bottom()), Pos2::new(x + h, rect.top())],
            stroke,
        );
        x += step;
    }
}

pub enum DiffPaneAction {
    CloseDiff,
    CloseFile,
    InsertFilePath(String),
    OpenUrl(String),
    Edit(String),
    OpenWith(Tool, String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileViewMode {
    #[default]
    Rendered,
    Raw,
}

#[derive(Default)]
pub struct FileViewerState {
    pub open: bool,
    pub loading: bool,
    pub preview: Option<FsReadResponse>,
    pub image_path: Option<String>,
    pub images: MdImageCache,
    pub mode: FileViewMode,
    pub error: Option<String>,
}

pub struct MdRenderCtx<'a> {
    pub session_id: &'a str,
    pub session_cwd: Option<&'a str>,
    pub rt: &'a Runtime,
    pub rest: &'a RestClient,
    pub tx: &'a std_mpsc::Sender<crate::git_dock::GitDockEvent>,
    pub ctx: &'a egui::Context,
}

/// Fetches image bytes from `/api/v1/fs/raw`, falling back to bounded local workspace reads on
/// HTTP 404 from loopback gateways (for instance, when an older `oxidited` daemon is running).
pub async fn fetch_image_with_loopback_fallback(
    rest: &RestClient,
    session_id: &str,
    path: &str,
    allowed_roots: Vec<String>,
) -> Result<Vec<u8>, String> {
    match rest.fs_read_bytes(session_id, path).await {
        Ok(bytes) => Ok(bytes),
        Err(ClientError::Api { status: 404, .. }) if rest.is_loopback() => {
            let p_owned = path.to_string();
            let fallback = tokio::task::spawn_blocking(move || {
                let root_refs: Vec<&str> = allowed_roots.iter().map(String::as_str).collect();
                crate::markdown::read_local_image_fallback(&p_owned, &root_refs)
            })
            .await
            .ok()
            .flatten();
            fallback.ok_or_else(|| "API error (404 HTTP_404): HTTP 404".to_string())
        }
        Err(err) => Err(err.to_string()),
    }
}

impl FileViewerState {
    pub fn open_loading(&mut self) {
        self.open = true;
        self.loading = true;
        self.image_path = None;
        self.error = None;
    }

    pub fn open_image_loading(&mut self, path: &str) {
        self.open = true;
        self.loading = !matches!(
            self.images.entries.get(path),
            Some(MdImageEntry::Ready { .. })
        );
        self.preview = None;
        self.image_path = Some(path.to_string());
        self.error = None;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.loading = false;
        self.image_path = None;
        self.error = None;
    }
}

/// Renders either the `#filepane` file viewer (when open) or `#diffpane` side-by-side diff viewer.
pub fn show_center_pane(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    diff_path: Option<&str>,
    diff_rows: &[DiffRow],
    file_state: &mut FileViewerState,
    md_ctx: Option<MdRenderCtx<'_>>,
    atlas: &IconAtlas,
) -> Option<DiffPaneAction> {
    if file_state.open {
        return show_file_viewer(ui, palette, file_state, md_ctx, atlas);
    }
    show_diff_viewer(ui, palette, diff_path, diff_rows)
}

fn show_panel_header(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    icon_name: IconName,
    title: &str,
    subtitle: &str,
    close_tooltip: &str,
) -> bool {
    let mut closed = false;
    let header_h = 40.0;
    let (h_rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), header_h),
        egui::Sense::hover(),
    );
    ui.painter().line_segment(
        [
            Pos2::new(h_rect.left(), h_rect.bottom()),
            Pos2::new(h_rect.right(), h_rect.bottom()),
        ],
        Stroke::new(1.0_f32, palette.line32()),
    );
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(h_rect.shrink2(Vec2::new(12.0, 0.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                icons::draw_icon(
                    ui.painter(),
                    ico_r,
                    icon_name,
                    Color32::from_rgba_unmultiplied(palette.fg.r, palette.fg.g, palette.fg.b, 190),
                );
                let title_resp = ui.label(
                    RichText::new(title)
                        .font(crate::theme_sync::font_bold(15.0))
                        .color(palette.fg32()),
                );
                // Clip subtitle strictly BEFORE the right-hand close button (`32px`) so long
                // file paths never overlap `×`.
                let sub_left = title_resp.rect.right() + 8.0;
                let sub_max_r = h_rect.right() - 42.0;
                if !subtitle.is_empty() && sub_max_r > sub_left + 16.0 {
                    let sub_rect = Rect::from_min_max(
                        Pos2::new(sub_left, h_rect.top()),
                        Pos2::new(sub_max_r, h_rect.bottom()),
                    );
                    let clipped = ui
                        .painter()
                        .with_clip_rect(sub_rect.intersect(ui.clip_rect()));
                    clipped.text(
                        Pos2::new(sub_rect.left(), sub_rect.center().y),
                        Align2::LEFT_CENTER,
                        subtitle,
                        FontId::monospace(12.0),
                        palette.mute32(),
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(
                        ui,
                        IconName::Close,
                        Vec2::splat(26.0),
                        14.0,
                        false,
                        palette,
                        close_tooltip,
                    )
                    .clicked()
                    {
                        closed = true;
                    }
                });
            });
        },
    );
    closed
}

fn show_diff_viewer(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    diff_path: Option<&str>,
    rows: &[DiffRow],
) -> Option<DiffPaneAction> {
    let mut action = None;
    let subtitle = diff_path.unwrap_or("");
    if show_panel_header(
        ui,
        palette,
        IconName::GitDiff,
        "Uncommitted changes",
        subtitle,
        "Hide diff pane",
    ) {
        action = Some(DiffPaneAction::CloseDiff);
    }

    if diff_path.is_none() {
        Frame::new()
            .inner_margin(Margin::symmetric(14, 14))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Select a changed file on the right to see its diff.")
                        .size(13.5)
                        .color(palette.mute32()),
                );
            });
        return action;
    }

    if rows.is_empty() {
        Frame::new()
            .inner_margin(Margin::symmetric(14, 14))
            .show(ui, |ui| {
                ui.label(
                    RichText::new("No textual changes in this file.")
                        .size(13.5)
                        .color(palette.mute32()),
                );
            });
        return action;
    }

    let mono_font = FontId::monospace(12.5);
    let row_h = 19.0_f32;
    let gutter_w = 42.0_f32;
    let avail_w = ui.available_width().max(320.0);

    ScrollArea::both()
        .id_salt(("diff_scroll", diff_path))
        .auto_shrink([false, false])
        .show_rows(ui, row_h, rows.len(), |ui, row_range| {
            let side_w = ((avail_w - gutter_w * 2.0 - 1.0) * 0.5).max(200.0);
            let total_w = (gutter_w + side_w) * 2.0 + 1.0;
            let outer_clip = ui.clip_rect();

            for idx in row_range {
                let Some(row) = rows.get(idx) else {
                    continue;
                };
                match row {
                    DiffRow::Hunk(text) | DiffRow::Notice(text) => {
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(total_w, row_h + 2.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().rect_filled(rect, 0, palette.bg2_32());
                        ui.painter().text(
                            Pos2::new(rect.left() + 12.0, rect.center().y),
                            Align2::LEFT_CENTER,
                            text,
                            mono_font.clone(),
                            palette.mute32(),
                        );
                    }
                    DiffRow::Pair {
                        lnum,
                        left,
                        rnum,
                        right,
                        context,
                    } => {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::new(total_w, row_h), egui::Sense::hover());
                        let p = ui.painter();

                        let ln_rect = Rect::from_min_size(rect.min, Vec2::new(gutter_w, row_h));
                        let lcode_rect = Rect::from_min_size(
                            Pos2::new(ln_rect.right(), rect.top()),
                            Vec2::new(side_w, row_h),
                        );
                        let mid_x = lcode_rect.right();
                        let rn_rect = Rect::from_min_size(
                            Pos2::new(mid_x + 1.0, rect.top()),
                            Vec2::new(gutter_w, row_h),
                        );
                        let rcode_rect = Rect::from_min_size(
                            Pos2::new(rn_rect.right(), rect.top()),
                            Vec2::new(side_w, row_h),
                        );

                        // Center divider line between old and new columns
                        p.line_segment(
                            [
                                Pos2::new(mid_x, rect.top()),
                                Pos2::new(mid_x, rect.bottom()),
                            ],
                            Stroke::new(1.0_f32, palette.line32()),
                        );

                        // Left cell (.del or .nil or context)
                        if let Some(ln) = lnum {
                            p.with_clip_rect(ln_rect.intersect(outer_clip)).text(
                                Pos2::new(ln_rect.right() - 8.0, ln_rect.center().y),
                                Align2::RIGHT_CENTER,
                                ln.to_string(),
                                mono_font.clone(),
                                palette.mute32(),
                            );
                        }
                        if let Some(code) = left {
                            if !*context {
                                p.rect_filled(lcode_rect, 0, palette.del32());
                                p.rect_filled(
                                    Rect::from_min_size(lcode_rect.min, Vec2::new(3.0, row_h)),
                                    0,
                                    palette.delbar32(),
                                );
                            }
                            let job = highlight_code_job(code, &mono_font, palette);
                            let galley = p.layout_job(job);
                            let code_clip = lcode_rect
                                .shrink2(Vec2::new(4.0, 0.0))
                                .intersect(outer_clip);
                            p.with_clip_rect(code_clip).galley(
                                Pos2::new(lcode_rect.left() + 8.0, lcode_rect.top() + 1.5),
                                galley,
                                palette.fg32(),
                            );
                        } else if !*context {
                            draw_diagonal_hatch(
                                &p.with_clip_rect(outer_clip),
                                lcode_rect,
                                palette.line32(),
                            );
                        }

                        // Right cell (.add or .nil or context)
                        if let Some(rn) = rnum {
                            p.with_clip_rect(rn_rect.intersect(outer_clip)).text(
                                Pos2::new(rn_rect.right() - 8.0, rn_rect.center().y),
                                Align2::RIGHT_CENTER,
                                rn.to_string(),
                                mono_font.clone(),
                                palette.mute32(),
                            );
                        }
                        if let Some(code) = right {
                            if !*context {
                                p.rect_filled(rcode_rect, 0, palette.add32());
                                p.rect_filled(
                                    Rect::from_min_size(rcode_rect.min, Vec2::new(3.0, row_h)),
                                    0,
                                    palette.addbar32(),
                                );
                            }
                            let job = highlight_code_job(code, &mono_font, palette);
                            let galley = p.layout_job(job);
                            let code_clip = rcode_rect
                                .shrink2(Vec2::new(4.0, 0.0))
                                .intersect(outer_clip);
                            p.with_clip_rect(code_clip).galley(
                                Pos2::new(rcode_rect.left() + 8.0, rcode_rect.top() + 1.5),
                                galley,
                                palette.fg32(),
                            );
                        } else if !*context {
                            draw_diagonal_hatch(
                                &p.with_clip_rect(outer_clip),
                                rcode_rect,
                                palette.line32(),
                            );
                        }
                    }
                }
            }
        });

    action
}

fn show_file_viewer(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    state: &mut FileViewerState,
    md_ctx: Option<MdRenderCtx<'_>>,
    atlas: &IconAtlas,
) -> Option<DiffPaneAction> {
    let mut action = None;
    let image_only_path = state.image_path.clone();
    let title = if let Some(ref img_p) = image_only_path {
        img_p
            .rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or("Image preview")
            .to_string()
    } else {
        state
            .preview
            .as_ref()
            .map_or("File preview", |p| p.name.as_str())
            .to_string()
    };
    let full_path = if let Some(ref img_p) = image_only_path {
        img_p.clone()
    } else {
        state
            .preview
            .as_ref()
            .map_or("", |p| p.path.as_str())
            .to_string()
    };
    let is_md = image_only_path.is_none()
        && (title.to_ascii_lowercase().ends_with(".md")
            || title.to_ascii_lowercase().ends_with(".markdown"));

    let table = if image_only_path.is_none() {
        file_editor::table_delimiter(&title)
    } else {
        None
    };
    let has_preview = is_md || table.is_some();

    let header_h = 44.0;
    let (h_rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), header_h),
        egui::Sense::hover(),
    );
    ui.painter().line_segment(
        [
            Pos2::new(h_rect.left(), h_rect.bottom()),
            Pos2::new(h_rect.right(), h_rect.bottom()),
        ],
        Stroke::new(1.0_f32, palette.line32()),
    );

    ui.scope_builder(
        egui::UiBuilder::new().max_rect(h_rect.shrink2(Vec2::new(12.0, 2.0))),
        |ui| {
            ui.horizontal_centered(|ui| {
                let (ico_r, _) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::hover());
                icons::draw_icon(ui.painter(), ico_r, IconName::File, palette.fg32());
                let right_reserve = if has_preview { 320.0 } else { 224.0 };
                let title_w = (h_rect.width() - right_reserve - 44.0).max(80.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(title_w, 36.0),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new(&title)
                                    .font(crate::theme_sync::font_bold(13.5))
                                    .color(palette.fg32()),
                            )
                            .truncate(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&full_path)
                                    .monospace()
                                    .size(10.5)
                                    .color(palette.mute32()),
                            )
                            .truncate(),
                        );
                    },
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::icon_button(
                        ui,
                        IconName::Close,
                        Vec2::splat(26.0),
                        14.0,
                        false,
                        palette,
                        "Close file viewer",
                    )
                    .clicked()
                    {
                        state.close();
                        action = Some(DiffPaneAction::CloseFile);
                    }

                    if !full_path.is_empty()
                        && ui
                            .button(RichText::new("Insert path").size(12.0))
                            .on_hover_text("Insert this file path into active terminal / agent")
                            .clicked()
                    {
                        action = Some(DiffPaneAction::InsertFilePath(full_path.clone()));
                    }

                    if image_only_path.is_none() && !full_path.is_empty() {
                        if ui.button(RichText::new("Edit").size(12.0)).clicked() {
                            action = Some(DiffPaneAction::Edit(full_path.clone()));
                        }
                        if let Some(tool) = file_editor::open_with_buttons(ui, atlas) {
                            action = Some(DiffPaneAction::OpenWith(tool, full_path.clone()));
                        }
                    }

                    if has_preview {
                        Frame::new()
                            .fill(palette.bg2_32())
                            .stroke(Stroke::new(1.0_f32, palette.line32()))
                            .corner_radius(CornerRadius::same(7))
                            .inner_margin(Margin::symmetric(3, 2))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 2.0;
                                    for (m, lbl) in [
                                        (FileViewMode::Rendered, "Rendered"),
                                        (FileViewMode::Raw, "Raw"),
                                    ] {
                                        let active = state.mode == m;
                                        let btn = egui::Button::new(
                                            RichText::new(lbl).size(11.5).color(if active {
                                                palette.fg32()
                                            } else {
                                                palette.mute32()
                                            }),
                                        )
                                        .fill(if active {
                                            palette.bg3_32()
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .stroke(if active {
                                            Stroke::new(1.0_f32, palette.line32())
                                        } else {
                                            Stroke::NONE
                                        })
                                        .corner_radius(CornerRadius::same(5));
                                        if ui.add(btn).clicked() {
                                            state.mode = m;
                                        }
                                    }
                                });
                            });
                    }
                });
            });
        },
    );

    if state.loading {
        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.label(RichText::new("Loading file preview...").color(palette.mute32()));
        });
        return action;
    }

    if let Some(ref err) = state.error {
        Frame::new().inner_margin(Margin::same(14)).show(ui, |ui| {
            ui.label(RichText::new(err).color(palette.delbar32()));
        });
        return action;
    }

    if let Some(ref img_p) = image_only_path {
        ScrollArea::both()
            .id_salt(("file_img", img_p))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(20, 16))
                    .show(ui, |ui| match state.images.entries.get(img_p) {
                        Some(MdImageEntry::Ready { texture, size }) => {
                            let max_w = ui.available_width().clamp(160.0, 960.0);
                            let max_h = 680.0_f32;
                            let [iw, ih] = *size;
                            let scale = (max_w / iw.max(1) as f32)
                                .min(max_h / ih.max(1) as f32)
                                .min(1.0);
                            let draw_size = Vec2::new(
                                (iw as f32 * scale).round().max(1.0),
                                (ih as f32 * scale).round().max(1.0),
                            );
                            ui.add(
                                egui::Image::new((texture.id(), draw_size))
                                    .corner_radius(CornerRadius::same(6)),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!("{iw} × {ih} px"))
                                    .monospace()
                                    .size(11.0)
                                    .color(palette.mute32()),
                            );
                        }
                        Some(MdImageEntry::Loading) | None => {
                            ui.label(RichText::new("Loading image...").color(palette.mute32()));
                        }
                        Some(MdImageEntry::Failed(err)) => {
                            ui.label(
                                RichText::new(format!("Could not decode image: {err}"))
                                    .color(palette.delbar32()),
                            );
                        }
                    });
            });
        return action;
    }

    let Some(ref preview) = state.preview else {
        return action;
    };

    if let Some(delimiter) = table.filter(|_| state.mode == FileViewMode::Rendered) {
        file_editor::show_table(ui, palette, &preview.content, delimiter);
    } else if is_md && state.mode == FileViewMode::Rendered {
        ScrollArea::vertical()
            .id_salt(("file_md", &preview.path))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                Frame::new()
                    .inner_margin(Margin::symmetric(20, 16))
                    .show(ui, |ui| {
                        let base_path = preview.path.clone();
                        let md_text = preview.content.clone();
                        let truncated = preview.truncated;
                        let url_opt = crate::markdown::show_markdown_with_images(
                            ui,
                            &md_text,
                            palette,
                            &base_path,
                            Some(&mut state.images),
                            &mut |cache, resolved| {
                                cache.insert_loading(resolved.to_string());
                                if let Some(ref mctx) = md_ctx {
                                    let r_c = mctx.rest.clone();
                                    let s_c = mctx.session_id.to_string();
                                    let p_c = resolved.to_string();
                                    let tx_c = mctx.tx.clone();
                                    let ctx_c = mctx.ctx.clone();
                                    let mut roots = Vec::new();
                                    if let Some(parent) = std::path::Path::new(&base_path)
                                        .parent()
                                        .and_then(|d| d.to_str())
                                        .filter(|s| !s.is_empty())
                                    {
                                        roots.push(parent.to_string());
                                    }
                                    if let Some(cwd) = mctx.session_cwd
                                        && !cwd.trim().is_empty()
                                    {
                                        roots.push(cwd.to_string());
                                    }
                                    mctx.rt.spawn(async move {
                                        let res = fetch_image_with_loopback_fallback(
                                            &r_c, &s_c, &p_c, roots,
                                        )
                                        .await;
                                        let _ = tx_c.send(
                                            crate::git_dock::GitDockEvent::MdImageLoaded {
                                                session_id: s_c,
                                                path: p_c,
                                                res,
                                            },
                                        );
                                        ctx_c.request_repaint();
                                    });
                                }
                            },
                        );
                        if let Some(url) = url_opt {
                            action = Some(DiffPaneAction::OpenUrl(url));
                        }
                        if truncated {
                            ui.add_space(6.0);
                            Frame::new()
                                .fill(palette.bg2_32())
                                .inner_margin(Margin::symmetric(8, 4))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("Preview truncated at 2 MiB")
                                            .monospace()
                                            .size(11.5)
                                            .color(palette.mute32()),
                                    );
                                });
                        }
                    });
            });
    } else {
        let lines: Vec<&str> = preview.content.lines().collect();
        let line_h = 19.0_f32;
        let mono_font = FontId::monospace(12.5);
        let max_lines = lines.len().min(MAX_RENDERED_ROWS);
        let avail_w = ui.available_width().max(240.0);

        ScrollArea::both()
            .id_salt(("file_raw", &preview.path))
            .auto_shrink([false, false])
            .show_rows(ui, line_h, max_lines, |ui, range| {
                for idx in range {
                    let text_line = lines.get(idx).copied().unwrap_or("");
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(avail_w, line_h), egui::Sense::hover());
                    let p = ui.painter();
                    p.text(
                        Pos2::new(rect.left() + 36.0, rect.center().y),
                        Align2::RIGHT_CENTER,
                        (idx + 1).to_string(),
                        mono_font.clone(),
                        palette.mute32(),
                    );
                    let job = highlight_code_job(text_line, &mono_font, palette);
                    let galley = p.layout_job(job);
                    p.galley(
                        Pos2::new(rect.left() + 48.0, rect.top() + 1.5),
                        galley,
                        palette.fg32(),
                    );
                }
            });
    }

    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_additions_and_deletions_within_hunk() {
        let diff = "@@ -10,3 +10,3 @@\n ctx\n-old line\n+new line\n+extra\n end\n";
        let rows = parse_side_by_side_diff(diff);
        assert!(matches!(rows[0], DiffRow::Hunk(_)));
        assert_eq!(
            rows[1],
            DiffRow::Pair {
                lnum: Some(10),
                left: Some("ctx".into()),
                rnum: Some(10),
                right: Some("ctx".into()),
                context: true
            }
        );
        assert_eq!(
            rows[2],
            DiffRow::Pair {
                lnum: Some(11),
                left: Some("old line".into()),
                rnum: Some(11),
                right: Some("new line".into()),
                context: false
            }
        );
        assert_eq!(
            rows[3],
            DiffRow::Pair {
                lnum: None,
                left: None,
                rnum: Some(12),
                right: Some("extra".into()),
                context: false
            }
        );
    }
}
