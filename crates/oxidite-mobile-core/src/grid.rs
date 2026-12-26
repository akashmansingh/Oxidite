//! Converts `oxidite-vt` terminal state into compact FFI screen snapshots.
//!
//! The session pump owns the [`Terminal`]; this module turns its damage into
//! rows of styled runs so Kotlin/Swift can draw cells without ever parsing
//! escape sequences itself.

use oxidite_vt::{Grid, Row, Terminal};

use crate::types::{CellRun, FfiColor, TerminalRow};

/// Collects the visible rows marked dirty since the last damage clear.
pub(crate) fn dirty_rows(term: &Terminal) -> Vec<TerminalRow> {
    let limit = term.dirty_rows.len().min(term.grid.rows);
    term.dirty_rows
        .iter()
        .take(limit)
        .enumerate()
        .filter(|(_, dirty)| **dirty)
        .filter_map(|(idx, _)| {
            let row = term.grid.row(idx)?;
            Some(TerminalRow {
                row: idx as u32,
                runs: row_runs(row, &term.grid),
            })
        })
        .collect()
}

/// Reduces one row to runs of adjacent cells sharing identical styling.
///
/// Wide (2-column) characters occupy a lead cell plus a continuation cell; the
/// continuation is skipped so the character appears once, and the run's `cols`
/// records the true display width for the renderer.
fn row_runs(row: &Row, grid: &Grid) -> Vec<CellRun> {
    let mut runs: Vec<CellRun> = Vec::new();
    let mut current: Option<CellRun> = None;

    for cell in row.cells.iter() {
        if cell.is_wide_continuation() {
            continue;
        }
        let fg = FfiColor::from(cell.fg);
        let bg = FfiColor::from(cell.bg);
        let attrs = cell.attrs.bits();
        let link = if cell.hyperlink_id == 0 {
            None
        } else {
            grid.lookup_hyperlink(cell.hyperlink_id).map(str::to_owned)
        };
        let width = u32::from(cell.width.max(1));

        match current {
            Some(ref mut run)
                if run.fg == fg && run.bg == bg && run.attrs == attrs && run.link == link =>
            {
                run.text.push(cell.ch);
                run.cols += width;
            }
            prev => {
                if let Some(run) = prev {
                    runs.push(run);
                }
                current = Some(CellRun {
                    text: cell.ch.to_string(),
                    fg,
                    bg,
                    attrs,
                    link,
                    cols: width,
                });
            }
        }
    }
    if let Some(run) = current {
        runs.push(run);
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::FfiColor;
    use oxidite_vt::{Attrs, Parser};

    fn feed(term: &mut Terminal, parser: &mut Parser, bytes: &[u8]) {
        parser.advance(term, bytes);
    }

    /// Styled text becomes styled runs with correct attributes and colors.
    #[test]
    fn styled_text_becomes_runs() {
        let mut term = Terminal::new(20, 4);
        let mut parser = Parser::new();
        feed(&mut term, &mut parser, b"\x1b[1;31mAB\x1b[0mC");

        let rows = dirty_rows(&term);
        let row0 = rows.iter().find(|r| r.row == 0).expect("row 0 dirty");
        assert_eq!(row0.runs.len(), 2, "{:?}", row0.runs);

        let bold_red = &row0.runs[0];
        assert_eq!(bold_red.text, "AB");
        assert_eq!(bold_red.cols, 2);
        assert_eq!(bold_red.attrs, Attrs::BOLD.bits());
        assert_eq!(bold_red.fg, FfiColor::Indexed { index: 1 });
        assert_eq!(bold_red.bg, FfiColor::Default);

        let plain = &row0.runs[1];
        assert_eq!(plain.text.trim_end(), "C");
        assert_eq!(plain.attrs, 0);
        assert_eq!(plain.fg, FfiColor::Default);
    }

    /// Truecolor SGR crosses as `Rgb`.
    #[test]
    fn truecolor_crosses_as_rgb() {
        let mut term = Terminal::new(10, 2);
        let mut parser = Parser::new();
        feed(&mut term, &mut parser, b"\x1b[38;2;10;20;30mX");

        let rows = dirty_rows(&term);
        let run = &rows.iter().find(|r| r.row == 0).expect("row 0").runs[0];
        assert_eq!(run.text, "X");
        assert_eq!(
            run.fg,
            FfiColor::Rgb {
                r: 10,
                g: 20,
                b: 30
            }
        );
    }

    /// Wide CJK characters collapse to one run entry whose `cols` carries the
    /// real display width.
    #[test]
    fn wide_characters_count_display_columns() {
        let mut term = Terminal::new(20, 2);
        let mut parser = Parser::new();
        feed(&mut term, &mut parser, "中文".as_bytes());

        let rows = dirty_rows(&term);
        let row0 = rows.iter().find(|r| r.row == 0).expect("row 0 dirty");
        assert_eq!(row0.runs.len(), 1, "{:?}", row0.runs);
        assert_eq!(row0.runs[0].text.trim_end(), "中文");
        assert_eq!(
            row0.runs[0].cols, 20,
            "wide chars + trailing cells fill the row"
        );
    }

    /// OSC 8 hyperlinks ride along on the run that carries them.
    #[test]
    fn hyperlinks_attach_to_runs() {
        let mut term = Terminal::new(20, 2);
        let mut parser = Parser::new();
        feed(
            &mut term,
            &mut parser,
            b"\x1b]8;;http://example.com\x1b\\link\x1b]8;;\x1b\\",
        );

        let rows = dirty_rows(&term);
        let row0 = rows.iter().find(|r| r.row == 0).expect("row 0 dirty");
        let linked: Vec<&CellRun> = row0.runs.iter().filter(|r| r.link.is_some()).collect();
        assert!(!linked.is_empty(), "expected a linked run: {:?}", row0.runs);
        assert_eq!(linked[0].text, "link");
        assert_eq!(linked[0].link.as_deref(), Some("http://example.com"));
    }

    /// Only dirty rows are reported; clearing damage narrows the diff.
    #[test]
    fn damage_tracks_only_changed_rows() {
        let mut term = Terminal::new(20, 4);
        let mut parser = Parser::new();
        feed(&mut term, &mut parser, b"one\r\ntwo\r\nthree");
        assert!(dirty_rows(&term).len() >= 3);

        term.clear_damage();
        assert!(dirty_rows(&term).is_empty());

        feed(&mut term, &mut parser, b"X");
        let rows = dirty_rows(&term);
        assert_eq!(
            rows.len(),
            1,
            "only the row with X should be dirty: {rows:?}"
        );
        assert_eq!(rows[0].row, 2, "cursor was on line 3 (index 2)");
        assert!(rows[0].runs.iter().any(|r| r.text.contains('X')));
    }

    /// `mark_all_dirty` after a clear makes the next flush repaint everything.
    #[test]
    fn full_repaint_after_clear_returns_all_rows() {
        let mut term = Terminal::new(10, 3);
        term.clear_damage();
        assert!(dirty_rows(&term).is_empty());
        term.mark_all_dirty();
        let rows = dirty_rows(&term);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].row, 0);
        assert_eq!(rows[2].row, 2);
    }
}
