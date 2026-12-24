//! Session actor owning terminal state, replay buffer, and backend.

use super::{Backend, BackendEvent, replay::ReplayBuffer};
use oxidite_proto::{
    AttachMode, Offset, ReplayStart, ServerMsg, SessionId, SessionState, TermSize,
};
use oxidite_vt::terminal::Terminal;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

pub const HIGH_WATERMARK: usize = 1024 * 1024; // 1 MiB
pub const LOW_WATERMARK: usize = 256 * 1024; // 256 KiB
pub const MAX_OUTPUT_FRAME_BYTES: usize = 64 * 1024; // 64 KiB wire protocol frame cap
/// Multi-hour default suspension threshold (6 hours) only triggered when zero clients are
/// attached AND no session activity has occurred for the full window.
pub const DEFAULT_IDLE_TIMEOUT: Duration = Duration::from_secs(6 * 3600);
pub const WRITER_ACK_WATCHDOG_TIMEOUT: Duration = Duration::from_secs(25);

pub type ExitHook = Arc<dyn Fn(SessionId, SessionState) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct ClientInfo {
    pub client_id: u64,
    pub mode: AttachMode,
    pub last_acked_offset: Offset,
    pub unacked_bytes: usize,
    pub is_stalled: bool,
}

pub struct SessionActor {
    pub id: SessionId,
    pub terminal: Terminal,
    parser: oxidite_vt::parser::Parser,
    pub replay: ReplayBuffer,
    pub state: SessionState,
    pub backend: Box<dyn Backend>,
    pub receiver: mpsc::Receiver<ActorCmd>,
    pub client_tx: broadcast::Sender<ServerMsg>,
    pub active_writer: Option<u64>,
    pub clients: HashMap<u64, ClientInfo>,
    pub next_client_id: u64,
    pub writer_unacked_bytes: usize,
    writer_paused: bool,
    pub high_watermark: usize,
    pub low_watermark: usize,
    pub detached_at: Option<Instant>,
    pub last_activity_at: Instant,
    stalled_since: Option<Instant>,
    pub idle_timeout: Duration,
    pub ack_watchdog_timeout: Duration,
    on_exit: Option<ExitHook>,
    pub active_cwd: Option<std::path::PathBuf>,
    last_os_cwd: Option<std::path::PathBuf>,
    last_osc_cwd: Option<std::path::PathBuf>,
    last_input_drop_notice: Option<Instant>,
}

#[derive(Debug, Clone)]
pub struct AgentContext {
    pub shell_pid: Option<u32>,
    pub title: String,
    pub cwd: Option<std::path::PathBuf>,
    pub shell_kind: Option<&'static str>,
}

pub enum ActorCmd {
    Attach {
        mode: AttachMode,
        last_offset: Option<Offset>,
        client_id: Option<u64>,
        resp: oneshot::Sender<AttachResult>,
    },
    ResyncAttach {
        client_id: u64,
        resp: oneshot::Sender<AttachResult>,
    },
    TakeoverWriter {
        client_id: u64,
        resp: oneshot::Sender<bool>,
    },
    Input {
        client_id: Option<u64>,
        bytes: Vec<u8>,
    },
    Resize {
        size: TermSize,
    },
    Ack {
        client_id: Option<u64>,
        offset: Offset,
    },
    Detach {
        client_id: Option<u64>,
    },
    Kill,
    GetState {
        resp: oneshot::Sender<SessionState>,
    },
    GetActiveWriter {
        resp: oneshot::Sender<Option<u64>>,
    },
    GetPresence {
        resp: oneshot::Sender<(Option<u64>, usize)>,
    },
    GetCwd {
        resp: oneshot::Sender<Option<std::path::PathBuf>>,
    },
    GetAgentContext {
        resp: oneshot::Sender<AgentContext>,
    },
}

pub struct AttachResult {
    pub client_id: u64,
    pub mode: AttachMode,
    pub start: ReplayStart,
    pub snapshot: Option<Vec<u8>>,
    pub replay_chunks: Vec<Vec<u8>>,
    pub current_offset: Offset,
    pub rx: broadcast::Receiver<ServerMsg>,
}

impl SessionActor {
    pub fn new(
        id: SessionId,
        size: TermSize,
        backend: Box<dyn Backend>,
        receiver: mpsc::Receiver<ActorCmd>,
    ) -> (Self, broadcast::Sender<ServerMsg>) {
        let (client_tx, _) = broadcast::channel(512);
        let actor = Self {
            id,
            terminal: Terminal::with_scrollback(size.cols.into(), size.rows.into(), 256),
            parser: oxidite_vt::parser::Parser::new(),
            replay: ReplayBuffer::new(8 * 1024 * 1024), // 8 MiB default
            state: SessionState::Starting,
            backend,
            receiver,
            client_tx: client_tx.clone(),
            active_writer: None,
            clients: HashMap::new(),
            next_client_id: 1,
            writer_unacked_bytes: 0,
            writer_paused: false,
            high_watermark: HIGH_WATERMARK,
            low_watermark: LOW_WATERMARK,
            detached_at: None,
            last_activity_at: Instant::now(),
            stalled_since: None,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            ack_watchdog_timeout: WRITER_ACK_WATCHDOG_TIMEOUT,
            on_exit: None,
            active_cwd: None,
            last_os_cwd: None,
            last_osc_cwd: None,
            last_input_drop_notice: None,
        };
        (actor, client_tx)
    }

    #[must_use]
    pub fn with_initial_cwd(mut self, cwd: Option<std::path::PathBuf>) -> Self {
        self.active_cwd = cwd;
        self
    }

    #[must_use]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_on_exit(mut self, hook: ExitHook) -> Self {
        self.on_exit = Some(hook);
        self
    }

    fn update_stall_timer(&mut self) {
        if self.active_writer.is_some() && self.writer_unacked_bytes >= self.high_watermark {
            self.stalled_since.get_or_insert_with(Instant::now);
        } else {
            self.stalled_since = None;
        }
    }

    /// Records the writer's new unacked byte count. An ack that makes forward progress restarts the
    /// stall window, so only a writer that stops acking entirely is demoted by the watchdog; a slow
    /// but live client (e.g. on cellular) is not.
    fn apply_writer_ack(&mut self, unacked: usize) {
        let progressed = unacked < self.writer_unacked_bytes;
        self.writer_unacked_bytes = unacked;
        if unacked >= self.high_watermark {
            self.writer_paused = true;
        } else if unacked <= self.low_watermark {
            self.writer_paused = false;
        }
        if progressed {
            self.stalled_since = None;
        }
        self.update_stall_timer();
    }

    fn reset_writer_backpressure(&mut self) {
        self.writer_unacked_bytes = 0;
        self.writer_paused = false;
        self.stalled_since = None;
    }

    /// Fast non-blocking CWD sync from parsed OSC 7 / 9;9 sequences (only for local backends).
    fn sync_osc_cwd(&mut self) {
        if self.backend.is_local()
            && self.terminal.cwd.is_some()
            && self.terminal.cwd != self.last_osc_cwd
        {
            self.last_osc_cwd = self.terminal.cwd.clone();
            self.active_cwd = self.terminal.cwd.clone();
        }
    }

    /// Synchronizes live working directory from either the OS child process (off the async
    /// runtime via `spawn_blocking`) or OSC sequences.
    async fn sync_cwd_async(&mut self) -> Option<std::path::PathBuf> {
        let os_cwd = if let Some(probe) = self.backend.current_cwd_probe() {
            tokio::task::spawn_blocking(probe).await.ok().flatten()
        } else {
            self.backend.current_cwd()
        };
        if os_cwd.is_some() && os_cwd != self.last_os_cwd {
            self.last_os_cwd = os_cwd.clone();
            self.active_cwd = os_cwd;
        }
        self.sync_osc_cwd();
        self.active_cwd.clone()
    }

    fn viewers_count(&self) -> usize {
        self.clients
            .values()
            .filter(|c| c.mode == AttachMode::Viewer)
            .count()
    }

    fn broadcast_presence(&self) {
        let _ = self.client_tx.send(ServerMsg::Presence {
            session: self.id,
            writer_id: self.active_writer.map(|id| id.to_string()),
            viewers_count: self.viewers_count(),
        });
    }

    pub async fn run(mut self) {
        let mut backend_events = self.backend.events();
        self.state = SessionState::Running;
        let _ = self.client_tx.send(ServerMsg::State {
            session: self.id,
            state: self.state.clone(),
        });

        let watchdog_period = self
            .ack_watchdog_timeout
            .min(Duration::from_secs(5))
            .max(Duration::from_millis(10));
        let mut watchdog_tick = tokio::time::interval(watchdog_period);
        watchdog_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let idle_period = self
            .idle_timeout
            .min(Duration::from_secs(60))
            .max(Duration::from_millis(10));
        let mut idle_tick = tokio::time::interval(idle_period);
        idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = watchdog_tick.tick() => {
                    if let Some(since) = self.stalled_since
                        && self.active_writer.is_some()
                        && since.elapsed() >= self.ack_watchdog_timeout
                    {
                        if let Some(prev_cid) = self.active_writer.take()
                            && let Some(prev) = self.clients.get_mut(&prev_cid)
                        {
                            prev.mode = AttachMode::Viewer;
                            prev.is_stalled = true;
                        }
                        self.reset_writer_backpressure();
                        self.broadcast_presence();
                    }
                }
                _ = idle_tick.tick() => {
                    if self.clients.is_empty() && self.last_activity_at.elapsed() >= self.idle_timeout {
                        let _ = self.backend.kill().await;
                        self.state = SessionState::Failed {
                            reason: "Idle timeout exceeded".into(),
                        };
                        let _ = self.client_tx.send(ServerMsg::State {
                            session: self.id,
                            state: self.state.clone(),
                        });
                        let _ = self.client_tx.send(ServerMsg::Exit { code: None });
                        break;
                    }
                }
                cmd_opt = self.receiver.recv() => {
                    let Some(cmd) = cmd_opt else {
                        let _ = self.backend.kill().await;
                        if !self.state.is_terminal() {
                            self.state = SessionState::Exited { code: None };
                            let _ = self.client_tx.send(ServerMsg::Exit { code: None });
                        }
                        break;
                    };
                    match cmd {
                        ActorCmd::Attach { mode, last_offset, client_id, resp } => {
                            self.detached_at = None;
                            self.last_activity_at = Instant::now();
                            if matches!(self.state, SessionState::Detached) {
                                // Detached -> Running is a legal transition: a returning client makes the session live again.
                                self.state = SessionState::Running;
                                let _ = self.client_tx.send(ServerMsg::State {
                                    session: self.id,
                                    state: self.state.clone(),
                                });
                            }
                            let cid = match client_id {
                                Some(id) => {
                                    self.next_client_id =
                                        self.next_client_id.max(id.saturating_add(1));
                                    id
                                }
                                None => {
                                    let id = self.next_client_id;
                                    self.next_client_id = self.next_client_id.saturating_add(1);
                                    id
                                }
                            };

                            let actual_mode = match mode {
                                AttachMode::Writer => {
                                    // Reset backpressure when writer ownership changes hands so a stalled
                                    // prior writer never blocks the newly attached client.
                                    if let Some(prev_cid) = self.active_writer
                                        && prev_cid != cid
                                        && let Some(prev) = self.clients.get_mut(&prev_cid)
                                    {
                                        prev.mode = AttachMode::Viewer;
                                    }
                                    self.active_writer = Some(cid);
                                    self.reset_writer_backpressure();
                                    AttachMode::Writer
                                }
                                AttachMode::Viewer => {
                                    if self.active_writer == Some(cid) {
                                        self.active_writer = None;
                                        self.reset_writer_backpressure();
                                    }
                                    AttachMode::Viewer
                                }
                            };

                            let head = self.replay.head_offset();
                            let tail = self.replay.tail_offset();

                            self.clients.insert(
                                cid,
                                ClientInfo {
                                    client_id: cid,
                                    mode: actual_mode,
                                    last_acked_offset: last_offset.unwrap_or(head),
                                    unacked_bytes: 0,
                                    is_stalled: false,
                                },
                            );

                            self.broadcast_presence();

                            let attach_res = if let Some(last) = last_offset {
                                if last >= tail && last <= head {
                                    let raw = self.replay.get_from(last).unwrap_or_default();
                                    let replay_chunks = if raw.is_empty() {
                                        Vec::new()
                                    } else {
                                        raw.chunks(MAX_OUTPUT_FRAME_BYTES)
                                            .map(<[u8]>::to_vec)
                                            .collect()
                                    };
                                    AttachResult {
                                        client_id: cid,
                                        mode: actual_mode,
                                        start: ReplayStart::Replay { from: last },
                                        snapshot: None,
                                        replay_chunks,
                                        current_offset: head,
                                        rx: self.client_tx.subscribe(),
                                    }
                                } else {
                                    let snapshot_bytes = oxidite_vt::snapshot::serialize_snapshot(&self.terminal);
                                    AttachResult {
                                        client_id: cid,
                                        mode: actual_mode,
                                        start: ReplayStart::Snapshot { at: head },
                                        snapshot: Some(snapshot_bytes),
                                        replay_chunks: Vec::new(),
                                        current_offset: head,
                                        rx: self.client_tx.subscribe(),
                                    }
                                }
                            } else {
                                let snapshot_bytes = oxidite_vt::snapshot::serialize_snapshot(&self.terminal);
                                AttachResult {
                                    client_id: cid,
                                    mode: actual_mode,
                                    start: ReplayStart::Snapshot { at: head },
                                    snapshot: Some(snapshot_bytes),
                                    replay_chunks: Vec::new(),
                                    current_offset: head,
                                    rx: self.client_tx.subscribe(),
                                }
                            };
                            let _ = resp.send(attach_res);
                        }
                        ActorCmd::ResyncAttach { client_id, resp } => {
                            self.detached_at = None;
                            self.last_activity_at = Instant::now();
                            // Preserve existing client privilege & active_writer so a demoted
                            // viewer hitting broadcast lag never steals writer ownership back.
                            let existing_mode = self
                                .clients
                                .get(&client_id)
                                .map(|c| c.mode)
                                .unwrap_or(AttachMode::Viewer);
                            let head = self.replay.head_offset();
                            let client = self.clients.entry(client_id).or_insert(ClientInfo {
                                client_id,
                                mode: existing_mode,
                                last_acked_offset: head,
                                unacked_bytes: 0,
                                is_stalled: false,
                            });
                            client.last_acked_offset = head;
                            client.unacked_bytes = 0;
                            client.is_stalled = false;
                            if self.active_writer == Some(client_id) {
                                self.reset_writer_backpressure();
                            }

                            let snapshot_bytes =
                                oxidite_vt::snapshot::serialize_snapshot(&self.terminal);
                            let _ = resp.send(AttachResult {
                                client_id,
                                mode: existing_mode,
                                start: ReplayStart::Snapshot { at: head },
                                snapshot: Some(snapshot_bytes),
                                replay_chunks: Vec::new(),
                                current_offset: head,
                                rx: self.client_tx.subscribe(),
                            });
                        }
                        ActorCmd::TakeoverWriter { client_id, resp } => {
                            self.last_activity_at = Instant::now();
                            if self.clients.contains_key(&client_id) {
                                if let Some(prev_cid) = self.active_writer
                                    && prev_cid != client_id
                                    && let Some(prev) = self.clients.get_mut(&prev_cid)
                                {
                                    prev.mode = AttachMode::Viewer;
                                }
                                if let Some(client) = self.clients.get_mut(&client_id) {
                                    client.mode = AttachMode::Writer;
                                }
                                self.active_writer = Some(client_id);
                                self.reset_writer_backpressure();
                                self.broadcast_presence();
                                let _ = resp.send(true);
                            } else {
                                let _ = resp.send(false);
                            }
                        }
                        ActorCmd::Input { client_id, bytes } => {
                            self.last_activity_at = Instant::now();
                            // Enforce single-writer: only active writer may send input to backend
                            let allowed = match (client_id, self.active_writer) {
                                (None, _) => true, // direct/test input
                                (Some(cid), Some(w_id)) => cid == w_id,
                                (Some(_), None) => false,
                            };
                            if allowed {
                                let written = tokio::time::timeout(
                                    Duration::from_millis(250),
                                    self.backend.write(&bytes),
                                )
                                .await;
                                if !matches!(written, Ok(Ok(()))) {
                                    // Never lose input silently: tell the attached clients, at
                                    // most once per second so a long paste cannot flood them.
                                    let now = Instant::now();
                                    let due = self.last_input_drop_notice.is_none_or(|t| {
                                        now.saturating_duration_since(t) >= Duration::from_secs(1)
                                    });
                                    if due {
                                        self.last_input_drop_notice = Some(now);
                                        let _ = self.client_tx.send(ServerMsg::Error {
                                            code: oxidite_proto::ErrorCode::BufferExceeded,
                                            message: "Input was discarded: the program is not reading input fast enough".into(),
                                        });
                                    }
                                }
                            }
                        }
                        ActorCmd::Resize { size } => {
                            self.last_activity_at = Instant::now();
                            self.terminal.resize(size.cols.into(), size.rows.into());
                            let _ = self.backend.resize(size).await;
                        }
                        ActorCmd::Ack { client_id, offset } => {
                            let head = self.replay.head_offset();
                            let clamped = offset.min(head);
                            if let Some(cid) = client_id {
                                let mut accepted = false;
                                if let Some(client) = self.clients.get_mut(&cid) {
                                    if clamped <= client.last_acked_offset {
                                        continue;
                                    }
                                    client.last_acked_offset = clamped;
                                    client.unacked_bytes = (head.saturating_sub(clamped)) as usize;
                                    if client.is_stalled && client.unacked_bytes <= self.low_watermark {
                                        client.is_stalled = false;
                                    }
                                    accepted = true;
                                }
                                if accepted && self.active_writer == Some(cid) {
                                    self.apply_writer_ack((head.saturating_sub(clamped)) as usize);
                                }
                            } else {
                                // Default / legacy fallback
                                self.apply_writer_ack((head.saturating_sub(clamped)) as usize);
                            }
                        }
                        ActorCmd::Detach { client_id } => {
                            self.last_activity_at = Instant::now();
                            if let Some(cid) = client_id {
                                self.clients.remove(&cid);
                                if self.active_writer == Some(cid) {
                                    // Unthrottle output immediately when the writer detaches so remaining viewers
                                    // and the background shell never stall waiting for acks from a gone client.
                                    self.active_writer = None;
                                    self.reset_writer_backpressure();
                                }
                            } else {
                                self.clients.clear();
                                self.active_writer = None;
                                self.reset_writer_backpressure();
                            }
                            self.broadcast_presence();
                            if self.clients.is_empty() {
                                self.state = SessionState::Detached;
                                self.detached_at = Some(Instant::now());
                                let _ = self.client_tx.send(ServerMsg::State {
                                    session: self.id,
                                    state: self.state.clone(),
                                });
                            }
                        }
                        ActorCmd::Kill => {
                            let _ = self.backend.kill().await;
                            self.state = SessionState::Exited { code: None };
                            let _ = self.client_tx.send(ServerMsg::Exit { code: None });
                            break;
                        }
                        ActorCmd::GetState { resp } => {
                            let _ = resp.send(self.state.clone());
                        }
                        ActorCmd::GetActiveWriter { resp } => {
                            let _ = resp.send(self.active_writer);
                        }
                        ActorCmd::GetPresence { resp } => {
                            let _ = resp.send((self.active_writer, self.viewers_count()));
                        }
                        ActorCmd::GetCwd { resp } => {
                            let _ = resp.send(self.sync_cwd_async().await);
                        }
                        ActorCmd::GetAgentContext { resp } => {
                            let cwd = self.sync_cwd_async().await;
                            let _ = resp.send(AgentContext {
                                shell_pid: self.backend.shell_pid(),
                                title: self.terminal.title.clone(),
                                cwd,
                                shell_kind: self.backend.shell_kind(),
                            });
                        }
                    }
                }
                // Invariant: Flow control throttles ONLY when an active writer exceeds high_watermark,
                // resuming once acks drain unacked bytes to or below low_watermark (hysteresis).
                // Detached or viewer-only sessions drain freely without deadlocking background shells.
                event_opt = backend_events.recv(), if self.active_writer.is_none() || !self.writer_paused => {
                    let Some(event) = event_opt else {
                        if !self.state.is_terminal() {
                            self.state = SessionState::Exited { code: None };
                            let _ = self.client_tx.send(ServerMsg::Exit { code: None });
                        }
                        break;
                    };
                    match event {
                        BackendEvent::Output(mut bytes) => {
                            const MAX_COALESCE_BYTES: usize = 32 * 1024;
                            let mut trailing_event: Option<BackendEvent> = None;
                            let mut trailing_output: Option<Vec<u8>> = None;

                            // Coalesce immediately-queued burst chunks up to MAX_OUTPUT_FRAME_BYTES
                            // so high-throughput commands produce fewer frames without violating the
                            // 64 KiB wire frame cap or adding latency to interactive echoes.
                            while bytes.len() < MAX_COALESCE_BYTES {
                                match backend_events.try_recv() {
                                    Ok(BackendEvent::Output(more)) => {
                                        if bytes.len().saturating_add(more.len()) <= MAX_OUTPUT_FRAME_BYTES {
                                            bytes.extend_from_slice(&more);
                                        } else {
                                            trailing_output = Some(more);
                                            break;
                                        }
                                    }
                                    Ok(other) => {
                                        trailing_event = Some(other);
                                        break;
                                    }
                                    Err(_) => break,
                                }
                            }

                            let mut batches = vec![bytes];
                            if let Some(extra) = trailing_output {
                                batches.push(extra);
                            }

                            for batch in batches {
                                let frames: Vec<Vec<u8>> = if batch.len() <= MAX_OUTPUT_FRAME_BYTES {
                                    vec![batch]
                                } else {
                                    batch
                                        .chunks(MAX_OUTPUT_FRAME_BYTES)
                                        .map(<[u8]>::to_vec)
                                        .collect()
                                };

                                for frame in frames {
                                    self.last_activity_at = Instant::now();
                                    let start_offset = self.replay.head_offset();
                                    self.replay.append(&frame);
                                    // Feed persistent VT parser so escape sequences split across reads stay intact.
                                    self.parser.advance(&mut self.terminal, &frame);
                                    self.sync_osc_cwd();

                                    // If a local ConPTY/shell queries cursor position report (ESC [ 6 n),
                                    // reply with the real cursor position under a short timeout.
                                    if self.backend.is_local()
                                        && frame.windows(4).any(|w| w == b"\x1b[6n")
                                    {
                                        let row = self.terminal.grid.cursor.row + 1;
                                        let col = self.terminal.grid.cursor.col + 1;
                                        let cpr = format!("\x1b[{row};{col}R");
                                        let _ = tokio::time::timeout(
                                            Duration::from_millis(250),
                                            self.backend.write(cpr.as_bytes()),
                                        )
                                        .await;
                                    }

                                    if self.active_writer.is_some() {
                                        self.writer_unacked_bytes =
                                            self.writer_unacked_bytes.saturating_add(frame.len());
                                        if self.writer_unacked_bytes >= self.high_watermark {
                                            self.writer_paused = true;
                                        }
                                        self.update_stall_timer();
                                    }

                                    // Update each client's unacked tracking
                                    for client in self.clients.values_mut() {
                                        client.unacked_bytes =
                                            client.unacked_bytes.saturating_add(frame.len());
                                        if client.mode == AttachMode::Viewer
                                            && client.unacked_bytes > self.high_watermark
                                        {
                                            // Mark slow viewer as stalled. It does not block the session!
                                            client.is_stalled = true;
                                        }
                                    }

                                    let _ = self.client_tx.send(ServerMsg::Output {
                                        offset: start_offset,
                                        bytes: frame,
                                    });
                                }
                            }

                            if let Some(ev) = trailing_event {
                                match ev {
                                    BackendEvent::State(state) => {
                                        self.state = state.clone();
                                        let _ = self.client_tx.send(ServerMsg::State {
                                            session: self.id,
                                            state,
                                        });
                                    }
                                    BackendEvent::Exited(code) => {
                                        self.state = SessionState::Exited { code };
                                        let _ = self.client_tx.send(ServerMsg::Exit { code });
                                        break;
                                    }
                                    BackendEvent::Output(_) => {}
                                }
                            }
                        }
                        BackendEvent::State(state) => {
                            self.state = state.clone();
                            let _ = self.client_tx.send(ServerMsg::State {
                                session: self.id,
                                state,
                            });
                        }
                        BackendEvent::Exited(code) => {
                            self.state = SessionState::Exited { code };
                            let _ = self.client_tx.send(ServerMsg::Exit { code });
                            break;
                        }
                    }
                }
            }
        }
        if let Some(hook) = self.on_exit.take() {
            hook(self.id, self.state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Result;
    use async_trait::async_trait;

    struct DummyBackend {
        _tx: mpsc::Sender<BackendEvent>,
        rx: Option<mpsc::Receiver<BackendEvent>>,
        killed: Arc<std::sync::atomic::AtomicBool>,
        written: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl DummyBackend {
        fn new() -> (
            Self,
            mpsc::Sender<BackendEvent>,
            Arc<std::sync::atomic::AtomicBool>,
        ) {
            let (tx, rx) = mpsc::channel(64);
            let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
            (
                Self {
                    _tx: tx.clone(),
                    rx: Some(rx),
                    killed: killed.clone(),
                    written: Arc::new(std::sync::Mutex::new(Vec::new())),
                },
                tx,
                killed,
            )
        }
    }

    #[async_trait]
    impl Backend for DummyBackend {
        async fn write(&mut self, bytes: &[u8]) -> Result<()> {
            self.written.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
        async fn resize(&mut self, _size: TermSize) -> Result<()> {
            Ok(())
        }
        fn events(&mut self) -> mpsc::Receiver<BackendEvent> {
            self.rx.take().unwrap()
        }
        async fn kill(&mut self) -> Result<()> {
            self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test(start_paused = true)]
    async fn writer_handoff_and_detach_reset_backpressure() {
        let (backend, btx, _) = DummyBackend::new();
        let written = backend.written.clone();
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let sid = SessionId::new_v4();
        let (mut actor, _) = SessionActor::new(
            sid,
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            cmd_rx,
        );
        actor.high_watermark = 64;
        tokio::spawn(actor.run());

        // 1. Writer 101 attaches and exceeds high watermark -> backend reads pause
        let (rtx, rrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Writer,
                last_offset: None,
                client_id: Some(101),
                resp: rtx,
            })
            .await
            .unwrap();
        let _ = rrx.await.unwrap();

        btx.send(BackendEvent::Output(vec![b'a'; 128]))
            .await
            .unwrap();
        tokio::task::yield_now().await;
        btx.send(BackendEvent::Output(b"blocked_while_stalled".to_vec()))
            .await
            .unwrap();
        tokio::time::advance(Duration::from_millis(20)).await;
        tokio::task::yield_now().await;

        // While Writer 101 is still stalled, Viewer 102 snapshot must NOT contain "blocked_while_stalled"
        let (vtx, vrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Viewer,
                last_offset: None,
                client_id: Some(102),
                resp: vtx,
            })
            .await
            .unwrap();
        let viewer = vrx.await.unwrap();
        let viewer_snap = String::from_utf8_lossy(&viewer.snapshot.unwrap()).into_owned();
        assert!(
            !viewer_snap.contains("blocked_while_stalled"),
            "backend should stay throttled while Writer 101 is stalled"
        );

        // 2. Direct Writer handoff to client 103 WITHOUT detaching 101 resets backpressure immediately
        let (rtx2, rrx2) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Writer,
                last_offset: None,
                client_id: Some(103),
                resp: rtx2,
            })
            .await
            .unwrap();
        let mut attached2 = rrx2.await.unwrap();
        tokio::task::yield_now().await;
        let drained_msg =
            tokio::time::timeout(Duration::from_millis(50), attached2.rx.recv()).await;
        assert!(
            matches!(
                drained_msg,
                Ok(Ok(ServerMsg::Output { ref bytes, .. })) if String::from_utf8_lossy(bytes).contains("blocked_while_stalled")
            ),
            "expected blocked output to drain immediately on direct writer handoff, got {drained_msg:?}"
        );

        // Demoted Writer 101 input is rejected while Writer 103 input succeeds
        cmd_tx
            .send(ActorCmd::Input {
                client_id: Some(101),
                bytes: b"stale".to_vec(),
            })
            .await
            .unwrap();
        cmd_tx
            .send(ActorCmd::Input {
                client_id: Some(103),
                bytes: b"fresh".to_vec(),
            })
            .await
            .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(&*written.lock().unwrap(), b"fresh");

        // 3. Stall Writer 103 and then Detach -> backpressure resets immediately
        btx.send(BackendEvent::Output(vec![b'b'; 128]))
            .await
            .unwrap();
        tokio::task::yield_now().await;
        cmd_tx
            .send(ActorCmd::Detach {
                client_id: Some(103),
            })
            .await
            .unwrap();
        btx.send(BackendEvent::Output(b"after_detach".to_vec()))
            .await
            .unwrap();
        tokio::time::advance(Duration::from_millis(20)).await;
        tokio::task::yield_now().await;

        let (vtx2, vrx2) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Viewer,
                last_offset: None,
                client_id: Some(104),
                resp: vtx2,
            })
            .await
            .unwrap();
        let viewer2 = vrx2.await.unwrap();
        let snap2 = String::from_utf8_lossy(&viewer2.snapshot.unwrap()).into_owned();
        assert!(
            snap2.contains("after_detach"),
            "expected output to drain after writer detach, got {snap2:?}"
        );

        cmd_tx.send(ActorCmd::Kill).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn writer_ack_watchdog_demotes_stalled_writer() {
        let (backend, btx, _) = DummyBackend::new();
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let sid = SessionId::new_v4();
        let (mut actor, _) = SessionActor::new(
            sid,
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            cmd_rx,
        );
        actor.high_watermark = 16;
        tokio::spawn(actor.run());

        let (rtx, rrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Writer,
                last_offset: None,
                client_id: Some(9),
                resp: rtx,
            })
            .await
            .unwrap();
        let _ = rrx.await.unwrap();

        btx.send(BackendEvent::Output(vec![b'x'; 32]))
            .await
            .unwrap();
        // Let the actor ingest the output and arm `stalled_since` at t=0 before advancing virtual time.
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        tokio::task::yield_now().await;

        let (wtx, wrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::GetActiveWriter { resp: wtx })
            .await
            .unwrap();
        assert_eq!(wrx.await.unwrap(), Some(9));

        // Advancing past WRITER_ACK_WATCHDOG_TIMEOUT (25s) triggers demotion
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;

        let (wtx2, wrx2) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::GetActiveWriter { resp: wtx2 })
            .await
            .unwrap();
        assert_eq!(wrx2.await.unwrap(), None);

        cmd_tx.send(ActorCmd::Kill).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn slow_but_progressing_writer_is_not_demoted() {
        let (backend, btx, _) = DummyBackend::new();
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let (mut actor, _) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            cmd_rx,
        );
        actor.high_watermark = 16;
        tokio::spawn(actor.run());

        let (rtx, rrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Writer,
                last_offset: None,
                client_id: Some(9),
                resp: rtx,
            })
            .await
            .unwrap();
        let _ = rrx.await.unwrap();

        btx.send(BackendEvent::Output(vec![b'x'; 32]))
            .await
            .unwrap();
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;

        // A partial ack (32 -> 24 unacked, still above the 16-byte watermark) is forward progress.
        cmd_tx
            .send(ActorCmd::Ack {
                client_id: Some(9),
                offset: 8,
            })
            .await
            .unwrap();
        tokio::task::yield_now().await;

        // 20s later the original stall began 40s ago, but the last ack was only 20s ago.
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;
        let (w1, r1) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::GetActiveWriter { resp: w1 })
            .await
            .unwrap();
        assert_eq!(r1.await.unwrap(), Some(9), "progressing writer was demoted");

        // With no further acks the window expires and the writer is demoted.
        tokio::time::advance(Duration::from_secs(20)).await;
        tokio::task::yield_now().await;
        let (w2, r2) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::GetActiveWriter { resp: w2 })
            .await
            .unwrap();
        assert_eq!(r2.await.unwrap(), None);

        cmd_tx.send(ActorCmd::Kill).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn idle_suspension_triggers_only_after_inactivity_when_detached() {
        let (backend, _btx, killed) = DummyBackend::new();
        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let sid = SessionId::new_v4();
        let exit_state = Arc::new(std::sync::Mutex::new(None));
        let exit_hook_state = exit_state.clone();
        let (mut actor, _) = SessionActor::new(
            sid,
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            cmd_rx,
        );
        actor.idle_timeout = Duration::from_secs(120);
        let actor = actor.with_on_exit(Arc::new(move |_, st| {
            *exit_hook_state.lock().unwrap() = Some(st);
        }));
        tokio::spawn(actor.run());

        // 1. With an attached client, advancing past idle_timeout MUST NOT kill the session
        let (rtx, rrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Writer,
                last_offset: None,
                client_id: Some(1),
                resp: rtx,
            })
            .await
            .unwrap();
        let mut rx = rrx.await.unwrap().rx;

        tokio::time::advance(Duration::from_secs(180)).await;
        tokio::task::yield_now().await;
        assert!(!killed.load(std::sync::atomic::Ordering::SeqCst));
        assert!(exit_state.lock().unwrap().is_none());

        // 2. Detach client; before idle_timeout elapses, session stays alive
        cmd_tx
            .send(ActorCmd::Detach { client_id: Some(1) })
            .await
            .unwrap();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        assert!(!killed.load(std::sync::atomic::Ordering::SeqCst));

        // 3. Advance past remaining idle_timeout -> real idle suspension kills & sets distinct Failed reason
        tokio::time::advance(Duration::from_secs(120)).await;
        tokio::task::yield_now().await;
        assert!(killed.load(std::sync::atomic::Ordering::SeqCst));
        let recorded = exit_state.lock().unwrap().clone();
        assert_eq!(
            recorded,
            Some(SessionState::Failed {
                reason: "Idle timeout exceeded".into(),
            })
        );

        let mut saw_idle_reason = false;
        while let Ok(msg) = rx.try_recv() {
            if let ServerMsg::State {
                state: SessionState::Failed { reason },
                ..
            } = msg
                && reason.contains("Idle timeout")
            {
                saw_idle_reason = true;
            }
        }
        assert!(saw_idle_reason);
    }

    #[tokio::test]
    async fn actor_exits_when_backend_channel_closes_with_attached_client() {
        let (mut backend, btx, _) = DummyBackend::new();
        // Drop the internal copy kept on DummyBackend so dropping `btx` actually closes the channel!
        let (_dummy_tx, fresh_rx) = mpsc::channel(8);
        backend._tx = _dummy_tx;
        drop(fresh_rx);
        let (tx2, rx2) = mpsc::channel(8);
        backend.rx = Some(rx2);
        drop(btx);

        let (cmd_tx, cmd_rx) = mpsc::channel(32);
        let sid = SessionId::new_v4();
        let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let exited_hook = exited.clone();
        let (actor, _) = SessionActor::new(
            sid,
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            cmd_rx,
        );
        let actor = actor.with_on_exit(Arc::new(move |_, _| {
            exited_hook.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
        let handle = tokio::spawn(actor.run());

        // Attach a client so `self.clients` is NOT empty
        let (rtx, rrx) = oneshot::channel();
        cmd_tx
            .send(ActorCmd::Attach {
                mode: AttachMode::Writer,
                last_offset: None,
                client_id: Some(1),
                resp: rtx,
            })
            .await
            .unwrap();
        let _ = rrx.await.unwrap();

        // Close backend channel
        drop(tx2);

        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("actor should terminate cleanly when backend channel closes")
            .unwrap();
        assert!(exited.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn suspend_detach_none_clears_all_clients_and_transitions_to_detached() {
        let (tx, rx) = mpsc::channel(32);
        let (backend, _out_tx, _in_rx) = DummyBackend::new();
        let (actor, _) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            rx,
        );
        let actor_handle = tokio::spawn(actor.run());

        // Attach a writer client
        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(ActorCmd::Attach {
            mode: AttachMode::Writer,
            last_offset: None,
            client_id: Some(42),
            resp: resp_tx,
        })
        .await
        .unwrap();
        let _attach = resp_rx.await.unwrap();

        // Global suspend sends Detach { client_id: None }
        tx.send(ActorCmd::Detach { client_id: None }).await.unwrap();

        let (st_tx, st_rx) = oneshot::channel();
        tx.send(ActorCmd::GetState { resp: st_tx }).await.unwrap();
        assert_eq!(st_rx.await.unwrap(), SessionState::Detached);

        let _ = tx.send(ActorCmd::Kill).await;
        let _ = actor_handle.await;
    }

    #[tokio::test]
    async fn non_local_backend_ignores_osc7_cwd_sequences() {
        let (tx, rx) = mpsc::channel(32);
        let (backend, out_tx, _in_rx) = DummyBackend::new();
        assert!(!backend.is_local());
        let (actor, _) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            rx,
        );
        let actor_handle = tokio::spawn(actor.run());

        let tmp_dir =
            std::env::temp_dir().join(format!("oxidite-actor-osc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let url_path = tmp_dir.to_string_lossy().replace('\\', "/");
        let osc7 = format!("\x1b]7;file://localhost/{url_path}\x07").into_bytes();
        out_tx.send(BackendEvent::Output(osc7)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (cwd_tx, cwd_rx) = oneshot::channel();
        tx.send(ActorCmd::GetCwd { resp: cwd_tx }).await.unwrap();
        assert_eq!(cwd_rx.await.unwrap(), None);

        let _ = tx.send(ActorCmd::Kill).await;
        let _ = actor_handle.await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn stalled_backend_write_does_not_block_kill_resize_or_attach() {
        struct SlowWriteBackend {
            rx: Option<mpsc::Receiver<BackendEvent>>,
        }
        #[async_trait]
        impl Backend for SlowWriteBackend {
            async fn write(&mut self, _bytes: &[u8]) -> crate::Result<()> {
                tokio::time::sleep(Duration::from_secs(10)).await;
                Ok(())
            }
            async fn resize(&mut self, _size: TermSize) -> crate::Result<()> {
                Ok(())
            }
            fn events(&mut self) -> mpsc::Receiver<BackendEvent> {
                self.rx.take().expect("events once")
            }
            async fn kill(&mut self) -> crate::Result<()> {
                Ok(())
            }
        }

        let (_out_tx, out_rx) = mpsc::channel(8);
        let (tx, rx) = mpsc::channel(32);
        let (actor, _) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(SlowWriteBackend { rx: Some(out_rx) }),
            rx,
        );
        let actor_handle = tokio::spawn(actor.run());

        tx.send(ActorCmd::Input {
            client_id: None,
            bytes: vec![b'x'; 64 * 1024],
        })
        .await
        .unwrap();

        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(ActorCmd::Attach {
            mode: AttachMode::Viewer,
            last_offset: None,
            client_id: Some(7),
            resp: resp_tx,
        })
        .await
        .unwrap();
        let attach_res = tokio::time::timeout(Duration::from_secs(2), resp_rx).await;
        assert!(attach_res.is_ok(), "viewer Attach stalled on blocked write");

        tx.send(ActorCmd::Resize {
            size: TermSize {
                rows: 40,
                cols: 120,
            },
        })
        .await
        .unwrap();
        tx.send(ActorCmd::Kill).await.unwrap();
        let join_res = tokio::time::timeout(Duration::from_secs(2), actor_handle).await;
        assert!(join_res.is_ok(), "Kill stalled on blocked write");
    }

    #[tokio::test]
    async fn test_ack_ignores_non_monotonic_offsets_and_uses_hysteresis() {
        let (backend, out_tx, _killed) = DummyBackend::new();
        let (tx, rx) = mpsc::channel(64);
        let (mut actor, _client_tx) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            rx,
        );
        actor.high_watermark = 100;
        actor.low_watermark = 40;
        let actor_handle = tokio::spawn(actor.run());

        // Attach writer at offset 0.
        let (attach_tx, attach_rx) = oneshot::channel();
        tx.send(ActorCmd::Attach {
            mode: AttachMode::Writer,
            last_offset: Some(0),
            client_id: Some(1),
            resp: attach_tx,
        })
        .await
        .unwrap();
        let mut attach = attach_rx.await.unwrap();

        // Emit 120 bytes -> exceeds high_watermark (100), so writer pauses.
        out_tx
            .send(BackendEvent::Output(vec![b'a'; 120]))
            .await
            .unwrap();
        let msg = tokio::time::timeout(Duration::from_secs(1), attach.rx.recv())
            .await
            .expect("first output should arrive")
            .unwrap();
        assert!(matches!(msg, ServerMsg::Output { offset: 0, .. }));

        // Emit another 10 bytes — must stay paused until ack drains to <= low_watermark (40).
        out_tx
            .send(BackendEvent::Output(vec![b'b'; 10]))
            .await
            .unwrap();
        let paused = tokio::time::timeout(Duration::from_millis(80), attach.rx.recv()).await;
        assert!(
            paused.is_err(),
            "writer must remain paused above high_watermark"
        );

        // Ack to 60 -> unacked=60 (between low=40 and high=100), must stay paused due to hysteresis.
        tx.send(ActorCmd::Ack {
            client_id: Some(1),
            offset: 60,
        })
        .await
        .unwrap();
        let still_paused = tokio::time::timeout(Duration::from_millis(80), attach.rx.recv()).await;
        assert!(
            still_paused.is_err(),
            "writer must remain paused until unacked drops to <= low_watermark"
        );

        // Stale non-monotonic Ack (offset=10 < last_acked=60) must be ignored.
        tx.send(ActorCmd::Ack {
            client_id: Some(1),
            offset: 10,
        })
        .await
        .unwrap();
        // Ack to 90 -> unacked=30 <= low_watermark (40), resumes.
        tx.send(ActorCmd::Ack {
            client_id: Some(1),
            offset: 90,
        })
        .await
        .unwrap();
        let resumed = tokio::time::timeout(Duration::from_secs(1), attach.rx.recv())
            .await
            .expect("writer should resume at low_watermark")
            .unwrap();
        assert!(matches!(resumed, ServerMsg::Output { offset: 120, .. }));

        tx.send(ActorCmd::Kill).await.unwrap();
        actor_handle.await.unwrap();
    }

    #[tokio::test]
    async fn test_attach_replay_chunks_to_64kib() {
        let (backend, out_tx, _killed) = DummyBackend::new();
        let (tx, rx) = mpsc::channel(32);
        let (actor, _) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            rx,
        );
        let actor_handle = tokio::spawn(actor.run());

        // Emit 150 KiB in one burst while detached so replay holds > 2 frames.
        out_tx
            .send(BackendEvent::Output(vec![b'z'; 150 * 1024]))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;

        let (resp_tx, resp_rx) = oneshot::channel();
        tx.send(ActorCmd::Attach {
            mode: AttachMode::Viewer,
            last_offset: Some(0),
            client_id: Some(1),
            resp: resp_tx,
        })
        .await
        .unwrap();
        let res = resp_rx.await.unwrap();
        assert!(matches!(res.start, ReplayStart::Replay { from: 0 }));
        assert_eq!(res.replay_chunks.len(), 3);
        assert!(
            res.replay_chunks
                .iter()
                .all(|c| c.len() <= MAX_OUTPUT_FRAME_BYTES)
        );
        let total: usize = res.replay_chunks.iter().map(Vec::len).sum();
        assert_eq!(total, 150 * 1024);

        tx.send(ActorCmd::Kill).await.unwrap();
        actor_handle.await.unwrap();
    }

    #[tokio::test]
    async fn test_viewer_reattach_and_unknown_takeover() {
        let (backend, _out_tx, _killed) = DummyBackend::new();
        let (tx, rx) = mpsc::channel(32);
        let (actor, _) = SessionActor::new(
            SessionId::new_v4(),
            TermSize { rows: 24, cols: 80 },
            Box::new(backend),
            rx,
        );
        let actor_handle = tokio::spawn(actor.run());

        // Client 1 attaches as Writer.
        let (r1, rx1) = oneshot::channel();
        tx.send(ActorCmd::Attach {
            mode: AttachMode::Writer,
            last_offset: None,
            client_id: Some(1),
            resp: r1,
        })
        .await
        .unwrap();
        let _ = rx1.await.unwrap();

        // TakeoverWriter with unknown client 99 must return false AND keep client 1 as active writer.
        let (tk, tk_rx) = oneshot::channel();
        tx.send(ActorCmd::TakeoverWriter {
            client_id: 99,
            resp: tk,
        })
        .await
        .unwrap();
        assert!(!tk_rx.await.unwrap());
        let (w_tx, w_rx) = oneshot::channel();
        tx.send(ActorCmd::GetActiveWriter { resp: w_tx })
            .await
            .unwrap();
        assert_eq!(w_rx.await.unwrap(), Some(1));

        // Client 1 re-attaching as Viewer must clear active_writer.
        let (r2, rx2) = oneshot::channel();
        tx.send(ActorCmd::Attach {
            mode: AttachMode::Viewer,
            last_offset: None,
            client_id: Some(1),
            resp: r2,
        })
        .await
        .unwrap();
        let _ = rx2.await.unwrap();
        let (w_tx2, w_rx2) = oneshot::channel();
        tx.send(ActorCmd::GetActiveWriter { resp: w_tx2 })
            .await
            .unwrap();
        assert_eq!(w_rx2.await.unwrap(), None);

        tx.send(ActorCmd::Kill).await.unwrap();
        actor_handle.await.unwrap();
    }
}
