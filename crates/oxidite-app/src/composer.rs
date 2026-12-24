//! Optional bottom command composer with history and server-backed Tab completion.

use crate::git_dock::push_history;
use crate::theme_sync::to_color32;
use eframe::egui::{self, CornerRadius, Frame, Key, Margin, RichText, Stroke, TextEdit};
use oxidite_client::{CompleteResponse, CompletionItem, RestClient};
use oxidite_theme::ThemeTokens;
use std::collections::VecDeque;
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

pub enum ComposerEvent {
    CompletionsLoaded {
        seq: u64,
        res: Result<CompleteResponse, String>,
    },
}

#[derive(Default)]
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

    /// Renders the bottom composer bar; returns `Some(bytes_to_send)` when user hits Enter.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &ThemeTokens,
        session_id: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<ComposerEvent>,
        ctx: &egui::Context,
    ) -> Option<Vec<u8>> {
        if !self.visible {
            return None;
        }

        let mut submitted = None;
        let bg = to_color32(tokens.background_secondary);
        let border = to_color32(tokens.border_default);
        let accent = to_color32(tokens.accent_primary);
        let fg_muted = to_color32(tokens.foreground_secondary);

        if !self.completions.is_empty() {
            Frame::new()
                .fill(to_color32(tokens.background_elevated))
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    let mut pick = None;
                    ui.horizontal_wrapped(|ui| {
                        for (i, item) in self.completions.iter().take(8).enumerate() {
                            let active = i == self.selected_idx;
                            if ui
                                .selectable_label(
                                    active,
                                    RichText::new(format!("{} ({})", item.display, item.kind))
                                        .monospace()
                                        .size(11.5),
                                )
                                .clicked()
                            {
                                pick = Some(i);
                            }
                        }
                    });
                    if let Some(i) = pick {
                        self.apply_completion(i);
                    }
                });
        }

        Frame::new()
            .fill(bg)
            .stroke(Stroke::new(1.0_f32, border))
            .inner_margin(Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let resp = ui.add(
                        TextEdit::multiline(&mut self.buffer)
                            .desired_rows(1)
                            .desired_width((ui.available_width() - 90.0).max(160.0))
                            .hint_text(
                                "Type a command (Enter run, Shift+Enter newline, Tab complete)",
                            ),
                    );

                    if resp.has_focus() {
                        let (enter, shift, tab, up, down) = ui.input(|i| {
                            (
                                i.key_pressed(Key::Enter),
                                i.modifiers.shift,
                                i.key_pressed(Key::Tab),
                                i.key_pressed(Key::ArrowUp),
                                i.key_pressed(Key::ArrowDown),
                            )
                        });
                        if enter && !shift {
                            // Trim trailing newline added by multiline TextEdit on Enter.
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
                            submitted = Some(payload);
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
                                    let _ =
                                        tx_c.send(ComposerEvent::CompletionsLoaded { seq, res });
                                    ctx_c.request_repaint();
                                });
                            }
                        } else if up && !self.history.is_empty() {
                            let next = match self.history_cursor {
                                None => self.history.len() - 1,
                                Some(idx) => idx.saturating_sub(1),
                            };
                            self.history_cursor = Some(next);
                            if let Some(h) = self.history.get(next) {
                                self.buffer = h.clone();
                            }
                        } else if down && let Some(idx) = self.history_cursor {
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

                    if ui.button(RichText::new("Run").color(accent)).clicked() {
                        let cmd = self.buffer.trim_end_matches(['\r', '\n']).to_string();
                        push_history(&mut self.history, &cmd);
                        self.history_cursor = None;
                        self.buffer.clear();
                        self.completions.clear();
                        let mut payload = cmd.replace('\n', "\r").into_bytes();
                        payload.push(b'\r');
                        submitted = Some(payload);
                    }
                    if ui.button(RichText::new("Hide").color(fg_muted)).clicked() {
                        self.visible = false;
                        self.completions.clear();
                    }
                });
            });

        submitted
    }
}
