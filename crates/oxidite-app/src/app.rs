//! Root `eframe::App` for Oxidite: manages tabs, background gateway bootstrap, themes, and input.

use crate::gateway::{self, GatewayBootstrap};
use crate::input::{self, AppAction};
use crate::terminal_view::TerminalCanvas;
use crate::theme_sync;
use eframe::egui::{
    self, Align, Color32, ColorImage, CornerRadius, Frame, Key, Layout, Margin, RichText, Stroke,
    TextureHandle, TextureOptions, Vec2,
};
use oxidite_client::{
    LinkState, SessionClientConfig, SessionClientHandle, SessionEvent, SessionTarget, TlsPolicy,
};
use oxidite_proto::{BackendSpec, SessionId, SessionState, TermSize};
use oxidite_theme::Theme;
use std::sync::mpsc as std_mpsc;
use tokio::runtime::Runtime;

const DEFAULT_FONT_SIZE: f32 = 14.0;
const MIN_FONT_SIZE: f32 = 9.0;
const MAX_FONT_SIZE: f32 = 28.0;

struct PromptState {
    kind: PromptKind,
    answers: Vec<String>,
}

enum PromptKind {
    HostKey { host: String, fingerprint: String },
    Auth { prompts: Vec<String> },
}

struct TabState {
    tab_id: u64,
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

enum AppMsg {
    GatewayReady(Result<GatewayBootstrap, String>),
    Session(u64, SessionEvent),
}

pub struct OxiditeApp {
    rt: Runtime,
    tx: std_mpsc::Sender<AppMsg>,
    rx: std_mpsc::Receiver<AppMsg>,
    ctx: egui::Context,
    logo_tex: TextureHandle,

    bootstrap: Option<GatewayBootstrap>,
    gateway_error: Option<String>,

    tabs: Vec<TabState>,
    active_tab: usize,
    next_tab_id: u64,

    theme_name: String,
    theme: Theme,
    font_size: f32,
}

impl OxiditeApp {
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme_sync::install_fonts(&cc.egui_ctx);
        let theme = Theme::pitch_black();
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
            ctx: cc.egui_ctx.clone(),
            logo_tex,
            bootstrap: None,
            gateway_error: None,
            tabs: Vec::new(),
            active_tab: 0,
            next_tab_id: 1,
            theme_name: theme.name.clone(),
            theme,
            font_size: DEFAULT_FONT_SIZE,
        }
    }

    fn set_theme_by_name(&mut self, name: &str) {
        if let Some(t) = Theme::preset_by_name(name) {
            self.theme_name = t.name.clone();
            let tokens = t.tokens();
            theme_sync::apply_theme_visuals(&self.ctx, &t, &tokens);
            self.theme = t;
        }
    }

    fn spawn_new_tab(&mut self) {
        let Some(ref boot) = self.bootstrap else {
            return;
        };
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;

        let initial_size = self.tabs.get(self.active_tab).map_or(
            TermSize {
                rows: 28,
                cols: 100,
            },
            |t| t.canvas.current_size(),
        );

        let cfg = match SessionClientConfig::from_base_url(
            &boot.base_url,
            TlsPolicy::Plain,
            boot.token.clone(),
            SessionTarget::Create {
                backend: BackendSpec::LocalPty {
                    shell: None,
                    cwd: None,
                },
                size: initial_size,
            },
            initial_size,
        ) {
            Ok(c) => c,
            Err(e) => {
                self.gateway_error = Some(e.to_string());
                return;
            }
        };

        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let handle = {
            let _guard = self.rt.enter();
            let (h, mut event_rx) = SessionClientHandle::spawn(cfg);
            self.rt.spawn(async move {
                while let Some(ev) = event_rx.recv().await {
                    if tx.send(AppMsg::Session(tab_id, ev)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            });
            h
        };

        self.tabs.push(TabState {
            tab_id,
            title: "shell".to_string(),
            session_id: None,
            canvas: TerminalCanvas::new(initial_size.cols, initial_size.rows),
            handle: Some(handle),
            link: LinkState::Connecting,
            session_state: SessionState::Starting,
            error_banner: None,
            prompt: None,
            bytes_rx: 0,
        });
        self.active_tab = self.tabs.len().saturating_sub(1);
    }

    fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        if let Some(h) = tab.handle {
            self.rt.spawn(async move {
                let _ = h.kill().await;
            });
        }
        if self.active_tab >= self.tabs.len() && !self.tabs.is_empty() {
            self.active_tab = self.tabs.len() - 1;
        }
    }

    fn send_to_active(&self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        if let Some(tab) = self.tabs.get(self.active_tab)
            && let Some(ref h) = tab.handle
        {
            let handle = h.clone();
            self.rt.spawn(async move {
                let _ = handle.input(bytes).await;
            });
        }
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::GatewayReady(Ok(boot)) => {
                    self.gateway_error = None;
                    self.bootstrap = Some(boot);
                    if self.tabs.is_empty() {
                        self.spawn_new_tab();
                    }
                }
                AppMsg::GatewayReady(Err(err)) => {
                    self.gateway_error = Some(err);
                }
                AppMsg::Session(tab_id, event) => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.tab_id == tab_id) {
                        apply_session_event(tab, event);
                    }
                }
            }
        }
    }

    fn handle_shortcuts_and_input(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            return;
        }

        let Some(active) = self.tabs.get(self.active_tab) else {
            return;
        };
        if active.prompt.is_some() {
            return;
        }
        let app_cursor = active.canvas.app_cursor_keys();
        let bracketed = active.canvas.bracketed_paste();

        let events = ctx.input(|i| i.events.clone());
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
        let mut actions = Vec::new();
        let mut out_bytes = Vec::new();

        for ev in &events {
            if plain_ctrl_v && matches!(ev, egui::Event::Paste(_)) {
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
                actions.push(act);
                continue;
            }
            // Skip plain text that shares a chord with Ctrl/Alt shortcut actions
            if let egui::Event::Text(_) = ev
                && !actions.is_empty()
            {
                continue;
            }
            if let Some(bytes) = input::encode_egui_event(ev, app_cursor, bracketed) {
                out_bytes.extend_from_slice(&bytes);
            }
        }

        for act in actions {
            match act {
                AppAction::CopySelection => {
                    if let Some(tab) = self.tabs.get(self.active_tab)
                        && let Some(text) = tab.canvas.selected_text()
                    {
                        ctx.copy_text(text);
                    }
                }
                AppAction::PasteClipboard => {
                    // Request clipboard paste from OS; egui delivers it as Event::Paste next frame.
                    ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
                }
                AppAction::NewTab => self.spawn_new_tab(),
                AppAction::CloseTab => self.close_tab(self.active_tab),
                AppAction::ZoomIn => {
                    self.font_size = (self.font_size + 1.0).min(MAX_FONT_SIZE);
                }
                AppAction::ZoomOut => {
                    self.font_size = (self.font_size - 1.0).max(MIN_FONT_SIZE);
                }
                AppAction::ZoomReset => {
                    self.font_size = DEFAULT_FONT_SIZE;
                }
                AppAction::ScrollPageUp => {
                    if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                        let page = (tab.canvas.terminal.grid.rows / 2).max(1) as isize;
                        tab.canvas.scroll_lines(page);
                    }
                }
                AppAction::ScrollPageDown => {
                    if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                        let page = (tab.canvas.terminal.grid.rows / 2).max(1) as isize;
                        tab.canvas.scroll_lines(-page);
                    }
                }
            }
        }

        if !out_bytes.is_empty() {
            if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                tab.canvas.scroll_to_bottom();
            }
            self.send_to_active(out_bytes);
        }

        // Prevent Tab/Arrow keys from escaping to egui widget focus navigation while inside terminal.
        ctx.input_mut(|i| {
            i.keys_down.remove(&Key::Tab);
        });
    }
}

fn apply_session_event(tab: &mut TabState, event: SessionEvent) {
    match event {
        SessionEvent::LinkChanged(link) => {
            tab.link = link;
            if link == LinkState::Connected {
                tab.error_banner = None;
            }
        }
        SessionEvent::Created(id) => {
            tab.session_id = Some(id);
        }
        SessionEvent::Attached { .. } => {
            tab.session_state = SessionState::Running;
            tab.error_banner = None;
        }
        SessionEvent::Reset => {
            tab.canvas.reset();
        }
        SessionEvent::Snapshot { bytes, .. } => {
            tab.bytes_rx = tab.bytes_rx.saturating_add(bytes.len() as u64);
            tab.canvas.feed_bytes(&bytes);
        }
        SessionEvent::Output { bytes, .. } => {
            tab.bytes_rx = tab.bytes_rx.saturating_add(bytes.len() as u64);
            tab.canvas.feed_bytes(&bytes);
            if !tab.canvas.terminal.title.trim().is_empty() {
                tab.title = tab.canvas.terminal.title.clone();
            }
        }
        SessionEvent::State(state) => {
            tab.session_state = state;
        }
        SessionEvent::Title(title) => {
            if !title.trim().is_empty() {
                tab.title = title;
            }
        }
        SessionEvent::HostKeyPrompt {
            host, fingerprint, ..
        } => {
            tab.prompt = Some(PromptState {
                kind: PromptKind::HostKey { host, fingerprint },
                answers: Vec::new(),
            });
        }
        SessionEvent::AuthPrompt { prompts } => {
            let len = prompts.len();
            tab.prompt = Some(PromptState {
                kind: PromptKind::Auth { prompts },
                answers: vec![String::new(); len],
            });
        }
        SessionEvent::Presence { .. } => {}
        SessionEvent::Error { message, .. } => {
            tab.error_banner = Some(message);
        }
        SessionEvent::Unauthorized => {
            tab.error_banner = Some("Authentication required".to_string());
        }
        SessionEvent::Exit { code } => {
            tab.session_state = SessionState::Exited { code };
            tab.link = LinkState::Closed;
        }
    }
}

impl eframe::App for OxiditeApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();
        self.handle_shortcuts_and_input(ctx);

        let tokens = self.theme.tokens();
        let top_bg = theme_sync::to_color32(tokens.background_secondary);
        let border_col = theme_sync::to_color32(tokens.border_default);
        let accent = theme_sync::to_color32(tokens.accent_primary);
        let fg = theme_sync::to_color32(tokens.foreground_primary);
        let fg_muted = theme_sync::to_color32(tokens.foreground_secondary);
        let warn_col = theme_sync::to_color32(tokens.warning);
        let err_col = theme_sync::to_color32(tokens.error);
        let ok_col = theme_sync::to_color32(tokens.success);

        // Top Brand + Tab Bar
        egui::TopBottomPanel::top("oxidite-topbar")
            .exact_height(40.0)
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
                    ui.separator();

                    let mut switch_to = None;
                    let mut close_idx = None;
                    for (idx, tab) in self.tabs.iter().enumerate() {
                        let is_active = idx == self.active_tab;
                        let fill = if is_active {
                            theme_sync::to_color32(tokens.background_elevated)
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
                                    let dot_col = match tab.link {
                                        LinkState::Connected => ok_col,
                                        LinkState::Retrying { .. } | LinkState::Connecting => {
                                            warn_col
                                        }
                                        LinkState::AuthRequired | LinkState::Closed => err_col,
                                    };
                                    let (dot_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(7.0, 7.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().circle_filled(dot_rect.center(), 3.2, dot_col);

                                    let label = if tab.title.chars().count() > 22 {
                                        let short: String = tab.title.chars().take(20).collect();
                                        format!("{short}…")
                                    } else {
                                        tab.title.clone()
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(label).size(12.5).color(fg),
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

                    if ui
                        .button("+ New")
                        .on_hover_text("New shell tab (Ctrl+Shift+T)")
                        .clicked()
                    {
                        self.spawn_new_tab();
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let current = self.theme_name.clone();
                        let mut picked = current.clone();
                        egui::ComboBox::from_id_salt("oxidite-theme-select")
                            .width(148.0)
                            .selected_text(&current)
                            .show_ui(ui, |ui| {
                                for preset in Theme::builtin_presets() {
                                    ui.selectable_value(
                                        &mut picked,
                                        (*preset).to_string(),
                                        *preset,
                                    );
                                }
                            });
                        if picked != current {
                            self.set_theme_by_name(&picked);
                        }
                        ui.label(
                            RichText::new(format!("{:.0}pt", self.font_size))
                                .size(11.5)
                                .color(fg_muted),
                        );
                    });
                });
            });

        // Bottom Status Bar
        egui::TopBottomPanel::bottom("oxidite-statusbar")
            .exact_height(24.0)
            .frame(
                Frame::new()
                    .fill(top_bg)
                    .inner_margin(Margin::symmetric(10, 3))
                    .stroke(Stroke::new(1.0_f32, border_col)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some(tab) = self.tabs.get(self.active_tab) {
                        let link_label = match tab.link {
                            LinkState::Connecting => "Connecting…".to_string(),
                            LinkState::Connected => "Connected".to_string(),
                            LinkState::Retrying { attempt } => format!("Reconnecting (#{attempt})"),
                            LinkState::AuthRequired => "Auth required".to_string(),
                            LinkState::Closed => "Closed".to_string(),
                        };
                        ui.label(RichText::new(link_label).size(11.5).color(fg_muted));
                        ui.separator();
                        ui.label(
                            RichText::new(tab.session_state.name())
                                .size(11.5)
                                .color(fg_muted),
                        );
                        if let Some(cwd) = tab.canvas.terminal.cwd.as_ref() {
                            ui.separator();
                            ui.label(
                                RichText::new(cwd.display().to_string())
                                    .size(11.5)
                                    .color(fg_muted),
                            );
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let sz = tab.canvas.current_size();
                            let kib = tab.bytes_rx / 1024;
                            ui.label(
                                RichText::new(format!("{}×{}  •  {kib} KiB", sz.cols, sz.rows))
                                    .size(11.5)
                                    .color(fg_muted),
                            );
                        });
                    } else if let Some(ref err) = self.gateway_error {
                        ui.label(RichText::new(err).size(11.5).color(err_col));
                    } else {
                        ui.label(
                            RichText::new("Starting Oxidite gateway…")
                                .size(11.5)
                                .color(fg_muted),
                        );
                    }
                });
            });

        // Main Terminal Viewport
        egui::CentralPanel::default()
            .frame(Frame::new().fill(theme_sync::to_color32(self.theme.background)))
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

                let mut pending_resize = None;
                let mut host_key_decision = None;
                let mut auth_answers_submit = None;

                if let Some(tab) = self.tabs.get_mut(self.active_tab) {
                    if let Some(ref err) = tab.error_banner {
                        Frame::new()
                            .fill(theme_sync::to_color32(tokens.background_secondary))
                            .inner_margin(Margin::symmetric(10, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(err).color(err_col));
                                });
                            });
                    }

                    if let Some(ref mut prompt) = tab.prompt {
                        Frame::new()
                            .fill(theme_sync::to_color32(tokens.background_elevated))
                            .stroke(Stroke::new(1.0_f32, accent))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| match &prompt.kind {
                                PromptKind::HostKey { host, fingerprint } => {
                                    ui.label(
                                        RichText::new(format!("Trust SSH host '{host}'?")).strong(),
                                    );
                                    ui.label(
                                        RichText::new(fingerprint).monospace().color(fg_muted),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui.button("Trust").clicked() {
                                            host_key_decision = Some(true);
                                        }
                                        if ui.button("Reject").clicked() {
                                            host_key_decision = Some(false);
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
                                        auth_answers_submit = Some(prompt.answers.clone());
                                    }
                                }
                            });
                    }

                    let focused = ctx.input(|i| i.focused);
                    if let Some(new_size) =
                        tab.canvas.show(ui, &self.theme, self.font_size, focused)
                    {
                        pending_resize = tab.handle.clone().map(|h| (h, new_size));
                    }
                } else {
                    ui.centered_and_justified(|ui| {
                        ui.horizontal(|ui| {
                            ui.image((self.logo_tex.id(), Vec2::new(36.0, 36.0)));
                            ui.heading("Oxidite");
                        });
                    });
                }

                if let Some((handle, size)) = pending_resize {
                    self.rt.spawn(async move {
                        let _ = handle.resize(size).await;
                    });
                }
                if let Some(accept) = host_key_decision
                    && let Some(tab) = self.tabs.get_mut(self.active_tab)
                {
                    tab.prompt = None;
                    if let Some(ref h) = tab.handle {
                        let handle = h.clone();
                        self.rt.spawn(async move {
                            let _ = handle.host_key_decision(accept).await;
                        });
                    }
                }
                if let Some(answers) = auth_answers_submit
                    && let Some(tab) = self.tabs.get_mut(self.active_tab)
                {
                    tab.prompt = None;
                    if let Some(ref h) = tab.handle {
                        let handle = h.clone();
                        self.rt.spawn(async move {
                            let _ = handle.auth_response(answers).await;
                        });
                    }
                }
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Detach cleanly rather than killing sessions so background shells survive window close.
        let handles: Vec<SessionClientHandle> =
            self.tabs.drain(..).filter_map(|t| t.handle).collect();
        if !handles.is_empty() {
            self.rt.block_on(async {
                for h in handles {
                    let _ = h.detach().await;
                }
            });
        }
    }
}
