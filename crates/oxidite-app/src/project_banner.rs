//! Native egui Project Detection & Codebase Scanner welcome banner.
//!
//! Transcoded 1-to-1 from `web/src/wordmark.ts`, `web/src/project-banner.ts`, and
//! `web/src/project-banner.css`. Renders the open-top U-frame with offset-shadow block ASCII
//! wordmark, clickable quick commands, and the `Oxidite Project Report` table above a fresh shell.

use crate::theme_sync;
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, RichText, Sense,
    Stroke, Vec2,
};
use oxidite_client::ProjectReport;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerAction {
    NewSession,
    BrowseFiles,
    GitPull,
    GitPush,
    ManageDevices,
    Dismiss,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FittedWordmark {
    pub text: String,
    pub is_art: bool,
    pub font_size: u32, // tenths of px for deterministic equality
    pub tier: WordmarkTier,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordmarkTier {
    Wide,
    Compact,
    Wrapped,
    Fallback,
}

impl FittedWordmark {
    #[must_use]
    pub fn font_size_px(&self) -> f32 {
        self.font_size as f32 / 10.0
    }
}

fn glyph_rows(ch: char) -> [&'static str; 5] {
    match ch {
        'A' => ["01110", "10001", "11111", "10001", "10001"],
        'B' => ["11110", "10001", "11110", "10001", "11110"],
        'C' => ["01111", "10000", "10000", "10000", "01111"],
        'D' => ["11110", "10001", "10001", "10001", "11110"],
        'E' => ["11111", "10000", "11110", "10000", "11111"],
        'F' => ["11111", "10000", "11110", "10000", "10000"],
        'G' => ["01111", "10000", "10111", "10001", "01111"],
        'H' => ["10001", "10001", "11111", "10001", "10001"],
        'I' => ["11111", "00100", "00100", "00100", "11111"],
        'J' => ["00111", "00010", "00010", "10010", "01100"],
        'K' => ["10001", "10010", "11100", "10010", "10001"],
        'L' => ["10000", "10000", "10000", "10000", "11111"],
        'M' => ["10001", "11011", "10101", "10001", "10001"],
        'N' => ["10001", "11001", "10101", "10011", "10001"],
        'O' => ["01110", "10001", "10001", "10001", "01110"],
        'P' => ["11110", "10001", "11110", "10000", "10000"],
        'Q' => ["01110", "10001", "10001", "10010", "01101"],
        'R' => ["11110", "10001", "11110", "10010", "10001"],
        'S' => ["01111", "10000", "01110", "00001", "11110"],
        'T' => ["11111", "00100", "00100", "00100", "00100"],
        'U' => ["10001", "10001", "10001", "10001", "01110"],
        'V' => ["10001", "10001", "10001", "01010", "00100"],
        'W' => ["10001", "10001", "10101", "11011", "10001"],
        'X' => ["10001", "01010", "00100", "01010", "10001"],
        'Y' => ["10001", "01010", "00100", "00100", "00100"],
        'Z' => ["11111", "00010", "00100", "01000", "11111"],
        '0' => ["01110", "10011", "10101", "11001", "01110"],
        '1' => ["00100", "01100", "00100", "00100", "01110"],
        '2' => ["01110", "10001", "00110", "01000", "11111"],
        '3' => ["11110", "00001", "01110", "00001", "11110"],
        '4' => ["10010", "10010", "11111", "00010", "00010"],
        '5' => ["11111", "10000", "11110", "00001", "11110"],
        '6' => ["01110", "10000", "11110", "10001", "01110"],
        '7' => ["11111", "00010", "00100", "01000", "01000"],
        '8' => ["01110", "10001", "01110", "10001", "01110"],
        '9' => ["01110", "10001", "01111", "00001", "01110"],
        '_' => ["00000", "00000", "00000", "00000", "11111"],
        '.' => ["00000", "00000", "00000", "00000", "00100"],
        _ => ["00000", "00000", "11110", "00000", "00000"],
    }
}

fn build_shadow_art(word: &str, scale_x: usize, gap: usize) -> String {
    const H: usize = 5;
    let mut rows: [Vec<bool>; H] = Default::default();
    for (i, ch) in word.chars().enumerate() {
        let bmp = glyph_rows(ch);
        for (r, bits) in bmp.iter().enumerate() {
            if i > 0 {
                rows[r].extend(std::iter::repeat_n(false, gap));
            }
            for b in bits.bytes() {
                let on = b == b'1';
                rows[r].extend(std::iter::repeat_n(on, scale_x));
            }
        }
    }
    let w = rows[0].len();
    let solid = |r: isize, c: isize| -> bool {
        if r < 0 || c < 0 {
            return false;
        }
        let (ru, cu) = (r as usize, c as usize);
        ru < H && cu < w && rows[ru][cu]
    };
    let shadow = |r: isize, c: isize| -> bool {
        !solid(r, c) && (solid(r - 1, c) || solid(r, c - 1) || solid(r - 1, c - 1))
    };

    let mut lines = Vec::with_capacity(H + 1);
    for r in 0..=(H as isize) {
        let mut line = String::with_capacity(w + 1);
        for c in 0..=(w as isize) {
            if solid(r, c) {
                line.push('█');
            } else if shadow(r, c) {
                let n = shadow(r - 1, c);
                let s = shadow(r + 1, c);
                let ww = shadow(r, c - 1);
                let e = shadow(r, c + 1);
                let from_top = solid(r - 1, c);
                let from_left = solid(r, c - 1);
                let from_diag = solid(r - 1, c - 1);
                let ch = if from_top && from_left {
                    '╔'
                } else if from_top {
                    if !ww && !from_diag {
                        '╚'
                    } else if !e && s {
                        '╗'
                    } else {
                        '═'
                    }
                } else if from_left {
                    if !n && !from_diag {
                        '╗'
                    } else if !s && e {
                        '╚'
                    } else {
                        '║'
                    }
                } else {
                    '╝'
                };
                line.push(ch);
            } else {
                line.push(' ');
            }
        }
        lines.push(line.trim_end().to_string());
    }
    lines.join("\n")
}

fn max_art_cols(art: &str) -> usize {
    art.lines().map(|l| l.chars().count()).max().unwrap_or(1)
}

fn wrap_wordmark_tokens(normalized: &str, max_chars_per_line: usize) -> Vec<String> {
    let tokens: Vec<&str> = normalized
        .split(['-', '_'])
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.is_empty() {
        return vec![normalized.to_string()];
    }
    let mut lines = Vec::new();
    let mut cur = String::new();
    for tok in tokens {
        if tok.len() <= max_chars_per_line {
            if cur.is_empty() {
                cur.push_str(tok);
            } else if cur.len() + 1 + tok.len() <= max_chars_per_line {
                cur.push('-');
                cur.push_str(tok);
            } else {
                lines.push(std::mem::take(&mut cur));
                cur.push_str(tok);
            }
        } else {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
            }
            let chars: Vec<char> = tok.chars().collect();
            for chunk in chars.chunks(max_chars_per_line.max(1)) {
                lines.push(chunk.iter().collect());
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Dynamically fits the FULL project name inside `container_width_px` without truncation.
#[must_use]
pub fn render_wordmark_fitted(raw_name: &str, container_width_px: f32) -> FittedWordmark {
    let trimmed = raw_name.trim();
    if trimmed.is_empty() {
        return FittedWordmark {
            text: "W O R K S P A C E".to_string(),
            is_art: false,
            font_size: 160,
            tier: WordmarkTier::Fallback,
        };
    }

    let upper = trimmed.to_ascii_uppercase();
    let normalized: String = upper.split_whitespace().collect::<Vec<_>>().join("-");
    let is_ascii_supported = normalized
        .bytes()
        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'));
    let avail_px = container_width_px.max(140.0);
    // Monospace character advance ratio (~0.70em including block glyph advance margin)
    const CHAR_RATIO: f32 = 0.70;
    const MAX_FONT: f32 = 12.5;
    const MIN_ART_FONT: f32 = 5.5;

    if !is_ascii_supported {
        let fb = (avail_px / (upper.chars().count().max(8) as f32 * 0.72)).clamp(13.0, 20.0);
        return FittedWordmark {
            text: upper,
            is_art: false,
            font_size: (fb * 10.0).round() as u32,
            tier: WordmarkTier::Fallback,
        };
    }

    let n_len = normalized.len();
    let wide_cols = n_len * 10 + n_len.saturating_sub(1) * 2 + 1;
    let wide_font = avail_px / (wide_cols as f32 * CHAR_RATIO);
    if wide_font >= 7.5 {
        return FittedWordmark {
            text: build_shadow_art(&normalized, 2, 2),
            is_art: true,
            font_size: (wide_font.min(MAX_FONT) * 10.0).round() as u32,
            tier: WordmarkTier::Wide,
        };
    }

    let compact_cols = n_len * 5 + n_len.saturating_sub(1) + 1;
    let compact_font = avail_px / (compact_cols as f32 * CHAR_RATIO);
    if compact_font >= 6.2 {
        return FittedWordmark {
            text: build_shadow_art(&normalized, 1, 1),
            is_art: true,
            font_size: (compact_font.min(MAX_FONT) * 10.0).round() as u32,
            tier: WordmarkTier::Compact,
        };
    }

    let max_cols_min = (avail_px / (MIN_ART_FONT * CHAR_RATIO)).floor() as usize;
    let target_per_line = (max_cols_min.saturating_sub(1) / 6).clamp(6, 18);
    let wrapped = wrap_wordmark_tokens(&normalized, target_per_line);
    if wrapped.len() <= 3 && avail_px >= 210.0 {
        let combined = wrapped
            .iter()
            .map(|l| build_shadow_art(l, 1, 1))
            .collect::<Vec<_>>()
            .join("\n\n");
        let widest = max_art_cols(&combined).max(1);
        let fit_font = avail_px / (widest as f32 * CHAR_RATIO);
        if fit_font >= MIN_ART_FONT {
            return FittedWordmark {
                text: combined,
                is_art: true,
                font_size: (fit_font.min(10.0) * 10.0).round() as u32,
                tier: WordmarkTier::Wrapped,
            };
        }
    }

    let display_title = upper.replace(['-', '_'], " ");
    let fb = (avail_px / 18.0).round().clamp(13.0, 19.0);
    FittedWordmark {
        text: display_title,
        is_art: false,
        font_size: (fb * 10.0).round() as u32,
        tier: WordmarkTier::Fallback,
    }
}

/// Abbreviates `/home/<user>/...` or `C:\Users\<user>\...` to `~/...`.
#[must_use]
pub fn abbreviate_home_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    if let Some(rest) = strip_prefix_home_unix(path) {
        return format!("~{rest}");
    }
    if let Some(rest) = strip_prefix_home_win(path) {
        return format!("~{rest}");
    }
    path.to_string()
}

fn strip_prefix_home_unix(path: &str) -> Option<&str> {
    for prefix in ["/home/", "/Users/"] {
        if let Some(after) = path.strip_prefix(prefix) {
            return match after.find('/') {
                Some(idx) => Some(&after[idx..]),
                None => Some(""),
            };
        }
    }
    None
}

fn strip_prefix_home_win(path: &str) -> Option<&str> {
    let bytes = path.as_bytes();
    if bytes.len() > 9 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        let rest = &path[3..];
        if rest.len() >= 6 && rest[..6].eq_ignore_ascii_case("users\\") {
            let after_users = &rest[6..];
            return match after_users.find('\\') {
                Some(idx) => Some(&after_users[idx..]),
                None => Some(""),
            };
        }
    }
    None
}

/// Renders the project overview banner inside the terminal area and returns any clicked action.
#[allow(clippy::too_many_arguments)]
pub fn show_project_banner(
    ui: &mut egui::Ui,
    pane_id: u64,
    palette: &UiPalette,
    report: Option<&ProjectReport>,
    loading: bool,
    cwd_hint: Option<&str>,
    is_ssh: bool,
    ssh_label: &str,
) -> Option<BannerAction> {
    let mut action = None;
    let is_light =
        u16::from(palette.bg.r) + u16::from(palette.bg.g) + u16::from(palette.bg.b) > 384;
    // Exact Oxidite brand teal matching `web/src/project-banner.css` (`--ox-accent`)
    let accent = if is_light {
        Color32::from_rgb(0x0f, 0x76, 0x6e)
    } else {
        Color32::from_rgb(0x20, 0xd6, 0xc2)
    };
    let fg = palette.fg32();
    let mute = palette.mute32();
    let dim = palette.line32();
    let border_col = Color32::from_rgb(
        ((u16::from(palette.line.r) + u16::from(palette.mute.r)) / 2) as u8,
        ((u16::from(palette.line.g) + u16::from(palette.mute.g)) / 2) as u8,
        ((u16::from(palette.line.b) + u16::from(palette.mute.b)) / 2) as u8,
    );

    let full_w = ui.available_width().clamp(260.0, 920.0);
    let stacked = full_w < 620.0;

    let raw_name = if is_ssh {
        ssh_label
            .split('@')
            .next_back()
            .and_then(|h| h.split(':').next())
            .unwrap_or("SSH")
    } else if let Some(r) = report {
        if r.wordmark.trim().is_empty() {
            r.name.as_str()
        } else {
            r.wordmark.as_str()
        }
    } else if let Some(c) = cwd_hint {
        c.rsplit(['/', '\\'])
            .find(|s| !s.is_empty())
            .unwrap_or("OXIDITE")
    } else {
        "OXIDITE"
    };

    let wm_col_w = if stacked {
        full_w - 32.0
    } else {
        full_w * 0.50 - 38.0
    };
    let wm = render_wordmark_fitted(raw_name, wm_col_w.max(150.0));

    let meta_1 = if is_ssh {
        "Oxidite v0.4.0 · SSH".to_string()
    } else if let Some(r) = report {
        match r.git_branch.as_deref() {
            Some(br) if !br.is_empty() => format!("Oxidite v0.4.0 · branch:{br}"),
            _ => "Oxidite v0.4.0".to_string(),
        }
    } else {
        "Oxidite v0.4.0".to_string()
    };

    let meta_2 = if is_ssh {
        ssh_label.to_string()
    } else if let Some(r) = report {
        abbreviate_home_path(&r.path)
    } else if let Some(c) = cwd_hint {
        abbreviate_home_path(c)
    } else {
        "Local workspace".to_string()
    };

    let status_text = if is_ssh {
        "- Remote SSH session".to_string()
    } else if let Some(r) = report {
        format!("- Scanned repository in {}ms", r.scan_time_ms)
    } else if loading {
        "- Scanning repository...".to_string()
    } else {
        "- Workspace scan unavailable".to_string()
    };

    Frame::new()
        .inner_margin(Margin {
            left: 16,
            right: 16,
            top: 6,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_max_width(full_w);

            // Open-top U-frame (left, bottom, right borders + rounded bottom corners)
            let inner_resp = Frame::new()
                .inner_margin(Margin::symmetric(if stacked { 14 } else { 22 }, 16))
                .show(ui, |ui| {
                    ui.set_width((full_w - 32.0).max(200.0));
                    let render_left = |ui: &mut egui::Ui| {
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 14.0;
                            let font = if wm.is_art {
                                FontId::monospace(wm.font_size_px())
                            } else {
                                theme_sync::font_bold(wm.font_size_px())
                            };
                            ui.add(
                                egui::Label::new(RichText::new(&wm.text).font(font).color(accent))
                                    .wrap_mode(if wm.is_art {
                                        egui::TextWrapMode::Extend
                                    } else {
                                        egui::TextWrapMode::Wrap
                                    }),
                            );
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                ui.label(RichText::new(&meta_1).monospace().size(12.0).color(mute));
                                ui.label(RichText::new(&meta_2).monospace().size(12.0).color(mute));
                            });
                        });
                    };

                    let mut render_right = |ui: &mut egui::Ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Commands")
                                        .font(theme_sync::font_bold(13.0))
                                        .color(accent),
                                );
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (xr, xresp) =
                                        ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                                    if xresp.hovered() {
                                        ui.painter().rect_filled(
                                            xr,
                                            CornerRadius::same(3),
                                            palette.bg3_32(),
                                        );
                                    }
                                    ui.painter().text(
                                        xr.center(),
                                        egui::Align2::CENTER_CENTER,
                                        "×",
                                        FontId::proportional(13.0),
                                        if xresp.hovered() { fg } else { mute },
                                    );
                                    if xresp.on_hover_text("Hide project banner").clicked() {
                                        action = Some(BannerAction::Dismiss);
                                    }
                                });
                            });

                            let list_resp = ui.horizontal(|ui| {
                                ui.add_space(12.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 4.5;
                                    let cmds = [
                                        (
                                            "new",
                                            "start a local or SSH session",
                                            BannerAction::NewSession,
                                        ),
                                        (
                                            "files",
                                            "browse worktree files & viewer",
                                            BannerAction::BrowseFiles,
                                        ),
                                        (
                                            "pull",
                                            "fast-forward current branch",
                                            BannerAction::GitPull,
                                        ),
                                        (
                                            "push",
                                            "push local commits to remote",
                                            BannerAction::GitPush,
                                        ),
                                        (
                                            "devices",
                                            "manage paired phones & tokens",
                                            BannerAction::ManageDevices,
                                        ),
                                    ];
                                    for (name, desc, act) in cmds {
                                        let row = ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 12.0;
                                            let r_name = ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!("{name:<9}"))
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(mute),
                                                )
                                                .sense(Sense::click()),
                                            );
                                            let r_desc = ui.add(
                                                egui::Label::new(
                                                    RichText::new(desc)
                                                        .monospace()
                                                        .size(12.0)
                                                        .color(Color32::from_rgba_unmultiplied(
                                                            mute.r(),
                                                            mute.g(),
                                                            mute.b(),
                                                            215,
                                                        )),
                                                )
                                                .sense(Sense::click()),
                                            );
                                            if r_name.hovered() || r_desc.hovered() {
                                                ui.ctx().set_cursor_icon(
                                                    egui::CursorIcon::PointingHand,
                                                );
                                            }
                                            if r_name.clicked() || r_desc.clicked() {
                                                action = Some(act);
                                            }
                                        });
                                        let _ = row;
                                    }
                                    ui.add_space(5.0);
                                    ui.label(
                                        RichText::new("tab autocomplete · ctrl+shift+l composer")
                                            .monospace()
                                            .size(11.5)
                                            .color(Color32::from_rgba_unmultiplied(
                                                mute.r(),
                                                mute.g(),
                                                mute.b(),
                                                165,
                                            )),
                                    );
                                });
                            });
                            let lr = list_resp.response.rect;
                            ui.painter().line_segment(
                                [
                                    Pos2::new(lr.left() + 2.0, lr.top() + 2.0),
                                    Pos2::new(lr.left() + 2.0, lr.bottom() - 2.0),
                                ],
                                Stroke::new(1.0_f32, dim),
                            );
                        });
                    };

                    if stacked {
                        render_left(ui);
                        ui.add_space(10.0);
                        render_right(ui);
                    } else {
                        ui.columns(2, |cols| {
                            render_left(&mut cols[0]);
                            render_right(&mut cols[1]);
                        });
                    }
                });

            // Paint open-top U-frame (left, bottom, right edges only)
            let fr = inner_resp.response.rect;
            let rad = 7.0_f32;
            let st = Stroke::new(1.0_f32, border_col);
            ui.painter().line_segment(
                [
                    Pos2::new(fr.left(), fr.top()),
                    Pos2::new(fr.left(), fr.bottom() - rad),
                ],
                st,
            );
            ui.painter().line_segment(
                [
                    Pos2::new(fr.right(), fr.top()),
                    Pos2::new(fr.right(), fr.bottom() - rad),
                ],
                st,
            );
            ui.painter().line_segment(
                [
                    Pos2::new(fr.left() + rad, fr.bottom()),
                    Pos2::new(fr.right() - rad, fr.bottom()),
                ],
                st,
            );
            // Smooth bottom corners
            ui.painter().line_segment(
                [
                    Pos2::new(fr.left(), fr.bottom() - rad),
                    Pos2::new(fr.left() + rad, fr.bottom()),
                ],
                st,
            );
            ui.painter().line_segment(
                [
                    Pos2::new(fr.right(), fr.bottom() - rad),
                    Pos2::new(fr.right() - rad, fr.bottom()),
                ],
                st,
            );

            ui.add_space(12.0);
            ui.label(RichText::new(&status_text).monospace().size(12.5).color(fg));

            if let Some(r) = report
                && !is_ssh
            {
                ui.add_space(12.0);
                let rule_w = (full_w - 32.0).clamp(240.0, 560.0);
                ui.label(
                    RichText::new("Oxidite Project Report")
                        .font(theme_sync::font_bold(13.0))
                        .color(accent),
                );
                let (hr1, _) = ui.allocate_exact_size(Vec2::new(rule_w, 8.0), Sense::hover());
                ui.painter().line_segment(
                    [
                        Pos2::new(hr1.left(), hr1.center().y),
                        Pos2::new(hr1.right(), hr1.center().y),
                    ],
                    Stroke::new(1.0_f32, dim),
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Project")
                        .font(theme_sync::font_bold(12.5))
                        .color(accent),
                );
                let (hr2, _) = ui.allocate_exact_size(Vec2::new(rule_w, 8.0), Sense::hover());
                ui.painter().line_segment(
                    [
                        Pos2::new(hr2.left(), hr2.center().y),
                        Pos2::new(hr2.right(), hr2.center().y),
                    ],
                    Stroke::new(1.0_f32, dim),
                );
                ui.add_space(4.0);

                egui::Grid::new(("oxidite-proj-report-kv", pane_id))
                    .num_columns(2)
                    .spacing([22.0, 5.0])
                    .show(ui, |ui| {
                        let kv = |ui: &mut egui::Ui, label: &str, val: &str, bold: bool| {
                            ui.label(
                                RichText::new(format!("  {label:<18}"))
                                    .monospace()
                                    .size(12.0)
                                    .color(mute),
                            );
                            let rt = if bold {
                                RichText::new(val)
                                    .font(theme_sync::font_bold(12.0))
                                    .color(fg)
                            } else {
                                RichText::new(val).monospace().size(12.0).color(fg)
                            };
                            ui.add(egui::Label::new(rt).wrap());
                            ui.end_row();
                        };

                        kv(ui, "Name:", &r.name, true);
                        let langs = if !r.languages.is_empty() {
                            r.languages.join(", ")
                        } else {
                            r.language.clone().unwrap_or_default()
                        };
                        if !langs.is_empty() {
                            kv(ui, "Languages:", &langs, true);
                        }
                        if !r.frameworks.is_empty() {
                            kv(ui, "Frameworks & Libs:", &r.frameworks.join(", "), true);
                        }
                        if !r.databases.is_empty() {
                            kv(ui, "Databases:", &r.databases.join(", "), true);
                        }
                        if let Some(ref pm) = r.pkg_manager {
                            kv(ui, "Pkg Manager:", pm, true);
                        }
                        if r.prod_deps.is_some() || r.dev_deps.is_some() {
                            let mut parts = Vec::new();
                            if let Some(p) = r.prod_deps {
                                parts.push(format!("{p} prod"));
                            }
                            if let Some(d) = r.dev_deps {
                                parts.push(format!("{d} dev"));
                            }
                            kv(ui, "Dependencies:", &parts.join(", "), false);
                        }
                        let plus = if r.truncated { "+" } else { "" };
                        kv(ui, "Files:", &format!("{}{plus}", r.files), false);
                        kv(
                            ui,
                            "Directories:",
                            &format!("{}{plus}", r.directories),
                            false,
                        );
                        kv(ui, "Scan Time:", &format!("{}ms", r.scan_time_ms), false);
                    });
            }
        });

    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_long_project_name_without_truncation() {
        let res = render_wordmark_fitted("AI Hardware Accelerator Sub-block", 360.0);
        assert!(!res.text.is_empty());
        assert!(res.font_size_px() >= 5.5);
        assert!(!res.text.contains("AI-HARDW."));
    }

    #[test]
    fn abbreviates_unix_and_windows_home_paths() {
        assert_eq!(
            abbreviate_home_path("/home/akash/Projects/Oxidite"),
            "~/Projects/Oxidite"
        );
        assert_eq!(abbreviate_home_path("/home/akash"), "~");
        assert_eq!(
            abbreviate_home_path(r"C:\Users\akash\Work\Oxidite"),
            r"~\Work\Oxidite"
        );
    }
}
