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
    pub id: u64,
    pub cmd: Option<String>,
    pub started_at: Instant,
    pub start_abs_row: usize,
    pub frozen: bool,
    pub bookmarked: bool,
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub files: usize,
    pub add: u32,
    pub del: u32,
    pub lines: Vec<RenderedLine>,
    pub omitted_count: usize,
    pub duration_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockContextAction {
    CopyBlock(String),
    CopyCommand(String),
    CopyOutput(String),
    CopyWorkingDirectory(String),
    CopyGitBranch(String),
    Paste,
    ShareSession,
    FindInBlock(u64),
    ClearBlocks,
    SplitRight,
    SplitLeft,
    SplitDown,
    SplitUp,
    ToggleMaximize,
    ClosePane,
}

#[derive(Default)]
pub struct BlockShowOutcome {
    pub banner: Option<BannerAction>,
    pub context: Option<BlockContextAction>,
}

#[derive(Debug, Clone, Copy)]
struct BlockContextMenu {
    block_id: u64,
    pos: Pos2,
}

pub struct CommandBlockList {
    pub entries: VecDeque<CommandBlock>,
    next_block_id: u64,
    pub pre_command_start_row: usize,
    pub scroll_to_top_req: bool,
    pub scroll_to_bottom_req: bool,
    pub scroll_to_offset_req: Option<f32>,
    pub stick_to_bottom: bool,
    pub only_bookmarked: bool,
    /// Height of the blocks last frame, so a short history can sit against the composer.
    content_height: f32,
    block_spans: Vec<(u64, f32, f32)>,
    context_menu: Option<BlockContextMenu>,
    search: String,
    search_block_id: Option<u64>,
    search_index: usize,
    search_scroll: bool,
}

impl Default for CommandBlockList {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            next_block_id: 1,
            pre_command_start_row: 0,
            scroll_to_top_req: false,
            scroll_to_bottom_req: false,
            scroll_to_offset_req: None,
            stick_to_bottom: true,
            only_bookmarked: false,
            content_height: 0.0,
            block_spans: Vec::new(),
            context_menu: None,
            search: String::new(),
            search_block_id: None,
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
        self.only_bookmarked = false;
        self.context_menu = None;
        self.search_block_id = None;
        self.block_spans.clear();
    }

    pub fn clear_with_canvas(&mut self, canvas: &TerminalCanvas) {
        self.reset();
        self.pre_command_start_row =
            canvas.terminal.grid.scrollback_len() + canvas.terminal.grid.cursor.row;
    }

    pub fn toggle_bookmark(&mut self, index: usize) -> Option<bool> {
        let blk = self.entries.get_mut(index)?;
        blk.bookmarked = !blk.bookmarked;
        Some(blk.bookmarked)
    }

    #[must_use]
    pub fn bookmarked_count(&self) -> usize {
        self.entries.iter().filter(|b| b.bookmarked).count()
    }

    pub fn open_context_menu_at(&mut self, block_idx: usize, pos: Pos2) {
        if let Some(blk) = self.entries.get(block_idx) {
            self.context_menu = Some(BlockContextMenu {
                block_id: blk.id,
                pos,
            });
        }
    }

    pub fn scope_find_to_block(&mut self, block_id: Option<u64>) {
        self.search_block_id = block_id;
    }

    /// Highlights output lines containing `query`, scrolls to match `index`, returns the count.
    pub fn find(&mut self, query: &str, index: usize) -> usize {
        self.search = query.to_lowercase();
        self.search_index = index;
        self.search_scroll = !self.search.is_empty();
        if self.search_scroll {
            self.stick_to_bottom = false;
        }
        let scope = self.search_block_id;
        self.entries
            .iter()
            .filter(|blk| scope.is_none_or(|id| blk.id == id))
            .flat_map(|blk| &blk.lines)
            .filter(|line| self.is_match(line))
            .count()
    }

    pub fn clear_find(&mut self) {
        self.search.clear();
        self.search_block_id = None;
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
        let id = self.next_block_id;
        self.next_block_id += 1;
        self.entries.push_back(CommandBlock {
            id,
            cmd: Some(cmd),
            started_at: Instant::now(),
            start_abs_row: start_abs,
            frozen: false,
            bookmarked: false,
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
            let id = self.next_block_id;
            self.next_block_id += 1;
            self.entries.push_back(CommandBlock {
                id,
                cmd: None,
                started_at: Instant::now(),
                start_abs_row: start,
                frozen: false,
                bookmarked: false,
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

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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
        is_zoomed: bool,
        can_share: bool,
    ) -> BlockShowOutcome {
        let mut out = BlockShowOutcome::default();
        let rect = ui.available_rect_before_wrap();
        ui.painter().rect_filled(
            rect,
            CornerRadius::ZERO,
            crate::web_themes::surface(to_color32(vt_theme.background)),
        );

        let user_forced_top = self.scroll_to_top_req || self.scroll_to_offset_req.is_some();
        let mut scroll_area = ScrollArea::vertical()
            .id_salt(("oxidite-blocks-scroll", pane_id))
            .auto_shrink([false, false]);
        if self.scroll_to_top_req {
            self.scroll_to_top_req = false;
            self.stick_to_bottom = false;
            scroll_area = scroll_area.vertical_scroll_offset(0.0);
        } else if let Some(off) = self.scroll_to_offset_req.take() {
            self.stick_to_bottom = false;
            scroll_area = scroll_area.vertical_scroll_offset(off.max(0.0));
        }
        let scroll_to_bot = self.scroll_to_bottom_req;
        self.scroll_to_bottom_req = false;
        scroll_area = scroll_area.stick_to_bottom(self.stick_to_bottom);

        let bookmarked_total = self.bookmarked_count();
        let mut right_clicked_block: Option<BlockContextMenu> = None;
        let pointer_sec_click = ui.input(|i| i.pointer.secondary_clicked());
        let pointer_pos = ui.input(|i| i.pointer.interact_pos());
        let active_menu_blk = self.context_menu.map(|m| m.block_id);

        let avail_w = (rect.width() - 32.0).max(40.0);
        let scroll_resp = scroll_area.show(ui, |ui| {
            ui.set_width(rect.width());
            ui.set_max_width(rect.width());
            let scroll_origin_y = ui.min_rect().top();
            if !banner_dismissed {
                out.banner = project_banner::show_project_banner(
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

            if self.only_bookmarked {
                Frame::new()
                    .fill(p.bg2_32())
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(5))
                    .inner_margin(Margin::symmetric(12, 6))
                    .outer_margin(Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!(
                                    "Showing bookmarked blocks ({bookmarked_total})"
                                ))
                                .size(11.5)
                                .color(p.acc32()),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let show_all = egui::Button::new(
                                        RichText::new("Show all").size(11.5).color(p.fg32()),
                                    )
                                    .fill(p.bg3_32())
                                    .stroke(Stroke::new(1.0_f32, p.line32()))
                                    .corner_radius(CornerRadius::same(4))
                                    .min_size(Vec2::new(68.0, 22.0));
                                    if ui.add(show_all).clicked() {
                                        self.only_bookmarked = false;
                                    }
                                },
                            );
                        });
                    });
            }

            self.block_spans.clear();
            let visible_count = if self.only_bookmarked {
                bookmarked_total
            } else {
                self.entries.len()
            };

            if visible_count == 0 {
                let min_push = (rect.height() - ui.cursor().top() + rect.top() - 48.0).max(16.0);
                ui.add_space(min_push);
                Frame::new()
                    .inner_margin(Margin::symmetric(16, 8))
                    .show(ui, |ui| {
                        let empty_msg = if self.only_bookmarked {
                            "No bookmarked blocks in this pane — right-click a block to bookmark or click Show all."
                        } else {
                            "Run a command below — command history and output appear here."
                        };
                        ui.label(
                            RichText::new(empty_msg)
                                .monospace()
                                .size(12.5)
                                .color(Color32::from_rgba_unmultiplied(
                                    p.mute.r, p.mute.g, p.mute.b, 195,
                                )),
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
                    if self.only_bookmarked && !blk.bookmarked {
                        continue;
                    }
                    let blk_start_y = ui.cursor().top() - scroll_origin_y;
                    let selected_for_menu = active_menu_blk == Some(blk.id);
                    let blk_resp = Frame::new()
                        .fill(if selected_for_menu {
                            Color32::from_rgba_unmultiplied(p.bg3.r, p.bg3.g, p.bg3.b, 95)
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(if selected_for_menu {
                            Stroke::new(1.0_f32, p.acc32())
                        } else if blk.bookmarked {
                            Stroke::new(
                                1.0_f32,
                                Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 90),
                            )
                        } else {
                            Stroke::NONE
                        })
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(16, 6))
                        .show(ui, |ui| {
                            ui.set_width(avail_w);
                            ui.set_max_width(avail_w);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;

                                if blk.cmd.is_some() || blk.bookmarked {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        if blk.bookmarked {
                                            ui.label(
                                                RichText::new("Bookmarked")
                                                    .monospace()
                                                    .size(10.5)
                                                    .color(p.acc32()),
                                            );
                                        }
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
                                        job.wrap.max_width = (avail_w - 4.0).max(40.0);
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
                                        let in_scope =
                                            self.search_block_id.is_none_or(|id| id == blk.id);
                                        let hit = in_scope && self.is_match(line);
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
                        })
                        .response;
                    let blk_end_y = ui.cursor().top() - scroll_origin_y;
                    self.block_spans.push((blk.id, blk_start_y, blk_end_y));
                    if blk.bookmarked {
                        let mark_r = Rect::from_min_max(
                            Pos2::new(blk_resp.rect.left() + 2.0, blk_resp.rect.top() + 5.0),
                            Pos2::new(blk_resp.rect.left() + 5.0, blk_resp.rect.bottom() - 5.0),
                        );
                        ui.painter()
                            .rect_filled(mark_r, CornerRadius::same(2), p.acc32());
                    }
                    if pointer_sec_click
                        && let Some(pos) = pointer_pos
                        && rect.contains(pos)
                        && blk_resp.rect.contains(pos)
                    {
                        right_clicked_block = Some(BlockContextMenu {
                            block_id: blk.id,
                            pos,
                        });
                    }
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
        if let Some(menu) = right_clicked_block {
            self.context_menu = Some(menu);
        }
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

        if let Some(menu) = self.context_menu
            && right_clicked_block.is_none()
        {
            if !self.entries.iter().any(|b| b.id == menu.block_id) {
                self.context_menu = None;
            } else {
                let (act, close) = self.draw_block_context_menu(
                    ui.ctx(),
                    pane_id,
                    menu,
                    rect.height(),
                    p,
                    is_zoomed,
                    can_share,
                );
                if act.is_some() || close {
                    self.context_menu = None;
                }
                if act.is_some() {
                    out.context = act;
                }
            }
        }

        out
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn draw_block_context_menu(
        &mut self,
        ctx: &egui::Context,
        pane_id: u64,
        menu: BlockContextMenu,
        viewport_h: f32,
        p: &UiPalette,
        is_zoomed: bool,
        can_share: bool,
    ) -> (Option<BlockContextAction>, bool) {
        let Some(blk_idx) = self.entries.iter().position(|b| b.id == menu.block_id) else {
            return (None, true);
        };
        let blk = self.entries[blk_idx].clone();
        let all_text = block_all_text(&blk);
        let output_text = block_output_text(&blk);
        let span_pos = self
            .block_spans
            .iter()
            .find(|(id, _, _)| *id == menu.block_id)
            .map(|(_, s, e)| (*s, *e));

        let menu_w = 272.0_f32;
        let sr = ctx.screen_rect();
        let est_h = (19.0_f32 * 26.0 + 4.0 * 7.0 + 14.0).min((sr.height() - 16.0).max(200.0));
        let anchor = Pos2::new(
            menu.pos.x.clamp(
                sr.left() + 8.0,
                (sr.right() - menu_w - 8.0).max(sr.left() + 8.0),
            ),
            menu.pos.y.clamp(
                sr.top() + 8.0,
                (sr.bottom() - est_h - 8.0).max(sr.top() + 8.0),
            ),
        );

        let mut act = None;
        let mut close_now = false;
        let menu_id = egui::Id::new(("oxidite-block-ctx-menu", pane_id));
        let area_resp = egui::Area::new(menu_id)
            .order(egui::Order::Foreground)
            .fixed_pos(anchor)
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.bg2_32())
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(5))
                    .show(ui, |ui| {
                        ui.set_min_width(menu_w);
                        ui.set_max_width(menu_w);
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let render_items = |ui: &mut egui::Ui| {
                            if block_menu_row(
                                ui,
                                p,
                                "Copy",
                                "Ctrl+Shift+C",
                                !all_text.is_empty(),
                                false,
                            ) {
                                act = Some(BlockContextAction::CopyBlock(all_text));
                            }
                            if block_menu_row(ui, p, "Copy command", "", blk.cmd.is_some(), false)
                                && let Some(cmd) = blk.cmd
                            {
                                act = Some(BlockContextAction::CopyCommand(cmd));
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Copy output",
                                "",
                                !output_text.is_empty(),
                                false,
                            ) {
                                act = Some(BlockContextAction::CopyOutput(output_text));
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Copy working directory",
                                "",
                                blk.folder.is_some(),
                                false,
                            ) && let Some(dir) = blk.folder
                            {
                                act = Some(BlockContextAction::CopyWorkingDirectory(dir));
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Copy git branch",
                                "",
                                blk.branch.is_some(),
                                false,
                            ) && let Some(br) = blk.branch
                            {
                                act = Some(BlockContextAction::CopyGitBranch(br));
                            }
                            if block_menu_row(ui, p, "Paste", "Ctrl+Shift+V", true, false) {
                                act = Some(BlockContextAction::Paste);
                            }

                            block_menu_divider(ui, p);
                            if block_menu_row(ui, p, "Share session...", "", can_share, false) {
                                act = Some(BlockContextAction::ShareSession);
                            }

                            block_menu_divider(ui, p);
                            if block_menu_row(
                                ui,
                                p,
                                "Find within block",
                                "Ctrl+Shift+F",
                                true,
                                false,
                            ) {
                                act = Some(BlockContextAction::FindInBlock(menu.block_id));
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Toggle block filter",
                                if self.only_bookmarked { "On" } else { "" },
                                true,
                                self.only_bookmarked,
                            ) {
                                self.only_bookmarked = !self.only_bookmarked;
                                close_now = true;
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Toggle bookmark",
                                if blk.bookmarked { "On" } else { "" },
                                true,
                                blk.bookmarked,
                            ) {
                                let _ = self.toggle_bookmark(blk_idx);
                                close_now = true;
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Scroll to top of block",
                                "",
                                span_pos.is_some(),
                                false,
                            ) && let Some((top_y, _)) = span_pos
                            {
                                self.stick_to_bottom = false;
                                self.scroll_to_offset_req = Some(top_y);
                                close_now = true;
                            }
                            if block_menu_row(
                                ui,
                                p,
                                "Scroll to bottom of block",
                                "",
                                span_pos.is_some(),
                                false,
                            ) && let Some((_, bot_y)) = span_pos
                            {
                                self.stick_to_bottom = false;
                                self.scroll_to_offset_req =
                                    Some((bot_y - viewport_h * 0.7).max(0.0));
                                close_now = true;
                            }

                            block_menu_divider(ui, p);
                            if block_menu_row(ui, p, "Clear Blocks", "Ctrl+Shift+K", true, false) {
                                act = Some(BlockContextAction::ClearBlocks);
                            }

                            block_menu_divider(ui, p);
                            if block_menu_row(
                                ui,
                                p,
                                "Split pane right",
                                "Ctrl+Shift+D",
                                true,
                                false,
                            ) {
                                act = Some(BlockContextAction::SplitRight);
                            }
                            if block_menu_row(ui, p, "Split pane left", "", true, false) {
                                act = Some(BlockContextAction::SplitLeft);
                            }
                            if block_menu_row(ui, p, "Split pane down", "Ctrl+Shift+E", true, false)
                            {
                                act = Some(BlockContextAction::SplitDown);
                            }
                            if block_menu_row(ui, p, "Split pane up", "", true, false) {
                                act = Some(BlockContextAction::SplitUp);
                            }
                            let max_lbl = if is_zoomed {
                                "Restore pane"
                            } else {
                                "Maximize pane"
                            };
                            if block_menu_row(ui, p, max_lbl, "", true, is_zoomed) {
                                act = Some(BlockContextAction::ToggleMaximize);
                            }
                            if block_menu_row(ui, p, "Close pane", "Ctrl+Shift+W", true, false) {
                                act = Some(BlockContextAction::ClosePane);
                            }
                        };
                        if sr.height() >= 580.0 {
                            render_items(ui);
                        } else {
                            ScrollArea::vertical()
                                .id_salt(("oxidite-block-ctx-scroll", pane_id))
                                .max_height((sr.height() - 24.0).max(180.0))
                                .show(ui, render_items);
                        }
                    })
                    .response
            });
        let close = close_now
            || area_resp.response.clicked_elsewhere()
            || ctx.input(|i| i.key_pressed(egui::Key::Escape));
        (act, close)
    }
}

fn block_all_text(blk: &CommandBlock) -> String {
    let mut parts = Vec::new();
    if let Some(ref cmd) = blk.cmd
        && !cmd.trim().is_empty()
    {
        parts.push(cmd.clone());
    }
    let out = block_output_text(blk);
    if !out.is_empty() {
        parts.push(out);
    }
    parts.join("\n")
}

fn block_output_text(blk: &CommandBlock) -> String {
    blk.lines
        .iter()
        .map(|l| l.plain.as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}

fn block_menu_divider(ui: &mut egui::Ui, p: &UiPalette) {
    ui.add_space(3.0);
    let sep_r = ui
        .allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover())
        .0;
    ui.painter()
        .rect_filled(sep_r, CornerRadius::ZERO, p.line32());
    ui.add_space(3.0);
}

fn block_menu_row(
    ui: &mut egui::Ui,
    p: &UiPalette,
    label: &str,
    shortcut: &str,
    enabled: bool,
    active: bool,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 25.0), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), p.bg3_32());
    }
    let fg = if !enabled {
        Color32::from_rgba_unmultiplied(p.mute.r, p.mute.g, p.mute.b, 110)
    } else if active {
        p.acc32()
    } else {
        p.fg32()
    };
    ui.painter().text(
        Pos2::new(rect.left() + 10.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        fg,
    );
    if !shortcut.is_empty() {
        ui.painter().text(
            Pos2::new(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            shortcut,
            FontId::monospace(10.5),
            if active { p.acc32() } else { p.mute32() },
        );
    }
    enabled && resp.clicked()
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
            mk("dev@host:~/Projects$ ls"),
            mk("Oxidite  SampleApp"),
            mk("dev@host:~/Projects$ "),
        ];
        let out = filter_block_lines(lines, Some("ls"));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].plain, "Oxidite  SampleApp");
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

    #[test]
    fn block_copy_bookmark_filter_and_clear_work() {
        let mut canvas = TerminalCanvas::new(80, 24);
        let mut blocks = CommandBlockList::default();
        blocks.start_command(
            "git status".into(),
            BlockMeta {
                folder: Some("~/Projects/Oxidite".into()),
                branch: Some("main".into()),
                files: 1,
                add: 2,
                del: 0,
            },
            &canvas,
        );
        canvas.feed_bytes(b"git status\r\nnothing to commit\r\ndev@host:~/Projects/Oxidite$ ");
        blocks.sync_from_terminal(&canvas);

        let blk = &blocks.entries[0];
        assert_eq!(block_output_text(blk), "nothing to commit");
        assert_eq!(block_all_text(blk), "git status\nnothing to commit");
        assert_eq!(blocks.bookmarked_count(), 0);
        assert_eq!(blocks.toggle_bookmark(0), Some(true));
        assert_eq!(blocks.bookmarked_count(), 1);

        blocks.clear_with_canvas(&canvas);
        assert!(blocks.entries.is_empty());
        assert_eq!(
            blocks.pre_command_start_row,
            canvas.terminal.grid.scrollback_len() + canvas.terminal.grid.cursor.row
        );
    }

    #[test]
    fn find_within_block_scopes_to_selected_block_id() {
        let mut canvas = TerminalCanvas::new(80, 24);
        let mut blocks = CommandBlockList::default();
        blocks.start_command("echo first".into(), meta(), &canvas);
        canvas.feed_bytes(b"echo first\r\nneedle_match\r\nuser@host:~/Projects$ ");
        blocks.sync_from_terminal(&canvas);
        let first_id = blocks.entries[0].id;

        blocks.start_command("echo second".into(), meta(), &canvas);
        canvas.feed_bytes(
            b"echo second\r\nneedle_match\r\nother needle_match\r\nuser@host:~/Projects$ ",
        );
        blocks.sync_from_terminal(&canvas);

        assert_eq!(blocks.find("needle_match", 0), 3);
        blocks.scope_find_to_block(Some(first_id));
        assert_eq!(blocks.find("needle_match", 0), 1);
        blocks.scope_find_to_block(None);
        assert_eq!(blocks.find("needle_match", 0), 3);
    }

    #[test]
    fn context_menu_tracks_block_id_across_eviction() {
        let canvas = TerminalCanvas::new(80, 24);
        let mut blocks = CommandBlockList::default();
        for i in 0..MAX_BLOCKS {
            blocks.start_command(format!("cmd-{i}"), meta(), &canvas);
        }
        let target_id = blocks.entries[1].id;
        blocks.open_context_menu_at(1, Pos2::new(10.0, 10.0));
        blocks.start_command("cmd-overflow".into(), meta(), &canvas);
        let menu = blocks.context_menu.expect("menu remains valid");
        assert_eq!(menu.block_id, target_id);
        assert_eq!(blocks.entries[0].id, target_id);
    }
}
