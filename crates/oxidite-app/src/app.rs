//! Root `eframe::App` for Oxidite: sidebar, terminal panes, diff/file pane, Git dock and status
//! bar, on Windows, Linux, and macOS.

use crate::blocks::{BlockContextAction, BlockMeta, CommandBlockList};
use crate::composer::{ComposerContext, ComposerEvent, ComposerState};
use crate::core_state::{self, FindBarState, LeftRailTab, TabMeta, TabWorkspace, WorkspaceCore};
use crate::design_system;
use crate::dialogs;
use crate::diff_pane::{self, DiffPaneAction};
use crate::file_editor::{EditQueue, EditRequest, Editor, EditorAction, Tool};
use crate::gateway::{self, GatewayBootstrap};
use crate::git_dock::{GitDockAction, GitDockEvent, GitDockState};
use crate::grid_snap::{self, GridSnap};
use crate::host_control;
use crate::hotkey::WindowSummon;
use crate::i18n::tr;
use crate::icons::{self, IconAtlas, IconName};
use crate::input;
use crate::instance;
use crate::interaction;
use crate::keymap::{self, AppAction, Chord, Keymap, Matcher};
use crate::layout::{self, SavedLayout, SavedNode, SavedPane, SshTarget};
use crate::links;
use crate::notify;
use crate::overlays::{self, StatusBarAction, StatusBarModel};
use crate::palette::{PaletteCommand, PaletteEntry, PaletteState};
use crate::project_banner::BannerAction;
use crate::rich_copy::{Copied, RichClipboard};
use crate::settings_view::{self, SettingsBgEvent, SettingsSection, SettingsViewState};
use crate::shell_quote;
use crate::smart_tabs::{JobWatch, TabCommand};
use crate::split_tree::{DividerRect, PaneId, SplitAxis, SplitNode};
use crate::ssh_modal::{NewSessionModalState, NewSessionRequest};
use crate::terminal_view::{self, TerminalCanvas, TerminalRenderOpts};
use crate::theme_sync::{self, DesktopPrefs};
use crate::top_ribbon::{self, TabAlert, TabChipModel, TabSide, TopRibbonAction, TopRibbonModel};
use crate::tray::{self, SystemTray, TrayAction};
use crate::web_themes::{self, ALL_PALETTES, UiPalette};
use crate::window_fx;
use crate::winscp;
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, TextureHandle, Vec2,
};
use oxidite_client::{
    AgentCliInfo, AttachmentUploadResponse, LinkState, ProjectReport, RestClient,
    SessionClientConfig, SessionClientHandle, SessionEvent, SessionRecord, SessionTarget,
    ShellProfileInfo, TlsPolicy,
};
use oxidite_proto::{AttachMode, BackendSpec, SessionId, SessionState, TermSize};
use oxidite_theme::Theme;
use oxidite_vt::terminal::CommandState;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use uuid::Uuid;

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
    composer: ComposerState,
    raw_override: bool,
    deferred_resize: Option<TermSize>,
    last_resize_ev: Option<Instant>,
    can_resize: bool,
    handle: Option<SessionClientHandle>,
    event_rx: Option<tokio::sync::mpsc::Receiver<SessionEvent>>,
    link: LinkState,
    session_state: SessionState,
    attach_mode: AttachMode,
    viewers_count: usize,
    error_banner: Option<String>,
    prompt: Option<PromptState>,
    bytes_rx: u64,
    is_ssh: bool,
    ssh_target: Option<SshTarget>,
    shell_kind: Option<String>,
    requested_shell: Option<String>,
    active_agent: Option<String>,
    project_report: Option<ProjectReport>,
    project_scan_loading: bool,
    last_scanned_cwd: Option<String>,
    banner_dismissed: bool,
    pending_startup_cmd: Option<String>,
    seen_editor_requests: u64,
    started_via_attach: bool,
    alert: Option<TabAlert>,
    /// Output arrived since the pane was last seen.
    new_unread: bool,
    watch: JobWatch,
    /// A program seen by process polling ended and has not been announced.
    process_done: Option<String>,
    /// What the pane was created from, so its tab can be duplicated. Never written to disk.
    backend: Option<BackendSpec>,
    seen_bells: u64,
    /// A bell not yet passed on to the window manager.
    rang: bool,
    /// Set while a restored shell is starting, in case its old directory is refused.
    restoring: Option<SavedPane>,
    created_at: Instant,
    /// Shares its tab with other panes.
    split: bool,
    /// Was showing an agent or full-screen program last frame.
    was_full_screen: bool,
    /// Unsubmitted characters typed while a shell exited raw mode before Composer took focus.
    raw_line_buf: String,
    /// Whether the active agent entered alternate screen before exiting.
    agent_seen_alt_screen: bool,
    /// Brief guard window after local prompt-exit detection so an in-flight poll doesn't re-enable raw mode.
    agent_exit_grace_until: Option<Instant>,
    /// Branch and change counts last seen for this pane.
    git: PaneGit,
}

#[derive(Debug, Clone, Default)]
struct PaneGit {
    branch: Option<String>,
    pr: Option<oxidite_client::rest::GithubItem>,
    files: usize,
    add: u32,
    del: u32,
}

impl PaneState {
    fn full_screen(&self) -> bool {
        self.active_agent.is_some() || self.canvas.alt_screen()
    }

    fn is_raw(&self) -> bool {
        core_state::is_pane_raw(
            self.raw_override,
            self.composer.visible,
            self.full_screen(),
            self.split,
        )
    }
}

enum AppMsg {
    GatewayReady(Result<GatewayBootstrap, String>),
    RemoteSessions(Result<Vec<SessionRecord>, String>),
    GitDock(GitDockEvent),
    Composer(ComposerEvent),
    Settings(SettingsBgEvent),
    ShellsProbed(bool, bool),
    ShellProfilesLoaded(Vec<ShellProfileInfo>),
    AgentClisLoaded(Vec<AgentCliInfo>),
    /// The formats could not be put on the clipboard, so only the text goes.
    CopyFailed(String),
    EditorMarkerWriteFailed(String),
    RemoteSettingsLoaded(oxidite_client::UserSettingsDto),
    WorktreeCreated(Result<(String, String, BackendSpec), String>),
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
    dot_grid_tex: TextureHandle,
    icon_atlas: IconAtlas,
    rib_more_open: bool,
    profile_menu_open: bool,
    text_input_focused: bool,
    /// Tab being renamed (by one of its panes) and the edit buffer.
    renaming: Option<(PaneId, String)>,
    /// The file editor; it outlives tab switches so unsaved text is never dropped.
    editor: Option<Editor>,
    edit_queue: EditQueue,
    /// Editor requests printed by a program, held until the user allows them.
    edit_approvals: EditQueue,
    chords: Matcher,
    /// Keys held in the previous frame, to read a quickly tapped copy shortcut.
    held_before: egui::Modifiers,
    side_w_last: f32,
    chg_w_last: f32,

    bootstrap: Option<GatewayBootstrap>,
    rest: Option<RestClient>,
    gateway_error: Option<String>,
    measured_term_size: TermSize,
    shell_profiles: Vec<ShellProfileInfo>,

    panes: HashMap<PaneId, PaneState>,
    core: WorkspaceCore,

    prefs: DesktopPrefs,
    ui_zoom: f32,
    palette_theme: &'static UiPalette,
    vt_theme: Theme,

    remote_sessions: Vec<SessionRecord>,
    last_sessions_poll: Instant,
    gateway_poll_misses: u8,
    recovering_gateway: bool,
    user_stopped_gateway: bool,

    git_dock: GitDockState,
    git_polled_at: Instant,
    summon: WindowSummon,
    /// The system is drawing a translucent background behind the window.
    see_through: bool,
    /// Started the first time a copy with formats is asked for.
    rich_clipboard: Option<RichClipboard>,
    /// The system blur is active behind the window.
    backdrop: bool,
    surface_alpha: u8,
    /// A paste waiting for the user's go-ahead.
    pending_paste: Option<PendingPaste>,
    confirm_close: Option<CloseRequest>,
    close_confirmed: bool,
    force_exit: bool,
    window_hidden: bool,
    agent_poll_due_at: Option<Instant>,
    tray: SystemTray,
    /// Tabs by their first pane, most recently used first.
    tab_order: Vec<PaneId>,
    switcher: Option<Switcher>,
    wheel_carry: f32,
    launch_size_pending: bool,
    grid_snap: GridSnap,
    open_default_tab: bool,
    started: Instant,
    new_modal: NewSessionModalState,
    find_bar: FindBarState,
    help_open: bool,
    palette: PaletteState,
    settings: SettingsViewState,
    toast: Option<(String, Instant)>,
    last_status_msg: String,
    /// Layout from the last run, taken once the gateway has listed its sessions.
    pending_layout: Option<SavedLayout>,
    saved_layout_json: String,
    layout_checked_at: Instant,
    /// Folder to open a tab in once the gateway is ready (`--cwd`).
    open_dir: Option<PathBuf>,
    /// The program given with `-e` at launch.
    open_command: Vec<String>,
    /// Present while new launches are to open in this window.
    instance: Option<instance::Listener>,
    had_focus: bool,
}

struct PendingPaste {
    text: String,
    reason: String,
}

#[derive(Clone, Copy)]
enum CloseRequest {
    Window,
    /// Quitting would discard the editor's unsaved text.
    UnsavedFile,
    /// The tab whose first pane this is.
    Tab(PaneId),
}

struct Switcher {
    tabs: Vec<PaneId>,
    index: usize,
}

impl OxiditeApp {
    #[must_use]
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        open_dir: Option<PathBuf>,
        open_command: Vec<String>,
    ) -> Self {
        theme_sync::install_fonts(&cc.egui_ctx);
        cc.egui_ctx.set_zoom_factor(DEFAULT_UI_ZOOM);
        let prefs = DesktopPrefs::load_from_disk();
        let pal = prefs.palette();
        // Surfaces are only made translucent once the system has agreed to draw behind them.
        let backdrop =
            window_fx::SUPPORTED && prefs.window_backdrop && window_fx::apply(cc, pal.is_dark);
        // Matches what `main` asked of the window when it was created.
        let see_through = prefs.wants_transparency(window_fx::SUPPORTED);
        let surface_alpha = surface_alpha(&prefs, see_through, backdrop);
        web_themes::set_surface_alpha(surface_alpha);
        let restore = prefs.on_start == "restore";
        let launch_size_pending =
            prefs.launch_mode == "default" && (prefs.launch_cols > 0 || prefs.launch_rows > 0);
        let vt_theme = pal.to_oxidite_theme();
        theme_sync::apply_web_palette_visuals(&cc.egui_ctx, pal);

        let logo_tex = crate::icon_render::load(
            &cc.egui_ctx,
            "oxidite-brand-logo",
            64,
            include_bytes!("../icons/icon-64.rgba"),
        );
        let dot_grid_tex = design_system::create_dot_grid_texture(&cc.egui_ctx);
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

        let tray = SystemTray::new(&cc.egui_ctx);

        Self {
            rt,
            tx,
            rx,
            git_tx,
            composer_tx,
            settings_tx,
            ctx: cc.egui_ctx.clone(),
            logo_tex,
            dot_grid_tex,
            icon_atlas,
            rib_more_open: false,
            profile_menu_open: false,
            text_input_focused: false,
            chords: Matcher::default(),
            held_before: egui::Modifiers::NONE,
            renaming: None,
            editor: None,
            edit_queue: EditQueue::default(),
            edit_approvals: EditQueue::default(),
            side_w_last: 240.0,
            chg_w_last: 275.0,
            bootstrap: None,
            rest: None,
            gateway_error: None,
            measured_term_size: TermSize { rows: 28, cols: 90 },
            shell_profiles: Vec::new(),
            panes: HashMap::new(),
            core: WorkspaceCore::default(),
            prefs,
            ui_zoom: DEFAULT_UI_ZOOM,
            palette_theme: pal,
            vt_theme,
            remote_sessions: Vec::new(),
            last_sessions_poll: Instant::now() - Duration::from_secs(10),
            gateway_poll_misses: 0,
            recovering_gateway: false,
            user_stopped_gateway: false,
            git_dock: GitDockState::default(),
            git_polled_at: Instant::now(),
            summon: WindowSummon::default(),
            see_through,
            rich_clipboard: None,
            backdrop,
            surface_alpha,
            pending_paste: None,
            confirm_close: None,
            close_confirmed: false,
            force_exit: false,
            window_hidden: false,
            agent_poll_due_at: None,
            tray,
            tab_order: Vec::new(),
            switcher: None,
            wheel_carry: 0.0,
            launch_size_pending,
            grid_snap: GridSnap::default(),
            open_default_tab: !restore,
            started: Instant::now(),
            new_modal: NewSessionModalState::default(),
            find_bar: FindBarState::default(),
            help_open: false,
            palette: PaletteState::default(),
            settings: SettingsViewState {
                section: SettingsSection::Appearance,
                ..Default::default()
            },
            toast: None,
            last_status_msg: "Connecting to Oxidite gateway…".to_string(),
            pending_layout: restore.then(|| layout::load(&layout_path())),
            saved_layout_json: String::new(),
            layout_checked_at: Instant::now() - Duration::from_secs(5),
            open_dir,
            open_command,
            instance: None,
            had_focus: false,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        self.core.alloc_id()
    }

    fn push_activity(
        &mut self,
        session_id: Option<String>,
        title: impl Into<String>,
        detail: impl Into<String>,
        state_kind: impl Into<String>,
    ) {
        self.core
            .push_activity(session_id, title, detail, state_kind);
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        let s = msg.into();
        self.last_status_msg = s.clone();
        self.toast = Some((s, Instant::now() + Duration::from_secs(4)));
    }

    /// The gateway's copy replaces the local one at every launch, so a change goes to both.
    fn persist_prefs(&self) {
        settings_view::persist_settings(&self.prefs, &self.rt, self.rest.as_ref());
    }

    fn set_theme_by_name(&mut self, name: &str) {
        self.apply_theme(name);
        self.persist_prefs();
    }

    /// Shows a theme without saving it, for the preview in Settings.
    fn apply_theme(&mut self, name: &str) {
        let pal = web_themes::palette_by_id(name);
        self.prefs.theme_name = pal.id.to_string();
        self.palette_theme = pal;
        self.vt_theme = pal.to_oxidite_theme();
        theme_sync::apply_web_palette_visuals(&self.ctx, pal);
    }

    fn active_pane_id(&self) -> Option<PaneId> {
        self.core.active_pane_id()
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
        let ssh_target = match &target {
            SessionTarget::Create {
                backend:
                    BackendSpec::Ssh {
                        host, port, user, ..
                    },
                ..
            } => Some(SshTarget {
                host: host.clone(),
                port: *port,
                user: user.clone(),
            }),
            _ => None,
        };
        // "ssh" here means a remote shell: no local paths, project scan or reopening.
        let is_ssh = ssh_target.is_some()
            || matches!(
                &target,
                SessionTarget::Create {
                    backend: BackendSpec::Telnet { .. },
                    ..
                }
            );
        let (requested_shell, shell_kind) = match &target {
            SessionTarget::Create {
                backend: BackendSpec::LocalPty { shell: Some(s), .. },
                ..
            } => (
                Some(s.clone()),
                infer_shell_kind_from_id(s, &self.shell_profiles),
            ),
            SessionTarget::Create {
                backend: BackendSpec::LocalPty { shell: None, .. },
                ..
            } => (
                None,
                self.shell_profiles
                    .iter()
                    .find(|p| p.is_default)
                    .map(|p| p.kind.clone())
                    .or_else(|| {
                        if cfg!(target_os = "linux") {
                            Some("bash".to_string())
                        } else {
                            None
                        }
                    }),
            ),
            _ => (None, None),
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

        let backend = match &target {
            SessionTarget::Create { backend, .. } => Some(backend.clone()),
            SessionTarget::Attach { .. } => None,
        };
        let pane_id = self.alloc_id();
        let can_resize = matches!(target, SessionTarget::Create { .. });
        let started_via_attach = matches!(target, SessionTarget::Attach { .. });
        let initial_sid = match target {
            SessionTarget::Attach { session_id, .. } => Some(session_id),
            SessionTarget::Create { .. } => None,
        };
        let wake_ctx = self.ctx.clone();
        let (handle, event_rx) = {
            let _guard = self.rt.enter();
            SessionClientHandle::spawn_with_wake(
                cfg,
                std::sync::Arc::new(move || wake_ctx.request_repaint()),
            )
        };

        self.panes.insert(
            pane_id,
            PaneState {
                title: label.to_string(),
                session_id: initial_sid,
                canvas: TerminalCanvas::new(size.cols, size.rows),
                blocks: CommandBlockList::default(),
                composer: ComposerState::default(),
                raw_override: false,
                deferred_resize: None,
                last_resize_ev: None,
                can_resize,
                handle: Some(handle),
                event_rx: Some(event_rx),
                link: LinkState::Connecting,
                session_state: SessionState::Starting,
                attach_mode: AttachMode::Writer,
                viewers_count: 0,
                error_banner: None,
                prompt: None,
                bytes_rx: 0,
                is_ssh,
                ssh_target,
                shell_kind,
                requested_shell,
                active_agent: None,
                project_report: None,
                project_scan_loading: false,
                last_scanned_cwd: None,
                banner_dismissed: false,
                pending_startup_cmd: None,
                seen_editor_requests: 0,
                started_via_attach,
                alert: None,
                new_unread: false,
                watch: JobWatch::default(),
                process_done: None,
                backend,
                seen_bells: 0,
                rang: false,
                restoring: None,
                created_at: Instant::now(),
                split: false,
                was_full_screen: false,
                raw_line_buf: String::new(),
                agent_seen_alt_screen: false,
                agent_exit_grace_until: None,
                git: PaneGit::default(),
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
            broadcast: false,
            meta: TabMeta::default(),
        };
        self.core.insert_tab(new_tab, &self.prefs.new_tab_position);
        self.mark_layout_dirty();
        self.poll_sessions_now();
    }

    fn spawn_local_tab(&mut self) {
        let size = self.initial_pane_size();
        self.spawn_new_tab_target(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: self.default_profile(),
                    cwd: None,
                },
                size,
            },
            "shell",
        );
    }

    /// The profile chosen on the Startup page, unless it is no longer installed.
    fn default_profile(&self) -> Option<String> {
        let id = &self.prefs.default_profile;
        let known =
            self.shell_profiles.is_empty() || self.shell_profiles.iter().any(|s| &s.id == id);
        (!id.is_empty() && known).then(|| id.clone())
    }

    fn spawn_shell_profile_tab(&mut self, profile_id: String, label: String) {
        let cwd = self.active_pane().and_then(|p| {
            (!p.is_ssh)
                .then(|| {
                    p.canvas
                        .terminal
                        .cwd
                        .as_ref()
                        .map(|c| c.display().to_string())
                })
                .flatten()
        });
        let size = self.initial_pane_size();
        self.spawn_new_tab_target(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: Some(profile_id),
                    cwd,
                },
                size,
            },
            &label,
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

    /// Notes which panes are split, and hands a pane back to its composer when an agent or
    /// full-screen program leaves.
    fn sync_pane_modes(&mut self) {
        for tab in &self.core.tabs {
            let split = tab.tree.leaf_count() > 1;
            for id in tab.tree.leaves() {
                if let Some(pane) = self.panes.get_mut(&id) {
                    pane.split = split;
                }
            }
        }
        for pane in self.panes.values_mut() {
            let full = pane.full_screen();
            if pane.was_full_screen && !full {
                let carry = std::mem::take(&mut pane.raw_line_buf);
                let erase_n = carry.chars().count();
                if erase_n > 0 && pane.composer.buffer.is_empty() {
                    if let Some(ref h) = pane.handle {
                        let _ = h.try_input(vec![0x7f; erase_n]);
                    }
                    pane.composer.buffer = carry;
                }
                pane.composer.request_focus = true;
                pane.blocks.sync_from_terminal(&pane.canvas);
                pane.blocks.pin_to_bottom();
            } else if !full {
                pane.raw_line_buf.clear();
            }
            pane.was_full_screen = full;
        }
    }

    /// Keeps the branch and change counts in the composer current.
    fn poll_git_status(&mut self, ctx: &egui::Context) {
        const EVERY: Duration = Duration::from_secs(5);
        let Some(pane) = self.active_pane() else {
            return;
        };
        if pane.is_ssh || (pane.is_raw() && pane.active_agent.is_none()) {
            return;
        }
        let (Some(sid), Some(rest)) = (pane.session_id, self.rest.clone()) else {
            return;
        };
        ctx.request_repaint_after(EVERY);
        if self.git_polled_at.elapsed() >= EVERY && self.git_dock.loaded_for(&sid.to_string()) {
            self.git_polled_at = Instant::now();
            GitDockState::spawn_status_refresh(
                &self.rt,
                rest,
                sid.to_string(),
                self.git_tx.clone(),
                ctx.clone(),
            );
        }
    }

    fn run_find(&mut self) {
        let query = self.find_bar.query.clone();
        let index = self.find_bar.match_idx;
        if let Some(pane) = self.active_pane_mut() {
            self.find_bar.total_matches = if pane.is_raw() {
                pane.canvas.count_and_jump_search(&query, index)
            } else {
                pane.blocks.find(&query, index)
            };
        }
    }

    fn split_active_pane(&mut self, axis: SplitAxis) {
        let Some(tab) = self.core.tabs.get(self.core.active_tab) else {
            self.spawn_local_tab();
            return;
        };
        self.split_pane_ordered(tab.focused_pane, axis, false);
    }

    fn split_pane_ordered(&mut self, target_pane: PaneId, axis: SplitAxis, new_first: bool) {
        let (cur_size, is_ssh, raw_cwd, req_shell) = self
            .panes
            .get(&target_pane)
            .map(|p| {
                (
                    p.canvas.current_size(),
                    p.is_ssh,
                    p.canvas
                        .terminal
                        .cwd
                        .as_ref()
                        .map(|c| c.display().to_string()),
                    (!p.is_ssh).then(|| p.requested_shell.clone()).flatten(),
                )
            })
            .unwrap_or((self.measured_term_size, false, None, None));
        let (half_size, cur_cwd, label) =
            core_state::split_dimensions_and_label(cur_size, is_ssh, raw_cwd.as_deref(), axis);
        let Some(new_pane_id) = self.spawn_pane(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: req_shell,
                    cwd: cur_cwd,
                },
                size: half_size,
            },
            &label,
            half_size,
        ) else {
            return;
        };
        if let Some(tab_mut) = self.core.tabs.get_mut(self.core.active_tab)
            && tab_mut
                .tree
                .split_leaf_ordered(target_pane, new_pane_id, axis, new_first)
        {
            tab_mut.focused_pane = new_pane_id;
            tab_mut.zoomed = false;
        }
        self.mark_layout_dirty();
        self.poll_sessions_now();
    }

    /// Suspends the open session (`detach`, keeping backend process running on gateway).
    fn suspend_tab_by_session(&mut self, sid: SessionId) {
        let mut target_tab = None;
        for (idx, tab) in self.core.tabs.iter().enumerate() {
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
            for pid in self.core.remove_tab_collecting_leaves(idx) {
                if let Some(p) = self.panes.remove(&pid)
                    && let Some(h) = p.handle
                {
                    self.rt.spawn(async move {
                        let _ = h.detach().await;
                    });
                }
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
        self.core.close_pane_in_tab(tab_idx, pane_id);
        self.mark_layout_dirty();
        self.poll_sessions_now();
    }

    fn close_tab(&mut self, tab_idx: usize) {
        for pid in self.core.remove_tab_collecting_leaves(tab_idx) {
            if let Some(p) = self.panes.remove(&pid)
                && let Some(h) = p.handle
            {
                self.rt.spawn(async move {
                    let _ = h.kill().await;
                });
            }
        }
        self.mark_layout_dirty();
        self.poll_sessions_now();
    }

    fn tab_ids(&self) -> Vec<PaneId> {
        self.core.tabs.iter().map(|t| t.tree.first_leaf()).collect()
    }

    fn select_tab_by_id(&mut self, id: PaneId) {
        if let Some(index) = self.tab_ids().iter().position(|t| *t == id) {
            self.core.active_tab = index;
        }
    }

    /// Keeps the most-recently-used order and closes the switcher once Ctrl is let go.
    fn track_tabs(&mut self, ctx: &egui::Context) {
        let ids = self.tab_ids();
        if let Some(switcher) = &self.switcher {
            let (held, escape) = ctx.input(|i| {
                (
                    i.modifiers.ctrl || i.modifiers.command,
                    i.key_pressed(Key::Escape),
                )
            });
            if escape {
                self.switcher = None;
            } else if !held {
                let id = switcher.tabs[switcher.index];
                self.switcher = None;
                self.select_tab_by_id(id);
            } else {
                return;
            }
        }
        self.tab_order.retain(|t| ids.contains(t));
        if let Some(active) = ids.get(self.core.active_tab) {
            self.tab_order.retain(|t| t != active);
            self.tab_order.insert(0, *active);
        }
    }

    fn cycle_tab(&mut self, forward: bool, ctx: &egui::Context) {
        let ids = self.tab_ids();
        let held = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
        // Without a held key there is nothing to release, so switch at once.
        if self.prefs.tab_switcher == "traditional" || !held {
            if !ids.is_empty() {
                self.core.active_tab = interaction::step(self.core.active_tab, ids.len(), forward);
            }
            return;
        }
        if self.switcher.is_none() {
            let mut tabs = ids.clone();
            if self.prefs.tab_switcher == "mru" {
                tabs = self.tab_order.clone();
                tabs.extend(ids.iter().filter(|t| !self.tab_order.contains(t)));
            }
            let active = ids.get(self.core.active_tab);
            let index = tabs.iter().position(|t| Some(t) == active).unwrap_or(0);
            if !tabs.is_empty() {
                self.switcher = Some(Switcher { tabs, index });
            }
        }
        if let Some(switcher) = &mut self.switcher {
            switcher.index = interaction::step(switcher.index, switcher.tabs.len(), forward);
        }
    }

    fn request_close_tab(&mut self, index: usize) {
        let Some(tab) = self.core.tabs.get(index) else {
            return;
        };
        if self.prefs.warn_close_multiple && tab.tree.leaf_count() > 1 {
            self.confirm_close = Some(CloseRequest::Tab(tab.tree.first_leaf()));
        } else {
            self.close_tab(index);
        }
    }

    fn handle_close_request(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        // Without a tray icon a hidden window could never be brought back.
        if tray::SUPPORTED && !self.force_exit && self.prefs.minimize_to_tray {
            self.window_hidden = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            return;
        }
        // Asked whatever the warning settings say: this is the only copy of the text.
        if self.editor.as_ref().is_some_and(|e| e.buffer.dirty()) {
            self.window_hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            self.confirm_close = Some(CloseRequest::UnsavedFile);
            return;
        }
        if self.prefs.warn_close_multiple && self.core.tabs.len() > 1 && !self.close_confirmed {
            self.window_hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            self.confirm_close = Some(CloseRequest::Window);
        }
    }

    fn handle_tray_events(&mut self, ctx: &egui::Context) {
        for act in self.tray.drain() {
            match act {
                TrayAction::RestoreWindow => {
                    self.window_hidden = false;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                TrayAction::MinimizeToTray => {
                    self.window_hidden = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                }
                TrayAction::ToggleStartup => {
                    let tx = self.settings_tx.clone();
                    let ctx_c = ctx.clone();
                    self.rt.spawn_blocking(move || {
                        let target = !crate::startup::is_enabled();
                        let res = crate::startup::set_enabled(target)
                            .map(|()| crate::startup::is_enabled());
                        let _ = tx.send(SettingsBgEvent::LoginItem(res));
                        ctx_c.request_repaint();
                    });
                }
                TrayAction::Exit => {
                    self.window_hidden = false;
                    self.force_exit = true;
                    self.close_confirmed = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// The paste in this frame's events that the warning settings want confirmed.
    fn paste_to_confirm(&self, events: &[egui::Event], plain_ctrl_v: bool) -> Option<PendingPaste> {
        if plain_ctrl_v {
            return None;
        }
        let raw = events.iter().find_map(|e| match e {
            egui::Event::Paste(text) => Some(text),
            _ => None,
        })?;
        let text = self.trimmed_paste(raw);
        let reason = self.core.input_targets().iter().find_map(|pid| {
            let pane = self.panes.get(pid)?;
            if pane.prompt.is_some() || pane.attach_mode == AttachMode::Viewer {
                return None;
            }
            interaction::paste_warning(
                text,
                pane.canvas.bracketed_paste(),
                self.prefs.warn_large_paste,
                &self.prefs.warn_paste_newlines,
            )
        })?;
        Some(PendingPaste {
            text: text.to_string(),
            reason,
        })
    }

    fn trimmed_paste<'a>(&self, raw: &'a str) -> &'a str {
        if self.prefs.trim_paste_whitespace {
            raw.trim_end_matches(['\r', '\n', ' ', '\t'])
        } else {
            raw
        }
    }

    fn send_paste(&mut self, text: &str) {
        for pid in self.core.input_targets() {
            let Some(pane) = self.panes.get_mut(&pid) else {
                continue;
            };
            if pane.prompt.is_some() || pane.attach_mode == AttachMode::Viewer {
                continue;
            }
            let bytes = input::encode_paste(text, pane.canvas.bracketed_paste());
            pane.canvas.scroll_to_bottom();
            if let Some(ref h) = pane.handle {
                let _ = h.try_input(bytes);
            }
        }
    }

    /// Grows or shrinks the window so its first pane has the chosen columns and rows.
    fn apply_launch_size(&mut self, ui: &egui::Ui) {
        if !self.launch_size_pending {
            return;
        }
        // Too late to move the window under the user's hands.
        if self.started.elapsed() > Duration::from_secs(15) {
            self.launch_size_pending = false;
            return;
        }
        let ids = self.tab_ids();
        let lone = ids.len() == 1 && self.core.tabs[0].tree.leaf_count() == 1;
        let window = ui.ctx().input(|i| i.viewport().inner_rect);
        // The first frames still run at the old zoom, so give the layout a moment.
        if !lone || self.started.elapsed() < Duration::from_millis(600) {
            return;
        }
        let (Some(window), Some(pane)) = (window, self.panes.get_mut(&ids[0])) else {
            return;
        };
        let now = pane.canvas.current_size();
        let (cell_w, cell_h) =
            pane.canvas
                .cell_size(ui, self.prefs.font_size, self.prefs.line_height);
        let extra = |want: u16, have: u16, cell: f32| {
            if want == 0 {
                0.0
            } else {
                (f32::from(want) - f32::from(have)) * cell
            }
        };
        let size = window.size()
            + egui::vec2(
                extra(self.prefs.launch_cols, now.cols, cell_w),
                extra(self.prefs.launch_rows, now.rows, cell_h),
            );
        ui.ctx()
            .send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        self.launch_size_pending = false;
    }

    fn snap_window_to_grid(&mut self, ui: &egui::Ui) {
        if !self.prefs.snap_to_grid || self.launch_size_pending {
            return;
        }
        let (window, held, filled) = ui.ctx().input(|i| {
            let viewport = i.viewport();
            (
                viewport.inner_rect,
                i.pointer.any_down(),
                viewport.maximized == Some(true) || viewport.fullscreen == Some(true),
            )
        });
        let Some(window) = window else {
            return;
        };
        let due = self.grid_snap.settled(window.size(), held, Instant::now());
        if self.grid_snap.waiting() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        if !due || filled {
            return;
        }
        // Splits cannot all end on a cell at once, so only a single pane is snapped.
        let lone = self
            .core
            .tabs
            .get(self.core.active_tab)
            .is_some_and(|tab| tab.tree.leaf_count() == 1);
        let Some(pid) = self.active_pane_id().filter(|_| lone) else {
            return;
        };
        let Some(pane) = self.panes.get_mut(&pid).filter(|pane| pane.is_raw()) else {
            return;
        };
        let (w, h) = pane
            .canvas
            .cell_size(ui, self.prefs.font_size, self.prefs.line_height);
        let spare = grid_snap::leftover(
            pane.canvas.area,
            egui::vec2(terminal_view::PADDING_X, terminal_view::PADDING_Y),
            egui::vec2(w, h),
        );
        if spare != egui::Vec2::ZERO {
            let size = window.size() - spare;
            self.grid_snap.expect(size);
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        }
    }

    fn show_dialogs(&mut self, ctx: &egui::Context, p: &UiPalette) {
        if let Some(pending) = &self.pending_paste {
            // The first few lines, each cut short so the dialog stays small.
            let mut preview: Vec<String> = pending
                .text
                .lines()
                .take(5)
                .map(|line| line.chars().take(56).collect())
                .collect();
            if pending.text.lines().nth(5).is_some() {
                preview.push("…".to_string());
            }
            let preview = preview.join("\n");
            let body = tr("Check this before it goes to the shell: {}.")
                .replace("{}", &pending.reason.to_string());
            match dialogs::confirm(ctx, p, "Paste this text?", &body, Some(&preview), "Paste") {
                Some(true) => {
                    if let Some(pending) = self.pending_paste.take() {
                        self.send_paste(&pending.text);
                    }
                }
                Some(false) => self.pending_paste = None,
                None => {}
            }
        }
        if let Some(request) = self.confirm_close {
            let (title, body) = match request {
                CloseRequest::Window => (
                    "Close Oxidite?",
                    tr("{} tabs are open. Their sessions keep running on the gateway.")
                        .replace("{}", &self.core.tabs.len().to_string()),
                ),
                CloseRequest::UnsavedFile => (
                    "Discard unsaved changes?",
                    tr("The open file has changes that are not saved.").to_string(),
                ),
                CloseRequest::Tab(_) => (
                    "Close this tab?",
                    tr("It has several panes. Their shells will be ended.").to_string(),
                ),
            };
            match dialogs::confirm(ctx, p, title, &body, None, "Close") {
                Some(true) => {
                    self.confirm_close = None;
                    match request {
                        CloseRequest::Window => {
                            self.close_confirmed = true;
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        CloseRequest::UnsavedFile => {
                            self.close_editor(ctx);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        CloseRequest::Tab(id) => {
                            if let Some(index) = self.tab_ids().iter().position(|t| *t == id) {
                                self.close_tab(index);
                            }
                        }
                    }
                }
                Some(false) => self.confirm_close = None,
                None => {}
            }
        }
        if let Some(switcher) = &self.switcher {
            let titles: Vec<String> = switcher
                .tabs
                .iter()
                .map(|id| {
                    let tab = self.core.tabs.iter().find(|t| t.tree.first_leaf() == *id);
                    tab.and_then(|t| {
                        t.meta.title.clone().or_else(|| {
                            self.panes
                                .get(&t.focused_pane)
                                .map(|pane| pane.title.clone())
                        })
                    })
                    .unwrap_or_else(|| "shell".to_string())
                })
                .collect();
            let chosen = switcher.tabs.get(switcher.index).copied();
            if let Some(index) = dialogs::tab_switcher(ctx, p, &titles, switcher.index) {
                let id = switcher.tabs[index];
                self.switcher = None;
                self.select_tab_by_id(id);
            } else if chosen.is_none() {
                self.switcher = None;
            }
        }
    }

    fn focus_next_pane(&mut self) {
        self.core.focus_next_pane();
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
        for (t_idx, tab) in self.core.tabs.iter_mut().enumerate() {
            let mut leaves = Vec::new();
            tab.tree.collect_leaves(&mut leaves);
            for pid in leaves {
                if self.panes.get(&pid).and_then(|p| p.session_id) == Some(sid) {
                    self.core.active_tab = t_idx;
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

    /// Clears markers on the visible tab and flashes the taskbar for a bell while unfocused.
    fn update_tab_alerts(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.focused);
        let mut rang = false;
        for pane in self.panes.values_mut() {
            rang |= std::mem::take(&mut pane.rang);
        }
        if rang && !focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        let mut attention = false;
        let mut watching = false;
        let mut leaves = Vec::new();
        for (index, tab) in self.core.tabs.iter().enumerate() {
            let seen = focused && index == self.core.active_tab;
            watching |= tab.meta.notify_done;
            leaves.clear();
            tab.tree.collect_leaves(&mut leaves);
            for id in &leaves {
                let Some(pane) = self.panes.get_mut(id) else {
                    continue;
                };
                let exited = matches!(pane.session_state, SessionState::Exited { .. });
                let commands = pane.canvas.terminal.commands_finished;
                // Always taken, so one completion is never announced twice.
                let polled = pane.process_done.take();
                let done = pane.watch.observe(commands, exited).or(polled);
                let unread = std::mem::take(&mut pane.new_unread);
                if seen {
                    pane.alert = None;
                    continue;
                }
                let name = tab.meta.title.as_deref().unwrap_or(&pane.title);
                if let Some(what) = done {
                    pane.alert = Some(TabAlert::Done);
                    if tab.meta.notify_done {
                        notify::send(name, &format!("{what} finished"));
                        attention = true;
                    }
                } else if unread && tab.meta.notify_activity {
                    notify::send(name, "New output");
                    attention = true;
                }
            }
        }
        if attention && !focused {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Informational,
            ));
        }
        // Process polling runs from `update`, which an idle window would otherwise skip.
        if watching {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
    }

    fn run_tab_command(&mut self, index: usize, command: TabCommand) {
        let Some(tab) = self.core.tabs.get_mut(index) else {
            return;
        };
        match command {
            TabCommand::Rename => {
                let current = tab.meta.title.clone().or_else(|| {
                    self.panes
                        .get(&tab.focused_pane)
                        .map(|pane| pane.title.clone())
                });
                self.renaming = Some((tab.focused_pane, current.unwrap_or_default()));
            }
            TabCommand::Duplicate => self.duplicate_tab(index),
            TabCommand::Color(color) => tab.meta.color = color,
            TabCommand::ToggleNotifyDone => tab.meta.notify_done ^= true,
            TabCommand::ToggleNotifyActivity => tab.meta.notify_activity ^= true,
        }
    }

    /// A new tab with the same shell and directory, or the same remote target.
    fn duplicate_tab(&mut self, index: usize) {
        let Some((meta, pane)) = self.core.tabs.get(index).and_then(|tab| {
            let pane = self.panes.get(&tab.focused_pane)?;
            Some((tab.meta.clone(), pane))
        }) else {
            return;
        };
        let backend = match &pane.backend {
            Some(BackendSpec::LocalPty { .. }) | None if !pane.is_ssh => BackendSpec::LocalPty {
                shell: pane.requested_shell.clone(),
                cwd: pane
                    .canvas
                    .terminal
                    .cwd
                    .as_ref()
                    .map(|c| c.display().to_string()),
            },
            Some(remote) => remote.clone(),
            None => {
                self.set_toast("Reconnect from New session: this pane's login was not kept");
                return;
            }
        };
        let label = pane.title.clone();
        let size = self.initial_pane_size();
        let tabs_before = self.core.tabs.len();
        self.core.active_tab = index;
        self.spawn_new_tab_target(SessionTarget::Create { backend, size }, &label);
        if self.core.tabs.len() > tabs_before
            && let Some(new) = self.core.tabs.get_mut(self.core.active_tab)
        {
            new.meta = meta;
        }
    }

    fn active_session_id(&self) -> Option<String> {
        let sid = self.active_pane()?.session_id?;
        Some(sid.to_string())
    }

    fn session_handle(&self, session_id: &str) -> Option<SessionClientHandle> {
        let target = Uuid::parse_str(session_id).ok()?;
        self.panes
            .values()
            .find(|p| p.session_id == Some(target))
            .and_then(|p| p.handle.clone())
    }

    fn cancel_waiting_shell(&self, session_id: &str) {
        if let Some(handle) = self.session_handle(session_id) {
            self.rt.spawn(async move {
                let _ = handle.input(vec![0x03]).await;
            });
        }
    }

    /// Returns false when the open file cannot be replaced yet.
    fn open_editor(
        &mut self,
        session: String,
        path: String,
        done_marker: Option<String>,
        ctx: &egui::Context,
    ) -> bool {
        if self.editor.as_ref().is_some_and(Editor::is_busy) {
            self.set_toast("Save and close the open file first");
            return false;
        }
        let Some(rest) = self.rest.clone() else {
            return false;
        };
        self.close_editor(ctx);
        let mut editor = Editor::open(&self.rt, rest, ctx.clone(), session, path);
        editor.done_marker = done_marker;
        self.editor = Some(editor);
        self.core.focus_mode = false;
        true
    }

    /// Closes the editor and releases a shell that is waiting for it.
    fn close_editor(&mut self, ctx: &egui::Context) {
        let Some(editor) = self.editor.take() else {
            return;
        };
        if let Some(marker) = editor.done_marker
            && let Some(rest) = self.rest.clone()
        {
            let handle = self.session_handle(&editor.session);
            let tx_c = self.tx.clone();
            let path = editor.path;
            let ctx = ctx.clone();
            self.rt.spawn(async move {
                if rest
                    .fs_write(&editor.session, &marker, "", None)
                    .await
                    .is_err()
                    && let Some(h) = handle
                {
                    let _ = h.input(vec![0x03]).await;
                    let _ = tx_c.send(AppMsg::EditorMarkerWriteFailed(path));
                }
                ctx.request_repaint();
            });
        }
        self.git_dock.file_viewer.close();
    }

    fn poll_editor_requests(&mut self, ctx: &egui::Context) {
        if let Some(err) = self
            .editor
            .as_mut()
            .and_then(Editor::poll_waiting_load_abort)
            && let Some(aborted) = self.editor.take()
        {
            self.cancel_waiting_shell(&aborted.session);
            self.git_dock.file_viewer.close();
            self.set_toast(format!(
                "Cannot open {} ({err}) — cancelled waiting shell",
                aborted.path
            ));
        }

        let mut arrived = Vec::new();
        for pane in self.panes.values_mut() {
            let count = pane.canvas.terminal.editor_requests;
            if count == pane.seen_editor_requests {
                continue;
            }
            pane.seen_editor_requests = count;
            // History replayed on reattach to an existing session must not reopen old requests.
            if pane.started_via_attach && pane.created_at.elapsed() < Duration::from_secs(1) {
                continue;
            }
            if let (Some((nonce, path)), Some(sid)) =
                (pane.canvas.terminal.editor_request.clone(), pane.session_id)
            {
                arrived.push(EditRequest {
                    session: sid.to_string(),
                    done_marker: format!("{path}.oxidite-done-{nonce}"),
                    path,
                });
            }
        }
        let busy = self.editor.as_ref().is_some_and(Editor::is_busy);
        // Any output can carry a request (cat of a file, a remote host), so none opens unasked.
        for request in arrived {
            if !self.edit_approvals.push(request) {
                self.set_toast("Too many shells are waiting for the editor");
            }
        }
        self.confirm_editor_request(ctx, busy);
        if let Some(next) = self.edit_queue.next(busy) {
            self.open_editor(next.session, next.path, Some(next.done_marker), ctx);
        }
    }

    /// Asks before opening the oldest requested file, showing its full path.
    fn confirm_editor_request(&mut self, ctx: &egui::Context, busy: bool) {
        let Some(request) = self.edit_approvals.front() else {
            return;
        };
        let path = request.path.clone();
        let (mut open, mut deny) = (false, false);
        egui::Window::new("Open file in editor?")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_max_width(520.0);
                ui.label("A program in a terminal asks to open this file on the gateway computer:");
                ui.add(egui::Label::new(RichText::new(&path).monospace()).wrap());
                ui.label("Deny unless you just asked for it. Denying sends Ctrl+C to that pane.");
                ui.horizontal(|ui| {
                    open = ui.button("Open").clicked();
                    deny = ui.button("Deny").clicked();
                });
            });
        if !open && !deny {
            return;
        }
        let Some(request) = self.edit_approvals.next(false) else {
            return;
        };
        if deny {
            self.cancel_waiting_shell(&request.session);
        } else if !self.edit_queue.push(request) {
            self.set_toast("Too many shells are waiting for the editor");
        } else if busy {
            self.set_toast("A shell is waiting: close the open file to continue");
        }
    }

    /// Releases every waiting shell before the process ends (falls back to Ctrl+C if the marker
    /// lies outside allowed gateway folders).
    fn release_waiting_shells(&mut self) {
        let Some(rest) = self.rest.clone() else {
            return;
        };
        let mut waiting: Vec<(String, String)> = self
            .edit_queue
            .drain()
            .map(|r| (r.session, r.done_marker))
            .collect();
        if let Some(editor) = self.editor.take()
            && let Some(marker) = editor.done_marker
        {
            waiting.push((editor.session, marker));
        }
        // Requests nobody approved get no marker file, only the interrupt.
        let requested: Vec<String> = self.edit_approvals.drain().map(|r| r.session).collect();
        let unapproved: Vec<SessionClientHandle> = requested
            .iter()
            .filter_map(|session| self.session_handle(session))
            .collect();
        if waiting.is_empty() && unapproved.is_empty() {
            return;
        }
        let items: Vec<(String, String, Option<SessionClientHandle>)> = waiting
            .into_iter()
            .map(|(session, marker)| {
                let handle = self.session_handle(&session);
                (session, marker, handle)
            })
            .collect();
        self.rt.block_on(async {
            for h in unapproved {
                let _ = tokio::time::timeout(Duration::from_millis(800), h.input(vec![0x03])).await;
            }
            for (session, marker, handle) in items {
                let write = rest.fs_write(&session, &marker, "", None);
                let wrote = matches!(
                    tokio::time::timeout(Duration::from_secs(2), write).await,
                    Ok(Ok(()))
                );
                if !wrote && let Some(h) = handle {
                    let _ =
                        tokio::time::timeout(Duration::from_millis(800), h.input(vec![0x03])).await;
                }
            }
        });
    }

    /// Runs an external tool on `path` in a new tab on the gateway.
    fn open_with(&mut self, tool: Tool, path: &str) {
        let cwd = std::path::Path::new(path)
            .parent()
            .map(|d| d.display().to_string());
        let size = self.initial_pane_size();
        let profile = self.default_profile();
        let kind = match &profile {
            Some(id) => infer_shell_kind_from_id(id, &self.shell_profiles),
            None => self
                .shell_profiles
                .iter()
                .find(|p| p.is_default)
                .map(|p| p.kind.clone()),
        };
        // OpenCode takes no path, so nothing from the file name is typed for it.
        let quoted = if tool == Tool::OpenCode {
            Some(String::new())
        } else {
            shell_quote::quote(kind.as_deref(), path, tool == Tool::VsCode)
        };
        let Some(quoted) = quoted else {
            self.set_toast(UNQUOTABLE);
            return;
        };
        let command = tool.command(&quoted);
        self.spawn_new_tab_target_with_cmd(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: profile,
                    cwd,
                },
                size,
            },
            tool.label(),
            Some(format!("{command}\r")),
        );
    }

    fn show_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some((pane_id, mut name)) = self.renaming.take() else {
            return;
        };
        let (mut save, mut cancel) = (false, ctx.input(|i| i.key_pressed(Key::Escape)));
        egui::Window::new("Rename tab")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                let edit = ui.add(TextEdit::singleline(&mut name).desired_width(260.0));
                if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    save = true;
                } else if !edit.has_focus() && !edit.lost_focus() {
                    edit.request_focus();
                }
                ui.horizontal(|ui| {
                    save |= ui.button("Save").clicked();
                    cancel |= ui.button("Cancel").clicked();
                });
            });
        if save {
            let mut leaves = Vec::new();
            for tab in &mut self.core.tabs {
                leaves.clear();
                tab.tree.collect_leaves(&mut leaves);
                if leaves.contains(&pane_id) {
                    tab.meta.rename(&name);
                }
            }
        } else if !cancel {
            self.renaming = Some((pane_id, name));
        }
    }

    /// Reattaches panes whose sessions are still running and reopens local shells that are not.
    fn restore_layout(&mut self) {
        let Some(saved) = self.pending_layout.take() else {
            return;
        };
        if !self.core.tabs.is_empty() {
            return;
        }
        let live: Vec<String> = self
            .remote_sessions
            .iter()
            .filter(|s| {
                let state = s.state.to_string().to_ascii_lowercase();
                !state.contains("exited") && !state.contains("failed")
            })
            .map(|s| s.id.clone())
            .collect();
        let mut opened = 0;
        for (index, tab) in saved.tabs.iter().enumerate() {
            let tree = tab.restore(&mut |pane| {
                if opened >= layout::MAX_RESTORED_PANES {
                    return None;
                }
                let id = self.reopen_pane(pane, &live)?;
                opened += 1;
                Some(id)
            });
            if let Some(tree) = tree {
                let focused_pane = tree.first_leaf();
                self.core.tabs.push(TabWorkspace {
                    tree,
                    focused_pane,
                    zoomed: false,
                    broadcast: false,
                    meta: saved.meta.get(index).cloned().unwrap_or_default(),
                });
            }
        }
        self.core.active_tab = saved.active_tab;
        self.core.clamp_active_tab();
    }

    fn open_requested(&mut self) {
        let command = std::mem::take(&mut self.open_command);
        if command.is_empty() {
            self.open_requested_folder();
            return;
        }
        let Some(line) = instance::shell_line(&command) else {
            self.set_toast("Could not run that program: its arguments cannot be typed");
            return;
        };
        let cwd = self.open_dir.take().map(|d| d.display().to_string());
        let size = self.initial_pane_size();
        self.spawn_new_tab_target_with_cmd(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: self.default_profile(),
                    cwd,
                },
                size,
            },
            &command[0],
            // The return runs it.
            Some(format!("{line}\r")),
        );
    }

    /// Listens for new launches while the setting asks for it, and opens what they send.
    fn serve_new_launches(&mut self, ctx: &egui::Context) {
        if self.prefs.new_instance != "attach" {
            self.instance = None;
            return;
        }
        let focused = ctx.input(|i| i.focused);
        if self.instance.is_none() {
            let ctx = ctx.clone();
            self.instance = instance::Listener::start(move || ctx.request_repaint());
        } else if focused
            && !self.had_focus
            && let Some(listener) = &self.instance
        {
            listener.claim();
        }
        self.had_focus = focused;
        // Until the gateway answers there is nowhere to open a tab.
        if self.rest.is_none() {
            return;
        }
        let Some(request) = self
            .instance
            .as_ref()
            .and_then(|l| l.requests.try_recv().ok())
        else {
            return;
        };
        self.open_command = request.command;
        self.open_dir = request.cwd.filter(|d| d.is_dir());
        if self.open_command.is_empty() && self.open_dir.is_none() {
            self.spawn_local_tab();
        } else {
            self.open_requested();
        }
        self.window_hidden = false;
        tray::restore_main_window();
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn open_requested_folder(&mut self) {
        let Some(dir) = self.open_dir.take() else {
            return;
        };
        let pane = SavedPane {
            cwd: Some(dir.display().to_string()),
            title: dir
                .file_name()
                .map_or_else(|| "shell".into(), |n| n.to_string_lossy().into_owned()),
            ..SavedPane::default()
        };
        // Same path as a restored shell, so a refused folder falls back to the default one.
        let Some(id) = self.reopen_pane(&pane, &[]) else {
            return;
        };
        let position = self.prefs.new_tab_position.clone();
        self.core.insert_tab(
            TabWorkspace {
                tree: SplitNode::Leaf(id),
                focused_pane: id,
                zoomed: false,
                broadcast: false,
                meta: TabMeta::default(),
            },
            &position,
        );
    }

    fn reopen_pane(&mut self, saved: &SavedPane, live: &[String]) -> Option<PaneId> {
        let size = self.initial_pane_size();
        let running = saved
            .session
            .as_ref()
            .filter(|id| live.contains(id))
            .and_then(|id| Uuid::parse_str(id).ok());
        let target = match running {
            Some(session_id) => SessionTarget::Attach {
                session_id,
                mode: AttachMode::Writer,
                last_offset: None,
            },
            // Ended SSH panes preserve their layout slot and target metadata for reconnect.
            None if saved.ssh => {
                let size = self.initial_pane_size();
                let pane_id = self.alloc_id();
                self.panes.insert(
                    pane_id,
                    PaneState {
                        title: saved.title.clone(),
                        session_id: None,
                        canvas: TerminalCanvas::new(size.cols, size.rows),
                        blocks: CommandBlockList::default(),
                        composer: ComposerState::default(),
                        raw_override: false,
                        deferred_resize: None,
                        last_resize_ev: None,
                        can_resize: false,
                        handle: None,
                        event_rx: None,
                        link: LinkState::Closed,
                        session_state: SessionState::Failed {
                            reason: "SSH session ended. Open SSH modal to reconnect.".into(),
                        },
                        attach_mode: AttachMode::Writer,
                        viewers_count: 0,
                        error_banner: Some(
                            saved
                                .ssh_target
                                .as_ref()
                                .map(|t| {
                                    format!(
                                        "Previous SSH session ended ({}@{}:{}). Start a new SSH session to reconnect.",
                                        t.user, t.host, t.port
                                    )
                                })
                                .unwrap_or_else(|| "Previous SSH session ended.".into()),
                        ),
                        prompt: None,
                        bytes_rx: 0,
                        is_ssh: true,
                        ssh_target: saved.ssh_target.clone(),
                        shell_kind: None,
                        requested_shell: saved.shell.clone(),
                        active_agent: None,
                        project_report: None,
                        project_scan_loading: false,
                        last_scanned_cwd: None,
                        banner_dismissed: false,
                        pending_startup_cmd: None,
                        seen_editor_requests: 0,
                        started_via_attach: false,
                        alert: None,
                        new_unread: false,
                        watch: JobWatch::default(),
                        process_done: None,
                        backend: None,
                        seen_bells: 0,
                        rang: false,
                        restoring: None,
                        created_at: Instant::now(),
                        split: false,
                        was_full_screen: false,
                        raw_line_buf: String::new(),
                        agent_seen_alt_screen: false,
                        agent_exit_grace_until: None,
                        git: PaneGit::default(),
                    },
                );
                return Some(pane_id);
            }
            None => SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: saved.shell.clone(),
                    cwd: saved
                        .cwd
                        .clone()
                        .filter(|dir| std::path::Path::new(dir).is_dir()),
                },
                size,
            },
        };
        let creating = matches!(target, SessionTarget::Create { .. });
        let id = self.spawn_pane(target, &saved.title, size)?;
        if let Some(pane) = self.panes.get_mut(&id) {
            pane.requested_shell = saved.shell.clone();
            pane.is_ssh = saved.ssh;
            pane.ssh_target.clone_from(&saved.ssh_target);
            // Keep the directory in the saved layout until the shell reports its own.
            pane.canvas.terminal.cwd = saved.cwd.as_ref().map(PathBuf::from);
            pane.restoring = (creating && saved.cwd.is_some()).then(|| saved.clone());
        }
        Some(id)
    }

    /// The gateway refuses some directories (system folders, outside the workspace roots), so a
    /// restored shell that fails that way starts again in the default one.
    fn retry_restored_pane(&mut self, old: PaneId) {
        let Some(saved) = self.panes.get_mut(&old).and_then(|p| p.restoring.take()) else {
            return;
        };
        let without_cwd = SavedPane {
            session: None,
            cwd: None,
            ..saved
        };
        let Some(new) = self.reopen_pane(&without_cwd, &[]) else {
            return;
        };
        for tab in &mut self.core.tabs {
            if tab.tree.replace_leaf(old, new) && tab.focused_pane == old {
                tab.focused_pane = new;
            }
        }
        if let Some(handle) = self.panes.remove(&old).and_then(|p| p.handle) {
            self.rt.spawn(async move {
                let _ = handle.kill().await;
            });
        }
    }

    /// `None` until the previous layout has been handled, so it is never overwritten early.
    fn layout_json(&self) -> Option<String> {
        if self.pending_layout.is_some() {
            return None;
        }
        let saved_pane = |id: PaneId| {
            self.panes
                .get(&id)
                .map_or_else(SavedPane::default, |p| SavedPane {
                    session: p.session_id.map(|sid| sid.to_string()),
                    shell: p.requested_shell.clone(),
                    cwd: p
                        .canvas
                        .terminal
                        .cwd
                        .as_ref()
                        .map(|c| c.display().to_string()),
                    ssh: p.is_ssh,
                    title: p.title.clone(),
                    ssh_target: p.ssh_target.clone(),
                })
        };
        let layout = SavedLayout {
            active_tab: self.core.active_tab,
            meta: self.core.tabs.iter().map(|t| t.meta.clone()).collect(),
            tabs: self
                .core
                .tabs
                .iter()
                .map(|t| SavedNode::capture(&t.tree, &saved_pane))
                .collect(),
        };
        serde_json::to_string(&layout).ok()
    }

    fn mark_layout_dirty(&mut self) {
        self.layout_checked_at = Instant::now() - Duration::from_secs(5);
    }

    fn save_layout_if_changed(&mut self) {
        let wait = Duration::from_secs(2).saturating_sub(self.layout_checked_at.elapsed());
        if !wait.is_zero() {
            // An idle window repaints rarely, so ask for the frame that will save this change.
            self.ctx.request_repaint_after(wait);
            return;
        }
        self.layout_checked_at = Instant::now();
        let Some(json) = self.layout_json() else {
            return;
        };
        if json != self.saved_layout_json {
            self.saved_layout_json.clone_from(&json);
            self.rt.spawn_blocking(move || {
                let _ = layout::save(&layout_path(), &json);
            });
        }
    }

    fn broadcasting(&self) -> bool {
        self.core
            .tabs
            .get(self.core.active_tab)
            .is_some_and(|tab| tab.broadcast && tab.tree.leaf_count() > 1)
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
                                let local = shells
                                    .iter()
                                    .any(|s| (s.id == "default" || s.id == "local") && s.available);
                                let ps = shells.iter().any(|s| {
                                    (s.id == "SystemPowerShell" || s.id == "powershell")
                                        && s.available
                                });
                                let _ = tx_c.send(AppMsg::ShellsProbed(local, ps));
                                ctx_c.request_repaint();
                            }
                            if let Ok(profiles) = r_c.list_shell_profiles().await {
                                let _ = tx_c.send(AppMsg::ShellProfilesLoaded(profiles));
                                ctx_c.request_repaint();
                            }
                            if let Ok(agents) = r_c.list_agent_clis().await {
                                let _ = tx_c.send(AppMsg::AgentClisLoaded(agents));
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
                    self.gateway_poll_misses = 0;
                    self.user_stopped_gateway = false;
                    if self.recovering_gateway {
                        self.recovering_gateway = false;
                        if self.pending_layout.is_some() {
                            self.core.tabs.clear();
                            self.panes.clear();
                        }
                    }
                    self.last_status_msg = "Gateway connected".to_string();
                    self.push_activity(None, "gateway", "Connected", "Running");
                    self.poll_sessions_now();
                }
                AppMsg::GatewayReady(Err(err)) => {
                    self.recovering_gateway = false;
                    self.gateway_error = Some(err.clone());
                    self.last_status_msg = err.clone();
                    self.push_activity(None, "gateway", err, "Failed");
                }
                AppMsg::RemoteSessions(Ok(list)) => {
                    self.gateway_poll_misses = 0;
                    let mut panes_to_rescan: Vec<PaneId> = Vec::new();
                    let mut agent_resizes: Vec<(SessionClientHandle, TermSize)> = Vec::new();
                    for s in &list {
                        let Ok(uid) = Uuid::parse_str(&s.id) else {
                            continue;
                        };
                        for (&pid, pane) in &mut self.panes {
                            if pane.session_id == Some(uid) {
                                let was_agent = pane.active_agent.is_some();
                                let in_exit_grace = pane
                                    .agent_exit_grace_until
                                    .is_some_and(|until| Instant::now() < until);
                                if s.active_agent.is_none() {
                                    pane.agent_exit_grace_until = None;
                                    pane.agent_seen_alt_screen = false;
                                }
                                if !(in_exit_grace && !was_agent && s.active_agent.is_some()) {
                                    pane.active_agent = s.active_agent.clone();
                                }
                                if let Some(ended) =
                                    pane.watch.observe_process(s.foreground_process.as_deref())
                                {
                                    pane.process_done = Some(ended);
                                }
                                if !was_agent
                                    && pane.active_agent.is_some()
                                    && let Some(ref h) = pane.handle
                                {
                                    // Immediately sync exact viewport size when a coding agent starts.
                                    agent_resizes.push((h.clone(), pane.canvas.current_size()));
                                }
                                pane.shell_kind = s.shell_kind.clone();
                                if pane.active_agent.is_some()
                                    && let Some(ref ag_lbl) = s.agent_label
                                {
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
                    self.restore_layout();
                    self.open_requested();
                    if std::mem::take(&mut self.open_default_tab) && self.core.tabs.is_empty() {
                        self.spawn_local_tab();
                    }
                }
                AppMsg::RemoteSessions(Err(_)) => {
                    let is_local = self
                        .bootstrap
                        .as_ref()
                        .is_some_and(|b| gateway::is_loopback_base_url(b.base_url.as_str()));
                    if is_local {
                        self.gateway_poll_misses = self.gateway_poll_misses.saturating_add(1);
                        if self.gateway_poll_misses == 2 {
                            self.set_toast("Gateway stopped — prior sessions ended.");
                            self.last_status_msg = "Gateway stopped — prior sessions ended".into();
                            for pane in self.panes.values_mut() {
                                if pane.link != LinkState::Closed {
                                    pane.link = LinkState::Closed;
                                    pane.session_state = SessionState::Failed {
                                        reason: "Gateway stopped".into(),
                                    };
                                    if let Some(h) = pane.handle.take() {
                                        self.rt.spawn(async move {
                                            let _ = h.detach().await;
                                        });
                                    }
                                }
                            }
                            if !self.user_stopped_gateway
                                && !self.recovering_gateway
                                && !self.panes.is_empty()
                            {
                                if let Some(json) = self.layout_json()
                                    && let Ok(parsed) = serde_json::from_str::<SavedLayout>(&json)
                                {
                                    self.pending_layout = Some(parsed);
                                }
                                self.recovering_gateway = true;
                                self.rest = None;
                                self.bootstrap = None;
                                self.set_toast(
                                    "Local gateway stopped — restarting and restoring shells…",
                                );
                                let boot_tx = self.tx.clone();
                                let boot_ctx = self.ctx.clone();
                                self.rt.spawn(async move {
                                    let res = gateway::ensure_local_gateway().await;
                                    let _ = boot_tx.send(AppMsg::GatewayReady(res));
                                    boot_ctx.request_repaint();
                                });
                            }
                        }
                    }
                }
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
                    let pid = match &ev {
                        ComposerEvent::CompletionsLoaded { pane_id, .. } => *pane_id,
                    };
                    if let Some(pane) = self.panes.get_mut(&pid) {
                        pane.composer.apply_event(ev);
                    }
                }
                AppMsg::Settings(ev) => {
                    let was_stopped_op =
                        matches!(ev, SettingsBgEvent::GatewayToggled { started: false, .. });
                    let restarted = self.settings.apply_event(
                        ev,
                        &self.rt,
                        self.rest.as_ref(),
                        &self.settings_tx,
                        &self.ctx,
                    );
                    if was_stopped_op && !self.settings.gateway_running {
                        self.user_stopped_gateway = true;
                        self.rest = None;
                        self.bootstrap = None;
                    }
                    if restarted {
                        self.user_stopped_gateway = false;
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
                AppMsg::CopyFailed(text) => {
                    self.ctx.copy_text(text);
                    self.set_toast("Copied as plain text");
                }
                AppMsg::EditorMarkerWriteFailed(path) => {
                    self.set_toast(format!(
                        "Could not release marker for {path}; cancelled waiting shell"
                    ));
                }
                AppMsg::ShellProfilesLoaded(profiles) => {
                    self.shell_profiles = profiles.clone();
                    self.settings.shell_profiles = profiles.clone();
                    self.new_modal.shell_profiles = profiles;
                }
                AppMsg::AgentClisLoaded(agents) => {
                    self.new_modal.agent_clis = agents;
                }
                AppMsg::RemoteSettingsLoaded(dto) => {
                    self.prefs.apply_server_dto(&dto);
                    self.settings.forget_baseline();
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
                AppMsg::FilesChosenForAttach(paths) => {
                    self.upload_files_to_active(paths);
                }
                AppMsg::AttachmentUploaded(pid, Ok(att)) => {
                    let kind = self.panes.get(&pid).and_then(|p| p.shell_kind.clone());
                    let Some(quoted) = shell_quote::quote(kind.as_deref(), &att.path, false) else {
                        self.set_toast(UNQUOTABLE);
                        continue;
                    };
                    if let Some(pane) = self.panes.get_mut(&pid) {
                        if !pane.is_raw() {
                            if !pane.composer.buffer.is_empty()
                                && !pane.composer.buffer.ends_with(' ')
                            {
                                pane.composer.buffer.push(' ');
                            }
                            pane.composer.buffer.push_str(&quoted);
                            pane.composer.request_focus = true;
                        } else if let Some(ref h) = pane.handle {
                            let handle = h.clone();
                            let bytes = format!("{quoted} ").into_bytes();
                            self.rt.spawn(async move {
                                let _ = handle.input(bytes).await;
                            });
                        }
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
                return;
            }
        }

        // Drain each pane's bounded SessionEvent queue directly so a slow UI applies genuine
        // channel backpressure back into SessionClientActor and server Ack flow control.
        let pane_ids: Vec<PaneId> = self.panes.keys().copied().collect();
        let mut more_pending = false;
        'panes: for pane_id in pane_ids {
            let mut batch = Vec::new();
            if let Some(pane) = self.panes.get_mut(&pane_id)
                && let Some(rx) = pane.event_rx.as_mut()
            {
                while batch.len() < 64 {
                    match rx.try_recv() {
                        Ok(ev) => batch.push(ev),
                        Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                            pane.event_rx = None;
                            break;
                        }
                    }
                }
                if batch.len() == 64 {
                    more_pending = true;
                }
            }
            for ev in batch {
                processed += 1;
                self.handle_session_event(pane_id, ev, active_sid.as_deref());
                if processed >= MAX_MSGS_PER_FRAME || started.elapsed() >= MAX_DRAIN_TIME {
                    more_pending = true;
                    break 'panes;
                }
            }
        }
        if more_pending {
            self.ctx.request_repaint();
        }
    }

    fn handle_session_event(
        &mut self,
        pane_id: PaneId,
        event: SessionEvent,
        active_sid: Option<&str>,
    ) {
        let mut activity_entry: Option<(Option<String>, String, String, String)> = None;
        let mut created_sid = None;
        let mut startup_dispatch: Option<(SessionClientHandle, TermSize, String)> = None;
        let mut trigger_scan = false;
        let mut refused = false;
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
                    pane.restoring = None;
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
            refused = pane.restoring.is_some() && matches!(event, SessionEvent::Error { .. });
            apply_session_event(pane, event);
        }
        if let Some((handle, sz, cmd)) = startup_dispatch {
            self.rt.spawn(async move {
                let _ = handle.resize(sz).await;
                tokio::time::sleep(Duration::from_millis(120)).await;
                let _ = handle.input(cmd.into_bytes()).await;
            });
        }
        if refused {
            self.retry_restored_pane(pane_id);
        }
        if trigger_scan {
            self.spawn_project_scan_for_pane(pane_id);
        }
        if let Some((sid_o, title, det, kind)) = activity_entry {
            self.push_activity(sid_o, title, det, kind);
        }
        if let Some(new_sid) = created_sid {
            self.poll_sessions_now();
            if active_sid == Some(new_sid.as_str())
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

    fn copy_selection(&mut self, copied: Copied, ctx: &egui::Context) {
        self.set_toast(tr("Copied selection"));
        if !copied.is_rich() {
            ctx.copy_text(copied.text);
            return;
        }
        if self.rich_clipboard.is_none() {
            let tx = self.tx.clone();
            let ctx = ctx.clone();
            self.rich_clipboard = RichClipboard::start(move |text| {
                let _ = tx.send(AppMsg::CopyFailed(text));
                ctx.request_repaint();
            });
        }
        let refused = match &self.rich_clipboard {
            Some(clipboard) => clipboard.put(copied).err(),
            None => Some(copied),
        };
        if let Some(copied) = refused {
            ctx.copy_text(copied.text);
        }
    }

    fn execute_action(&mut self, act: AppAction, ctx: &egui::Context) {
        match act {
            AppAction::CopySelection => {
                if let Some(pane) = self.active_pane()
                    && let Some(copied) = pane
                        .canvas
                        .selected_copy(&self.vt_theme, &self.prefs.copy_formats)
                {
                    self.copy_selection(copied, ctx);
                }
            }
            AppAction::PasteClipboard => {
                let active_is_raw = self.active_pane().is_none_or(|pane| pane.is_raw());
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
                if let Some(pid) = self.core.active_pane_id() {
                    self.close_pane(self.core.active_tab, pid);
                }
            }
            AppAction::SplitHorizontal => self.split_active_pane(SplitAxis::Horizontal),
            AppAction::SplitVertical => self.split_active_pane(SplitAxis::Vertical),
            AppAction::ToggleZoomPane => self.core.toggle_focus_mode(),
            AppAction::NextPane => self.focus_next_pane(),
            AppAction::NextTab => self.cycle_tab(true, ctx),
            AppAction::PreviousTab => self.cycle_tab(false, ctx),
            AppAction::SearchWeb => {
                let selected = self.active_pane().and_then(|p| p.canvas.selected_text());
                match selected {
                    Some(text) => match interaction::search_url(&self.prefs.search_url, &text) {
                        Some(url) => {
                            let _ = host_control::open_url_in_default_browser(&url);
                        }
                        None => self.set_toast("The search address needs http(s) and %s"),
                    },
                    None => self.set_toast("Select text in the terminal view first"),
                }
            }
            AppAction::HighlightSelection => {
                if !self.prefs.color_selection_keys {
                    self.set_toast("Turn on coloring in Settings, Interaction");
                } else if !self
                    .active_pane_mut()
                    .is_some_and(|p| p.canvas.highlight_selection())
                {
                    self.set_toast("Select text in the terminal view first");
                }
            }
            AppAction::ClearHighlights => {
                if let Some(pane) = self.active_pane_mut() {
                    pane.canvas.clear_highlights();
                }
            }
            AppAction::ClearBlocks => {
                if let Some(pane) = self.active_pane_mut() {
                    pane.blocks.clear_with_canvas(&pane.canvas);
                }
            }
            AppAction::ToggleCommandPalette => self.palette.toggle(),
            AppAction::ToggleSidebar => self.core.show_sidebar = !self.core.show_sidebar,
            AppAction::ToggleDiffPane => {
                self.core.show_diff_pane = !self.core.show_diff_pane;
            }
            AppAction::ToggleGitPanel => {
                self.core.show_git_dock = !self.core.show_git_dock;
                if self.core.show_git_dock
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
                if self.active_pane().is_some_and(|p| p.split) {
                    self.set_toast("Split panes always use the composer");
                } else if let Some(pane) = self.active_pane_mut() {
                    let currently_raw = pane.is_raw();
                    if currently_raw {
                        pane.raw_override = false;
                        pane.composer.visible = true;
                        pane.composer.request_focus = true;
                        pane.blocks.sync_from_terminal(&pane.canvas);
                    } else {
                        pane.raw_override = true;
                        pane.composer.visible = false;
                    }
                }
            }
            AppAction::ToggleBroadcast => {
                let on = self
                    .core
                    .tabs
                    .get_mut(self.core.active_tab)
                    .filter(|tab| tab.tree.leaf_count() > 1)
                    .map(|tab| {
                        tab.broadcast = !tab.broadcast;
                        tab.broadcast
                    });
                self.set_toast(match on {
                    Some(true) => "Typing into every pane in this tab",
                    Some(false) => "Typing into the focused pane only",
                    None => "Split this tab first to type into several panes",
                });
            }
            AppAction::SearchScrollback => {
                self.find_bar.open = !self.find_bar.open;
                if self.find_bar.open {
                    if let Some(pane) = self.active_pane_mut() {
                        pane.blocks.scope_find_to_block(None);
                    }
                    self.find_bar.focus_input = true;
                }
            }
            AppAction::OpenShellProfile(slot) => {
                let idx = usize::from(slot.saturating_sub(1));
                if let Some(prof) = self.shell_profiles.get(idx).cloned() {
                    self.spawn_shell_profile_tab(prof.id, prof.label);
                } else {
                    self.set_toast(format!("No shell profile mapped to Ctrl+Alt+{slot}"));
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
            // Needs the chord that was typed; handled where keys are read.
            AppAction::SendPrefix => {}
            AppAction::ScrollPageDown => {
                if let Some(pane) = self.active_pane_mut() {
                    let page = (pane.canvas.terminal.grid.rows / 2).max(1) as isize;
                    pane.canvas.scroll_lines(-page);
                }
            }
        }
    }

    /// Types a sequence's first chord into the shell, for `Ctrl+A` `Ctrl+A` style bindings.
    fn send_prefix(&self, chord: Chord) {
        let modifiers = egui::Modifiers {
            alt: chord.alt,
            ctrl: chord.ctrl,
            shift: chord.shift,
            mac_cmd: cfg!(target_os = "macos") && chord.cmd,
            command: chord.ctrl || (cfg!(target_os = "macos") && chord.cmd),
        };
        for pid in self.core.input_targets() {
            let Some(pane) = self.panes.get(&pid) else {
                continue;
            };
            // Same rules as typing: not into prompts, read-only panes or the composer.
            if pane.prompt.is_some() || pane.attach_mode == AttachMode::Viewer || !pane.is_raw() {
                continue;
            }
            let app_cursor = pane.canvas.app_cursor_keys();
            if let Some(bytes) = input::encode_key(chord.key, modifiers, app_cursor)
                && let Some(ref h) = pane.handle
            {
                let _ = h.try_input(bytes);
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
            || self.pending_paste.is_some()
            || self.confirm_close.is_some()
            || self.new_modal.open
            || self.settings.open
            || self.help_open
            || self.renaming.is_some();
        let (events, held_now) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let held_before = std::mem::replace(&mut self.held_before, held_now);
        let cur_modifiers = keymap::clipboard_held(&events, held_now, held_before);

        let now = Instant::now();
        let timeout = Duration::from_millis(self.prefs.chord_timeout_ms);
        self.chords.expire(now, timeout);
        // The keybinding recorder owns the keyboard while it is listening.
        let has_term_selection = self.active_pane().is_some_and(|p| {
            p.canvas
                .selected_copy(&self.vt_theme, &self.prefs.copy_formats)
                .is_some()
        });
        let allow_copy = !any_modal_open && !self.text_input_focused && has_term_selection;
        let (actions, events) = if self.settings.is_recording() {
            self.chords.reset();
            (Vec::new(), events)
        } else {
            let map = Keymap::new(&self.prefs.keymap);
            let (actions, kept) =
                keymap::process_events(&mut self.chords, &map, events, cur_modifiers, now, |act| {
                    if act == AppAction::CopySelection {
                        return allow_copy;
                    }
                    !any_modal_open
                        || matches!(
                            act,
                            AppAction::ToggleCommandPalette | AppAction::OpenSettings
                        )
                });
            // Text fields drawn later this frame must not see consumed keys either.
            ctx.input_mut(|i| i.events.clone_from(&kept));
            (actions, kept)
        };
        if self.chords.indicator().is_some() {
            ctx.request_repaint_after(timeout);
        }
        let had_action = !actions.is_empty();
        for (act, first) in actions {
            if act == AppAction::SendPrefix {
                if !any_modal_open {
                    self.send_prefix(first);
                }
            } else {
                self.execute_action(act, ctx);
            }
        }

        // Ctrl is still down, so nothing typed now is meant for the shell.
        if any_modal_open || self.text_input_focused || self.switcher.is_some() {
            return;
        }
        if self.active_pane().is_none_or(|p| p.prompt.is_some()) {
            return;
        }

        let active_is_raw = self.active_pane().is_none_or(|pane| pane.is_raw());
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

        let trim_paste = self.prefs.trim_paste_whitespace;
        let mut events = match self.active_pane_mut() {
            Some(pane) => input::compose(&mut pane.canvas.preedit, events),
            None => events,
        };
        if let Some(held) = self.paste_to_confirm(&events, plain_ctrl_v) {
            self.pending_paste = Some(held);
            events.retain(|e| !matches!(e, egui::Event::Paste(_)));
        }
        let mut request_agent_poll = false;
        for pid in self.core.input_targets() {
            let Some(pane) = self.panes.get_mut(&pid) else {
                continue;
            };
            // Never type into a password or host-key prompt, or a read-only pane.
            if pane.prompt.is_some() || pane.attach_mode == AttachMode::Viewer {
                continue;
            }
            pane.can_resize = true;
            let app_cursor = pane.canvas.app_cursor_keys();
            let bracketed = pane.canvas.bracketed_paste();
            let track_raw_line = !pane.canvas.alt_screen();
            let mut out_bytes = Vec::new();
            for ev in &events {
                if plain_ctrl_v && matches!(ev, egui::Event::Paste(_)) {
                    continue;
                }
                if matches!(ev, egui::Event::Copy)
                    && (cur_modifiers.shift || cur_modifiers.mac_cmd || has_key_c)
                {
                    continue;
                }
                if matches!(ev, egui::Event::Cut)
                    && (cur_modifiers.shift || cur_modifiers.mac_cmd || has_key_x)
                {
                    continue;
                }
                if let egui::Event::Paste(raw) = ev {
                    let text = if trim_paste {
                        raw.trim_end_matches(['\r', '\n', ' ', '\t'])
                    } else {
                        raw.as_str()
                    };
                    let encoded = input::encode_paste(text, bracketed);
                    out_bytes.extend_from_slice(&encoded);
                    if track_raw_line {
                        if text.contains(['\r', '\n']) {
                            pane.raw_line_buf.clear();
                        } else if pane.raw_line_buf.len() + text.len() <= 512 {
                            pane.raw_line_buf.push_str(text);
                        }
                    }
                    continue;
                }
                if let Some(bytes) = input::encode_egui_event(ev, app_cursor, bracketed) {
                    if track_raw_line {
                        track_raw_line_bytes(&mut pane.raw_line_buf, &bytes);
                    }
                    if pane.active_agent.is_some()
                        && bytes.iter().any(|b| matches!(*b, b'\r' | 0x03 | 0x04))
                    {
                        request_agent_poll = true;
                    }
                    out_bytes.extend_from_slice(&bytes);
                }
            }

            if !out_bytes.is_empty() {
                pane.canvas.scroll_to_bottom();
                if let Some(ref h) = pane.handle {
                    let _ = h.try_input(out_bytes);
                }
            }
        }
        if request_agent_poll {
            self.agent_poll_due_at = Some(Instant::now() + Duration::from_millis(120));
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
                title: "Type Into All Panes".into(),
                category: "Action",
                hint: "Ctrl+Shift+I".into(),
                command: PaletteCommand::ToggleBroadcast,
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
                title: "Toggle Raw Terminal / Composer".into(),
                category: "Action",
                hint: "Ctrl+Shift+L".into(),
                command: PaletteCommand::ToggleComposer,
            },
            PaletteEntry {
                title: "Open Settings (Appearance, Gateway, Devices, Tailscale)".into(),
                category: "Settings",
                hint: "Ctrl+,".into(),
                command: PaletteCommand::OpenSettings(None),
            },
            PaletteEntry {
                title: "Paired Devices".into(),
                category: "Settings",
                hint: "rename or revoke".into(),
                command: PaletteCommand::OpenSettings(Some("devices")),
            },
            PaletteEntry {
                title: "Tailscale Serve (tailnet HTTPS)".into(),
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

        if winscp::installed().is_some()
            && self.active_pane().is_some_and(|p| p.ssh_target.is_some())
        {
            list.push(PaletteEntry {
                title: "Open in WinSCP".into(),
                category: "Action",
                hint: "SFTP".into(),
                command: PaletteCommand::OpenInWinScp,
            });
        }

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

fn infer_shell_kind_from_id(id: &str, profiles: &[ShellProfileInfo]) -> Option<String> {
    if let Some(p) = profiles.iter().find(|p| p.id == id) {
        return Some(p.kind.clone());
    }
    let lower = id.to_ascii_lowercase();
    if lower == "pwsh" || lower == "systempowershell" || lower == "powershell" {
        return Some("powershell".to_string());
    }
    if lower == "cmd" {
        return Some("cmd".to_string());
    }
    if lower == "git-bash" || lower == "bash" {
        return Some("bash".to_string());
    }
    if lower == "zsh" || lower == "fish" || lower == "sh" || lower == "wsl" {
        return Some(lower);
    }
    if let Some(distro) = lower.strip_prefix("wsl:") {
        let kind = if distro.contains("ubuntu") {
            "ubuntu"
        } else if distro.contains("kali") {
            "kali"
        } else if distro.contains("debian") {
            "debian"
        } else if distro.contains("fedora") {
            "fedora"
        } else if distro.contains("arch") {
            "arch"
        } else {
            "wsl"
        };
        return Some(kind.to_string());
    }
    None
}

/// What the tab menu reports as running.
fn process_label(pane: &PaneState) -> String {
    let shell = pane.shell_kind.as_deref().unwrap_or("shell");
    if let Some(name) = pane.watch.process() {
        name.to_string()
    } else if let Some(agent) = &pane.active_agent {
        agent.clone()
    } else if pane.canvas.terminal.command_state == CommandState::Executing {
        "running command".to_string()
    } else if pane.is_ssh {
        "remote shell".to_string()
    } else {
        format!("{shell} (idle)")
    }
}

/// Marks a pane that printed or rang. The first seconds after attaching are replay and prompt.
fn note_activity(pane: &mut PaneState) {
    let bells = pane.canvas.terminal.bell_count;
    let rang = bells != pane.seen_bells;
    pane.seen_bells = bells;
    if pane.created_at.elapsed() < Duration::from_secs(3) {
        // History replayed on attach is not news.
        let exited = matches!(pane.session_state, SessionState::Exited { .. });
        pane.watch
            .rebase(pane.canvas.terminal.commands_finished, exited);
        return;
    }
    let alert = if rang {
        pane.rang = true;
        TabAlert::Bell
    } else {
        TabAlert::Output
    };
    pane.new_unread |= pane.alert.is_none();
    pane.alert = pane.alert.max(Some(alert));
}

fn layout_path() -> PathBuf {
    crate::gateway::oxidite_data_dir().join("layout.json")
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
            // Bells and editor requests replayed from history are not news.
            pane.seen_bells = pane.canvas.terminal.bell_count;
            pane.seen_editor_requests = pane.canvas.terminal.editor_requests;
            pane.watch
                .rebase(pane.canvas.terminal.commands_finished, false);
        }
        SessionEvent::Output { bytes, .. } => {
            let alt_before = pane.canvas.alt_screen();
            let cmd_state_before = pane.canvas.terminal.command_state;
            let cmds_before = pane.canvas.terminal.commands_finished;
            pane.bytes_rx = pane.bytes_rx.saturating_add(bytes.len() as u64);
            pane.canvas.feed_bytes(&bytes);
            let alt_now = pane.canvas.alt_screen();
            if pane.active_agent.is_some() {
                if alt_now {
                    pane.agent_seen_alt_screen = true;
                }
                let exited_alt = pane.agent_seen_alt_screen && alt_before && !alt_now;
                let fresh_shell_prompt = !alt_now
                    && (pane.canvas.terminal.commands_finished > cmds_before
                        || (cmd_state_before != oxidite_vt::terminal::CommandState::Prompt
                            && pane.canvas.terminal.command_state
                                == oxidite_vt::terminal::CommandState::Prompt));
                if exited_alt || fresh_shell_prompt {
                    pane.active_agent = None;
                    pane.agent_seen_alt_screen = false;
                    pane.agent_exit_grace_until = Some(Instant::now() + Duration::from_secs(2));
                }
            }
            pane.blocks.sync_from_terminal(&pane.canvas);
            if pane.active_agent.is_none() && !pane.canvas.terminal.title.trim().is_empty() {
                pane.title = pane.canvas.terminal.title.clone();
            }
            note_activity(pane);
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

fn track_raw_line_bytes(buf: &mut String, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if bytes.contains(&0x1b) && bytes.len() > 1 {
        // Escape sequences (arrows, home/end, etc.) make cursor position unknown.
        buf.clear();
        return;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        for ch in text.chars() {
            match ch {
                '\r' | '\n' | '\x03' | '\x04' | '\x15' | '\x1b' => buf.clear(),
                '\x7f' | '\x08' => {
                    buf.pop();
                }
                c if !c.is_control() && buf.len() + c.len_utf8() <= 512 => buf.push(c),
                _ => {}
            }
        }
    }
}

const UNQUOTABLE: &str = "This file name cannot be passed to this shell safely";

fn pick_files_native() -> Vec<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = r#"Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Multiselect = $true; $d.Title = 'Attach files'; if ($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { $d.FileNames -join "`n" }"#;
        if let Ok(out) = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", script])
            .creation_flags(CREATE_NO_WINDOW)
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

/// How solid the window background is drawn: the opacity setting, on top of the system blur.
fn surface_alpha(prefs: &DesktopPrefs, see_through: bool, backdrop: bool) -> u8 {
    if !see_through {
        return u8::MAX;
    }
    let base = if backdrop {
        window_fx::SURFACE_ALPHA
    } else {
        u8::MAX
    };
    (u16::from(base) * u16::from(prefs.window_opacity) / 100) as u8
}

impl eframe::App for OxiditeApp {
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        if self.see_through {
            [0.0; 4]
        } else {
            visuals.panel_fill.to_normalized_gamma_f32()
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if (ctx.zoom_factor() - self.ui_zoom).abs() > 0.001 {
            ctx.set_zoom_factor(self.ui_zoom);
        }
        overlays::handle_borderless_window_resize(ctx);
        self.handle_tray_events(ctx);
        self.handle_close_request(ctx);
        let alpha = surface_alpha(&self.prefs, self.see_through, self.backdrop);
        if alpha != self.surface_alpha {
            self.surface_alpha = alpha;
            web_themes::set_surface_alpha(alpha);
            theme_sync::apply_web_palette_visuals(ctx, self.palette_theme);
        }
        self.drain_messages();
        self.serve_new_launches(ctx);
        self.sync_pane_modes();
        self.track_tabs(ctx);
        self.handle_shortcuts_and_input(ctx);
        self.poll_editor_requests(ctx);
        self.update_tab_alerts(ctx);
        self.save_layout_if_changed();
        // Reset after shortcut/input checks so widgets rendered this frame recompute focus cleanly.
        self.text_input_focused = false;

        self.poll_git_status(ctx);
        if let Some(message) =
            self.summon
                .update(ctx, &self.prefs.global_hotkey, &self.prefs.quake_edge)
        {
            self.set_toast(message);
        } else if !self.window_hidden && ctx.input(|i| i.viewport().focused == Some(true)) {
            self.window_hidden = false;
        }
        if ctx
            .input(|i| i.viewport().minimized == Some(false) && i.viewport().focused == Some(true))
        {
            self.window_hidden = false;
        }

        // Flush any debounced terminal resize (~45ms after last divider/window drag frame)
        let mut due_resizes: Vec<(SessionClientHandle, TermSize)> = Vec::new();
        let mut soonest_resize: Option<Duration> = None;
        for pane in self.panes.values_mut() {
            if let (Some(sz), Some(at)) = (pane.deferred_resize, pane.last_resize_ev) {
                let elapsed = at.elapsed();
                if elapsed >= Duration::from_millis(45) {
                    pane.deferred_resize = None;
                    pane.last_resize_ev = None;
                    if pane.attach_mode != AttachMode::Viewer
                        && pane.can_resize
                        && let Some(ref h) = pane.handle
                    {
                        due_resizes.push((h.clone(), sz));
                    }
                } else {
                    let rem = Duration::from_millis(45) - elapsed;
                    soonest_resize = Some(soonest_resize.map_or(rem, |s| s.min(rem)));
                }
            }
        }
        if let Some(wait) = soonest_resize {
            ctx.request_repaint_after(wait);
        }
        for (handle, sz) in due_resizes {
            self.rt.spawn(async move {
                let _ = handle.resize(sz).await;
            });
        }

        let is_hidden_or_min =
            self.window_hidden || ctx.input(|i| i.viewport().minimized == Some(true));
        if is_hidden_or_min {
            return;
        }

        let any_agent = self.panes.values().any(|p| p.active_agent.is_some());
        let poll_every = if self.agent_poll_due_at.is_some_and(|t| Instant::now() >= t) {
            self.agent_poll_due_at = None;
            Duration::ZERO
        } else if any_agent {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(2)
        };
        if self.last_sessions_poll.elapsed() >= poll_every {
            self.poll_sessions_now();
        }
        if any_agent {
            ctx.request_repaint_after(Duration::from_millis(250));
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
            if let (Some(sid), Some(r)) = (sid_opt, self.rest.as_ref()) {
                self.git_dock.spawn_refresh_if_cwd_changed(
                    &self.rt,
                    r.clone(),
                    sid,
                    cur_cwd,
                    self.git_tx.clone(),
                    ctx.clone(),
                    self.core.show_git_dock || self.core.left_rail == LeftRailTab::Worktree,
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
        let (a_state, b_state, target_lbl, kib, viewer_mode, viewers_cnt, can_reclaim, reclaim_h) =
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
                    pane.attach_mode == AttachMode::Viewer && pane.handle.is_some(),
                    pane.handle.clone(),
                )
            } else {
                let a = if self.rest.is_some() { "ok" } else { "retry" };
                (a, "down", "host".to_string(), 0, false, 0, false, None)
            };
        let msg_txt = if let Some((ref m, _)) = self.toast {
            m.clone()
        } else if self.broadcasting() {
            "Typing into all panes (Ctrl+Shift+I to stop)".to_string()
        } else if let Some(pane) = self.active_pane() {
            match &pane.link {
                LinkState::Connecting => "Connecting…".to_string(),
                LinkState::Retrying { attempt } => format!("Reconnecting (#{attempt})…"),
                LinkState::AuthRequired => "Authentication required".to_string(),
                LinkState::Connected | LinkState::Closed => match &pane.session_state {
                    SessionState::Running => "Running".to_string(),
                    SessionState::Starting => "Starting…".to_string(),
                    SessionState::Degraded => "Degraded connection".to_string(),
                    SessionState::Reconnecting { attempt } => {
                        format!("Reconnecting (#{attempt})…")
                    }
                    SessionState::Detached => "Detached".to_string(),
                    SessionState::Exited { code } => format!("Exited ({code:?})"),
                    SessionState::Failed { reason } => format!("Failed: {reason}"),
                },
            }
        } else {
            self.last_status_msg.clone()
        };
        let bar_model = StatusBarModel {
            a_state,
            b_state,
            target_lbl: &target_lbl,
            msg_txt: &msg_txt,
            kib,
            viewer_mode,
            viewers_cnt,
            can_reclaim,
            ui_zoom: self.ui_zoom,
            pending_keys: self.chords.indicator(),
        };
        if let Some(act) = overlays::show_status_bar(ctx, p, &bar_model) {
            match act {
                StatusBarAction::ReclaimControl => {
                    if let Some(h) = reclaim_h {
                        self.rt.spawn(async move {
                            let _ = h.takeover_writer().await;
                        });
                    }
                }
                StatusBarAction::ZoomReset => self.execute_action(AppAction::ZoomReset, ctx),
            }
        }

        // 3. Left Sidebar (#side): Workspaces/Worktree + #act Activity (starts directly below top bar)
        let screen_w = ctx.screen_rect().width().max(640.0);
        let min_term_w = (screen_w * 0.24).clamp(180.0, 260.0);
        if self.core.show_sidebar && !self.core.focus_mode {
            let chg_reserve = if self.core.show_git_dock {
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
                    // Sidebar rail switcher strip ("just down" below the leftmost sidebar toggle) + New Session '+'
                    let hdr_h = 34.0_f32;
                    let (hdr_r, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), hdr_h),
                        Sense::hover(),
                    );
                    ui.painter()
                        .rect_filled(hdr_r, CornerRadius::ZERO, p.bg2_32());
                    design_system::hairline_h(ui.painter(), hdr_r, hdr_r.bottom(), p);
                    let hdr_inner = Rect::from_min_max(
                        Pos2::new(hdr_r.left() + 8.0, hdr_r.top()),
                        Pos2::new(
                            (hdr_r.right() - 8.0).max(hdr_r.left() + 16.0),
                            hdr_r.bottom(),
                        ),
                    );
                    ui.scope_builder(egui::UiBuilder::new().max_rect(hdr_inner), |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if icons::icon_button(
                                ui,
                                IconName::RailWorkspaces,
                                Vec2::splat(26.0),
                                16.0,
                                self.core.left_rail == LeftRailTab::Workspaces,
                                p,
                                "Workspaces",
                            )
                            .clicked()
                            {
                                self.core.left_rail = LeftRailTab::Workspaces;
                            }
                            if icons::icon_button(
                                ui,
                                IconName::RailFiles,
                                Vec2::splat(26.0),
                                16.0,
                                self.core.left_rail == LeftRailTab::Worktree,
                                p,
                                "Files / Worktree",
                            )
                            .clicked()
                            {
                                self.core.left_rail = LeftRailTab::Worktree;
                            }
                            if icons::icon_button(
                                ui,
                                IconName::RailDevices,
                                Vec2::splat(26.0),
                                16.0,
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
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icons::bordered_plus_button(
                                    ui,
                                    icons::BoxedPlusStyle {
                                        size: Vec2::splat(26.0),
                                        fill: Color32::TRANSPARENT,
                                        border: p.mute32(),
                                        pressed: self.new_modal.open,
                                    },
                                    p,
                                    "New session (Alt+Shift+N)",
                                )
                                .clicked()
                                {
                                    self.execute_action(AppAction::OpenNewSessionModal, ctx);
                                }
                            });
                        });
                    });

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
                            match self.core.left_rail {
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
                                        self.core.show_diff_pane = true;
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
        if self.core.show_git_dock && !self.core.focus_mode {
            let g_tx = self.git_tx.clone();
            let mut dock_action = None;
            let side_used = if self.core.show_sidebar {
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
                        &self.icon_atlas,
                        active_sid.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        &g_tx,
                        ctx,
                    );
                });
            self.chg_w_last = chg_resp.response.rect.width().max(chg_min);
            self.text_input_focused |= self.git_dock.commit_msg_focused;
            self.text_input_focused |= self.git_dock.github.typing;
            if let Some(GitDockAction::EnsureDiffVisible) = dock_action {
                self.core.show_diff_pane = true;
            }
        }

        // 3b. Dedicated GitHub Issues Side Panel (opened from Issues button)
        if self.git_dock.github.issues_panel_open && !self.core.focus_mode {
            if !self.core.show_git_dock {
                let fallback_cwd = self
                    .active_pane()
                    .and_then(|p| p.canvas.terminal.cwd.as_ref())
                    .map(|c| c.display().to_string());
                let cwd_now = if !self.git_dock.fs_root.is_empty() {
                    Some(self.git_dock.fs_root.as_str())
                } else {
                    self.git_dock
                        .loaded_cwd
                        .as_deref()
                        .or(fallback_cwd.as_deref())
                };
                self.git_dock.github.sync_context(
                    active_sid.as_deref(),
                    cwd_now,
                    &self.git_dock.branches.current,
                    &self.rt,
                    self.rest.as_ref(),
                    ctx,
                );
            }
            let side_used = if self.core.show_sidebar {
                self.side_w_last
            } else {
                0.0
            };
            let chg_used = if self.core.show_git_dock {
                self.chg_w_last
            } else {
                0.0
            };
            let issues_max = (screen_w - side_used - chg_used - min_term_w).max(200.0);
            let issues_min = 240.0_f32.min(issues_max);
            let issues_def = 320.0_f32.clamp(issues_min, issues_max);
            egui::SidePanel::right("oxidite-github-issues")
                .resizable(true)
                .default_width(issues_def)
                .min_width(issues_min)
                .max_width(issues_max)
                .frame(
                    Frame::new()
                        .fill(p.bg32())
                        .inner_margin(Margin::ZERO)
                        .stroke(Stroke::NONE),
                )
                .show(ctx, |ui| {
                    let ir = ui.max_rect();
                    ui.painter().line_segment(
                        [
                            Pos2::new(ir.left(), ir.top()),
                            Pos2::new(ir.left(), ir.bottom()),
                        ],
                        Stroke::new(1.0_f32, p.line32()),
                    );
                    self.git_dock.github.show_issues_side_panel(
                        ui,
                        p,
                        &self.icon_atlas,
                        active_sid.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        ctx,
                    );
                });
            self.text_input_focused |= self.git_dock.github.typing;
        }

        // 4. Center-Right Diff & File Viewer (#diffpane / #filepane)
        let wants_center =
            self.core.show_diff_pane || self.git_dock.file_viewer.open || self.editor.is_some();
        if wants_center && !self.core.focus_mode {
            let side_used = if self.core.show_sidebar {
                self.side_w_last
            } else {
                0.0
            };
            let chg_used = if self.core.show_git_dock {
                self.chg_w_last
            } else {
                0.0
            };
            let diff_max = (screen_w - side_used - chg_used - min_term_w).max(180.0);
            let diff_min = 240.0_f32.min(diff_max);
            let def_w = (screen_w * 0.34).clamp(diff_min, diff_max.min(640.0));
            let mut center_action = None;
            let mut editor_action = None;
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
                    let editor_sid_live = self.editor.as_ref().is_some_and(|e| {
                        self.panes.values().any(|p| {
                            p.session_id.map(|id| id.to_string()).as_deref()
                                == Some(e.session.as_str())
                        })
                    });
                    if !editor_sid_live
                        && let Some(fallback_sid) = self
                            .active_pane()
                            .filter(|p| !p.is_ssh)
                            .and_then(|p| p.session_id.map(|id| id.to_string()))
                            .or_else(|| {
                                self.panes
                                    .values()
                                    .find(|p| !p.is_ssh && p.session_id.is_some())
                                    .and_then(|p| p.session_id.map(|id| id.to_string()))
                            })
                        && let Some(editor) = self.editor.as_mut()
                    {
                        editor.session = fallback_sid;
                        editor.done_marker = None;
                    }
                    if let Some(editor) = self.editor.as_mut() {
                        Frame::new().inner_margin(Margin::same(10)).show(ui, |ui| {
                            editor_action =
                                editor.show(ui, p, &self.icon_atlas, &self.rt, self.rest.as_ref());
                        });
                        self.text_input_focused |= ui.ctx().wants_keyboard_input();
                    } else {
                        center_action = diff_pane::show_center_pane(
                            ui,
                            p,
                            self.git_dock.selected_diff_path.as_deref(),
                            &self.git_dock.diff_rows,
                            &mut self.git_dock.file_viewer,
                            md_ctx,
                            &self.icon_atlas,
                        );
                    }
                });
            match editor_action {
                Some(EditorAction::Close) => self.close_editor(ctx),
                Some(EditorAction::OpenWith(tool)) => {
                    if let Some(path) = self.editor.as_ref().map(|e| e.path.clone()) {
                        self.open_with(tool, &path);
                    }
                }
                None => {}
            }
            if let Some(act) = center_action {
                match act {
                    DiffPaneAction::Edit(path) => {
                        if let Some(sid) = self.active_session_id() {
                            self.open_editor(sid, path, None, ctx);
                        }
                    }
                    DiffPaneAction::OpenWith(tool, path) => self.open_with(tool, &path),
                    DiffPaneAction::CloseDiff | DiffPaneAction::CloseFile => {
                        self.core.show_diff_pane = false;
                    }
                    DiffPaneAction::OpenUrl(url) => {
                        let _ = host_control::open_url_in_default_browser(&url);
                    }
                    DiffPaneAction::InsertFilePath(path_str) => {
                        let kind = self.active_pane_mut().and_then(|p| p.shell_kind.clone());
                        if let Some(quoted) = shell_quote::quote(kind.as_deref(), &path_str, false)
                        {
                            let inserted_in_composer = if let Some(pane) = self.active_pane_mut()
                                && !pane.is_raw()
                            {
                                if !pane.composer.buffer.is_empty()
                                    && !pane.composer.buffer.ends_with(' ')
                                {
                                    pane.composer.buffer.push(' ');
                                }
                                pane.composer.buffer.push_str(&quoted);
                                pane.composer.request_focus = true;
                                true
                            } else {
                                false
                            };
                            if !inserted_in_composer {
                                self.send_to_active(format!("{quoted} ").into_bytes());
                            }
                            self.set_toast("Inserted path into terminal");
                        } else {
                            self.set_toast(UNQUOTABLE);
                        }
                    }
                }
            }
        }

        // 5. Center Terminal Pane (#term-pane)
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg32()).inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                // Measure exact terminal dimensions before spawning a shell session;
                // each pane manages its own internal stage + bottom Composer split.
                let rem_rect = ui.available_rect_before_wrap();
                let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
                if !minimized && rem_rect.width() >= 120.0 && rem_rect.height() >= 120.0 {
                    self.measured_term_size = TerminalCanvas::measure_grid_for_size(
                        ui,
                        Vec2::new(rem_rect.width(), (rem_rect.height() - 78.0).max(90.0)),
                        self.prefs.font_size,
                        self.prefs.line_height,
                    );
                }
                self.show_terminal_area(ui, ctx, p);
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
                PaletteCommand::ToggleBroadcast => {
                    self.execute_action(AppAction::ToggleBroadcast, ctx);
                }
                PaletteCommand::SearchScrollback => {
                    self.execute_action(AppAction::SearchScrollback, ctx);
                }
                PaletteCommand::OpenInWinScp => {
                    if let Some(target) = self.active_pane().and_then(|p| p.ssh_target.as_ref())
                        && let Err(err) = winscp::open(target)
                    {
                        self.set_toast(err);
                    }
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

        let map = Keymap::new(&self.prefs.keymap);
        overlays::show_help_modal(ctx, p, &map, &mut self.help_open);
        self.show_rename_dialog(ctx);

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
            &self.icon_atlas,
        ) {
            self.apply_theme(&new_theme);
        }
        self.show_dialogs(ctx, p);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.release_waiting_shells();
        if let Some(json) = self.layout_json() {
            let _ = layout::save(&layout_path(), &json);
        }
        let handles: Vec<SessionClientHandle> =
            self.panes.drain().filter_map(|(_, p)| p.handle).collect();
        self.core.tabs.clear();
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
        if let Some(sid) = overlays::show_activity_sidebar(ui, p, &self.core.activity_log)
            && let Some(rec) = self.remote_sessions.iter().find(|s| s.id == sid).cloned()
        {
            self.attach_or_focus_session(&rec);
        }
    }

    fn show_top_ribbon(&mut self, ctx: &egui::Context, p: &UiPalette) {
        let tab_chips: Vec<TabChipModel<'_>> = self
            .core
            .tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let fp = self.panes.get(&tab.focused_pane);
                let mut leaves = Vec::new();
                tab.tree.collect_leaves(&mut leaves);
                let process = fp.map_or_else(|| "none".into(), process_label);
                let title = if let Some(custom) = &tab.meta.title {
                    custom.as_str()
                } else if self.prefs.use_active_title {
                    fp.map_or("shell", |pane| pane.title.as_str())
                } else {
                    "shell"
                };
                TabChipModel {
                    meta: tab.meta.clone(),
                    process,
                    title,
                    link: fp.map_or(LinkState::Closed, |pane| pane.link),
                    is_active: idx == self.core.active_tab,
                    active_agent: fp.and_then(|pane| pane.active_agent.as_deref()),
                    shell_kind: fp.and_then(|pane| pane.shell_kind.as_deref()),
                    is_ssh: fp.is_some_and(|pane| pane.is_ssh),
                    alert: leaves
                        .iter()
                        .filter_map(|id| self.panes.get(id).and_then(|pane| pane.alert))
                        .max(),
                    progress: leaves.iter().find_map(|id| {
                        self.panes
                            .get(id)
                            .and_then(|pane| pane.canvas.terminal.progress)
                    }),
                }
            })
            .collect();
        let tab_side = TabSide::parse(&self.prefs.tab_position);
        let strip_action = (tab_side != TabSide::Top
            && (self.prefs.always_show_tabs || tab_chips.len() > 1))
            .then_some(tab_side);
        let mut model = TopRibbonModel {
            tab_side,
            show_sidebar: self.core.show_sidebar,
            focus_mode: self.core.focus_mode,
            settings_open: self.settings.open,
            settings_section: self.settings.section,
            new_modal_open: self.new_modal.open,
            always_show_tabs: self.prefs.always_show_tabs,
            tabs: &tab_chips,
            shell_profiles: &self.shell_profiles,
            find_open: self.find_bar.open,
            composer_visible: self.active_pane().is_none_or(|pane| !pane.is_raw()),
            help_open: self.help_open,
            rib_more_open: &mut self.rib_more_open,
            profile_menu_open: &mut self.profile_menu_open,
        };
        let ribbon_action = top_ribbon::show_top_ribbon(ctx, p, &self.icon_atlas, &mut model);
        let strip_action = strip_action.and_then(|side| {
            top_ribbon::show_tab_strip(ctx, side, p, &self.icon_atlas, &tab_chips)
        });
        let Some(act) = ribbon_action.or(strip_action) else {
            return;
        };
        match act {
            TopRibbonAction::OpenSettings(sec) => {
                self.settings.open_section(
                    sec,
                    &self.rt,
                    self.rest.as_ref(),
                    &self.settings_tx,
                    ctx,
                );
            }
            TopRibbonAction::OpenNewSessionModal => {
                let cwd = self
                    .active_pane()
                    .and_then(|pane| pane.canvas.terminal.cwd.as_ref())
                    .map(|c| c.display().to_string());
                self.new_modal.open_local(cwd.as_deref());
            }
            TopRibbonAction::ToggleSidebar => self.core.toggle_sidebar_preserving_focus(),
            TopRibbonAction::SelectTab(i) => self.core.active_tab = i,
            TopRibbonAction::CloseTab(i) => self.request_close_tab(i),
            TopRibbonAction::Tab(i, command) => self.run_tab_command(i, command),
            TopRibbonAction::SpawnLocalTab => self.spawn_local_tab(),
            TopRibbonAction::SpawnShellProfile { id, label } => {
                self.spawn_shell_profile_tab(id, label);
            }
            TopRibbonAction::ToggleFocusMode => {
                self.execute_action(AppAction::ToggleZoomPane, ctx);
            }
            TopRibbonAction::ToggleHelp => self.help_open = !self.help_open,
            TopRibbonAction::ToggleComposer => {
                self.execute_action(AppAction::ToggleComposer, ctx);
            }
            TopRibbonAction::SplitHorizontal => self.split_active_pane(SplitAxis::Horizontal),
            TopRibbonAction::SplitVertical => self.split_active_pane(SplitAxis::Vertical),
            TopRibbonAction::NativeAttach => self.spawn_native_attach_picker(),
            TopRibbonAction::ToggleFind => {
                self.find_bar.open = !self.find_bar.open;
                if self.find_bar.open {
                    self.find_bar.focus_input = true;
                }
            }
        }
    }

    fn show_pane_find_bar(&mut self, ctx: &egui::Context, pane_rect: Rect, p: &UiPalette) {
        let out = overlays::show_pane_find_bar(
            ctx,
            p,
            pane_rect,
            &mut self.find_bar.query,
            &mut self.find_bar.focus_input,
            self.find_bar.match_idx,
            self.find_bar.total_matches,
        );
        self.text_input_focused |= out.has_focus;
        if out.query_changed {
            self.find_bar.match_idx = 0;
            self.run_find();
        }
        if out.prev_match && self.find_bar.total_matches > 0 {
            self.find_bar.match_idx = (self.find_bar.match_idx + self.find_bar.total_matches - 1)
                % self.find_bar.total_matches;
            self.run_find();
        }
        if out.next_match && self.find_bar.total_matches > 0 {
            self.find_bar.match_idx = (self.find_bar.match_idx + 1) % self.find_bar.total_matches;
            self.run_find();
        }
        if out.close {
            self.find_bar.open = false;
            self.find_bar.query.clear();
            self.find_bar.total_matches = 0;
            if let Some(pane) = self.active_pane_mut() {
                pane.blocks.clear_find();
            }
        }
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

        let tab_idx = self.core.active_tab;
        let Some(tab) = self.core.tabs.get(tab_idx) else {
            overlays::show_empty_stage(ui, p, &self.dot_grid_tex);
            return;
        };

        let focused_pane_id = tab.focused_pane;
        let zoomed = tab.zoomed;
        let multiple_in_tree = tab.tree.leaf_count() > 1;
        let full_rect = ui.available_rect_before_wrap();
        let mut pane_rects: Vec<(PaneId, Rect)> = Vec::new();
        let mut dividers: Vec<DividerRect> = Vec::new();

        if zoomed {
            pane_rects.push((focused_pane_id, full_rect));
        } else {
            tab.tree
                .layout(full_rect, 1, 4.0, &mut pane_rects, &mut dividers);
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
            && let Some(tab_mut) = self.core.tabs.get_mut(tab_idx)
        {
            tab_mut.tree.set_ratio_at_path(1, path_id, ratio);
        }

        let multiple_panes = pane_rects.len() > 1;
        let focused_window = ctx.input(|i| i.focused);
        let mut new_focused = None;
        let mut toggle_zoom_pane: Option<PaneId> = None;
        let mut close_pane_req: Option<PaneId> = None;
        let mut pending_hostkey: Option<(PaneId, bool)> = None;
        let mut pending_auth: Option<(PaneId, Vec<String>)> = None;
        let mut pending_copy = None;
        let mut pending_banner_act: Option<BannerAction> = None;
        let mut zoom_steps = 0_i8;
        let mut opacity_steps = 0_i8;
        let mut hovered_pane = None;
        let broadcasting = self.broadcasting();
        let mut open_url = None;
        let mut open_path: Option<Result<PathBuf, String>> = None;
        let mut pending_pane_sends: Vec<(PaneId, Vec<u8>)> = Vec::new();
        let mut pending_open_changes = false;
        let search_q = if self.find_bar.open {
            self.find_bar.query.clone()
        } else {
            String::new()
        };
        let (git_add, git_del) = self.git_dock.total_add_del();
        let git_now = PaneGit {
            branch: (!self.git_dock.changes.branch.is_empty())
                .then(|| self.git_dock.changes.branch.clone()),
            pr: self.git_dock.github.pull_request().cloned(),
            files: self.git_dock.changes.files.len(),
            add: git_add,
            del: git_del,
        };
        let git_branches = self.git_dock.branches.branches.clone();
        let mut pending_checkout = None;
        let mut pending_attach = None;
        let mut pending_find = false;
        let mut pending_paste_pane: Option<PaneId> = None;
        let mut pending_split_req: Option<(PaneId, SplitAxis, bool)> = None;
        let mut pending_toast: Option<&'static str> = None;
        let mut active_find_rect: Option<Rect> = None;

        for (pane_id, rect) in pane_rects {
            let is_active_pane = pane_id == focused_pane_id;
            let Some(pane) = self.panes.get_mut(&pane_id) else {
                continue;
            };

            let inner_rect = if multiple_in_tree {
                let chrome = overlays::show_split_pane_chrome(
                    ui,
                    p,
                    &self.icon_atlas,
                    overlays::SplitPaneChromeSpec {
                        pane_id,
                        rect,
                        title: &pane.title,
                        is_active: is_active_pane,
                        is_zoomed: zoomed,
                        active_agent: pane.active_agent.as_deref(),
                        shell_kind: pane.shell_kind.as_deref(),
                        is_ssh: pane.is_ssh,
                        broadcasting,
                    },
                );
                if chrome.clicked_focus && !is_active_pane {
                    new_focused = Some(pane_id);
                }
                if chrome.toggle_zoom {
                    toggle_zoom_pane = Some(pane_id);
                }
                if chrome.close {
                    close_pane_req = Some(pane_id);
                }
                chrome.inner_rect
            } else {
                rect
            };

            if ui.rect_contains_pointer(inner_rect) {
                let (wheel, shift, moving, pressed) = ctx.input(|i| {
                    let mut shift = false;
                    let wheel: f32 = i
                        .events
                        .iter()
                        .filter_map(|e| match e {
                            egui::Event::MouseWheel {
                                unit,
                                delta,
                                modifiers,
                            } if modifiers.ctrl || modifiers.command => {
                                shift = modifiers.shift;
                                // Some systems turn Shift + wheel into a sideways scroll.
                                let moved = delta.x + delta.y;
                                Some(match unit {
                                    egui::MouseWheelUnit::Point => {
                                        moved / interaction::POINTS_PER_NOTCH
                                    }
                                    _ => moved,
                                })
                            }
                            _ => None,
                        })
                        .sum();
                    // Only a real movement counts, so a resting pointer never steals focus.
                    let moved = i
                        .events
                        .iter()
                        .any(|e| matches!(e, egui::Event::PointerMoved(_)));
                    (wheel, shift, moved, i.pointer.any_down())
                });
                let step = interaction::wheel_step(&mut self.wheel_carry, wheel);
                if step != 0 {
                    if !shift && self.prefs.ctrl_scroll_zoom {
                        zoom_steps = step;
                    } else if shift && self.prefs.scroll_opacity {
                        opacity_steps = step;
                    }
                }
                if self.prefs.focus_follows_mouse && moving && !pressed && !is_active_pane {
                    hovered_pane = Some(pane_id);
                }
            }

            if !self.find_bar.open {
                pane.blocks.clear_find();
            }
            let pane_raw = pane.is_raw();
            let show_agent_bar =
                pane_raw && pane.active_agent.is_some() && inner_rect.height() >= 76.0;
            let show_pane_comp = !pane_raw && inner_rect.height() >= 56.0;
            let comp_reserve = if show_pane_comp {
                pane.composer
                    .last_height
                    .clamp(48.0, (inner_rect.height() * 0.6).max(52.0))
                    .min(inner_rect.height())
            } else if show_agent_bar {
                32.0
            } else {
                0.0
            };
            let min_stage_h = (inner_rect.height() * 0.28).min(80.0);
            let split_y = (inner_rect.bottom() - comp_reserve)
                .max(inner_rect.top() + min_stage_h)
                .min(inner_rect.bottom());
            let pane_stage_rect =
                Rect::from_min_max(inner_rect.min, Pos2::new(inner_rect.right(), split_y));
            let pane_comp_rect =
                Rect::from_min_max(Pos2::new(inner_rect.left(), split_y), inner_rect.max);
            if is_active_pane {
                active_find_rect = Some(pane_stage_rect);
            }

            let mut pane_ui = ui.new_child(egui::UiBuilder::new().max_rect(pane_stage_rect));
            pane_ui.set_clip_rect(pane_stage_rect);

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
                        word_delimiters: &self.prefs.word_delimiters,
                        copy_formats: &self.prefs.copy_formats,
                        ime: self.prefs.ime_mode != "direct",
                        trim_block_selection: self.prefs.trim_block_selection,
                        cursor_style: &self.prefs.cursor_style,
                        cursor_blink: self.prefs.cursor_blink,
                        detect_urls: self.prefs.detect_urls,
                        right_click_paste: self.prefs.right_click_paste,
                        search_query: &search_q,
                        palette: p,
                        atlas: &self.icon_atlas,
                    },
                );
                if out.clicked {
                    pane.can_resize = true;
                    if !is_active_pane {
                        new_focused = Some(pane_id);
                    }
                }
                if pane.can_resize
                    && pane.attach_mode != AttachMode::Viewer
                    && let Some(new_sz) = out.resized_to
                {
                    pane.deferred_resize = Some(new_sz);
                    pane.last_resize_ev = Some(Instant::now());
                }
                if let Some(copied) = out.auto_copied_text {
                    pending_copy = Some(copied);
                }
                if out.opened_url.is_some() {
                    open_url = out.opened_url;
                }
                if let Some(raw) = out.opened_path {
                    // A path printed by a remote shell means nothing on this machine.
                    open_path = Some(if pane.is_ssh {
                        Err(raw)
                    } else {
                        links::resolve_path(&raw, pane.canvas.terminal.cwd.as_deref()).ok_or(raw)
                    });
                }
                if out.paste_requested {
                    new_focused = Some(pane_id);
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                }

                if show_agent_bar && let Some(ref agent_name) = pane.active_agent {
                    let has_git = is_active_pane
                        && pane
                            .session_id
                            .is_some_and(|id| self.git_dock.loaded_for(&id.to_string()));
                    if has_git {
                        pane.git = git_now.clone();
                    }
                    let cwd_hint = pane
                        .canvas
                        .terminal
                        .cwd
                        .as_ref()
                        .map(|c| c.display().to_string());
                    let a_ctx = ComposerContext {
                        folder: cwd_hint
                            .as_deref()
                            .map(crate::project_banner::abbreviate_home_path),
                        branch: pane.git.branch.clone(),
                        pr: pane.git.pr.clone(),
                        files: pane.git.files,
                        add: pane.git.add,
                        del: pane.git.del,
                        branches: Vec::new(),
                        compact: false,
                    };
                    let mut bar_ui = ui.new_child(egui::UiBuilder::new().max_rect(pane_comp_rect));
                    bar_ui.set_clip_rect(pane_comp_rect);
                    let bar_out = crate::composer::show_agent_bottom_bar(
                        &mut bar_ui,
                        p,
                        &self.icon_atlas,
                        agent_name,
                        &a_ctx,
                    );
                    if bar_out.attach {
                        pending_attach = Some(pane_id);
                        new_focused = Some(pane_id);
                    }
                    if bar_out.dictate {
                        new_focused = Some(pane_id);
                        host_control::start_dictation();
                    }
                    if bar_out.open_changes {
                        pending_open_changes = true;
                        if !is_active_pane {
                            new_focused = Some(pane_id);
                        }
                    }
                    if let Some(url) = bar_out.open_url
                        && url.starts_with("https://")
                    {
                        open_url = Some(url);
                    }
                }
            } else {
                let avail_sz = pane_ui.available_size();
                if !focused_window && ctx.input(|i| i.viewport().minimized == Some(true)) {
                    // Preserve existing PTY dimensions when OS minimizes window to a zero/tiny rect.
                } else if pane.can_resize
                    && pane.attach_mode != AttachMode::Viewer
                    && pane_ui.is_rect_visible(pane_stage_rect)
                    && avail_sz.x >= 72.0
                    && avail_sz.y >= 36.0
                {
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
                }

                let cwd_hint = pane
                    .canvas
                    .terminal
                    .cwd
                    .as_ref()
                    .map(|c| c.display().to_string());
                let blk_out = pane.blocks.show(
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
                    pane.banner_dismissed || !self.prefs.show_project_banner,
                    zoomed,
                    pane.session_id.is_some() && self.rest.is_some(),
                );
                if let Some(act) = blk_out.banner {
                    match act {
                        BannerAction::Dismiss => pane.banner_dismissed = true,
                        other => pending_banner_act = Some(other),
                    }
                }
                if let Some(ctx_act) = blk_out.context {
                    new_focused = Some(pane_id);
                    match ctx_act {
                        BlockContextAction::CopyBlock(text) => {
                            ctx.copy_text(text);
                            pending_toast = Some("Copied block");
                        }
                        BlockContextAction::CopyCommand(text) => {
                            ctx.copy_text(text);
                            pending_toast = Some("Copied command");
                        }
                        BlockContextAction::CopyOutput(text) => {
                            ctx.copy_text(text);
                            pending_toast = Some("Copied output");
                        }
                        BlockContextAction::CopyWorkingDirectory(text) => {
                            ctx.copy_text(text);
                            pending_toast = Some("Copied working directory");
                        }
                        BlockContextAction::CopyGitBranch(text) => {
                            ctx.copy_text(text);
                            pending_toast = Some("Copied git branch");
                        }
                        BlockContextAction::Paste => {
                            pending_paste_pane = Some(pane_id);
                        }
                        BlockContextAction::FindInBlock(blk_id) => {
                            pane.blocks.scope_find_to_block(Some(blk_id));
                            self.find_bar.open = true;
                            self.find_bar.focus_input = true;
                            self.find_bar.match_idx = 0;
                            self.find_bar.total_matches = pane.blocks.find(&self.find_bar.query, 0);
                        }
                        BlockContextAction::ClearBlocks => {
                            pane.blocks.clear_with_canvas(&pane.canvas);
                        }
                        BlockContextAction::SplitRight => {
                            pending_split_req = Some((pane_id, SplitAxis::Horizontal, false));
                        }
                        BlockContextAction::SplitLeft => {
                            pending_split_req = Some((pane_id, SplitAxis::Horizontal, true));
                        }
                        BlockContextAction::SplitDown => {
                            pending_split_req = Some((pane_id, SplitAxis::Vertical, false));
                        }
                        BlockContextAction::SplitUp => {
                            pending_split_req = Some((pane_id, SplitAxis::Vertical, true));
                        }
                        BlockContextAction::ToggleMaximize => {
                            toggle_zoom_pane = Some(pane_id);
                        }
                        BlockContextAction::ClosePane => {
                            close_pane_req = Some(pane_id);
                        }
                    }
                }
                if pane_ui.ui_contains_pointer() && ctx.input(|i| i.pointer.any_pressed()) {
                    pane.can_resize = true;
                    if !is_active_pane {
                        new_focused = Some(pane_id);
                    }
                }

                if show_pane_comp {
                    let has_git = is_active_pane
                        && pane
                            .session_id
                            .is_some_and(|id| self.git_dock.loaded_for(&id.to_string()));
                    if has_git {
                        pane.git = git_now.clone();
                    }
                    let c_ctx = ComposerContext {
                        folder: cwd_hint
                            .as_deref()
                            .map(crate::project_banner::abbreviate_home_path),
                        branch: pane.git.branch.clone(),
                        pr: pane.git.pr.clone(),
                        files: pane.git.files,
                        add: pane.git.add,
                        del: pane.git.del,
                        branches: if has_git {
                            git_branches.clone()
                        } else {
                            Vec::new()
                        },
                        compact: inner_rect.height() < 190.0,
                    };
                    let healthy = pane.link == LinkState::Connected;
                    let bracketed = pane.canvas.bracketed_paste();
                    let pane_sid = pane.session_id.map(|id| id.to_string());
                    let mut comp_ui = ui.new_child(egui::UiBuilder::new().max_rect(pane_comp_rect));
                    comp_ui.set_clip_rect(pane_comp_rect);
                    if !is_active_pane {
                        pane.composer.request_focus = false;
                    }
                    let comp_out = pane.composer.show(
                        &mut comp_ui,
                        pane_id,
                        p,
                        &self.icon_atlas,
                        &c_ctx,
                        pane_sid.as_deref(),
                        healthy,
                        bracketed,
                        &self.rt,
                        self.rest.as_ref(),
                        &self.composer_tx,
                        ctx,
                    );
                    self.text_input_focused |= comp_out.has_focus;
                    if !is_active_pane && (comp_out.has_focus || comp_out.changed) {
                        new_focused = Some(pane_id);
                    }
                    if comp_out.changed || comp_out.send.is_some() {
                        pane.can_resize = true;
                        pane.blocks.pin_to_bottom();
                    }
                    if let Some(cmd) = comp_out.submitted_cmd {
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
                        pending_pane_sends.push((pane_id, bytes));
                    }
                    if let Some(branch) = comp_out.checkout
                        && let Some(sid) = pane_sid.clone()
                    {
                        pending_checkout = Some((sid, branch));
                    }
                    if comp_out.attach {
                        pending_attach = Some(pane_id);
                        new_focused = Some(pane_id);
                    }
                    if comp_out.find {
                        pending_find = true;
                        new_focused = Some(pane_id);
                    }
                    if comp_out.dictate {
                        new_focused = Some(pane_id);
                        host_control::start_dictation();
                    }
                    if comp_out.open_changes {
                        pending_open_changes = true;
                        if !is_active_pane {
                            new_focused = Some(pane_id);
                        }
                    }
                    if let Some(url) = comp_out.open_url
                        && url.starts_with("https://")
                    {
                        open_url = Some(url);
                    }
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

        if self.find_bar.open {
            let find_rect = active_find_rect.unwrap_or_else(|| ui.max_rect());
            self.show_pane_find_bar(ctx, find_rect, p);
        }

        for (source, bytes) in pending_pane_sends {
            let mut targets = self.core.input_targets();
            if !targets.contains(&source) {
                targets = vec![source];
            }
            for pid in targets {
                if let Some(pane) = self.panes.get(&pid)
                    && (pid == source
                        || (pane.prompt.is_none() && pane.attach_mode != AttachMode::Viewer))
                    && let Some(ref h) = pane.handle
                {
                    let handle = h.clone();
                    let bytes = bytes.clone();
                    self.rt.spawn(async move {
                        let _ = handle.input(bytes).await;
                    });
                }
            }
        }
        if pending_open_changes {
            // The chip opens the changes pane, and closes it on a second click.
            self.core.show_git_dock = !self.core.show_git_dock;
            self.git_dock.active_tab = crate::git_dock::DockTab::Changes;
        }
        if let Some((sid, branch)) = pending_checkout
            && let Some(rest) = self.rest.clone()
        {
            self.git_dock.spawn_checkout(
                &self.rt,
                rest,
                sid,
                branch,
                self.git_tx.clone(),
                ctx.clone(),
            );
        }

        // Typing follows the pointer too, unless a search or commit box is in use.
        if let Some(pid) = hovered_pane
            && !self.find_bar.open
            && !self.git_dock.commit_msg_focused
        {
            // Otherwise the composer that still has the keyboard would take the focus back.
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
            if let Some(pane) = self.panes.get_mut(&pid) {
                pane.composer.request_focus = true;
            }
            new_focused = Some(pid);
        }
        if let Some(pid) = new_focused
            && let Some(tab_mut) = self.core.tabs.get_mut(tab_idx)
        {
            tab_mut.focused_pane = pid;
        }
        // After the focus change, so both act on the pane whose button was pressed.
        if pending_attach.is_some() {
            self.spawn_native_attach_picker();
        }
        if pending_find {
            self.find_bar.open = !self.find_bar.open;
            self.find_bar.focus_input = self.find_bar.open;
        }
        if let Some(pid) = pending_paste_pane {
            if let Some(pane) = self.panes.get_mut(&pid)
                && !pane.is_raw()
            {
                pane.composer.request_focus = true;
                ctx.memory_mut(|m| m.request_focus(ComposerState::editor_id(pid)));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        if let Some(pid) = toggle_zoom_pane
            && let Some(tab_mut) = self.core.tabs.get_mut(tab_idx)
        {
            tab_mut.focused_pane = pid;
            tab_mut.zoomed = !tab_mut.zoomed;
            if !tab_mut.zoomed {
                self.core.focus_mode = false;
            }
        }
        if let Some((target_pid, axis, new_first)) = pending_split_req {
            self.split_pane_ordered(target_pid, axis, new_first);
        }
        if let Some(msg) = pending_toast {
            self.set_toast(msg);
        }
        self.apply_launch_size(ui);
        self.snap_window_to_grid(ui);
        if let Some(pid) = close_pane_req {
            self.close_pane(tab_idx, pid);
        }
        if let Some(copied) = pending_copy {
            self.copy_selection(copied, ctx);
        }
        if zoom_steps != 0 {
            let delta = if zoom_steps > 0 { 1.0 } else { -1.0 };
            self.prefs.font_size = (self.prefs.font_size + delta).clamp(10.0, 28.0);
            self.persist_prefs();
        }
        if opacity_steps != 0 {
            let next = i16::from(self.prefs.window_opacity) + i16::from(opacity_steps) * 5;
            self.prefs.window_opacity = next.clamp(30, 100) as u8;
            self.persist_prefs();
            self.set_toast(if self.see_through {
                format!("Opacity {}%", self.prefs.window_opacity)
            } else {
                "Opacity takes effect after a restart".to_string()
            });
        }
        if let Some(url) = open_url {
            let _ = host_control::open_url_in_default_browser(&url);
        }
        match open_path {
            // The file check can block on a slow drive, so it runs off the UI thread.
            Some(Ok(path)) => {
                self.rt.spawn_blocking(move || {
                    let _ = host_control::reveal_in_file_manager(&path);
                });
            }
            Some(Err(raw)) => {
                ctx.copy_text(raw);
                self.set_toast("Copied path");
            }
            None => {}
        }
        if let Some(act) = pending_banner_act {
            match act {
                BannerAction::NewSession => {
                    self.execute_action(AppAction::OpenNewSessionModal, ctx)
                }
                BannerAction::BrowseFiles => {
                    self.core.show_sidebar = true;
                    self.core.left_rail = LeftRailTab::Worktree;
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
}
