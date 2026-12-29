//! VT/ANSI parser wrapping `vte` (stub — Phase 2).

use crate::handler::Handler;

/// Parser that feeds bytes into a [`Handler`].
pub struct Parser {
    inner: vte::Parser,
}

impl Default for Parser {
    fn default() -> Self {
        Self::new()
    }
}

impl Parser {
    /// Creates an empty parser with no pending escape state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: vte::Parser::new(),
        }
    }

    /// Advances the parser with raw PTY bytes, calling `handler` as sequences complete.
    pub fn advance(&mut self, handler: &mut dyn Handler, bytes: &[u8]) {
        let mut dispatcher = Dispatcher { handler };
        self.inner.advance(&mut dispatcher, bytes);
    }
}

/// Helper returning parameter at `index` or `default` if missing or zero.
fn param_or(params: &vte::Params, index: usize, default: u16) -> u16 {
    params
        .iter()
        .nth(index)
        .and_then(|subparams| subparams.first().copied())
        .map_or(default, |val| if val == 0 { default } else { val })
}

/// Converts a 16-bit parameter to an `isize` displacement without wrapping.
fn to_isize(val: u16) -> isize {
    isize::try_from(val).unwrap_or(isize::MAX)
}

/// Internal dispatcher connecting [`vte::Perform`] events to a [`Handler`].
struct Dispatcher<'a> {
    handler: &'a mut dyn Handler,
}

impl vte::Perform for Dispatcher<'_> {
    fn print(&mut self, c: char) {
        self.handler.print(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.handler.bell(),
            0x08 => self.handler.backspace(),
            0x09 => self.handler.tab(),
            0x0A..=0x0C => self.handler.linefeed(),
            0x0D => self.handler.carriage_return(),
            _ => {}
        }
    }

    fn hook(&mut self, _params: &vte::Params, _intermediates: &[u8], _ignore: bool, _action: char) {
    }

    fn put(&mut self, _byte: u8) {}

    fn unhook(&mut self) {}

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if matches!(params.first().copied(), Some(b"0" | b"2")) {
            let title = if params.len() > 1 {
                let title_bytes = params[1..].join(&b';');
                String::from_utf8_lossy(&title_bytes).into_owned()
            } else {
                String::new()
            };
            self.handler.set_title(title);
        } else if matches!(params.first().copied(), Some(b"7")) && params.len() > 1 {
            let uri_bytes = params[1..].join(&b';');
            let uri = String::from_utf8_lossy(&uri_bytes);
            self.handler.set_working_directory(&uri);
        } else if matches!(params.first().copied(), Some(b"9"))
            && matches!(params.get(1).copied(), Some(b"9"))
            && params.len() > 2
        {
            let path_bytes = params[2..].join(&b';');
            let path = String::from_utf8_lossy(&path_bytes);
            self.handler.set_working_directory(&path);
        } else if matches!(params.first().copied(), Some(b"9"))
            && matches!(params.get(1).copied(), Some(b"4"))
        {
            let number = |idx: usize| {
                params
                    .get(idx)
                    .and_then(|p| std::str::from_utf8(p).ok())
                    .and_then(|p| p.parse::<u8>().ok())
            };
            if let Some(state) = number(2) {
                self.handler
                    .set_progress(state, number(3).unwrap_or(0).min(100));
            }
        } else if matches!(params.first().copied(), Some(b"5522"))
            && matches!(params.get(1).copied(), Some(b"edit"))
            && params.len() > 3
        {
            let path = params[3..].join(&b';');
            if let (Ok(nonce), Ok(path)) =
                (std::str::from_utf8(params[2]), std::str::from_utf8(&path))
            {
                self.handler.editor_request(nonce, path);
            }
        } else if matches!(params.first().copied(), Some(b"133")) && params.len() > 1 {
            match params[1] {
                b"A" => self.handler.shell_prompt_start(),
                b"B" => self.handler.shell_prompt_end(),
                b"C" => self.handler.shell_command_start(),
                b"D" => {
                    let exit_code = if params.len() > 2 {
                        let code_str = String::from_utf8_lossy(params[2]);
                        code_str.trim().parse::<i32>().ok()
                    } else {
                        None
                    };
                    self.handler.shell_command_finished(exit_code);
                }
                _ => {}
            }
        } else if matches!(params.first().copied(), Some(b"8")) {
            let url = if params.len() > 2 && !params[2..].iter().all(|p| p.is_empty()) {
                let joined = params[2..].join(&b';');
                Some(String::from_utf8_lossy(&joined).into_owned())
            } else {
                None
            };
            self.handler.set_hyperlink(url);
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        ignore: bool,
        action: char,
    ) {
        if ignore {
            return;
        }
        if intermediates.is_empty() {
            self.dispatch_csi_standard(params, action);
        } else if intermediates == b"?" {
            self.dispatch_decset_decrst(params, action);
        } else if intermediates == b" " && action == 'q' {
            self.dispatch_decscusr(params);
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
        if ignore {
            return;
        }
        if intermediates.is_empty() {
            match byte {
                b'7' => self.handler.save_cursor(),
                b'8' => self.handler.restore_cursor(),
                b'M' => self.handler.reverse_index(),
                _ => {}
            }
        }
    }
}

impl Dispatcher<'_> {
    fn dispatch_csi_standard(&mut self, params: &vte::Params, action: char) {
        match action {
            // CUU — Cursor Up (CSI Ps A)
            'A' => {
                let count = to_isize(param_or(params, 0, 1));
                self.handler.move_cursor_by(-count, 0);
            }
            // CUD — Cursor Down (CSI Ps B)
            'B' => {
                let count = to_isize(param_or(params, 0, 1));
                self.handler.move_cursor_by(count, 0);
            }
            // CUF — Cursor Forward (CSI Ps C)
            'C' => {
                let count = to_isize(param_or(params, 0, 1));
                self.handler.move_cursor_by(0, count);
            }
            // CUB — Cursor Backward (CSI Ps D)
            'D' => {
                let count = to_isize(param_or(params, 0, 1));
                self.handler.move_cursor_by(0, -count);
            }
            // CNL — Cursor Next Line (CSI Ps E)
            'E' => {
                let count = to_isize(param_or(params, 0, 1));
                self.handler.move_cursor_by(count, 0);
                self.handler.carriage_return();
            }
            // CPL — Cursor Previous Line (CSI Ps F)
            'F' => {
                let count = to_isize(param_or(params, 0, 1));
                self.handler.move_cursor_by(-count, 0);
                self.handler.carriage_return();
            }
            // CHA / HPA — Cursor Horizontal Absolute (CSI Ps G / CSI Ps `)
            'G' | '`' => {
                let col = usize::from(param_or(params, 0, 1).saturating_sub(1));
                self.handler.move_cursor_to_col(col);
            }
            // VPA — Vertical Position Absolute (CSI Ps d)
            'd' => {
                let row = usize::from(param_or(params, 0, 1).saturating_sub(1));
                self.handler.move_cursor_to_row(row);
            }
            // REP — Repeat preceding graphic character (CSI Ps b)
            'b' => {
                let count = usize::from(param_or(params, 0, 1));
                self.handler.repeat_last_char(count);
            }
            // CUP / HVP — Cursor Position (CSI Ps ; Ps H / f)
            'H' | 'f' => {
                let row = usize::from(param_or(params, 0, 1).saturating_sub(1));
                let col = usize::from(param_or(params, 1, 1).saturating_sub(1));
                self.handler.move_cursor_to(row, col);
            }
            // ED — Erase in Display (CSI Ps J)
            'J' => {
                let mode = match param_or(params, 0, 0) {
                    1 => crate::handler::EraseMode::ToStart,
                    2 => crate::handler::EraseMode::All,
                    3 => crate::handler::EraseMode::AllIncludingScrollback,
                    _ => crate::handler::EraseMode::ToEnd,
                };
                self.handler.erase_in_display(mode);
            }
            // EL — Erase in Line (CSI Ps K)
            'K' => {
                let mode = match param_or(params, 0, 0) {
                    1 => crate::handler::EraseMode::ToStart,
                    2 => crate::handler::EraseMode::All,
                    _ => crate::handler::EraseMode::ToEnd,
                };
                self.handler.erase_in_line(mode);
            }
            // SGR — Select Graphic Rendition (CSI Ps m)
            'm' => {
                self.dispatch_sgr(params);
            }
            // DECSTBM — Set Top and Bottom Margins (CSI Pt ; Pb r)
            'r' => {
                let top = usize::from(param_or(params, 0, 1).saturating_sub(1));
                let bottom_param = param_or(params, 1, 0);
                let bottom = if bottom_param == 0 {
                    0
                } else {
                    usize::from(bottom_param.saturating_sub(1))
                };
                self.handler.set_scroll_region(top, bottom);
            }
            // ICH — Insert Blank Characters (CSI Ps @)
            '@' => {
                let count = usize::from(param_or(params, 0, 1));
                self.handler.insert_blank_chars(count);
            }
            // IL — Insert Lines (CSI Ps L)
            'L' => {
                let count = usize::from(param_or(params, 0, 1));
                self.handler.insert_lines(count);
            }
            // DL — Delete Lines (CSI Ps M)
            'M' => {
                let count = usize::from(param_or(params, 0, 1));
                self.handler.delete_lines(count);
            }
            // DCH — Delete Characters (CSI Ps P)
            'P' => {
                let count = usize::from(param_or(params, 0, 1));
                self.handler.delete_chars(count);
            }
            // ECH — Erase Characters (CSI Ps X)
            'X' => {
                let count = usize::from(param_or(params, 0, 1));
                self.handler.erase_chars(count);
            }
            _ => {}
        }
    }

    fn dispatch_decset_decrst(&mut self, params: &vte::Params, action: char) {
        let enabled = match action {
            'h' => true,
            'l' => false,
            _ => return,
        };
        for subparams in params {
            let code = subparams.first().copied().unwrap_or(0);
            let mode = match code {
                1 => crate::handler::Mode::ApplicationCursorKeys,
                7 => crate::handler::Mode::Autowrap,
                25 => crate::handler::Mode::CursorVisible,
                1000 | 1002 | 1003 | 1006 => crate::handler::Mode::MouseReporting,
                47 | 1047 | 1049 => crate::handler::Mode::AlternateScreen,
                2004 => crate::handler::Mode::BracketedPaste,
                _ => continue,
            };
            self.handler.set_mode(mode, enabled);
        }
    }

    fn dispatch_decscusr(&mut self, params: &vte::Params) {
        let ps = param_or(params, 0, 1);
        let (shape, blinking) = match ps {
            2 => (crate::grid::CursorShape::Block, false),
            3 => (crate::grid::CursorShape::Underline, true),
            4 => (crate::grid::CursorShape::Underline, false),
            5 => (crate::grid::CursorShape::Bar, true),
            6 => (crate::grid::CursorShape::Bar, false),
            _ => (crate::grid::CursorShape::Block, true),
        };
        self.handler.set_cursor_shape(shape, blinking);
    }

    fn dispatch_sgr(&mut self, params: &vte::Params) {
        if params.is_empty() {
            self.handler.set_sgr(crate::handler::SgrAttr::Reset);
            return;
        }

        let mut iter = params.into_iter();
        while let Some(subparams) = iter.next() {
            let code = subparams.first().copied().unwrap_or(0);
            match code {
                0 => self.handler.set_sgr(crate::handler::SgrAttr::Reset),
                1 => self.handler.set_sgr(crate::handler::SgrAttr::Bold),
                2 => self.handler.set_sgr(crate::handler::SgrAttr::Dim),
                3 => self.handler.set_sgr(crate::handler::SgrAttr::Italic),
                4 => self.handler.set_sgr(crate::handler::SgrAttr::Underline),
                7 => self.handler.set_sgr(crate::handler::SgrAttr::Inverse),
                8 => self.handler.set_sgr(crate::handler::SgrAttr::Hidden),
                9 => self.handler.set_sgr(crate::handler::SgrAttr::Strikethrough),
                22 => self
                    .handler
                    .set_sgr(crate::handler::SgrAttr::NormalIntensity),
                23 => self.handler.set_sgr(crate::handler::SgrAttr::NotItalic),
                24 => self.handler.set_sgr(crate::handler::SgrAttr::NotUnderline),
                27 => self.handler.set_sgr(crate::handler::SgrAttr::NotInverse),
                28 => self.handler.set_sgr(crate::handler::SgrAttr::NotHidden),
                29 => self
                    .handler
                    .set_sgr(crate::handler::SgrAttr::NotStrikethrough),
                // 16-color standard foreground (30–37)
                30..=37 => {
                    let idx = u8::try_from(code - 30).unwrap_or(0);
                    self.handler.set_sgr(crate::handler::SgrAttr::Foreground(
                        crate::grid::Color::Indexed(idx),
                    ));
                }
                // Extended foreground (256-color / truecolor)
                38 => {
                    if let Some(color) = parse_extended_color(subparams, &mut iter) {
                        self.handler
                            .set_sgr(crate::handler::SgrAttr::Foreground(color));
                    }
                }
                // Default foreground (39)
                39 => {
                    self.handler.set_sgr(crate::handler::SgrAttr::Foreground(
                        crate::grid::Color::Default,
                    ));
                }
                // 16-color standard background (40–47)
                40..=47 => {
                    let idx = u8::try_from(code - 40).unwrap_or(0);
                    self.handler.set_sgr(crate::handler::SgrAttr::Background(
                        crate::grid::Color::Indexed(idx),
                    ));
                }
                // Extended background (256-color / truecolor)
                48 => {
                    if let Some(color) = parse_extended_color(subparams, &mut iter) {
                        self.handler
                            .set_sgr(crate::handler::SgrAttr::Background(color));
                    }
                }
                // Underline color (58) is not rendered, but its parameters must be consumed or
                // they would be read as separate attributes.
                58 => {
                    let _ = parse_extended_color(subparams, &mut iter);
                }
                // Default background (49)
                49 => {
                    self.handler.set_sgr(crate::handler::SgrAttr::Background(
                        crate::grid::Color::Default,
                    ));
                }
                // 16-color bright foreground (90–97)
                90..=97 => {
                    let idx = u8::try_from(code - 90 + 8).unwrap_or(8);
                    self.handler.set_sgr(crate::handler::SgrAttr::Foreground(
                        crate::grid::Color::Indexed(idx),
                    ));
                }
                // 16-color bright background (100–107)
                100..=107 => {
                    let idx = u8::try_from(code - 100 + 8).unwrap_or(8);
                    self.handler.set_sgr(crate::handler::SgrAttr::Background(
                        crate::grid::Color::Indexed(idx),
                    ));
                }
                _ => {}
            }
        }
    }
}

/// Parses extended 256-color or 24-bit truecolor from semicolon or colon subparameters.
fn parse_extended_color<'a, I>(subparams: &[u16], iter: &mut I) -> Option<crate::grid::Color>
where
    I: Iterator<Item = &'a [u16]>,
{
    if subparams.len() > 1 {
        // Colon-delimited format (e.g. 38:5:123 or 38:2::r:g:b or 38:2:r:g:b)
        let mode = subparams.get(1).copied()?;
        match mode {
            5 => {
                let idx = u8::try_from(*subparams.get(2)?).ok()?;
                Some(crate::grid::Color::Indexed(idx))
            }
            2 => {
                if subparams.len() >= 6 {
                    let r = u8::try_from(subparams[3]).ok()?;
                    let g = u8::try_from(subparams[4]).ok()?;
                    let b = u8::try_from(subparams[5]).ok()?;
                    Some(crate::grid::Color::Rgb(r, g, b))
                } else if subparams.len() >= 5 {
                    let r = u8::try_from(subparams[2]).ok()?;
                    let g = u8::try_from(subparams[3]).ok()?;
                    let b = u8::try_from(subparams[4]).ok()?;
                    Some(crate::grid::Color::Rgb(r, g, b))
                } else {
                    None
                }
            }
            _ => None,
        }
    } else {
        // Semicolon-delimited format: subsequent tokens are consumed from `iter`.
        let mode = iter.next()?.first().copied()?;
        match mode {
            5 => {
                let idx_val = iter.next()?.first().copied()?;
                let idx = u8::try_from(idx_val).ok()?;
                Some(crate::grid::Color::Indexed(idx))
            }
            2 => {
                let r_val = iter.next()?.first().copied()?;
                let g_val = iter.next()?.first().copied()?;
                let b_val = iter.next()?.first().copied()?;
                let r = u8::try_from(r_val).ok()?;
                let g = u8::try_from(g_val).ok()?;
                let b = u8::try_from(b_val).ok()?;
                Some(crate::grid::Color::Rgb(r, g, b))
            }
            _ => None,
        }
    }
}

/// A [`Handler`] implementation that logs method calls and records them for debugging and tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LoggingHandler {
    /// Recorded call trace formatted as human-readable strings.
    pub events: Vec<String>,
}

impl LoggingHandler {
    /// Creates a new, empty logging handler.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears recorded events.
    pub fn clear(&mut self) {
        self.events.clear();
    }
}

impl Handler for LoggingHandler {
    fn print(&mut self, c: char) {
        self.events.push(format!("print({c:?})"));
    }

    fn linefeed(&mut self) {
        self.events.push("linefeed".into());
    }

    fn carriage_return(&mut self) {
        self.events.push("carriage_return".into());
    }

    fn backspace(&mut self) {
        self.events.push("backspace".into());
    }

    fn tab(&mut self) {
        self.events.push("tab".into());
    }

    fn bell(&mut self) {
        self.events.push("bell".into());
    }

    fn move_cursor_to(&mut self, row: usize, col: usize) {
        self.events.push(format!("move_cursor_to({row}, {col})"));
    }

    fn move_cursor_by(&mut self, d_row: isize, d_col: isize) {
        self.events
            .push(format!("move_cursor_by({d_row}, {d_col})"));
    }

    fn erase_in_display(&mut self, mode: crate::handler::EraseMode) {
        self.events.push(format!("erase_in_display({mode:?})"));
    }

    fn erase_in_line(&mut self, mode: crate::handler::EraseMode) {
        self.events.push(format!("erase_in_line({mode:?})"));
    }

    fn set_sgr(&mut self, attr: crate::handler::SgrAttr) {
        self.events.push(format!("set_sgr({attr:?})"));
    }

    fn set_mode(&mut self, mode: crate::handler::Mode, enabled: bool) {
        self.events.push(format!("set_mode({mode:?}, {enabled})"));
    }

    fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        self.events
            .push(format!("set_scroll_region({top}, {bottom})"));
    }

    fn set_title(&mut self, title: String) {
        self.events.push(format!("set_title({title:?})"));
    }

    fn set_cursor_shape(&mut self, shape: crate::grid::CursorShape, blinking: bool) {
        self.events
            .push(format!("set_cursor_shape({shape:?}, {blinking})"));
    }

    fn set_working_directory(&mut self, uri: &str) {
        self.events.push(format!("set_working_directory({uri:?})"));
    }

    fn save_cursor(&mut self) {
        self.events.push("save_cursor".into());
    }

    fn restore_cursor(&mut self) {
        self.events.push("restore_cursor".into());
    }

    fn reverse_index(&mut self) {
        self.events.push("reverse_index".into());
    }

    fn insert_lines(&mut self, count: usize) {
        self.events.push(format!("insert_lines({count})"));
    }

    fn delete_lines(&mut self, count: usize) {
        self.events.push(format!("delete_lines({count})"));
    }

    fn insert_blank_chars(&mut self, count: usize) {
        self.events.push(format!("insert_blank_chars({count})"));
    }

    fn delete_chars(&mut self, count: usize) {
        self.events.push(format!("delete_chars({count})"));
    }

    fn erase_chars(&mut self, count: usize) {
        self.events.push(format!("erase_chars({count})"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logging_handler_records_calls() {
        let mut handler = LoggingHandler::new();
        handler.bell();
        handler.carriage_return();
        handler.linefeed();
        assert_eq!(handler.events, vec!["bell", "carriage_return", "linefeed"]);
        handler.clear();
        assert_eq!(handler.events, Vec::<String>::new());
    }

    #[test]
    fn parser_handles_print_and_c0() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        parser.advance(&mut handler, b"Hi\r\n\t\x08\x07");
        assert_eq!(
            handler.events,
            vec![
                "print('H')",
                "print('i')",
                "carriage_return",
                "linefeed",
                "tab",
                "backspace",
                "bell",
            ]
        );
    }

    #[test]
    fn parser_handles_csi_cursor_movement() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // CUU, CUD, CUF, CUB with default and explicit parameters
        parser.advance(&mut handler, b"\x1b[A\x1b[3B\x1b[5C\x1b[2D");
        // CUP and HVP
        parser.advance(&mut handler, b"\x1b[H\x1b[12;34H\x1b[5;10f");

        assert_eq!(
            handler.events,
            vec![
                "move_cursor_by(-1, 0)",
                "move_cursor_by(3, 0)",
                "move_cursor_by(0, 5)",
                "move_cursor_by(0, -2)",
                "move_cursor_to(0, 0)",
                "move_cursor_to(11, 33)",
                "move_cursor_to(4, 9)",
            ]
        );
    }

    #[test]
    fn parser_handles_csi_erase() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // ED (J): default (0), 1, 2, 3
        parser.advance(&mut handler, b"\x1b[J\x1b[1J\x1b[2J\x1b[3J");
        // EL (K): default (0), 1, 2
        parser.advance(&mut handler, b"\x1b[K\x1b[1K\x1b[2K");

        assert_eq!(
            handler.events,
            vec![
                "erase_in_display(ToEnd)",
                "erase_in_display(ToStart)",
                "erase_in_display(All)",
                "erase_in_display(AllIncludingScrollback)",
                "erase_in_line(ToEnd)",
                "erase_in_line(ToStart)",
                "erase_in_line(All)",
            ]
        );
    }

    #[test]
    fn parser_handles_sgr_16_color() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // 31 (red fg), 42 (green bg), 39 (default fg), 49 (default bg)
        parser.advance(&mut handler, b"\x1b[31;42;39;49m");
        // 94 (bright blue fg), 105 (bright magenta bg)
        parser.advance(&mut handler, b"\x1b[94;105m");

        assert_eq!(
            handler.events,
            vec![
                "set_sgr(Foreground(Indexed(1)))",
                "set_sgr(Background(Indexed(2)))",
                "set_sgr(Foreground(Default))",
                "set_sgr(Background(Default))",
                "set_sgr(Foreground(Indexed(12)))",
                "set_sgr(Background(Indexed(13)))",
            ]
        );
    }

    #[test]
    fn parser_handles_sgr_256_and_truecolor() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // Semicolon 256-color: fg 123, bg 42
        parser.advance(&mut handler, b"\x1b[38;5;123;48;5;42m");
        // Semicolon truecolor: fg rgb(255,100,0), bg rgb(10,20,30)
        parser.advance(&mut handler, b"\x1b[38;2;255;100;0;48;2;10;20;30m");
        // Colon 256-color and truecolor
        parser.advance(&mut handler, b"\x1b[38:5:200m\x1b[38:2::50:60:70m");

        assert_eq!(
            handler.events,
            vec![
                "set_sgr(Foreground(Indexed(123)))",
                "set_sgr(Background(Indexed(42)))",
                "set_sgr(Foreground(Rgb(255, 100, 0)))",
                "set_sgr(Background(Rgb(10, 20, 30)))",
                "set_sgr(Foreground(Indexed(200)))",
                "set_sgr(Foreground(Rgb(50, 60, 70)))",
            ]
        );
    }

    #[test]
    fn parser_handles_sgr_text_styles() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // bold, dim, italic, underline, inverse, hidden, strikethrough
        parser.advance(&mut handler, b"\x1b[1;2;3;4;7;8;9m");
        // resets: normal intensity, not italic, not underline, not inverse, not hidden, not strikethrough, full reset
        parser.advance(&mut handler, b"\x1b[22;23;24;27;28;29;0m");
        // empty param reset
        parser.advance(&mut handler, b"\x1b[m");

        assert_eq!(
            handler.events,
            vec![
                "set_sgr(Bold)",
                "set_sgr(Dim)",
                "set_sgr(Italic)",
                "set_sgr(Underline)",
                "set_sgr(Inverse)",
                "set_sgr(Hidden)",
                "set_sgr(Strikethrough)",
                "set_sgr(NormalIntensity)",
                "set_sgr(NotItalic)",
                "set_sgr(NotUnderline)",
                "set_sgr(NotInverse)",
                "set_sgr(NotHidden)",
                "set_sgr(NotStrikethrough)",
                "set_sgr(Reset)",
                "set_sgr(Reset)",
            ]
        );
    }

    #[test]
    fn parser_handles_decset_decrst() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // Enable: autowrap (?7), cursor visible (?25), alt screen (?1049), bracketed paste (?2004)
        parser.advance(&mut handler, b"\x1b[?7;25;1049;2004h");
        // Disable: app cursor keys (?1), mouse reporting (?1006)
        parser.advance(&mut handler, b"\x1b[?1;1006l");

        assert_eq!(
            handler.events,
            vec![
                "set_mode(Autowrap, true)",
                "set_mode(CursorVisible, true)",
                "set_mode(AlternateScreen, true)",
                "set_mode(BracketedPaste, true)",
                "set_mode(ApplicationCursorKeys, false)",
                "set_mode(MouseReporting, false)",
            ]
        );
    }

    #[test]
    fn parser_handles_scroll_region() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // Default / reset scroll region
        parser.advance(&mut handler, b"\x1b[r");
        // Explicit scroll region lines 5 to 24 (1-indexed) -> 4 to 23 (0-indexed)
        parser.advance(&mut handler, b"\x1b[5;24r");

        assert_eq!(
            handler.events,
            vec!["set_scroll_region(0, 0)", "set_scroll_region(4, 23)",]
        );
    }

    #[test]
    fn parser_handles_osc_title() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // OSC 0 with BEL terminator
        parser.advance(&mut handler, b"\x1b]0;Oxidite Shell\x07");
        // OSC 2 with ST terminator (\x1b\\)
        parser.advance(&mut handler, b"\x1b]2;Project - Oxidite; v1\x1b\\");

        assert_eq!(
            handler.events,
            vec![
                "set_title(\"Oxidite Shell\")",
                "set_title(\"Project - Oxidite; v1\")",
            ]
        );
    }

    #[test]
    fn parser_handles_osc_working_directory() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        parser.advance(&mut handler, b"\x1b]7;file://localhost/tmp/project\x07");
        assert_eq!(
            handler.events,
            vec!["set_working_directory(\"file://localhost/tmp/project\")"]
        );

        handler.events.clear();
        parser.advance(&mut handler, b"\x1b]9;9;C:\\Work\\MyRepo\x1b\\");
        assert_eq!(
            handler.events,
            vec!["set_working_directory(\"C:\\\\Work\\\\MyRepo\")"]
        );
    }

    #[test]
    fn parser_handles_esc_sequences() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // ESC 7 (DECSC save cursor), ESC M (RI reverse index), ESC 8 (DECRC restore cursor)
        parser.advance(&mut handler, b"\x1b7\x1bM\x1b8");

        assert_eq!(
            handler.events,
            vec!["save_cursor", "reverse_index", "restore_cursor",]
        );
    }

    #[test]
    fn parser_handles_insert_delete_line_and_character() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // ICH (@): default (1), explicit (4)
        parser.advance(&mut handler, b"\x1b[@\x1b[4@");
        // IL (L): default (1), explicit (2)
        parser.advance(&mut handler, b"\x1b[L\x1b[2L");
        // DL (M): default (1), explicit (3)
        parser.advance(&mut handler, b"\x1b[M\x1b[3M");
        // DCH (P): default (1), explicit (5)
        parser.advance(&mut handler, b"\x1b[P\x1b[5P");
        // ECH (X): default (1), explicit (6)
        parser.advance(&mut handler, b"\x1b[X\x1b[6X");

        assert_eq!(
            handler.events,
            vec![
                "insert_blank_chars(1)",
                "insert_blank_chars(4)",
                "insert_lines(1)",
                "insert_lines(2)",
                "delete_lines(1)",
                "delete_lines(3)",
                "delete_chars(1)",
                "delete_chars(5)",
                "erase_chars(1)",
                "erase_chars(6)",
            ]
        );
    }

    #[test]
    fn fixture_c0_and_print() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/c0_print.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "print('H')",
                "print('i')",
                "carriage_return",
                "linefeed",
                "tab",
                "backspace",
                "bell",
            ]
        );
    }

    #[test]
    fn fixture_csi_cursor() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/csi_cursor.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "move_cursor_by(-1, 0)",
                "move_cursor_by(3, 0)",
                "move_cursor_by(0, 5)",
                "move_cursor_by(0, -2)",
                "move_cursor_to(0, 0)",
                "move_cursor_to(9, 19)",
            ]
        );
    }

    #[test]
    fn fixture_csi_erase() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/csi_erase.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "erase_in_display(ToEnd)",
                "erase_in_display(ToStart)",
                "erase_in_display(All)",
                "erase_in_display(AllIncludingScrollback)",
                "erase_in_line(ToEnd)",
                "erase_in_line(ToStart)",
                "erase_in_line(All)",
            ]
        );
    }

    #[test]
    fn fixture_sgr_colors() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/sgr_colors.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "set_sgr(Foreground(Indexed(1)))",
                "set_sgr(Background(Indexed(2)))",
                "set_sgr(Foreground(Indexed(11)))",
                "set_sgr(Background(Indexed(12)))",
                "set_sgr(Foreground(Indexed(123)))",
                "set_sgr(Background(Indexed(42)))",
                "set_sgr(Foreground(Rgb(255, 100, 0)))",
            ]
        );
    }

    #[test]
    fn fixture_sgr_styles() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/sgr_styles.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "set_sgr(Bold)",
                "set_sgr(Italic)",
                "set_sgr(Underline)",
                "set_sgr(Inverse)",
                "set_sgr(Strikethrough)",
                "set_sgr(NormalIntensity)",
                "set_sgr(NotItalic)",
                "set_sgr(NotUnderline)",
                "set_sgr(NotInverse)",
                "set_sgr(NotStrikethrough)",
                "set_sgr(Reset)",
                "set_sgr(Reset)",
            ]
        );
    }

    #[test]
    fn fixture_decset_modes() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/decset_modes.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "set_mode(Autowrap, true)",
                "set_mode(CursorVisible, true)",
                "set_mode(AlternateScreen, true)",
                "set_mode(BracketedPaste, true)",
                "set_mode(ApplicationCursorKeys, false)",
                "set_mode(MouseReporting, false)",
            ]
        );
    }

    #[test]
    fn fixture_scroll_region() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/scroll_region.bin"),
        );
        assert_eq!(
            handler.events,
            vec!["set_scroll_region(0, 0)", "set_scroll_region(4, 19)",]
        );
    }

    #[test]
    fn fixture_osc_title() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/osc_title.bin"),
        );
        assert_eq!(
            handler.events,
            vec!["set_title(\"Oxidite\")", "set_title(\"Terminal\")",]
        );
    }

    #[test]
    fn fixture_esc_sequences() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/esc_sequences.bin"),
        );
        assert_eq!(
            handler.events,
            vec!["save_cursor", "reverse_index", "restore_cursor",]
        );
    }

    #[test]
    fn fixture_insert_delete() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            include_bytes!("../tests/fixtures/insert_delete.bin"),
        );
        assert_eq!(
            handler.events,
            vec![
                "insert_blank_chars(2)",
                "insert_lines(3)",
                "delete_lines(1)",
                "delete_chars(4)",
                "erase_chars(5)",
            ]
        );
    }

    #[test]
    fn parser_handles_sequences_split_across_reads() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        // 1. CSI cursor split across chunks: \x1b[10;20H
        parser.advance(&mut handler, b"\x1b");
        parser.advance(&mut handler, b"[1");
        parser.advance(&mut handler, b"0;20");
        parser.advance(&mut handler, b"H");

        // 2. OSC title split across chunks: \x1b]0;Split Title\x07
        parser.advance(&mut handler, b"\x1b]0;Spl");
        parser.advance(&mut handler, b"it Tit");
        parser.advance(&mut handler, b"le\x07");

        // 3. SGR truecolor split across chunks: \x1b[38;2;255;100;0m
        parser.advance(&mut handler, b"\x1b[38;");
        parser.advance(&mut handler, b"2;255;100");
        parser.advance(&mut handler, b";0m");

        // 4. Multibyte UTF-8 split across chunks: 🦀 (F0 9F A6 80)
        let crab_bytes = "🦀".as_bytes();
        parser.advance(&mut handler, &crab_bytes[..2]);
        parser.advance(&mut handler, &crab_bytes[2..]);

        assert_eq!(
            handler.events,
            vec![
                "move_cursor_to(9, 19)",
                "set_title(\"Split Title\")",
                "set_sgr(Foreground(Rgb(255, 100, 0)))",
                "print('🦀')",
            ]
        );
    }

    #[test]
    fn parser_handles_decscusr_cursor_shapes() {
        let mut parser = Parser::new();
        let mut handler = LoggingHandler::new();

        parser.advance(
            &mut handler,
            b"\x1b[1 q\x1b[2 q\x1b[3 q\x1b[4 q\x1b[5 q\x1b[6 q",
        );

        assert_eq!(
            handler.events,
            vec![
                "set_cursor_shape(Block, true)",
                "set_cursor_shape(Block, false)",
                "set_cursor_shape(Underline, true)",
                "set_cursor_shape(Underline, false)",
                "set_cursor_shape(Bar, true)",
                "set_cursor_shape(Bar, false)",
            ]
        );
    }

    #[test]
    fn parser_preserves_semicolons_in_osc8_and_respects_decstbm_defaults_and_ignore() {
        let mut parser = Parser::new();
        let mut term = crate::terminal::Terminal::new(20, 10);
        parser.advance(&mut term, b"\x1b]8;;https://example.com/?a=1;b=2\x1b\\");
        assert_eq!(
            term.current_hyperlink.as_deref(),
            Some("https://example.com/?a=1;b=2")
        );

        // CSI 5 r sets scroll region 4..=9 on a 10-row grid
        parser.advance(&mut term, b"\x1b[5r");
        assert_eq!(term.grid.scroll_region, 4..=9);

        // CSI 2 ; 999 r clamps bottom to last row (9)
        parser.advance(&mut term, b"\x1b[2;999r");
        assert_eq!(term.grid.scroll_region, 1..=9);

        // Overlong CSI sequence (>32 params) or double intermediates set ignore=true and must not execute.
        let mut handler = LoggingHandler::new();
        parser.advance(
            &mut handler,
            b"\x1b[0;1;2;3;4;5;6;7;8;9;10;11;12;13;14;15;16;17;18;19;20;21;22;23;24;25;26;27;28;29;30;31;32;33H",
        );
        assert_eq!(handler.events.len(), 0);
    }
}

#[cfg(test)]
mod properties;
