//! Right-side Git Changes/History dock and left-sidebar Worktree browser.

use crate::diff_pane::{self, DiffRow, FileViewerState};
use crate::github_panel::GithubPanel;
use crate::icons::{self, IconAtlas, IconName};
use crate::web_themes::UiPalette;
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, Vec2,
};
use oxidite_client::{
    FsEntry, FsListResponse, FsReadResponse, GitBranchesResponse, GitChangesResponse,
    GitCommitSummary, RestClient,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DockTab {
    #[default]
    Changes,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommitMode {
    #[default]
    Tracked,
    Staged,
    All,
}

impl CommitMode {
    #[must_use]
    pub const fn as_api_mode(self) -> &'static str {
        match self {
            Self::Tracked => "tracked",
            Self::Staged => "staged",
            Self::All => "all",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Tracked => "Commit Tracked",
            Self::Staged => "Commit Staged",
            Self::All => "Commit All",
        }
    }

    #[must_use]
    pub const fn hint(self) -> &'static str {
        match self {
            Self::Tracked => "commit -a",
            Self::Staged => "staged only",
            Self::All => "stage all & commit",
        }
    }
}

pub enum GitDockAction {
    EnsureDiffVisible,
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
        seq: u64,
        path: String,
        diff: Result<String, String>,
    },
    SubdirLoaded {
        session_id: String,
        parent_path: String,
        res: Result<FsListResponse, String>,
    },
    FileReadLoaded {
        session_id: String,
        seq: u64,
        res: Result<FsReadResponse, String>,
    },
    MdImageLoaded {
        session_id: String,
        path: String,
        res: Result<Vec<u8>, String>,
    },
    OpFinished {
        session_id: String,
        ok: bool,
        message: String,
        refresh: bool,
        clear_commit_msg: bool,
    },
    /// Just branch and change counts, for the composer chips.
    Status {
        session_id: String,
        changes: Result<GitChangesResponse, String>,
        branches: Result<GitBranchesResponse, String>,
    },
}

#[derive(Default)]
pub struct GitDockState {
    pub active_tab: DockTab,
    pub commit_mode: CommitMode,
    pub commit_expanded: bool,
    pub branch_menu_open: bool,
    pub fetch_menu_open: bool,
    pub stage_menu_open: bool,
    pub commit_menu_open: bool,
    pub commit_msg_focused: bool,
    pub github: GithubPanel,
    pub loaded_session: Option<String>,
    pub loaded_cwd: Option<String>,
    pub requested_cwd: Option<String>,
    pub diff_req_seq: u64,
    pub file_req_seq: u64,
    pub busy: bool,
    pub fetch_label: Option<&'static str>,
    pub changes: GitChangesResponse,
    pub branches: GitBranchesResponse,
    pub history: Vec<GitCommitSummary>,
    pub selected_diff_path: Option<String>,
    pub diff_rows: Vec<DiffRow>,
    pub commit_msg: String,
    pub fs_root: String,
    pub expanded_dirs: HashSet<String>,
    pub dir_children: HashMap<String, Vec<FsEntry>>,
    pub loading_dirs: HashSet<String>,
    pub selected_file_path: Option<String>,
    pub file_viewer: FileViewerState,
    pub status_banner: Option<(bool, String)>,
}

impl GitDockState {
    pub fn clear_for_session(&mut self, sid: Option<String>) {
        if self.loaded_session != sid {
            self.loaded_session = sid;
            self.loaded_cwd = None;
            self.requested_cwd = None;
            self.diff_req_seq = self.diff_req_seq.wrapping_add(1);
            self.file_req_seq = self.file_req_seq.wrapping_add(1);
            self.changes = GitChangesResponse::default();
            self.branches = GitBranchesResponse::default();
            self.history.clear();
            self.selected_diff_path = None;
            self.diff_rows.clear();
            self.fs_root.clear();
            self.expanded_dirs.clear();
            self.dir_children.clear();
            self.loading_dirs.clear();
            self.selected_file_path = None;
            self.file_viewer.close();
            self.file_viewer.images.clear();
            self.status_banner = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_refresh_if_cwd_changed(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        session_id: String,
        cwd: Option<String>,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
        tree_needed: bool,
    ) {
        let session_changed = self.loaded_session.as_deref() != Some(session_id.as_str());
        let cwd_changed = cwd.is_some() && self.requested_cwd != cwd;
        let tree_missing = tree_needed && self.fs_root.is_empty() && !self.busy;
        if session_changed || cwd_changed || tree_missing {
            if cwd_changed {
                self.expanded_dirs.clear();
                self.dir_children.clear();
                self.loading_dirs.clear();
                self.selected_diff_path = None;
                self.diff_rows.clear();
            }
            if cwd.is_some() {
                self.requested_cwd = cwd.clone();
                self.loaded_cwd = cwd;
            }
            self.spawn_refresh(rt, rest, session_id, tx, ctx);
        }
    }

    /// Whether what is held now belongs to this session and has arrived.
    pub fn loaded_for(&self, session_id: &str) -> bool {
        self.loaded_session.as_deref() == Some(session_id) && !self.busy
    }

    pub fn spawn_status_refresh(
        rt: &Runtime,
        rest: RestClient,
        session_id: String,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        rt.spawn(async move {
            let changes = rest
                .git_changes(&session_id)
                .await
                .map_err(|e| e.to_string());
            let branches = rest
                .git_branches(&session_id)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(GitDockEvent::Status {
                session_id,
                changes,
                branches,
            });
            ctx.request_repaint();
        });
    }

    pub fn total_add_del(&self) -> (u32, u32) {
        self.changes.files.iter().fold((0, 0), |(a, d), f| {
            (a.saturating_add(f.add), d.saturating_add(f.del))
        })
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

    pub fn spawn_diff(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        session_id: String,
        path: String,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        self.diff_req_seq = self.diff_req_seq.wrapping_add(1);
        self.file_req_seq = self.file_req_seq.wrapping_add(1);
        let seq = self.diff_req_seq;
        self.file_viewer.close();
        rt.spawn(async move {
            let diff = rest
                .git_diff(&session_id, &path)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(GitDockEvent::DiffLoaded {
                session_id,
                seq,
                path,
                diff,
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
    ) -> Option<String> {
        let mut status_toast = None;
        match ev {
            GitDockEvent::Status {
                session_id,
                changes,
                branches,
            } => {
                if active_sid != Some(session_id.as_str())
                    || self.loaded_session.as_deref() != active_sid
                {
                    return None;
                }
                if let Ok(c) = changes {
                    self.changes = c;
                }
                if let Ok(b) = branches {
                    self.branches = b;
                }
            }
            GitDockEvent::LoadedAll {
                session_id,
                changes,
                branches,
                log,
                files,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return None;
                }
                self.busy = false;
                self.fetch_label = None;
                if let Ok(c) = changes {
                    self.changes = c;
                    if let Some(ref cur_path) = self.selected_diff_path
                        && !self.changes.files.iter().any(|f| &f.path == cur_path)
                    {
                        self.selected_diff_path = None;
                        self.diff_rows.clear();
                    }
                    if self.selected_diff_path.is_none()
                        && let Some(first) = self.changes.files.first()
                        && let Some(r) = rest
                    {
                        self.spawn_diff(
                            rt,
                            r.clone(),
                            session_id.clone(),
                            first.path.clone(),
                            tx.clone(),
                            ctx.clone(),
                        );
                    }
                }
                if let Ok(b) = branches {
                    self.branches = b;
                }
                if let Ok(l) = log {
                    self.history = l;
                }
                if let Ok(f) = files {
                    if self.fs_root != f.root {
                        self.expanded_dirs.clear();
                        self.dir_children.clear();
                        self.loading_dirs.clear();
                    }
                    self.fs_root = f.root.clone();
                    self.loaded_cwd = Some(f.root.clone());
                    self.dir_children.insert(f.root, f.entries);
                }
            }
            GitDockEvent::DiffLoaded {
                session_id,
                seq,
                path,
                diff,
            } => {
                if active_sid != Some(session_id.as_str()) || seq != self.diff_req_seq {
                    return None;
                }
                match diff {
                    Ok(raw) => {
                        self.selected_diff_path = Some(path);
                        self.diff_rows = diff_pane::parse_side_by_side_diff(&raw);
                    }
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
            GitDockEvent::SubdirLoaded {
                session_id,
                parent_path,
                res,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return None;
                }
                self.loading_dirs.remove(&parent_path);
                match res {
                    Ok(f) => {
                        self.dir_children.insert(parent_path, f.entries);
                    }
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
            GitDockEvent::FileReadLoaded {
                session_id,
                seq,
                res,
            } => {
                if active_sid != Some(session_id.as_str()) || seq != self.file_req_seq {
                    return None;
                }
                self.file_viewer.loading = false;
                match res {
                    Ok(r) => {
                        self.file_viewer.error = None;
                        self.file_viewer.preview = Some(r);
                    }
                    Err(e) => self.file_viewer.error = Some(e),
                }
            }
            GitDockEvent::MdImageLoaded {
                session_id,
                path,
                res,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return None;
                }
                if self.file_viewer.image_path.as_deref() == Some(path.as_str()) {
                    self.file_viewer.loading = false;
                }
                self.file_viewer.images.insert_result(ctx, path, res);
            }
            GitDockEvent::OpFinished {
                session_id,
                ok,
                message,
                refresh,
                clear_commit_msg,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return None;
                }
                self.busy = false;
                self.fetch_label = None;
                status_toast = Some(message.clone());
                self.status_banner = Some((ok, message));
                if ok && clear_commit_msg {
                    self.commit_msg.clear();
                }
                if refresh && let Some(r) = rest {
                    self.spawn_refresh(rt, r.clone(), session_id, tx.clone(), ctx.clone());
                }
            }
        }
        status_toast
    }

    /// Renders the Worktree file explorer inside the left sidebar `#fsbox`.
    #[allow(clippy::too_many_arguments)]
    pub fn show_worktree_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        palette: &UiPalette,
        active_sid: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<GitDockEvent>,
        ctx: &egui::Context,
    ) -> Option<GitDockAction> {
        let mut out_action = None;

        // .side-head: "Worktree" + refresh icon button
        let head_h = 34.0;
        let (hr, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), head_h), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(hr.left(), hr.bottom()),
                Pos2::new(hr.right(), hr.bottom()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(hr.shrink2(Vec2::new(12.0, 0.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("Worktree")
                            .strong()
                            .size(15.0)
                            .color(palette.fg32()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let (Some(sid), Some(r)) = (active_sid, rest)
                            && icons::icon_button(
                                ui,
                                IconName::Refresh,
                                Vec2::splat(24.0),
                                13.0,
                                false,
                                palette,
                                "Refresh worktree",
                            )
                            .clicked()
                        {
                            self.dir_children.clear();
                            self.expanded_dirs.clear();
                            self.spawn_refresh(
                                rt,
                                r.clone(),
                                sid.to_string(),
                                tx.clone(),
                                ctx.clone(),
                            );
                        }
                    });
                });
            },
        );

        let (Some(sid), Some(r)) = (active_sid, rest) else {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 12))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Open a local session to browse its worktree.")
                            .color(palette.mute32()),
                    );
                });
            return None;
        };

        if self.fs_root.is_empty() {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Loading worktree...").color(palette.mute32()));
                });
            return None;
        }

        // .fs-root header
        let (rr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(rr.left(), rr.bottom()),
                Pos2::new(rr.right(), rr.bottom()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(rr.shrink2(Vec2::new(10.0, 0.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    let short_root = crate::project_banner::abbreviate_home_path(&self.fs_root);
                    ui.label(
                        RichText::new(short_root)
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(palette.fg32()),
                    )
                    .on_hover_text(&self.fs_root);
                });
            },
        );

        let root_path = self.fs_root.clone();
        let mut toggle_dir: Option<String> = None;
        let mut open_file: Option<String> = None;

        ScrollArea::vertical()
            .id_salt("oxidite-worktree-tree")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.render_fs_branch(ui, palette, &root_path, 0, &mut toggle_dir, &mut open_file);
            });

        if let Some(dir) = toggle_dir
            && !self.expanded_dirs.remove(&dir)
        {
            self.expanded_dirs.insert(dir.clone());
            if !self.dir_children.contains_key(&dir) && !self.loading_dirs.contains(&dir) {
                self.loading_dirs.insert(dir.clone());
                let r_c = r.clone();
                let s_c = sid.to_string();
                let tx_c = tx.clone();
                let ctx_c = ctx.clone();
                rt.spawn(async move {
                    let res = r_c
                        .fs_list(&s_c, Some(&dir))
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx_c.send(GitDockEvent::SubdirLoaded {
                        session_id: s_c,
                        parent_path: dir,
                        res,
                    });
                    ctx_c.request_repaint();
                });
            }
        }

        if let Some(file_path) = open_file {
            self.selected_file_path = Some(file_path.clone());
            out_action = Some(GitDockAction::EnsureDiffVisible);
            let r_c = r.clone();
            let s_c = sid.to_string();
            let tx_c = tx.clone();
            let ctx_c = ctx.clone();
            if crate::file_editor::is_media(&file_path) {
                self.status_banner = None;
                rt.spawn(async move {
                    if let Ok(bytes) = r_c.fs_read_bytes(&s_c, &file_path).await {
                        let _ = tokio::task::spawn_blocking(move || {
                            crate::host_control::open_media(&file_path, &bytes)
                        })
                        .await;
                    }
                    ctx_c.request_repaint();
                });
            } else if crate::markdown::is_supported_image_ext(&file_path) {
                self.file_req_seq = self.file_req_seq.wrapping_add(1);
                self.diff_req_seq = self.diff_req_seq.wrapping_add(1);
                self.file_viewer.open_image_loading(&file_path);
                if self.file_viewer.loading {
                    self.file_viewer.images.insert_loading(file_path.clone());
                    let roots = if !self.fs_root.trim().is_empty() {
                        vec![self.fs_root.clone()]
                    } else {
                        Vec::new()
                    };
                    rt.spawn(async move {
                        let res = crate::diff_pane::fetch_image_with_loopback_fallback(
                            &r_c, &s_c, &file_path, roots,
                        )
                        .await;
                        let _ = tx_c.send(GitDockEvent::MdImageLoaded {
                            session_id: s_c,
                            path: file_path,
                            res,
                        });
                        ctx_c.request_repaint();
                    });
                }
            } else {
                self.file_req_seq = self.file_req_seq.wrapping_add(1);
                self.diff_req_seq = self.diff_req_seq.wrapping_add(1);
                let seq = self.file_req_seq;
                self.file_viewer.open_loading();
                rt.spawn(async move {
                    let res = r_c
                        .fs_read(&s_c, &file_path)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx_c.send(GitDockEvent::FileReadLoaded {
                        session_id: s_c,
                        seq,
                        res,
                    });
                    ctx_c.request_repaint();
                });
            }
        }

        out_action
    }

    fn render_fs_branch(
        &self,
        ui: &mut egui::Ui,
        palette: &UiPalette,
        parent_path: &str,
        depth: usize,
        toggle_dir: &mut Option<String>,
        open_file: &mut Option<String>,
    ) {
        if depth > 12 {
            return;
        }
        let Some(entries) = self.dir_children.get(parent_path) else {
            return;
        };
        let indent = (depth as f32) * 14.0;
        let row_w = ui.available_width();

        for entry in entries {
            let is_expanded = entry.is_dir && self.expanded_dirs.contains(&entry.path);
            let is_active = self.selected_file_path.as_deref() == Some(entry.path.as_str());
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(row_w, 24.0), Sense::click());
            if is_active {
                ui.painter().rect_filled(rect, 0, palette.bg3_32());
            } else if resp.hovered() {
                ui.painter().rect_filled(rect, 0, palette.bg2_32());
            }
            if depth > 0 {
                let guide_x = rect.left() + indent - 4.0;
                ui.painter().line_segment(
                    [
                        Pos2::new(guide_x, rect.top()),
                        Pos2::new(guide_x, rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, palette.line32()),
                );
            }

            let mut x = rect.left() + 8.0 + indent;
            if entry.is_dir {
                let chev_rect =
                    Rect::from_center_size(Pos2::new(x + 5.0, rect.center().y), Vec2::splat(10.0));
                icons::draw_icon(
                    ui.painter(),
                    chev_rect,
                    if is_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    },
                    palette.mute32(),
                );
                x += 13.0;
            } else {
                x += 13.0;
            }

            let ico_rect =
                Rect::from_center_size(Pos2::new(x + 6.0, rect.center().y), Vec2::splat(12.0));
            icons::draw_icon(
                ui.painter(),
                ico_rect,
                if entry.is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                },
                if entry.is_dir {
                    palette.fg32()
                } else {
                    Color32::from_rgba_unmultiplied(palette.fg.r, palette.fg.g, palette.fg.b, 200)
                },
            );
            x += 18.0;

            ui.painter().text(
                Pos2::new(x, rect.center().y),
                egui::Align2::LEFT_CENTER,
                &entry.name,
                egui::FontId::monospace(12.0),
                if is_active {
                    palette.acc32()
                } else {
                    palette.fg32()
                },
            );

            if resp.clicked() {
                if entry.is_dir {
                    *toggle_dir = Some(entry.path.clone());
                } else {
                    *open_file = Some(entry.path.clone());
                }
            }

            if is_expanded {
                if self.loading_dirs.contains(&entry.path) {
                    ui.horizontal(|ui| {
                        ui.add_space(indent + 24.0);
                        ui.label(
                            RichText::new("Loading...")
                                .monospace()
                                .size(11.0)
                                .color(palette.mute32()),
                        );
                    });
                } else {
                    self.render_fs_branch(
                        ui,
                        palette,
                        &entry.path,
                        depth + 1,
                        toggle_dir,
                        open_file,
                    );
                }
            }
        }
    }

    /// Renders the `#chg` right dock (`Changes <count>` | `History`, branchbar + `Fetch ▾`,
    /// file rows opening `#diffpane`, and bottom `#commitbox` with `Commit Tracked ▾`).
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: &UiPalette,
        atlas: &IconAtlas,
        active_sid: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<GitDockEvent>,
        ctx: &egui::Context,
    ) -> Option<GitDockAction> {
        let mut action = None;

        let cwd_now = if !self.fs_root.is_empty() {
            Some(self.fs_root.as_str())
        } else {
            self.loaded_cwd
                .as_deref()
                .or(self.changes.folder.as_deref().filter(|s| !s.is_empty()))
        };
        self.github.show(
            ui,
            palette,
            atlas,
            active_sid,
            cwd_now,
            &self.branches.current,
            rt,
            rest,
            ctx,
        );

        // Top .ptabs row (`Changes <count>` | `History`), height 40px
        let tab_h = 40.0;
        let (tr, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), tab_h), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(tr.left(), tr.bottom()),
                Pos2::new(tr.right(), tr.bottom()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        let half = tr.width() * 0.5;
        let c_rect = Rect::from_min_size(tr.min, Vec2::new(half, tab_h));
        let h_rect = Rect::from_min_size(
            Pos2::new(tr.left() + half, tr.top()),
            Vec2::new(half, tab_h),
        );

        let c_resp = ui.interact(c_rect, ui.id().with("tab_changes"), Sense::click());
        let h_resp = ui.interact(h_rect, ui.id().with("tab_history"), Sense::click());
        if c_resp.clicked() {
            self.active_tab = DockTab::Changes;
        }
        if h_resp.clicked() {
            self.active_tab = DockTab::History;
        }

        let draw_tab =
            |rect: Rect, active: bool, hovered: bool, title: &str, count: Option<usize>| {
                if hovered && !active {
                    ui.painter().rect_filled(rect, 0, palette.bg2_32());
                }
                if active {
                    ui.painter().rect_filled(
                        Rect::from_min_max(
                            Pos2::new(rect.left(), rect.bottom() - 2.0),
                            Pos2::new(rect.right(), rect.bottom()),
                        ),
                        0,
                        palette.acc32(),
                    );
                }
                let text_col = if active {
                    palette.fg32()
                } else {
                    palette.mute32()
                };
                let label = match count {
                    Some(n) => format!("{title}  {n}"),
                    None => title.to_string(),
                };
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    crate::theme_sync::font_bold(13.5),
                    text_col,
                );
            };
        draw_tab(
            c_rect,
            self.active_tab == DockTab::Changes,
            c_resp.hovered(),
            "Changes",
            Some(self.changes.files.len()),
        );
        draw_tab(
            h_rect,
            self.active_tab == DockTab::History,
            h_resp.hovered(),
            "History",
            None,
        );

        let (Some(sid), Some(r)) = (active_sid, rest) else {
            Frame::new()
                .inner_margin(Margin::symmetric(12, 14))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "Select a changed file to inspect or open a session in a Git folder.",
                        )
                        .size(12.5)
                        .color(palette.mute32()),
                    );
                });
            return None;
        };

        // Branchbar: [branch_icon current_branch ▾]  ...  [Fetch | ▾]
        let (br_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(br_rect.left(), br_rect.bottom()),
                Pos2::new(br_rect.right(), br_rect.bottom()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(br_rect.shrink2(Vec2::new(10.0, 4.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    let cur_branch = if !self.branches.current.is_empty() {
                        self.branches.current.clone()
                    } else if !self.changes.branch.is_empty() {
                        self.changes.branch.clone()
                    } else {
                        "No repository".to_string()
                    };

                    // Flat borderless branch selector button + Fetch split button
                    let fetch_w = 104.0_f32;
                    let branch_w = (ui.available_width() - fetch_w - 8.0).max(72.0);
                    let (b_rect, b_resp) =
                        ui.allocate_exact_size(Vec2::new(branch_w, 28.0), Sense::click());
                    if b_resp.hovered() || self.branch_menu_open {
                        ui.painter()
                            .rect_filled(b_rect, CornerRadius::same(5), palette.bg3_32());
                    }
                    icons::draw_icon(
                        ui.painter(),
                        Rect::from_center_size(
                            Pos2::new(b_rect.left() + 10.0, b_rect.center().y),
                            Vec2::splat(13.0),
                        ),
                        IconName::Branch,
                        palette.mute32(),
                    );
                    let chev_r = Rect::from_center_size(
                        Pos2::new(b_rect.right() - 10.0, b_rect.center().y),
                        Vec2::splat(10.0),
                    );
                    icons::draw_icon(
                        ui.painter(),
                        chev_r,
                        IconName::ChevronDown,
                        palette.mute32(),
                    );
                    let lbl_r = Rect::from_min_max(
                        Pos2::new(b_rect.left() + 22.0, b_rect.top()),
                        Pos2::new(chev_r.left() - 4.0, b_rect.bottom()),
                    );
                    ui.painter().with_clip_rect(lbl_r).text(
                        Pos2::new(lbl_r.left(), lbl_r.center().y),
                        egui::Align2::LEFT_CENTER,
                        &cur_branch,
                        egui::FontId::monospace(12.5),
                        palette.fg32(),
                    );
                    if b_resp.clicked() {
                        self.branch_menu_open = !self.branch_menu_open;
                        self.fetch_menu_open = false;
                        self.stage_menu_open = false;
                        self.commit_menu_open = false;
                    }

                    // Split Fetch button strictly LEFT-TO-RIGHT: [Refresh Fetch | ▾]
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let f_lbl = self.fetch_label.unwrap_or("Fetch");
                        let (split_rect, main_clicked, caret_clicked) = draw_split_button(
                            ui,
                            palette,
                            Some(IconName::Refresh),
                            f_lbl,
                            !self.busy,
                        );
                        if main_clicked {
                            self.fetch_menu_open = false;
                            self.spawn_git_net_op(
                                rt,
                                r.clone(),
                                sid.to_string(),
                                0,
                                "Fetching",
                                tx.clone(),
                                ctx.clone(),
                            );
                        }
                        if caret_clicked {
                            self.fetch_menu_open = !self.fetch_menu_open;
                            self.stage_menu_open = false;
                            self.branch_menu_open = false;
                            self.commit_menu_open = false;
                        }

                        if self.branch_menu_open {
                            let branches = self.branches.branches.clone();
                            let mut picked = None;
                            let dismiss = show_shadow_menu(
                                ctx,
                                ui.id().with("branch_shadow_menu"),
                                ShadowMenuSpec {
                                    anchor: Pos2::new(b_rect.left(), b_rect.bottom() + 4.0),
                                    width: 210.0,
                                    anchor_bottom: false,
                                },
                                palette,
                                |ui| {
                                    if branches.is_empty() {
                                        ui.label(
                                            RichText::new("No branches available.")
                                                .size(12.0)
                                                .color(palette.mute32()),
                                        );
                                    } else {
                                        // Long lists scroll instead of running off the window.
                                        let room = ui.ctx().screen_rect().bottom()
                                            - b_rect.bottom()
                                            - 32.0;
                                        egui::ScrollArea::vertical()
                                            .id_salt("branch_list")
                                            .max_height(room.clamp(120.0, 360.0))
                                            .show(ui, |ui| {
                                                for br in &branches {
                                                    if shadow_menu_row(
                                                        ui,
                                                        palette,
                                                        br,
                                                        "",
                                                        br == &cur_branch,
                                                    ) {
                                                        picked = Some(br.clone());
                                                    }
                                                }
                                            });
                                    }
                                },
                            );
                            if let Some(br) = picked {
                                self.branch_menu_open = false;
                                if br != cur_branch {
                                    self.spawn_checkout(
                                        rt,
                                        r.clone(),
                                        sid.to_string(),
                                        br,
                                        tx.clone(),
                                        ctx.clone(),
                                    );
                                }
                            } else if dismiss && !b_resp.clicked() {
                                self.branch_menu_open = false;
                            }
                        }

                        if self.fetch_menu_open {
                            let mut chosen = None;
                            let menu_w = 168.0_f32;
                            let dismiss = show_shadow_menu(
                                ctx,
                                ui.id().with("fetch_shadow_menu"),
                                ShadowMenuSpec {
                                    anchor: Pos2::new(
                                        (split_rect.right() - menu_w).max(8.0),
                                        split_rect.bottom() + 4.0,
                                    ),
                                    width: menu_w,
                                    anchor_bottom: false,
                                },
                                palette,
                                |ui| {
                                    for (op_id, lbl) in [
                                        (1u8, "Pull (--ff-only)"),
                                        (2, "Push"),
                                        (0, "Fetch remote"),
                                        (3, "Refresh status"),
                                    ] {
                                        if shadow_menu_row(ui, palette, lbl, "", false) {
                                            chosen = Some(op_id);
                                        }
                                    }
                                },
                            );
                            if let Some(op) = chosen {
                                self.fetch_menu_open = false;
                                match op {
                                    0 => self.spawn_git_net_op(
                                        rt,
                                        r.clone(),
                                        sid.to_string(),
                                        0,
                                        "Fetching",
                                        tx.clone(),
                                        ctx.clone(),
                                    ),
                                    1 => self.spawn_git_net_op(
                                        rt,
                                        r.clone(),
                                        sid.to_string(),
                                        1,
                                        "Pulling",
                                        tx.clone(),
                                        ctx.clone(),
                                    ),
                                    2 => self.spawn_git_net_op(
                                        rt,
                                        r.clone(),
                                        sid.to_string(),
                                        2,
                                        "Pushing",
                                        tx.clone(),
                                        ctx.clone(),
                                    ),
                                    _ => self.spawn_refresh(
                                        rt,
                                        r.clone(),
                                        sid.to_string(),
                                        tx.clone(),
                                        ctx.clone(),
                                    ),
                                }
                            } else if dismiss && !caret_clicked {
                                self.fetch_menu_open = false;
                            }
                        }
                    });
                });
            },
        );

        // Summary row: ↑ahead ↓behind +add -del  ...  Stage all
        let (total_add, total_del) = self.total_add_del();
        let all_staged =
            !self.changes.files.is_empty() && self.changes.files.iter().all(|f| f.staged);
        let can_stage = self.changes.is_repo && !self.changes.files.is_empty() && !self.busy;
        let (sr_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(sr_rect.left(), sr_rect.bottom()),
                Pos2::new(sr_rect.right(), sr_rect.bottom()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(sr_rect.shrink2(Vec2::new(12.0, 0.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    if self.changes.is_repo {
                        if self.changes.ahead > 0 || self.changes.behind > 0 {
                            ui.label(
                                RichText::new(format!(
                                    "↑{} ↓{}",
                                    self.changes.ahead, self.changes.behind
                                ))
                                .monospace()
                                .size(11.5)
                                .color(palette.mute32()),
                            );
                        }
                        ui.label(
                            RichText::new(format!("+{total_add}"))
                                .monospace()
                                .size(11.5)
                                .color(palette.addbar32()),
                        );
                        ui.label(
                            RichText::new(format!("-{total_del}"))
                                .monospace()
                                .size(11.5)
                                .color(palette.delbar32()),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let st_lbl = if all_staged {
                            "Unstage all"
                        } else {
                            "Stage all"
                        };
                        let (rect, main_clicked, caret_clicked) = draw_split_button(
                            ui,
                            palette,
                            Some(IconName::Check),
                            st_lbl,
                            can_stage,
                        );
                        if caret_clicked {
                            self.stage_menu_open = !self.stage_menu_open;
                            self.branch_menu_open = false;
                            self.fetch_menu_open = false;
                            self.commit_menu_open = false;
                        }
                        let mut stage = (main_clicked && can_stage).then_some(!all_staged);
                        if self.stage_menu_open {
                            let menu_w = 150.0_f32;
                            let dismiss = show_shadow_menu(
                                ctx,
                                ui.id().with("stage_shadow_menu"),
                                ShadowMenuSpec {
                                    anchor: Pos2::new(
                                        (rect.right() - menu_w).max(8.0),
                                        rect.bottom() + 4.0,
                                    ),
                                    width: menu_w,
                                    anchor_bottom: false,
                                },
                                palette,
                                |ui| {
                                    for (label, value) in
                                        [("Stage all", true), ("Unstage all", false)]
                                    {
                                        if shadow_menu_row(ui, palette, label, "", false)
                                            && can_stage
                                        {
                                            stage = Some(value);
                                        }
                                    }
                                },
                            );
                            if dismiss && !caret_clicked {
                                self.stage_menu_open = false;
                            }
                        }
                        if let Some(staged) = stage {
                            self.stage_menu_open = false;
                            self.spawn_stage(
                                rt,
                                r.clone(),
                                sid.to_string(),
                                Vec::new(),
                                staged,
                                tx.clone(),
                                ctx.clone(),
                            );
                        }
                    });
                });
            },
        );

        if self.active_tab == DockTab::History {
            ScrollArea::vertical()
                .id_salt("oxidite-git-history")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.history.is_empty() {
                        Frame::new()
                            .inner_margin(Margin::symmetric(12, 14))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(
                                        "No commit history in the current session folder.",
                                    )
                                    .italics()
                                    .size(13.0)
                                    .color(palette.mute32()),
                                );
                            });
                    } else {
                        for c in &self.history {
                            let short_hash: String = c.hash.chars().take(7).collect();
                            let row_resp = Frame::new()
                                .inner_margin(Margin::symmetric(12, 9))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 4.0;
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&c.subject)
                                                    .font(crate::theme_sync::font_bold(13.5))
                                                    .color(palette.fg32()),
                                            )
                                            .wrap(),
                                        );
                                        ui.label(
                                            RichText::new(&short_hash)
                                                .monospace()
                                                .size(11.5)
                                                .color(palette.mute32()),
                                        );
                                    });
                                })
                                .response;
                            ui.painter().line_segment(
                                [
                                    Pos2::new(row_resp.rect.left(), row_resp.rect.bottom()),
                                    Pos2::new(row_resp.rect.right(), row_resp.rect.bottom()),
                                ],
                                Stroke::new(1.0_f32, palette.line32()),
                            );
                        }
                    }
                });
            return None;
        }

        // Reserve exact #commitbox height cleanly and anchor Commit Tracked | ▾ at the bottom so it
        // can never be pushed down or clipped on any window height or message length.
        self.commit_msg_focused = false;
        let avail_h = ui.available_height();
        let target_commit_h: f32 = if self.commit_expanded { 216.0 } else { 150.0 };
        let commit_h = target_commit_h.min((avail_h - 48.0).max(116.0));
        let list_h = (avail_h - commit_h).max(48.0);

        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), list_h),
            Layout::top_down(Align::LEFT),
            |ui| {
                ScrollArea::vertical()
                    .id_salt("oxidite-git-files-list")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if !self.changes.is_repo {
                            Frame::new()
                                .inner_margin(Margin::symmetric(12, 14))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new(
                                            "No Git repository detected in this directory.",
                                        )
                                        .italics()
                                        .color(palette.mute32()),
                                    );
                                });
                            return;
                        }
                        if self.changes.files.is_empty() {
                            Frame::new()
                                .inner_margin(Margin::symmetric(12, 14))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("No changes in this folder.")
                                            .color(palette.mute32()),
                                    );
                                });
                            return;
                        }

                        let files = self.changes.files.clone();
                        for f in files {
                            let is_sel =
                                self.selected_diff_path.as_deref() == Some(f.path.as_str());
                            let (name, dir) = split_filename_dir(&f.path);
                            let (row_r, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 42.0),
                                Sense::hover(),
                            );
                            if is_sel {
                                ui.painter().rect_filled(row_r, 0, palette.bg3_32());
                            }
                            let click_area = Rect::from_min_max(
                                row_r.min,
                                Pos2::new(row_r.right() - 28.0, row_r.bottom()),
                            );
                            let row_resp = ui.interact(
                                click_area,
                                ui.id().with(("git_file", &f.path)),
                                Sense::click(),
                            );
                            if row_resp.hovered() && !is_sel {
                                ui.painter().rect_filled(row_r, 0, palette.bg2_32());
                            }

                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(row_r.shrink2(Vec2::new(10.0, 4.0))),
                                |ui| {
                                    ui.horizontal_centered(|ui| {
                                        let stats_reserve = 82.0_f32;
                                        let left_w =
                                            (ui.available_width() - stats_reserve).max(48.0);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(left_w, 34.0),
                                            Layout::top_down(Align::LEFT),
                                            |ui| {
                                                ui.set_clip_rect(
                                                    ui.max_rect().intersect(ui.clip_rect()),
                                                );
                                                ui.spacing_mut().item_spacing.y = 0.0;
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(name)
                                                            .font(crate::theme_sync::font_bold(
                                                                13.0,
                                                            ))
                                                            .color(palette.fg32()),
                                                    )
                                                    .truncate(),
                                                );
                                                if !dir.is_empty() {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(dir)
                                                                .monospace()
                                                                .size(11.0)
                                                                .color(palette.mute32()),
                                                        )
                                                        .truncate(),
                                                    );
                                                }
                                            },
                                        );

                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 6.0;
                                                if draw_stage_checkbox(
                                                    ui, &f.path, f.staged, !self.busy, palette,
                                                ) {
                                                    self.spawn_stage(
                                                        rt,
                                                        r.clone(),
                                                        sid.to_string(),
                                                        vec![f.path.clone()],
                                                        !f.staged,
                                                        tx.clone(),
                                                        ctx.clone(),
                                                    );
                                                }
                                                ui.label(
                                                    RichText::new(format!("-{}", f.del))
                                                        .monospace()
                                                        .size(11.5)
                                                        .color(palette.delbar32()),
                                                );
                                                ui.label(
                                                    RichText::new(format!("+{}", f.add))
                                                        .monospace()
                                                        .size(11.5)
                                                        .color(palette.addbar32()),
                                                );
                                            },
                                        );
                                    });
                                },
                            );

                            if row_resp.clicked() {
                                self.spawn_diff(
                                    rt,
                                    r.clone(),
                                    sid.to_string(),
                                    f.path.clone(),
                                    tx.clone(),
                                    ctx.clone(),
                                );
                                action = Some(GitDockAction::EnsureDiffVisible);
                            }
                        }
                    });
            },
        );

        // #commitbox at bottom of #chg — pinned from bottom edge so Commit Tracked never clips
        let (cb_rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), ui.available_height().max(116.0)),
            Sense::hover(),
        );
        ui.painter().rect_filled(cb_rect, 0, palette.bg32());
        ui.painter().line_segment(
            [
                Pos2::new(cb_rect.left(), cb_rect.top()),
                Pos2::new(cb_rect.right(), cb_rect.top()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        let inner = cb_rect.shrink2(Vec2::new(12.0, 10.0));
        let btn_rect = Rect::from_min_max(
            Pos2::new(
                inner.left(),
                (inner.bottom() - 28.0).max(inner.top() + 34.0),
            ),
            inner.max,
        );
        let exp_rect = Rect::from_min_max(
            Pos2::new(
                inner.left(),
                (btn_rect.top() - 24.0).max(inner.top() + 14.0),
            ),
            Pos2::new(inner.right(), btn_rect.top() - 2.0),
        );
        let ta_rect = Rect::from_min_max(
            inner.min,
            Pos2::new(
                inner.right(),
                (exp_rect.top() - 4.0).max(inner.top() + 20.0),
            ),
        );

        ui.scope_builder(egui::UiBuilder::new().max_rect(ta_rect), |ui| {
            ui.set_clip_rect(ta_rect.intersect(ui.clip_rect()));
            ScrollArea::vertical()
                .id_salt("oxidite-cmsg-scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let ta_resp = ui.add(
                        TextEdit::multiline(&mut self.commit_msg)
                            .hint_text("Enter commit message")
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .frame(false)
                            .font(egui::TextStyle::Monospace),
                    );
                    if ta_resp.has_focus() {
                        self.commit_msg_focused = true;
                    }
                });
        });

        ui.scope_builder(egui::UiBuilder::new().max_rect(exp_rect), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if icons::icon_button(
                    ui,
                    IconName::ResizeDiag,
                    Vec2::splat(22.0),
                    13.0,
                    self.commit_expanded,
                    palette,
                    "Expand commit message",
                )
                .clicked()
                {
                    self.commit_expanded = !self.commit_expanded;
                }
            });
        });

        ui.scope_builder(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let c_lbl = self.commit_mode.label();
                let enabled = !self.busy && !self.commit_msg.trim().is_empty();
                let (split_rect, main_clicked, caret_clicked) =
                    draw_split_button(ui, palette, None, c_lbl, enabled);
                if main_clicked {
                    self.commit_menu_open = false;
                    self.spawn_commit(rt, r.clone(), sid.to_string(), tx.clone(), ctx.clone());
                }
                if caret_clicked {
                    self.commit_menu_open = !self.commit_menu_open;
                    self.branch_menu_open = false;
                    self.fetch_menu_open = false;
                }
                if self.commit_menu_open {
                    let mut picked = None;
                    let menu_w = 248.0_f32;
                    let dismiss = show_shadow_menu(
                        ctx,
                        ui.id().with("commit_shadow_menu"),
                        ShadowMenuSpec {
                            anchor: Pos2::new(
                                (split_rect.right() - menu_w).max(8.0),
                                split_rect.top() - 4.0,
                            ),
                            width: menu_w,
                            anchor_bottom: true,
                        },
                        palette,
                        |ui| {
                            for mode in [CommitMode::Tracked, CommitMode::Staged, CommitMode::All] {
                                if shadow_menu_row(
                                    ui,
                                    palette,
                                    mode.label(),
                                    mode.hint(),
                                    self.commit_mode == mode,
                                ) {
                                    picked = Some(mode);
                                }
                            }
                        },
                    );
                    if let Some(m) = picked {
                        self.commit_mode = m;
                        self.commit_menu_open = false;
                    } else if dismiss && !caret_clicked {
                        self.commit_menu_open = false;
                    }
                }
            });
        });

        action
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn spawn_checkout(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        sid: String,
        branch: String,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        self.busy = true;
        rt.spawn(async move {
            let res = rest.git_checkout(&sid, &branch).await;
            let _ = tx.send(GitDockEvent::OpFinished {
                session_id: sid,
                ok: res.is_ok(),
                message: match res {
                    Ok(()) => format!("Switched to {branch}."),
                    Err(e) => e.to_string(),
                },
                refresh: true,
                clear_commit_msg: false,
            });
            ctx.request_repaint();
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn_git_net_op(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        sid: String,
        op: u8,
        label: &'static str,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        self.busy = true;
        self.fetch_label = Some(label);
        rt.spawn(async move {
            let (ok, msg) = match op {
                0 => match rest.git_fetch(&sid).await {
                    Ok(()) => (true, "Fetched from the remote.".to_string()),
                    Err(e) => (false, e.to_string()),
                },
                1 => match rest.git_pull(&sid).await {
                    Ok(resp) => (resp.ok, resp.message),
                    Err(e) => (false, e.to_string()),
                },
                _ => match rest.git_push(&sid).await {
                    Ok(resp) => (resp.ok, resp.message),
                    Err(e) => (false, e.to_string()),
                },
            };
            let _ = tx.send(GitDockEvent::OpFinished {
                session_id: sid,
                ok,
                message: msg,
                refresh: true,
                clear_commit_msg: false,
            });
            ctx.request_repaint();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_stage(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        sid: String,
        paths: Vec<String>,
        staged: bool,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        self.busy = true;
        rt.spawn(async move {
            let res = rest.git_stage(&sid, &paths, staged).await;
            let _ = tx.send(GitDockEvent::OpFinished {
                session_id: sid,
                ok: res.is_ok(),
                message: match res {
                    Ok(()) => {
                        if staged {
                            "Staged selection.".into()
                        } else {
                            "Unstaged selection.".into()
                        }
                    }
                    Err(e) => e.to_string(),
                },
                refresh: true,
                clear_commit_msg: false,
            });
            ctx.request_repaint();
        });
    }

    fn spawn_commit(
        &mut self,
        rt: &Runtime,
        rest: RestClient,
        sid: String,
        tx: std_mpsc::Sender<GitDockEvent>,
        ctx: egui::Context,
    ) {
        self.busy = true;
        let msg = self.commit_msg.trim().to_string();
        let mode = self.commit_mode.as_api_mode().to_string();
        rt.spawn(async move {
            let res = rest.git_commit(&sid, &msg, &mode).await;
            let _ = tx.send(GitDockEvent::OpFinished {
                session_id: sid,
                ok: res.is_ok(),
                message: match res {
                    Ok(()) => "Commit created.".into(),
                    Err(e) => e.to_string(),
                },
                refresh: true,
                clear_commit_msg: true,
            });
            ctx.request_repaint();
        });
    }
}

fn split_filename_dir(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir),
        None => match path.rsplit_once('\\') {
            Some((dir, name)) => (name, dir),
            None => (path, ""),
        },
    }
}

fn draw_stage_checkbox(
    ui: &mut egui::Ui,
    path: &str,
    checked: bool,
    enabled: bool,
    p: &UiPalette,
) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    let resp = ui.interact(rect, ui.id().with(("stage_chk", path)), sense);
    let id_box = rect.shrink(0.5);
    if checked {
        ui.painter()
            .rect_filled(id_box, CornerRadius::same(3), p.acc32());
        let check_col = p.on_acc32();
        let a = Pos2::new(id_box.left() + 3.0, id_box.center().y + 0.5);
        let b = Pos2::new(id_box.left() + 6.0, id_box.bottom() - 3.5);
        let c = Pos2::new(id_box.right() - 2.5, id_box.top() + 3.5);
        ui.painter().add(egui::Shape::line(
            vec![a, b, c],
            Stroke::new(1.8_f32, check_col),
        ));
    } else {
        ui.painter()
            .rect_filled(id_box, CornerRadius::same(3), p.bg2_32());
        let border = if enabled && resp.hovered() {
            p.fg32()
        } else {
            p.mute32()
        };
        ui.painter().rect_stroke(
            id_box,
            CornerRadius::same(3),
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Inside,
        );
    }
    enabled && resp.clicked()
}

/// Draws a cohesive left-to-right `.split-btn`: `[icon? label | ▾]`.
fn draw_split_button(
    ui: &mut egui::Ui,
    p: &UiPalette,
    left_icon: Option<IconName>,
    label: &str,
    main_enabled: bool,
) -> (Rect, bool, bool) {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.5),
        p.fg32(),
    );
    let icon_pad = if left_icon.is_some() { 18.0 } else { 0.0 };
    let main_w = galley.size().x + icon_pad + 20.0;
    let caret_w = 24.0_f32;
    let total_w = main_w + 1.0 + caret_w;
    let h = 28.0_f32;

    let (full_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, h), Sense::hover());
    let main_rect = Rect::from_min_size(full_rect.min, Vec2::new(main_w, h));
    let div_x = main_rect.right();
    let caret_rect = Rect::from_min_size(
        Pos2::new(div_x + 1.0, full_rect.top()),
        Vec2::new(caret_w, h),
    );

    let main_resp = ui.interact(
        main_rect,
        ui.id().with(("split_main", label)),
        if main_enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let caret_resp = ui.interact(
        caret_rect,
        ui.id().with(("split_caret", label)),
        Sense::click(),
    );

    let border_col = if main_resp.hovered() || caret_resp.hovered() {
        p.mute32()
    } else {
        p.line32()
    };
    ui.painter()
        .rect_filled(full_rect, CornerRadius::same(5), p.bg2_32());
    if main_enabled && main_resp.hovered() {
        ui.painter()
            .rect_filled(main_rect, CornerRadius::same(4), p.bg3_32());
    }
    if caret_resp.hovered() {
        ui.painter()
            .rect_filled(caret_rect, CornerRadius::same(4), p.bg3_32());
    }
    ui.painter().rect_stroke(
        full_rect,
        CornerRadius::same(5),
        Stroke::new(1.0_f32, border_col),
        egui::StrokeKind::Inside,
    );
    ui.painter().line_segment(
        [
            Pos2::new(div_x, full_rect.top() + 1.0),
            Pos2::new(div_x, full_rect.bottom() - 1.0),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );

    let text_col = if main_enabled {
        p.fg32()
    } else {
        Color32::from_rgba_unmultiplied(p.mute.r, p.mute.g, p.mute.b, 150)
    };
    if let Some(ico) = left_icon {
        let ir = Rect::from_center_size(
            Pos2::new(main_rect.left() + 15.0, main_rect.center().y),
            Vec2::splat(13.0),
        );
        icons::draw_icon(ui.painter(), ir, ico, text_col);
    }
    let tx = main_rect.left() + if left_icon.is_some() { 26.0 } else { 10.0 };
    ui.painter().text(
        Pos2::new(tx, main_rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.5),
        text_col,
    );

    icons::draw_icon(
        ui.painter(),
        Rect::from_center_size(caret_rect.center(), Vec2::splat(11.0)),
        IconName::ChevronDown,
        if caret_resp.hovered() {
            p.fg32()
        } else {
            p.mute32()
        },
    );

    (full_rect, main_resp.clicked(), caret_resp.clicked())
}

#[derive(Clone, Copy)]
pub(crate) struct ShadowMenuSpec {
    pub anchor: Pos2,
    pub width: f32,
    pub anchor_bottom: bool,
}

/// Anchored popup menu matching `.split-menu` (`bg`, `1px mute`, `6px` radius, `4px 4px 0 acc` shadow).
pub(crate) fn show_shadow_menu(
    ctx: &egui::Context,
    id: egui::Id,
    spec: ShadowMenuSpec,
    p: &UiPalette,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> bool {
    let pivot = if spec.anchor_bottom {
        egui::Align2::LEFT_BOTTOM
    } else {
        egui::Align2::LEFT_TOP
    };
    let max_x = (ctx.screen_rect().right() - spec.width - 12.0).max(8.0);
    let clamped_anchor = Pos2::new(spec.anchor.x.clamp(8.0, max_x), spec.anchor.y.max(8.0));
    let area_resp = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(clamped_anchor)
        .pivot(pivot)
        .show(ctx, |ui| {
            let shadow_id = id.with("shadow");
            // Paint crisp 4px solid accent offset shadow behind container when prior rect is cached.
            if let Some(prev_rect) = ui.data(|d| d.get_temp::<Rect>(shadow_id)) {
                ui.painter().rect_filled(
                    prev_rect.translate(Vec2::splat(4.0)),
                    CornerRadius::same(6),
                    p.acc32(),
                );
            }
            let frame_resp = Frame::new()
                .fill(p.bg32())
                .stroke(Stroke::new(1.0_f32, p.mute32()))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(5))
                .show(ui, |ui| {
                    ui.set_min_width(spec.width);
                    ui.set_max_width(spec.width);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    add_contents(ui);
                })
                .response;
            ui.data_mut(|d| d.insert_temp(shadow_id, frame_resp.rect));
            frame_resp
        });
    area_resp.response.clicked_elsewhere() || ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

pub(crate) fn shadow_menu_row(
    ui: &mut egui::Ui,
    p: &UiPalette,
    label: &str,
    hint: &str,
    selected: bool,
) -> bool {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
    if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(4), p.bg3_32());
    }
    let lbl_col = if selected { p.acc32() } else { p.fg32() };
    ui.painter().text(
        Pos2::new(rect.left() + 8.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(12.5),
        lbl_col,
    );
    if !hint.is_empty() {
        ui.painter().text(
            Pos2::new(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            hint,
            egui::FontId::monospace(11.0),
            p.mute32(),
        );
    }
    resp.clicked()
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
