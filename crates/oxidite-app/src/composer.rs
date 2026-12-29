//! Optional bottom command composer:
//! context chips (folder, branch, changes), flat prompt with inline ghost, Tab completion menu,
//! and monospace keyboard hint.

use crate::design_system::{self, DesignTokens};
use crate::git_dock::{ShadowMenuSpec, push_history, shadow_menu_row, show_shadow_menu};
use crate::icons::{self, IconAtlas, IconName};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Color32, CornerRadius, Frame, Key, Margin, Pos2, Rect, RichText, ScrollArea, Sense,
    Stroke, TextEdit, Vec2,
};
use oxidite_client::rest::GithubItem;
use oxidite_client::{CompleteResponse, CompletionItem, RestClient};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

const MAX_FREQ_ENTRIES: usize = 1000;
const LIVE_THROTTLE_MS: u64 = 55;

const COMMON_VERBS: &[&str] = &[
    "cd", "ls", "git", "cat", "grep", "rg", "find", "cargo", "python", "bun", "npm", "npx", "node",
    "claude", "codex", "agy", "devin", "ssh", "docker", "gh", "curl", "clear", "cls", "mkdir",
    "rm", "cp", "mv", "touch", "pwd", "exit",
];

pub enum ComposerEvent {
    CompletionsLoaded {
        pane_id: u64,
        seq: u64,
        res: Result<CompleteResponse, String>,
    },
}

#[derive(Debug, Default, Clone)]
pub struct ComposerContext {
    pub folder: Option<String>,
    pub branch: Option<String>,
    pub pr: Option<GithubItem>,
    pub files: usize,
    pub add: u32,
    pub del: u32,
    /// Local branches to offer in the drop-up; empty when they are not known.
    pub branches: Vec<String>,
    /// A short pane has no room for the toolbar row.
    pub compact: bool,
}

#[derive(Debug, Default)]
pub struct ComposerOutput {
    pub send: Option<Vec<u8>>,
    pub submitted_cmd: Option<String>,
    pub open_changes: bool,
    pub open_url: Option<String>,
    pub checkout: Option<String>,
    pub attach: bool,
    pub find: bool,
    pub dictate: bool,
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
    pub last_dispatched_at: Option<Instant>,
    pub pending_live: bool,
    pub last_live_query: String,
    pub request_focus: bool,
    pub branch_menu_open: bool,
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
            last_dispatched_at: None,
            pending_live: false,
            last_live_query: String::new(),
            request_focus: true,
            branch_menu_open: false,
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
        let ComposerEvent::CompletionsLoaded { seq, res, .. } = ev;
        if seq != self.req_seq || self.buffer.is_empty() || self.buffer.contains('\n') {
            return;
        }
        if let Ok(resp) = res {
            let cur_len = self.buffer.chars().count();
            let start = resp.replace_start.min(cur_len);
            let end = resp.replace_end.clamp(start, cur_len);
            self.replace_start = start;
            self.replace_end = end;
            self.completions = self.rank_candidates(resp.candidates, start, end);
            self.selected_idx = 0;
        }
    }

    /// Recomputes `replace_start..replace_end` for the active token up to `cursor_chars` and
    /// immediately prunes stale completions that cannot match the newly typed text.
    fn sync_active_token_span(&mut self, cursor_chars: usize) {
        let chars: Vec<char> = self.buffer.chars().collect();
        let cur = cursor_chars.min(chars.len());
        let mut start = 0usize;
        let mut quote: Option<char> = None;
        for (i, &ch) in chars[..cur].iter().enumerate() {
            if let Some(q) = quote {
                if ch == q {
                    quote = None;
                }
            } else if ch == '\'' || ch == '"' {
                quote = Some(ch);
            } else if ch.is_whitespace() {
                start = i + 1;
            }
        }
        self.replace_start = start;
        self.replace_end = cur;

        let typed: String = chars[start..cur].iter().collect();
        let typed_bare = typed
            .trim_matches(|c| c == '\'' || c == '"')
            .to_ascii_lowercase();
        if !typed_bare.is_empty() {
            let leaf = typed_bare.rsplit(['/', '\\']).next().unwrap_or(&typed_bare);
            let allow_dot = leaf.starts_with('.');
            let is_sub = typed_bare.contains(['/', '\\']);
            self.completions.retain(|item| {
                if item.kind == "hist" {
                    let full_lc = item.value.to_ascii_lowercase();
                    return full_lc.starts_with(&self.buffer.to_ascii_lowercase());
                }
                let val_bare = item
                    .value
                    .trim_matches(|c| c == '\'' || c == '"')
                    .to_ascii_lowercase();
                if !allow_dot {
                    let cand_leaf = val_bare.rsplit(['/', '\\']).next().unwrap_or(&val_bare);
                    if cand_leaf.starts_with('.') {
                        return false;
                    }
                }
                if is_sub {
                    val_bare.starts_with(&typed_bare)
                } else {
                    val_bare.starts_with(&typed_bare)
                        || (typed_bare.len() >= 2 && val_bare.contains(&typed_bare))
                }
            });
            if self.selected_idx >= self.completions.len() {
                self.selected_idx = 0;
            }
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

    fn active_typed_text(&self) -> String {
        let chars: Vec<char> = self.buffer.chars().collect();
        let start = self.replace_start.min(chars.len());
        let end = self.replace_end.clamp(start, chars.len());
        chars[start..end].iter().collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_complete(
        &mut self,
        pane_id: u64,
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
        self.last_dispatched_at = Some(Instant::now());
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
            let _ = tx_c.send(ComposerEvent::CompletionsLoaded { pane_id, seq, res });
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
                let typed_lc = typed.to_ascii_lowercase();
                let val_lc = cand.value.to_ascii_lowercase();
                if val_lc.starts_with(&typed_lc)
                    && cand.value.chars().count() > typed.chars().count()
                {
                    let suffix: String = cand.value.chars().skip(typed.chars().count()).collect();
                    return Some(suffix);
                }
            }
        }
        self.history.iter().rev().find_map(|h| {
            let buf_chars = self.buffer.chars().count();
            if h.chars().count() > buf_chars && h.to_ascii_lowercase().starts_with(&lower) {
                Some(h.chars().skip(buf_chars).collect())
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
        atlas: &IconAtlas,
        context: &ComposerContext,
        session_id: Option<&str>,
        session_healthy: bool,
        bracketed_paste: bool,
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

                    // .chips row (folder | branch | N files +add -del | PR #N)
                    if context.folder.is_some()
                        || context.branch.is_some()
                        || context.files > 0
                        || context.pr.is_some()
                    {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if let Some(ref folder) = context.folder {
                                draw_chip(ui, palette, IconName::Folder, folder, false, None);
                            }
                            if let Some(ref branch) = context.branch {
                                let hover =
                                    (!context.branches.is_empty()).then_some("Switch branch");
                                let chip = draw_chip(
                                    ui,
                                    palette,
                                    IconName::Branch,
                                    branch,
                                    true,
                                    hover,
                                );
                                self.branch_menu(ui, pane_id, palette, context, &chip, &mut out);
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
                            if let Some(ref pr) = context.pr
                                && draw_pr_chip(ui, palette, atlas, pr).clicked()
                            {
                                out.open_url = Some(pr.url.clone());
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
                        // Tab never inserts '\t' or drops focus, ArrowRight completes ghost/candidate,
                        // and Up/Down navigate smoothly.
                        let mut enter_run = false;
                        let mut tab_pressed = false;
                        let mut tab_shift = false;
                        let mut esc_pressed = false;
                        let mut right_accept_pressed = false;
                        let mut up_pressed = false;
                        let mut down_pressed = false;
                        if was_focused {
                            let can_accept_right = cursor_at_end
                                && !self.buffer.is_empty()
                                && !self.buffer.contains('\n')
                                && (!self.completions.is_empty() || self.ghost_text().is_some());
                            let single_line = !self.buffer.contains('\n');
                            ui.input_mut(|i| {
                                i.keys_down.remove(&Key::Tab);
                                let mut tab_idx: Option<usize> = None;
                                for (idx, ev) in i.events.iter().enumerate() {
                                    if let egui::Event::Key {
                                        key: Key::Tab,
                                        pressed: true,
                                        modifiers,
                                        ..
                                    } = ev
                                        && !modifiers.ctrl
                                        && !modifiers.alt
                                    {
                                        tab_pressed = true;
                                        tab_shift = modifiers.shift;
                                        tab_idx = Some(idx);
                                        break;
                                    }
                                }
                                if let Some(idx) = tab_idx {
                                    i.events.remove(idx);
                                }
                                if i.events.iter().any(|ev| {
                                    matches!(
                                        ev,
                                        egui::Event::Key {
                                            key: Key::Enter,
                                            pressed: true,
                                            modifiers,
                                            ..
                                        } if !modifiers.shift && !modifiers.ctrl && !modifiers.alt
                                    )
                                }) {
                                    i.events.retain(|ev| {
                                        !matches!(
                                            ev,
                                            egui::Event::Key {
                                                key: Key::Enter,
                                                pressed: true,
                                                modifiers,
                                                ..
                                            } if !modifiers.shift && !modifiers.ctrl && !modifiers.alt
                                        )
                                    });
                                    enter_run = true;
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
                                if can_accept_right
                                    && i.consume_key(egui::Modifiers::NONE, Key::ArrowRight)
                                {
                                    right_accept_pressed = true;
                                }
                            });
                        }

                        let ed_w = ui.available_width().max(120.0);
                        let line_count = self.buffer.split('\n').count().clamp(1, 6);
                        let hint = if session_healthy {
                            "Run a command"
                        } else {
                            "Reconnecting session..."
                        };
                        let te_out = ScrollArea::vertical()
                            .id_salt(("composer-ed-scroll", pane_id))
                            .max_height(114.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                TextEdit::multiline(&mut self.buffer)
                                    .id(ed_id)
                                    .desired_width(ed_w)
                                    .desired_rows(line_count)
                                    .margin(Margin::ZERO)
                                    .hint_text(hint)
                                    .frame(false)
                                    .lock_focus(true)
                                    .font(egui::TextStyle::Monospace)
                                    .show(ui)
                            })
                            .inner;
                        let resp = te_out.response.clone();
                        let mono_font = egui::TextStyle::Monospace.resolve(ui.style());

                        // Keep Tab/Up/Down locked even after TextEdit finishes rendering
                        if resp.has_focus() || was_focused || tab_pressed {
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

                        out.changed = resp.changed();
                        if resp.changed() {
                            self.req_seq = self.req_seq.wrapping_add(1);
                            self.history_cursor = None;
                            cursor_chars = TextEdit::load_state(ctx, ed_id)
                                .and_then(|s| s.cursor.char_range().map(|r| r.primary.index))
                                .unwrap_or_else(|| self.buffer.chars().count())
                                .min(self.buffer.chars().count());
                            if self.buffer.is_empty() || self.buffer.contains('\n') {
                                self.completions.clear();
                                self.pending_live = false;
                            } else {
                                self.sync_active_token_span(cursor_chars);
                                if self.completions.is_empty() {
                                    self.seed_local_candidates();
                                }
                                self.pending_live = true;
                            }
                        }

                        if !self.buffer.contains('\n')
                            && cursor_at_end
                            && let Some(ghost_suffix) = self.ghost_text()
                        {
                            let end_x = te_out.galley_pos.x + te_out.galley.size().x;
                            let end_y = te_out.galley_pos.y;
                            if end_x + 12.0 < resp.rect.right() {
                                ui.painter().text(
                                    Pos2::new(end_x, end_y),
                                    egui::Align2::LEFT_TOP,
                                    ghost_suffix,
                                    mono_font,
                                    egui::Color32::from_rgba_unmultiplied(
                                        palette.mute.r,
                                        palette.mute.g,
                                        palette.mute.b,
                                        128,
                                    ),
                                );
                            }
                        }

                        if resp.has_focus() || was_focused {
                            out.has_focus = resp.has_focus() || tab_pressed;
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
                                let payload = if cmd.contains('\n') {
                                    let mut p = crate::input::encode_paste(&cmd, bracketed_paste);
                                    p.push(b'\r');
                                    p
                                } else {
                                    let mut p = cmd.as_bytes().to_vec();
                                    p.push(b'\r');
                                    p
                                };
                                out.submitted_cmd = (!cmd.trim().is_empty()).then_some(cmd);
                                out.send = Some(payload);
                            } else if right_accept_pressed {
                                self.sync_active_token_span(cursor_chars);
                                let applied = if !self.completions.is_empty() {
                                    self.apply_completion(self.selected_idx)
                                } else if let Some(g) = self.ghost_text() {
                                    self.buffer.push_str(&g);
                                    self.completions.clear();
                                    Some(self.buffer.clone())
                                } else {
                                    None
                                };
                                sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                ctx.memory_mut(|m| m.request_focus(ed_id));
                                if applied.is_some_and(|v| v.ends_with(['/', '\\'])) {
                                    let end_c = self.buffer.chars().count();
                                    self.dispatch_complete(
                                        pane_id, end_c, session_id, rest, rt, tx, ctx,
                                    );
                                }
                            } else if tab_pressed {
                                self.sync_active_token_span(cursor_chars);
                                ctx.memory_mut(|m| m.request_focus(ed_id));
                                if self.completions.is_empty() {
                                    self.dispatch_complete(
                                        pane_id,
                                        cursor_chars,
                                        session_id,
                                        rest,
                                        rt,
                                        tx,
                                        ctx,
                                    );
                                } else if tab_shift {
                                    let count = self.completions.len().min(8);
                                    if self.selected_idx == 0 {
                                        self.selected_idx = count.saturating_sub(1);
                                    } else {
                                        self.selected_idx -= 1;
                                    }
                                } else if self.completions.len() == 1 {
                                    let applied = self.apply_completion(0);
                                    sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                    if applied.is_some_and(|v| v.ends_with(['/', '\\'])) {
                                        let end_c = self.buffer.chars().count();
                                        self.dispatch_complete(
                                            pane_id, end_c, session_id, rest, rt, tx, ctx,
                                        );
                                    }
                                } else {
                                    let lcp = longest_common_prefix(&self.completions);
                                    let typed_now = self.active_typed_text();
                                    if lcp.chars().count() > typed_now.chars().count()
                                        && lcp != typed_now
                                    {
                                        self.replace_active_span(&lcp);
                                        sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                        let end_c = self.buffer.chars().count();
                                        self.dispatch_complete(
                                            pane_id, end_c, session_id, rest, rt, tx, ctx,
                                        );
                                    } else {
                                        let applied = self.apply_completion(self.selected_idx);
                                        sync_cursor_to_end(ctx, ed_id, &self.buffer);
                                        if applied.is_some_and(|v| v.ends_with(['/', '\\'])) {
                                            let end_c = self.buffer.chars().count();
                                            self.dispatch_complete(
                                                pane_id, end_c, session_id, rest, rt, tx, ctx,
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

                        // Leading + trailing live typing completion dispatch (never starved!)
                        if self.pending_live
                            && (resp.has_focus() || was_focused)
                            && !self.buffer.is_empty()
                            && !self.buffer.contains('\n')
                        {
                            let immediate = self.buffer.ends_with([' ', '/', '\\'])
                                || self.last_dispatched_at.is_none_or(|t| {
                                    t.elapsed() >= Duration::from_millis(LIVE_THROTTLE_MS)
                                });
                            if immediate {
                                self.dispatch_complete(
                                    pane_id,
                                    cursor_chars,
                                    session_id,
                                    rest,
                                    rt,
                                    tx,
                                    ctx,
                                );
                            } else {
                                ctx.request_repaint_after(Duration::from_millis(
                                    LIVE_THROTTLE_MS + 8,
                                ));
                            }
                        }
                    });

                    // Toolbar: attach, voice, find, then the key hint.
                    if !context.compact {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let style = |icon_px| icons::TextureIconStyle {
                                btn_size: Vec2::splat(24.0),
                                icon_px,
                                pressed: false,
                                tint_fg: false,
                            };
                            out.attach = icons::texture_icon_button(
                                ui,
                                &atlas.attach,
                                style(15.0),
                                palette,
                                "Attach file or screenshot",
                            )
                            .clicked();
                            // Voice typing is the operating system's; only Windows can be asked for it.
                            if cfg!(windows) {
                                out.dictate = icons::icon_button(
                                    ui,
                                    IconName::Mic,
                                    Vec2::splat(24.0),
                                    15.0,
                                    false,
                                    palette,
                                    "Voice typing (Win+H)",
                                )
                                .clicked();
                            }
                            out.find = icons::texture_icon_button(
                                ui,
                                &atlas.search,
                                style(15.0),
                                palette,
                                "Find (Ctrl+Shift+F)",
                            )
                            .clicked();
                            ui.add_space(8.0);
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
                        if out.attach || out.dictate {
                            self.request_focus = true;
                        }
                    }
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

        // Sleek floating autocomplete popup cleanly anchored right ABOVE `.composer`
        if !self.completions.is_empty() {
            let pop_w = (r.width() * 0.56)
                .clamp(260.0, 440.0)
                .min((r.width() - 20.0).max(200.0));
            let row_h = 24.0_f32;
            let rows_n = self.completions.len().min(8) as f32;
            let pop_h = rows_n * row_h + 12.0;
            let pop_pos = Pos2::new(r.left() + 12.0, (r.top() - pop_h - 6.0).max(46.0));
            let mut pick = None;
            egui::Area::new(ui.id().with(("composer-completions-popup", pane_id)))
                .order(egui::Order::Foreground)
                .fixed_pos(pop_pos)
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(design_system::elevated_popup_bg(palette))
                        .stroke(design_system::elevated_popup_stroke(palette))
                        .corner_radius(CornerRadius::same(DesignTokens::RADIUS_LG))
                        .inner_margin(Margin::symmetric(6, 5))
                        .show(ui, |ui| {
                            ui.set_width(pop_w);
                            ui.spacing_mut().item_spacing.y = 1.0;
                            for (i, item) in self.completions.iter().take(8).enumerate() {
                                let active = i == self.selected_idx;
                                let (ir, iresp) =
                                    ui.allocate_exact_size(Vec2::new(pop_w, row_h), Sense::click());
                                if iresp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if active {
                                    ui.painter().rect_filled(
                                        ir,
                                        CornerRadius::same(5),
                                        Color32::from_rgba_unmultiplied(
                                            palette.acc.r,
                                            palette.acc.g,
                                            palette.acc.b,
                                            38,
                                        ),
                                    );
                                    ui.painter().rect_filled(
                                        Rect::from_min_size(
                                            Pos2::new(ir.left() + 1.0, ir.top() + 4.0),
                                            Vec2::new(2.0, ir.height() - 8.0),
                                        ),
                                        CornerRadius::same(1),
                                        palette.acc32(),
                                    );
                                } else if iresp.hovered() {
                                    ui.painter().rect_filled(
                                        ir,
                                        CornerRadius::same(5),
                                        palette.bg3_32(),
                                    );
                                }
                                let kind_col = match item.kind.as_str() {
                                    "dir" => palette.acc32(),
                                    "branch" => palette.addbar32(),
                                    "cmd" | "hist" => palette.acc2_32(),
                                    _ => palette.mute32(),
                                };
                                let badge_r = Rect::from_min_size(
                                    Pos2::new(ir.left() + 7.0, ir.top() + 3.0),
                                    Vec2::new(42.0, 18.0),
                                );
                                ui.painter().rect_filled(
                                    badge_r,
                                    CornerRadius::same(DesignTokens::RADIUS_SM),
                                    Color32::from_rgba_unmultiplied(
                                        kind_col.r(),
                                        kind_col.g(),
                                        kind_col.b(),
                                        26,
                                    ),
                                );
                                ui.painter().text(
                                    badge_r.center(),
                                    egui::Align2::CENTER_CENTER,
                                    item.kind.to_ascii_uppercase(),
                                    egui::FontId::monospace(9.0),
                                    kind_col,
                                );
                                let text_clip = Rect::from_min_max(
                                    Pos2::new(badge_r.right() + 8.0, ir.top()),
                                    Pos2::new(
                                        if active {
                                            ir.right() - 40.0
                                        } else {
                                            ir.right() - 8.0
                                        },
                                        ir.bottom(),
                                    ),
                                );
                                ui.painter().with_clip_rect(text_clip).text(
                                    Pos2::new(text_clip.left(), ir.center().y),
                                    egui::Align2::LEFT_CENTER,
                                    &item.display,
                                    egui::FontId::monospace(12.0),
                                    palette.fg32(),
                                );
                                if active {
                                    ui.painter().text(
                                        Pos2::new(ir.right() - 8.0, ir.center().y),
                                        egui::Align2::RIGHT_CENTER,
                                        "Tab",
                                        egui::FontId::monospace(9.5),
                                        palette.mute32(),
                                    );
                                }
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
                    self.dispatch_complete(pane_id, end_c, session_id, rest, rt, tx, ctx);
                }
            }
        }

        out
    }
}

impl ComposerState {
    /// The branch list, opening upwards from the branch chip.
    fn branch_menu(
        &mut self,
        ui: &egui::Ui,
        pane_id: u64,
        palette: &UiPalette,
        context: &ComposerContext,
        chip: &egui::Response,
        out: &mut ComposerOutput,
    ) {
        if chip.clicked() {
            self.branch_menu_open = !self.branch_menu_open;
        }
        if !self.branch_menu_open || context.branches.is_empty() {
            return;
        }
        let dismiss = show_shadow_menu(
            ui.ctx(),
            egui::Id::new(("composer-branch-menu", pane_id)),
            ShadowMenuSpec {
                anchor: Pos2::new(chip.rect.left(), chip.rect.top() - 4.0),
                width: 240.0,
                anchor_bottom: true,
            },
            palette,
            |ui| {
                ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    for name in &context.branches {
                        let current = context.branch.as_deref() == Some(name.as_str());
                        if shadow_menu_row(ui, palette, name, "", current) {
                            self.branch_menu_open = false;
                            if !current {
                                out.checkout = Some(name.clone());
                            }
                        }
                    }
                });
            },
        );
        if dismiss && !chip.clicked() {
            self.branch_menu_open = false;
        }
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
    hover: Option<&str>,
) -> egui::Response {
    let clickable = hover.is_some();
    let branch_col = design_system::semantic_fg(palette, palette.addbar, 0.90);
    let fg_col = if green_branch {
        branch_col
    } else {
        palette.fg32()
    };
    let ico_col = if green_branch {
        branch_col
    } else {
        palette.mute32()
    };
    let chip_style = design_system::composer_chip_colors(palette);

    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), egui::FontId::monospace(11.5), fg_col);
    let w = (galley.size().x + 30.0).min(ui.available_width().max(80.0));
    let sense = if clickable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 23.0), sense);
    let radius = CornerRadius::same(DesignTokens::RADIUS_MD);
    ui.painter().rect_filled(rect, radius, chip_style.fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(
            1.0_f32,
            if clickable && resp.hovered() {
                palette.mute32()
            } else {
                chip_style.border
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        Vec2::splat(12.0),
    );
    icons::draw_icon(ui.painter(), ico_rect, icon_name, ico_col);
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5),
            galley,
            fg_col,
        );
    match hover {
        Some(text) => resp.on_hover_text(text),
        None => resp,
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
    let font = egui::FontId::monospace(11.5);
    let add_col = design_system::semantic_fg(palette, palette.addbar, 0.90);
    let del_col = design_system::semantic_fg(palette, palette.delbar, 0.90);
    let chip_style = design_system::composer_chip_colors(palette);
    job.append(
        &format!("{files}  "),
        0.0,
        egui::TextFormat {
            font_id: font.clone(),
            color: palette.fg32(),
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
    let w = (galley.size().x + 30.0).min(ui.available_width().max(80.0));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 23.0), Sense::click());
    let radius = CornerRadius::same(DesignTokens::RADIUS_MD);
    ui.painter().rect_filled(rect, radius, chip_style.fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(
            1.0_f32,
            if resp.hovered() {
                palette.mute32()
            } else {
                chip_style.border
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        Vec2::splat(12.0),
    );
    icons::draw_icon(ui.painter(), ico_rect, IconName::File, palette.mute32());
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 23.0, rect.center().y - galley.size().y * 0.5),
            galley,
            palette.fg32(),
        );
    resp.on_hover_text("Show changes")
}

fn draw_pr_chip(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    atlas: &IconAtlas,
    pr: &GithubItem,
) -> egui::Response {
    let fg_col = design_system::semantic_fg(palette, palette.addbar, 0.90);
    let chip_style = design_system::composer_chip_colors(palette);
    let label = format!("PR #{}", pr.number);
    let galley = ui
        .painter()
        .layout_no_wrap(label, egui::FontId::monospace(11.5), fg_col);
    let w = (galley.size().x + 32.0).min(ui.available_width().max(80.0));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 23.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let radius = CornerRadius::same(DesignTokens::RADIUS_MD);
    ui.painter().rect_filled(rect, radius, chip_style.fill);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(
            1.0_f32,
            if resp.hovered() {
                palette.mute32()
            } else {
                chip_style.border
            },
        ),
        egui::StrokeKind::Inside,
    );
    let ico_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 12.5, rect.center().y),
        Vec2::splat(12.5),
    );
    icons::draw_tex_icon(ui.painter(), ico_rect, &atlas.github, fg_col);
    ui.painter()
        .with_clip_rect(rect.shrink2(Vec2::new(4.0, 0.0)))
        .galley(
            Pos2::new(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5),
            galley,
            fg_col,
        );
    resp.on_hover_text(format!("PR #{}: {}", pr.number, pr.title))
}

/// Compact straight-bottom bar displayed when a coding agent is active in a pane:
/// left side shows the agent icon on the extreme left, attach, mic, and diff changes;
/// right side shows the terminal path, branch name, and PR badge.
pub fn show_agent_bottom_bar(
    ui: &mut egui::Ui,
    palette: &UiPalette,
    atlas: &IconAtlas,
    active_agent: &str,
    context: &ComposerContext,
) -> ComposerOutput {
    let mut out = ComposerOutput::default();
    let frame_resp = Frame::new()
        .fill(palette.bg32())
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                // Extreme left: coding agent icon
                let (agent_rect, agent_resp) =
                    ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                icons::draw_agent_badge(
                    ui.painter(),
                    agent_rect.shrink(3.0),
                    atlas,
                    Some(active_agent),
                    None,
                    false,
                    palette,
                );
                agent_resp.on_hover_text(format!("Active coding agent: {active_agent}"));

                let style = |icon_px| icons::TextureIconStyle {
                    btn_size: Vec2::splat(22.0),
                    icon_px,
                    pressed: false,
                    tint_fg: false,
                };
                out.attach = icons::texture_icon_button(
                    ui,
                    &atlas.attach,
                    style(14.0),
                    palette,
                    "Attach file or screenshot",
                )
                .clicked();
                out.dictate = icons::icon_button(
                    ui,
                    IconName::Mic,
                    Vec2::splat(22.0),
                    14.0,
                    false,
                    palette,
                    "Voice typing (Win+H)",
                )
                .clicked();

                if (context.branch.is_some() || context.files > 0)
                    && draw_changes_chip(ui, palette, context.files, context.add, context.del)
                        .clicked()
                {
                    out.open_changes = true;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if let Some(ref pr) = context.pr
                        && draw_pr_chip(ui, palette, atlas, pr).clicked()
                    {
                        out.open_url = Some(pr.url.clone());
                    }
                    if let Some(ref branch) = context.branch
                        && draw_chip(
                            ui,
                            palette,
                            IconName::Branch,
                            branch,
                            true,
                            Some("Show changes"),
                        )
                        .clicked()
                    {
                        out.open_changes = true;
                    }
                    if let Some(ref folder) = context.folder {
                        draw_chip(ui, palette, IconName::Folder, folder, false, None);
                    }
                });
            });
        })
        .response;

    let r = frame_resp.rect;
    ui.painter().line_segment(
        [Pos2::new(r.left(), r.top()), Pos2::new(r.right(), r.top())],
        Stroke::new(1.0_f32, palette.line32()),
    );
    out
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

    #[test]
    fn sync_active_token_span_prunes_stale_entries_and_hides_dotfiles() {
        let mut comp = ComposerState {
            buffer: "cd d".into(),
            completions: vec![
                item(".docker/", "dir"),
                item("Desktop/", "dir"),
                item("Documents/", "dir"),
                item("Oxidite/", "dir"),
            ],
            ..Default::default()
        };
        comp.sync_active_token_span(4);
        assert_eq!(comp.replace_start, 3);
        assert_eq!(comp.replace_end, 4);
        let vals: Vec<&str> = comp.completions.iter().map(|i| i.value.as_str()).collect();
        assert_eq!(vals, vec!["Desktop/", "Documents/"]);
        assert_eq!(comp.ghost_text().as_deref(), Some("esktop/"));
    }
}
