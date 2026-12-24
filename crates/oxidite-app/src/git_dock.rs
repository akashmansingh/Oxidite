//! Right-side Git Changes/History dock (`#chg`) and Left-sidebar Worktree browser (`#fsbox`)
//! transcoded 1-to-1 from `web/index.html`, `web/src/style.css`, and `web/src/main.ts`.

use crate::diff_pane::{self, DiffRow, FileViewerState};
use crate::icons::{self, IconName};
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
        res: Result<FsReadResponse, String>,
    },
    OpFinished {
        session_id: String,
        ok: bool,
        message: String,
        refresh: bool,
    },
}

#[derive(Default)]
pub struct GitDockState {
    pub active_tab: DockTab,
    pub commit_mode: CommitMode,
    pub commit_expanded: bool,
    pub loaded_session: Option<String>,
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
            self.status_banner = None;
        }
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
        self.file_viewer.close();
        rt.spawn(async move {
            let diff = rest
                .git_diff(&session_id, &path)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(GitDockEvent::DiffLoaded {
                session_id,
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
                    self.fs_root = f.root.clone();
                    self.dir_children.insert(f.root, f.entries);
                }
            }
            GitDockEvent::DiffLoaded {
                session_id,
                path,
                diff,
            } => {
                if active_sid != Some(session_id.as_str()) {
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
            GitDockEvent::FileReadLoaded { session_id, res } => {
                if active_sid != Some(session_id.as_str()) {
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
            GitDockEvent::OpFinished {
                session_id,
                ok,
                message,
                refresh,
            } => {
                if active_sid != Some(session_id.as_str()) {
                    return None;
                }
                self.busy = false;
                self.fetch_label = None;
                status_toast = Some(message.clone());
                self.status_banner = Some((ok, message));
                if ok {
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
                    ui.label(
                        RichText::new(&self.fs_root)
                            .monospace()
                            .strong()
                            .size(11.5)
                            .color(palette.fg32()),
                    );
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
            self.file_viewer.open_loading();
            out_action = Some(GitDockAction::EnsureDiffVisible);
            let r_c = r.clone();
            let s_c = sid.to_string();
            let tx_c = tx.clone();
            let ctx_c = ctx.clone();
            rt.spawn(async move {
                let res = r_c
                    .fs_read(&s_c, &file_path)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx_c.send(GitDockEvent::FileReadLoaded {
                    session_id: s_c,
                    res,
                });
                ctx_c.request_repaint();
            });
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
        active_sid: Option<&str>,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<GitDockEvent>,
        ctx: &egui::Context,
    ) -> Option<GitDockAction> {
        let mut action = None;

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
                    egui::FontId::proportional(13.5),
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

        if self.active_tab == DockTab::History {
            ScrollArea::vertical()
                .id_salt("oxidite-git-history")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if self.history.is_empty() {
                        Frame::new()
                            .inner_margin(Margin::symmetric(12, 12))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(if self.changes.is_repo {
                                        "No commit history yet."
                                    } else {
                                        "No Git repository detected in this directory."
                                    })
                                    .color(palette.mute32()),
                                );
                            });
                    } else {
                        for c in &self.history {
                            let (row_r, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 44.0),
                                Sense::hover(),
                            );
                            ui.painter().line_segment(
                                [
                                    Pos2::new(row_r.left(), row_r.bottom()),
                                    Pos2::new(row_r.right(), row_r.bottom()),
                                ],
                                Stroke::new(1.0_f32, palette.line32()),
                            );
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(row_r.shrink2(Vec2::new(12.0, 4.0))),
                                |ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(&c.subject)
                                                .size(12.5)
                                                .color(palette.fg32()),
                                        );
                                        ui.label(
                                            RichText::new(&c.hash)
                                                .monospace()
                                                .size(11.0)
                                                .color(palette.mute32()),
                                        );
                                    });
                                },
                            );
                        }
                    }
                });
            return None;
        }

        // Branchbar: [branch_icon current_branch ▾]  ...  [Fetch | ▾]
        let (br_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::hover());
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

                    let branch_w = (ui.available_width() - 96.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(branch_w, 26.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            let mut checkout_target = None;
                            egui::ComboBox::from_id_salt("oxidite-branch-menu")
                                .width(branch_w)
                                .selected_text(RichText::new(&cur_branch).monospace().size(12.5))
                                .show_ui(ui, |ui| {
                                    if self.branches.branches.is_empty() {
                                        ui.label(
                                            RichText::new("No branches available.")
                                                .color(palette.mute32()),
                                        );
                                    } else {
                                        for b in &self.branches.branches {
                                            if ui.selectable_label(b == &cur_branch, b).clicked()
                                                && b != &cur_branch
                                            {
                                                checkout_target = Some(b.clone());
                                            }
                                        }
                                    }
                                });
                            if let Some(target_branch) = checkout_target {
                                self.spawn_checkout(
                                    rt,
                                    r.clone(),
                                    sid.to_string(),
                                    target_branch,
                                    tx.clone(),
                                    ctx.clone(),
                                );
                            }
                        },
                    );

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Fetch split button matching .split-btn
                        Frame::new()
                            .fill(palette.bg2_32())
                            .stroke(Stroke::new(1.0_f32, palette.line32()))
                            .corner_radius(CornerRadius::same(5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let f_lbl = self.fetch_label.unwrap_or("Fetch");
                                    let main_btn = ui.add_enabled(
                                        !self.busy,
                                        egui::Button::new(RichText::new(f_lbl).size(12.0))
                                            .frame(false),
                                    );
                                    if main_btn.clicked() {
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
                                    ui.menu_button(
                                        RichText::new("▾").size(11.0).color(palette.mute32()),
                                        |ui| {
                                            if ui.button("Pull (--ff-only)").clicked() {
                                                ui.close_menu();
                                                self.spawn_git_net_op(
                                                    rt,
                                                    r.clone(),
                                                    sid.to_string(),
                                                    1,
                                                    "Pulling",
                                                    tx.clone(),
                                                    ctx.clone(),
                                                );
                                            }
                                            if ui.button("Push").clicked() {
                                                ui.close_menu();
                                                self.spawn_git_net_op(
                                                    rt,
                                                    r.clone(),
                                                    sid.to_string(),
                                                    2,
                                                    "Pushing",
                                                    tx.clone(),
                                                    ctx.clone(),
                                                );
                                            }
                                            if ui.button("Fetch remote").clicked() {
                                                ui.close_menu();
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
                                            if ui.button("Refresh status").clicked() {
                                                ui.close_menu();
                                                self.spawn_refresh(
                                                    rt,
                                                    r.clone(),
                                                    sid.to_string(),
                                                    tx.clone(),
                                                    ctx.clone(),
                                                );
                                            }
                                        },
                                    );
                                });
                            });
                    });
                });
            },
        );

        // Summary row: ↑ahead ↓behind +add -del  ...  Stage all
        let (total_add, total_del) = self.total_add_del();
        let all_staged =
            !self.changes.files.is_empty() && self.changes.files.iter().all(|f| f.staged);
        let (sr_rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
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
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let st_lbl = if all_staged {
                            "Unstage all"
                        } else {
                            "Stage all"
                        };
                        if !self.changes.files.is_empty()
                            && ui
                                .add_enabled(
                                    !self.busy,
                                    egui::Button::new(
                                        RichText::new(st_lbl).size(12.0).color(palette.mute32()),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                        {
                            self.spawn_stage(
                                rt,
                                r.clone(),
                                sid.to_string(),
                                Vec::new(),
                                !all_staged,
                                tx.clone(),
                                ctx.clone(),
                            );
                        }
                    });
                });
            },
        );

        // Bottom commitbox height reservation so file list scrolls cleanly above it
        let commit_h = if self.commit_expanded { 164.0 } else { 108.0 };
        let list_h = (ui.available_height() - commit_h).max(72.0);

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
                                        RichText::new("Working tree clean.")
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
                                Vec2::new(ui.available_width(), 40.0),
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
                                        let left_w = (ui.available_width() - 78.0).max(60.0);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(left_w, 32.0),
                                            Layout::top_down(Align::LEFT),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.y = 0.0;
                                                ui.label(
                                                    RichText::new(name)
                                                        .strong()
                                                        .size(13.0)
                                                        .color(palette.fg32()),
                                                );
                                                if !dir.is_empty() {
                                                    ui.label(
                                                        RichText::new(dir)
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(palette.mute32()),
                                                    );
                                                }
                                            },
                                        );

                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                let mut staged = f.staged;
                                                if ui.checkbox(&mut staged, "").changed() {
                                                    self.spawn_stage(
                                                        rt,
                                                        r.clone(),
                                                        sid.to_string(),
                                                        vec![f.path.clone()],
                                                        staged,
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

        // #commitbox at bottom of #chg
        let (cb_rect, _) = ui.allocate_exact_size(ui.available_size_before_wrap(), Sense::hover());
        ui.painter().rect_filled(cb_rect, 0, palette.bg32());
        ui.painter().line_segment(
            [
                Pos2::new(cb_rect.left(), cb_rect.top()),
                Pos2::new(cb_rect.right(), cb_rect.top()),
            ],
            Stroke::new(1.0_f32, palette.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(cb_rect.shrink2(Vec2::new(10.0, 8.0))),
            |ui| {
                ui.vertical(|ui| {
                    let rows = if self.commit_expanded { 7 } else { 3 };
                    ui.add(
                        TextEdit::multiline(&mut self.commit_msg)
                            .hint_text("Enter commit message")
                            .desired_rows(rows)
                            .desired_width(f32::INFINITY)
                            .frame(false)
                            .font(egui::TextStyle::Monospace),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Expand commitbox toggle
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

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Frame::new()
                            .fill(palette.bg2_32())
                            .stroke(Stroke::new(1.0_f32, palette.line32()))
                            .corner_radius(CornerRadius::same(5))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    let c_lbl = self.commit_mode.label();
                                    let commit_clicked = ui
                                        .add_enabled(
                                            !self.busy && !self.commit_msg.trim().is_empty(),
                                            egui::Button::new(
                                                RichText::new(c_lbl)
                                                    .size(12.0)
                                                    .color(palette.fg32()),
                                            )
                                            .frame(false),
                                        )
                                        .clicked();
                                    if commit_clicked {
                                        self.spawn_commit(
                                            rt,
                                            r.clone(),
                                            sid.to_string(),
                                            tx.clone(),
                                            ctx.clone(),
                                        );
                                    }

                                    ui.menu_button(
                                        RichText::new("▾").size(11.0).color(palette.mute32()),
                                        |ui| {
                                            for mode in [
                                                CommitMode::Tracked,
                                                CommitMode::Staged,
                                                CommitMode::All,
                                            ] {
                                                let selected = self.commit_mode == mode;
                                                let lbl =
                                                    format!("{}   ({})", mode.label(), mode.hint());
                                                if ui.selectable_label(selected, lbl).clicked() {
                                                    self.commit_mode = mode;
                                                    ui.close_menu();
                                                }
                                            }
                                        },
                                    );
                                });
                            });
                    });
                });
            },
        );

        action
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_checkout(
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
            });
            ctx.request_repaint();
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_git_net_op(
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
