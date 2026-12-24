//! Unified Settings modal/view absorbing Gateway control, Devices & QR pairing,
//! private Tailscale phone access, Cluster Nodes, Diagnostics, Appearance, and Shortcuts.

use crate::gateway;
use crate::host_control::{
    self, DiagnosticsReport, EnablePhoneAccessResult, FixActionResult, PhoneAccessStatus,
    PrerequisitesReport, StartupTaskState,
};
use crate::qr::{self, QrMatrix};
use crate::theme_sync::{self, DesktopPrefs, to_color32};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke,
    TextEdit, TextureHandle, Vec2,
};
use oxidite_client::{
    DeviceRecord, GrantLifecycleState, GrantRecord, NodeRecord, OverviewRecord, RestClient,
};
use oxidite_theme::{Theme, ThemeTokens};
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Gateway,
    Devices,
    PhoneAccess,
    Nodes,
    Diagnostics,
    Appearance,
    Shortcuts,
}

impl SettingsSection {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Gateway => "Gateway & Overview",
            Self::Devices => "Devices & Pairing",
            Self::PhoneAccess => "Phone Access (Tailscale)",
            Self::Nodes => "Cluster Nodes",
            Self::Diagnostics => "Diagnostics",
            Self::Appearance => "Appearance & Terminal",
            Self::Shortcuts => "Shortcuts",
        }
    }
}

pub enum SettingsBgEvent {
    OverviewLoaded {
        healthy: bool,
        overview: Option<OverviewRecord>,
        devices: Result<Vec<DeviceRecord>, String>,
        nodes: Result<Vec<NodeRecord>, String>,
        startup: StartupTaskState,
        phone: PhoneAccessStatus,
        prereqs: PrerequisitesReport,
    },
    GatewayToggled(FixActionResult),
    StartupToggled(StartupTaskState),
    DiagnosticsReady(DiagnosticsReport),
    FixFinished(FixActionResult),
    PhoneEnabled(EnablePhoneAccessResult),
    PrereqsInstalled(FixActionResult),
    LatencyMeasured(Result<u64, String>),
    QrIssued {
        pair_url: String,
        res: Result<GrantRecord, String>,
    },
    QrStatusPolled {
        grant_id: String,
        status: Result<GrantLifecycleState, String>,
        device_label: Option<String>,
    },
    DeviceActionFinished(Result<String, String>),
}

pub struct LiveQrState {
    pub grant_id: String,
    pub pair_url: String,
    pub matrix: Option<QrMatrix>,
    pub expires_at: Instant,
    pub last_polled: Instant,
    pub consumed_by: Option<String>,
    pub disabled: bool,
}

pub struct SettingsViewState {
    pub open: bool,
    pub section: SettingsSection,
    pub gateway_running: bool,
    pub gateway_busy: bool,
    pub refresh_busy: bool,
    pub overview: OverviewRecord,
    pub startup: StartupTaskState,
    pub devices: Vec<DeviceRecord>,
    pub show_revoked_devices: bool,
    pub renaming_device_id: Option<String>,
    pub rename_device_buf: String,
    pub nodes: Vec<NodeRecord>,
    pub diagnostics: Option<DiagnosticsReport>,
    pub phone_status: PhoneAccessStatus,
    pub prereqs: PrerequisitesReport,
    pub live_qr: Option<LiveQrState>,
    pub status_banner: Option<(bool, String)>,
    pub action_output: Option<String>,
    pub last_latency_ms: Option<u64>,
}

impl Default for SettingsViewState {
    fn default() -> Self {
        Self {
            open: false,
            section: SettingsSection::Gateway,
            gateway_running: false,
            gateway_busy: false,
            refresh_busy: false,
            overview: OverviewRecord::default(),
            startup: StartupTaskState {
                task_name: "OxiditeGateway".into(),
                exists: false,
                enabled: false,
                raw_state: "Checking…".into(),
                error: None,
            },
            devices: Vec::new(),
            show_revoked_devices: false,
            renaming_device_id: None,
            rename_device_buf: String::new(),
            nodes: Vec::new(),
            diagnostics: None,
            phone_status: PhoneAccessStatus {
                gateway_running: false,
                tailscale_installed: false,
                tailscale_logged_in: false,
                tailscale_dns_name: None,
                tailscale_serve_url: None,
                funnel_active: false,
                ready: false,
                dns_admin_url: "https://login.tailscale.com/admin/dns".into(),
            },
            prereqs: PrerequisitesReport { items: Vec::new() },
            live_qr: None,
            status_banner: None,
            action_output: None,
            last_latency_ms: None,
        }
    }
}

impl SettingsViewState {
    pub fn open_section(
        &mut self,
        section: SettingsSection,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
        ctx: &egui::Context,
    ) {
        self.open = true;
        self.section = section;
        self.refresh_all(rt, rest, tx, ctx);
    }

    pub fn refresh_all(
        &mut self,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
        ctx: &egui::Context,
    ) {
        if self.refresh_busy {
            return;
        }
        self.refresh_busy = true;
        let include_revoked = self.show_revoked_devices;
        let rest_owned = rest.cloned();
        let tx_async = tx.clone();
        let ctx_async = ctx.clone();
        rt.spawn(async move {
            let (healthy, overview, devices, nodes) = if let Some(r) = rest_owned {
                let h = r.health().await.is_ok();
                if h {
                    let ov = r.overview().await.ok();
                    let dv = r
                        .list_devices(include_revoked)
                        .await
                        .map_err(|e| e.to_string());
                    let nd = r.list_nodes().await.map_err(|e| e.to_string());
                    (true, ov, dv, nd)
                } else {
                    (
                        false,
                        None,
                        Err("Gateway offline".into()),
                        Err("Gateway offline".into()),
                    )
                }
            } else {
                (
                    false,
                    None,
                    Err("Gateway not connected".into()),
                    Err("Gateway not connected".into()),
                )
            };

            let (startup, phone, prereqs) = tokio::task::spawn_blocking(|| {
                (
                    host_control::query_startup_task_blocking(),
                    host_control::inspect_phone_access_status(),
                    host_control::check_prerequisites_blocking(),
                )
            })
            .await
            .expect("blocking host query panicked");

            let _ = tx_async.send(SettingsBgEvent::OverviewLoaded {
                healthy,
                overview,
                devices,
                nodes,
                startup,
                phone,
                prereqs,
            });
            ctx_async.request_repaint();
        });
    }

    pub fn issue_qr(
        &mut self,
        prefer_tailscale: bool,
        rt: &Runtime,
        rest: &RestClient,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
        ctx: &egui::Context,
    ) {
        let base_url =
            if prefer_tailscale && let Some(ref ts) = self.phone_status.tailscale_serve_url {
                ts.trim_end_matches('/').to_string()
            } else if let Some(ref ts) = self.phone_status.tailscale_serve_url {
                ts.trim_end_matches('/').to_string()
            } else {
                gateway::gateway_base_url()
                    .to_string()
                    .trim_end_matches('/')
                    .to_string()
            };

        let r_c = rest.clone();
        let tx_c = tx.clone();
        let ctx_c = ctx.clone();
        rt.spawn(async move {
            let res = r_c.create_grant().await.map_err(|e| e.to_string());
            let pair_url = match &res {
                Ok(g) => format!("{base_url}/#pair={}", g.grant),
                Err(_) => base_url,
            };
            let _ = tx_c.send(SettingsBgEvent::QrIssued { pair_url, res });
            ctx_c.request_repaint();
        });
    }

    pub fn poll_qr_if_needed(
        &mut self,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
        ctx: &egui::Context,
    ) {
        let Some(ref mut qr) = self.live_qr else {
            return;
        };
        if qr.disabled {
            return;
        }
        if Instant::now() >= qr.expires_at {
            qr.disabled = true;
            return;
        }
        if qr.last_polled.elapsed() < Duration::from_secs(2) {
            return;
        }
        qr.last_polled = Instant::now();

        let Some(r) = rest.cloned() else {
            return;
        };
        let gid = qr.grant_id.clone();
        let tx_c = tx.clone();
        let ctx_c = ctx.clone();
        rt.spawn(async move {
            let out = r.grant_status(&gid).await;
            let _ = tx_c.send(SettingsBgEvent::QrStatusPolled {
                grant_id: gid,
                status: out
                    .as_ref()
                    .map(|s| s.status.clone())
                    .map_err(|e| e.to_string()),
                device_label: out.ok().and_then(|s| s.device_label),
            });
            ctx_c.request_repaint();
        });
    }

    pub fn apply_event(
        &mut self,
        ev: SettingsBgEvent,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
        ctx: &egui::Context,
    ) -> bool {
        let mut gateway_restarted = false;
        match ev {
            SettingsBgEvent::OverviewLoaded {
                healthy,
                overview,
                devices,
                nodes,
                startup,
                phone,
                prereqs,
            } => {
                self.refresh_busy = false;
                self.gateway_running = healthy;
                if let Some(ov) = overview {
                    self.overview = ov;
                }
                if let Ok(d) = devices {
                    self.devices = d;
                }
                if let Ok(n) = nodes {
                    self.nodes = n;
                }
                self.startup = startup;
                self.phone_status = phone;
                self.prereqs = prereqs;
            }
            SettingsBgEvent::GatewayToggled(res) => {
                self.gateway_busy = false;
                self.status_banner = Some((res.ok, res.message));
                if !res.output.is_empty() {
                    self.action_output = Some(res.output);
                }
                if res.ok {
                    gateway_restarted = true;
                }
                self.refresh_all(rt, rest, tx, ctx);
            }
            SettingsBgEvent::StartupToggled(st) => {
                if let Some(ref e) = st.error {
                    self.status_banner = Some((false, e.clone()));
                }
                self.startup = st;
            }
            SettingsBgEvent::DiagnosticsReady(rep) => {
                self.gateway_running = rep.gateway_running;
                self.diagnostics = Some(rep);
            }
            SettingsBgEvent::FixFinished(res) => {
                self.gateway_busy = false;
                self.status_banner = Some((res.ok, res.message));
                if !res.output.is_empty() {
                    self.action_output = Some(res.output);
                }
                let tx_c = tx.clone();
                let ctx_c = ctx.clone();
                rt.spawn(async move {
                    let rep = tokio::task::spawn_blocking(host_control::run_diagnostics_blocking)
                        .await
                        .expect("diagnostics panicked");
                    let _ = tx_c.send(SettingsBgEvent::DiagnosticsReady(rep));
                    ctx_c.request_repaint();
                });
                self.refresh_all(rt, rest, tx, ctx);
            }
            SettingsBgEvent::PhoneEnabled(res) => {
                self.gateway_busy = false;
                self.status_banner = Some((res.ok, res.message));
                if !res.output.is_empty() {
                    self.action_output = Some(res.output);
                }
                self.phone_status = res.status;
                if res.ok
                    && let Some(r) = rest
                {
                    self.issue_qr(true, rt, r, tx, ctx);
                }
                self.refresh_all(rt, rest, tx, ctx);
            }
            SettingsBgEvent::PrereqsInstalled(res) => {
                self.gateway_busy = false;
                self.status_banner = Some((res.ok, res.message));
                if !res.output.is_empty() {
                    self.action_output = Some(res.output);
                }
                self.refresh_all(rt, rest, tx, ctx);
            }
            SettingsBgEvent::LatencyMeasured(res) => match res {
                Ok(ms) => {
                    self.last_latency_ms = Some(ms);
                    self.status_banner = Some((true, format!("Gateway latency: {ms} ms")));
                }
                Err(e) => {
                    self.last_latency_ms = None;
                    self.status_banner = Some((false, format!("Latency probe failed: {e}")));
                }
            },
            SettingsBgEvent::QrIssued { pair_url, res } => match res {
                Ok(g) => {
                    let matrix = qr::encode_qr(&pair_url).ok();
                    self.live_qr = Some(LiveQrState {
                        grant_id: g.grant_id,
                        pair_url,
                        matrix,
                        expires_at: Instant::now()
                            + Duration::from_secs(g.expires_in_secs.min(600)),
                        last_polled: Instant::now(),
                        consumed_by: None,
                        disabled: false,
                    });
                }
                Err(e) => {
                    self.status_banner = Some((false, format!("Failed to create QR code: {e}")));
                }
            },
            SettingsBgEvent::QrStatusPolled {
                grant_id,
                status,
                device_label,
            } => {
                if let Some(ref mut q) = self.live_qr
                    && q.grant_id == grant_id
                    && let Ok(st) = status
                {
                    match st {
                        GrantLifecycleState::Consumed => {
                            q.disabled = true;
                            q.consumed_by = device_label.or_else(|| Some("paired device".into()));
                            self.refresh_all(rt, rest, tx, ctx);
                        }
                        GrantLifecycleState::Expired | GrantLifecycleState::Revoked => {
                            q.disabled = true;
                        }
                        GrantLifecycleState::Pending => {}
                    }
                }
            }
            SettingsBgEvent::DeviceActionFinished(res) => {
                match res {
                    Ok(msg) => self.status_banner = Some((true, msg)),
                    Err(e) => self.status_banner = Some((false, e)),
                }
                self.refresh_all(rt, rest, tx, ctx);
            }
        }
        gateway_restarted
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        tokens: &ThemeTokens,
        logo: &TextureHandle,
        prefs: &mut DesktopPrefs,
        rt: &Runtime,
        rest: Option<&RestClient>,
        base_url: &str,
        token: &str,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) -> Option<String> {
        if !self.open {
            return None;
        }
        self.poll_qr_if_needed(rt, rest, tx, ctx);

        let mut new_theme_selected = None;
        let bg = to_color32(tokens.background_primary);
        let side_bg = to_color32(tokens.background_secondary);
        let card_bg = to_color32(tokens.background_elevated);
        let border = to_color32(tokens.border_default);
        let accent = to_color32(tokens.accent_primary);
        let fg = to_color32(tokens.foreground_primary);
        let fg_muted = to_color32(tokens.foreground_secondary);
        let ok_col = to_color32(tokens.success);
        let warn_col = to_color32(tokens.warning);
        let err_col = to_color32(tokens.error);

        let mut open_flag = self.open;
        egui::Window::new("Oxidite Settings")
            .open(&mut open_flag)
            .collapsible(false)
            .resizable(true)
            .default_size([860.0, 620.0])
            .min_size([640.0, 460.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                Frame::window(&ctx.style())
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Left Settings Sidebar
                    Frame::new()
                        .fill(side_bg)
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.set_min_width(195.0);
                            ui.set_max_width(195.0);
                            ui.set_min_height(560.0);

                            ui.horizontal(|ui| {
                                ui.image((logo.id(), Vec2::new(22.0, 22.0)));
                                ui.label(RichText::new("Oxidite").strong().size(15.0).color(fg));
                            });
                            ui.add_space(10.0);
                            ui.separator();
                            ui.add_space(6.0);

                            for sec in [
                                SettingsSection::Gateway,
                                SettingsSection::Devices,
                                SettingsSection::PhoneAccess,
                                SettingsSection::Nodes,
                                SettingsSection::Diagnostics,
                                SettingsSection::Appearance,
                                SettingsSection::Shortcuts,
                            ] {
                                let active = self.section == sec;
                                if ui.selectable_label(active, sec.title()).clicked() {
                                    self.section = sec;
                                    if sec == SettingsSection::Diagnostics
                                        && self.diagnostics.is_none()
                                    {
                                        let tx_c = tx.clone();
                                        let ctx_c = ctx.clone();
                                        rt.spawn(async move {
                                            let rep = tokio::task::spawn_blocking(
                                                host_control::run_diagnostics_blocking,
                                            )
                                            .await
                                            .expect("diagnostics panicked");
                                            let _ =
                                                tx_c.send(SettingsBgEvent::DiagnosticsReady(rep));
                                            ctx_c.request_repaint();
                                        });
                                    }
                                }
                            }
                        });

                    ui.separator();

                    // Main Settings Content
                    ScrollArea::vertical()
                        .id_salt("oxidite-settings-body")
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width() - 12.0);
                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.heading(self.section.title());
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add_enabled(
                                            !self.refresh_busy,
                                            egui::Button::new("Refresh"),
                                        )
                                        .clicked()
                                    {
                                        self.refresh_all(rt, rest, tx, ctx);
                                    }
                                });
                            });
                            ui.separator();

                            if let Some((ok, ref msg)) = self.status_banner {
                                Frame::new()
                                    .fill(card_bg)
                                    .stroke(Stroke::new(1.0_f32, if ok { ok_col } else { err_col }))
                                    .corner_radius(CornerRadius::same(5))
                                    .inner_margin(Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(msg).color(if ok {
                                            ok_col
                                        } else {
                                            err_col
                                        }));
                                    });
                                ui.add_space(6.0);
                            }

                            match self.section {
                                SettingsSection::Gateway => {
                                    self.show_gateway_section(
                                        ui, ctx, tokens, card_bg, border, ok_col, err_col, fg,
                                        fg_muted, rt, rest, base_url, token, tx,
                                    );
                                }
                                SettingsSection::Devices => {
                                    self.show_devices_section(
                                        ui, ctx, card_bg, border, ok_col, err_col, accent, fg,
                                        fg_muted, rt, rest, tx,
                                    );
                                }
                                SettingsSection::PhoneAccess => {
                                    self.show_phone_section(
                                        ui, ctx, card_bg, border, ok_col, warn_col, fg_muted, rt,
                                        rest, base_url, token, tx,
                                    );
                                }
                                SettingsSection::Nodes => {
                                    self.show_nodes_section(
                                        ui, card_bg, border, ok_col, err_col, fg_muted,
                                    );
                                }
                                SettingsSection::Diagnostics => {
                                    self.show_diagnostics_section(
                                        ui, ctx, card_bg, border, ok_col, warn_col, err_col,
                                        fg_muted, rt, base_url, token, tx,
                                    );
                                }
                                SettingsSection::Appearance => {
                                    new_theme_selected = self.show_appearance_section(
                                        ui, prefs, card_bg, border, accent, fg, fg_muted, rt, rest,
                                    );
                                }
                                SettingsSection::Shortcuts => {
                                    show_shortcuts_section(ui, card_bg, border, accent, fg_muted);
                                }
                            }
                            ui.add_space(16.0);
                        });
                });
            });

        self.open = open_flag;
        if !self.open {
            self.live_qr = None;
        }
        new_theme_selected
    }

    #[allow(clippy::too_many_arguments)]
    fn show_gateway_section(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        tokens: &ThemeTokens,
        card_bg: Color32,
        border: Color32,
        ok_col: Color32,
        err_col: Color32,
        fg: Color32,
        fg_muted: Color32,
        rt: &Runtime,
        rest: Option<&RestClient>,
        base_url: &str,
        token: &str,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        Frame::new()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Local Gateway").strong());
                        let label = if self.gateway_running {
                            "Running on loopback"
                        } else {
                            "Stopped"
                        };
                        ui.label(
                            RichText::new(label)
                                .size(12.0)
                                .color(if self.gateway_running {
                                    ok_col
                                } else {
                                    err_col
                                }),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_text = if self.gateway_busy {
                            "Working…"
                        } else if self.gateway_running {
                            "Stop Gateway"
                        } else {
                            "Start Gateway"
                        };
                        if ui
                            .add_enabled(!self.gateway_busy, egui::Button::new(btn_text))
                            .clicked()
                        {
                            self.gateway_busy = true;
                            let start = !self.gateway_running;
                            let base_c = base_url.to_string();
                            let tok_c = token.to_string();
                            let tx_c = tx.clone();
                            let ctx_c = ctx.clone();
                            let handle = rt.handle().clone();
                            rt.spawn(async move {
                                let res = tokio::task::spawn_blocking(move || {
                                    if start {
                                        host_control::start_gateway_blocking()
                                    } else {
                                        host_control::stop_gateway_blocking(
                                            &handle, &base_c, &tok_c,
                                        )
                                    }
                                })
                                .await
                                .expect("gateway toggle panicked");
                                let _ = tx_c.send(SettingsBgEvent::GatewayToggled(res));
                                ctx_c.request_repaint();
                            });
                        }
                    });
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("URL: {base_url}"))
                            .monospace()
                            .size(12.0)
                            .color(fg_muted),
                    );
                    if ui.small_button("Copy URL").clicked() {
                        ctx.copy_text(base_url.to_string());
                        self.status_banner = Some((true, "Copied gateway URL.".into()));
                    }
                    if let Some(r) = rest
                        && ui.small_button("Ping").clicked()
                    {
                        let r_c = r.clone();
                        let tx_c = tx.clone();
                        let ctx_c = ctx.clone();
                        rt.spawn(async move {
                            let started = Instant::now();
                            let out = r_c
                                .health()
                                .await
                                .map(|()| started.elapsed().as_millis() as u64)
                                .map_err(|e| e.to_string());
                            let _ = tx_c.send(SettingsBgEvent::LatencyMeasured(out));
                            ctx_c.request_repaint();
                        });
                    }
                    if let Some(ms) = self.last_latency_ms {
                        ui.label(RichText::new(format!("{ms} ms")).size(12.0).color(ok_col));
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Start on System Login").strong());
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                self.startup.task_name, self.startup.raw_state
                            ))
                            .size(12.0)
                            .color(fg_muted),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let next_enabled = !self.startup.enabled;
                        let exists = self.startup.exists;
                        let label = if !exists {
                            "Enable Startup"
                        } else if self.startup.enabled {
                            "Disable"
                        } else {
                            "Enable"
                        };
                        if ui.button(label).clicked() {
                            let tx_c = tx.clone();
                            let ctx_c = ctx.clone();
                            rt.spawn(async move {
                                let st = tokio::task::spawn_blocking(move || {
                                    if !exists {
                                        host_control::register_startup_task_blocking()
                                    } else {
                                        host_control::set_startup_task_enabled_blocking(
                                            next_enabled,
                                        )
                                    }
                                })
                                .await
                                .expect("startup toggle panicked");
                                let _ = tx_c.send(SettingsBgEvent::StartupToggled(st));
                                ctx_c.request_repaint();
                            });
                        }
                    });
                });
            });

        ui.add_space(10.0);
        ui.columns(3, |cols| {
            let cards = [
                (
                    "Sessions",
                    self.overview.sessions.total.to_string(),
                    format!(
                        "{} running · {} detached",
                        self.overview.sessions.running, self.overview.sessions.detached
                    ),
                ),
                (
                    "Paired Devices",
                    self.overview.devices.total.to_string(),
                    format!(
                        "{} connected · {} revoked",
                        self.overview.devices.connected, self.overview.devices.revoked
                    ),
                ),
                (
                    "Cluster Nodes",
                    self.overview.nodes.total.to_string(),
                    format!("{} healthy", self.overview.nodes.healthy),
                ),
            ];
            for (idx, (title, value, sub)) in cards.into_iter().enumerate() {
                Frame::new()
                    .fill(card_bg)
                    .stroke(Stroke::new(1.0_f32, to_color32(tokens.border_subtle)))
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::same(12))
                    .show(&mut cols[idx], |ui| {
                        ui.label(RichText::new(title).size(12.0).color(fg_muted));
                        ui.label(RichText::new(value).strong().size(24.0).color(fg));
                        ui.label(RichText::new(sub).size(11.5).color(fg_muted));
                    });
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn show_devices_section(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        card_bg: Color32,
        border: Color32,
        ok_col: Color32,
        err_col: Color32,
        accent: Color32,
        fg: Color32,
        fg_muted: Color32,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        ui.horizontal(|ui| {
            if let Some(r) = rest
                && ui.button("+ Pair New Device (QR)").clicked()
            {
                self.issue_qr(false, rt, r, tx, ctx);
            }
            if ui
                .checkbox(&mut self.show_revoked_devices, "Show revoked")
                .changed()
            {
                self.refresh_all(rt, rest, tx, ctx);
            }
        });

        if let Some(qr_state) = self.live_qr.take() {
            let mut keep_qr = true;
            let mut issue_fresh = false;
            Frame::new()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, accent))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            if let Some(ref who) = qr_state.consumed_by {
                                ui.label(
                                    RichText::new(format!(
                                        "Connected: {who} — single-use QR disabled."
                                    ))
                                    .strong()
                                    .color(ok_col),
                                );
                            } else if qr_state.disabled {
                                ui.label(
                                    RichText::new("Pairing QR expired or revoked.").color(err_col),
                                );
                            } else {
                                let rem = qr_state
                                    .expires_at
                                    .saturating_duration_since(Instant::now())
                                    .as_secs();
                                ui.label(
                                    RichText::new(format!(
                                        "Single-use pairing QR (expires in {}m {:02}s)",
                                        rem / 60,
                                        rem % 60
                                    ))
                                    .strong(),
                                );
                                if let Some(ref matrix) = qr_state.matrix {
                                    qr::paint_qr_code(ui, matrix, 180.0);
                                }
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                if !qr_state.disabled && ui.button("Copy Pairing Link").clicked() {
                                    ctx.copy_text(qr_state.pair_url.clone());
                                    self.status_banner =
                                        Some((true, "Copied pairing link.".into()));
                                }
                                if ui.button("New QR Code").clicked() {
                                    issue_fresh = true;
                                }
                                if ui.button("Close QR").clicked() {
                                    keep_qr = false;
                                    if !qr_state.disabled
                                        && let Some(r) = rest
                                    {
                                        let r_c = r.clone();
                                        let gid = qr_state.grant_id.clone();
                                        rt.spawn(async move {
                                            let _ = r_c.revoke_grant(&gid).await;
                                        });
                                    }
                                }
                            });
                        });
                    });
                });
            if keep_qr {
                self.live_qr = Some(qr_state);
            }
            if issue_fresh && let Some(r) = rest {
                self.issue_qr(false, rt, r, tx, ctx);
            }
            ui.add_space(8.0);
        }

        if self.devices.is_empty() {
            ui.label(RichText::new("No paired devices yet.").color(fg_muted));
            return;
        }

        let Some(r) = rest else {
            return;
        };

        for dev in &self.devices {
            Frame::new()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let status_text = if dev.revoked {
                            ("Revoked", err_col)
                        } else if dev.connected == Some(true) {
                            ("Online", ok_col)
                        } else {
                            ("Paired", fg_muted)
                        };
                        ui.label(RichText::new(status_text.0).size(11.5).color(status_text.1));
                        ui.separator();

                        if self.renaming_device_id.as_deref() == Some(dev.device_id.as_str()) {
                            ui.add(
                                TextEdit::singleline(&mut self.rename_device_buf)
                                    .desired_width(160.0),
                            );
                            if ui.small_button("Save").clicked() {
                                let label = self.rename_device_buf.trim().to_string();
                                let id = dev.device_id.clone();
                                self.renaming_device_id = None;
                                if !label.is_empty() {
                                    let r_c = r.clone();
                                    let tx_c = tx.clone();
                                    let ctx_c = ctx.clone();
                                    rt.spawn(async move {
                                        let res = r_c
                                            .rename_device(&id, &label)
                                            .await
                                            .map(|()| "Device renamed.".to_string())
                                            .map_err(|e| e.to_string());
                                        let _ =
                                            tx_c.send(SettingsBgEvent::DeviceActionFinished(res));
                                        ctx_c.request_repaint();
                                    });
                                }
                            }
                            if ui.small_button("Cancel").clicked() {
                                self.renaming_device_id = None;
                            }
                        } else {
                            ui.label(RichText::new(&dev.label).strong().color(fg));
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !dev.revoked && ui.small_button("Revoke").clicked() {
                                let id = dev.device_id.clone();
                                let r_c = r.clone();
                                let tx_c = tx.clone();
                                let ctx_c = ctx.clone();
                                rt.spawn(async move {
                                    let res = r_c
                                        .revoke_device(&id)
                                        .await
                                        .map(|()| "Device revoked.".to_string())
                                        .map_err(|e| e.to_string());
                                    let _ = tx_c.send(SettingsBgEvent::DeviceActionFinished(res));
                                    ctx_c.request_repaint();
                                });
                            }
                            if !dev.revoked
                                && self.renaming_device_id.as_deref()
                                    != Some(dev.device_id.as_str())
                                && ui.small_button("Rename").clicked()
                            {
                                self.renaming_device_id = Some(dev.device_id.clone());
                                self.rename_device_buf = dev.label.clone();
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_phone_section(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        card_bg: Color32,
        border: Color32,
        ok_col: Color32,
        warn_col: Color32,
        fg_muted: Color32,
        rt: &Runtime,
        rest: Option<&RestClient>,
        base_url: &str,
        token: &str,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        Frame::new()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                let st = self.phone_status.clone();
                ui.label(
                    RichText::new(
                        "Private tailnet-only HTTPS access (Tailscale Funnel is blocked).",
                    )
                    .size(12.5)
                    .color(fg_muted),
                );
                ui.add_space(8.0);
                for (name, ok) in [
                    ("Tailscale installed", st.tailscale_installed),
                    ("Tailscale signed in", st.tailscale_logged_in),
                    (
                        "Tailscale Serve HTTPS active",
                        st.tailscale_serve_url.is_some() && !st.funnel_active,
                    ),
                    ("Oxidite Gateway running", st.gateway_running),
                ] {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if ok { "[OK]" } else { "[..]" })
                                .monospace()
                                .color(if ok { ok_col } else { warn_col }),
                        );
                        ui.label(name);
                    });
                }
                if let Some(ref url) = st.tailscale_serve_url {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(url).monospace().color(ok_col));
                        if ui.small_button("Copy").clicked() {
                            ctx.copy_text(url.clone());
                            self.status_banner = Some((true, "Copied Tailscale HTTPS URL.".into()));
                        }
                    });
                }

                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.gateway_busy,
                            egui::Button::new("Enable Private Phone Access"),
                        )
                        .clicked()
                    {
                        self.gateway_busy = true;
                        let base_c = base_url.to_string();
                        let tok_c = token.to_string();
                        let tx_c = tx.clone();
                        let ctx_c = ctx.clone();
                        let handle = rt.handle().clone();
                        rt.spawn(async move {
                            let res = tokio::task::spawn_blocking(move || {
                                host_control::enable_phone_access_blocking(&handle, &base_c, &tok_c)
                            })
                            .await
                            .expect("enable phone access panicked");
                            let _ = tx_c.send(SettingsBgEvent::PhoneEnabled(res));
                            ctx_c.request_repaint();
                        });
                    }
                    if st.ready
                        && let Some(r) = rest
                        && ui.button("Show Phone QR").clicked()
                    {
                        self.section = SettingsSection::Devices;
                        self.issue_qr(true, rt, r, tx, ctx);
                    }
                    if ui.button("Tailscale DNS Console").clicked() {
                        let _ = host_control::open_url_in_default_browser(&st.dns_admin_url);
                    }
                });
            });

        ui.add_space(8.0);
        if !self.prereqs.items.is_empty() {
            Frame::new()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.label(RichText::new("Prerequisites").strong());
                    for item in &self.prereqs.items {
                        ui.horizontal(|ui| {
                            ui.label(&item.name);
                            ui.label(
                                RichText::new(if item.installed {
                                    item.version.as_deref().unwrap_or("Installed")
                                } else {
                                    "Missing"
                                })
                                .color(if item.installed {
                                    ok_col
                                } else {
                                    warn_col
                                }),
                            );
                        });
                        if !item.installed {
                            ui.label(
                                RichText::new(&item.install_command)
                                    .monospace()
                                    .size(11.5)
                                    .color(fg_muted),
                            );
                            if let Some(ref m) = item.install_method
                                && ui
                                    .add_enabled(
                                        !self.gateway_busy,
                                        egui::Button::new(format!("Install via {m}")),
                                    )
                                    .clicked()
                            {
                                self.gateway_busy = true;
                                let id = item.id.clone();
                                let tx_c = tx.clone();
                                let ctx_c = ctx.clone();
                                rt.spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        host_control::install_prerequisites_blocking(&[id])
                                    })
                                    .await
                                    .expect("install prereq panicked");
                                    let _ = tx_c.send(SettingsBgEvent::PrereqsInstalled(res));
                                    ctx_c.request_repaint();
                                });
                            }
                        }
                    }
                });
        }
    }

    fn show_nodes_section(
        &self,
        ui: &mut egui::Ui,
        card_bg: Color32,
        border: Color32,
        ok_col: Color32,
        err_col: Color32,
        fg_muted: Color32,
    ) {
        if self.nodes.is_empty() {
            ui.label(RichText::new("No cluster nodes reported.").color(fg_muted));
            return;
        }
        for node in &self.nodes {
            Frame::new()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(if node.healthy {
                                "Healthy"
                            } else {
                                "Unreachable"
                            })
                            .color(if node.healthy {
                                ok_col
                            } else {
                                err_col
                            }),
                        );
                        ui.separator();
                        ui.label(RichText::new(&node.node_id).strong());
                        if node.is_self {
                            ui.label(RichText::new("(this node)").size(11.5).color(fg_muted));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(
                                RichText::new(&node.peer_url)
                                    .monospace()
                                    .size(11.5)
                                    .color(fg_muted),
                            );
                        });
                    });
                });
            ui.add_space(4.0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_diagnostics_section(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        card_bg: Color32,
        border: Color32,
        ok_col: Color32,
        warn_col: Color32,
        err_col: Color32,
        fg_muted: Color32,
        rt: &Runtime,
        base_url: &str,
        token: &str,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        if ui.button("Re-run Diagnostics").clicked() {
            let tx_c = tx.clone();
            let ctx_c = ctx.clone();
            rt.spawn(async move {
                let rep = tokio::task::spawn_blocking(host_control::run_diagnostics_blocking)
                    .await
                    .expect("diagnostics panicked");
                let _ = tx_c.send(SettingsBgEvent::DiagnosticsReady(rep));
                ctx_c.request_repaint();
            });
        }
        ui.add_space(6.0);

        let Some(ref rep) = self.diagnostics else {
            ui.label(RichText::new("Running checks…").color(fg_muted));
            return;
        };
        for c in &rep.checks {
            let col = match c.status.as_str() {
                "ok" => ok_col,
                "warn" => warn_col,
                _ => err_col,
            };
            Frame::new()
                .fill(card_bg)
                .stroke(Stroke::new(1.0_f32, border))
                .corner_radius(CornerRadius::same(5))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&c.title).strong());
                                ui.label(RichText::new(&c.summary).color(col));
                            });
                            ui.label(RichText::new(&c.detail).size(11.5).color(fg_muted));
                        });
                        if let (Some(fix_id), Some(fix_label)) = (&c.fix_id, &c.fix_label) {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add_enabled(!self.gateway_busy, egui::Button::new(fix_label))
                                    .clicked()
                                {
                                    self.gateway_busy = true;
                                    let id_c = fix_id.clone();
                                    let base_c = base_url.to_string();
                                    let tok_c = token.to_string();
                                    let tx_c = tx.clone();
                                    let ctx_c = ctx.clone();
                                    let handle = rt.handle().clone();
                                    rt.spawn(async move {
                                        let res = tokio::task::spawn_blocking(move || {
                                            host_control::fix_diagnostic_issue_blocking(
                                                &id_c, &handle, &base_c, &tok_c,
                                            )
                                        })
                                        .await
                                        .expect("fix panicked");
                                        let _ = tx_c.send(SettingsBgEvent::FixFinished(res));
                                        ctx_c.request_repaint();
                                    });
                                }
                            });
                        }
                    });
                });
            ui.add_space(4.0);
        }

        if let Some(ref out) = self.action_output {
            ui.add_space(6.0);
            ui.label(RichText::new(out).monospace().size(11.0).color(fg_muted));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_appearance_section(
        &mut self,
        ui: &mut egui::Ui,
        prefs: &mut DesktopPrefs,
        card_bg: Color32,
        border: Color32,
        accent: Color32,
        fg: Color32,
        fg_muted: Color32,
        rt: &Runtime,
        rest: Option<&RestClient>,
    ) -> Option<String> {
        let mut selected_theme = None;
        let mut changed = false;

        ui.label(RichText::new("Theme Presets").strong());
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            for &preset_name in Theme::builtin_presets() {
                let Some(t) = Theme::preset_by_name(preset_name) else {
                    continue;
                };
                let is_sel = prefs.theme_name == preset_name;
                let frame_stroke = if is_sel {
                    Stroke::new(1.5_f32, accent)
                } else {
                    Stroke::new(1.0_f32, border)
                };
                let resp = Frame::new()
                    .fill(theme_sync::to_color32(t.background))
                    .stroke(frame_stroke)
                    .corner_radius(CornerRadius::same(6))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let sw_cols = [t.foreground, t.ansi[2], t.ansi[4], t.cursor];
                            for sc in sw_cols {
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::splat(9.0), egui::Sense::hover());
                                ui.painter().circle_filled(
                                    r.center(),
                                    4.0,
                                    theme_sync::to_color32(sc),
                                );
                            }
                            ui.label(
                                RichText::new(preset_name)
                                    .size(12.0)
                                    .color(theme_sync::to_color32(t.foreground)),
                            );
                        });
                    })
                    .response
                    .interact(egui::Sense::click());
                if resp.clicked() {
                    prefs.theme_name = preset_name.to_string();
                    selected_theme = Some(preset_name.to_string());
                    changed = true;
                }
            }
        });

        ui.add_space(12.0);
        Frame::new()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::same(12))
            .show(ui, |ui| {
                ui.label(RichText::new("Terminal & Interaction").strong().color(fg));
                ui.add_space(6.0);
                changed |= ui
                    .add(
                        egui::Slider::new(&mut prefs.font_size, 10.0..=28.0).text("Font size (pt)"),
                    )
                    .changed();
                changed |= ui
                    .add(egui::Slider::new(&mut prefs.line_height, 1.0..=1.8).text("Line height"))
                    .changed();
                changed |= ui
                    .checkbox(&mut prefs.dim_inactive_panes, "Dim inactive split panes")
                    .changed();
                changed |= ui
                    .checkbox(&mut prefs.always_show_tabs, "Always show tab bar")
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut prefs.use_active_title,
                        "Show active shell title on tab",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut prefs.auto_copy_selection,
                        "Auto-copy selected terminal text",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut prefs.trim_paste_whitespace,
                        "Trim whitespace on multi-line paste",
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut prefs.ctrl_scroll_zoom,
                        "Ctrl/Cmd + Scroll zooms font size",
                    )
                    .changed();
            });

        if changed {
            prefs.save_to_disk();
            if let Some(r) = rest.cloned() {
                let dto = prefs.to_server_dto();
                rt.spawn(async move {
                    let _ = r.put_settings(&dto).await;
                });
            }
        }
        let _ = fg_muted;
        selected_theme
    }
}

fn show_shortcuts_section(
    ui: &mut egui::Ui,
    card_bg: Color32,
    border: Color32,
    accent: Color32,
    fg_muted: Color32,
) {
    let items = [
        ("Ctrl+K / Ctrl+Shift+P", "Open Command Palette"),
        ("Ctrl+Shift+T", "New Local Shell Tab"),
        ("Ctrl+Shift+W", "Close Active Pane / Tab"),
        ("Ctrl+Shift+D", "Split Pane Side-by-Side"),
        ("Ctrl+Shift+E", "Split Pane Top/Bottom"),
        ("Ctrl+Shift+Z", "Toggle Zoom Active Pane"),
        ("Ctrl+Shift+Enter", "Focus Next Split Pane"),
        ("Ctrl+Shift+B", "Toggle Workspaces Sidebar"),
        ("Ctrl+Shift+G", "Toggle Git & Files Dock"),
        ("Ctrl+Space", "Toggle Command Composer"),
        ("Ctrl+,", "Open Settings"),
        ("Ctrl+Shift+C / Ctrl+Shift+V", "Copy / Paste"),
        (
            "Ctrl++ / Ctrl+- / Ctrl+0",
            "Font Size Zoom In / Out / Reset",
        ),
        ("Shift+PgUp / Shift+PgDn", "Scrollback Half-Page Up / Down"),
    ];
    Frame::new()
        .fill(card_bg)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            egui::Grid::new("oxidite-shortcuts-grid")
                .num_columns(2)
                .spacing([24.0, 8.0])
                .show(ui, |ui| {
                    for (keys, desc) in items {
                        ui.label(RichText::new(keys).monospace().color(accent));
                        ui.label(RichText::new(desc).color(fg_muted));
                        ui.end_row();
                    }
                });
        });
}
