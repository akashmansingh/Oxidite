//! Right-side Git cockpit and session file browser for Oxidite.

use crate::theme_sync::to_color32;
use eframe::egui::{
    self, Color32, CornerRadius, Frame, Margin, RichText, ScrollArea, Stroke, TextEdit, Vec2,
};
use oxidite_client::{
    FsEntry, FsListResponse, FsReadResponse, GitBranchesResponse, GitChangesResponse,
    GitCommitSummary, RestClient,
};
use oxidite_theme::ThemeTokens;
use std::collections::VecDeque;
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

const MAX_DIFF_LINES: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockTab {
    Changes,
    History,
    Files,
}

pub enum GitDockEvent {
    LoadedAll {
        session_id: String,
        changes: Result<GitChangesResponse, String>,
        branches: Result<GitBranchesResponse, String>,
        log: Result<Vec<GitCommitSummary>, String>,
        files: Result<FsListResponse, String>,
    },
    DiffLoaded {
        session_id: String,
        path: String,
        diff: Result<String, String>,
    },
    DirLoaded {
        session_id: String,
        res: Result<FsListResponse, String>,
    },
    FileReadLoaded {
        session_id: String,
        res: Result<FsReadResponse, String>,
    },
    OpFinished {
        session_id: String,
        ok: bool,
        message: String,
        refresh: bool,
    },
}

pub struct GitDockState {
    pub active_tab: DockTab,
    pub loaded_session: Option<String>,
    pub busy: bool,
    pub changes: GitChangesResponse,
    pub branches: GitBranchesResponse,
    pub history: Vec<GitCommitSummary>,
    pub selected_diff_path: Option<String>,
    pub selected_diff_lines: Vec<String>,
    pub diff_truncated: bool,
    pub commit_msg: String,
    pub fs_root: String,
    pub fs_entries: Vec<FsEntry>,
    pub file_preview: Option<FsReadResponse>,
    pub status_banner: Option<(bool, String)>,
}

impl Default for GitDockState {
    fn default() -> Self {
        Self {
            active_tab: DockTab::Changes,
            loaded_session: None,
            busy: false,
            changes: GitChangesResponse::default(),
            branches: GitBranchesResponse::default(),
            history: Vec::new(),
            selected_diff_path: None,
            selected_diff_lines: Vec::new(),
            diff_truncated: false,
            commit_msg: String::new(),
            fs_root: String::new(),
            fs_entries: Vec::new(),
            file_preview: None,
            status_banner: None,
        }
    }
}

impl GitDockState {
    pub fn clear_for_session(&mut self, sid: Option<String>) {
        if self.loaded_session != sid {
            self.loaded_session = sid;
            self.changes = GitChangesResponse::default();
            self.branches = GitBranchesResponse::default();
            self.history.clear();
            self.selected_diff_path = None;
            self.selected_diff_lines.clear();
            self.diff_truncated = false;
            self.fs_root.clear();
            self.fs_entries.clear();
            self.file_preview = None;
            self.status_banner = None;
        }
    }

    pub fn spawn_refresh(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        session_id: String,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        self.clear_for_session(Some(session_id.clone()));
        self.busy = true;
        rt.spawn(async move {
            let changes = rest
                .git_changes(&session_id)
                .await
                .map_err(|e| e.to_string());
            let branches = rest
                .git_branches(&session_id)
                .await
                .map_err(|e| e.to_string());
            let log = rest.git_log(&session_id).await.map_err(|e| e.to_string());
            let files = rest
                .fs_list(&session_id, None)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(GitDockEvent::LoadedAll {
                session_id,
                changes,
                branches,
                log,
                files,
            });
            ctx.request_repaint();
        });
    }

    pub fn apply_event(
        &mut self,
        ev: GitDockEvent,
        active_sid: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<GitDockEvent>,
        ctx: &egui::Context,
    ) {
        match ev {
            GitDockEvent::LoadedAll {
                session_id,
                changes,
                branches,
                log,
                files,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return;
                }
                self.busy = false;
                if let Ok(c) = changes {
                    self.changes = c;
                }
                if let Ok(b) = branches {
                    self.branches = b;
                }
                if let Ok(l) = log {
                    self.history = l;
                }
                if let Ok(f) = files {
                    self.fs_root = f.root;
                    self.fs_entries = f.entries;
                }
            }
            GitDockEvent::DiffLoaded {
                session_id,
                path,
                diff,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return;
                }
                match diff {
                    Ok(raw) => {
                        self.selected_diff_path = Some(path);
                        let mut lines = Vec::new();
                        let mut truncated = false;
                        for (idx, line) in raw.lines().enumerate() {
                            if idx >= MAX_DIFF_LINES {
                                truncated = true;
                                break;
                            }
                            lines.push(line.to_string());
                        }
                        self.selected_diff_lines = lines;
                        self.diff_truncated = truncated;
                    }
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
            GitDockEvent::DirLoaded { session_id, res } => {
                if active_sid != Some(session_id.as_str()) {
                    return;
                }
                self.busy = false;
                match res {
                    Ok(f) => {
                        self.fs_root = f.root;
                        self.fs_entries = f.entries;
                    }
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
            GitDockEvent::FileReadLoaded { session_id, res } => {
                if active_sid != Some(session_id.as_str()) {
                    return;
                }
                self.busy = false;
                match res {
                    Ok(r) => self.file_preview = Some(r),
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
            GitDockEvent::OpFinished {
                session_id,
                ok,
                message,
                refresh,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return;
                }
                self.busy = false;
                self.status_banner = Some((ok, message));
                if ok {
                    self.commit_msg.clear();
                }
                if refresh && let Some(r) = rest {
                    self.spawn_refresh(rt, r.clone(), session_id, tx.clone(), ctx.clone());
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        tokens: &ThemeTokens,
        active_sid: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<GitDockEvent>,
        ctx: &egui::Context,
    ) {
        let fg = to_color32(tokens.foreground_primary);
        let fg_muted = to_color32(tokens.foreground_secondary);
        let accent = to_color32(tokens.accent_primary);
        let ok_col = to_color32(tokens.success);
        let err_col = to_color32(tokens.error);
        let border = to_color32(tokens.border_default);

        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.active_tab, DockTab::Changes, "Changes");
            ui.selectable_value(&mut self.active_tab, DockTab::History, "History");
            ui.selectable_value(&mut self.active_tab, DockTab::Files, "Files");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let (Some(sid), Some(r)) = (active_sid, rest)
                    && ui.button(if self.busy { "…" } else { "Refresh" }).clicked()
                    && !self.busy
                {
                    self.spawn_refresh(rt, r.clone(), sid.to_string(), tx.clone(), ctx.clone());
                }
            });
        });
        ui.separator();

        if let Some((ok, ref msg)) = self.status_banner {
            Frame::new()
                .fill(to_color32(tokens.background_tertiary))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(Margin::symmetric(8, 4))
                .show(ui, |ui| {
                    ui.label(RichText::new(msg).size(11.5).color(if ok {
                        ok_col
                    } else {
                        err_col
                    }));
                });
            ui.add_space(4.0);
        }

        let (Some(sid), Some(r)) = (active_sid, rest) else {
            ui.label(
                RichText::new(
                    "Connect to an active local session to inspect Git changes and files.",
                )
                .color(fg_muted),
            );
            return;
        };

        match self.active_tab {
            DockTab::Changes => {
                if !self.changes.is_repo {
                    ui.label(
                        RichText::new("Current folder is not a Git repository.").color(fg_muted),
                    );
                    return;
                }

                // Branch + network actions bar
                ui.horizontal(|ui| {
                    let cur_branch = if self.branches.current.is_empty() {
                        self.changes.branch.clone()
                    } else {
                        self.branches.current.clone()
                    };
                    let mut picked = cur_branch.clone();
                    egui::ComboBox::from_id_salt("oxidite-git-branch")
                        .width(120.0)
                        .selected_text(&cur_branch)
                        .show_ui(ui, |ui| {
                            for b in &self.branches.branches {
                                ui.selectable_value(&mut picked, b.clone(), b);
                            }
                        });
                    if picked != cur_branch {
                        self.busy = true;
                        let r_c = r.clone();
                        let s_c = sid.to_string();
                        let tx_c = tx.clone();
                        let ctx_c = ctx.clone();
                        rt.spawn(async move {
                            let res = r_c.git_checkout(&s_c, &picked).await;
                            let _ = tx_c.send(GitDockEvent::OpFinished {
                                session_id: s_c,
                                ok: res.is_ok(),
                                message: match res {
                                    Ok(()) => format!("Switched to {picked}"),
                                    Err(e) => e.to_string(),
                                },
                                refresh: true,
                            });
                            ctx_c.request_repaint();
                        });
                    }

                    if self.changes.ahead > 0 || self.changes.behind > 0 {
                        ui.label(
                            RichText::new(format!(
                                "↑{} ↓{}",
                                self.changes.ahead, self.changes.behind
                            ))
                            .size(11.5)
                            .color(accent),
                        );
                    }
                });

                ui.horizontal(|ui| {
                    for (label, op) in [("Fetch", 0u8), ("Pull", 1), ("Push", 2)] {
                        if ui
                            .add_enabled(!self.busy, egui::Button::new(label))
                            .clicked()
                        {
                            self.busy = true;
                            let r_c = r.clone();
                            let s_c = sid.to_string();
                            let tx_c = tx.clone();
                            let ctx_c = ctx.clone();
                            rt.spawn(async move {
                                let (ok, msg) = match op {
                                    0 => match r_c.git_fetch(&s_c).await {
                                        Ok(()) => (true, "Fetch completed.".to_string()),
                                        Err(e) => (false, e.to_string()),
                                    },
                                    1 => match r_c.git_pull(&s_c).await {
                                        Ok(resp) => (resp.ok, resp.message),
                                        Err(e) => (false, e.to_string()),
                                    },
                                    _ => match r_c.git_push(&s_c).await {
                                        Ok(resp) => (resp.ok, resp.message),
                                        Err(e) => (false, e.to_string()),
                                    },
                                };
                                let _ = tx_c.send(GitDockEvent::OpFinished {
                                    session_id: s_c,
                                    ok,
                                    message: msg,
                                    refresh: true,
                                });
                                ctx_c.request_repaint();
                            });
                        }
                    }

                    let stage_paths: Vec<String> =
                        self.changes.files.iter().map(|f| f.path.clone()).collect();
                    let all_staged =
                        !stage_paths.is_empty() && self.changes.files.iter().all(|f| f.staged);
                    if !stage_paths.is_empty()
                        && ui
                            .button(if all_staged {
                                "Unstage All"
                            } else {
                                "Stage All"
                            })
                            .clicked()
                    {
                        self.busy = true;
                        let r_c = r.clone();
                        let s_c = sid.to_string();
                        let tx_c = tx.clone();
                        let ctx_c = ctx.clone();
                        rt.spawn(async move {
                            let res = r_c.git_stage(&s_c, &stage_paths, !all_staged).await;
                            let _ = tx_c.send(GitDockEvent::OpFinished {
                                session_id: s_c,
                                ok: res.is_ok(),
                                message: match res {
                                    Ok(()) => {
                                        if all_staged {
                                            "Unstaged all files.".into()
                                        } else {
                                            "Staged all files.".into()
                                        }
                                    }
                                    Err(e) => e.to_string(),
                                },
                                refresh: true,
                            });
                            ctx_c.request_repaint();
                        });
                    }
                });

                ui.add_space(4.0);
                let mut clicked_path: Option<String> = None;
                let mut toggle_stage: Option<(String, bool)> = None;

                ScrollArea::vertical()
                    .id_salt("oxidite-git-files")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        if self.changes.files.is_empty() {
                            ui.label(RichText::new("Working tree clean.").color(fg_muted));
                        }
                        for f in &self.changes.files {
                            ui.horizontal(|ui| {
                                let mut is_staged = f.staged;
                                if ui.checkbox(&mut is_staged, "").changed() {
                                    toggle_stage = Some((f.path.clone(), is_staged));
                                }
                                let selected =
                                    self.selected_diff_path.as_deref() == Some(f.path.as_str());
                                let txt = RichText::new(&f.path).size(12.0).color(if selected {
                                    accent
                                } else {
                                    fg
                                });
                                if ui.selectable_label(selected, txt).clicked() {
                                    clicked_path = Some(f.path.clone());
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if f.del > 0 {
                                            ui.label(
                                                RichText::new(format!("-{}", f.del))
                                                    .size(11.0)
                                                    .color(err_col),
                                            );
                                        }
                                        if f.add > 0 {
                                            ui.label(
                                                RichText::new(format!("+{}", f.add))
                                                    .size(11.0)
                                                    .color(ok_col),
                                            );
                                        }
                                    },
                                );
                            });
                        }
                    });

                if let Some((path, target_staged)) = toggle_stage {
                    self.busy = true;
                    let r_c = r.clone();
                    let s_c = sid.to_string();
                    let tx_c = tx.clone();
                    let ctx_c = ctx.clone();
                    rt.spawn(async move {
                        let res = r_c
                            .git_stage(&s_c, std::slice::from_ref(&path), target_staged)
                            .await;
                        let _ = tx_c.send(GitDockEvent::OpFinished {
                            session_id: s_c,
                            ok: res.is_ok(),
                            message: match res {
                                Ok(()) => format!(
                                    "{} {path}",
                                    if target_staged { "Staged" } else { "Unstaged" }
                                ),
                                Err(e) => e.to_string(),
                            },
                            refresh: true,
                        });
                        ctx_c.request_repaint();
                    });
                }

                if let Some(p) = clicked_path {
                    let r_c = r.clone();
                    let s_c = sid.to_string();
                    let tx_c = tx.clone();
                    let ctx_c = ctx.clone();
                    rt.spawn(async move {
                        let diff = r_c.git_diff(&s_c, &p).await.map_err(|e| e.to_string());
                        let _ = tx_c.send(GitDockEvent::DiffLoaded {
                            session_id: s_c,
                            path: p,
                            diff,
                        });
                        ctx_c.request_repaint();
                    });
                }

                ui.add_space(4.0);
                ui.add(
                    TextEdit::multiline(&mut self.commit_msg)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .hint_text("Commit message"),
                );
                ui.horizontal(|ui| {
                    let can_commit = !self.busy && !self.commit_msg.trim().is_empty();
                    for (label, mode) in [("Commit Staged", "staged"), ("Commit All", "all")] {
                        if ui
                            .add_enabled(can_commit, egui::Button::new(label))
                            .clicked()
                        {
                            self.busy = true;
                            let r_c = r.clone();
                            let s_c = sid.to_string();
                            let msg = self.commit_msg.clone();
                            let tx_c = tx.clone();
                            let ctx_c = ctx.clone();
                            rt.spawn(async move {
                                let res = r_c.git_commit(&s_c, &msg, mode).await;
                                let _ = tx_c.send(GitDockEvent::OpFinished {
                                    session_id: s_c,
                                    ok: res.is_ok(),
                                    message: match res {
                                        Ok(()) => "Committed changes.".to_string(),
                                        Err(e) => e.to_string(),
                                    },
                                    refresh: true,
                                });
                                ctx_c.request_repaint();
                            });
                        }
                    }
                });

                if let Some(ref diff_path) = self.selected_diff_path {
                    ui.separator();
                    ui.label(RichText::new(diff_path).strong().size(12.0));
                    if self.diff_truncated {
                        ui.label(
                            RichText::new(format!("Showing first {MAX_DIFF_LINES} diff lines."))
                                .size(11.0)
                                .color(fg_muted),
                        );
                    }
                    Frame::new()
                        .fill(to_color32(tokens.terminal_background))
                        .stroke(Stroke::new(1.0_f32, border))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ScrollArea::both()
                                .id_salt("oxidite-git-diff-scroll")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    for line in &self.selected_diff_lines {
                                        let color = if line.starts_with('+')
                                            && !line.starts_with("+++")
                                        {
                                            to_color32(tokens.diff_added_foreground)
                                        } else if line.starts_with('-') && !line.starts_with("---")
                                        {
                                            to_color32(tokens.diff_removed_foreground)
                                        } else if line.starts_with("@@") {
                                            accent
                                        } else {
                                            fg_muted
                                        };
                                        ui.label(
                                            RichText::new(line).monospace().size(11.5).color(color),
                                        );
                                    }
                                });
                        });
                }
            }
            DockTab::History => {
                ScrollArea::vertical()
                    .id_salt("oxidite-git-history")
                    .show(ui, |ui| {
                        if self.history.is_empty() {
                            ui.label(RichText::new("No commits found.").color(fg_muted));
                        }
                        for c in &self.history {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&c.hash).monospace().size(11.5).color(accent),
                                );
                                ui.label(RichText::new(&c.subject).size(12.0).color(fg));
                            });
                        }
                    });
            }
            DockTab::Files => {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(&self.fs_root)
                            .monospace()
                            .size(11.0)
                            .color(fg_muted),
                    );
                    if ui.small_button("Up").clicked()
                        && let Some(parent) = std::path::Path::new(&self.fs_root).parent()
                    {
                        let p = parent.to_string_lossy().into_owned();
                        self.busy = true;
                        let r_c = r.clone();
                        let s_c = sid.to_string();
                        let tx_c = tx.clone();
                        let ctx_c = ctx.clone();
                        rt.spawn(async move {
                            let res = r_c.fs_list(&s_c, Some(&p)).await.map_err(|e| e.to_string());
                            let _ = tx_c.send(GitDockEvent::DirLoaded {
                                session_id: s_c,
                                res,
                            });
                            ctx_c.request_repaint();
                        });
                    }
                });
                ui.separator();

                let mut open_dir = None;
                let mut open_file = None;
                ScrollArea::vertical()
                    .id_salt("oxidite-fs-list")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        for entry in &self.fs_entries {
                            let prefix = if entry.is_dir { "[DIR] " } else { "      " };
                            let label = format!("{prefix}{}", entry.name);
                            if ui
                                .selectable_label(
                                    false,
                                    RichText::new(label).monospace().size(12.0),
                                )
                                .clicked()
                            {
                                if entry.is_dir {
                                    open_dir = Some(entry.path.clone());
                                } else {
                                    open_file = Some(entry.path.clone());
                                }
                            }
                        }
                    });

                if let Some(d) = open_dir {
                    self.busy = true;
                    let r_c = r.clone();
                    let s_c = sid.to_string();
                    let tx_c = tx.clone();
                    let ctx_c = ctx.clone();
                    rt.spawn(async move {
                        let res = r_c.fs_list(&s_c, Some(&d)).await.map_err(|e| e.to_string());
                        let _ = tx_c.send(GitDockEvent::DirLoaded {
                            session_id: s_c,
                            res,
                        });
                        ctx_c.request_repaint();
                    });
                }
                if let Some(f) = open_file {
                    self.busy = true;
                    let r_c = r.clone();
                    let s_c = sid.to_string();
                    let tx_c = tx.clone();
                    let ctx_c = ctx.clone();
                    rt.spawn(async move {
                        let res = r_c.fs_read(&s_c, &f).await.map_err(|e| e.to_string());
                        let _ = tx_c.send(GitDockEvent::FileReadLoaded {
                            session_id: s_c,
                            res,
                        });
                        ctx_c.request_repaint();
                    });
                }

                if let Some(ref preview) = self.file_preview {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&preview.name).strong().size(12.0));
                        if preview.truncated {
                            ui.label(RichText::new("(truncated)").size(11.0).color(fg_muted));
                        }
                    });
                    Frame::new()
                        .fill(to_color32(tokens.terminal_background))
                        .stroke(Stroke::new(1.0_f32, border))
                        .inner_margin(Margin::same(6))
                        .show(ui, |ui| {
                            ScrollArea::both()
                                .id_salt("oxidite-file-preview")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(&preview.content)
                                            .monospace()
                                            .size(11.5)
                                            .color(Color32::from_gray(225)),
                                    );
                                });
                        });
                }
            }
        }
        ui.allocate_space(Vec2::ZERO);
    }
}

/// Keeps a bounded LRU command history for the bottom command composer.
pub fn push_history(history: &mut VecDeque<String>, cmd: &str) {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return;
    }
    if history.back().map(String::as_str) != Some(trimmed) {
        if history.len() >= 200 {
            history.pop_front();
        }
        history.push_back(trimmed.to_string());
    }
}
