//! Optional bottom command composer matching `web/src/composer.ts` and `.composer` in CSS:
//! context chips (folder, branch, changes), flat prompt with inline ghost, Tab completion menu,
//! and monospace keyboard hint.

use crate::git_dock::push_history;
use crate::icons::{self, IconName};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Color32, CornerRadius, Frame, Key, Margin, Pos2, Rect, RichText, Sense, Stroke, TextEdit,
    Vec2,
};
use oxidite_client::{CompleteResponse, CompletionItem, RestClient};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

const MAX_FREQ_ENTRIES: usize = 1000;
const LIVE_DEBOUNCE_MS: u64 = 90;

const COMMON_VERBS: &[&str] = &[
    "cd", "ls", "git", "cat", "grep", "rg", "find", "cargo", "python", "bun", "npm", "npx", "node",
    "claude", "codex", "agy", "devin", "ssh", "docker", "gh", "curl", "clear", "cls", "mkdir",
    "rm", "cp", "mv", "touch", "pwd", "exit",
];

pub enum ComposerEvent {
    CompletionsLoaded {
        seq: u64,
        res: Result<CompleteResponse, String>,
    },
}

#[derive(Debug, Default, Clone)]
pub struct ComposerContext {
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub files: usize,
    pub add: u32,
    pub del: u32,
}

#[derive(Debug, Default)]
pub struct ComposerOutput {
    pub send: Option<Vec<u8>>,
    pub submitted_cmd: Option<String>,
    pub open_changes: bool,
    pub has_focus: bool,
    pub changed: bool,
}

pub struct ComposerState {
    pub visible: bool,
    pub buffer: String,
    pub history: VecDeque<String>,
    pub history_cursor: Option<usize>,
    pub freq: HashMap<String, u32>,
    pub completions: Vec<CompletionItem>,
    pub replace_start: usize,
    pub replace_end: usize,
    pub selected_idx: usize,
    pub req_seq: u64,
    pub last_height: f32,
    pub last_typed_at: Option<Instant>,
    pub pending_live: bool,
    pub last_live_query: String,
    pub request_focus: bool,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self {
            visible: true,
            buffer: String::new(),
            history: VecDeque::new(),
            history_cursor: None,
            freq: HashMap::new(),
            completions: Vec::new(),
            replace_start: 0,
            replace_end: 0,
            selected_idx: 0,
            req_seq: 0,
            last_height: 82.0,
            last_typed_at: None,
            pending_live: false,
            last_live_query: String::new(),
            request_focus: true,
        }
    }
}

impl ComposerState {
    #[must_use]
    pub fn editor_id(pane_id: u64) -> egui::Id {
        egui::Id::new(("oxidite-composer-editor", pane_id))
    }
    /// Increments frequency counts for submitted command, verb, first two-word pair, and tokens.
    pub fn record_frequency(&mut self, cmd: &str) {
        let trimmed = cmd.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut keys: Vec<String> = vec![trimmed.to_ascii_lowercase()];
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if let Some(&first) = parts.first() {
            keys.push(first.to_ascii_lowercase());
            if let Some(&second) = parts.get(1)
                && !second.starts_with('-')
            {
                let bare2 = second
                    .trim_matches(|c| c == '\'' || c == '"')
                    .trim_end_matches(['/', '\\'])
                    .to_ascii_lowercase();
                if !bare2.is_empty() {
                    keys.push(format!("{} {bare2}", first.to_ascii_lowercase()));
                }
            }
        }
        for tok in parts.iter().skip(1) {
            if tok.starts_with('-') {
                continue;
            }
            let bare = tok
                .trim_matches(|c| c == '\'' || c == '"')
                .trim_end_matches(['/', '\\'])
                .to_ascii_lowercase();
            if !bare.is_empty() {
                keys.push(bare);
            }
        }
        for (i, k) in keys.into_iter().enumerate() {
            let weight = if i == 0 { 2 } else { 1 };
            let entry = self.freq.entry(k).or_insert(0);
            *entry = entry.saturating_add(weight);
        }
        while self.freq.len() > MAX_FREQ_ENTRIES {
            if let Some(victim) = self
                .freq
                .iter()
                .min_by_key(|(_, v)| *v)
                .map(|(k, _)| k.clone())
            {
                self.freq.remove(&victim);
            } else {
                break;
            }
        }
    }

    fn freq_score(&self, value: &str, prev_line_prefix: &str, typed: &str) -> (u32, u8) {
        let bare = value
            .trim_matches(|c| c == '\'' || c == '"')
            .trim_end_matches(['/', '\\']);
        let v_key = value.to_ascii_lowercase();
        let b_key = bare.to_ascii_lowercase();
        let prev_first = prev_line_prefix
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let combo = if prev_first.is_empty() {
            String::new()
        } else {
            format!("{prev_first} {b_key}")
        };
        let score = self
            .freq
            .get(&combo)
            .copied()
            .unwrap_or(0)
            .saturating_mul(4)
            + self
                .freq
                .get(&v_key)
                .copied()
                .unwrap_or(0)
                .saturating_mul(2)
            + self
                .freq
                .get(&b_key)
                .copied()
                .unwrap_or(0)
                .saturating_mul(2);
        let exact = u8::from(!typed.is_empty() && b_key.starts_with(&typed.to_ascii_lowercase()));
        (score, exact)
    }

    fn rank_candidates(
        &self,
        mut candidates: Vec<CompletionItem>,
        replace_start: usize,
        replace_end: usize,
    ) -> Vec<CompletionItem> {
        let chars: Vec<char> = self.buffer.chars().collect();
        let start = replace_start.min(chars.len());
        let end = replace_end.clamp(start, chars.len());
        let prev_prefix: String = chars[..start].iter().collect();
        let typed: String = chars[start..end].iter().collect();

        if start == 0 && !typed.is_empty() && !typed.contains(['/', '\\']) {
            let typed_lc = typed.to_ascii_lowercase();
            let mut seen: HashSet<String> = candidates
                .iter()
                .map(|c| c.value.to_ascii_lowercase())
                .collect();
            for h in self.history.iter().rev() {
                if candidates.len() >= 12 {
                    break;
                }
                let h_lc = h.to_ascii_lowercase();
                if h_lc.starts_with(&typed_lc) && h != &typed && seen.insert(h_lc) {
                    candidates.push(CompletionItem {
                        value: h.clone(),
                        display: h.clone(),
                        kind: "hist".into(),
                    });
                }
            }
        }

        let mut scored: Vec<(usize, (u32, u8, u8), CompletionItem)> = candidates
            .into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let (fs, exact) = self.freq_score(&item.value, &prev_prefix, &typed);
                let hist_bump = u8::from(item.kind == "hist");
                (idx, (fs, hist_bump, exact), item)
            })
            .collect();
        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        scored.into_iter().map(|(_, _, item)| item).collect()
    }

    fn seed_local_candidates(&mut self) {
        if self.buffer.is_empty() || self.buffer.contains('\n') {
            self.completions.clear();
            return;
        }
        let chars: Vec<char> = self.buffer.chars().collect();
        let last_ws = chars
            .iter()
            .rposition(|c| c.is_whitespace())
            .map_or(0, |i| i + 1);
        if last_ws > 0 || self.buffer.contains(['/', '\\', '.']) {
            return;
        }
        let typed = &self.buffer;
        let typed_lc = typed.to_ascii_lowercase();
        let mut seen: HashSet<String> = HashSet::new();
        let mut items: Vec<CompletionItem> = Vec::new();
        for h in self.history.iter().rev() {
            let h_lc = h.to_ascii_lowercase();
            if h_lc.starts_with(&typed_lc) && seen.insert(h_lc) {
                items.push(CompletionItem {
                    value: h.clone(),
                    display: h.clone(),
                    kind: "hist".into(),
                });
            }
        }
        for &v in COMMON_VERBS {
            let v_lc = v.to_ascii_lowercase();
            if v_lc.starts_with(&typed_lc) && seen.insert(v_lc) {
                items.push(CompletionItem {
                    value: v.to_string(),
                    display: v.to_string(),
                    kind: "cmd".into(),
                });
            }
        }
        if !items.is_empty() {
            self.replace_start = 0;
            self.replace_end = chars.len();
            self.completions = self.rank_candidates(items, 0, chars.len());
            self.selected_idx = 0;
        }
    }

    pub fn apply_event(&mut self, ev: ComposerEvent) {
        let ComposerEvent::CompletionsLoaded { seq, res } = ev;
        if seq != self.req_seq || self.buffer.is_empty() || self.buffer.contains('\n') {
            return;
        }
        if let Ok(resp) = res {
            self.replace_start = resp.replace_start;
            self.replace_end = resp.replace_end;
            self.completions =
                self.rank_candidates(resp.candidates, resp.replace_start, resp.replace_end);
            self.selected_idx = 0;
        }
    }

    pub fn apply_completion(&mut self, idx: usize) -> Option<String> {
        let val = self.completions.get(idx)?.value.clone();
        self.replace_active_span(&val);
        self.completions.clear();
        Some(val)
    }

    fn replace_active_span(&mut self, replacement: &str) {
        let chars: Vec<char> = self.buffer.chars().collect();
        let start = self.replace_start.min(chars.len());
        let end = self.replace_end.clamp(start, chars.len());
        let prefix: String = chars[..start].iter().collect();
        let suffix: String = chars[end..].iter().collect();
        self.buffer = format!("{prefix}{replacement}{suffix}");
        self.replace_end = start + replacement.chars().count();
    }

    fn active_typed_len(&self) -> usize {
        let total = self.buffer.chars().count();
        let start = self.replace_start.min(total);
        let end = self.replace_end.clamp(start, total);
        end.saturating_sub(start)
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_complete(
        &mut self,
        cursor_chars: usize,
        session_id: Option<&str>,
        rest: Option<&RestClient>,
        rt: &Runtime,
        tx: &std_mpsc::Sender<ComposerEvent>,
        ctx: &egui::Context,
    ) {
        let (Some(sid), Some(r)) = (session_id, rest) else {
            return;
        };
        self.req_seq += 1;
        let seq = self.req_seq;
        let line = self.buffer.clone();
        self.last_live_query = line.clone();
        self.pending_live = false;
        let r_c = r.clone();
        let s_c = sid.to_string();
        let tx_c = tx.clone();
        let ctx_c = ctx.clone();
        rt.spawn(async move {
            let res = r_c
                .complete(&s_c, &line, cursor_chars)
                .await
                .map_err(|e| e.to_string());
            let _ = tx_c.send(ComposerEvent::CompletionsLoaded { seq, res });
            ctx_c.request_repaint();
        });
    }

    /// Suggests inline ghost text from command history or current completion candidate.
    #[must_use]
    pub fn ghost_text(&self) -> Option<String> {
        if self.buffer.is_empty() || self.buffer.contains('\n') {
            return None;
        }
        let lower = self.buffer.to_ascii_lowercase();
        if let Some(cand) = self.completions.get(self.selected_idx) {
            let chars: Vec<char> = self.buffer.chars().collect();
            let start = self.replace_start.min(chars.len());
            let end = self.replace_end.clamp(start, chars.len());
            if end == chars.len() {
                let typed: String = chars[start..end].iter().collect();
                if cand
                    .value
                    .to_ascii_lowercase()
                    .starts_with(&typed.to_ascii_lowercase())
                    && cand.value.len() > typed.len()
                {
                    let suffix = &cand.value[typed.len()..];
                    return Some(suffix.to_string());
                }
            }
        }
        self.history.iter().rev().find_map(|h| {
            if h.len() > self.buffer.len() && h.to_ascii_lowercase().starts_with(&lower) {
                Some(h[self.buffer.len()..].to_string())
            } else {
                None
            }
        })
    }

    /// Renders `.composer` with chips, borderless prompt, completion menu, and hint line.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: u64,
        palette: &UiPalette,
        context: &ComposerContext,
        session_id: Option<&str>,
        session_healthy: bool,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<ComposerEvent>,
        ctx: &egui::Context,
    ) -> ComposerOutput {
        let mut out = ComposerOutput::default();
        if !self.visible {
            return out;
        }

        // Top 1px border + pitch-black stage-matched surface (`palette.bg32()`)
        let frame_resp = Frame::new()
            .fill(palette.bg32())
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;

                    // .chips row (folder | branch | N files +add -del)
                    if context.folder.is_some() || context.branch.is_some() || context.files > 0 {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some(ref folder) = context.folder {
                                draw_chip(ui, palette, IconName::Folder, folder, false, false);
                            }
                            if let Some(ref branch) = context.branch {
                                draw_chip(ui, palette, IconName::Branch, branch, true, false);
                            }
                            if (context.branch.is_some() || context.files > 0)
                                && draw_changes_chip(
                                    ui,
                                    palette,
                                    context.files,
                                    context.add,
                                    context.del,
                                )
                                .clicked()
                            {
                                out.open_changes = true;
                            }
                        });
                    }

                    // Flat pitch-black prompt editor (no left accent bar)
                    ui.horizontal(|ui| {
                        let ed_id = Self::editor_id(pane_id);
                        if std::mem::take(&mut self.request_focus) {
                            ctx.memory_mut(|m| m.request_focus(ed_id));
                        }
                        let was_focused = ctx.memory(|m| m.focused() == Some(ed_id));
                        if was_focused {
                            ctx.memory_mut(|m| {
                                m.set_focus_lock_filter(
                                    ed_id,
                                    egui::EventFilter {
                                        tab: true,
                                        vertical_arrows: true,
                                        horizontal_arrows: false,
                                        escape: true,
                                    },
                                );
                            });
                        }
                        let mut cursor_chars = self.buffer.chars().count();
                        let mut cursor_at_end = true;
                        if let Some(st) = TextEdit::load_state(ctx, ed_id)
                            && let Some(r) = st.cursor.char_range()
                        {
                            cursor_chars = r.primary.index.min(cursor_chars);
                            cursor_at_end = cursor_chars == self.buffer.chars().count()
                                && r.primary.index == r.secondary.index;
                        }

                        // Pre-consume control keys BEFORE TextEdit so Enter never flickers '\n',
                        // Tab never inserts '\t' or drops focus, and Up/Down navigate smoothly.
                        let mut enter_run = false;
                        let mut tab_pressed = false;
                        let mut tab_shift = false;
                        let mut esc_pressed = false;
                        let mut right_accept_pressed = false;
                        let mut up_pressed = false;
                        let mut down_pressed = false;
                        if was_focused {
                            let can_accept_ghost = cursor_at_end
                                && !self.buffer.is_empty()
                                && self.completions.is_empty()
                                && self.ghost_text().is_some();
                            let single_line = !self.buffer.contains('\n');
                            ui.input_mut(|i| {
                                let shift = i.modifiers.shift;
                                if !shift
                                    && !i.modifiers.ctrl
                                    && !i.modifiers.alt
                                    && i.consume_key(egui::Modifiers::NONE, Key::Enter)
                                {
                                    enter_run = true;
                                }
                                if i.consume_key(egui::Modifiers::NONE, Key::Tab) {
                                    tab_pressed = true;
                                } else if i.consume_key(egui::Modifiers::SHIFT, Key::Tab) {
                                    tab_pressed = true;
                                    tab_shift = true;
                                }
                                if i.consume_key(egui::Modifiers::NONE, Key::Escape) {
                                    esc_pressed = true;
                                }
                                if (!self.completions.is_empty() || single_line)
                                    && i.consume_key(egui::Modifiers::NONE, Key::ArrowUp)
                                {
                                    up_pressed = true;
                                }
                                if (!self.completions.is_empty() || single_line)
                                    && i.consume_key(egui::Modifiers::NONE, Key::ArrowDown)
                                {
                                    down_pressed = true;
                                }
                                if can_accept_ghost
                                    && i.consume_key(egui::Modifiers::NONE, Key::ArrowRight)
                                {
                                    right_accept_pressed = true;
                                }
                            });
                        }

                        let ed_w = ui.available_width().max(120.0);
                        let hint = if session_healthy {
                            "Run a command"
                        } else {
                            "Reconnecting session..."
                        };
                        let resp = ui.add_sized(
                            Vec2::new(ed_w, 22.0),
                            TextEdit::multiline(&mut self.buffer)
                                .id(ed_id)
                                .desired_rows(1)
                                .hint_text(hint)
                                .frame(false)
                                .lock_focus(true)
                                .font(egui::TextStyle::Monospace),
                        );
                        out.changed = resp.changed();
                        if resp.changed() {
                            self.history_cursor = None;
                            if self.buffer.is_empty() || self.buffer.contains('\n') {
                                self.completions.clear();
                                self.pending_live = false;
                                self.last_typed_at = None;
                            } else {
                                if self.completions.is_empty() {
                                    self.seed_local_candidates();
                                }
                                self.pending_live = true;
                                self.last_typed_at = Some(Instant::now());
                            }
                            cursor_chars = TextEdit::load_state(ctx, ed_id)
                                .and_then(|s| s.cursor.char_range().map(|r| r.primary.index))
                                .unwrap_or_else(|| self.buffer.chars().count())
                                .min(self.buffer.chars().count());
                        }
                        if let Some(ghost_suffix) = self.ghost_text() {
                            let galley = ui.painter().layout_no_wrap(
                                self.buffer.clone(),
                                egui::FontId::monospace(13.0),
                                palette.fg32(),
                            );
                            let gx = resp.rect.left() + galley.size().x + 2.0;
                            if gx + 12.0 < resp.rect.right() {
                                ui.painter().text(
                                    Pos2::new(gx, resp.rect.top() + 3.0),
                                    egui::Align2::LEFT_TOP,
                                    ghost_suffix,
                                    egui::FontId::monospace(13.0),
                                    egui::Color32::from_rgba_unmultiplied(
                                        palette.mute.r,
                                        palette.mute.g,
                                        palette.mute.b,
                                        140,
                                    ),
                                );
                            }
                        }

                        if resp.has_focus() || was_focused {
                            out.has_focus = resp.has_focus();
                            if esc_pressed {
                                if !self.completions.is_empty() {
                                    self.completions.clear();
                                    self.pending_live = false;
                                } else {
                                    resp.surrender_focus();
                                    out.has_focus = false;
                                }
                            } else if enter_run {
                                while self.buffer.ends_with('\n') || self.buffer.ends_with('\r') {
                                    self.buffer.pop();
                                }
                                let cmd = self.buffer.clone();
                                if !cmd.trim().is_empty() {
                                    self.record_frequency(&cmd);
                                    push_history(&mut self.history, &cmd);
                                }
                                self.history_cursor = None;
                                self.buffer.clear();
                                self.completions.clear();
                                self.pending_live = false;
                                self.last_live_query.clear();
                                sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                let mut payload = cmd.replace('\n', "\r").into_bytes();
                                payload.push(b'\r');
                                out.submitted_cmd = (!cmd.trim().is_empty()).then_some(cmd);
                                out.send = Some(payload);
                            } else if right_accept_pressed {
                                if let Some(g) = self.ghost_text() {
                                    self.buffer.push_str(&g);
                                    sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                    self.pending_live = true;
                                    self.last_typed_at = Some(Instant::now());
                                }
                            } else if tab_pressed {
                                if self.completions.is_empty() {
                                    self.dispatch_complete(
                                        cursor_chars,
                                        session_id,
                                        rest,
                                        rt,
                                        tx,
                                        ctx,
                                    );
                                } else if self.completions.len() == 1 {
                                    let applied = self.apply_completion(0);
                                    sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                    if applied.is_some_and(|v| v.ends_with(['/', '\\'])) {
                                        let end_c = self.buffer.chars().count();
                                        self.dispatch_complete(
                                            end_c, session_id, rest, rt, tx, ctx,
                                        );
                                    }
                                } else {
                                    let lcp = longest_common_prefix(&self.completions);
                                    if lcp.chars().count() > self.active_typed_len() {
                                        self.replace_active_span(&lcp);
                                        sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                        let end_c = self.buffer.chars().count();
                                        self.dispatch_complete(
                                            end_c, session_id, rest, rt, tx, ctx,
                                        );
                                    } else {
                                        let idx = if tab_shift {
                                            self.selected_idx.saturating_sub(1)
                                        } else {
                                            self.selected_idx
                                        };
                                        let applied = self.apply_completion(idx);
                                        sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                        if applied.is_some_and(|v| v.ends_with(['/', '\\'])) {
                                            let end_c = self.buffer.chars().count();
                                            self.dispatch_complete(
                                                end_c, session_id, rest, rt, tx, ctx,
                                            );
                                        }
                                    }
                                }
                            } else if up_pressed {
                                if !self.completions.is_empty() {
                                    self.selected_idx = self.selected_idx.saturating_sub(1);
                                } else if !self.history.is_empty() {
                                    let next = match self.history_cursor {
                                        None => self.history.len() - 1,
                                        Some(idx) => idx.saturating_sub(1),
                                    };
                                    self.history_cursor = Some(next);
                                    if let Some(h) = self.history.get(next) {
                                        self.buffer = h.clone();
                                        sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                    }
                                }
                            } else if down_pressed {
                                if !self.completions.is_empty() {
                                    if self.selected_idx + 1 < self.completions.len().min(8) {
                                        self.selected_idx += 1;
                                    }
                                } else if let Some(idx) = self.history_cursor {
                                    if idx + 1 < self.history.len() {
                                        let next = idx + 1;
                                        self.history_cursor = Some(next);
                                        if let Some(h) = self.history.get(next) {
                                            self.buffer = h.clone();
                                            sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                        }
                                    } else {
                                        self.history_cursor = None;
                                        self.buffer.clear();
                                        sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                    }
                                }
                            }
                        }

                        // Live typing completion dispatch (immediate on separator, 90ms debounce otherwise)
                        if self.pending_live
                            && resp.has_focus()
                            && !self.buffer.is_empty()
                            && !self.buffer.contains('\n')
                        {
                            let immediate = self.buffer.ends_with([' ', '/', '\\']);
                            let ready = immediate
                                || self.last_typed_at.is_some_and(|t| {
                                    t.elapsed() >= Duration::from_millis(LIVE_DEBOUNCE_MS)
                                });
                            if ready {
                                self.dispatch_complete(cursor_chars, session_id, rest, rt, tx, ctx);
                            } else {
                                ctx.request_repaint_after(Duration::from_millis(
                                    LIVE_DEBOUNCE_MS + 10,
                                ));
                            }
                        }
                    });

                    // .hint line
                    ui.label(
                        RichText::new("tab autocomplete · enter run · shift+enter new line")
                            .monospace()
                            .size(11.0)
                            .color(egui::Color32::from_rgba_unmultiplied(
                                palette.mute.r,
                                palette.mute.g,
                                palette.mute.b,
                                210,
                            )),
                    );
                });
            })
            .response;

        let r = frame_resp.rect;
        if r.height() >= 48.0 {
            self.last_height = r.height();
        }
        ui.painter().line_segment(
            [Pos2::new(r.left(), r.top()), Pos2::new(r.right(), r.top())],
            Stroke::new(1.0_f32, palette.line32()),
        );

        // Floating autocomplete popup cleanly anchored right ABOVE `.composer`
        if !self.completions.is_empty() {
            let pop_w = (r.width() - 24.0).clamp(220.0, 560.0);
            let rows_n = self.completions.len().min(8) as f32;
            let pop_h = rows_n * 24.0 + 14.0;
            let pop_pos = Pos2::new(r.left() + 12.0, (r.top() - pop_h - 6.0).max(46.0));
            let mut pick = None;
            egui::Area::new(ui.id().with("composer-completions-popup"))
                .order(egui::Order::Foreground)
                .fixed_pos(pop_pos)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(palette.bg2_32())
                        .stroke(Stroke::new(1.0_f32, palette.line32()))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            for (i, item) in self.completions.iter().take(8).enumerate() {
                                let active = i == self.selected_idx;
                                let (ir, iresp) =
                                    ui.allocate_exact_size(Vec2::new(pop_w, 24.0), Sense::click());
                                if active || iresp.hovered() {
                                    ui.painter().rect_filled(
                                        ir,
                                        CornerRadius::same(5),
                                        palette.bg3_32(),
                                    );
                                }
                                let kind_col = match item.kind.as_str() {
                                    "dir" => palette.acc32(),
                                    "branch" => palette.addbar32(),
                                    "cmd" => palette.acc2_32(),
                                    _ => palette.mute32(),
                                };
                                let badge_r = Rect::from_min_size(
                                    Pos2::new(ir.left() + 6.0, ir.top() + 3.0),
                                    Vec2::new(48.0, 18.0),
                                );
                                ui.painter().rect_filled(
                                    badge_r,
                                    CornerRadius::same(4),
                                    palette.bg32(),
                                );
                                ui.painter().rect_stroke(
                                    badge_r,
                                    CornerRadius::same(4),
                                    Stroke::new(1.0_f32, palette.line32()),
                                    egui::StrokeKind::Middle,
                                );
                                ui.painter().text(
                                    badge_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    item.kind.to_ascii_uppercase(),
                                    egui::FontId::monospace(9.5),
                                    kind_col,
                                );
                                ui.painter().text(
                                    Pos2::new(badge_r.right() + 8.0, ir.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    &item.display,
                                    egui::FontId::monospace(12.0),
                                    palette.fg32(),
                                );
                                if iresp.clicked() {
                                    pick = Some(i);
                                }
                            }
                        });
                });
            if let Some(i) = pick {
                let applied = self.apply_completion(i);
                let ed_id = Self::editor_id(pane_id);
                sync_cursor_to_end(ctx, ed_id, &self.buffer);
                ctx.memory_mut(|m| m.request_focus(ed_id));
                if applied.is_some_and(|v| v.ends_with(['/', '\\'])) {
                    let end_c = self.buffer.chars().count();
                    self.dispatch_complete(end_c, session_id, rest, rt, tx, ctx);
                }
            }
        }

        out
    }
}

fn sync_cursor_to_end(ctx: &egui::Context, ed_id: egui::Id, buf: &str) {
    let mut st = TextEdit::load_state(ctx, ed_id).unwrap_or_default();
    let end = egui::text::CCursor::new(buf.chars().count());
    st.cursor
        .set_char_range(Some(egui::text::CCursorRange::one(end)));
    TextEdit::store_state(ctx, ed_id, st);
}

fn longest_common_prefix(items: &[CompletionItem]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut prefix: Vec<char> = first.value.chars().collect();
    for item in &items[1..] {
        let matched = prefix
            .iter()
            .zip(item.value.chars())
            .take_while(|(a, b)| *a == b)
            .count();
        prefix.truncate(matched);
        if prefix.is_empty() {
            break;
        }
    }
    prefix.into_iter().collect()
}

fn draw_chip(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    icon_name: IconName,
    text: &str,
    green_branch: bool,
    clickable: bool,
) -> egui::Response {
    let base_rgb = if green_branch {
        palette.addbar
    } else {
        palette.acc
    };
    let fg_col = if palette.is_dark {
        UiPalette::mix(base_rgb, palette.fg, 0.72)
    } else {
        UiPalette::c32(base_rgb)
    };
    let fill_col = Color32::from_rgba_unmultiplied(base_rgb.r, base_rgb.g, base_rgb.b, 28);
    let border_col = Color32::from_rgba_unmultiplied(base_rgb.r, base_rgb.g, base_rgb.b, 125);

    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), egui::FontId::monospace(11.0), fg_col);
    let w = (galley.size().x + 28.0).min(ui.available_width().max(80.0));
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), sense);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(6), fill_col);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(
            1.0_f32,
            if clickable && resp.hovered() {
                fg_col
            } else {
                border_col
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 11.0, rect.center().y),
        Vec2::splat(11.0),
    );
    icons::draw_icon(ui.painter(), ico_rect, icon_name, fg_col);
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5),
            galley,
            fg_col,
        );
    if clickable {
        resp.on_hover_text("Show changes")
    } else {
        resp
    }
}

fn draw_changes_chip(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    files: usize,
    add: u32,
    del: u32,
) -> egui::Response {
    let mut job = egui::text::LayoutJob::default();
    let font = egui::FontId::monospace(11.0);
    let accent_count = UiPalette::mix(palette.warn, palette.fg, 0.65);
    let add_col = if palette.is_dark {
        UiPalette::mix(palette.addbar, palette.fg, 0.78)
    } else {
        palette.addbar32()
    };
    let del_col = if palette.is_dark {
        UiPalette::mix(palette.delbar, palette.fg, 0.78)
    } else {
        palette.delbar32()
    };
    job.append(
        &format!("{files} "),
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: accent_count,
            ..Default::default()
        },
    );
    job.append(
        "· ",
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: palette.mute32(),
            ..Default::default()
        },
    );
    job.append(
        &format!("+{add} "),
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: add_col,
            ..Default::default()
        },
    );
    job.append(
        &format!("-{del}"),
        0.0,
        egui::TextFormat {
            font_id: font,
            color: del_col,
            ..Default::default()
        },
    );
    let galley = ui.painter().layout_job(job);
    let w = (galley.size().x + 28.0).min(ui.available_width().max(80.0));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click());
    let glow_rgb = if del > 0 && add == 0 {
        palette.delbar
    } else if add > 0 {
        palette.acc2
    } else {
        palette.warn
    };
    let fill_col = Color32::from_rgba_unmultiplied(glow_rgb.r, glow_rgb.g, glow_rgb.b, 26);
    let border_col = Color32::from_rgba_unmultiplied(glow_rgb.r, glow_rgb.g, glow_rgb.b, 120);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(6), fill_col);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(
            1.0_f32,
            if resp.hovered() {
                accent_count
            } else {
                border_col
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 11.0, rect.center().y),
        Vec2::splat(11.0),
    );
    icons::draw_icon(ui.painter(), ico_rect, IconName::File, accent_count);
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 21.0, rect.center().y - galley.size().y * 0.5),
            galley,
            palette.fg32(),
        );
    resp.on_hover_text("Show changes")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(value: &str, kind: &str) -> CompletionItem {
        CompletionItem {
            value: value.into(),
            display: value.into(),
            kind: kind.into(),
        }
    }

    #[test]
    fn longest_common_prefix_handles_utf8_and_single_item() {
        let items = vec![
            item("crates/oxidite-app/", "dir"),
            item("crates/oxidite-client/", "dir"),
            item("crates/oxidite-server/", "dir"),
        ];
        assert_eq!(longest_common_prefix(&items), "crates/oxidite-");
        assert_eq!(longest_common_prefix(&items[..1]), "crates/oxidite-app/");
    }

    #[test]
    fn rank_candidates_prioritizes_frequently_used_commands_and_files() {
        let mut comp = ComposerState {
            buffer: "git ".into(),
            ..Default::default()
        };
        comp.record_frequency("git commit -m fix");
        comp.record_frequency("git commit -m tests");
        comp.record_frequency("git push");

        let ranked = comp.rank_candidates(
            vec![
                item("status", "cmd"),
                item("diff", "cmd"),
                item("add", "cmd"),
                item("commit", "cmd"),
                item("push", "cmd"),
            ],
            4,
            4,
        );
        let vals: Vec<&str> = ranked.iter().map(|i| i.value.as_str()).collect();
        assert_eq!(vals[0], "commit");
        assert_eq!(vals[1], "push");
        // Zero-frequency items retain server priority order
        assert_eq!(vals[2], "status");
    }

    #[test]
    fn apply_completion_replaces_active_token_only() {
        let mut comp = ComposerState {
            buffer: "git ch".into(),
            replace_start: 4,
            replace_end: 6,
            completions: vec![item("checkout", "cmd")],
            ..Default::default()
        };
        assert_eq!(comp.apply_completion(0).as_deref(), Some("checkout"));
        assert_eq!(comp.buffer, "git checkout");
        assert!(comp.completions.is_empty());
    }
}
