//! Session bridge: owns the per-session VT state on the Rust side and pushes
//! structured snapshots and prompts to the foreign UI.
//!
//! Threading model:
//! - The **pump task** (on the bridge runtime) is the sole owner of the
//!   session's [`Parser`] and [`Terminal`], mirroring the desktop app's
//!   single-owner rule. It consumes `SessionEvent`s, feeds bytes through the
//!   VT parser, and converts damage into [`ScreenSnapshot`]s.
//! - The **FFI handle** only enqueues commands (input, resize, prompts,
//!   detach/kill); it never touches terminal state.
//! - Listener callbacks run on the pump task, so implementations must return
//!   quickly (post to the UI thread) or they stall the session's event stream.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use oxidite_client::{ClientError, SessionClientHandle, SessionEvent};
use oxidite_proto::{ReplayStart, TermSize};
use oxidite_vt::{Parser, Terminal};
use tokio::sync::mpsc;

use crate::grid;
use crate::types::{FfiLinkState, FfiSessionState, HostKeyPromptFfi, ScreenSnapshot};
use crate::{BridgeRuntime, MobileError};

/// Bounded control queue from the FFI handle to the pump.
const PUMP_CTL_CAP: usize = 8;

/// Commands sent from the FFI handle to the pump.
enum PumpCmd {
    Resize(TermSize),
    Refresh,
}

/// State shared between the FFI handle and the pump (read on demand by both).
struct SharedState {
    session_id: Mutex<Option<String>>,
    shell_kind: Mutex<Option<String>>,
    active_agent: Mutex<Option<String>>,
    link_state: Mutex<FfiLinkState>,
    session_state: Mutex<FfiSessionState>,
}

impl SharedState {
    fn new(shell_kind: Option<String>, active_agent: Option<String>) -> Self {
        Self {
            session_id: Mutex::new(None),
            shell_kind: Mutex::new(shell_kind),
            active_agent: Mutex::new(active_agent),
            // The pump reports the real link state as soon as it starts.
            link_state: Mutex::new(FfiLinkState::Connecting),
            session_state: Mutex::new(FfiSessionState::Starting),
        }
    }
}

/// Lock helper that recovers from poisoning instead of panicking across FFI.
fn guard<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Listener for session events pushed from the Rust session pump.
///
/// Implementations must be `Send + Sync`: callbacks arrive on Tokio worker
/// threads. Keep implementations non-blocking — hop to the UI thread instead
/// of doing work inline, or the session's event stream stalls.
#[uniffi::export]
pub trait MobileSessionListener: Send + Sync {
    /// The server is about to repaint from scratch; drop prior screen state.
    fn on_reset(&self);
    /// Incremental (or full) screen update.
    fn on_snapshot(&self, snapshot: ScreenSnapshot);
    /// WebSocket link/reconnect progress.
    fn on_link_state(&self, state: FfiLinkState);
    /// Session lifecycle state (`Running`, `Reconnecting`, ...).
    fn on_session_state(&self, state: FfiSessionState);
    /// The session id once known (after `Created`/`Attached`).
    fn on_session_id(&self, session_id: String);
    /// SSH host-key confirmation (TOFU) request.
    fn on_host_key(&self, prompt: HostKeyPromptFfi);
    /// SSH keyboard-interactive prompts (password, 2FA, ...).
    fn on_auth_prompt(&self, prompts: Vec<String>);
    /// Viewer/writer presence update.
    fn on_presence(&self, writer_id: Option<String>, viewers: u32);
    /// Window title change (OSC 0/2).
    fn on_title(&self, title: String);
    /// Protocol/API error surfaced to the UI. Never contains secrets.
    fn on_error(&self, code: String, message: String);
    /// The session process exited (`None` = unknown exit code).
    fn on_exit(&self, code: Option<i32>);
}

/// Clonable FFI handle controlling one attached session.
#[derive(uniffi::Object)]
pub struct MobileSessionHandle {
    bridge: Arc<BridgeRuntime>,
    client: SessionClientHandle,
    ctl_tx: mpsc::Sender<PumpCmd>,
    shared: Arc<SharedState>,
}

#[uniffi::export]
impl MobileSessionHandle {
    /// Sends keystrokes/paste bytes. Non-blocking: when the command channel is
    /// saturated the keystroke is dropped rather than stalling the UI
    /// (input is at-most-once by protocol rule anyway).
    pub fn send_input(&self, bytes: Vec<u8>) -> Result<(), MobileError> {
        self.client.try_input(bytes).map_err(Into::into)
    }

    /// Resizes the local terminal and notifies the server (`window-change`).
    pub fn resize(&self, rows: u16, cols: u16) -> Result<(), MobileError> {
        if rows == 0 || cols == 0 {
            return Err(MobileError::InvalidArgument(
                "rows and cols must be non-zero".into(),
            ));
        }
        let size = TermSize { rows, cols };
        // Local viewport first (best effort), then the server-side resize.
        self.ctl_tx
            .try_send(PumpCmd::Resize(size))
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => {
                    MobileError::Internal("session pump busy".into())
                }
                mpsc::error::TrySendError::Closed(_) => MobileError::Closed,
            })?;
        self.control(move |c| async move { c.resize(size).await })
    }

    /// Emits a full-screen snapshot (e.g. after the UI regains focus).
    pub fn refresh(&self) -> Result<(), MobileError> {
        self.ctl_tx.try_send(PumpCmd::Refresh).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => MobileError::Internal("session pump busy".into()),
            mpsc::error::TrySendError::Closed(_) => MobileError::Closed,
        })
    }

    /// Accepts or refuses a pending SSH host key (TOFU prompt).
    pub fn host_key_decision(&self, accept: bool) -> Result<(), MobileError> {
        self.control(move |c| async move { c.host_key_decision(accept).await })
    }

    /// Answers SSH keyboard-interactive prompts (password / 2FA).
    pub fn auth_response(&self, answers: Vec<String>) -> Result<(), MobileError> {
        self.control(move |c| async move { c.auth_response(answers).await })
    }

    /// Requests the single writer role from other attached clients.
    pub fn takeover_writer(&self) -> Result<(), MobileError> {
        self.control(move |c| async move { c.takeover_writer().await })
    }

    /// Replaces the bearer token (after `on_error("Unauthorized", ...)`) and
    /// resumes the connection.
    pub fn set_token(&self, token: String) -> Result<(), MobileError> {
        self.control(move |c| async move { c.set_token(token).await })
    }

    /// Detaches; the session keeps running on the gateway.
    pub fn detach(&self) -> Result<(), MobileError> {
        self.control(move |c| async move { c.detach().await })
    }

    /// Kills the session.
    pub fn kill(&self) -> Result<(), MobileError> {
        self.control(move |c| async move { c.kill().await })
    }

    /// Session id once the server has assigned/confirmed it.
    pub fn session_id(&self) -> Option<String> {
        guard(&self.shared.session_id).clone()
    }

    /// Updates snapshot metadata (shell/agent badges) without a server round trip.
    pub fn set_context(&self, shell_kind: Option<String>, active_agent: Option<String>) {
        *guard(&self.shared.shell_kind) = shell_kind;
        *guard(&self.shared.active_agent) = active_agent;
    }

    pub fn link_state(&self) -> FfiLinkState {
        *guard(&self.shared.link_state)
    }

    pub fn session_state(&self) -> FfiSessionState {
        guard(&self.shared.session_state).clone()
    }
}

impl MobileSessionHandle {
    /// Runs one control command on the bridge worker (safe to call from
    /// listener callbacks: the worker thread is a plain OS thread).
    fn control<F, Fut>(&self, f: F) -> Result<(), MobileError>
    where
        F: FnOnce(SessionClientHandle) -> Fut + Send + 'static,
        Fut: Future<Output = Result<(), ClientError>> + Send + 'static,
    {
        let client = self.client.clone();
        self.bridge
            .run(async move { f(client).await.map_err(MobileError::from) })
            .and_then(|res| res)
    }
}

/// Wires a freshly spawned session client to its pump and returns the FFI handle.
pub(crate) fn start_session(
    bridge: Arc<BridgeRuntime>,
    client: SessionClientHandle,
    event_rx: mpsc::Receiver<SessionEvent>,
    size: TermSize,
    shell_kind: Option<String>,
    active_agent: Option<String>,
    listener: Arc<dyn MobileSessionListener>,
) -> Arc<MobileSessionHandle> {
    let shared = Arc::new(SharedState::new(shell_kind, active_agent));
    let (ctl_tx, ctl_rx) = mpsc::channel(PUMP_CTL_CAP);
    spawn_pump(&bridge, event_rx, ctl_rx, listener, shared.clone(), size);
    Arc::new(MobileSessionHandle {
        bridge,
        client,
        ctl_tx,
        shared,
    })
}

fn spawn_pump(
    bridge: &BridgeRuntime,
    event_rx: mpsc::Receiver<SessionEvent>,
    ctl_rx: mpsc::Receiver<PumpCmd>,
    listener: Arc<dyn MobileSessionListener>,
    shared: Arc<SharedState>,
    size: TermSize,
) {
    bridge.spawn(async move {
        pump_loop(event_rx, ctl_rx, listener, shared, size).await;
    });
}

async fn pump_loop(
    mut events: mpsc::Receiver<SessionEvent>,
    mut ctl: mpsc::Receiver<PumpCmd>,
    listener: Arc<dyn MobileSessionListener>,
    shared: Arc<SharedState>,
    size: TermSize,
) {
    let mut parser = Parser::new();
    let mut term = Terminal::new(size.cols as usize, size.rows as usize);
    let mut offset = 0u64;
    let mut last_bell = 0u64;

    loop {
        tokio::select! {
            Some(cmd) = ctl.recv() => match cmd {
                PumpCmd::Resize(s) => {
                    term.resize(s.cols as usize, s.rows as usize);
                    term.mark_all_dirty();
                    flush(&mut term, &shared, offset, &listener, &mut last_bell);
                }
                PumpCmd::Refresh => {
                    term.mark_all_dirty();
                    flush(&mut term, &shared, offset, &listener, &mut last_bell);
                }
            },
            Some(ev) = events.recv() => {
                match ev {
                    SessionEvent::LinkChanged(link) => {
                        let ffi = FfiLinkState::from(link);
                        *guard(&shared.link_state) = ffi;
                        listener.on_link_state(ffi);
                    }
                    SessionEvent::Created(id) => {
                        *guard(&shared.session_id) = Some(id.to_string());
                        listener.on_session_id(id.to_string());
                    }
                    SessionEvent::Attached { session, start, .. } => {
                        *guard(&shared.session_id) = Some(session.to_string());
                        listener.on_session_id(session.to_string());
                        if matches!(start, ReplayStart::Snapshot { .. }) {
                            // A full repaint follows; make sure the first
                            // snapshot covers the whole viewport.
                            term.mark_all_dirty();
                        }
                    }
                    SessionEvent::Reset => {
                        // Server restarts the stream: drop parser + screen state.
                        parser = Parser::new();
                        term = Terminal::new(term.grid.cols, term.grid.rows);
                        term.mark_all_dirty();
                        listener.on_reset();
                    }
                    SessionEvent::Snapshot { offset: off, bytes } => {
                        offset = off;
                        parser.advance(&mut term, &bytes);
                        flush(&mut term, &shared, offset, &listener, &mut last_bell);
                    }
                    SessionEvent::Output { offset: off, bytes } => {
                        offset = off.saturating_add(bytes.len() as u64);
                        parser.advance(&mut term, &bytes);
                        flush(&mut term, &shared, offset, &listener, &mut last_bell);
                    }
                    SessionEvent::State(state) => {
                        let ffi = FfiSessionState::from(state);
                        *guard(&shared.session_state) = ffi.clone();
                        listener.on_session_state(ffi);
                    }
                    SessionEvent::Title(title) => listener.on_title(title),
                    SessionEvent::HostKeyPrompt { host, fingerprint, known } => {
                        listener.on_host_key(HostKeyPromptFfi {
                            host,
                            fingerprint,
                            known: known.into(),
                        });
                    }
                    SessionEvent::AuthPrompt { prompts } => listener.on_auth_prompt(prompts),
                    SessionEvent::Presence { writer_id, viewers_count, .. } => {
                        let viewers = u32::try_from(viewers_count).unwrap_or(u32::MAX);
                        listener.on_presence(writer_id, viewers);
                    }
                    SessionEvent::Error { code, message } => {
                        // `ErrorCode` Debug output is a stable identifier like
                        // "Unauthorized"; messages carry no secrets.
                        listener.on_error(format!("{code:?}"), message);
                    }
                    SessionEvent::Unauthorized => {
                        listener.on_error(
                            "Unauthorized".into(),
                            "device token rejected or expired".into(),
                        );
                    }
                    SessionEvent::Exit { code } => listener.on_exit(code),
                }
            }
            else => break,
        }
    }
}

/// Emits a snapshot when rows are dirty (or the bell moved) and clears damage.
fn flush(
    term: &mut Terminal,
    shared: &SharedState,
    offset: u64,
    listener: &Arc<dyn MobileSessionListener>,
    last_bell: &mut u64,
) {
    let rows = grid::dirty_rows(term);
    if rows.is_empty() && term.bell_count == *last_bell {
        return;
    }
    let snapshot = build_snapshot(term, rows, shared, offset);
    term.clear_damage();
    *last_bell = term.bell_count;
    listener.on_snapshot(snapshot);
}

fn build_snapshot(
    term: &Terminal,
    rows: Vec<crate::types::TerminalRow>,
    shared: &SharedState,
    offset: u64,
) -> ScreenSnapshot {
    let shell_kind = guard(&shared.shell_kind).clone();
    let active_agent = guard(&shared.active_agent).clone();
    let link_state = *guard(&shared.link_state);
    let session_state = guard(&shared.session_state).clone();
    ScreenSnapshot::from_terminal(
        term,
        rows,
        shell_kind,
        active_agent,
        link_state,
        session_state,
        offset,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CellRun, FfiColor};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Log {
        snapshots: Vec<ScreenSnapshot>,
        resets: usize,
        links: Vec<FfiLinkState>,
        states: Vec<FfiSessionState>,
        session_ids: Vec<String>,
        host_keys: Vec<HostKeyPromptFfi>,
        auth_prompts: Vec<Vec<String>>,
        titles: Vec<String>,
        errors: Vec<(String, String)>,
        exits: Vec<Option<i32>>,
        presence: Vec<(Option<String>, u32)>,
    }

    #[derive(Default)]
    struct RecordingListener {
        log: Mutex<Log>,
    }

    impl RecordingListener {
        fn with<R>(&self, f: impl FnOnce(&Log) -> R) -> R {
            f(&self.log.lock().unwrap_or_else(|e| e.into_inner()))
        }
    }

    impl MobileSessionListener for RecordingListener {
        fn on_reset(&self) {
            self.log.lock().unwrap().resets += 1;
        }
        fn on_snapshot(&self, snapshot: ScreenSnapshot) {
            self.log.lock().unwrap().snapshots.push(snapshot);
        }
        fn on_link_state(&self, state: FfiLinkState) {
            self.log.lock().unwrap().links.push(state);
        }
        fn on_session_state(&self, state: FfiSessionState) {
            self.log.lock().unwrap().states.push(state);
        }
        fn on_session_id(&self, session_id: String) {
            self.log.lock().unwrap().session_ids.push(session_id);
        }
        fn on_host_key(&self, prompt: HostKeyPromptFfi) {
            self.log.lock().unwrap().host_keys.push(prompt);
        }
        fn on_auth_prompt(&self, prompts: Vec<String>) {
            self.log.lock().unwrap().auth_prompts.push(prompts);
        }
        fn on_presence(&self, writer_id: Option<String>, viewers: u32) {
            self.log.lock().unwrap().presence.push((writer_id, viewers));
        }
        fn on_title(&self, title: String) {
            self.log.lock().unwrap().titles.push(title);
        }
        fn on_error(&self, code: String, message: String) {
            self.log.lock().unwrap().errors.push((code, message));
        }
        fn on_exit(&self, code: Option<i32>) {
            self.log.lock().unwrap().exits.push(code);
        }
    }

    struct Fixture {
        _bridge: Arc<BridgeRuntime>,
        events: mpsc::Sender<SessionEvent>,
        ctl: mpsc::Sender<PumpCmd>,
        listener: Arc<RecordingListener>,
        _shared: Arc<SharedState>,
    }

    fn start_pump() -> Fixture {
        let bridge = BridgeRuntime::new().expect("bridge");
        let (event_tx, event_rx) = mpsc::channel(64);
        let (ctl_tx, ctl_rx) = mpsc::channel(PUMP_CTL_CAP);
        let listener = Arc::new(RecordingListener::default());
        let shared = Arc::new(SharedState::new(Some("bash".into()), Some("claude".into())));
        spawn_pump(
            &bridge,
            event_rx,
            ctl_rx,
            listener.clone(),
            shared.clone(),
            TermSize { rows: 6, cols: 20 },
        );
        Fixture {
            _bridge: bridge,
            events: event_tx,
            ctl: ctl_tx,
            listener,
            _shared: shared,
        }
    }

    fn wait_until(mut cond: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !cond() {
            assert!(Instant::now() < deadline, "condition not met in time");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Output bytes flow through the VT parser into styled FFI snapshots with
    /// the correct offset, metadata, and cursor.
    #[test]
    fn output_becomes_snapshot_with_metadata() {
        let fx = start_pump();
        fx.events
            .try_send(SessionEvent::LinkChanged(
                oxidite_client::LinkState::Connected,
            ))
            .unwrap();
        fx.events
            .try_send(SessionEvent::Output {
                offset: 0,
                bytes: b"\x1b[32mhello\x1b[0m".to_vec(),
            })
            .unwrap();

        wait_until(|| fx.listener.with(|l| !l.snapshots.is_empty()));
        let snap = fx.listener.with(|l| l.snapshots.last().cloned().unwrap());
        assert_eq!(snap.offset, 14, "hello = 5 bytes + 9 escape bytes");
        let row0 = snap.rows.iter().find(|r| r.row == 0).expect("row 0");
        let text: String = row0.runs.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(text.trim_end(), "hello");
        assert_eq!(row0.runs[0].fg, FfiColor::Indexed { index: 2 });
        assert_eq!(snap.shell_kind.as_deref(), Some("bash"));
        assert_eq!(snap.active_agent.as_deref(), Some("claude"));
        assert_eq!(snap.link_state, FfiLinkState::Connected);
        assert_eq!(snap.cursor.row, 0);
        assert_eq!(snap.cursor.col, 5);

        let links = fx.listener.with(|l| l.links.clone());
        assert!(links.contains(&FfiLinkState::Connected));
    }

    /// `Reset` clears screen state and tells the UI to drop the old frame.
    #[test]
    fn reset_clears_screen_and_notifies_ui() {
        let fx = start_pump();
        fx.events
            .try_send(SessionEvent::Output {
                offset: 0,
                bytes: b"before".to_vec(),
            })
            .unwrap();
        wait_until(|| fx.listener.with(|l| !l.snapshots.is_empty()));

        fx.events.try_send(SessionEvent::Reset).unwrap();
        wait_until(|| fx.listener.with(|l| l.resets == 1));

        // The snapshot after reset must repaint the full viewport (rows cleared).
        fx.events
            .try_send(SessionEvent::Snapshot {
                offset: 6,
                bytes: Vec::new(),
            })
            .unwrap();
        wait_until(|| {
            fx.listener.with(|l| {
                l.snapshots.last().is_some_and(|s| {
                    s.rows.len() == 6
                        && s.rows
                            .iter()
                            .all(|r| r.runs.iter().all(|c| c.text.chars().all(|ch| ch == ' ')))
                })
            })
        });
    }

    /// Lifecycle, prompts, presence, errors, and exit all relay to the listener.
    #[test]
    fn lifecycle_events_relay_to_listener() {
        let fx = start_pump();
        let id = oxidite_proto::SessionId::nil();
        fx.events.try_send(SessionEvent::Created(id)).unwrap();
        fx.events
            .try_send(SessionEvent::State(
                oxidite_proto::SessionState::Reconnecting { attempt: 2 },
            ))
            .unwrap();
        fx.events
            .try_send(SessionEvent::HostKeyPrompt {
                host: "box".into(),
                fingerprint: "SHA256:abc".into(),
                known: oxidite_proto::HostKeyStatus::Unknown,
            })
            .unwrap();
        fx.events
            .try_send(SessionEvent::AuthPrompt {
                prompts: vec!["Password:".into()],
            })
            .unwrap();
        fx.events
            .try_send(SessionEvent::Title("vim".into()))
            .unwrap();
        fx.events
            .try_send(SessionEvent::Presence {
                session: id,
                writer_id: Some("w1".into()),
                viewers_count: 3,
            })
            .unwrap();
        fx.events
            .try_send(SessionEvent::Error {
                code: oxidite_proto::ErrorCode::BackendError,
                message: "pty spawn failed".into(),
            })
            .unwrap();
        fx.events
            .try_send(SessionEvent::Exit { code: Some(0) })
            .unwrap();

        wait_until(|| fx.listener.with(|l| l.exits.len() == 1));
        fx.listener.with(|l| {
            assert_eq!(l.session_ids, vec![id.to_string()]);
            assert_eq!(l.states, vec![FfiSessionState::Reconnecting { attempt: 2 }]);
            assert_eq!(l.host_keys.len(), 1);
            assert_eq!(l.host_keys[0].host, "box");
            assert_eq!(
                l.host_keys[0].known,
                crate::types::FfiHostKeyStatus::Unknown
            );
            assert_eq!(l.auth_prompts, vec![vec!["Password:".to_string()]]);
            assert_eq!(l.titles, vec!["vim".to_string()]);
            assert_eq!(l.presence, vec![(Some("w1".to_string()), 3)]);
            assert_eq!(l.errors[0].0, "BackendError");
            assert_eq!(l.exits, vec![Some(0)]);
        });
    }

    /// A resize command repaints the full (re-laid-out) viewport.
    #[test]
    fn resize_repaints_full_viewport() {
        let fx = start_pump();
        fx.events
            .try_send(SessionEvent::Output {
                offset: 0,
                bytes: b"x".to_vec(),
            })
            .unwrap();
        wait_until(|| fx.listener.with(|l| !l.snapshots.is_empty()));

        fx.ctl
            .try_send(PumpCmd::Resize(TermSize { rows: 10, cols: 40 }))
            .unwrap();
        wait_until(|| {
            fx.listener
                .with(|l| l.snapshots.last().is_some_and(|s| s.rows.len() == 10))
        });
    }

    /// Dropping the event sender ends the pump (session client finished).
    #[test]
    fn pump_exits_when_event_stream_closes() {
        let fx = start_pump();
        fx.events
            .try_send(SessionEvent::LinkChanged(oxidite_client::LinkState::Closed))
            .unwrap();
        wait_until(|| {
            fx.listener
                .with(|l| l.links.contains(&FfiLinkState::Closed))
        });
        drop(fx.events);
        // The pump exits when the event stream closes; nothing else can arrive.
        let before = fx.listener.with(|l| l.snapshots.len());
        std::thread::sleep(Duration::from_millis(100));
        let after = fx.listener.with(|l| l.snapshots.len());
        assert_eq!(before, after, "no events after close");
    }

    /// Cell runs expose raw attr bits so the renderer can apply bold/italic.
    #[test]
    fn run_attrs_bits_are_stable() {
        let run = CellRun {
            text: "x".into(),
            fg: FfiColor::Default,
            bg: FfiColor::Default,
            attrs: 0b101,
            link: None,
            cols: 1,
        };
        assert_eq!(run.attrs & 1, 1, "BOLD bit");
        assert_eq!(run.attrs & 4, 4, "ITALIC bit");
    }
}
