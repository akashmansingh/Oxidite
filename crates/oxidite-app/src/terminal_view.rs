//! Cached monospace terminal grid widget backed by `oxidite-vt`.
//!
//! Renders visible + scrollback cells directly via batched `egui::Shape` primitives, keeping cell
//! metric measurement cached across frames and syncing dynamic resize dimensions to the server.

use crate::theme_sync::{resolve_vt_color, to_color32};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Painter, Pos2, Rect,
    Sense, Stroke, Vec2,
    text::{LayoutJob, TextFormat},
};
use oxidite_proto::TermSize;
use oxidite_theme::Theme;
use oxidite_vt::{
    grid::{Attrs, Color as VtColor, CursorShape},
    parser::Parser,
    terminal::Terminal,
};

const PADDING_X: f32 = 10.0;
const PADDING_Y: f32 = 8.0;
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

    #[must_use]
    pub fn contains(self, row: usize, col: usize) -> bool {
        let (start, end) = self.ordered();
        let cur = GridCoord { row, col };
        cur >= start && cur <= end
    }
}

pub struct TerminalCanvas {
    pub terminal: Terminal,
    parser: Parser,
    pub selection: Option<TerminalSelection>,
    cached_metrics: Option<(u32, u32, f32, f32)>,
    last_sent_size: TermSize,
    selecting: bool,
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
        }
    }

    pub fn reset(&mut self) {
        let cols = self.terminal.grid.cols;
        let rows = self.terminal.grid.rows;
        self.terminal = Terminal::with_scrollback(cols, rows, DEFAULT_SCROLLBACK);
        self.parser = Parser::new();
        self.selection = None;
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

    #[must_use]
    pub fn app_cursor_keys(&self) -> bool {
        self.terminal.modes.application_cursor_keys
    }

    #[must_use]
    pub fn bracketed_paste(&self) -> bool {
        self.terminal.modes.bracketed_paste
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        self.terminal.grid.scroll_display(delta);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.terminal.grid.scroll_to_bottom();
    }

    /// Extracts currently selected visible text, trimming trailing blanks per line.
    #[must_use]
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        let (start, end) = sel.ordered();
        let mut lines = Vec::new();
        for r in start.row..=end.row {
            let Some(row) = self.terminal.grid.display_row(r) else {
                continue;
            };
            let c_start = if r == start.row { start.col } else { 0 };
            let c_end = if r == end.row {
                end.col.min(self.terminal.grid.cols.saturating_sub(1))
            } else {
                self.terminal.grid.cols.saturating_sub(1)
            };
            if c_start > c_end {
                continue;
            }
            let mut line = String::new();
            for c in c_start..=c_end {
                if let Some(cell) = row.cells.get(c)
                    && !cell.is_wide_continuation()
                {
                    line.push(cell.ch);
                }
            }
            lines.push(line.trim_end().to_string());
        }
        if lines.is_empty() {
            None
        } else {
            Some(lines.join("\n"))
        }
    }

    fn measure_cell(&mut self, ui: &egui::Ui, font_size: f32) -> (f32, f32) {
        let font_bits = font_size.to_bits();
        let ppp_bits = ui.ctx().pixels_per_point().to_bits();
        if let Some((fb, pb, w, h)) = self.cached_metrics
            && fb == font_bits
            && pb == ppp_bits
        {
            return (w, h);
        }

        let font_id = FontId::new(font_size, FontFamily::Monospace);
        let (w, h) = ui.fonts(|f| {
            let sample = "WWWWWWWWWW";
            let galley = f.layout_no_wrap(sample.to_string(), font_id.clone(), Color32::WHITE);
            let w = (galley.size().x / 10.0).max(4.0);
            let h = f.row_height(&font_id).max(8.0);
            (w, h)
        });
        self.cached_metrics = Some((font_bits, ppp_bits, w, h));
        (w, h)
    }

    /// Renders the terminal grid and returns `Some(new_size)` when a resize should be sent to the backend.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: &Theme,
        font_size: f32,
        focused: bool,
    ) -> Option<TermSize> {
        let avail = ui.available_size();
        let (rect, response) = ui.allocate_exact_size(avail, Sense::click_and_drag());
        if !ui.is_rect_visible(rect) {
            return None;
        }

        if response.clicked() {
            response.request_focus();
        }

        let (cell_w, cell_h) = self.measure_cell(ui, font_size);
        let inner = rect.shrink2(Vec2::new(PADDING_X, PADDING_Y));
        let cols = ((inner.width() / cell_w).floor() as usize).clamp(10, 500) as u16;
        let rows = ((inner.height() / cell_h).floor() as usize).clamp(3, 200) as u16;

        let mut resized_to = None;
        if cols != self.last_sent_size.cols || rows != self.last_sent_size.rows {
            self.last_sent_size = TermSize { rows, cols };
            self.terminal.resize(usize::from(cols), usize::from(rows));
            self.selection = None;
            resized_to = Some(self.last_sent_size);
        }

        // Mouse wheel scrollback.
        if response.hovered() {
            let scroll_delta = ui.input(|i| i.smooth_scroll_delta.y + i.raw_scroll_delta.y);
            if scroll_delta.abs() > 1.0 {
                let lines = (scroll_delta / cell_h).round() as isize;
                if lines != 0 {
                    self.terminal.grid.scroll_display(lines);
                }
            }
        }

        // Mouse text selection.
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
        } else if response.clicked() && !ui.input(|i| i.modifiers.shift) {
            self.selection = None;
        }

        if response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Text);
        }

        let painter = ui.painter_at(rect);
        let default_bg = to_color32(theme.background);
        painter.rect_filled(rect, CornerRadius::ZERO, default_bg);

        let font_id = FontId::new(font_size, FontFamily::Monospace);
        let grid_rows = self.terminal.grid.rows;
        let grid_cols = self.terminal.grid.cols;

        for r in 0..grid_rows {
            let Some(row) = self.terminal.grid.display_row(r) else {
                continue;
            };
            let y0 = inner.top() + (r as f32) * cell_h;

            // Pass 1: Coalesce contiguous same-color background rectangles per row.
            let mut run_start: Option<(usize, Color32)> = None;
            for c in 0..grid_cols {
                let Some(cell) = row.cells.get(c) else {
                    break;
                };
                let selected = self.selection.is_some_and(|s| s.contains(r, c));
                let bg_color = if selected {
                    to_color32(theme.selection_bg)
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

            // Pass 2: Build one LayoutJob per visible row so styled text batches into minimal draw calls.
            let mut job = LayoutJob::default();
            job.wrap.max_width = f32::INFINITY;
            let mut has_visible_glyph = false;
            let mut run_text = String::new();
            let mut run_fmt: Option<(Color32, bool, bool, bool)> = None;

            for c in 0..grid_cols {
                let Some(cell) = row.cells.get(c) else {
                    break;
                };
                if cell.is_wide_continuation() {
                    continue;
                }
                let ch = if cell.attrs.contains(Attrs::HIDDEN) {
                    ' '
                } else {
                    cell.ch
                };
                if ch != ' '
                    || cell.attrs.contains(Attrs::UNDERLINE)
                    || cell.attrs.contains(Attrs::STRIKETHROUGH)
                {
                    has_visible_glyph = true;
                }

                let inverse = cell.attrs.contains(Attrs::INVERSE);
                let mut fg = if inverse {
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
                let underline = cell.attrs.contains(Attrs::UNDERLINE) || cell.hyperlink_id != 0;
                let strike = cell.attrs.contains(Attrs::STRIKETHROUGH);
                let style_key = (fg, italic, underline, strike);

                if run_fmt == Some(style_key) {
                    run_text.push(ch);
                } else {
                    if let Some((prev_fg, prev_it, prev_ul, prev_st)) = run_fmt
                        && !run_text.is_empty()
                    {
                        append_run(
                            &mut job, &run_text, &font_id, prev_fg, prev_it, prev_ul, prev_st,
                        );
                    }
                    run_text.clear();
                    run_text.push(ch);
                    run_fmt = Some(style_key);
                }
            }
            if let Some((prev_fg, prev_it, prev_ul, prev_st)) = run_fmt
                && !run_text.is_empty()
            {
                append_run(
                    &mut job, &run_text, &font_id, prev_fg, prev_it, prev_ul, prev_st,
                );
            }

            if has_visible_glyph && !job.is_empty() {
                let galley = ui.fonts(|f| f.layout_job(job));
                painter.galley(
                    Pos2::new(inner.left(), y0),
                    galley,
                    to_color32(theme.foreground),
                );
            }
        }

        // Paint cursor when scrolled to live bottom and cursor is visible.
        if self.terminal.grid.display_offset() == 0 && self.terminal.modes.cursor_visible {
            let crow = self.terminal.grid.cursor.row;
            let ccol = self.terminal.grid.cursor.col;
            if crow < grid_rows && ccol < grid_cols {
                let cx = inner.left() + (ccol as f32) * cell_w;
                let cy = inner.top() + (crow as f32) * cell_h;
                let cursor_col = to_color32(theme.cursor);
                let cursor_rect = Rect::from_min_size(Pos2::new(cx, cy), Vec2::new(cell_w, cell_h));

                if !focused {
                    painter.rect_stroke(
                        cursor_rect,
                        CornerRadius::ZERO,
                        Stroke::new(1.0_f32, cursor_col),
                        egui::StrokeKind::Inside,
                    );
                } else {
                    match self.terminal.grid.cursor.shape {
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

        resized_to
    }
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
        });
        let text = canvas.selected_text().unwrap();
        assert_eq!(text, "hello world\nsecond");
    }
}
