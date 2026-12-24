//! Root `eframe::App` for Oxidite: tabs, split panes, workspaces sidebar, Git/Files dock,
//! command composer, SSH sessions, Ctrl+K palette, and unified Settings.

use crate::composer::{ComposerEvent, ComposerState};
use crate::gateway::{self, GatewayBootstrap};
use crate::git_dock::{GitDockEvent, GitDockState};
use crate::host_control;
use crate::input::{self, AppAction};
use crate::palette::{PaletteCommand, PaletteEntry, PaletteState};
use crate::settings_view::{SettingsBgEvent, SettingsSection, SettingsViewState};
use crate::split_tree::{DividerRect, PaneId, SplitAxis, SplitNode};
use crate::ssh_modal::SshModalState;
use crate::terminal_view::{TerminalCanvas, TerminalRenderOpts};
use crate::theme_sync::{self, DesktopPrefs, to_color32};
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, CursorIcon, Frame, Key, Layout, Margin,
    RichText, ScrollArea, Sense, Stroke, TextureHandle, TextureOptions, Vec2,
};
use oxidite_client::{
    LinkState, RestClient, SessionClientConfig, SessionClientHandle, SessionEvent, SessionRecord,
    SessionTarget, TlsPolicy,
};
use oxidite_proto::{AttachMode, BackendSpec, SessionId, SessionState, TermSize};
use oxidite_theme::Theme;
use std::collections::{HashMap, HashSet, VecDeque};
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

struct PaneState {
    title: String,
    session_id: Option<SessionId>,
    canvas: TerminalCanvas,
    handle: Option<SessionClientHandle>,
    link: LinkState,
    session_state: SessionState,
    error_banner: Option<String>,
    prompt: Option<PromptState>,
    bytes_rx: u64,
}

struct TabWorkspace {
    tree: SplitNode,
    focused_pane: PaneId,
    zoomed: bool,
}

enum AppMsg {
    GatewayReady(Result<GatewayBootstrap, String>),
    Session(PaneId, SessionEvent),
    RemoteSessions(Result<Vec<SessionRecord>, String>),
    GitDock(GitDockEvent),
    Composer(ComposerEvent),
    Settings(SettingsBgEvent),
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

    bootstrap: Option<GatewayBootstrap>,
    rest: Option<RestClient>,
    gateway_error: Option<String>,

    panes: HashMap<PaneId, PaneState>,
    tabs: Vec<TabWorkspace>,
    active_tab: usize,
    next_id: u64,

    prefs: DesktopPrefs,
    theme: Theme,

    show_sidebar: bool,
    show_git_dock: bool,
    remote_sessions: Vec<SessionRecord>,
    last_sessions_poll: Instant,
    activity_log: VecDeque<String>,

    git_dock: GitDockState,
    composer: ComposerState,
    ssh_modal: SshModalState,
    palette: PaletteState,
    settings: SettingsViewState,
    toast: Option<(String, Instant)>,
}

impl OxiditeApp {
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme_sync::install_fonts(&cc.egui_ctx);
        let prefs = DesktopPrefs::load_from_disk();
        let theme = Theme::preset_by_name(&prefs.theme_name).unwrap_or_else(Theme::pitch_black);
        let tokens = theme.tokens();
        theme_sync::apply_theme_visuals(&cc.egui_ctx, &theme, &tokens);

        let logo_rgba = include_bytes!("../icons/icon-64.rgba");
        let logo_img = ColorImage::from_rgba_unmultiplied([64, 64], logo_rgba);
        let logo_tex =
            cc.egui_ctx
                .load_texture("oxidite-brand-logo", logo_img, TextureOptions::LINEAR);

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
            bootstrap: None,
            rest: None,
            gateway_error: None,
            panes: HashMap::new(),
            tabs: Vec::new(),
            active_tab: 0,
            next_id: 1,
            prefs,
            theme,
            show_sidebar: true,
            show_git_dock: false,
            remote_sessions: Vec::new(),
            last_sessions_poll: Instant::now() - Duration::from_secs(10),
            activity_log: VecDeque::with_capacity(64),
            git_dock: GitDockState::default(),
            composer: ComposerState::default(),
            ssh_modal: SshModalState::default(),
            palette: PaletteState::default(),
            settings: SettingsViewState::default(),
            toast: None,
        }
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn push_activity(&mut self, msg: impl Into<String>) {
        if self.activity_log.len() >= 60 {
            self.activity_log.pop_front();
        }
        self.activity_log.push_back(msg.into());
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now() + Duration::from_secs(3)));
    }

    fn set_theme_by_name(&mut self, name: &str) {
        if let Some(t) = Theme::preset_by_name(name) {
            self.prefs.theme_name = t.name.clone();
            let tokens = t.tokens();
            theme_sync::apply_theme_visuals(&self.ctx, &t, &tokens);
            self.theme = t;
            self.prefs.save_to_disk();
        }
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

    fn spawn_pane(&mut self, target: SessionTarget, label: &str, size: TermSize) -> Option<PaneId> {
        let boot = self.bootstrap.as_ref()?;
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
                handle: Some(handle),
                link: LinkState::Connecting,
                session_state: SessionState::Starting,
                error_banner: None,
                prompt: None,
                bytes_rx: 0,
            },
        );
        Some(pane_id)
    }

    fn spawn_new_tab_target(&mut self, target: SessionTarget, label: &str) {
        let initial_size = self.active_pane().map_or(
            TermSize {
                rows: 28,
                cols: 100,
            },
            |p| p.canvas.current_size(),
        );
        let Some(pane_id) = self.spawn_pane(target, label, initial_size) else {
            return;
        };
        self.tabs.push(TabWorkspace {
            tree: SplitNode::Leaf(pane_id),
            focused_pane: pane_id,
            zoomed: false,
        });
        self.active_tab = self.tabs.len() - 1;
        self.poll_sessions_now();
    }

    fn spawn_local_tab(&mut self) {
        let initial_size = self.active_pane().map_or(
            TermSize {
                rows: 28,
                cols: 100,
            },
            |p| p.canvas.current_size(),
        );
        self.spawn_new_tab_target(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: None,
                    cwd: None,
                },
                size: initial_size,
            },
            "shell",
        );
    }

    fn split_active_pane(&mut self, axis: SplitAxis) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            self.spawn_local_tab();
            return;
        };
        let target_pane = tab.focused_pane;
        let cur_size = self
            .panes
            .get(&target_pane)
            .map_or(TermSize { rows: 24, cols: 80 }, |p| p.canvas.current_size());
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
        let Some(new_pane_id) = self.spawn_pane(
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: None,
                    cwd: None,
                },
                size: half_size,
            },
            "shell",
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
            .label
            .clone()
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
            let handle = h.clone();
            self.rt.spawn(async move {
                let _ = handle.input(bytes).await;
            });
        }
    }

    fn drain_messages(&mut self) {
        let active_sid = self
            .active_pane()
            .and_then(|p| p.session_id.map(|id| id.to_string()));

        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::GatewayReady(Ok(boot)) => {
                    self.gateway_error = None;
                    self.rest = RestClient::new(
                        boot.base_url.as_str(),
                        TlsPolicy::Plain,
                        Some(boot.token.clone()),
                    )
                    .ok();
                    self.bootstrap = Some(boot);
                    self.push_activity("Gateway connected");
                    if self.tabs.is_empty() {
                        self.spawn_local_tab();
                    }
                    self.poll_sessions_now();
                }
                AppMsg::GatewayReady(Err(err)) => {
                    self.gateway_error = Some(err.clone());
                    self.push_activity(format!("Gateway error: {err}"));
                }
                AppMsg::Session(pane_id, event) => {
                    let mut activity_note = None;
                    let mut created_sid = None;
                    if let Some(pane) = self.panes.get_mut(&pane_id) {
                        match &event {
                            SessionEvent::LinkChanged(LinkState::Connected) => {
                                activity_note = Some(format!("{}: connected", pane.title));
                            }
                            SessionEvent::LinkChanged(LinkState::Retrying { attempt }) => {
                                activity_note =
                                    Some(format!("{}: reconnecting (#{attempt})", pane.title));
                            }
                            SessionEvent::Created(id) => {
                                created_sid = Some(id.to_string());
                            }
                            SessionEvent::Error { message, .. } => {
                                activity_note = Some(format!("{}: {message}", pane.title));
                            }
                            SessionEvent::Exit { code } => {
                                activity_note = Some(format!("{}: exited ({code:?})", pane.title));
                            }
                            _ => {}
                        }
                        apply_session_event(pane, event);
                    }
                    if let Some(note) = activity_note {
                        self.push_activity(note);
                    }
                    if let Some(new_sid) = created_sid {
                        self.poll_sessions_now();
                        if self.show_git_dock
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
                    self.remote_sessions = list;
                }
                AppMsg::RemoteSessions(Err(_)) => {}
                AppMsg::GitDock(ev) => {
                    self.git_dock.apply_event(
                        ev,
                        active_sid.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        &self.git_tx,
                        &self.ctx,
                    );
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
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
            }
            AppAction::NewTab => self.spawn_local_tab(),
            AppAction::CloseTab => {
                if let Some(tab) = self.tabs.get(self.active_tab) {
                    let pid = tab.focused_pane;
                    self.close_pane(self.active_tab, pid);
                }
            }
            AppAction::SplitHorizontal => self.split_active_pane(SplitAxis::Horizontal),
            AppAction::SplitVertical => self.split_active_pane(SplitAxis::Vertical),
            AppAction::ToggleZoomPane => {
                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    tab.zoomed = !tab.zoomed;
                }
            }
            AppAction::NextPane => self.focus_next_pane(),
            AppAction::ToggleCommandPalette => self.palette.toggle(),
            AppAction::ToggleSidebar => self.show_sidebar = !self.show_sidebar,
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
                self.composer.visible = !self.composer.visible;
            }
            AppAction::OpenSettings => {
                self.settings.open_section(
                    SettingsSection::Gateway,
                    &self.rt,
                    self.rest.as_ref(),
                    &self.settings_tx,
                    ctx,
                );
            }
            AppAction::ZoomIn => {
                self.prefs.font_size = (self.prefs.font_size + 1.0).min(28.0);
                self.prefs.save_to_disk();
            }
            AppAction::ZoomOut => {
                self.prefs.font_size = (self.prefs.font_size - 1.0).max(10.0);
                self.prefs.save_to_disk();
            }
            AppAction::ZoomReset => {
                self.prefs.font_size = 14.0;
                self.prefs.save_to_disk();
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
        let any_modal_open = self.palette.open || self.ssh_modal.open || self.settings.open;
        let events = ctx.input(|i| i.events.clone());

        let mut actions = Vec::new();
        for ev in &events {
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

        if any_modal_open || ctx.wants_keyboard_input() {
            return;
        }
        if self.active_pane().is_none_or(|p| p.prompt.is_some()) {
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

        let mut out_bytes = Vec::new();
        for ev in &events {
            if plain_ctrl_v && matches!(ev, egui::Event::Paste(_)) {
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

        ctx.input_mut(|i| {
            i.keys_down.remove(&Key::Tab);
        });
    }

    fn build_palette_entries(&self) -> Vec<PaletteEntry> {
        let mut list = vec![
            PaletteEntry {
                title: "New Local Shell Tab".into(),
                category: "Action",
                hint: "Ctrl+Shift+T".into(),
                command: PaletteCommand::NewLocalTab,
            },
            PaletteEntry {
                title: "New SSH Session".into(),
                category: "Action",
                hint: "Remote shell".into(),
                command: PaletteCommand::OpenSshModal,
            },
            PaletteEntry {
                title: "Split Pane Side-by-Side".into(),
                category: "Action",
                hint: "Ctrl+Shift+D".into(),
                command: PaletteCommand::SplitHorizontal,
            },
            PaletteEntry {
                title: "Split Pane Top / Bottom".into(),
                category: "Action",
                hint: "Ctrl+Shift+E".into(),
                command: PaletteCommand::SplitVertical,
            },
            PaletteEntry {
                title: "Toggle Zoom Active Pane".into(),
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
                title: "Toggle Git & Files Dock".into(),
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
                title: "Open Settings (Gateway, Devices, Tailscale, Themes)".into(),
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
                title: "Run Diagnostics".into(),
                category: "Settings",
                hint: "Health & fixes".into(),
                command: PaletteCommand::OpenSettings(Some("diagnostics")),
            },
        ];

        for sess in &self.remote_sessions {
            let label = sess
                .label
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| sess.id.chars().take(8).collect());
            let hint = sess
                .cwd
                .clone()
                .unwrap_or_else(|| sess.state.to_string().trim_matches('"').to_string());
            list.push(PaletteEntry {
                title: label,
                category: "Session",
                hint,
                command: PaletteCommand::FocusSession(sess.id.clone()),
            });
        }

        for &preset in Theme::builtin_presets() {
            list.push(PaletteEntry {
                title: format!("Theme: {preset}"),
                category: "Theme",
                hint: if preset == self.prefs.theme_name {
                    "Active".into()
                } else {
                    String::new()
                },
                command: PaletteCommand::SwitchTheme(preset.to_string()),
            });
        }

        list
    }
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
        SessionEvent::Attached { .. } => {
            pane.session_state = SessionState::Running;
            pane.error_banner = None;
        }
        SessionEvent::Reset => pane.canvas.reset(),
        SessionEvent::Snapshot { bytes, .. } => {
            pane.bytes_rx = pane.bytes_rx.saturating_add(bytes.len() as u64);
            pane.canvas.feed_bytes(&bytes);
        }
        SessionEvent::Output { bytes, .. } => {
            pane.bytes_rx = pane.bytes_rx.saturating_add(bytes.len() as u64);
            pane.canvas.feed_bytes(&bytes);
            if !pane.canvas.terminal.title.trim().is_empty() {
                pane.title = pane.canvas.terminal.title.clone();
            }
        }
        SessionEvent::State(state) => pane.session_state = state,
        SessionEvent::Title(title) => {
            if !title.trim().is_empty() {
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
        SessionEvent::Presence { .. } => {}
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

impl eframe::App for OxiditeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();
        self.handle_shortcuts_and_input(ctx);

        if self.last_sessions_poll.elapsed() >= Duration::from_secs(5) {
            self.poll_sessions_now();
        }
        if let Some((_, exp)) = self.toast
            && Instant::now() >= exp
        {
            self.toast = None;
        }

        let tokens = self.theme.tokens();
        let top_bg = to_color32(tokens.background_secondary);
        let side_bg = to_color32(tokens.background_secondary);
        let border_col = to_color32(tokens.border_default);
        let accent = to_color32(tokens.accent_primary);
        let fg = to_color32(tokens.foreground_primary);
        let fg_muted = to_color32(tokens.foreground_secondary);
        let warn_col = to_color32(tokens.warning);
        let err_col = to_color32(tokens.error);
        let ok_col = to_color32(tokens.success);

        // Top Bar (Logo + Tabs + Workspace Actions)
        egui::TopBottomPanel::top("oxidite-topbar")
            .exact_height(42.0)
            .frame(
                Frame::new()
                    .fill(top_bg)
                    .inner_margin(Margin::symmetric(10, 6))
                    .stroke(Stroke::new(1.0_f32, border_col)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.image((self.logo_tex.id(), Vec2::new(22.0, 22.0)));
                    ui.label(RichText::new("Oxidite").strong().size(14.5).color(fg));

                    if ui
                        .selectable_label(self.show_sidebar, "Sidebar")
                        .on_hover_text("Toggle Workspaces sidebar (Ctrl+Shift+B)")
                        .clicked()
                    {
                        self.show_sidebar = !self.show_sidebar;
                    }
                    ui.separator();

                    if self.prefs.always_show_tabs || self.tabs.len() > 1 {
                        let mut switch_to = None;
                        let mut close_idx = None;
                        for (idx, tab) in self.tabs.iter().enumerate() {
                            let is_active = idx == self.active_tab;
                            let focused_pane = self.panes.get(&tab.focused_pane);
                            let raw_title = if self.prefs.use_active_title {
                                focused_pane.map_or("shell", |p| p.title.as_str())
                            } else {
                                "shell"
                            };
                            let link = focused_pane.map_or(LinkState::Closed, |p| p.link);
                            let dot_col = match link {
                                LinkState::Connected => ok_col,
                                LinkState::Retrying { .. } | LinkState::Connecting => warn_col,
                                LinkState::AuthRequired | LinkState::Closed => err_col,
                            };

                            let fill = if is_active {
                                to_color32(tokens.background_elevated)
                            } else {
                                Color32::TRANSPARENT
                            };
                            let stroke_c = if is_active { accent } else { border_col };
                            Frame::new()
                                .fill(fill)
                                .corner_radius(CornerRadius::same(4))
                                .stroke(Stroke::new(1.0_f32, stroke_c))
                                .inner_margin(Margin::symmetric(8, 3))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        let (dot_rect, _) = ui.allocate_exact_size(
                                            Vec2::new(7.0, 7.0),
                                            Sense::hover(),
                                        );
                                        ui.painter().circle_filled(dot_rect.center(), 3.2, dot_col);
                                        let short: String = if raw_title.chars().count() > 20 {
                                            format!(
                                                "{}…",
                                                raw_title.chars().take(18).collect::<String>()
                                            )
                                        } else {
                                            raw_title.to_string()
                                        };
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(short).size(12.5).color(fg),
                                                )
                                                .frame(false),
                                            )
                                            .clicked()
                                        {
                                            switch_to = Some(idx);
                                        }
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new("×").size(12.5).color(fg_muted),
                                                )
                                                .frame(false),
                                            )
                                            .clicked()
                                        {
                                            close_idx = Some(idx);
                                        }
                                    });
                                });
                        }
                        if let Some(i) = switch_to {
                            self.active_tab = i;
                        }
                        if let Some(i) = close_idx {
                            self.close_tab(i);
                        }
                    }

                    if ui
                        .button("+ Shell")
                        .on_hover_text("New local shell tab (Ctrl+Shift+T)")
                        .clicked()
                    {
                        self.spawn_local_tab();
                    }
                    if ui
                        .button("+ SSH")
                        .on_hover_text("Connect to remote machine over SSH")
                        .clicked()
                    {
                        self.ssh_modal.open = true;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .button("Settings")
                            .on_hover_text(
                                "Gateway, Devices QR, Tailscale, Diagnostics & Themes (Ctrl+,)",
                            )
                            .clicked()
                        {
                            self.settings.open_section(
                                SettingsSection::Gateway,
                                &self.rt,
                                self.rest.as_ref(),
                                &self.settings_tx,
                                ctx,
                            );
                        }
                        if ui
                            .button("Ctrl+K")
                            .on_hover_text("Open Command Palette")
                            .clicked()
                        {
                            self.palette.toggle();
                        }
                        if ui
                            .selectable_label(self.show_git_dock, "Git & Files")
                            .on_hover_text("Toggle Git & Files dock (Ctrl+Shift+G)")
                            .clicked()
                        {
                            self.execute_action(AppAction::ToggleGitPanel, ctx);
                        }
                        if ui
                            .selectable_label(self.composer.visible, "Composer")
                            .on_hover_text("Toggle Command Composer (Ctrl+Space)")
                            .clicked()
                        {
                            self.execute_action(AppAction::ToggleComposer, ctx);
                        }
                        let zoomed = self.tabs.get(self.active_tab).is_some_and(|t| t.zoomed);
                        if ui
                            .selectable_label(zoomed, "Zoom")
                            .on_hover_text("Toggle zoom focused pane (Ctrl+Shift+Z)")
                            .clicked()
                        {
                            self.execute_action(AppAction::ToggleZoomPane, ctx);
                        }
                        if ui
                            .button("Split -")
                            .on_hover_text("Split Top/Bottom (Ctrl+Shift+E)")
                            .clicked()
                        {
                            self.split_active_pane(SplitAxis::Vertical);
                        }
                        if ui
                            .button("Split |")
                            .on_hover_text("Split Side-by-Side (Ctrl+Shift+D)")
                            .clicked()
                        {
                            self.split_active_pane(SplitAxis::Horizontal);
                        }
                    });
                });
            });

        // Bottom Status Bar
        egui::TopBottomPanel::bottom("oxidite-statusbar")
            .exact_height(25.0)
            .frame(
                Frame::new()
                    .fill(top_bg)
                    .inner_margin(Margin::symmetric(10, 3))
                    .stroke(Stroke::new(1.0_f32, border_col)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(pane) = self.active_pane() {
                        let link_label = match pane.link {
                            LinkState::Connecting => "Connecting…".to_string(),
                            LinkState::Connected => "Connected".to_string(),
                            LinkState::Retrying { attempt } => format!("Reconnecting (#{attempt})"),
                            LinkState::AuthRequired => "Auth required".to_string(),
                            LinkState::Closed => "Closed".to_string(),
                        };
                        ui.label(RichText::new(link_label).size(11.5).color(fg_muted));
                        ui.separator();
                        ui.label(
                            RichText::new(pane.session_state.name())
                                .size(11.5)
                                .color(fg_muted),
                        );
                        if let Some(cwd) = pane.canvas.terminal.cwd.as_ref() {
                            ui.separator();
                            ui.label(
                                RichText::new(cwd.display().to_string())
                                    .size(11.5)
                                    .color(fg_muted),
                            );
                        }
                        if let Some((ref msg, _)) = self.toast {
                            ui.separator();
                            ui.label(RichText::new(msg).size(11.5).color(accent));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let sz = pane.canvas.current_size();
                            let kib = pane.bytes_rx / 1024;
                            ui.label(
                                RichText::new(format!(
                                    "{}×{}  •  {:.0}pt  •  {kib} KiB",
                                    sz.cols, sz.rows, self.prefs.font_size
                                ))
                                .size(11.5)
                                .color(fg_muted),
                            );
                        });
                    } else if let Some(ref err) = self.gateway_error {
                        ui.label(RichText::new(err).size(11.5).color(err_col));
                    } else {
                        ui.label(
                            RichText::new("Connecting to Oxidite gateway…")
                                .size(11.5)
                                .color(fg_muted),
                        );
                    }
                });
            });

        // Left Workspaces & Activity Sidebar
        if self.show_sidebar {
            egui::SidePanel::left("oxidite-sidebar")
                .resizable(true)
                .default_width(230.0)
                .min_width(170.0)
                .max_width(360.0)
                .frame(
                    Frame::new()
                        .fill(side_bg)
                        .inner_margin(Margin::same(10))
                        .stroke(Stroke::new(1.0_f32, border_col)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Workspaces").strong().size(13.5).color(fg));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button("Sync").clicked() {
                                self.poll_sessions_now();
                            }
                        });
                    });
                    ui.separator();

                    let active_open_ids: HashSet<String> = self
                        .panes
                        .values()
                        .filter_map(|p| p.session_id.map(|id| id.to_string()))
                        .collect();

                    let mut attach_target = None;
                    let mut kill_remote_id = None;
                    ScrollArea::vertical()
                        .id_salt("oxidite-workspaces-list")
                        .max_height((ui.available_height() - 160.0).max(120.0))
                        .show(ui, |ui| {
                            if self.remote_sessions.is_empty() {
                                ui.label(
                                    RichText::new("No gateway sessions yet.")
                                        .size(12.0)
                                        .color(fg_muted),
                                );
                            }
                            for sess in &self.remote_sessions {
                                let label = sess
                                    .label
                                    .clone()
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or_else(|| sess.id.chars().take(8).collect());
                                let is_open_here = active_open_ids.contains(&sess.id);
                                let is_current = self
                                    .active_pane()
                                    .and_then(|p| p.session_id)
                                    .is_some_and(|id| id.to_string() == sess.id);

                                Frame::new()
                                    .fill(if is_current {
                                        to_color32(tokens.selection_background)
                                    } else {
                                        to_color32(tokens.background_primary)
                                    })
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        if is_current { accent } else { border_col },
                                    ))
                                    .corner_radius(CornerRadius::same(4))
                                    .inner_margin(Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if ui
                                                .selectable_label(
                                                    is_current,
                                                    RichText::new(&label).size(12.5).color(fg),
                                                )
                                                .clicked()
                                            {
                                                attach_target = Some(sess.clone());
                                            }
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    if ui
                                                        .small_button("×")
                                                        .on_hover_text("Kill session")
                                                        .clicked()
                                                    {
                                                        kill_remote_id = Some(sess.id.clone());
                                                    }
                                                },
                                            );
                                        });
                                        let state_txt =
                                            sess.state.as_str().unwrap_or(if is_open_here {
                                                "Attached"
                                            } else {
                                                "Running"
                                            });
                                        let sub = sess.cwd.as_deref().unwrap_or(state_txt);
                                        ui.label(RichText::new(sub).size(11.0).color(fg_muted));
                                    });
                                ui.add_space(4.0);
                            }
                        });

                    if let Some(target) = attach_target {
                        self.attach_or_focus_session(&target);
                    }
                    if let Some(ksid) = kill_remote_id
                        && let Some(ref r) = self.rest
                    {
                        let r_c = r.clone();
                        let tx_c = self.tx.clone();
                        let ctx_c = ctx.clone();
                        self.rt.spawn(async move {
                            let _ = r_c.delete_session(&ksid).await;
                            let res = r_c.list_sessions().await.map_err(|e| e.to_string());
                            let _ = tx_c.send(AppMsg::RemoteSessions(res));
                            ctx_c.request_repaint();
                        });
                    }

                    ui.separator();
                    ui.label(RichText::new("Activity").strong().size(12.5).color(fg));
                    ScrollArea::vertical()
                        .id_salt("oxidite-activity-log")
                        .show(ui, |ui| {
                            if self.activity_log.is_empty() {
                                ui.label(
                                    RichText::new("Session updates appear here.")
                                        .size(11.5)
                                        .color(fg_muted),
                                );
                            }
                            for line in self.activity_log.iter().rev() {
                                ui.label(RichText::new(line).size(11.0).color(fg_muted));
                            }
                        });
                });
        }

        // Right Git & Files Dock
        if self.show_git_dock {
            let active_sid = self
                .active_pane()
                .and_then(|p| p.session_id.map(|id| id.to_string()));
            if self.git_dock.loaded_session != active_sid
                && let (Some(sid), Some(r)) = (active_sid.clone(), self.rest.as_ref())
            {
                self.git_dock.spawn_refresh(
                    &self.rt,
                    r.clone(),
                    sid,
                    self.git_tx.clone(),
                    ctx.clone(),
                );
            }

            let g_tx = self.git_tx.clone();
            egui::SidePanel::right("oxidite-git-dock")
                .resizable(true)
                .default_width(360.0)
                .min_width(240.0)
                .max_width(640.0)
                .frame(
                    Frame::new()
                        .fill(side_bg)
                        .inner_margin(Margin::same(10))
                        .stroke(Stroke::new(1.0_f32, border_col)),
                )
                .show(ctx, |ui| {
                    self.git_dock.show(
                        ui,
                        &tokens,
                        active_sid.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        &g_tx,
                        ctx,
                    );
                });
        }

        // Bottom Command Composer
        let active_sid_str = self
            .active_pane()
            .and_then(|p| p.session_id.map(|id| id.to_string()));
        if self.composer.visible {
            let c_tx = self.composer_tx.clone();
            let mut composed_bytes = None;
            egui::TopBottomPanel::bottom("oxidite-composer-bar")
                .frame(Frame::new().fill(top_bg).inner_margin(Margin::same(0)))
                .show(ctx, |ui| {
                    composed_bytes = self.composer.show(
                        ui,
                        &tokens,
                        active_sid_str.as_deref(),
                        &self.rt,
                        self.rest.as_ref(),
                        &c_tx,
                        ctx,
                    );
                });
            if let Some(bytes) = composed_bytes {
                self.send_to_active(bytes);
            }
        }

        // Main Split-Pane Terminal Canvas
        egui::CentralPanel::default()
            .frame(Frame::new().fill(to_color32(self.theme.background)))
            .show(ctx, |ui| {
                if let Some(err) = self.gateway_error.clone() {
                    let mut retry = false;
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.heading("Unable to reach Oxidite gateway");
                            ui.label(RichText::new(&err).color(err_col));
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
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.image((self.logo_tex.id(), Vec2::new(36.0, 36.0)));
                            ui.heading("Oxidite");
                        });
                    });
                    return;
                };

                let focused_pane_id = tab.focused_pane;
                let zoomed = tab.zoomed;
                let full_rect = ui.available_rect_before_wrap();
                let mut pane_rects: Vec<(PaneId, egui::Rect)> = Vec::new();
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
                        div.rect.expand2(Vec2::splat(2.0)),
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
                            accent
                        } else {
                            border_col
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
                let mut pending_resizes: Vec<(SessionClientHandle, TermSize)> = Vec::new();
                let mut pending_hostkey: Option<(PaneId, bool)> = None;
                let mut pending_auth: Option<(PaneId, Vec<String>)> = None;
                let mut pending_copy = None;
                let mut zoom_steps = 0_i8;
                let mut open_url = None;

                for (pane_id, rect) in pane_rects {
                    let is_active_pane = pane_id == focused_pane_id;
                    let Some(pane) = self.panes.get_mut(&pane_id) else {
                        continue;
                    };

                    if multiple_panes {
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::ZERO,
                            Stroke::new(1.0_f32, if is_active_pane { accent } else { border_col }),
                            egui::StrokeKind::Inside,
                        );
                    }

                    let mut pane_ui = ui.new_child(
                        egui::UiBuilder::new().max_rect(rect.shrink(if multiple_panes {
                            1.0
                        } else {
                            0.0
                        })),
                    );

                    if let Some(ref err) = pane.error_banner {
                        Frame::new()
                            .fill(to_color32(tokens.background_secondary))
                            .inner_margin(Margin::symmetric(10, 5))
                            .show(&mut pane_ui, |ui| {
                                ui.label(RichText::new(err).color(err_col));
                            });
                    }

                    if let Some(ref mut prompt) = pane.prompt {
                        Frame::new()
                            .fill(to_color32(tokens.background_elevated))
                            .stroke(Stroke::new(1.0_f32, accent))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(&mut pane_ui, |ui| match &prompt.kind {
                                PromptKind::HostKey { host, fingerprint } => {
                                    ui.label(
                                        RichText::new(format!("Trust SSH host '{host}'?")).strong(),
                                    );
                                    ui.label(
                                        RichText::new(fingerprint).monospace().color(fg_muted),
                                    );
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
                                                ui.add(
                                                    egui::TextEdit::singleline(ans).password(true),
                                                );
                                            }
                                        });
                                    }
                                    if ui.button("Submit").clicked() {
                                        pending_auth = Some((pane_id, prompt.answers.clone()));
                                    }
                                }
                            });
                    }

                    let out = pane.canvas.show(
                        &mut pane_ui,
                        &self.theme,
                        TerminalRenderOpts {
                            font_size: self.prefs.font_size,
                            line_height: self.prefs.line_height,
                            focused: focused_window,
                            is_active_pane,
                            dim_inactive_panes: self.prefs.dim_inactive_panes && multiple_panes,
                            auto_copy_selection: self.prefs.auto_copy_selection,
                            ctrl_scroll_zoom: self.prefs.ctrl_scroll_zoom,
                        },
                    );
                    if out.clicked && !is_active_pane {
                        new_focused = Some(pane_id);
                    }
                    if let Some(new_sz) = out.resized_to
                        && let Some(ref h) = pane.handle
                    {
                        pending_resizes.push((h.clone(), new_sz));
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
                }

                if let Some(pid) = new_focused
                    && let Some(tab_mut) = self.tabs.get_mut(tab_idx)
                {
                    tab_mut.focused_pane = pid;
                }
                for (handle, sz) in pending_resizes {
                    self.rt.spawn(async move {
                        let _ = handle.resize(sz).await;
                    });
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
            });

        // Modals
        if let Some(backend) = self.ssh_modal.show(ctx, &tokens) {
            let label = match &backend {
                BackendSpec::Ssh { user, host, .. } => format!("{user}@{host}"),
                BackendSpec::LocalPty { .. } => "shell".into(),
            };
            let size = self.active_pane().map_or(
                TermSize {
                    rows: 28,
                    cols: 100,
                },
                |p| p.canvas.current_size(),
            );
            self.spawn_new_tab_target(SessionTarget::Create { backend, size }, &label);
        }

        let palette_entries = if self.palette.open {
            self.build_palette_entries()
        } else {
            Vec::new()
        };
        if let Some(cmd) = self.palette.show(ctx, &tokens, &palette_entries) {
            match cmd {
                PaletteCommand::NewLocalTab => self.spawn_local_tab(),
                PaletteCommand::OpenSshModal => self.ssh_modal.open = true,
                PaletteCommand::SplitHorizontal => self.split_active_pane(SplitAxis::Horizontal),
                PaletteCommand::SplitVertical => self.split_active_pane(SplitAxis::Vertical),
                PaletteCommand::ToggleZoom => {
                    self.execute_action(AppAction::ToggleZoomPane, ctx);
                }
                PaletteCommand::ToggleSidebar => {
                    self.execute_action(AppAction::ToggleSidebar, ctx);
                }
                PaletteCommand::ToggleGitDock => {
                    self.execute_action(AppAction::ToggleGitPanel, ctx);
                }
                PaletteCommand::ToggleComposer => {
                    self.execute_action(AppAction::ToggleComposer, ctx);
                }
                PaletteCommand::OpenSettings(sec) => {
                    let section = match sec {
                        Some("devices") => SettingsSection::Devices,
                        Some("phone") => SettingsSection::PhoneAccess,
                        Some("diagnostics") => SettingsSection::Diagnostics,
                        _ => SettingsSection::Gateway,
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
                for h in handles {
                    let _ = h.detach().await;
                }
            });
        }
    }
}
