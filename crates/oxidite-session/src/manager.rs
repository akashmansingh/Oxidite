//! Session manager for creating, listing, and accessing sessions.

use super::{
    Backend, Result, SessionError,
    actor::{ActorCmd, SessionActor},
    pty_backend::LocalPtyBackend,
};
use oxidite_proto::{BackendSpec, SessionId, SessionState, TermSize};
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const MAX_RETAINED_EXITED_SESSIONS: usize = 256;
const EXITED_SESSION_TTL: Duration = Duration::from_secs(300);

type CreateRequestCache = Arc<RwLock<HashMap<(String, String), (SessionId, Instant)>>>;

#[derive(Clone)]
pub struct SessionHandle {
    pub id: SessionId,
    pub tx: mpsc::Sender<ActorCmd>,
}

#[derive(Clone)]
pub struct SessionManager {
    sessions: Arc<RwLock<HashMap<SessionId, SessionHandle>>>,
    cwds: Arc<RwLock<HashMap<SessionId, std::path::PathBuf>>>,
    /// User-chosen display names; entries live exactly as long as their session.
    labels: Arc<RwLock<HashMap<SessionId, String>>>,
    exited: Arc<RwLock<HashMap<SessionId, (SessionState, Instant)>>>,
    create_requests: CreateRequestCache,
    idle_timeout: Duration,
    on_session_exit: Option<Arc<dyn Fn(SessionId) + Send + Sync>>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(RwLock::new(HashMap::new())),
            cwds: Arc::new(RwLock::new(HashMap::new())),
            labels: Arc::new(RwLock::new(HashMap::new())),
            exited: Arc::new(RwLock::new(HashMap::new())),
            create_requests: Arc::new(RwLock::new(HashMap::new())),
            idle_timeout: super::actor::DEFAULT_IDLE_TIMEOUT,
            on_session_exit: None,
        }
    }

    #[must_use]
    pub fn with_idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_on_session_exit(mut self, callback: Arc<dyn Fn(SessionId) + Send + Sync>) -> Self {
        self.on_session_exit = Some(callback);
        self
    }

    fn make_exit_hook(&self) -> super::actor::ExitHook {
        let sessions = self.sessions.clone();
        let cwds = self.cwds.clone();
        let labels = self.labels.clone();
        let exited = self.exited.clone();
        let on_session_exit = self.on_session_exit.clone();
        Arc::new(move |id, state| {
            sessions.write().remove(&id);
            cwds.write().remove(&id);
            labels.write().remove(&id);
            if let Some(cb) = &on_session_exit {
                cb(id);
            }
            if state.is_terminal() {
                let now = Instant::now();
                let mut ex = exited.write();
                ex.retain(|_, (_, at)| now.duration_since(*at) < EXITED_SESSION_TTL);
                if ex.len() >= MAX_RETAINED_EXITED_SESSIONS
                    && let Some(oldest_id) =
                        ex.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| *k)
                {
                    ex.remove(&oldest_id);
                }
                ex.insert(id, (state, now));
            }
        })
    }

    pub fn set_cwd(&self, id: SessionId, cwd: std::path::PathBuf) {
        self.cwds.write().insert(id, cwd);
    }

    pub fn get_cwd(&self, id: SessionId) -> Option<std::path::PathBuf> {
        self.cwds.read().get(&id).cloned()
    }

    pub fn remove_cwd(&self, id: SessionId) {
        self.cwds.write().remove(&id);
    }

    /// Sets (or, with an empty/blank label, clears) a session's custom display name.
    ///
    /// The label is sanitized with [`sanitize_session_label`]. Returns the stored label, or `None`
    /// when the session has no custom label afterwards. Returns `Err` when the session is unknown,
    /// so labels cannot accumulate for ids that do not exist.
    pub fn set_label(
        &self,
        id: SessionId,
        raw: &str,
    ) -> std::result::Result<Option<String>, UnknownSession> {
        let sessions = self.sessions.read();
        if !sessions.contains_key(&id) {
            return Err(UnknownSession);
        }
        let clean = sanitize_session_label(raw);
        let mut labels = self.labels.write();
        match &clean {
            Some(label) => {
                labels.insert(id, label.clone());
            }
            None => {
                labels.remove(&id);
            }
        }
        Ok(clean)
    }

    pub fn get_label(&self, id: SessionId) -> Option<String> {
        self.labels.read().get(&id).cloned()
    }

    pub fn get_exit_state(&self, id: SessionId) -> Option<SessionState> {
        let now = Instant::now();
        self.exited
            .read()
            .get(&id)
            .filter(|(_, at)| now.duration_since(*at) < EXITED_SESSION_TTL)
            .map(|(st, _)| st.clone())
    }

    pub async fn create(&self, spec: BackendSpec, size: TermSize) -> Result<SessionId> {
        let id = SessionId::new_v4();
        let initial_cwd = match spec {
            BackendSpec::LocalPty { ref cwd, .. } => cwd.as_deref().map(std::path::PathBuf::from),
            BackendSpec::Ssh { .. } | BackendSpec::Telnet { .. } => None,
        };

        let backend: Box<dyn Backend> = match spec {
            BackendSpec::LocalPty { shell, cwd } => {
                let pty =
                    tokio::task::spawn_blocking(move || LocalPtyBackend::spawn(shell, cwd, size))
                        .await
                        .map_err(|e| SessionError::Backend(e.to_string()))??;
                Box::new(pty)
            }
            BackendSpec::Ssh { .. } => {
                return Err(SessionError::Backend(
                    "SSH backend initialized via oxidite-ssh".into(),
                ));
            }
            BackendSpec::Telnet { host, port } => Box::new(
                crate::telnet::TelnetBackend::connect(&host, port, size)
                    .await
                    .map_err(SessionError::Backend)?,
            ),
        };

        let (tx, rx) = mpsc::channel(128);
        let (actor, _) = SessionActor::new(id, size, backend, rx);
        let actor = actor
            .with_initial_cwd(initial_cwd.clone())
            .with_idle_timeout(self.idle_timeout)
            .with_on_exit(self.make_exit_hook());

        // Insert into maps BEFORE spawning so a fast exit hook never races ahead of insertion.
        self.sessions.write().insert(id, SessionHandle { id, tx });
        if let Some(path) = initial_cwd {
            self.cwds.write().insert(id, path);
        }
        tokio::spawn(actor.run());
        Ok(id)
    }

    pub fn create_with_backend(
        &self,
        id: SessionId,
        size: TermSize,
        backend: Box<dyn Backend>,
    ) -> SessionId {
        let (tx, rx) = mpsc::channel(128);
        let (actor, _) = SessionActor::new(id, size, backend, rx);
        let actor = actor
            .with_idle_timeout(self.idle_timeout)
            .with_on_exit(self.make_exit_hook());

        self.sessions.write().insert(id, SessionHandle { id, tx });
        tokio::spawn(actor.run());
        id
    }

    pub fn insert_handle(&self, id: SessionId, handle: SessionHandle) {
        self.sessions.write().insert(id, handle);
    }

    pub fn get(&self, id: SessionId) -> Option<SessionHandle> {
        self.sessions.read().get(&id).cloned()
    }

    pub fn list(&self) -> Vec<SessionId> {
        self.sessions.read().keys().copied().collect()
    }

    pub fn lookup_create_request(&self, user_id: &str, request_id: &str) -> Option<SessionId> {
        let now = Instant::now();
        let mut map = self.create_requests.write();
        map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) <= EXITED_SESSION_TTL);
        let key = (user_id.to_string(), request_id.to_string());
        let sid = map.get(&key).map(|(sid, _)| *sid)?;
        if self.get(sid).is_some() {
            Some(sid)
        } else {
            map.remove(&key);
            None
        }
    }

    pub fn record_create_request(&self, user_id: String, request_id: String, sid: SessionId) {
        if request_id.is_empty() || request_id.len() > 128 {
            return;
        }
        let now = Instant::now();
        let mut map = self.create_requests.write();
        map.retain(|_, (_, ts)| now.saturating_duration_since(*ts) <= EXITED_SESSION_TTL);
        if map.len() >= MAX_RETAINED_EXITED_SESSIONS
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert((user_id, request_id), (sid, now));
    }

    pub fn remove(&self, id: SessionId) {
        self.sessions.write().remove(&id);
        self.cwds.write().remove(&id);
        self.labels.write().remove(&id);
        self.exited.write().remove(&id);
    }
}

/// The session id passed to [`SessionManager::set_label`] is not (or no longer) live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownSession;

/// Longest custom session label, in characters.
pub const MAX_SESSION_LABEL_CHARS: usize = 64;

/// Strips control characters, collapses runs of whitespace, trims, and truncates to
/// [`MAX_SESSION_LABEL_CHARS`]. Returns `None` when nothing printable remains.
#[must_use]
pub fn sanitize_session_label(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let truncated: String = cleaned.chars().take(MAX_SESSION_LABEL_CHARS).collect();
    let trimmed = truncated.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BackendEvent;
    use async_trait::async_trait;

    struct ImmediateExitBackend {
        rx: Option<mpsc::Receiver<BackendEvent>>,
    }

    #[async_trait]
    impl Backend for ImmediateExitBackend {
        async fn write(&mut self, _bytes: &[u8]) -> Result<()> {
            Ok(())
        }
        async fn resize(&mut self, _size: TermSize) -> Result<()> {
            Ok(())
        }
        fn events(&mut self) -> mpsc::Receiver<BackendEvent> {
            self.rx.take().unwrap()
        }
        async fn kill(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn fast_exiting_backend_leaves_no_dead_handle_and_records_exit_state() {
        let manager = SessionManager::new();
        for _ in 0..50 {
            let (tx, rx) = mpsc::channel(4);
            tx.send(BackendEvent::Exited(Some(42))).await.unwrap();
            let sid = SessionId::new_v4();
            manager.create_with_backend(
                sid,
                TermSize { rows: 24, cols: 80 },
                Box::new(ImmediateExitBackend { rx: Some(rx) }),
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
            assert!(
                manager.get(sid).is_none(),
                "dead handle remained in session map after fast exit"
            );
            assert_eq!(
                manager.get_exit_state(sid),
                Some(SessionState::Exited { code: Some(42) })
            );
        }
    }
    #[test]
    fn sanitize_session_label_strips_controls_collapses_space_and_truncates() {
        assert_eq!(
            sanitize_session_label("  build   server  ").as_deref(),
            Some("build server")
        );
        assert_eq!(
            sanitize_session_label("a\u{1b}[31mb\u{7}\0c").as_deref(),
            Some("a[31mbc")
        );
        assert_eq!(
            sanitize_session_label("line1\nline2\ttab").as_deref(),
            Some("line1 line2 tab")
        );
        assert_eq!(sanitize_session_label("   \n\t\u{1b}  "), None);
        assert_eq!(sanitize_session_label(""), None);
        let long = "é".repeat(200);
        let out = sanitize_session_label(&long).unwrap();
        assert_eq!(out.chars().count(), MAX_SESSION_LABEL_CHARS);
    }

    #[tokio::test]
    async fn labels_are_scoped_to_live_sessions_and_cleared_on_exit_or_remove() {
        let manager = SessionManager::new();
        let (tx, rx) = mpsc::channel(4);
        let sid = SessionId::new_v4();
        manager.create_with_backend(
            sid,
            TermSize { rows: 24, cols: 80 },
            Box::new(ImmediateExitBackend { rx: Some(rx) }),
        );
        // Keep the session alive: the backend only exits when we send the event.
        assert_eq!(
            manager.set_label(sid, "  my agent ").unwrap().as_deref(),
            Some("my agent")
        );
        assert_eq!(manager.get_label(sid).as_deref(), Some("my agent"));
        // Blank input clears the custom label.
        assert_eq!(manager.set_label(sid, " \n ").unwrap(), None);
        assert_eq!(manager.get_label(sid), None);
        // Unknown sessions are rejected and leave nothing behind.
        let ghost = SessionId::new_v4();
        assert!(manager.set_label(ghost, "x").is_err());
        assert_eq!(manager.get_label(ghost), None);

        manager.set_label(sid, "keep").unwrap();
        tx.send(BackendEvent::Exited(Some(0))).await.unwrap();
        for _ in 0..100 {
            if manager.get(sid).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(manager.get(sid).is_none());
        assert_eq!(manager.get_label(sid), None);
    }
}
