//! Unified Settings modal/view absorbing Gateway control, paired devices,
//! Tailscale Serve, Cluster Nodes, Diagnostics, Appearance, and Shortcuts.

use crate::default_terminal;
use crate::host_control::{
    self, DiagnosticsReport, EnablePhoneAccessResult, FixActionResult, PhoneAccessStatus,
    PrerequisitesReport, StartupTaskState,
};
use crate::hotkey::{HOTKEYS, QUAKE_EDGES};
use crate::i18n::{self, tr};
use crate::icons::{self, IconAtlas, IconName};
use crate::keybinding_editor::{self, Recorder};
use crate::rich_copy;
use crate::settings_ui::{dropdown, heading, menu_row_indented, pill_toggle, setting_card};
use crate::startup;
use crate::theme_picker::{self, ThemePickerState};
use crate::theme_sync::{DesktopPrefs, to_color32};
use crate::top_ribbon::TabSide;
use crate::tray;
use crate::web_themes::UiPalette;
use crate::window_fx;
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, ScrollArea,
    Sense, Stroke, TextEdit, TextureHandle, Vec2,
};
use oxidite_client::{DeviceRecord, NodeRecord, OverviewRecord, RestClient};
use oxidite_proto::ShellProfileInfo;
use oxidite_theme::ThemeTokens;
use std::sync::mpsc as std_mpsc;
use std::time::Instant;
use tokio::runtime::Runtime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Startup,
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
            Self::Startup => "Startup",
            Self::Appearance => "Appearance",
            Self::Terminal => "Terminal & GPU",
            Self::Interaction => "Interaction",
            Self::Shortcuts => "Actions",
            Self::Gateway => "Gateway & Overview",
            Self::Devices => "Devices",
            Self::PhoneAccess => "Tailscale Serve",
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
    GatewayToggled {
        started: bool,
        result: FixActionResult,
    },
    StartupToggled(StartupTaskState),
    DiagnosticsReady(DiagnosticsReport),
    FixFinished(FixActionResult),
    PhoneEnabled(EnablePhoneAccessResult),
    PrereqsInstalled(FixActionResult),
    LatencyMeasured(Result<u64, String>),
    /// Whether the system starts Oxidite at sign-in, or why it could not be changed.
    LoginItem(Result<bool, String>),
    DefaultTerminal(Result<bool, String>),
    DeviceActionFinished(Result<String, String>),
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
    pub status_banner: Option<(bool, String)>,
    pub action_output: Option<String>,
    pub last_latency_ms: Option<u64>,
    pub theme_picker: ThemePickerState,
    pub recorder: Option<Recorder>,
    pub shell_profiles: Vec<ShellProfileInfo>,
    /// The settings as last saved, while the window is open.
    pub(crate) baseline: Option<DesktopPrefs>,
    pub(crate) login_item: Option<bool>,
    pub(crate) login_busy: bool,
    pub(crate) default_terminal: Option<bool>,
    pub(crate) default_terminal_busy: bool,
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
            status_banner: None,
            action_output: None,
            last_latency_ms: None,
            theme_picker: ThemePickerState::default(),
            recorder: None,
            shell_profiles: Vec::new(),
            baseline: None,
            login_item: None,
            default_terminal: None,
            default_terminal_busy: false,
            login_busy: false,
        }
    }
}

impl SettingsViewState {
    /// True while the keybinding editor is listening for keys.
    #[must_use]
    pub fn is_recording(&self) -> bool {
        self.open && self.recorder.is_some()
    }

    /// Takes the current settings as the saved ones, after they were replaced from outside.
    pub fn forget_baseline(&mut self) {
        self.baseline = None;
    }

    /// Drops unsaved changes. Returns the theme to show again if it had been previewed.
    fn discard(&mut self, prefs: &mut DesktopPrefs) -> Option<String> {
        let saved = self.baseline.clone()?;
        let theme = (saved.theme_name != prefs.theme_name).then(|| saved.theme_name.clone());
        *prefs = saved;
        theme
    }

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
            SettingsBgEvent::LoginItem(result) => {
                self.login_busy = false;
                match result {
                    Ok(on) => self.login_item = Some(on),
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
            SettingsBgEvent::DefaultTerminal(result) => {
                self.default_terminal_busy = false;
                match result {
                    Ok(on) => self.default_terminal = Some(on),
                    Err(e) => self.status_banner = Some((false, e)),
                }
            }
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
            SettingsBgEvent::GatewayToggled { started, result } => {
                self.gateway_busy = false;
                self.status_banner = Some((result.ok, result.message));
                if !result.output.is_empty() {
                    self.action_output = Some(result.output);
                }
                if started && result.ok {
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
        atlas: &IconAtlas,
    ) -> Option<String> {
        if !self.open || self.section != SettingsSection::Shortcuts {
            self.recorder = None;
        }
        if !self.open {
            let theme = self.discard(prefs);
            self.baseline = None;
            return theme;
        }
        if self.baseline.is_none() {
            self.baseline = Some(prefs.clone());
        }
        // While recording, Esc cancels the recording instead.
        if self.recorder.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.open = false;
            ctx.request_repaint();
            return None;
        }

        let mut new_theme_selected = None;
        let bg = palette.bg32();
        let main_bg = palette.bg2_32();
        let card_bg = palette.bg3_32();
        let border = palette.line32();
        let fg = palette.fg32();
        let fg_muted = palette.mute32();
        let ok_col = palette.addbar32();
        let warn_col = palette.warn32();
        let err_col = palette.delbar32();

        let mut open_flag = self.open;
        let mut reset_clicked = false;
        let mut save_clicked = false;
        let mut discard_clicked = false;
        let dirty = self.baseline.as_ref().is_some_and(|saved| saved != prefs);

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

        // Below `Foreground`, so that dropdown lists always open over the window.
        let window = egui::Window::new("Settings")
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .order(egui::Order::Middle)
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
                let foot_h = 42.0_f32;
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
                            crate::icon_render::show(ui, logo.id(), 20.0, egui::Color32::WHITE);
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(tr("Settings"))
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
                                    SettingsSection::Startup,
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
                        let reset_btn = egui::Button::new(
                            RichText::new(tr("Reset defaults")).size(12.5).color(fg),
                        )
                        .fill(Color32::TRANSPARENT)
                        .stroke(Stroke::new(1.0_f32, palette.mute32()))
                        .corner_radius(CornerRadius::same(6))
                        .min_size(Vec2::new(btn_w, 30.0));
                        if ui.add(reset_btn).clicked() {
                            reset_clicked = true;
                        }
                    });
                });

                // Right Main Content Header + Scrollable Body (.set-main)
                let hdr_rect = Rect::from_min_max(
                    main_rect.min,
                    Pos2::new(main_rect.right(), main_rect.top() + 54.0),
                );
                let save_rect = Rect::from_min_max(
                    Pos2::new(main_rect.left(), main_rect.bottom() - 54.0),
                    main_rect.max,
                );
                let body_rect = Rect::from_min_max(
                    Pos2::new(main_rect.left(), hdr_rect.bottom()),
                    Pos2::new(main_rect.right(), save_rect.top()),
                );
                ui.painter().line_segment(
                    [save_rect.left_top(), save_rect.right_top()],
                    Stroke::new(1.0_f32, border),
                );
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(save_rect.shrink2(Vec2::new(22.0, 0.0))),
                    |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let discard = egui::Button::new(
                                RichText::new(tr("Discard changes")).size(12.5).color(fg),
                            )
                            .fill(card_bg)
                            .stroke(Stroke::new(1.0_f32, border))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(124.0, 30.0));
                            discard_clicked = ui.add_enabled(dirty, discard).clicked();
                            let keep = egui::Button::new(
                                RichText::new(tr("Save"))
                                    .size(12.5)
                                    .color(palette.on_acc32()),
                            )
                            .fill(palette.acc32())
                            .stroke(Stroke::new(1.0_f32, palette.acc32()))
                            .corner_radius(CornerRadius::same(5))
                            .min_size(Vec2::new(68.0, 30.0));
                            save_clicked = ui.add_enabled(dirty, keep).clicked();
                        });
                    },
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
                                RichText::new(tr(self.section.title()))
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
                                    tr("Close settings (Esc)"),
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
                                    SettingsSection::Startup => {
                                        self.show_startup_cards(
                                            ui, ctx, palette, atlas, prefs, rt, tx,
                                        );
                                    }
                                    SettingsSection::Appearance => {
                                        new_theme_selected = show_appearance_cards(
                                            ui,
                                            palette,
                                            prefs,
                                            &mut self.theme_picker,
                                        );
                                    }
                                    SettingsSection::Terminal => {
                                        show_terminal_cards(ui, palette, prefs);
                                    }
                                    SettingsSection::Interaction => {
                                        show_interaction_cards(ui, palette, prefs);
                                    }
                                    SettingsSection::Shortcuts => {
                                        // Changes show at once and are kept by Save.
                                        keybinding_editor::show(
                                            ui,
                                            palette,
                                            prefs,
                                            &mut self.recorder,
                                        );
                                    }
                                    SettingsSection::Gateway => {
                                        self.show_gateway_section(
                                            ui, ctx, tokens, card_bg, border, ok_col, err_col, fg,
                                            fg_muted, rt, rest, base_url, token, tx,
                                        );
                                    }
                                    SettingsSection::Devices => {
                                        self.show_devices_section(
                                            ui, ctx, palette, card_bg, border, ok_col, err_col, fg,
                                            fg_muted, rt, rest, tx,
                                        );
                                    }
                                    SettingsSection::PhoneAccess => {
                                        self.show_phone_section(
                                            ui, ctx, card_bg, border, ok_col, warn_col, fg_muted,
                                            rt, base_url, token, tx,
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
        // It shares a layer with the backdrop, which a click would otherwise raise above it.
        if let Some(window) = window {
            ctx.move_to_top(window.response.layer_id);
        }

        if reset_clicked {
            *prefs = DesktopPrefs::default();
            new_theme_selected = Some(prefs.theme_name.clone());
        }
        if discard_clicked {
            self.recorder = None;
            new_theme_selected = self.discard(prefs);
        }
        if save_clicked {
            persist_settings(prefs, rt, rest);
            self.baseline = Some(prefs.clone());
        }
        // Closing drops unsaved changes (handled above on the next frame), so a stray click
        // outside the window does not close it while there are any.
        self.open = open_flag && !(backdrop_clicked && !dirty);
        if !self.open || save_clicked || discard_clicked {
            ctx.request_repaint();
        }
        new_theme_selected
    }

    #[allow(clippy::too_many_arguments)]
    fn show_startup_cards(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        p: &UiPalette,
        atlas: &IconAtlas,
        prefs: &mut DesktopPrefs,
        rt: &Runtime,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        let prof_w = profile_dropdown_width(ui, p, &self.shell_profiles);
        let card_ctrl_w = (prof_w + 26.0).min((ui.available_width() * 0.48).max(230.0));
        setting_card(
            ui,
            p,
            "Default profile",
            "Opens from the + button and the new tab shortcut.",
            card_ctrl_w,
            |ui| {
                profile_dropdown(
                    ui,
                    p,
                    atlas,
                    &self.shell_profiles,
                    &mut prefs.default_profile,
                )
            },
        );
        setting_card(
            ui,
            p,
            "When Oxidite starts",
            "What is shown in the first window.",
            270.0,
            |ui| {
                let choices = [
                    ("restore", "Reopen the previous tabs"),
                    ("default", "Open a tab with the default profile"),
                ];
                dropdown(ui, p, "set-on-start", 250.0, &choices, &mut prefs.on_start)
            },
        );

        let ask_system = |change: Option<bool>| {
            let tx = tx.clone();
            let ctx = ctx.clone();
            rt.spawn_blocking(move || {
                let done = change.map_or(Ok(()), startup::set_enabled);
                let _ = tx.send(SettingsBgEvent::LoginItem(
                    done.map(|()| startup::is_enabled()),
                ));
                ctx.request_repaint();
            });
        };
        if self.login_item.is_none() && !self.login_busy {
            self.login_busy = true;
            ask_system(None);
        }
        let mut on = self.login_item.unwrap_or(false);
        let ready = self.login_item.is_some() && !self.login_busy;
        let toggled = setting_card(
            ui,
            p,
            "Launch on sign-in",
            "Adds Oxidite to the system's startup programs. Takes effect right away.",
            96.0,
            |ui| {
                ui.add_enabled_ui(ready, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill_toggle(ui, p, &mut on)
                    })
                    .inner
                })
                .inner
            },
        );
        if toggled {
            self.login_busy = true;
            ask_system(Some(on));
        }

        if tray::SUPPORTED {
            setting_card(
                ui,
                p,
                "Minimize in background on close",
                "Hides Oxidite to the system tray when closing the window so sessions keep running.",
                96.0,
                |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        pill_toggle(ui, p, &mut prefs.minimize_to_tray)
                    })
                    .inner
                },
            );
        }

        if default_terminal::SUPPORTED {
            let ask_desktop = |change: Option<bool>| {
                let tx = tx.clone();
                let ctx = ctx.clone();
                rt.spawn_blocking(move || {
                    let done = change.map_or(Ok(()), default_terminal::set_default);
                    let _ = tx.send(SettingsBgEvent::DefaultTerminal(
                        done.map(|()| default_terminal::is_default()),
                    ));
                    ctx.request_repaint();
                });
            };
            if self.default_terminal.is_none() && !self.default_terminal_busy {
                self.default_terminal_busy = true;
                ask_desktop(None);
            }
            let mut on = self.default_terminal.unwrap_or(false);
            let ready = self.default_terminal.is_some() && !self.default_terminal_busy;
            let toggled = setting_card(
                ui,
                p,
                "Default terminal application",
                "Desktops that follow xdg-terminals.list or GNOME's setting open Oxidite. \
                 Takes effect right away.",
                96.0,
                |ui| {
                    ui.add_enabled_ui(ready, |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            pill_toggle(ui, p, &mut on)
                        })
                        .inner
                    })
                    .inner
                },
            );
            if toggled {
                self.default_terminal_busy = true;
                ask_desktop(Some(on));
            }
        }
        setting_card(
            ui,
            p,
            "New instance behavior",
            "What happens when Oxidite is launched while a window is already open.",
            270.0,
            |ui| {
                let choices = [
                    ("window", "Create a new window"),
                    ("attach", "Attach to the last used window"),
                ];
                dropdown(
                    ui,
                    p,
                    "set-new-instance",
                    250.0,
                    &choices,
                    &mut prefs.new_instance,
                )
            },
        );

        setting_card(
            ui,
            p,
            "Language",
            "Applies after a relaunch.",
            270.0,
            |ui| {
                dropdown(
                    ui,
                    p,
                    "set-language",
                    250.0,
                    &i18n::LANGUAGES,
                    &mut prefs.language,
                )
            },
        );
        setting_card(
            ui,
            p,
            "Launch size",
            "Columns and rows of the first terminal. Zero keeps the usual window size.",
            270.0,
            |ui| {
                let rows = ui
                    .add(egui::DragValue::new(&mut prefs.launch_rows).range(0..=200))
                    .changed();
                ui.label("×");
                let cols = ui
                    .add(egui::DragValue::new(&mut prefs.launch_cols).range(0..=500))
                    .changed();
                rows || cols
            },
        );
        setting_card(
            ui,
            p,
            "Launch mode",
            "Applies the next time Oxidite starts.",
            270.0,
            |ui| {
                let choices = [
                    ("default", "Windowed"),
                    ("maximized", "Maximized"),
                    ("fullscreen", "Full screen"),
                ];
                dropdown(
                    ui,
                    p,
                    "set-launch-mode",
                    250.0,
                    &choices,
                    &mut prefs.launch_mode,
                )
            },
        );
        setting_card(
            ui,
            p,
            "Launch position",
            "Screen position as x,y. Empty lets the system decide.",
            270.0,
            |ui| {
                let edit = TextEdit::singleline(&mut prefs.launch_position)
                    .hint_text(tr("System decides"))
                    .char_limit(16)
                    .desired_width(250.0);
                ui.add(edit).changed()
            },
        );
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
            .inner_margin(Margin::symmetric(16, 14))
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
                                let _ = tx_c.send(SettingsBgEvent::GatewayToggled {
                                    started: start,
                                    result: res,
                                });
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
                    if ui.add(rect_box_btn(ui, "Copy URL")).clicked() {
                        ctx.copy_text(base_url.to_string());
                        self.status_banner = Some((true, "Copied gateway URL.".into()));
                    }
                    if let Some(r) = rest
                        && ui.add(rect_box_btn(ui, "Ping")).clicked()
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
                    .inner_margin(Margin::symmetric(16, 14))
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
        palette: &UiPalette,
        card_bg: Color32,
        border: Color32,
        ok_col: Color32,
        err_col: Color32,
        fg: Color32,
        fg_muted: Color32,
        rt: &Runtime,
        rest: Option<&RestClient>,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        if crate::design_system::oxidite_checkbox(
            ui,
            palette,
            &mut self.show_revoked_devices,
            "Show revoked",
        )
        .changed()
        {
            self.refresh_all(rt, rest, tx, ctx);
        }

        if self.devices.is_empty() {
            ui.label(RichText::new("No paired devices.").color(fg_muted));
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
                            if ui.add(rect_box_btn(ui, "Save")).clicked() {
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
                            if ui.add(rect_box_btn(ui, "Cancel")).clicked() {
                                self.renaming_device_id = None;
                            }
                        } else {
                            ui.label(RichText::new(&dev.label).strong().color(fg));
                        }

                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !dev.revoked && ui.add(rect_box_btn(ui, "Revoke")).clicked() {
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
                                && ui.add(rect_box_btn(ui, "Rename")).clicked()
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
        base_url: &str,
        token: &str,
        tx: &std_mpsc::Sender<SettingsBgEvent>,
    ) {
        Frame::new()
            .fill(card_bg)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(16, 14))
            .show(ui, |ui| {
                let st = self.phone_status.clone();
                ui.label(
                    RichText::new(
                        "Publishes the gateway API over tailnet-only HTTPS (Tailscale Funnel is \
                         blocked). There is no browser or phone client yet.",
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
                        if ui.add(rect_box_btn(ui, "Copy")).clicked() {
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
                            egui::Button::new("Enable Tailscale Serve"),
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
                .inner_margin(Margin::symmetric(16, 14))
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

pub(crate) fn persist_settings(prefs: &DesktopPrefs, rt: &Runtime, rest: Option<&RestClient>) {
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
    let label = tr(label);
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

fn rect_box_btn<'a>(ui: &egui::Ui, label: &str) -> egui::Button<'a> {
    let fg = ui.visuals().text_color();
    let fill = ui.visuals().widgets.inactive.bg_fill;
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    egui::Button::new(RichText::new(tr(label)).size(12.0).color(fg))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(5))
        .min_size(Vec2::new(58.0, 26.0))
}

fn profile_dropdown_width(ui: &egui::Ui, p: &UiPalette, profiles: &[ShellProfileInfo]) -> f32 {
    let mut combo_w = 230.0_f32;
    for profile in profiles {
        let lw = ui
            .painter()
            .layout_no_wrap(
                profile.label.clone(),
                egui::FontId::proportional(12.5),
                p.fg32(),
            )
            .size()
            .x;
        combo_w = combo_w.max(lw + 64.0);
    }
    combo_w.clamp(230.0, 380.0)
}

fn profile_dropdown(
    ui: &mut egui::Ui,
    p: &UiPalette,
    atlas: &IconAtlas,
    profiles: &[ShellProfileInfo],
    value: &mut String,
) -> bool {
    let mut changed = false;
    let chosen = profiles.iter().find(|s| &s.id == value);
    let badge = |ui: &egui::Ui, center: Pos2, kind: &str| {
        let rect = Rect::from_center_size(center, Vec2::splat(16.0));
        icons::draw_agent_badge(ui.painter(), rect, atlas, None, Some(kind), false, p);
    };
    let max_combo = if chosen.is_some() {
        (ui.available_width() - 26.0).max(160.0)
    } else {
        ui.available_width().max(160.0)
    };
    let combo_w = profile_dropdown_width(ui, p, profiles).min(max_combo);
    egui::ComboBox::from_id_salt("set-default-profile")
        .width(combo_w)
        .truncate()
        .selected_text(chosen.map_or(tr("System default"), |s| s.label.as_str()))
        .show_ui(ui, |ui| {
            if menu_row_indented(ui, p, value.is_empty(), tr("System default"), 34.0).clicked() {
                value.clear();
                changed = true;
            }
            for profile in profiles {
                let row = menu_row_indented(ui, p, profile.id == *value, &profile.label, 34.0);
                badge(
                    ui,
                    Pos2::new(row.rect.left() + 18.0, row.rect.center().y),
                    &profile.kind,
                );
                if row.clicked() {
                    value.clone_from(&profile.id);
                    changed = true;
                }
            }
        });
    if let Some(profile) = chosen {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
        badge(ui, rect.center(), &profile.kind);
    }
    changed
}

fn show_appearance_cards(
    ui: &mut egui::Ui,
    p: &UiPalette,
    prefs: &mut DesktopPrefs,
    picker: &mut ThemePickerState,
) -> Option<String> {
    let selected_theme = theme_picker::show(ui, p, picker, &prefs.theme_name);
    if let Some(id) = &selected_theme {
        prefs.theme_name.clone_from(id);
    }
    ui.add_space(5.0);

    setting_card(
        ui,
        p,
        "Dim inactive panes",
        "Dim inactive split panes so the active pane stands out.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.dim_inactive_panes),
    );
    setting_card(
        ui,
        p,
        "Always show tabs",
        "When disabled, the tab strip collapses when only one session is open.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.always_show_tabs),
    );
    setting_card(
        ui,
        p,
        "Show active shell title",
        "Display the running shell or agent name as the active tab title.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.use_active_title),
    );
    setting_card(
        ui,
        p,
        "Show project banner",
        "Display the welcome banner, quick commands, and repo summary inside panes.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.show_project_banner),
    );
    setting_card(
        ui,
        p,
        "Tab bar position",
        "Which edge of the window the tabs sit on.",
        270.0,
        |ui| {
            let choices: Vec<(&str, &str)> = TabSide::ALL
                .iter()
                .map(|(_, key, label)| (*key, *label))
                .collect();
            dropdown(
                ui,
                p,
                "set-tab-side",
                250.0,
                &choices,
                &mut prefs.tab_position,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Position of newly created tabs",
        "Where new tabs appear in the tab row.",
        270.0,
        |ui| {
            let choices = [
                ("afterLast", "After the last tab"),
                ("afterCurrent", "After the current tab"),
            ];
            dropdown(
                ui,
                p,
                "set-new-tab-pos",
                250.0,
                &choices,
                &mut prefs.new_tab_position,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Global show/hide hotkey",
        "Brings Oxidite to the front from any program, or minimises it.",
        270.0,
        |ui| {
            dropdown(
                ui,
                p,
                "set-hotkey",
                250.0,
                &HOTKEYS,
                &mut prefs.global_hotkey,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Quake mode",
        "Dock the window to one edge of the main screen, above other windows.",
        270.0,
        |ui| {
            dropdown(
                ui,
                p,
                "set-quake",
                250.0,
                &QUAKE_EDGES,
                &mut prefs.quake_edge,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Window opacity",
        "Below 100% the desktop shows through. Needs a restart the first time.",
        270.0,
        |ui| {
            ui.add(egui::Slider::new(&mut prefs.window_opacity, 30..=100).suffix("%"))
                .changed()
        },
    );
    if window_fx::SUPPORTED {
        setting_card(
            ui,
            p,
            "Translucent background",
            "Windows Mica or Acrylic, macOS vibrancy. Takes effect after a restart.",
            96.0,
            |ui| pill_toggle(ui, p, &mut prefs.window_backdrop),
        );
    }
    selected_theme
}

fn show_terminal_cards(ui: &mut egui::Ui, p: &UiPalette, prefs: &mut DesktopPrefs) {
    setting_card(
        ui,
        p,
        "Font size",
        "Monospace terminal font size in points (10–28).",
        270.0,
        |ui| {
            ui.add(egui::Slider::new(&mut prefs.font_size, 10.0..=28.0).step_by(1.0))
                .changed()
        },
    );
    setting_card(
        ui,
        p,
        "Line height",
        "Line height multiplier for terminal rows (1.0–2.0).",
        270.0,
        |ui| {
            ui.add(egui::Slider::new(&mut prefs.line_height, 1.0..=2.0).step_by(0.1))
                .changed()
        },
    );
    setting_card(
        ui,
        p,
        "Cursor shape",
        "Visual shape rendered for the active terminal cursor.",
        270.0,
        |ui| {
            let choices = [
                ("block", "Block"),
                ("underline", "Underline"),
                ("bar", "Bar"),
            ];
            dropdown(
                ui,
                p,
                "set-cursor-style",
                250.0,
                &choices,
                &mut prefs.cursor_style,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Cursor blink",
        "Blink the terminal cursor while focused.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.cursor_blink),
    );
}

fn show_interaction_cards(ui: &mut egui::Ui, p: &UiPalette, prefs: &mut DesktopPrefs) {
    heading(ui, p, "Keyboard input");
    setting_card(
        ui,
        p,
        "Default IME input mode",
        "How Chinese, Japanese, Korean and other composed text is typed in the terminal view.",
        250.0,
        |ui| {
            let choices = [
                ("system", "Use the system input method"),
                ("direct", "Direct keys only"),
            ];
            dropdown(ui, p, "set-ime-mode", 230.0, &choices, &mut prefs.ime_mode)
        },
    );
    heading(ui, p, "Clipboard");
    setting_card(
        ui,
        p,
        "Automatically copy selection to clipboard",
        "",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.auto_copy_selection),
    );
    setting_card(
        ui,
        p,
        "Text formats to copy",
        "HTML and RTF keep the colors when you copy from the terminal view.",
        250.0,
        |ui| {
            let choices = [
                (rich_copy::PLAIN, "Plain text only"),
                (rich_copy::HTML, "HTML"),
                (rich_copy::RTF, "RTF"),
                (rich_copy::BOTH, "Both HTML and RTF"),
            ];
            dropdown(
                ui,
                p,
                "set-copy-formats",
                230.0,
                &choices,
                &mut prefs.copy_formats,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Remove trailing white-space in rectangular selection",
        "Hold Alt while dragging to select a rectangle.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.trim_block_selection),
    );
    setting_card(
        ui,
        p,
        "Remove trailing white-space when pasting",
        "",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.trim_paste_whitespace),
    );
    setting_card(
        ui,
        p,
        "Right-click to paste",
        "Copies the selection, or pastes when nothing is selected.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.right_click_paste),
    );

    heading(ui, p, "Selection and links");
    setting_card(
        ui,
        p,
        "Word delimiters",
        "These symbols end a word when you double-click text in the terminal view.",
        270.0,
        |ui| {
            let edit = TextEdit::singleline(&mut prefs.word_delimiters)
                .char_limit(64)
                .desired_width(250.0);
            ui.add(edit).changed()
        },
    );
    setting_card(
        ui,
        p,
        "Automatically detect URLs and make them clickable",
        "Ctrl/Cmd + click also shows file paths in the file manager.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.detect_urls),
    );
    setting_card(
        ui,
        p,
        "Default URL to use for the \"Search web\" action",
        "The placeholder \"%s\" is replaced with the selected text.",
        270.0,
        |ui| {
            let edit = TextEdit::singleline(&mut prefs.search_url)
                .char_limit(300)
                .desired_width(250.0);
            ui.add(edit).changed()
        },
    );
    setting_card(
        ui,
        p,
        "Experimental: Add key bindings to color selected text",
        "Colors every match of the selection. Alt+Shift+H, and Alt+Shift+U to clear.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.color_selection_keys),
    );

    heading(ui, p, "Tabs, panes and window");
    setting_card(
        ui,
        p,
        "Tab switcher interface style",
        "Used when you switch tabs with Ctrl+Tab.",
        340.0,
        |ui| {
            let choices = [
                ("mru", "Separate window, in most recently used order"),
                ("strip", "Separate window, in tab strip order"),
                ("traditional", "Traditional navigation, no separate window"),
            ];
            dropdown(
                ui,
                p,
                "set-switcher",
                320.0,
                &choices,
                &mut prefs.tab_switcher,
            )
        },
    );
    setting_card(
        ui,
        p,
        "Automatically focus pane on mouse hover",
        "",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.focus_follows_mouse),
    );
    setting_card(
        ui,
        p,
        "Adjust terminal font size by scrolling while holding the Ctrl key",
        "",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.ctrl_scroll_zoom),
    );
    setting_card(
        ui,
        p,
        "Adjust terminal opacity by scrolling while holding the Ctrl and Shift keys",
        "Needs a restart after you turn it on.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.scroll_opacity),
    );

    setting_card(
        ui,
        p,
        "Snap window resizing to character grid",
        "Applies to the terminal view with a single pane.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.snap_to_grid),
    );
    heading(ui, p, "Warnings");
    setting_card(
        ui,
        p,
        "Warn when closing more than one tab",
        "Also asks before closing a tab that has several panes.",
        96.0,
        |ui| pill_toggle(ui, p, &mut prefs.warn_close_multiple),
    );
    setting_card(ui, p, "Warn when pasting more than 5 KiB", "", 96.0, |ui| {
        pill_toggle(ui, p, &mut prefs.warn_large_paste)
    });
    setting_card(
        ui,
        p,
        "Warn when pasting newlines",
        "If your shell lacks \"bracketed paste\", \"Always\" is the safer choice.",
        340.0,
        |ui| {
            let choices = [
                ("bracketed", "Only if \"bracketed paste\" is disabled"),
                ("always", "Always"),
                ("never", "Never"),
            ];
            dropdown(
                ui,
                p,
                "set-newlines",
                320.0,
                &choices,
                &mut prefs.warn_paste_newlines,
            )
        },
    );
}
