//! Optional bottom command composer matching `web/src/composer.ts` and `.composer` in CSS:
//! context chips (folder, branch, changes), flat prompt with inline ghost, Tab completion menu,
//! and monospace keyboard hint.

use crate::git_dock::push_history;
use crate::icons::{self, IconName};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, CornerRadius, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke, TextEdit, Vec2,
};
use oxidite_client::{CompleteResponse, CompletionItem, RestClient};
use std::collections::VecDeque;
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

pub enum ComposerEvent {
    CompletionsLoaded {
        seq: u64,
        res: Result<CompleteResponse, String>,
    },
}

#[derive(Debug, Default, Clone)]
pub struct ComposerContext {
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub files: usize,
    pub add: u32,
    pub del: u32,
}

#[derive(Debug, Default)]
pub struct ComposerOutput {
    pub send: Option<Vec<u8>>,
    pub submitted_cmd: Option<String>,
    pub open_changes: bool,
    pub has_focus: bool,
}

pub struct ComposerState {
    pub visible: bool,
    pub buffer: String,
    pub history: VecDeque<String>,
    pub history_cursor: Option<usize>,
    pub completions: Vec<CompletionItem>,
    pub replace_start: usize,
    pub replace_end: usize,
    pub selected_idx: usize,
    pub req_seq: u64,
    pub last_height: f32,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            visible: true,
            buffer: String::new(),
            history: VecDeque::new(),
            history_cursor: None,
            completions: Vec::new(),
            replace_start: 0,
            replace_end: 0,
            selected_idx: 0,
            req_seq: 0,
            last_height: 82.0,
        }
    }
}

impl ComposerState {
    pub fn apply_event(&mut self, ev: ComposerEvent) {
        let ComposerEvent::CompletionsLoaded { seq, res } = ev;
        if seq != self.req_seq {
            return;
        }
        if let Ok(resp) = res {
            self.replace_start = resp.replace_start;
            self.replace_end = resp.replace_end;
            self.completions = resp.candidates;
            self.selected_idx = 0;
        }
    }

    pub fn apply_completion(&mut self, idx: usize) {
        let Some(item) = self.completions.get(idx) else {
            return;
        };
        let chars: Vec<char> = self.buffer.chars().collect();
        let start = self.replace_start.min(chars.len());
        let end = self.replace_end.clamp(start, chars.len());
        let prefix: String = chars[..start].iter().collect();
        let suffix: String = chars[end..].iter().collect();
        self.buffer = format!("{prefix}{}{suffix}", item.value);
        self.completions.clear();
    }

    /// Suggests inline ghost text from command history or current completion candidate.
    #[must_use]
    pub fn ghost_text(&self) -> Option<String> {
        if self.buffer.is_empty() || self.buffer.contains('\n') {
            return None;
        }
        let lower = self.buffer.to_ascii_lowercase();
        if let Some(cand) = self.completions.get(self.selected_idx) {
            let chars: Vec<char> = self.buffer.chars().collect();
            let start = self.replace_start.min(chars.len());
            let end = self.replace_end.clamp(start, chars.len());
            if end == chars.len() {
                let typed: String = chars[start..end].iter().collect();
                if cand
                    .value
                    .to_ascii_lowercase()
                    .starts_with(&typed.to_ascii_lowercase())
                    && cand.value.len() > typed.len()
                {
                    let suffix = &cand.value[typed.len()..];
                    return Some(suffix.to_string());
                }
            }
        }
        self.history.iter().rev().find_map(|h| {
            if h.len() > self.buffer.len() && h.to_ascii_lowercase().starts_with(&lower) {
                Some(h[self.buffer.len()..].to_string())
            } else {
                None
            }
        })
    }

    /// Renders `.composer` with chips, borderless prompt, completion menu, and hint line.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: &UiPalette,
        context: &ComposerContext,
        session_id: Option<&str>,
        session_healthy: bool,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<ComposerEvent>,
        ctx: &egui::Context,
    ) -> ComposerOutput {
        let mut out = ComposerOutput::default();
        if !self.visible {
            return out;
        }

        // Top 1px border + bg2 composer surface matching `.composer`
        let frame_resp = Frame::new()
            .fill(palette.bg2_32())
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;

                    // .chips row (folder | branch | N files +add -del)
                    if context.folder.is_some() || context.branch.is_some() || context.files > 0 {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some(ref folder) = context.folder {
                                draw_chip(ui, palette, IconName::Folder, folder, false, false);
                            }
                            if let Some(ref branch) = context.branch {
                                draw_chip(ui, palette, IconName::Branch, branch, true, false);
                            }
                            if (context.branch.is_some() || context.files > 0)
                                && draw_changes_chip(
                                    ui,
                                    palette,
                                    context.files,
                                    context.add,
                                    context.del,
                                )
                                .clicked()
                            {
                                out.open_changes = true;
                            }
                        });
                    }

                    // Flat borderless prompt editor + subtle accent bar (no emoji/glyph prefix)
                    ui.horizontal(|ui| {
                        let prompt_col = if session_healthy {
                            palette.acc2_32()
                        } else {
                            palette.warn32()
                        };
                        let (bar_r, _) =
                            ui.allocate_exact_size(Vec2::new(3.0, 18.0), Sense::hover());
                        ui.painter().rect_filled(
                            Rect::from_center_size(bar_r.center(), Vec2::new(2.0, 14.0)),
                            CornerRadius::same(1),
                            prompt_col,
                        );

                        let ed_w = ui.available_width().max(120.0);
                        let resp = ui.add_sized(
                            Vec2::new(ed_w, 22.0),
                            TextEdit::multiline(&mut self.buffer)
                                .desired_rows(1)
                                .hint_text("Run a command")
                                .frame(false)
                                .font(egui::TextStyle::Monospace),
                        );
                        if let Some(ghost_suffix) = self.ghost_text() {
                            let galley = ui.painter().layout_no_wrap(
                                self.buffer.clone(),
                                egui::FontId::monospace(13.0),
                                palette.fg32(),
                            );
                            let gx = resp.rect.left() + galley.size().x + 2.0;
                            if gx + 12.0 < resp.rect.right() {
                                ui.painter().text(
                                    Pos2::new(gx, resp.rect.top() + 3.0),
                                    egui::Align2::LEFT_TOP,
                                    ghost_suffix,
                                    egui::FontId::monospace(13.0),
                                    egui::Color32::from_rgba_unmultiplied(
                                        palette.mute.r,
                                        palette.mute.g,
                                        palette.mute.b,
                                        140,
                                    ),
                                );
                            }
                        }

                        if resp.has_focus() {
                            out.has_focus = true;
                            let (enter, shift, tab, esc, right_accept, up, down) = ui.input(|i| {
                                (
                                    i.key_pressed(Key::Enter),
                                    i.modifiers.shift,
                                    i.key_pressed(Key::Tab),
                                    i.key_pressed(Key::Escape),
                                    i.key_pressed(Key::ArrowRight),
                                    i.key_pressed(Key::ArrowUp),
                                    i.key_pressed(Key::ArrowDown),
                                )
                            });
                            if esc {
                                if !self.completions.is_empty() {
                                    self.completions.clear();
                                } else {
                                    resp.surrender_focus();
                                    out.has_focus = false;
                                }
                            } else if enter && !shift {
                                while self.buffer.ends_with('\n') || self.buffer.ends_with('\r') {
                                    self.buffer.pop();
                                }
                                let cmd = self.buffer.clone();
                                push_history(&mut self.history, &cmd);
                                self.history_cursor = None;
                                self.buffer.clear();
                                self.completions.clear();
                                let mut payload = cmd.replace('\n', "\r").into_bytes();
                                payload.push(b'\r');
                                out.submitted_cmd = (!cmd.trim().is_empty()).then_some(cmd);
                                out.send = Some(payload);
                            } else if right_accept
                                && self.buffer.chars().count() > 0
                                && let Some(g) = self.ghost_text()
                                && self.completions.is_empty()
                            {
                                self.buffer.push_str(&g);
                            } else if tab {
                                if self.completions.len() == 1 {
                                    self.apply_completion(0);
                                } else if !self.completions.is_empty() {
                                    self.apply_completion(self.selected_idx);
                                } else if let (Some(sid), Some(r)) = (session_id, rest) {
                                    self.req_seq += 1;
                                    let seq = self.req_seq;
                                    let line = self.buffer.clone();
                                    let cursor = line.chars().count();
                                    let r_c = r.clone();
                                    let s_c = sid.to_string();
                                    let tx_c = tx.clone();
                                    let ctx_c = ctx.clone();
                                    rt.spawn(async move {
                                        let res = r_c
                                            .complete(&s_c, &line, cursor)
                                            .await
                                            .map_err(|e| e.to_string());
                                        let _ = tx_c
                                            .send(ComposerEvent::CompletionsLoaded { seq, res });
                                        ctx_c.request_repaint();
                                    });
                                }
                            } else if up {
                                if !self.completions.is_empty() {
                                    self.selected_idx = self.selected_idx.saturating_sub(1);
                                } else if !self.history.is_empty() {
                                    let next = match self.history_cursor {
                                        None => self.history.len() - 1,
                                        Some(idx) => idx.saturating_sub(1),
                                    };
                                    self.history_cursor = Some(next);
                                    if let Some(h) = self.history.get(next) {
                                        self.buffer = h.clone();
                                    }
                                }
                            } else if down {
                                if !self.completions.is_empty() {
                                    if self.selected_idx + 1 < self.completions.len().min(8) {
                                        self.selected_idx += 1;
                                    }
                                } else if let Some(idx) = self.history_cursor {
                                    if idx + 1 < self.history.len() {
                                        let next = idx + 1;
                                        self.history_cursor = Some(next);
                                        if let Some(h) = self.history.get(next) {
                                            self.buffer = h.clone();
                                        }
                                    } else {
                                        self.history_cursor = None;
                                        self.buffer.clear();
                                    }
                                }
                            }
                        }
                    });

                    // .hint line
                    ui.label(
                        RichText::new("tab autocomplete · enter run · shift+enter new line")
                            .monospace()
                            .size(11.0)
                            .color(egui::Color32::from_rgba_unmultiplied(
                                palette.mute.r,
                                palette.mute.g,
                                palette.mute.b,
                                210,
                            )),
                    );
                });
            })
            .response;

        let r = frame_resp.rect;
        if r.height() >= 48.0 {
            self.last_height = r.height();
        }
        ui.painter().line_segment(
            [Pos2::new(r.left(), r.top()), Pos2::new(r.right(), r.top())],
            Stroke::new(1.0_f32, palette.line32()),
        );

        // Floating autocomplete popup cleanly anchored right ABOVE `.composer`
        if !self.completions.is_empty() {
            let pop_w = (r.width() - 24.0).clamp(220.0, 560.0);
            let rows_n = self.completions.len().min(8) as f32;
            let pop_h = rows_n * 24.0 + 14.0;
            let pop_pos = Pos2::new(r.left() + 12.0, (r.top() - pop_h - 6.0).max(46.0));
            let mut pick = None;
            egui::Area::new(ui.id().with("composer-completions-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pop_pos)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(palette.bg2_32())
                        .stroke(Stroke::new(1.0_f32, palette.line32()))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            for (i, item) in self.completions.iter().take(8).enumerate() {
                                let active = i == self.selected_idx;
                                let (ir, iresp) =
                                    ui.allocate_exact_size(Vec2::new(pop_w, 24.0), Sense::click());
                                if active || iresp.hovered() {
                                    ui.painter().rect_filled(
                                        ir,
                                        CornerRadius::same(5),
                                        palette.bg3_32(),
                                    );
                                }
                                let kind_col = match item.kind.as_str() {
                                    "dir" => palette.acc32(),
                                    "branch" => palette.addbar32(),
                                    "cmd" => palette.acc2_32(),
                                    _ => palette.mute32(),
                                };
                                let badge_r = Rect::from_min_size(
                                    Pos2::new(ir.left() + 6.0, ir.top() + 3.0),
                                    Vec2::new(48.0, 18.0),
                                );
                                ui.painter().rect_filled(
                                    badge_r,
                                    CornerRadius::same(4),
                                    palette.bg32(),
                                );
                                ui.painter().rect_stroke(
                                    badge_r,
                                    CornerRadius::same(4),
                                    Stroke::new(1.0_f32, palette.line32()),
                                    egui::StrokeKind::Middle,
                                );
                                ui.painter().text(
                                    badge_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    item.kind.to_ascii_uppercase(),
                                    egui::FontId::monospace(9.5),
                                    kind_col,
                                );
                                ui.painter().text(
                                    Pos2::new(badge_r.right() + 8.0, ir.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    &item.display,
                                    egui::FontId::monospace(12.0),
                                    palette.fg32(),
                                );
                                if iresp.clicked() {
                                    pick = Some(i);
                                }
                            }
                        });
                });
            if let Some(i) = pick {
                self.apply_completion(i);
            }
        }

        out
    }
}

fn draw_chip(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    icon_name: IconName,
    text: &str,
    green_branch: bool,
    clickable: bool,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::monospace(11.0),
        if green_branch {
            palette.addbar32()
        } else {
            palette.fg32()
        },
    );
    let w = (galley.size().x + 28.0).min(ui.available_width().max(80.0));
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), sense);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(5), palette.bg3_32());
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(
            1.0_f32,
            if clickable && resp.hovered() {
                palette.mute32()
            } else {
                palette.line32()
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 11.0, rect.center().y),
        Vec2::splat(11.0),
    );
    icons::draw_icon(
        ui.painter(),
        ico_rect,
        icon_name,
        if green_branch {
            palette.addbar32()
        } else {
            palette.mute32()
        },
    );
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5),
            galley,
            palette.fg32(),
        );
    if clickable {
        resp.on_hover_text("Show changes")
    } else {
        resp
    }
}

fn draw_changes_chip(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    files: usize,
    add: u32,
    del: u32,
) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::monospace(11.0);
    job.append(
        &format!("{files} "),
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: palette.fg32(),
            ..Default::default()
        },
    );
    job.append(
        "· ",
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: palette.mute32(),
            ..Default::default()
        },
    );
    job.append(
        &format!("+{add} "),
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: palette.addbar32(),
            ..Default::default()
        },
    );
    job.append(
        &format!("-{del}"),
        0.0,
        egui::TextFormat {
            font_id: font,
            color: palette.delbar32(),
            ..Default::default()
        },
    );
    let galley = ui.painter().layout_job(job);
    let w = (galley.size().x + 28.0).min(ui.available_width().max(80.0));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    ui.painter()
        .rect_filled(rect, CornerRadius::same(5), palette.bg3_32());
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(5),
        Stroke::new(
            1.0_f32,
            if resp.hovered() {
                palette.mute32()
            } else {
                palette.line32()
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 11.0, rect.center().y),
        Vec2::splat(11.0),
    );
    icons::draw_icon(ui.painter(), ico_rect, IconName::File, palette.mute32());
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5),
            galley,
            palette.fg32(),
        );
    resp.on_hover_text("Show changes")
}
