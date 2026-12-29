//! The built-in editor for files on the gateway, with Markdown and CSV previews.

use crate::diff_pane::highlight_code_job;
use crate::icons::IconAtlas;
use crate::web_themes::UiPalette;
use eframe::egui::{self, FontId, RichText, ScrollArea, TextEdit, text::LayoutJob};
use oxidite_client::RestClient;
use oxidite_client::rest::FsReadResponse;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use tokio::runtime::Runtime;

/// Above this size the text is shown unhighlighted, to keep typing responsive.
const HIGHLIGHT_LIMIT: usize = 100_000;
const CSV_ROWS: usize = 500;
const CSV_COLUMNS: usize = 50;
/// Audio and video open in the system player, not in the app.
const MEDIA: [&str; 6] = ["mp3", "wav", "ogg", "flac", "mp4", "webm"];

fn extension(path: &str) -> String {
    std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

#[must_use]
pub fn is_media(path: &str) -> bool {
    MEDIA.contains(&extension(path).as_str())
}

/// The delimiter of a table file.
#[must_use]
pub fn table_delimiter(path: &str) -> Option<char> {
    match extension(path).as_str() {
        "csv" => Some(','),
        "tsv" => Some('\t'),
        _ => None,
    }
}

fn is_markdown(path: &str) -> bool {
    matches!(extension(path).as_str(), "md" | "markdown")
}

/// Splits delimited text, honoring quoted fields, up to the preview limits.
#[must_use]
pub fn parse_table(text: &str, delimiter: char) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell) = (Vec::new(), Vec::new(), String::new());
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            _ if quoted => cell.push(c),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut cell));
                row.truncate(CSV_COLUMNS);
                rows.push(std::mem::take(&mut row));
                if rows.len() >= CSV_ROWS {
                    return rows;
                }
            }
            c if c == delimiter => row.push(std::mem::take(&mut cell)),
            c => cell.push(c),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        row.truncate(CSV_COLUMNS);
        rows.push(row);
    }
    rows
}

/// Draws a table preview with the first row as its header.
pub fn show_table(ui: &mut egui::Ui, p: &UiPalette, text: &str, delimiter: char) {
    let rows = parse_table(text, delimiter);
    ScrollArea::both()
        .id_salt("table-preview")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Grid::new("table-preview-grid")
                .striped(true)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    for (index, row) in rows.iter().enumerate() {
                        for cell in row {
                            let text = RichText::new(cell).monospace().size(12.0);
                            ui.label(if index == 0 {
                                text.strong().color(p.acc32())
                            } else {
                                text.color(p.fg32())
                            });
                        }
                        ui.end_row();
                    }
                });
        });
}

/// External tools a file or folder can be opened with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Neovim,
    VsCode,
    OpenCode,
}

impl Tool {
    pub const ALL: [Self; 3] = [Self::Neovim, Self::VsCode, Self::OpenCode];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Neovim => "Neovim",
            Self::VsCode => "VS Code",
            Self::OpenCode => "OpenCode",
        }
    }

    /// The shell command for `quoted`, an already quoted path. OpenCode works on a folder,
    /// so it is started in the file's directory without an argument.
    #[must_use]
    pub fn command(self, quoted: &str) -> String {
        match self {
            Self::Neovim => format!("nvim -- {quoted}"),
            Self::VsCode => format!("code -- {quoted}"),
            Self::OpenCode => "opencode".to_string(),
        }
    }

    /// The tool a foreground process name belongs to.
    #[must_use]
    pub fn from_process(name: &str) -> Option<Self> {
        match name {
            "nvim" => Some(Self::Neovim),
            "code" => Some(Self::VsCode),
            "opencode" => Some(Self::OpenCode),
            _ => None,
        }
    }

    pub fn logo(self, atlas: &IconAtlas) -> &egui::TextureHandle {
        match self {
            Self::Neovim => &atlas.neovim,
            Self::VsCode => &atlas.vscode,
            Self::OpenCode => &atlas.opencode,
        }
    }
}

/// Logo buttons for every tool. Returns the clicked one.
pub fn open_with_buttons(ui: &mut egui::Ui, atlas: &IconAtlas) -> Option<Tool> {
    let mut chosen = None;
    for tool in Tool::ALL {
        if crate::icon_render::show(ui, tool.logo(atlas).id(), 16.0, egui::Color32::WHITE)
            .on_hover_text(format!("Open in {}", tool.label()))
            .clicked()
        {
            chosen = Some(tool);
        }
    }
    chosen
}

/// The editable text of one file.
#[derive(Debug, Default)]
pub struct Buffer {
    pub text: String,
    saved: String,
    crlf: bool,
    /// Why saving is disabled.
    pub read_only: Option<&'static str>,
}

impl Buffer {
    #[must_use]
    pub fn new(file: &FsReadResponse) -> Self {
        let lines = file.content.matches('\n').count();
        // Only a consistently CRLF file is converted; mixed endings are kept as they are.
        let crlf = lines > 0 && file.content.matches("\r\n").count() == lines;
        let text = if crlf {
            file.content.replace("\r\n", "\n")
        } else {
            file.content.clone()
        };
        let read_only = if file.truncated {
            Some("Read-only: the file is larger than 2 MiB")
        } else if file.lossy {
            Some("Read-only: the file is not valid UTF-8")
        } else {
            None
        };
        Self {
            saved: text.clone(),
            text,
            crlf,
            read_only,
        }
    }

    #[must_use]
    pub fn dirty(&self) -> bool {
        self.text != self.saved
    }

    fn on_disk(&self, text: &str) -> String {
        if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_string()
        }
    }
}

enum Pending {
    Idle,
    Loading(Receiver<Result<FsReadResponse, String>>),
    Saving(Receiver<Result<(), String>>, String),
}

/// What the editor panel asks the app to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorAction {
    Close,
    OpenWith(Tool),
}

/// At most this many shells can be queued behind the open file.
const MAX_WAITING: usize = 8;

/// A shell's `$EDITOR` request: the file to open and the file that releases the shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditRequest {
    pub session: String,
    pub path: String,
    pub done_marker: String,
}

/// Requests that arrived while the editor was busy, oldest first.
#[derive(Debug, Default)]
pub struct EditQueue(std::collections::VecDeque<EditRequest>);

impl EditQueue {
    /// Returns false when the queue is full.
    pub fn push(&mut self, request: EditRequest) -> bool {
        let room = self.0.len() < MAX_WAITING;
        if room {
            self.0.push_back(request);
        }
        room
    }

    /// The oldest request, left in place.
    pub fn front(&self) -> Option<&EditRequest> {
        self.0.front()
    }

    /// The next request, once the editor can be replaced.
    pub fn next(&mut self, busy: bool) -> Option<EditRequest> {
        if busy { None } else { self.0.pop_front() }
    }

    /// Empties the queue, to release every shell when the app quits.
    pub fn drain(&mut self) -> impl Iterator<Item = EditRequest> + '_ {
        self.0.drain(..)
    }
}

pub struct Editor {
    pub session: String,
    pub path: String,
    pub buffer: Buffer,
    preview: bool,
    pending: Pending,
    status: Option<(String, bool)>,
    confirm_close: bool,
    /// Set when a shell's `$EDITOR` is waiting: the file to create on close.
    pub done_marker: Option<String>,
}

impl Editor {
    /// Starts loading `path` from the session's gateway.
    #[must_use]
    pub fn open(
        rt: &Runtime,
        rest: RestClient,
        ctx: egui::Context,
        session: String,
        path: String,
    ) -> Self {
        let (tx, rx) = channel();
        let (sid, file) = (session.clone(), path.clone());
        rt.spawn(async move {
            let result = rest.fs_read(&sid, &file).await.map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        Self::with_pending(session, path, Pending::Loading(rx))
    }

    /// An editor over content already in hand.
    #[must_use]
    pub fn from_file(session: String, file: &FsReadResponse) -> Self {
        let mut editor = Self::with_pending(session, file.path.clone(), Pending::Idle);
        editor.buffer = Buffer::new(file);
        editor
    }

    fn with_pending(session: String, path: String, pending: Pending) -> Self {
        Self {
            session,
            path,
            buffer: Buffer::default(),
            preview: false,
            pending,
            status: None,
            confirm_close: false,
            done_marker: None,
        }
    }

    /// Whether opening another file now would lose text or cut a waiting shell loose.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.buffer.dirty() || self.done_marker.is_some()
    }

    /// Polls load progress for a shell `$EDITOR` request and returns the error if loading failed
    /// so the caller can release the blocked shell instead of leaving it hung.
    pub fn poll_waiting_load_abort(&mut self) -> Option<String> {
        self.poll();
        if self.done_marker.is_some() && self.buffer.read_only == Some("Not loaded") {
            return self
                .status
                .as_ref()
                .map(|(msg, _)| msg.clone())
                .or_else(|| Some("file could not be loaded".to_string()));
        }
        None
    }

    /// Applies finished loads and saves.
    fn poll(&mut self) {
        match std::mem::replace(&mut self.pending, Pending::Idle) {
            Pending::Idle => {}
            Pending::Loading(rx) => match rx.try_recv() {
                Ok(Ok(file)) => {
                    self.path.clone_from(&file.path);
                    self.buffer = Buffer::new(&file);
                }
                Ok(Err(e)) => {
                    self.buffer.read_only = Some("Not loaded");
                    self.status = Some((e, false));
                }
                Err(TryRecvError::Empty) => self.pending = Pending::Loading(rx),
                Err(TryRecvError::Disconnected) => {}
            },
            Pending::Saving(rx, sent) => match rx.try_recv() {
                Ok(Ok(())) => {
                    self.buffer.saved = sent;
                    self.confirm_close = false;
                    self.status = Some(("Saved".into(), true));
                }
                Ok(Err(e)) => self.status = Some((format!("Not saved: {e}"), false)),
                Err(TryRecvError::Empty) => self.pending = Pending::Saving(rx, sent),
                Err(TryRecvError::Disconnected) => {}
            },
        }
    }

    fn save(&mut self, rt: &Runtime, rest: RestClient, ctx: egui::Context) {
        if self.buffer.read_only.is_some() || !matches!(self.pending, Pending::Idle) {
            return;
        }
        self.confirm_close = false;
        let sent = self.buffer.text.clone();
        let content = self.buffer.on_disk(&sent);
        let expected = self.buffer.on_disk(&self.buffer.saved);
        let (session, path) = (self.session.clone(), self.path.clone());
        let (tx, rx) = channel();
        rt.spawn(async move {
            let result = rest
                .fs_write(&session, &path, &content, Some(&expected))
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.status = Some(("Saving…".into(), true));
        self.pending = Pending::Saving(rx, sent);
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        p: &UiPalette,
        atlas: &IconAtlas,
        rt: &Runtime,
        rest: Option<&RestClient>,
    ) -> Option<EditorAction> {
        self.poll();
        let mut action = None;
        let mut save = false;
        let dirty = self.buffer.dirty();
        let table = table_delimiter(&self.path);
        let markdown = is_markdown(&self.path);

        ui.horizontal_wrapped(|ui| {
            let name = std::path::Path::new(&self.path)
                .file_name()
                .map_or_else(|| self.path.clone(), |n| n.to_string_lossy().into_owned());
            let mark = if dirty { " ●" } else { "" };
            ui.label(
                RichText::new(format!("{name}{mark}"))
                    .font(crate::theme_sync::font_bold(14.0))
                    .color(p.fg32()),
            )
            .on_hover_text(&self.path);
            if table.is_some() || markdown {
                ui.selectable_value(&mut self.preview, false, "Edit");
                ui.selectable_value(&mut self.preview, true, "Preview");
            }
            let can_save = dirty && self.buffer.read_only.is_none();
            save = ui
                .add_enabled(can_save, egui::Button::new("Save"))
                .on_hover_text("Ctrl+S")
                .clicked();
            if let Some(tool) = open_with_buttons(ui, atlas) {
                action = Some(EditorAction::OpenWith(tool));
            }
            if self.confirm_close {
                ui.label(RichText::new("Unsaved changes").color(p.warn32()));
                if ui.button("Discard").clicked() {
                    action = Some(EditorAction::Close);
                }
                if ui.button("Keep editing").clicked() {
                    self.confirm_close = false;
                }
            } else if ui.button("Close").clicked() {
                if dirty {
                    self.confirm_close = true;
                } else {
                    action = Some(EditorAction::Close);
                }
            }
        });
        if let Some(reason) = self.buffer.read_only {
            ui.label(RichText::new(reason).size(11.5).color(p.warn32()));
        }
        if let Some((message, ok)) = &self.status {
            let color = if *ok { p.mute32() } else { p.delbar32() };
            ui.label(RichText::new(message).size(11.5).color(color));
        }
        if self.done_marker.is_some() {
            ui.label(
                RichText::new("A shell is waiting: save, then close to continue it.")
                    .size(11.5)
                    .color(p.mute32()),
            );
        }
        ui.separator();

        if matches!(self.pending, Pending::Loading(_)) {
            ui.label(RichText::new("Loading…").color(p.mute32()));
        } else if self.preview && markdown {
            ScrollArea::vertical()
                .id_salt("editor-markdown")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let url = crate::markdown::show_markdown_with_images(
                        ui,
                        &self.buffer.text,
                        p,
                        &self.path,
                        None,
                        &mut |_, _| {},
                    );
                    if let Some(url) = url {
                        let _ = crate::host_control::open_url_in_default_browser(&url);
                    }
                });
        } else if let Some(delimiter) = table.filter(|_| self.preview) {
            show_table(ui, p, &self.buffer.text, delimiter);
        } else {
            let typed_save =
                ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
            save |= typed_save && self.buffer.dirty();
            self.show_text(ui, p);
        }

        if save && let Some(rest) = rest {
            self.save(rt, rest.clone(), ui.ctx().clone());
        }
        action
    }

    fn show_text(&mut self, ui: &mut egui::Ui, p: &UiPalette) {
        let font = FontId::monospace(12.5);
        let highlight = self.buffer.text.len() <= HIGHLIGHT_LIMIT;
        let numbers: String = (1..=self.buffer.text.split('\n').count())
            .map(|n| format!("{n}\n"))
            .collect();
        let mut layouter = |ui: &egui::Ui, text: &str, _wrap: f32| {
            let mut job = LayoutJob::default();
            if highlight {
                for line in text.split_inclusive('\n') {
                    let styled = highlight_code_job(line, &font, p);
                    for section in &styled.sections {
                        job.append(
                            &styled.text[section.byte_range.clone()],
                            section.leading_space,
                            section.format.clone(),
                        );
                    }
                }
            }
            // The layout must cover exactly the edited text, or the cursor drifts.
            if job.text != text {
                job = LayoutJob::simple(text.to_string(), font.clone(), p.fg32(), f32::INFINITY);
            }
            job.wrap.max_width = f32::INFINITY;
            ui.fonts(|f| f.layout_job(job))
        };
        ScrollArea::both()
            .id_salt(("editor-text", &self.path))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    // `TextEdit` insets its text by 2px; the numbers must match.
                    ui.vertical(|ui| {
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(numbers).font(font.clone()).color(p.mute32()),
                            )
                            .extend(),
                        );
                    });
                    let editable = self.buffer.read_only.is_none();
                    ui.add(
                        TextEdit::multiline(&mut self.buffer.text)
                            .code_editor()
                            .frame(false)
                            .interactive(editable)
                            .desired_width(f32::INFINITY)
                            .layouter(&mut layouter),
                    );
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(content: &str) -> FsReadResponse {
        FsReadResponse {
            path: "/w/a.txt".into(),
            name: "a.txt".into(),
            content: content.into(),
            truncated: false,
            lossy: false,
        }
    }

    #[test]
    fn line_endings_survive_an_edit() {
        let mut crlf = Buffer::new(&file("a\r\nb\r\n"));
        assert_eq!(crlf.text, "a\nb\n");
        assert!(!crlf.dirty());
        crlf.text.push_str("c\n");
        assert_eq!(crlf.on_disk(&crlf.text), "a\r\nb\r\nc\r\n");
        let mixed = Buffer::new(&file("a\r\nb\n"));
        assert_eq!(mixed.on_disk(&mixed.text), "a\r\nb\n");
    }

    #[test]
    fn partial_or_binary_content_cannot_be_saved() {
        let mut cut = file("a");
        cut.truncated = true;
        assert!(Buffer::new(&cut).read_only.is_some());
        let mut lossy = file("a");
        lossy.lossy = true;
        assert!(Buffer::new(&lossy).read_only.is_some());
    }

    #[test]
    fn tables_keep_quoted_delimiters_and_newlines() {
        let rows = parse_table("a,b\r\n\"x,\"\"y\"\"\",\"1\n2\"\n3,", ',');
        assert_eq!(rows[1], ["x,\"y\"", "1\n2"]);
        assert_eq!(rows[2], ["3", ""]);
        assert_eq!(table_delimiter("A.TSV"), Some('\t'));
        assert!(is_media("clip.MP4") && !is_media("a.rs"));
    }

    #[test]
    fn tool_commands_end_option_parsing_before_the_path() {
        assert_eq!(Tool::Neovim.command("'-x'"), "nvim -- '-x'");
        assert_eq!(Tool::VsCode.command("'a b'"), "code -- 'a b'");
        assert_eq!(Tool::OpenCode.command("'a'"), "opencode");
        assert_eq!(Tool::from_process("nvim"), Some(Tool::Neovim));
    }

    #[test]
    fn a_waiting_shell_or_unsaved_text_keeps_the_editor() {
        let mut editor = Editor::from_file("s".into(), &file("a"));
        assert!(!editor.is_busy());
        editor.done_marker = Some("/w/a.done".into());
        assert!(editor.is_busy());
        editor.done_marker = None;
        editor.buffer.text.push('b');
        assert!(editor.is_busy());
    }

    #[test]
    fn requests_wait_their_turn_in_order() {
        let request = |path: &str| EditRequest {
            session: "s".into(),
            path: path.into(),
            done_marker: format!("{path}.done"),
        };
        let mut queue = EditQueue::default();
        assert!(queue.push(request("a")) && queue.push(request("b")));
        assert_eq!(queue.next(true), None);
        assert_eq!(queue.next(false), Some(request("a")));
        assert_eq!(queue.next(false), Some(request("b")));
        for i in 0..MAX_WAITING {
            assert!(queue.push(request(&i.to_string())));
        }
        assert!(!queue.push(request("overflow")));
    }

    #[test]
    fn waiting_editor_aborts_on_load_error_while_manual_open_stays_open() {
        let (tx, rx) = channel();
        let mut waiting =
            Editor::with_pending("s".into(), "/tmp/crontab.1".into(), Pending::Loading(rx));
        waiting.done_marker = Some("/tmp/crontab.1.oxidite-done-1".into());
        tx.send(Err("HTTP 403".into())).unwrap();
        assert_eq!(waiting.poll_waiting_load_abort(), Some("HTTP 403".into()));

        let (tx2, rx2) = channel();
        let mut manual =
            Editor::with_pending("s".into(), "/tmp/crontab.1".into(), Pending::Loading(rx2));
        tx2.send(Err("HTTP 403".into())).unwrap();
        assert_eq!(manual.poll_waiting_load_abort(), None);
        assert_eq!(manual.buffer.read_only, Some("Not loaded"));
    }
}
