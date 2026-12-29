//! Terminal state: modes, alternate screen, `Handler` implementation (stub — Phase 3).

use crate::grid::{Attrs, Color, Grid};
use crate::handler::{EraseMode, Handler, Mode, SgrAttr};

/// Runtime terminal modes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Modes {
    /// Automatic wrap at the right margin (DECAWM).
    pub autowrap: bool,
    /// Cursor visibility (DECTCEM).
    pub cursor_visible: bool,
    /// Application cursor keys mode (DECCKM).
    pub application_cursor_keys: bool,
    /// Bracketed paste mode.
    pub bracketed_paste: bool,
    /// Mouse reporting mode (SGR 1006).
    pub mouse_reporting: bool,
    /// Alternate screen buffer active.
    pub alternate_screen: bool,
}

impl Modes {
    /// Updates a mode flag.
    pub fn set(&mut self, mode: Mode, enabled: bool) {
        match mode {
            Mode::Autowrap => self.autowrap = enabled,
            Mode::CursorVisible => self.cursor_visible = enabled,
            Mode::ApplicationCursorKeys => self.application_cursor_keys = enabled,
            Mode::BracketedPaste => self.bracketed_paste = enabled,
            Mode::MouseReporting => self.mouse_reporting = enabled,
            Mode::AlternateScreen => self.alternate_screen = enabled,
        }
    }

    /// Checks if a mode is currently enabled.
    #[must_use]
    pub const fn is_enabled(&self, mode: Mode) -> bool {
        match mode {
            Mode::Autowrap => self.autowrap,
            Mode::CursorVisible => self.cursor_visible,
            Mode::ApplicationCursorKeys => self.application_cursor_keys,
            Mode::BracketedPaste => self.bracketed_paste,
            Mode::MouseReporting => self.mouse_reporting,
            Mode::AlternateScreen => self.alternate_screen,
        }
    }
}

impl Default for Modes {
    /// Defaults match a typical xterm: autowrap on, cursor visible.
    fn default() -> Self {
        Self {
            autowrap: true,
            cursor_visible: true,
            application_cursor_keys: false,
            bracketed_paste: false,
            mouse_reporting: false,
            alternate_screen: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProgressKind {
    Normal,
    Error,
    Indeterminate,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub kind: ProgressKind,
    /// `0..=100`; meaningless while indeterminate.
    pub percent: u8,
}

/// Full terminal state owning grid storage, alternate buffer, modes, and title.
#[derive(Debug, Clone)]
pub struct Terminal {
    /// Active screen grid storage.
    pub grid: Grid,
    /// Inactive screen grid buffer (swapped when `Mode::AlternateScreen` is toggled).
    pub alternate_grid: Grid,
    /// Runtime terminal modes.
    pub modes: Modes,
    /// Window title set via OSC sequences.
    pub title: String,
    /// Active foreground color applied to newly printed cells.
    pub fg: Color,
    /// Active background color applied to newly printed cells.
    pub bg: Color,
    /// Active SGR style attributes applied to newly printed cells.
    pub attrs: Attrs,
    /// Current working directory set via OSC 7.
    pub cwd: Option<std::path::PathBuf>,
    /// Number of bell events received.
    pub bell_count: u64,
    /// Progress last reported through `OSC 9;4`, until cleared or the next prompt.
    pub progress: Option<Progress>,
    /// The latest `$EDITOR` request as `(nonce, path)`, and how many have arrived.
    pub editor_request: Option<(String, String)>,
    pub editor_requests: u64,
    /// Commands that started (`OSC 133 ; C`) and then finished (`OSC 133 ; D`).
    pub commands_finished: u64,
    /// Flags marking which visible rows need redrawing.
    pub dirty_rows: Vec<bool>,
    /// Whether the cursor is currently configured to blink.
    pub cursor_blinking: bool,
    /// Active shell integration command lifecycle state (OSC 133).
    pub command_state: CommandState,
    /// Recorded history of command boundaries for prompt jumping and output extraction.
    pub command_markers: Vec<CommandMarker>,
    /// Active command currently being tracked.
    pub active_command: Option<CommandMarker>,
    /// Active OSC 8 hyperlink URL currently being emitted.
    pub current_hyperlink: Option<String>,
    /// Active OSC 8 hyperlink ID registered in the active grid.
    pub current_hyperlink_id: u16,
    last_printed_char: Option<char>,
}

/// Current execution state of the shell command cycle (`OSC 133`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommandState {
    /// Inactive or default state.
    #[default]
    None,
    /// Inside command prompt (`OSC 133 ; A`).
    Prompt,
    /// User command input active before execution (`OSC 133 ; B`).
    Input,
    /// Command is executing and producing output (`OSC 133 ; C`).
    Executing,
}

/// A semantic record of a shell command execution boundary and exit status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandMarker {
    /// Absolute line where the command prompt started.
    pub prompt_line: usize,
    /// Absolute line where the user command input began (`OSC 133 ; B`).
    pub input_line: Option<usize>,
    /// Absolute line where command execution / output started (`OSC 133 ; C`).
    pub command_line: Option<usize>,
    /// Absolute line where command execution completed (`OSC 133 ; D`).
    pub end_line: Option<usize>,
    /// Process exit code if reported.
    pub exit_code: Option<i32>,
}

impl Default for Terminal {
    fn default() -> Self {
        Self::new(80, 24)
    }
}

impl Terminal {
    /// Creates a new terminal with the given column and row dimensions and default scrollback.
    #[must_use]
    pub fn new(cols: usize, rows: usize) -> Self {
        Self::with_scrollback(cols, rows, crate::grid::DEFAULT_MAX_SCROLLBACK)
    }

    /// Creates a new terminal with an explicit scrollback line cap (useful for low-RAM server actors).
    #[must_use]
    pub fn with_scrollback(cols: usize, rows: usize, max_scrollback: usize) -> Self {
        let grid = Grid::with_scrollback(cols, rows, max_scrollback);
        let actual_rows = grid.rows;
        let actual_cols = grid.cols;
        Self {
            grid,
            alternate_grid: Grid::with_scrollback(actual_cols, actual_rows, 0),
            modes: Modes::default(),
            title: String::new(),
            fg: Color::Default,
            bg: Color::Default,
            attrs: Attrs::empty(),
            cwd: None,
            bell_count: 0,
            progress: None,
            editor_request: None,
            editor_requests: 0,
            commands_finished: 0,
            dirty_rows: vec![true; actual_rows],
            cursor_blinking: true,
            command_state: CommandState::default(),
            command_markers: Vec::new(),
            active_command: None,
            current_hyperlink: None,
            current_hyperlink_id: 0,
            last_printed_char: None,
        }
    }

    /// Returns the current absolute row index across scrollback and visible grid.
    #[must_use]
    pub fn current_abs_line(&self) -> usize {
        self.grid.scrollback_len() + self.grid.cursor.row
    }

    /// Scrolls viewport to jump to the previous recorded prompt boundary.
    pub fn jump_to_prev_prompt(&mut self) -> bool {
        let sb_len = self.grid.scrollback_len();
        let current_top = sb_len.saturating_sub(self.grid.display_offset);

        // Find the latest prompt line strictly before current_top
        let prev = self
            .command_markers
            .iter()
            .map(|m| m.prompt_line)
            .chain(self.active_command.as_ref().map(|m| m.prompt_line))
            .filter(|&line| line < current_top)
            .max();

        if let Some(target) = prev {
            if target >= sb_len {
                self.grid.display_offset = 0;
            } else {
                self.grid.display_offset = sb_len.saturating_sub(target).clamp(1, sb_len);
            }
            self.mark_all_dirty();
            true
        } else {
            false
        }
    }

    /// Scrolls viewport to jump to the next recorded prompt boundary.
    pub fn jump_to_next_prompt(&mut self) -> bool {
        let sb_len = self.grid.scrollback_len();
        let current_top = sb_len.saturating_sub(self.grid.display_offset);

        // Find the earliest prompt line strictly after current_top
        let next = self
            .command_markers
            .iter()
            .map(|m| m.prompt_line)
            .chain(self.active_command.as_ref().map(|m| m.prompt_line))
            .filter(|&line| line > current_top)
            .min();

        if let Some(target) = next {
            if target >= sb_len {
                self.grid.display_offset = 0;
            } else {
                self.grid.display_offset = sb_len.saturating_sub(target).clamp(1, sb_len);
            }
            self.mark_all_dirty();
            true
        } else {
            false
        }
    }

    /// Resizes both the active grid and alternate screen grid.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        if self.grid.cols == cols && self.grid.rows == rows {
            return;
        }
        self.grid.resize(cols, rows);
        self.alternate_grid.resize(cols, rows);
        self.dirty_rows = vec![true; self.grid.rows];
    }

    /// Enables or disables the alternate screen buffer, swapping the active and inactive grids.
    pub fn set_alternate_screen(&mut self, active: bool) {
        if self.modes.alternate_screen == active {
            return;
        }
        self.modes.alternate_screen = active;
        std::mem::swap(&mut self.grid, &mut self.alternate_grid);
        if active {
            self.grid.clear_scrollback();
            self.grid.erase_in_display(EraseMode::All);
            self.grid.move_cursor_to(0, 0);
        }
        self.mark_all_dirty();
    }

    /// Marks a specific visible row as dirty (damaged).
    pub fn mark_row_dirty(&mut self, row: usize) {
        if let Some(dirty) = self.dirty_rows.get_mut(row) {
            *dirty = true;
        }
    }

    /// Marks all visible rows as dirty (damaged).
    pub fn mark_all_dirty(&mut self) {
        self.dirty_rows.fill(true);
    }

    /// Clears damage flags for all rows after redrawing.
    pub fn clear_damage(&mut self) {
        self.dirty_rows.fill(false);
    }

    /// Returns whether any visible row is currently marked dirty.
    #[must_use]
    pub fn has_damage(&self) -> bool {
        self.dirty_rows.iter().any(|&d| d)
    }

    /// Returns whether a specific row is marked dirty.
    #[must_use]
    pub fn is_row_dirty(&self, row: usize) -> bool {
        self.dirty_rows.get(row).copied().unwrap_or(false)
    }
}

impl Handler for Terminal {
    /// Writes a printable character at the cursor using active colors and styles.
    fn print(&mut self, c: char) {
        self.last_printed_char = Some(c);
        let prev_row = self.grid.cursor.row;
        self.grid.put_char_with_link(
            c,
            self.fg,
            self.bg,
            self.attrs,
            self.modes.autowrap,
            self.current_hyperlink_id,
        );
        self.mark_row_dirty(prev_row);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Advances to the next line (C0 `LF`).
    fn linefeed(&mut self) {
        let prev_row = self.grid.cursor.row;
        self.grid.linefeed();
        if self.grid.cursor.row == prev_row {
            self.mark_all_dirty();
        } else {
            self.mark_row_dirty(prev_row);
            self.mark_row_dirty(self.grid.cursor.row);
        }
    }

    /// Moves the cursor to column 0 (C0 `CR`).
    fn carriage_return(&mut self) {
        self.mark_row_dirty(self.grid.cursor.row);
        self.grid.carriage_return();
    }

    /// Moves the cursor one column left (C0 `BS`).
    fn backspace(&mut self) {
        self.mark_row_dirty(self.grid.cursor.row);
        self.grid.backspace();
    }

    /// Advances to the next tab stop (C0 `HT`).
    fn tab(&mut self) {
        self.mark_row_dirty(self.grid.cursor.row);
        self.grid.tab();
    }

    /// Rings the bell (C0 `BEL`).
    fn bell(&mut self) {
        self.bell_count = self.bell_count.wrapping_add(1);
    }

    /// Moves the cursor to an absolute 0-indexed row and column (`CSI Ps ; Ps H / f`).
    fn move_cursor_to(&mut self, row: usize, col: usize) {
        let prev_row = self.grid.cursor.row;
        self.grid.move_cursor_to(row, col);
        self.mark_row_dirty(prev_row);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Moves the cursor by a relative offset (`CSI A / B / C / D`).
    fn move_cursor_by(&mut self, d_row: isize, d_col: isize) {
        let prev_row = self.grid.cursor.row;
        self.grid.move_cursor_by(d_row, d_col);
        self.mark_row_dirty(prev_row);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Erases part or all of the display (`CSI Ps J`, ED).
    fn erase_in_display(&mut self, mode: EraseMode) {
        self.grid.erase_in_display(mode);
        self.mark_all_dirty();
    }

    /// Erases part or all of the current line (`CSI Ps K`, EL).
    fn erase_in_line(&mut self, mode: EraseMode) {
        self.grid.erase_in_line(mode);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Applies an SGR attribute (`CSI … m`).
    fn set_sgr(&mut self, attr: SgrAttr) {
        match attr {
            SgrAttr::Reset => {
                self.fg = Color::Default;
                self.bg = Color::Default;
                self.attrs = Attrs::empty();
            }
            SgrAttr::Bold => self.attrs.insert(Attrs::BOLD),
            SgrAttr::Dim => self.attrs.insert(Attrs::DIM),
            SgrAttr::Italic => self.attrs.insert(Attrs::ITALIC),
            SgrAttr::Underline => self.attrs.insert(Attrs::UNDERLINE),
            SgrAttr::Inverse => self.attrs.insert(Attrs::INVERSE),
            SgrAttr::Hidden => self.attrs.insert(Attrs::HIDDEN),
            SgrAttr::Strikethrough => self.attrs.insert(Attrs::STRIKETHROUGH),
            SgrAttr::NormalIntensity => self.attrs.remove(Attrs::BOLD | Attrs::DIM),
            SgrAttr::NotItalic => self.attrs.remove(Attrs::ITALIC),
            SgrAttr::NotUnderline => self.attrs.remove(Attrs::UNDERLINE),
            SgrAttr::NotInverse => self.attrs.remove(Attrs::INVERSE),
            SgrAttr::NotHidden => self.attrs.remove(Attrs::HIDDEN),
            SgrAttr::NotStrikethrough => self.attrs.remove(Attrs::STRIKETHROUGH),
            SgrAttr::Foreground(color) => self.fg = color,
            SgrAttr::Background(color) => self.bg = color,
        }
    }

    /// Enables or disables a terminal mode.
    fn set_mode(&mut self, mode: Mode, enabled: bool) {
        match mode {
            Mode::AlternateScreen => self.set_alternate_screen(enabled),
            Mode::CursorVisible => {
                self.modes.cursor_visible = enabled;
                self.grid.cursor.visible = enabled;
                self.mark_row_dirty(self.grid.cursor.row);
            }
            _ => self.modes.set(mode, enabled),
        }
    }

    /// Sets the scrolling region top and bottom rows (`CSI Ps ; Ps r`, DECSTBM).
    fn set_scroll_region(&mut self, top: usize, bottom: usize) {
        self.grid.set_scroll_region(top, bottom);
        self.mark_all_dirty();
    }

    /// Sets the window title from an OSC sequence (bounded to prevent memory/WS bloat).
    fn set_title(&mut self, title: String) {
        const MAX_TITLE_CHARS: usize = 512;
        if title.chars().count() > MAX_TITLE_CHARS {
            self.title = title.chars().take(MAX_TITLE_CHARS).collect();
        } else {
            self.title = title;
        }
    }

    fn editor_request(&mut self, nonce: &str, path: &str) {
        // The nonce becomes part of a file name, so it is strictly validated.
        let valid_nonce =
            (8..=32).contains(&nonce.len()) && nonce.bytes().all(|b| b.is_ascii_alphanumeric());
        if valid_nonce
            && !path.is_empty()
            && path.len() <= 4096
            && !path.chars().any(char::is_control)
            // Bidirectional overrides would make the path read as something else when shown.
            && !path
                .chars()
                .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        {
            self.editor_request = Some((nonce.to_string(), path.to_string()));
            self.editor_requests = self.editor_requests.wrapping_add(1);
        }
    }

    fn set_progress(&mut self, state: u8, percent: u8) {
        let kind = match state {
            1 => ProgressKind::Normal,
            2 => ProgressKind::Error,
            3 => ProgressKind::Indeterminate,
            4 => ProgressKind::Paused,
            _ => {
                self.progress = None;
                return;
            }
        };
        // Error and pause reports may omit the value; keep what was last shown.
        let keeps_last = matches!(kind, ProgressKind::Error | ProgressKind::Paused);
        let percent = match self.progress {
            Some(last) if keeps_last && percent == 0 => last.percent,
            _ => percent,
        };
        self.progress = Some(Progress { kind, percent });
    }

    /// Sets the current working directory from an OSC 7 or OSC 9;9 sequence.
    ///
    /// Security: Rejects remote `file://<remote-host>/...` URIs and UNC paths (`\\...`, `//...`)
    /// so malicious escape sequences from remote SSH sessions or untrusted output can never trigger
    /// outbound Windows SMB lookups (NTLM hash leak + blocking stall).
    fn set_working_directory(&mut self, uri: &str) {
        let stripped = uri.trim();
        if stripped.is_empty() || stripped.len() > 4096 || stripped.contains('\0') {
            return;
        }
        let raw_path = if let Some(after_scheme) = stripped.strip_prefix("file://") {
            let Some(slash_idx) = after_scheme.find('/') else {
                return;
            };
            let host = &after_scheme[..slash_idx];
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return;
            }
            &after_scheme[slash_idx..]
        } else {
            stripped
        };
        let decoded = percent_decode_utf8(raw_path);
        let db = decoded.as_bytes();
        let has_unc_prefix =
            db.len() >= 2 && matches!(db[0], b'\\' | b'/') && matches!(db[1], b'\\' | b'/');
        if decoded.starts_with('\\') || has_unc_prefix || decoded.contains('\0') {
            return;
        }
        #[cfg(windows)]
        let path_str = if decoded.starts_with('/')
            && decoded.len() >= 3
            && decoded.as_bytes()[1].is_ascii_alphabetic()
            && decoded.as_bytes()[2] == b':'
        {
            &decoded[1..]
        } else {
            decoded.as_str()
        };
        #[cfg(not(windows))]
        let path_str = decoded.as_str();
        let pb = path_str.as_bytes();
        let path_has_unc =
            pb.len() >= 2 && matches!(pb[0], b'\\' | b'/') && matches!(pb[1], b'\\' | b'/');
        if path_str.is_empty() || path_str.starts_with('\\') || path_has_unc {
            return;
        }
        let p = std::path::PathBuf::from(path_str);
        if p.is_absolute() || path_str.starts_with('/') {
            self.cwd = Some(p);
        }
    }

    /// Sets the cursor shape and blinking state (`CSI Ps SP q`, DECSCUSR).
    fn set_cursor_shape(&mut self, shape: crate::grid::CursorShape, blinking: bool) {
        self.grid.cursor.shape = shape;
        self.alternate_grid.cursor.shape = shape;
        self.cursor_blinking = blinking;
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Saves the current cursor position and attributes (`ESC 7`, DECSC).
    fn save_cursor(&mut self) {
        self.grid.save_cursor();
    }

    /// Restores the saved cursor position and attributes (`ESC 8`, DECRC).
    fn restore_cursor(&mut self) {
        let prev_row = self.grid.cursor.row;
        self.grid.restore_cursor();
        self.mark_row_dirty(prev_row);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Performs a reverse index (`ESC M`, RI).
    fn reverse_index(&mut self) {
        let prev_row = self.grid.cursor.row;
        self.grid.reverse_index();
        if self.grid.cursor.row == prev_row {
            self.mark_all_dirty();
        } else {
            self.mark_row_dirty(prev_row);
            self.mark_row_dirty(self.grid.cursor.row);
        }
    }

    /// Inserts `count` blank lines at the cursor within scroll region (`CSI Ps L`, IL).
    fn insert_lines(&mut self, count: usize) {
        self.grid.insert_lines(count);
        self.mark_all_dirty();
    }

    /// Deletes `count` lines starting at the cursor within scroll region (`CSI Ps M`, DL).
    fn delete_lines(&mut self, count: usize) {
        self.grid.delete_lines(count);
        self.mark_all_dirty();
    }

    /// Inserts `count` blank characters starting at the cursor (`CSI Ps @`, ICH).
    fn insert_blank_chars(&mut self, count: usize) {
        self.grid.insert_blank_chars(count);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Deletes `count` characters starting at the cursor (`CSI Ps P`, DCH).
    fn delete_chars(&mut self, count: usize) {
        self.grid.delete_chars(count);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    /// Erases `count` characters starting at the cursor (`CSI Ps X`, ECH).
    fn erase_chars(&mut self, count: usize) {
        self.grid.erase_chars(count);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    fn move_cursor_to_col(&mut self, col: usize) {
        let row = self.grid.cursor.row;
        self.grid.move_cursor_to(row, col);
        self.mark_row_dirty(row);
    }

    fn move_cursor_to_row(&mut self, row: usize) {
        let prev = self.grid.cursor.row;
        let col = self.grid.cursor.col;
        self.grid.move_cursor_to(row, col);
        self.mark_row_dirty(prev);
        self.mark_row_dirty(self.grid.cursor.row);
    }

    fn repeat_last_char(&mut self, count: usize) {
        let Some(c) = self.last_printed_char else {
            return;
        };
        let cap = self.grid.cols.saturating_mul(self.grid.rows);
        for _ in 0..count.min(cap) {
            let prev_row = self.grid.cursor.row;
            self.grid.put_char_with_link(
                c,
                self.fg,
                self.bg,
                self.attrs,
                self.modes.autowrap,
                self.current_hyperlink_id,
            );
            self.mark_row_dirty(prev_row);
            self.mark_row_dirty(self.grid.cursor.row);
        }
    }

    /// Marks the start of a command prompt (`OSC 133 ; A`).
    fn shell_prompt_start(&mut self) {
        const MAX_COMMAND_MARKERS: usize = 512;
        self.progress = None;
        if let Some(mut prev) = self.active_command.take() {
            if prev.end_line.is_none() {
                prev.end_line = Some(self.current_abs_line());
            }
            while self.command_markers.len() >= MAX_COMMAND_MARKERS {
                self.command_markers.remove(0);
            }
            self.command_markers.push(prev);
        }
        self.command_state = CommandState::Prompt;
        let line = self.current_abs_line();
        self.active_command = Some(CommandMarker {
            prompt_line: line,
            input_line: None,
            command_line: None,
            end_line: None,
            exit_code: None,
        });
    }

    /// Marks the end of a command prompt and start of command input (`OSC 133 ; B`).
    fn shell_prompt_end(&mut self) {
        self.command_state = CommandState::Input;
        let line = self.current_abs_line();
        if let Some(ref mut cmd) = self.active_command {
            cmd.input_line = Some(line);
        }
    }

    /// Marks the start of command execution and output (`OSC 133 ; C`).
    fn shell_command_start(&mut self) {
        self.command_state = CommandState::Executing;
        let line = self.current_abs_line();
        if let Some(ref mut cmd) = self.active_command {
            cmd.command_line = Some(line);
        }
    }

    /// Marks the completion of a command with an optional exit code (`OSC 133 ; D`).
    fn shell_command_finished(&mut self, exit_code: Option<i32>) {
        const MAX_COMMAND_MARKERS: usize = 512;
        if self.command_state == CommandState::Executing {
            self.commands_finished = self.commands_finished.wrapping_add(1);
        }
        self.command_state = CommandState::None;
        let line = self.current_abs_line();
        if let Some(mut cmd) = self.active_command.take() {
            cmd.end_line = Some(line);
            cmd.exit_code = exit_code;
            while self.command_markers.len() >= MAX_COMMAND_MARKERS {
                self.command_markers.remove(0);
            }
            self.command_markers.push(cmd);
        }
    }

    /// Sets or clears the active OSC 8 hyperlink URL.
    fn set_hyperlink(&mut self, url: Option<String>) {
        if let Some(u) = url {
            let id = self.grid.register_hyperlink(u.clone());
            self.alternate_grid.register_hyperlink(u.clone());
            self.current_hyperlink = Some(u);
            self.current_hyperlink_id = id;
        } else {
            self.current_hyperlink = None;
            self.current_hyperlink_id = 0;
        }
    }
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verifies that terminal modes and grid cursor have matching initial cursor visibility.
    #[test]
    fn cursor_visibility_defaults_match() {
        let terminal = Terminal::default();
        assert!(terminal.modes.cursor_visible);
        assert_eq!(terminal.modes.cursor_visible, terminal.grid.cursor.visible);
    }

    #[test]
    fn modes_defaults_and_toggle() {
        let mut modes = Modes::default();
        assert!(modes.is_enabled(Mode::Autowrap));
        assert!(modes.is_enabled(Mode::CursorVisible));
        assert!(!modes.is_enabled(Mode::ApplicationCursorKeys));
        assert!(!modes.is_enabled(Mode::BracketedPaste));
        assert!(!modes.is_enabled(Mode::MouseReporting));
        assert!(!modes.is_enabled(Mode::AlternateScreen));

        modes.set(Mode::BracketedPaste, true);
        assert!(modes.is_enabled(Mode::BracketedPaste));
        assert!(modes.bracketed_paste);

        modes.set(Mode::Autowrap, false);
        assert!(!modes.is_enabled(Mode::Autowrap));
        assert!(!modes.autowrap);
    }

    #[test]
    fn alternate_screen_switching_and_preservation() {
        let mut terminal = Terminal::new(5, 3);
        // Put content on primary screen
        terminal.grid[0][0].ch = 'P';
        terminal.grid.move_cursor_to(1, 2);

        // Switch to alternate screen
        terminal.set_mode(Mode::AlternateScreen, true);
        assert!(terminal.modes.alternate_screen);
        assert!(terminal.grid[0][0].is_empty());
        assert_eq!(terminal.grid.cursor.row, 0);
        assert_eq!(terminal.grid.cursor.col, 0);

        // Put content on alternate screen
        terminal.grid[0][0].ch = 'A';

        // Switch back to primary screen
        terminal.set_mode(Mode::AlternateScreen, false);
        assert!(!terminal.modes.alternate_screen);
        assert_eq!(terminal.grid[0][0].ch, 'P');
        assert_eq!(terminal.grid.cursor.row, 1);
        assert_eq!(terminal.grid.cursor.col, 2);
    }

    #[test]
    fn terminal_handler_full_workflow() {
        let mut term = Terminal::new(10, 4);

        // Title and Bell
        term.set_title("Test Window".to_string());
        assert_eq!(term.title, "Test Window");
        term.bell();
        assert_eq!(term.bell_count, 1);

        // SGR attributes
        term.set_sgr(SgrAttr::Bold);
        term.set_sgr(SgrAttr::Foreground(Color::Indexed(2)));
        term.print('H');
        term.print('i');
        assert_eq!(term.grid[0][0].ch, 'H');
        assert_eq!(term.grid[0][0].fg, Color::Indexed(2));
        assert!(term.grid[0][0].attrs.contains(Attrs::BOLD));

        // C0 controls
        term.carriage_return();
        assert_eq!(term.grid.cursor.col, 0);
        term.linefeed();
        assert_eq!(term.grid.cursor.row, 1);
        term.tab();
        assert_eq!(term.grid.cursor.col, 8);
        term.backspace();
        assert_eq!(term.grid.cursor.col, 7);

        // Insert and delete characters
        term.print('X');
        term.print('Y');
        term.move_cursor_to(1, 7);
        term.insert_blank_chars(1);
        assert_eq!(term.grid[1][7].ch, ' ');
        assert_eq!(term.grid[1][8].ch, 'X');
        term.delete_chars(1);
        assert_eq!(term.grid[1][7].ch, 'X');

        // Cursor visibility mode
        term.set_mode(Mode::CursorVisible, false);
        assert!(!term.grid.cursor.visible);
        assert!(!term.modes.cursor_visible);
    }

    #[test]
    fn damage_tracking_workflow() {
        let mut term = Terminal::new(10, 4);
        assert!(term.has_damage());
        assert!(term.is_row_dirty(0));
        assert!(term.is_row_dirty(3));

        // Clear initial damage
        term.clear_damage();
        assert!(!term.has_damage());
        assert!(!term.is_row_dirty(0));

        // Printing a character damages row 0
        term.print('Z');
        assert!(term.has_damage());
        assert!(term.is_row_dirty(0));
        assert!(!term.is_row_dirty(1));

        // Moving cursor to row 2 damages row 0 (old cursor) and row 2 (new cursor)
        term.clear_damage();
        term.move_cursor_to(2, 5);
        assert!(term.is_row_dirty(0));
        assert!(term.is_row_dirty(2));
        assert!(!term.is_row_dirty(1));

        // Erase in display damages all rows
        term.clear_damage();
        term.erase_in_display(EraseMode::All);
        assert!(term.is_row_dirty(0));
        assert!(term.is_row_dirty(1));
        assert!(term.is_row_dirty(2));
        assert!(term.is_row_dirty(3));
    }

    #[test]
    fn snapshot_grid_screen_fixture() {
        let mut term = Terminal::new(30, 4);
        let mut parser = crate::parser::Parser::new();
        parser.advance(
            &mut term,
            include_bytes!("../tests/fixtures/grid_screen.bin"),
        );

        let text = term.grid.to_plain_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Hello Oxidite!");
        assert_eq!(lines[1], "Orange Text");
        assert_eq!(lines[2], "日本語 🦀");
        assert_eq!(lines[3], "");

        // Color check
        assert_eq!(term.grid[1][0].fg, Color::Rgb(255, 100, 0));

        // Wide character check
        assert_eq!(term.grid[2][0].ch, '日');
        assert_eq!(term.grid[2][0].width, 2);
        assert_eq!(term.grid[2][1].width, 0);
    }

    #[test]
    fn snapshot_c0_print_fixture() {
        let mut term = Terminal::new(10, 3);
        let mut parser = crate::parser::Parser::new();
        parser.advance(&mut term, include_bytes!("../tests/fixtures/c0_print.bin"));

        let text = term.grid.to_plain_text();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "Hi");
        assert_eq!(lines[1], "");
        assert_eq!(lines[2], "");
        assert_eq!(term.bell_count, 1);
        assert_eq!(term.grid.cursor.row, 1);
        assert_eq!(term.grid.cursor.col, 7);
    }

    #[test]
    fn snapshot_alternate_screen_and_scroll_fixtures() {
        let mut term = Terminal::new(20, 5);
        let mut parser = crate::parser::Parser::new();

        // 1. Write primary lines
        parser.advance(&mut term, b"Line 1\nLine 2\nLine 3");
        assert_eq!(term.grid.row(0).unwrap()[0].ch, 'L');

        // 2. Switch to alternate screen
        parser.advance(&mut term, b"\x1b[?1049h");
        assert!(term.modes.alternate_screen);
        assert!(term.grid.row(0).unwrap()[0].is_empty());

        // 3. Write on alternate screen
        parser.advance(&mut term, b"Alternate Vim");
        assert_eq!(term.grid.row(0).unwrap()[0].ch, 'A');

        // 4. Exit alternate screen
        parser.advance(&mut term, b"\x1b[?1049l");
        assert!(!term.modes.alternate_screen);
        assert_eq!(term.grid.row(0).unwrap()[0].ch, 'L');
    }

    #[test]
    fn terminal_set_cursor_shape_and_blinking() {
        let mut term = Terminal::new(10, 4);
        assert_eq!(term.grid.cursor.shape, crate::grid::CursorShape::Bar);
        assert!(term.cursor_blinking);

        // Underline steady
        term.set_cursor_shape(crate::grid::CursorShape::Underline, false);
        assert_eq!(term.grid.cursor.shape, crate::grid::CursorShape::Underline);
        assert!(!term.cursor_blinking);

        // Bar blinking
        term.set_cursor_shape(crate::grid::CursorShape::Bar, true);
        assert_eq!(term.grid.cursor.shape, crate::grid::CursorShape::Bar);
        assert!(term.cursor_blinking);
    }

    #[test]
    fn terminal_set_working_directory() {
        let mut term = Terminal::new(10, 4);
        assert!(term.cwd.is_none());

        let cwd = std::env::current_dir().unwrap();
        let uri = if cfg!(windows) {
            format!("file://localhost/{}", cwd.display())
        } else {
            format!("file://localhost{}", cwd.display())
        };
        term.set_working_directory(&uri);
        assert!(term.cwd.is_some());
    }

    #[test]
    fn terminal_shell_integration_osc133() {
        let mut term = Terminal::new(20, 5);
        let mut parser = crate::parser::Parser::new();

        // 1. Prompt start: OSC 133 ; A ST
        parser.advance(&mut term, b"\x1b]133;A\x1b\\");
        assert_eq!(term.command_state, CommandState::Prompt);
        assert!(term.active_command.is_some());
        assert_eq!(term.active_command.as_ref().unwrap().prompt_line, 0);

        // Print prompt text
        parser.advance(&mut term, b"$ ");

        // 2. Prompt end / Command start: OSC 133 ; B ST
        parser.advance(&mut term, b"\x1b]133;B\x1b\\");
        assert_eq!(term.command_state, CommandState::Input);
        assert_eq!(term.active_command.as_ref().unwrap().input_line, Some(0));

        // Print command
        parser.advance(&mut term, b"echo hello\r\n");

        // 3. Command execution / output: OSC 133 ; C ST
        parser.advance(&mut term, b"\x1b]133;C\x1b\\");
        assert_eq!(term.command_state, CommandState::Executing);
        assert_eq!(term.active_command.as_ref().unwrap().command_line, Some(1));
        parser.advance(&mut term, b"hello\r\n");

        // 4. Command finished: OSC 133 ; D ; 0 ST
        parser.advance(&mut term, b"\x1b]133;D;0\x1b\\");
        assert_eq!(term.command_state, CommandState::None);
        assert!(term.active_command.is_none());
        assert_eq!(term.command_markers.len(), 1);
        let cmd = &term.command_markers[0];
        assert_eq!(cmd.prompt_line, 0);
        assert_eq!(cmd.exit_code, Some(0));
    }

    #[test]
    fn terminal_prompt_jumping_navigation() {
        let mut term = Terminal::new(20, 4);
        let mut parser = crate::parser::Parser::new();

        // Run command 1
        parser.advance(
            &mut term,
            b"\x1b]133;A\x1b\\$ echo 1\r\n\x1b]133;B\x1b\\\x1b]133;C\x1b\\1\r\n\x1b]133;D;0\x1b\\",
        );
        // Push lines into scrollback
        for _ in 0..10 {
            parser.advance(&mut term, b"scroll\r\n");
        }
        // Run command 2
        parser.advance(
            &mut term,
            b"\x1b]133;A\x1b\\$ echo 2\r\n\x1b]133;B\x1b\\\x1b]133;C\x1b\\2\r\n\x1b]133;D;0\x1b\\",
        );

        assert!(
            !term.command_markers.is_empty(),
            "command markers should not be empty"
        );
        // Jump back to previous prompt
        assert!(term.jump_to_prev_prompt());
        assert!(term.grid.display_offset > 0);
    }

    #[test]
    fn terminal_osc8_hyperlinks() {
        let mut term = Terminal::new(20, 5);
        let mut parser = crate::parser::Parser::new();

        // OSC 8 ; ; https://oxidite.dev ST
        parser.advance(
            &mut term,
            b"\x1b]8;;https://oxidite.dev\x1b\\Oxidite\x1b]8;;\x1b\\ Terminal",
        );

        let row = term.grid.row(0).unwrap();
        // "Oxidite" (indices 0..7) should have hyperlink_id > 0
        for i in 0..7 {
            assert!(row[i].hyperlink_id > 0);
            assert_eq!(
                term.grid.lookup_hyperlink(row[i].hyperlink_id),
                Some("https://oxidite.dev")
            );
        }
        // " Terminal" (indices 7..16) should have hyperlink_id == 0
        for i in 7..16 {
            assert_eq!(row[i].hyperlink_id, 0);
        }
    }

    #[test]
    fn rejects_unc_and_remote_host_osc7_paths_and_caps_grid_and_title() {
        let mut term = Terminal::new(99_999, 99_999);
        assert_eq!(term.grid.cols, crate::grid::MAX_GRID_COLS);
        assert_eq!(term.grid.rows, crate::grid::MAX_GRID_ROWS);

        term.set_working_directory("file://evil.attacker.invalid/share/drop");
        assert!(term.cwd.is_none());
        term.set_working_directory(r"\\evil.attacker.invalid\share");
        assert!(term.cwd.is_none());

        let long_title = "A".repeat(2000);
        term.set_title(long_title);
        assert_eq!(term.title.chars().count(), 512);
    }

    #[test]
    fn handles_cha_vpa_cnl_cpl_and_rep_csi_sequences() {
        let mut term = Terminal::new(40, 10);
        let mut parser = crate::parser::Parser::new();

        // CSI G (CHA) keeps word gaps intact; CSI b repeats '.' ; CSI d sets row
        parser.advance(
            &mut term,
            b"Welcome\x1b[9Gto\x1b[12GClaude\x1b[19GCode\x1b[24G.\x1b[4b\x1b[3dLine3",
        );

        let r0: String = term
            .grid
            .row(0)
            .unwrap()
            .iter()
            .take(28)
            .map(|c| c.ch)
            .collect();
        assert_eq!(r0, "Welcome to Claude Code .....");

        let r2: String = term
            .grid
            .row(2)
            .unwrap()
            .iter()
            .skip(28)
            .take(5)
            .map(|c| c.ch)
            .collect();
        assert_eq!(r2, "Line3");

        parser.advance(&mut term, b"\x1b[2ENext\x1b[1FPrev");
        let r4: String = term
            .grid
            .row(4)
            .unwrap()
            .iter()
            .take(4)
            .map(|c| c.ch)
            .collect();
        assert_eq!(r4, "Next");
        let r3: String = term
            .grid
            .row(3)
            .unwrap()
            .iter()
            .take(4)
            .map(|c| c.ch)
            .collect();
        assert_eq!(r3, "Prev");
    }

    #[test]
    fn osc_9_4_progress_is_set_and_cleared() {
        let mut term = Terminal::new(20, 5);
        let mut parser = crate::parser::Parser::new();
        parser.advance(&mut term, b"\x1b]9;4;1;40\x07");
        assert_eq!(
            term.progress,
            Some(Progress {
                kind: ProgressKind::Normal,
                percent: 40
            })
        );
        parser.advance(&mut term, b"\x1b]9;4;0\x07");
        assert_eq!(term.progress, None);
    }

    #[test]
    fn truecolor_survives_a_repaint_snapshot() {
        let mut term = Terminal::new(20, 3);
        let mut parser = crate::parser::Parser::new();
        parser.advance(&mut term, b"\x1b[38;2;1;2;3;48;2;250;251;252mX");
        parser.advance(&mut term, b"\x1b[0m\x1b[38:2::9:8:7;48;5;200mY");
        let mut restored = Terminal::new(20, 3);
        crate::parser::Parser::new()
            .advance(&mut restored, &crate::snapshot::serialize_snapshot(&term));
        for t in [&term, &restored] {
            let row = t.grid.row(0).unwrap();
            assert_eq!(row.cells[0].fg, crate::grid::Color::Rgb(1, 2, 3));
            assert_eq!(row.cells[1].fg, crate::grid::Color::Rgb(9, 8, 7));
            assert_eq!(row.cells[1].bg, crate::grid::Color::Indexed(200));
        }
    }

    #[test]
    fn underline_color_parameters_do_not_leak_into_other_attributes() {
        let mut term = Terminal::new(20, 3);
        let mut parser = crate::parser::Parser::new();
        parser.advance(&mut term, b"\x1b[31m\x1b[58;2;0;0;0mA\x1b[58;5;1mB");
        for cell in &term.grid.row(0).unwrap().cells[..2] {
            assert_eq!(cell.fg, crate::grid::Color::Indexed(1));
            assert_eq!(cell.attrs, Attrs::default());
        }
    }

    #[test]
    fn error_and_pause_without_a_percentage_keep_the_last_one() {
        let mut term = Terminal::new(20, 3);
        let mut parser = crate::parser::Parser::new();
        parser.advance(&mut term, b"\x1b]9;4;1;60\x07\x1b]9;4;2\x07");
        let p = term.progress.unwrap();
        assert_eq!((p.kind, p.percent), (ProgressKind::Error, 60));
        parser.advance(&mut term, b"\x1b]9;4;4;0\x07");
        assert_eq!(term.progress.unwrap().percent, 60);
        parser.advance(&mut term, b"\x1b]9;4;3\x07");
        assert_eq!(term.progress.unwrap().kind, ProgressKind::Indeterminate);
    }

    #[test]
    fn counts_only_commands_that_actually_started() {
        let mut term = Terminal::new(20, 3);
        let mut parser = crate::parser::Parser::new();
        parser.advance(&mut term, b"\x1b]133;D;0\x07\x1b]133;A\x07\x1b]133;B\x07");
        assert_eq!(term.commands_finished, 0);
        parser.advance(
            &mut term,
            b"\x1b]133;C\x07out\x1b]133;D;0\x07\x1b]133;A\x07",
        );
        assert_eq!(term.commands_finished, 1);
    }

    #[test]
    fn accepts_only_well_formed_editor_requests() {
        let mut term = Terminal::new(20, 3);
        let mut parser = crate::parser::Parser::new();
        parser.advance(
            &mut term,
            b"\x1b]5522;edit;../../x;/a\x07\x1b]5522;edit;short;/a\x07",
        );
        assert_eq!(term.editor_requests, 0);
        parser.advance(
            &mut term,
            "\x1b]5522;edit;abc12345;/w/\u{202e}txt.sh\x07".as_bytes(),
        );
        assert_eq!(term.editor_requests, 0);
        parser.advance(&mut term, b"\x1b]5522;edit;abc12345;/w/a;b.txt\x07");
        assert_eq!(
            term.editor_request,
            Some(("abc12345".into(), "/w/a;b.txt".into()))
        );
    }
}
