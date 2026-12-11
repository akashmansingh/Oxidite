//! 100% Native Rust GPU UI for Oxidite Console (`eframe` / `egui`).
//!
//! Zero WebView2, zero WebKitGTK, zero Chromium: opens instantaneously even when `oxidited` is
//! stopped so users can toggle the gateway, inspect sessions/devices/nodes with pagination and
//! filtering, run diagnostics, configure private Tailscale phone access, and scan live GPU-drawn
//! 10-minute auto-disabling QR codes.

use crate::api_client::{
    self, ApiClientError, DeviceGrantResponse, DeviceRecord, GrantStatusResponse, NodeRecord,
    PaginatedEnvelope, SessionRecord,
};
use crate::backend::{
    self, ConsoleRuntimeState, DiagnosticsReport, EnablePhoneAccessResult, FixActionResult,
    PhoneAccessStatus, PrerequisitesReport, StartupTaskState,
};
use crate::qr::{self, QrMatrix};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Key, Layout, Margin, Pos2, RichText, ScrollArea,
    Sense, Stroke, StrokeKind, Vec2,
};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PAGE_LIMIT: usize = 15;
const QR_TTL_SECS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Devices,
    Sessions,
    Nodes,
    Diagnostics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionFilter {
    All,
    Running,
    Detached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeviceFilter {
    Active,
    Revoked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeFilter {
    All,
    Healthy,
}

#[derive(Debug, Clone)]
struct Palette {
    bg_topbar: Color32,
    bg_sidebar: Color32,
    bg_list: Color32,
    bg_detail: Color32,
    bg_card: Color32,
    bg_card_hover: Color32,
    bg_input: Color32,
    bg_btn: Color32,
    border: Color32,
    border_subtle: Color32,
    text: Color32,
    text_secondary: Color32,
    text_muted: Color32,
    accent: Color32,
    accent_text: Color32,
    green: Color32,
    green_soft: Color32,
    amber: Color32,
    amber_soft: Color32,
    red: Color32,
    red_soft: Color32,
    switch_track: Color32,
}

impl Palette {
    fn dark() -> Self {
        Self {
            bg_topbar: Color32::from_rgb(5, 7, 9),
            bg_sidebar: Color32::from_rgb(4, 6, 8),
            bg_list: Color32::from_rgb(7, 10, 14),
            bg_detail: Color32::BLACK,
            bg_card: Color32::from_rgb(12, 16, 22),
            bg_card_hover: Color32::from_rgb(20, 26, 36),
            bg_input: Color32::from_rgb(8, 11, 16),
            bg_btn: Color32::from_rgb(17, 22, 31),
            border: Color32::from_rgb(35, 43, 56),
            border_subtle: Color32::from_rgb(22, 28, 38),
            text: Color32::WHITE,
            text_secondary: Color32::from_rgb(184, 194, 209),
            text_muted: Color32::from_rgb(124, 135, 153),
            accent: Color32::from_rgb(32, 214, 194),
            accent_text: Color32::BLACK,
            green: Color32::from_rgb(34, 229, 138),
            green_soft: Color32::from_rgba_unmultiplied(34, 229, 138, 36),
            amber: Color32::from_rgb(251, 191, 36),
            amber_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 40),
            red: Color32::from_rgb(255, 92, 114),
            red_soft: Color32::from_rgba_unmultiplied(255, 92, 114, 38),
            switch_track: Color32::from_rgb(31, 38, 51),
        }
    }

    fn light() -> Self {
        Self {
            bg_topbar: Color32::WHITE,
            bg_sidebar: Color32::from_rgb(247, 249, 252),
            bg_list: Color32::from_rgb(250, 251, 253),
            bg_detail: Color32::WHITE,
            bg_card: Color32::WHITE,
            bg_card_hover: Color32::from_rgb(238, 242, 247),
            bg_input: Color32::from_rgb(242, 245, 249),
            bg_btn: Color32::WHITE,
            border: Color32::from_rgb(207, 215, 227),
            border_subtle: Color32::from_rgb(228, 233, 241),
            text: Color32::from_rgb(9, 13, 20),
            text_secondary: Color32::from_rgb(52, 64, 84),
            text_muted: Color32::from_rgb(92, 104, 122),
            accent: Color32::from_rgb(0, 87, 255),
            accent_text: Color32::WHITE,
            green: Color32::from_rgb(17, 138, 67),
            green_soft: Color32::from_rgba_unmultiplied(17, 138, 67, 30),
            amber: Color32::from_rgb(180, 83, 9),
            amber_soft: Color32::from_rgba_unmultiplied(180, 83, 9, 30),
            red: Color32::from_rgb(209, 26, 42),
            red_soft: Color32::from_rgba_unmultiplied(209, 26, 42, 26),
            switch_track: Color32::from_rgb(196, 205, 219),
        }
    }
}

#[derive(Debug, Clone)]
struct LiveQrState {
    grant_id: Option<String>,
    grant: String,
    pair_url: String,
    matrix: Option<QrMatrix>,
    expires_at: Instant,
    last_polled: Instant,
    consumed_device: Option<String>,
    disabled: bool,
}

enum BgEvent {
    GatewaySnapshot {
        healthy: bool,
        remote_url: Option<String>,
        devices: Result<PaginatedEnvelope<DeviceRecord>, ApiClientError>,
        sessions: Result<PaginatedEnvelope<SessionRecord>, ApiClientError>,
        nodes: Result<PaginatedEnvelope<NodeRecord>, ApiClientError>,
    },
    GatewayToggled(FixActionResult),
    DiagnosticsReady(DiagnosticsReport),
    DiagnosticFixed(FixActionResult),
    StartupStateReady(StartupTaskState),
    PhoneStatusReady(PhoneAccessStatus),
    PhoneAccessEnabled(EnablePhoneAccessResult),
    PrereqsReady(PrerequisitesReport),
    PrereqsInstalled(FixActionResult),
    QrIssued {
        for_phone_modal: bool,
        result: Result<DeviceGrantResponse, ApiClientError>,
    },
    QrStatusPolled {
        grant_id: String,
        result: Result<GrantStatusResponse, ApiClientError>,
    },
    LatencyMeasured(Result<u64, ApiClientError>),
    MutationFinished {
        ok_msg: Option<String>,
        err: Option<ApiClientError>,
    },
}

pub struct ConsoleApp {
    state: Arc<ConsoleRuntimeState>,
    tx: mpsc::Sender<BgEvent>,
    rx: mpsc::Receiver<BgEvent>,
    ctx_ref: egui::Context,

    dark_mode: bool,
    active_tab: ActiveTab,

    gateway_url: String,
    remote_url: Option<String>,
    gateway_running: bool,
    gateway_busy: bool,
    refresh_in_flight: bool,
    last_refresh: Instant,

    devices: Vec<DeviceRecord>,
    devices_total: usize,
    devices_offset: usize,
    devices_has_more: bool,
    selected_device_id: Option<String>,

    sessions: Vec<SessionRecord>,
    sessions_total: usize,
    sessions_offset: usize,
    sessions_has_more: bool,
    selected_session_id: Option<String>,

    nodes: Vec<NodeRecord>,
    nodes_total: usize,
    nodes_offset: usize,
    nodes_has_more: bool,
    selected_node_id: Option<String>,

    search_query: String,
    last_search_sent: String,
    session_filter: SessionFilter,
    device_filter: DeviceFilter,
    node_filter: NodeFilter,

    diagnostics: Option<DiagnosticsReport>,
    diagnostics_busy: bool,
    fixing_issue_id: Option<String>,
    last_fix_log: Option<String>,

    startup_task: Option<StartupTaskState>,
    startup_busy: bool,

    latency_busy: bool,
    latency_text: Option<(bool, String)>,

    error_banner: Option<(String, String)>,
    toast_msg: Option<(String, Instant)>,

    rename_device_id: Option<String>,
    rename_draft: String,
    confirm_kill_session_id: Option<String>,
    confirm_revoke_device_id: Option<String>,

    show_pair_modal: bool,
    pair_qr_busy: bool,
    pair_qr: Option<LiveQrState>,
    pair_qr_err: Option<String>,

    show_phone_modal: bool,
    phone_status: Option<PhoneAccessStatus>,
    phone_busy: bool,
    phone_last_result: Option<EnablePhoneAccessResult>,
    phone_qr: Option<LiveQrState>,
    phone_qr_err: Option<String>,

    show_prereq_modal: bool,
    prereqs: Option<PrerequisitesReport>,
    prereq_busy: bool,
    prereq_log: Option<String>,
}

impl ConsoleApp {
    pub fn new(cc: &eframe::CreationContext<'_>, state: Arc<ConsoleRuntimeState>) -> Self {
        let dark_mode = backend::load_theme_is_dark();
        apply_visuals(&cc.egui_ctx, dark_mode);

        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            state,
            tx,
            rx,
            ctx_ref: cc.egui_ctx.clone(),
            dark_mode,
            active_tab: ActiveTab::Sessions,
            gateway_url: backend::gateway_base_url(),
            remote_url: None,
            gateway_running: false,
            gateway_busy: false,
            refresh_in_flight: false,
            last_refresh: Instant::now() - Duration::from_secs(10),
            devices: Vec::new(),
            devices_total: 0,
            devices_offset: 0,
            devices_has_more: false,
            selected_device_id: None,
            sessions: Vec::new(),
            sessions_total: 0,
            sessions_offset: 0,
            sessions_has_more: false,
            selected_session_id: None,
            nodes: Vec::new(),
            nodes_total: 0,
            nodes_offset: 0,
            nodes_has_more: false,
            selected_node_id: None,
            search_query: String::new(),
            last_search_sent: String::new(),
            session_filter: SessionFilter::All,
            device_filter: DeviceFilter::Active,
            node_filter: NodeFilter::All,
            diagnostics: None,
            diagnostics_busy: false,
            fixing_issue_id: None,
            last_fix_log: None,
            startup_task: None,
            startup_busy: false,
            latency_busy: false,
            latency_text: None,
            error_banner: None,
            toast_msg: None,
            rename_device_id: None,
            rename_draft: String::new(),
            confirm_kill_session_id: None,
            confirm_revoke_device_id: None,
            show_pair_modal: false,
            pair_qr_busy: false,
            pair_qr: None,
            pair_qr_err: None,
            show_phone_modal: false,
            phone_status: None,
            phone_busy: false,
            phone_last_result: None,
            phone_qr: None,
            phone_qr_err: None,
            show_prereq_modal: false,
            prereqs: None,
            prereq_busy: false,
            prereq_log: None,
        };

        app.trigger_refresh();
        app.trigger_startup_query();
        app.trigger_diagnostics();
        app
    }

    fn palette(&self) -> Palette {
        if self.dark_mode {
            Palette::dark()
        } else {
            Palette::light()
        }
    }

    fn preferred_url(&self) -> String {
        self.remote_url
            .as_deref()
            .map(str::trim)
            .filter(|s| s.starts_with("https://"))
            .unwrap_or(&self.gateway_url)
            .trim_end_matches('/')
            .to_string()
    }

    fn gateway_title(&self) -> String {
        if let Some(self_node) = self.nodes.iter().find(|n| n.is_self) {
            return self_node.node_id.clone();
        }
        if let Some(first) = self.nodes.first() {
            return first.node_id.clone();
        }
        "oxidite-gateway".to_string()
    }

    fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast_msg = Some((msg.into(), Instant::now() + Duration::from_secs(3)));
    }

    fn copy_text(&mut self, ctx: &egui::Context, text: &str, toast: &str) {
        ctx.copy_text(text.to_string());
        let owned = text.to_string();
        std::thread::spawn(move || {
            let _ = backend::copy_to_clipboard_blocking(&owned);
        });
        self.set_toast(toast);
    }

    fn spawn_bg<F>(&self, f: F)
    where
        F: FnOnce(mpsc::Sender<BgEvent>) + Send + 'static,
    {
        let tx = self.tx.clone();
        let ctx = self.ctx_ref.clone();
        std::thread::spawn(move || {
            f(tx);
            ctx.request_repaint();
        });
    }

    fn trigger_refresh(&mut self) {
        if self.refresh_in_flight {
            return;
        }
        self.refresh_in_flight = true;
        self.last_refresh = Instant::now();
        self.last_search_sent = self.search_query.clone();

        let gw_url = self.gateway_url.clone();
        let tok = self.state.current_token();
        let dev_off = self.devices_offset;
        let ses_off = self.sessions_offset;
        let nod_off = self.nodes_offset;
        let dev_revoked = self.device_filter == DeviceFilter::Revoked;
        let ses_state = match self.session_filter {
            SessionFilter::All => None,
            SessionFilter::Running => Some("running".to_string()),
            SessionFilter::Detached => Some("detached".to_string()),
        };
        let nod_healthy = self.node_filter == NodeFilter::Healthy;
        let q = self.search_query.clone();
        let active_tab = self.active_tab;

        self.spawn_bg(move |tx| {
            let healthy = backend::probe_gateway_http("/health")
                .map(|(c, _)| c == 200)
                .unwrap_or(false);
            let remote_url = backend::detect_tailscale_serve_url();
            if !healthy {
                let err = ApiClientError {
                    code: "OFFLINE".into(),
                    message: "Gateway is stopped. Flip the power toggle to start oxidited.".into(),
                    status: 0,
                };
                let _ = tx.send(BgEvent::GatewaySnapshot {
                    healthy: false,
                    remote_url,
                    devices: Err(err.clone()),
                    sessions: Err(err.clone()),
                    nodes: Err(err),
                });
                return;
            }
            let q_dev = if active_tab == ActiveTab::Devices {
                q.as_str()
            } else {
                ""
            };
            let q_ses = if active_tab == ActiveTab::Sessions {
                q.as_str()
            } else {
                ""
            };
            let q_nod = if active_tab == ActiveTab::Nodes {
                q.as_str()
            } else {
                ""
            };

            let devices = api_client::fetch_devices(
                &gw_url,
                tok.as_deref(),
                PAGE_LIMIT,
                dev_off,
                dev_revoked,
                q_dev,
            );
            let sessions = api_client::fetch_sessions(
                &gw_url,
                tok.as_deref(),
                PAGE_LIMIT,
                ses_off,
                ses_state.as_deref(),
                q_ses,
            );
            let nodes = api_client::fetch_nodes(
                &gw_url,
                tok.as_deref(),
                PAGE_LIMIT,
                nod_off,
                nod_healthy,
                q_nod,
            );
            let _ = tx.send(BgEvent::GatewaySnapshot {
                healthy: true,
                remote_url,
                devices,
                sessions,
                nodes,
            });
        });
    }

    fn trigger_toggle_gateway(&mut self) {
        if self.gateway_busy {
            return;
        }
        self.gateway_busy = true;
        let turning_off = self.gateway_running;
        let st = Arc::clone(&self.state);
        self.spawn_bg(move |tx| {
            let res = if turning_off {
                backend::stop_gateway_with_state(&st)
            } else {
                backend::start_gateway_with_state(&st)
            };
            let _ = tx.send(BgEvent::GatewayToggled(res));
        });
    }

    fn trigger_diagnostics(&mut self) {
        if self.diagnostics_busy {
            return;
        }
        self.diagnostics_busy = true;
        self.spawn_bg(move |tx| {
            let rep = backend::run_diagnostics_blocking();
            let _ = tx.send(BgEvent::DiagnosticsReady(rep));
        });
    }

    fn trigger_fix_diagnostic(&mut self, issue_id: String) {
        if self.fixing_issue_id.is_some() {
            return;
        }
        self.fixing_issue_id = Some(issue_id.clone());
        let st = Arc::clone(&self.state);
        self.spawn_bg(move |tx| {
            let res = backend::fix_diagnostic_issue_with_state(&issue_id, &st);
            let _ = tx.send(BgEvent::DiagnosticFixed(res));
        });
    }

    fn trigger_startup_query(&mut self) {
        if self.startup_busy {
            return;
        }
        self.spawn_bg(move |tx| {
            let s = backend::query_startup_task_blocking();
            let _ = tx.send(BgEvent::StartupStateReady(s));
        });
    }

    fn trigger_startup_toggle(&mut self, enabled: bool) {
        if self.startup_busy {
            return;
        }
        self.startup_busy = true;
        self.spawn_bg(move |tx| {
            let s = backend::set_startup_task_enabled_blocking(enabled);
            let _ = tx.send(BgEvent::StartupStateReady(s));
        });
    }

    fn trigger_startup_register(&mut self) {
        if self.startup_busy {
            return;
        }
        self.startup_busy = true;
        self.spawn_bg(move |tx| {
            let s = backend::register_startup_task_blocking();
            let _ = tx.send(BgEvent::StartupStateReady(s));
        });
    }

    fn trigger_open_phone_modal(&mut self) {
        self.show_phone_modal = true;
        self.phone_busy = true;
        self.phone_last_result = None;
        self.phone_qr_err = None;
        self.revoke_qr_if_unused(true);
        self.spawn_bg(move |tx| {
            let st = backend::inspect_phone_access_status();
            let _ = tx.send(BgEvent::PhoneStatusReady(st));
        });
    }

    fn trigger_enable_phone_access(&mut self) {
        if self.phone_busy {
            return;
        }
        self.phone_busy = true;
        self.phone_last_result = None;
        let st = Arc::clone(&self.state);
        self.spawn_bg(move |tx| {
            let res = backend::enable_phone_access_with_state(&st);
            let _ = tx.send(BgEvent::PhoneAccessEnabled(res));
        });
    }

    fn trigger_open_prereqs(&mut self) {
        self.show_prereq_modal = true;
        self.prereq_busy = true;
        self.prereq_log = None;
        self.spawn_bg(move |tx| {
            let rep = backend::check_prerequisites_blocking();
            let _ = tx.send(BgEvent::PrereqsReady(rep));
        });
    }

    fn trigger_install_prereqs(&mut self, targets: Vec<String>) {
        if self.prereq_busy || targets.is_empty() {
            return;
        }
        self.prereq_busy = true;
        self.spawn_bg(move |tx| {
            let res = backend::install_prerequisites_blocking(&targets);
            let _ = tx.send(BgEvent::PrereqsInstalled(res));
        });
    }

    fn revoke_qr_if_unused(&mut self, is_phone_modal: bool) {
        let slot = if is_phone_modal {
            self.phone_qr.take()
        } else {
            self.pair_qr.take()
        };
        if let Some(live) = slot
            && !live.disabled
            && let Some(gid) = live.grant_id
        {
            let gw = self.gateway_url.clone();
            let tok = self.state.current_token();
            self.spawn_bg(move |_| {
                let _ = api_client::revoke_device_grant(&gw, tok.as_deref(), &gid);
            });
        }
    }

    fn trigger_issue_qr(&mut self, for_phone_modal: bool) {
        self.revoke_qr_if_unused(for_phone_modal);
        if for_phone_modal {
            self.phone_qr_err = None;
        } else {
            self.show_pair_modal = true;
            self.pair_qr_busy = true;
            self.pair_qr_err = None;
        }

        let gw = self.gateway_url.clone();
        let tok = self.state.current_token();
        self.spawn_bg(move |tx| {
            let res = api_client::issue_device_grant(&gw, tok.as_deref(), QR_TTL_SECS);
            let _ = tx.send(BgEvent::QrIssued {
                for_phone_modal,
                result: res,
            });
        });
    }

    fn trigger_poll_qr(&mut self, grant_id: String) {
        let gw = self.gateway_url.clone();
        let tok = self.state.current_token();
        self.spawn_bg(move |tx| {
            let res = api_client::poll_device_grant_status(&gw, tok.as_deref(), &grant_id);
            let _ = tx.send(BgEvent::QrStatusPolled {
                grant_id,
                result: res,
            });
        });
    }

    fn trigger_measure_latency(&mut self) {
        if self.latency_busy {
            return;
        }
        self.latency_busy = true;
        self.latency_text = None;
        let gw = self.gateway_url.clone();
        self.spawn_bg(move |tx| {
            let res = api_client::measure_health_rtt_ms(&gw);
            let _ = tx.send(BgEvent::LatencyMeasured(res));
        });
    }

    fn build_live_qr(&self, grant: DeviceGrantResponse) -> LiveQrState {
        let base = self.preferred_url();
        let pair_url = if base.starts_with("https://") {
            format!("{base}/#pair={}", grant.grant)
        } else {
            grant
                .share_url
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("{base}/#pair={}", grant.grant))
        };
        let matrix = qr::encode_qr(&pair_url).ok();
        let ttl = grant.expires_in_secs.max(10);
        LiveQrState {
            grant_id: grant.grant_id,
            grant: grant.grant,
            pair_url,
            matrix,
            expires_at: Instant::now() + Duration::from_secs(ttl),
            last_polled: Instant::now(),
            consumed_device: None,
            disabled: false,
        }
    }

    fn drain_events(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                BgEvent::GatewaySnapshot {
                    healthy,
                    remote_url,
                    devices,
                    sessions,
                    nodes,
                } => {
                    self.refresh_in_flight = false;
                    self.gateway_running = healthy;
                    if remote_url.is_some() {
                        self.remote_url = remote_url;
                    }
                    if !healthy {
                        self.devices.clear();
                        self.sessions.clear();
                        self.nodes.clear();
                        self.devices_total = 0;
                        self.sessions_total = 0;
                        self.nodes_total = 0;
                        continue;
                    }

                    let mut first_err: Option<ApiClientError> = None;
                    match devices {
                        Ok(env) => {
                            self.devices = env.items;
                            self.devices_total = env.total;
                            self.devices_offset = env.offset;
                            self.devices_has_more = env.has_more;
                        }
                        Err(e) => first_err = Some(e),
                    }
                    match sessions {
                        Ok(env) => {
                            self.sessions = env.items;
                            self.sessions_total = env.total;
                            self.sessions_offset = env.offset;
                            self.sessions_has_more = env.has_more;
                        }
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                    }
                    match nodes {
                        Ok(env) => {
                            self.nodes = env.items;
                            self.nodes_total = env.total;
                            self.nodes_offset = env.offset;
                            self.nodes_has_more = env.has_more;
                        }
                        Err(e) => {
                            if first_err.is_none() {
                                first_err = Some(e);
                            }
                        }
                    }

                    if let Some(e) = first_err {
                        self.error_banner = Some((e.code, e.message));
                    } else {
                        self.error_banner = None;
                    }

                    if !self
                        .sessions
                        .iter()
                        .any(|s| Some(s.id.as_str()) == self.selected_session_id.as_deref())
                    {
                        self.selected_session_id = self.sessions.first().map(|s| s.id.clone());
                    }
                    if !self
                        .devices
                        .iter()
                        .any(|d| Some(d.device_id.as_str()) == self.selected_device_id.as_deref())
                    {
                        self.selected_device_id = self.devices.first().map(|d| d.device_id.clone());
                    }
                    if !self
                        .nodes
                        .iter()
                        .any(|n| Some(n.node_id.as_str()) == self.selected_node_id.as_deref())
                    {
                        self.selected_node_id = self.nodes.first().map(|n| n.node_id.clone());
                    }
                }
                BgEvent::GatewayToggled(res) => {
                    self.gateway_busy = false;
                    if res.ok {
                        self.error_banner = None;
                        self.set_toast(res.message);
                    } else {
                        self.error_banner = Some(("GATEWAY_TOGGLE".into(), res.message));
                    }
                    self.trigger_refresh();
                    self.trigger_diagnostics();
                }
                BgEvent::DiagnosticsReady(rep) => {
                    self.diagnostics_busy = false;
                    self.gateway_running = rep.gateway_running;
                    if rep.remote_url.is_some() {
                        self.remote_url = rep.remote_url.clone();
                    }
                    self.diagnostics = Some(rep);
                }
                BgEvent::DiagnosticFixed(res) => {
                    self.fixing_issue_id = None;
                    self.last_fix_log = Some(if res.output.trim().is_empty() {
                        res.message.clone()
                    } else {
                        format!("{}\n{}", res.message, res.output)
                    });
                    if !res.ok {
                        self.error_banner = Some(("FIX_FAILED".into(), res.message));
                    } else {
                        self.set_toast(res.message);
                    }
                    self.trigger_refresh();
                    self.trigger_diagnostics();
                }
                BgEvent::StartupStateReady(st) => {
                    self.startup_busy = false;
                    self.startup_task = Some(st);
                }
                BgEvent::PhoneStatusReady(st) => {
                    self.phone_busy = false;
                    if st.tailscale_serve_url.is_some() {
                        self.remote_url = st.tailscale_serve_url.clone();
                    }
                    let ready = st.ready;
                    self.phone_status = Some(st);
                    if ready {
                        self.trigger_issue_qr(true);
                    }
                }
                BgEvent::PhoneAccessEnabled(res) => {
                    self.phone_busy = false;
                    if res.remote_url.is_some() {
                        self.remote_url = res.remote_url.clone();
                    }
                    let ready = res.status.ready;
                    self.phone_status = Some(res.status.clone());
                    self.phone_last_result = Some(res);
                    self.trigger_refresh();
                    self.trigger_diagnostics();
                    if ready {
                        self.trigger_issue_qr(true);
                    }
                }
                BgEvent::PrereqsReady(rep) => {
                    self.prereq_busy = false;
                    self.prereqs = Some(rep);
                }
                BgEvent::PrereqsInstalled(res) => {
                    self.prereq_busy = false;
                    self.prereq_log = Some(if res.output.trim().is_empty() {
                        res.message
                    } else {
                        format!("{}\n{}", res.message, res.output)
                    });
                    self.trigger_open_prereqs();
                }
                BgEvent::QrIssued {
                    for_phone_modal,
                    result,
                } => {
                    if !for_phone_modal {
                        self.pair_qr_busy = false;
                    }
                    match result {
                        Ok(grant) => {
                            let live = self.build_live_qr(grant);
                            if for_phone_modal {
                                self.phone_qr = Some(live);
                                self.phone_qr_err = None;
                            } else {
                                self.pair_qr = Some(live);
                                self.pair_qr_err = None;
                            }
                        }
                        Err(e) => {
                            if for_phone_modal {
                                self.phone_qr_err = Some(e.to_string());
                            } else {
                                self.pair_qr_err = Some(e.to_string());
                            }
                        }
                    }
                }
                BgEvent::QrStatusPolled { grant_id, result } => {
                    if let Ok(st) = result {
                        let handle_slot = |slot: &mut Option<LiveQrState>| -> (bool, bool) {
                            let Some(live) = slot.as_mut() else {
                                return (false, false);
                            };
                            if live.grant_id.as_deref() != Some(grant_id.as_str()) {
                                return (false, false);
                            }
                            if st.status == "consumed" {
                                live.disabled = true;
                                live.consumed_device = st.device_label.clone();
                                live.pair_url =
                                    "(Redeemed — single-use QR permanently disabled)".into();
                                live.grant = "(Redeemed)".into();
                                live.matrix = None;
                                return (true, false);
                            }
                            if st.status == "expired" {
                                return (false, true);
                            }
                            (false, false)
                        };

                        let (c1, e1) = handle_slot(&mut self.pair_qr);
                        let (c2, e2) = handle_slot(&mut self.phone_qr);
                        if c1 || c2 {
                            self.set_toast("Device paired — QR code disabled");
                            self.trigger_refresh();
                        }
                        if e1 && self.show_pair_modal {
                            self.trigger_issue_qr(false);
                        }
                        if e2 && self.show_phone_modal {
                            self.trigger_issue_qr(true);
                        }
                    }
                }
                BgEvent::LatencyMeasured(res) => {
                    self.latency_busy = false;
                    self.latency_text = Some(match res {
                        Ok(ms) => (true, format!("{ms} ms (HTTP /health loopback)")),
                        Err(e) => (false, e.message),
                    });
                }
                BgEvent::MutationFinished { ok_msg, err } => {
                    if let Some(m) = ok_msg {
                        self.set_toast(m);
                        self.error_banner = None;
                    }
                    if let Some(e) = err {
                        self.error_banner = Some((e.code, e.message));
                    }
                    self.trigger_refresh();
                }
            }
        }
    }

    fn tick_timers(&mut self, ctx: &egui::Context) {
        if let Some((_, exp)) = &self.toast_msg
            && Instant::now() >= *exp
        {
            self.toast_msg = None;
        }

        if self.last_refresh.elapsed() >= Duration::from_secs(5) && !self.refresh_in_flight {
            self.trigger_refresh();
        }

        let mut regen_pair = false;
        let mut poll_pair_id: Option<String> = None;
        if self.show_pair_modal
            && let Some(live) = self.pair_qr.as_mut()
            && !live.disabled
        {
            if Instant::now() >= live.expires_at {
                regen_pair = true;
            } else if live.last_polled.elapsed() >= Duration::from_secs(2) {
                live.last_polled = Instant::now();
                poll_pair_id = live.grant_id.clone();
            }
        }
        if regen_pair {
            self.trigger_issue_qr(false);
        } else if let Some(gid) = poll_pair_id {
            self.trigger_poll_qr(gid);
        }

        let mut regen_phone = false;
        let mut poll_phone_id: Option<String> = None;
        if self.show_phone_modal
            && let Some(live) = self.phone_qr.as_mut()
            && !live.disabled
        {
            if Instant::now() >= live.expires_at {
                regen_phone = true;
            } else if live.last_polled.elapsed() >= Duration::from_secs(2) {
                live.last_polled = Instant::now();
                poll_phone_id = live.grant_id.clone();
            }
        }
        if regen_phone {
            self.trigger_issue_qr(true);
        } else if let Some(gid) = poll_phone_id {
            self.trigger_poll_qr(gid);
        }

        let repaint_after = if self.show_pair_modal || self.show_phone_modal {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(5)
        };
        ctx.request_repaint_after(repaint_after);
    }

    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.rename_device_id = None;
            }
            return;
        }
        ctx.input(|i| {
            if i.key_pressed(Key::Escape) {
                if self.show_pair_modal {
                    self.show_pair_modal = false;
                }
                if self.show_phone_modal {
                    self.show_phone_modal = false;
                }
                if self.show_prereq_modal {
                    self.show_prereq_modal = false;
                }
            }
            if !self.show_pair_modal && !self.show_phone_modal && !self.show_prereq_modal {
                if i.key_pressed(Key::Num1) {
                    self.active_tab = ActiveTab::Devices;
                } else if i.key_pressed(Key::Num2) {
                    self.active_tab = ActiveTab::Sessions;
                } else if i.key_pressed(Key::Num3) {
                    self.active_tab = ActiveTab::Nodes;
                } else if i.key_pressed(Key::Num4) {
                    self.active_tab = ActiveTab::Diagnostics;
                }
            }
        });
    }

    fn render_top_bar(&mut self, ctx: &egui::Context, p: &Palette) {
        egui::TopBottomPanel::top("topbar")
            .exact_height(54.0)
            .frame(
                Frame::new()
                    .fill(p.bg_topbar)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(Margin::symmetric(16, 10)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    let switch_size = Vec2::new(40.0, 22.0);
                    let (rect, resp) = ui.allocate_exact_size(switch_size, Sense::click());
                    let bg = if self.gateway_running {
                        p.green
                    } else {
                        p.switch_track
                    };
                    ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(11),
                        Stroke::new(
                            1.0_f32,
                            if self.gateway_running {
                                p.green
                            } else {
                                p.border
                            },
                        ),
                        StrokeKind::Inside,
                    );
                    let knob_x = if self.gateway_running {
                        rect.max.x - 11.0
                    } else {
                        rect.min.x + 11.0
                    };
                    ui.painter().circle_filled(
                        Pos2::new(knob_x, rect.center().y),
                        7.5,
                        Color32::WHITE,
                    );
                    if resp
                        .on_hover_text("Start or stop oxidited gateway")
                        .clicked()
                    {
                        self.trigger_toggle_gateway();
                    }

                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(
                            RichText::new(self.gateway_title())
                                .size(14.5)
                                .strong()
                                .color(p.text),
                        );
                        let (status_txt, status_col) = if self.gateway_busy {
                            ("Updating gateway...", p.amber)
                        } else if self.gateway_running {
                            ("Running", p.green)
                        } else {
                            ("Disconnected", p.text_muted)
                        };
                        ui.label(RichText::new(status_txt).size(11.5).color(status_col));
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let theme_lbl = if self.dark_mode { "Light" } else { "Dark" };
                        if styled_button(ui, theme_lbl, p.bg_btn, p.text, p.border).clicked() {
                            self.dark_mode = !self.dark_mode;
                            backend::save_theme_is_dark(self.dark_mode);
                            apply_visuals(ctx, self.dark_mode);
                        }

                        if styled_button(ui, "Diagnostics", p.bg_btn, p.text, p.border).clicked() {
                            self.active_tab = ActiveTab::Diagnostics;
                            self.trigger_diagnostics();
                        }

                        if styled_button(ui, "Copy URL", p.bg_btn, p.text, p.border).clicked() {
                            let url = self.preferred_url();
                            self.copy_text(ctx, &url, "Copied gateway URL");
                        }

                        if let Some((ref msg, _)) = self.toast_msg {
                            ui.label(RichText::new(msg).size(12.0).color(p.green).strong());
                        }
                    });
                });
            });
    }

    fn render_error_banner(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some((code, msg)) = self.error_banner.clone() else {
            return;
        };
        egui::TopBottomPanel::top("error_banner")
            .frame(
                Frame::new()
                    .fill(p.red_soft)
                    .stroke(Stroke::new(1.0_f32, p.red))
                    .inner_margin(Margin::symmetric(16, 8)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    Frame::new()
                        .fill(p.red)
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(Margin::symmetric(6, 2))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(&code)
                                    .size(10.5)
                                    .monospace()
                                    .strong()
                                    .color(Color32::WHITE),
                            );
                        });
                    ui.add_space(6.0);
                    ui.label(RichText::new(&msg).size(12.5).color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if styled_button(ui, "Dismiss", p.bg_btn, p.text, p.border).clicked() {
                            self.error_banner = None;
                        }
                        if styled_button(ui, "Retry", p.bg_btn, p.text, p.border).clicked() {
                            self.error_banner = None;
                            self.trigger_refresh();
                        }
                    });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, p: &Palette) {
        egui::SidePanel::left("sidebar")
            .exact_width(242.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.bg_sidebar)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(Margin::same(12)),
            )
            .show(ctx, |ui| {
                let ql_frame = Frame::new()
                    .fill(p.bg_card)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(11));
                let ql = ql_frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("Launch Terminal")
                                    .size(13.5)
                                    .strong()
                                    .color(p.text),
                            );
                            ui.label(
                                RichText::new("Open workspace in browser")
                                    .size(11.5)
                                    .color(p.text_muted),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new("->").size(15.0).strong().color(p.accent));
                        });
                    });
                });
                if ql.response.interact(Sense::click()).clicked() {
                    let url = self.preferred_url();
                    if let Err(e) = backend::open_url_in_default_browser(&url) {
                        self.error_banner = Some(("OPEN_BROWSER".into(), e));
                    }
                }

                ui.add_space(12.0);

                let issue_count = self
                    .diagnostics
                    .as_ref()
                    .map(|d| d.checks.iter().filter(|c| c.status != "ok").count())
                    .unwrap_or(0);

                let nav_items = [
                    (ActiveTab::Devices, "Devices", self.devices_total),
                    (ActiveTab::Sessions, "Sessions", self.sessions_total),
                    (ActiveTab::Nodes, "Cluster Nodes", self.nodes_total),
                    (ActiveTab::Diagnostics, "Troubleshooter", issue_count),
                ];

                for (tab, label, count) in nav_items {
                    let active = self.active_tab == tab;
                    let fill = if active {
                        p.bg_card_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    let stroke = if active {
                        Stroke::new(1.0_f32, p.accent)
                    } else {
                        Stroke::NONE
                    };
                    let btn = Frame::new()
                        .fill(fill)
                        .stroke(stroke)
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(label).size(13.5).strong().color(if active {
                                        p.text
                                    } else {
                                        p.text_secondary
                                    }),
                                );
                                if count > 0 {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.label(
                                            RichText::new(count.to_string())
                                                .size(11.5)
                                                .strong()
                                                .color(if active {
                                                    p.accent
                                                } else {
                                                    p.text_muted
                                                }),
                                        );
                                    });
                                }
                            });
                        });
                    if btn.response.interact(Sense::click()).clicked() {
                        self.active_tab = tab;
                        if tab == ActiveTab::Diagnostics && self.diagnostics.is_none() {
                            self.trigger_diagnostics();
                        }
                    }
                    ui.add_space(4.0);
                }

                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 7.0;

                    if full_width_button(ui, "Setup Prerequisites", p.bg_btn, p.text, p.border)
                        .clicked()
                    {
                        self.trigger_open_prereqs();
                    }

                    if full_width_button(ui, "Pair New Device (QR)", p.bg_btn, p.text, p.border)
                        .clicked()
                    {
                        self.trigger_issue_qr(false);
                    }

                    if full_width_button(
                        ui,
                        "Enable Phone Access (QR)",
                        p.accent,
                        p.accent_text,
                        p.accent,
                    )
                    .clicked()
                    {
                        self.trigger_open_phone_modal();
                    }

                    #[cfg(windows)]
                    {
                        Frame::new()
                            .fill(p.bg_card)
                            .stroke(Stroke::new(1.0_f32, p.border_subtle))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new("Windows logon startup")
                                                .size(12.0)
                                                .strong()
                                                .color(p.text),
                                        );
                                        let sub = match &self.startup_task {
                                            None => "Checking...".to_string(),
                                            Some(_) if self.startup_busy => {
                                                "Updating...".to_string()
                                            }
                                            Some(st) if st.exists => {
                                                format!("Task: {}", st.raw_state)
                                            }
                                            Some(_) => "Not registered".to_string(),
                                        };
                                        ui.label(RichText::new(sub).size(11.0).color(p.text_muted));
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(st) = self.startup_task.clone() {
                                            if st.exists {
                                                let lbl = if st.enabled { "ON" } else { "OFF" };
                                                let (bf, bt) = if st.enabled {
                                                    (p.green_soft, p.green)
                                                } else {
                                                    (p.bg_btn, p.text_secondary)
                                                };
                                                if styled_button(ui, lbl, bf, bt, p.border)
                                                    .clicked()
                                                {
                                                    self.trigger_startup_toggle(!st.enabled);
                                                }
                                            } else if styled_button(
                                                ui, "Register", p.bg_btn, p.text, p.border,
                                            )
                                            .clicked()
                                            {
                                                self.trigger_startup_register();
                                            }
                                        }
                                    });
                                });
                            });
                    }
                });
            });
    }

    fn render_list_column(&mut self, ctx: &egui::Context, p: &Palette) {
        egui::SidePanel::left("list_pane")
            .exact_width(286.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.bg_list)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .inner_margin(Margin::same(14)),
            )
            .show(ctx, |ui| {
                let title = match self.active_tab {
                    ActiveTab::Devices => "Devices",
                    ActiveTab::Sessions => "Sessions",
                    ActiveTab::Nodes => "Cluster Nodes",
                    ActiveTab::Diagnostics => "Troubleshooter",
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).size(18.0).strong().color(p.text));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if styled_button(ui, "Refresh", p.bg_btn, p.text, p.border).clicked() {
                            if self.active_tab == ActiveTab::Diagnostics {
                                self.trigger_diagnostics();
                            } else {
                                self.trigger_refresh();
                            }
                        }
                    });
                });

                ui.add_space(10.0);

                if self.active_tab != ActiveTab::Diagnostics {
                    let resp = ui.add_sized(
                        Vec2::new(ui.available_width(), 30.0),
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("Search...")
                            .margin(Margin::symmetric(8, 6)),
                    );
                    if resp.changed() && self.search_query != self.last_search_sent {
                        self.devices_offset = 0;
                        self.sessions_offset = 0;
                        self.nodes_offset = 0;
                        self.trigger_refresh();
                    }
                    ui.add_space(8.0);

                    ui.horizontal_wrapped(|ui| match self.active_tab {
                        ActiveTab::Sessions => {
                            for (val, lbl) in [
                                (SessionFilter::All, "All"),
                                (SessionFilter::Running, "Running"),
                                (SessionFilter::Detached, "Detached"),
                            ] {
                                if filter_pill(ui, lbl, self.session_filter == val, p).clicked() {
                                    self.session_filter = val;
                                    self.sessions_offset = 0;
                                    self.trigger_refresh();
                                }
                            }
                        }
                        ActiveTab::Devices => {
                            for (val, lbl) in [
                                (DeviceFilter::Active, "Active"),
                                (DeviceFilter::Revoked, "Revoked"),
                            ] {
                                if filter_pill(ui, lbl, self.device_filter == val, p).clicked() {
                                    self.device_filter = val;
                                    self.devices_offset = 0;
                                    self.trigger_refresh();
                                }
                            }
                        }
                        ActiveTab::Nodes => {
                            for (val, lbl) in
                                [(NodeFilter::All, "All"), (NodeFilter::Healthy, "Healthy")]
                            {
                                if filter_pill(ui, lbl, self.node_filter == val, p).clicked() {
                                    self.node_filter = val;
                                    self.nodes_offset = 0;
                                    self.trigger_refresh();
                                }
                            }
                        }
                        ActiveTab::Diagnostics => {}
                    });
                    ui.add_space(8.0);
                }

                let list_h = (ui.available_height() - 42.0).max(120.0);
                ScrollArea::vertical()
                    .max_height(list_h)
                    .show(ui, |ui| match self.active_tab {
                        ActiveTab::Sessions => {
                            if self.sessions.is_empty() {
                                ui.label(
                                    RichText::new(if self.gateway_running {
                                        "No active sessions found."
                                    } else {
                                        "Gateway is offline."
                                    })
                                    .color(p.text_muted),
                                );
                            } else {
                                let items = self.sessions.clone();
                                for s in items {
                                    let selected =
                                        self.selected_session_id.as_deref() == Some(s.id.as_str());
                                    let dot = if s.is_running() {
                                        p.green
                                    } else {
                                        p.text_muted
                                    };
                                    let sub = s
                                        .cwd
                                        .as_deref()
                                        .filter(|c| !c.trim().is_empty())
                                        .unwrap_or(&s.id);
                                    if list_row(ui, &s.display_name(), sub, dot, selected, p)
                                        .clicked()
                                    {
                                        self.selected_session_id = Some(s.id);
                                        self.confirm_kill_session_id = None;
                                    }
                                    ui.add_space(5.0);
                                }
                            }
                        }
                        ActiveTab::Devices => {
                            if self.devices.is_empty() {
                                ui.label(
                                    RichText::new("No paired devices found.").color(p.text_muted),
                                );
                            } else {
                                let items = self.devices.clone();
                                for d in items {
                                    let selected = self.selected_device_id.as_deref()
                                        == Some(d.device_id.as_str());
                                    let dot = if d.revoked { p.red } else { p.green };
                                    let short_id: String = d.device_id.chars().take(12).collect();
                                    let sub = format!("{short_id}... · {}", d.user_id);
                                    if list_row(ui, &d.label, &sub, dot, selected, p).clicked() {
                                        self.selected_device_id = Some(d.device_id);
                                        self.rename_device_id = None;
                                        self.confirm_revoke_device_id = None;
                                    }
                                    ui.add_space(5.0);
                                }
                            }
                        }
                        ActiveTab::Nodes => {
                            if self.nodes.is_empty() {
                                ui.label(
                                    RichText::new("No cluster nodes reported.").color(p.text_muted),
                                );
                            } else {
                                let items = self.nodes.clone();
                                for n in items {
                                    let selected = self.selected_node_id.as_deref()
                                        == Some(n.node_id.as_str());
                                    let title = if n.is_self {
                                        format!("{} (self)", n.node_id)
                                    } else {
                                        n.node_id.clone()
                                    };
                                    let dot = if n.healthy { p.green } else { p.red };
                                    if list_row(ui, &title, &n.peer_url, dot, selected, p).clicked()
                                    {
                                        self.selected_node_id = Some(n.node_id);
                                    }
                                    ui.add_space(5.0);
                                }
                            }
                        }
                        ActiveTab::Diagnostics => {
                            if let Some(ref rep) = self.diagnostics {
                                for c in &rep.checks {
                                    let dot = match c.status.as_str() {
                                        "ok" => p.green,
                                        "warn" => p.amber,
                                        _ => p.red,
                                    };
                                    let _ = list_row(ui, &c.title, &c.summary, dot, false, p);
                                    ui.add_space(5.0);
                                }
                            } else {
                                ui.label(
                                    RichText::new("Running system checks...").color(p.text_muted),
                                );
                            }
                        }
                    });

                if self.active_tab != ActiveTab::Diagnostics {
                    let (total, offset, shown, has_more) = match self.active_tab {
                        ActiveTab::Sessions => (
                            self.sessions_total,
                            self.sessions_offset,
                            self.sessions.len(),
                            self.sessions_has_more,
                        ),
                        ActiveTab::Devices => (
                            self.devices_total,
                            self.devices_offset,
                            self.devices.len(),
                            self.devices_has_more,
                        ),
                        ActiveTab::Nodes => (
                            self.nodes_total,
                            self.nodes_offset,
                            self.nodes.len(),
                            self.nodes_has_more,
                        ),
                        ActiveTab::Diagnostics => (0, 0, 0, false),
                    };

                    if total > 0 {
                        ui.separator();
                        ui.horizontal(|ui| {
                            let start = offset + 1;
                            let end = (offset + shown).min(total);
                            ui.label(
                                RichText::new(format!("Showing {start}-{end} of {total}"))
                                    .size(11.5)
                                    .color(p.text_muted),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add_enabled_ui(has_more, |ui| {
                                    if styled_button(ui, "Next", p.bg_btn, p.text, p.border)
                                        .clicked()
                                    {
                                        match self.active_tab {
                                            ActiveTab::Sessions => {
                                                self.sessions_offset += PAGE_LIMIT
                                            }
                                            ActiveTab::Devices => self.devices_offset += PAGE_LIMIT,
                                            ActiveTab::Nodes => self.nodes_offset += PAGE_LIMIT,
                                            ActiveTab::Diagnostics => {}
                                        }
                                        self.trigger_refresh();
                                    }
                                });
                                ui.add_enabled_ui(offset > 0, |ui| {
                                    if styled_button(ui, "Prev", p.bg_btn, p.text, p.border)
                                        .clicked()
                                    {
                                        match self.active_tab {
                                            ActiveTab::Sessions => {
                                                self.sessions_offset =
                                                    self.sessions_offset.saturating_sub(PAGE_LIMIT)
                                            }
                                            ActiveTab::Devices => {
                                                self.devices_offset =
                                                    self.devices_offset.saturating_sub(PAGE_LIMIT)
                                            }
                                            ActiveTab::Nodes => {
                                                self.nodes_offset =
                                                    self.nodes_offset.saturating_sub(PAGE_LIMIT)
                                            }
                                            ActiveTab::Diagnostics => {}
                                        }
                                        self.trigger_refresh();
                                    }
                                });
                            });
                        });
                    }
                }
            });
    }

    fn render_detail_pane(&mut self, ctx: &egui::Context, p: &Palette) {
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.bg_detail)
                    .inner_margin(Margin::same(24)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical().show(ui, |ui| match self.active_tab {
                    ActiveTab::Sessions => self.render_session_detail(ui, p),
                    ActiveTab::Devices => self.render_device_detail(ui, p),
                    ActiveTab::Nodes => self.render_node_detail(ui, p),
                    ActiveTab::Diagnostics => self.render_diagnostics_detail(ui, p),
                });
            });
    }

    fn render_session_detail(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.gateway_running {
            self.render_offline_card(ui, p);
            return;
        }
        let selected = self
            .sessions
            .iter()
            .find(|s| Some(s.id.as_str()) == self.selected_session_id.as_deref())
            .cloned();

        let Some(s) = selected else {
            section_card(ui, "Sessions", p, |ui| {
                ui.label(
                    RichText::new("No active terminal sessions yet. Launch the terminal workspace in your browser to start a shell or SSH session.")
                        .color(p.text_secondary),
                );
                ui.add_space(10.0);
                if styled_button(
                    ui,
                    "Open Terminal in Browser",
                    p.accent,
                    p.accent_text,
                    p.accent,
                )
                .clicked()
                {
                    let _ = backend::open_url_in_default_browser(&self.preferred_url());
                }
            });
            ui.add_space(16.0);
            self.render_latency_card(ui, p);
            return;
        };

        ui.label(
            RichText::new(s.display_name())
                .size(22.0)
                .strong()
                .color(p.text),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!("{} · {}", s.state_label(), s.id))
                .size(12.5)
                .monospace()
                .color(p.text_muted),
        );
        ui.add_space(16.0);

        section_card(ui, "Session Details", p, |ui| {
            kv_row(ui, "Session ID", &s.id, p);
            kv_row(ui, "Status", &s.state_label(), p);
            kv_row(ui, "Workspace", s.workspace.as_deref().unwrap_or("—"), p);
            kv_row(ui, "Directory", s.cwd.as_deref().unwrap_or("—"), p);
            kv_row(
                ui,
                "Active Agent",
                s.agent_label
                    .as_deref()
                    .or(s.active_agent.as_deref())
                    .unwrap_or("None"),
                p,
            );
            kv_row(
                ui,
                "Owner Node",
                s.owner_node_id.as_deref().unwrap_or("local"),
                p,
            );
        });

        ui.add_space(14.0);

        section_card(ui, "Controls", p, |ui| {
            ui.horizontal_wrapped(|ui| {
                if styled_button(ui, "Open in Browser", p.accent, p.accent_text, p.accent).clicked()
                {
                    let url = format!("{}/#session={}", self.preferred_url(), s.id);
                    let _ = backend::open_url_in_default_browser(&url);
                }

                if styled_button(ui, "Suspend", p.bg_btn, p.text, p.border).clicked() {
                    let gw = self.gateway_url.clone();
                    let tok = self.state.current_token();
                    let sid = s.id.clone();
                    self.spawn_bg(move |tx| {
                        let res = api_client::suspend_session(&gw, tok.as_deref(), &sid);
                        let _ = tx.send(BgEvent::MutationFinished {
                            ok_msg: res.is_ok().then(|| "Session suspended".into()),
                            err: res.err(),
                        });
                    });
                }

                let confirming = self.confirm_kill_session_id.as_deref() == Some(s.id.as_str());
                if confirming {
                    if styled_button(ui, "Confirm Kill Session", p.red, Color32::WHITE, p.red)
                        .clicked()
                    {
                        self.confirm_kill_session_id = None;
                        let gw = self.gateway_url.clone();
                        let tok = self.state.current_token();
                        let sid = s.id.clone();
                        self.spawn_bg(move |tx| {
                            let res = api_client::kill_session(&gw, tok.as_deref(), &sid);
                            let _ = tx.send(BgEvent::MutationFinished {
                                ok_msg: res.is_ok().then(|| "Session killed".into()),
                                err: res.err(),
                            });
                        });
                    }
                    if styled_button(ui, "Cancel", p.bg_btn, p.text, p.border).clicked() {
                        self.confirm_kill_session_id = None;
                    }
                } else if styled_button(ui, "Kill Session", p.red_soft, p.red, p.red).clicked() {
                    self.confirm_kill_session_id = Some(s.id.clone());
                }
            });
        });

        ui.add_space(16.0);
        self.render_latency_card(ui, p);
    }

    fn render_device_detail(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.gateway_running {
            self.render_offline_card(ui, p);
            return;
        }
        let selected = self
            .devices
            .iter()
            .find(|d| Some(d.device_id.as_str()) == self.selected_device_id.as_deref())
            .cloned();

        let Some(d) = selected else {
            section_card(ui, "Paired Devices", p, |ui| {
                ui.label(
                    RichText::new("No paired devices yet. Click 'Pair New Device (QR)' to pair your phone or another laptop without touching gateway.token.")
                        .color(p.text_secondary),
                );
                ui.add_space(10.0);
                if styled_button(
                    ui,
                    "Pair New Device (QR)",
                    p.accent,
                    p.accent_text,
                    p.accent,
                )
                .clicked()
                {
                    self.trigger_issue_qr(false);
                }
            });
            return;
        };

        ui.label(RichText::new(&d.label).size(22.0).strong().color(p.text));
        ui.add_space(4.0);
        ui.label(
            RichText::new(format!(
                "{} · {}",
                if d.revoked { "Revoked" } else { "Active" },
                d.device_id
            ))
            .size(12.5)
            .monospace()
            .color(if d.revoked { p.red } else { p.text_muted }),
        );
        ui.add_space(16.0);

        section_card(ui, "Device Details", p, |ui| {
            kv_row(ui, "Label", &d.label, p);
            kv_row(ui, "Device ID", &d.device_id, p);
            kv_row(ui, "User", &d.user_id, p);
            kv_row(
                ui,
                "Status",
                if d.revoked { "Revoked" } else { "Active" },
                p,
            );
            kv_row(ui, "Paired", &format_relative_secs(d.created_at_secs), p);
            let seen = d
                .last_seen_at_secs
                .map(format_relative_secs)
                .unwrap_or_else(|| "Never".into());
            kv_row(ui, "Last Seen", &seen, p);
        });

        ui.add_space(14.0);

        section_card(ui, "Device Controls", p, |ui| {
            let is_renaming = self.rename_device_id.as_deref() == Some(d.device_id.as_str());
            if is_renaming {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.rename_draft)
                            .desired_width(240.0)
                            .hint_text("New device name"),
                    );
                    if styled_button(ui, "Save", p.accent, p.accent_text, p.accent).clicked() {
                        let clean = self.rename_draft.trim().to_string();
                        if !clean.is_empty() {
                            let gw = self.gateway_url.clone();
                            let tok = self.state.current_token();
                            let did = d.device_id.clone();
                            self.spawn_bg(move |tx| {
                                let res =
                                    api_client::rename_device(&gw, tok.as_deref(), &did, &clean);
                                let _ = tx.send(BgEvent::MutationFinished {
                                    ok_msg: res.is_ok().then(|| "Device renamed".into()),
                                    err: res.err(),
                                });
                            });
                        }
                        self.rename_device_id = None;
                    }
                    if styled_button(ui, "Cancel", p.bg_btn, p.text, p.border).clicked() {
                        self.rename_device_id = None;
                    }
                });
                ui.add_space(8.0);
            }

            ui.horizontal_wrapped(|ui| {
                if styled_button(
                    ui,
                    "Pair New Device (QR)",
                    p.accent,
                    p.accent_text,
                    p.accent,
                )
                .clicked()
                {
                    self.trigger_issue_qr(false);
                }

                if !d.revoked
                    && !is_renaming
                    && styled_button(ui, "Rename", p.bg_btn, p.text, p.border).clicked()
                {
                    self.rename_device_id = Some(d.device_id.clone());
                    self.rename_draft = d.label.clone();
                }

                if !d.revoked {
                    let confirming =
                        self.confirm_revoke_device_id.as_deref() == Some(d.device_id.as_str());
                    if confirming {
                        if styled_button(ui, "Confirm Revoke", p.red, Color32::WHITE, p.red)
                            .clicked()
                        {
                            self.confirm_revoke_device_id = None;
                            let gw = self.gateway_url.clone();
                            let tok = self.state.current_token();
                            let did = d.device_id.clone();
                            self.spawn_bg(move |tx| {
                                let res = api_client::revoke_device(&gw, tok.as_deref(), &did);
                                let _ = tx.send(BgEvent::MutationFinished {
                                    ok_msg: res.is_ok().then(|| "Device revoked".into()),
                                    err: res.err(),
                                });
                            });
                        }
                        if styled_button(ui, "Cancel", p.bg_btn, p.text, p.border).clicked() {
                            self.confirm_revoke_device_id = None;
                        }
                    } else if styled_button(ui, "Revoke Device", p.red_soft, p.red, p.red).clicked()
                    {
                        self.confirm_revoke_device_id = Some(d.device_id.clone());
                    }
                }
            });
        });
    }

    fn render_node_detail(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if !self.gateway_running {
            self.render_offline_card(ui, p);
            return;
        }
        let selected = self
            .nodes
            .iter()
            .find(|n| Some(n.node_id.as_str()) == self.selected_node_id.as_deref())
            .cloned();

        let Some(n) = selected else {
            section_card(ui, "Cluster Nodes", p, |ui| {
                ui.label(RichText::new("No cluster nodes reported.").color(p.text_muted));
            });
            return;
        };

        ui.label(RichText::new(&n.node_id).size(22.0).strong().color(p.text));
        ui.add_space(12.0);
        section_card(ui, "Node Overview", p, |ui| {
            kv_row(ui, "Node ID", &n.node_id, p);
            kv_row(ui, "Peer URL", &n.peer_url, p);
            kv_row(
                ui,
                "Role",
                if n.is_self {
                    "Local Gateway (Self)"
                } else {
                    "Remote Peer"
                },
                p,
            );
            kv_row(
                ui,
                "Health",
                if n.healthy { "Healthy" } else { "Unreachable" },
                p,
            );
            kv_row(
                ui,
                "Private Tailscale URL",
                self.remote_url.as_deref().unwrap_or("Not configured"),
                p,
            );
        });
        ui.add_space(16.0);
        self.render_latency_card(ui, p);
    }

    fn render_diagnostics_detail(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("System Diagnostics")
                    .size(22.0)
                    .strong()
                    .color(p.text),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if styled_button(
                    ui,
                    if self.diagnostics_busy {
                        "Checking..."
                    } else {
                        "Re-run Checks"
                    },
                    p.accent,
                    p.accent_text,
                    p.accent,
                )
                .clicked()
                {
                    self.trigger_diagnostics();
                }
            });
        });
        ui.add_space(14.0);

        if let Some(rep) = self.diagnostics.clone() {
            for c in rep.checks {
                let (badge_bg, badge_fg, badge_txt) = match c.status.as_str() {
                    "ok" => (p.green_soft, p.green, "OK"),
                    "warn" => (p.amber_soft, p.amber, "WARN"),
                    _ => (p.red_soft, p.red, "ERROR"),
                };
                Frame::new()
                    .fill(p.bg_card)
                    .stroke(Stroke::new(1.0_f32, p.border_subtle))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    pill_badge(ui, badge_txt, badge_bg, badge_fg);
                                    ui.label(
                                        RichText::new(&c.title).size(14.0).strong().color(p.text),
                                    );
                                });
                                ui.add_space(3.0);
                                ui.label(
                                    RichText::new(&c.summary).size(12.5).color(p.text_secondary),
                                );
                                ui.label(RichText::new(&c.detail).size(11.5).color(p.text_muted));
                            });
                            if let (Some(fid), Some(flabel)) =
                                (c.fix_id.clone(), c.fix_label.clone())
                            {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let busy = self.fixing_issue_id.is_some();
                                    ui.add_enabled_ui(!busy, |ui| {
                                        let txt = if self.fixing_issue_id.as_deref() == Some(&fid) {
                                            "Fixing..."
                                        } else {
                                            &flabel
                                        };
                                        if styled_button(ui, txt, p.accent, p.accent_text, p.accent)
                                            .clicked()
                                        {
                                            self.trigger_fix_diagnostic(fid);
                                        }
                                    });
                                });
                            }
                        });
                    });
                ui.add_space(8.0);
            }
        } else {
            ui.label(RichText::new("Running checks...").color(p.text_muted));
        }

        if let Some(ref log) = self.last_fix_log {
            ui.add_space(10.0);
            section_card(ui, "Last Action Output", p, |ui| {
                ui.label(
                    RichText::new(log)
                        .monospace()
                        .size(11.5)
                        .color(p.text_secondary),
                );
            });
        }

        ui.add_space(14.0);
        self.render_latency_card(ui, p);
    }

    fn render_offline_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        section_card(ui, "Gateway Offline", p, |ui| {
            ui.label(
                RichText::new("oxidited is not currently running. Flip the top-left power switch or click Start Gateway below.")
                    .color(p.text_secondary),
            );
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if styled_button(
                    ui,
                    if self.gateway_busy {
                        "Starting..."
                    } else {
                        "Start Gateway"
                    },
                    p.accent,
                    p.accent_text,
                    p.accent,
                )
                .clicked()
                {
                    self.trigger_toggle_gateway();
                }
                if styled_button(ui, "Open Troubleshooter", p.bg_btn, p.text, p.border).clicked() {
                    self.active_tab = ActiveTab::Diagnostics;
                    self.trigger_diagnostics();
                }
            });
        });
    }

    fn render_latency_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        section_card(ui, "Gateway Latency", p, |ui| {
            ui.horizontal(|ui| {
                if styled_button(
                    ui,
                    if self.latency_busy {
                        "Measuring..."
                    } else {
                        "Ping Gateway"
                    },
                    p.bg_btn,
                    p.text,
                    p.border,
                )
                .clicked()
                {
                    self.trigger_measure_latency();
                }
                if let Some((ok, ref text)) = self.latency_text {
                    ui.label(RichText::new(text).size(12.5).color(if ok {
                        p.green
                    } else {
                        p.red
                    }));
                }
            });
        });
    }

    fn render_modals(&mut self, ctx: &egui::Context, p: &Palette) {
        if self.show_pair_modal {
            let mut open = true;
            let mut close_clicked = false;
            let mut regen_clicked = false;
            let mut copy_url: Option<String> = None;
            let mut copy_grant: Option<String> = None;

            egui::Window::new("Pair New Device (QR)")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(470.0)
                .min_width(470.0)
                .max_width(470.0)
                .frame(
                    Frame::window(&ctx.style())
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(18)),
                )
                .show(ctx, |ui| {
                    if !self.gateway_running {
                        ui.label(
                            RichText::new(
                                "Start the Oxidite gateway first to generate a pairing QR code.",
                            )
                            .color(p.red),
                        );
                    } else if self.pair_qr_busy {
                        ui.label(
                            RichText::new("Generating 10-minute single-use pairing QR code...")
                                .color(p.text_secondary),
                        );
                    } else if let Some(ref err) = self.pair_qr_err {
                        ui.label(RichText::new(err).color(p.red));
                    } else if let Some(ref live) = self.pair_qr {
                        render_live_qr_block(ui, live, p, self.remote_url.is_some());
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, "Done", p.bg_btn, p.text, p.border).clicked() {
                                close_clicked = true;
                            }
                            if styled_button(ui, "New QR Code", p.bg_btn, p.text, p.border)
                                .clicked()
                            {
                                regen_clicked = true;
                            }
                            ui.add_enabled_ui(!live.disabled, |ui| {
                                if styled_button(ui, "Copy Grant", p.bg_btn, p.text, p.border)
                                    .clicked()
                                {
                                    copy_grant = Some(live.grant.clone());
                                }
                                if styled_button(ui, "Copy Link", p.accent, p.accent_text, p.accent)
                                    .clicked()
                                {
                                    copy_url = Some(live.pair_url.clone());
                                }
                            });
                        });
                    }
                });

            if !open || close_clicked {
                self.show_pair_modal = false;
            }
            if regen_clicked {
                self.trigger_issue_qr(false);
            }
            if let Some(u) = copy_url {
                self.copy_text(ctx, &u, "Copied pairing link");
            }
            if let Some(g) = copy_grant {
                self.copy_text(ctx, &g, "Copied grant code");
            }
        }

        if self.show_phone_modal {
            let mut open = true;
            let mut close_clicked = false;
            let mut enable_clicked = false;
            let mut prereq_clicked = false;
            let mut regen_clicked = false;
            let mut open_dns_url: Option<String> = None;
            let mut copy_url: Option<String> = None;

            egui::Window::new("Enable Private Phone Access")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(530.0)
                .min_width(530.0)
                .max_width(530.0)
                .frame(
                    Frame::window(&ctx.style())
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(18)),
                )
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new("Keeps your terminal strictly inside your private Tailscale tailnet (HTTPS without public Funnel). Scan the QR code with your phone camera.")
                            .size(12.5)
                            .color(p.text_secondary),
                    );
                    ui.add_space(10.0);

                    if self.phone_busy && self.phone_status.is_none() {
                        ui.label(
                            RichText::new("Inspecting Tailscale private tailnet & gateway...")
                                .color(p.text_muted),
                        );
                    } else if let Some(ref st) = self.phone_status {
                        phone_step_row(
                            ui,
                            "1. Tailscale installed",
                            if st.tailscale_installed {
                                "CLI detected"
                            } else {
                                "Install Tailscale via Setup Prerequisites"
                            },
                            st.tailscale_installed,
                            false,
                            if st.tailscale_installed { "Ready" } else { "Missing" },
                            p,
                        );
                        phone_step_row(
                            ui,
                            "2. Signed in to private Tailnet",
                            st.tailscale_dns_name
                                .as_deref()
                                .unwrap_or("Sign in on both laptop and phone"),
                            st.tailscale_logged_in,
                            !st.tailscale_logged_in && st.tailscale_installed,
                            if st.tailscale_logged_in { "Connected" } else { "Sign In" },
                            p,
                        );
                        phone_step_row(
                            ui,
                            "3. Private Tailscale Serve HTTPS",
                            if st.funnel_active {
                                "Public Funnel detected — will be reset to private Serve"
                            } else {
                                st.tailscale_serve_url
                                    .as_deref()
                                    .unwrap_or("Will map https://<machine>.ts.net -> 127.0.0.1:3030")
                            },
                            st.tailscale_serve_url.is_some() && !st.funnel_active,
                            !st.funnel_active,
                            if st.funnel_active {
                                "Reset Funnel"
                            } else if st.tailscale_serve_url.is_some() {
                                "Private HTTPS"
                            } else {
                                "Not Enabled"
                            },
                            p,
                        );
                        phone_step_row(
                            ui,
                            "4. Oxidite Gateway running",
                            if st.gateway_running { &st.gateway_url } else { "Starts automatically" },
                            st.gateway_running,
                            true,
                            if st.gateway_running { "Running" } else { "Stopped" },
                            p,
                        );

                        if let Some(ref last) = self.phone_last_result {
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(&last.message)
                                    .size(12.5)
                                    .color(if last.ok { p.green } else { p.red }),
                            );
                            if last.needs_https_certs
                                && styled_button(
                                    ui,
                                    "Open Tailscale DNS Settings",
                                    p.accent,
                                    p.accent_text,
                                    p.accent,
                                )
                                .clicked()
                            {
                                open_dns_url = Some(last.dns_admin_url.clone());
                            }
                        }

                        if let Some(ref err) = self.phone_qr_err {
                            ui.add_space(6.0);
                            ui.label(RichText::new(err).color(p.red));
                        }

                        if let Some(ref live) = self.phone_qr {
                            ui.add_space(10.0);
                            render_live_qr_block(ui, live, p, true);
                        }

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, "Close", p.bg_btn, p.text, p.border).clicked() {
                                close_clicked = true;
                            }
                            if !st.tailscale_installed {
                                if styled_button(
                                    ui,
                                    "Install Tailscale",
                                    p.accent,
                                    p.accent_text,
                                    p.accent,
                                )
                                .clicked()
                                {
                                    prereq_clicked = true;
                                }
                            } else if !st.ready {
                                ui.add_enabled_ui(!self.phone_busy, |ui| {
                                    if styled_button(
                                        ui,
                                        if self.phone_busy {
                                            "Enabling..."
                                        } else {
                                            "Enable Phone Access"
                                        },
                                        p.accent,
                                        p.accent_text,
                                        p.accent,
                                    )
                                    .clicked()
                                    {
                                        enable_clicked = true;
                                    }
                                });
                            } else {
                                if styled_button(ui, "New QR Code", p.bg_btn, p.text, p.border)
                                    .clicked()
                                {
                                    regen_clicked = true;
                                }
                                if let Some(ref live) = self.phone_qr {
                                    ui.add_enabled_ui(!live.disabled, |ui| {
                                        if styled_button(
                                            ui,
                                            "Copy Pairing Link",
                                            p.accent,
                                            p.accent_text,
                                            p.accent,
                                        )
                                        .clicked()
                                        {
                                            copy_url = Some(live.pair_url.clone());
                                        }
                                    });
                                }
                            }
                        });
                    }
                });

            if !open || close_clicked {
                self.show_phone_modal = false;
            }
            if prereq_clicked {
                self.show_phone_modal = false;
                self.trigger_open_prereqs();
            }
            if enable_clicked {
                self.trigger_enable_phone_access();
            }
            if regen_clicked {
                self.trigger_issue_qr(true);
            }
            if let Some(u) = open_dns_url {
                let _ = backend::open_url_in_default_browser(&u);
            }
            if let Some(u) = copy_url {
                self.copy_text(ctx, &u, "Copied pairing link");
            }
        }

        if self.show_prereq_modal {
            let mut open = true;
            let mut close_clicked = false;
            let mut install_targets: Option<Vec<String>> = None;

            egui::Window::new("Setup Prerequisites")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
                .default_width(470.0)
                .min_width(470.0)
                .max_width(470.0)
                .frame(
                    Frame::window(&ctx.style())
                        .fill(p.bg_card)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(18)),
                )
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new("Oxidite Console runs natively in pure Rust with zero WebView2 runtime required. Tailscale is recommended for private phone access.")
                            .size(12.5)
                            .color(p.text_secondary),
                    );
                    ui.add_space(10.0);

                    if let Some(ref rep) = self.prereqs {
                        let mut missing = Vec::new();
                        for item in &rep.items {
                            let sub = item
                                .version
                                .clone()
                                .unwrap_or_else(|| item.winget_id.clone());
                            phone_step_row(
                                ui,
                                &item.name,
                                &sub,
                                item.installed,
                                !item.installed,
                                if item.installed { "Installed" } else { "Optional" },
                                p,
                            );
                            if !item.installed {
                                missing.push(item.id.clone());
                            }
                        }

                        if let Some(ref log) = self.prereq_log {
                            ui.add_space(8.0);
                            ui.label(RichText::new(log).monospace().size(11.5).color(p.text_secondary));
                        }

                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if styled_button(ui, "Close", p.bg_btn, p.text, p.border).clicked() {
                                close_clicked = true;
                            }
                            if !missing.is_empty() && rep.winget_available {
                                ui.add_enabled_ui(!self.prereq_busy, |ui| {
                                    if styled_button(
                                        ui,
                                        if self.prereq_busy {
                                            "Installing..."
                                        } else {
                                            "Install via winget"
                                        },
                                        p.accent,
                                        p.accent_text,
                                        p.accent,
                                    )
                                    .clicked()
                                    {
                                        install_targets = Some(missing);
                                    }
                                });
                            }
                        });
                    } else {
                        ui.label(RichText::new("Checking prerequisites...").color(p.text_muted));
                    }
                });

            if !open || close_clicked {
                self.show_prereq_modal = false;
            }
            if let Some(targets) = install_targets {
                self.trigger_install_prereqs(targets);
            }
        }
    }
}

impl eframe::App for ConsoleApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events();
        self.tick_timers(ctx);
        self.handle_keyboard(ctx);

        let p = self.palette();
        self.render_top_bar(ctx, &p);
        self.render_error_banner(ctx, &p);
        self.render_sidebar(ctx, &p);
        self.render_list_column(ctx, &p);
        self.render_detail_pane(ctx, &p);
        self.render_modals(ctx, &p);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.state.shutdown_embedded();
    }
}

fn apply_visuals(ctx: &egui::Context, dark: bool) {
    let p = if dark {
        Palette::dark()
    } else {
        Palette::light()
    };
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.bg_detail;
    v.window_fill = p.bg_card;
    v.extreme_bg_color = p.bg_input;
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = p.accent;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent_text);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    v.widgets.inactive.bg_fill = p.bg_btn;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.hovered.bg_fill = p.bg_card_hover;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.accent);
    ctx.set_visuals(v);
}

fn styled_button(
    ui: &mut egui::Ui,
    text: &str,
    fill: Color32,
    fg: Color32,
    border: Color32,
) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).strong().color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(7)),
    )
}

fn full_width_button(
    ui: &mut egui::Ui,
    text: &str,
    fill: Color32,
    fg: Color32,
    border: Color32,
) -> egui::Response {
    ui.add_sized(
        Vec2::new(ui.available_width(), 34.0),
        egui::Button::new(RichText::new(text).size(13.0).strong().color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(8)),
    )
}

fn filter_pill(ui: &mut egui::Ui, label: &str, active: bool, p: &Palette) -> egui::Response {
    let (fill, fg, border) = if active {
        (p.accent, p.accent_text, p.accent)
    } else {
        (p.bg_btn, p.text_secondary, p.border)
    };
    ui.add(
        egui::Button::new(RichText::new(label).size(11.5).strong().color(fg))
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(CornerRadius::same(12)),
    )
}

fn pill_badge(ui: &mut egui::Ui, label: &str, fill: Color32, fg: Color32) {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(11.0).strong().color(fg));
        });
}

fn list_row(
    ui: &mut egui::Ui,
    title: &str,
    sub: &str,
    dot_col: Color32,
    selected: bool,
    p: &Palette,
) -> egui::Response {
    let frame = Frame::new()
        .fill(if selected { p.bg_card_hover } else { p.bg_card })
        .stroke(Stroke::new(
            1.0_f32,
            if selected { p.accent } else { p.border_subtle },
        ))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(11, 9));

    let resp = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 4.2, dot_col);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.label(RichText::new(title).size(13.0).strong().color(p.text));
                ui.label(
                    RichText::new(sub)
                        .size(11.0)
                        .monospace()
                        .color(p.text_muted),
                );
            });
        });
    });
    resp.response.interact(Sense::click())
}

fn section_card(
    ui: &mut egui::Ui,
    heading: &str,
    p: &Palette,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.label(
        RichText::new(heading.to_uppercase())
            .size(11.0)
            .strong()
            .color(p.text_muted),
    );
    ui.add_space(6.0);
    Frame::new()
        .fill(p.bg_card)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn kv_row(ui: &mut egui::Ui, label: &str, value: &str, p: &Palette) {
    ui.horizontal(|ui| {
        ui.add_sized(
            Vec2::new(130.0, 18.0),
            egui::Label::new(RichText::new(label).size(12.5).color(p.text_muted)),
        );
        ui.label(RichText::new(value).size(12.5).monospace().color(p.text));
    });
    ui.add_space(3.0);
}

fn phone_step_row(
    ui: &mut egui::Ui,
    title: &str,
    sub: &str,
    ok: bool,
    warn: bool,
    badge: &str,
    p: &Palette,
) {
    let (bg, fg) = if ok {
        (p.green_soft, p.green)
    } else if warn {
        (p.amber_soft, p.amber)
    } else {
        (p.red_soft, p.red)
    };
    Frame::new()
        .fill(p.bg_detail)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new(title).size(13.0).strong().color(p.text));
                    ui.label(RichText::new(sub).size(11.5).color(p.text_muted));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    pill_badge(ui, badge, bg, fg);
                });
            });
        });
    ui.add_space(5.0);
}

fn render_live_qr_block(ui: &mut egui::Ui, live: &LiveQrState, p: &Palette, has_ts: bool) {
    ui.vertical_centered(|ui| {
        if live.disabled {
            pill_badge(ui, "Device Paired · QR Disabled", p.green_soft, p.green);
            ui.add_space(8.0);
            Frame::new()
                .fill(p.bg_detail)
                .stroke(Stroke::new(1.0_f32, p.green))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Connected & Paired")
                            .size(15.0)
                            .strong()
                            .color(p.green),
                    );
                    let sub = match &live.consumed_device {
                        Some(name) => {
                            format!("{name} connected. This single-use QR code is permanently disabled.")
                        }
                        None => "Device connected. This single-use QR code is permanently disabled."
                            .into(),
                    };
                    ui.label(RichText::new(sub).size(12.0).color(p.text_secondary));
                });
        } else {
            let rem_secs = live
                .expires_at
                .saturating_duration_since(Instant::now())
                .as_secs();
            let countdown = format!(
                "Expires in {}:{:02} · Auto-refreshes if unused",
                rem_secs / 60,
                rem_secs % 60
            );
            pill_badge(ui, &countdown, p.bg_btn, p.text_secondary);
            ui.add_space(8.0);

            if let Some(ref mat) = live.matrix {
                qr::paint_qr_code(ui, mat, 210.0);
            } else {
                ui.label(RichText::new("QR unavailable — use Copy Link below.").color(p.amber));
            }

            ui.add_space(6.0);
            let caption = if has_ts {
                "Scan with your phone camera on your private Tailscale tailnet (single-use grant; master gateway.token is never included)."
            } else {
                "Scan on this host, or click 'Enable Phone Access (QR)' first for remote phone pairing."
            };
            ui.label(RichText::new(caption).size(11.5).color(p.text_muted));
        }
    });

    ui.add_space(8.0);
    Frame::new()
        .fill(p.bg_input)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(&live.pair_url)
                    .size(11.0)
                    .monospace()
                    .color(p.text_secondary),
            );
        });
}

fn format_relative_secs(epoch_secs: u64) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let diff = now.saturating_sub(epoch_secs);
    if diff < 60 {
        "Just now".into()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86_400)
    }
}
