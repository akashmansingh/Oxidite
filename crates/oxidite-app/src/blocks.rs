//! Warp-style Command Blocks view.
//!
//! Displays each command run via the Composer together with its folder/git context, duration, and
//! live ANSI-colored terminal output extracted cleanly from `oxidite-vt`, keeping bounded memory.

use crate::icons::{self, IconAtlas};
use crate::project_banner::{self, BannerAction};
use crate::terminal_view::TerminalCanvas;
use crate::theme_sync::{self, resolve_vt_color, to_color32};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Frame, Margin, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, Vec2,
    text::{LayoutJob, TextFormat},
};
use oxidite_client::ProjectReport;
use oxidite_theme::Theme;
use oxidite_vt::grid::{Attrs, Color as VtColor, Row};
use std::collections::VecDeque;
use std::time::Instant;

const MAX_BLOCKS: usize = 140;
const MAX_LINES_PER_BLOCK: usize = 800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    pub text: String,
    pub fg: Option<VtColor>,
    pub bg: Option<VtColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedLine {
    pub plain: String,
    pub spans: Vec<StyledSpan>,
    /// Columns used by the row.
    pub width: usize,
    /// The row is full, so the next one may be the same line wrapped.
    pub wraps: bool,
}

#[derive(Debug, Clone)]
pub struct BlockMeta {
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub files: usize,
    pub add: u32,
    pub del: u32,
}

#[derive(Debug, Clone)]
pub struct CommandBlock {
    pub cmd: Option<String>,
    pub started_at: Instant,
    pub start_abs_row: usize,
    pub frozen: bool,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub files: usize,
    pub add: u32,
    pub del: u32,
    pub lines: Vec<RenderedLine>,
    pub omitted_count: usize,
    pub duration_label: String,
}

pub struct CommandBlockList {
    pub entries: VecDeque<CommandBlock>,
    pub pre_command_start_row: usize,
    pub scroll_to_top_req: bool,
    pub scroll_to_bottom_req: bool,
    pub stick_to_bottom: bool,
    /// Height of the blocks last frame, so a short history can sit against the composer.
    content_height: f32,
    search: String,
    search_index: usize,
    search_scroll: bool,
}

impl Default for CommandBlockList {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            pre_command_start_row: 0,
            scroll_to_top_req: false,
            scroll_to_bottom_req: false,
            stick_to_bottom: true,
            content_height: 0.0,
            search: String::new(),
            search_index: 0,
            search_scroll: false,
        }
    }
}

#[must_use]
pub fn is_prompt_line(plain_line: &str) -> bool {
    let clean: String = plain_line
        .chars()
        .filter(|&c| !matches!(c, '\u{200B}'..='\u{200D}' | '\u{FEFF}' | '█'))
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("PS ") && trimmed.ends_with('>') {
        return true;
    }
    // Unix prompt: `<user>@<host>:<path>($|#|%)`
    if let (Some(at), Some(colon)) = (trimmed.find('@'), trimmed.find(':'))
        && at > 0
        && colon > at
    {
        return matches!(trimmed.chars().last(), Some('$' | '#' | '%'));
    }
    false
}

#[must_use]
pub fn is_echoed_command_line(plain_line: &str, sent_cmd: Option<&str>) -> bool {
    let Some(cmd) = sent_cmd.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let trimmed = plain_line.trim();
    if trimmed == cmd {
        return true;
    }
    if let Some(after_ps) = trimmed
        .strip_prefix("PS ")
        .and_then(|rest| rest.split_once('>'))
        .map(|(_, after)| after.trim())
        && after_ps == cmd
    {
        return true;
    }
    if let (Some(at), Some(colon)) = (trimmed.find('@'), trimmed.find(':'))
        && at > 0
        && colon > at
        && let Some(sigil_pos) = trimmed[colon..].find(['$', '#', '%'])
    {
        let after = trimmed[colon + sigil_pos + 1..].trim();
        if after == cmd {
            return true;
        }
    }
    false
}

fn extract_row_lines(
    canvas: &TerminalCanvas,
    start_abs: usize,
    end_abs: usize,
) -> Vec<RenderedLine> {
    let grid = &canvas.terminal.grid;
    let sb_len = grid.scrollback_len();
    let active_rows = grid.rows;
    let max_abs = end_abs.min((sb_len + active_rows).saturating_sub(1));
    if start_abs > max_abs {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(max_abs.saturating_sub(start_abs) + 1);

    for abs_r in start_abs..=max_abs {
        let row_opt: Option<&Row> = if abs_r < sb_len {
            grid.scrollback_row(abs_r)
        } else {
            let r = abs_r - sb_len;
            grid.row(r)
        };
        let Some(row) = row_opt else {
            continue;
        };

        let len = row
            .cells
            .iter()
            .rposition(|c| !c.is_wide_continuation() && c.ch != ' ')
            .map_or(0, |idx| idx + 1);

        let mut plain = String::with_capacity(len);
        let mut spans: Vec<StyledSpan> = Vec::new();

        for cell in row.cells.iter().take(len) {
            if cell.is_wide_continuation() {
                continue;
            }
            let ch = cell.ch;
            let inverse = cell.attrs.contains(Attrs::INVERSE);
            let fg_raw = (cell.fg != VtColor::Default).then_some(cell.fg);
            let bg_raw = (cell.bg != VtColor::Default).then_some(cell.bg);
            let (fg, bg) = if inverse {
                (
                    Some(bg_raw.unwrap_or(VtColor::Indexed(0))),
                    Some(fg_raw.unwrap_or(VtColor::Indexed(7))),
                )
            } else {
                (fg_raw, bg_raw)
            };
            let bold = cell.attrs.contains(Attrs::BOLD);
            let dim = cell.attrs.contains(Attrs::DIM);
            let italic = cell.attrs.contains(Attrs::ITALIC);
            let underline = cell.attrs.contains(Attrs::UNDERLINE);

            plain.push(ch);
            if let Some(last) = spans.last_mut()
                && last.fg == fg
                && last.bg == bg
                && last.bold == bold
                && last.dim == dim
                && last.italic == italic
                && last.underline == underline
            {
                last.text.push(ch);
            } else {
                spans.push(StyledSpan {
                    text: ch.to_string(),
                    fg,
                    bg,
                    bold,
                    dim,
                    italic,
                    underline,
                });
            }
        }

        out.push(RenderedLine {
            plain: plain.trim_end().to_string(),
            spans,
            width: len,
            wraps: len >= grid.cols,
        });
    }
    out
}

fn looks_like_prompt_start(row: &str) -> bool {
    let row = row.trim_start();
    row.starts_with("PS ") || (row.contains('@') && row.contains(':'))
}

/// Extracts a block's rows, starting at the top of a prompt that wrapped above its first row.
fn extract_block_rows(canvas: &TerminalCanvas, start: usize, end: usize) -> Vec<RenderedLine> {
    let back = start.min(4);
    let mut lines = extract_row_lines(canvas, start - back, end);
    let mut first = back.min(lines.len());
    let mut probe = first;
    while probe > 0 && lines[probe - 1].wraps {
        probe -= 1;
        if looks_like_prompt_start(&lines[probe].plain) {
            first = probe;
            break;
        }
    }
    lines.drain(..first);
    lines
}

/// Whether the cursor waits just after a shell prompt, which means the last command has ended.
/// The cursor position keeps progress output such as `user@host: 50%` from counting.
fn back_at_prompt(lines: &[RenderedLine], cursor_col: usize) -> bool {
    let Some(last) = lines.last() else {
        return false;
    };
    let mut start = lines.len() - 1;
    while start > 0 && lines[start - 1].wraps {
        start -= 1;
    }
    let joined: String = lines[start..].iter().map(|l| l.plain.as_str()).collect();
    cursor_col == last.width + 1 && is_prompt_line(&joined)
}

#[must_use]
pub fn filter_block_lines(lines: Vec<RenderedLine>, sent_cmd: Option<&str>) -> Vec<RenderedLine> {
    let mut skipped_echo = false;
    let mut kept: VecDeque<RenderedLine> = VecDeque::new();
    let mut i = 0;
    while i < lines.len() {
        // In a narrow pane the prompt and echoed command wrap, so test the rejoined line.
        let mut end = i + 1;
        let mut joined = lines[i].plain.clone();
        if looks_like_prompt_start(&joined) {
            while end < lines.len() && lines[end - 1].wraps {
                joined.push_str(&lines[end].plain);
                end += 1;
            }
        }
        if is_prompt_line(&joined) {
            i = end;
            continue;
        }
        if !skipped_echo && is_echoed_command_line(&joined, sent_cmd) {
            skipped_echo = true;
            i = end;
            continue;
        }
        kept.push_back(lines[i].clone());
        i += 1;
    }
    while kept.front().is_some_and(|l| l.plain.trim().is_empty()) {
        kept.pop_front();
    }
    while kept.back().is_some_and(|l| l.plain.trim().is_empty()) {
        kept.pop_back();
    }
    kept.into_iter().collect()
}

impl CommandBlockList {
    pub fn reset(&mut self) {
        self.entries.clear();
        self.pre_command_start_row = 0;
        self.stick_to_bottom = true;
    }

    /// Highlights output lines containing `query`, scrolls to match `index`, returns the count.
    pub fn find(&mut self, query: &str, index: usize) -> usize {
        self.search = query.to_lowercase();
        self.search_index = index;
        self.search_scroll = !self.search.is_empty();
        if self.search_scroll {
            self.stick_to_bottom = false;
        }
        self.entries
            .iter()
            .flat_map(|blk| &blk.lines)
            .filter(|line| self.is_match(line))
            .count()
    }

    pub fn clear_find(&mut self) {
        self.search.clear();
        self.search_scroll = false;
    }

    fn is_match(&self, line: &RenderedLine) -> bool {
        !self.search.is_empty()
            && line
                .spans
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>()
                .to_lowercase()
                .contains(&self.search)
    }

    pub fn pin_to_bottom(&mut self) {
        self.stick_to_bottom = true;
        self.scroll_to_bottom_req = true;
    }

    pub fn start_command(&mut self, cmd: String, meta: BlockMeta, canvas: &TerminalCanvas) {
        if let Some(active) = self.entries.back_mut() {
            active.frozen = true;
        }
        let clean_cmd = cmd.trim().to_ascii_lowercase();
        if matches!(clean_cmd.as_str(), "clear" | "cls" | "clear-host") {
            while self.entries.len() > 10 {
                self.entries.pop_front();
            }
        }

        let start_abs = canvas.terminal.grid.scrollback_len() + canvas.terminal.grid.cursor.row;
        self.entries.push_back(CommandBlock {
            cmd: Some(cmd),
            started_at: Instant::now(),
            start_abs_row: start_abs,
            frozen: false,
            folder: meta.folder,
            branch: meta.branch,
            files: meta.files,
            add: meta.add,
            del: meta.del,
            lines: Vec::new(),
            omitted_count: 0,
            duration_label: String::new(),
        });
        while self.entries.len() > MAX_BLOCKS {
            self.entries.pop_front();
        }
        self.pin_to_bottom();
    }

    pub fn sync_from_terminal(&mut self, canvas: &TerminalCanvas) {
        if canvas.alt_screen() {
            return;
        }
        let end_abs = canvas.terminal.grid.scrollback_len() + canvas.terminal.grid.cursor.row;

        if self.entries.is_empty() {
            let raw = extract_row_lines(canvas, self.pre_command_start_row, end_abs);
            let filtered = filter_block_lines(raw, None);
            if filtered.is_empty() {
                return;
            }
            let start = self.pre_command_start_row;
            self.entries.push_back(CommandBlock {
                cmd: None,
                started_at: Instant::now(),
                start_abs_row: start,
                frozen: false,
                folder: None,
                branch: None,
                files: 0,
                add: 0,
                del: 0,
                lines: Vec::new(),
                omitted_count: 0,
                duration_label: String::new(),
            });
        }

        let Some(active) = self.entries.back_mut() else {
            return;
        };
        if active.frozen {
            return;
        }
        if end_abs < active.start_abs_row {
            active.start_abs_row = canvas.terminal.grid.scrollback_len();
        }

        let raw = extract_block_rows(canvas, active.start_abs_row, end_abs);
        // A finished block is frozen, so a later resize cannot rewrite it from cut-off rows.
        active.frozen = active.cmd.is_some()
            && end_abs > active.start_abs_row
            && back_at_prompt(&raw, canvas.terminal.grid.cursor.col);
        let filtered = filter_block_lines(raw, active.cmd.as_deref());
        let total = filtered.len();
        let (omitted, visible) = if total > MAX_LINES_PER_BLOCK {
            (
                total - MAX_LINES_PER_BLOCK,
                filtered[total - MAX_LINES_PER_BLOCK..].to_vec(),
            )
        } else {
            (0, filtered)
        };
        active.omitted_count = omitted;
        active.lines = visible;
        let secs = active.started_at.elapsed().as_secs_f32();
        active.duration_label = if secs < 60.0 {
            format!("{secs:.1}s")
        } else {
            let mins = (secs / 60.0).floor() as u32;
            format!("{mins}m {}s", (secs % 60.0).round() as u32)
        };
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: u64,
        p: &UiPalette,
        vt_theme: &Theme,
        atlas: &IconAtlas,
        font_size: f32,
        report: Option<&ProjectReport>,
        loading_scan: bool,
        cwd_hint: Option<&str>,
        is_ssh: bool,
        ssh_label: &str,
        banner_dismissed: bool,
    ) -> Option<BannerAction> {
        let mut banner_action = None;
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(
            rect,
            CornerRadius::ZERO,
            crate::web_themes::surface(to_color32(vt_theme.background)),
        );

        let user_forced_top = self.scroll_to_top_req;
        let mut scroll_area = ScrollArea::vertical()
            .id_salt(("oxidite-blocks-scroll", pane_id))
            .auto_shrink([false, false]);
        if self.scroll_to_top_req {
            self.scroll_to_top_req = false;
            self.stick_to_bottom = false;
            scroll_area = scroll_area.vertical_scroll_offset(0.0);
        }
        let scroll_to_bot = self.scroll_to_bottom_req;
        self.scroll_to_bottom_req = false;
        scroll_area = scroll_area.stick_to_bottom(self.stick_to_bottom);

        let scroll_resp = scroll_area.show(ui, |ui| {
            ui.set_width(rect.width());
            if !banner_dismissed {
                banner_action = project_banner::show_project_banner(
                    ui,
                    pane_id,
                    p,
                    report,
                    loading_scan,
                    cwd_hint,
                    is_ssh,
                    ssh_label,
                );
            }

            if self.entries.is_empty() {
                let min_push = (rect.height() - ui.cursor().top() + rect.top() - 48.0).max(16.0);
                ui.add_space(min_push);
                Frame::new()
                    .inner_margin(Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "Run a command below — command history and output appear here.",
                            )
                            .monospace()
                            .size(12.5)
                            .color(Color32::from_rgba_unmultiplied(p.mute.r, p.mute.g, p.mute.b, 195)),
                        );
                    });
            } else {
                // History grows upwards from the composer: pad the top while it is short.
                let used = ui.min_rect().height();
                let pad = (rect.height() - used - self.content_height - 2.0).max(8.0);
                ui.add_space(pad);
                let history_top = ui.cursor().top();
                let mut matched = 0;
                for blk in &self.entries {
                    Frame::new()
                        .inner_margin(Margin::symmetric(16, 6))
                        .show(ui, |ui| {
                            ui.set_width((rect.width() - 32.0).max(160.0));
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;

                                if blk.cmd.is_some() {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if let Some(ref f) = blk.folder {
                                            ui.label(
                                                RichText::new(project_banner::abbreviate_home_path(f))
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(Color32::from_rgba_unmultiplied(
                                                        p.fg.r, p.fg.g, p.fg.b, 220,
                                                    )),
                                            );
                                        }
                                        if let Some(ref br) = blk.branch {
                                            ui.label(
                                                RichText::new(format!("git:({br})"))
                                                    .monospace()
                                                    .size(11.5)
                                                    .color(p.addbar32()),
                                            );
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} • +{} -{}",
                                                    blk.files, blk.add, blk.del
                                                ))
                                                .monospace()
                                                .size(11.5)
                                                .color(p.mute32()),
                                            );
                                        }
                                        if !blk.duration_label.is_empty() {
                                            ui.label(
                                                RichText::new(&blk.duration_label)
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(p.mute32()),
                                            );
                                        }
                                    });
                                }

                                if let Some(ref cmd) = blk.cmd {
                                    ui.label(
                                        RichText::new(cmd)
                                            .font(theme_sync::font_bold(
                                                (font_size * 0.95).clamp(11.5, 16.0),
                                            ))
                                            .color(p.fg32()),
                                    );
                                }

                                if blk.omitted_count > 0 {
                                    ui.label(
                                        RichText::new(format!(
                                            "… {} earlier lines omitted (press Ctrl+Shift+L for full raw scrollback)",
                                            blk.omitted_count
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(p.mute32()),
                                    );
                                }

                                if !blk.lines.is_empty() {
                                    let mono = FontId::new(
                                        (font_size * 0.92).clamp(11.0, 18.0),
                                        FontFamily::Monospace,
                                    );
                                    for line in &blk.lines {
                                        if line.spans.is_empty() {
                                            ui.add_space(4.0);
                                            continue;
                                        }
                                        let mut job = LayoutJob::default();
                                        for s in &line.spans {
                                            let mut fg = s
                                                .fg
                                                .map(|c| {
                                                    resolve_vt_color(
                                                        c,
                                                        vt_theme.foreground,
                                                        vt_theme,
                                                    )
                                                })
                                                .unwrap_or_else(|| to_color32(vt_theme.foreground));
                                            if s.dim {
                                                fg = Color32::from_rgba_unmultiplied(
                                                    fg.r(),
                                                    fg.g(),
                                                    fg.b(),
                                                    175,
                                                );
                                            }
                                            let bg = s
                                                .bg
                                                .map(|c| {
                                                    resolve_vt_color(
                                                        c,
                                                        vt_theme.background,
                                                        vt_theme,
                                                    )
                                                })
                                                .unwrap_or(Color32::TRANSPARENT);
                                            job.append(
                                                &s.text,
                                                0.0,
                                                TextFormat {
                                                    font_id: mono.clone(),
                                                    color: fg,
                                                    background: bg,
                                                    italics: s.italic,
                                                    underline: if s.underline {
                                                        Stroke::new(1.0_f32, fg)
                                                    } else {
                                                        Stroke::NONE
                                                    },
                                                    ..Default::default()
                                                },
                                            );
                                        }
                                        let hit = self.is_match(line);
                                        if hit {
                                            for section in &mut job.sections {
                                                section.format.background =
                                                    Color32::from_rgba_unmultiplied(
                                                        p.warn.r, p.warn.g, p.warn.b,
                                                        if matched == self.search_index { 130 } else { 60 },
                                                    );
                                            }
                                        }
                                        let shown = ui.add(egui::Label::new(job).wrap());
                                        if hit {
                                            if matched == self.search_index && self.search_scroll {
                                                shown.scroll_to_me(Some(egui::Align::Center));
                                            }
                                            matched += 1;
                                        }
                                    }
                                }
                            });
                        });
                }
                ui.add_space(10.0);
                let height = ui.cursor().top() - history_top;
                if (height - self.content_height).abs() > 0.5 {
                    self.content_height = height;
                    ui.ctx().request_repaint();
                }
            }

            if scroll_to_bot {
                ui.scroll_to_cursor(Some(egui::Align::BOTTOM));
            }
        });
        self.search_scroll = false;
        let max_off = (scroll_resp.content_size.y - scroll_resp.inner_rect.height()).max(0.0);
        let scrolling_up = ui.rect_contains_pointer(rect)
            && ui.input(|i| i.smooth_scroll_delta.y > 1.0 || i.raw_scroll_delta.y > 1.0);
        if scrolling_up && scroll_resp.state.offset.y + 18.0 < max_off {
            self.stick_to_bottom = false;
        } else if !user_forced_top
            && (max_off <= 2.0 || scroll_resp.state.offset.y + 12.0 >= max_off)
        {
            self.stick_to_bottom = true;
        }

        // Floating Jump-to-Top / Jump-to-Bottom buttons (matches `.jump-btn`)
        let top_r = Rect::from_min_size(
            Pos2::new(rect.right() - 42.0, rect.top() + 10.0),
            Vec2::splat(30.0),
        );
        let bot_r = Rect::from_min_size(
            Pos2::new(rect.right() - 42.0, rect.bottom() - 40.0),
            Vec2::splat(30.0),
        );
        let draw_jump =
            |btn_r: Rect, id_salt: &str, tex: &egui::TextureHandle, tip: &str| -> bool {
                let resp = ui.interact(btn_r, ui.id().with((id_salt, pane_id)), Sense::click());
                let fill = if resp.hovered() {
                    p.bg3_32()
                } else {
                    Color32::from_rgba_unmultiplied(p.bg2.r, p.bg2.g, p.bg2.b, 220)
                };
                let stroke = if resp.hovered() {
                    p.acc32()
                } else {
                    p.line32()
                };
                let fg = if resp.hovered() { p.acc32() } else { p.fg32() };
                ui.painter().circle_filled(btn_r.center(), 15.0, fill);
                ui.painter()
                    .circle_stroke(btn_r.center(), 15.0, Stroke::new(1.0_f32, stroke));
                icons::draw_tex_icon(
                    ui.painter(),
                    Rect::from_center_size(btn_r.center(), Vec2::splat(16.0)),
                    tex,
                    fg,
                );
                resp.on_hover_text(tip).clicked()
            };
        if draw_jump(top_r, "blk-jump-top", &atlas.jump_top, "Jump to top") {
            self.stick_to_bottom = false;
            self.scroll_to_top_req = true;
        }
        if draw_jump(
            bot_r,
            "blk-jump-bot",
            &atlas.jump_bottom,
            "Jump to latest bottom",
        ) {
            self.pin_to_bottom();
        }

        banner_action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_prompts_and_command_echo() {
        let mk = |s: &str| RenderedLine {
            plain: s.to_string(),
            spans: vec![],
            width: s.len(),
            wraps: false,
        };
        let lines = vec![
            mk("akash@host:~/Projects$ ls"),
            mk("Oxidite  daVinci"),
            mk("akash@host:~/Projects$ "),
        ];
        let out = filter_block_lines(lines, Some("ls"));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].plain, "Oxidite  daVinci");
    }

    fn meta() -> BlockMeta {
        BlockMeta {
            folder: None,
            branch: None,
            files: 0,
            add: 0,
            del: 0,
        }
    }

    fn output(blocks: &CommandBlockList) -> Vec<&str> {
        blocks.entries[0]
            .lines
            .iter()
            .map(|l| l.plain.as_str())
            .collect()
    }

    #[test]
    fn a_finished_block_survives_a_narrower_pane() {
        let mut canvas = TerminalCanvas::new(80, 24);
        let mut blocks = CommandBlockList::default();
        canvas.feed_bytes(b"root@vm:/a/very/long/folder# ");
        blocks.start_command("ls".into(), meta(), &canvas);
        canvas.feed_bytes(b"ls\r\na.txt\r\nroot@vm:/a/very/long/folder# ");
        blocks.sync_from_terminal(&canvas);
        // The shell redraws its prompt, now wrapped, after the resize.
        canvas.sync_grid_size(oxidite_proto::TermSize { cols: 20, rows: 24 });
        canvas.feed_bytes(b"\r\nroot@vm:/a/very/long/folder# ");
        blocks.sync_from_terminal(&canvas);
        assert_eq!(output(&blocks), ["a.txt"]);
    }

    #[test]
    fn a_wrapped_prompt_is_not_output() {
        let mut canvas = TerminalCanvas::new(20, 24);
        let mut blocks = CommandBlockList::default();
        canvas.feed_bytes(b"root@vm:/a/very/long/folder# ");
        // The command starts on the wrapped prompt's second row.
        blocks.start_command("ls".into(), meta(), &canvas);
        canvas.feed_bytes(b"ls\r\na.txt\r\nroot@vm:/a/very/long/folder# ");
        blocks.sync_from_terminal(&canvas);
        assert!(blocks.entries[0].frozen);
        assert_eq!(output(&blocks), ["a.txt"]);
    }
}
