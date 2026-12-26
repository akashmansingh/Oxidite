//! Unified Settings modal/view absorbing Gateway control, Devices & QR pairing,
//! private Tailscale phone access, Cluster Nodes, Diagnostics, Appearance, and Shortcuts.

use crate::gateway;
use crate::host_control::{
    self, DiagnosticsReport, EnablePhoneAccessResult, FixActionResult, PhoneAccessStatus,
    PrerequisitesReport, StartupTaskState,
};
use crate::icons::{self, IconName};
use crate::qr::{self, QrMatrix};
use crate::theme_sync::{DesktopPrefs, to_color32};
use crate::web_themes::{self, ALL_PALETTES, UiPalette};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, TextureHandle, Vec2,
};
use oxidite_client::{
    DeviceRecord, GrantLifecycleState, GrantRecord, NodeRecord, OverviewRecord, RestClient,
};
use oxidite_theme::ThemeTokens;
use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Appearance,
    Terminal,
    Interaction,
    Shortcuts,
    Gateway,
    Devices,
    PhoneAccess,
    Nodes,
    Diagnostics,
}

impl SettingsSection {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal & GPU",
            Self::Interaction => "Interaction",
            Self::Shortcuts => "Actions",
            Self::Gateway => "Gateway & Overview",
            Self::Devices => "Devices & Pairing",
            Self::PhoneAccess => "Phone Access (Tailscale)",
            Self::Nodes => "Cluster Nodes",
            Self::Diagnostics => "Diagnostics",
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
        palette: &UiPalette,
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
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            self.live_qr = None;
            return None;
        }
        self.poll_qr_if_needed(rt, rest, tx, ctx);

        let mut new_theme_selected = None;
        let bg = palette.bg32();
        let main_bg = palette.bg2_32();
        let card_bg = palette.bg3_32();
        let border = palette.line32();
        let accent = palette.acc32();
        let fg = palette.fg32();
        let fg_muted = palette.mute32();
        let ok_col = palette.addbar32();
        let warn_col = palette.warn32();
        let err_col = palette.delbar32();

        let mut open_flag = self.open;
        let mut reset_clicked = false;
        let mut done_clicked = false;

        let sr = ctx.screen_rect();
        let win_w = (sr.width() - 48.0).clamp(520.0, 860.0);
        let win_h = (sr.height() - 48.0).clamp(380.0, 640.0);
        let nav_w = if win_w < 680.0 { 168.0 } else { 216.0 };

        // Dimmed backdrop matching `#settings-dlg::backdrop`.
        let backdrop_resp = egui::Area::new(egui::Id::new("oxidite-settings-backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(sr.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(sr.size(), Sense::click());
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(0, 0, 0, 170),
                );
                resp
            })
            .inner;
        let backdrop_clicked = backdrop_resp.clicked();

        egui::Window::new("Settings")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Foreground)
            .fixed_size([win_w, win_h])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(
                Frame::new()
                    .fill(main_bg)
                    .stroke(Stroke::new(1.0_f32, palette.line32()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::ZERO),
            )
            .show(ctx, |ui| {
                let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(win_w, win_h));
                let _ = ui.allocate_exact_size(Vec2::new(win_w, win_h), Sense::hover());

                let nav_rect =
                    Rect::from_min_max(outer.min, Pos2::new(outer.left() + nav_w, outer.bottom()));
                let main_rect =
                    Rect::from_min_max(Pos2::new(nav_rect.right() + 1.0, outer.top()), outer.max);

                // Paint left nav (`--bg`), divider (`--line`), and right body (`--bg2`).
                ui.painter().rect_filled(
                    nav_rect,
                    CornerRadius {
                        nw: 10,
                        sw: 10,
                        ne: 0,
                        se: 0,
                    },
                    bg,
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(nav_rect.right(), nav_rect.top()),
                        Pos2::new(nav_rect.right(), nav_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, border),
                );

                // Left Settings Sidebar (.set-nav)
                let nav_inner = nav_rect.shrink2(Vec2::new(12.0, 14.0));
                let foot_h = 84.0_f32;
                let foot_rect = Rect::from_min_max(
                    Pos2::new(nav_inner.left(), nav_inner.bottom() - foot_h),
                    nav_inner.max,
                );
                let nav_top_rect = Rect::from_min_max(
                    nav_inner.min,
                    Pos2::new(nav_inner.right(), foot_rect.top() - 8.0),
                );

                ui.scope_builder(egui::UiBuilder::new().max_rect(nav_top_rect), |ui| {
                    ui.set_clip_rect(nav_top_rect);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.image((logo.id(), Vec2::new(20.0, 20.0)));
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new("Settings")
                                    .font(crate::theme_sync::font_bold(16.0))
                                    .color(fg),
                            );
                        });
                        ui.add_space(12.0);

                        ScrollArea::vertical()
                            .id_salt("oxidite-settings-nav")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                for sec in [
                                    SettingsSection::Appearance,
                                    SettingsSection::Terminal,
                                    SettingsSection::Interaction,
                                    SettingsSection::Shortcuts,
                                ] {
                                    if settings_nav_btn(
                                        ui,
                                        palette,
                                        self.section == sec,
                                        sec.title(),
                                    ) {
                                        self.section = sec;
                                    }
                                }
                                ui.add_space(6.0);
                                ui.painter().line_segment(
                                    [
                                        Pos2::new(ui.cursor().min.x, ui.cursor().min.y),
                                        Pos2::new(
                                            ui.cursor().min.x + ui.available_width(),
                                            ui.cursor().min.y,
                                        ),
                                    ],
                                    Stroke::new(1.0_f32, border),
                                );
                                ui.add_space(8.0);
                                for sec in [
                                    SettingsSection::Gateway,
                                    SettingsSection::Devices,
                                    SettingsSection::PhoneAccess,
                                    SettingsSection::Nodes,
                                    SettingsSection::Diagnostics,
                                ] {
                                    if settings_nav_btn(
                                        ui,
                                        palette,
                                        self.section == sec,
                                        sec.title(),
                                    ) {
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
                                                let _ = tx_c
                                                    .send(SettingsBgEvent::DiagnosticsReady(rep));
                                                ctx_c.request_repaint();
                                            });
                                        }
                                    }
                                }
                            });
                    });
                });

                // Bottom-pinned footer (.set-nav-foot)
                ui.painter().line_segment(
                    [
                        Pos2::new(foot_rect.left(), foot_rect.top()),
                        Pos2::new(foot_rect.right(), foot_rect.top()),
                    ],
                    Stroke::new(1.0_f32, border),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(foot_rect), |ui| {
                    ui.vertical(|ui| {
                        ui.add_space(10.0);
                        let btn_w = foot_rect.width().max(110.0);
                        let reset_btn =
                            egui::Button::new(RichText::new("Reset defaults").size(12.5).color(fg))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0_f32, palette.mute32()))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(btn_w, 30.0));
                        if ui.add(reset_btn).clicked() {
                            reset_clicked = true;
                        }
                        ui.add_space(6.0);
                        let done_btn = egui::Button::new(
                            RichText::new("Done")
                                .font(crate::theme_sync::font_bold(13.0))
                                .color(palette.bg32()),
                        )
                        .fill(fg)
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(btn_w, 32.0));
                        if ui.add(done_btn).clicked() {
                            done_clicked = true;
                        }
                    });
                });

                // Right Main Content Header + Scrollable Body (.set-main)
                let hdr_rect = Rect::from_min_max(
                    main_rect.min,
                    Pos2::new(main_rect.right(), main_rect.top() + 54.0),
                );
                let body_rect = Rect::from_min_max(
                    Pos2::new(main_rect.left(), hdr_rect.bottom()),
                    main_rect.max,
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(hdr_rect.left(), hdr_rect.bottom()),
                        Pos2::new(hdr_rect.right(), hdr_rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, border),
                );

                let show_refresh = matches!(
                    self.section,
                    SettingsSection::Gateway
                        | SettingsSection::Devices
                        | SettingsSection::PhoneAccess
                        | SettingsSection::Nodes
                        | SettingsSection::Diagnostics
                );
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(hdr_rect.shrink2(Vec2::new(22.0, 0.0))),
                    |ui| {
                        ui.horizontal_centered(|ui| {
                            ui.label(
                                RichText::new(self.section.title())
                                    .font(crate::theme_sync::font_bold(20.0))
                                    .color(fg),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if icons::icon_button(
                                    ui,
                                    IconName::Close,
                                    Vec2::splat(28.0),
                                    14.0,
                                    false,
                                    palette,
                                    "Close settings (Esc)",
                                )
                                .clicked()
                                {
                                    open_flag = false;
                                }
                                if show_refresh
                                    && ui
                                        .add_enabled(
                                            !self.refresh_busy,
                                            egui::Button::new(
                                                RichText::new(if self.refresh_busy {
                                                    "Refreshing…"
                                                } else {
                                                    "Refresh"
                                                })
                                                .size(12.5),
                                            ),
                                        )
                                        .clicked()
                                {
                                    self.refresh_all(rt, rest, tx, ctx);
                                }
                            });
                        });
                    },
                );

                ui.scope_builder(egui::UiBuilder::new().max_rect(body_rect), |ui| {
                    ui.set_clip_rect(body_rect);
                    ScrollArea::vertical()
                        .id_salt("oxidite-settings-body")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let content_pad = Margin::symmetric(22, 14);
                            Frame::new().inner_margin(content_pad).show(ui, |ui| {
                                let inner_w = (body_rect.width() - 44.0).max(200.0);
                                ui.set_width(inner_w);
                                ui.set_max_width(inner_w);

                                if let Some((ok, ref msg)) = self.status_banner {
                                    Frame::new()
                                        .fill(card_bg)
                                        .stroke(Stroke::new(
                                            1.0_f32,
                                            if ok { ok_col } else { err_col },
                                        ))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::symmetric(12, 8))
                                        .show(ui, |ui| {
                                            ui.set_width((inner_w - 24.0).max(120.0));
                                            ui.label(RichText::new(msg).color(if ok {
                                                ok_col
                                            } else {
                                                err_col
                                            }));
                                        });
                                    ui.add_space(10.0);
                                }

                                match self.section {
                                    SettingsSection::Appearance => {
                                        new_theme_selected =
                                            show_appearance_cards(ui, palette, prefs, rt, rest);
                                    }
                                    SettingsSection::Terminal => {
                                        show_terminal_cards(ui, palette, prefs, rt, rest);
                                    }
                                    SettingsSection::Interaction => {
                                        show_interaction_cards(ui, palette, prefs, rt, rest);
                                    }
                                    SettingsSection::Shortcuts => {
                                        show_shortcuts_section(ui, palette);
                                    }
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
                                            ui, ctx, card_bg, border, ok_col, warn_col, fg_muted,
                                            rt, rest, base_url, token, tx,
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
                                }
                                ui.add_space(12.0);
                            });
                        });
                });
            });

        if reset_clicked {
            *prefs = DesktopPrefs::default();
            prefs.save_to_disk();
            new_theme_selected = Some(prefs.theme_name.clone());
            persist_settings(prefs, rt, rest);
        }
        self.open = open_flag && !done_clicked && !backdrop_clicked;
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
                                if !qr_state.disabled {
                                    let copy_btn = egui::Button::new(
                                        RichText::new("Copy Pairing Link")
                                            .strong()
                                            .size(12.0)
                                            .color(Color32::from_rgb(0x0b, 0x0f, 0x14)),
                                    )
                                    .fill(accent)
                                    .corner_radius(CornerRadius::same(6))
                                    .min_size(Vec2::new(132.0, 28.0));
                                    if ui.add(copy_btn).clicked() {
                                        ctx.copy_text(qr_state.pair_url.clone());
                                        self.status_banner =
                                            Some((true, "Copied pairing link.".into()));
                                    }
                                }
                                let fresh_btn = egui::Button::new(
                                    RichText::new("New QR Code").size(12.0).color(fg),
                                )
                                .fill(card_bg)
                                .stroke(Stroke::new(1.0_f32, border))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(98.0, 28.0));
                                if ui.add(fresh_btn).clicked() {
                                    issue_fresh = true;
                                }
                                let close_btn = egui::Button::new(
                                    RichText::new("Close QR").size(12.0).color(fg_muted),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::new(1.0_f32, border))
                                .corner_radius(CornerRadius::same(6))
                                .min_size(Vec2::new(78.0, 28.0));
                                if ui.add(close_btn).clicked() {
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
                        let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                        ui.painter().circle_filled(
                            dot_r.center(),
                            4.0,
                            if ok { ok_col } else { warn_col },
                        );
                        ui.label(RichText::new(name).size(12.5).color(if ok {
                            ui.visuals().text_color()
                        } else {
                            fg_muted
                        }));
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
}

fn persist_settings(prefs: &DesktopPrefs, rt: &Runtime, rest: Option<&RestClient>) {
    prefs.save_to_disk();
    if let Some(r) = rest.cloned() {
        let dto = prefs.to_server_dto();
        rt.spawn(async move {
            let _ = r.put_settings(&dto).await;
        });
    }
}

fn settings_nav_btn(ui: &mut egui::Ui, p: &UiPalette, active: bool, label: &str) -> bool {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 32.0), Sense::click());
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.bg3_32());
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(rect.left(), rect.top() + 5.0),
                Vec2::new(3.0, 22.0),
            ),
            CornerRadius::same(2),
            p.acc32(),
        );
    } else if resp.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(6), p.bg3_32());
    }
    ui.painter().text(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        if active {
            crate::theme_sync::font_bold(13.5)
        } else {
            egui::FontId::proportional(13.5)
        },
        if active { p.fg32() } else { p.mute32() },
    );
    resp.clicked()
}

fn setting_card(
    ui: &mut egui::Ui,
    p: &UiPalette,
    title: &str,
    desc: &str,
    ctrl_w: f32,
    add_control: impl FnOnce(&mut egui::Ui) -> bool,
) -> bool {
    let mut changed = false;
    let card_w = ui.available_width();
    Frame::new()
        .fill(p.bg3_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            let inner_w = (card_w - 32.0).max(160.0);
            ui.set_width(inner_w);
            let left_w = (inner_w - ctrl_w - 14.0).max(120.0);
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new(title)
                                    .font(crate::theme_sync::font_bold(13.5))
                                    .color(p.fg32()),
                            )
                            .wrap(),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(desc).size(12.0).color(p.mute32()))
                                .wrap(),
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(ctrl_w, 30.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        changed = add_control(ui);
                    },
                );
            });
        });
    ui.add_space(7.0);
    changed
}

/// On/Off pill switch matching `.set-toggle` in `web/src/style.css`.
fn pill_toggle(ui: &mut egui::Ui, p: &UiPalette, value: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let track_sz = Vec2::new(40.0, 22.0);
        let (rect, resp) = ui.allocate_exact_size(track_sz, Sense::click());
        if resp.clicked() {
            *value = !*value;
            changed = true;
        }
        let track_bg = if *value { p.acc32() } else { p.bg2_32() };
        let track_stroke = Stroke::new(1.0_f32, if *value { p.acc32() } else { p.mute32() });
        ui.painter()
            .rect_filled(rect, CornerRadius::same(11), track_bg);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(11),
            track_stroke,
            egui::StrokeKind::Inside,
        );

        let knob_x = if *value {
            rect.right() - 11.0
        } else {
            rect.left() + 11.0
        };
        let knob_col = if *value { p.on_acc32() } else { p.mute32() };
        ui.painter()
            .circle_filled(Pos2::new(knob_x, rect.center().y), 7.5, knob_col);

        ui.label(
            RichText::new(if *value { "On" } else { "Off" })
                .size(12.5)
                .color(if *value { p.fg32() } else { p.mute32() }),
        );
    });
    changed
}

fn show_appearance_cards(
    ui: &mut egui::Ui,
    p: &UiPalette,
    prefs: &mut DesktopPrefs,
    rt: &Runtime,
    rest: Option<&RestClient>,
) -> Option<String> {
    let mut selected_theme = None;
    let mut changed = false;
    let card_w = ui.available_width();

    Frame::new()
        .fill(p.bg3_32())
        .stroke(Stroke::new(1.0_f32, p.line32()))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(16, 14))
        .show(ui, |ui| {
            let inner_w = (card_w - 32.0).max(180.0);
            ui.set_width(inner_w);
            let combo_w = 190.0_f32;
            let left_w = (inner_w - combo_w - 14.0).max(120.0);

            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(left_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(left_w);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.add(
                            egui::Label::new(
                                RichText::new("Application Theme")
                                    .font(crate::theme_sync::font_bold(13.5))
                                    .color(p.fg32()),
                            )
                            .wrap(),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Choose the color palette for the interface and terminal sessions.",
                                )
                                .size(12.0)
                                .color(p.mute32()),
                            )
                            .wrap(),
                        );
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(combo_w, 30.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        let cur = web_themes::palette_by_id(&prefs.theme_name);
                        egui::ComboBox::from_id_salt("set-theme-combo")
                            .width(combo_w - 4.0)
                            .selected_text(cur.label)
                            .show_ui(ui, |ui| {
                                for pal in ALL_PALETTES {
                                    if ui
                                        .selectable_label(prefs.theme_name == pal.id, pal.label)
                                        .clicked()
                                    {
                                        prefs.theme_name = pal.id.to_string();
                                        selected_theme = Some(pal.id.to_string());
                                        changed = true;
                                    }
                                }
                            });
                    },
                );
            });
            ui.add_space(12.0);

            // Responsive swatch grid strictly bounded to `inner_w` (never overflows horizontally).
            let gap = 8.0_f32;
            let cols = if inner_w >= 540.0 {
                4usize
            } else if inner_w >= 380.0 {
                3usize
            } else {
                2usize
            };
            let swatch_w = ((inner_w - gap * (cols - 1) as f32) / cols as f32)
                .floor()
                .max(88.0);
            for chunk in ALL_PALETTES.chunks(cols) {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for pal in chunk {
                        let is_sel = prefs.theme_name == pal.id;
                        let fill = if is_sel {
                            UiPalette::mix(p.acc, p.bg2, 0.18)
                        } else {
                            p.bg2_32()
                        };
                        let stroke =
                            Stroke::new(1.0_f32, if is_sel { p.acc32() } else { p.line32() });
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::new(swatch_w, 34.0), Sense::click());
                        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(6),
                            stroke,
                            egui::StrokeKind::Inside,
                        );
                        let dot_c = Pos2::new(rect.left() + 14.0, rect.center().y);
                        ui.painter().circle_filled(dot_c, 6.5, pal.acc32());
                        ui.painter().circle_filled(
                            Pos2::new(dot_c.x + 2.5, dot_c.y + 2.5),
                            3.5,
                            pal.acc2_32(),
                        );
                        ui.painter()
                            .circle_stroke(dot_c, 6.5, Stroke::new(1.0_f32, pal.line32()));
                        let lbl_r = Rect::from_min_max(
                            Pos2::new(rect.left() + 26.0, rect.top()),
                            Pos2::new(rect.right() - 6.0, rect.bottom()),
                        );
                        ui.painter().with_clip_rect(lbl_r).text(
                            Pos2::new(lbl_r.left(), lbl_r.center().y),
                            egui::Align2::LEFT_CENTER,
                            pal.label,
                            egui::FontId::proportional(11.5),
                            if is_sel { p.fg32() } else { p.mute32() },
                        );
                        if resp.clicked() {
                            prefs.theme_name = pal.id.to_string();
                            selected_theme = Some(pal.id.to_string());
                            changed = true;
                        }
                    }
                });
                ui.add_space(6.0);
            }
        });
    ui.add_space(7.0);

    changed |= setting_card(
        ui,
        p,
        "Dim inactive panes",
        "Dim inactive split panes so the active pane stands out.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.dim_inactive_panes),
    );
    changed |= setting_card(
        ui,
        p,
        "Always show tabs",
        "When disabled, the tab strip collapses when only one session is open.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.always_show_tabs),
    );
    changed |= setting_card(
        ui,
        p,
        "Show active shell title",
        "Display the running shell or agent name as the active tab title.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.use_active_title),
    );
    changed |= setting_card(
        ui,
        p,
        "Show project banner",
        "Display the welcome banner, quick commands, and repo summary inside panes.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.show_project_banner),
    );
    changed |= setting_card(
        ui,
        p,
        "Position of newly created tabs",
        "Specifies where new tabs appear in the tab row.",
        176.0,
        |ui| {
            let mut c = false;
            egui::ComboBox::from_id_salt("set-new-tab-pos")
                .width(170.0)
                .selected_text(if prefs.new_tab_position == "afterCurrent" {
                    "After the current tab"
                } else {
                    "After the last tab"
                })
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(
                            prefs.new_tab_position == "afterLast",
                            "After the last tab",
                        )
                        .clicked()
                    {
                        prefs.new_tab_position = "afterLast".to_string();
                        c = true;
                    }
                    if ui
                        .selectable_label(
                            prefs.new_tab_position == "afterCurrent",
                            "After the current tab",
                        )
                        .clicked()
                    {
                        prefs.new_tab_position = "afterCurrent".to_string();
                        c = true;
                    }
                });
            c
        },
    );

    if changed {
        persist_settings(prefs, rt, rest);
    }
    selected_theme
}

fn show_terminal_cards(
    ui: &mut egui::Ui,
    p: &UiPalette,
    prefs: &mut DesktopPrefs,
    rt: &Runtime,
    rest: Option<&RestClient>,
) {
    let mut changed = false;
    changed |= setting_card(
        ui,
        p,
        "Font size",
        "Monospace terminal font size in points (10–28).",
        176.0,
        |ui| {
            ui.add(egui::Slider::new(&mut prefs.font_size, 10.0..=28.0).step_by(1.0))
                .changed()
        },
    );
    changed |= setting_card(
        ui,
        p,
        "Line height",
        "Line height multiplier for terminal rows (1.0–2.0).",
        176.0,
        |ui| {
            ui.add(egui::Slider::new(&mut prefs.line_height, 1.0..=2.0).step_by(0.1))
                .changed()
        },
    );
    changed |= setting_card(
        ui,
        p,
        "Cursor shape",
        "Visual shape rendered for the active terminal cursor.",
        140.0,
        |ui| {
            let mut c = false;
            egui::ComboBox::from_id_salt("set-cursor-style")
                .width(134.0)
                .selected_text(match prefs.cursor_style.as_str() {
                    "underline" => "Underline",
                    "bar" => "Bar",
                    _ => "Block",
                })
                .show_ui(ui, |ui| {
                    for (id, lbl) in [
                        ("block", "Block"),
                        ("underline", "Underline"),
                        ("bar", "Bar"),
                    ] {
                        if ui.selectable_label(prefs.cursor_style == id, lbl).clicked() {
                            prefs.cursor_style = id.to_string();
                            c = true;
                        }
                    }
                });
            c
        },
    );
    changed |= setting_card(
        ui,
        p,
        "Cursor blink",
        "Blink the terminal cursor while focused.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.cursor_blink),
    );
    if changed {
        persist_settings(prefs, rt, rest);
    }
}

fn show_interaction_cards(
    ui: &mut egui::Ui,
    p: &UiPalette,
    prefs: &mut DesktopPrefs,
    rt: &Runtime,
    rest: Option<&RestClient>,
) {
    let mut changed = false;
    changed |= setting_card(
        ui,
        p,
        "Auto-copy selection",
        "Automatically copy selected terminal text to clipboard on drag release.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.auto_copy_selection),
    );
    changed |= setting_card(
        ui,
        p,
        "Trim trailing whitespace on paste",
        "Strip trailing whitespace before sending multi-line clipboard text to shell.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.trim_paste_whitespace),
    );
    changed |= setting_card(
        ui,
        p,
        "Ctrl / Cmd + Scroll zoom",
        "Adjust terminal font size cleanly while holding Ctrl or Command.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.ctrl_scroll_zoom),
    );
    changed |= setting_card(
        ui,
        p,
        "Detect clickable URLs",
        "Highlight OSC 8 and detected links for Ctrl/Cmd + Click navigation.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.detect_urls),
    );
    if changed {
        persist_settings(prefs, rt, rest);
    }
}

fn show_shortcuts_section(ui: &mut egui::Ui, p: &UiPalette) {
    let items = [
        ("New Session (Local / SSH)", "Ctrl+Shift+T / Alt+Shift+N"),
        ("Open Shell Profile (1–9)", "Ctrl+Alt+1 .. Ctrl+Alt+9"),
        ("Split Terminal Right", "Ctrl+Shift+D / Alt+Shift+D"),
        ("Split Terminal Down", "Ctrl+Shift+E / Alt+Shift+S"),
        ("Search Scrollback", "Ctrl+Shift+F"),
        ("Command Palette", "Ctrl+K / Ctrl+Shift+P"),
        ("Toggle Workspaces Sidebar", "Ctrl+Shift+B"),
        ("Toggle Changes / Git Dock", "Ctrl+Shift+G"),
        ("Toggle Focus Mode", "Ctrl+Shift+Z / Alt+Shift+Z"),
        ("Toggle Raw Terminal / Composer", "Ctrl+Shift+L"),
        ("Copy / Paste Selection", "Ctrl+Shift+C / Ctrl+Shift+V"),
        (
            "Font Size Zoom In / Out / Reset",
            "Ctrl++ / Ctrl+- / Ctrl+0",
        ),
        ("Open Settings", "Ctrl+,"),
    ];
    let card_w = ui.available_width();
    for (desc, keys) in items {
        Frame::new()
            .fill(p.bg3_32())
            .stroke(Stroke::new(1.0_f32, p.line32()))
            .corner_radius(CornerRadius::same(7))
            .inner_margin(Margin::symmetric(14, 9))
            .show(ui, |ui| {
                ui.set_width((card_w - 28.0).max(160.0));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(desc).size(13.0).color(p.fg32()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        Frame::new()
                            .fill(p.bg2_32())
                            .stroke(Stroke::new(1.0_f32, p.line32()))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(keys).monospace().size(11.5).color(p.acc32()),
                                );
                            });
                    });
                });
            });
        ui.add_space(5.0);
    }
}
