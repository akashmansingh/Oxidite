//! Serializes Terminal screen state into compact ANSI repaint escape sequences.
//!
//! When a client attaches or reconnects and its requested offset is outside
//! the replay buffer, the server sends a Snapshot frame containing escape
//! sequences that repaint the full screen state identically without client-side custom logic.

#![allow(clippy::similar_names, clippy::if_not_else)]

use crate::grid::{Attrs, Color, CursorShape, Grid};
use crate::terminal::Terminal;
use std::io::Write;

/// Serializes visible terminal screen state into compact ANSI repaint bytes.
#[must_use]
pub fn serialize_snapshot(terminal: &Terminal) -> Vec<u8> {
    let mut out = Vec::with_capacity((terminal.grid.rows * terminal.grid.cols / 2).max(256));
    if terminal.modes.alternate_screen {
        out.extend_from_slice(b"\x1b[?1049h");
    } else {
        out.extend_from_slice(b"\x1b[?1049l");
    }
    write_grid_snapshot(&mut out, &terminal.grid, terminal.modes.cursor_visible);
    // Restore cursor shape and blink state (DECSCUSR).
    let decscusr = match (terminal.grid.cursor.shape, terminal.cursor_blinking) {
        (CursorShape::Block, true) => 1,
        (CursorShape::Block, false) => 2,
        (CursorShape::Underline, true) => 3,
        (CursorShape::Underline, false) => 4,
        (CursorShape::Bar, true) => 5,
        (CursorShape::Bar, false) => 6,
    };
    let _ = write!(out, "\x1b[{decscusr} q");
    // Restore key DEC private modes.
    out.extend_from_slice(if terminal.modes.autowrap {
        b"\x1b[?7h"
    } else {
        b"\x1b[?7l"
    });
    out.extend_from_slice(if terminal.modes.application_cursor_keys {
        b"\x1b[?1h"
    } else {
        b"\x1b[?1l"
    });
    out.extend_from_slice(if terminal.modes.bracketed_paste {
        b"\x1b[?2004h"
    } else {
        b"\x1b[?2004l"
    });
    out.extend_from_slice(if terminal.modes.mouse_reporting {
        b"\x1b[?1000h\x1b[?1006h"
    } else {
        b"\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l"
    });
    // Restore active SGR style and active OSC 8 hyperlink for subsequent output after cursor placement.
    if !terminal.attrs.is_empty() || terminal.fg != Color::Default || terminal.bg != Color::Default
    {
        emit_sgr_diff(
            &mut out,
            Attrs::empty(),
            Color::Default,
            Color::Default,
            terminal.attrs,
            terminal.fg,
            terminal.bg,
        );
    }
    if let Some(ref url) = terminal.current_hyperlink {
        let _ = write!(out, "\x1b]8;;{url}\x1b\\");
    }
    out
}

/// Serializes a Grid into compact ANSI repaint bytes.
#[must_use]
pub fn serialize_grid_snapshot(grid: &Grid, cursor_visible: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity((grid.rows * grid.cols / 2).max(256));
    write_grid_snapshot(&mut out, grid, cursor_visible);
    out
}

fn write_grid_snapshot(out: &mut Vec<u8>, grid: &Grid, cursor_visible: bool) {
    // 1. Hide cursor during screen repaint
    out.extend_from_slice(b"\x1b[?25l");
    // 2. Reset SGR before clearing so a stale background color cannot bleed across the screen
    out.extend_from_slice(b"\x1b[0m\x1b[2J");
    // 3. Restore scroll region before painting rows so cursor positioning below stays intact
    let scroll_top = *grid.scroll_region.start();
    let scroll_bottom = *grid.scroll_region.end();
    if scroll_top != 0 || scroll_bottom + 1 != grid.rows {
        let top_1 = scroll_top + 1;
        let bottom_1 = (scroll_bottom + 1).min(grid.rows);
        let _ = write!(out, "\x1b[{top_1};{bottom_1}r");
    } else {
        out.extend_from_slice(b"\x1b[r");
    }

    let mut cur_fg = Color::Default;
    let mut cur_bg = Color::Default;
    let mut cur_attrs = Attrs::empty();
    let mut cur_hyperlink_id: u16 = 0;

    for row_idx in 0..grid.rows {
        let row = &grid[row_idx];
        // Trim trailing default-styled empty cells so mostly-empty screens send 5-10x fewer bytes.
        let mut last_non_empty = grid.cols;
        while last_non_empty > 0 && row[last_non_empty - 1].is_empty() {
            last_non_empty -= 1;
        }
        if last_non_empty == 0 {
            continue;
        }

        let row_num = row_idx + 1;
        let _ = write!(out, "\x1b[{row_num};1H");

        for col_idx in 0..last_non_empty {
            let cell = &row[col_idx];
            // Skip trailing continuation half of 2-cell wide (CJK/emoji) characters when
            // preceded by a valid lead half; emit a space if orphaned so columns never shift left.
            if cell.is_wide_continuation() {
                let has_lead = col_idx > 0 && row[col_idx - 1].is_wide_lead();
                if has_lead {
                    continue;
                }
            }

            if cell.hyperlink_id != cur_hyperlink_id {
                if let Some(url) = grid.lookup_hyperlink(cell.hyperlink_id) {
                    let _ = write!(out, "\x1b]8;;{url}\x1b\\");
                } else {
                    out.extend_from_slice(b"\x1b]8;;\x1b\\");
                }
                cur_hyperlink_id = cell.hyperlink_id;
            }

            if cell.attrs != cur_attrs || cell.fg != cur_fg || cell.bg != cur_bg {
                emit_sgr_diff(out, cur_attrs, cur_fg, cur_bg, cell.attrs, cell.fg, cell.bg);
                cur_attrs = cell.attrs;
                cur_fg = cell.fg;
                cur_bg = cell.bg;
            }

            let mut char_buf = [0u8; 4];
            let encoded = cell.ch.encode_utf8(&mut char_buf);
            out.extend_from_slice(encoded.as_bytes());
        }
    }

    if cur_hyperlink_id != 0 {
        out.extend_from_slice(b"\x1b]8;;\x1b\\");
    }

    // Reset SGR attributes at end of screen
    out.extend_from_slice(b"\x1b[0m");

    // Position cursor at terminal cursor coordinates (1-indexed)
    let cursor_row = (grid.cursor.row + 1).min(grid.rows);
    let cursor_col = (grid.cursor.col + 1).min(grid.cols);
    let _ = write!(out, "\x1b[{cursor_row};{cursor_col}H");

    // Restore cursor visibility
    if cursor_visible {
        out.extend_from_slice(b"\x1b[?25h");
    } else {
        out.extend_from_slice(b"\x1b[?25l");
    }
}

fn emit_sgr_diff(
    out: &mut Vec<u8>,
    old_attrs: Attrs,
    old_fg: Color,
    old_bg: Color,
    new_attrs: Attrs,
    new_fg: Color,
    new_bg: Color,
) {
    let reset_all = !new_attrs.contains(old_attrs);
    if reset_all {
        out.extend_from_slice(b"\x1b[0m");
        emit_attrs(out, new_attrs);
        if new_fg != Color::Default {
            emit_color(out, new_fg, true);
        }
        if new_bg != Color::Default {
            emit_color(out, new_bg, false);
        }
    } else {
        let added = new_attrs - old_attrs;
        emit_attrs(out, added);
        if new_fg != old_fg {
            emit_color(out, new_fg, true);
        }
        if new_bg != old_bg {
            emit_color(out, new_bg, false);
        }
    }
}

fn emit_attrs(out: &mut Vec<u8>, attrs: Attrs) {
    if attrs.contains(Attrs::BOLD) {
        out.extend_from_slice(b"\x1b[1m");
    }
    if attrs.contains(Attrs::DIM) {
        out.extend_from_slice(b"\x1b[2m");
    }
    if attrs.contains(Attrs::ITALIC) {
        out.extend_from_slice(b"\x1b[3m");
    }
    if attrs.contains(Attrs::UNDERLINE) {
        out.extend_from_slice(b"\x1b[4m");
    }
    if attrs.contains(Attrs::INVERSE) {
        out.extend_from_slice(b"\x1b[7m");
    }
    if attrs.contains(Attrs::HIDDEN) {
        out.extend_from_slice(b"\x1b[8m");
    }
    if attrs.contains(Attrs::STRIKETHROUGH) {
        out.extend_from_slice(b"\x1b[9m");
    }
}

fn emit_color(out: &mut Vec<u8>, color: Color, is_fg: bool) {
    let base = if is_fg { 38 } else { 48 };
    match color {
        Color::Default => {
            let code = if is_fg { 39 } else { 49 };
            let _ = write!(out, "\x1b[{code}m");
        }
        Color::Indexed(idx) => {
            if idx < 8 {
                let code = (if is_fg { 30 } else { 40 }) + idx;
                let _ = write!(out, "\x1b[{code}m");
            } else if idx < 16 {
                let code = (if is_fg { 90 } else { 100 }) + (idx - 8);
                let _ = write!(out, "\x1b[{code}m");
            } else {
                let _ = write!(out, "\x1b[{base};5;{idx}m");
            }
        }
        Color::Rgb(r, g, b) => {
            let _ = write!(out, "\x1b[{base};2;{r};{g};{b}m");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::Parser;
    use crate::terminal::Terminal;

    #[test]
    fn test_serialize_grid_snapshot_produces_non_empty_bytes() {
        let mut term = Terminal::new(80, 24);
        let mut parser = Parser::new();
        parser.advance(
            &mut term,
            b"Hello World!\r\nLine 2 with \x1b[1;31mRed Bold\x1b[0m text.",
        );

        let snapshot = serialize_snapshot(&term);
        assert!(!snapshot.is_empty(), "snapshot should not be empty");
        assert!(snapshot.starts_with(b"\x1b[?1049l\x1b[?25l\x1b[0m\x1b[2J"));
        let mut second = Terminal::new(80, 24);
        let mut second_parser = Parser::new();
        second_parser.advance(&mut second, &snapshot);

        assert_eq!(second.grid[0][0].ch, 'H');
        assert_eq!(second.grid[0][1].ch, 'e');
        assert_eq!(second.grid[0][11].ch, '!');
        assert_eq!(second.grid[1][0].ch, 'L');
        assert_eq!(second.grid[1][12].ch, 'R');
    }

    #[test]
    fn test_serialize_snapshot_restores_modes_and_scroll_region() {
        let mut term = Terminal::new(80, 24);
        let mut parser = Parser::new();
        parser.advance(
            &mut term,
            b"\x1b[3;20r\x1b[?2004h\x1b[?1h\x1b[?7l\x1b[?1006h\x1b[3 q",
        );

        let snapshot = serialize_snapshot(&term);
        let mut restored = Terminal::new(80, 24);
        let mut restored_parser = Parser::new();
        restored_parser.advance(&mut restored, &snapshot);

        assert!(!restored.modes.alternate_screen);
        assert_eq!(restored.grid.scroll_region, 2..=19);
        assert!(restored.modes.bracketed_paste);
        assert!(restored.modes.application_cursor_keys);
        assert!(!restored.modes.autowrap);
        assert!(restored.modes.mouse_reporting);
        assert_eq!(restored.grid.cursor.shape, CursorShape::Underline);
        assert!(restored.cursor_blinking);
    }

    #[test]
    fn test_snapshot_preserves_wide_characters_without_extra_spaces() {
        let mut term = Terminal::new(20, 4);
        let mut parser = Parser::new();
        parser.advance(&mut term, "語A🦀B".as_bytes());

        let snapshot = serialize_snapshot(&term);
        let mut second = Terminal::new(20, 4);
        let mut second_parser = Parser::new();
        second_parser.advance(&mut second, &snapshot);

        assert_eq!(second.grid[0][0].ch, '語');
        assert_eq!(second.grid[0][2].ch, 'A');
        assert_eq!(second.grid[0][3].ch, '🦀');
        assert_eq!(second.grid[0][5].ch, 'B');
    }

    #[test]
    fn snapshot_preserves_active_sgr_and_osc8_hyperlinks() {
        let mut term = Terminal::new(40, 4);
        let mut parser = Parser::new();
        parser.advance(
            &mut term,
            b"\x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ \x1b[1;32m",
        );

        let snapshot = serialize_snapshot(&term);
        let mut restored = Terminal::new(40, 4);
        let mut rp = Parser::new();
        rp.advance(&mut restored, &snapshot);

        let link_id = restored.grid[0][0].hyperlink_id;
        assert_ne!(link_id, 0);
        assert_eq!(
            restored.grid.lookup_hyperlink(link_id),
            Some("https://example.com")
        );
        assert_eq!(restored.fg, Color::Indexed(2));
        assert!(restored.attrs.contains(Attrs::BOLD));
    }
}
