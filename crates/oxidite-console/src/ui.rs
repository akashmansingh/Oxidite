//! 100% Native Rust GPU UI for Oxidite Console (`eframe` / `egui`).
//!
//! Zero WebView2, zero WebKitGTK, zero Chromium: opens instantaneously even when `oxidited` is
//! stopped so users can toggle the gateway, inspect sessions/devices/nodes with pagination and
//! filtering, run diagnostics, configure private Tailscale phone access, and scan live GPU-drawn
//! 10-minute auto-disabling QR codes.

use crate::api_client::{
    self, ApiClientError, DeviceGrantResponse, DeviceRecord, GrantStatusResponse, NodeRecord,
    OverviewRecord, PaginatedEnvelope, SessionRecord,
};
use crate::backend::{
    self, ConsoleRuntimeState, DiagnosticsReport, EnablePhoneAccessResult, FixActionResult,
    PhoneAccessStatus, PrerequisitesReport, StartupTaskState,
};
use crate::qr::{self, QrMatrix};
mod palette;

use crate::theme::{self, Icon, Palette, Tone};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Modifiers,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Vec2,
};
use palette::PaletteResults;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PAGE_LIMIT: usize = 15;
const QR_TTL_SECS: u64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Overview,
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
        overview: Option<OverviewRecord>,
    },
    PaletteResults {
        query: String,
        sessions: Vec<SessionRecord>,
        devices: Vec<DeviceRecord>,
        nodes: Vec<NodeRecord>,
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

    sessions: Vec<SessionRecord>,
    sessions_total: usize,
    sessions_offset: usize,
    sessions_has_more: bool,

    nodes: Vec<NodeRecord>,
    nodes_total: usize,
    nodes_offset: usize,
    nodes_has_more: bool,

    overview: Option<OverviewRecord>,
    sidebar_collapsed: bool,
    palette_open: bool,
    palette_focus: bool,
    palette_query: String,
    palette_sel: usize,
    palette_last_n: usize,
    palette_results: PaletteResults,
    palette_results_for: Option<String>,
    palette_dirty_at: Option<Instant>,
    refresh_queued: bool,
    rename_focus: bool,

    search_query: String,
    session_filter: SessionFilter,
    device_filter: DeviceFilter,
    node_filter: NodeFilter,

    diagnostics: Option<DiagnosticsReport>,
    diagnostics_busy: bool,
    fixing_issue_id: Option<String>,
    last_fix_log: Option<String>,

    #[cfg_attr(not(windows), allow(dead_code))]
    startup_task: Option<StartupTaskState>,
    startup_busy: bool,

    latency_busy: bool,
    latency_text: Option<(bool, String)>,

    error_banner: Option<(String, String)>,
    toast_msg: Option<(String, Instant)>,
    token_revealed: bool,

    rename_device_id: Option<String>,
    rename_session_id: Option<String>,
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
        theme::install_fonts(&cc.egui_ctx);
        theme::apply_visuals(&cc.egui_ctx, dark_mode);

        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            state,
            tx,
            rx,
            ctx_ref: cc.egui_ctx.clone(),
            dark_mode,
            active_tab: ActiveTab::Overview,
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
            sessions: Vec::new(),
            sessions_total: 0,
            sessions_offset: 0,
            sessions_has_more: false,
            nodes: Vec::new(),
            nodes_total: 0,
            nodes_offset: 0,
            nodes_has_more: false,
            overview: None,
            sidebar_collapsed: false,
            palette_open: false,
            palette_focus: false,
            palette_query: String::new(),
            palette_sel: 0,
            palette_last_n: 0,
            palette_results: PaletteResults::default(),
            palette_results_for: None,
            palette_dirty_at: None,
            refresh_queued: false,
            rename_focus: false,
            search_query: String::new(),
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
            token_revealed: false,
            rename_device_id: None,
            rename_session_id: None,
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

        let gw_url = self.gateway_url.clone();
        let tok = self.state.current_token();
        // Filters, search and paging only apply to the tab that owns them, so the Overview
        // tiles and the other tabs always see unfiltered first pages.
        let active_tab = self.active_tab;
        let dev_tab = active_tab == ActiveTab::Devices;
        let ses_tab = active_tab == ActiveTab::Sessions;
        let nod_tab = active_tab == ActiveTab::Nodes;
        let dev_off = if dev_tab { self.devices_offset } else { 0 };
        let ses_off = if ses_tab { self.sessions_offset } else { 0 };
        let nod_off = if nod_tab { self.nodes_offset } else { 0 };
        let dev_revoked = dev_tab && self.device_filter == DeviceFilter::Revoked;
        let ses_state = match (ses_tab, self.session_filter) {
            (true, SessionFilter::Running) => Some("running".to_string()),
            (true, SessionFilter::Detached) => Some("detached".to_string()),
            _ => None,
        };
        let nod_healthy = nod_tab && self.node_filter == NodeFilter::Healthy;
        let q = self.search_query.clone();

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
                    overview: None,
                });
                return;
            }
            let q_dev = if dev_tab { q.as_str() } else { "" };
            let q_ses = if ses_tab { q.as_str() } else { "" };
            let q_nod = if nod_tab { q.as_str() } else { "" };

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
            // Exact fleet counts; gateways that predate `/api/v1/overview` simply omit them.
            let overview = api_client::fetch_overview(&gw_url, tok.as_deref()).ok();
            let _ = tx.send(BgEvent::GatewaySnapshot {
                healthy: true,
                remote_url,
                devices,
                sessions,
                nodes,
                overview,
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

    #[cfg_attr(not(windows), allow(dead_code))]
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

    #[cfg_attr(not(windows), allow(dead_code))]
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
        self.prereq_log = None;
        self.refresh_prereqs();
    }

    fn refresh_prereqs(&mut self) {
        self.show_prereq_modal = true;
        self.prereq_busy = true;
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
                    overview,
                } => {
                    self.refresh_in_flight = false;
                    if self.refresh_queued {
                        self.refresh_queued = false;
                        self.trigger_refresh();
                    }
                    self.gateway_running = healthy;
                    self.overview = overview;
                    self.remote_url = remote_url;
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
                }
                BgEvent::PaletteResults {
                    query,
                    sessions,
                    devices,
                    nodes,
                } => {
                    if query == self.palette_query.trim() {
                        self.palette_results = PaletteResults {
                            sessions,
                            devices,
                            nodes,
                        };
                        self.palette_results_for = Some(query);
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
                    if let Some(ref err) = st.error {
                        self.error_banner = Some(("STARTUP".into(), err.clone()));
                    }
                    self.startup_task = Some(st);
                }
                BgEvent::PhoneStatusReady(st) => {
                    self.phone_busy = false;
                    self.remote_url = st.tailscale_serve_url.clone();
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
                    self.refresh_prereqs();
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
        self.tick_palette();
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

        let any_busy = self.gateway_busy
            || self.refresh_in_flight
            || self.diagnostics_busy
            || self.fixing_issue_id.is_some()
            || self.startup_busy
            || self.latency_busy
            || self.pair_qr_busy
            || self.phone_busy
            || self.prereq_busy;

        let repaint_after = if any_busy {
            Duration::from_millis(16)
        } else if self.show_pair_modal || self.show_phone_modal {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(5)
        };
        ctx.request_repaint_after(repaint_after);
    }

    fn handle_keyboard(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            if self.palette_open {
                self.close_palette();
            } else {
                self.open_palette();
            }
        }
        if self.palette_open {
            return;
        }
        if ctx.wants_keyboard_input() {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                self.rename_device_id = None;
                self.rename_session_id = None;
            }
            return;
        }
        let mut goto: Option<ActiveTab> = None;
        ctx.input(|i| {
            if i.key_pressed(Key::Escape) {
                self.show_pair_modal = false;
                self.show_phone_modal = false;
                self.show_prereq_modal = false;
            }
            if !self.show_pair_modal && !self.show_phone_modal && !self.show_prereq_modal {
                for (key, tab) in [
                    (Key::Num1, ActiveTab::Overview),
                    (Key::Num2, ActiveTab::Sessions),
                    (Key::Num3, ActiveTab::Devices),
                    (Key::Num4, ActiveTab::Nodes),
                    (Key::Num5, ActiveTab::Diagnostics),
                ] {
                    if i.key_pressed(key) {
                        goto = Some(tab);
                    }
                }
            }
        });
        if let Some(tab) = goto {
            self.set_tab(tab);
        }
    }

    // ------------------------------------------------------------------ navigation

    fn set_tab(&mut self, tab: ActiveTab) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        self.confirm_kill_session_id = None;
        self.confirm_revoke_device_id = None;
        self.rename_device_id = None;
        self.rename_session_id = None;
        if tab != ActiveTab::Overview {
            self.token_revealed = false;
        }
        if tab == ActiveTab::Diagnostics && self.diagnostics.is_none() {
            self.trigger_diagnostics();
        }
        self.request_refresh();
    }

    /// Refreshes now, or right after the in-flight request lands so the new tab's filters apply.
    fn request_refresh(&mut self) {
        if self.refresh_in_flight {
            self.refresh_queued = true;
        } else {
            self.trigger_refresh();
        }
    }

    fn reset_offsets(&mut self) {
        self.devices_offset = 0;
        self.sessions_offset = 0;
        self.nodes_offset = 0;
    }

    fn open_terminal(&mut self) {
        let url = self.preferred_url();
        if let Err(e) = backend::open_url_in_default_browser(&url) {
            self.error_banner = Some(("OPEN_BROWSER".into(), e));
        }
    }

    // ------------------------------------------------------------------ top bar

    fn render_top_bar(&mut self, ctx: &egui::Context, p: &Palette) {
        egui::TopBottomPanel::top("topbar")
            .exact_height(theme::TOPBAR_H + 1.0)
            .frame(Frame::new().fill(p.bg_topbar))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                let bar = Rect::from_min_size(full.min, Vec2::new(full.width(), theme::TOPBAR_H));
                let painter = ui.painter().clone();
                let line = Stroke::new(1.0_f32, p.border);
                painter.hline(full.x_range(), bar.bottom() + 0.5, line);
                let vdiv = |x: f32| painter.vline(x, bar.y_range(), line);
                let mid_y = bar.center().y;
                if self.palette_open {
                    self.render_palette_bar(ctx, ui, bar, p);
                    return;
                }

                // Logo cell.
                let mut x = bar.left();
                let logo =
                    Rect::from_min_size(Pos2::new(x, bar.top()), Vec2::new(48.0, bar.height()));
                let logo_resp = ui.interact(logo, ui.id().with("tb_logo"), Sense::click());
                let logo_h =
                    ctx.animate_bool_responsive(logo_resp.id.with("h"), logo_resp.hovered());
                if logo_h > 0.01 {
                    painter.rect_filled(
                        logo,
                        CornerRadius::ZERO,
                        lerp_color(Color32::TRANSPARENT, p.row_hover, logo_h),
                    );
                }
                theme::paint_brand_mark(&painter, logo.center(), 24.0);
                vdiv(logo.right() - 0.5);
                if logo_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Overview")
                    .clicked()
                {
                    self.set_tab(ActiveTab::Overview);
                }
                x = logo.right();

                // Gateway power cell.
                let title = self.gateway_title();
                let running = self.gateway_running;
                let (status_txt, status_col) = if self.gateway_busy {
                    ("Updating…", p.amber)
                } else if running {
                    ("Running", p.green)
                } else {
                    ("Offline", p.text_muted)
                };
                let title_font = theme::font_bold(13.0);
                let status_font = theme::font(11.5);
                let title_fit = theme::fit_text(ui, &title, &title_font, 190.0);
                let text_w = theme::text_size(ui, &title_fit, &title_font).x.max(
                    theme::text_size(ui, status_txt, &status_font).x
                        + if self.gateway_busy { 16.0 } else { 0.0 },
                );
                let gw_w = 14.0 + 34.0 + 10.0 + text_w + 18.0;
                let gw =
                    Rect::from_min_size(Pos2::new(x, bar.top()), Vec2::new(gw_w, bar.height()));
                let switch = Rect::from_center_size(
                    Pos2::new(gw.left() + 14.0 + 17.0, mid_y),
                    Vec2::new(34.0, 18.0),
                );
                let switch_resp = ui.interact(
                    switch.expand(5.0),
                    ui.id().with("tb_switch"),
                    Sense::click(),
                );
                let knob_t = ctx.animate_bool_responsive(switch_resp.id.with("gw_knob"), running);
                let sw_hover = ctx
                    .animate_bool_responsive(switch_resp.id.with("gw_hov"), switch_resp.hovered());
                let track_col = lerp_color(p.switch_track, p.accent, knob_t);
                painter.rect_filled(switch, CornerRadius::same(9), track_col);
                if !running || sw_hover > 0.01 {
                    let stroke_col = lerp_color(
                        if running {
                            Color32::TRANSPARENT
                        } else {
                            p.border
                        },
                        p.text_muted,
                        sw_hover * 0.7,
                    );
                    painter.rect_stroke(
                        switch,
                        CornerRadius::same(9),
                        Stroke::new(1.0_f32, stroke_col),
                        StrokeKind::Inside,
                    );
                }
                let knob_x = egui::lerp((switch.left() + 9.0)..=(switch.right() - 9.0), knob_t);
                painter.circle_filled(
                    Pos2::new(knob_x, mid_y),
                    6.0,
                    lerp_color(p.text_muted, p.accent_text, knob_t),
                );
                let text_x = switch.right() + 10.0;
                painter.text(
                    Pos2::new(text_x, mid_y - 8.0),
                    Align2::LEFT_CENTER,
                    title_fit,
                    title_font,
                    p.text,
                );
                if self.gateway_busy {
                    let t_now = ctx.input(|i| i.time);
                    paint_spinner(
                        &painter,
                        Pos2::new(text_x + 6.0, mid_y + 8.0),
                        4.5,
                        status_col,
                        t_now,
                    );
                    painter.text(
                        Pos2::new(text_x + 15.0, mid_y + 8.0),
                        Align2::LEFT_CENTER,
                        status_txt,
                        status_font,
                        status_col,
                    );
                } else {
                    painter.text(
                        Pos2::new(text_x, mid_y + 8.0),
                        Align2::LEFT_CENTER,
                        status_txt,
                        status_font,
                        status_col,
                    );
                }
                vdiv(gw.right() - 0.5);
                if switch_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text("Start or stop the oxidited gateway")
                    .clicked()
                {
                    self.trigger_toggle_gateway();
                }
                x = gw.right();

                // Breadcrumb.
                if bar.width() >= 1000.0 {
                    let f = theme::font(13.0);
                    let c = painter.text(
                        Pos2::new(x + 16.0, mid_y),
                        Align2::LEFT_CENTER,
                        "Console",
                        f.clone(),
                        p.text_muted,
                    );
                    let s = painter.text(
                        Pos2::new(c.right() + 8.0, mid_y),
                        Align2::LEFT_CENTER,
                        "/",
                        f,
                        p.text_muted,
                    );
                    painter.text(
                        Pos2::new(s.right() + 8.0, mid_y),
                        Align2::LEFT_CENTER,
                        tab_title(self.active_tab),
                        theme::font_bold(13.0),
                        p.text,
                    );
                }

                // Right-hand cells, laid out from the edge inwards.
                let mut rx = bar.right();

                let theme_cell = Rect::from_min_max(
                    Pos2::new(rx - 48.0, bar.top()),
                    Pos2::new(rx, bar.bottom()),
                );
                let theme_resp = ui.interact(theme_cell, ui.id().with("tb_theme"), Sense::click());
                let theme_h =
                    ctx.animate_bool_responsive(theme_resp.id.with("h"), theme_resp.hovered());
                if theme_h > 0.01 {
                    painter.rect_filled(
                        theme_cell,
                        CornerRadius::ZERO,
                        lerp_color(Color32::TRANSPARENT, p.row_hover, theme_h),
                    );
                }
                theme::paint_icon(
                    &painter,
                    if self.dark_mode {
                        Icon::Sun
                    } else {
                        Icon::Moon
                    },
                    theme_cell.center(),
                    17.0,
                    lerp_color(p.text_secondary, p.text, theme_h),
                    1.8,
                );
                vdiv(theme_cell.left() + 0.5);
                if theme_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(if self.dark_mode {
                        "Switch to light theme"
                    } else {
                        "Switch to dark theme"
                    })
                    .clicked()
                {
                    self.dark_mode = !self.dark_mode;
                    backend::save_theme_is_dark(self.dark_mode);
                    theme::apply_visuals(ctx, self.dark_mode);
                }
                rx = theme_cell.left();

                let phone_label = "Enable Phone (QR)";
                let phone_w = theme::text_size(ui, phone_label, &theme::font_bold(12.5)).x
                    + 13.0
                    + 6.0
                    + 28.0;
                let phone_cell = Rect::from_min_max(
                    Pos2::new(rx - phone_w - 16.0, bar.top()),
                    Pos2::new(rx, bar.bottom()),
                );
                let phone_btn =
                    Rect::from_center_size(phone_cell.center(), Vec2::new(phone_w, 30.0));
                let phone_resp = button_at(
                    ui,
                    p,
                    ui.id().with("tb_phone"),
                    phone_btn,
                    phone_label,
                    Some(Icon::Phone),
                    BtnKind::Primary,
                );
                vdiv(phone_cell.left() + 0.5);
                if phone_resp.clicked() {
                    self.trigger_open_phone_modal();
                }
                rx = phone_cell.left();

                let launch_label = "Launch Terminal";
                let launch_w = theme::text_size(ui, launch_label, &theme::font_bold(13.0)).x
                    + 14.0
                    + 8.0
                    + 36.0;
                let launch_cell = Rect::from_min_max(
                    Pos2::new(rx - launch_w, bar.top()),
                    Pos2::new(rx, bar.bottom()),
                );
                let launch_resp =
                    ui.interact(launch_cell, ui.id().with("tb_launch"), Sense::click());
                let launch_h =
                    ctx.animate_bool_responsive(launch_resp.id.with("h"), launch_resp.hovered());
                if launch_h > 0.01 {
                    painter.rect_filled(
                        launch_cell,
                        CornerRadius::ZERO,
                        lerp_color(Color32::TRANSPARENT, p.row_hover, launch_h),
                    );
                }
                theme::paint_icon(
                    &painter,
                    Icon::Plus,
                    Pos2::new(launch_cell.left() + 18.0 + 7.0, mid_y),
                    14.0,
                    p.accent_fg,
                    2.0,
                );
                painter.text(
                    Pos2::new(launch_cell.left() + 18.0 + 14.0 + 8.0, mid_y),
                    Align2::LEFT_CENTER,
                    launch_label,
                    theme::font_bold(13.0),
                    lerp_color(p.text, p.accent_fg, launch_h * 0.45),
                );
                vdiv(launch_cell.left() + 0.5);
                if launch_resp
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    self.open_terminal();
                }
                rx = launch_cell.left();

                if bar.width() >= 900.0 {
                    let search_w = if bar.width() >= 1180.0 { 280.0 } else { 200.0 };
                    let cell = Rect::from_min_max(
                        Pos2::new(rx - search_w, bar.top()),
                        Pos2::new(rx, bar.bottom()),
                    );
                    theme::paint_icon(
                        &painter,
                        Icon::Search,
                        Pos2::new(cell.left() + 18.0, mid_y),
                        14.0,
                        p.text_muted,
                        1.8,
                    );
                    let kbd_font = theme::font_mono(10.5);
                    let kbd_w = theme::text_size(ui, "Ctrl K", &kbd_font).x + 12.0;
                    let kbd = Rect::from_center_size(
                        Pos2::new(cell.right() - 12.0 - kbd_w / 2.0, mid_y),
                        Vec2::new(kbd_w, 20.0),
                    );
                    painter.rect_stroke(
                        kbd,
                        CornerRadius::same(3),
                        Stroke::new(1.0_f32, p.border),
                        StrokeKind::Inside,
                    );
                    painter.text(
                        kbd.center(),
                        Align2::CENTER_CENTER,
                        "Ctrl K",
                        kbd_font,
                        p.text_muted,
                    );

                    let resp = ui.interact(cell, ui.id().with("tb_search"), Sense::click());
                    if resp.hovered() {
                        painter.rect_filled(cell, CornerRadius::ZERO, p.row_hover);
                    }
                    painter.text(
                        Pos2::new(cell.left() + 34.0, mid_y),
                        Align2::LEFT_CENTER,
                        "Search",
                        theme::font(13.0),
                        p.text_muted,
                    );
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        self.open_palette();
                    }
                    vdiv(cell.left() + 0.5);
                }
            });
    }

    fn render_error_banner(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some((code, msg)) = self.error_banner.clone() else {
            return;
        };
        egui::TopBottomPanel::top("error_banner")
            .exact_height(41.0)
            .frame(Frame::new().fill(p.red_soft))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().hline(
                    full.x_range(),
                    full.bottom() - 0.5,
                    Stroke::new(1.0_f32, p.red),
                );
                let mid = full.center().y;

                let code_font = theme::font_mono(11.0);
                let code_w = theme::text_size(ui, &code, &code_font).x + 14.0;
                let chip = Rect::from_min_size(
                    Pos2::new(full.left() + 16.0, mid - 10.0),
                    Vec2::new(code_w, 20.0),
                );
                ui.painter()
                    .rect_filled(chip, CornerRadius::same(theme::RADIUS), p.red);
                ui.painter().text(
                    chip.center(),
                    Align2::CENTER_CENTER,
                    &code,
                    code_font,
                    Color32::WHITE,
                );

                let dismiss_w = btn_w(ui, "Dismiss");
                let retry_w = btn_w(ui, "Retry");
                let dismiss = Rect::from_min_size(
                    Pos2::new(full.right() - 16.0 - dismiss_w, mid - 13.0),
                    Vec2::new(dismiss_w, 26.0),
                );
                let retry = Rect::from_min_size(
                    Pos2::new(dismiss.left() - 8.0 - retry_w, mid - 13.0),
                    Vec2::new(retry_w, 26.0),
                );
                let font = theme::font(13.0);
                let msg_x = chip.right() + 12.0;
                let fitted =
                    theme::fit_text(ui, &msg, &font, (retry.left() - 16.0 - msg_x).max(40.0));
                ui.painter().text(
                    Pos2::new(msg_x, mid),
                    Align2::LEFT_CENTER,
                    fitted,
                    font,
                    p.text,
                );

                if button_at(
                    ui,
                    p,
                    ui.id().with("err_retry"),
                    retry,
                    "Retry",
                    None,
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    self.error_banner = None;
                    self.request_refresh();
                }
                if button_at(
                    ui,
                    p,
                    ui.id().with("err_dismiss"),
                    dismiss,
                    "Dismiss",
                    None,
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    self.error_banner = None;
                }
            });
    }

    // ------------------------------------------------------------------ sidebar

    fn render_sidebar(&mut self, ctx: &egui::Context, p: &Palette) {
        let collapsed = self.sidebar_collapsed;
        let width = if collapsed {
            theme::RAIL_W
        } else {
            theme::SIDEBAR_W
        };
        let issue_count = self
            .diagnostics
            .as_ref()
            .map(|d| d.checks.iter().filter(|c| c.status != "ok").count())
            .unwrap_or(0);
        let active_tab = self.active_tab;
        let counts = (
            self.sessions_total,
            self.devices_total,
            self.nodes_total,
            issue_count,
        );
        let tailscale_on = self
            .remote_url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://"));
        let startup_view: (String, Tone, Option<NavAction>) = match &self.startup_task {
            None => ("…".into(), Tone::Idle, None),
            Some(_) if self.startup_busy => ("…".into(), Tone::Idle, None),
            Some(st) if st.exists && st.enabled => (
                "Enabled".into(),
                Tone::Ok,
                Some(NavAction::StartupToggle(false)),
            ),
            Some(st) if st.exists => (
                "Disabled".into(),
                Tone::Idle,
                Some(NavAction::StartupToggle(true)),
            ),
            Some(_) => (
                "Set up".into(),
                Tone::Warn,
                Some(NavAction::StartupRegister),
            ),
        };
        let mut action: Option<NavAction> = None;

        egui::SidePanel::left("sidebar")
            .exact_width(width)
            .resizable(false)
            .frame(Frame::new().fill(p.bg_sidebar))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                ui.painter().vline(
                    full.right() - 0.5,
                    full.y_range(),
                    Stroke::new(1.0_f32, p.border),
                );
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                ui.add_space(12.0);

                let count = |n: usize| (n > 0).then(|| (n.to_string(), false));
                let tab_item = |ui: &mut egui::Ui,
                                tab: ActiveTab,
                                icon: Icon,
                                label: &str,
                                badge: Option<(String, bool)>|
                 -> Option<NavAction> {
                    nav_item(ui, p, icon, label, badge, active_tab == tab, collapsed)
                        .clicked()
                        .then_some(NavAction::Tab(tab))
                };

                action = tab_item(ui, ActiveTab::Overview, Icon::Grid, "Overview", None)
                    .or(action.take());
                action = tab_item(
                    ui,
                    ActiveTab::Sessions,
                    Icon::Terminal,
                    "Sessions",
                    count(counts.0),
                )
                .or(action.take());
                action = tab_item(
                    ui,
                    ActiveTab::Devices,
                    Icon::Devices,
                    "Devices",
                    count(counts.1),
                )
                .or(action.take());

                nav_group(ui, p, "NETWORKING", collapsed);
                if nav_item(
                    ui,
                    p,
                    Icon::Globe,
                    "Tailscale Serve",
                    tailscale_on.then(|| ("ON".to_string(), true)),
                    false,
                    collapsed,
                )
                .clicked()
                {
                    action = Some(NavAction::Phone);
                }
                action = tab_item(
                    ui,
                    ActiveTab::Nodes,
                    Icon::Nodes,
                    "Cluster Nodes",
                    count(counts.2),
                )
                .or(action.take());

                nav_group(ui, p, "SYSTEM", collapsed);
                action = tab_item(
                    ui,
                    ActiveTab::Diagnostics,
                    Icon::Pulse,
                    "Diagnostics",
                    count(counts.3),
                )
                .or(action.take());
                if nav_item(
                    ui,
                    p,
                    Icon::Checklist,
                    "Prerequisites",
                    None,
                    false,
                    collapsed,
                )
                .clicked()
                {
                    action = Some(NavAction::Prereqs);
                }

                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(10.0);
                    let (collapse_icon, collapse_label) = if collapsed {
                        (Icon::ChevronsRight, "Expand")
                    } else {
                        (Icon::ChevronsLeft, "Collapse")
                    };
                    if nav_item(ui, p, collapse_icon, collapse_label, None, false, collapsed)
                        .clicked()
                    {
                        action = Some(NavAction::Collapse);
                    }
                    if nav_item(ui, p, Icon::Copy, "Copy URL", None, false, collapsed).clicked() {
                        action = Some(NavAction::CopyUrl);
                    }
                    {
                        let (pill, tone, click) = &startup_view;
                        let resp = startup_item(ui, p, pill, *tone, collapsed);
                        if resp.clicked()
                            && let Some(a) = click
                        {
                            action = Some(*a);
                        }
                    }
                    ui.add_space(6.0);
                    let (line, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().hline(
                        line.x_range(),
                        line.center().y,
                        Stroke::new(1.0_f32, p.border),
                    );
                });
            });

        match action {
            Some(NavAction::Tab(t)) => self.set_tab(t),
            Some(NavAction::Phone) => self.trigger_open_phone_modal(),
            Some(NavAction::Prereqs) => self.trigger_open_prereqs(),
            Some(NavAction::CopyUrl) => {
                let url = self.preferred_url();
                self.copy_text(ctx, &url, "Copied gateway URL");
            }
            Some(NavAction::Collapse) => self.sidebar_collapsed = !self.sidebar_collapsed,
            Some(NavAction::StartupToggle(on)) => self.trigger_startup_toggle(on),
            Some(NavAction::StartupRegister) => self.trigger_startup_register(),
            None => {}
        }
    }

    // ------------------------------------------------------------------ canvas

    fn render_canvas(&mut self, ctx: &egui::Context, p: &Palette) {
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg_detail))
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::new()
                            .inner_margin(Margin {
                                left: 32,
                                right: 32,
                                top: 28,
                                bottom: 40,
                            })
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width().min(1320.0));
                                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                                match self.active_tab {
                                    ActiveTab::Overview => self.render_overview(ui, p),
                                    ActiveTab::Sessions => self.render_sessions(ui, p),
                                    ActiveTab::Devices => self.render_devices(ui, p),
                                    ActiveTab::Nodes => self.render_nodes(ui, p),
                                    ActiveTab::Diagnostics => self.render_diagnostics(ui, p),
                                }
                            });
                    });
            });
    }

    fn offline_strip(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let avail = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(avail, 78.0), Sense::hover());
        theme::rect_border(ui.painter(), rect, theme::RADIUS, p.bg_card, p.border);

        let start_label = if self.gateway_busy {
            "Starting…"
        } else {
            "Start gateway"
        };
        let start_w = btn_w(ui, start_label) + 16.0;
        let diag_w = btn_w(ui, "Open diagnostics");
        let start = Rect::from_min_size(
            Pos2::new(
                rect.right() - 18.0 - diag_w - 8.0 - start_w,
                rect.center().y - 15.0,
            ),
            Vec2::new(start_w, 30.0),
        );
        let diag = Rect::from_min_size(
            Pos2::new(rect.right() - 18.0 - diag_w, rect.center().y - 15.0),
            Vec2::new(diag_w, 30.0),
        );
        let text_w = (start.left() - rect.left() - 36.0).max(60.0);
        let painter = ui.painter();
        painter.text(
            Pos2::new(rect.left() + 18.0, rect.center().y - 12.0),
            Align2::LEFT_CENTER,
            "Gateway is offline",
            theme::font_bold(15.0),
            p.text,
        );
        let sub = theme::fit_text(
            ui,
            "oxidited isn't running, so sessions, devices and nodes can't load yet.",
            &theme::font(13.0),
            text_w,
        );
        ui.painter().text(
            Pos2::new(rect.left() + 18.0, rect.center().y + 10.0),
            Align2::LEFT_CENTER,
            sub,
            theme::font(13.0),
            p.text_muted,
        );

        ui.add_enabled_ui(!self.gateway_busy, |ui| {
            if button_at(
                ui,
                p,
                ui.id().with("off_start"),
                start,
                start_label,
                Some(Icon::Power),
                BtnKind::Primary,
            )
            .clicked()
            {
                self.trigger_toggle_gateway();
            }
        });
        if button_at(
            ui,
            p,
            ui.id().with("off_diag"),
            diag,
            "Open diagnostics",
            None,
            BtnKind::Secondary,
        )
        .clicked()
        {
            self.set_tab(ActiveTab::Diagnostics);
        }
        ui.add_space(8.0);
    }

    fn overview_tiles(&self) -> Vec<Tile> {
        let online = self.gateway_running;
        let plural = |n: usize, one: &str, many: &str| {
            if n == 1 {
                format!("{n} {one}")
            } else {
                format!("{n} {many}")
            }
        };
        let mut tiles = Vec::new();

        let (chip, tone, check) = if self.gateway_busy {
            ("Updating gateway…".to_string(), Tone::Warn, false)
        } else if online {
            ("Gateway running".to_string(), Tone::Ok, true)
        } else {
            ("Gateway offline".to_string(), Tone::Idle, false)
        };
        tiles.push(Tile {
            title: self.gateway_title(),
            chip,
            tone,
            check,
            sub: self.gateway_url.clone(),
            target: None,
        });

        let ov = self.overview.as_ref();
        if online {
            let (n, sub) = match ov {
                Some(o) => (
                    o.sessions.running,
                    format!(
                        "{} total · {} detached",
                        o.sessions.total, o.sessions.detached
                    ),
                ),
                None => (
                    self.sessions.iter().filter(|s| s.is_running()).count(),
                    format!("{} listed", self.sessions_total),
                ),
            };
            tiles.push(Tile {
                title: "Sessions".into(),
                chip: plural(n, "active session", "active sessions"),
                tone: if n > 0 { Tone::Ok } else { Tone::Idle },
                check: false,
                sub,
                target: Some(TileTarget::Tab(ActiveTab::Sessions)),
            });

            let (chip, tone, sub) = match ov {
                Some(o) => {
                    let paired = o.devices.total.saturating_sub(o.devices.revoked);
                    (
                        format!("{paired} paired · {} online", o.devices.connected),
                        if o.devices.connected > 0 {
                            Tone::Ok
                        } else {
                            Tone::Idle
                        },
                        format!("{} revoked", o.devices.revoked),
                    )
                }
                None => (
                    format!("{} paired", self.devices_total),
                    Tone::Idle,
                    "Pair more with a QR code".to_string(),
                ),
            };
            tiles.push(Tile {
                title: "Devices".into(),
                chip,
                tone,
                check: false,
                sub,
                target: Some(TileTarget::Tab(ActiveTab::Devices)),
            });
        } else {
            for (title, tab) in [
                ("Sessions", ActiveTab::Sessions),
                ("Devices", ActiveTab::Devices),
            ] {
                tiles.push(Tile {
                    title: title.into(),
                    chip: "Unavailable".into(),
                    tone: Tone::Idle,
                    check: false,
                    sub: "Start the gateway to load".into(),
                    target: Some(TileTarget::Tab(tab)),
                });
            }
        }

        let tailscale = self
            .remote_url
            .as_deref()
            .filter(|u| u.starts_with("https://"));
        tiles.push(Tile {
            title: "Network".into(),
            chip: if tailscale.is_some() {
                "Private Tailscale HTTPS".into()
            } else {
                "Local only".into()
            },
            tone: if tailscale.is_some() {
                Tone::Ok
            } else {
                Tone::Idle
            },
            check: tailscale.is_some(),
            sub: tailscale
                .map(str::to_string)
                .unwrap_or_else(|| self.gateway_url.clone()),
            target: Some(TileTarget::Phone),
        });

        if online {
            let (healthy, total) = match ov {
                Some(o) => (o.nodes.healthy, o.nodes.total),
                None => (
                    self.nodes.iter().filter(|n| n.healthy).count(),
                    self.nodes_total,
                ),
            };
            tiles.push(Tile {
                title: "Cluster Nodes".into(),
                chip: format!("{healthy} of {total} nodes healthy"),
                tone: if total == 0 {
                    Tone::Idle
                } else if healthy == total {
                    Tone::Ok
                } else {
                    Tone::Warn
                },
                check: total > 0 && healthy == total,
                sub: format!("this node: {}", self.gateway_title()),
                target: Some(TileTarget::Tab(ActiveTab::Nodes)),
            });
        } else {
            tiles.push(Tile {
                title: "Cluster Nodes".into(),
                chip: "Unavailable".into(),
                tone: Tone::Idle,
                check: false,
                sub: "Start the gateway to load".into(),
                target: Some(TileTarget::Tab(ActiveTab::Nodes)),
            });
        }

        let (chip, tone, check) = match &self.diagnostics {
            None => ("Checking…".to_string(), Tone::Idle, false),
            Some(rep) => {
                let issues: Vec<_> = rep.checks.iter().filter(|c| c.status != "ok").collect();
                if issues.is_empty() {
                    ("All checks passing".to_string(), Tone::Ok, true)
                } else {
                    let any_err = issues.iter().any(|c| c.status != "warn");
                    (
                        plural(issues.len(), "issue detected", "issues detected"),
                        if any_err { Tone::Err } else { Tone::Warn },
                        false,
                    )
                }
            }
        };
        tiles.push(Tile {
            title: "Diagnostics".into(),
            chip,
            tone,
            check,
            sub: "Open the troubleshooter".into(),
            target: Some(TileTarget::Tab(ActiveTab::Diagnostics)),
        });
        tiles
    }

    fn render_overview(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if page_header(
            ui,
            p,
            "Overview",
            Some(("Pair New Device (QR)", Icon::Plus)),
        ) {
            self.trigger_issue_qr(false);
        }
        if !self.gateway_running {
            self.offline_strip(ui, p);
            ui.add_space(12.0);
        }
        ui.label(
            RichText::new("Status")
                .font(theme::font_bold(18.0))
                .color(p.text),
        );
        ui.add_space(8.0);

        let tiles = self.overview_tiles();
        let gap = 16.0;
        let tile_h = 98.0;
        let avail = ui.available_width();
        let cols = (((avail + gap) / (293.0 + gap)).floor() as usize).max(1);
        let tile_w = (avail - gap * (cols as f32 - 1.0)) / cols as f32;
        let count = tiles.len() + 2;
        let rows = count.div_ceil(cols);
        let total_h = rows as f32 * tile_h + (rows as f32 - 1.0) * gap;
        let (area, _) = ui.allocate_exact_size(Vec2::new(avail, total_h), Sense::hover());
        let tile_rect = |i: usize| {
            Rect::from_min_size(
                area.min
                    + Vec2::new(
                        (i % cols) as f32 * (tile_w + gap),
                        (i / cols) as f32 * (tile_h + gap),
                    ),
                Vec2::new(tile_w, tile_h),
            )
        };

        let mut go: Option<TileTarget> = None;
        for (i, tile) in tiles.iter().enumerate() {
            let rect = tile_rect(i);
            let clickable = tile.target.is_some();
            let resp = ui.interact(
                rect,
                ui.id().with(("tile", i)),
                if clickable {
                    Sense::click()
                } else {
                    Sense::hover()
                },
            );
            let hovered = clickable && resp.hovered();
            let hover_t = ui
                .ctx()
                .animate_bool_responsive(resp.id.with("tile_h"), hovered);
            theme::rect_border(
                ui.painter(),
                rect,
                theme::RADIUS,
                lerp_color(p.bg_card, p.bg_card_hover, hover_t * 0.45),
                lerp_color(p.border, p.text_muted, hover_t),
            );
            let inner_w = rect.width() - 32.0;
            let title_font = theme::font_bold(15.0);
            let title = theme::fit_text(ui, &tile.title, &title_font, inner_w);
            ui.painter().text(
                Pos2::new(rect.left() + 16.0, rect.top() + 25.0),
                Align2::LEFT_CENTER,
                title,
                title_font,
                p.text,
            );
            let painter = ui.painter().clone();
            theme::paint_chip(
                &painter,
                ui,
                Pos2::new(rect.left() + 16.0, rect.top() + 40.0),
                &theme::fit_text(ui, &tile.chip, &theme::font(12.0), inner_w - 38.0),
                tile.tone,
                tile.check,
                p,
            );
            let sub_font = theme::font_mono(12.0);
            let sub = theme::fit_text(ui, &tile.sub, &sub_font, inner_w);
            painter.text(
                Pos2::new(rect.left() + 16.0, rect.top() + 78.0),
                Align2::LEFT_CENTER,
                sub,
                sub_font,
                p.text_muted,
            );
            if clickable && resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                go = tile.target;
            }
        }

        let mut launch = false;
        let mut pair = false;
        for (j, (label, which)) in [("Launch Terminal", 0), ("Pair New Device (QR)", 1)]
            .into_iter()
            .enumerate()
        {
            let rect = tile_rect(tiles.len() + j);
            let resp = ui.interact(rect, ui.id().with(("dashed", which)), Sense::click());
            let hovered = resp.hovered();
            let hover_t = ui
                .ctx()
                .animate_bool_responsive(resp.id.with("dashed_h"), hovered);
            let painter = ui.painter().clone();
            if hover_t > 0.01 {
                painter.rect_filled(
                    rect,
                    CornerRadius::same(theme::RADIUS),
                    lerp_color(Color32::TRANSPARENT, p.accent_tint, hover_t),
                );
            }
            theme::dashed_rect(&painter, rect, lerp_color(p.border, p.accent_fg, hover_t));
            let fg = lerp_color(p.text_muted, p.accent_fg, hover_t);
            let font = theme::font_bold(14.0);
            let tw = theme::text_size(ui, label, &font).x;
            let start = rect.center().x - (tw + 14.0 + 8.0) / 2.0;
            theme::paint_icon(
                &painter,
                Icon::Plus,
                Pos2::new(start + 7.0, rect.center().y),
                14.0,
                fg,
                2.0,
            );
            painter.text(
                Pos2::new(start + 22.0, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                font,
                fg,
            );
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                if which == 0 {
                    launch = true;
                } else {
                    pair = true;
                }
            }
        }

        match go {
            Some(TileTarget::Tab(t)) => self.set_tab(t),
            Some(TileTarget::Phone) => self.trigger_open_phone_modal(),
            None => {}
        }
        if launch {
            self.open_terminal();
        }
        if pair {
            self.trigger_issue_qr(false);
        }

        ui.add_space(16.0);
        self.gateway_token_card(ui, p);
    }

    fn gateway_token_card(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let token = self.state.current_token();
        Frame::new()
            .fill(p.bg_card)
            .stroke(Stroke::new(1.0_f32, p.border))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .inner_margin(Margin::symmetric(16, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Gateway Access Token")
                                    .font(theme::font_bold(14.5))
                                    .color(p.text),
                            );
                            pill_badge(
                                ui,
                                if self.token_revealed {
                                    "Visible"
                                } else {
                                    "Masked"
                                },
                                p.idle_bg,
                                p.idle_fg,
                            );
                        });
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new(
                                "Paste this token if the browser terminal asks to unlock or pair. Never sent in URLs.",
                            )
                            .font(theme::font(12.0))
                            .color(p.text_muted),
                        );
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(ref tok) = token {
                            if flow_button(
                                ui,
                                p,
                                "Copy Token",
                                Some(Icon::Copy),
                                BtnKind::Primary,
                            )
                            .clicked()
                            {
                                self.copy_text(ui.ctx(), tok, "Copied gateway token");
                            }
                            let toggle_label = if self.token_revealed { "Hide" } else { "Show" };
                            if flow_button(ui, p, toggle_label, None, BtnKind::Secondary).clicked() {
                                self.token_revealed = !self.token_revealed;
                            }
                        }
                    });
                });

                ui.add_space(10.0);
                Frame::new()
                    .fill(p.bg_input)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(theme::RADIUS))
                    .inner_margin(Margin::symmetric(10, 7))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if let Some(ref tok) = token {
                            let shown = if self.token_revealed {
                                tok.clone()
                            } else {
                                backend::mask_token(tok)
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(shown)
                                        .font(theme::font_mono(13.0))
                                        .color(if self.token_revealed {
                                            p.accent_fg
                                        } else {
                                            p.text_secondary
                                        }),
                                )
                                .selectable(self.token_revealed),
                            );
                        } else {
                            ui.label(
                                RichText::new(
                                    "Not generated yet — turn the Gateway switch ON in the top bar to generate gateway.token.",
                                )
                                .font(theme::font(12.5))
                                .color(p.text_muted),
                            );
                        }
                    });
            });
    }

    fn search_chip(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if self.search_query.trim().is_empty() {
            return;
        }
        let label = format!(
            "“{}”",
            theme::fit_text(ui, self.search_query.trim(), &theme::font_bold(12.5), 160.0)
        );
        if flow_button(ui, p, &label, Some(Icon::Close), BtnKind::Secondary)
            .on_hover_text("Clear search")
            .clicked()
        {
            self.search_query.clear();
            self.reset_offsets();
            self.request_refresh();
        }
    }

    fn latency_widget(&mut self, ui: &mut egui::Ui, p: &Palette) {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let label = if self.latency_busy {
                "Measuring…"
            } else {
                "Ping gateway"
            };
            if flow_button(ui, p, label, Some(Icon::Pulse), BtnKind::Secondary).clicked() {
                self.trigger_measure_latency();
            }
            if let Some((ok, text)) = self.latency_text.clone() {
                ui.label(
                    RichText::new(text)
                        .font(theme::font_mono(12.0))
                        .color(if ok { p.green } else { p.red }),
                );
            }
        });
    }

    fn render_sessions(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if page_header(ui, p, "Sessions", Some(("Launch Terminal", Icon::Plus))) {
            self.open_terminal();
        }
        if !self.gateway_running {
            self.offline_strip(ui, p);
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (val, lbl) in [
                (SessionFilter::All, "All"),
                (SessionFilter::Running, "Running"),
                (SessionFilter::Detached, "Detached"),
            ] {
                if filter_pill(ui, lbl, self.session_filter == val, p).clicked() {
                    self.session_filter = val;
                    self.sessions_offset = 0;
                    self.request_refresh();
                }
            }
            self.search_chip(ui, p);
            self.latency_widget(ui, p);
        });
        ui.add_space(10.0);

        let items = self.sessions.clone();
        let avail = ui.available_width();
        let foot = if self.sessions_total > 0 { FOOT_H } else { 0.0 };
        let body_h = if items.is_empty() {
            EMPTY_H
        } else {
            items.len() as f32 * ROW_H
        };
        let geo = table_chrome(
            ui,
            p,
            avail,
            &[
                Col::Flex(2.4),
                Col::Fixed(130.0),
                Col::Flex(1.4),
                Col::Flex(1.2),
                Col::Fixed(290.0),
            ],
            &["Session", "Status", "Agent", "Node", ""],
            body_h + foot,
        );
        let mut y = geo.rect.top() + HEAD_H;
        let mut act: Option<SessionAct> = None;

        if items.is_empty() {
            let area = Rect::from_min_size(
                Pos2::new(geo.rect.left(), y),
                Vec2::new(geo.rect.width(), EMPTY_H),
            );
            let searching = !self.search_query.trim().is_empty();
            let (t, s, cta) = if searching || self.session_filter != SessionFilter::All {
                (
                    "No matching sessions",
                    "Try a different search or filter.",
                    None,
                )
            } else {
                (
                    "No sessions yet",
                    "Launch a terminal to start a shell or SSH session.",
                    Some(("Launch Terminal", Icon::Plus)),
                )
            };
            if empty_state(ui, p, area, t, s, cta) {
                self.open_terminal();
            }
        }

        for (i, s) in items.iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(geo.rect.left() + 1.0, y),
                Vec2::new(geo.rect.width() - 2.0, ROW_H),
            );
            row_chrome(ui, p, row, i + 1 == items.len() && foot == 0.0);
            let mid = y + ROW_H / 2.0;
            let renaming = self.rename_session_id.as_deref() == Some(s.id.as_str());
            if renaming {
                let cell = geo.text_cell(0, y, ROW_H);
                let edit_rect = Rect::from_center_size(
                    Pos2::new(cell.center().x, mid),
                    Vec2::new(cell.width().min(300.0), 30.0),
                );
                theme::rect_border(
                    ui.painter(),
                    edit_rect,
                    theme::RADIUS,
                    p.bg_input,
                    p.accent_fg,
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(edit_rect.shrink2(Vec2::new(8.0, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let resp = child.add(
                    egui::TextEdit::singleline(&mut self.rename_draft)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .font(theme::font(13.0))
                        .hint_text("Session name (blank resets)")
                        .char_limit(64)
                        .desired_width(edit_rect.width() - 16.0),
                );
                if self.rename_focus {
                    resp.request_focus();
                    self.rename_focus = false;
                }
                if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    act = Some(SessionAct::SaveRename(s.id.clone()));
                }
            } else {
                let sub = s
                    .cwd
                    .as_deref()
                    .filter(|c| !c.trim().is_empty())
                    .or(s.workspace.as_deref().filter(|w| !w.trim().is_empty()))
                    .unwrap_or(&s.id);
                two_line(ui, p, geo.text_cell(0, y, ROW_H), &s.display_name(), sub);
            }

            let state = s.state_label();
            let tone = if s.is_running() {
                Tone::Ok
            } else if state.eq_ignore_ascii_case("failed") {
                Tone::Err
            } else {
                Tone::Idle
            };
            let painter = ui.painter().clone();
            theme::paint_chip(
                &painter,
                ui,
                Pos2::new(geo.text_cell(1, y, ROW_H).left(), mid - 11.0),
                &capitalize(&state),
                tone,
                false,
                p,
            );
            let agent = s
                .agent_label
                .as_deref()
                .or(s.active_agent.as_deref())
                .or(s.shell_kind.as_deref())
                .unwrap_or("—");
            one_line(
                ui,
                geo.text_cell(2, y, ROW_H),
                agent,
                theme::font(13.0),
                p.text_secondary,
            );
            one_line(
                ui,
                geo.text_cell(3, y, ROW_H),
                s.owner_node_id.as_deref().unwrap_or("local"),
                theme::font_mono(12.0),
                p.text_muted,
            );

            let mut x = geo.text_cell(4, y, ROW_H).right();
            let mut slot = |label: &str| -> Rect {
                let w = btn_w(ui, label);
                x -= w;
                let r = Rect::from_min_size(Pos2::new(x, mid - 13.0), Vec2::new(w, 26.0));
                x -= 6.0;
                r
            };
            let id = |tag: &str| ui.id().with(("ses", &s.id, tag.to_string()));
            if renaming {
                let r = slot("Save");
                if button_at(ui, p, id("save_rename"), r, "Save", None, BtnKind::Primary).clicked()
                {
                    act = Some(SessionAct::SaveRename(s.id.clone()));
                }
                let r = slot("Cancel");
                if button_at(
                    ui,
                    p,
                    id("cancel_rename"),
                    r,
                    "Cancel",
                    None,
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    act = Some(SessionAct::Cancel);
                }
            } else if self.confirm_kill_session_id.as_deref() == Some(s.id.as_str()) {
                let r = slot("Confirm kill");
                if button_at(
                    ui,
                    p,
                    id("confirm"),
                    r,
                    "Confirm kill",
                    None,
                    BtnKind::DangerSolid,
                )
                .clicked()
                {
                    act = Some(SessionAct::Kill(s.id.clone()));
                }
                let r = slot("Cancel");
                if button_at(ui, p, id("cancel"), r, "Cancel", None, BtnKind::Secondary).clicked() {
                    act = Some(SessionAct::Cancel);
                }
            } else {
                let r = slot("Kill");
                if button_at(ui, p, id("kill"), r, "Kill", None, BtnKind::Danger).clicked() {
                    act = Some(SessionAct::AskKill(s.id.clone()));
                }
                let r = slot("Suspend");
                if button_at(ui, p, id("suspend"), r, "Suspend", None, BtnKind::Secondary).clicked()
                {
                    act = Some(SessionAct::Suspend(s.id.clone()));
                }
                let r = slot("Open");
                if button_at(ui, p, id("open"), r, "Open", None, BtnKind::Secondary).clicked() {
                    act = Some(SessionAct::Open(s.id.clone()));
                }
                let r = slot("Rename");
                if button_at(ui, p, id("rename"), r, "Rename", None, BtnKind::Secondary).clicked() {
                    act = Some(SessionAct::Rename(s.id.clone(), s.display_name()));
                }
            }
            y += ROW_H;
        }

        let mut page = Page::None;
        if foot > 0.0 {
            page = pager(
                ui,
                p,
                &geo,
                y,
                self.sessions_offset,
                items.len(),
                self.sessions_total,
                self.sessions_has_more,
            );
        }
        match page {
            Page::Next => {
                self.sessions_offset += PAGE_LIMIT;
                self.request_refresh();
            }
            Page::Prev => {
                self.sessions_offset = self.sessions_offset.saturating_sub(PAGE_LIMIT);
                self.request_refresh();
            }
            Page::None => {}
        }

        match act {
            Some(SessionAct::Open(sid)) => {
                let url = format!("{}/#session={}", self.preferred_url(), sid);
                if let Err(e) = backend::open_url_in_default_browser(&url) {
                    self.error_banner = Some(("OPEN_BROWSER".into(), e));
                }
            }
            Some(SessionAct::Suspend(sid)) => {
                let gw = self.gateway_url.clone();
                let tok = self.state.current_token();
                self.spawn_bg(move |tx| {
                    let res = api_client::suspend_session(&gw, tok.as_deref(), &sid);
                    let _ = tx.send(BgEvent::MutationFinished {
                        ok_msg: res.is_ok().then(|| "Session suspended".into()),
                        err: res.err(),
                    });
                });
            }
            Some(SessionAct::AskKill(sid)) => self.confirm_kill_session_id = Some(sid),
            Some(SessionAct::Cancel) => {
                self.confirm_kill_session_id = None;
                self.rename_session_id = None;
            }
            Some(SessionAct::Rename(sid, label)) => {
                self.confirm_kill_session_id = None;
                self.rename_device_id = None;
                self.rename_session_id = Some(sid);
                self.rename_draft = label;
                self.rename_focus = true;
            }
            Some(SessionAct::SaveRename(sid)) => {
                let label = self.rename_draft.trim().to_string();
                self.rename_session_id = None;
                let gw = self.gateway_url.clone();
                let tok = self.state.current_token();
                self.spawn_bg(move |tx| {
                    let res = api_client::rename_session(&gw, tok.as_deref(), &sid, &label);
                    let _ = tx.send(BgEvent::MutationFinished {
                        ok_msg: res.is_ok().then(|| "Session renamed".into()),
                        err: res.err(),
                    });
                });
            }
            Some(SessionAct::Kill(sid)) => {
                self.confirm_kill_session_id = None;
                let gw = self.gateway_url.clone();
                let tok = self.state.current_token();
                self.spawn_bg(move |tx| {
                    let res = api_client::kill_session(&gw, tok.as_deref(), &sid);
                    let _ = tx.send(BgEvent::MutationFinished {
                        ok_msg: res.is_ok().then(|| "Session killed".into()),
                        err: res.err(),
                    });
                });
            }
            None => {}
        }
    }

    fn render_devices(&mut self, ui: &mut egui::Ui, p: &Palette) {
        if page_header(ui, p, "Devices", Some(("Pair New Device (QR)", Icon::Plus))) {
            self.trigger_issue_qr(false);
        }
        if !self.gateway_running {
            self.offline_strip(ui, p);
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (val, lbl) in [
                (DeviceFilter::Active, "Active"),
                (DeviceFilter::Revoked, "Revoked"),
            ] {
                if filter_pill(ui, lbl, self.device_filter == val, p).clicked() {
                    self.device_filter = val;
                    self.devices_offset = 0;
                    self.request_refresh();
                }
            }
            self.search_chip(ui, p);
        });
        ui.add_space(10.0);

        let items = self.devices.clone();
        let avail = ui.available_width();
        let foot = if self.devices_total > 0 { FOOT_H } else { 0.0 };
        let body_h = if items.is_empty() {
            EMPTY_H
        } else {
            items.len() as f32 * ROW_H
        };
        let geo = table_chrome(
            ui,
            p,
            avail,
            &[
                Col::Flex(2.4),
                Col::Fixed(120.0),
                Col::Flex(1.0),
                Col::Flex(1.0),
                Col::Fixed(214.0),
            ],
            &["Device", "Status", "Last seen", "Paired", ""],
            body_h + foot,
        );
        let mut y = geo.rect.top() + HEAD_H;
        let mut act: Option<DeviceAct> = None;

        if items.is_empty() {
            let area = Rect::from_min_size(
                Pos2::new(geo.rect.left(), y),
                Vec2::new(geo.rect.width(), EMPTY_H),
            );
            let searching = !self.search_query.trim().is_empty();
            let (t, s, cta) = if searching || self.device_filter == DeviceFilter::Revoked {
                (
                    "No matching devices",
                    "Try a different search or filter.",
                    None,
                )
            } else {
                (
                    "No paired devices",
                    "Pair a phone or laptop with a single-use QR code.",
                    Some(("Pair New Device (QR)", Icon::Plus)),
                )
            };
            if empty_state(ui, p, area, t, s, cta) {
                self.trigger_issue_qr(false);
            }
        }

        for (i, d) in items.iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(geo.rect.left() + 1.0, y),
                Vec2::new(geo.rect.width() - 2.0, ROW_H),
            );
            row_chrome(ui, p, row, i + 1 == items.len() && foot == 0.0);
            let mid = y + ROW_H / 2.0;
            let renaming = self.rename_device_id.as_deref() == Some(d.device_id.as_str());

            if renaming {
                let cell = geo.text_cell(0, y, ROW_H);
                let edit_rect = Rect::from_center_size(
                    Pos2::new(cell.center().x, mid),
                    Vec2::new(cell.width().min(300.0), 30.0),
                );
                theme::rect_border(
                    ui.painter(),
                    edit_rect,
                    theme::RADIUS,
                    p.bg_input,
                    p.accent_fg,
                );
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(edit_rect.shrink2(Vec2::new(8.0, 0.0)))
                        .layout(Layout::left_to_right(Align::Center)),
                );
                let resp = child.add(
                    egui::TextEdit::singleline(&mut self.rename_draft)
                        .frame(false)
                        .margin(Margin::ZERO)
                        .font(theme::font(13.0))
                        .hint_text("New device name")
                        .desired_width(edit_rect.width() - 16.0),
                );
                if self.rename_focus {
                    resp.request_focus();
                    self.rename_focus = false;
                }
            } else {
                let short_id: String = d.device_id.chars().take(12).collect();
                two_line(
                    ui,
                    p,
                    geo.text_cell(0, y, ROW_H),
                    &d.label,
                    &format!("{short_id}… · {}", d.user_id),
                );
            }

            let (chip, tone) = if d.revoked {
                ("Revoked", Tone::Err)
            } else {
                match d.connected {
                    Some(true) => ("Online", Tone::Ok),
                    Some(false) => ("Offline", Tone::Idle),
                    None => ("Active", Tone::Idle),
                }
            };
            let painter = ui.painter().clone();
            theme::paint_chip(
                &painter,
                ui,
                Pos2::new(geo.text_cell(1, y, ROW_H).left(), mid - 11.0),
                chip,
                tone,
                false,
                p,
            );
            let seen = d
                .last_seen_at_secs
                .map(format_relative_secs)
                .unwrap_or_else(|| "Never".into());
            one_line(
                ui,
                geo.text_cell(2, y, ROW_H),
                &seen,
                theme::font(13.0),
                p.text_secondary,
            );
            one_line(
                ui,
                geo.text_cell(3, y, ROW_H),
                &format_relative_secs(d.created_at_secs),
                theme::font(13.0),
                p.text_secondary,
            );

            let mut x = geo.text_cell(4, y, ROW_H).right();
            let mut slot = |label: &str| -> Rect {
                let w = btn_w(ui, label);
                x -= w;
                let r = Rect::from_min_size(Pos2::new(x, mid - 13.0), Vec2::new(w, 26.0));
                x -= 6.0;
                r
            };
            let id = |tag: &str| ui.id().with(("dev", &d.device_id, tag.to_string()));
            if d.revoked {
                // Revoked devices are read-only.
            } else if renaming {
                let r = slot("Save");
                if button_at(ui, p, id("save"), r, "Save", None, BtnKind::Primary).clicked() {
                    act = Some(DeviceAct::SaveRename(d.device_id.clone()));
                }
                let r = slot("Cancel");
                if button_at(
                    ui,
                    p,
                    id("cancel_rename"),
                    r,
                    "Cancel",
                    None,
                    BtnKind::Secondary,
                )
                .clicked()
                {
                    act = Some(DeviceAct::Cancel);
                }
            } else if self.confirm_revoke_device_id.as_deref() == Some(d.device_id.as_str()) {
                let r = slot("Confirm revoke");
                if button_at(
                    ui,
                    p,
                    id("confirm"),
                    r,
                    "Confirm revoke",
                    None,
                    BtnKind::DangerSolid,
                )
                .clicked()
                {
                    act = Some(DeviceAct::Revoke(d.device_id.clone()));
                }
                let r = slot("Cancel");
                if button_at(ui, p, id("cancel"), r, "Cancel", None, BtnKind::Secondary).clicked() {
                    act = Some(DeviceAct::Cancel);
                }
            } else {
                let r = slot("Revoke");
                if button_at(ui, p, id("revoke"), r, "Revoke", None, BtnKind::Danger).clicked() {
                    act = Some(DeviceAct::AskRevoke(d.device_id.clone()));
                }
                let r = slot("Rename");
                if button_at(ui, p, id("rename"), r, "Rename", None, BtnKind::Secondary).clicked() {
                    act = Some(DeviceAct::Rename(d.device_id.clone(), d.label.clone()));
                }
            }
            y += ROW_H;
        }

        let mut page = Page::None;
        if foot > 0.0 {
            page = pager(
                ui,
                p,
                &geo,
                y,
                self.devices_offset,
                items.len(),
                self.devices_total,
                self.devices_has_more,
            );
        }
        match page {
            Page::Next => {
                self.devices_offset += PAGE_LIMIT;
                self.request_refresh();
            }
            Page::Prev => {
                self.devices_offset = self.devices_offset.saturating_sub(PAGE_LIMIT);
                self.request_refresh();
            }
            Page::None => {}
        }

        match act {
            Some(DeviceAct::Rename(did, label)) => {
                self.rename_session_id = None;
                self.rename_device_id = Some(did);
                self.rename_draft = label;
                self.rename_focus = true;
                self.confirm_revoke_device_id = None;
            }
            Some(DeviceAct::SaveRename(did)) => {
                let clean = self.rename_draft.trim().to_string();
                self.rename_device_id = None;
                if !clean.is_empty() {
                    let gw = self.gateway_url.clone();
                    let tok = self.state.current_token();
                    self.spawn_bg(move |tx| {
                        let res = api_client::rename_device(&gw, tok.as_deref(), &did, &clean);
                        let _ = tx.send(BgEvent::MutationFinished {
                            ok_msg: res.is_ok().then(|| "Device renamed".into()),
                            err: res.err(),
                        });
                    });
                }
            }
            Some(DeviceAct::AskRevoke(did)) => self.confirm_revoke_device_id = Some(did),
            Some(DeviceAct::Cancel) => {
                self.rename_device_id = None;
                self.confirm_revoke_device_id = None;
            }
            Some(DeviceAct::Revoke(did)) => {
                self.confirm_revoke_device_id = None;
                let gw = self.gateway_url.clone();
                let tok = self.state.current_token();
                self.spawn_bg(move |tx| {
                    let res = api_client::revoke_device(&gw, tok.as_deref(), &did);
                    let _ = tx.send(BgEvent::MutationFinished {
                        ok_msg: res.is_ok().then(|| "Device revoked".into()),
                        err: res.err(),
                    });
                });
            }
            None => {}
        }
    }

    fn render_nodes(&mut self, ui: &mut egui::Ui, p: &Palette) {
        page_header(ui, p, "Cluster Nodes", None);
        if !self.gateway_running {
            self.offline_strip(ui, p);
            return;
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (val, lbl) in [(NodeFilter::All, "All"), (NodeFilter::Healthy, "Healthy")] {
                if filter_pill(ui, lbl, self.node_filter == val, p).clicked() {
                    self.node_filter = val;
                    self.nodes_offset = 0;
                    self.request_refresh();
                }
            }
            self.search_chip(ui, p);
            self.latency_widget(ui, p);
        });
        ui.add_space(10.0);

        let items = self.nodes.clone();
        let avail = ui.available_width();
        let foot = if self.nodes_total > 0 { FOOT_H } else { 0.0 };
        let body_h = if items.is_empty() {
            EMPTY_H
        } else {
            items.len() as f32 * ROW_H
        };
        let geo = table_chrome(
            ui,
            p,
            avail,
            &[
                Col::Flex(2.0),
                Col::Fixed(130.0),
                Col::Flex(1.2),
                Col::Flex(2.4),
            ],
            &["Node", "Status", "Role", "Peer URL"],
            body_h + foot,
        );
        let mut y = geo.rect.top() + HEAD_H;
        if items.is_empty() {
            let area = Rect::from_min_size(
                Pos2::new(geo.rect.left(), y),
                Vec2::new(geo.rect.width(), EMPTY_H),
            );
            let _ = empty_state(
                ui,
                p,
                area,
                "No cluster nodes reported",
                "This gateway has not registered with a directory yet.",
                None,
            );
        }
        for (i, n) in items.iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(geo.rect.left() + 1.0, y),
                Vec2::new(geo.rect.width() - 2.0, ROW_H),
            );
            row_chrome(ui, p, row, i + 1 == items.len() && foot == 0.0);
            let mid = y + ROW_H / 2.0;
            let cell = geo.text_cell(0, y, ROW_H);
            one_line(ui, cell, &n.node_id, theme::font_bold(13.5), p.text);
            let (chip, tone) = if n.healthy {
                ("Healthy", Tone::Ok)
            } else {
                ("Unreachable", Tone::Err)
            };
            let painter = ui.painter().clone();
            theme::paint_chip(
                &painter,
                ui,
                Pos2::new(geo.text_cell(1, y, ROW_H).left(), mid - 11.0),
                chip,
                tone,
                false,
                p,
            );
            one_line(
                ui,
                geo.text_cell(2, y, ROW_H),
                if n.is_self {
                    "This gateway"
                } else {
                    "Remote peer"
                },
                theme::font(13.0),
                p.text_secondary,
            );
            one_line(
                ui,
                geo.text_cell(3, y, ROW_H),
                &n.peer_url,
                theme::font_mono(12.0),
                p.text_muted,
            );
            y += ROW_H;
        }
        if foot > 0.0 {
            match pager(
                ui,
                p,
                &geo,
                y,
                self.nodes_offset,
                items.len(),
                self.nodes_total,
                self.nodes_has_more,
            ) {
                Page::Next => {
                    self.nodes_offset += PAGE_LIMIT;
                    self.request_refresh();
                }
                Page::Prev => {
                    self.nodes_offset = self.nodes_offset.saturating_sub(PAGE_LIMIT);
                    self.request_refresh();
                }
                Page::None => {}
            }
        }
    }

    fn render_diagnostics(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let busy_label = if self.diagnostics_busy {
            "Checking…"
        } else {
            "Re-run checks"
        };
        if page_header(ui, p, "Diagnostics", Some((busy_label, Icon::Refresh))) {
            self.trigger_diagnostics();
        }
        if self.diagnostics_busy || self.fixing_issue_id.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                let status_line = if let Some(ref fid) = self.fixing_issue_id {
                    match fid.as_str() {
                        "connect_tailscale" => "Launching Tailscale tray and verifying connection…",
                        "enable_tailscale_serve" => "Configuring private Tailscale Serve HTTPS…",
                        "start_gateway" => "Starting Oxidite gateway…",
                        _ => "Applying diagnostic fix…",
                    }
                } else {
                    "Running diagnostics checks…"
                };
                ui.label(
                    RichText::new(status_line)
                        .font(theme::font(12.5))
                        .color(p.text_secondary),
                );
            });
            ui.add_space(8.0);
        }
        let Some(rep) = self.diagnostics.clone() else {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Running checks…").color(p.text_muted));
            });
            return;
        };
        let avail = ui.available_width();
        let body_h = (rep.checks.len().max(1)) as f32 * ROW_H;
        let geo = table_chrome(
            ui,
            p,
            avail,
            &[
                Col::Flex(2.0),
                Col::Fixed(110.0),
                Col::Flex(3.0),
                Col::Fixed(240.0),
            ],
            &["Check", "Status", "Details", ""],
            body_h,
        );
        let mut y = geo.rect.top() + HEAD_H;
        let mut fix: Option<String> = None;
        for (i, c) in rep.checks.iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(geo.rect.left() + 1.0, y),
                Vec2::new(geo.rect.width() - 2.0, ROW_H),
            );
            row_chrome(ui, p, row, i + 1 == rep.checks.len());
            let mid = y + ROW_H / 2.0;
            two_line_plain(ui, p, geo.text_cell(0, y, ROW_H), &c.title, &c.summary);
            let (label, tone) = match c.status.as_str() {
                "ok" => ("OK", Tone::Ok),
                "warn" => ("Warning", Tone::Warn),
                _ => ("Error", Tone::Err),
            };
            let painter = ui.painter().clone();
            theme::paint_chip(
                &painter,
                ui,
                Pos2::new(geo.text_cell(1, y, ROW_H).left(), mid - 11.0),
                label,
                tone,
                c.status == "ok",
                p,
            );
            let detail_cell = geo.text_cell(2, y, ROW_H);
            one_line(
                ui,
                detail_cell,
                c.detail.lines().next().unwrap_or(""),
                theme::font(12.5),
                p.text_muted,
            );
            if !c.detail.trim().is_empty() {
                let _ = ui
                    .interact(
                        detail_cell,
                        ui.id().with(("diag_detail", i)),
                        Sense::hover(),
                    )
                    .on_hover_text(&c.detail);
            }
            if let (Some(fid), Some(flabel)) = (c.fix_id.clone(), c.fix_label.clone()) {
                let this_busy = self.fixing_issue_id.as_deref() == Some(fid.as_str());
                let label = if this_busy {
                    "Fixing…"
                } else {
                    flabel.as_str()
                };
                let label = theme::fit_text(ui, label, &theme::font_bold(12.5), geo.ws[3] - 50.0);
                let label = label.as_str();
                let w = btn_w(ui, label);
                let r = Rect::from_min_size(
                    Pos2::new(geo.text_cell(3, y, ROW_H).right() - w, mid - 13.0),
                    Vec2::new(w, 26.0),
                );
                let any_busy = self.fixing_issue_id.is_some();
                ui.add_enabled_ui(!any_busy, |ui| {
                    if button_at(
                        ui,
                        p,
                        ui.id().with(("fix", i)),
                        r,
                        label,
                        None,
                        BtnKind::Primary,
                    )
                    .clicked()
                    {
                        fix = Some(fid);
                    }
                });
            }
            y += ROW_H;
        }
        if let Some(fid) = fix {
            self.trigger_fix_diagnostic(fid);
        }

        if let Some(log) = self.last_fix_log.clone() {
            ui.add_space(16.0);
            ui.label(
                RichText::new("Last action output")
                    .font(theme::font_bold(14.0))
                    .color(p.text),
            );
            ui.add_space(4.0);
            Frame::new()
                .fill(p.bg_card)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(log)
                            .font(theme::font_mono(12.0))
                            .color(p.text_secondary),
                    );
                });
        }
    }

    fn render_toast(&self, ctx: &egui::Context, p: &Palette) {
        let Some((msg, _)) = &self.toast_msg else {
            return;
        };
        egui::Area::new(egui::Id::new("toast"))
            .order(egui::Order::Foreground)
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-20.0, -20.0))
            .show(ctx, |ui| {
                Frame::new()
                    .fill(p.toast_bg)
                    .corner_radius(CornerRadius::same(theme::RADIUS))
                    .inner_margin(Margin::symmetric(14, 9))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(msg)
                                .font(theme::font_bold(12.5))
                                .color(p.toast_fg),
                        );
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

            egui::Window::new(modal_title(p, "Pair New Device (QR)"))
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
                        .corner_radius(CornerRadius::same(6))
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
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Generating 10-minute single-use pairing QR code...")
                                    .color(p.text_secondary),
                            );
                        });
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

            egui::Window::new(modal_title(p, "Enable Private Phone Access"))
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
                        .corner_radius(CornerRadius::same(6))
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
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Inspecting Tailscale private tailnet & gateway...")
                                    .color(p.text_muted),
                            );
                        });
                    } else if let Some(ref st) = self.phone_status {
                        phone_step_row(
                            ui,
                            "1. Tailscale installed",
                            if st.tailscale_installed {
                                "CLI detected"
                            } else {
                                "Install Tailscale from Prerequisites"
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

            egui::Window::new(modal_title(p, "Setup Prerequisites"))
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
                        .corner_radius(CornerRadius::same(6))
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
                                .unwrap_or_else(|| item.install_command.clone());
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
                            if !missing.is_empty() && rep.installer_available {
                                let install_label = if self.prereq_busy {
                                    "Installing...".to_string()
                                } else {
                                    format!(
                                        "Install via {}",
                                        rep.items
                                            .iter()
                                            .find_map(|i| i.install_method.clone())
                                            .unwrap_or_else(|| "package manager".into())
                                    )
                                };
                                ui.add_enabled_ui(!self.prereq_busy, |ui| {
                                    if styled_button(
                                        ui,
                                        &install_label,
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
        self.render_palette_results(ctx, &p);
        self.render_error_banner(ctx, &p);
        self.render_sidebar(ctx, &p);
        self.render_canvas(ctx, &p);
        self.render_modals(ctx, &p);
        self.render_toast(ctx, &p);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.state.shutdown_embedded();
    }
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

struct Tile {
    title: String,
    chip: String,
    tone: Tone,
    check: bool,
    sub: String,
    target: Option<TileTarget>,
}

#[derive(Clone, Copy)]
enum TileTarget {
    Tab(ActiveTab),
    Phone,
}

#[derive(Clone, Copy)]
#[cfg_attr(not(windows), allow(dead_code))]
enum NavAction {
    Tab(ActiveTab),
    Phone,
    Prereqs,
    CopyUrl,
    Collapse,
    StartupToggle(bool),
    StartupRegister,
}

enum SessionAct {
    Rename(String, String),
    SaveRename(String),
    Open(String),
    Suspend(String),
    AskKill(String),
    Kill(String),
    Cancel,
}

enum DeviceAct {
    Rename(String, String),
    SaveRename(String),
    AskRevoke(String),
    Revoke(String),
    Cancel,
}

enum Page {
    None,
    Prev,
    Next,
}

fn tab_title(tab: ActiveTab) -> &'static str {
    match tab {
        ActiveTab::Overview => "Overview",
        ActiveTab::Sessions => "Sessions",
        ActiveTab::Devices => "Devices",
        ActiveTab::Nodes => "Cluster Nodes",
        ActiveTab::Diagnostics => "Diagnostics",
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BtnKind {
    Primary,
    Secondary,
    Danger,
    DangerSolid,
}

fn btn_colors(kind: BtnKind, p: &Palette) -> (Color32, Color32, Color32) {
    match kind {
        BtnKind::Primary => (p.accent, p.accent_text, p.accent),
        BtnKind::Secondary => (p.bg_btn, p.text, p.border),
        BtnKind::Danger => (Color32::TRANSPARENT, p.red, p.border),
        BtnKind::DangerSolid => (p.red, Color32::WHITE, p.red),
    }
}

fn btn_w(ui: &egui::Ui, label: &str) -> f32 {
    theme::text_size(ui, label, &theme::font_bold(12.5)).x + 22.0
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color32::from_rgba_unmultiplied(
        (a.r() as f32 * inv + b.r() as f32 * t).round() as u8,
        (a.g() as f32 * inv + b.g() as f32 * t).round() as u8,
        (a.b() as f32 * inv + b.b() as f32 * t).round() as u8,
        (a.a() as f32 * inv + b.a() as f32 * t).round() as u8,
    )
}

fn paint_spinner(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32, time: f64) {
    let start_angle = (time * 5.2) as f32;
    let sweep = std::f32::consts::PI * 1.35;
    let steps = 16;
    let pts: Vec<Pos2> = (0..=steps)
        .map(|i| {
            let a = start_angle + sweep * (i as f32 / steps as f32);
            Pos2::new(center.x + radius * a.cos(), center.y + radius * a.sin())
        })
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(2.0_f32, color)));
}

#[allow(clippy::too_many_arguments)]
fn paint_button(
    ui: &egui::Ui,
    resp: &egui::Response,
    rect: Rect,
    label: &str,
    icon: Option<Icon>,
    fill: Color32,
    fg: Color32,
    border: Color32,
) {
    let enabled = ui.is_enabled();
    let hover = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let hover_t = ui.ctx().animate_bool_responsive(resp.id.with("bh"), hover);
    let press_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("bp"), pressed);
    let (fill, fg, border) = if enabled {
        (fill, fg, lerp_color(border, fg, hover_t * 0.25))
    } else {
        (
            fill.gamma_multiply(0.35),
            if ui.visuals().dark_mode {
                Color32::from_rgb(0x9E, 0xA4, 0xB0)
            } else {
                Color32::from_rgb(0x6B, 0x72, 0x80)
            },
            border.gamma_multiply(0.45),
        )
    };
    let dark_mode = ui.visuals().dark_mode;
    let painter = ui.painter();
    let radius = CornerRadius::same(theme::RADIUS);
    painter.rect_filled(rect, radius, fill);
    if hover_t > 0.01 {
        let max_alpha = if dark_mode { 18.0 } else { 14.0 };
        let alpha = (max_alpha * hover_t).round() as u8;
        let overlay = if dark_mode {
            Color32::from_white_alpha(alpha)
        } else {
            Color32::from_black_alpha(alpha)
        };
        painter.rect_filled(rect, radius, overlay);
    }
    if press_t > 0.01 {
        let alpha = (20.0 * press_t).round() as u8;
        painter.rect_filled(rect, radius, Color32::from_black_alpha(alpha));
    }
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0_f32, border),
        StrokeKind::Inside,
    );

    let font = theme::font_bold(12.5);
    let tw = theme::text_size(ui, label, &font).x;
    let icon_w = if icon.is_some() { 13.0 + 6.0 } else { 0.0 };
    let start = rect.center().x - (icon_w + tw) / 2.0;
    if let Some(ic) = icon {
        theme::paint_icon(
            painter,
            ic,
            Pos2::new(start + 6.5, rect.center().y),
            13.0,
            fg,
            1.8,
        );
    }
    painter.text(
        Pos2::new(start + icon_w, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        font,
        fg,
    );
    if hover {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
}

/// A button painted into an explicit rectangle (table rows, top bar cells).
fn button_at(
    ui: &egui::Ui,
    p: &Palette,
    id: egui::Id,
    rect: Rect,
    label: &str,
    icon: Option<Icon>,
    kind: BtnKind,
) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let (fill, fg, border) = btn_colors(kind, p);
    paint_button(ui, &resp, rect, label, icon, fill, fg, border);
    resp
}

/// A button that takes its place in the normal layout flow.
fn flow_button(
    ui: &mut egui::Ui,
    p: &Palette,
    label: &str,
    icon: Option<Icon>,
    kind: BtnKind,
) -> egui::Response {
    let w = btn_w(ui, label) + if icon.is_some() { 19.0 } else { 0.0 };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let (fill, fg, border) = btn_colors(kind, p);
    paint_button(ui, &resp, rect, label, icon, fill, fg, border);
    resp
}

/// Colour-parameterised flow button used by the modals.
fn styled_button(
    ui: &mut egui::Ui,
    text: &str,
    fill: Color32,
    fg: Color32,
    border: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(btn_w(ui, text), 28.0), Sense::click());
    paint_button(ui, &resp, rect, text, None, fill, fg, border);
    resp
}

fn filter_pill(ui: &mut egui::Ui, label: &str, active: bool, p: &Palette) -> egui::Response {
    let font = theme::font_bold(12.5);
    let w = theme::text_size(ui, label, &font).x + 24.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let hover = resp.hovered();
    let hover_t = ui.ctx().animate_bool_responsive(resp.id.with("fph"), hover);
    let active_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("fpa"), active);
    let base_fill = lerp_color(Color32::TRANSPARENT, p.row_hover, hover_t);
    let fill = lerp_color(base_fill, p.accent_tint, active_t);
    let base_fg = lerp_color(p.text_secondary, p.text, hover_t);
    let fg = lerp_color(base_fg, p.accent_fg, active_t);
    let base_border = lerp_color(p.border, p.text_muted, hover_t);
    let border = lerp_color(base_border, p.accent_fg, active_t);
    theme::rect_border(ui.painter(), rect, theme::RADIUS, fill, border);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    if hover {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    resp
}

fn pill_badge(ui: &mut egui::Ui, label: &str, fill: Color32, fg: Color32) {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(8, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(label).font(theme::font(12.0)).color(fg));
        });
}

// ---------------------------------------------------------------------------
// Sidebar pieces
// ---------------------------------------------------------------------------

fn nav_item(
    ui: &mut egui::Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    badge: Option<(String, bool)>,
    active: bool,
    collapsed: bool,
) -> egui::Response {
    let (outer, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    let rect = outer.shrink2(Vec2::new(8.0, 0.0));
    let hovered = resp.hovered();
    let hover_t = ui
        .ctx()
        .animate_bool_responsive(resp.id.with("nh"), hovered);
    let active_t = ui.ctx().animate_bool_responsive(resp.id.with("na"), active);
    let painter = ui.painter();
    let bg_hover = lerp_color(Color32::TRANSPARENT, p.row_hover, hover_t);
    let bg = lerp_color(bg_hover, p.accent_tint, active_t);
    if bg.a() > 0 {
        painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), bg);
    }
    if active_t > 0.05 {
        let ind_h = (rect.height() - 12.0) * active_t;
        let ind = Rect::from_center_size(
            Pos2::new(rect.left() + 1.5, rect.center().y),
            Vec2::new(3.0, ind_h),
        );
        painter.rect_filled(ind, CornerRadius::same(2), p.accent_fg);
    }
    let fg_hover = lerp_color(p.text_secondary, p.text, hover_t);
    let fg = lerp_color(fg_hover, p.accent_fg, active_t);
    let icon_hover = lerp_color(p.text_muted, p.text_secondary, hover_t);
    let icon_col = lerp_color(icon_hover, p.accent_fg, active_t);
    if collapsed {
        theme::paint_icon(painter, icon, rect.center(), 17.0, icon_col, 1.7);
    } else {
        theme::paint_icon(
            painter,
            icon,
            Pos2::new(rect.left() + 18.0, rect.center().y),
            16.0,
            icon_col,
            1.7,
        );
        painter.text(
            Pos2::new(rect.left() + 36.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            if active {
                theme::font_bold(13.5)
            } else {
                theme::font(13.5)
            },
            fg,
        );
        if let Some((text, accent)) = badge {
            painter.text(
                Pos2::new(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                text,
                theme::font_mono(11.5),
                if accent || active {
                    p.accent_fg
                } else {
                    p.text_muted
                },
            );
        }
    }
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if collapsed {
        resp.on_hover_text(label)
    } else {
        resp
    }
}

fn nav_group(ui: &mut egui::Ui, p: &Palette, label: &str, collapsed: bool) {
    let w = ui.available_width();
    if collapsed {
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 14.0), Sense::hover());
        ui.painter().hline(
            (r.left() + 16.0)..=(r.right() - 16.0),
            r.center().y,
            Stroke::new(1.0_f32, p.border),
        );
    } else {
        let (r, _) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::hover());
        ui.painter().text(
            Pos2::new(r.left() + 16.0, r.center().y + 6.0),
            Align2::LEFT_CENTER,
            label,
            theme::font_mono(10.5),
            p.text_muted,
        );
    }
}

fn startup_item(
    ui: &mut egui::Ui,
    p: &Palette,
    pill: &str,
    tone: Tone,
    collapsed: bool,
) -> egui::Response {
    let resp = nav_item(ui, p, Icon::Power, "Startup", None, false, collapsed);
    if !collapsed {
        let rect = resp.rect.shrink2(Vec2::new(8.0, 0.0));
        let font = theme::font_bold(10.5);
        let (bg, fg) = tone.colors(p);
        let w = theme::text_size(ui, pill, &font).x + 14.0;
        let chip = Rect::from_center_size(
            Pos2::new(rect.right() - 10.0 - w / 2.0, rect.center().y),
            Vec2::new(w, 18.0),
        );
        ui.painter()
            .rect_filled(chip, CornerRadius::same(theme::RADIUS), bg);
        ui.painter()
            .text(chip.center(), Align2::CENTER_CENTER, pill, font, fg);
    }
    resp
}

// ---------------------------------------------------------------------------
// Page + table building blocks
// ---------------------------------------------------------------------------

const ROW_H: f32 = 54.0;
const HEAD_H: f32 = 36.0;
const FOOT_H: f32 = 46.0;
const EMPTY_H: f32 = 168.0;

/// Page title with an optional accent link on the right (Render's "Invite your team").
fn page_header(ui: &mut egui::Ui, p: &Palette, title: &str, action: Option<(&str, Icon)>) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::hover());
    ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        title,
        theme::font_bold(28.0),
        p.text,
    );
    let mut clicked = false;
    if let Some((label, icon)) = action {
        let font = theme::font_bold(13.0);
        let tw = theme::text_size(ui, label, &font).x;
        let w = tw + 14.0 + 8.0 + 8.0;
        let arect = Rect::from_min_size(
            Pos2::new(rect.right() - w, rect.center().y - 14.0),
            Vec2::new(w, 28.0),
        );
        let resp = ui.interact(arect, ui.id().with(("hdr_action", label)), Sense::click());
        let col = if resp.hovered() { p.text } else { p.accent_fg };
        theme::paint_icon(
            ui.painter(),
            icon,
            Pos2::new(arect.left() + 7.0, arect.center().y),
            14.0,
            col,
            2.0,
        );
        ui.painter().text(
            Pos2::new(arect.left() + 22.0, arect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            col,
        );
        clicked = resp.on_hover_cursor(CursorIcon::PointingHand).clicked();
    }
    ui.add_space(14.0);
    clicked
}

enum Col {
    Fixed(f32),
    Flex(f32),
}

struct TableGeo {
    rect: Rect,
    xs: Vec<f32>,
    ws: Vec<f32>,
}

impl TableGeo {
    fn new(rect: Rect, spec: &[Col]) -> Self {
        let fixed: f32 = spec
            .iter()
            .map(|c| if let Col::Fixed(w) = c { *w } else { 0.0 })
            .sum();
        let weight: f32 = spec
            .iter()
            .map(|c| if let Col::Flex(w) = c { *w } else { 0.0 })
            .sum();
        let rest = (rect.width() - fixed).max(0.0);
        let mut xs = Vec::with_capacity(spec.len());
        let mut ws = Vec::with_capacity(spec.len());
        let mut x = rect.left();
        for c in spec {
            let w = match c {
                Col::Fixed(w) => *w,
                Col::Flex(f) => rest * f / weight.max(0.001),
            };
            xs.push(x);
            ws.push(w);
            x += w;
        }
        Self { rect, xs, ws }
    }

    /// Column cell inset by 14px of horizontal padding.
    fn text_cell(&self, col: usize, y: f32, h: f32) -> Rect {
        Rect::from_min_size(
            Pos2::new(self.xs[col] + 14.0, y),
            Vec2::new((self.ws[col] - 28.0).max(0.0), h),
        )
    }
}

/// Allocates the table, paints its border and header, and returns the column geometry.
fn table_chrome(
    ui: &mut egui::Ui,
    p: &Palette,
    avail: f32,
    spec: &[Col],
    heads: &[&str],
    body_h: f32,
) -> TableGeo {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(avail, HEAD_H + body_h), Sense::hover());
    let painter = ui.painter().clone();
    theme::rect_border(&painter, rect, theme::RADIUS, p.bg_card, p.border);
    let band = Rect::from_min_size(
        rect.min + Vec2::splat(1.0),
        Vec2::new(rect.width() - 2.0, HEAD_H - 1.0),
    );
    painter.rect_filled(
        band,
        CornerRadius {
            nw: 3,
            ne: 3,
            sw: 0,
            se: 0,
        },
        p.bg_sidebar,
    );
    painter.hline(
        rect.x_range(),
        rect.top() + HEAD_H,
        Stroke::new(1.0_f32, p.border),
    );
    let geo = TableGeo::new(rect, spec);
    for (i, h) in heads.iter().enumerate() {
        if h.is_empty() {
            continue;
        }
        let cell = geo.text_cell(i, rect.top(), HEAD_H);
        painter.text(
            Pos2::new(cell.left(), rect.top() + HEAD_H / 2.0),
            Align2::LEFT_CENTER,
            h,
            theme::font_bold(12.0),
            p.text_muted,
        );
    }
    geo
}

fn row_chrome(ui: &egui::Ui, p: &Palette, row: Rect, last: bool) {
    if ui.rect_contains_pointer(row) {
        ui.painter()
            .rect_filled(row, CornerRadius::ZERO, p.row_hover);
    }
    if !last {
        ui.painter().hline(
            (row.left() + 1.0)..=(row.right() - 1.0),
            row.bottom() - 0.5,
            Stroke::new(1.0_f32, p.border),
        );
    }
}

fn two_line(ui: &egui::Ui, p: &Palette, cell: Rect, title: &str, sub: &str) {
    let tf = theme::font_bold(13.5);
    let sf = theme::font_mono(11.5);
    let t = theme::fit_text(ui, title, &tf, cell.width());
    let s = theme::fit_text(ui, sub, &sf, cell.width());
    let painter = ui.painter();
    painter.text(
        Pos2::new(cell.left(), cell.center().y - 9.0),
        Align2::LEFT_CENTER,
        t,
        tf,
        p.text,
    );
    painter.text(
        Pos2::new(cell.left(), cell.center().y + 10.0),
        Align2::LEFT_CENTER,
        s,
        sf,
        p.text_muted,
    );
}

fn two_line_plain(ui: &egui::Ui, p: &Palette, cell: Rect, title: &str, sub: &str) {
    let tf = theme::font_bold(13.5);
    let sf = theme::font(12.0);
    let t = theme::fit_text(ui, title, &tf, cell.width());
    let s = theme::fit_text(ui, sub, &sf, cell.width());
    let painter = ui.painter();
    painter.text(
        Pos2::new(cell.left(), cell.center().y - 9.0),
        Align2::LEFT_CENTER,
        t,
        tf,
        p.text,
    );
    painter.text(
        Pos2::new(cell.left(), cell.center().y + 10.0),
        Align2::LEFT_CENTER,
        s,
        sf,
        p.text_muted,
    );
}

fn one_line(ui: &egui::Ui, cell: Rect, text: &str, font: egui::FontId, color: Color32) {
    let t = theme::fit_text(ui, text, &font, cell.width());
    ui.painter().text(
        Pos2::new(cell.left(), cell.center().y),
        Align2::LEFT_CENTER,
        t,
        font,
        color,
    );
}

#[allow(clippy::too_many_arguments)]
fn pager(
    ui: &mut egui::Ui,
    p: &Palette,
    geo: &TableGeo,
    y: f32,
    offset: usize,
    shown: usize,
    total: usize,
    has_more: bool,
) -> Page {
    let r = Rect::from_min_size(
        Pos2::new(geo.rect.left(), y),
        Vec2::new(geo.rect.width(), FOOT_H),
    );
    ui.painter().hline(
        (r.left() + 1.0)..=(r.right() - 1.0),
        r.top() + 0.5,
        Stroke::new(1.0_f32, p.border),
    );
    let eff_offset = offset.min(total);
    let (start, end) = if total == 0 || shown == 0 {
        (0, 0)
    } else {
        (eff_offset + 1, (eff_offset + shown).min(total))
    };
    ui.painter().text(
        Pos2::new(r.left() + 14.0, r.center().y),
        Align2::LEFT_CENTER,
        format!("Showing {start}–{end} of {total}"),
        theme::font(12.5),
        p.text_muted,
    );
    let next = Rect::from_min_size(
        Pos2::new(r.right() - 14.0 - 60.0, r.center().y - 14.0),
        Vec2::new(60.0, 28.0),
    );
    let prev = Rect::from_min_size(
        Pos2::new(next.left() - 8.0 - 60.0, r.center().y - 14.0),
        Vec2::new(60.0, 28.0),
    );
    let mut page = Page::None;
    ui.add_enabled_ui(offset > 0, |ui| {
        if button_at(
            ui,
            p,
            ui.id().with("pg_prev"),
            prev,
            "Prev",
            None,
            BtnKind::Secondary,
        )
        .clicked()
        {
            page = Page::Prev;
        }
    });
    ui.add_enabled_ui(has_more, |ui| {
        if button_at(
            ui,
            p,
            ui.id().with("pg_next"),
            next,
            "Next",
            None,
            BtnKind::Secondary,
        )
        .clicked()
        {
            page = Page::Next;
        }
    });
    page
}

/// Centred empty state inside a table body; returns true when the call-to-action is clicked.
fn empty_state(
    ui: &mut egui::Ui,
    p: &Palette,
    area: Rect,
    title: &str,
    sub: &str,
    cta: Option<(&str, Icon)>,
) -> bool {
    let c = area.center();
    let dy = if cta.is_some() { -22.0 } else { -6.0 };
    ui.painter().text(
        Pos2::new(c.x, c.y + dy - 12.0),
        Align2::CENTER_CENTER,
        title,
        theme::font_bold(15.0),
        p.text,
    );
    ui.painter().text(
        Pos2::new(c.x, c.y + dy + 10.0),
        Align2::CENTER_CENTER,
        sub,
        theme::font(13.0),
        p.text_muted,
    );
    let mut clicked = false;
    if let Some((label, icon)) = cta {
        let w = btn_w(ui, label) + 19.0;
        let r = Rect::from_center_size(Pos2::new(c.x, c.y + 38.0), Vec2::new(w, 30.0));
        clicked = button_at(
            ui,
            p,
            ui.id().with(("empty_cta", label)),
            r,
            label,
            Some(icon),
            BtnKind::Primary,
        )
        .clicked();
    }
    clicked
}

// ---------------------------------------------------------------------------
// Modal pieces
// ---------------------------------------------------------------------------

fn modal_title(p: &Palette, text: &str) -> RichText {
    RichText::new(text)
        .font(theme::font_bold(15.0))
        .color(p.text)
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
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(title)
                            .font(theme::font_bold(13.0))
                            .color(p.text),
                    );
                    ui.label(
                        RichText::new(sub)
                            .font(theme::font(12.0))
                            .color(p.text_muted),
                    );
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
            pill_badge(ui, "Device paired · QR disabled", p.green_soft, p.green);
            ui.add_space(8.0);
            Frame::new()
                .fill(p.bg_detail)
                .stroke(Stroke::new(1.0_f32, p.green))
                .corner_radius(CornerRadius::same(theme::RADIUS))
                .inner_margin(Margin::same(18))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new("Connected & paired")
                            .font(theme::font_bold(15.0))
                            .color(p.green),
                    );
                    let sub = match &live.consumed_device {
                        Some(name) => {
                            format!("{name} connected. This single-use QR code is permanently disabled.")
                        }
                        None => "Device connected. This single-use QR code is permanently disabled."
                            .into(),
                    };
                    ui.label(RichText::new(sub).font(theme::font(12.5)).color(p.text_secondary));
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
            pill_badge(ui, &countdown, p.idle_bg, p.idle_fg);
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
                "Scan on this host, or use Enable Phone (QR) first for remote phone pairing."
            };
            ui.label(RichText::new(caption).font(theme::font(12.0)).color(p.text_muted));
        }
    });

    ui.add_space(8.0);
    Frame::new()
        .fill(p.bg_input)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(&live.pair_url)
                    .font(theme::font_mono(11.5))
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
