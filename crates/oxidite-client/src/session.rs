//! Resumable WebSocket session client implementing Oxidite's wire protocol invariants.
//!
//! Guarantees:
//! - First frame is `Hello { protocol_version, token }`.
//! - Reconnects automatically with exponential backoff + full jitter (`250ms`..=`30s`).
//! - Tracks cumulative byte offset; resumes via `Attach { last_offset }` for replay or snapshot.
//! - Coalesces `Ack { offset }` flow-control updates (30 ms window, monotonic).
//! - Sends `Ping`/`Pong` keepalives every 15s and closes stalled half-open sockets.
//! - **Input is at-most-once**: unsent input while disconnected is dropped, never replayed.
//! - Pauses reconnects on `ErrorCode::Unauthorized` until `set_token` + `reconnect_now`.
//! - Never logs tokens, keystrokes, or terminal output bytes.

use crate::ClientError;
use crate::tls::{TlsPolicy, connect_stream};
use futures_util::{SinkExt, StreamExt};
use oxidite_proto::{
    AttachMode, BackendSpec, ClientMsg, ErrorCode, HostKeyStatus, Offset, PROTOCOL_VERSION,
    ReplayStart, ServerMsg, SessionId, SessionState, TermSize, pack_client_msg, unpack_server_msg,
};
use rand::Rng;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};
use url::Url;

/// Bounded command queue capacity from UI -> WebSocket actor.
const CMD_CHANNEL_CAP: usize = 256;
/// Bounded event queue capacity from WebSocket actor -> UI.
const EVENT_CHANNEL_CAP: usize = 256;
/// Chunk size for client input frames so large pastes stay well under the 64 KiB server cap.
const MAX_INPUT_FRAME_BYTES: usize = 16 * 1024;
/// Maximum size for a single input/paste payload queued in one operation (16 MiB).
const MAX_INPUT_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
/// Maximum allowed WebSocket message/frame size (4 MiB).
const MAX_WS_FRAME_BYTES: usize = 4 * 1024 * 1024;
/// Ping keepalive cadence.
const PING_INTERVAL: Duration = Duration::from_secs(15);
/// Pending-ping timeout before closing a half-open socket.
const PING_STALE_AFTER: Duration = Duration::from_secs(20);
/// Total silence timeout before closing a half-open socket.
const TRAFFIC_STALE_AFTER: Duration = Duration::from_secs(35);
/// Coalesce interval for client `Ack` messages.
const ACK_COALESCE_DELAY: Duration = Duration::from_millis(30);
/// Connect + WS handshake timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    Connecting,
    Connected,
    Retrying { attempt: u32 },
    AuthRequired,
    Closed,
}

#[derive(Debug, Clone)]
pub enum SessionTarget {
    Attach {
        session_id: SessionId,
        mode: AttachMode,
        last_offset: Option<Offset>,
    },
    Create {
        backend: BackendSpec,
        size: TermSize,
    },
}

#[derive(Debug, Clone)]
pub struct SessionClientConfig {
    /// WebSocket URL (`ws://host:port/ws` or `wss://host:port/ws`).
    pub ws_url: Url,
    pub tls_policy: TlsPolicy,
    pub token: String,
    pub target: SessionTarget,
    pub initial_size: TermSize,
    pub attach_mode: AttachMode,
}

impl SessionClientConfig {
    pub fn from_base_url(
        base_url: &Url,
        tls_policy: TlsPolicy,
        token: impl Into<String>,
        target: SessionTarget,
        initial_size: TermSize,
    ) -> Result<Self, ClientError> {
        let mut ws_url = base_url.clone();
        let ws_scheme = match base_url.scheme() {
            "https" | "wss" => "wss",
            "http" | "ws" => "ws",
            other => {
                return Err(ClientError::InvalidUrl(format!(
                    "unsupported scheme '{other}'"
                )));
            }
        };
        ws_url
            .set_scheme(ws_scheme)
            .map_err(|()| ClientError::InvalidUrl("failed to switch scheme to ws/wss".into()))?;
        ws_url.set_path("/ws");
        ws_url.set_query(None);
        ws_url.set_fragment(None);
        if matches!(tls_policy, TlsPolicy::PinnedCertSha256(_)) && ws_scheme != "wss" {
            return Err(ClientError::InsecureTransport(
                "pinned session requires wss://".into(),
            ));
        }
        Ok(Self {
            ws_url,
            tls_policy,
            token: token.into(),
            target,
            initial_size,
            attach_mode: AttachMode::Writer,
        })
    }
}

#[derive(Debug, Clone)]
pub enum SessionEvent {
    LinkChanged(LinkState),
    Created(SessionId),
    Attached {
        session: SessionId,
        mode: AttachMode,
        start: ReplayStart,
        client_id: Option<String>,
    },
    /// Emitted immediately before a Snapshot so the UI clears prior screen state.
    Reset,
    Snapshot {
        offset: Offset,
        bytes: Vec<u8>,
    },
    Output {
        offset: Offset,
        bytes: Vec<u8>,
    },
    State(SessionState),
    Title(String),
    HostKeyPrompt {
        host: String,
        fingerprint: String,
        known: HostKeyStatus,
    },
    AuthPrompt {
        prompts: Vec<String>,
    },
    Presence {
        session: SessionId,
        writer_id: Option<String>,
        viewers_count: usize,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
    Unauthorized,
    Exit {
        code: Option<i32>,
    },
}

enum ClientCmd {
    Input(Vec<u8>),
    Resize(TermSize),
    HostKeyDecision(bool),
    AuthResponse(Vec<String>),
    TakeoverWriter,
    SetToken(String),
    ReconnectNow,
    Detach,
    Kill,
}

/// Clonable handle to control a running background [`SessionClient`] task.
#[derive(Debug, Clone)]
pub struct SessionClientHandle {
    cmd_tx: mpsc::Sender<ClientCmd>,
}

impl SessionClientHandle {
    /// Spawns a resumable WebSocket session task and returns `(handle, event_rx)`.
    pub fn spawn(config: SessionClientConfig) -> (Self, mpsc::Receiver<SessionEvent>) {
        Self::spawn_inner(config, None)
    }

    /// Spawns a resumable WebSocket session task, invoking `wake` whenever an event is enqueued
    /// so bounded UI polling wakes up without draining the bounded channel eagerly.
    pub fn spawn_with_wake(
        config: SessionClientConfig,
        wake: std::sync::Arc<dyn Fn() + Send + Sync>,
    ) -> (Self, mpsc::Receiver<SessionEvent>) {
        Self::spawn_inner(config, Some(wake))
    }

    fn spawn_inner(
        config: SessionClientConfig,
        wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> (Self, mpsc::Receiver<SessionEvent>) {
        let (cmd_tx, cmd_rx) = mpsc::channel(CMD_CHANNEL_CAP);
        let (event_tx, event_rx) = mpsc::channel(EVENT_CHANNEL_CAP);
        let actor = SessionClientActor::new(config, cmd_rx, event_tx, wake);
        tokio::spawn(actor.run());
        (Self { cmd_tx }, event_rx)
    }

    pub async fn input(&self, bytes: Vec<u8>) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::Input(bytes))
            .await
            .map_err(|_| ClientError::Closed)
    }

    /// Non-blocking input enqueue for UI threads (drops instead of stalling when saturated).
    pub fn try_input(&self, bytes: Vec<u8>) -> Result<(), ClientError> {
        self.cmd_tx
            .try_send(ClientCmd::Input(bytes))
            .map_err(|_| ClientError::Closed)
    }

    pub async fn resize(&self, size: TermSize) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::Resize(size))
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn host_key_decision(&self, accept: bool) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::HostKeyDecision(accept))
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn auth_response(&self, answers: Vec<String>) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::AuthResponse(answers))
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn takeover_writer(&self) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::TakeoverWriter)
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn set_token(&self, token: String) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::SetToken(token))
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn reconnect_now(&self) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::ReconnectNow)
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn detach(&self) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::Detach)
            .await
            .map_err(|_| ClientError::Closed)
    }

    pub async fn kill(&self) -> Result<(), ClientError> {
        self.cmd_tx
            .send(ClientCmd::Kill)
            .await
            .map_err(|_| ClientError::Closed)
    }
}

struct SessionClientActor {
    config: SessionClientConfig,
    cmd_rx: mpsc::Receiver<ClientCmd>,
    event_tx: mpsc::Sender<SessionEvent>,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    session_id: Option<SessionId>,
    create_spec: Option<BackendSpec>,
    create_request_id: Option<String>,
    creating: bool,
    attached: bool,
    attach_mode: AttachMode,
    expect_initial_snapshot: bool,
    current_size: TermSize,
    offset: Offset,
    has_offset: bool,
    acked_offset: Offset,
    pending_ack: bool,
    attempt: u32,
    auth_paused: bool,
    done: bool,
}

impl SessionClientActor {
    fn new(
        config: SessionClientConfig,
        cmd_rx: mpsc::Receiver<ClientCmd>,
        event_tx: mpsc::Sender<SessionEvent>,
        wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        let (session_id, create_spec, create_request_id, offset, has_offset, attach_mode) =
            match &config.target {
                SessionTarget::Attach {
                    session_id,
                    mode,
                    last_offset,
                } => (
                    Some(*session_id),
                    None,
                    None,
                    last_offset.unwrap_or(0),
                    last_offset.is_some(),
                    *mode,
                ),
                SessionTarget::Create { backend, .. } => (
                    None,
                    Some(backend.clone()),
                    Some(uuid::Uuid::new_v4().to_string()),
                    0,
                    false,
                    config.attach_mode,
                ),
            };
        let current_size = match &config.target {
            SessionTarget::Create { size, .. } => *size,
            SessionTarget::Attach { .. } => config.initial_size,
        };
        let mut config = config;
        config.attach_mode = attach_mode;
        let auth_paused = config.token.is_empty();
        Self {
            config,
            cmd_rx,
            event_tx,
            wake,
            session_id,
            create_spec,
            create_request_id,
            creating: false,
            attached: false,
            attach_mode,
            expect_initial_snapshot: false,
            current_size,
            offset,
            has_offset,
            acked_offset: 0,
            pending_ack: false,
            attempt: 0,
            auth_paused,
            done: false,
        }
    }

    async fn emit(&mut self, event: SessionEvent) -> bool {
        if self.event_tx.send(event).await.is_err() {
            self.done = true;
            return false;
        }
        if let Some(ref wake) = self.wake {
            wake();
        }
        true
    }

    async fn run(mut self) {
        while !self.done {
            if self.auth_paused {
                self.emit(SessionEvent::LinkChanged(LinkState::AuthRequired))
                    .await;
                if !self.wait_while_paused().await {
                    break;
                }
                continue;
            }

            if self.attempt == 0 {
                self.emit(SessionEvent::LinkChanged(LinkState::Connecting))
                    .await;
            } else {
                self.emit(SessionEvent::LinkChanged(LinkState::Retrying {
                    attempt: self.attempt,
                }))
                .await;
            }

            match self.connect_and_serve().await {
                ConnectionOutcome::Done => break,
                ConnectionOutcome::Unauthorized => {
                    self.auth_paused = true;
                    self.emit(SessionEvent::Unauthorized).await;
                }
                ConnectionOutcome::ReconnectImmediate => {
                    self.attempt = 0;
                    continue;
                }
                ConnectionOutcome::Disconnected => {
                    if self.done || self.auth_paused {
                        continue;
                    }
                    if self.session_id.is_none() {
                        self.creating = false;
                    }
                    self.attached = false;
                    self.attempt = self.attempt.saturating_add(1);
                    let delay = reconnect_backoff(self.attempt);
                    self.emit(SessionEvent::LinkChanged(LinkState::Retrying {
                        attempt: self.attempt,
                    }))
                    .await;
                    if !self.sleep_or_cmd(delay).await {
                        break;
                    }
                }
            }
        }

        self.emit(SessionEvent::LinkChanged(LinkState::Closed))
            .await;
    }

    /// Waits for `SetToken` + `ReconnectNow` (or `Detach`/`Kill`) while paused on `Unauthorized`.
    /// Drops any `Input` commands (at-most-once guarantee).
    async fn wait_while_paused(&mut self) -> bool {
        while let Some(cmd) = self.cmd_rx.recv().await {
            match cmd {
                ClientCmd::SetToken(tok) => {
                    let has_token = !tok.is_empty();
                    self.config.token = tok;
                    if has_token {
                        self.auth_paused = false;
                        self.attempt = 0;
                        return true;
                    }
                }
                ClientCmd::ReconnectNow => {
                    if !self.config.token.is_empty() {
                        self.auth_paused = false;
                        self.attempt = 0;
                        return true;
                    }
                }
                ClientCmd::Resize(size) => {
                    self.current_size = size;
                }
                ClientCmd::Detach | ClientCmd::Kill => {
                    self.done = true;
                    return false;
                }
                // Drop input/actions while disconnected (at-most-once input).
                ClientCmd::Input(_)
                | ClientCmd::HostKeyDecision(_)
                | ClientCmd::AuthResponse(_)
                | ClientCmd::TakeoverWriter => {}
            }
        }
        self.done = true;
        false
    }

    /// Sleeps for `delay` between retries, waking immediately on `ReconnectNow` or shutdown.
    /// Drops any `Input` received during disconnect.
    async fn sleep_or_cmd(&mut self, delay: Duration) -> bool {
        let sleep = tokio::time::sleep(delay);
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => return true,
                cmd_opt = self.cmd_rx.recv() => {
                    let Some(cmd) = cmd_opt else {
                        self.done = true;
                        return false;
                    };
                    match cmd {
                        ClientCmd::SetToken(tok) => {
                            self.auth_paused = tok.is_empty();
                            self.config.token = tok;
                            if self.auth_paused {
                                return true;
                            }
                        }
                        ClientCmd::ReconnectNow => {
                            self.attempt = 0;
                            return true;
                        }
                        ClientCmd::Resize(size) => {
                            self.current_size = size;
                        }
                        ClientCmd::Detach | ClientCmd::Kill => {
                            self.done = true;
                            return false;
                        }
                        // Never queue keystrokes across reconnects.
                        ClientCmd::Input(_)
                        | ClientCmd::HostKeyDecision(_)
                        | ClientCmd::AuthResponse(_)
                        | ClientCmd::TakeoverWriter => {}
                    }
                }
            }
        }
    }

    async fn connect_and_serve(&mut self) -> ConnectionOutcome {
        self.attached = false;
        let stream = match connect_stream(
            &self.config.ws_url,
            &self.config.tls_policy,
            CONNECT_TIMEOUT,
        )
        .await
        {
            Ok(s) => s,
            Err(_) => return ConnectionOutcome::Disconnected,
        };

        let ws_cfg = WebSocketConfig {
            max_message_size: Some(MAX_WS_FRAME_BYTES),
            max_frame_size: Some(MAX_WS_FRAME_BYTES),
            ..Default::default()
        };

        let handshake = tokio::time::timeout(
            CONNECT_TIMEOUT,
            tokio_tungstenite::client_async_with_config(
                self.config.ws_url.as_str(),
                stream,
                Some(ws_cfg),
            ),
        )
        .await;
        let (mut ws, _resp) = match handshake {
            Ok(Ok(pair)) => pair,
            _ => return ConnectionOutcome::Disconnected,
        };

        if send_msg(
            &mut ws,
            &ClientMsg::Hello {
                protocol_version: PROTOCOL_VERSION,
                token: self.config.token.clone(),
            },
        )
        .await
        .is_err()
        {
            return ConnectionOutcome::Disconnected;
        }

        let mut ping_interval = tokio::time::interval(PING_INTERVAL);
        ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last_traffic = Instant::now();
        let mut pending_ping_at: Option<Instant> = None;
        let ack_sleep = tokio::time::sleep(ACK_COALESCE_DELAY);
        tokio::pin!(ack_sleep);
        let mut ack_timer_active = false;

        loop {
            tokio::select! {
                _ = ping_interval.tick() => {
                    if let Some(sent) = pending_ping_at
                        && sent.elapsed() > PING_STALE_AFTER
                        && last_traffic.elapsed() > TRAFFIC_STALE_AFTER
                    {
                        let _ = ws.close(None).await;
                        return ConnectionOutcome::Disconnected;
                    }
                    if pending_ping_at.is_none() {
                        pending_ping_at = Some(Instant::now());
                    }
                    let nonce = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_millis() as u64);
                    if send_msg(&mut ws, &ClientMsg::Ping { nonce }).await.is_err() {
                        return ConnectionOutcome::Disconnected;
                    }
                }
                () = &mut ack_sleep, if ack_timer_active => {
                    ack_timer_active = false;
                    if self.pending_ack {
                        self.pending_ack = false;
                        if send_msg(&mut ws, &ClientMsg::Ack { offset: self.acked_offset }).await.is_err() {
                            return ConnectionOutcome::Disconnected;
                        }
                    }
                }
                cmd_opt = self.cmd_rx.recv() => {
                    let Some(cmd) = cmd_opt else {
                        self.done = true;
                        let _ = send_msg(&mut ws, &ClientMsg::Detach).await;
                        let _ = ws.close(None).await;
                        return ConnectionOutcome::Done;
                    };
                    match cmd {
                        ClientCmd::Input(bytes) => {
                            if !self.attached || bytes.is_empty() {
                                continue;
                            }
                            if bytes.len() > MAX_INPUT_PAYLOAD_BYTES {
                                self.emit(SessionEvent::Error {
                                    code: ErrorCode::BufferExceeded,
                                    message: "Paste exceeds the 16 MiB input limit".into(),
                                })
                                .await;
                                continue;
                            }
                            for chunk in bytes.chunks(MAX_INPUT_FRAME_BYTES) {
                                if send_msg(&mut ws, &ClientMsg::Input(chunk.to_vec()))
                                    .await
                                    .is_err()
                                {
                                    return ConnectionOutcome::Disconnected;
                                }
                            }
                        }
                        ClientCmd::Resize(size) => {
                            self.current_size = size;
                            if self.attached
                                && self.attach_mode == AttachMode::Writer
                                && send_msg(&mut ws, &ClientMsg::Resize(size)).await.is_err()
                            {
                                return ConnectionOutcome::Disconnected;
                            }
                        }
                        ClientCmd::HostKeyDecision(accept) => {
                            if send_msg(&mut ws, &ClientMsg::HostKeyDecision { accept }).await.is_err() {
                                return ConnectionOutcome::Disconnected;
                            }
                        }
                        ClientCmd::AuthResponse(answers) => {
                            if send_msg(&mut ws, &ClientMsg::AuthResponse { answers }).await.is_err() {
                                return ConnectionOutcome::Disconnected;
                            }
                        }
                        ClientCmd::TakeoverWriter => {
                            if send_msg(&mut ws, &ClientMsg::TakeoverWriter).await.is_err() {
                                return ConnectionOutcome::Disconnected;
                            }
                        }
                        ClientCmd::SetToken(tok) => {
                            self.auth_paused = tok.is_empty();
                            self.config.token = tok;
                        }
                        ClientCmd::ReconnectNow => {
                            let _ = ws.close(None).await;
                            return ConnectionOutcome::ReconnectImmediate;
                        }
                        ClientCmd::Detach => {
                            self.done = true;
                            let _ = send_msg(&mut ws, &ClientMsg::Detach).await;
                            let _ = ws.close(None).await;
                            return ConnectionOutcome::Done;
                        }
                        ClientCmd::Kill => {
                            self.done = true;
                            let _ = send_msg(&mut ws, &ClientMsg::Kill).await;
                            let _ = ws.close(None).await;
                            return ConnectionOutcome::Done;
                        }
                    }
                }
                msg_opt = ws.next() => {
                    let Some(Ok(frame)) = msg_opt else {
                        return ConnectionOutcome::Disconnected;
                    };
                    last_traffic = Instant::now();
                    pending_ping_at = None;
                    let data = match frame {
                        Message::Binary(b) => b,
                        Message::Close(_) => return ConnectionOutcome::Disconnected,
                        _ => continue,
                    };
                    let Ok(server_msg) = unpack_server_msg(&data) else {
                        continue;
                    };
                    match server_msg {
                        ServerMsg::Welcome { .. } => {
                            self.attempt = 0;
                            self.emit(SessionEvent::LinkChanged(LinkState::Connected)).await;
                            if let Some(sid) = self.session_id {
                                let last_offset = self.has_offset.then_some(self.offset);
                                if send_msg(&mut ws, &ClientMsg::Attach {
                                    session: sid,
                                    last_offset,
                                    mode: self.config.attach_mode,
                                }).await.is_err() {
                                    return ConnectionOutcome::Disconnected;
                                }
                            } else if !self.creating
                                && let Some(ref backend) = self.create_spec
                            {
                                self.creating = true;
                                let req_id = self
                                    .create_request_id
                                    .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
                                    .clone();
                                if send_msg(&mut ws, &ClientMsg::CreateWithId {
                                    request_id: req_id,
                                    backend: backend.clone(),
                                    size: self.current_size,
                                }).await.is_err() {
                                    return ConnectionOutcome::Disconnected;
                                }
                            }
                        }
                        ServerMsg::Created { session } => {
                            self.creating = false;
                            self.create_request_id = None;
                            self.session_id = Some(session);
                            self.emit(SessionEvent::Created(session)).await;
                            if send_msg(&mut ws, &ClientMsg::Attach {
                                session,
                                last_offset: None,
                                mode: self.config.attach_mode,
                            }).await.is_err() {
                                return ConnectionOutcome::Disconnected;
                            }
                        }
                        ServerMsg::Attached { session, mode, start, client_id } => {
                            self.attached = true;
                            self.attach_mode = mode;
                            self.expect_initial_snapshot =
                                matches!(start, ReplayStart::Snapshot { .. });
                            if self.expect_initial_snapshot
                                && !self.emit(SessionEvent::Reset).await
                            {
                                return ConnectionOutcome::Done;
                            }
                            if !self.emit(SessionEvent::Attached { session, mode, start, client_id }).await {
                                return ConnectionOutcome::Done;
                            }
                            if mode == AttachMode::Writer
                                && send_msg(&mut ws, &ClientMsg::Resize(self.current_size))
                                    .await
                                    .is_err()
                            {
                                return ConnectionOutcome::Disconnected;
                            }
                        }
                        ServerMsg::Snapshot { offset, bytes } => {
                            if !self.expect_initial_snapshot
                                && !self.emit(SessionEvent::Reset).await
                            {
                                return ConnectionOutcome::Done;
                            }
                            self.expect_initial_snapshot = false;
                            self.offset = offset;
                            self.has_offset = true;
                            self.acked_offset = offset;
                            self.pending_ack = true;
                            if !self.emit(SessionEvent::Snapshot { offset, bytes }).await {
                                return ConnectionOutcome::Done;
                            }
                            if !ack_timer_active {
                                ack_sleep.as_mut().reset(Instant::now() + ACK_COALESCE_DELAY);
                                ack_timer_active = true;
                            }
                        }
                        ServerMsg::Output { offset, bytes } => {
                            let end = offset.saturating_add(bytes.len() as u64);
                            self.offset = end;
                            self.has_offset = true;
                            if end > self.acked_offset {
                                self.acked_offset = end;
                                self.pending_ack = true;
                                if !ack_timer_active {
                                    ack_sleep.as_mut().reset(Instant::now() + ACK_COALESCE_DELAY);
                                    ack_timer_active = true;
                                }
                            }
                            self.emit(SessionEvent::Output { offset, bytes }).await;
                        }
                        ServerMsg::State { state, .. } => {
                            self.emit(SessionEvent::State(state)).await;
                        }
                        ServerMsg::Title(title) => {
                            self.emit(SessionEvent::Title(title)).await;
                        }
                        ServerMsg::HostKeyPrompt { host, fingerprint, known } => {
                            self.emit(SessionEvent::HostKeyPrompt { host, fingerprint, known }).await;
                        }
                        ServerMsg::AuthPrompt { prompts } => {
                            self.emit(SessionEvent::AuthPrompt { prompts }).await;
                        }
                        ServerMsg::Presence { session, writer_id, viewers_count } => {
                            self.emit(SessionEvent::Presence { session, writer_id, viewers_count }).await;
                        }
                        ServerMsg::Pong { .. } => {}
                        ServerMsg::Exit { code } => {
                            self.done = true;
                            self.emit(SessionEvent::Exit { code }).await;
                            return ConnectionOutcome::Done;
                        }
                        ServerMsg::Error { code, message } => {
                            self.emit(SessionEvent::Error { code, message }).await;
                            if code == ErrorCode::Unauthorized {
                                let _ = ws.close(None).await;
                                return ConnectionOutcome::Unauthorized;
                            }
                            if matches!(
                                code,
                                ErrorCode::ProtocolMismatch
                                    | ErrorCode::SessionNotFound
                                    | ErrorCode::SessionExited
                            ) {
                                self.done = true;
                                let _ = ws.close(None).await;
                                return ConnectionOutcome::Done;
                            }
                        }
                    }
                }
            }
        }
    }
}

enum ConnectionOutcome {
    Disconnected,
    ReconnectImmediate,
    Unauthorized,
    Done,
}

async fn send_msg(
    ws: &mut tokio_tungstenite::WebSocketStream<crate::tls::ClientStream>,
    msg: &ClientMsg,
) -> Result<(), ClientError> {
    let encoded = pack_client_msg(msg).map_err(|e| ClientError::Protocol(e.to_string()))?;
    tokio::time::timeout(Duration::from_secs(10), ws.send(Message::Binary(encoded)))
        .await
        .map_err(|_| ClientError::WebSocket("WebSocket write timed out".into()))?
        .map_err(|e| ClientError::WebSocket(e.to_string()))
}

/// Computes exponential backoff with full jitter in `[min(250ms, ceiling), ceiling]`,
/// capped at `30s`.
#[must_use]
pub fn reconnect_backoff(attempt: u32) -> Duration {
    let exp = attempt.min(6);
    let ceiling_ms = (1_000_u64.saturating_mul(1_u64 << exp)).min(30_000);
    let jitter_ms = rand::thread_rng().gen_range(0..=ceiling_ms);
    let floor_ms = 250_u64.min(ceiling_ms);
    Duration::from_millis(jitter_ms.max(floor_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_stays_bounded_with_jitter() {
        for attempt in 1..=20 {
            let d = reconnect_backoff(attempt);
            assert!(d >= Duration::from_millis(250));
            assert!(d <= Duration::from_secs(30));
        }
    }
}
