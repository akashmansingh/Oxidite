//! Root `eframe::App` for Oxidite: exact 1-to-1 layout & behavior transcode of `web/`
//! (`#side` | `#term-pane` | `#diffpane`/`#filepane` | `#chg` + `#bar`), working seamlessly across
//! Windows, Linux, and macOS.

use crate::blocks::{BlockMeta, CommandBlockList};
use crate::composer::{ComposerContext, ComposerEvent, ComposerState};
use crate::diff_pane::{self, DiffPaneAction};
use crate::gateway::{self, GatewayBootstrap};
use crate::git_dock::{GitDockAction, GitDockEvent, GitDockState};
use crate::host_control;
use crate::icons::{self, IconAtlas, IconName};
use crate::input::{self, AppAction};
use crate::palette::{PaletteCommand, PaletteEntry, PaletteState};
use crate::project_banner::BannerAction;
use crate::settings_view::{SettingsBgEvent, SettingsSection, SettingsViewState};
use crate::split_tree::{DividerRect, PaneId, SplitAxis, SplitNode};
use crate::ssh_modal::{NewSessionModalState, NewSessionRequest};
use crate::terminal_view::{TerminalCanvas, TerminalRenderOpts};
use crate::theme_sync::{self, DesktopPrefs};
use crate::web_themes::{self, ALL_PALETTES, UiPalette};
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Order,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle, TextureOptions, Vec2,
};
use oxidite_client::{
    AttachmentUploadResponse, CreateShareResponse, LinkState, ProjectReport, RestClient,
    SessionClientConfig, SessionClientHandle, SessionEvent, SessionRecord, SessionTarget,
    TlsPolicy,
};
use oxidite_proto::{AttachMode, BackendSpec, SessionId, SessionState, TermSize};
use oxidite_theme::Theme;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum LeftRailTab {
    #[default]
    Workspaces,
    Worktree,
}

struct PromptState {
    kind: PromptKind,
    answers: Vec<String>,
}

enum PromptKind {
    HostKey { host: String, fingerprint: String },
    Auth { prompts: Vec<String> },
}

const DEFAULT_UI_ZOOM: f32 = 0.70;

struct PaneState {
    title: String,
    session_id: Option<SessionId>,
    canvas: TerminalCanvas,
    blocks: CommandBlockList,
    raw_override: bool,
    deferred_resize: Option<TermSize>,
    last_resize_ev: Option<Instant>,
    handle: Option<SessionClientHandle>,
    link: LinkState,
    session_state: SessionState,
    attach_mode: AttachMode,
    viewers_count: usize,
    error_banner: Option<String>,
    prompt: Option<PromptState>,
    bytes_rx: u64,
    is_ssh: bool,
    shell_kind: Option<String>,
    active_agent: Option<String>,
    project_report: Option<ProjectReport>,
    project_scan_loading: bool,
    last_scanned_cwd: Option<String>,
    banner_dismissed: bool,
    pending_startup_cmd: Option<String>,
}

struct TabWorkspace {
    tree: SplitNode,
    focused_pane: PaneId,
    zoomed: bool,
}

#[derive(Default)]
struct FindBarState {
    open: bool,
    query: String,
    match_idx: usize,
    total_matches: usize,
    focus_input: bool,
}

#[derive(Default)]
struct ShareModalState {
    open: bool,
    mode: String,
    ttl_secs: u64,
    busy: bool,
    error: Option<String>,
    shares: Vec<(String, String, u64)>,
}

struct ActivityItem {
    session_id: Option<String>,
    title: String,
    detail: String,
    state_kind: String,
}

enum AppMsg {
    GatewayReady(Result<GatewayBootstrap, String>),
    Session(PaneId, SessionEvent),
    RemoteSessions(Result<Vec<SessionRecord>, String>),
    GitDock(GitDockEvent),
    Composer(ComposerEvent),
    Settings(SettingsBgEvent),
    ShellsProbed(bool, bool),
    RemoteSettingsLoaded(oxidite_client::UserSettingsDto),
    WorktreeCreated(Result<(String, String, BackendSpec), String>),
    ShareCreated(Result<CreateShareResponse, String>),
    ShareRevoked(Result<String, String>),
    FilesChosenForAttach(Vec<PathBuf>),
    AttachmentUploaded(PaneId, Result<AttachmentUploadResponse, String>),
    ProjectScanned(PaneId, Option<String>, Result<ProjectReport, String>),
}

fn spawn_bridge<T: Send + 'static>(
    app_tx: std_mpsc::Sender<AppMsg>,
    map: impl Fn(T) -> AppMsg + Send + 'static,
) -> std_mpsc::Sender<T> {
    let (tx, rx) = std_mpsc::channel::<T>();
    std::thread::Builder::new()
        .name("oxidite-ui-bridge".into())
        .spawn(move || {
            while let Ok(ev) = rx.recv() {
                if app_tx.send(map(ev)).is_err() {
                    break;
                }
            }
        })
        .expect("failed to spawn bridge thread");
    tx
}

pub struct OxiditeApp {
    rt: Runtime,
    tx: std_mpsc::Sender<AppMsg>,
    rx: std_mpsc::Receiver<AppMsg>,
    git_tx: std_mpsc::Sender<GitDockEvent>,
    composer_tx: std_mpsc::Sender<ComposerEvent>,
    settings_tx: std_mpsc::Sender<SettingsBgEvent>,
    ctx: egui::Context,
    logo_tex: TextureHandle,
    setting_tex: TextureHandle,
    dot_grid_tex: TextureHandle,
    icon_atlas: IconAtlas,
    rib_more_open: bool,
    text_input_focused: bool,
    side_w_last: f32,
    chg_w_last: f32,

    bootstrap: Option<GatewayBootstrap>,
    rest: Option<RestClient>,
    gateway_error: Option<String>,
    pending_initial_spawn: bool,
    measured_term_size: TermSize,

    panes: HashMap<PaneId, PaneState>,
    tabs: Vec<TabWorkspace>,
    active_tab: usize,
    next_id: u64,

    prefs: DesktopPrefs,
    ui_zoom: f32,
    palette_theme: &'static UiPalette,
    vt_theme: Theme,

    left_rail: LeftRailTab,
    show_sidebar: bool,
    show_diff_pane: bool,
    show_git_dock: bool,
    focus_mode: bool,

    remote_sessions: Vec<SessionRecord>,
    last_sessions_poll: Instant,
    activity_log: VecDeque<ActivityItem>,

    git_dock: GitDockState,
    composer: ComposerState,
    new_modal: NewSessionModalState,
    find_bar: FindBarState,
    share_modal: ShareModalState,
    help_open: bool,
    palette: PaletteState,
    settings: SettingsViewState,
    toast: Option<(String, Instant)>,
    last_status_msg: String,
}

impl OxiditeApp {
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme_sync::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_zoom_factor(DEFAULT_UI_ZOOM);
        let prefs = DesktopPrefs::load_from_disk();
        let pal = prefs.palette();
        let vt_theme = pal.to_oxidite_theme();
        theme_sync::apply_web_palette_visuals(&cc.egui_ctx, pal);

        let logo_rgba = include_bytes!("../icons/icon-64.rgba");
        let logo_img = ColorImage::from_rgba_unmultiplied([64, 64], logo_rgba);
        let logo_tex =
            cc.egui_ctx
                .load_texture("oxidite-brand-logo", logo_img, TextureOptions::LINEAR);

        let setting_rgba = include_bytes!("../icons/setting-32.rgba");
        let setting_img = ColorImage::from_rgba_unmultiplied([32, 32], setting_rgba);
        let setting_tex =
            cc.egui_ctx
                .load_texture("oxidite-setting-icon", setting_img, TextureOptions::LINEAR);
        let mut dot_pixels = vec![Color32::TRANSPARENT; 18 * 18];
        for y in 8..=9 {
            for x in 8..=9 {
                dot_pixels[y * 18 + x] = Color32::WHITE;
            }
        }
        let dot_img = ColorImage {
            size: [18, 18],
            pixels: dot_pixels,
        };
        let dot_grid_tex = cc.egui_ctx.load_texture(
            "oxidite-empty-dots",
            dot_img,
            TextureOptions {
                magnification: egui::TextureFilter::Nearest,
                minification: egui::TextureFilter::Nearest,
                wrap_mode: egui::TextureWrapMode::Repeat,
                mipmap_mode: None,
            },
        );
        let icon_atlas = IconAtlas::load(&cc.egui_ctx);

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("oxidite-rt")
            .build()
            .expect("failed to build tokio runtime");

        let (tx, rx) = std_mpsc::channel();
        let git_tx = spawn_bridge(tx.clone(), AppMsg::GitDock);
        let composer_tx = spawn_bridge(tx.clone(), AppMsg::Composer);
        let settings_tx = spawn_bridge(tx.clone(), AppMsg::Settings);

        let boot_tx = tx.clone();
        let boot_ctx = cc.egui_ctx.clone();
        rt.spawn(async move {
            let res = gateway::ensure_local_gateway().await;
            let _ = boot_tx.send(AppMsg::GatewayReady(res));
            boot_ctx.request_repaint();
        });

        Self {
            rt,
            tx,
            rx,
            git_tx,
            composer_tx,
            settings_tx,
            ctx: cc.egui_ctx.clone(),
            logo_tex,
            setting_tex,
            dot_grid_tex,
            icon_atlas,
            rib_more_open: false,
            text_input_focused: false,
            side_w_last: 240.0,
            chg_w_last: 275.0,
            bootstrap: None,
            rest: None,
            gateway_error: None,
            pending_initial_spawn: false,
            measured_term_size: TermSize { rows: 28, cols: 90 },
            panes: HashMap::new(),
            tabs: Vec::new(),
            active_tab: 0,
            next_id: 1,
            prefs,
            ui_zoom: DEFAULT_UI_ZOOM,
            palette_theme: pal,
            vt_theme,
            left_rail: LeftRailTab::Workspaces,
            show_sidebar: true,
            show_diff_pane: false,
            show_git_dock: true,
            focus_mode: false,
            remote_sessions: Vec::new(),
            last_sessions_poll: Instant::now() - Duration::from_secs(10),
            activity_log: VecDeque::with_capacity(64),
            git_dock: GitDockState::default(),
            composer: ComposerState::default(),
            new_modal: NewSessionModalState::default(),
            find_bar: FindBarState::default(),
            share_modal: ShareModalState {
                mode: "viewer".to_string(),
                ttl_secs: 3600,
                ..Default::default()
            },
            help_open: false,
            palette: PaletteState::default(),
            settings: SettingsViewState {
                section: SettingsSection::Appearance,
                ..Default::default()
            },
            toast: None,
            last_status_msg: "Connecting to Oxidite gateway…".to_string(),
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn push_activity(
        &mut self,
        session_id: Option<String>,
        title: impl Into<String>,
        detail: impl Into<String>,
        state_kind: impl Into<String>,
    ) {
        if self.activity_log.len() >= 60 {
            self.activity_log.pop_front();
        }
        self.activity_log.push_back(ActivityItem {
            session_id,
            title: title.into(),
            detail: detail.into(),
            state_kind: state_kind.into(),
        });
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        self.last_status_msg = s.clone();
        self.toast = Some((s, Instant::now() + Duration::from_secs(4)));
    }

    fn set_theme_by_name(&mut self, name: &str) {
        let pal = web_themes::palette_by_id(name);
        self.prefs.theme_name = pal.id.to_string();
        self.palette_theme = pal;
        self.vt_theme = pal.to_oxidite_theme();
        theme_sync::apply_web_palette_visuals(&self.ctx, pal);
        self.prefs.save_to_disk();
    }

    fn active_pane_id(&self) -> Option<PaneId> {
        self.tabs.get(self.active_tab).map(|t| t.focused_pane)
    }

    fn active_pane(&self) -> Option<&PaneState> {
        self.active_pane_id().and_then(|id| self.panes.get(&id))
    }

    fn active_pane_mut(&mut self) -> Option<&mut PaneState> {
        self.active_pane_id().and_then(|id| self.panes.get_mut(&id))
    }

    fn initial_pane_size(&self) -> TermSize {
        self.active_pane()
            .map_or(self.measured_term_size, |p| p.canvas.current_size())
    }

    fn spawn_pane(&mut self, target: SessionTarget, label: &str, size: TermSize) -> Option<PaneId> {
        let boot = self.bootstrap.as_ref()?;
        let is_ssh = matches!(
            &target,
            SessionTarget::Create {
                backend: BackendSpec::Ssh { .. },
                ..
            }
        );
        let shell_kind = match &target {
            SessionTarget::Create {
                backend: BackendSpec::LocalPty { shell: Some(s), .. },
                ..
            } if s.eq_ignore_ascii_case("SystemPowerShell") => Some("powershell".to_string()),
            _ => None,
        };

        let cfg = match SessionClientConfig::from_base_url(
            &boot.base_url,
            TlsPolicy::Plain,
            boot.token.clone(),
            target.clone(),
            size,
        ) {
            Ok(c) => c,
            Err(e) => {
                self.gateway_error = Some(e.to_string());
                return None;
            }
        };

        let pane_id = self.alloc_id();
        let initial_sid = match target {
            SessionTarget::Attach { session_id, .. } => Some(session_id),
            SessionTarget::Create { .. } => None,
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let handle = {
            let _guard = self.rt.enter();
            let (h, mut event_rx) = SessionClientHandle::spawn(cfg);
            self.rt.spawn(async move {
                while let Some(ev) = event_rx.recv().await {
                    if tx.send(AppMsg::Session(pane_id, ev)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
            h
        };

        self.panes.insert(
            pane_id,
            PaneState {
                title: label.to_string(),
                session_id: initial_sid,
                canvas: TerminalCanvas::new(size.cols, size.rows),
                blocks: CommandBlockList::default(),
                raw_override: false,
                deferred_resize: None,
                last_resize_ev: None,
                handle: Some(handle),
                link: LinkState::Connecting,
                session_state: SessionState::Starting,
                attach_mode: AttachMode::Writer,
                viewers_count: 0,
                error_banner: None,
                prompt: None,
                bytes_rx: 0,
                is_ssh,
                shell_kind,
                active_agent: None,
                project_report: None,
                project_scan_loading: false,
                last_scanned_cwd: None,
                banner_dismissed: false,
                pending_startup_cmd: None,
            },
        );
        Some(pane_id)
    }

    fn spawn_new_tab_target(&mut self, target: SessionTarget, label: &str) {
        self.spawn_new_tab_target_with_cmd(target, label, None);
    }

    fn spawn_new_tab_target_with_cmd(
        &mut self,
        target: SessionTarget,
        label: &str,
        startup_cmd: Option<String>,
    ) {
        let size = match &target {
            SessionTarget::Create { size, .. } => *size,
            SessionTarget::Attach { .. } => self.initial_pane_size(),
        };
        let Some(pane_id) = self.spawn_pane(target, label, size) else {
            return;
        };
        if let Some(cmd) = startup_cmd
            && let Some(pane) = self.panes.get_mut(&pane_id)
        {
            pane.pending_startup_cmd = Some(cmd);
            pane.banner_dismissed = true;
        }
        let new_tab = TabWorkspace {
            tree: SplitNode::Leaf(pane_id),
            focused_pane: pane_id,
            zoomed: false,
        };
        if self.prefs.new_tab_position == "afterCurrent" && !self.tabs.is_empty() {
            let insert_at = (self.active_tab + 1).min(self.tabs.len());
            self.tabs.insert(insert_at, new_tab);
            self.active_tab = insert_at;
        } else {
            self.tabs.push(new_tab);
            self.active_tab = self.tabs.len() - 1;
        }
        self.poll_sessions_now();
    }

    fn spawn_local_tab(&mut self) {
        let size = self.initial_pane_size();
        self.spawn_new_tab_target(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: None,
                    cwd: None,
                },
                size,
            },
            "shell",
        );
    }

    fn start_requested_session(&mut self, req: NewSessionRequest) {
        if let Some(ref branch) = req.worktree_branch {
            if let (Some(r), Some(sid)) = (
                self.rest.clone(),
                self.active_pane()
                    .and_then(|p| p.session_id.map(|id| id.to_string())),
            ) {
                let b = branch.clone();
                let backend = req.backend;
                let tx = self.tx.clone();
                let ctx = self.ctx.clone();
                self.set_toast(format!("Creating worktree '{b}'…"));
                self.rt.spawn(async move {
                    let res = match r.git_worktree(&sid, &b).await {
                        Ok(wt) => {
                            let updated = match backend {
                                BackendSpec::LocalPty { shell, .. } => BackendSpec::LocalPty {
                                    shell,
                                    cwd: Some(wt.path.clone()),
                                },
                                other => other,
                            };
                            Ok((wt.path, wt.branch, updated))
                        }
                        Err(e) => Err(e.to_string()),
                    };
                    let _ = tx.send(AppMsg::WorktreeCreated(res));
                    ctx.request_repaint();
                });
                return;
            }
            self.set_toast("Open a session in a Git folder first to branch a worktree.");
        }

        let size = self.initial_pane_size();
        self.spawn_new_tab_target_with_cmd(
            SessionTarget::Create {
                backend: req.backend,
                size,
            },
            &req.label,
            req.startup_command,
        );
    }

    fn split_active_pane(&mut self, axis: SplitAxis) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            self.spawn_local_tab();
            return;
        };
        let target_pane = tab.focused_pane;
        let (cur_size, cur_cwd) = self
            .panes
            .get(&target_pane)
            .map(|p| {
                (
                    p.canvas.current_size(),
                    (!p.is_ssh)
                        .then(|| {
                            p.canvas
                                .terminal
                                .cwd
                                .as_ref()
                                .map(|c| c.display().to_string())
                        })
                        .flatten(),
                )
            })
            .unwrap_or((self.measured_term_size, None));
        let half_size = match axis {
            SplitAxis::Horizontal => TermSize {
                rows: cur_size.rows,
                cols: (cur_size.cols / 2).max(20),
            },
            SplitAxis::Vertical => TermSize {
                rows: (cur_size.rows / 2).max(5),
                cols: cur_size.cols,
            },
        };
        let label = cur_cwd
            .as_deref()
            .and_then(|c| c.rsplit(['/', '\\']).find(|s| !s.is_empty()))
            .unwrap_or("shell")
            .to_owned();
        let Some(new_pane_id) = self.spawn_pane(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: None,
                    cwd: cur_cwd,
                },
                size: half_size,
            },
            &label,
            half_size,
        ) else {
            return;
        };
        if let Some(tab_mut) = self.tabs.get_mut(self.active_tab)
            && tab_mut.tree.split_leaf(target_pane, new_pane_id, axis)
        {
            tab_mut.focused_pane = new_pane_id;
            tab_mut.zoomed = false;
        }
        self.poll_sessions_now();
    }

    /// Suspends the open session (`detach`, keeping backend process running on gateway).
    fn suspend_tab_by_session(&mut self, sid: SessionId) {
        let mut target_tab = None;
        for (idx, tab) in self.tabs.iter().enumerate() {
            let mut leaves = Vec::new();
            tab.tree.collect_leaves(&mut leaves);
            if leaves
                .iter()
                .any(|pid| self.panes.get(pid).and_then(|p| p.session_id) == Some(sid))
            {
                target_tab = Some(idx);
                break;
            }
        }
        if let Some(idx) = target_tab {
            let tab = self.tabs.remove(idx);
            let mut leaves = Vec::new();
            tab.tree.collect_leaves(&mut leaves);
            for pid in leaves {
                if let Some(p) = self.panes.remove(&pid)
                    && let Some(h) = p.handle
                {
                    self.rt.spawn(async move {
                        let _ = h.detach().await;
                    });
                }
            }
            if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
                self.active_tab = self.tabs.len() - 1;
            }
            self.set_toast("Session kept running in background");
            self.poll_sessions_now();
        }
    }

    fn close_pane(&mut self, tab_idx: usize, pane_id: PaneId) {
        let Some(pane) = self.panes.remove(&pane_id) else {
            return;
        };
        if let Some(h) = pane.handle {
            self.rt.spawn(async move {
                let _ = h.kill().await;
            });
        }
        if let Some(tab) = self.tabs.get_mut(tab_idx) {
            let tree = std::mem::replace(&mut tab.tree, SplitNode::Leaf(0));
            let (_, maybe_new_tree) = tree.remove_leaf(pane_id);
            if let Some(new_tree) = maybe_new_tree {
                tab.tree = new_tree;
                if tab.focused_pane == pane_id {
                    tab.focused_pane = tab.tree.first_leaf();
                }
                self.poll_sessions_now();
                return;
            }
        }
        if tab_idx < self.tabs.len() {
            self.tabs.remove(tab_idx);
            if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
                self.active_tab = self.tabs.len() - 1;
            }
        }
        self.poll_sessions_now();
    }

    fn close_tab(&mut self, tab_idx: usize) {
        if tab_idx >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(tab_idx);
        let mut leaves = Vec::new();
        tab.tree.collect_leaves(&mut leaves);
        for pid in leaves {
            if let Some(p) = self.panes.remove(&pid)
                && let Some(h) = p.handle
            {
                self.rt.spawn(async move {
                    let _ = h.kill().await;
                });
            }
        }
        if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.poll_sessions_now();
    }

    fn focus_next_pane(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };
        let mut leaves = Vec::new();
        tab.tree.collect_leaves(&mut leaves);
        if leaves.len() <= 1 {
            return;
        }
        if let Some(pos) = leaves.iter().position(|id| *id == tab.focused_pane) {
            tab.focused_pane = leaves[(pos + 1) % leaves.len()];
        }
    }

    fn spawn_project_scan_for_pane(&mut self, pane_id: PaneId) {
        let Some(rest) = self.rest.clone() else {
            return;
        };
        let (sid, cwd_key, is_ssh) = {
            let Some(pane) = self.panes.get_mut(&pane_id) else {
                return;
            };
            let Some(sid) = pane.session_id.map(|id| id.to_string()) else {
                return;
            };
            let cwd_key = pane
                .canvas
                .terminal
                .cwd
                .as_ref()
                .map(|c| c.display().to_string());
            if pane.is_ssh {
                return;
            }
            pane.project_scan_loading = true;
            pane.last_scanned_cwd = cwd_key.clone();
            (sid, cwd_key, pane.is_ssh)
        };
        if is_ssh {
            return;
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            let res = rest.project_scan(&sid).await.map_err(|e| e.to_string());
            let _ = tx.send(AppMsg::ProjectScanned(pane_id, cwd_key, res));
            ctx.request_repaint();
        });
    }

    fn poll_sessions_now(&mut self) {
        let Some(ref r) = self.rest else {
            return;
        };
        self.last_sessions_poll = Instant::now();
        let r_c = r.clone();
        let tx_c = self.tx.clone();
        let ctx_c = self.ctx.clone();
        self.rt.spawn(async move {
            let res = r_c.list_sessions().await.map_err(|e| e.to_string());
            let _ = tx_c.send(AppMsg::RemoteSessions(res));
            ctx_c.request_repaint();
        });
    }

    fn attach_or_focus_session(&mut self, rec: &SessionRecord) {
        let Ok(sid) = Uuid::parse_str(&rec.id) else {
            return;
        };
        for (t_idx, tab) in self.tabs.iter_mut().enumerate() {
            let mut leaves = Vec::new();
            tab.tree.collect_leaves(&mut leaves);
            for pid in leaves {
                if self.panes.get(&pid).and_then(|p| p.session_id) == Some(sid) {
                    self.active_tab = t_idx;
                    tab.focused_pane = pid;
                    return;
                }
            }
        }
        let label = rec
            .agent_label
            .clone()
            .or_else(|| rec.label.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "shell".to_string());
        self.spawn_new_tab_target(
            SessionTarget::Attach {
                session_id: sid,
                mode: AttachMode::Writer,
                last_offset: None,
            },
            &label,
        );
    }

    fn send_to_active(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(pane) = self.active_pane()
            && let Some(ref h) = pane.handle
        {
            let _ = h.try_input(bytes);
        }
    }

    fn upload_files_to_active(&mut self, paths: Vec<PathBuf>) {
        let (Some(pane_id), Some(sid), Some(rest)) = (
            self.active_pane_id(),
            self.active_pane()
                .and_then(|p| p.session_id.map(|id| id.to_string())),
            self.rest.clone(),
        ) else {
            self.set_toast("Open an active session before attaching files.");
            return;
        };
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.rt.spawn(async move {
            for p in paths {
                let filename = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("attachment.bin")
                    .to_string();
                let res = match tokio::fs::read(&p).await {
                    Ok(bytes) => rest
                        .upload_attachment(&sid, &filename, &bytes)
                        .await
                        .map_err(|e| e.to_string()),
                    Err(e) => Err(format!("Failed reading {filename}: {e}")),
                };
                let _ = tx.send(AppMsg::AttachmentUploaded(pane_id, res));
                ctx.request_repaint();
            }
        });
    }

    fn spawn_native_attach_picker(&self) {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let paths = pick_files_native();
            if !paths.is_empty() {
                let _ = tx.send(AppMsg::FilesChosenForAttach(paths));
                ctx.request_repaint();
            }
        });
    }

    fn drain_messages(&mut self) {
        const MAX_MSGS_PER_FRAME: usize = 256;
        const MAX_DRAIN_TIME: Duration = Duration::from_millis(8);
        let active_sid = self
            .active_pane()
            .and_then(|p| p.session_id.map(|id| id.to_string()));
        let started = Instant::now();
        let mut processed = 0usize;

        while let Ok(msg) = self.rx.try_recv() {
            processed += 1;
            match msg {
                AppMsg::GatewayReady(Ok(boot)) => {
                    self.gateway_error = None;
                    let r_opt = RestClient::new(
                        boot.base_url.as_str(),
                        TlsPolicy::Plain,
                        Some(boot.token.clone()),
                    )
                    .ok();
                    if let Some(ref r) = r_opt {
                        let r_c = r.clone();
                        let tx_c = self.tx.clone();
                        let ctx_c = self.ctx.clone();
                        self.rt.spawn(async move {
                            if let Ok(shells) = r_c.list_shells().await {
                                let local = shells.iter().any(|s| s.id == "local" && s.available);
                                let ps = shells.iter().any(|s| s.id == "powershell" && s.available);
                                let _ = tx_c.send(AppMsg::ShellsProbed(local, ps));
                                ctx_c.request_repaint();
                            }
                            if let Ok(dto) = r_c.get_settings().await {
                                let _ = tx_c.send(AppMsg::RemoteSettingsLoaded(dto));
                                ctx_c.request_repaint();
                            }
                        });
                    }
                    self.rest = r_opt;
                    self.bootstrap = Some(boot);
                    self.last_status_msg = "Gateway connected".to_string();
                    self.push_activity(None, "gateway", "Connected", "Running");
                    if self.tabs.is_empty() {
                        self.pending_initial_spawn = true;
                    }
                    self.poll_sessions_now();
                }
                AppMsg::GatewayReady(Err(err)) => {
                    self.gateway_error = Some(err.clone());
                    self.last_status_msg = err.clone();
                    self.push_activity(None, "gateway", err, "Failed");
                }
                AppMsg::Session(pane_id, event) => {
                    let mut activity_entry: Option<(Option<String>, String, String, String)> = None;
                    let mut created_sid = None;
                    let mut startup_dispatch: Option<(SessionClientHandle, TermSize, String)> =
                        None;
                    let mut trigger_scan = false;
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        let pane_sid_str = pane.session_id.map(|id| id.to_string());
                        match &event {
                            SessionEvent::LinkChanged(LinkState::Connected) => {
                                activity_entry = Some((
                                    pane_sid_str.clone(),
                                    pane.title.clone(),
                                    "Connected".into(),
                                    "Running".into(),
                                ));
                            }
                            SessionEvent::LinkChanged(LinkState::Retrying { attempt }) => {
                                activity_entry = Some((
                                    pane_sid_str.clone(),
                                    pane.title.clone(),
                                    format!("Reconnecting (#{attempt})"),
                                    "Reconnecting".into(),
                                ));
                            }
                            SessionEvent::Created(id) => {
                                created_sid = Some(id.to_string());
                                trigger_scan = !pane.is_ssh;
                                if let (Some(cmd), Some(h)) =
                                    (pane.pending_startup_cmd.take(), pane.handle.clone())
                                {
                                    startup_dispatch = Some((h, pane.canvas.current_size(), cmd));
                                }
                            }
                            SessionEvent::Attached { .. } => {
                                trigger_scan = !pane.is_ssh && pane.project_report.is_none();
                                if let (Some(cmd), Some(h)) =
                                    (pane.pending_startup_cmd.take(), pane.handle.clone())
                                {
                                    startup_dispatch = Some((h, pane.canvas.current_size(), cmd));
                                }
                            }
                            SessionEvent::Error { message, .. } => {
                                activity_entry = Some((
                                    pane_sid_str.clone(),
                                    pane.title.clone(),
                                    message.clone(),
                                    "Failed".into(),
                                ));
                            }
                            SessionEvent::Exit { code } => {
                                activity_entry = Some((
                                    pane_sid_str.clone(),
                                    pane.title.clone(),
                                    format!("Exited ({code:?})"),
                                    "Exited".into(),
                                ));
                            }
                            _ => {}
                        }
                        apply_session_event(pane, event);
                    }
                    if let Some((handle, sz, cmd)) = startup_dispatch {
                        self.rt.spawn(async move {
                            let _ = handle.resize(sz).await;
                            tokio::time::sleep(Duration::from_millis(120)).await;
                            let _ = handle.input(cmd.into_bytes()).await;
                        });
                    }
                    if trigger_scan {
                        self.spawn_project_scan_for_pane(pane_id);
                    }
                    if let Some((sid_o, title, det, kind)) = activity_entry {
                        self.push_activity(sid_o, title, det, kind);
                    }
                    if let Some(new_sid) = created_sid {
                        self.poll_sessions_now();
                        if (self.show_git_dock || self.left_rail == LeftRailTab::Worktree)
                            && active_sid.as_deref() == Some(new_sid.as_str())
                            && let Some(ref r) = self.rest
                        {
                            self.git_dock.spawn_refresh(
                                &self.rt,
                                r.clone(),
                                new_sid,
                                self.git_tx.clone(),
                                self.ctx.clone(),
                            );
                        }
                    }
                }
                AppMsg::RemoteSessions(Ok(list)) => {
                    let mut panes_to_rescan: Vec<PaneId> = Vec::new();
                    let mut agent_resizes: Vec<(SessionClientHandle, TermSize)> = Vec::new();
                    for s in &list {
                        let Ok(uid) = Uuid::parse_str(&s.id) else {
                            continue;
                        };
                        for (&pid, pane) in &mut self.panes {
                            if pane.session_id == Some(uid) {
                                let was_agent = pane.active_agent.is_some();
                                pane.active_agent = s.active_agent.clone();
                                if !was_agent
                                    && pane.active_agent.is_some()
                                    && let Some(ref h) = pane.handle
                                {
                                    // Immediately sync exact viewport size when a coding agent starts.
                                    agent_resizes.push((h.clone(), pane.canvas.current_size()));
                                }
                                pane.shell_kind = s.shell_kind.clone();
                                if let Some(ref ag_lbl) = s.agent_label {
                                    pane.title = ag_lbl.clone();
                                } else if let Some(ref lbl) = s.label
                                    && !lbl.trim().is_empty()
                                {
                                    pane.title = lbl.clone();
                                }
                                if let Some(ref srv_cwd) = s.cwd
                                    && !srv_cwd.trim().is_empty()
                                {
                                    let prev = pane
                                        .canvas
                                        .terminal
                                        .cwd
                                        .as_ref()
                                        .map(|c| c.display().to_string());
                                    if prev.as_deref() != Some(srv_cwd.as_str()) {
                                        pane.canvas.terminal.cwd = Some(PathBuf::from(srv_cwd));
                                        if !pane.is_ssh {
                                            panes_to_rescan.push(pid);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    for (handle, sz) in agent_resizes {
                        self.rt.spawn(async move {
                            let _ = handle.resize(sz).await;
                        });
                    }
                    for pid in panes_to_rescan {
                        self.spawn_project_scan_for_pane(pid);
                    }
                    self.remote_sessions = list;
                }
                AppMsg::RemoteSessions(Err(_)) => {}
                AppMsg::GitDock(ev) => {
                    if let Some(toast) = self.git_dock.apply_event(
                        ev,
                        active_sid.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        &self.git_tx,
                        &self.ctx,
                    ) {
                        self.set_toast(toast);
                    }
                }
                AppMsg::Composer(ev) => {
                    self.composer.apply_event(ev);
                }
                AppMsg::Settings(ev) => {
                    let restarted = self.settings.apply_event(
                        ev,
                        &self.rt,
                        self.rest.as_ref(),
                        &self.settings_tx,
                        &self.ctx,
                    );
                    if restarted {
                        let boot_tx = self.tx.clone();
                        let boot_ctx = self.ctx.clone();
                        self.rt.spawn(async move {
                            let res = gateway::ensure_local_gateway().await;
                            let _ = boot_tx.send(AppMsg::GatewayReady(res));
                            boot_ctx.request_repaint();
                        });
                    }
                }
                AppMsg::ShellsProbed(local, ps) => {
                    self.new_modal.local_available = local;
                    self.new_modal.powershell_available = ps;
                }
                AppMsg::RemoteSettingsLoaded(dto) => {
                    self.prefs.apply_server_dto(&dto);
                    let pal = self.prefs.palette();
                    self.palette_theme = pal;
                    self.vt_theme = pal.to_oxidite_theme();
                    theme_sync::apply_web_palette_visuals(&self.ctx, pal);
                    self.prefs.save_to_disk();
                }
                AppMsg::WorktreeCreated(Ok((path, branch, backend))) => {
                    self.set_toast(format!("Worktree '{branch}' ready"));
                    let label = path
                        .rsplit(['/', '\\'])
                        .find(|s| !s.is_empty())
                        .unwrap_or(&branch)
                        .to_string();
                    let size = self.initial_pane_size();
                    self.spawn_new_tab_target(SessionTarget::Create { backend, size }, &label);
                }
                AppMsg::WorktreeCreated(Err(e)) => {
                    self.set_toast(format!("Worktree failed: {e}"));
                }
                AppMsg::ShareCreated(Ok(resp)) => {
                    self.share_modal.busy = false;
                    let base = self
                        .bootstrap
                        .as_ref()
                        .map(|b| b.base_url.as_str().trim_end_matches('/'))
                        .unwrap_or("http://127.0.0.1:3030");
                    let sid = active_sid.as_deref().unwrap_or("");
                    let url = format!("{base}/#token={}&session={sid}", resp.token);
                    self.ctx.copy_text(url.clone());
                    self.share_modal.shares.insert(
                        0,
                        (
                            resp.token,
                            format!("{} | {url}", resp.mode),
                            resp.expires_in_secs,
                        ),
                    );
                    self.set_toast("Share link generated & copied to clipboard");
                }
                AppMsg::ShareCreated(Err(e)) => {
                    self.share_modal.busy = false;
                    self.share_modal.error = Some(e);
                }
                AppMsg::ShareRevoked(Ok(tok)) => {
                    self.share_modal.shares.retain(|(t, _, _)| t != &tok);
                    self.set_toast("Share link revoked");
                }
                AppMsg::ShareRevoked(Err(e)) => {
                    self.share_modal.error = Some(e);
                }
                AppMsg::FilesChosenForAttach(paths) => {
                    self.upload_files_to_active(paths);
                }
                AppMsg::AttachmentUploaded(pid, Ok(att)) => {
                    let quoted = quote_shell_path(&att.path);
                    if self.composer.visible {
                        if !self.composer.buffer.is_empty() && !self.composer.buffer.ends_with(' ')
                        {
                            self.composer.buffer.push(' ');
                        }
                        self.composer.buffer.push_str(&quoted);
                    } else if let Some(pane) = self.panes.get(&pid)
                        && let Some(ref h) = pane.handle
                    {
                        let handle = h.clone();
                        let bytes = format!("{quoted} ").into_bytes();
                        self.rt.spawn(async move {
                            let _ = handle.input(bytes).await;
                        });
                    }
                    self.set_toast(format!("Attached {}", att.filename));
                }
                AppMsg::AttachmentUploaded(_, Err(e)) => {
                    self.set_toast(format!("Attach failed: {e}"));
                }
                AppMsg::ProjectScanned(pid, cwd_key, res) => {
                    if let Some(pane) = self.panes.get_mut(&pid)
                        && pane.last_scanned_cwd == cwd_key
                    {
                        pane.project_scan_loading = false;
                        if let Ok(report) = res {
                            pane.project_report = Some(report);
                        }
                    }
                }
            }
            if processed >= MAX_MSGS_PER_FRAME || started.elapsed() >= MAX_DRAIN_TIME {
                self.ctx.request_repaint();
                break;
            }
        }
    }

    fn execute_action(&mut self, act: AppAction, ctx: &egui::Context) {
        match act {
            AppAction::CopySelection => {
                if let Some(pane) = self.active_pane()
                    && let Some(text) = pane.canvas.selected_text()
                {
                    ctx.copy_text(text);
                    self.set_toast("Copied selection");
                }
            }
            AppAction::PasteClipboard => {
                let active_is_raw = self.active_pane().is_some_and(|pane| {
                    pane.raw_override || pane.canvas.alt_screen() || pane.active_agent.is_some()
                }) || !self.composer.visible;
                if !active_is_raw
                    && !self.find_bar.open
                    && !self.git_dock.commit_msg_focused
                    && let Some(pid) = self.active_pane_id()
                {
                    ctx.memory_mut(|m| m.request_focus(ComposerState::editor_id(pid)));
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            AppAction::NewTab => self.spawn_local_tab(),
            AppAction::OpenNewSessionModal => {
                let cwd = self
                    .active_pane()
                    .and_then(|p| p.canvas.terminal.cwd.as_ref())
                    .map(|p| p.display().to_string());
                self.new_modal.open_local(cwd.as_deref());
            }
            AppAction::CloseTab => {
                if let Some(tab) = self.tabs.get(self.active_tab) {
                    let pid = tab.focused_pane;
                    self.close_pane(self.active_tab, pid);
                }
            }
            AppAction::SplitHorizontal => self.split_active_pane(SplitAxis::Horizontal),
            AppAction::SplitVertical => self.split_active_pane(SplitAxis::Vertical),
            AppAction::ToggleZoomPane => {
                self.focus_mode = !self.focus_mode;
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.zoomed = self.focus_mode;
                }
            }
            AppAction::NextPane => self.focus_next_pane(),
            AppAction::ToggleCommandPalette => self.palette.toggle(),
            AppAction::ToggleSidebar => self.show_sidebar = !self.show_sidebar,
            AppAction::ToggleDiffPane => {
                self.show_diff_pane = !self.show_diff_pane;
            }
            AppAction::ToggleGitPanel => {
                self.show_git_dock = !self.show_git_dock;
                if self.show_git_dock
                    && let (Some(sid), Some(r)) = (
                        self.active_pane()
                            .and_then(|p| p.session_id.map(|id| id.to_string())),
                        self.rest.as_ref(),
                    )
                {
                    self.git_dock.spawn_refresh(
                        &self.rt,
                        r.clone(),
                        sid,
                        self.git_tx.clone(),
                        self.ctx.clone(),
                    );
                }
            }
            AppAction::ToggleComposer => {
                if let Some(pid) = self.active_pane_id()
                    && let Some(pane) = self.panes.get_mut(&pid)
                {
                    let currently_raw = pane.raw_override
                        || pane.canvas.alt_screen()
                        || pane.active_agent.is_some()
                        || !self.composer.visible;
                    if currently_raw {
                        pane.raw_override = false;
                        self.composer.visible = true;
                        self.composer.request_focus = true;
                        pane.blocks.sync_from_terminal(&pane.canvas);
                    } else {
                        pane.raw_override = true;
                        self.composer.visible = false;
                    }
                } else {
                    self.composer.visible = !self.composer.visible;
                }
            }
            AppAction::SearchScrollback => {
                self.find_bar.open = !self.find_bar.open;
                if self.find_bar.open {
                    self.find_bar.focus_input = true;
                }
            }
            AppAction::OpenHelp => {
                self.help_open = !self.help_open;
            }
            AppAction::OpenSettings => {
                self.settings.open_section(
                    SettingsSection::Appearance,
                    &self.rt,
                    self.rest.as_ref(),
                    &self.settings_tx,
                    ctx,
                );
            }
            AppAction::ZoomIn => {
                self.ui_zoom = (self.ui_zoom + 0.05).clamp(0.50, 1.50);
                ctx.set_zoom_factor(self.ui_zoom);
                self.set_toast(format!("Zoom {}%", (self.ui_zoom * 100.0).round() as u32));
            }
            AppAction::ZoomOut => {
                self.ui_zoom = (self.ui_zoom - 0.05).clamp(0.50, 1.50);
                ctx.set_zoom_factor(self.ui_zoom);
                self.set_toast(format!("Zoom {}%", (self.ui_zoom * 100.0).round() as u32));
            }
            AppAction::ZoomReset => {
                self.ui_zoom = DEFAULT_UI_ZOOM;
                ctx.set_zoom_factor(self.ui_zoom);
                self.set_toast(format!("Zoom {}%", (self.ui_zoom * 100.0).round() as u32));
            }
            AppAction::ScrollPageUp => {
                if let Some(pane) = self.active_pane_mut() {
                    let page = (pane.canvas.terminal.grid.rows / 2).max(1) as isize;
                    pane.canvas.scroll_lines(page);
                }
            }
            AppAction::ScrollPageDown => {
                if let Some(pane) = self.active_pane_mut() {
                    let page = (pane.canvas.terminal.grid.rows / 2).max(1) as isize;
                    pane.canvas.scroll_lines(-page);
                }
            }
        }
    }

    fn handle_shortcuts_and_input(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|df| df.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.upload_files_to_active(dropped);
        }

        let any_modal_open = self.palette.open
            || self.new_modal.open
            || self.settings.open
            || self.share_modal.open
            || self.help_open;
        let (events, cur_modifiers) = ctx.input(|i| (i.events.clone(), i.modifiers));

        let mut actions = Vec::new();
        for ev in &events {
            if let egui::Event::Copy = ev
                && cur_modifiers.shift
            {
                if !any_modal_open {
                    actions.push(AppAction::CopySelection);
                }
                continue;
            }
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = ev
                && let Some(act) = input::match_shortcut(*key, *modifiers)
            {
                if any_modal_open
                    && !matches!(
                        act,
                        AppAction::ToggleCommandPalette | AppAction::OpenSettings
                    )
                {
                    continue;
                }
                actions.push(act);
            }
        }
        let had_action = !actions.is_empty();
        for act in actions {
            self.execute_action(act, ctx);
        }

        if any_modal_open || self.text_input_focused {
            return;
        }
        if self.active_pane().is_none_or(|p| p.prompt.is_some()) {
            return;
        }

        let active_is_raw = self.active_pane().is_some_and(|pane| {
            pane.raw_override || pane.canvas.alt_screen() || pane.active_agent.is_some()
        }) || !self.composer.visible;
        if !active_is_raw {
            // In Blocks mode only the Composer accepts normal typing; never leak stray keys to the raw PTY.
            let typed_for_composer = !had_action
                && !self.find_bar.open
                && !self.git_dock.commit_msg_focused
                && events.iter().any(|ev| match ev {
                    egui::Event::Text(t) => !t.chars().all(char::is_control),
                    egui::Event::Key {
                        key: Key::Backspace,
                        pressed: true,
                        modifiers,
                        ..
                    } => !modifiers.ctrl && !modifiers.alt,
                    _ => false,
                });
            if typed_for_composer && let Some(pid) = self.active_pane_id() {
                ctx.memory_mut(|m| m.request_focus(ComposerState::editor_id(pid)));
            }
            return;
        }

        let (app_cursor, bracketed) = self
            .active_pane()
            .map(|p| (p.canvas.app_cursor_keys(), p.canvas.bracketed_paste()))
            .unwrap_or((false, false));

        let plain_ctrl_v = events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::V,
                    pressed: true,
                    modifiers,
                    ..
                } if modifiers.ctrl && !modifiers.shift && !modifiers.alt
            )
        });

        let has_key_c = events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::C,
                    pressed: true,
                    ..
                }
            )
        });
        let has_key_x = events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::X,
                    pressed: true,
                    ..
                }
            )
        });

        let mut out_bytes = Vec::new();
        for ev in &events {
            if plain_ctrl_v && matches!(ev, egui::Event::Paste(_)) {
                continue;
            }
            if matches!(ev, egui::Event::Copy) && (cur_modifiers.shift || has_key_c) {
                continue;
            }
            if matches!(ev, egui::Event::Cut) && (cur_modifiers.shift || has_key_x) {
                continue;
            }
            if had_action
                && let egui::Event::Key { key, modifiers, .. } = ev
                && input::match_shortcut(*key, *modifiers).is_some()
            {
                continue;
            }
            if had_action && matches!(ev, egui::Event::Text(_)) {
                continue;
            }
            if let egui::Event::Paste(raw) = ev {
                let text = if self.prefs.trim_paste_whitespace {
                    raw.trim_end_matches(['\r', '\n', ' ', '\t'])
                } else {
                    raw.as_str()
                };
                out_bytes.extend_from_slice(&input::encode_paste(text, bracketed));
                continue;
            }
            if let Some(bytes) = input::encode_egui_event(ev, app_cursor, bracketed) {
                out_bytes.extend_from_slice(&bytes);
            }
        }

        if !out_bytes.is_empty() {
            if let Some(pane) = self.active_pane_mut() {
                pane.canvas.scroll_to_bottom();
            }
            self.send_to_active(out_bytes);
        }

        let has_plain_tab = events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: Key::Tab,
                    modifiers,
                    ..
                } if !modifiers.ctrl && !modifiers.alt
            )
        });
        if has_plain_tab {
            ctx.input_mut(|i| {
                i.keys_down.remove(&Key::Tab);
                i.events.retain(|e| {
                    !matches!(
                        e,
                        egui::Event::Key {
                            key: Key::Tab,
                            modifiers,
                            ..
                        } if !modifiers.ctrl && !modifiers.alt
                    )
                });
            });
        }
    }

    fn build_palette_entries(&self) -> Vec<PaletteEntry> {
        let mut list = vec![
            PaletteEntry {
                title: "New Session (Local / SSH)".into(),
                category: "Action",
                hint: "Alt+Shift+N".into(),
                command: PaletteCommand::OpenNewSessionModal,
            },
            PaletteEntry {
                title: "New Quick Local Shell Tab".into(),
                category: "Action",
                hint: "Ctrl+Shift+T".into(),
                command: PaletteCommand::NewLocalTab,
            },
            PaletteEntry {
                title: "Split Terminal Right".into(),
                category: "Action",
                hint: "Ctrl+Shift+D".into(),
                command: PaletteCommand::SplitHorizontal,
            },
            PaletteEntry {
                title: "Split Terminal Down".into(),
                category: "Action",
                hint: "Ctrl+Shift+E".into(),
                command: PaletteCommand::SplitVertical,
            },
            PaletteEntry {
                title: "Search Scrollback".into(),
                category: "Action",
                hint: "Ctrl+Shift+F".into(),
                command: PaletteCommand::SearchScrollback,
            },
            PaletteEntry {
                title: "Share Live Session Link".into(),
                category: "Action",
                hint: "Viewer / Writer".into(),
                command: PaletteCommand::ShareSession,
            },
            PaletteEntry {
                title: "Toggle Focus Mode".into(),
                category: "Action",
                hint: "Ctrl+Shift+Z".into(),
                command: PaletteCommand::ToggleZoom,
            },
            PaletteEntry {
                title: "Toggle Workspaces Sidebar".into(),
                category: "Action",
                hint: "Ctrl+Shift+B".into(),
                command: PaletteCommand::ToggleSidebar,
            },
            PaletteEntry {
                title: "Toggle Side-by-Side Diff Pane".into(),
                category: "Action",
                hint: "Uncommitted".into(),
                command: PaletteCommand::ToggleDiffPane,
            },
            PaletteEntry {
                title: "Toggle Changes Dock".into(),
                category: "Action",
                hint: "Ctrl+Shift+G".into(),
                command: PaletteCommand::ToggleGitDock,
            },
            PaletteEntry {
                title: "Toggle Command Composer".into(),
                category: "Action",
                hint: "Ctrl+Space".into(),
                command: PaletteCommand::ToggleComposer,
            },
            PaletteEntry {
                title: "Open Settings (Appearance, Gateway, QR, Tailscale)".into(),
                category: "Settings",
                hint: "Ctrl+,".into(),
                command: PaletteCommand::OpenSettings(None),
            },
            PaletteEntry {
                title: "Pair New Device / Phone QR".into(),
                category: "Settings",
                hint: "10-minute QR".into(),
                command: PaletteCommand::OpenSettings(Some("devices")),
            },
            PaletteEntry {
                title: "Phone Access (Private Tailscale HTTPS)".into(),
                category: "Settings",
                hint: "Tailscale Serve".into(),
                command: PaletteCommand::OpenSettings(Some("phone")),
            },
            PaletteEntry {
                title: "Keyboard Shortcuts Cheat Sheet".into(),
                category: "Action",
                hint: "Alt+Shift+/".into(),
                command: PaletteCommand::OpenHelp,
            },
        ];

        for sess in &self.remote_sessions {
            let label = sess
                .agent_label
                .clone()
                .or_else(|| sess.label.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| sess.id.chars().take(8).collect());
            let hint = sess
                .cwd
                .clone()
                .unwrap_or_else(|| session_state_label(&sess.state));
            list.push(PaletteEntry {
                title: format!("Switch Session: {label}"),
                category: "Session",
                hint,
                command: PaletteCommand::FocusSession(sess.id.clone()),
            });
        }

        for pal in ALL_PALETTES {
            list.push(PaletteEntry {
                title: format!("Theme: {}", pal.label),
                category: "Theme",
                hint: if pal.id == self.prefs.theme_name {
                    "Active".into()
                } else {
                    String::new()
                },
                command: PaletteCommand::SwitchTheme(pal.id.to_string()),
            });
        }

        list
    }
}

fn session_state_label(state: &serde_json::Value) -> String {
    if let Some(s) = state.as_str() {
        return s.to_string();
    }
    if let Some(obj) = state.as_object()
        && let Some((k, _)) = obj.iter().next()
    {
        return k.clone();
    }
    "Running".to_string()
}

fn apply_session_event(pane: &mut PaneState, event: SessionEvent) {
    match event {
        SessionEvent::LinkChanged(link) => {
            pane.link = link;
            if link == LinkState::Connected {
                pane.error_banner = None;
            }
        }
        SessionEvent::Created(id) => {
            pane.session_id = Some(id);
        }
        SessionEvent::Attached { mode, .. } => {
            pane.attach_mode = mode;
            pane.session_state = SessionState::Running;
            pane.error_banner = None;
        }
        SessionEvent::Reset => {
            pane.canvas.reset();
            pane.blocks.reset();
        }
        SessionEvent::Snapshot { bytes, .. } => {
            pane.bytes_rx = pane.bytes_rx.saturating_add(bytes.len() as u64);
            pane.canvas.feed_bytes(&bytes);
            pane.blocks.sync_from_terminal(&pane.canvas);
        }
        SessionEvent::Output { bytes, .. } => {
            pane.bytes_rx = pane.bytes_rx.saturating_add(bytes.len() as u64);
            pane.canvas.feed_bytes(&bytes);
            pane.blocks.sync_from_terminal(&pane.canvas);
            if pane.active_agent.is_none() && !pane.canvas.terminal.title.trim().is_empty() {
                pane.title = pane.canvas.terminal.title.clone();
            }
        }
        SessionEvent::State(state) => pane.session_state = state,
        SessionEvent::Title(title) => {
            if pane.active_agent.is_none() && !title.trim().is_empty() {
                pane.title = title;
            }
        }
        SessionEvent::HostKeyPrompt {
            host, fingerprint, ..
        } => {
            pane.prompt = Some(PromptState {
                kind: PromptKind::HostKey { host, fingerprint },
                answers: Vec::new(),
            });
        }
        SessionEvent::AuthPrompt { prompts } => {
            let len = prompts.len();
            pane.prompt = Some(PromptState {
                kind: PromptKind::Auth { prompts },
                answers: vec![String::new(); len],
            });
        }
        SessionEvent::Presence { viewers_count, .. } => {
            pane.viewers_count = viewers_count;
        }
        SessionEvent::Error { message, .. } => pane.error_banner = Some(message),
        SessionEvent::Unauthorized => {
            pane.error_banner = Some("Authentication required".to_string());
        }
        SessionEvent::Exit { code } => {
            pane.session_state = SessionState::Exited { code };
            pane.link = LinkState::Closed;
        }
    }
}

fn quote_shell_path(raw: &str) -> String {
    if cfg!(windows) {
        let escaped = raw.replace('\'', "''");
        format!("'{escaped}'")
    } else {
        let escaped = raw.replace('\'', "'\\''");
        format!("'{escaped}'")
    }
}

fn pick_files_native() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let script = r#"Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Multiselect = $true; $d.Title = 'Attach files'; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileNames -join "`n" }"#;
        if let Ok(out) = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", script])
            .output()
        {
            let stdout = String::from_utf8_lossy(&out.stdout);
            return stdout
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = std::process::Command::new("zenity")
            .args(["--file-selection", "--multiple", "--separator=\n"])
            .output()
            && out.status.success()
        {
            return String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose file with prompt "Attach file")"#,
            ])
            .output()
            && out.status.success()
        {
            return String::from_utf8_lossy(&out.stdout)
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
        }
    }
    Vec::new()
}

impl eframe::App for OxiditeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if (ctx.zoom_factor() - self.ui_zoom).abs() > 0.001 {
            ctx.set_zoom_factor(self.ui_zoom);
        }
        handle_borderless_window_resize(ctx);
        self.drain_messages();
        self.handle_shortcuts_and_input(ctx);
        // Reset after shortcut/input checks so widgets rendered this frame recompute focus cleanly.
        self.text_input_focused = false;

        // Flush any debounced terminal resize (~45ms after last divider/window drag frame)
        let mut due_resizes: Vec<(SessionClientHandle, TermSize)> = Vec::new();
        for pane in self.panes.values_mut() {
            if let (Some(sz), Some(at)) = (pane.deferred_resize, pane.last_resize_ev)
                && at.elapsed() >= Duration::from_millis(45)
            {
                pane.deferred_resize = None;
                pane.last_resize_ev = None;
                if let Some(ref h) = pane.handle {
                    due_resizes.push((h.clone(), sz));
                }
            }
        }
        for (handle, sz) in due_resizes {
            self.rt.spawn(async move {
                let _ = handle.resize(sz).await;
            });
        }

        if self.last_sessions_poll.elapsed() >= Duration::from_secs(2) {
            self.poll_sessions_now();
        }
        if let Some(pid) = self.active_pane_id()
            && let Some(pane) = self.panes.get(&pid)
        {
            let cur_cwd = pane
                .canvas
                .terminal
                .cwd
                .as_ref()
                .map(|c| c.display().to_string());
            let sid_opt = pane.session_id.map(|id| id.to_string());
            if !pane.is_ssh && cur_cwd.is_some() && pane.last_scanned_cwd != cur_cwd {
                self.spawn_project_scan_for_pane(pid);
            }
            if (self.show_git_dock || self.left_rail == LeftRailTab::Worktree)
                && let (Some(sid), Some(r)) = (sid_opt, self.rest.as_ref())
            {
                self.git_dock.spawn_refresh_if_cwd_changed(
                    &self.rt,
                    r.clone(),
                    sid,
                    cur_cwd,
                    self.git_tx.clone(),
                    ctx.clone(),
                );
            }
        }
        if let Some((_, exp)) = self.toast
            && Instant::now() >= exp
        {
            self.toast = None;
        }

        let p = self.palette_theme;
        let tokens = p.to_theme_tokens();

        // 1. Unified Top Ribbon Bar (y = 0..40, edge-to-edge Warp-style chrome with OS controls)
        self.show_top_ribbon(ctx, p);

        // 2. Bottom Status Bar (#bar): `[you] --- [gateway] --- [host]`, `#msg`, Reclaim button, zoom, `#off`
        egui::TopBottomPanel::bottom("oxidite-bar")
            .exact_height(28.0)
            .frame(
                Frame::new()
                    .fill(p.bg32())
                    .inner_margin(Margin::symmetric(12, 4))
                    .stroke(Stroke::NONE),
            )
            .show(ctx, |ui| {
                let br = ui.max_rect();
                ui.painter().line_segment(
                    [
                        Pos2::new(br.left(), br.top()),
                        Pos2::new(br.right(), br.top()),
                    ],
                    Stroke::new(1.0_f32, p.line32()),
                );
                ui.horizontal_centered(|ui| {
                    let (a_state, b_state, target_lbl, kib, viewer_mode, viewers_cnt) =
                        if let Some(pane) = self.active_pane() {
                            let a = match pane.link {
                                LinkState::Connected => "ok",
                                LinkState::Retrying { .. } | LinkState::Connecting => "retry",
                                LinkState::AuthRequired | LinkState::Closed => "down",
                            };
                            let b = match &pane.session_state {
                                SessionState::Running | SessionState::Starting => "ok",
                                SessionState::Degraded => "warn",
                                SessionState::Reconnecting { .. } => "retry",
                                SessionState::Detached => "warn",
                                SessionState::Exited { .. } | SessionState::Failed { .. } => "down",
                            };
                            (
                                a,
                                b,
                                pane.title.clone(),
                                pane.bytes_rx / 1024,
                                pane.attach_mode == AttachMode::Viewer,
                                pane.viewers_count,
                            )
                        } else {
                            let a = if self.rest.is_some() { "ok" } else { "retry" };
                            (a, "down", "host".to_string(), 0, false, 0)
                        };

                    draw_chain_status(ui, p, a_state, b_state, &target_lbl);
                    ui.add_space(10.0);

                    let msg_txt = if let Some((ref m, _)) = self.toast {
                        m.clone()
                    } else if let Some(pane) = self.active_pane() {
                        match &pane.session_state {
                            SessionState::Running => "Running".to_string(),
                            SessionState::Starting => "Starting…".to_string(),
                            SessionState::Degraded => "Degraded connection".to_string(),
                            SessionState::Reconnecting { attempt } => {
                                format!("Reconnecting (#{attempt})…")
                            }
                            SessionState::Detached => "Detached".to_string(),
                            SessionState::Exited { code } => format!("Exited ({code:?})"),
                            SessionState::Failed { reason } => format!("Failed: {reason}"),
                        }
                    } else {
                        self.last_status_msg.clone()
                    };
                    ui.label(
                        RichText::new(msg_txt)
                            .monospace()
                            .size(11.5)
                            .color(p.fg32()),
                    );

                    if viewers_cnt > 0 || viewer_mode {
                        let pill_txt = if viewer_mode {
                            format!(
                                "Read-only{}",
                                if viewers_cnt > 1 {
                                    format!(" · {viewers_cnt} watching")
                                } else {
                                    String::new()
                                }
                            )
                        } else {
                            format!("{viewers_cnt} viewing")
                        };
                        Frame::new()
                            .fill(p.bg2_32())
                            .stroke(Stroke::new(1.0_f32, p.line32()))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(6, 1))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(pill_txt)
                                        .monospace()
                                        .size(10.5)
                                        .color(if viewer_mode { p.warn32() } else { p.mute32() }),
                                );
                            });
                    }

                    if viewer_mode
                        && let Some(pane) = self.active_pane()
                        && let Some(ref handle) = pane.handle
                    {
                        let rbtn = egui::Button::new(
                            RichText::new("Reclaim control").size(11.5).color(p.fg32()),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0_f32, p.warn32()));
                        if ui.add(rbtn).clicked() {
                            let h = handle.clone();
                            self.rt.spawn(async move {
                                let _ = h.takeover_writer().await;
                            });
                        }
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        ui.label(
                            RichText::new(format!("{kib} KiB"))
                                .monospace()
                                .size(11.5)
                                .color(p.mute32()),
                        );
                        let z_pct = (self.ui_zoom * 100.0).round() as u32;
                        let z_btn = egui::Button::new(
                            RichText::new(format!("{z_pct}%"))
                                .monospace()
                                .size(11.0)
                                .color(p.mute32()),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0_f32, p.line32()))
                        .corner_radius(CornerRadius::same(4));
                        if ui
                            .add(z_btn)
                            .on_hover_text("UI zoom (Ctrl+= / Ctrl+- / click or Ctrl+0 for 70%)")
                            .clicked()
                        {
                            self.execute_action(AppAction::ZoomReset, ctx);
                        }
                    });
                });
            });

        // 3. Left Sidebar (#side): Workspaces/Worktree + #act Activity (starts directly below top bar)
        let screen_w = ctx.screen_rect().width().max(640.0);
        let min_term_w = (screen_w * 0.24).clamp(180.0, 260.0);
        if self.show_sidebar && !self.focus_mode {
            let chg_reserve = if self.show_git_dock {
                self.chg_w_last.min(screen_w * 0.34).max(170.0)
            } else {
                0.0
            };
            let side_min = (screen_w * 0.14).clamp(150.0, 180.0);
            let side_max = (screen_w - min_term_w - chg_reserve)
                .clamp(side_min, (screen_w * 0.32).clamp(210.0, 380.0));
            let side_resp = egui::SidePanel::left("oxidite-side")
                .resizable(true)
                .default_width(240.0)
                .min_width(side_min)
                .max_width(side_max)
                .frame(
                    Frame::new()
                        .fill(p.bg32())
                        .inner_margin(Margin::ZERO)
                        .stroke(Stroke::NONE),
                )
                .show(ctx, |ui| {
                    let sr = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            Pos2::new(sr.right(), sr.top()),
                            Pos2::new(sr.right(), sr.bottom()),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                    // Top body above #act scales dynamically on short windows
                    let avail_h = ui.available_height();
                    let act_reserve = (avail_h * 0.36).clamp(108.0, 175.0);
                    let body_h = (avail_h - act_reserve).max(96.0);
                    let active_sid = self
                        .active_pane()
                        .and_then(|pane| pane.session_id.map(|id| id.to_string()));

                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), body_h),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            match self.left_rail {
                                LeftRailTab::Workspaces => {
                                    self.show_workspaces_sidebar(ui, p, active_sid.as_deref());
                                }
                                LeftRailTab::Worktree => {
                                    let g_tx = self.git_tx.clone();
                                    if let Some(GitDockAction::EnsureDiffVisible) =
                                        self.git_dock.show_worktree_sidebar(
                                            ui,
                                            p,
                                            active_sid.as_deref(),
                                            &self.rt,
                                            self.rest.as_ref(),
                                            &g_tx,
                                            ctx,
                                        )
                                    {
                                        self.show_diff_pane = true;
                                    }
                                }
                            }
                        },
                    );

                    // Bottom #act section
                    self.show_activity_sidebar(ui, p);
                });
            self.side_w_last = side_resp.response.rect.width().max(side_min);
        }

        // 3. Right Changes & History Dock (#chg)
        let active_sid = self
            .active_pane()
            .and_then(|pane| pane.session_id.map(|id| id.to_string()));
        if self.show_git_dock && !self.focus_mode {
            let g_tx = self.git_tx.clone();
            let mut dock_action = None;
            let side_used = if self.show_sidebar {
                self.side_w_last
            } else {
                0.0
            };
            let chg_min = (screen_w * 0.17).clamp(180.0, 220.0);
            let chg_max = (screen_w - side_used - min_term_w)
                .clamp(chg_min, (screen_w * 0.36).clamp(230.0, 460.0));
            let chg_resp = egui::SidePanel::right("oxidite-chg")
                .resizable(true)
                .default_width(275.0)
                .min_width(chg_min)
                .max_width(chg_max)
                .frame(
                    Frame::new()
                        .fill(p.bg32())
                        .inner_margin(Margin::ZERO)
                        .stroke(Stroke::NONE),
                )
                .show(ctx, |ui| {
                    let cr = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            Pos2::new(cr.left(), cr.top()),
                            Pos2::new(cr.left(), cr.bottom()),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                    ui.spacing_mut().item_spacing.y = 0.0;
                    dock_action = self.git_dock.show(
                        ui,
                        p,
                        active_sid.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        &g_tx,
                        ctx,
                    );
                });
            self.chg_w_last = chg_resp.response.rect.width().max(chg_min);
            self.text_input_focused |= self.git_dock.commit_msg_focused;
            if let Some(GitDockAction::EnsureDiffVisible) = dock_action {
                self.show_diff_pane = true;
            }
        }

        // 4. Center-Right Diff & File Viewer (#diffpane / #filepane)
        if (self.show_diff_pane || self.git_dock.file_viewer.open) && !self.focus_mode {
            let side_used = if self.show_sidebar {
                self.side_w_last
            } else {
                0.0
            };
            let chg_used = if self.show_git_dock {
                self.chg_w_last
            } else {
                0.0
            };
            let diff_max = (screen_w - side_used - chg_used - min_term_w).max(180.0);
            let diff_min = 240.0_f32.min(diff_max);
            let def_w = (screen_w * 0.34).clamp(diff_min, diff_max.min(640.0));
            let mut center_action = None;
            egui::SidePanel::right("oxidite-diffpane")
                .resizable(true)
                .default_width(def_w)
                .min_width(diff_min)
                .max_width(diff_max)
                .frame(
                    Frame::new()
                        .fill(p.bg32())
                        .inner_margin(Margin::ZERO)
                        .stroke(Stroke::NONE),
                )
                .show(ctx, |ui| {
                    let dr = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            Pos2::new(dr.left(), dr.top()),
                            Pos2::new(dr.left(), dr.bottom()),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let active_cwd = self
                        .active_pane()
                        .and_then(|pane| pane.canvas.terminal.cwd.as_ref())
                        .map(|c| c.display().to_string());
                    let md_ctx =
                        active_sid
                            .as_deref()
                            .zip(self.rest.as_ref())
                            .map(|(sid, rest)| diff_pane::MdRenderCtx {
                                session_id: sid,
                                session_cwd: active_cwd.as_deref(),
                                rt: &self.rt,
                                rest,
                                tx: &self.git_tx,
                                ctx,
                            });
                    center_action = diff_pane::show_center_pane(
                        ui,
                        p,
                        self.git_dock.selected_diff_path.as_deref(),
                        &self.git_dock.diff_rows,
                        &mut self.git_dock.file_viewer,
                        md_ctx,
                    );
                });
            if let Some(act) = center_action {
                match act {
                    DiffPaneAction::CloseDiff | DiffPaneAction::CloseFile => {
                        self.show_diff_pane = false;
                    }
                    DiffPaneAction::OpenUrl(url) => {
                        let _ = host_control::open_url_in_default_browser(&url);
                    }
                    DiffPaneAction::InsertFilePath(path_str) => {
                        let quoted = quote_shell_path(&path_str);
                        if self.composer.visible {
                            if !self.composer.buffer.is_empty()
                                && !self.composer.buffer.ends_with(' ')
                            {
                                self.composer.buffer.push(' ');
                            }
                            self.composer.buffer.push_str(&quoted);
                        } else {
                            self.send_to_active(format!("{quoted} ").into_bytes());
                        }
                        self.set_toast("Inserted path into terminal");
                    }
                }
            }
        }

        // 5. Center Terminal Pane (#term-pane)
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg32()).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                // Optional inline Scrollback Find bar (Ctrl+Shift+F / Find button)
                if self.find_bar.open {
                    self.show_find_bar(ui, p);
                }

                // Split remaining vertical space STRICTLY into non-overlapping top stage_rect + bottom comp_rect.
                let is_raw = self.active_pane().is_some_and(|pane| {
                    pane.raw_override || pane.canvas.alt_screen() || pane.active_agent.is_some()
                });
                let show_comp = self.composer.visible && !is_raw && self.active_pane().is_some();
                let rem_rect = ui.available_rect_before_wrap();
                ui.allocate_rect(rem_rect, Sense::hover());

                let comp_reserve = if show_comp {
                    self.composer
                        .last_height
                        .clamp(74.0, (rem_rect.height() * 0.42).max(90.0))
                } else {
                    0.0
                };
                let split_y = (rem_rect.bottom() - comp_reserve).max(rem_rect.top() + 90.0);
                let stage_rect =
                    Rect::from_min_max(rem_rect.min, Pos2::new(rem_rect.right(), split_y));
                let comp_rect =
                    Rect::from_min_max(Pos2::new(rem_rect.left(), split_y), rem_rect.max);

                // Measure exact terminal dimensions before spawning the very first shell session!
                self.measured_term_size = TerminalCanvas::measure_grid_for_size(
                    ui,
                    stage_rect.size(),
                    self.prefs.font_size,
                    self.prefs.line_height,
                );
                if self.pending_initial_spawn {
                    self.pending_initial_spawn = false;
                    self.spawn_local_tab();
                }

                let mut stage_ui = ui.new_child(egui::UiBuilder::new().max_rect(stage_rect));
                stage_ui.set_clip_rect(stage_rect);
                self.show_terminal_area(&mut stage_ui, ctx, p);

                if show_comp {
                    let c_ctx = ComposerContext {
                        folder: self
                            .active_pane()
                            .and_then(|pane| pane.canvas.terminal.cwd.as_ref())
                            .map(|cwd| {
                                crate::project_banner::abbreviate_home_path(
                                    &cwd.display().to_string(),
                                )
                            }),
                        branch: (!self.git_dock.changes.branch.is_empty())
                            .then(|| self.git_dock.changes.branch.clone()),
                        files: self.git_dock.changes.files.len(),
                        add: self.git_dock.total_add_del().0,
                        del: self.git_dock.total_add_del().1,
                    };
                    let (healthy, bracketed) = self
                        .active_pane()
                        .map(|pane| {
                            (
                                pane.link == LinkState::Connected,
                                pane.canvas.bracketed_paste(),
                            )
                        })
                        .unwrap_or((false, false));
                    let c_tx = self.composer_tx.clone();
                    let mut comp_ui = ui.new_child(egui::UiBuilder::new().max_rect(comp_rect));
                    comp_ui.set_clip_rect(comp_rect);
                    let comp_pid = self.active_pane_id().unwrap_or(0);
                    let comp_out = self.composer.show(
                        &mut comp_ui,
                        comp_pid,
                        p,
                        &c_ctx,
                        active_sid.as_deref(),
                        healthy,
                        bracketed,
                        &self.rt,
                        self.rest.as_ref(),
                        &c_tx,
                        ctx,
                    );
                    self.text_input_focused |= comp_out.has_focus;
                    if (comp_out.changed || comp_out.send.is_some())
                        && let Some(pane) = self.active_pane_mut()
                    {
                        pane.blocks.pin_to_bottom();
                    }
                    if let Some(cmd) = comp_out.submitted_cmd
                        && let Some(pid) = self.active_pane_id()
                        && let Some(pane) = self.panes.get_mut(&pid)
                    {
                        pane.blocks.start_command(
                            cmd,
                            BlockMeta {
                                folder: c_ctx.folder.clone(),
                                branch: c_ctx.branch.clone(),
                                files: c_ctx.files,
                                add: c_ctx.add,
                                del: c_ctx.del,
                            },
                            &pane.canvas,
                        );
                    }
                    if let Some(bytes) = comp_out.send {
                        self.send_to_active(bytes);
                    }
                    if comp_out.open_changes {
                        self.show_git_dock = true;
                        self.git_dock.active_tab = crate::git_dock::DockTab::Changes;
                    }
                }
            });

        // Modals
        if let Some(req) = self.new_modal.show(ctx, p, &self.icon_atlas) {
            self.start_requested_session(req);
        }

        let palette_entries = if self.palette.open {
            self.build_palette_entries()
        } else {
            Vec::new()
        };
        if let Some(cmd) = self.palette.show(ctx, p, &palette_entries) {
            match cmd {
                PaletteCommand::NewLocalTab => self.spawn_local_tab(),
                PaletteCommand::OpenNewSessionModal => {
                    self.execute_action(AppAction::OpenNewSessionModal, ctx);
                }
                PaletteCommand::SplitHorizontal => self.split_active_pane(SplitAxis::Horizontal),
                PaletteCommand::SplitVertical => self.split_active_pane(SplitAxis::Vertical),
                PaletteCommand::ToggleZoom => {
                    self.execute_action(AppAction::ToggleZoomPane, ctx);
                }
                PaletteCommand::ToggleSidebar => {
                    self.execute_action(AppAction::ToggleSidebar, ctx);
                }
                PaletteCommand::ToggleDiffPane => {
                    self.execute_action(AppAction::ToggleDiffPane, ctx);
                }
                PaletteCommand::ToggleGitDock => {
                    self.execute_action(AppAction::ToggleGitPanel, ctx);
                }
                PaletteCommand::ToggleComposer => {
                    self.execute_action(AppAction::ToggleComposer, ctx);
                }
                PaletteCommand::SearchScrollback => {
                    self.execute_action(AppAction::SearchScrollback, ctx);
                }
                PaletteCommand::ShareSession => {
                    self.share_modal.open = true;
                    self.share_modal.error = None;
                }
                PaletteCommand::OpenHelp => {
                    self.help_open = true;
                }
                PaletteCommand::OpenSettings(sec) => {
                    let section = match sec {
                        Some("devices") => SettingsSection::Devices,
                        Some("phone") => SettingsSection::PhoneAccess,
                        Some("diagnostics") => SettingsSection::Diagnostics,
                        _ => SettingsSection::Appearance,
                    };
                    self.settings.open_section(
                        section,
                        &self.rt,
                        self.rest.as_ref(),
                        &self.settings_tx,
                        ctx,
                    );
                }
                PaletteCommand::SwitchTheme(name) => self.set_theme_by_name(&name),
                PaletteCommand::FocusSession(id) => {
                    if let Some(rec) = self.remote_sessions.iter().find(|s| s.id == id).cloned() {
                        self.attach_or_focus_session(&rec);
                    }
                }
            }
        }

        self.show_share_modal(ctx, p);
        self.show_help_modal(ctx, p);

        let s_tx = self.settings_tx.clone();
        let base_str = self
            .bootstrap
            .as_ref()
            .map(|b| b.base_url.to_string())
            .unwrap_or_else(|| gateway::gateway_base_url().to_string());
        let tok_str = self
            .bootstrap
            .as_ref()
            .map(|b| b.token.as_str())
            .unwrap_or("");
        if let Some(new_theme) = self.settings.show(
            ctx,
            p,
            &tokens,
            &self.logo_tex,
            &mut self.prefs,
            &self.rt,
            self.rest.as_ref(),
            &base_str,
            tok_str,
            &s_tx,
        ) {
            self.set_theme_by_name(&new_theme);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let handles: Vec<SessionClientHandle> =
            self.panes.drain().filter_map(|(_, p)| p.handle).collect();
        self.tabs.clear();
        if !handles.is_empty() {
            self.rt.block_on(async {
                let _ = tokio::time::timeout(Duration::from_millis(500), async {
                    for h in handles {
                        let _ = h.detach().await;
                    }
                })
                .await;
            });
        }
    }
}

impl OxiditeApp {
    fn show_workspaces_sidebar(
        &mut self,
        ui: &mut egui::Ui,
        p: &UiPalette,
        active_sid: Option<&str>,
    ) {
        // .side-head: "Workspaces" + sync icon
        let (hr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(hr.left(), hr.bottom()),
                Pos2::new(hr.right(), hr.bottom()),
            ],
            Stroke::new(1.0_f32, p.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(hr.shrink2(Vec2::new(12.0, 0.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("Workspaces")
                            .font(crate::theme_sync::font_bold(15.0))
                            .color(p.fg32()),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            IconName::Refresh,
                            Vec2::splat(24.0),
                            13.0,
                            false,
                            p,
                            "Sync sessions",
                        )
                        .clicked()
                        {
                            self.poll_sessions_now();
                        }
                    });
                });
            },
        );

        let open_ids: HashSet<String> = self
            .panes
            .values()
            .filter_map(|pane| pane.session_id.map(|id| id.to_string()))
            .collect();

        let mut grouped: BTreeMap<String, Vec<SessionRecord>> = BTreeMap::new();
        for s in &self.remote_sessions {
            let group = s
                .workspace
                .clone()
                .filter(|w| !w.trim().is_empty())
                .unwrap_or_else(|| "Sessions".to_string());
            grouped.entry(group).or_default().push(s.clone());
        }

        let mut attach_target: Option<SessionRecord> = None;
        let mut suspend_sid: Option<Uuid> = None;
        let mut kill_sid: Option<String> = None;

        ScrollArea::vertical()
            .id_salt("oxidite-ws-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if grouped.is_empty() {
                    Frame::new().inner_margin(Margin::symmetric(12, 12)).show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "No sessions yet. Start one and it keeps running in the background.",
                            )
                            .size(12.5)
                            .color(p.mute32()),
                        );
                    });
                    return;
                }

                for (group_name, items) in grouped {
                    Frame::new().inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
                        ui.label(
                            RichText::new(&group_name)
                                .font(crate::theme_sync::font_bold(15.0))
                                .color(p.fg32()),
                        );
                    });

                    for sess in items {
                        let is_open = open_ids.contains(&sess.id);
                        let is_cur = active_sid == Some(sess.id.as_str());
                        let state_lbl = session_state_label(&sess.state);
                        let dot_col = match state_lbl.as_str() {
                            "Running" => p.addbar32(),
                            "Degraded" | "Reconnecting" => p.warn32(),
                            "Failed" | "Exited" => p.delbar32(),
                            _ => p.mute32(),
                        };
                        let name = sess
                            .agent_label
                            .clone()
                            .or_else(|| sess.label.clone())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| sess.id.chars().take(8).collect());
                        let sub = if is_open {
                            format!("{state_lbl}, open")
                        } else {
                            state_lbl
                        };

                        let (row_r, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 44.0),
                            Sense::hover(),
                        );
                        let body_r = Rect::from_min_max(
                            row_r.min,
                            Pos2::new(row_r.right() - 32.0, row_r.bottom()),
                        );
                        let row_resp = ui.interact(
                            body_r,
                            ui.id().with(("ws_sess", &sess.id)),
                            Sense::click(),
                        );
                        if is_cur {
                            ui.painter().rect_filled(row_r, 0, p.bg3_32());
                            ui.painter().rect_filled(
                                Rect::from_min_size(row_r.min, Vec2::new(2.0, row_r.height())),
                                0,
                                p.acc32(),
                            );
                        } else if row_resp.hovered() {
                            ui.painter().rect_filled(row_r, 0, p.bg2_32());
                        }

                        // Status dot + bold label + monospace subtitle
                        ui.painter().circle_filled(
                            Pos2::new(row_r.left() + 14.0, row_r.center().y),
                            4.0,
                            dot_col,
                        );
                        ui.painter().with_clip_rect(body_r).text(
                            Pos2::new(row_r.left() + 26.0, row_r.top() + 8.0),
                            egui::Align2::LEFT_TOP,
                            &name,
                            crate::theme_sync::font_bold(13.5),
                            p.fg32(),
                        );
                        ui.painter().with_clip_rect(body_r).text(
                            Pos2::new(row_r.left() + 26.0, row_r.top() + 24.5),
                            egui::Align2::LEFT_TOP,
                            &sub,
                            egui::FontId::monospace(11.0),
                            if is_open { p.fg32() } else { p.mute32() },
                        );

                        // Right Pause / Play icon action (.sess-act)
                        let act_r = Rect::from_center_size(
                            Pos2::new(row_r.right() - 16.0, row_r.center().y),
                            Vec2::splat(24.0),
                        );
                        let act_resp = ui.interact(
                            act_r,
                            ui.id().with(("ws_act", &sess.id)),
                            Sense::click(),
                        );
                        if act_resp.hovered() {
                            ui.painter().rect_filled(act_r, CornerRadius::same(5), p.bg3_32());
                        }
                        icons::draw_tex_icon(
                            ui.painter(),
                            Rect::from_center_size(act_r.center(), Vec2::splat(13.0)),
                            if is_open {
                                &self.icon_atlas.pause
                            } else {
                                &self.icon_atlas.play
                            },
                            if act_resp.hovered() {
                                p.fg32()
                            } else {
                                p.mute32()
                            },
                        );
                        if act_resp
                            .on_hover_text(if is_open {
                                "Suspend session (keep running in background)"
                            } else {
                                "Resume session"
                            })
                            .clicked()
                        {
                            if is_open {
                                if let Ok(uid) = Uuid::parse_str(&sess.id) {
                                    suspend_sid = Some(uid);
                                }
                            } else {
                                attach_target = Some(sess.clone());
                            }
                        }

                        row_resp.context_menu(|ui| {
                            if ui.button("Open / Focus").clicked() {
                                attach_target = Some(sess.clone());
                                ui.close_menu();
                            }
                            if is_open && ui.button("Suspend to background").clicked() {
                                if let Ok(uid) = Uuid::parse_str(&sess.id) {
                                    suspend_sid = Some(uid);
                                }
                                ui.close_menu();
                            }
                            if ui.button(RichText::new("Kill session").color(p.delbar32())).clicked()
                            {
                                kill_sid = Some(sess.id.clone());
                                ui.close_menu();
                            }
                        });

                        if row_resp.clicked() {
                            attach_target = Some(sess.clone());
                        }
                    }
                }
            });

        if let Some(target) = attach_target {
            self.attach_or_focus_session(&target);
        }
        if let Some(uid) = suspend_sid {
            self.suspend_tab_by_session(uid);
        }
        if let Some(ksid) = kill_sid
            && let Some(ref r) = self.rest
        {
            let r_c = r.clone();
            let tx_c = self.tx.clone();
            let ctx_c = self.ctx.clone();
            self.rt.spawn(async move {
                let _ = r_c.delete_session(&ksid).await;
                let res = r_c.list_sessions().await.map_err(|e| e.to_string());
                let _ = tx_c.send(AppMsg::RemoteSessions(res));
                ctx_c.request_repaint();
            });
        }
    }

    fn show_activity_sidebar(&mut self, ui: &mut egui::Ui, p: &UiPalette) {
        let (hr, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
        ui.painter().line_segment(
            [
                Pos2::new(hr.left(), hr.top()),
                Pos2::new(hr.right(), hr.top()),
            ],
            Stroke::new(1.0_f32, p.line32()),
        );
        ui.painter().line_segment(
            [
                Pos2::new(hr.left(), hr.bottom()),
                Pos2::new(hr.right(), hr.bottom()),
            ],
            Stroke::new(1.0_f32, p.line32()),
        );
        ui.scope_builder(
            egui::UiBuilder::new().max_rect(hr.shrink2(Vec2::new(12.0, 0.0))),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("Activity")
                            .font(crate::theme_sync::font_bold(14.0))
                            .color(p.fg32()),
                    );
                    if !self.activity_log.is_empty() {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!("{} events", self.activity_log.len()))
                                    .monospace()
                                    .size(10.5)
                                    .color(p.mute32()),
                            );
                        });
                    }
                });
            },
        );

        let mut focus_sid: Option<String> = None;
        ScrollArea::vertical()
            .id_salt("oxidite-act-scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.activity_log.is_empty() {
                    Frame::new()
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Session updates appear here.")
                                    .size(11.5)
                                    .color(p.mute32()),
                            );
                        });
                    return;
                }
                for item in self.activity_log.iter().rev() {
                    let dot_col = match item.state_kind.as_str() {
                        "Running" => p.addbar32(),
                        "Reconnecting" | "Degraded" => p.warn32(),
                        "Failed" | "Exited" => p.delbar32(),
                        _ => p.mute32(),
                    };
                    let (r, resp) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 38.0), Sense::click());
                    if resp.hovered() {
                        ui.painter().rect_filled(r, 0, p.bg2_32());
                    }
                    ui.painter().circle_filled(
                        Pos2::new(r.left() + 14.0, r.center().y),
                        3.8,
                        dot_col,
                    );
                    ui.painter().with_clip_rect(r).text(
                        Pos2::new(r.left() + 26.0, r.top() + 5.0),
                        egui::Align2::LEFT_TOP,
                        &item.title,
                        crate::theme_sync::font_bold(12.5),
                        p.fg32(),
                    );
                    ui.painter().with_clip_rect(r).text(
                        Pos2::new(r.left() + 26.0, r.top() + 20.5),
                        egui::Align2::LEFT_TOP,
                        &item.detail,
                        egui::FontId::monospace(10.5),
                        p.mute32(),
                    );
                    if resp.clicked()
                        && let Some(ref sid) = item.session_id
                    {
                        focus_sid = Some(sid.clone());
                    }
                }
            });
        if let Some(sid) = focus_sid
            && let Some(rec) = self.remote_sessions.iter().find(|s| s.id == sid).cloned()
        {
            self.attach_or_focus_session(&rec);
        }
    }

    fn show_top_ribbon(&mut self, ctx: &egui::Context, p: &UiPalette) {
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        egui::TopBottomPanel::top("oxidite-top-ribbon")
            .exact_height(40.0)
            .frame(
                Frame::new()
                    .fill(p.bg2_32())
                    .inner_margin(Margin::ZERO)
                    .stroke(Stroke::NONE),
            )
            .show(ctx, |ui| {
                let tb_r = ui.max_rect();
                ui.painter().rect_filled(tb_r, 0, p.bg2_32());
                ui.painter().line_segment(
                    [
                        Pos2::new(tb_r.left(), tb_r.bottom()),
                        Pos2::new(tb_r.right(), tb_r.bottom()),
                    ],
                    Stroke::new(1.0_f32, p.line32()),
                );

                ui.horizontal_centered(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;

                    if cfg!(target_os = "macos") {
                        draw_macos_traffic_lights(ui, ctx, p, is_max);
                    }

                    // Left rail controls aligned flush over #side when visible
                    let rail_w = if self.show_sidebar && !self.focus_mode {
                        let reserve = if cfg!(target_os = "macos") { 68.0 } else { 0.0 };
                        (self.side_w_last - reserve).max(168.0)
                    } else {
                        80.0
                    };

                    let (rail_r, _) =
                        ui.allocate_exact_size(Vec2::new(rail_w, 40.0), Sense::hover());
                    ui.painter().line_segment(
                        [
                            Pos2::new(rail_r.right(), tb_r.top()),
                            Pos2::new(rail_r.right(), tb_r.bottom()),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(rail_r.shrink2(Vec2::new(8.0, 0.0))),
                        |ui| {
                            ui.horizontal_centered(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                if self.show_sidebar && !self.focus_mode {
                                    if icons::icon_button(
                                        ui,
                                        IconName::Sessions,
                                        Vec2::splat(28.0),
                                        15.0,
                                        self.left_rail == LeftRailTab::Workspaces,
                                        p,
                                        "Workspaces",
                                    )
                                    .clicked()
                                    {
                                        self.left_rail = LeftRailTab::Workspaces;
                                    }
                                    if icons::icon_button(
                                        ui,
                                        IconName::Folder,
                                        Vec2::splat(28.0),
                                        15.0,
                                        self.left_rail == LeftRailTab::Worktree,
                                        p,
                                        "Files / Worktree",
                                    )
                                    .clicked()
                                    {
                                        self.left_rail = LeftRailTab::Worktree;
                                    }
                                    if icons::icon_button(
                                        ui,
                                        IconName::Devices,
                                        Vec2::splat(28.0),
                                        15.0,
                                        self.settings.open
                                            && self.settings.section == SettingsSection::Devices,
                                        p,
                                        "Machines & paired devices",
                                    )
                                    .clicked()
                                    {
                                        self.settings.open_section(
                                            SettingsSection::Devices,
                                            &self.rt,
                                            self.rest.as_ref(),
                                            &self.settings_tx,
                                            ctx,
                                        );
                                    }

                                    // Draggable gap inside left rail
                                    let gap_w = (ui.available_width() - 68.0).max(0.0);
                                    if gap_w > 4.0 {
                                        let (_, drag_r) = ui.allocate_exact_size(
                                            Vec2::new(gap_w, 40.0),
                                            Sense::click_and_drag(),
                                        );
                                        if drag_r.drag_started() {
                                            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                                        }
                                        if drag_r.double_clicked() {
                                            ctx.send_viewport_cmd(
                                                egui::ViewportCommand::Maximized(!is_max),
                                            );
                                        }
                                    }
                                }

                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.spacing_mut().item_spacing.x = 6.0;
                                    if icons::bordered_plus_button(
                                        ui,
                                        icons::BoxedPlusStyle {
                                            size: Vec2::splat(28.0),
                                            fill: Color32::TRANSPARENT,
                                            border: p.mute32(),
                                            pressed: self.new_modal.open,
                                        },
                                        p,
                                        "New session (Alt+Shift+N)",
                                    )
                                    .clicked()
                                    {
                                        let cwd = self
                                            .active_pane()
                                            .and_then(|pane| pane.canvas.terminal.cwd.as_ref())
                                            .map(|c| c.display().to_string());
                                        self.new_modal.open_local(cwd.as_deref());
                                    }
                                    if icons::texture_icon_button(
                                        ui,
                                        &self.setting_tex,
                                        icons::TextureIconStyle {
                                            btn_size: Vec2::splat(28.0),
                                            icon_px: 16.0,
                                            pressed: self.settings.open
                                                && self.settings.section
                                                    == SettingsSection::Appearance,
                                            tint_fg: true,
                                        },
                                        p,
                                        "Settings (Ctrl+,)",
                                    )
                                    .clicked()
                                    {
                                        self.settings.open_section(
                                            SettingsSection::Appearance,
                                            &self.rt,
                                            self.rest.as_ref(),
                                            &self.settings_tx,
                                            ctx,
                                        );
                                    }
                                });
                            });
                        },
                    );

                    // #sb sidebar toggle (40x40 compartment directly after left rail seam)
                    let sb_alloc = ui.allocate_exact_size(Vec2::new(40.0, 40.0), Sense::click());
                    let sb_resp = sb_alloc.1;
                    if sb_resp.hovered() {
                        let fill_r = Rect::from_min_max(
                            Pos2::new(sb_alloc.0.left() + 1.0, tb_r.top()),
                            Pos2::new(sb_alloc.0.right() - 1.0, tb_r.bottom()),
                        );
                        ui.painter().rect_filled(fill_r, 0, p.bg3_32());
                    }
                    let sb_sep_x = sb_alloc.0.right();
                    ui.painter().line_segment(
                        [
                            Pos2::new(sb_sep_x, tb_r.top()),
                            Pos2::new(sb_sep_x, tb_r.bottom()),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                    icons::draw_icon(
                        ui.painter(),
                        Rect::from_center_size(sb_alloc.0.center(), Vec2::splat(16.0)),
                        IconName::SidebarLeft,
                        if self.show_sidebar && !self.focus_mode {
                            p.fg32()
                        } else {
                            p.mute32()
                        },
                    );
                    if sb_resp
                        .on_hover_text("Toggle sidebar (Ctrl+Shift+B)")
                        .clicked()
                    {
                        if self.focus_mode {
                            self.focus_mode = false;
                            self.show_sidebar = true;
                        } else {
                            self.show_sidebar = !self.show_sidebar;
                        }
                    }

                    // Reserve right-hand OS caption controls (Windows/Linux)
                    let win_ctrl_w = if cfg!(target_os = "macos") {
                        0.0
                    } else if cfg!(target_os = "linux") {
                        102.0
                    } else {
                        120.0
                    };
                    let tab_area_left = sb_sep_x + 1.0;
                    let tab_area_right = (tb_r.right() - win_ctrl_w).max(tab_area_left + 80.0);
                    let rest_rect = Rect::from_min_max(
                        Pos2::new(tab_area_left, tb_r.top()),
                        Pos2::new(tab_area_right, tb_r.bottom()),
                    );
                    self.show_tabbar_contents(ui, rest_rect, p);

                    if !cfg!(target_os = "macos") {
                        let win_rect =
                            Rect::from_min_max(Pos2::new(tab_area_right, tb_r.top()), tb_r.max);
                        draw_right_window_controls(ui, ctx, win_rect, p, is_max);
                    }
                });
            });
    }

    fn show_tabbar_contents(&mut self, ui: &mut egui::Ui, rest_rect: Rect, p: &UiPalette) {
        let rib_more_id = ui.id().with("rib_more_btn");
        let mut rib_more_rect = Rect::NOTHING;
        let mut rib_more_clicked = false;
        let compact_rib = rest_rect.width() < 760.0;
        let rib_w = if compact_rib { 184.0_f32 } else { 384.0_f32 };

        ui.scope_builder(egui::UiBuilder::new().max_rect(rest_rect), |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;

                let tabs_w = (rest_rect.width() - rib_w).max(60.0);
                let addtab_reserve = 36.0_f32;
                let tabs_scroll_max = (tabs_w - addtab_reserve).max(20.0);

                ui.allocate_ui_with_layout(
                    Vec2::new(tabs_w, 40.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if self.prefs.always_show_tabs || self.tabs.len() > 1 {
                            let mut switch_to = None;
                            let mut close_idx = None;
                            let n_tabs = self.tabs.len().max(1) as f32;
                            let tab_w = (tabs_scroll_max / n_tabs).clamp(92.0, 195.0);
                            let total_tabs_w = (tab_w * n_tabs).min(tabs_scroll_max);
                            ui.allocate_ui_with_layout(
                                Vec2::new(total_tabs_w, 40.0),
                                Layout::left_to_right(Align::Center),
                                |ui| {
                                    ui.set_clip_rect(ui.max_rect().intersect(ui.clip_rect()));
                                    ScrollArea::horizontal()
                                        .id_salt("oxidite-tabs-scroll")
                                        .scroll_bar_visibility(
                                            egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                        )
                                        .show(ui, |ui| {
                                            ui.horizontal_centered(|ui| {
                                                ui.spacing_mut().item_spacing.x = 0.0;
                                                for (idx, tab) in self.tabs.iter().enumerate() {
                                                    let is_active = idx == self.active_tab;
                                                    let fp = self.panes.get(&tab.focused_pane);
                                                    let title = if self.prefs.use_active_title {
                                                        fp.map_or("shell", |pane| {
                                                            pane.title.as_str()
                                                        })
                                                    } else {
                                                        "shell"
                                                    };
                                                    let link =
                                                        fp.map_or(LinkState::Closed, |p| p.link);
                                                    let top_col = match link {
                                                        LinkState::Connected => p.acc32(),
                                                        LinkState::Retrying { .. }
                                                        | LinkState::Connecting => p.warn32(),
                                                        LinkState::AuthRequired
                                                        | LinkState::Closed => p.delbar32(),
                                                    };
                                                    let (t_rect, _) = ui.allocate_exact_size(
                                                        Vec2::new(tab_w, 40.0),
                                                        Sense::hover(),
                                                    );

                                                    let body_r = Rect::from_min_max(
                                                        t_rect.min,
                                                        Pos2::new(
                                                            t_rect.right() - 28.0,
                                                            t_rect.bottom(),
                                                        ),
                                                    );
                                                    let body_resp = ui.interact(
                                                        body_r,
                                                        ui.id().with(("tab_btn", idx)),
                                                        Sense::click(),
                                                    );
                                                    let close_r = Rect::from_center_size(
                                                        Pos2::new(
                                                            t_rect.right() - 15.0,
                                                            t_rect.center().y,
                                                        ),
                                                        Vec2::splat(22.0),
                                                    );
                                                    let close_resp = ui.interact(
                                                        close_r,
                                                        ui.id().with(("tab_close", idx)),
                                                        Sense::click(),
                                                    );

                                                    if is_active {
                                                        ui.painter().rect_filled(
                                                            t_rect,
                                                            0,
                                                            p.bg32(),
                                                        );
                                                        ui.painter().rect_filled(
                                                            Rect::from_min_size(
                                                                t_rect.min,
                                                                Vec2::new(t_rect.width(), 2.0),
                                                            ),
                                                            0,
                                                            top_col,
                                                        );
                                                    } else if body_resp.hovered()
                                                        || close_resp.hovered()
                                                    {
                                                        ui.painter().rect_filled(
                                                            t_rect,
                                                            0,
                                                            p.bg3_32(),
                                                        );
                                                    }
                                                    // Split pair indicator
                                                    if tab.tree.leaf_count() > 1 {
                                                        ui.painter().rect_filled(
                                                            Rect::from_min_size(
                                                                Pos2::new(
                                                                    t_rect.left(),
                                                                    t_rect.bottom() - 2.0,
                                                                ),
                                                                Vec2::new(t_rect.width(), 2.0),
                                                            ),
                                                            0,
                                                            p.acc2_32(),
                                                        );
                                                    }
                                                    ui.painter().line_segment(
                                                        [
                                                            Pos2::new(t_rect.right(), t_rect.top()),
                                                            Pos2::new(
                                                                t_rect.right(),
                                                                t_rect.bottom(),
                                                            ),
                                                        ],
                                                        Stroke::new(1.0_f32, p.line32()),
                                                    );

                                                    // Agent / Shell logo + label
                                                    let badge_r = Rect::from_center_size(
                                                        Pos2::new(
                                                            t_rect.left() + 18.0,
                                                            t_rect.center().y,
                                                        ),
                                                        Vec2::splat(16.0),
                                                    );
                                                    icons::draw_agent_badge(
                                                        ui.painter(),
                                                        badge_r,
                                                        &self.icon_atlas,
                                                        fp.and_then(|pane| {
                                                            pane.active_agent.as_deref()
                                                        }),
                                                        fp.and_then(|pane| {
                                                            pane.shell_kind.as_deref()
                                                        }),
                                                        fp.is_some_and(|pane| pane.is_ssh),
                                                        p,
                                                    );

                                                    let txt_r = Rect::from_min_max(
                                                        Pos2::new(
                                                            badge_r.right() + 6.0,
                                                            t_rect.top(),
                                                        ),
                                                        Pos2::new(
                                                            close_r.left() - 4.0,
                                                            t_rect.bottom(),
                                                        ),
                                                    );
                                                    let tab_font = if is_active {
                                                        crate::theme_sync::font_bold(13.0)
                                                    } else {
                                                        egui::FontId::proportional(13.0)
                                                    };
                                                    let shown_title = fit_text_width(
                                                        ui,
                                                        title,
                                                        &tab_font,
                                                        txt_r.width(),
                                                    );
                                                    ui.painter().with_clip_rect(txt_r).text(
                                                        Pos2::new(txt_r.left(), t_rect.center().y),
                                                        egui::Align2::LEFT_CENTER,
                                                        shown_title,
                                                        tab_font,
                                                        if is_active {
                                                            p.fg32()
                                                        } else {
                                                            p.mute32()
                                                        },
                                                    );

                                                    // Prominent close button (×)
                                                    if close_resp.hovered() {
                                                        ui.painter().rect_filled(
                                                            close_r,
                                                            CornerRadius::same(5),
                                                            p.bg3_32(),
                                                        );
                                                    }
                                                    let fg = p.fg32();
                                                    let close_col = if close_resp.hovered() {
                                                        fg
                                                    } else if is_active {
                                                        Color32::from_rgba_unmultiplied(
                                                            fg.r(),
                                                            fg.g(),
                                                            fg.b(),
                                                            215,
                                                        )
                                                    } else {
                                                        Color32::from_rgba_unmultiplied(
                                                            fg.r(),
                                                            fg.g(),
                                                            fg.b(),
                                                            145,
                                                        )
                                                    };
                                                    let cc = close_r.center();
                                                    let arm = 4.2_f32;
                                                    let stroke_w = if close_resp.hovered() {
                                                        1.9_f32
                                                    } else {
                                                        1.65_f32
                                                    };
                                                    ui.painter().line_segment(
                                                        [
                                                            Pos2::new(cc.x - arm, cc.y - arm),
                                                            Pos2::new(cc.x + arm, cc.y + arm),
                                                        ],
                                                        Stroke::new(stroke_w, close_col),
                                                    );
                                                    ui.painter().line_segment(
                                                        [
                                                            Pos2::new(cc.x + arm, cc.y - arm),
                                                            Pos2::new(cc.x - arm, cc.y + arm),
                                                        ],
                                                        Stroke::new(stroke_w, close_col),
                                                    );

                                                    if close_resp.clicked() {
                                                        close_idx = Some(idx);
                                                    } else if body_resp.clicked() {
                                                        switch_to = Some(idx);
                                                    }
                                                }
                                            });
                                        });
                                },
                            );
                            if let Some(i) = switch_to {
                                self.active_tab = i;
                            }
                            if let Some(i) = close_idx {
                                self.close_tab(i);
                            }
                        }

                        // '+' addtab button (.addtab): square rounded bordered button
                        ui.add_space(5.0);
                        if icons::bordered_plus_button(
                            ui,
                            icons::BoxedPlusStyle {
                                size: Vec2::splat(28.0),
                                fill: p.bg2_32(),
                                border: p.line32(),
                                pressed: false,
                            },
                            p,
                            "New quick shell tab (Ctrl+Shift+T)",
                        )
                        .clicked()
                        {
                            self.spawn_local_tab();
                        }

                        // Remaining empty space inside tabs_w is draggable titlebar area
                        let drag_w = ui.available_width();
                        if drag_w > 4.0 {
                            let is_max =
                                ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
                            let (_, drag_r) = ui.allocate_exact_size(
                                Vec2::new(drag_w, 40.0),
                                Sense::click_and_drag(),
                            );
                            if drag_r.drag_started() {
                                ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                            }
                            if drag_r.double_clicked() {
                                ui.ctx()
                                    .send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                            }
                        }
                    },
                );

                // Right .rib cluster:
                // Full (>= 760px): Find Attach Share | Split Diff Changes | Cmd ? Expand
                // Compact (< 760px): Split Diff Changes | ••• Expand
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    ui.add_space(4.0);

                    if icons::icon_button(
                        ui,
                        IconName::Expand,
                        Vec2::splat(28.0),
                        15.0,
                        self.focus_mode,
                        p,
                        "Focus mode (Ctrl+Shift+Z)",
                    )
                    .clicked()
                    {
                        self.execute_action(AppAction::ToggleZoomPane, ui.ctx());
                    }

                    if compact_rib {
                        let more_resp = rib_text_btn(
                            ui,
                            p,
                            "•••",
                            self.rib_more_open,
                            "More actions (Find, Attach, Share, Composer, Shortcuts)",
                        );
                        rib_more_rect = more_resp.rect;
                        if more_resp.clicked() {
                            rib_more_clicked = true;
                            self.rib_more_open = !self.rib_more_open;
                        }
                    } else {
                        if rib_text_btn(ui, p, "?", self.help_open, "Keyboard shortcuts").clicked()
                        {
                            self.help_open = !self.help_open;
                        }
                        if rib_text_btn(
                            ui,
                            p,
                            "Cmd",
                            self.composer.visible,
                            "Toggle Command Composer (Ctrl+Space)",
                        )
                        .clicked()
                        {
                            self.composer.visible = !self.composer.visible;
                        }
                    }

                    draw_rib_sep(ui, p);

                    if icons::icon_button(
                        ui,
                        IconName::SidebarRight,
                        Vec2::splat(28.0),
                        15.0,
                        self.show_git_dock && !self.focus_mode,
                        p,
                        "Toggle changes pane (Ctrl+Shift+G)",
                    )
                    .clicked()
                    {
                        if self.focus_mode {
                            self.focus_mode = false;
                            self.show_git_dock = true;
                        } else {
                            self.execute_action(AppAction::ToggleGitPanel, ui.ctx());
                        }
                    }

                    if icons::icon_button(
                        ui,
                        IconName::Diff,
                        Vec2::splat(28.0),
                        15.0,
                        self.show_diff_pane && !self.focus_mode,
                        p,
                        "Toggle diff pane",
                    )
                    .clicked()
                    {
                        if self.focus_mode {
                            self.focus_mode = false;
                            self.show_diff_pane = true;
                        } else {
                            self.show_diff_pane = !self.show_diff_pane;
                        }
                    }

                    let is_split = self
                        .tabs
                        .get(self.active_tab)
                        .is_some_and(|t| t.tree.leaf_count() > 1);
                    if icons::icon_button(
                        ui,
                        IconName::Split,
                        Vec2::splat(28.0),
                        15.0,
                        is_split,
                        p,
                        "Split terminal right (Ctrl+Shift+D)",
                    )
                    .clicked()
                    {
                        self.split_active_pane(SplitAxis::Horizontal);
                    }

                    if !compact_rib {
                        draw_rib_sep(ui, p);

                        if rib_text_btn(
                            ui,
                            p,
                            "Share",
                            self.share_modal.open,
                            "Share live session link",
                        )
                        .clicked()
                        {
                            self.share_modal.open = true;
                            self.share_modal.error = None;
                        }
                        if rib_text_btn(
                            ui,
                            p,
                            "Attach",
                            false,
                            "Attach file or screenshot into terminal",
                        )
                        .clicked()
                        {
                            self.spawn_native_attach_picker();
                        }
                        if rib_text_btn(
                            ui,
                            p,
                            "Find",
                            self.find_bar.open,
                            "Search scrollback (Ctrl+Shift+F)",
                        )
                        .clicked()
                        {
                            self.find_bar.open = !self.find_bar.open;
                            if self.find_bar.open {
                                self.find_bar.focus_input = true;
                            }
                        }
                    }
                });
            });
        });

        if compact_rib && self.rib_more_open && rib_more_rect != Rect::NOTHING {
            let mut menu_act = None;
            let menu_w = 244.0_f32;
            let close_menu = crate::git_dock::show_shadow_menu(
                ui.ctx(),
                rib_more_id,
                crate::git_dock::ShadowMenuSpec {
                    anchor: Pos2::new(
                        (rib_more_rect.right() - menu_w).max(8.0),
                        rib_more_rect.bottom() + 4.0,
                    ),
                    width: menu_w,
                    anchor_bottom: false,
                },
                p,
                |ui| {
                    if crate::git_dock::shadow_menu_row(
                        ui,
                        p,
                        "Find in scrollback",
                        "Ctrl+Shift+F",
                        self.find_bar.open,
                    ) {
                        menu_act = Some(1_u8);
                    }
                    if crate::git_dock::shadow_menu_row(
                        ui,
                        p,
                        "Attach file or screenshot",
                        "Paste",
                        false,
                    ) {
                        menu_act = Some(2);
                    }
                    if crate::git_dock::shadow_menu_row(
                        ui,
                        p,
                        "Share live session",
                        "Link",
                        self.share_modal.open,
                    ) {
                        menu_act = Some(3);
                    }
                    if crate::git_dock::shadow_menu_row(
                        ui,
                        p,
                        "Command composer",
                        "Ctrl+Space",
                        self.composer.visible,
                    ) {
                        menu_act = Some(4);
                    }
                    if crate::git_dock::shadow_menu_row(
                        ui,
                        p,
                        "Keyboard shortcuts",
                        "?",
                        self.help_open,
                    ) {
                        menu_act = Some(5);
                    }
                },
            );
            if menu_act.is_some() || (close_menu && !rib_more_clicked) {
                self.rib_more_open = false;
            }
            match menu_act {
                Some(1) => {
                    self.find_bar.open = !self.find_bar.open;
                    if self.find_bar.open {
                        self.find_bar.focus_input = true;
                    }
                }
                Some(2) => self.spawn_native_attach_picker(),
                Some(3) => {
                    self.share_modal.open = true;
                    self.share_modal.error = None;
                }
                Some(4) => {
                    self.composer.visible = !self.composer.visible;
                }
                Some(5) => {
                    self.help_open = !self.help_open;
                }
                _ => {}
            }
        } else if !compact_rib {
            self.rib_more_open = false;
        }
    }

    fn show_find_bar(&mut self, ui: &mut egui::Ui, p: &UiPalette) {
        Frame::new()
            .fill(p.bg2_32())
            .stroke(Stroke::new(1.0_f32, p.line32()))
            .inner_margin(Margin::symmetric(10, 5))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        TextEdit::singleline(&mut self.find_bar.query)
                            .desired_width(220.0)
                            .hint_text("Search scrollback…"),
                    );
                    if self.find_bar.focus_input {
                        edit.request_focus();
                        self.find_bar.focus_input = false;
                    }
                    self.text_input_focused |= edit.has_focus();
                    if edit.changed() {
                        self.find_bar.match_idx = 0;
                        let q = self.find_bar.query.clone();
                        let idx = self.find_bar.match_idx;
                        if let Some(pane) = self.active_pane_mut() {
                            self.find_bar.total_matches =
                                pane.canvas.count_and_jump_search(&q, idx);
                        }
                    }
                    if ui.button("Prev").clicked() && self.find_bar.total_matches > 0 {
                        self.find_bar.match_idx =
                            (self.find_bar.match_idx + self.find_bar.total_matches - 1)
                                % self.find_bar.total_matches;
                        let q = self.find_bar.query.clone();
                        let idx = self.find_bar.match_idx;
                        if let Some(pane) = self.active_pane_mut() {
                            self.find_bar.total_matches =
                                pane.canvas.count_and_jump_search(&q, idx);
                        }
                    }
                    if ui.button("Next").clicked() && self.find_bar.total_matches > 0 {
                        self.find_bar.match_idx =
                            (self.find_bar.match_idx + 1) % self.find_bar.total_matches;
                        let q = self.find_bar.query.clone();
                        let idx = self.find_bar.match_idx;
                        if let Some(pane) = self.active_pane_mut() {
                            self.find_bar.total_matches =
                                pane.canvas.count_and_jump_search(&q, idx);
                        }
                    }
                    if !self.find_bar.query.is_empty() {
                        let summary = if self.find_bar.total_matches == 0 {
                            "0 matches".to_string()
                        } else {
                            format!(
                                "{}/{}",
                                self.find_bar.match_idx + 1,
                                self.find_bar.total_matches
                            )
                        };
                        ui.label(
                            RichText::new(summary)
                                .monospace()
                                .size(11.5)
                                .color(p.mute32()),
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if icons::icon_button(
                            ui,
                            IconName::Close,
                            Vec2::splat(22.0),
                            12.0,
                            false,
                            p,
                            "Close search",
                        )
                        .clicked()
                        {
                            self.find_bar.open = false;
                            self.find_bar.query.clear();
                            self.find_bar.total_matches = 0;
                        }
                    });
                });
            });
    }

    fn show_terminal_area(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, p: &UiPalette) {
        if let Some(err) = self.gateway_error.clone() {
            let mut retry = false;
            ui.centered_and_justified(|ui| {
                ui.vertical_centered(|ui| {
                    ui.heading("Unable to reach Oxidite gateway");
                    ui.label(RichText::new(&err).color(p.delbar32()));
                    if ui.button("Retry").clicked() {
                        retry = true;
                    }
                });
            });
            if retry {
                self.gateway_error = None;
                let tx = self.tx.clone();
                let ctx_c = ctx.clone();
                self.rt.spawn(async move {
                    let res = gateway::ensure_local_gateway().await;
                    let _ = tx.send(AppMsg::GatewayReady(res));
                    ctx_c.request_repaint();
                });
            }
            return;
        }

        let tab_idx = self.active_tab;
        let Some(tab) = self.tabs.get(tab_idx) else {
            let empty_rect = ui.available_rect_before_wrap();
            ui.allocate_rect(empty_rect, Sense::hover());
            let painter = ui.painter().with_clip_rect(empty_rect);
            painter.rect_filled(empty_rect, CornerRadius::ZERO, p.bg32());
            let uv_rect = Rect::from_min_max(
                Pos2::ZERO,
                Pos2::new(
                    (empty_rect.width() / 18.0).max(1.0),
                    (empty_rect.height() / 18.0).max(1.0),
                ),
            );
            painter.image(self.dot_grid_tex.id(), empty_rect, uv_rect, p.line32());
            let tx = empty_rect.left() + 32.0;
            let mid_y = empty_rect.center().y;
            painter.text(
                Pos2::new(tx, mid_y - 4.0),
                egui::Align2::LEFT_BOTTOM,
                "Nothing attached",
                theme_sync::font_bold(24.0),
                p.fg32(),
            );
            painter.text(
                Pos2::new(tx, mid_y + 4.0),
                egui::Align2::LEFT_TOP,
                "Pick a session on the left, or press + to start one.",
                egui::FontId::proportional(13.5),
                p.mute32(),
            );
            return;
        };

        let focused_pane_id = tab.focused_pane;
        let zoomed = tab.zoomed;
        let full_rect = ui.available_rect_before_wrap();
        let mut pane_rects: Vec<(PaneId, Rect)> = Vec::new();
        let mut dividers: Vec<DividerRect> = Vec::new();

        if zoomed {
            pane_rects.push((focused_pane_id, full_rect));
        } else {
            tab.tree
                .layout(full_rect, 1, 2.0, &mut pane_rects, &mut dividers);
        }

        let mut divider_update: Option<(u64, f32)> = None;
        for div in dividers {
            let resp = ui.interact(
                div.rect.expand2(Vec2::splat(3.0)),
                ui.id().with(("split-div", div.path_id)),
                Sense::drag(),
            );
            if resp.hovered() || resp.dragged() {
                ctx.set_cursor_icon(match div.axis {
                    SplitAxis::Horizontal => CursorIcon::ResizeHorizontal,
                    SplitAxis::Vertical => CursorIcon::ResizeVertical,
                });
            }
            if resp.dragged()
                && let Some(pos) = resp.interact_pointer_pos()
            {
                let coord = match div.axis {
                    SplitAxis::Horizontal => pos.x,
                    SplitAxis::Vertical => pos.y,
                };
                let new_ratio = (coord - div.span_start) / div.span_len;
                divider_update = Some((div.path_id, new_ratio));
            }
            ui.painter().rect_filled(
                div.rect,
                CornerRadius::ZERO,
                if resp.hovered() || resp.dragged() {
                    p.acc32()
                } else {
                    p.line32()
                },
            );
        }
        if let Some((path_id, ratio)) = divider_update
            && let Some(tab_mut) = self.tabs.get_mut(tab_idx)
        {
            tab_mut.tree.set_ratio_at_path(1, path_id, ratio);
        }

        let multiple_panes = pane_rects.len() > 1;
        let focused_window = ctx.input(|i| i.focused);
        let mut new_focused = None;
        let mut pending_hostkey: Option<(PaneId, bool)> = None;
        let mut pending_auth: Option<(PaneId, Vec<String>)> = None;
        let mut pending_copy = None;
        let mut pending_banner_act: Option<BannerAction> = None;
        let mut zoom_steps = 0_i8;
        let mut open_url = None;
        let search_q = if self.find_bar.open {
            self.find_bar.query.clone()
        } else {
            String::new()
        };

        for (pane_id, rect) in pane_rects {
            let is_active_pane = pane_id == focused_pane_id;
            let Some(pane) = self.panes.get_mut(&pane_id) else {
                continue;
            };

            if multiple_panes {
                // Top 2px accent bar matching `.pane:focus-within { border-top-color: var(--acc); }`
                if is_active_pane {
                    ui.painter().rect_filled(
                        Rect::from_min_size(rect.min, Vec2::new(rect.width(), 2.0)),
                        0,
                        p.acc32(),
                    );
                }
            }

            let inner_rect = if is_active_pane && multiple_panes {
                Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 2.0), rect.max)
            } else {
                rect
            };
            let mut pane_ui = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
            pane_ui.set_clip_rect(inner_rect);

            if let Some(ref err) = pane.error_banner {
                Frame::new()
                    .fill(p.bg2_32())
                    .inner_margin(Margin::symmetric(10, 5))
                    .show(&mut pane_ui, |ui| {
                        ui.label(RichText::new(err).color(p.delbar32()));
                    });
            }

            if let Some(ref mut prompt) = pane.prompt {
                Frame::new()
                    .fill(p.bg2_32())
                    .stroke(Stroke::new(1.0_f32, p.acc32()))
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(&mut pane_ui, |ui| match &prompt.kind {
                        PromptKind::HostKey { host, fingerprint } => {
                            ui.label(RichText::new(format!("Trust SSH host '{host}'?")).strong());
                            ui.label(RichText::new(fingerprint).monospace().color(p.mute32()));
                            ui.horizontal(|ui| {
                                if ui.button("Trust").clicked() {
                                    pending_hostkey = Some((pane_id, true));
                                }
                                if ui.button("Reject").clicked() {
                                    pending_hostkey = Some((pane_id, false));
                                }
                            });
                        }
                        PromptKind::Auth { prompts } => {
                            ui.label(RichText::new("Authentication Prompt").strong());
                            for (idx, q) in prompts.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(q);
                                    if let Some(ans) = prompt.answers.get_mut(idx) {
                                        ui.add(egui::TextEdit::singleline(ans).password(true));
                                    }
                                });
                            }
                            if ui.button("Submit").clicked() {
                                pending_auth = Some((pane_id, prompt.answers.clone()));
                            }
                        }
                    });
            }

            let pane_raw = pane.raw_override
                || pane.canvas.alt_screen()
                || pane.active_agent.is_some()
                || !self.composer.visible;

            if pane_raw {
                let out = pane.canvas.show(
                    &mut pane_ui,
                    &self.vt_theme,
                    TerminalRenderOpts {
                        pane_id_salt: pane_id,
                        font_size: self.prefs.font_size,
                        line_height: self.prefs.line_height,
                        focused: focused_window,
                        is_active_pane,
                        dim_inactive_panes: self.prefs.dim_inactive_panes && multiple_panes,
                        auto_copy_selection: self.prefs.auto_copy_selection,
                        ctrl_scroll_zoom: self.prefs.ctrl_scroll_zoom,
                        cursor_style: &self.prefs.cursor_style,
                        cursor_blink: self.prefs.cursor_blink,
                        detect_urls: self.prefs.detect_urls,
                        search_query: &search_q,
                        palette: p,
                        atlas: &self.icon_atlas,
                    },
                );
                if out.clicked && !is_active_pane {
                    new_focused = Some(pane_id);
                }
                if let Some(new_sz) = out.resized_to {
                    pane.deferred_resize = Some(new_sz);
                    pane.last_resize_ev = Some(Instant::now());
                }
                if let Some(copied) = out.auto_copied_text {
                    pending_copy = Some(copied);
                }
                if out.zoom_delta != 0 {
                    zoom_steps = out.zoom_delta;
                }
                if out.opened_url.is_some() {
                    open_url = out.opened_url;
                }
            } else {
                let avail_sz = pane_ui.available_size();
                let measured = TerminalCanvas::measure_grid_for_size(
                    &pane_ui,
                    avail_sz,
                    self.prefs.font_size,
                    self.prefs.line_height,
                );
                if pane.canvas.sync_grid_size(measured) {
                    pane.deferred_resize = Some(measured);
                    pane.last_resize_ev = Some(Instant::now());
                }

                let cwd_hint = pane
                    .canvas
                    .terminal
                    .cwd
                    .as_ref()
                    .map(|c| c.display().to_string());
                let banner_act = pane.blocks.show(
                    &mut pane_ui,
                    pane_id,
                    p,
                    &self.vt_theme,
                    &self.icon_atlas,
                    self.prefs.font_size,
                    pane.project_report.as_ref(),
                    pane.project_scan_loading,
                    cwd_hint.as_deref(),
                    pane.is_ssh,
                    &pane.title,
                    pane.banner_dismissed,
                );
                if let Some(act) = banner_act {
                    match act {
                        BannerAction::Dismiss => pane.banner_dismissed = true,
                        other => pending_banner_act = Some(other),
                    }
                }
                if pane_ui.ui_contains_pointer()
                    && ctx.input(|i| i.pointer.any_pressed())
                    && !is_active_pane
                {
                    new_focused = Some(pane_id);
                }
            }

            if !pane_raw && !is_active_pane && self.prefs.dim_inactive_panes && multiple_panes {
                ui.painter().rect_filled(
                    inner_rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 72),
                );
            }
        }

        if let Some(pid) = new_focused
            && let Some(tab_mut) = self.tabs.get_mut(tab_idx)
        {
            tab_mut.focused_pane = pid;
        }
        if let Some(text) = pending_copy {
            ctx.copy_text(text);
            self.set_toast("Copied selection");
        }
        if zoom_steps != 0 {
            let delta = if zoom_steps > 0 { 1.0 } else { -1.0 };
            self.prefs.font_size = (self.prefs.font_size + delta).clamp(10.0, 28.0);
            self.prefs.save_to_disk();
        }
        if let Some(url) = open_url {
            let _ = host_control::open_url_in_default_browser(&url);
        }
        if let Some(act) = pending_banner_act {
            match act {
                BannerAction::NewSession => {
                    self.execute_action(AppAction::OpenNewSessionModal, ctx)
                }
                BannerAction::BrowseFiles => {
                    self.show_sidebar = true;
                    self.left_rail = LeftRailTab::Worktree;
                }
                BannerAction::GitPull => {
                    if let (Some(sid), Some(r)) = (
                        self.active_pane()
                            .and_then(|pane| pane.session_id.map(|id| id.to_string())),
                        self.rest.as_ref(),
                    ) {
                        self.git_dock.spawn_git_net_op(
                            &self.rt,
                            r.clone(),
                            sid,
                            1,
                            "Pulling",
                            self.git_tx.clone(),
                            ctx.clone(),
                        );
                    }
                }
                BannerAction::GitPush => {
                    if let (Some(sid), Some(r)) = (
                        self.active_pane()
                            .and_then(|pane| pane.session_id.map(|id| id.to_string())),
                        self.rest.as_ref(),
                    ) {
                        self.git_dock.spawn_git_net_op(
                            &self.rt,
                            r.clone(),
                            sid,
                            2,
                            "Pushing",
                            self.git_tx.clone(),
                            ctx.clone(),
                        );
                    }
                }
                BannerAction::ManageDevices => {
                    self.settings.open_section(
                        SettingsSection::Devices,
                        &self.rt,
                        self.rest.as_ref(),
                        &self.settings_tx,
                        ctx,
                    );
                }
                BannerAction::Dismiss => {}
            }
        }
        if let Some((pid, accept)) = pending_hostkey
            && let Some(pane) = self.panes.get_mut(&pid)
        {
            pane.prompt = None;
            if let Some(ref h) = pane.handle {
                let handle = h.clone();
                self.rt.spawn(async move {
                    let _ = handle.host_key_decision(accept).await;
                });
            }
        }
        if let Some((pid, answers)) = pending_auth
            && let Some(pane) = self.panes.get_mut(&pid)
        {
            pane.prompt = None;
            if let Some(ref h) = pane.handle {
                let handle = h.clone();
                self.rt.spawn(async move {
                    let _ = handle.auth_response(answers).await;
                });
            }
        }
    }

    fn show_share_modal(&mut self, ctx: &egui::Context, p: &UiPalette) {
        if !self.share_modal.open {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.share_modal.open = false;
            return;
        }
        let sid = self
            .active_pane()
            .and_then(|pane| pane.session_id.map(|id| id.to_string()));
        let mut close = false;
        let mut create_now = false;
        let mut revoke_tok: Option<String> = None;

        let sr = ctx.screen_rect();
        egui::Area::new(egui::Id::new("oxidite-share-backdrop"))
            .order(Order::Middle)
            .fixed_pos(sr.min)
            .show(ctx, |ui| {
                let (bg_r, resp) = ui.allocate_exact_size(sr.size(), Sense::click());
                ui.painter()
                    .rect_filled(bg_r, 0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
                if resp.clicked() {
                    self.share_modal.open = false;
                }
            });
        if !self.share_modal.open {
            return;
        }
        let share_w = (sr.width() - 32.0).clamp(340.0, 460.0);
        let share_h = (sr.height() - 36.0).clamp(280.0, 360.0);
        egui::Window::new("Share session")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([share_w, share_h])
            .frame(
                Frame::window(&ctx.style())
                    .fill(p.bg32())
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Share session")
                        .strong()
                        .size(19.0)
                        .color(p.fg32()),
                );
                ui.label(
                    RichText::new("Generate a scoped, expiring share link. Viewers cannot type or run commands.")
                        .size(12.5)
                        .color(p.mute32()),
                );
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    ui.label("Permission:");
                    ui.selectable_value(&mut self.share_modal.mode, "viewer".into(), "Viewer (read-only)");
                    ui.selectable_value(&mut self.share_modal.mode, "writer".into(), "Writer (interactive)");
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Expires:");
                    ui.selectable_value(&mut self.share_modal.ttl_secs, 600, "10 min");
                    ui.selectable_value(&mut self.share_modal.ttl_secs, 3600, "1 hour");
                    ui.selectable_value(&mut self.share_modal.ttl_secs, 86400, "24 hours");
                });
                ui.add_space(10.0);

                if let Some(ref err) = self.share_modal.error {
                    ui.label(RichText::new(err).color(p.delbar32()));
                    ui.add_space(6.0);
                }

                ScrollArea::vertical()
                    .id_salt("share-links-list")
                    .max_height(130.0)
                    .show(ui, |ui| {
                        for (tok, summary, ttl) in &self.share_modal.shares {
                            Frame::new()
                                .fill(p.bg2_32())
                                .stroke(Stroke::new(1.0_f32, p.line32()))
                                .corner_radius(CornerRadius::same(6))
                                .inner_margin(Margin::symmetric(8, 6))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(format!("{summary} ({ttl}s)"))
                                                .monospace()
                                                .size(11.0)
                                                .color(p.fg32()),
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if ui.small_button("Revoke").clicked() {
                                                revoke_tok = Some(tok.clone());
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    });

                ui.add_space(10.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let gen_btn = egui::Button::new(
                        RichText::new("Generate link").strong().color(p.bg32()),
                    )
                    .fill(p.fg32());
                    if ui
                        .add_enabled(sid.is_some() && !self.share_modal.busy, gen_btn)
                        .clicked()
                    {
                        create_now = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
            });

        if create_now && let (Some(sid_s), Some(r)) = (sid, self.rest.clone()) {
            self.share_modal.busy = true;
            let mode = self.share_modal.mode.clone();
            let ttl = self.share_modal.ttl_secs;
            let tx = self.tx.clone();
            let ctx_c = ctx.clone();
            self.rt.spawn(async move {
                let res = r
                    .create_share(&sid_s, &mode, ttl)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(AppMsg::ShareCreated(res));
                ctx_c.request_repaint();
            });
        }
        if let Some(tok) = revoke_tok
            && let Some(r) = self.rest.clone()
        {
            let tx = self.tx.clone();
            let ctx_c = ctx.clone();
            self.rt.spawn(async move {
                let res = r
                    .revoke_share(&tok)
                    .await
                    .map(|()| tok)
                    .map_err(|e| e.to_string());
                let _ = tx.send(AppMsg::ShareRevoked(res));
                ctx_c.request_repaint();
            });
        }
        if close {
            self.share_modal.open = false;
        }
    }

    fn show_help_modal(&mut self, ctx: &egui::Context, p: &UiPalette) {
        if !self.help_open {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.help_open = false;
            return;
        }
        let mut close = false;
        let sr = ctx.screen_rect();
        egui::Area::new(egui::Id::new("oxidite-help-backdrop"))
            .order(Order::Middle)
            .fixed_pos(sr.min)
            .show(ctx, |ui| {
                let (bg_r, resp) = ui.allocate_exact_size(sr.size(), Sense::click());
                ui.painter()
                    .rect_filled(bg_r, 0, Color32::from_rgba_unmultiplied(0, 0, 0, 150));
                if resp.clicked() {
                    self.help_open = false;
                }
            });
        if !self.help_open {
            return;
        }
        let help_w = (sr.width() - 32.0).clamp(320.0, 460.0);
        let help_h = (sr.height() - 36.0).clamp(260.0, 380.0);
        egui::Window::new("Keyboard shortcuts")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .fixed_size([help_w, help_h])
            .frame(
                Frame::window(&ctx.style())
                    .fill(p.bg32())
                    .stroke(Stroke::new(1.0_f32, p.line32()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(22)),
            )
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Keyboard shortcuts")
                        .strong()
                        .size(19.0)
                        .color(p.fg32()),
                );
                ui.add_space(10.0);
                for (keys, desc) in [
                    ("Ctrl+K / Ctrl+Shift+P", "Command palette"),
                    ("Alt+Shift+N / Ctrl+Shift+T", "New session / Quick shell"),
                    ("Ctrl+Shift+D / Alt+Shift+D", "Split terminal right"),
                    ("Ctrl+Shift+E / Alt+Shift+S", "Split terminal down"),
                    ("Ctrl+Shift+F", "Search scrollback"),
                    ("Ctrl+Shift+Z / Alt+Shift+Z", "Focus mode"),
                    ("Ctrl+Shift+B", "Toggle Workspaces sidebar"),
                    ("Ctrl+Shift+G", "Toggle Changes dock"),
                    ("Ctrl+Shift+L / Ctrl+Space", "Toggle Raw terminal / Blocks"),
                    ("Ctrl+= / Ctrl+- / Ctrl+0", "Zoom in / out / reset to 70%"),
                    ("Ctrl+,", "Settings & Appearance"),
                    ("Ctrl+Shift+C / V", "Copy selection / Paste"),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(keys).monospace().size(12.0).color(p.acc32()));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(desc).size(12.5).color(p.fg32()));
                        });
                    });
                    ui.add_space(4.0);
                }
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Done").clicked() {
                        close = true;
                    }
                });
            });
        if close {
            self.help_open = false;
        }
    }
}

fn rib_text_btn(
    ui: &mut egui::Ui,
    p: &UiPalette,
    label: &str,
    active: bool,
    tooltip: &str,
) -> egui::Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(12.5),
        p.fg32(),
    );
    let w = galley.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    if active {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(6),
            Color32::from_rgba_unmultiplied(p.acc.r, p.acc.g, p.acc.b, 36),
        );
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.bg3_32());
    }
    let col = if active {
        p.acc32()
    } else if resp.hovered() {
        p.fg32()
    } else {
        p.mute32()
    };
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(12.5),
        col,
    );
    resp.on_hover_text(tooltip)
}

fn draw_rib_sep(ui: &mut egui::Ui, p: &UiPalette) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(8.0, 18.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(r.center().x, r.top() + 1.0),
            Pos2::new(r.center().x, r.bottom() - 1.0),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );
}

fn fit_text_width(ui: &egui::Ui, text: &str, font: &egui::FontId, max_w: f32) -> String {
    if max_w <= 8.0 {
        return String::new();
    }
    let full = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font.clone(), Color32::WHITE);
    if full.size().x <= max_w {
        return text.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        out.push(ch);
        let probe = format!("{out}…");
        let w = ui
            .painter()
            .layout_no_wrap(probe, font.clone(), Color32::WHITE)
            .size()
            .x;
        if w > max_w {
            out.pop();
            break;
        }
    }
    if out.is_empty() {
        "…".to_owned()
    } else {
        format!("{out}…")
    }
}

fn draw_chain_status(
    ui: &mut egui::Ui,
    p: &UiPalette,
    a_state: &str,
    b_state: &str,
    target_label: &str,
) {
    let draw_node = |ui: &mut egui::Ui, txt: &str, max_w: f32| {
        let clipped: String = if txt.chars().count() > 14 {
            format!("{}…", txt.chars().take(12).collect::<String>())
        } else {
            txt.to_string()
        };
        let galley =
            ui.painter()
                .layout_no_wrap(clipped, egui::FontId::monospace(11.0), p.mute32());
        let w = (galley.size().x + 12.0).min(max_w);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::hover());
        ui.painter().rect_stroke(
            rect,
            0,
            Stroke::new(1.0_f32, p.line32()),
            egui::StrokeKind::Inside,
        );
        ui.painter().with_clip_rect(rect).galley(
            Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5),
            galley,
            p.mute32(),
        );
    };

    let t = ui.input(|i| i.time) as f32;
    let draw_link = |ui: &mut egui::Ui, st: &str, col_ok: Color32| {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(34.0, 12.0), Sense::hover());
        let y = rect.center().y;
        let col = match st {
            "ok" => col_ok,
            "retry" | "warn" => p.warn32(),
            _ => p.delbar32(),
        };
        if st == "down" {
            let gap = 6.0;
            let seg = (rect.width() - gap) * 0.5;
            ui.painter().line_segment(
                [Pos2::new(rect.left(), y), Pos2::new(rect.left() + seg, y)],
                Stroke::new(2.5_f32, col),
            );
            ui.painter().line_segment(
                [Pos2::new(rect.right() - seg, y), Pos2::new(rect.right(), y)],
                Stroke::new(2.5_f32, col),
            );
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(90));
            let phase = ((t * 16.0) % 12.0) - 12.0;
            let mut x = rect.left() + phase;
            let clipped = ui.painter().with_clip_rect(rect);
            while x < rect.right() {
                let x0 = x.max(rect.left());
                let x1 = (x + 7.0).min(rect.right());
                if x1 > x0 {
                    clipped.line_segment(
                        [Pos2::new(x0, y), Pos2::new(x1, y)],
                        Stroke::new(2.2_f32, col),
                    );
                }
                x += 12.0;
            }
        }
    };

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        draw_node(ui, "you", 72.0);
        draw_link(ui, a_state, p.acc32());
        draw_node(ui, "gateway", 84.0);
        draw_link(ui, b_state, p.acc2_32());
        draw_node(ui, target_label, 118.0);
    });
}

fn handle_borderless_window_resize(ctx: &egui::Context) {
    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    if is_max {
        return;
    }
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return;
    };
    let sr = ctx.screen_rect();
    const EDGE: f32 = 4.5;
    let left = pos.x <= sr.left() + EDGE;
    let right = pos.x >= sr.right() - EDGE;
    let top = pos.y <= sr.top() + EDGE;
    let bottom = pos.y >= sr.bottom() - EDGE;

    let hit = match (left, right, top, bottom) {
        (true, _, true, _) => Some((
            egui::ResizeDirection::NorthWest,
            CursorIcon::ResizeNorthWest,
        )),
        (_, true, true, _) => Some((
            egui::ResizeDirection::NorthEast,
            CursorIcon::ResizeNorthEast,
        )),
        (true, _, _, true) => Some((
            egui::ResizeDirection::SouthWest,
            CursorIcon::ResizeSouthWest,
        )),
        (_, true, _, true) => Some((
            egui::ResizeDirection::SouthEast,
            CursorIcon::ResizeSouthEast,
        )),
        (true, _, _, _) => Some((egui::ResizeDirection::West, CursorIcon::ResizeWest)),
        (_, true, _, _) => Some((egui::ResizeDirection::East, CursorIcon::ResizeEast)),
        (_, _, true, _) => Some((egui::ResizeDirection::North, CursorIcon::ResizeNorth)),
        (_, _, _, true) => Some((egui::ResizeDirection::South, CursorIcon::ResizeSouth)),
        _ => None,
    };

    if let Some((dir, icon)) = hit {
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
        }
    }
}

fn draw_macos_traffic_lights(ui: &mut egui::Ui, ctx: &egui::Context, p: &UiPalette, is_max: bool) {
    let (group_r, _) = ui.allocate_exact_size(Vec2::new(68.0, 40.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(group_r.right(), group_r.top()),
            Pos2::new(group_r.right(), group_r.bottom()),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );
    let specs = [
        (0usize, Color32::from_rgb(0xff, 0x5f, 0x57), "Close"),
        (1usize, Color32::from_rgb(0xfe, 0xbc, 0x2e), "Minimize"),
        (2usize, Color32::from_rgb(0x28, 0xc8, 0x40), "Maximize"),
    ];
    let mut rects = [Rect::NOTHING; 3];
    let mut resps = Vec::with_capacity(3);
    for (i, _, tip) in specs {
        let center = Pos2::new(
            group_r.left() + 16.0 + (i as f32) * 18.0,
            group_r.center().y,
        );
        let r = Rect::from_center_size(center, Vec2::splat(14.0));
        rects[i] = r;
        let resp = ui
            .interact(r, ui.id().with(("mac_win_btn", i)), Sense::click())
            .on_hover_text(tip);
        resps.push(resp);
    }
    let any_hovered = resps.iter().any(|r| r.hovered());
    let sym_col = Color32::from_rgb(0x3a, 0x10, 0x0c);
    for (i, col, _) in specs {
        let c = rects[i].center();
        ui.painter().circle_filled(c, 5.8, col);
        if any_hovered {
            let st = Stroke::new(1.25_f32, sym_col);
            match i {
                0 => {
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x - 2.6, c.y - 2.6),
                            Pos2::new(c.x + 2.6, c.y + 2.6),
                        ],
                        st,
                    );
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x + 2.6, c.y - 2.6),
                            Pos2::new(c.x - 2.6, c.y + 2.6),
                        ],
                        st,
                    );
                }
                1 => {
                    ui.painter()
                        .line_segment([Pos2::new(c.x - 3.0, c.y), Pos2::new(c.x + 3.0, c.y)], st);
                }
                _ => {
                    ui.painter().line_segment(
                        [
                            Pos2::new(c.x - 2.4, c.y + 2.4),
                            Pos2::new(c.x + 2.4, c.y - 2.4),
                        ],
                        st,
                    );
                }
            }
        }
    }
    if resps[0].clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    } else if resps[1].clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
    } else if resps[2].clicked() {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
    }
}

fn draw_right_window_controls(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    win_rect: Rect,
    p: &UiPalette,
    is_max: bool,
) {
    ui.painter().line_segment(
        [
            Pos2::new(win_rect.left(), win_rect.top() + 8.0),
            Pos2::new(win_rect.left(), win_rect.bottom() - 8.0),
        ],
        Stroke::new(1.0_f32, p.line32()),
    );

    ui.scope_builder(egui::UiBuilder::new().max_rect(win_rect), |ui| {
        if cfg!(target_os = "linux") {
            // Circular GNOME / Adwaita caption buttons (`-`, `□`/`❐`, `×`)
            let btn_centers = [
                win_rect.left() + 20.0,
                win_rect.left() + 50.0,
                win_rect.left() + 80.0,
            ];
            let labels = [
                "Minimize",
                if is_max { "Restore" } else { "Maximize" },
                "Close",
            ];
            for (idx, cx) in btn_centers.into_iter().enumerate() {
                let r =
                    Rect::from_center_size(Pos2::new(cx, win_rect.center().y), Vec2::splat(24.0));
                let resp = ui
                    .interact(r, ui.id().with(("lin_win_btn", idx)), Sense::click())
                    .on_hover_text(labels[idx]);
                let bg = if idx == 2 && resp.hovered() {
                    Color32::from_rgb(0xc4, 0x2b, 0x1c)
                } else if resp.hovered() {
                    p.bg3_32()
                } else {
                    Color32::from_rgba_unmultiplied(p.bg3.r, p.bg3.g, p.bg3.b, 180)
                };
                ui.painter().circle_filled(r.center(), 11.0, bg);
                let fg = if idx == 2 && resp.hovered() {
                    Color32::WHITE
                } else if resp.hovered() {
                    p.fg32()
                } else {
                    p.mute32()
                };
                paint_window_glyph(ui.painter(), r.center(), idx, is_max, fg);
                if resp.clicked() {
                    trigger_window_cmd(ctx, idx, is_max);
                }
            }
        } else {
            // Windows 10 / 11 crisp flush-edge caption buttons (`—`, `□`/`❐`, `×`)
            let bw = (win_rect.width() / 3.0).max(32.0);
            let labels = [
                "Minimize",
                if is_max { "Restore" } else { "Maximize" },
                "Close",
            ];
            for (idx, label) in labels.iter().enumerate() {
                let r = Rect::from_min_size(
                    Pos2::new(win_rect.left() + (idx as f32) * bw, win_rect.top()),
                    Vec2::new(bw, win_rect.height()),
                );
                let resp = ui
                    .interact(r, ui.id().with(("win_cap_btn", idx)), Sense::click())
                    .on_hover_text(*label);
                if idx == 2 && resp.hovered() {
                    ui.painter()
                        .rect_filled(r, 0, Color32::from_rgb(0xc4, 0x2b, 0x1c));
                } else if resp.hovered() {
                    ui.painter().rect_filled(r, 0, p.bg3_32());
                }
                let fg = if idx == 2 && resp.hovered() {
                    Color32::WHITE
                } else if resp.hovered() {
                    p.fg32()
                } else {
                    p.mute32()
                };
                paint_window_glyph(ui.painter(), r.center(), idx, is_max, fg);
                if resp.clicked() {
                    trigger_window_cmd(ctx, idx, is_max);
                }
            }
        }
    });
}

fn trigger_window_cmd(ctx: &egui::Context, idx: usize, is_max: bool) {
    match idx {
        0 => ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
        1 => ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max)),
        _ => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
    }
}

fn paint_window_glyph(painter: &egui::Painter, c: Pos2, idx: usize, is_max: bool, fg: Color32) {
    let st = Stroke::new(1.3_f32, fg);
    match idx {
        0 => {
            painter.line_segment([Pos2::new(c.x - 4.5, c.y), Pos2::new(c.x + 4.5, c.y)], st);
        }
        1 => {
            if is_max {
                let front =
                    Rect::from_center_size(Pos2::new(c.x - 1.0, c.y + 1.0), Vec2::splat(7.5));
                let back =
                    Rect::from_center_size(Pos2::new(c.x + 1.5, c.y - 1.5), Vec2::splat(7.5));
                painter.line_segment([back.left_top(), back.right_top()], st);
                painter.line_segment([back.right_top(), back.right_bottom()], st);
                painter.rect_stroke(front, 0, st, egui::StrokeKind::Middle);
            } else {
                painter.rect_stroke(
                    Rect::from_center_size(c, Vec2::splat(8.5)),
                    0,
                    st,
                    egui::StrokeKind::Middle,
                );
            }
        }
        _ => {
            painter.line_segment(
                [
                    Pos2::new(c.x - 4.2, c.y - 4.2),
                    Pos2::new(c.x + 4.2, c.y + 4.2),
                ],
                st,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + 4.2, c.y - 4.2),
                    Pos2::new(c.x - 4.2, c.y + 4.2),
                ],
                st,
            );
        }
    }
}
