//! Cached monospace terminal grid widget backed by `oxidite-vt`.
//!
//! Renders visible + scrollback cells directly via batched `egui::Shape` primitives, keeping cell
//! metric measurement cached across frames and syncing dynamic resize dimensions to the server.

use crate::icons::IconAtlas;
use crate::interaction;
use crate::links::{self, Link};
use crate::rich_copy::{self, Copied, Style};
use crate::theme_sync::{resolve_vt_color, to_color32};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Painter, Pos2, Rect,
    Sense, Stroke, Vec2,
    text::{LayoutJob, TextFormat},
};
use oxidite_proto::TermSize;
use oxidite_theme::Theme;
use oxidite_vt::{
    grid::{Attrs, Cell, Color as VtColor, CursorShape},
    parser::Parser,
    terminal::Terminal,
};

pub const PADDING_X: f32 = 10.0;
pub const PADDING_Y: f32 = 8.0;
const DEFAULT_SCROLLBACK: usize = 5_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct GridCoord {
    pub row: usize,
    pub col: usize,
}

#[derive(Debug, Clone, Copy)]
pub struct TerminalSelection {
    pub anchor: GridCoord,
    pub focus: GridCoord,
    /// A rectangle of cells rather than a run of text.
    pub block: bool,
}

impl TerminalSelection {
    #[must_use]
    pub fn ordered(self) -> (GridCoord, GridCoord) {
        if self.anchor <= self.focus {
            (self.anchor, self.focus)
        } else {
            (self.focus, self.anchor)
        }
    }

    fn columns(self) -> (usize, usize) {
        let (a, b) = (self.anchor.col, self.focus.col);
        (a.min(b), a.max(b))
    }

    #[must_use]
    pub fn contains(self, row: usize, col: usize) -> bool {
        let (start, end) = self.ordered();
        if self.block {
            let (left, right) = self.columns();
            return (start.row..=end.row).contains(&row) && (left..=right).contains(&col);
        }
        let cur = GridCoord { row, col };
        cur >= start && cur <= end
    }
}

pub struct TerminalRenderOpts<'a> {
    pub pane_id_salt: u64,
    pub font_size: f32,
    pub line_height: f32,
    pub focused: bool,
    pub is_active_pane: bool,
    pub dim_inactive_panes: bool,
    pub auto_copy_selection: bool,
    pub cursor_style: &'a str,
    pub cursor_blink: bool,
    pub detect_urls: bool,
    pub right_click_paste: bool,
    pub word_delimiters: &'a str,
    pub copy_formats: &'a str,
    /// Let the system input method compose text over the terminal.
    pub ime: bool,
    pub trim_block_selection: bool,
    pub search_query: &'a str,
    pub palette: &'a UiPalette,
    pub atlas: &'a IconAtlas,
}

#[derive(Debug, Default)]
pub struct CanvasOutput {
    pub resized_to: Option<TermSize>,
    pub clicked: bool,
    pub auto_copied_text: Option<Copied>,
    pub opened_url: Option<String>,
    pub opened_path: Option<String>,
    pub paste_requested: bool,
}

pub struct TerminalCanvas {
    pub terminal: Terminal,
    parser: Parser,
    pub selection: Option<TerminalSelection>,
    cached_metrics: Option<(u32, u32, u32, f32, f32)>,
    last_sent_size: TermSize,
    selecting: bool,
    /// Text the user asked to have colored, with its color index.
    highlights: Vec<(String, usize)>,
    trim_block: bool,
    /// Room the grid was last drawn in.
    pub area: Vec2,
    /// Text an input method is still composing.
    pub preedit: String,
}

impl TerminalCanvas {
    #[must_use]
    pub fn new(cols: u16, rows: u16) -> Self {
        let cols = cols.max(20);
        let rows = rows.max(5);
        Self {
            terminal: Terminal::with_scrollback(
                usize::from(cols),
                usize::from(rows),
                DEFAULT_SCROLLBACK,
            ),
            parser: Parser::new(),
            selection: None,
            cached_metrics: None,
            last_sent_size: TermSize { rows, cols },
            selecting: false,
            highlights: Vec::new(),
            trim_block: true,
            area: Vec2::ZERO,
            preedit: String::new(),
        }
    }

    pub fn reset(&mut self) {
        let cols = self.terminal.grid.cols;
        let rows = self.terminal.grid.rows;
        self.terminal = Terminal::with_scrollback(cols, rows, DEFAULT_SCROLLBACK);
        self.parser = Parser::new();
        self.selection = None;
    }

    /// Colors every occurrence of the selected text. Returns false with nothing selected.
    pub fn highlight_selection(&mut self) -> bool {
        let Some(text) = self.selected_text() else {
            return false;
        };
        let text = text.lines().next().unwrap_or_default().trim().to_string();
        if text.is_empty() {
            return false;
        }
        self.highlights.retain(|(t, _)| *t != text);
        if self.highlights.len() >= MAX_HIGHLIGHTS {
            self.highlights.remove(0);
        }
        let color = self.highlights.last().map_or(0, |(_, c)| c + 1);
        self.highlights.push((text, color));
        self.selection = None;
        true
    }

    pub fn clear_highlights(&mut self) {
        self.highlights.clear();
    }

    /// Width and height of one cell, in points.
    pub fn cell_size(&mut self, ui: &egui::Ui, font_size: f32, line_height: f32) -> (f32, f32) {
        self.measure_cell(ui, font_size, line_height)
    }

    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.parser.advance(&mut self.terminal, bytes);
        }
    }

    #[must_use]
    pub fn current_size(&self) -> TermSize {
        self.last_sent_size
    }

    pub fn sync_grid_size(&mut self, size: TermSize) -> bool {
        if size.cols != self.last_sent_size.cols || size.rows != self.last_sent_size.rows {
            self.last_sent_size = size;
            self.terminal
                .resize(usize::from(size.cols), usize::from(size.rows));
            self.selection = None;
            true
        } else {
            false
        }
    }

    #[must_use]
    pub fn app_cursor_keys(&self) -> bool {
        self.terminal.modes.application_cursor_keys
    }

    #[must_use]
    pub fn bracketed_paste(&self) -> bool {
        self.terminal.modes.bracketed_paste
    }

    #[must_use]
    pub fn alt_screen(&self) -> bool {
        self.terminal.modes.alternate_screen
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        self.terminal.grid.scroll_display(delta);
    }

    pub fn scroll_to_top(&mut self) {
        let max_scroll = self.terminal.grid.scrollback_len() as isize;
        if max_scroll > 0 {
            self.terminal.grid.scroll_display(max_scroll);
        }
    }

    pub fn scroll_to_bottom(&mut self) {
        self.terminal.grid.scroll_to_bottom();
    }

    /// Computes exact `(cols, rows)` fitting `avail` pixels at current font settings.
    pub fn measure_grid_for_size(
        ui: &egui::Ui,
        avail: Vec2,
        font_size: f32,
        line_height: f32,
    ) -> TermSize {
        let font_id = FontId::new(font_size, FontFamily::Monospace);
        let (cell_w, cell_h) = ui.fonts(|f| {
            let galley =
                f.layout_no_wrap("WWWWWWWWWW".to_string(), font_id.clone(), Color32::WHITE);
            let w = (galley.size().x / 10.0).max(4.0);
            let base_h = f.row_height(&font_id).max(8.0);
            let h = (base_h * (line_height / 1.15).clamp(0.85, 1.8)).max(8.0);
            (w, h)
        });
        let w = (avail.x - PADDING_X * 2.0).max(cell_w * 20.0);
        let h = (avail.y - PADDING_Y * 2.0).max(cell_h * 5.0);
        TermSize {
            cols: ((w / cell_w).floor() as usize).clamp(20, 500) as u16,
            rows: ((h / cell_h).floor() as usize).clamp(5, 200) as u16,
        }
    }

    /// Searches scrollback + active screen for case-insensitive matches and scrolls to match #target_idx.
    #[must_use]
    pub fn count_and_jump_search(&mut self, query: &str, target_idx: usize) -> usize {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return 0;
        }
        let sb_len = self.terminal.grid.scrollback_len();
        let active_rows = self.terminal.grid.rows;
        let total = sb_len + active_rows;
        let mut hit_rows: Vec<usize> = Vec::new();
        for abs_row in 0..total {
            let line = if abs_row < sb_len {
                self.terminal
                    .grid
                    .scrollback_row(abs_row)
                    .map(row_plain_text)
                    .unwrap_or_default()
            } else {
                let r = abs_row - sb_len;
                let prev_off = self.terminal.grid.display_offset();
                self.terminal.grid.scroll_to_bottom();
                let txt = self
                    .terminal
                    .grid
                    .display_row(r)
                    .map(row_plain_text)
                    .unwrap_or_default();
                if prev_off > 0 {
                    self.terminal.grid.scroll_display(prev_off as isize);
                }
                txt
            };
            let lower = line.to_ascii_lowercase();
            let mut pos = 0;
            while let Some(found) = lower[pos..].find(&q) {
                hit_rows.push(abs_row);
                pos += found + q.len().max(1);
            }
        }
        if let Some(&abs_r) = hit_rows.get(target_idx % hit_rows.len().max(1)) {
            let bottom_abs = sb_len + active_rows.saturating_sub(1);
            let desired_offset = bottom_abs.saturating_sub(abs_r).min(sb_len);
            self.terminal.grid.scroll_to_bottom();
            if desired_offset > 0 {
                self.terminal.grid.scroll_display(desired_offset as isize);
            }
        }
        hit_rows.len()
    }

    /// Extracts currently selected visible text, trimming trailing blanks per line.
    #[must_use]
    /// The OSC 8 link at `at`, or a URL, address or path found in that row's text.
    fn link_under(&self, at: GridCoord, detect: bool) -> Option<Link> {
        let row = self.terminal.grid.display_row(at.row)?;
        let cell = row.cells.get(at.col)?;
        if cell.hyperlink_id != 0 {
            let url = self.terminal.grid.lookup_hyperlink(cell.hyperlink_id)?;
            return Some(Link::Url(url.to_string()));
        }
        if !detect {
            return None;
        }
        // One character per cell keeps the column index aligned with the grid.
        let line: String = row
            .cells
            .iter()
            .map(|c| if c.is_wide_continuation() { '_' } else { c.ch })
            .collect();
        links::link_at(&line, at.col)
    }

    pub fn selected_text(&self) -> Option<String> {
        let lines: Vec<String> = self
            .selected_cells()?
            .into_iter()
            .map(|cells| cells.iter().map(|cell| cell.ch).collect())
            .collect();
        Some(lines.join("\n"))
    }

    /// The selection with the formats `choice` asks for, colored as `theme` draws it.
    #[must_use]
    pub fn selected_copy(&self, theme: &Theme, choice: &str) -> Option<Copied> {
        let text = self.selected_text().filter(|s| !s.is_empty())?;
        if choice == rich_copy::PLAIN {
            return Some(Copied::plain(text));
        }
        let rgb = |c: Color32| [c.r(), c.g(), c.b()];
        let base = Style {
            fg: rgb(to_color32(theme.foreground)),
            bg: rgb(to_color32(theme.background)),
            bold: false,
            italic: false,
            underline: false,
            strike: false,
        };
        let style = |cell: &Cell| {
            let mut fg = resolve_vt_color(cell.fg, theme.foreground, theme);
            let mut bg = resolve_vt_color(cell.bg, theme.background, theme);
            if cell.attrs.contains(Attrs::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
                if cell.fg == VtColor::Default {
                    bg = to_color32(theme.foreground);
                }
                if cell.bg == VtColor::Default {
                    fg = to_color32(theme.background);
                }
            }
            Style {
                fg: rgb(fg),
                bg: rgb(bg),
                bold: cell.attrs.contains(Attrs::BOLD),
                italic: cell.attrs.contains(Attrs::ITALIC),
                underline: cell.attrs.contains(Attrs::UNDERLINE),
                strike: cell.attrs.contains(Attrs::STRIKETHROUGH),
            }
        };
        let lines: Vec<rich_copy::Line> = self
            .selected_cells()?
            .into_iter()
            .map(|cells| {
                let mut runs: rich_copy::Line = Vec::new();
                for cell in cells {
                    let next = style(&cell);
                    match runs.last_mut() {
                        Some((run, current)) if *current == next => run.push(cell.ch),
                        _ => runs.push((cell.ch.to_string(), next)),
                    }
                }
                runs
            })
            .collect();
        Some(Copied::styled(text, &lines, base, choice))
    }

    /// Selected cells line by line, without wide-character fillers or trimmed blanks.
    fn selected_cells(&self) -> Option<Vec<Vec<Cell>>> {
        let sel = self.selection?;
        let (start, end) = sel.ordered();
        let mut lines = Vec::new();
        for r in start.row..=end.row {
            let Some(row) = self.terminal.grid.display_row(r) else {
                continue;
            };
            let (left, right) = sel.columns();
            let c_start = if sel.block {
                left
            } else if r == start.row {
                start.col
            } else {
                0
            };
            let c_end = if sel.block {
                right.min(self.terminal.grid.cols.saturating_sub(1))
            } else if r == end.row {
                end.col.min(self.terminal.grid.cols.saturating_sub(1))
            } else {
                self.terminal.grid.cols.saturating_sub(1)
            };
            if c_start > c_end {
                continue;
            }
            let mut line = Vec::new();
            for c in c_start..=c_end {
                if let Some(cell) = row.cells.get(c)
                    && !cell.is_wide_continuation()
                {
                    line.push(cell.clone());
                }
            }
            if !sel.block || self.trim_block {
                while line.last().is_some_and(|c: &Cell| c.ch.is_whitespace()) {
                    line.pop();
                }
            }
            lines.push(line);
        }
        (!lines.is_empty()).then_some(lines)
    }

    fn measure_cell(&mut self, ui: &egui::Ui, font_size: f32, line_height: f32) -> (f32, f32) {
        let font_bits = font_size.to_bits();
        let lh_bits = line_height.to_bits();
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        if let Some((fb, lb, pb, w, h)) = self.cached_metrics
            && fb == font_bits
            && lb == lh_bits
            && pb == ppp_bits
        {
            return (w, h);
        }

        let font_id = FontId::new(font_size, FontFamily::Monospace);
        let (w, h) = ui.fonts(|f| {
            let sample = "WWWWWWWWWW";
            let galley = f.layout_no_wrap(sample.to_string(), font_id.clone(), Color32::WHITE);
            let w = (galley.size().x / 10.0).max(4.0);
            let base_h = f.row_height(&font_id).max(8.0);
            let h = (base_h * (line_height / 1.15).clamp(0.85, 1.8)).max(8.0);
            (w, h)
        });
        self.cached_metrics = Some((font_bits, lh_bits, ppp_bits, w, h));
        (w, h)
    }

    /// Renders the terminal grid and returns resize / click / copy / zoom interactions.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        opts: TerminalRenderOpts<'_>,
    ) -> CanvasOutput {
        let mut output = CanvasOutput::default();
        let avail = ui.available_size();
        let rect = Rect::from_min_size(ui.cursor().min, avail);
        let top_btn_rect = Rect::from_min_size(
            Pos2::new(rect.right() - 42.0, rect.top() + 10.0),
            Vec2::splat(30.0),
        );
        let bot_btn_rect = Rect::from_min_size(
            Pos2::new(rect.right() - 42.0, rect.bottom() - 40.0),
            Vec2::splat(30.0),
        );
        let show_jump = !self.terminal.modes.alternate_screen
            && rect.height() > 110.0
            && (self.terminal.grid.display_offset() > 0 || self.terminal.grid.scrollback_len() > 0);
        let top_resp = show_jump.then(|| {
            ui.interact(
                top_btn_rect,
                ui.id().with(("term_jump_top", opts.pane_id_salt)),
                Sense::click(),
            )
        });
        let bot_resp = show_jump.then(|| {
            ui.interact(
                bot_btn_rect,
                ui.id().with(("term_jump_bot", opts.pane_id_salt)),
                Sense::click(),
            )
        });

        let (_, response) = ui.allocate_exact_size(avail, Sense::click_and_drag());
        let minimized = ui.ctx().input(|i| i.viewport().minimized == Some(true));
        if !ui.is_rect_visible(rect) || minimized {
            return output;
        }

        if let Some(ref tr) = top_resp
            && tr.clicked()
        {
            self.scroll_to_top();
            output.clicked = true;
            return output;
        }
        if let Some(ref br) = bot_resp
            && br.clicked()
        {
            self.scroll_to_bottom();
            output.clicked = true;
            return output;
        }

        if response.clicked() || response.drag_started() {
            // Surrender focus from any inline TextEdit without grabbing egui/Wayland IME focus on
            // the terminal canvas itself (`handle_shortcuts_and_input` reads raw events directly).
            ui.memory_mut(|m| {
                if let Some(fid) = m.focused() {
                    m.surrender_focus(fid);
                }
            });
            output.clicked = true;
        }

        let (cell_w, cell_h) = self.measure_cell(ui, opts.font_size, opts.line_height);
        self.area = avail;
        let inner = rect.shrink2(Vec2::new(PADDING_X, PADDING_Y));
        if avail.x >= 72.0 && avail.y >= 36.0 {
            let cols = ((inner.width() / cell_w).floor() as usize).clamp(10, 500) as u16;
            let rows = ((inner.height() / cell_h).floor() as usize).clamp(3, 200) as u16;

            if cols != self.last_sent_size.cols || rows != self.last_sent_size.rows {
                self.last_sent_size = TermSize { rows, cols };
                self.terminal.resize(usize::from(cols), usize::from(rows));
                self.selection = None;
                output.resized_to = Some(self.last_sent_size);
            }
        }

        self.trim_block = opts.trim_block_selection;
        if response.hovered() {
            // Ctrl/Cmd + wheel never reaches here: egui reports it as a zoom, not a scroll.
            let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y + i.raw_scroll_delta.y);
            if scroll_delta.abs() > 1.0 {
                let lines = (scroll_delta / cell_h).round() as isize;
                if lines != 0 {
                    self.terminal.grid.scroll_display(lines);
                }
            }
        }

        let coord_from_pos = |pos: Pos2| -> GridCoord {
            let rel_x = (pos.x - inner.left()).max(0.0);
            let rel_y = (pos.y - inner.top()).max(0.0);
            let col =
                ((rel_x / cell_w).floor() as usize).min(self.terminal.grid.cols.saturating_sub(1));
            let row =
                ((rel_y / cell_h).floor() as usize).min(self.terminal.grid.rows.saturating_sub(1));
            GridCoord { row, col }
        };

        if response.drag_started()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let coord = coord_from_pos(pos);
            self.selection = Some(TerminalSelection {
                anchor: coord,
                focus: coord,
                block: ui.input(|i| i.modifiers.alt),
            });
            self.selecting = true;
        } else if self.selecting
            && response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(ref mut sel) = self.selection
        {
            sel.focus = coord_from_pos(pos);
        } else if response.drag_stopped() {
            self.selecting = false;
            if opts.auto_copy_selection {
                output.auto_copied_text = self.selected_copy(theme, opts.copy_formats);
            }
        } else if response.double_clicked()
            && let Some(pos) = response.interact_pointer_pos()
        {
            let at = coord_from_pos(pos);
            if let Some(row) = self.terminal.grid.display_row(at.row) {
                let line: Vec<char> = row
                    .cells
                    .iter()
                    .map(|c| if c.is_wide_continuation() { '_' } else { c.ch })
                    .collect();
                let (from, to) = interaction::word_at(&line, at.col, opts.word_delimiters);
                self.selection = Some(TerminalSelection {
                    anchor: GridCoord {
                        row: at.row,
                        col: from,
                    },
                    focus: GridCoord {
                        row: at.row,
                        col: to,
                    },
                    block: false,
                });
                if opts.auto_copy_selection {
                    output.auto_copied_text = self.selected_copy(theme, opts.copy_formats);
                }
            }
        } else if response.clicked() && !ui.input(|i| i.modifiers.shift) {
            if ui.input(|i| i.modifiers.ctrl || i.modifiers.command)
                && let Some(pos) = response.interact_pointer_pos()
            {
                match self.link_under(coord_from_pos(pos), opts.detect_urls) {
                    Some(Link::Url(url)) => output.opened_url = Some(url),
                    Some(Link::Path(path)) => output.opened_path = Some(path),
                    None => {}
                }
            }
            self.selection = None;
        }

        // PuTTY style: right click copies a selection, or pastes when there is none.
        if opts.right_click_paste && response.secondary_clicked() {
            match self.selected_copy(theme, opts.copy_formats) {
                Some(copied) => {
                    output.auto_copied_text = Some(copied);
                    self.selection = None;
                }
                None => output.paste_requested = true,
            }
            output.clicked = true;
        }

        if response.hovered() {
            let over_link = ui
                .input(|i| {
                    (i.modifiers.ctrl || i.modifiers.command)
                        .then(|| i.pointer.hover_pos())
                        .flatten()
                })
                .is_some_and(|pos| {
                    self.link_under(coord_from_pos(pos), opts.detect_urls)
                        .is_some()
                });
            ui.ctx().set_cursor_icon(if over_link {
                CursorIcon::PointingHand
            } else {
                CursorIcon::Text
            });
        }

        let painter = ui.painter_at(rect);
        let default_bg = crate::web_themes::surface(to_color32(theme.background));
        painter.rect_filled(rect, CornerRadius::ZERO, default_bg);

        let font_id = FontId::new(opts.font_size, FontFamily::Monospace);
        let grid_rows = self.terminal.grid.rows;
        let grid_cols = self.terminal.grid.cols;

        let q_lower = opts.search_query.trim().to_ascii_lowercase();
        for r in 0..grid_rows {
            let Some(row) = self.terminal.grid.display_row(r) else {
                continue;
            };
            let y0 = inner.top() + (r as f32) * cell_h;

            // Collect search match columns for this row if scrollback search is active.
            let mut match_cols: Vec<bool> = Vec::new();
            if !q_lower.is_empty() {
                match_cols.resize(grid_cols, false);
                let row_txt = row_plain_text(row);
                let row_low = row_txt.to_ascii_lowercase();
                let mut start = 0;
                while let Some(pos) = row_low[start..].find(&q_lower) {
                    let abs = start + pos;
                    let char_start = row_low[..abs].chars().count();
                    let char_len = q_lower.chars().count();
                    for mc in match_cols.iter_mut().skip(char_start).take(char_len) {
                        *mc = true;
                    }
                    start = abs + q_lower.len().max(1);
                }
            }

            let mut colored: Vec<Option<Color32>> = Vec::new();
            if !self.highlights.is_empty() {
                let line: Vec<char> = row.cells.iter().map(|c| c.ch).collect();
                colored = vec![None; line.len()];
                for (text, index) in &self.highlights {
                    let needle: Vec<char> = text.chars().collect();
                    let color = highlight_color(*index);
                    for (at, window) in line.windows(needle.len()).enumerate() {
                        if window == needle.as_slice() {
                            colored[at..at + needle.len()].fill(Some(color));
                        }
                    }
                }
            }

            // Pass 1: Coalesce contiguous same-color background rectangles per row.
            let mut run_start: Option<(usize, Color32)> = None;
            for c in 0..grid_cols {
                let Some(cell) = row.cells.get(c) else {
                    break;
                };
                let selected = self.selection.is_some_and(|s| s.contains(r, c));
                let matched = match_cols.get(c).copied().unwrap_or(false);
                let bg_color = if selected {
                    to_color32(theme.selection_bg)
                } else if matched {
                    opts.palette.warn32()
                } else if let Some(Some(color)) = colored.get(c) {
                    *color
                } else {
                    let inverse = cell.attrs.contains(Attrs::INVERSE);
                    if inverse {
                        resolve_vt_color(cell.fg, theme.foreground, theme)
                    } else if cell.bg == VtColor::Default {
                        default_bg
                    } else {
                        resolve_vt_color(cell.bg, theme.background, theme)
                    }
                };

                let non_default = bg_color != default_bg;
                match run_start {
                    Some((_start_c, cur_col)) if non_default && cur_col == bg_color => {}
                    Some((start_c, cur_col)) => {
                        paint_bg_span(
                            &painter,
                            inner.left(),
                            y0,
                            start_c,
                            c,
                            cell_w,
                            cell_h,
                            cur_col,
                        );
                        run_start = non_default.then_some((c, bg_color));
                    }
                    None => {
                        run_start = non_default.then_some((c, bg_color));
                    }
                }
            }
            if let Some((start_c, cur_col)) = run_start {
                paint_bg_span(
                    &painter,
                    inner.left(),
                    y0,
                    start_c,
                    grid_cols,
                    cell_w,
                    cell_h,
                    cur_col,
                );
            }

            // Pass 2: Column-locked rendering so every cell stays strictly aligned to `c * cell_w`.
            // Contiguous visible ASCII runs (with exact space gaps preserved) batch into `LayoutJob`
            // anchored at `(start_col * cell_w, y0)`; non-ASCII / box / block chars anchor individually.
            let flush_ascii_run =
                |start_c: usize, text: &str, fmt: Option<(Color32, bool, bool, bool)>| {
                    if text.is_empty() {
                        return;
                    }
                    let Some((fg_c, it, ul, st)) = fmt else {
                        return;
                    };
                    if text.bytes().all(|b| b == b' ') && !ul && !st {
                        return;
                    }
                    let mut job = LayoutJob::default();
                    job.wrap.max_width = f32::INFINITY;
                    append_run(&mut job, text, &font_id, fg_c, it, ul, st);
                    let galley = ui.fonts(|f| f.layout_job(job));
                    painter.galley(
                        Pos2::new(inner.left() + (start_c as f32) * cell_w, y0),
                        galley,
                        to_color32(theme.foreground),
                    );
                };

            let mut run_start_col: usize = 0;
            let mut run_text = String::new();
            let mut run_fmt: Option<(Color32, bool, bool, bool)> = None;

            for c in 0..grid_cols {
                let Some(cell) = row.cells.get(c) else {
                    break;
                };
                if cell.is_wide_continuation() {
                    flush_ascii_run(run_start_col, &run_text, run_fmt);
                    run_text.clear();
                    run_fmt = None;
                    continue;
                }
                let ch = if cell.attrs.contains(Attrs::HIDDEN) {
                    ' '
                } else {
                    cell.ch
                };

                let selected = self.selection.is_some_and(|s| s.contains(r, c));
                let matched = match_cols.get(c).copied().unwrap_or(false);
                let inverse = cell.attrs.contains(Attrs::INVERSE);
                let mut fg = if !selected && matched {
                    opts.palette.bg32()
                } else if !selected && matches!(colored.get(c), Some(Some(_))) {
                    Color32::BLACK
                } else if inverse {
                    resolve_vt_color(cell.bg, theme.background, theme)
                } else {
                    resolve_vt_color(cell.fg, theme.foreground, theme)
                };
                if cell.attrs.contains(Attrs::DIM) {
                    fg = Color32::from_rgba_premultiplied(
                        (u16::from(fg.r()) * 2 / 3) as u8,
                        (u16::from(fg.g()) * 2 / 3) as u8,
                        (u16::from(fg.b()) * 2 / 3) as u8,
                        fg.a(),
                    );
                }
                let italic = cell.attrs.contains(Attrs::ITALIC);
                let underline = cell.attrs.contains(Attrs::UNDERLINE)
                    || (opts.detect_urls && cell.hyperlink_id != 0);
                let strike = cell.attrs.contains(Attrs::STRIKETHROUGH);
                let style_key = (fg, italic, underline, strike);

                if !ch.is_ascii() || cell.is_wide_lead() {
                    flush_ascii_run(run_start_col, &run_text, run_fmt);
                    run_text.clear();
                    run_fmt = None;
                    if ch != ' ' || underline || strike {
                        let mut char_buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut char_buf);
                        let mut job = LayoutJob::default();
                        job.wrap.max_width = f32::INFINITY;
                        append_run(&mut job, s, &font_id, fg, italic, underline, strike);
                        let galley = ui.fonts(|f| f.layout_job(job));
                        painter.galley(
                            Pos2::new(inner.left() + (c as f32) * cell_w, y0),
                            galley,
                            to_color32(theme.foreground),
                        );
                    }
                    continue;
                }

                if ch == ' ' && !underline && !strike {
                    // Flush preceding word so every word starts at its exact `col * cell_w`.
                    flush_ascii_run(run_start_col, &run_text, run_fmt);
                    run_text.clear();
                    run_fmt = None;
                    continue;
                }

                if run_fmt == Some(style_key) {
                    run_text.push(ch);
                } else {
                    flush_ascii_run(run_start_col, &run_text, run_fmt);
                    run_text.clear();
                    run_start_col = c;
                    run_text.push(ch);
                    run_fmt = Some(style_key);
                }
            }
            flush_ascii_run(run_start_col, &run_text, run_fmt);
        }

        // Paint cursor when scrolled to live bottom and cursor is visible.
        let blink_visible = if opts.cursor_blink && opts.focused && opts.is_active_pane {
            let t = ui.input(|i| i.time);
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(500));
            (t % 1.1) < 0.68
        } else {
            true
        };
        if self.terminal.grid.display_offset() == 0
            && self.terminal.modes.cursor_visible
            && blink_visible
        {
            let crow = self.terminal.grid.cursor.row;
            let ccol = self.terminal.grid.cursor.col;
            if crow < grid_rows && ccol < grid_cols {
                let cx = inner.left() + (ccol as f32) * cell_w;
                let cy = inner.top() + (crow as f32) * cell_h;
                let cursor_col = to_color32(theme.cursor);
                let cursor_rect = Rect::from_min_size(Pos2::new(cx, cy), Vec2::new(cell_w, cell_h));

                let desired_shape = match opts.cursor_style {
                    "underline" => CursorShape::Underline,
                    "bar" => CursorShape::Bar,
                    _ => self.terminal.grid.cursor.shape,
                };
                if !opts.focused || !opts.is_active_pane {
                    painter.rect_stroke(
                        cursor_rect,
                        CornerRadius::ZERO,
                        Stroke::new(1.0_f32, cursor_col),
                        egui::StrokeKind::Inside,
                    );
                } else {
                    match desired_shape {
                        CursorShape::Block => {
                            painter.rect_filled(cursor_rect, CornerRadius::ZERO, cursor_col);
                            if let Some(row_ref) = self.terminal.grid.display_row(crow)
                                && let Some(cell) = row_ref.cells.get(ccol)
                                && cell.ch != ' '
                                && !cell.is_wide_continuation()
                            {
                                let mut s = [0u8; 4];
                                let txt = cell.ch.encode_utf8(&mut s);
                                painter.text(
                                    cursor_rect.left_top(),
                                    Align2::LEFT_TOP,
                                    txt,
                                    font_id,
                                    default_bg,
                                );
                            }
                        }
                        CursorShape::Underline => {
                            let ul = Rect::from_min_max(
                                Pos2::new(cx, cy + (cell_h - 2.0).max(0.0)),
                                Pos2::new(cx + cell_w, cy + cell_h),
                            );
                            painter.rect_filled(ul, CornerRadius::ZERO, cursor_col);
                        }
                        CursorShape::Bar => {
                            let bar = Rect::from_min_max(
                                Pos2::new(cx, cy),
                                Pos2::new(cx + 2.0, cy + cell_h),
                            );
                            painter.rect_filled(bar, CornerRadius::ZERO, cursor_col);
                        }
                    }
                }
            }
        }

        // Scrollback indicator pill in top-right corner when scrolled back into history.
        let scroll_off = self.terminal.grid.display_offset();
        if scroll_off > 0 {
            let label = format!("Scroll +{scroll_off} lines");
            let pill_pos = Pos2::new(rect.right() - 12.0, rect.top() + 8.0);
            painter.text(
                pill_pos,
                Align2::RIGHT_TOP,
                label,
                FontId::new(11.0, FontFamily::Proportional),
                to_color32(theme.tokens().accent_primary),
            );
        }

        // Floating circular jumpTop / jumpBottom controls (.jump-btn in style.css)
        if let (Some(tr), Some(br)) = (top_resp, bot_resp) {
            let draw_jump = |btn_rect: Rect, hovered: bool, tex: &egui::TextureHandle| {
                let fill = if hovered {
                    opts.palette.bg3_32()
                } else {
                    Color32::from_rgba_unmultiplied(
                        opts.palette.bg2.r,
                        opts.palette.bg2.g,
                        opts.palette.bg2.b,
                        220,
                    )
                };
                let stroke_col = if hovered {
                    opts.palette.acc32()
                } else {
                    opts.palette.line32()
                };
                let fg_col = if hovered {
                    opts.palette.acc32()
                } else {
                    opts.palette.fg32()
                };
                painter.circle_filled(btn_rect.center(), 15.0, fill);
                painter.circle_stroke(btn_rect.center(), 15.0, Stroke::new(1.0_f32, stroke_col));
                crate::icons::draw_tex_icon(
                    &painter,
                    Rect::from_center_size(btn_rect.center(), Vec2::splat(16.0)),
                    tex,
                    fg_col,
                );
            };
            if self.terminal.grid.scrollback_len() > 0 {
                draw_jump(top_btn_rect, tr.hovered(), &opts.atlas.jump_top);
            }
            if self.terminal.grid.display_offset() > 0 {
                draw_jump(bot_btn_rect, br.hovered(), &opts.atlas.jump_bottom);
            }
        }

        // Asking for an input method here lets CJK and other composed text be typed.
        let typing_here =
            opts.ime && opts.focused && opts.is_active_pane && ui.memory(|m| m.focused().is_none());
        if typing_here {
            let cursor = &self.terminal.grid.cursor;
            let at = Pos2::new(
                inner.left() + cursor.col as f32 * cell_w,
                inner.top() + cursor.row as f32 * cell_h,
            );
            if !self.preedit.is_empty() {
                let galley = painter.layout_no_wrap(
                    self.preedit.clone(),
                    FontId::new(opts.font_size, FontFamily::Monospace),
                    to_color32(theme.foreground),
                );
                let back = Rect::from_min_size(at, Vec2::new(galley.size().x, cell_h));
                painter.rect_filled(back, CornerRadius::ZERO, to_color32(theme.selection_bg));
                painter.galley(at, galley, to_color32(theme.foreground));
                painter.line_segment(
                    [back.left_bottom(), back.right_bottom()],
                    Stroke::new(1.0_f32, to_color32(theme.cursor)),
                );
            }
            // egui works in layer coordinates; the window wants them on screen.
            let to_screen = ui
                .ctx()
                .layer_transform_to_global(ui.layer_id())
                .unwrap_or_default();
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    rect: to_screen * inner,
                    cursor_rect: to_screen * Rect::from_min_size(at, Vec2::new(cell_w, cell_h)),
                });
            });
        }

        if !opts.is_active_pane && opts.dim_inactive_panes {
            painter.rect_filled(
                rect,
                CornerRadius::ZERO,
                Color32::from_rgba_unmultiplied(0, 0, 0, 72),
            );
        }

        output
    }
}

const MAX_HIGHLIGHTS: usize = 8;

fn highlight_color(index: usize) -> Color32 {
    const COLORS: [(u8, u8, u8); 4] = [
        (240, 200, 70),
        (110, 210, 140),
        (110, 180, 250),
        (230, 140, 220),
    ];
    let (r, g, b) = COLORS[index % COLORS.len()];
    Color32::from_rgb(r, g, b)
}

fn row_plain_text(row: &oxidite_vt::grid::Row) -> String {
    let mut s = String::with_capacity(row.cells.len());
    for cell in &row.cells {
        if !cell.is_wide_continuation() {
            s.push(cell.ch);
        }
    }
    s
}

#[allow(clippy::too_many_arguments)]
fn paint_bg_span(
    painter: &Painter,
    left: f32,
    y0: f32,
    start_c: usize,
    end_c: usize,
    cell_w: f32,
    cell_h: f32,
    color: Color32,
) {
    let x0 = left + (start_c as f32) * cell_w;
    let x1 = left + (end_c as f32) * cell_w;
    let span = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y0 + cell_h));
    painter.rect_filled(span, CornerRadius::ZERO, color);
}

fn append_run(
    job: &mut LayoutJob,
    text: &str,
    font_id: &FontId,
    color: Color32,
    italics: bool,
    underline: bool,
    strikethrough: bool,
) {
    let fmt = TextFormat {
        font_id: font_id.clone(),
        color,
        italics,
        underline: if underline {
            Stroke::new(1.0_f32, color)
        } else {
            Stroke::NONE
        },
        strikethrough: if strikethrough {
            Stroke::new(1.0_f32, color)
        } else {
            Stroke::NONE
        },
        ..Default::default()
    };
    job.append(text, 0.0, fmt);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_orders_and_extracts_trimmed_lines() {
        let mut canvas = TerminalCanvas::new(20, 5);
        canvas.feed_bytes(b"hello world\r\nsecond line");
        canvas.selection = Some(TerminalSelection {
            anchor: GridCoord { row: 1, col: 5 },
            focus: GridCoord { row: 0, col: 0 },
            block: false,
        });
        let text = canvas.selected_text().unwrap();
        assert_eq!(text, "hello world\nsecond");
    }

    #[test]
    fn rectangles_select_the_same_columns_on_every_row() {
        let mut canvas = TerminalCanvas::new(20, 5);
        canvas.feed_bytes(b"ab cd\r\nx");
        canvas.selection = Some(TerminalSelection {
            anchor: GridCoord { row: 0, col: 0 },
            focus: GridCoord { row: 1, col: 2 },
            block: true,
        });
        assert_eq!(canvas.selected_text().unwrap(), "ab\nx");
        canvas.trim_block = false;
        assert_eq!(canvas.selected_text().unwrap(), "ab \nx  ");
    }
}
